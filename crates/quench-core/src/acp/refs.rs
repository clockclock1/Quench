//! Monotonic message ref ledger (`m00001`..`m9999999`) and `<acp>` tag rendering,
//! ported from `billion-context/kernel/src/refs.ts` and `render-refs.ts`.

use std::collections::BTreeMap;

use super::tokenize::{default_count_tokens, format_tokens_compact};
use super::types::{
    CompressionState, CoreContentType, CoreMessage, CoreRole, MessageRefMap, RenderStrategy,
};

/// Maximum byte length of a single `<acp ...>...</acp>` tag buffered while streaming.
const MAX_STREAM_ACP_TAG_BYTES: usize = 256;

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

/// Returns `true` when `token` is a valid single ACP metadata ID (`m00001`, `b1`, or `BLOCKED`).
fn is_single_acp_token(token: &str) -> bool {
    if token.eq_ignore_ascii_case(BLOCKED_REF) || ref_to_index(token).is_some() {
        return true;
    }
    let rest = token.strip_prefix('b').or_else(|| token.strip_prefix('B'));
    matches!(
        rest,
        Some(digits)
            if !digits.is_empty()
                && digits.len() <= 7
                && digits.bytes().all(|b| b.is_ascii_digit())
    )
}

/// Returns `true` when `inner` inside `<acp ...>inner</acp>` is a genuine ACP ref, block ID,
/// `BLOCKED` sentinel, or range (`m00001–m00010`, `b1-b5`).
fn is_acp_tag_inner(inner: &str) -> bool {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return false;
    }
    if is_single_acp_token(trimmed) {
        return true;
    }
    for sep in ["..", "–", "—", "-"] {
        if let Some((a, b)) = trimmed.split_once(sep)
            && is_single_acp_token(a.trim())
            && is_single_acp_token(b.trim())
        {
            return true;
        }
    }
    false
}

/// If `s` starts with a genuine `<acp ...>...</acp>` or `<acp>...</acp>` metadata tag,
/// returns the byte length ending right after `</acp>`.
fn match_leading_acp_tag(s: &str) -> Option<usize> {
    let after_open = s.strip_prefix("<acp")?;
    let next_byte = *after_open.as_bytes().first()?;
    if next_byte != b'>' && !next_byte.is_ascii_whitespace() {
        return None;
    }
    let close_rel = after_open.find("</acp>")?;
    let gt_rel = after_open[..close_rel].find('>')?;
    let inner = &after_open[gt_rel + 1..close_rel];
    if is_acp_tag_inner(inner) {
        Some("<acp".len() + close_rel + "</acp>".len())
    } else {
        None
    }
}

/// If `s` starts with an echoed bracketed ACP metadata tag such as `[acp-retain m00050]`,
/// `[acp-keep m00012]`, or `[acp m00050]`, returns the byte length ending right after `]`.
///
/// Legitimate CCR offload placeholders (`[acp-stored #mNNNNN ...]`) are explicitly excluded.
fn match_leading_bracket_acp_tag(s: &str) -> Option<usize> {
    let after_open = s.strip_prefix("[acp")?;
    let close_rel = after_open.find(']')?;
    let inside = &after_open[..close_rel];
    if inside.is_empty() || inside.contains('\n') {
        return None;
    }

    let rest = if let Some(after_dash) = inside.strip_prefix('-') {
        let label_end = after_dash
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(after_dash.len());
        let label = &after_dash[..label_end];
        if label.is_empty()
            || label.len() > 24
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return None;
        }
        // Never strip real CCR storage placeholders.
        if label.eq_ignore_ascii_case("stored") {
            return None;
        }
        &after_dash[label_end..]
    } else if inside.starts_with(|c: char| c.is_ascii_whitespace()) {
        inside
    } else {
        return None;
    };

    let token = rest.trim().strip_prefix('#').unwrap_or(rest.trim());
    if is_acp_tag_inner(token) {
        Some("[acp".len() + close_rel + 1)
    } else {
        None
    }
}

