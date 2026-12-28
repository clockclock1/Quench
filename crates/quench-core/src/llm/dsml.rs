//! Streaming detector and parser for leaked DeepSeek DSML tool-call markup.
//!
//! Some OpenAI-compatible gateways wrapping DeepSeek models occasionally leak
//! internal DSML markup directly into `delta.content` text instead of emitting
//! structured `delta.tool_calls`, for example:
//!
//! ```text
//! < | | DSML | | calls> < | | DSML | | invoke name="read_file">
//!   < | | DSML | | parameter name="path" string="true">Cargo.toml</ | | DSML | | parameter>
//! </ | | DSML | | invoke> </ | | DSML | | calls>
//! ```
//!
//! [`DsmlStreamFilter`] intercepts only well-formed container tags outside
//! Markdown code spans/fences, suppresses raw markup from visible output, and
//! converts complete blocks into standard [`ToolCall`] values.

use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value};

use crate::conversation::ToolCall;

const MAX_PREFIX_BYTES: usize = 64;
const MAX_DSML_BLOCK_BYTES: usize = 256 * 1024;
const CONTAINER_TAGS: &[&str] = &["calls", "function_calls"];

static NEXT_DSML_CALL_ID: AtomicU64 = AtomicU64::new(1);

fn next_call_id() -> String {
    let n = NEXT_DSML_CALL_ID.fetch_add(1, Ordering::Relaxed);
    format!("dsml_{n}")
}

/// Output produced by pushing one text delta through [`DsmlStreamFilter`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DsmlChunk {
    /// Text safe to display to the user immediately.
    pub visible: String,
    /// Structured tool calls recovered from complete DSML blocks.
    pub calls: Vec<ToolCall>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FilterState {
    Normal,
    /// Buffering a `<...` sequence that is still a possible prefix of a DSML opening tag.
    MaybeOpen {
        buf: String,
    },
    /// Buffering inside a matched `<...DSML...calls>` / `<...DSML...function_calls>` block.
    InBlock {
        tag: &'static str,
        buf: String,
    },
}

/// Incremental filter that separates leaked DSML tool-call blocks from normal text.
#[derive(Debug, Clone)]
pub struct DsmlStreamFilter {
    state: FilterState,
    at_line_start: bool,
    in_fence: bool,
    fence_ticks: usize,
    pending_fence_ticks: usize,
    in_inline_code: bool,
    inline_ticks: usize,
}

impl Default for DsmlStreamFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl DsmlStreamFilter {
    /// Creates an empty filter ready to process streamed text deltas.
    pub fn new() -> Self {
        Self {
            state: FilterState::Normal,
            at_line_start: true,
            in_fence: false,
            fence_ticks: 0,
            pending_fence_ticks: 0,
            in_inline_code: false,
            inline_ticks: 0,
        }
    }

    /// Feeds one streamed text delta and returns user-visible text plus any recovered tool calls.
    pub fn push(&mut self, delta: &str) -> DsmlChunk {
        let mut out = DsmlChunk::default();
        for ch in delta.chars() {
            self.push_char(ch, &mut out);
        }
        out
    }

    /// Flushes any incomplete buffered sequence at end of stream so text is never silently dropped.
    pub fn finish(&mut self) -> String {
        match std::mem::replace(&mut self.state, FilterState::Normal) {
            FilterState::Normal => String::new(),
            FilterState::MaybeOpen { buf } | FilterState::InBlock { buf, .. } => buf,
        }
    }

    fn push_char(&mut self, ch: char, out: &mut DsmlChunk) {
        match &mut self.state {
            FilterState::Normal => {
                if ch == '<' && !self.in_fence && !self.in_inline_code {
                    self.flush_pending_fence();
                    self.state = FilterState::MaybeOpen {
                        buf: String::from('<'),
                    };
                    return;
                }
                self.advance_markdown(ch);
                out.visible.push(ch);
            }
            FilterState::MaybeOpen { buf } => {
                buf.push(ch);
                if let Some((tag, consumed)) = match_open_dsml_tag(buf, CONTAINER_TAGS)
                    && consumed == buf.len()
                {
                    let captured = std::mem::take(buf);
                    self.state = FilterState::InBlock { tag, buf: captured };
                    return;
                }
                if buf.len() <= MAX_PREFIX_BYTES && is_open_dsml_prefix(buf, CONTAINER_TAGS) {
                    return;
                }
                let flushed = std::mem::take(buf);
                self.state = FilterState::Normal;
                for c in flushed.chars() {
                    self.advance_markdown(c);
                    out.visible.push(c);
                }
            }
            FilterState::InBlock { tag, buf } => {
                buf.push(ch);
                let tag_name = *tag;
                if ch == '>' && ends_with_close_dsml_tag(buf, tag_name) {
                    let block = std::mem::take(buf);
                    self.state = FilterState::Normal;
                    match parse_dsml_block(&block, tag_name) {
                        Ok(calls) if !calls.is_empty() => out.calls.extend(calls),
                        _ => {
                            for c in block.chars() {
                                self.advance_markdown(c);
                                out.visible.push(c);
                            }
                        }
                    }
                    return;
                }
                if buf.len() >= MAX_DSML_BLOCK_BYTES {
                    let flushed = std::mem::take(buf);
                    self.state = FilterState::Normal;
                    for c in flushed.chars() {
                        self.advance_markdown(c);
                        out.visible.push(c);
                    }
                }
            }
        }
    }

