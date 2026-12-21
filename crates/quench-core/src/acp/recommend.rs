//! Protection zone & compressible-range discovery ported from
//! `billion-context/kernel/src/recommend.ts`.

use std::collections::{BTreeMap, BTreeSet};

use super::prune::{SUMMARY_HEADER, is_rendered_summary_message};
use super::refs::{BLOCKED_REF, ref_for_raw};
use super::rules::is_acp_tool_name;
use super::tokenize::{count_message_tokens, default_count_tokens};
use super::types::{
    AcpConfig, BlockSpan, CompressibleRange, CompressionBlock, CompressionState, ContextBreakdown,
    CoreContentType, CoreMessage, CoreRole, ProtectedRange, Recommendation,
};

/// Minimum token count for a range to be considered viable for compression.
pub const VIABLE_RANGE_MIN_TOKENS: usize = 200;

/// Computes the soft-protected tail refs (`mNNNNN`) combining:
/// 1. Last `preserve_recent_messages` visible messages,
/// 2. Last `preserve_recent_tokens` expanding backward from the tail,
/// 3. The latest visible user message,
/// 4. Symmetric tool-pair closure (if either half of a tool call/result pair is protected, both are).
pub fn compute_protected_refs(
    messages: &[CoreMessage],
    state: &CompressionState,
    config: &AcpConfig,
) -> BTreeSet<String> {
    let covered = state.covered_message_ids();
    let mut result = BTreeSet::new();
    let mut visible: Vec<(String, usize)> = Vec::new();

    for msg in messages {
        if is_synthetic_or_pruned(msg, &covered) {
            continue;
        }
        let Some(ref_id) = ref_for_raw(&state.message_refs, &msg.id) else {
            continue;
        };
        if ref_id == BLOCKED_REF {
            continue;
        }
        visible.push((ref_id.to_string(), count_message_tokens(msg)));
    }

    // Rule 1: last N visible messages.
    if config.preserve_recent_messages > 0 {
        let start = visible
            .len()
            .saturating_sub(config.preserve_recent_messages);
        for (ref_id, _) in &visible[start..] {
            result.insert(ref_id.clone());
        }
    }

    // Rule 2: last N tokens expanding backward.
    if config.preserve_recent_tokens > 0 {
        let mut accum = 0usize;
        for (ref_id, tokens) in visible.iter().rev() {
            if accum >= config.preserve_recent_tokens {
                break;
            }
            result.insert(ref_id.clone());
            accum = accum.saturating_add(*tokens);
        }
    }

    // Rule 3: latest visible user message.
    if config.preserve_recent_messages > 0
        && let Some(last_user) = messages
            .iter()
            .rev()
            .find(|m| m.role == CoreRole::User && !is_synthetic_or_pruned(m, &covered))
        && let Some(ref_id) = ref_for_raw(&state.message_refs, &last_user.id)
        && ref_id != BLOCKED_REF
    {
        result.insert(ref_id.to_string());
    }

    // Rule 4: symmetric tool-pair closure (#2886).
    let mut call_ref_by_id: BTreeMap<&str, &str> = BTreeMap::new();
    let mut result_ref_by_id: BTreeMap<&str, &str> = BTreeMap::new();
    let mut msg_by_ref: BTreeMap<&str, &CoreMessage> = BTreeMap::new();

    for msg in messages {
        if is_synthetic_or_pruned(msg, &covered) {
            continue;
        }
        let Some(ref_id) = ref_for_raw(&state.message_refs, &msg.id) else {
            continue;
        };
        if ref_id == BLOCKED_REF {
            continue;
        }
        msg_by_ref.insert(ref_id, msg);
        if let Some(call_id) = msg.tool_call_id.as_deref() {
            match msg.content_type {
                CoreContentType::ToolCall => {
                    call_ref_by_id.insert(call_id, ref_id);
                }
                CoreContentType::ToolResult => {
                    result_ref_by_id.insert(call_id, ref_id);
                }
                _ => {}
            }
        }
    }

    let snapshot_refs: Vec<String> = result.iter().cloned().collect();
    for ref_id in snapshot_refs {
        if let Some(msg) = msg_by_ref.get(ref_id.as_str())
            && let Some(call_id) = msg.tool_call_id.as_deref()
        {
            match msg.content_type {
                CoreContentType::ToolCall => {
                    if let Some(&res_ref) = result_ref_by_id.get(call_id) {
                        result.insert(res_ref.to_string());
                    }
                }
                CoreContentType::ToolResult => {
                    if let Some(&call_ref) = call_ref_by_id.get(call_id) {
                        result.insert(call_ref.to_string());
                    }
                }
                _ => {}
            }
        }
    }

    result
}

