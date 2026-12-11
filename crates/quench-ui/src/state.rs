//! The pure-Rust view model behind the Quench desktop workbench.
//!
//! This module owns every piece of session state the UI renders and every state transition the
//! kernel's [`AgentEvent`] stream drives. It deliberately depends on **no** GPUI type: the whole
//! reducer can be exercised headless, so the interaction rules (streaming text, tool cards,
//! approvals, cancellation, usage accounting) are unit tested without opening a window.
//!
//! The only side effect an intent method has is returning the [`UserCommand`] the caller must hand
//! to [`crate::bridge::TokioAgentBridge::send`]; nothing here talks to the kernel or the disk.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use quench_core::{AgentEvent, AgentState, ApprovalDecision, ApprovalRequest, TurnId, UserCommand};
use serde_json::Value;

/// Character ceiling for one tool's streamed command output, so a chatty command cannot grow the
/// session without bound. Applied to the retained text, the rest is dropped and reported.
pub const MAX_COMMAND_OUTPUT_CHARS: usize = 64 * 1024;

/// Suffix appended to a truncated command-output buffer.
pub const TRUNCATED_MARKER: &str = "\n… [output truncated]";

/// Identifier of one timeline row.
pub type ItemId = u64;

/// Status of a tool-call card in the timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCardStatus {
    /// The kernel asked for approval and is waiting for the user.
    PendingApproval,
    /// The tool is executing (or was approved and is about to execute).
    Running,
    /// The tool returned successfully.
    Succeeded,
    /// The tool returned an error.
    Failed,
    /// The user rejected the tool call.
    Rejected,
    /// The turn was cancelled before the tool finished.
    Cancelled,
}

impl ToolCardStatus {
    /// Short label rendered on the card header.
    pub fn label(&self) -> &'static str {
        match self {
            Self::PendingApproval => "awaiting approval",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Rejected => "rejected",
            Self::Cancelled => "cancelled",
        }
    }

    /// Whether the tool is still in flight (not a terminal state yet).
    pub fn is_pending(&self) -> bool {
        matches!(self, Self::PendingApproval | Self::Running)
    }
}

/// Severity of a [`TimelineItem::SystemNotice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeLevel {
    /// Neutral, informational line.
    Info,
    /// Something went wrong (kernel error, bridge failure).
    Error,
    /// The user or the agent interrupted the turn.
    Warning,
}

/// One row in the conversation timeline.
#[derive(Debug, Clone, PartialEq)]
pub enum TimelineItem {
    /// A message the user sent.
    UserMessage {
        /// Stable row id.
        id: ItemId,
        /// Raw message text.
        text: String,
    },
    /// An assistant message, possibly still streaming.
    AssistantMessage {
        /// Stable row id.
        id: ItemId,
        /// Turn the message belongs to.
        turn_id: TurnId,
        /// Accumulated Markdown text.
        text: String,
        /// Whether text deltas may still be appended.
        streaming: bool,
    },
    /// One tool invocation, rendered as a collapsible card.
    ToolCallCard {
        /// Stable row id.
        id: ItemId,
        /// Turn the call belongs to.
        turn_id: TurnId,
        /// Provider-assigned call id.
        call_id: String,
        /// Tool name.
        tool_name: String,
        /// One-line, human readable argument summary.
        summary: String,
        /// Pretty-printed JSON arguments.
        arguments_pretty: String,
        /// Current status.
        status: ToolCardStatus,
        /// Whether the details section is expanded.
        expanded: bool,
        /// Wall-clock duration once the tool finished.
        duration_ms: Option<u128>,
        /// Final tool output forwarded to the LLM.
        output: String,
        /// Streamed command output (stdout/stderr combined).
        command_output: String,
        /// Whether `command_output` hit [`MAX_COMMAND_OUTPUT_CHARS`].
        command_output_truncated: bool,
        /// When execution started, used to compute `duration_ms`.
        started_at: Option<Instant>,
    },
    /// A non-conversational notice (error, cancellation, bridge status).
    SystemNotice {
        /// Stable row id.
        id: ItemId,
        /// Severity.
        level: NoticeLevel,
        /// Message body.
        text: String,
    },
}

impl TimelineItem {
    /// Stable row id.
    pub fn id(&self) -> ItemId {
        match self {
            Self::UserMessage { id, .. }
            | Self::AssistantMessage { id, .. }
            | Self::ToolCallCard { id, .. }
            | Self::SystemNotice { id, .. } => *id,
        }
    }

    /// The assistant message this item is, if any.
    pub fn as_assistant(&self) -> Option<(&TurnId, &str, bool)> {
        match self {
            Self::AssistantMessage {
                turn_id,
                text,
                streaming,
                ..
            } => Some((turn_id, text.as_str(), *streaming)),
            _ => None,
        }
    }

    /// The tool card this item is, if any.
    pub fn as_tool_card(&self) -> Option<&TimelineItem> {
        match self {
            Self::ToolCallCard { .. } => Some(self),
            _ => None,
        }
    }
}

/// What the caller has to do after applying an event or calling an intent method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReduceEffect {
    /// The state changed and the view must be repainted.
    pub repaint: bool,
    /// A timeline row was appended (the virtual list must grow).
    pub appended: bool,
    /// The last row's text changed (the virtual list must remeasure it).
    pub updated_last: bool,
}

impl ReduceEffect {
    /// Nothing observable changed.
    pub const NONE: Self = Self {
        repaint: false,
        appended: false,
        updated_last: false,
    };

    /// A repaint is required but neither the row count nor the last row's text changed.
    pub const REPAINT: Self = Self {
        repaint: true,
        appended: false,
        updated_last: false,
    };

