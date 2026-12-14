//! Importing foreign agent transcripts into Quench session records.
//!
//! Quench stores sessions as line-delimited [`SessionRecord`] JSON. Other agents
//! store their own dialect: Claude Code writes `~/.claude/projects/<slug>/<id>.jsonl`,
//! Codex writes `~/.codex/sessions/**/rollout-*.jsonl`, Pi-Desktop appends branch entries
//! to `<agentDir>/sessions/**/*.jsonl`, OpenCode keeps a `role` beside a `parts` array, and
//! most chat exports are a single `{"messages": [...]}` object. This module normalises
//! every one of them into the shape the kernel replays, so an imported conversation is
//! indistinguishable from a native one: [`rebuild_conversation`] can rebuild it and the
//! next provider request continues from it.
//!
//! Design rules:
//!
//! * **Never invent content.** A line that cannot be understood is counted in
//!   [`ImportedTranscript::skipped_lines`] instead of being guessed at. The Pi and OpenCode
//!   readers classify every line by its own record kind, so their metadata entries are not
//!   counted as unreadable input.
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
    /// Pi-Desktop branch transcripts (`{"type": "message", "parentId": ...}` lines).
    Pi,
    /// OpenCode session storage and export JSON (`role` plus `parts`).
    OpenCode,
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
            Self::Pi => "pi",
            Self::OpenCode => "opencode",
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

    // Pi and OpenCode records are structural (branch pointers and part arrays), so
    // they get dedicated readers instead of the generic `role`/`content` heuristic.
    // Those readers classify every line by its own record kind, so lines that carry
    // no conversation text (session headers, model changes, ...) are metadata rather
    // than unreadable input: `skipped_lines` stays 0 for them.
    let dedicated = match format {
        TranscriptFormat::Pi => Some(parse_pi_transcript(raw)),
        TranscriptFormat::OpenCode => Some(parse_opencode_transcript(raw)),
        TranscriptFormat::Quench
        | TranscriptFormat::ClaudeCode
        | TranscriptFormat::Codex
        | TranscriptFormat::Generic => None,
    };
    if let Some(records) = dedicated {
        return ImportedTranscript {
            format,
            records,
            skipped_lines: 0,
        };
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
///
/// Quench is checked first and wins outright: its sessions are line-delimited JSON too,
/// so a foreign detector must never claim a native stream.
pub fn sniff_format(raw: &str) -> TranscriptFormat {
    let mut claude = false;
    let mut codex = false;
    let mut quench = false;
    let mut pi = false;
    let mut opencode = false;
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
        if (!pi || !opencode)
            && looks_structural(line)
            && let Ok(Value::Object(object)) = serde_json::from_str::<Value>(line)
        {
            pi = pi || is_pi_entry(&object);
            opencode = opencode || is_opencode_message(&object);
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
    if pi {
        return TranscriptFormat::Pi;
    }
    if opencode {
        return TranscriptFormat::OpenCode;
    }
    TranscriptFormat::Generic
}

/// Cheap pre-filter so that only plausible Pi/OpenCode lines are parsed a second time.
fn looks_structural(line: &str) -> bool {
    line.contains("\"parentId\"")
        || line.contains("\"customType\"")
        || line.contains("\"toolResult\"")
        || line.contains("\"parts\"")
        || (line.contains("\"type\"") && line.contains("\"cwd\""))
}

/// True when `object` is a Pi-Desktop session header or one of its branch entries.
///
/// Pi writes `{"type":"session","version":3,"cwd":...}` as the first line and then branch
/// entries that carry their position as `parentId`:
/// `{"type":"message","id":...,"parentId":...,"timestamp":"<ISO-8601>","message":{...}}`,
/// alongside metadata entries such as `model_change`, `thinking_level_change`, `custom`,
/// `label` and `compaction`. Message roles are `user`, `assistant` and `toolResult`.
fn is_pi_entry(object: &Map<String, Value>) -> bool {
    match object.get("type").and_then(Value::as_str) {
        Some("session") => object.contains_key("version") && object.contains_key("cwd"),
        Some(_) => object.contains_key("parentId"),
        None => message_role(object) == Some("toolResult"),
    }
}

/// Role of the chat message nested under `message`, when the line has one.
fn message_role(object: &Map<String, Value>) -> Option<&str> {
    object
        .get("message")
        .and_then(Value::as_object)?
        .get("role")?
        .as_str()
}

/// True when `object` is an OpenCode message carrying a `parts` array.
///
/// OpenCode keeps the role on the message and the content in parts, so `parts` next to a
/// `role` (or next to an export `info` block) is the fingerprint.
fn is_opencode_message(object: &Map<String, Value>) -> bool {
    if object.get("parts").and_then(Value::as_array).is_some()
        && (object.contains_key("role") || object.contains_key("info"))
    {
        return true;
    }
    object
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|messages| {
            messages.iter().any(|message| {
                let parts = message.as_object().and_then(|object| object.get("parts"));
                parts.and_then(Value::as_array).is_some()
            })
        })
}

/// Parses a Pi-Desktop session file (`<agentDir>/sessions/**/*.jsonl`).
///
/// Only `message` entries carry conversation text, so the session header and the metadata
/// entries (`model_change`, `thinking_level_change`, `label`, `custom`, `compaction`,
/// `branch_summary`, ...) are dropped instead of being reported as unreadable lines.
/// Assistant tool calls ride in the content array as
/// `{"type":"toolCall","id","name","arguments"}` and their results arrive as a separate
/// `toolResult` message keyed by `toolCallId`/`toolName`/`isError`.
fn parse_pi_transcript(raw: &str) -> Vec<SessionRecord> {
    let mut entries = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(Value::Object(object)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(message) = object.get("message").and_then(Value::as_object) else {
            continue;
        };
        let timestamp_ms = pi_timestamp(&object, message);
        collect_pi_message(message, timestamp_ms, &mut entries);
    }
    entries_into_records(entries)
}

/// Normalises one Pi `message` object (`user`, `assistant` or `toolResult`).
fn collect_pi_message(message: &Map<String, Value>, timestamp_ms: u64, out: &mut Vec<Entry>) {
    let role = message
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match role {
        "user" => {
            let text = text_of_content(message.get("content"));
            if !text.trim().is_empty() {
                out.push(Entry::User {
                    text: text.trim().to_string(),
                    timestamp_ms,
                });
            }
        }
        "assistant" => {
            let text = text_of_content(message.get("content"));
            let mut calls = Vec::new();
            for block in message
                .get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(block) = block.as_object() else {
                    continue;
                };
                if block.get("type").and_then(Value::as_str) != Some("toolCall") {
                    continue;
                }
                let Some(name) = block.get("name").and_then(Value::as_str) else {
                    continue;
                };
                if name.is_empty() {
                    continue;
                }
                let id = block.get("id").and_then(Value::as_str).unwrap_or_default();
                let arguments = block
                    .get("arguments")
                    .map(arguments_string)
                    .unwrap_or_else(|| "{}".to_string());
                calls.push(ToolCall::new(id.to_string(), name.to_string(), arguments));
            }
            if !text.trim().is_empty() || !calls.is_empty() {
                out.push(Entry::Assistant {
                    text: text.trim().to_string(),
                    tool_calls: calls,
                    timestamp_ms,
                });
            }
        }
        "toolResult" => {
            let call_id = message
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let output = text_of_content(message.get("content"));
            // An empty result that also lost its call id has nothing left to import, but a
            // result with a call id is kept so the call/result pairing stays replayable.
            if output.trim().is_empty() && call_id.is_empty() {
                return;
            }
            out.push(Entry::ToolResult {
                call_id,
                tool_name: message
                    .get("toolName")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string(),
                output,
                is_error: message
                    .get("isError")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                timestamp_ms,
            });
        }
        _ => {}
    }
}