/// Strips any `<acp ...>mNNNNN</acp>` (or `<acp>mNNNNN</acp>`, block ID, range) or echoed
/// bracketed `[acp-... mNNNNN]` (e.g. `[acp-retain m00050]`) metadata tags that a model
/// accidentally emitted in prose. Preserves legitimate `[acp-stored #mNNNNN ...]` placeholders.
pub fn strip_echoed_acp_tags(text: &str) -> String {
    if !text.contains("<acp") && !text.contains("[acp") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = text;
    while !cursor.is_empty() {
        let next_xml = cursor.find("<acp");
        let next_brk = cursor.find("[acp");
        let (pos, is_bracket) = match (next_xml, next_brk) {
            (None, None) => {
                out.push_str(cursor);
                break;
            }
            (Some(x), None) => (x, false),
            (None, Some(b)) => (b, true),
            (Some(x), Some(b)) => {
                if x <= b {
                    (x, false)
                } else {
                    (b, true)
                }
            }
        };
        if !is_bracket {
            out.push_str(&cursor[..pos]);
            let tail = &cursor[pos..];
            if let Some(tag_len) = match_leading_acp_tag(tail) {
                let after = &tail[tag_len..];
                cursor = after
                    .strip_prefix("\r\n")
                    .or_else(|| after.strip_prefix('\n'))
                    .unwrap_or(after);
                continue;
            }
            out.push_str("<acp");
            cursor = &tail["<acp".len()..];
        } else {
            out.push_str(&cursor[..pos]);
            let tail = &cursor[pos..];
            if let Some(tag_len) = match_leading_bracket_acp_tag(tail) {
                let after = &tail[tag_len..];
                cursor = after
                    .strip_prefix("\r\n")
                    .or_else(|| after.strip_prefix('\n'))
                    .or_else(|| after.strip_prefix(' '))
                    .unwrap_or(after);
                continue;
            }
            out.push_str("[acp");
            cursor = &tail["[acp".len()..];
        }
    }
    out
}

/// Incremental streaming filter that strips echoed `<acp ...>...</acp>` and bracketed
/// `[acp-... mNNNNN]` metadata tags from chunked LLM text deltas without adding latency
/// to ordinary prose.
#[derive(Debug, Default, Clone)]
pub struct AcpTagStreamFilter {
    /// Buffered bytes starting with `<` or `[` while a potential ACP tag is still incomplete.
    pending: String,
    /// When `true`, swallow one immediately following `\r\n` or `\n` right after a stripped tag.
    swallow_newline: bool,
    /// When `true`, also swallow one immediately following ASCII space after a bracketed tag.
    swallow_space: bool,
}