    /// One row was appended at the end.
    pub const APPENDED: Self = Self {
        repaint: true,
        appended: true,
        updated_last: false,
    };

    /// Rows changed in place (a card expanded, a status flipped, text appended).
    pub const UPDATED: Self = Self {
        repaint: true,
        appended: false,
        updated_last: false,
    };

    /// Whether the view has to repaint at all.
    pub fn is_visible(self) -> bool {
        self.repaint
    }

    /// The append and update effect merged into one.
    fn merge(self, other: Self) -> Self {
        Self {
            repaint: self.repaint || other.repaint,
            appended: self.appended || other.appended,
            updated_last: self.updated_last || other.updated_last,
        }
    }
}

/// Classification of one line of a unified diff, used for red/green rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    /// File headers: `diff --git`, `---`, `+++`, `index ...`.
    Header,
    /// Hunk header: `@@ -a,b +c,d @@`.
    Hunk,
    /// Added line (`+`).
    Added,
    /// Removed line (`-`).
    Removed,
    /// Unchanged context line (` ` or empty).
    Context,
}

/// One classified line of a unified diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    /// Line class.
    pub kind: DiffLineKind,
    /// The line content, including its leading marker character.
    pub text: String,
}

/// Splits a unified diff into classified lines, preserving order and empty trailing lines.
///
/// `\r\n` and `\n` are both accepted; a trailing newline does not produce a spurious empty line.
pub fn parse_unified_diff(diff: &str) -> Vec<DiffLine> {
    let mut lines: Vec<&str> = diff.split('\n').collect();
    if matches!(lines.last(), Some(last) if last.is_empty()) {
        lines.pop();
    }

    let mut in_hunk = false;
    lines
        .into_iter()
        .map(|raw| {
            let line = raw.strip_suffix('\r').unwrap_or(raw);
            let kind = if line.starts_with("@@") {
                in_hunk = true;
                DiffLineKind::Hunk
            } else if line.starts_with("diff ")
                || (!in_hunk && (line.starts_with("--- ") || line.starts_with("+++ ")))
                || line.starts_with("index ")
                || line.starts_with("new file mode")
                || line.starts_with("deleted file mode")
                || line.starts_with("similarity index")
                || line.starts_with("rename from")
                || line.starts_with("rename to")
            {
                DiffLineKind::Header
            } else if line.starts_with('+') {
                DiffLineKind::Added
            } else if line.starts_with('-') {
                DiffLineKind::Removed
            } else {
                DiffLineKind::Context
            };
            DiffLine {
                kind,
                text: line.to_string(),
            }
        })
        .collect()
}

/// Counts added and removed lines of a unified diff.
pub fn diff_stats(diff: &str) -> (usize, usize) {
    let mut additions = 0;
    let mut deletions = 0;
    for line in parse_unified_diff(diff) {
        match line.kind {
            DiffLineKind::Added => additions += 1,
            DiffLineKind::Removed => deletions += 1,
            DiffLineKind::Header | DiffLineKind::Hunk | DiffLineKind::Context => {}
        }
    }
    (additions, deletions)
}

