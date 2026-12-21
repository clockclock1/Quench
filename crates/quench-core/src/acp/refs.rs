//! Monotonic message ref ledger (`m00001`..`m9999999`) and `<acp>` tag rendering,
//! ported from `billion-context/kernel/src/refs.ts` and `render-refs.ts`.

use std::collections::BTreeMap;

use super::tokenize::{default_count_tokens, format_tokens_compact};
use super::types::{CompressionState, CoreContentType, CoreMessage, MessageRefMap, RenderStrategy};

/// Sentinel ref stored for messages excluded from numeric ref assignment.
pub const BLOCKED_REF: &str = "BLOCKED";

/// Minimum valid 1-based message ref index.
pub const MIN_REF_INDEX: u64 = 1;

/// Maximum valid message ref index (`m9999999`).
pub const MAX_REF_INDEX: u64 = 9_999_999;

/// Formats a 1-based message index as `"m00001"` (zero-padded to at least 5 digits).
pub fn index_to_ref(index: u64) -> Option<String> {
    if !(MIN_REF_INDEX..=MAX_REF_INDEX).contains(&index) {
        return None;
    }
    Some(format!("m{index:05}"))
}

/// Parses `"m00005"`, `"m5"`, or `"M00005"` into its 1-based numeric index.
pub fn ref_to_index(reference: &str) -> Option<u64> {
    let trimmed = reference.trim();
    let rest = trimmed
        .strip_prefix('m')
        .or_else(|| trimmed.strip_prefix('M'))?;
    if rest.is_empty() || rest.len() > 7 || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let idx = rest.parse::<u64>().ok()?;
    if (MIN_REF_INDEX..=MAX_REF_INDEX).contains(&idx) {
        Some(idx)
    } else {
        None
    }
}

/// Canonical display order for a pair of message refs (ascending numeric order).
pub fn ordered_ref_pair(start_ref: &str, end_ref: &str) -> (String, String) {
    match (ref_to_index(start_ref), ref_to_index(end_ref)) {
        (Some(a), Some(b)) if b < a => (end_ref.to_string(), start_ref.to_string()),
        _ => (start_ref.to_string(), end_ref.to_string()),
    }
}

/// Returns the highest numeric ref index ever allocated in `map`.
pub fn highest_used_index(map: &MessageRefMap) -> u64 {
    map.by_ref
        .keys()
        .filter_map(|k| ref_to_index(k))
        .max()
        .unwrap_or(0)
}

/// Looks up the ref for a raw message ID.
pub fn ref_for_raw<'a>(map: &'a MessageRefMap, raw_id: &str) -> Option<&'a str> {
    map.by_raw.get(raw_id).map(String::as_str)
}

/// Looks up the raw message ID for a padded or unpadded ref.
pub fn raw_for_ref<'a>(map: &'a MessageRefMap, reference: &str) -> Option<&'a str> {
    if let Some(raw) = map.by_ref.get(reference) {
        return Some(raw.as_str());
    }
    let idx = ref_to_index(reference)?;
    let padded = index_to_ref(idx)?;
    map.by_ref.get(&padded).map(String::as_str)
}

/// Assigns monotonic, never-reissued `mNNNNN` refs to every unmapped message in `messages`.
///
/// Messages matching `should_skip` (such as synthetic summaries or retrieval payloads) are
/// skipped cleanly. Messages matching `is_blocked` receive [`BLOCKED_REF`] until protection lifts.
pub fn assign_refs<S, B>(
    messages: &[CoreMessage],
    state: &mut CompressionState,
    should_skip: S,
    is_blocked: B,
) -> usize
where
    S: Fn(&CoreMessage) -> bool,
    B: Fn(&CoreMessage) -> bool,
{
    let mut cursor = state
        .next_ref_index
        .max(highest_used_index(&state.message_refs).saturating_add(1))
        .max(MIN_REF_INDEX);
    let mut newly_assigned = 0usize;

    for message in messages {
        if message.id.is_empty() || should_skip(message) {
            continue;
        }
        let blocked = is_blocked(message);
        if let Some(existing) = state.message_refs.by_raw.get(&message.id) {
            if existing == BLOCKED_REF && !blocked {
                // Migrate stale BLOCKED entry to a fresh numeric ref (never reusing old refs).
                state.message_refs.by_raw.remove(&message.id);
            } else {
                continue;
            }
        }
        if blocked {
            state
                .message_refs
                .by_raw
                .insert(message.id.clone(), BLOCKED_REF.to_string());
            continue;
        }
        while let Some(candidate) = index_to_ref(cursor) {
            cursor = cursor.saturating_add(1);
            if !state.message_refs.by_ref.contains_key(&candidate) {
                state
                    .message_refs
                    .by_raw
                    .insert(message.id.clone(), candidate.clone());
                state
                    .message_refs
                    .by_ref
                    .insert(candidate, message.id.clone());
                newly_assigned += 1;
                break;
            }
        }
    }

    state.next_ref_index = cursor;
    newly_assigned
}

