//! Events emitted by the runtime and commands accepted from the front-end.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use quench_tools::{DiffPreview, OutputStream};

/// Identifier of one user turn.
pub type TurnId = u64;

/// Coarse runtime state exposed to the front-end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    /// No turn is running.
    Idle,
    /// Waiting for the LLM to answer.
    Thinking,
    /// A tool call is blocked on user approval.
    AwaitingApproval,
    /// A tool is running.
    ExecutingTool,
    /// A cancellation was requested and is being processed.
    Cancelling,
}

/// What the user is asked to approve.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ApprovalKind {
    /// Approval to execute a command-like tool.
    ToolExecution {
        /// Tool name.
        tool_name: String,
        /// Human readable one-line summary.
        summary: String,
        /// Raw arguments passed to the tool.
        arguments: Value,
    },
    /// Approval to write a diff to disk.
    Diff {
        /// Tool name producing the diff.
        tool_name: String,
        /// The staged diff.
        preview: DiffPreview,
    },
}

/// One pending approval request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    /// Turn that requested the approval.
    pub turn_id: TurnId,
    /// Tool call the approval belongs to.
    pub call_id: String,
    /// What has to be approved.
    pub kind: ApprovalKind,
}

/// The user's answer to an [`ApprovalRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ApprovalDecision {
    /// Let the tool run.
    Approve,
    /// Refuse the tool call, optionally explaining why.
    Reject {
        /// Free-form reason forwarded to the LLM.
        reason: Option<String>,
    },
}

/// Everything the runtime tells the front-end.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    /// The coarse runtime state changed.
    StateChanged {
        /// New state.
        state: AgentState,
    },
    /// A chunk of assistant text arrived.
    TextDelta {
        /// Turn the text belongs to.
        turn_id: TurnId,
        /// Incremental text.
        delta: String,
    },
    /// The assistant requested a tool call.
    ToolCallRequested {
        /// Turn the call belongs to.
        turn_id: TurnId,
        /// Provider-assigned call id.
        call_id: String,
        /// Tool name.
        tool_name: String,
        /// Raw arguments object.
        arguments: Value,
    },
    /// A tool call is waiting for the user. Diffs are only delivered here, never standalone.
    ApprovalPending {
        /// The pending request.
        request: ApprovalRequest,
    },
    /// A tool produced streaming output.
    CommandOutput {
        /// Turn the output belongs to.
        turn_id: TurnId,
        /// Tool call the output belongs to.
        call_id: String,
        /// Which pipe the bytes came from.
        stream: OutputStream,
        /// Output chunk.
        chunk: String,
    },
    /// A tool call finished.
    ToolCallFinished {
        /// Turn the call belongs to.
        turn_id: TurnId,
        /// Provider-assigned call id.
        call_id: String,
        /// Tool name.
        tool_name: String,
        /// Tool output forwarded to the LLM.
        output: String,
        /// Whether the tool failed.
        is_error: bool,
    },
    /// Token accounting for the current turn.
    UsageUpdated {
        /// Turn the usage belongs to.
        turn_id: TurnId,
        /// Prompt tokens reported by the provider.
        prompt_tokens: u32,
        /// Completion tokens reported by the provider.
        completion_tokens: u32,
    },
    /// The turn finished with a final assistant message.
    TurnCompleted {
        /// Finished turn.
        turn_id: TurnId,
        /// Concatenated assistant text.
        final_text: String,
    },
    /// The turn was cancelled and rolled back.
    TurnCancelled {
        /// Cancelled turn.
        turn_id: TurnId,
    },
    /// A non-fatal error; the runtime returns to `Idle` afterwards when a turn was active.
    Error {
        /// Affected turn, if any.
        turn_id: Option<TurnId>,
        /// Human readable message.
        message: String,
    },
}

/// Commands the front-end sends into the runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserCommand {
    /// Start a new turn with a user message.
    SendMessage {
        /// Message text.
        content: String,
    },
    /// Answer a pending [`ApprovalRequest`]; this is the only approval command.
    RespondApproval {
        /// Tool call id the decision belongs to.
        call_id: String,
        /// Approve or reject.
        decision: ApprovalDecision,
    },
    /// Cancel the running turn immediately.
    CancelCurrentTurn,
    /// Stop the runtime loop.
    Shutdown,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn events_round_trip_through_json() {
        let events = vec![
            AgentEvent::StateChanged {
                state: AgentState::ExecutingTool,
            },
            AgentEvent::TextDelta {
                turn_id: 3,
                delta: "hi".into(),
            },
            AgentEvent::UsageUpdated {
                turn_id: 3,
                prompt_tokens: 10,
                completion_tokens: 4,
            },
            AgentEvent::TurnCancelled { turn_id: 3 },
            AgentEvent::Error {
                turn_id: None,
                message: "boom".into(),
            },
        ];
        for event in events {
            let encoded = serde_json::to_string(&event).expect("serialize");
            let decoded: AgentEvent = serde_json::from_str(&encoded).expect("deserialize");
            assert_eq!(decoded, event);
        }
    }

    #[test]
    fn diff_preview_is_carried_by_approval_pending_only() {
        let request = ApprovalRequest {
            turn_id: 1,
            call_id: "call_1".into(),
            kind: ApprovalKind::Diff {
                tool_name: "edit_file".into(),
                preview: DiffPreview {
                    display_path: "a.txt".into(),
                    unified_diff: "--- a/a.txt\n+++ b/a.txt\n".into(),
                    additions: 1,
                    deletions: 1,
                    base_sha256: Some("deadbeef".into()),
                },
            },
        };
        let event = AgentEvent::ApprovalPending {
            request: request.clone(),
        };
        let encoded = serde_json::to_value(&event).expect("serialize");
        assert_eq!(encoded["type"], "approval_pending");
        assert_eq!(encoded["request"]["kind"]["type"], "diff");
        assert_eq!(
            encoded["request"]["kind"]["preview"]["display_path"],
            "a.txt"
        );

        let decoded: AgentEvent = serde_json::from_value(encoded).expect("deserialize");
        assert_eq!(decoded, event);
    }

    #[test]
    fn tool_execution_approval_round_trips() {
        let event = AgentEvent::ApprovalPending {
            request: ApprovalRequest {
                turn_id: 9,
                call_id: "c9".into(),
                kind: ApprovalKind::ToolExecution {
                    tool_name: "run_command".into(),
                    summary: "cargo test".into(),
                    arguments: json!({"command": "cargo test"}),
                },
            },
        };
        let encoded = serde_json::to_string(&event).expect("serialize");
        let decoded: AgentEvent = serde_json::from_str(&encoded).expect("deserialize");
        assert_eq!(decoded, event);
    }

    #[test]
    fn approval_decisions_are_tagged() {
        let reject = ApprovalDecision::Reject {
            reason: Some("not now".into()),
        };
        let encoded = serde_json::to_string(&reject).expect("serialize");
        let decoded: ApprovalDecision = serde_json::from_str(&encoded).expect("deserialize");
        assert_eq!(decoded, reject);
        assert_eq!(
            serde_json::to_string(&ApprovalDecision::Approve).expect("serialize"),
            "{\"decision\":\"approve\"}"
        );
    }
}