/// Computes the full turn recommendation: protected refs, compressible spans, protected spans,
/// and visible context breakdown.
pub fn build_recommendation(
    messages: &[CoreMessage],
    state: &CompressionState,
    config: &AcpConfig,
    growth: usize,
) -> Recommendation {
    let protected_refs = compute_protected_refs(messages, state, config);
    let covered = state.covered_message_ids();

    let mut breakdown = ContextBreakdown {
        growth,
        ..ContextBreakdown::default()
    };
    for block in state.active_blocks() {
        if !block.retired {
            breakdown.summaries = breakdown
                .summaries
                .saturating_add(default_count_tokens(&block.summary));
        }
    }

    let mut compressible_ranges: Vec<CompressibleRange> = Vec::new();
    let mut protected_ranges: Vec<ProtectedRange> = Vec::new();

    struct OpenComp {
        start_ref: String,
        end_ref: String,
        start_index: usize,
        end_index: usize,
        count: usize,
        tokens: usize,
        tool_tokens: usize,
        text_tokens: usize,
        user_msgs: usize,
    }
    struct OpenProt {
        start_ref: String,
        end_ref: String,
        start_index: usize,
        end_index: usize,
        count: usize,
        tokens: usize,
        tools: BTreeSet<String>,
    }

    let mut open_comp: Option<OpenComp> = None;
    let mut open_prot: Option<OpenProt> = None;

    let flush_comp = |slot: &mut Option<OpenComp>, out: &mut Vec<CompressibleRange>| {
        if let Some(c) = slot.take()
            && c.tokens >= VIABLE_RANGE_MIN_TOKENS
        {
            let total = c.tool_tokens + c.text_tokens;
            let (tool_pct, text_pct) = if total > 0 {
                let tp = ((c.tool_tokens as f64 / total as f64) * 100.0).round() as u8;
                (tp, 100u8.saturating_sub(tp))
            } else {
                (0, 100)
            };
            out.push(CompressibleRange {
                start_ref: c.start_ref,
                end_ref: c.end_ref,
                start_index: c.start_index,
                end_index: c.end_index,
                count: c.count,
                tokens: c.tokens,
                user_msgs: c.user_msgs,
                tool_pct,
                text_pct,
            });
        }
    };
    let flush_prot = |slot: &mut Option<OpenProt>, out: &mut Vec<ProtectedRange>| {
        if let Some(p) = slot.take() {
            out.push(ProtectedRange {
                start_ref: p.start_ref,
                end_ref: p.end_ref,
                start_index: p.start_index,
                end_index: p.end_index,
                count: p.count,
                tokens: p.tokens,
                tools: p.tools.into_iter().collect(),
            });
        }
    };

    for (idx, msg) in messages.iter().enumerate() {
        let tokens = count_message_tokens(msg);
        if is_rendered_summary_message(msg) {
            flush_comp(&mut open_comp, &mut compressible_ranges);
            flush_prot(&mut open_prot, &mut protected_ranges);
            continue;
        }
        if msg.role == CoreRole::System {
            breakdown.system = breakdown.system.saturating_add(tokens);
            flush_comp(&mut open_comp, &mut compressible_ranges);
            flush_prot(&mut open_prot, &mut protected_ranges);
            continue;
        }
        if covered.contains(&msg.id) {
            flush_comp(&mut open_comp, &mut compressible_ranges);
            flush_prot(&mut open_prot, &mut protected_ranges);
            continue;
        }

        if msg.is_tool() {
            breakdown.tool = breakdown.tool.saturating_add(tokens);
        } else {
            breakdown.text = breakdown.text.saturating_add(tokens);
        }

        let Some(ref_id) = ref_for_raw(&state.message_refs, &msg.id) else {
            flush_comp(&mut open_comp, &mut compressible_ranges);
            flush_prot(&mut open_prot, &mut protected_ranges);
            continue;
        };
        if ref_id == BLOCKED_REF {
            flush_comp(&mut open_comp, &mut compressible_ranges);
            flush_prot(&mut open_prot, &mut protected_ranges);
            continue;
        }

        // Never recommend folding the recent soft-protected zone or ACP tool exchanges.
        if protected_refs.contains(ref_id) {
            flush_comp(&mut open_comp, &mut compressible_ranges);
            flush_prot(&mut open_prot, &mut protected_ranges);
            continue;
        }
        if let Some(tool_name) = msg.tool_name.as_deref() {
            if is_acp_tool_name(tool_name) {
                flush_comp(&mut open_comp, &mut compressible_ranges);
                flush_prot(&mut open_prot, &mut protected_ranges);
                continue;
            }
            if config.protected_tools.iter().any(|p| p == tool_name) {
                flush_comp(&mut open_comp, &mut compressible_ranges);
                match &mut open_prot {
                    Some(p) if idx <= p.end_index + 1 => {
                        p.end_ref = ref_id.to_string();
                        p.end_index = idx;
                        p.count += 1;
                        p.tokens = p.tokens.saturating_add(tokens);
                        p.tools.insert(tool_name.to_string());
                    }
                    _ => {
                        flush_prot(&mut open_prot, &mut protected_ranges);
                        let mut tools = BTreeSet::new();
                        tools.insert(tool_name.to_string());
                        open_prot = Some(OpenProt {
                            start_ref: ref_id.to_string(),
                            end_ref: ref_id.to_string(),
                            start_index: idx,
                            end_index: idx,
                            count: 1,
                            tokens,
                            tools,
                        });
                    }
                }
                continue;
            }
        }

        flush_prot(&mut open_prot, &mut protected_ranges);
        let is_tool = msg.is_tool();
        let is_user = msg.role == CoreRole::User;
        match &mut open_comp {
            Some(c) if idx <= c.end_index + 1 => {
                c.end_ref = ref_id.to_string();
                c.end_index = idx;
                c.count += 1;
                c.tokens = c.tokens.saturating_add(tokens);
                if is_tool {
                    c.tool_tokens = c.tool_tokens.saturating_add(tokens);
                } else {
                    c.text_tokens = c.text_tokens.saturating_add(tokens);
                }
                if is_user {
                    c.user_msgs += 1;
                }
            }
            _ => {
                flush_comp(&mut open_comp, &mut compressible_ranges);
                open_comp = Some(OpenComp {
                    start_ref: ref_id.to_string(),
                    end_ref: ref_id.to_string(),
                    start_index: idx,
                    end_index: idx,
                    count: 1,
                    tokens,
                    tool_tokens: if is_tool { tokens } else { 0 },
                    text_tokens: if is_tool { 0 } else { tokens },
                    user_msgs: usize::from(is_user),
                });
            }
        }
    }

    flush_comp(&mut open_comp, &mut compressible_ranges);
    flush_prot(&mut open_prot, &mut protected_ranges);

    let total_compressible_tokens = compressible_ranges.iter().map(|r| r.tokens).sum();
    Recommendation {
        protected_refs,
        compressible_ranges,
        protected_ranges,
        total_compressible_tokens,
        breakdown,
    }
}