impl AcpTagStreamFilter {
    /// Creates an empty streaming filter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Consumes one streamed `delta` and returns the sanitized text safe to emit immediately.
    pub fn push(&mut self, delta: &str) -> String {
        if delta.is_empty() {
            return String::new();
        }
        if self.pending.is_empty()
            && !self.swallow_newline
            && !self.swallow_space
            && !delta.contains('<')
            && !delta.contains('[')
        {
            return delta.to_string();
        }

        let mut buf = std::mem::take(&mut self.pending);
        buf.push_str(delta);
        let mut out = String::with_capacity(buf.len());
        let mut rest = buf.as_str();

        loop {
            if self.swallow_newline || self.swallow_space {
                if rest.is_empty() {
                    break;
                }
                if rest == "\r" {
                    self.pending.push('\r');
                    break;
                }
                if let Some(after) = rest.strip_prefix("\r\n") {
                    self.swallow_newline = false;
                    self.swallow_space = false;
                    rest = after;
                } else if let Some(after) = rest.strip_prefix('\n') {
                    self.swallow_newline = false;
                    self.swallow_space = false;
                    rest = after;
                } else if self.swallow_space
                    && let Some(after) = rest.strip_prefix(' ')
                {
                    self.swallow_newline = false;
                    self.swallow_space = false;
                    rest = after;
                } else {
                    self.swallow_newline = false;
                    self.swallow_space = false;
                }
            }

            let next_lt = rest.find('<');
            let next_brk = rest.find('[');
            let (start, is_bracket) = match (next_lt, next_brk) {
                (None, None) => {
                    out.push_str(rest);
                    break;
                }
                (Some(l), None) => (l, false),
                (None, Some(b)) => (b, true),
                (Some(l), Some(b)) => {
                    if l <= b {
                        (l, false)
                    } else {
                        (b, true)
                    }
                }
            };
            out.push_str(&rest[..start]);
            let tail = &rest[start..];

            if !is_bracket {
                if tail.len() < 4 {
                    if "<acp".starts_with(tail) {
                        self.pending.push_str(tail);
                        break;
                    }
                    out.push('<');
                    rest = &tail[1..];
                    continue;
                }

                if !tail.starts_with("<acp") {
                    out.push('<');
                    rest = &tail[1..];
                    continue;
                }

                if tail.len() == 4 {
                    // Wait for the next character to distinguish `<acp>`/`<acp ` from `<acp-retrieved>`.
                    self.pending.push_str(tail);
                    break;
                }

                let fifth = tail.as_bytes()[4];
                if fifth != b'>' && !fifth.is_ascii_whitespace() {
                    out.push_str("<acp");
                    rest = &tail[4..];
                    continue;
                }

                if let Some(close_pos) = tail.find("</acp>") {
                    let end = close_pos + "</acp>".len();
                    if match_leading_acp_tag(&tail[..end]).is_some() {
                        rest = &tail[end..];
                        self.swallow_newline = true;
                        continue;
                    }
                    out.push_str("<acp");
                    rest = &tail[4..];
                    continue;
                }

                if tail.len() > MAX_STREAM_ACP_TAG_BYTES || tail.contains('\n') {
                    // Genuine `<acp>` tags are compact and single-line; never stall streaming.
                    out.push_str("<acp");
                    rest = &tail[4..];
                    continue;
                }

                self.pending.push_str(tail);
                break;
            }

            // Bracketed echoed metadata tag (`[acp-retain m00050]`, `[acp m00050]`, ...).
            if tail.len() < 4 {
                if "[acp".starts_with(tail) {
                    self.pending.push_str(tail);
                    break;
                }
                out.push('[');
                rest = &tail[1..];
                continue;
            }

            if !tail.starts_with("[acp") {
                out.push('[');
                rest = &tail[1..];
                continue;
            }

            if tail.len() == 4 {
                self.pending.push_str(tail);
                break;
            }

            let fifth = tail.as_bytes()[4];
            if fifth != b'-' && !fifth.is_ascii_whitespace() {
                out.push_str("[acp");
                rest = &tail[4..];
                continue;
            }

            if let Some(close_pos) = tail.find(']') {
                let end = close_pos + 1;
                if match_leading_bracket_acp_tag(&tail[..end]).is_some() {
                    rest = &tail[end..];
                    self.swallow_newline = true;
                    self.swallow_space = true;
                    continue;
                }
                out.push_str("[acp");
                rest = &tail[4..];
                continue;
            }

            if tail.len() > MAX_STREAM_ACP_TAG_BYTES || tail.contains('\n') {
                out.push_str("[acp");
                rest = &tail[4..];
                continue;
            }

            self.pending.push_str(tail);
            break;
        }

        out
    }

    /// Flushes any trailing buffered non-ACP text when the stream finishes.
    pub fn finish(&mut self) -> String {
        self.swallow_newline = false;
        self.swallow_space = false;
        std::mem::take(&mut self.pending)
    }
}

/// Renders `<acp>` tags onto `messages` using first-render token snapshots stored in
/// `state.token_snapshot` so tags remain byte-stable for upstream prefix caching.
///
/// Assistant turns are intentionally left untagged: prefixing prior assistant messages with
/// `<acp ...>mNNNNN</acp>` strongly biases autoregressive models to echo the tag or refer to
/// themselves by message ref (`m00001`). Assistant messages still receive monotonic refs in
/// `state.message_refs` so `compress`, `acp_status`, nudges, and `prune` cover them seamlessly.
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
            if message.role == CoreRole::Assistant {
                return message.clone();
            }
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