    fn flush_pending_fence(&mut self) {
        if self.pending_fence_ticks > 0 {
            let count = self.pending_fence_ticks;
            self.pending_fence_ticks = 0;
            if count >= 3 {
                if !self.in_fence {
                    self.in_fence = true;
                    self.fence_ticks = count;
                    self.in_inline_code = false;
                    self.inline_ticks = 0;
                } else if count >= self.fence_ticks {
                    self.in_fence = false;
                    self.fence_ticks = 0;
                }
            } else if !self.in_fence {
                self.toggle_inline_ticks(count);
            }
        }
    }

    fn toggle_inline_ticks(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        if !self.in_inline_code {
            self.in_inline_code = true;
            self.inline_ticks = count;
        } else if count == self.inline_ticks {
            self.in_inline_code = false;
            self.inline_ticks = 0;
        }
    }

    fn advance_markdown(&mut self, ch: char) {
        if ch == '\n' {
            self.flush_pending_fence();
            self.at_line_start = true;
            self.in_inline_code = false;
            self.inline_ticks = 0;
            return;
        }
        if self.at_line_start {
            if ch == '`' {
                self.pending_fence_ticks += 1;
                return;
            }
            if self.pending_fence_ticks > 0 {
                self.flush_pending_fence();
                self.at_line_start = false;
            } else if ch == ' ' || ch == '\t' || ch == '\r' {
                return;
            } else {
                self.at_line_start = false;
            }
        }
        if !self.in_fence && ch == '`' {
            self.toggle_inline_ticks(1);
        }
    }
}

fn is_bar(ch: char) -> bool {
    ch == '|' || ch == '｜'
}

fn skip_ws(s: &str, pos: usize) -> usize {
    for (off, ch) in s[pos..].char_indices() {
        if !ch.is_ascii_whitespace() {
            return pos + off;
        }
    }
    s.len()
}

/// Checks if `s` begins with a DSML marker prefix: `<` (or `</`) + optional ws + 1..=2 bars
/// + optional ws + `DSML` + optional ws + 1..=2 bars + optional ws.
///
/// Returns `Some(byte_offset_after_marker)` if matched completely.
fn consume_dsml_prefix(s: &str, closing: bool) -> Option<usize> {
    let mut pos = if closing && s.starts_with("</") {
        2
    } else if !closing && s.starts_with('<') {
        1
    } else {
        return None;
    };
    pos = skip_ws(s, pos);
    pos = consume_bars(s, pos)?;
    pos = skip_ws(s, pos);
    if !s[pos..].starts_with("DSML") {
        return None;
    }
    pos += 4;
    pos = skip_ws(s, pos);
    pos = consume_bars(s, pos)?;
    pos = skip_ws(s, pos);
    Some(pos)
}

fn consume_bars(s: &str, mut pos: usize) -> Option<usize> {
    let mut count = 0usize;
    while count < 2 {
        let probe = if count == 0 { pos } else { skip_ws(s, pos) };
        let Some(ch) = s[probe..].chars().next() else {
            break;
        };
        if is_bar(ch) {
            pos = probe + ch.len_utf8();
            count += 1;
        } else {
            break;
        }
    }
    (count >= 1).then_some(pos)
}

