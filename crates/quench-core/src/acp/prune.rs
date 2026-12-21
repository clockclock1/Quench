//! Cache-friendly view projection (`prune`) ported from `billion-context/kernel/src/prune.ts`.
//!
//! Enforces three load-bearing invariants:
//! 1. **First-user-message pin**: the session's first user message always survives prune so
//!    strict providers (Anthropic/Gemini) never see a conversation with no user turn.
//! 2. **Pair-safe anchor placement**: rendered block summaries are never inserted inside an
//!    assistant run or between a `tool_calls` message and its answering `tool` results.
//! 3. **#4311 duplicate suppression**: when a block's originating `compress` tool call is still
//!    visible on the wire, its summary is already present in that call's arguments, so prune skips
//!    injecting a duplicate synthetic summary message.

use std::collections::{BTreeMap, BTreeSet};

use super::rules::COMPRESS_TOOL_NAME;
use super::types::{CompressionState, CoreContentType, CoreMessage, CoreRole};

/// Prefix identifying synthetic block-summary messages emitted by [`prune`].
pub const SUMMARY_HEADER: &str = "[Compressed conversation section]";

const SUMMARY_ID_PREFIX: &str = "acp_summary_";

/// Builds the transient view ID of a rendered summary message (`"acp_summary_b1"`).
pub fn summary_message_id(block_id: &str) -> String {
    format!("{SUMMARY_ID_PREFIX}{block_id}")
}

/// Returns `true` when `id` starts with the reserved rendered-summary prefix.
pub fn is_summary_message_id(id: &str) -> bool {
    id.starts_with(SUMMARY_ID_PREFIX)
}

/// Extracts `"bN"` from `"acp_summary_bN"`.
pub fn summary_block_id_of(id: &str) -> Option<&str> {
    id.strip_prefix(SUMMARY_ID_PREFIX)
}

/// Returns `true` when `message` is a rendered block summary created by [`prune`].
pub fn is_rendered_summary_message(message: &CoreMessage) -> bool {
    is_summary_message_id(&message.id)
        && message.role == CoreRole::System
        && message.content_type == CoreContentType::Text
}

/// Strips any `#...` sub-projection suffix so coverage is decided per original message.
pub fn base_id_of(id: &str) -> &str {
    match id.find('#') {
        Some(pos) if pos > 0 => &id[..pos],
        _ => id,
    }
}

/// Rebuilds the visible message stream by dropping messages covered by active blocks,
/// inserting active block summaries at pair-safe anchors, and repairing any orphaned tool halves.
pub fn prune(messages: &[CoreMessage], state: &CompressionState) -> Vec<CoreMessage> {
    let covered = state.covered_message_ids();
    if covered.is_empty() {
        return messages.to_vec();
    }
    let covered_bases: BTreeSet<&str> = covered.iter().map(|id| base_id_of(id)).collect();

    let first_user_index = messages.iter().position(|m| m.role == CoreRole::User);
    let last_user_index = messages.iter().rposition(|m| m.role == CoreRole::User);

    let mut base_index_by_id: BTreeMap<&str, usize> = BTreeMap::new();
    let mut summary_index_by_id: BTreeMap<&str, usize> = BTreeMap::new();
    for (idx, msg) in messages.iter().enumerate() {
        base_index_by_id.entry(base_id_of(&msg.id)).or_insert(idx);
        if is_rendered_summary_message(msg) {
            summary_index_by_id.insert(&msg.id, idx);
        }
    }

    // #4311: skip injecting a synthetic summary when the originating `compress` call is still
    // visible on the wire (its arguments already carry the full summary text).
    let mut visible_compress_call_ids: BTreeSet<&str> = BTreeSet::new();
    for msg in messages {
        if msg.content_type == CoreContentType::ToolCall
            && msg.tool_name.as_deref() == Some(COMPRESS_TOOL_NAME)
            && !covered_bases.contains(base_id_of(&msg.id))
            && let Some(call_id) = msg.tool_call_id.as_deref()
        {
            visible_compress_call_ids.insert(call_id);
        }
    }

    let fallback_index = last_user_index.unwrap_or(messages.len());
    let mut anchors: Vec<SummaryAnchor> = Vec::new();
    for block in state.active_blocks() {
        if block.retired {
            continue;
        }
        if let Some(call_id) = block.compress_call_id.as_deref()
            && visible_compress_call_ids.contains(call_id)
        {
            continue;
        }
        let sum_id = summary_message_id(&block.block_id);
        if let Some(&existing_idx) = summary_index_by_id.get(sum_id.as_str()) {
            anchors.push(SummaryAnchor {
                block_id: block.block_id.clone(),
                tier: block.tier.as_u8(),
                topic: block.topic.clone(),
                summary: block.summary.clone(),
                insert_at: existing_idx,
                unresolved: false,
            });
            continue;
        }
        let anchor_ids = if !block.direct_message_ids.is_empty() {
            &block.direct_message_ids
        } else {
            &block.effective_message_ids
        };
        let earliest = anchor_ids
            .iter()
            .filter_map(|id| base_index_by_id.get(base_id_of(id)).copied())
            .min();
        anchors.push(SummaryAnchor {
            block_id: block.block_id.clone(),
            tier: block.tier.as_u8(),
            topic: block.topic.clone(),
            summary: block.summary.clone(),
            insert_at: earliest.unwrap_or(fallback_index),
            unresolved: earliest.is_none(),
        });
    }
    anchors.sort_by_key(|a| a.insert_at);

    let known_summary_ids: BTreeSet<String> = state
        .blocks
        .iter()
        .map(|b| summary_message_id(&b.block_id))
        .collect();

    let pairing = AnchorPairingIndex::build(messages);
    let mut buckets: BTreeMap<usize, Vec<CoreMessage>> = BTreeMap::new();
    for anchor in anchors {
        let mut target = anchor.insert_at;
        // Never place a resolved anchor before the pinned first user message.
        if !anchor.unresolved
            && let Some(first_u) = first_user_index
            && target <= first_u
        {
            target = first_u + 1;
        }
        let safe_idx = pairing.pair_safe_index(messages, target);
        buckets
            .entry(safe_idx)
            .or_default()
            .push(render_summary_core(&anchor));
    }

    let mut rebuilt = Vec::with_capacity(messages.len() + buckets.len());
    for (idx, msg) in messages.iter().enumerate() {
        if let Some(inserted) = buckets.remove(&idx) {
            rebuilt.extend(inserted);
        }
        if known_summary_ids.contains(&msg.id) {
            continue;
        }
        // First-user-message pin: survives unconditionally.
        if Some(idx) == first_user_index {
            rebuilt.push(msg.clone());
            continue;
        }
        if covered_bases.contains(base_id_of(&msg.id)) {
            continue;
        }
        rebuilt.push(msg.clone());
    }
    for (_, trailing) in buckets {
        rebuilt.extend(trailing);
    }

    strip_orphaned_tool_halves(rebuilt)
}

