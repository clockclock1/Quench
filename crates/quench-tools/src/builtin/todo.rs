//! `todo` — an explicit ordered checklist for the session.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::ToolError;
use crate::tool::{Tool, ToolContext, ToolOutput, ToolPreparation, ToolSpec};

/// Upper bound on a single checklist; keeps the rendered block readable and the payload small.
pub const MAX_TODO_ITEMS: usize = 40;

/// Lifecycle state of one task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    /// Not started yet.
    Pending,
    /// The task the agent is working on right now.
    InProgress,
    /// Finished.
    Completed,
    /// Cannot proceed until an obstacle is resolved; not complete.
    Blocked,
    /// Intentionally dropped; not complete or actionable.
    Cancelled,
}

impl TodoStatus {
    /// The checklist marker used in the rendered block and the desktop UI.
    pub fn marker(self) -> &'static str {
        match self {
            Self::Pending => "[ ]",
            Self::InProgress => "[~]",
            Self::Completed => "[x]",
            Self::Blocked => "[!]",
            Self::Cancelled => "[-]",
        }
    }

    /// Wire name (`pending`, `in_progress`, `completed`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Blocked => "blocked",
            Self::Cancelled => "cancelled",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" | "todo" | "open" => Some(Self::Pending),
            "in_progress" | "in-progress" | "active" | "doing" => Some(Self::InProgress),
            "completed" | "complete" | "done" | "finished" => Some(Self::Completed),
            "blocked" => Some(Self::Blocked),
            "cancelled" | "canceled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

/// One task of the checklist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    /// Human-readable task text.
    pub content: String,
    /// Current lifecycle state.
    pub status: TodoStatus,
}

/// Replaces the session task list so the user can follow multi-step work.
///
/// The tool is stateless on purpose: every call submits the *complete* list, which keeps the
/// model honest about what is done and makes the result reproducible from a session log.
pub struct TodoTool;

#[async_trait]
impl Tool for TodoTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "todo".to_string(),
            description: "Maintain the current session's ordered checklist for substantial multi-step work. \
                          Each call submits the FULL list; [] intentionally clears it. Continue an existing \
                          applicable plan rather than restarting it. Set the active step to in_progress when \
                          starting it, and call todo IMMEDIATELY after each individual step finishes to mark \
                          it completed and advance the next step to in_progress—do NOT wait until the end \
                          to mark multiple tasks completed at once. Use blocked for a real obstacle, \
                          cancelled only for intentionally dropped work; never infer success from turn end. \
                          At most one step is in_progress. Leave unrelated prior plans alone."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "items": {
                        "type": "array",
                        "description": "The complete task list, in execution order",
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": {
                                    "type": "string",
                                    "description": "What the task is, in the user's language"
                                },
                                "status": {
                                    "type": "string",
                                    "enum": ["pending", "in_progress", "completed", "blocked", "cancelled"],
                                    "description": "If omitted: retain the existing status for the same task label; otherwise pending. Set pending explicitly to reopen."
                                }
                            },
                            "required": ["content"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["items"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        _input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        _ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let (items, normalized) = normalize(&input)?;
        tracing::debug!(items = items.len(), "todo list replaced");
        Ok(ToolOutput {
            content: if normalized {
                format!(
                    "{}\nNote: long labels are clipped at 500 characters; only the first active step stays in progress.",
                    render_todo_list(&items)
                )
            } else {
                render_todo_list(&items)
            },
            is_error: false,
            metadata: Some(json!({ "todos": items })),
        })
    }
}