/// Parses an OpenCode session into normalised Quench records.
///
/// OpenCode stores message info and parts as separate files on disk, so there is no single
/// canonical document to read; this reader accepts the shapes those files (and their
/// exports) use in practice:
///
/// * one message per JSON object/line: `{"id","role","sessionID","time":{"created":...},
///   "parts":[{"type":"text","text":...}]}`
/// * an export wrapper: `{"messages":[{"info":{...},"parts":[...]}]}`, or a bare array of
///   message objects
/// * the loose `{"role","content"}` pair as a last resort
///
/// Text parts, assistant `tool` parts (`{"type":"tool","callID","tool","state":{...}}`) and
/// their `state.output` are preserved; `reasoning`, `step-start`, `snapshot` and `patch`
/// parts carry no conversation text and are dropped.
fn parse_opencode_transcript(raw: &str) -> Vec<SessionRecord> {
    let mut entries = Vec::new();
    if let Ok(value) = serde_json::from_str::<Value>(raw) {
        collect_opencode(&value, &mut entries);
    }
    if entries.is_empty() {
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Ok(value) = serde_json::from_str::<Value>(line) {
                collect_opencode(&value, &mut entries);
            }
        }
    }
    entries_into_records(entries)
}

/// Walks one parsed OpenCode value and appends the messages it contains.
fn collect_opencode(value: &Value, out: &mut Vec<Entry>) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_opencode(item, out);
            }
        }
        Value::Object(object) => {
            if let Some(items) = object.get("messages").and_then(Value::as_array) {
                for item in items {
                    collect_opencode(item, out);
                }
                return;
            }
            // An export item keeps the role in `info` next to the `parts`.
            let message = match object.get("info").and_then(Value::as_object) {
                Some(info) => {
                    let mut merged = info.clone();
                    if let Some(parts) = object.get("parts") {
                        merged.insert("parts".to_string(), parts.clone());
                    }
                    merged
                }
                None => object.clone(),
            };
            if message.contains_key("parts") || message.contains_key("role") {
                collect_opencode_message(&message, out);
            }
        }
        _ => {}
    }
}

