//! `todo` — a model-maintained task list for the current turn.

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
}

impl TodoStatus {
    /// The checklist marker used in the rendered block and the desktop UI.
    pub fn marker(self) -> &'static str {
        match self {
            Self::Pending => "[ ]",
            Self::InProgress => "[~]",
            Self::Completed => "[x]",
        }
    }

    /// Wire name (`pending`, `in_progress`, `completed`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" | "todo" | "open" => Some(Self::Pending),
            "in_progress" | "in-progress" | "active" | "doing" => Some(Self::InProgress),
            "completed" | "complete" | "done" | "finished" => Some(Self::Completed),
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
            description: "Record or update the task list for the current request. Always send the \
                          complete list, not a delta; at most one task may be `in_progress`. Use \
                          it before starting multi-step work. Update it as tasks finish, and send the final \
                          accurate checklist before your answer. Keep blocked, deferred, or \
                          unverified work open; do not mark it complete just to end the turn."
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
                                    "enum": ["pending", "in_progress", "completed"],
                                    "description": "Defaults to `pending`"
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
        let items = parse_todo_items(&input)?;
        tracing::debug!(items = items.len(), "todo list replaced");
        Ok(ToolOutput {
            content: render_todo_list(&items),
            is_error: false,
            metadata: Some(json!({ "todos": items })),
        })
    }
}

/// Parses and validates the `items` argument of the `todo` tool.
///
/// Validation is deliberately strict: duplicate or multiple in-progress tasks make the rendered
/// checklist ambiguous, so they are rejected instead of silently normalised.
pub fn parse_todo_items(input: &Value) -> Result<Vec<TodoItem>, ToolError> {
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
        let content = match object.get("content") {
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
        if items.iter().any(|item| item.content == content) {
            return Err(ToolError::InvalidInput(format!(
                "`items[{index}].content` duplicates `{content}`"
            )));
        }
        let status = match object.get("status") {
            None | Some(Value::Null) => TodoStatus::Pending,
            Some(Value::String(raw_status)) => TodoStatus::parse(raw_status).ok_or_else(|| {
                ToolError::InvalidInput(format!(
                    "`items[{index}].status` must be one of pending, in_progress, completed"
                ))
            })?,
            Some(_) => {
                return Err(ToolError::InvalidInput(format!(
                    "`items[{index}].status` must be a string"
                )));
            }
        };
        items.push(TodoItem { content, status });
    }

    let in_progress = items
        .iter()
        .filter(|item| item.status == TodoStatus::InProgress)
        .count();
    if in_progress > 1 {
        return Err(ToolError::InvalidInput(format!(
            "at most one task may be in_progress, found {in_progress}"
        )));
    }
    Ok(items)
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
    async fn todo_rejects_two_tasks_in_progress() {
        let error = run(json!({
            "items": [
                { "content": "a", "status": "in_progress" },
                { "content": "b", "status": "in_progress" }
            ]
        }))
        .await
        .unwrap_err();
        assert!(
            matches!(error, ToolError::InvalidInput(message) if message.contains("at most one"))
        );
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

        let blank = run(json!({ "items": [{ "content": "   " }] }))
            .await
            .unwrap_err();
        assert!(
            matches!(blank, ToolError::InvalidInput(message) if message.contains("must not be empty"))
        );

        let unknown = run(json!({
            "items": [{ "content": "a", "status": "blocked" }]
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
            json!(["pending", "in_progress", "completed"])
        );
        assert_eq!(spec.parameters_schema["required"], json!(["items"]));
    }
}
