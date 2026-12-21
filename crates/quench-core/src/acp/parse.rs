//! Lenient parser for `compress` tool arguments ported from
//! `billion-context/kernel/src/parse-compress-input.ts`.
//!
//! Accepts every shape observed in production from frontier and local LLMs:
//! - Advertised line form: `"m00005–m00020 Auth refactor\n- summary...\nm00025–m00040 Tests\n..."`
//!   (supports `-`, `–`, `—`, `..`, `to`, single ref `m00005`, block refs `b1–b5`)
//! - JSON array of range objects (`[{ startId/startRef, endId/endRef, summary, topic? }]`)
//! - Stringified JSON array or fenced JSON (` ```json ... ``` `)
//! - Flat single-range object (`{ startId, endId, summary, topic? }` or `{ startId, endId, content }`)
//! - Single range object or `{ ranges: [...] }` nested inside `content`

use serde_json::Value;

use super::boundaries::parse_boundary;
use super::types::CompressRangeSpec;

/// Diagnostic classification of a `compress` argument parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompressParseKind {
    /// At least one valid range was extracted.
    Ok,
    /// Input was null or empty.
    EmptyInput,
    /// Input was neither an object nor a parseable string.
    NotObject,
    /// Object lacked `content` and flat range fields.
    MissingContent,
    /// `content` was not a valid line-form string, JSON array, or range object.
    ContentNotArray,
    /// No valid range entries survived validation.
    NoValidRanges,
}

/// Structured result of [`parse_compress_args`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCompressInput {
    /// Successfully parsed compression ranges.
    pub ranges: Vec<CompressRangeSpec>,
    /// Parse classification.
    pub kind: CompressParseKind,
    /// Number of dropped invalid items.
    pub invalid_items: usize,
    /// Human-readable reasons for dropped entries.
    pub invalid_reasons: Vec<String>,
}

/// Leniently parses a `compress` tool argument [`Value`] into [`CompressRangeSpec`] entries.
pub fn parse_compress_args(input: &Value, call_id: Option<&str>) -> ParsedCompressInput {
    match input {
        Value::Null => ParsedCompressInput {
            ranges: Vec::new(),
            kind: CompressParseKind::EmptyInput,
            invalid_items: 0,
            invalid_reasons: Vec::new(),
        },
        Value::String(raw) => parse_raw_string(raw, call_id),
        Value::Object(map) => parse_object_map(map, call_id),
        Value::Array(items) => validate_json_entries(items, None, call_id),
        _ => ParsedCompressInput {
            ranges: Vec::new(),
            kind: CompressParseKind::NotObject,
            invalid_items: 0,
            invalid_reasons: Vec::new(),
        },
    }
}

fn parse_raw_string(raw: &str, call_id: Option<&str>) -> ParsedCompressInput {
    let cleaned = strip_code_fence(raw.trim());
    if cleaned.is_empty() {
        return ParsedCompressInput {
            ranges: Vec::new(),
            kind: CompressParseKind::EmptyInput,
            invalid_items: 0,
            invalid_reasons: Vec::new(),
        };
    }
    if let Some(parsed) = try_parse_json_lenient(cleaned) {
        if let Value::String(inner) = parsed {
            return parse_raw_string(&inner, call_id);
        }
        return parse_compress_args(&parsed, call_id);
    }
    let line_ranges = parse_line_form(cleaned, None, call_id);
    if !line_ranges.is_empty() {
        return ParsedCompressInput {
            ranges: line_ranges,
            kind: CompressParseKind::Ok,
            invalid_items: 0,
            invalid_reasons: Vec::new(),
        };
    }
    ParsedCompressInput {
        ranges: Vec::new(),
        kind: CompressParseKind::NotObject,
        invalid_items: 1,
        invalid_reasons: vec![
            "could not parse compress arguments as JSON or line-form ranges".into(),
        ],
    }
}

