//! Importing foreign agent transcripts into Quench session records.
//!
//! Quench stores sessions as line-delimited [`SessionRecord`] JSON. Other agents
//! store their own dialect: Claude Code writes `~/.claude/projects/<slug>/<id>.jsonl`,
//! Codex writes `~/.codex/sessions/**/rollout-*.jsonl`, and most chat exports are a
//! single `{"messages": [...]}` object. This module normalises all of them into the
//! one shape the kernel replays, so an imported conversation is
//! indistinguishable from a native one: `rebuild_conversation` can rebuild it and the
//! next provider request continues from it.
//!
//! Design rules:
//!
//! * **Never invent content.** A line that cannot be understood is counted in
//!   [`ImportedTranscript::skipped_lines`] instead of being guessed at.
//! * **Turn ids are assigned, not copied.** Foreign formats have no turn concept, so
//!   each user message opens a new turn and everything after it inherits that id.
//! * **No new dependencies.** ISO-8601 parsing is hand written (see
//!   [`parse_timestamp_ms`]) because the workspace deliberately keeps a small graph.
//!
//! Callers hand the result to [`SessionStore::import_transcript`], which writes the
//! records into a fresh session so the imported transcript never overwrites an
//! existing one.
use std::path::Path;

use serde_json::{Map, Value};

use crate::conversation::ToolCall;
use crate::error::CoreError;
use crate::session::{SessionId, SessionMeta, SessionRecord, SessionStore};
use crate::session::{now_ms, rebuild_conversation};

/// Longest title derived from a transcript's first user message.
pub const MAX_IMPORTED_TITLE_CHARS: usize = 60;

/// Which dialect a transcript was written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscriptFormat {
    /// Quench's own newline-delimited [`SessionRecord`] stream.
    Quench,
    /// Claude Code project transcripts.
    ClaudeCode,
    /// Codex rollout transcripts.
    Codex,
    /// `{"role": ..., "content": ...}` chat exports.
    Generic,
}

impl TranscriptFormat {
    /// Stable identifier used in metadata and UI labels.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Quench => "quench",
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Generic => "generic",
        }
    }
}

/// Records recovered from a foreign transcript.
#[derive(Debug, Clone)]
pub struct ImportedTranscript {
    /// Dialect the records were read from.
    pub format: TranscriptFormat,
    /// Normalised records, ready for [`SessionStore::import_session`].
    pub records: Vec<SessionRecord>,
    /// Lines that could not be understood and were dropped.
    pub skipped_lines: usize,
}

impl ImportedTranscript {
    /// True when nothing usable was found.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Suggested session title derived from the first user message.
    pub fn title(&self) -> Option<String> {
        transcript_title(&self.records)
    }
}

/// One normalised transcript entry before turn ids are assigned.
enum Entry {
    User {
        text: String,
        timestamp_ms: u64,
    },
    Assistant {
        text: String,
        tool_calls: Vec<ToolCall>,
        timestamp_ms: u64,
    },
    ToolResult {
        call_id: String,
        tool_name: String,
        output: String,
        is_error: bool,
        timestamp_ms: u64,
    },
}

/// Parses `raw` into normalised Quench records.
///
/// The dialect is detected from the payload, so callers do not have to know where
/// the file came from.
pub fn parse_transcript(raw: &str) -> ImportedTranscript {
    let format = sniff_format(raw);
    if format == TranscriptFormat::Quench {
        let mut records = Vec::new();
        let mut skipped_lines = 0;
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str::<SessionRecord>(line) {
                Ok(record) => records.push(record),
                Err(_) => skipped_lines += 1,
            }
        }
        if !records.is_empty() {
            return ImportedTranscript {
                format,
                records,
                skipped_lines,
            };
        }
    }

    let mut entries = Vec::new();
    let mut skipped_lines = 0;
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            skipped_lines += 1;
            continue;
        };
        let before = entries.len();
        collect_entries(&value, &mut entries);
        if entries.len() == before {
            skipped_lines += 1;
        }
    }

    ImportedTranscript {
        format,
        records: entries_into_records(entries),
        skipped_lines,
    }
}