/// Extracts a short readable summary from a tool call's JSON arguments.
///
/// Prefers the fields that identify the target of the call (`path`, `command`, `pattern`, ...)
/// and falls back to a compact JSON rendering of the whole object.
pub fn summarize_arguments(tool_name: &str, arguments: &Value) -> String {
    const KEYS: [&str; 6] = ["path", "command", "pattern", "file_path", "query", "url"];
    if let Value::Object(map) = arguments {
        for key in KEYS {
            match map.get(key) {
                Some(Value::String(value)) if !value.is_empty() => return value.clone(),
                Some(Value::Array(items)) if !items.is_empty() => {
                    let joined = items
                        .iter()
                        .map(|item| match item {
                            Value::String(text) => text.clone(),
                            other => other.to_string(),
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    return joined;
                }
                _ => {}
            }
        }
    }
    let compact = arguments.to_string();
    if compact == "{}" || compact == "null" {
        tool_name.to_string()
    } else {
        compact
    }
}

/// Truncates `text` so it never exceeds [`MAX_COMMAND_OUTPUT_CHARS`] characters.
///
/// Returns the retained text and whether truncation happened. Char-boundary safe.
pub fn clamp_command_output(text: &str) -> (String, bool) {
    if text.chars().count() <= MAX_COMMAND_OUTPUT_CHARS {
        return (text.to_string(), false);
    }
    let kept: String = text.chars().take(MAX_COMMAND_OUTPUT_CHARS).collect();
    (format!("{kept}{TRUNCATED_MARKER}"), true)
}

fn pretty_arguments(arguments: &Value) -> String {
    serde_json::to_string_pretty(arguments).unwrap_or_else(|_| arguments.to_string())
}

/// The complete, GPUI-free state of one Quench workbench session.
#[derive(Debug, Clone)]
pub struct AppState {
    /// Workspace the kernel is bound to.
    pub workspace: PathBuf,
    /// Model identifier shown in the top bar.
    pub model: String,
    /// Latest runtime state reported by the kernel.
    pub agent_state: AgentState,
    /// Cumulative prompt tokens.
    pub prompt_tokens: u64,
    /// Cumulative completion tokens.
    pub completion_tokens: u64,
    /// Conversation timeline in display order.
    pub items: Vec<TimelineItem>,
    /// Approval the kernel is currently blocked on, if any.
    pub pending_approval: Option<ApprovalRequest>,
    next_id: ItemId,
}

impl AppState {
    /// Creates an empty session for `workspace` and `model`.
    pub fn new(workspace: impl Into<PathBuf>, model: impl Into<String>) -> Self {
        Self {
            workspace: workspace.into(),
            model: model.into(),
            agent_state: AgentState::Idle,
            prompt_tokens: 0,
            completion_tokens: 0,
            items: Vec::new(),
            pending_approval: None,
            next_id: 1,
        }
    }

    /// Total tokens reported so far.
    pub fn total_tokens(&self) -> u64 {
        self.prompt_tokens + self.completion_tokens
    }

    /// Whether a turn is in flight.
    pub fn is_busy(&self) -> bool {
        !matches!(self.agent_state, AgentState::Idle)
    }

    fn alloc_id(&mut self) -> ItemId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn push_item(&mut self, item: TimelineItem) -> ReduceEffect {
        self.items.push(item);
        ReduceEffect::APPENDED
    }

    /// Appends an informational notice.
    pub fn push_notice(&mut self, level: NoticeLevel, text: impl Into<String>) -> ReduceEffect {
        let id = self.alloc_id();
        self.push_item(TimelineItem::SystemNotice {
            id,
            level,
            text: text.into(),
        })
    }

    /// Records what the user typed and returns the command to send.
    ///
    /// Rejects blank input and refuses to start a turn while one is running.
    pub fn submit_user_message(&mut self, text: &str) -> Option<UserCommand> {
        let trimmed = text.trim();
        if trimmed.is_empty() || self.is_busy() {
            return None;
        }
        let id = self.alloc_id();
        self.items.push(TimelineItem::UserMessage {
            id,
            text: text.to_string(),
        });
        Some(UserCommand::SendMessage {
            content: text.to_string(),
        })
    }

    /// Ends any streaming assistant message.
    fn seal_streaming(&mut self) -> bool {
        let mut changed = false;
        for item in &mut self.items {
            if let TimelineItem::AssistantMessage { streaming, .. } = item
                && *streaming
            {
                *streaming = false;
                changed = true;
            }
        }
        changed
    }

    /// Index of the tool card belonging to `call_id` (latest match wins).
    fn tool_card_index(&self, call_id: &str) -> Option<usize> {
        self.items.iter().rposition(
            |item| matches!(item, TimelineItem::ToolCallCard { call_id: id, .. } if id == call_id),
        )
    }

    /// Applies one kernel event to the state.
    pub fn apply_event(&mut self, event: AgentEvent) -> ReduceEffect {
        match event {
            AgentEvent::StateChanged { state } => {
                let changed = self.agent_state != state;
                self.agent_state = state;
                if changed {
                    ReduceEffect::REPAINT
                } else {
                    ReduceEffect::NONE
                }
            }
            AgentEvent::TextDelta { turn_id, delta } => {
                let can_append = matches!(
                    self.items.last(),
                    Some(TimelineItem::AssistantMessage { turn_id: id, streaming: true, .. })
                        if *id == turn_id
                );
                if can_append {
                    if let Some(TimelineItem::AssistantMessage { text, .. }) = self.items.last_mut()
                    {
                        text.push_str(&delta);
                    }
                    ReduceEffect {
                        repaint: true,
                        appended: false,
                        updated_last: true,
                    }
                } else {
                    let id = self.alloc_id();
                    self.push_item(TimelineItem::AssistantMessage {
                        id,
                        turn_id,
                        text: delta,
                        streaming: true,
                    })
                }
            }
            AgentEvent::ToolCallRequested {
                turn_id,
                call_id,
                tool_name,
                arguments,
            } => {
                self.seal_streaming();
                let summary = summarize_arguments(&tool_name, &arguments);
                let arguments_pretty = pretty_arguments(&arguments);
                let id = self.alloc_id();
                self.push_item(TimelineItem::ToolCallCard {
                    id,
                    turn_id,
                    call_id,
                    tool_name,
                    summary,
                    arguments_pretty,
                    status: ToolCardStatus::Running,
                    expanded: false,
                    duration_ms: None,
                    output: String::new(),
                    command_output: String::new(),
                    command_output_truncated: false,
                    started_at: Some(Instant::now()),
                })
            }
            AgentEvent::ApprovalPending { request } => {
                if let Some(index) = self.tool_card_index(&request.call_id)
                    && let TimelineItem::ToolCallCard { status, .. } = &mut self.items[index]
                {
                    *status = ToolCardStatus::PendingApproval;
                }
                self.pending_approval = Some(request);
                ReduceEffect::UPDATED
            }
            AgentEvent::CommandOutput { call_id, chunk, .. } => {
                let Some(index) = self.tool_card_index(&call_id) else {
                    return ReduceEffect::NONE;
                };
                let TimelineItem::ToolCallCard {
                    command_output,
                    command_output_truncated,
                    started_at,
                    ..
                } = &mut self.items[index]
                else {
                    return ReduceEffect::NONE;
                };
                if *command_output_truncated {
                    return ReduceEffect::NONE;
                }
                command_output.push_str(&chunk);
                let (clamped, truncated) = clamp_command_output(command_output);
                if truncated {
                    *command_output = clamped;
                    *command_output_truncated = true;
                }
                if started_at.is_none() {
                    *started_at = Some(Instant::now());
                }
                ReduceEffect {
                    repaint: true,
                    appended: false,
                    updated_last: index + 1 == self.items.len(),
                }
            }
            AgentEvent::ToolCallFinished {
                call_id,
                output,
                is_error,
                ..
            } => {
                let matches_pending = self
                    .pending_approval
                    .as_ref()
                    .is_some_and(|request| request.call_id == call_id);
                if matches_pending {
                    self.pending_approval = None;
                }
                let Some(index) = self.tool_card_index(&call_id) else {
                    return if matches_pending {
                        ReduceEffect::REPAINT
                    } else {
                        ReduceEffect::NONE
                    };
                };
                if let TimelineItem::ToolCallCard {
                    status,
                    output: card_output,
                    duration_ms,
                    started_at,
                    ..
                } = &mut self.items[index]
                {
                    *status = if is_error {
                        ToolCardStatus::Failed
                    } else {
                        ToolCardStatus::Succeeded
                    };
                    *card_output = output;
                    *duration_ms = started_at
                        .take()
                        .map(|started| started.elapsed().as_millis());
                }
                ReduceEffect::UPDATED
            }
            AgentEvent::UsageUpdated {
                prompt_tokens,
                completion_tokens,
                ..
            } => {
                self.prompt_tokens += u64::from(prompt_tokens);
                self.completion_tokens += u64::from(completion_tokens);
                ReduceEffect::REPAINT
            }
            AgentEvent::TurnCompleted {
                turn_id,
                final_text,
            } => {
                let mut effect = ReduceEffect::NONE;
                let has_streaming = matches!(
                    self.items.last(),
                    Some(TimelineItem::AssistantMessage { turn_id: id, streaming: true, .. })
                        if *id == turn_id
                );
                if has_streaming
                    && let Some(TimelineItem::AssistantMessage {
                        text, streaming, ..
                    }) = self.items.last_mut()
                {
                    // Backfill when the stream produced nothing but the kernel has final text.
                    if text.is_empty() && !final_text.is_empty() {
                        text.clone_from(&final_text);
                    }
                    *streaming = false;
                    effect = ReduceEffect {
                        repaint: true,
                        appended: false,
                        updated_last: true,
                    };
                } else if self.seal_streaming() {
                    effect = ReduceEffect::UPDATED;
                }
                if self.pending_approval.take().is_some() {
                    effect = effect.merge(ReduceEffect::UPDATED);
                }
                effect
            }
            AgentEvent::TurnCancelled { turn_id } => {
                let mut effect = ReduceEffect::NONE;
                if self.seal_streaming() {
                    effect = ReduceEffect::UPDATED;
                }
                for item in &mut self.items {
                    if let TimelineItem::ToolCallCard {
                        turn_id: card_turn,
                        status,
                        started_at,
                        duration_ms,
                        ..
                    } = item
                        && *card_turn == turn_id
                        && status.is_pending()
                    {
                        *duration_ms = started_at.take().map(|s| s.elapsed().as_millis());
                        *status = ToolCardStatus::Cancelled;
                        effect = ReduceEffect::UPDATED;
                    }
                }
                if self.pending_approval.take().is_some() {
                    effect = ReduceEffect::UPDATED;
                }
                if self.agent_state == AgentState::Cancelling {
                    self.agent_state = AgentState::Idle;
                }
                effect.merge(
                    self.push_notice(NoticeLevel::Warning, format!("turn {turn_id} cancelled")),
                )
            }
            AgentEvent::Error { turn_id, message } => {
                let mut effect = ReduceEffect::NONE;
                if self.seal_streaming() {
                    effect = ReduceEffect::UPDATED;
                }
                if self.pending_approval.take().is_some() {
                    effect = ReduceEffect::UPDATED;
                }
                let text = match turn_id {
                    Some(turn_id) => format!("turn {turn_id}: {message}"),
                    None => message,
                };
                effect.merge(self.push_notice(NoticeLevel::Error, text))
            }
        }
    }

    /// Expands or collapses the tool card for `call_id`; returns the new expanded state.
    pub fn toggle_tool_card(&mut self, call_id: &str) -> bool {
        match self.tool_card_index(call_id) {
            Some(index) => {
                if let TimelineItem::ToolCallCard { expanded, .. } = &mut self.items[index] {
                    *expanded = !*expanded;
                    return *expanded;
                }
                false
            }
            None => false,
        }
    }

    /// Whether the tool card for `call_id` is expanded.
    pub fn is_card_expanded(&self, call_id: &str) -> bool {
        match self.tool_card_index(call_id) {
            Some(index) => matches!(
                &self.items[index],
                TimelineItem::ToolCallCard { expanded: true, .. }
            ),
            None => false,
        }
    }

    /// The tool card belonging to `call_id`, if present.
    pub fn tool_card(&self, call_id: &str) -> Option<&TimelineItem> {
        self.tool_card_index(call_id)
            .and_then(|index| self.items[index].as_tool_card())
    }

    /// Approves the pending request and returns the command to send.
    pub fn approve_pending(&mut self) -> Option<UserCommand> {
        let request = self.pending_approval.take()?;
        self.set_card_status(&request.call_id, ToolCardStatus::Running);
        Some(UserCommand::RespondApproval {
            call_id: request.call_id,
            decision: ApprovalDecision::Approve,
        })
    }

    /// Rejects the pending request (optionally with a reason) and returns the command to send.
    pub fn reject_pending(&mut self, reason: Option<String>) -> Option<UserCommand> {
        let request = self.pending_approval.take()?;
        self.set_card_status(&request.call_id, ToolCardStatus::Rejected);
        let reason = reason
            .map(|reason| reason.trim().to_string())
            .filter(|r| !r.is_empty());
        Some(UserCommand::RespondApproval {
            call_id: request.call_id,
            decision: ApprovalDecision::Reject { reason },
        })
    }

    fn set_card_status(&mut self, call_id: &str, status: ToolCardStatus) -> bool {
        match self.tool_card_index(call_id) {
            Some(index) => {
                if let TimelineItem::ToolCallCard {
                    status: card_status,
                    started_at,
                    ..
                } = &mut self.items[index]
                {
                    *card_status = status;
                    if status == ToolCardStatus::Running && started_at.is_none() {
                        *started_at = Some(Instant::now());
                    }
                    return true;
                }
                false
            }
            None => false,
        }
    }

    /// Requests cancellation of the running turn; only valid while a turn is in flight.
    pub fn cancel_current_turn(&mut self) -> Option<UserCommand> {
        if !self.is_busy() || self.agent_state == AgentState::Cancelling {
            return None;
        }
        self.agent_state = AgentState::Cancelling;
        Some(UserCommand::CancelCurrentTurn)
    }

    /// Resets the session (timeline, usage, approval, runtime state) for a new workspace.
    pub fn reset_for_workspace(&mut self, new_workspace: PathBuf) {
        let model = std::mem::take(&mut self.model);
        *self = Self::new(new_workspace, model);
    }

    /// Human readable elapsed time of a tool card, if it has finished.
    pub fn card_duration(&self, call_id: &str) -> Option<Duration> {
        match self.tool_card_index(call_id) {
            Some(index) => match &self.items[index] {
                TimelineItem::ToolCallCard { duration_ms, .. } => duration_ms
                    .map(|ms| Duration::from_millis(u64::try_from(ms).unwrap_or(u64::MAX))),
                _ => None,
            },
            None => None,
        }
    }

    /// Snapshot of the timeline for the virtual list (row count).
    pub fn item_count(&self) -> usize {
        self.items.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quench_core::{ApprovalKind, DiffPreview};
    use serde_json::json;

    fn diff_preview() -> DiffPreview {
        DiffPreview {
            display_path: "src/main.rs".to_string(),
            unified_diff:
                "--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1,2 +1,2 @@\n-old\n+new\n ctx\n"
                    .to_string(),
            additions: 1,
            deletions: 1,
            base_sha256: Some("abc".to_string()),
        }
    }

    fn diff_request(call_id: &str) -> ApprovalRequest {
        ApprovalRequest {
            turn_id: 1,
            call_id: call_id.to_string(),
            kind: ApprovalKind::Diff {
                tool_name: "edit_file".to_string(),
                preview: diff_preview(),
            },
        }
    }

    fn tool_execution_request(call_id: &str) -> ApprovalRequest {
        ApprovalRequest {
            turn_id: 1,
            call_id: call_id.to_string(),
            kind: ApprovalKind::ToolExecution {
                tool_name: "run_command".to_string(),
                summary: "cargo test".to_string(),
                arguments: json!({"command": "cargo test"}),
            },
        }
    }

    fn started_state() -> AppState {
        let mut state = AppState::new("C:/work", "deepseek");
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
        state
    }

    fn card<'a>(state: &'a AppState, call_id: &str) -> &'a TimelineItem {
        state
            .items
            .iter()
            .find(|item| matches!(item, TimelineItem::ToolCallCard { call_id: id, .. } if id == call_id))
            .expect("tool card present")
    }

    fn card_status(state: &AppState, call_id: &str) -> ToolCardStatus {
        match card(state, call_id) {
            TimelineItem::ToolCallCard { status, .. } => *status,
            _ => unreachable!(),
        }
    }

    fn card_output(state: &AppState, call_id: &str) -> String {
        match card(state, call_id) {
            TimelineItem::ToolCallCard { command_output, .. } => command_output.clone(),
            _ => unreachable!(),
        }
    }

    #[test]
    fn submit_rejects_blank_and_busy_then_records_message() {
        let mut state = AppState::new("C:/work", "m");
        assert_eq!(state.submit_user_message("   \n "), None);
        assert!(state.items.is_empty(), "blank input must not be recorded");

        let command = state
            .submit_user_message("hello")
            .expect("idle accepts input");
        assert_eq!(
            command,
            UserCommand::SendMessage {
                content: "hello".to_string()
            }
        );
        assert_eq!(state.items.len(), 1);
        assert!(matches!(
            &state.items[0],
            TimelineItem::UserMessage { text, .. } if text == "hello"
        ));

        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
        assert!(state.is_busy());
        assert_eq!(
            state.submit_user_message("again"),
            None,
            "a busy session must reject new messages"
        );
        assert_eq!(state.items.len(), 1);
    }

    #[test]
    fn text_deltas_stream_into_one_message_and_tool_calls_start_a_new_block() {
        let mut state = started_state();
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 1,
            delta: "Hello".to_string(),
        });
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 1,
            delta: ", world".to_string(),
        });
        assert_eq!(state.items.len(), 1);
        assert!(matches!(
            &state.items[0],
            TimelineItem::AssistantMessage { text, streaming: true, .. } if text == "Hello, world"
        ));

        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 1,
            call_id: "c1".to_string(),
            tool_name: "read_file".to_string(),
            arguments: json!({"path": "src/lib.rs"}),
        });
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 1,
            delta: "second block".to_string(),
        });
        assert_eq!(state.items.len(), 3, "tool call splits the assistant text");
        match &state.items[2] {
            TimelineItem::AssistantMessage {
                text, streaming, ..
            } => {
                assert_eq!(text, "second block");
                assert!(streaming);
            }
            other => panic!("expected a new assistant message, got {other:?}"),
        }
        // The first message is sealed by the intervening card.
        assert!(matches!(
            &state.items[0],
            TimelineItem::AssistantMessage {
                streaming: false,
                ..
            }
        ));
    }

    #[test]
    fn tool_call_requested_summarizes_arguments_and_starts_folded() {
        let mut state = started_state();
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 1,
            call_id: "c1".to_string(),
            tool_name: "run_command".to_string(),
            arguments: json!({"command": "cargo test --workspace", "timeout_ms": 1000}),
        });
        let TimelineItem::ToolCallCard {
            summary,
            arguments_pretty,
            expanded,
            status,
            tool_name,
            ..
        } = card(&state, "c1")
        else {
            panic!("expected tool card");
        };
        assert_eq!(tool_name, "run_command");
        assert_eq!(summary, "cargo test --workspace");
        assert!(arguments_pretty.contains("\"timeout_ms\": 1000"));
        assert!(
            arguments_pretty.contains('\n'),
            "arguments are pretty printed"
        );
        assert!(!expanded, "cards start collapsed");
        assert_eq!(*status, ToolCardStatus::Running);
    }

    #[test]
    fn diff_approval_flow_approve_finish_and_complete() {
        let mut state = started_state();
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 1,
            call_id: "c1".to_string(),
            tool_name: "edit_file".to_string(),
            arguments: json!({"path": "src/main.rs"}),
        });
        state.apply_event(AgentEvent::ApprovalPending {
            request: diff_request("c1"),
        });
        assert_eq!(card_status(&state, "c1"), ToolCardStatus::PendingApproval);
        assert_eq!(
            state.agent_state,
            AgentState::Thinking,
            "the approval request itself does not change the runtime state"
        );
        assert!(matches!(
            state.pending_approval.as_ref().map(|r| &r.kind),
            Some(ApprovalKind::Diff { preview, .. }) if preview.display_path == "src/main.rs"
        ));

        let command = state.approve_pending().expect("approve sends a command");
        assert_eq!(
            command,
            UserCommand::RespondApproval {
                call_id: "c1".to_string(),
                decision: ApprovalDecision::Approve,
            }
        );
        assert!(state.pending_approval.is_none());
        assert_eq!(card_status(&state, "c1"), ToolCardStatus::Running);

        state.apply_event(AgentEvent::ToolCallFinished {
            turn_id: 1,
            call_id: "c1".to_string(),
            tool_name: "edit_file".to_string(),
            output: "updated src/main.rs".to_string(),
            is_error: false,
        });
        assert_eq!(card_status(&state, "c1"), ToolCardStatus::Succeeded);
        let TimelineItem::ToolCallCard {
            duration_ms,
            output,
            ..
        } = card(&state, "c1")
        else {
            panic!("expected tool card");
        };
        assert!(duration_ms.is_some(), "duration must be recorded");
        assert_eq!(output, "updated src/main.rs");

        state.apply_event(AgentEvent::TextDelta {
            turn_id: 1,
            delta: "done".to_string(),
        });
        state.apply_event(AgentEvent::TurnCompleted {
            turn_id: 1,
            final_text: "done".to_string(),
        });
        assert!(matches!(
            state.items.last(),
            Some(TimelineItem::AssistantMessage { text, streaming: false, .. }) if text == "done"
        ));
        assert!(state.pending_approval.is_none());
    }

    #[test]
    fn failed_tool_marks_the_card_failed() {
        let mut state = started_state();
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 1,
            call_id: "c1".to_string(),
            tool_name: "run_command".to_string(),
            arguments: json!({"command": "false"}),
        });
        state.apply_event(AgentEvent::ToolCallFinished {
            turn_id: 1,
            call_id: "c1".to_string(),
            tool_name: "run_command".to_string(),
            output: "exit code 1".to_string(),
            is_error: true,
        });
        assert_eq!(card_status(&state, "c1"), ToolCardStatus::Failed);
    }

    #[test]
    fn reject_pending_sends_reason_and_marks_the_card() {
        let mut state = started_state();
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 1,
            call_id: "c1".to_string(),
            tool_name: "edit_file".to_string(),
            arguments: json!({"path": "src/main.rs"}),
        });
        state.apply_event(AgentEvent::ApprovalPending {
            request: diff_request("c1"),
        });

        let command = state
            .reject_pending(Some("not safe".to_string()))
            .expect("reject sends a command");
        assert_eq!(
            command,
            UserCommand::RespondApproval {
                call_id: "c1".to_string(),
                decision: ApprovalDecision::Reject {
                    reason: Some("not safe".to_string()),
                },
            }
        );
        assert!(state.pending_approval.is_none());
        assert_eq!(card_status(&state, "c1"), ToolCardStatus::Rejected);
        assert_eq!(
            state.reject_pending(Some("again".to_string())),
            None,
            "no approval is pending any more"
        );
    }

    #[test]
    fn reject_without_reason_normalizes_blank_input() {
        let mut state = started_state();
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 1,
            call_id: "c1".to_string(),
            tool_name: "edit_file".to_string(),
            arguments: json!({"path": "a.txt"}),
        });
        state.apply_event(AgentEvent::ApprovalPending {
            request: diff_request("c1"),
        });
        let command = state
            .reject_pending(Some("   ".to_string()))
            .expect("command");
        assert_eq!(
            command,
            UserCommand::RespondApproval {
                call_id: "c1".to_string(),
                decision: ApprovalDecision::Reject { reason: None },
            }
        );
    }

    #[test]
    fn tool_execution_approval_streams_command_output_until_finished() {
        let mut state = started_state();
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 1,
            call_id: "c9".to_string(),
            tool_name: "run_command".to_string(),
            arguments: json!({"command": "cargo test"}),
        });
        state.apply_event(AgentEvent::ApprovalPending {
            request: tool_execution_request("c9"),
        });
        assert!(matches!(
            state.pending_approval.as_ref().map(|r| &r.kind),
            Some(ApprovalKind::ToolExecution { summary, .. }) if summary == "cargo test"
        ));
        state.approve_pending().expect("approve");

        for chunk in ["Compiling ", "quench-core ", "ok\n"] {
            state.apply_event(AgentEvent::CommandOutput {
                turn_id: 1,
                call_id: "c9".to_string(),
                stream: quench_core::OutputStream::Stdout,
                chunk: chunk.to_string(),
            });
        }
        assert_eq!(card_output(&state, "c9"), "Compiling quench-core ok\n");
        let effect = state.apply_event(AgentEvent::CommandOutput {
            turn_id: 1,
            call_id: "c9".to_string(),
            stream: quench_core::OutputStream::Stderr,
            chunk: "warn: unused".to_string(),
        });
        assert!(!effect.appended);
        assert_eq!(
            card_output(&state, "c9"),
            "Compiling quench-core ok\nwarn: unused"
        );

        state.apply_event(AgentEvent::ToolCallFinished {
            turn_id: 1,
            call_id: "c9".to_string(),
            tool_name: "run_command".to_string(),
            output: "all good".to_string(),
            is_error: false,
        });
        assert_eq!(card_status(&state, "c9"), ToolCardStatus::Succeeded);
        assert_eq!(
            card_output(&state, "c9"),
            "Compiling quench-core ok\nwarn: unused"
        );
    }

    #[test]
    fn command_output_is_clamped_at_the_ceiling() {
        let mut state = started_state();
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 1,
            call_id: "c1".to_string(),
            tool_name: "run_command".to_string(),
            arguments: json!({"command": "yes"}),
        });
        // Two chunks that together exceed the ceiling.
        let half = "x".repeat(MAX_COMMAND_OUTPUT_CHARS / 2 + 10);
        for _ in 0..2 {
            state.apply_event(AgentEvent::CommandOutput {
                turn_id: 1,
                call_id: "c1".to_string(),
                stream: quench_core::OutputStream::Stdout,
                chunk: half.clone(),
            });
        }
        let output = card_output(&state, "c1");
        assert!(
            output.ends_with(TRUNCATED_MARKER),
            "clamped output is marked"
        );
        assert_eq!(
            output.chars().count(),
            MAX_COMMAND_OUTPUT_CHARS + TRUNCATED_MARKER.chars().count()
        );
        assert!(matches!(
            card(&state, "c1"),
            TimelineItem::ToolCallCard {
                command_output_truncated: true,
                ..
            }
        ));
        // Further chunks are dropped instead of growing the buffer again.
        state.apply_event(AgentEvent::CommandOutput {
            turn_id: 1,
            call_id: "c1".to_string(),
            stream: quench_core::OutputStream::Stdout,
            chunk: "more".to_string(),
        });
        assert_eq!(
            card_output(&state, "c1").chars().count(),
            output.chars().count()
        );
    }

    #[test]
    fn toggle_tool_card_flips_expansion() {
        let mut state = started_state();
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 1,
            call_id: "c1".to_string(),
            tool_name: "read_file".to_string(),
            arguments: json!({"path": "a.txt"}),
        });
        assert!(!state.is_card_expanded("c1"));
        assert!(state.toggle_tool_card("c1"), "card is now expanded");
        assert!(state.is_card_expanded("c1"));
        assert!(!state.toggle_tool_card("c1"), "card is collapsed again");
        assert!(!state.is_card_expanded("c1"));
        assert!(
            !state.toggle_tool_card("missing"),
            "unknown cards report false"
        );
    }

    #[test]
    fn usage_updates_accumulate_across_steps() {
        let mut state = started_state();
        for (prompt, completion) in [(100_u32, 20_u32), (140, 35), (160, 5)] {
            state.apply_event(AgentEvent::UsageUpdated {
                turn_id: 1,
                prompt_tokens: prompt,
                completion_tokens: completion,
            });
        }
        assert_eq!(state.prompt_tokens, 400);
        assert_eq!(state.completion_tokens, 60);
        assert_eq!(state.total_tokens(), 460);
    }

    #[test]
    fn turn_cancelled_seals_stream_clears_approval_and_cancels_tools() {
        let mut state = started_state();
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 1,
            delta: "partial".to_string(),
        });
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 1,
            call_id: "done".to_string(),
            tool_name: "read_file".to_string(),
            arguments: json!({"path": "a.txt"}),
        });
        state.apply_event(AgentEvent::ToolCallFinished {
            turn_id: 1,
            call_id: "done".to_string(),
            tool_name: "read_file".to_string(),
            output: "ok".to_string(),
            is_error: false,
        });
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 1,
            call_id: "blocked".to_string(),
            tool_name: "run_command".to_string(),
            arguments: json!({"command": "ping"}),
        });
        state.apply_event(AgentEvent::ApprovalPending {
            request: tool_execution_request("blocked"),
        });
        assert!(state.cancel_current_turn().is_some());
        assert_eq!(state.agent_state, AgentState::Cancelling);

        let effect = state.apply_event(AgentEvent::TurnCancelled { turn_id: 1 });
        assert!(effect.appended, "a cancellation notice is appended");
        assert!(matches!(
            &state.items[0],
            TimelineItem::AssistantMessage {
                streaming: false,
                ..
            }
        ));
        assert_eq!(card_status(&state, "blocked"), ToolCardStatus::Cancelled);
        assert_eq!(
            card_status(&state, "done"),
            ToolCardStatus::Succeeded,
            "finished cards keep their terminal status"
        );
        assert!(state.pending_approval.is_none());
        assert!(matches!(
            state.items.last(),
            Some(TimelineItem::SystemNotice { level: NoticeLevel::Warning, text, .. })
                if text.contains("cancelled")
        ));
        assert_eq!(state.agent_state, AgentState::Idle);
    }

    #[test]
    fn cancel_is_only_sent_while_busy() {
        let mut state = AppState::new("C:/work", "m");
        assert_eq!(
            state.cancel_current_turn(),
            None,
            "idle sessions ignore cancel"
        );
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
        assert_eq!(
            state.cancel_current_turn(),
            Some(UserCommand::CancelCurrentTurn)
        );
        assert_eq!(
            state.cancel_current_turn(),
            None,
            "a second cancel is not re-sent while cancelling"
        );
    }

    #[test]
    fn error_event_seals_stream_and_records_notice() {
        let mut state = started_state();
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 1,
            delta: "half".to_string(),
        });
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 1,
            call_id: "c1".to_string(),
            tool_name: "edit_file".to_string(),
            arguments: json!({"path": "a.txt"}),
        });
        state.apply_event(AgentEvent::ApprovalPending {
            request: diff_request("c1"),
        });

        let effect = state.apply_event(AgentEvent::Error {
            turn_id: Some(1),
            message: "provider unreachable".to_string(),
        });
        assert!(effect.appended);
        assert!(state.pending_approval.is_none());
        assert!(matches!(
            &state.items[0],
            TimelineItem::AssistantMessage {
                streaming: false,
                ..
            }
        ));
        assert!(matches!(
            state.items.last(),
            Some(TimelineItem::SystemNotice { level: NoticeLevel::Error, text, .. })
                if text == "turn 1: provider unreachable"
        ));
    }

    #[test]
    fn turn_completed_backfills_empty_stream() {
        let mut state = started_state();
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 1,
            delta: String::new(),
        });
        state.apply_event(AgentEvent::TurnCompleted {
            turn_id: 1,
            final_text: "final answer".to_string(),
        });
        assert!(matches!(
            state.items.last(),
            Some(TimelineItem::AssistantMessage { text, streaming: false, .. })
                if text == "final answer"
        ));
    }

    #[test]
    fn turn_completed_for_another_turn_starts_nothing_new() {
        let mut state = started_state();
        let count = state.items.len();
        let effect = state.apply_event(AgentEvent::TurnCompleted {
            turn_id: 7,
            final_text: "orphan".to_string(),
        });
        assert_eq!(state.items.len(), count, "no message is invented");
        assert!(!effect.appended);
    }

    #[test]
    fn reset_for_workspace_clears_session_state() {
        let mut state = started_state();
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 1,
            delta: "hi".to_string(),
        });
        state.apply_event(AgentEvent::UsageUpdated {
            turn_id: 1,
            prompt_tokens: 10,
            completion_tokens: 5,
        });
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 1,
            call_id: "c1".to_string(),
            tool_name: "edit_file".to_string(),
            arguments: json!({"path": "a.txt"}),
        });
        state.apply_event(AgentEvent::ApprovalPending {
            request: diff_request("c1"),
        });

        state.reset_for_workspace(PathBuf::from("D:/other"));
        assert_eq!(state.workspace, PathBuf::from("D:/other"));
        assert_eq!(
            state.model, "deepseek",
            "the model survives a workspace switch"
        );
        assert!(state.items.is_empty());
        assert_eq!(state.prompt_tokens, 0);
        assert_eq!(state.completion_tokens, 0);
        assert!(state.pending_approval.is_none());
        assert_eq!(state.agent_state, AgentState::Idle);
        assert!(!state.is_busy());
    }

    #[test]
    fn parse_unified_diff_classifies_every_line() {
        let diff = "diff --git a/a.txt b/a.txt\nindex 123..456 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n context\n-removed\n+added\n";
        let lines = parse_unified_diff(diff);
        let kinds: Vec<DiffLineKind> = lines.iter().map(|line| line.kind).collect();
        assert_eq!(
            kinds,
            vec![
                DiffLineKind::Header,
                DiffLineKind::Header,
                DiffLineKind::Header,
                DiffLineKind::Header,
                DiffLineKind::Hunk,
                DiffLineKind::Context,
                DiffLineKind::Removed,
                DiffLineKind::Added,
            ]
        );
        assert_eq!(lines[4].text, "@@ -1,3 +1,3 @@");
        assert_eq!(lines[6].text, "-removed");
        assert_eq!(diff_stats(diff), (1, 1));
    }

    #[test]
    fn parse_unified_diff_handles_empty_and_crlf_input() {
        assert!(parse_unified_diff("").is_empty());
        let lines = parse_unified_diff("--- a\r\n+++ b\r\n@@ -1 +1 @@\r\n+line\r\n");
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[3].text, "+line", "CR is stripped");
        assert_eq!(lines[3].kind, DiffLineKind::Added);
        // A removed file header inside the file body stays an addition marker only at line 0.
        let body = parse_unified_diff("@@ -1 +1 @@\n+++not a header\n");
        assert_eq!(body[1].kind, DiffLineKind::Added);
    }

    #[test]
    fn summarize_arguments_prefers_identifying_fields() {
        assert_eq!(
            summarize_arguments("run_command", &json!({"command": "ls", "cwd": "."})),
            "ls"
        );
        assert_eq!(
            summarize_arguments("glob", &json!({"pattern": ["**/*.rs", "*.md"]})),
            "**/*.rs *.md"
        );
        assert_eq!(summarize_arguments("noop", &json!({})), "noop");
        assert_eq!(
            summarize_arguments("custom", &json!({"flag": true})),
            "{\"flag\":true}"
        );
    }
}