struct SummaryAnchor {
    block_id: String,
    tier: u8,
    topic: Option<String>,
    summary: String,
    insert_at: usize,
    unresolved: bool,
}

fn render_summary_core(anchor: &SummaryAnchor) -> CoreMessage {
    let tier_suffix = if anchor.tier > 1 {
        format!(" [T{}]", anchor.tier)
    } else {
        String::new()
    };
    let header = match &anchor.topic {
        Some(topic) if !topic.trim().is_empty() => {
            format!(
                "{SUMMARY_HEADER} — {}{tier_suffix}: {}",
                anchor.block_id,
                topic.trim()
            )
        }
        _ => format!("{SUMMARY_HEADER} — {}{tier_suffix}", anchor.block_id),
    };
    CoreMessage {
        id: summary_message_id(&anchor.block_id),
        role: CoreRole::System,
        content_type: CoreContentType::Text,
        text: format!("{header}\n{}", anchor.summary),
        tool_name: None,
        tool_call_id: None,
        thinking_tokens: None,
        source_index: None,
    }
}

/// Precomputed O(N) pairing index preventing anchors from splitting assistant runs or tool pairs.
struct AnchorPairingIndex {
    run_start: Vec<Option<usize>>,
    prefix_end: Vec<usize>,
}

impl AnchorPairingIndex {
    fn build(messages: &[CoreMessage]) -> Self {
        let n = messages.len();
        let mut result_index_by_call: BTreeMap<&str, usize> = BTreeMap::new();
        for (idx, msg) in messages.iter().enumerate() {
            if msg.content_type == CoreContentType::ToolResult
                && let Some(call_id) = msg.tool_call_id.as_deref()
            {
                result_index_by_call.entry(call_id).or_insert(idx);
            }
        }

        let mut run_start = vec![None; n];
        let mut i = 0;
        while i < n {
            if messages[i].role != CoreRole::Assistant {
                i += 1;
                continue;
            }
            let start = i;
            while i < n && messages[i].role == CoreRole::Assistant {
                run_start[i] = Some(start);
                i += 1;
            }
        }

        let mut prefix_end = vec![0usize; n + 1];
        for (idx, msg) in messages.iter().enumerate() {
            let mut end = 0usize;
            if msg.role == CoreRole::Assistant
                && msg.content_type == CoreContentType::ToolCall
                && let Some(call_id) = msg.tool_call_id.as_deref()
                && let Some(&res_idx) = result_index_by_call.get(call_id)
            {
                end = res_idx + 1;
            }
            prefix_end[idx + 1] = prefix_end[idx].max(end);
        }

        Self {
            run_start,
            prefix_end,
        }
    }

    fn pair_safe_index(&self, messages: &[CoreMessage], index: usize) -> usize {
        let n = messages.len();
        let mut safe = index.min(n);
        if safe > 0
            && safe < n
            && let Some(start) = self.run_start[safe]
            && messages[safe - 1].role == CoreRole::Assistant
        {
            safe = start;
        }
        for _ in 0..n {
            let next = safe.max(self.prefix_end[safe]);
            if next == safe {
                break;
            }
            safe = next;
        }
        safe
    }
}

/// Drops any `ToolCall` lacking a matching `ToolResult` (except an in-flight `compress` call)
/// and any `ToolResult` lacking a matching `ToolCall`.
fn strip_orphaned_tool_halves(messages: Vec<CoreMessage>) -> Vec<CoreMessage> {
    let call_ids: BTreeSet<String> = messages
        .iter()
        .filter(|m| m.content_type == CoreContentType::ToolCall)
        .filter_map(|m| m.tool_call_id.clone())
        .collect();
    let result_ids: BTreeSet<String> = messages
        .iter()
        .filter(|m| m.content_type == CoreContentType::ToolResult)
        .filter_map(|m| m.tool_call_id.clone())
        .collect();

    messages
        .into_iter()
        .filter(|m| match m.content_type {
            CoreContentType::ToolCall => m
                .tool_call_id
                .as_ref()
                .is_none_or(|id| result_ids.contains(id)),
            CoreContentType::ToolResult => m
                .tool_call_id
                .as_ref()
                .is_none_or(|id| call_ids.contains(id)),
            CoreContentType::Text | CoreContentType::Reasoning => true,
        })
        .collect()
}