/// Detects the transcript dialect, defaulting to [`TranscriptFormat::Generic`].
pub fn sniff_format(raw: &str) -> TranscriptFormat {
    let mut claude = false;
    let mut codex = false;
    let mut quench = false;
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.contains("session_meta") || line.contains("\"rollout\"") || line.contains("payload")
        {
            codex = true;
        }
        if line.contains("\"parentUuid\"") || line.contains("\"isSidechain\"") {
            claude = true;
        }
        if serde_json::from_str::<SessionRecord>(line).is_ok() {
            quench = true;
        }
    }
    if quench {
        return TranscriptFormat::Quench;
    }
    if claude {
        return TranscriptFormat::ClaudeCode;
    }
    if codex {
        return TranscriptFormat::Codex;
    }
    TranscriptFormat::Generic
}

/// Pulls every normalisable entry out of one parsed line.
fn collect_entries(value: &Value, out: &mut Vec<Entry>) {
    let Some(object) = value.as_object() else {
        // A bare array (or a `{"messages": [...]}` export) is unwrapped below.
        if let Some(items) = value.as_array() {
            for item in items {
                collect_entries(item, out);
            }
        }
        return;
    };

    let timestamp_ms = timestamp_of(object);

    if let Some(items) = object.get("messages").and_then(Value::as_array) {
        for item in items {
            collect_entries(item, out);
        }
        return;
    }

    // Codex wraps the interesting parts in `payload`.
    if let Some(payload) = object.get("payload").and_then(Value::as_object) {
        collect_entries(&Value::Object(payload.clone()), out);
        return;
    }

    // Claude Code nests a chat message under `message`.
    if let Some(message) = object.get("message").and_then(Value::as_object) {
        collect_message(message, timestamp_ms, out);
        return;
    }

    collect_message(object, timestamp_ms, out);
}

