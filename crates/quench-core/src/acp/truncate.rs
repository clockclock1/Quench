//! Emergency tool-output truncation safety valve + prefix-cache latch ported from
//! `billion-context/kernel/src/truncate-tools.ts` and `compress.ts` (#3939 ③).

use std::collections::BTreeMap;

use super::ccr::is_retrieved_message_id;
use super::prune::{SUMMARY_HEADER, is_rendered_summary_message};
use super::refs::ref_for_raw;
use super::tokenize::default_count_tokens;
use super::types::{
    AcpConfig, CompressionState, CoreContentType, CoreMessage, CoreRole,
    EmergencyTruncateLatchEntry,
};

const TRUNCATION_MARKER: &str = "[truncated for context space]";
const MIN_OUTPUT_TOKENS: usize = 1_000;
const KEEP_PREFIX_CHARS: usize = 2_000;
const KEEP_SUFFIX_CHARS: usize = 2_000;
const PROTECT_RECENT_MESSAGES: usize = 3;
const MAX_TRUNCATE_LATCH: usize = 64;

/// Result of an emergency truncation pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TruncateOutcome {
    /// Possibly truncated message view.
    pub messages: Vec<CoreMessage>,
    /// Number of messages clipped in this pass.
    pub truncated_count: usize,
    /// Estimated tokens reclaimed.
    pub saved_tokens: usize,
}

/// Applies persisted emergency-truncation latch entries (for prefix-cache stability) and,
/// when `token_count >= config.truncate.threshold * model_context_limit`, clips the largest
/// non-recent tool outputs (and, as a last resort, oversized prose — never block summaries).
pub fn apply_emergency_truncate(
    messages: &[CoreMessage],
    token_count: usize,
    state: &mut CompressionState,
    config: &AcpConfig,
) -> TruncateOutcome {
    // 1. Replay latched clips first so previously-clipped messages stay byte-stable across turns.
    let latch_map: BTreeMap<&str, &str> = state
        .emergency_truncate_latch
        .iter()
        .map(|entry| (entry.ref_id.as_str(), entry.text.as_str()))
        .collect();

    let mut working: Vec<CoreMessage> = messages
        .iter()
        .map(|msg| {
            if let Some(ref_id) = ref_for_raw(&state.message_refs, &msg.id)
                && let Some(&clipped) = latch_map.get(ref_id)
            {
                let mut next = msg.clone();
                next.text = clipped.to_string();
                return next;
            }
            msg.clone()
        })
        .collect();

    let limit = config.model_context_limit;
    let threshold_tokens = (config.truncate.threshold * limit as f64).round() as usize;
    if limit == 0 || token_count < threshold_tokens {
        return TruncateOutcome {
            messages: working,
            truncated_count: 0,
            saved_tokens: 0,
        };
    }

    let protected_start = working.len().saturating_sub(PROTECT_RECENT_MESSAGES);
    let mut tool_candidates: Vec<(usize, usize)> = Vec::new();
    let mut text_candidates: Vec<(usize, usize)> = Vec::new();

    for (idx, msg) in working.iter().enumerate().take(protected_start) {
        if msg.text.is_empty() || msg.text.contains(TRUNCATION_MARKER) {
            continue;
        }
        let tokens = default_count_tokens(&msg.text);
        if tokens < MIN_OUTPUT_TOKENS {
            continue;
        }
        if msg.content_type == CoreContentType::ToolResult {
            tool_candidates.push((idx, tokens));
        } else if msg.content_type == CoreContentType::Text
            && matches!(msg.role, CoreRole::User | CoreRole::Assistant)
            && !is_rendered_summary_message(msg)
            && !is_retrieved_message_id(&msg.id)
            && !msg.text.starts_with(SUMMARY_HEADER)
        {
            text_candidates.push((idx, tokens));
        }
    }

    tool_candidates.sort_by_key(|b| std::cmp::Reverse(b.1));
    text_candidates.sort_by_key(|b| std::cmp::Reverse(b.1));

    let target_tokens = ((config.truncate.threshold * limit as f64) * 0.9).round() as usize;
    let mut remaining = token_count;
    let mut truncated_count = 0usize;
    let mut saved_tokens = 0usize;

    for (idx, tokens) in tool_candidates.into_iter().chain(text_candidates) {
        if remaining <= target_tokens {
            break;
        }
        let original = &working[idx].text;
        let orig_chars = original.chars().count();
        if orig_chars <= KEEP_PREFIX_CHARS + KEEP_SUFFIX_CHARS {
            continue;
        }
        let marker = format!("\n\n...{TRUNCATION_MARKER} — original ~{tokens} tokens...\n\n");
        let marker_chars = marker.chars().count();
        let max_keep = orig_chars.saturating_sub(marker_chars + 4);
        if max_keep < 64 {
            continue;
        }
        let keep = (KEEP_PREFIX_CHARS + KEEP_SUFFIX_CHARS).min(max_keep);
        let prefix_keep = keep / 2;
        let suffix_keep = keep - prefix_keep;
        let prefix: String = original.chars().take(prefix_keep).collect();
        let suffix: String = original
            .chars()
            .skip(orig_chars.saturating_sub(suffix_keep))
            .collect();
        let replacement = format!("{prefix}{marker}{suffix}");
        if replacement.len() >= original.len() {
            continue;
        }
        let new_tokens = default_count_tokens(&replacement);
        let saved = tokens.saturating_sub(new_tokens);
        working[idx].text = replacement.clone();

        if let Some(ref_id) = ref_for_raw(&state.message_refs, &working[idx].id) {
            if let Some(existing) = state
                .emergency_truncate_latch
                .iter_mut()
                .find(|e| e.ref_id == ref_id)
            {
                existing.text = replacement;
            } else {
                state
                    .emergency_truncate_latch
                    .push(EmergencyTruncateLatchEntry {
                        ref_id: ref_id.to_string(),
                        text: replacement,
                    });
                if state.emergency_truncate_latch.len() > MAX_TRUNCATE_LATCH {
                    let excess = state.emergency_truncate_latch.len() - MAX_TRUNCATE_LATCH;
                    state.emergency_truncate_latch.drain(..excess);
                }
            }
        }

        truncated_count += 1;
        saved_tokens += saved;
        remaining = remaining.saturating_sub(saved);
    }

    TruncateOutcome {
        messages: working,
        truncated_count,
        saved_tokens,
    }
}