/// Normalises one OpenCode message (`role` plus `parts`) into an entry.
fn collect_opencode_message(message: &Map<String, Value>, out: &mut Vec<Entry>) {
    let role = message
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let timestamp_ms = opencode_timestamp(message);
    let parts = message.get("parts").and_then(Value::as_array);
    let text = match parts {
        Some(parts) => opencode_parts_text(parts),
        None => text_of_content(message.get("content")),
    };
    match role.as_str() {
        "user" | "human" => {
            if !text.trim().is_empty() {
                out.push(Entry::User {
                    text: text.trim().to_string(),
                    timestamp_ms,
                });
            }
        }
        "assistant" | "ai" | "model" => {
            let mut calls = Vec::new();
            let mut results = Vec::new();
            for part in parts.into_iter().flatten() {
                let Some(part) = part.as_object() else {
                    continue;
                };
                if part.get("type").and_then(Value::as_str) != Some("tool") {
                    continue;
                }
                let Some(state) = part.get("state").and_then(Value::as_object) else {
                    continue;
                };
                let name = part
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if name.is_empty() {
                    continue;
                }
                let call_id = part
                    .get("callID")
                    .or_else(|| part.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let arguments = state
                    .get("input")
                    .map(arguments_string)
                    .unwrap_or_else(|| "{}".to_string());
                calls.push(ToolCall::new(call_id.clone(), name.clone(), arguments));
                let status = state
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if status != "completed" && status != "error" {
                    continue;
                }
                let output = state
                    .get("output")
                    .and_then(Value::as_str)
                    .or_else(|| state.get("error").and_then(Value::as_str))
                    .unwrap_or_default()
                    .to_string();
                results.push(Entry::ToolResult {
                    call_id,
                    tool_name: name,
                    output,
                    is_error: status == "error",
                    timestamp_ms,
                });
            }
            // OpenAI-style `tool_calls` still show up in exported sessions.
            for call in message
                .get("tool_calls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(call) = tool_call_from_openai(call) {
                    calls.push(call);
                }
            }
            if !text.trim().is_empty() || !calls.is_empty() {
                out.push(Entry::Assistant {
                    text: text.trim().to_string(),
                    tool_calls: calls,
                    timestamp_ms,
                });
            }
            out.extend(results);
        }
        _ => {}
    }
}

/// Joins the `text` parts of an OpenCode message.
fn opencode_parts_text(parts: &[Value]) -> String {
    let mut pieces = Vec::new();
    for part in parts {
        if let Some(raw) = part.as_str() {
            pieces.push(raw.to_string());
            continue;
        }
        let Some(part) = part.as_object() else {
            continue;
        };
        if part.get("type").and_then(Value::as_str) != Some("text") {
            continue;
        }
        if let Some(text) = part.get("text").and_then(Value::as_str) {
            pieces.push(text.to_string());
        }
    }
    pieces.join("\n")
}

/// Joins the text of a `content` field that is either a string or a block array.
fn text_of_content(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(raw)) => raw.clone(),
        Some(Value::Array(blocks)) => {
            let mut pieces = Vec::new();
            for block in blocks {
                if let Some(raw) = block.as_str() {
                    pieces.push(raw.to_string());
                    continue;
                }
                let Some(block) = block.as_object() else {
                    continue;
                };
                let kind = block
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !matches!(kind, "text" | "input_text" | "output_text") {
                    continue;
                }
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    pieces.push(text.to_string());
                }
            }
            pieces.join("\n")
        }
        _ => String::new(),
    }
}