/// Normalises one `{"role": ..., "content": ...}` message object.
fn collect_message(message: &Map<String, Value>, timestamp_ms: u64, out: &mut Vec<Entry>) {
    let role = message
        .get("role")
        .and_then(Value::as_str)
        .or_else(|| message.get("type").and_then(Value::as_str))
        .unwrap_or_default()
        .to_ascii_lowercase();

    let content = message.get("content");
    let reasoning = message
        .get("reasoning_content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let _ = reasoning;

    match role.as_str() {
        "user" | "human" => {
            let mut text = String::new();
            collect_blocks(content, &mut text, None, out, timestamp_ms);
            if !text.trim().is_empty() {
                out.push(Entry::User {
                    text: text.trim().to_string(),
                    timestamp_ms,
                });
            }
        }
        "assistant" | "ai" | "bot" | "model" => {
            let mut text = String::new();
            let mut calls = Vec::new();
            collect_blocks(content, &mut text, Some(&mut calls), out, timestamp_ms);
            if let Some(extra) = message.get("tool_calls").and_then(Value::as_array) {
                for call in extra {
                    if let Some(call) = tool_call_from_openai(call) {
                        calls.push(call);
                    }
                }
            }
            if !text.trim().is_empty() || !calls.is_empty() {
                out.push(Entry::Assistant {
                    text: text.trim().to_string(),
                    tool_calls: calls,
                    timestamp_ms,
                });
            }
        }
        // A bare tool result line (`{"role":"tool", "content": ...}`).
        "tool" | "tool_result" | "function" => {
            let call_id = message
                .get("tool_call_id")
                .or_else(|| message.get("tool_use_id"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let mut text = String::new();
            collect_blocks(content, &mut text, None, out, timestamp_ms);
            let is_error = message
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            out.push(Entry::ToolResult {
                call_id,
                tool_name: message
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string(),
                output: text,
                is_error,
                timestamp_ms,
            });
        }
        _ => {}
    }
}

/// Splits a message `content` field (string or block array) into text and tool calls.
fn collect_blocks(
    content: Option<&Value>,
    text: &mut String,
    mut calls: Option<&mut Vec<ToolCall>>,
    out: &mut Vec<Entry>,
    timestamp_ms: u64,
) {
    let Some(content) = content else {
        return;
    };
    if let Some(raw) = content.as_str() {
        text.push_str(raw);
        return;
    }
    let Some(blocks) = content.as_array() else {
        return;
    };
    for block in blocks {
        let Some(block) = block.as_object() else {
            if let Some(raw) = block.as_str() {
                text.push_str(raw);
            }
            continue;
        };
        let kind = block
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "text" | "input_text" | "output_text" => {
                if let Some(part) = block.get("text").and_then(Value::as_str) {
                    text.push_str(part);
                }
            }
            "tool_use" | "tool_call" | "function_call" => {
                let id = block
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let name = block
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let arguments = block
                    .get("input")
                    .or_else(|| block.get("arguments"))
                    .map(|value| match value {
                        Value::String(raw) => raw.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_else(|| "{}".to_string());
                if let Some(calls) = calls.as_deref_mut()
                    && !name.is_empty()
                {
                    calls.push(ToolCall::new(id, name, arguments));
                }
            }
            "tool_result" | "function_call_output" => {
                let call_id = block
                    .get("tool_use_id")
                    .or_else(|| block.get("call_id"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let is_error = block
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut output = String::new();
                if let Some(inner) = block.get("content") {
                    collect_blocks(Some(inner), &mut output, None, out, timestamp_ms);
                } else if let Some(raw) = block.get("output").and_then(Value::as_str) {
                    output.push_str(raw);
                }
                out.push(Entry::ToolResult {
                    call_id,
                    tool_name: "tool".to_string(),
                    output,
                    is_error,
                    timestamp_ms,
                });
            }
            _ => {}
        }
    }
}

/// Reads an OpenAI tool call (`{"id":..,"function":{"name":..,"arguments":..}}`).
fn tool_call_from_openai(value: &Value) -> Option<ToolCall> {
    let object = value.as_object()?;
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let function = object.get("function").and_then(Value::as_object);
    let name = function
        .and_then(|function| function.get("name"))
        .and_then(Value::as_str)
        .or_else(|| object.get("name").and_then(Value::as_str))?;
    let arguments = function
        .and_then(|function| function.get("arguments"))
        .and_then(Value::as_str)
        .unwrap_or("{}")
        .to_string();
    Some(ToolCall::new(id, name, arguments))
}

/// Reads `timestamp` (ISO-8601 string or epoch milliseconds).
fn timestamp_of(object: &Map<String, Value>) -> u64 {
    for key in ["timestamp_ms", "timestamp", "created_at", "time", "ts"] {
        match object.get(key) {
            Some(Value::Number(number)) => {
                if let Some(value) = number.as_u64() {
                    // Anything below ~1973 is a seconds-based stamp.
                    return if value < 100_000_000_000 {
                        value.saturating_mul(1000)
                    } else {
                        value
                    };
                }
            }
            Some(Value::String(raw)) => {
                if let Some(ms) = parse_timestamp_ms(raw) {
                    return ms;
                }
            }
            _ => {}
        }
    }
    now_ms()
}

/// Parses an ISO-8601 timestamp into epoch milliseconds.
///
/// Accepts `YYYY-MM-DDTHH:MM:SS[.fff][Z|±HH:MM]` and `YYYY-MM-DD HH:MM:SS`.
/// Returns `None` for anything else, so callers fall back to the current clock.
pub fn parse_timestamp_ms(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    if raw.len() < 19 {
        return None;
    }
    let bytes = raw.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' && bytes[10] != b' ' {
        return None;
    }
    let year: i64 = raw.get(0..4)?.parse().ok()?;
    let month: i64 = raw.get(5..7)?.parse().ok()?;
    let day: i64 = raw.get(8..10)?.parse().ok()?;
    let hour: i64 = raw.get(11..13)?.parse().ok()?;
    let minute: i64 = raw.get(14..16)?.parse().ok()?;
    let second: i64 = raw.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut rest = &raw[19..];
    let mut millis: i64 = 0;
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits: String = fraction.chars().take_while(char::is_ascii_digit).collect();
        let parsed: i64 = digits.parse().ok()?;
        millis = match digits.len() {
            1 => parsed * 100,
            2 => parsed * 10,
            3 => parsed,
            len if len > 3 => parsed / 10_i64.pow((len as u32) - 3),
            _ => 0,
        };
        rest = &fraction[digits.len()..];
    }

    let offset_seconds: i64 = match rest {
        "" | "Z" | "z" | " UTC" | " GMT" => 0,
        other => {
            let other = other.trim_start();
            let sign = match other.as_bytes().first() {
                Some(b'+') => 1,
                Some(b'-') => -1,
                _ => return None,
            };
            let body = &other[1..];
            let (hours, minutes) = match body.len() {
                2 => (body.parse::<i64>().ok()?, 0),
                4 => (
                    body.get(0..2)?.parse::<i64>().ok()?,
                    body.get(2..4)?.parse::<i64>().ok()?,
                ),
                5 if body.as_bytes()[2] == b':' => (
                    body.get(0..2)?.parse::<i64>().ok()?,
                    body.get(3..5)?.parse::<i64>().ok()?,
                ),
                _ => return None,
            };
            sign * (hours * 3600 + minutes * 60)
        }
    };

    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second - offset_seconds;
    if seconds < 0 {
        return None;
    }
    Some((seconds as u64) * 1000 + millis as u64)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let shifted_month = (month + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Assigns turn ids and turns entries into [`SessionRecord`]s.
fn entries_into_records(entries: Vec<Entry>) -> Vec<SessionRecord> {
    let mut records = Vec::new();
    let mut turn_id = 0_u64;
    let mut call_names: Vec<(String, String)> = Vec::new();
    for entry in entries {
        match entry {
            Entry::User { text, timestamp_ms } => {
                turn_id = turn_id.saturating_add(1).max(1);
                records.push(SessionRecord::UserMessage {
                    timestamp_ms,
                    turn_id,
                    content: text,
                    images: Vec::new(),
                });
            }
            Entry::Assistant {
                text,
                tool_calls,
                timestamp_ms,
            } => {
                let turn = turn_id.max(1);
                for call in &tool_calls {
                    call_names.push((call.id.clone(), call.name.clone()));
                }
                records.push(SessionRecord::AssistantMessage {
                    timestamp_ms,
                    turn_id: turn,
                    content: text,
                    reasoning_content: None,
                    tool_calls: tool_calls.clone(),
                });
                for call in tool_calls {
                    records.push(SessionRecord::ToolCallRequested {
                        timestamp_ms,
                        turn_id: turn,
                        call_id: call.id,
                        tool_name: call.name,
                        arguments: arguments_value(&call.arguments),
                    });
                }
            }
            Entry::ToolResult {
                call_id,
                tool_name,
                output,
                is_error,
                timestamp_ms,
            } => {
                let name = call_names
                    .iter()
                    .rev()
                    .find(|(id, _)| id == &call_id)
                    .map(|(_, name)| name.clone())
                    .unwrap_or(tool_name);
                records.push(SessionRecord::ToolCallFinished {
                    timestamp_ms,
                    turn_id: turn_id.max(1),
                    call_id,
                    tool_name: name,
                    output,
                    is_error,
                });
            }
        }
    }
    records
}

/// Parses a raw argument string into JSON, falling back to a string value.
fn arguments_value(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_string()))
}

/// Shortens a first user message into a session title.
pub fn transcript_title(records: &[SessionRecord]) -> Option<String> {
    for record in records {
        let SessionRecord::UserMessage { content, .. } = record else {
            continue;
        };
        let line = content.lines().find(|line| !line.trim().is_empty())?;
        let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            continue;
        }
        return Some(clamp_title(&collapsed));
    }
    None
}

/// Truncates a title on a character boundary, appending an ellipsis.
fn clamp_title(text: &str) -> String {
    if text.chars().count() <= MAX_IMPORTED_TITLE_CHARS {
        return text.to_string();
    }
    let kept: String = text.chars().take(MAX_IMPORTED_TITLE_CHARS).collect();
    format!("{}…", kept.trim_end())
}

/// Writes an already-parsed transcript into a new session.
///
/// The imported session keeps `workspace` so the conversation resumes in the same
/// project, and the title falls back to the transcript's first user message.
pub fn import_transcript(
    store: &dyn SessionStore,
    workspace: &Path,
    model: &str,
    title: Option<&str>,
    transcript: &ImportedTranscript,
) -> Result<SessionMeta, CoreError> {
    if transcript.is_empty() {
        return Err(CoreError::Session(
            "the transcript contained no importable messages".to_string(),
        ));
    }
    let resolved_title = title
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string)
        .or_else(|| transcript.title())
        .unwrap_or_else(|| format!("Imported ({} format)", transcript.format.as_str()));
    let meta = SessionMeta::new(
        SessionId::generate(),
        resolved_title,
        workspace.to_string_lossy().to_string(),
        model.to_string(),
    );
    store.save_meta(&meta)?;
    for record in &transcript.records {
        store.append_record(&meta.id, record)?;
    }
    // Fail fast instead of handing the user a session that cannot be replayed.
    let stored = store.load_records(&meta.id)?;
    rebuild_conversation("", &stored);
    Ok(meta)
}

#[cfg(test)]
mod tests {
    use super::*;

    use tempfile::TempDir;

    use crate::session::FileSessionStore;

    fn claude_fixture() -> String {
        [
            r#"{"parentUuid":null,"isSidechain":false,"userType":"external","cwd":"/work","sessionId":"abc","type":"user","message":{"role":"user","content":"Fix the failing test"},"uuid":"u1","timestamp":"2025-03-01T10:00:00.000Z"}"#,
            r#"{"parentUuid":"u1","type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"I will run the suite."},{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"cargo test"}}]},"uuid":"u2","timestamp":"2025-03-01T10:00:05.000Z"}"#,
            r#"{"parentUuid":"u2","type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":[{"type":"text","text":"1 passed"}],"is_error":false}]},"uuid":"u3","timestamp":"2025-03-01T10:00:06.000Z"}"#,
            r#"{"parentUuid":"u3","type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"All green."}]},"uuid":"u4","timestamp":"2025-03-01T10:00:07.000Z"}"#,
        ]
        .join("\n")
    }

    #[test]
    fn claude_code_transcripts_become_replayable_records() {
        let transcript = parse_transcript(&claude_fixture());
        assert_eq!(transcript.format, TranscriptFormat::ClaudeCode);
        assert_eq!(transcript.skipped_lines, 0);
        assert_eq!(
            transcript.title().as_deref(),
            Some("Fix the failing test"),
            "the title comes from the first user message"
        );

        let records = &transcript.records;
        // user, assistant(+tool_calls), tool_call_requested, tool_call_finished, assistant.
        assert_eq!(records.len(), 5);
        assert!(matches!(
            records[0],
            SessionRecord::UserMessage { turn_id: 1, .. }
        ));
        match &records[1] {
            SessionRecord::AssistantMessage {
                turn_id,
                content,
                tool_calls,
                ..
            } => {
                assert_eq!(*turn_id, 1);
                assert_eq!(content, "I will run the suite.");
                assert_eq!(tool_calls.len(), 1);
                assert_eq!(tool_calls[0].name, "Bash");
            }
            other => panic!("expected an assistant message, got {other:?}"),
        }
        assert!(matches!(
            records[2],
            SessionRecord::ToolCallRequested { turn_id: 1, .. }
        ));
        match &records[3] {
            SessionRecord::ToolCallFinished {
                turn_id,
                call_id,
                tool_name,
                output,
                is_error,
                ..
            } => {
                assert_eq!(*turn_id, 1);
                assert_eq!(call_id, "toolu_1");
                assert_eq!(
                    tool_name, "Bash",
                    "the call name is recovered from the tool_use"
                );
                assert_eq!(output, "1 passed");
                assert!(!is_error);
            }
            other => panic!("expected a tool result, got {other:?}"),
        }
        assert_eq!(records[3].timestamp_ms(), 1_740_823_206_000);

        // Round trip: the normalised records replay into a valid conversation.
        let conversation = rebuild_conversation("[sys]", records);
        assert_eq!(
            conversation.len(),
            5,
            "system + user + assistant + tool + assistant"
        );
    }

    #[test]
    fn codex_rollouts_are_unwrapped_from_their_payload() {
        let raw = [
            r#"{"timestamp":"2025-05-02T09:00:00.000Z","type":"session_meta","payload":{"id":"s1","cwd":"/repo","originator":"codex_cli"}}"#,
            r#"{"timestamp":"2025-05-02T09:00:01.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Add a changelog entry"}]}}"#,
            r#"{"timestamp":"2025-05-02T09:00:02.000Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Done."}]}}"#,
        ]
        .join("\n");
        let transcript = parse_transcript(&raw);
        assert_eq!(transcript.format, TranscriptFormat::Codex);
        assert_eq!(transcript.title().as_deref(), Some("Add a changelog entry"));
        assert_eq!(transcript.records.len(), 2);
        assert!(matches!(
            transcript.records[1],
            SessionRecord::AssistantMessage { turn_id: 1, .. }
        ));
    }

    #[test]
    fn generic_chat_exports_and_openai_tool_calls_are_supported() {
        let raw = serde_json::json!({
            "messages": [
                {"role": "user", "content": "Count the words"},
                {"role": "assistant", "content": null, "tool_calls": [
                    {"id": "call_1", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":\"a.txt\"}"}}
                ]},
                {"role": "tool", "tool_call_id": "call_1", "content": "hello world"},
                {"role": "assistant", "content": "It has two words."}
            ]
        })
        .to_string();
        let transcript = parse_transcript(&raw);
        assert_eq!(transcript.format, TranscriptFormat::Generic);
        // user, assistant(+tool_calls), tool_call_requested, tool result, assistant.
        assert_eq!(transcript.records.len(), 5);
        match &transcript.records[1] {
            SessionRecord::AssistantMessage { tool_calls, .. } => {
                assert_eq!(tool_calls.len(), 1);
                assert_eq!(tool_calls[0].arguments, "{\"path\":\"a.txt\"}");
            }
            other => panic!("expected tool calls, got {other:?}"),
        }
        match &transcript.records[4] {
            SessionRecord::AssistantMessage {
                turn_id, content, ..
            } => {
                assert_eq!(*turn_id, 1, "one user message means one turn");
                assert_eq!(content, "It has two words.");
            }
            other => panic!("expected an assistant message, got {other:?}"),
        }
    }

    #[test]
    fn each_user_message_opens_a_new_turn() {
        let raw = [
            r#"{"role":"user","content":"first","timestamp":"2025-01-01T00:00:00Z"}"#,
            r#"{"role":"assistant","content":"one"}"#,
            r#"{"role":"user","content":"second","timestamp":"2025-01-01T00:01:00Z"}"#,
            r#"{"role":"assistant","content":"two"}"#,
        ]
        .join("\n");
        let transcript = parse_transcript(&raw);
        let turns: Vec<Option<u64>> = transcript
            .records
            .iter()
            .map(SessionRecord::turn_id)
            .collect();
        assert_eq!(turns, vec![Some(1), Some(1), Some(2), Some(2)]);
    }

    #[test]
    fn quench_transcripts_keep_their_own_turn_ids() {
        let records = [
            SessionRecord::UserMessage {
                timestamp_ms: 10,
                turn_id: 7,
                content: "resume me".into(),
                images: Vec::new(),
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 11,
                turn_id: 7,
                content: "resumed".into(),
                reasoning_content: None,
                tool_calls: Vec::new(),
            },
        ];
        let raw = records
            .iter()
            .map(|record| serde_json::to_string(record).expect("record json"))
            .collect::<Vec<_>>()
            .join("\n");
        let transcript = parse_transcript(&raw);
        assert_eq!(transcript.format, TranscriptFormat::Quench);
        assert_eq!(transcript.records.len(), 2);
        assert_eq!(transcript.records[0].turn_id(), Some(7));
    }

    #[test]
    fn unreadable_lines_are_counted_not_guessed() {
        let raw = [
            "not json at all",
            r#"{"role":"user","content":"keep me"}"#,
            r#"{"totally":"unknown shape"}"#,
            "",
        ]
        .join("\n");
        let transcript = parse_transcript(&raw);
        assert_eq!(transcript.records.len(), 1);
        assert_eq!(transcript.skipped_lines, 2);
    }

    #[test]
    fn iso_timestamps_are_parsed_with_offsets() {
        assert_eq!(
            parse_timestamp_ms("1970-01-01T00:00:00Z"),
            Some(0),
            "the epoch is the reference point"
        );
        assert_eq!(
            parse_timestamp_ms("2025-03-01T10:00:00.000Z"),
            Some(1_740_823_200_000)
        );
        assert_eq!(
            parse_timestamp_ms("2025-03-01T12:00:00+02:00"),
            Some(1_740_823_200_000),
            "a positive offset moves the instant back to UTC"
        );
        assert_eq!(
            parse_timestamp_ms("2025-03-01 10:00:00"),
            Some(1_740_823_200_000),
            "a space separator is accepted"
        );
        assert_eq!(parse_timestamp_ms("yesterday"), None);
        assert_eq!(parse_timestamp_ms("2025-13-01T00:00:00Z"), None);
    }

    #[test]
    fn importing_writes_a_fresh_playable_session() {
        let temp = TempDir::new().expect("temp dir");
        let store = FileSessionStore::open(temp.path()).expect("store");
        let transcript = parse_transcript(&claude_fixture());
        let meta = import_transcript(&store, Path::new("/work"), "test-model", None, &transcript)
            .expect("import");

        assert_eq!(meta.title, "Fix the failing test");
        assert_eq!(meta.workspace, std::path::PathBuf::from("/work"));
        assert_eq!(meta.model, "test-model");

        let reloaded = store.load_records(&meta.id).expect("records");
        assert_eq!(reloaded.len(), transcript.records.len());
        assert_eq!(store.list_sessions().expect("list").len(), 1);
    }

    #[test]
    fn importing_an_empty_transcript_is_an_error() {
        let temp = TempDir::new().expect("temp dir");
        let store = FileSessionStore::open(temp.path()).expect("store");
        let error = import_transcript(&store, Path::new("/work"), "m", None, &parse_transcript(""))
            .expect_err("empty transcripts must not create sessions");
        assert!(matches!(error, CoreError::Session(_)));
        assert!(store.list_sessions().expect("list").is_empty());
    }

    #[test]
    fn an_explicit_title_wins_over_the_transcript() {
        let temp = TempDir::new().expect("temp dir");
        let store = FileSessionStore::open(temp.path()).expect("store");
        let meta = import_transcript(
            &store,
            Path::new("/work"),
            "m",
            Some("  Custom name  "),
            &parse_transcript(&claude_fixture()),
        )
        .expect("import");
        assert_eq!(meta.title, "Custom name");
    }

    #[test]
    fn titles_are_single_line_and_character_bounded() {
        let long = "é".repeat(MAX_IMPORTED_TITLE_CHARS + 20);
        let records = vec![SessionRecord::UserMessage {
            timestamp_ms: 1,
            turn_id: 1,
            content: format!("\n\n   {long}   \nsecond line"),
            images: Vec::new(),
        }];
        let title = transcript_title(&records).expect("title");
        assert!(!title.contains('\n'));
        assert_eq!(title.chars().count(), MAX_IMPORTED_TITLE_CHARS + 1);
        assert!(title.ends_with('…'));
    }
}