fn parse_object_map(
    map: &serde_json::Map<String, Value>,
    call_id: Option<&str>,
) -> ParsedCompressInput {
    let top_topic = map
        .get("topic")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    // Handle `raw` wrapper produced by ToolCall::arguments_value() when raw JSON failed to parse.
    if map.len() == 1
        && let Some(Value::String(raw)) = map.get("raw")
    {
        return parse_raw_string(raw, call_id);
    }

    let Some(content) = map.get("content") else {
        // Fallback: `ranges` array or flat single-range object at top level.
        if let Some(Value::Array(items)) = map.get("ranges") {
            return validate_json_entries(items, top_topic.as_deref(), call_id);
        }
        if let Some(single) = validate_entry_object(map, top_topic.as_deref(), call_id) {
            return ParsedCompressInput {
                ranges: vec![single],
                kind: CompressParseKind::Ok,
                invalid_items: 0,
                invalid_reasons: Vec::new(),
            };
        }
        return ParsedCompressInput {
            ranges: Vec::new(),
            kind: CompressParseKind::MissingContent,
            invalid_items: 0,
            invalid_reasons: vec!["missing `content` field in compress arguments".into()],
        };
    };

    match content {
        Value::Array(items) => validate_json_entries(items, top_topic.as_deref(), call_id),
        Value::Object(inner) => {
            if let Some(Value::Array(nested)) = inner.get("ranges") {
                validate_json_entries(nested, top_topic.as_deref(), call_id)
            } else if let Some(single) = validate_entry_object(inner, top_topic.as_deref(), call_id)
            {
                ParsedCompressInput {
                    ranges: vec![single],
                    kind: CompressParseKind::Ok,
                    invalid_items: 0,
                    invalid_reasons: Vec::new(),
                }
            } else {
                ParsedCompressInput {
                    ranges: Vec::new(),
                    kind: CompressParseKind::NoValidRanges,
                    invalid_items: 1,
                    invalid_reasons: vec!["content object missing startRef/endRef/summary".into()],
                }
            }
        }
        Value::String(text) => {
            let trimmed = strip_code_fence(text.trim());
            if trimmed.is_empty() {
                return ParsedCompressInput {
                    ranges: Vec::new(),
                    kind: CompressParseKind::NoValidRanges,
                    invalid_items: 0,
                    invalid_reasons: vec!["content string is empty".into()],
                };
            }
            // 1. Try stringified JSON array or single range object.
            if let Some(parsed) = try_parse_json_lenient(trimmed) {
                match parsed {
                    Value::Array(items) => {
                        let out = validate_json_entries(&items, top_topic.as_deref(), call_id);
                        if !out.ranges.is_empty() {
                            return out;
                        }
                    }
                    Value::Object(obj) => {
                        if let Some(single) =
                            validate_entry_object(&obj, top_topic.as_deref(), call_id)
                        {
                            return ParsedCompressInput {
                                ranges: vec![single],
                                kind: CompressParseKind::Ok,
                                invalid_items: 0,
                                invalid_reasons: Vec::new(),
                            };
                        }
                    }
                    _ => {}
                }
            }

            // 2. Primary advertised format: line-form blocks ("m00005–m00020 topic\nsummary...").
            let line_ranges = parse_line_form(trimmed, top_topic.as_deref(), call_id);
            if !line_ranges.is_empty() {
                return ParsedCompressInput {
                    ranges: line_ranges,
                    kind: CompressParseKind::Ok,
                    invalid_items: 0,
                    invalid_reasons: Vec::new(),
                };
            }

            // 3. Flat single-range fallback: top-level startId/endId with `content` holding summary.
            let start = pick_str(
                map,
                &["startRef", "startId", "start_ref", "start_id", "messageId"],
            );
            let end = pick_str(map, &["endRef", "endId", "end_ref", "end_id", "messageId"]);
            if let (Some(start_ref), Some(end_ref)) = (start, end)
                && parse_boundary(start_ref).is_some()
                && parse_boundary(end_ref).is_some()
            {
                return ParsedCompressInput {
                    ranges: vec![CompressRangeSpec {
                        start_ref: start_ref.trim().to_string(),
                        end_ref: end_ref.trim().to_string(),
                        summary: trimmed.to_string(),
                        topic: top_topic,
                        compress_call_id: call_id.map(str::to_string),
                    }],
                    kind: CompressParseKind::Ok,
                    invalid_items: 0,
                    invalid_reasons: Vec::new(),
                };
            }

            ParsedCompressInput {
                ranges: Vec::new(),
                kind: CompressParseKind::ContentNotArray,
                invalid_items: 1,
                invalid_reasons: vec![
                    "content string has no valid 'mNNNNN–mNNNNN [topic]' or 'bN–bM [topic]' header lines"
                        .into(),
                ],
            }
        }
        _ => ParsedCompressInput {
            ranges: Vec::new(),
            kind: CompressParseKind::ContentNotArray,
            invalid_items: 1,
            invalid_reasons: vec!["content must be a string or array of range objects".into()],
        },
    }
}