/// Renders a JSON argument value in the string form [`ToolCall`] stores.
fn arguments_string(value: &Value) -> String {
    match value {
        Value::String(raw) => raw.clone(),
        other => other.to_string(),
    }
}

/// Reads a Pi entry timestamp: the ISO-8601 `timestamp` first, then the numeric one.
fn pi_timestamp(entry: &Map<String, Value>, message: &Map<String, Value>) -> u64 {
    if let Some(raw) = entry.get("timestamp").and_then(Value::as_str)
        && let Some(ms) = parse_timestamp_ms(raw)
    {
        return ms;
    }
    entry
        .get("timestamp")
        .and_then(Value::as_u64)
        .or_else(|| message.get("timestamp").and_then(Value::as_u64))
        .map(normalize_epoch_ms)
        .unwrap_or_else(now_ms)
}

/// Reads an OpenCode `time.created`/`time.completed` epoch stamp.
fn opencode_timestamp(message: &Map<String, Value>) -> u64 {
    if let Some(time) = message.get("time").and_then(Value::as_object) {
        for key in ["created", "completed", "updated"] {
            if let Some(value) = time.get(key).and_then(Value::as_u64) {
                return normalize_epoch_ms(value);
            }
        }
    }
    timestamp_of(message)
}

/// Normalises an epoch stamp to milliseconds (anything before ~1973 is seconds).
fn normalize_epoch_ms(value: u64) -> u64 {
    if value < 100_000_000_000 {
        value.saturating_mul(1000)
    } else {
        value
    }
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
                    return normalize_epoch_ms(value);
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

    /// A Pi-Desktop session file as `~/.pi/agent/sessions` stores it: a `session` header, a
    /// `model_change` metadata entry, then branch entries whose `message` objects carry
    /// `text`/`thinking`/`toolCall` blocks and one `toolResult` reply.
    fn pi_fixture() -> String {
        [
            r#"{"type":"session","version":3,"id":"pi-1","timestamp":"2025-03-01T10:00:00.000Z","cwd":"/work"}"#,
            r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2025-03-01T10:00:01.000Z","message":{"role":"user","content":[{"type":"text","text":"Fix the failing test"}],"timestamp":1740823201000}}"#,
            r#"{"type":"model_change","id":"m1","parentId":"u1","timestamp":"2025-03-01T10:00:02.000Z","provider":"anthropic","modelId":"claude-sonnet"}"#,
            r#"{"type":"message","id":"a1","parentId":"m1","timestamp":"2025-03-01T10:00:03.000Z","message":{"role":"assistant","content":[{"type":"thinking","thinking":"look first"},{"type":"text","text":"I will run the suite."},{"type":"toolCall","id":"call_1","name":"Bash","arguments":{"command":"cargo test"}}],"stopReason":"toolUse","timestamp":1740823203000}}"#,
            r#"{"type":"message","id":"r1","parentId":"a1","timestamp":"2025-03-01T10:00:04.000Z","message":{"role":"toolResult","toolCallId":"call_1","toolName":"Bash","content":[{"type":"text","text":"1 passed"}],"isError":false,"timestamp":1740823204000}}"#,
            r#"{"type":"message","id":"a2","parentId":"r1","timestamp":"2025-03-01T10:00:05.000Z","message":{"role":"assistant","content":[{"type":"text","text":"All green."}],"stopReason":"stop","timestamp":1740823205000}}"#,
        ]
        .join("\n")
    }

    /// OpenCode storage JSON: the role sits on the message and the content in `parts`, with
    /// tool activity flattened into a `tool` part carrying its `state`.
    fn opencode_fixture() -> String {
        [
            r#"{"id":"msg_1","sessionID":"ses_1","role":"user","time":{"created":1740823200000},"parts":[{"id":"prt_1","type":"text","text":"Count the words"}]}"#,
            r#"{"id":"msg_2","sessionID":"ses_1","role":"assistant","time":{"created":1740823200500},"parts":[{"id":"prt_2","type":"text","text":"Reading the file."},{"id":"prt_3","type":"tool","callID":"call_9","tool":"read","state":{"status":"completed","input":{"path":"a.txt"},"output":"hello world"}}]}"#,
            r#"{"id":"msg_3","sessionID":"ses_1","role":"assistant","time":{"created":1740823201000},"parts":[{"id":"prt_4","type":"text","text":"It has two words."}]}"#,
        ]
        .join("\n")
    }

    #[test]
    fn native_quench_records_are_never_sniffed_as_pi_or_opencode() {
        let records = [
            SessionRecord::UserMessage {
                timestamp_ms: 10,
                turn_id: 1,
                // A native record may quote foreign field names inside its own text.
                content: r#"a quoted fragment {"parentId":null,"parts":[{"type":"text"}]}"#.into(),
                images: Vec::new(),
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 11,
                turn_id: 1,
                content: "starting".into(),
                reasoning_content: None,
                tool_calls: vec![ToolCall::new("call_1", "read_file", "{}")],
            },
            SessionRecord::ToolCallRequested {
                timestamp_ms: 12,
                turn_id: 1,
                call_id: "call_1".into(),
                tool_name: "read_file".into(),
                arguments: serde_json::json!({"path": "a.txt"}),
            },
            SessionRecord::ToolCallFinished {
                timestamp_ms: 13,
                turn_id: 1,
                call_id: "call_1".into(),
                tool_name: "read_file".into(),
                output: "done".into(),
                is_error: false,
            },
        ];
        let raw = records
            .iter()
            .map(|record| serde_json::to_string(record).expect("record json"))
            .collect::<Vec<_>>()
            .join("\n");

        assert_eq!(sniff_format(&raw), TranscriptFormat::Quench);
        let transcript = parse_transcript(&raw);
        assert_eq!(transcript.format, TranscriptFormat::Quench);
        assert_eq!(transcript.records.len(), 4);
        assert_eq!(transcript.records[0].turn_id(), Some(1));
        assert!(parse_pi_transcript(&raw).is_empty());
        assert!(parse_opencode_transcript(&raw).is_empty());
    }

    #[test]
    fn pi_messages_tool_calls_and_results_are_imported() {
        let raw = pi_fixture();
        let transcript = parse_transcript(&raw);
        assert_eq!(transcript.format, TranscriptFormat::Pi);
        assert_eq!(transcript.format.as_str(), "pi");
        assert_eq!(transcript.title().as_deref(), Some("Fix the failing test"));
        // user, assistant(+tool_calls), tool_call_requested, tool_call_finished, assistant.
        assert_eq!(transcript.records.len(), 5);
        assert_eq!(parse_pi_transcript(&raw).len(), 5);

        assert!(matches!(
            transcript.records[0],
            SessionRecord::UserMessage { turn_id: 1, .. }
        ));
        match &transcript.records[1] {
            SessionRecord::AssistantMessage {
                turn_id,
                content,
                tool_calls,
                ..
            } => {
                assert_eq!(*turn_id, 1);
                assert_eq!(content, "I will run the suite.");
                assert_eq!(tool_calls.len(), 1);
                assert_eq!(tool_calls[0].id, "call_1");
                assert_eq!(tool_calls[0].name, "Bash");
                assert_eq!(tool_calls[0].arguments, r#"{"command":"cargo test"}"#);
            }
            other => panic!("expected an assistant message, got {other:?}"),
        }
        assert!(matches!(
            transcript.records[2],
            SessionRecord::ToolCallRequested { turn_id: 1, .. }
        ));
        match &transcript.records[3] {
            SessionRecord::ToolCallFinished {
                turn_id,
                call_id,
                tool_name,
                output,
                is_error,
                ..
            } => {
                assert_eq!(*turn_id, 1);
                assert_eq!(call_id, "call_1");
                assert_eq!(tool_name, "Bash", "the result inherits the call name");
                assert_eq!(output, "1 passed");
                assert!(!is_error);
            }
            other => panic!("expected a tool result, got {other:?}"),
        }
        match &transcript.records[4] {
            SessionRecord::AssistantMessage { content, .. } => assert_eq!(content, "All green."),
            other => panic!("expected a closing assistant message, got {other:?}"),
        }
        assert_eq!(
            rebuild_conversation("[sys]", &transcript.records).len(),
            5,
            "the import replays as system + user + assistant + tool + assistant"
        );
    }

    #[test]
    fn opencode_parts_and_tool_state_are_imported() {
        let raw = opencode_fixture();
        let transcript = parse_transcript(&raw);
        assert_eq!(transcript.format, TranscriptFormat::OpenCode);
        assert_eq!(transcript.format.as_str(), "opencode");
        assert_eq!(transcript.title().as_deref(), Some("Count the words"));
        assert_eq!(transcript.records.len(), 5);
        assert_eq!(parse_opencode_transcript(&raw).len(), 5);

        match &transcript.records[1] {
            SessionRecord::AssistantMessage {
                content,
                tool_calls,
                ..
            } => {
                assert_eq!(content, "Reading the file.");
                assert_eq!(tool_calls.len(), 1);
                assert_eq!(tool_calls[0].id, "call_9");
                assert_eq!(tool_calls[0].name, "read");
                assert_eq!(tool_calls[0].arguments, r#"{"path":"a.txt"}"#);
            }
            other => panic!("expected an assistant message, got {other:?}"),
        }
        match &transcript.records[3] {
            SessionRecord::ToolCallFinished {
                output,
                tool_name,
                is_error,
                ..
            } => {
                assert_eq!(output, "hello world");
                assert_eq!(tool_name, "read");
                assert!(!is_error);
            }
            other => panic!("expected a tool result, got {other:?}"),
        }
        match &transcript.records[4] {
            SessionRecord::AssistantMessage {
                content, turn_id, ..
            } => {
                assert_eq!(content, "It has two words.");
                assert_eq!(*turn_id, 1, "one user message means one turn");
            }
            other => panic!("expected a closing assistant message, got {other:?}"),
        }

        // The export wrapper (`{"messages":[{"info":..., "parts":[...]}]}`) reads the same way.
        let export = serde_json::json!({
            "session": {"id": "ses_1"},
            "messages": [
                {
                    "info": {
                        "id": "msg_1",
                        "role": "user",
                        "time": {"created": 1_740_823_200_000_u64}
                    },
                    "parts": [{"type": "text", "text": "Count the words"}]
                },
                {
                    "info": {
                        "id": "msg_2",
                        "role": "assistant",
                        "time": {"created": 1_740_823_201_000_u64}
                    },
                    "parts": [{"type": "text", "text": "It has two words."}]
                }
            ]
        })
        .to_string();
        let exported = parse_opencode_transcript(&export);
        assert_eq!(exported.len(), 2);
        assert!(matches!(exported[0], SessionRecord::UserMessage { .. }));
        assert_eq!(exported[0].timestamp_ms(), 1_740_823_200_000);
    }

    #[test]
    fn pi_and_opencode_garbage_is_not_guessed() {
        assert!(parse_pi_transcript("").is_empty());
        assert!(parse_opencode_transcript("").is_empty());
        assert!(parse_pi_transcript("not json\n{\"broken\":\n").is_empty());
        assert!(parse_opencode_transcript("not json at all").is_empty());
        assert!(
            parse_pi_transcript(r#"{"type":"message","id":"x"}"#).is_empty(),
            "a Pi entry without a message body carries nothing"
        );
        assert!(parse_opencode_transcript(r#"{"parts":44}"#).is_empty());
        assert!(
            parse_opencode_transcript(
                r#"{"role":"assistant","parts":[{"type":"text","text":"   "}]}"#
            )
            .is_empty(),
            "blank text is dropped"
        );

        let generic = parse_transcript("plain text, not a transcript");
        assert_eq!(generic.format, TranscriptFormat::Generic);
        assert!(generic.is_empty());

        let empty = parse_transcript("");
        assert_eq!(empty.format, TranscriptFormat::Generic);
        assert!(empty.is_empty());

        // A lone Pi header is recognised but has nothing to import.
        let header = parse_transcript(
            r#"{"type":"session","version":3,"id":"s1","timestamp":"2025-03-01T10:00:00.000Z","cwd":"/work"}"#,
        );
        assert_eq!(header.format, TranscriptFormat::Pi);
        assert!(header.is_empty());
    }

    #[test]
    fn pi_and_opencode_timestamps_come_from_the_records() {
        let pi = parse_pi_transcript(&pi_fixture());
        assert_eq!(
            pi[0].timestamp_ms(),
            parse_timestamp_ms("2025-03-01T10:00:01.000Z").expect("ISO stamp"),
            "the ISO column on the entry wins over the numeric one"
        );
        assert_eq!(pi[1].timestamp_ms(), 1_740_823_203_000);
        assert_eq!(pi[3].timestamp_ms(), 1_740_823_204_000);

        let opencode = parse_opencode_transcript(&opencode_fixture());
        assert_eq!(opencode[0].timestamp_ms(), 1_740_823_200_000);
        assert_eq!(opencode[4].timestamp_ms(), 1_740_823_201_000);

        // A message without any stamp still imports, falling back to the clock.
        let fallback = parse_pi_transcript(
            r#"{"type":"message","id":"u1","parentId":null,"message":{"role":"user","content":"no stamp"}}"#,
        );
        assert_eq!(fallback.len(), 1);
        assert!(fallback[0].timestamp_ms() > 0);
    }

    #[test]
    fn pi_and_opencode_imports_use_the_claude_code_title_rules() {
        let temp = TempDir::new().expect("temp dir");
        let store = FileSessionStore::open(temp.path()).expect("store");

        let pi = import_transcript(
            &store,
            Path::new("/work"),
            "m",
            None,
            &parse_transcript(&pi_fixture()),
        )
        .expect("pi import");
        assert_eq!(pi.title, "Fix the failing test");
        assert_eq!(pi.workspace, std::path::PathBuf::from("/work"));

        let opencode = import_transcript(
            &store,
            Path::new("/work"),
            "m",
            None,
            &parse_transcript(&opencode_fixture()),
        )
        .expect("opencode import");
        assert_eq!(opencode.title, "Count the words");

        // A long first message is clamped exactly like every other imported transcript.
        let long = "é".repeat(MAX_IMPORTED_TITLE_CHARS + 5);
        let raw = format!(
            r#"{{"type":"message","id":"u1","parentId":null,"timestamp":"2025-03-01T10:00:00.000Z","message":{{"role":"user","content":[{{"type":"text","text":"{long}"}}]}}}}"#
        );
        let transcript = parse_transcript(&raw);
        assert_eq!(transcript.format, TranscriptFormat::Pi);
        let meta =
            import_transcript(&store, Path::new("/work"), "m", None, &transcript).expect("import");
        assert_eq!(meta.title.chars().count(), MAX_IMPORTED_TITLE_CHARS + 1);
        assert!(meta.title.ends_with('…'));
        assert_eq!(store.list_sessions().expect("list").len(), 3);
    }

    #[test]
    fn parse_external_mcp_configs_extracts_stdio_and_http_servers() {
        let raw = r#"{
            "mcpServers": {
                "filesystem": {
                    "command": "npx",
                    "args": ["-y", "@modelcontextprotocol/server-filesystem", "."],
                    "env": { "NODE_ENV": "production" }
                },
                "remote-docs": {
                    "url": "https://mcp.example.com/sse",
                    "headers": { "Authorization": "Bearer secret" }
                }
            }
        }"#;
        let parsed = parse_external_mcp_json(raw);
        assert_eq!(parsed.len(), 2);
        assert!(parsed.iter().any(|s| s.name == "filesystem"));
        assert!(parsed.iter().any(|s| s.name == "remote-docs"));
    }
}

/// Result of importing external MCP server definitions from Claude Code / Cursor / workspace files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExternalConfigImport {
    /// Deduplicated MCP server configurations discovered across known files.
    pub mcp_servers: Vec<quench_tools::McpServerConfig>,
    /// Human-readable file paths that contributed at least one server.
    pub sources: Vec<String>,
}

/// Parses an `mcpServers` object (Claude Code / Cursor / `.mcp.json` schema) into Quench configs.
pub fn parse_external_mcp_json(raw: &str) -> Vec<quench_tools::McpServerConfig> {
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(Value::Object(servers)) = root.get("mcpServers") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, value) in servers {
        let Some(obj) = value.as_object() else {
            continue;
        };
        if obj.get("disabled").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if let Some(url) = obj.get("url").and_then(Value::as_str)
            && !url.trim().is_empty()
        {
            let headers: Vec<(String, String)> = obj
                .get("headers")
                .and_then(Value::as_object)
                .map(|map| {
                    map.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect()
                })
                .unwrap_or_default();
            let cfg = quench_tools::McpServerConfig::http(name.clone(), url.trim(), headers);
            if cfg.validate().is_ok() {
                out.push(cfg);
            }
            continue;
        }
        if let Some(command) = obj.get("command").and_then(Value::as_str)
            && !command.trim().is_empty()
        {
            let args: Vec<String> = obj
                .get("args")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let mut cfg = quench_tools::McpServerConfig::new(name.clone(), command.trim(), args);
            if let Some(env_map) = obj.get("env").and_then(Value::as_object) {
                for (k, v) in env_map {
                    if let Some(val) = v.as_str() {
                        cfg = cfg.with_env(k.clone(), val.to_string());
                    }
                }
            }
            if cfg.validate().is_ok() {
                out.push(cfg);
            }
        }
    }
    out
}

/// Scans standard Claude Code / Cursor / workspace MCP JSON files and collects unique servers.
pub fn import_external_tool_configs(workspace: &Path) -> ExternalConfigImport {
    let mut candidates: Vec<std::path::PathBuf> = vec![
        workspace.join(".mcp.json"),
        workspace.join(".cursor").join("mcp.json"),
    ];
    if let Some(home) = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()) {
        candidates.push(home.join(".claude.json"));
        candidates.push(home.join(".claude").join("settings.json"));
        candidates.push(home.join(".cursor").join("mcp.json"));
    }
    let mut result = ExternalConfigImport::default();
    let mut seen = std::collections::HashSet::new();
    for path in candidates {
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let servers = parse_external_mcp_json(&raw);
        let mut added_any = false;
        for server in servers {
            let key = server.name.to_ascii_lowercase();
            if seen.insert(key) {
                result.mcp_servers.push(server);
                added_any = true;
            }
        }
        if added_any {
            result.sources.push(path.display().to_string());
        }
    }
    result
}

/// One external agent session file discovered on disk (Claude Code, Codex, OpenCode, or Pi).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiscoveredExternalSession {
    /// Detected source agent (`claude-code`, `codex`, `opencode`, `pi`).
    pub source: String,
    /// Full path to the session file on disk.
    pub path: std::path::PathBuf,
    /// Human-readable title hint derived from the file name or first prompt.
    pub title_hint: String,
    /// File size in bytes.
    pub bytes: u64,
    /// Last modification epoch milliseconds.
    pub modified_ms: u64,
}