/// Resolves displayable [`BlockSpan`]s for all active non-retired blocks in chronological order.
pub fn active_block_spans(state: &CompressionState) -> Vec<BlockSpan> {
    let mut blocks: Vec<&CompressionBlock> = state
        .active_blocks()
        .into_iter()
        .filter(|b| !b.retired)
        .collect();
    blocks.sort_by_key(|b| b.numeric_id());

    blocks
        .into_iter()
        .filter_map(|block| {
            let (start_ref, end_ref) = match (&block.start_ref, &block.end_ref) {
                (Some(s), Some(e)) => (s.clone(), e.clone()),
                _ => {
                    let mut refs: Vec<&str> = block
                        .effective_message_ids
                        .iter()
                        .filter_map(|id| ref_for_raw(&state.message_refs, id))
                        .filter(|r| *r != BLOCKED_REF)
                        .collect();
                    refs.sort();
                    let first = (*refs.first()?).to_string();
                    let last = (*refs.last()?).to_string();
                    (first, last)
                }
            };
            Some(BlockSpan {
                block_id: block.block_id.clone(),
                tier: block.tier,
                start_ref,
                end_ref,
            })
        })
        .collect()
}

fn is_synthetic_or_pruned(message: &CoreMessage, covered: &BTreeSet<String>) -> bool {
    is_rendered_summary_message(message)
        || message.text.starts_with(SUMMARY_HEADER)
        || covered.contains(&message.id)
}