/// Returns `true` when `s` could still grow into `<...DSML...calls>` or `<...DSML...function_calls>`.
fn is_open_dsml_prefix(s: &str, allowed_tags: &[&str]) -> bool {
    let Some(rest) = s.strip_prefix('<') else {
        return false;
    };
    let mut chars = rest.chars().peekable();
    while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
        chars.next();
    }
    if chars.peek().is_none() {
        return true;
    }
    // 1..=2 bar characters with optional spaces between them
    let mut bars = 0usize;
    while bars < 2 {
        if chars.peek().is_some_and(|c| is_bar(*c)) {
            chars.next();
            bars += 1;
            while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
                chars.next();
            }
        } else {
            break;
        }
    }
    if bars == 0 {
        return false;
    }
    if chars.peek().is_none() {
        return true;
    }
    let after_bars: String = chars.collect();
    if "DSML".starts_with(&after_bars) {
        return true;
    }
    let Some(after_dsml) = after_bars.strip_prefix("DSML") else {
        return false;
    };
    let mut chars = after_dsml.chars().peekable();
    while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
        chars.next();
    }
    if chars.peek().is_none() {
        return true;
    }
    let mut bars2 = 0usize;
    while bars2 < 2 {
        if chars.peek().is_some_and(|c| is_bar(*c)) {
            chars.next();
            bars2 += 1;
            while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
                chars.next();
            }
        } else {
            break;
        }
    }
    if bars2 == 0 {
        return false;
    }
    if chars.peek().is_none() {
        return true;
    }
    let tail: String = chars.collect();
    if allowed_tags.iter().any(|t| t.starts_with(&tail)) {
        return true;
    }
    allowed_tags.iter().any(|t| {
        tail.strip_prefix(t)
            .is_some_and(|after| after.chars().all(|c| c.is_ascii_whitespace()))
    })
}

fn match_open_dsml_tag<'a>(s: &str, allowed_tags: &[&'a str]) -> Option<(&'a str, usize)> {
    let start = consume_dsml_prefix(s, false)?;
    for &tag in allowed_tags {
        if let Some(after_name) = s[start..].strip_prefix(tag) {
            let mut pos = start + tag.len();
            if after_name.is_empty() {
                continue;
            }
            pos = skip_ws(s, pos);
            if s[pos..].starts_with('>') {
                return Some((tag, pos + 1));
            }
        }
    }
    None
}

fn ends_with_close_dsml_tag(s: &str, tag: &str) -> bool {
    let Some(lt) = s.rfind("</") else {
        return false;
    };
    let candidate = &s[lt..];
    let Some(start) = consume_dsml_prefix(candidate, true) else {
        return false;
    };
    let Some(after) = candidate[start..].strip_prefix(tag) else {
        return false;
    };
    let trimmed = after.trim_start();
    trimmed == ">"
}

fn find_next_dsml_tag<'a>(
    s: &'a str,
    from: usize,
    closing: bool,
    tag_name: &str,
) -> Option<(usize, usize, &'a str, bool)> {
    let needle = if closing { "</" } else { "<" };
    let mut cursor = from;
    while let Some(rel) = s[cursor..].find(needle) {
        let abs = cursor + rel;
        let slice = &s[abs..];
        if let Some(after_marker) = consume_dsml_prefix(slice, closing)
            && let Some(after_name) = slice[after_marker..].strip_prefix(tag_name)
        {
            let valid_boundary = after_name
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_whitespace() || c == '>' || c == '/');
            if valid_boundary && let Some(gt) = find_tag_close_gt(after_name) {
                let raw_attrs = &after_name[..gt];
                let self_closing = !closing && raw_attrs.trim_end().ends_with('/');
                let attrs = if self_closing {
                    raw_attrs.trim_end().trim_end_matches('/').trim()
                } else {
                    raw_attrs.trim()
                };
                let end = abs + after_marker + tag_name.len() + gt + 1;
                return Some((abs, end, attrs, self_closing));
            }
        }
        cursor = abs + needle.len();
    }
    None
}

fn find_tag_close_gt(s: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (idx, ch) in s.char_indices() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '>' => return Some(idx),
            None => {}
        }
    }
    None
}

fn parse_attr(attrs: &str, target: &str) -> Option<String> {
    let mut pos = 0usize;
    while pos < attrs.len() {
        pos = skip_ws(attrs, pos);
        if pos >= attrs.len() {
            break;
        }
        let key_start = pos;
        while pos < attrs.len() {
            let ch = attrs[pos..].chars().next()?;
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                pos += ch.len_utf8();
            } else {
                break;
            }
        }
        let key = &attrs[key_start..pos];
        if key.is_empty() {
            break;
        }
        pos = skip_ws(attrs, pos);
        if !attrs[pos..].starts_with('=') {
            continue;
        }
        pos += 1;
        pos = skip_ws(attrs, pos);
        let quote = attrs[pos..].chars().next()?;
        if quote != '"' && quote != '\'' {
            break;
        }
        pos += quote.len_utf8();
        let val_start = pos;
        let rel_end = attrs[pos..].find(quote)?;
        let val = &attrs[val_start..pos + rel_end];
        pos += rel_end + quote.len_utf8();
        if key == target {
            return Some(val.to_owned());
        }
    }
    None
}

