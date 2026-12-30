//! Events emitted by the runtime and commands accepted from the front-end.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use quench_tools::{DiffPreview, OutputStream};

/// Identifier of one user turn.
pub type TurnId = u64;

/// Trusted runtime marker for a browser navigation that needs a one-shot review
/// of its independent routing, even during an Auto session.
pub const BROWSER_ROUTE_REVIEW_PREFIX: &str = "Review independent browser route: ";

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
    /// One-shot review of a newly generated batch, before ordinary per-tool checks. No session grant.
    RecoveredToolBatch {
        /// Bounded complete names, call IDs, and arguments from this batch, never malformed fragments.
        proposals: Value,
    },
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
    /// Let this tool run, and stop asking for it for the rest of the session.
    ApproveForSession,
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
    /// An additional user instruction was inserted into this turn at a safe request boundary.
    SupplementApplied {
        turn_id: TurnId,
        request_id: u64,
        content: String,
        images: Vec<String>,
    },
    /// No model request consumed this supplement. A client can restore the original draft.
    SupplementRejected {
        turn_id: TurnId,
        request_id: u64,
        reason: String,
    },
    /// A chunk of assistant text arrived.
    TextDelta {
        /// Turn the text belongs to.
        turn_id: TurnId,
        /// Incremental text.
        delta: String,
    },
    /// A chunk of model reasoning / thinking arrived.
    ReasoningDelta {
        /// Turn the reasoning belongs to.
        turn_id: TurnId,
        /// Incremental reasoning text.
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
    /// Cumulative session-statistics checkpoint for this turn.
    TurnMetrics {
        turn_id: TurnId,
        metrics: crate::metrics::TurnMetrics,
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
    /// The provider hit a transient failure and is backing off before retrying.
    Retrying {
        /// Turn that is being retried.
        turn_id: TurnId,
        /// One-based retry attempt that is about to be made.
        attempt: u32,
        /// Total attempts including the initial request; maximum retries is this minus one.
        max_attempts: u32,
        /// Backoff delay before the retry, in milliseconds.
        delay_ms: u64,
        /// Short reason string safe to display.
        reason: String,
    },
    /// Older conversation messages were summarized to fit inside the context window.
    ContextCompacted {
        /// Turn that triggered the compaction, or `None` for a manual compaction.
        turn_id: Option<TurnId>,
        /// Number of messages before compaction.
        before_messages: usize,
        /// Number of messages after compaction.
        after_messages: usize,
        /// First characters of the generated summary.
        summary_preview: String,
    },
    /// The agent replaced its checklist via the `todo` tool.
    ///
    /// Emitted after every `todo` call so the desktop can render progress without
    /// parsing tool-card metadata. The list is the *whole* current checklist, so a
    /// consumer can replace its copy rather than diff.
    TodosUpdated {
        /// Turn that set the list.
        turn_id: TurnId,
        /// Monotone per-session checklist write (including explicit clears).
        revision: u64,
        /// Ordered checklist items.
        items: Vec<crate::TodoItem>,
    },
    /// The provider step was interrupted; prior tool pairs are intact. No local tool from
    /// this failed step ran. Visible partial answer may be continued, never silently replayed.
    ModelInterrupted {
        turn_id: TurnId,
        partial_text: String,
        had_reasoning: bool,
        exhausted: bool,
    },
    /// An authoritative child-run lifecycle transition, independent of the model checklist.
    WorkUpdated {
        turn_id: TurnId,
        job: crate::WorkSnapshot,
    },
    /// Bounded telemetry from this exact runtime's raw model stream. Not journaled.
    /// A durable worker monitor applies it to its own run lease; it is not used
    /// as the parent's generation speed.
    GenerationPulse {
        turn_id: TurnId,
        pulse: crate::GenerationPulse,
    },
    /// A per-turn file snapshot was recorded or updated after a file mutation.
    TurnSnapshotUpdated {
        /// Turn that owns the snapshot.
        turn_id: TurnId,
        /// Distinct files mutated in this turn so far.
        files_changed: usize,
        /// Total added lines across the turn snapshot.
        insertions: usize,
        /// Total removed lines across the turn snapshot.
        deletions: usize,
    },
}

/// A read-only, process-local idle barrier. It sits behind already enqueued commands
/// and never cancels, restarts, or otherwise changes a turn.
#[derive(Clone, Debug)]
pub struct IdleProbe(tokio::sync::watch::Sender<Option<bool>>);
impl PartialEq for IdleProbe {
    fn eq(&self, other: &Self) -> bool {
        self.0.same_channel(&other.0)
    }
}
impl IdleProbe {
    /// Create an inquiry and a receiver for this runtime's authoritative answer.
    pub fn channel() -> (UserCommand, tokio::sync::watch::Receiver<Option<bool>>) {
        let (tx, rx) = tokio::sync::watch::channel(None);
        (UserCommand::CheckIdle(Self(tx)), rx)
    }
    pub(crate) fn answer(self, idle: bool) {
        self.0.send_replace(Some(idle));
    }
}

/// Commands the front-end sends into the runtime.
#[derive(Debug, Clone, PartialEq)]
// The largest variant carries a whole `ModeDefinition`; boxing it would add an
// allocation to a channel that is written once per user action.
#[allow(clippy::large_enum_variant)]
pub enum UserCommand {
    /// Check whether this runtime can exit without interrupting current or queued work.
    CheckIdle(IdleProbe),
    /// Start a new turn with a user message.
    SendMessage {
        /// Message text.
        content: String,
        /// Inline images attached to the message as `data:` URLs.
        images: Vec<String>,
    },
    /// A verified interactive desktop composer submission. Unlike queued jobs,
    /// worker instructions or remote messages, its own bounded topic can grant
    /// scope for a routine public lookup when the conversation explicitly uses Auto.
    SendComposerMessage {
        content: String,
        images: Vec<String>,
    },
    /// Add user input to this exact active turn without cancelling its stream or tools.
    /// The caller retains the payload until it receives an applied/rejected receipt.
    Supplement {
        turn_id: TurnId,
        request_id: u64,
        content: String,
        images: Vec<String>,
    },
    /// Atomically withdraw an unconsumed [`UserCommand::Supplement`] before the next
    /// model step consumes it. Emits `SupplementRejected { reason: "withdrawn" }` on
    /// success, or does nothing if it was already applied or the turn ended.
    WithdrawSupplement { turn_id: TurnId, request_id: u64 },
    /// Answer a pending [`ApprovalRequest`]; this is the only approval command.
    RespondApproval {
        /// Tool call id the decision belongs to.
        call_id: String,
        /// Approve or reject.
        decision: ApprovalDecision,
    },
    /// Cancel the running turn immediately.
    CancelCurrentTurn,
    /// Manually compact older conversation history while preserving recent turns.
    CompactConversation,
    /// Hot-swap runtime configuration (model, endpoint, key, max steps, context budget)
    /// for subsequent turns.
    UpdateConfig {
        /// New configuration to apply.
        config: crate::config::AgentConfig,
    },
    /// Hot-swap connected MCP tools for subsequent turns without restarting the session.
    SyncMcpTools {
        /// Tool names from the previous MCP generation to remove before inserting `tools`.
        removed: Vec<String>,
        /// New connected MCP tool set (may be empty when all servers were disabled/removed).
        tools: crate::mcp::McpToolSet,
    },
    /// Update the disabled skill IDs live without clobbering per-session model or permission modes.
    SetDisabledSkills {
        /// Complete list of disabled skill identifiers.
        disabled_skills: Vec<String>,
    },
    /// Apply an explicit composer permission choice at the next tool decision.
    /// Never resolves an outstanding approval or replaces the running model.
    SetPermissionMode {
        /// New permission mode; hard restrictions remain in force.
        mode: crate::config::PermissionMode,
    },
    /// Forget every "allow for this session" approval granted so far.
    ClearSessionApprovals,
    /// Set or update one tool's permission policy (`allow` / `ask` / `deny`) live.
    SetToolPermission {
        /// Exact tool name.
        tool_name: String,
        /// New policy.
        permission: crate::config::ToolPermission,
    },
    /// Raise or lower the hard per-turn permission ceiling (`read-only` / `allow-edits` / `full`).
    SetTurnPermissionCeiling {
        /// New ceiling.
        ceiling: crate::config::TurnPermissionCeiling,
    },
    /// Explicitly approve an additional directory outside the workspace root for this runtime.
    GrantExternalPath {
        /// Directory path outside the workspace root.
        path: std::path::PathBuf,
    },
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