/// Classifies the `type="..."` label rendered inside an `<acp>` tag.
pub fn classify_tag_type(message: &CoreMessage) -> String {
    if matches!(
        message.content_type,
        CoreContentType::ToolCall | CoreContentType::ToolResult
    ) {
        if let Some(name) = &message.tool_name
            && !name.is_empty()
        {
            return format!("tool:{name}");
        }
        return "tool".to_string();
    }
    message.content_type.as_str().to_string()
}

/// Formats one `<acp dir="req" tokens="..." type="...">mNNNNN</acp>` prefix tag.
pub fn format_acp_tag(reference: &str, tokens: usize, tag_type: &str) -> String {
    format!(
        "<acp dir=\"req\" tokens=\"{}\" type=\"{}\">{}</acp>",
        format_tokens_compact(tokens),
        tag_type,
        reference
    )
}

/// Strips a leading `<acp ...>ref</acp>\n?` tag matching `reference` for idempotent re-rendering.
pub fn strip_own_acp_tag<'a>(text: &'a str, reference: &str) -> &'a str {
    let Some(rest) = text.strip_prefix("<acp ") else {
        return text;
    };
    let Some(gt) = rest.find('>') else {
        return text;
    };
    let after_gt = &rest[gt + 1..];
    let expected_tail = format!("{reference}</acp>");
    let Some(body) = after_gt.strip_prefix(&expected_tail) else {
        return text;
    };
    body.strip_prefix('\n').unwrap_or(body)
}

/// Strips any `<acp ...>mNNNNN</acp>` metadata tags that a model accidentally echoed in prose.
pub fn strip_echoed_acp_tags(text: &str) -> String {
    if !text.contains("<acp ") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = text;
    while let Some(start) = cursor.find("<acp ") {
        out.push_str(&cursor[..start]);
        let tail = &cursor[start..];
        if let Some(close_idx) = tail.find("</acp>") {
            let candidate = &tail[..close_idx + "</acp>".len()];
            // Only strip genuine `<acp ...>mNNNNN</acp>` tags.
            if let Some(gt) = candidate.find('>') {
                let inner = &candidate[gt + 1..candidate.len() - "</acp>".len()];
                if ref_to_index(inner).is_some() {
                    let after = &tail[close_idx + "</acp>".len()..];
                    cursor = after.strip_prefix('\n').unwrap_or(after);
                    continue;
                }
            }
        }
        // Not a valid ACP tag; preserve `<acp ` verbatim and keep scanning.
        out.push_str("<acp ");
        cursor = &tail["<acp ".len()..];
    }
    out.push_str(cursor);
    out
}

/// Renders `<acp>` tags onto `messages` using first-render token snapshots stored in
/// `state.token_snapshot` so tags remain byte-stable for upstream prefix caching.
pub fn render_visible_refs_with_snapshot(
    messages: &[CoreMessage],
    state: &mut CompressionState,
    strategy: RenderStrategy,
) -> Vec<CoreMessage> {
    if strategy == RenderStrategy::None {
        return messages.to_vec();
    }
    let snapshot: &mut BTreeMap<String, usize> = &mut state.token_snapshot;
    let map = &state.message_refs;

    messages
        .iter()
        .map(|message| {
            let Some(reference) = ref_for_raw(map, &message.id) else {
                return message.clone();
            };
            if reference == BLOCKED_REF {
                return message.clone();
            }
            match strategy {
                RenderStrategy::None => return message.clone(),
                RenderStrategy::TextOnly if message.content_type != CoreContentType::Text => {
                    return message.clone();
                }
                RenderStrategy::TextPlusToolResult
                    if !matches!(
                        message.content_type,
                        CoreContentType::Text | CoreContentType::ToolResult
                    ) =>
                {
                    return message.clone();
                }
                _ => {}
            }

            let clean = strip_own_acp_tag(&message.text, reference);
            let text_tokens = *snapshot
                .entry(reference.to_string())
                .or_insert_with(|| default_count_tokens(clean));
            let total_tokens = text_tokens + message.thinking_tokens.unwrap_or(0);
            let tag_type = classify_tag_type(message);
            let prefix = format!("{}\n", format_acp_tag(reference, total_tokens, &tag_type));
            let mut next = message.clone();
            next.text = if clean.is_empty() {
                prefix
            } else {
                format!("{prefix}{clean}")
            };
            next
        })
        .collect()
}