/// Scans standard local directories under `home` for Claude Code, Codex, OpenCode, and Pi
/// session transcripts (`~/.claude/projects`, `~/.codex/sessions`, `~/.local/share/opencode`,
/// `~/.pi/sessions`), sorted newest first.
pub fn discover_external_sessions_in(home: &Path, limit: usize) -> Vec<DiscoveredExternalSession> {
    let roots: [(&str, std::path::PathBuf); 4] = [
        ("claude-code", home.join(".claude").join("projects")),
        ("codex", home.join(".codex").join("sessions")),
        (
            "opencode",
            home.join(".local")
                .join("share")
                .join("opencode")
                .join("storage"),
        ),
        ("pi", home.join(".pi").join("sessions")),
    ];

    let mut found = Vec::new();
    for (source, root) in roots {
        if !root.is_dir() {
            continue;
        }
        collect_external_files(source, &root, 0, &mut found);
    }
    found.sort_by_key(|item| std::cmp::Reverse(item.modified_ms));
    found.truncate(limit.max(1));
    found
}

/// Scans the current user's home directory for external agent sessions.
pub fn discover_external_sessions(limit: usize) -> Vec<DiscoveredExternalSession> {
    let Some(home) = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()) else {
        return Vec::new();
    };
    discover_external_sessions_in(&home, limit)
}