fn validate_json_entries(
    items: &[Value],
    default_topic: Option<&str>,
    call_id: Option<&str>,
) -> ParsedCompressInput {
    let mut ranges = Vec::new();
    let mut invalid_items = 0usize;
    let mut invalid_reasons = Vec::new();

    for (idx, item) in items.iter().enumerate() {
        match item {
            Value::Object(obj) => {
                if let Some(spec) = validate_entry_object(obj, default_topic, call_id) {
                    ranges.push(spec);
                } else {
                    invalid_items += 1;
                    invalid_reasons.push(format!(
                        "[{idx}] missing valid startRef/endRef/summary fields"
                    ));
                }
            }
            Value::String(line_block) => {
                let parsed = parse_line_form(line_block, default_topic, call_id);
                if parsed.is_empty() {
                    invalid_items += 1;
                    invalid_reasons.push(format!("[{idx}] line entry had no valid ref header"));
                } else {
                    ranges.extend(parsed);
                }
            }
            _ => {
                invalid_items += 1;
                invalid_reasons.push(format!("[{idx}] unsupported entry type"));
            }
        }
    }

    let kind = if ranges.is_empty() {
        CompressParseKind::NoValidRanges
    } else {
        CompressParseKind::Ok
    };
    ParsedCompressInput {
        ranges,
        kind,
        invalid_items,
        invalid_reasons,
    }
}

fn validate_entry_object(
    obj: &serde_json::Map<String, Value>,
    default_topic: Option<&str>,
    call_id: Option<&str>,
) -> Option<CompressRangeSpec> {
    let start_ref = pick_str(
        obj,
        &["startRef", "startId", "start_ref", "start_id", "messageId"],
    )?;
    let end_ref = pick_str(obj, &["endRef", "endId", "end_ref", "end_id", "messageId"])?;
    let summary = pick_str(obj, &["summary", "text", "body"])?;
    if parse_boundary(start_ref).is_none() || parse_boundary(end_ref).is_none() {
        return None;
    }
    let summary_trimmed = summary.trim();
    if summary_trimmed.is_empty() {
        return None;
    }
    let topic = pick_str(obj, &["topic", "title"])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| default_topic.map(str::to_string));

    Some(CompressRangeSpec {
        start_ref: start_ref.trim().to_string(),
        end_ref: end_ref.trim().to_string(),
        summary: summary_trimmed.to_string(),
        topic,
        compress_call_id: call_id.map(str::to_string),
    })
}

fn pick_str<'a>(obj: &'a serde_json::Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(Value::as_str) {
            return Some(s);
        }
    }
    None
}

/// Parses one or more line-form compression blocks:
/// ```text
/// m00005–m00020 Auth refactor
/// - Updated token validator...
///
/// m00025–m00040 Tests
/// - Ran cargo test...
/// ```
pub fn parse_line_form(
    text: &str,
    default_topic: Option<&str>,
    call_id: Option<&str>,
) -> Vec<CompressRangeSpec> {
    struct PendingHeader {
        start_ref: String,
        end_ref: String,
        topic: Option<String>,
        body_lines: Vec<String>,
    }

    let mut blocks: Vec<PendingHeader> = Vec::new();
    for raw_line in text.lines() {
        if let Some((start_ref, end_ref, topic)) = parse_header_line(raw_line) {
            blocks.push(PendingHeader {
                start_ref,
                end_ref,
                topic,
                body_lines: Vec::new(),
            });
        } else if let Some(current) = blocks.last_mut() {
            current.body_lines.push(raw_line.to_string());
        }
    }

    blocks
        .into_iter()
        .filter_map(|block| {
            let summary = block.body_lines.join("\n").trim().to_string();
            if summary.is_empty() {
                return None;
            }
            Some(CompressRangeSpec {
                start_ref: block.start_ref,
                end_ref: block.end_ref,
                summary,
                topic: block.topic.or_else(|| default_topic.map(str::to_string)),
                compress_call_id: call_id.map(str::to_string),
            })
        })
        .collect()
}