/// Parses and validates the `items` argument of the `todo` tool.
///
/// Additional active items are demoted in order, and labels are bounded by Unicode scalar count.
pub fn parse_todo_items(input: &Value) -> Result<Vec<TodoItem>, ToolError> {
    normalize(input).map(|(items, _)| items)
}
fn normalize(input: &Value) -> Result<(Vec<TodoItem>, bool), ToolError> {
    let mut normalized = false;
    let mut active = false;
    if !input
        .as_object()
        .is_some_and(|obj| obj.keys().all(|key| key == "items"))
    {
        return Err(ToolError::InvalidInput(
            "todo accepts only an `items` array; session ownership is set by the runtime".into(),
        ));
    }
    let Some(raw_items) = input.get("items") else {
        return Err(ToolError::InvalidInput(
            "missing required `items`".to_string(),
        ));
    };
    let raw_items = raw_items
        .as_array()
        .ok_or_else(|| ToolError::InvalidInput("`items` must be an array".to_string()))?;
    if raw_items.len() > MAX_TODO_ITEMS {
        return Err(ToolError::InvalidInput(format!(
            "`items` may hold at most {MAX_TODO_ITEMS} tasks, got {}",
            raw_items.len()
        )));
    }

    let mut items: Vec<TodoItem> = Vec::with_capacity(raw_items.len());
    for (index, raw) in raw_items.iter().enumerate() {
        let Some(object) = raw.as_object() else {
            return Err(ToolError::InvalidInput(format!(
                "`items[{index}]` must be an object with `content`"
            )));
        };
        let mut content = match object.get("content") {
            Some(Value::String(text)) => text.trim().to_string(),
            Some(_) => {
                return Err(ToolError::InvalidInput(format!(
                    "`items[{index}].content` must be a string"
                )));
            }
            None => {
                return Err(ToolError::InvalidInput(format!(
                    "`items[{index}]` is missing `content`"
                )));
            }
        };
        if content.is_empty() {
            return Err(ToolError::InvalidInput(format!(
                "`items[{index}].content` must not be empty"
            )));
        }
        if content.contains('\0') {
            return Err(ToolError::InvalidInput(format!(
                "`items[{index}].content` must contain no NUL"
            )));
        }
        if let Some((at, _)) = content.char_indices().nth(500) {
            content.truncate(at);
            normalized = true;
        }
        if items.iter().any(|item| item.content == content) {
            return Err(ToolError::InvalidInput(format!(
                "`items[{index}].content` duplicates `{content}`"
            )));
        }
        let mut status = match object.get("status") {
            None | Some(Value::Null) => TodoStatus::Pending,
            Some(Value::String(raw_status)) => TodoStatus::parse(raw_status).ok_or_else(|| {
                ToolError::InvalidInput(format!(
                    "`items[{index}].status` must be one of pending, in_progress, completed, blocked, cancelled"
                ))
            })?,
            Some(_) => {
                return Err(ToolError::InvalidInput(format!(
                    "`items[{index}].status` must be a string"
                )));
            }
        };
        if status == TodoStatus::InProgress {
            if active {
                status = TodoStatus::Pending;
                normalized = true;
            } else {
                active = true;
            }
        }
        items.push(TodoItem { content, status });
    }

    Ok((items, normalized))
}