/// Parses a complete DSML container block (`<...DSML...calls>...</...DSML...calls>`) into tool calls.
fn parse_dsml_block(block: &str, container_tag: &str) -> Result<Vec<ToolCall>, ()> {
    let (_, body_start) = match_open_dsml_tag(block, &[container_tag]).ok_or(())?;
    let lt_close = block.rfind("</").ok_or(())?;
    if lt_close < body_start || !ends_with_close_dsml_tag(&block[lt_close..], container_tag) {
        return Err(());
    }
    let body = &block[body_start..lt_close];
    let mut calls = Vec::new();
    let mut cursor = 0usize;

    while let Some((_open_start, open_end, attrs, self_closing)) =
        find_next_dsml_tag(body, cursor, false, "invoke")
    {
        let name = parse_attr(attrs, "name").ok_or(())?;
        let trimmed_name = name.trim();
        if trimmed_name.is_empty() {
            return Err(());
        }
        let (inner, next_cursor) = if self_closing {
            ("", open_end)
        } else {
            let (close_start, close_end, _, _) =
                find_next_dsml_tag(body, open_end, true, "invoke").ok_or(())?;
            (&body[open_end..close_start], close_end)
        };
        let args = parse_dsml_parameters(inner)?;
        let json_args = serde_json::to_string(&Value::Object(args)).map_err(|_| ())?;
        calls.push(ToolCall::new(next_call_id(), trimmed_name, json_args));
        cursor = next_cursor;
    }

    if calls.is_empty() {
        return Err(());
    }
    Ok(calls)
}