/// Attempts to parse a line as a range header (`m00005–m00020 optional topic`, `b1–b5 topic`,
/// `## m00005-m00020: topic`, or single-ref `m00005 topic`).
fn parse_header_line(line: &str) -> Option<(String, String, Option<String>)> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Strip optional markdown heading/list markers (`## `, `- `, `* `, `[`).
    let stripped = trimmed
        .trim_start_matches('#')
        .trim_start()
        .trim_start_matches(['-', '*', '•'])
        .trim_start()
        .trim_start_matches('`')
        .trim_start_matches('[');

    let (first_ref, rest) = take_ref_prefix(stripped)?;
    // Must end at a separator, whitespace, closing bracket/backtick, or end of line.
    let rest = rest.trim_start_matches(['`', ']']);

    // Check for a range separator (`–`, `—`, `-`, `..`, `...`, `→`, `->`, ` to `).
    if let Some(after_sep) = strip_range_separator(rest) {
        let after_sep = after_sep.trim_start().trim_start_matches('`');
        let (second_ref, after_second) = take_ref_prefix(after_sep)?;
        let after_second = after_second
            .trim_start_matches(['`', ']'])
            .trim_start_matches([':', '—', '–', '-', '|'])
            .trim();
        let topic = (!after_second.is_empty()).then(|| after_second.to_string());
        return Some((first_ref, second_ref, topic));
    }

    // Single-ref header (`m00042 Optional topic` — must be at line start with optional topic).
    if rest.is_empty() || rest.starts_with(char::is_whitespace) || rest.starts_with(':') {
        let after = rest.trim_start_matches([':', '—', '–', '-', '|']).trim();
        // Avoid false positives on prose lines like "m00042 was edited because..."
        // Only treat a single-ref line as a header when the original line didn't look like prose.
        if after.split_whitespace().count() <= 8 {
            let topic = (!after.is_empty()).then(|| after.to_string());
            return Some((first_ref.clone(), first_ref, topic));
        }
    }
    None
}

/// Extracts a leading `mNNNNN` or `bN` ref token if immediately followed by a valid delimiter.
fn take_ref_prefix(input: &str) -> Option<(String, &str)> {
    let mut chars = input.char_indices();
    let (_, first) = chars.next()?;
    let prefix = match first {
        'm' | 'M' => 'm',
        'b' | 'B' => 'b',
        _ => return None,
    };
    let mut end = 1usize;
    let mut digits = 0usize;
    for (idx, ch) in chars {
        if ch.is_ascii_digit() {
            end = idx + ch.len_utf8();
            digits += 1;
        } else {
            break;
        }
    }
    if digits == 0 || (prefix == 'm' && digits > 7) || (prefix == 'b' && digits > 9) {
        return None;
    }
    let token = &input[..end];
    let rest = &input[end..];
    // Reject if immediately followed by alphanumeric/underscore (e.g. `m123abc`).
    if let Some(next_ch) = rest.chars().next()
        && (next_ch.is_alphanumeric() || next_ch == '_')
    {
        return None;
    }
    parse_boundary(token)?;
    Some((token.to_ascii_lowercase(), rest))
}

fn strip_range_separator(input: &str) -> Option<&str> {
    let trimmed = input.trim_start();
    for sep in ["...", "..", "->", "–", "—", "→", "-"] {
        if let Some(rest) = trimmed.strip_prefix(sep) {
            return Some(rest);
        }
    }
    if input.starts_with(char::is_whitespace)
        && let Some(rest) = trimmed
            .strip_prefix("to")
            .or_else(|| trimmed.strip_prefix("TO"))
        && rest.starts_with(char::is_whitespace)
    {
        return Some(rest);
    }
    None
}

fn strip_code_fence(s: &str) -> &str {
    let trimmed = s.trim();
    if let Some(rest) = trimmed.strip_prefix("```")
        && let Some(newline) = rest.find('\n')
    {
        let body = &rest[newline + 1..];
        if let Some(end) = body.rfind("```") {
            return body[..end].trim();
        }
    }
    trimmed
}

fn try_parse_json_lenient(s: &str) -> Option<Value> {
    if let Ok(val) = serde_json::from_str::<Value>(s) {
        return Some(val);
    }
    // Tolerate trailing commas before `]` or `}`.
    let repaired = strip_trailing_commas(s);
    serde_json::from_str::<Value>(&repaired).ok()
}

fn strip_trailing_commas(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut in_string = false;
    let mut escape = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = input[i..].chars().next().unwrap_or('\0');
        let len = ch.len_utf8();
        if in_string {
            out.push(ch);
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += len;
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            i += len;
            continue;
        }
        if ch == ',' {
            let lookahead = input[i + len..].trim_start();
            if lookahead.starts_with(']') || lookahead.starts_with('}') {
                i += len;
                continue;
            }
        }
        out.push(ch);
        i += len;
    }
    out
}
