//! Built-in tool implementations.
//!
//! Every tool is a two-phase [`crate::tool::Tool`]: `prepare` validates and (for mutating
//! tools) stages the write, `execute` performs the effect after approval.

mod ask;
mod edit_file;
mod glob;
mod grep_search;
mod read_file;
mod run_command;
mod todo;
mod web_fetch;
mod web_search;
mod write_file;

use std::sync::Arc;

use serde_json::{Map, Value};
use similar::{ChangeTag, TextDiff};

pub use ask::{
    AskQuestion, AskTool, MAX_ASK_LABEL_CHARS, MAX_ASK_OPTIONS, MAX_ASK_QUESTIONS, ask_summary,
    parse_ask_questions,
};
pub use edit_file::EditFileTool;
pub use glob::GlobTool;
pub use grep_search::GrepSearchTool;
pub use read_file::{ReadFileTool, local_file_read_parallelism};
pub use run_command::RunCommandTool;
pub use todo::{
    MAX_TODO_ITEMS, TodoItem, TodoStatus, TodoTool, parse_todo_items, render_todo_list,
};
pub use web_fetch::{
    WEB_FETCH_DEFAULT_CHARS, WEB_FETCH_MAX_BYTES, WEB_FETCH_MAX_CHARS, WEB_FETCH_MAX_REDIRECTS,
    WEB_FETCH_TIMEOUT, WebFetchTool, clamp_text, is_textual_content_type, normalize_whitespace,
    validate_url,
};
pub use web_search::{
    WEB_SEARCH_DEFAULT_RESULTS, WEB_SEARCH_MAX_QUERY_CHARS, WEB_SEARCH_MAX_RESULTS,
    WEB_SEARCH_TIMEOUT, WebSearchBackend, WebSearchHit, WebSearchTool, build_effective_query,
    decode_duckduckgo_redirect, format_search_hits, parse_brave_json, parse_duckduckgo_html,
    parse_searxng_json, parse_tavily_json,
};
pub use write_file::WriteFileTool;

use crate::error::ToolError;
use crate::tool::Tool;

/// Every built-in tool, ready to be registered.
pub fn builtin_tools() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(AskTool),
        Arc::new(ReadFileTool),
        Arc::new(EditFileTool),
        Arc::new(WriteFileTool),
        Arc::new(GrepSearchTool),
        Arc::new(GlobTool),
        Arc::new(RunCommandTool),
        Arc::new(TodoTool),
        Arc::new(WebFetchTool),
        Arc::new(WebSearchTool::new()),
    ]
}

/// Lowercase hex SHA-256 of `bytes`.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Borrow a required string argument.
pub(crate) fn required_str<'a>(input: &'a Value, key: &str) -> Result<&'a str, ToolError> {
    match input.get(key) {
        Some(Value::String(value)) => Ok(value),
        Some(_) => Err(ToolError::InvalidInput(format!("`{key}` must be a string"))),
        None => Err(ToolError::InvalidInput(format!("missing required `{key}`"))),
    }
}

/// Read an optional boolean argument with a default.
pub(crate) fn optional_bool(input: &Value, key: &str, default: bool) -> Result<bool, ToolError> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(ToolError::InvalidInput(format!(
            "`{key}` must be a boolean"
        ))),
    }
}

/// Read an optional string argument.
pub(crate) fn optional_str<'a>(input: &'a Value, key: &str) -> Result<Option<&'a str>, ToolError> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(ToolError::InvalidInput(format!("`{key}` must be a string"))),
    }
}

/// Read an optional non-negative integer argument with a default.
pub(crate) fn optional_u64_or(input: &Value, key: &str, default: u64) -> Result<u64, ToolError> {
    Ok(optional_u64(input, key)?.unwrap_or(default))
}

/// Read an optional non-negative integer argument.
pub(crate) fn optional_u64(input: &Value, key: &str) -> Result<Option<u64>, ToolError> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number.as_u64().map(Some).ok_or_else(|| {
            ToolError::InvalidInput(format!("`{key}` must be a non-negative integer"))
        }),
        Some(_) => Err(ToolError::InvalidInput(format!(
            "`{key}` must be a non-negative integer"
        ))),
    }
}

/// Normalise every CRLF to LF so model-provided `\n` matches Windows files.
pub(crate) fn to_lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "")
}

/// Whether the text uses CRLF line endings (first newline wins).
pub(crate) fn uses_crlf(text: &str) -> bool {
    match text.find('\n') {
        Some(index) => index > 0 && text.as_bytes()[index - 1] == b'\r',
        None => false,
    }
}

/// Restore a LF-normalised text to the requested newline style.
pub(crate) fn from_lf(text: &str, crlf: bool) -> String {
    if crlf {
        text.replace('\n', "\r\n")
    } else {
        text.to_string()
    }
}

/// Build a unified diff plus `(additions, deletions)` for two LF-normalised texts.
pub(crate) fn build_diff(old: &str, new: &str, display_path: &str) -> (String, usize, usize) {
    let diff = TextDiff::from_lines(old, new);
    let unified = diff
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{display_path}"), &format!("b/{display_path}"))
        .to_string();
    let mut additions = 0;
    let mut deletions = 0;
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => additions += 1,
            ChangeTag::Delete => deletions += 1,
            ChangeTag::Equal => {}
        }
    }
    (unified, additions, deletions)
}

/// Truncate `text` to at most `max` bytes on a char boundary.
///
/// Returns the truncated text and whether truncation happened.
pub(crate) fn truncate_bytes(text: &str, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text.to_string(), false);
    }
    let mut cut = max;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    (text[..cut].to_string(), true)
}

/// Convenience accessor for a JSON object, with a clear error.
#[allow(dead_code)]
pub(crate) fn require_object(input: &Value) -> Result<&Map<String, Value>, ToolError> {
    input
        .as_object()
        .ok_or_else(|| ToolError::InvalidInput("tool arguments must be a JSON object".to_string()))
}
