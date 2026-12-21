//! Boundary reference parsing (`mNNNNN` and `bN`) and range resolution ported from
//! `billion-context/kernel/src/boundaries.ts`.

use std::collections::{BTreeMap, BTreeSet};

use super::ccr::is_retrieved_message_id;
use super::prune::{is_rendered_summary_message, summary_message_id};
use super::refs::{highest_used_index, index_to_ref, raw_for_ref, ref_to_index};
use super::types::{CompressionBlock, CompressionState, CoreMessage};

/// Kind of boundary reference cited in a `compress` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundaryKind {
    /// Raw message ref (`m00001`).
    Message,
    /// Compressed block ref (`b1`) used for Tier 2 / Tier 3 distillation.
    Block,
}

/// Parsed representation of one boundary endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedBoundary {
    /// Message or block ref.
    pub kind: BoundaryKind,
    /// 1-based numeric index.
    pub numeric_id: u64,
    /// Lowercase normalized form (`"m00005"` or `"b3"`).
    pub canonical: String,
}

/// Parses `"m00005"`, `"m5"`, `"b3"`, or `"b03"` into a [`ParsedBoundary`].
pub fn parse_boundary(reference: &str) -> Option<ParsedBoundary> {
    let normalized = reference.trim().to_ascii_lowercase();
    if let Some(idx) = ref_to_index(&normalized) {
        let canonical = index_to_ref(idx)?;
        return Some(ParsedBoundary {
            kind: BoundaryKind::Message,
            numeric_id: idx,
            canonical,
        });
    }
    if let Some(rest) = normalized.strip_prefix('b')
        && !rest.is_empty()
        && rest.len() <= 9
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        let idx = rest.parse::<u64>().ok()?;
        if idx >= 1 {
            return Some(ParsedBoundary {
                kind: BoundaryKind::Block,
                numeric_id: idx,
                canonical: format!("b{idx}"),
            });
        }
    }
    None
}

/// Failure category when a boundary cannot be anchored in the visible context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundaryErrorKind {
    /// Invalid ref syntax (not `mNNNNN` or `bN`).
    Invalid,
    /// Ref does not exist in this session.
    Unknown,
    /// Ref existed but is already covered by an active block with no visible anchor.
    Consumed,
}

/// Structured boundary resolution error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundaryError {
    /// Error category.
    pub kind: BoundaryErrorKind,
    /// Human-readable diagnostic message.
    pub message: String,
}

/// Resolved slice of messages and nested active blocks for one `compress` range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRange {
    /// Inclusive start index in `messages`.
    pub start_index: usize,
    /// Inclusive end index in `messages`.
    pub end_index: usize,
    /// Non-synthetic raw message IDs directly inside `[start_index..=end_index]`.
    pub message_ids: Vec<String>,
    /// Active block IDs visible inside `[start_index..=end_index]` (for T2/T3 distillation).
    pub nested_block_ids: Vec<String>,
    /// Whether either endpoint cited a block ID (`bN`).
    pub boundary_kind: BoundaryKind,
    /// Non-fatal snap/clamp notes surfaced in the `compress` receipt.
    pub notes: Vec<String>,
    /// Effective canonical start ref (may differ if endpoints were swapped).
    pub effective_start_ref: String,
    /// Effective canonical end ref (may differ if clamped or swapped).
    pub effective_end_ref: String,
}

/// Returns the visible anchor index of an active `block` inside `messages` (either its rendered
/// summary message or its earliest surviving raw message).
pub fn visible_block_anchor(
    block: &CompressionBlock,
    index_by_id: &BTreeMap<String, usize>,
) -> Option<usize> {
    if let Some(&idx) = index_by_id.get(&summary_message_id(&block.block_id)) {
        return Some(idx);
    }
    block
        .effective_message_ids
        .iter()
        .filter_map(|id| index_by_id.get(id).copied())
        .min()
}

/// Returns `true` if `block` is visibly represented within `[start_index..=end_index]`.
pub fn block_visible_in_range(
    block: &CompressionBlock,
    index_by_id: &BTreeMap<String, usize>,
    start_index: usize,
    end_index: usize,
) -> bool {
    if let Some(&idx) = index_by_id.get(&summary_message_id(&block.block_id))
        && idx >= start_index
        && idx <= end_index
    {
        return true;
    }
    block
        .effective_message_ids
        .iter()
        .filter_map(|id| index_by_id.get(id).copied())
        .any(|idx| idx >= start_index && idx <= end_index)
}