fn collect_external_files(
    source: &str,
    dir: &Path,
    depth: usize,
    out: &mut Vec<DiscoveredExternalSession>,
) {
    if depth > 4 || out.len() >= 500 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_external_files(source, &path, depth + 1, out);
            continue;
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext != "jsonl" && ext != "json" {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let bytes = meta.len();
        if bytes == 0 || bytes > 50 * 1024 * 1024 {
            continue;
        }
        let modified_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let title_hint = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("session")
            .to_string();
        out.push(DiscoveredExternalSession {
            source: source.to_string(),
            path,
            title_hint,
            bytes,
            modified_ms,
        });
    }
}

#[cfg(test)]
mod discovery_tests {
    use super::*;

    #[test]
    fn discovers_claude_codex_and_pi_sessions_under_home() {
        let home = tempfile::tempdir().unwrap();
        let claude_dir = home.path().join(".claude/projects/demo");
        let codex_dir = home.path().join(".codex/sessions/2026");
        let pi_dir = home.path().join(".pi/sessions");
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::create_dir_all(&codex_dir).unwrap();
        std::fs::create_dir_all(&pi_dir).unwrap();
        std::fs::write(claude_dir.join("c1.jsonl"), "{\"type\":\"user\"}\n").unwrap();
        std::fs::write(codex_dir.join("x1.jsonl"), "{\"type\":\"event\"}\n").unwrap();
        std::fs::write(pi_dir.join("p1.jsonl"), "{\"type\":\"message\"}\n").unwrap();

        let hits = discover_external_sessions_in(home.path(), 20);
        assert_eq!(hits.len(), 3);
        let sources: std::collections::HashSet<&str> =
            hits.iter().map(|h| h.source.as_str()).collect();
        assert!(sources.contains("claude-code"));
        assert!(sources.contains("codex"));
        assert!(sources.contains("pi"));
    }
}