/// Renders a checklist for the tool result and for the desktop UI.
pub fn render_todo_list(items: &[TodoItem]) -> String {
    if items.is_empty() {
        return "Todo list cleared (0 tasks).".to_string();
    }
    let completed = items
        .iter()
        .filter(|item| item.status == TodoStatus::Completed)
        .count();
    let in_progress = items
        .iter()
        .filter(|item| item.status == TodoStatus::InProgress)
        .count();
    let mut out = format!(
        "{} tasks ({completed} completed, {in_progress} in progress):",
        items.len()
    );
    for item in items {
        out.push_str(&format!("\n- {} {}", item.status.marker(), item.content));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::WorkspaceRoot;
    use tokio_util::sync::CancellationToken;

    fn context(root: &std::path::Path) -> ToolContext {
        ToolContext {
            call_id: "call-todo".to_string(),
            workspace: WorkspaceRoot::new(root).unwrap(),
            cancel: CancellationToken::new(),
            output_tx: None,
        }
    }

    async fn run(input: Value) -> Result<ToolOutput, ToolError> {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let tool = TodoTool;
        let prepared = tool.prepare(&input, &ctx).await?;
        tool.execute(input, prepared, &ctx).await
    }

    #[tokio::test]
    async fn todo_renders_a_checklist_and_round_trips_metadata() {
        let output = run(json!({
            "items": [
                { "content": "Read the failing test" },
                { "content": "Patch the parser", "status": "in_progress" },
                { "content": "Run cargo test", "status": "done" }
            ]
        }))
        .await
        .unwrap();

        assert!(!output.is_error);
        assert!(
            output
                .content
                .starts_with("3 tasks (1 completed, 1 in progress):")
        );
        assert!(output.content.contains("- [ ] Read the failing test"));
        assert!(output.content.contains("- [~] Patch the parser"));
        assert!(output.content.contains("- [x] Run cargo test"));

        let metadata = output.metadata.unwrap();
        let items: Vec<TodoItem> = serde_json::from_value(metadata["todos"].clone()).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].status, TodoStatus::Pending);
        assert_eq!(items[2].status, TodoStatus::Completed);
    }

    #[tokio::test]
    async fn todo_accepts_an_empty_list_to_clear_the_panel() {
        let output = run(json!({ "items": [] })).await.unwrap();
        assert_eq!(output.content, "Todo list cleared (0 tasks).");
        assert_eq!(output.metadata.unwrap()["todos"], json!([]));
    }

    #[tokio::test]
    async fn todo_normalizes_extra_active_flags_and_long_unicode_with_visible_warning() {
        let out=run(json!({"items":[{"content":"界".repeat(501),"status":"in_progress"},{"content":"b","status":"in_progress"}]})).await.unwrap();
        let rows: Vec<TodoItem> =
            serde_json::from_value(out.metadata.unwrap()["todos"].clone()).unwrap();
        assert_eq!(rows[0].content.chars().count(), 500);
        assert_eq!(rows[0].status, TodoStatus::InProgress);
        assert_eq!(rows[1].status, TodoStatus::Pending);
        assert!(out.content.contains("Note:"));
    }
    #[tokio::test]
    async fn todo_rejects_duplicates_blank_text_and_unknown_status() {
        let duplicate = run(json!({
            "items": [{ "content": "same" }, { "content": " same " }]
        }))
        .await
        .unwrap_err();
        assert!(
            matches!(duplicate, ToolError::InvalidInput(message) if message.contains("duplicates"))
        );

        // Two different long inputs must not collapse to the same normalized identity.
        let label = "a".repeat(500);
        assert!(
            run(json!({"items":[{"content":format!("{label}x")},{"content":format!("{label}y")}]}))
                .await
                .is_err()
        );
        assert!(run(json!({"session_id":"other","items":[]})).await.is_err());

        let blank = run(json!({ "items": [{ "content": "   " }] }))
            .await
            .unwrap_err();
        assert!(
            matches!(blank, ToolError::InvalidInput(message) if message.contains("must not be empty"))
        );

        let unknown = run(json!({
            "items": [{ "content": "a", "status": "surprise" }]
        }))
        .await
        .unwrap_err();
        assert!(
            matches!(unknown, ToolError::InvalidInput(message) if message.contains("must be one of"))
        );
    }

    #[tokio::test]
    async fn todo_rejects_missing_items_and_an_oversized_list() {
        let missing = run(json!({})).await.unwrap_err();
        assert!(matches!(missing, ToolError::InvalidInput(message) if message.contains("`items`")));

        let items: Vec<Value> = (0..=MAX_TODO_ITEMS)
            .map(|index| json!({ "content": format!("task {index}") }))
            .collect();
        let oversized = run(json!({ "items": items })).await.unwrap_err();
        assert!(
            matches!(oversized, ToolError::InvalidInput(message) if message.contains("at most"))
        );
    }

    #[test]
    fn spec_exposes_the_documented_status_enum() {
        let spec = TodoTool.spec();
        assert_eq!(spec.name, "todo");
        assert_eq!(
            spec.parameters_schema["properties"]["items"]["items"]["properties"]["status"]["enum"],
            json!([
                "pending",
                "in_progress",
                "completed",
                "blocked",
                "cancelled"
            ])
        );
        assert_eq!(spec.parameters_schema["required"], json!(["items"]));
    }
}