/// Resolves `start_ref..=end_ref` against `messages` and `state`.
pub fn resolve_boundaries(
    start_ref: &str,
    end_ref: &str,
    messages: &[CoreMessage],
    state: &CompressionState,
) -> Result<ResolvedRange, BoundaryError> {
    let start = parse_boundary(start_ref).ok_or_else(|| BoundaryError {
        kind: BoundaryErrorKind::Invalid,
        message: format!(
            "Invalid startId \"{start_ref}\". Use message refs like m00005 or block IDs like b1."
        ),
    })?;
    let end = parse_boundary(end_ref).ok_or_else(|| BoundaryError {
        kind: BoundaryErrorKind::Invalid,
        message: format!(
            "Invalid endId \"{end_ref}\". Use message refs like m00020 or block IDs like b5."
        ),
    })?;

    let mut index_by_id = BTreeMap::new();
    for (idx, msg) in messages.iter().enumerate() {
        index_by_id.insert(msg.id.clone(), idx);
    }

    let mut notes = Vec::new();
    let start_anchor = resolve_endpoint(&start, state, messages, &index_by_id, true)?;
    if let Some(note) = start_anchor.note {
        notes.push(note);
    }
    let end_anchor = resolve_endpoint(&end, state, messages, &index_by_id, false)?;
    if let Some(note) = end_anchor.note {
        notes.push(note);
    }

    let mut start_index = start_anchor.index;
    let mut end_index = end_anchor.index;
    let mut eff_start = start_anchor.effective_ref;
    let mut eff_end = end_anchor.effective_ref;

    if start_index > end_index {
        std::mem::swap(&mut start_index, &mut end_index);
        std::mem::swap(&mut eff_start, &mut eff_end);
        notes.push(format!(
            "note: refs were given reversed ({}..{}), normalized to {}..{}",
            start.canonical, end.canonical, eff_start, eff_end
        ));
    }

    let mut message_ids = Vec::new();
    for msg in &messages[start_index..=end_index] {
        if !is_rendered_summary_message(msg) && !is_retrieved_message_id(&msg.id) {
            message_ids.push(msg.id.clone());
        }
    }

    let boundary_kind = if start.kind == BoundaryKind::Block || end.kind == BoundaryKind::Block {
        BoundaryKind::Block
    } else {
        BoundaryKind::Message
    };

    let mut nested_seen = BTreeSet::new();
    let mut nested_block_ids = Vec::new();
    for block in state.active_blocks() {
        if block_visible_in_range(block, &index_by_id, start_index, end_index)
            && nested_seen.insert(block.block_id.clone())
        {
            nested_block_ids.push(block.block_id.clone());
        }
    }
    nested_block_ids.sort_by_key(|id| {
        id.strip_prefix('b')
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
    });

    Ok(ResolvedRange {
        start_index,
        end_index,
        message_ids,
        nested_block_ids,
        boundary_kind,
        notes,
        effective_start_ref: eff_start,
        effective_end_ref: eff_end,
    })
}

struct EndpointAnchor {
    index: usize,
    effective_ref: String,
    note: Option<String>,
}