fn parse_dsml_parameters(inner: &str) -> Result<Map<String, Value>, ()> {
    let mut map = Map::new();
    let mut cursor = 0usize;
    while let Some((_open_start, open_end, attrs, self_closing)) =
        find_next_dsml_tag(inner, cursor, false, "parameter")
    {
        let name = parse_attr(attrs, "name").ok_or(())?;
        let key = name.trim();
        if key.is_empty() {
            return Err(());
        }
        let is_string = parse_attr(attrs, "string")
            .map(|v| !v.trim().eq_ignore_ascii_case("false"))
            .unwrap_or(true);
        let (raw_val, next_cursor) = if self_closing {
            ("", open_end)
        } else {
            let (close_start, close_end, _, _) =
                find_next_dsml_tag(inner, open_end, true, "parameter").ok_or(())?;
            (&inner[open_end..close_start], close_end)
        };
        let value = if is_string {
            Value::String(raw_val.to_owned())
        } else {
            serde_json::from_str::<Value>(raw_val.trim())
                .unwrap_or_else(|_| Value::String(raw_val.to_owned()))
        };
        map.insert(key.to_owned(), value);
        cursor = next_cursor;
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_spaced_dsml_tool_search_across_streaming_chunks() {
        let raw = r#"< | | DSML | | calls> < | | DSML | | invoke name="ToolSearch"> < | | DSML | | parameter name="tool_names" string="false">["computer_driver_status", "list_windows", "ui_tree", "screenshot", "click", "type_text", "press_key"]</ | | DSML | | parameter> </ | | DSML | | invoke> </ | | DSML | | calls>"#;
        let mut filter = DsmlStreamFilter::new();
        let mut visible = String::new();
        let mut calls = Vec::new();
        // Feed 1 char at a time to stress streaming prefix detection.
        for ch in raw.chars() {
            let mut buf = [0u8; 4];
            let chunk = filter.push(ch.encode_utf8(&mut buf));
            visible.push_str(&chunk.visible);
            calls.extend(chunk.calls);
        }
        visible.push_str(&filter.finish());
        assert!(
            visible.is_empty(),
            "expected markup suppressed, got: {visible:?}"
        );
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "ToolSearch");
        assert!(calls[0].id.starts_with("dsml_"));
        assert_eq!(
            calls[0].arguments_value(),
            json!({
                "tool_names": [
                    "computer_driver_status",
                    "list_windows",
                    "ui_tree",
                    "screenshot",
                    "click",
                    "type_text",
                    "press_key"
                ]
            })
        );
    }

    #[test]
    fn parses_fullwidth_and_compact_variants_with_string_and_typed_params() {
        let raw = "Sure, checking.\n<｜DSML｜function_calls><｜DSML｜invoke name=\"read_file\"><｜DSML｜parameter name=\"path\" string=\"true\">Cargo.toml</｜DSML｜parameter><｜DSML｜parameter name=\"start_line\" string=\"false\">10</｜DSML｜parameter></｜DSML｜invoke><｜DSML｜invoke name=\"list_windows\" /></｜DSML｜function_calls>";
        let mut filter = DsmlStreamFilter::new();
        let chunk = filter.push(raw);
        let tail = filter.finish();
        assert_eq!(format!("{}{tail}", chunk.visible), "Sure, checking.\n");
        assert_eq!(chunk.calls.len(), 2);
        assert_eq!(chunk.calls[0].name, "read_file");
        assert_eq!(
            chunk.calls[0].arguments_value(),
            json!({"path": "Cargo.toml", "start_line": 10})
        );
        assert_eq!(chunk.calls[1].name, "list_windows");
        assert_eq!(chunk.calls[1].arguments_value(), json!({}));
    }

    #[test]
    fn ignores_dsml_inside_markdown_code_and_passes_normal_angles() {
        let fence = "Example:\n```text\n<|DSML|calls><|DSML|invoke name=\"run_command\"></|DSML|invoke></|DSML|calls>\n```\n";
        let inline = "Inline `< | | DSML | | calls>< | | DSML | | invoke name=\"read_file\"></ | | DSML | | invoke></ | | DSML | | calls>` end.\n";
        let math = "if a < b && Vec<String>::new() && <|endoftext|>";
        let mut filter = DsmlStreamFilter::new();
        let mut visible = String::new();
        let mut calls = Vec::new();
        for piece in [fence, inline, math] {
            let chunk = filter.push(piece);
            visible.push_str(&chunk.visible);
            calls.extend(chunk.calls);
        }
        visible.push_str(&filter.finish());
        assert!(calls.is_empty(), "must not execute DSML inside code");
        assert_eq!(visible, format!("{fence}{inline}{math}"));
    }

    #[test]
    fn preserves_string_type_when_string_attr_is_true_or_omitted() {
        let raw = r#"<|DSML|calls><|DSML|invoke name="write_file"><|DSML|parameter name="content" string="true">123</|DSML|parameter><|DSML|parameter name="flag">true</|DSML|parameter></|DSML|invoke></|DSML|calls>"#;
        let mut filter = DsmlStreamFilter::new();
        let chunk = filter.push(raw);
        assert_eq!(chunk.calls.len(), 1);
        assert_eq!(
            chunk.calls[0].arguments_value(),
            json!({"content": "123", "flag": "true"})
        );
    }

    #[test]
    fn unclosed_or_empty_dsml_block_flushes_raw_text() {
        let unclosed = "<|DSML|calls><|DSML|invoke name=\"read_file\">";
        let mut f1 = DsmlStreamFilter::new();
        let c1 = f1.push(unclosed);
        assert!(c1.calls.is_empty());
        assert_eq!(format!("{}{}", c1.visible, f1.finish()), unclosed);

        let empty = "<|DSML|calls></|DSML|calls>";
        let mut f2 = DsmlStreamFilter::new();
        let c2 = f2.push(empty);
        assert!(c2.calls.is_empty());
        assert_eq!(format!("{}{}", c2.visible, f2.finish()), empty);
    }

    #[test]
    fn parses_doubled_fullwidth_bar_multiple_read_file_calls() {
        let raw = "<｜｜DSML｜｜ calls> <｜｜DSML｜｜ invoke name=\"read_file\"> <｜｜DSML｜｜ parameter name=\"path\" string=\"true\">frontend/src/router/index.js</｜｜DSML｜｜ parameter> </｜｜DSML｜｜ invoke> <｜｜DSML｜｜ invoke name=\"read_file\"> <｜｜DSML｜｜ parameter name=\"path\" string=\"true\">frontend/package.json</｜｜DSML｜｜ parameter> </｜｜DSML｜｜ invoke> </｜｜DSML｜｜ calls>";
        let mut filter = DsmlStreamFilter::new();
        let chunk = filter.push(raw);
        let tail = filter.finish();
        assert!(format!("{}{tail}", chunk.visible).is_empty());
        assert_eq!(chunk.calls.len(), 2);
        assert_eq!(chunk.calls[0].name, "read_file");
        assert_eq!(
            chunk.calls[0].arguments_value(),
            json!({"path": "frontend/src/router/index.js"})
        );
        assert_eq!(chunk.calls[1].name, "read_file");
        assert_eq!(
            chunk.calls[1].arguments_value(),
            json!({"path": "frontend/package.json"})
        );
    }
}