fn resolve_endpoint(
    boundary: &ParsedBoundary,
    state: &CompressionState,
    messages: &[CoreMessage],
    index_by_id: &BTreeMap<String, usize>,
    is_start: bool,
) -> Result<EndpointAnchor, BoundaryError> {
    let label = if is_start { "startId" } else { "endId" };
    match boundary.kind {
        BoundaryKind::Message => {
            if let Some(raw_id) = raw_for_ref(&state.message_refs, &boundary.canonical) {
                if let Some(&idx) = index_by_id.get(raw_id) {
                    return Ok(EndpointAnchor {
                        index: idx,
                        effective_ref: boundary.canonical.clone(),
                        note: None,
                    });
                }
                // Message was already folded into an active block: anchor to the active block.
                if let Some((owner_idx, owner_id)) =
                    find_active_owner_anchor(state, &[raw_id.to_string()], index_by_id)
                {
                    return Ok(EndpointAnchor {
                        index: owner_idx,
                        effective_ref: owner_id.clone(),
                        note: Some(format!(
                            "{label}=\"{}\" was already compressed into {owner_id} — anchored to {owner_id} instead.",
                            boundary.canonical
                        )),
                    });
                }
                return Err(BoundaryError {
                    kind: BoundaryErrorKind::Consumed,
                    message: format!(
                        "{label}=\"{}\" is not present in visible context (already consumed). Run acp_status for live refs.",
                        boundary.canonical
                    ),
                });
            }

            let highest = highest_used_index(&state.message_refs);
            if boundary.numeric_id > highest {
                // #4521: clamping an overshooting endId down to the last visible ref avoids the
                // most common compress failure on long sessions ("fold up to now").
                if !is_start
                    && let Some((last_idx, last_ref)) = find_last_visible_ref(state, messages)
                {
                    return Ok(EndpointAnchor {
                        index: last_idx,
                        effective_ref: last_ref.clone(),
                        note: Some(format!(
                            "{label}=\"{}\" exceeds highest allocated ref — clamped to last visible ref {last_ref}.",
                            boundary.canonical
                        )),
                    });
                }
                let highest_label = index_to_ref(highest).unwrap_or_else(|| "none".to_string());
                return Err(BoundaryError {
                    kind: BoundaryErrorKind::Unknown,
                    message: format!(
                        "{label}=\"{}\" is above this session's highest allocated ref ({highest_label}). Run acp_status for current refs.",
                        boundary.canonical
                    ),
                });
            }

            Err(BoundaryError {
                kind: BoundaryErrorKind::Unknown,
                message: format!(
                    "{label}=\"{}\" does not exist in this session (sparse ref space). Run acp_status for current refs.",
                    boundary.canonical
                ),
            })
        }
        BoundaryKind::Block => {
            let Some(block) = state.block_by_id(&boundary.canonical) else {
                return Err(BoundaryError {
                    kind: BoundaryErrorKind::Unknown,
                    message: format!(
                        "{label}=\"{}\" does not exist in this session. Run acp_status for active blocks.",
                        boundary.canonical
                    ),
                });
            };
            if block.active
                && let Some(idx) = visible_block_anchor(block, index_by_id)
            {
                return Ok(EndpointAnchor {
                    index: idx,
                    effective_ref: block.block_id.clone(),
                    note: None,
                });
            }
            if let Some((owner_idx, owner_id)) =
                find_active_owner_anchor(state, &block.effective_message_ids, index_by_id)
            {
                return Ok(EndpointAnchor {
                    index: owner_idx,
                    effective_ref: owner_id.clone(),
                    note: Some(format!(
                        "{label}=\"{}\" was consumed by higher-tier block {owner_id} — anchored to {owner_id} instead.",
                        boundary.canonical
                    )),
                });
            }
            Err(BoundaryError {
                kind: BoundaryErrorKind::Consumed,
                message: format!(
                    "{label}=\"{}\" has no visible anchor in the current view.",
                    boundary.canonical
                ),
            })
        }
    }
}

fn find_active_owner_anchor(
    state: &CompressionState,
    raw_ids: &[String],
    index_by_id: &BTreeMap<String, usize>,
) -> Option<(usize, String)> {
    let needle: BTreeSet<&str> = raw_ids.iter().map(String::as_str).collect();
    for block in state.active_blocks() {
        if block
            .effective_message_ids
            .iter()
            .any(|id| needle.contains(id.as_str()))
            && let Some(idx) = visible_block_anchor(block, index_by_id)
        {
            return Some((idx, block.block_id.clone()));
        }
    }
    None
}

fn find_last_visible_ref(
    state: &CompressionState,
    messages: &[CoreMessage],
) -> Option<(usize, String)> {
    for (idx, msg) in messages.iter().enumerate().rev() {
        if let Some(reference) = state.message_refs.by_raw.get(&msg.id)
            && ref_to_index(reference).is_some()
        {
            return Some((idx, reference.clone()));
        }
    }
    None
}
