//! The pure-Rust view model behind the Quench desktop workbench.
//!
//! This module owns every piece of session state the UI renders and every state transition the
//! kernel's [`AgentEvent`] stream drives. It deliberately depends on **no** GPUI type: the whole
//! reducer can be exercised headless, so the interaction rules (streaming text, tool cards,
//! approvals, cancellation, usage accounting) are unit tested without opening a window.
//!
//! The only side effect an intent method has is returning the [`UserCommand`] the caller must hand
//! to [`crate::bridge::TokioAgentBridge::send`]; nothing here talks to the kernel or the disk.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use quench_core::session::DEFAULT_SESSION_TITLE;

use quench_core::{
    AgentEvent, AgentState, AppSettings, ApprovalDecision, ApprovalRequest,
    DEFAULT_AUTO_COMPACT_RATIO, DEFAULT_CONTEXT_WINDOW_TOKENS, MergeStrategy, SessionId,
    SessionMeta, SessionRecord, TurnId, UserCommand, WorktreeDiffSummary, WorktreeMergeOptions,
    WorktreeMergeResult,
};
use serde_json::Value;

use crate::bridge::{BridgeCommand, BridgeEvent};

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
/// A provider retry the kernel is waiting on, shown above the composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryNotice {
    /// Turn being retried.
    pub turn_id: TurnId,
    /// One-based attempt about to be made.
    pub attempt: u32,
    /// Total retries the provider allows.
    pub max_attempts: u32,
    /// Backoff delay before the next attempt, in milliseconds.
    pub delay_ms: u64,
    /// Short reason safe to display.
    pub reason: String,
}

/// State of the settings panel's connection probe for one provider profile.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ConnectionTestState {
    /// No probe was started.
    #[default]
    Idle,
    /// A probe is running.
    Testing,
    /// The probe succeeded.
    Succeeded {
        /// Human readable status message.
        message: String,
        /// Round-trip latency in milliseconds.
        latency_ms: u64,
    },
    /// The probe failed.
    Failed {
        /// Human readable failure message.
        message: String,
    },
}

/// Outcome of the latest worktree merge request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeMergeFeedback {
    /// The merge finished; the result describes the commit it created.
    Merged(WorktreeMergeResult),
    /// The main worktree has uncommitted changes.
    MainDirty {
        /// Path that is dirty.
        path: String,
        /// Porcelain status lines.
        status: String,
    },
    /// The merge stopped on conflicts.
    Conflict {
        /// Branch the merge targeted.
        base_branch: String,
        /// Branch that was merged in.
        branch: String,
        /// Conflicting paths.
        conflicts: Vec<String>,
    },
    /// The request failed for another reason.
    Failed(String),
}
#[allow(clippy::large_enum_variant)]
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
        /// File the tool targets, when the arguments name one.
        file_path: Option<String>,
        /// 1-based line inside `file_path`, when the arguments name one.
        line: Option<u32>,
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
    /// A compaction divider: the kernel summarized older messages.
    ContextCompacted {
        /// Stable row id.
        id: ItemId,
        /// Message count before compaction.
        before_messages: usize,
        /// Message count after compaction.
        after_messages: usize,
        /// First characters of the generated summary.
        summary_preview: String,
        /// Whether the summary preview is expanded.
        expanded: bool,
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
            | Self::ContextCompacted { id, .. }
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

/// Extracts `(path, line)` from the arguments of file-oriented tools.
///
/// Accepts both the `path` and `file_path` argument spellings and both the `start_line` and
/// `line` line arguments; a line is only reported when it is 1-based. Returns `None` when the
/// tool is not file-oriented or the arguments carry no usable path, so timeline cards can fall
/// back to a plain text summary.
pub fn extract_file_target(tool_name: &str, arguments: &Value) -> Option<(String, Option<u32>)> {
    let supported = matches!(
        tool_name,
        "read_file" | "edit_file" | "write_file" | "grep_search"
    );
    if !supported {
        return None;
    }
    let path = ["path", "file_path"]
        .iter()
        .find_map(|key| arguments.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|path| !path.is_empty())?;
    let line = ["start_line", "line"]
        .iter()
        .find_map(|key| arguments.get(*key).and_then(Value::as_u64))
        .and_then(|line| u32::try_from(line).ok())
        .filter(|line| *line >= 1);
    Some((path.to_string(), line))
}

/// Builds the short argument summary shown on a tool card.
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

/// First characters of a compaction summary, trimmed for the divider card.
fn summary_preview(summary: &str) -> String {
    const MAX_CHARS: usize = 160;
    let trimmed = summary.trim();
    let mut preview: String = trimmed.chars().take(MAX_CHARS).collect();
    if trimmed.chars().count() > MAX_CHARS {
        preview.push('…');
    }
    preview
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
    /// Branch of the isolated worktree backing this session, when it has one.
    pub worktree_branch: Option<String>,
    /// Last computed worktree diff summary, when one was requested.
    pub worktree_diff: Option<WorktreeDiffSummary>,
    /// Retry the kernel is backing off on, cleared as soon as the turn makes progress.
    pub retry_status: Option<RetryNotice>,
    /// Prompt tokens reported by the provider for the latest request.
    pub last_prompt_tokens: Option<u32>,
    /// Context window assumed for this session's model.
    pub context_window_tokens: u32,
    /// Fraction of the context window that triggers auto-compaction.
    pub auto_compact_ratio: f32,
    /// Characters produced since the last usage report, for the live context gauge.
    pub estimated_context_chars: usize,
    /// Whether the last turn failed; shown as an error badge in the sidebar.
    pub has_error: bool,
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
            worktree_branch: None,
            worktree_diff: None,
            retry_status: None,
            last_prompt_tokens: None,
            context_window_tokens: DEFAULT_CONTEXT_WINDOW_TOKENS,
            auto_compact_ratio: DEFAULT_AUTO_COMPACT_RATIO,
            estimated_context_chars: 0,
            has_error: false,
            next_id: 1,
        }
    }

    /// Rebuilds a session from its persisted metadata and transcript.
    ///
    /// The reducer state is replayed from the append-only record log, so a reopened session shows
    /// the same turns, tool cards, notices and token counters it had when it was last closed.
    pub fn from_meta_and_records(meta: &SessionMeta, records: &[SessionRecord]) -> Self {
        let mut state = Self::new(meta.workspace.clone(), meta.model.clone());
        state.worktree_branch = meta.worktree_branch.clone();
        state.prompt_tokens = meta.prompt_tokens;
        state.completion_tokens = meta.completion_tokens;
        // Usage records are only replayed when the metadata carries no counters, so the two
        // sources are never summed twice.
        let replay_usage = meta.prompt_tokens == 0 && meta.completion_tokens == 0;

        for record in records {
            match record {
                SessionRecord::UserMessage { content, .. } => {
                    let id = state.alloc_id();
                    state.items.push(TimelineItem::UserMessage {
                        id,
                        text: content.clone(),
                    });
                }
                SessionRecord::AssistantMessage {
                    turn_id, content, ..
                } => {
                    if content.trim().is_empty() {
                        continue;
                    }
                    let id = state.alloc_id();
                    state.items.push(TimelineItem::AssistantMessage {
                        id,
                        turn_id: *turn_id,
                        text: content.clone(),
                        streaming: false,
                    });
                }
                SessionRecord::ToolCallRequested {
                    turn_id,
                    call_id,
                    tool_name,
                    arguments,
                    ..
                } => {
                    let (file_path, line) = match extract_file_target(tool_name, arguments) {
                        Some((path, line)) => (Some(path), line),
                        None => (None, None),
                    };
                    let id = state.alloc_id();
                    state.items.push(TimelineItem::ToolCallCard {
                        id,
                        turn_id: *turn_id,
                        call_id: call_id.clone(),
                        tool_name: tool_name.clone(),
                        summary: summarize_arguments(tool_name, arguments),
                        file_path,
                        line,
                        arguments_pretty: pretty_arguments(arguments),
                        status: ToolCardStatus::Running,
                        expanded: false,
                        duration_ms: None,
                        output: String::new(),
                        command_output: String::new(),
                        command_output_truncated: false,
                        started_at: None,
                    });
                }
                SessionRecord::ApprovalResolved {
                    call_id, decision, ..
                } => {
                    let status = match decision {
                        ApprovalDecision::Approve => ToolCardStatus::Running,
                        ApprovalDecision::Reject { .. } => ToolCardStatus::Rejected,
                    };
                    state.set_card_status(call_id, status);
                }
                SessionRecord::ToolCallFinished {
                    call_id,
                    output,
                    is_error,
                    ..
                } => {
                    let status = if *is_error {
                        ToolCardStatus::Failed
                    } else {
                        ToolCardStatus::Succeeded
                    };
                    if let Some(index) = state.tool_card_index(call_id)
                        && let TimelineItem::ToolCallCard {
                            status: card_status,
                            output: card_output,
                            ..
                        } = &mut state.items[index]
                    {
                        *card_status = status;
                        card_output.clone_from(output);
                    }
                }
                SessionRecord::UsageUpdated {
                    prompt_tokens,
                    completion_tokens,
                    ..
                } => {
                    if replay_usage {
                        state.prompt_tokens += u64::from(*prompt_tokens);
                        state.completion_tokens += u64::from(*completion_tokens);
                    }
                }
                SessionRecord::TurnCancelled { turn_id, .. } => {
                    for item in &mut state.items {
                        if let TimelineItem::ToolCallCard {
                            turn_id: card_turn,
                            status,
                            ..
                        } = item
                            && card_turn == turn_id
                            && status.is_pending()
                        {
                            *status = ToolCardStatus::Cancelled;
                        }
                    }
                    state.push_notice(NoticeLevel::Warning, format!("turn {turn_id}: cancelled"));
                }
                SessionRecord::Compacted {
                    summary,
                    before_messages,
                    after_messages,
                    ..
                } => {
                    let id = state.alloc_id();
                    state.items.push(TimelineItem::ContextCompacted {
                        id,
                        before_messages: *before_messages,
                        after_messages: *after_messages,
                        summary_preview: summary_preview(summary),
                        expanded: false,
                    });
                }
                SessionRecord::Error {
                    turn_id, message, ..
                } => {
                    state.has_error = true;
                    let text = match turn_id {
                        Some(turn_id) => format!("turn {turn_id}: {message}"),
                        None => message.clone(),
                    };
                    state.push_notice(NoticeLevel::Error, text);
                }
            }
        }

        state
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
        self.has_error = false;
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
                let thinking = state == AgentState::Thinking;
                self.agent_state = state;
                if thinking {
                    self.has_error = false;
                }
                let cleared_retry = self.retry_status.take().is_some();
                if changed || thinking || cleared_retry {
                    ReduceEffect::REPAINT
                } else {
                    ReduceEffect::NONE
                }
            }
            AgentEvent::TextDelta { turn_id, delta } => {
                self.retry_status = None;
                self.estimated_context_chars += delta.len();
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
                self.retry_status = None;
                self.seal_streaming();
                let summary = summarize_arguments(&tool_name, &arguments);
                let arguments_pretty = pretty_arguments(&arguments);
                let (file_path, line) = extract_file_target(&tool_name, &arguments)
                    .map_or((None, None), |(path, line)| (Some(path), line));
                let id = self.alloc_id();
                self.push_item(TimelineItem::ToolCallCard {
                    id,
                    turn_id,
                    call_id,
                    tool_name,
                    summary,
                    file_path,
                    line,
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
                self.last_prompt_tokens = Some(prompt_tokens);
                self.estimated_context_chars = 0;
                ReduceEffect::REPAINT
            }
            AgentEvent::TurnCompleted {
                turn_id,
                final_text,
            } => {
                self.retry_status = None;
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
                self.retry_status = None;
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
                self.retry_status = None;
                self.has_error = true;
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
            AgentEvent::Retrying {
                turn_id,
                attempt,
                max_attempts,
                delay_ms,
                reason,
            } => {
                self.retry_status = Some(RetryNotice {
                    turn_id,
                    attempt,
                    max_attempts,
                    delay_ms,
                    reason,
                });
                ReduceEffect::REPAINT
            }
            AgentEvent::ContextCompacted {
                before_messages,
                after_messages,
                summary_preview,
                ..
            } => {
                self.last_prompt_tokens = None;
                self.estimated_context_chars = 0;
                let id = self.alloc_id();
                self.push_item(TimelineItem::ContextCompacted {
                    id,
                    before_messages,
                    after_messages,
                    summary_preview,
                    expanded: false,
                })
            }
        }
    }

    /// Flips the compacted-conversation summary card; returns the new expanded state.
    pub fn toggle_compacted_card(&mut self, id: ItemId) -> bool {
        for item in &mut self.items {
            if let TimelineItem::ContextCompacted {
                id: card_id,
                expanded,
                ..
            } = item
                && *card_id == id
            {
                *expanded = !*expanded;
                return *expanded;
            }
        }
        false
    }

    /// Estimated prompt tokens currently in context (reported prompt tokens plus incremental text).
    pub fn context_tokens_used(&self) -> u64 {
        u64::from(self.last_prompt_tokens.unwrap_or(0)) + (self.estimated_context_chars / 4) as u64
    }

    /// Fraction of the context window the conversation occupies, clamped to `0..=1`.
    ///
    /// The provider's prompt-token count is authoritative; text produced after the last usage
    /// report is estimated at four characters per token so the gauge moves while a turn streams.
    pub fn context_usage_ratio(&self) -> f32 {
        if self.context_window_tokens == 0 {
            return 0.0;
        }
        let reported = self.last_prompt_tokens.unwrap_or(0) as f32;
        let estimated = (self.estimated_context_chars / 4) as f32;
        ((reported + estimated) / self.context_window_tokens as f32).clamp(0.0, 1.0)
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

/// Status light the sidebar shows next to one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarStatus {
    /// Nothing is running and nothing is waiting.
    Idle,
    /// A turn is thinking, executing a tool or winding down.
    Running,
    /// The agent is blocked on a user approval.
    AwaitingApproval,
    /// The last turn failed and the session is idle again.
    Error,
}

/// A delete request that has to be confirmed because the worktree is dirty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirtyDeletePrompt {
    /// Session the user tried to delete.
    pub session_id: SessionId,
    /// Worktree the delete would remove.
    pub worktree_path: PathBuf,
    /// Short `git status` excerpt explaining why confirmation is needed.
    pub status: String,
}

/// What the shell has to do after one workbench transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkbenchEffect {
    /// Something visible changed.
    pub repaint: bool,
    /// The active session changed and the timeline list must be rebuilt.
    pub active_scroller_reset: bool,
    /// One row was appended to the active timeline.
    pub active_appended: bool,
    /// The last row of the active timeline changed (streamed text).
    pub active_updated_last: bool,
}

impl WorkbenchEffect {
    /// Nothing observable changed.
    pub const NONE: Self = Self {
        repaint: false,
        active_scroller_reset: false,
        active_appended: false,
        active_updated_last: false,
    };

    /// A repaint is enough.
    pub const REPAINT: Self = Self {
        repaint: true,
        active_scroller_reset: false,
        active_appended: false,
        active_updated_last: false,
    };

    /// The active timeline must be rebuilt from scratch.
    pub const RESET: Self = Self {
        repaint: true,
        active_scroller_reset: true,
        active_appended: false,
        active_updated_last: false,
    };
}

impl Default for WorkbenchEffect {
    fn default() -> Self {
        Self::NONE
    }
}

/// Drops the timeline moves of a session that is not on screen.
///
/// A background session may append and stream freely; the shell only needs a repaint so the
/// sidebar badge stays current, never a scroller reset or an append to the visible list.
fn session_effect(active: bool, effect: ReduceEffect) -> WorkbenchEffect {
    WorkbenchEffect {
        repaint: effect.repaint,
        active_scroller_reset: false,
        active_appended: active && effect.appended,
        active_updated_last: active && effect.updated_last,
    }
}

/// Title derived from the first prompt of a session, mirroring the store's convention.
fn derive_session_title(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    if line.is_empty() {
        return DEFAULT_SESSION_TITLE.to_string();
    }
    let mut title: String = line.chars().take(48).collect();
    if line.chars().count() > 48 {
        title.push('…');
    }
    title
}

/// Palette mode for the desktop workbench (defaults to [`Self::WarmDark`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiThemeMode {
    /// Warm charcoal palette aligned with Claude Dark (`#262624` canvas).
    #[default]
    WarmDark,
    /// Warm cream palette aligned with Claude Light (`#FAF9F5` canvas).
    WarmLight,
}

impl UiThemeMode {
    /// Human-readable label shown in Settings -> Appearance.
    pub fn label(self) -> &'static str {
        match self {
            Self::WarmDark => "Warm Dark",
            Self::WarmLight => "Warm Light",
        }
    }

    /// Short description shown in Settings -> Appearance.
    pub fn description(self) -> &'static str {
        match self {
            Self::WarmDark => "Warm charcoal surfaces (#262624) with terracotta accents",
            Self::WarmLight => "Warm parchment canvas (#FAF9F5) with high-clarity ink",
        }
    }

    /// Whether this mode uses dark surfaces.
    pub fn is_dark(self) -> bool {
        matches!(self, Self::WarmDark)
    }
}

/// Active section tab inside the modal Settings dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    /// Provider profiles, API keys, presets and connection probing.
    #[default]
    Providers,
    /// Theme selection (Warm Dark / Warm Light).
    Appearance,
    /// External editor command configuration.
    Editor,
    /// Keyboard shortcuts reference.
    Shortcuts,
}

impl SettingsTab {
    /// Short navigation label inside the Settings modal.
    pub fn label(self) -> &'static str {
        match self {
            Self::Providers => "Providers",
            Self::Appearance => "Appearance",
            Self::Editor => "Editor",
            Self::Shortcuts => "Shortcuts",
        }
    }
}

/// Active tab inside the collapsible 360px right Worktree & Files drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkDrawerTab {
    /// Git worktree diff stats, strategy selector and merge controls.
    #[default]
    Worktree,
    /// Files read, edited or created during the active session.
    Files,
}

impl WorkDrawerTab {
    /// Segmented tab label inside the right drawer.
    pub fn label(self) -> &'static str {
        match self {
            Self::Worktree => "Worktree",
            Self::Files => "Files",
        }
    }
}

/// Welcome screen quick-start prompt chips (clicking inserts into composer).
pub const WELCOME_SUGGESTIONS: [&str; 3] = [
    "Explain this codebase",
    "Run cargo test & fix failures",
    "Review git diff",
];

/// Action triggered by an item in the Search & Command Palette modal (`Ctrl+K`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandAction {
    NewChat,
    NewWorktree,
    ToggleSidebar,
    ToggleDrawer,
    CompactContext,
    ToggleTheme,
    OpenSettings,
}

/// Single command entry in the `Ctrl+K` Command Palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandItem {
    pub action: CommandAction,
    pub label: &'static str,
    pub shortcut: &'static str,
    pub enabled: bool,
}

/// Slash command matched when typing `/` in the composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlashCommand {
    pub name: &'static str,
    pub description: &'static str,
}

/// Built-in workbench slash commands.
pub const SLASH_COMMANDS: [SlashCommand; 7] = [
    SlashCommand {
        name: "/compact",
        description: "Summarize older turns to free context budget",
    },
    SlashCommand {
        name: "/new",
        description: "Start a new chat session",
    },
    SlashCommand {
        name: "/worktree",
        description: "Start an isolated git worktree session",
    },
    SlashCommand {
        name: "/drawer",
        description: "Toggle the right Worktree & Files drawer",
    },
    SlashCommand {
        name: "/theme",
        description: "Switch between Warm Dark and Warm Light",
    },
    SlashCommand {
        name: "/settings",
        description: "Open Settings modal",
    },
    SlashCommand {
        name: "/clear",
        description: "Clear the composer draft",
    },
];

/// Returns matching built-in slash commands while the first line starts with `/`.
pub fn matching_slash_commands(draft: &str) -> Vec<SlashCommand> {
    let trimmed = draft.trim_start();
    if !trimmed.starts_with('/') || trimmed.contains('\n') || trimmed.contains(' ') {
        return Vec::new();
    }
    let query = trimmed.to_ascii_lowercase();
    SLASH_COMMANDS
        .iter()
        .copied()
        .filter(|cmd| cmd.name.starts_with(&query))
        .collect()
}

/// Kind of file touch observed inside a session's timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileTouchKind {
    Read,
    Edit,
    Write,
}

impl FileTouchKind {
    /// Short pill tag shown in the right Files drawer tab.
    pub fn label(self) -> &'static str {
        match self {
            Self::Read => "Read",
            Self::Edit => "Edit",
            Self::Write => "Write",
        }
    }
}

/// Deduplicated file touched in the active conversation (`Files` drawer tab).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TouchedFile {
    pub path: String,
    pub line: Option<u32>,
    pub kind: FileTouchKind,
}

/// Collects unique files touched via `read_file`, `edit_file`, or `write_file`, newest touch first.
///
/// Write/Edit takes priority over Read when the same path appears multiple times.
pub fn session_touched_files(items: &[TimelineItem]) -> Vec<TouchedFile> {
    let mut out: Vec<TouchedFile> = Vec::new();
    for item in items.iter().rev() {
        let TimelineItem::ToolCallCard {
            tool_name,
            file_path,
            line,
            ..
        } = item
        else {
            continue;
        };
        let Some(path) = file_path.as_ref().filter(|p| !p.trim().is_empty()) else {
            continue;
        };
        let kind = match tool_name.as_str() {
            "write_file" => FileTouchKind::Write,
            "edit_file" => FileTouchKind::Edit,
            "read_file" => FileTouchKind::Read,
            _ => continue,
        };
        if let Some(existing) = out.iter_mut().find(|entry| &entry.path == path) {
            if matches!(existing.kind, FileTouchKind::Read) && !matches!(kind, FileTouchKind::Read)
            {
                existing.kind = kind;
            }
            if existing.line.is_none() {
                existing.line = *line;
            }
        } else {
            out.push(TouchedFile {
                path: path.clone(),
                line: *line,
                kind,
            });
        }
    }
    out
}

/// Returns the trailing `max_lines` lines of `text` for live mini-terminal previews.
pub fn tail_lines(text: &str, max_lines: usize) -> String {
    if max_lines == 0 || text.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

/// Every session the workbench knows about plus the one shown in the main column.
///
/// The shell owns exactly one of these. It is GPUI-free, so the multi-session rules (background
/// streams, sidebar badges, delete confirmation, editor path resolution) are unit tested headless.
#[derive(Debug)]
pub struct WorkbenchState {
    /// Persisted metadata, newest first.
    pub sessions: Vec<SessionMeta>,
    /// Session whose timeline is displayed.
    pub active_session_id: Option<SessionId>,
    /// Hydrated view model per session.
    pub states: HashMap<SessionId, AppState>,
    /// Repository the shell started from.
    pub primary_workspace: PathBuf,
    /// Model new sessions start with.
    pub default_model: String,
    /// Whether the left sidebar is collapsed.
    pub sidebar_collapsed: bool,
    /// Whether the primary workspace is a git repository (enables "+ Worktree").
    pub worktree_available: bool,
    /// Persisted user settings; the settings panel edits a copy and saves via the bridge.
    pub settings: AppSettings,
    /// Whether the settings panel is on screen.
    pub settings_open: bool,
    /// Whether the settings panel shows the first-run onboarding flow.
    pub settings_onboarding: bool,
    /// Profile the settings panel is editing.
    pub editing_profile_id: Option<String>,
    /// Connection probe result for the profile being edited.
    pub connection_test: ConnectionTestState,
    /// Context window applied to sessions created from now on.
    pub active_context_window_tokens: u32,
    /// Auto-compaction ratio applied to sessions created from now on.
    pub active_auto_compact_ratio: f32,
    /// Whether the right Worktree & Files drawer is open.
    pub drawer_open: bool,
    /// Active tab inside the right drawer.
    pub drawer_tab: WorkDrawerTab,
    /// Compatibility mirror: `true` when the Worktree tab is open in the drawer.
    pub worktree_panel_open: bool,
    /// Strategy used by the merge panel.
    pub worktree_merge_strategy: MergeStrategy,
    /// Whether the merge panel commits dirty worktree changes first.
    pub worktree_auto_commit: bool,
    /// Whether the merge panel removes the worktree after a successful merge.
    pub worktree_cleanup_after_merge: bool,
    /// Whether the merge panel is asking for a second confirming click.
    pub worktree_merge_confirm_pending: bool,
    /// Result of the latest merge request.
    pub worktree_merge_feedback: Option<WorktreeMergeFeedback>,
    /// Session whose title is being edited inline.
    pub renaming_session: Option<SessionId>,
    /// Session row currently under the pointer (reveals subtle rename/delete actions).
    pub hovered_session: Option<SessionId>,
    /// Pinned session ids shown at the top of the sidebar.
    pub pinned_sessions: Vec<SessionId>,
    /// Delete waiting for a forced confirmation.
    pub dirty_delete_prompt: Option<DirtyDeletePrompt>,
    /// Current UI palette mode (Warm Dark by default).
    pub theme_mode: UiThemeMode,
    /// Active tab inside the Settings modal.
    pub settings_tab: SettingsTab,
    /// Whether the inline composer profile quick-switcher popover is open.
    pub model_menu_open: bool,
    /// Whether the `Ctrl+K` Search & Command Palette modal is open.
    pub search_open: bool,
    /// Current query inside the Search & Command Palette modal.
    pub search_query: String,
    /// Whether the top-right Context Usage Inspector popover is open.
    pub context_inspector_open: bool,
    /// Code block key currently showing a transient `Copied` badge.
    pub copied_code_key: Option<String>,
}

impl WorkbenchState {
    /// Creates an empty workbench bound to `primary_workspace`.
    pub fn new(primary_workspace: impl Into<PathBuf>, default_model: impl Into<String>) -> Self {
        Self {
            sessions: Vec::new(),
            active_session_id: None,
            states: HashMap::new(),
            primary_workspace: primary_workspace.into(),
            default_model: default_model.into(),
            sidebar_collapsed: false,
            worktree_available: false,
            settings: AppSettings::default(),
            settings_open: false,
            settings_onboarding: false,
            editing_profile_id: None,
            connection_test: ConnectionTestState::Idle,
            active_context_window_tokens: DEFAULT_CONTEXT_WINDOW_TOKENS,
            active_auto_compact_ratio: DEFAULT_AUTO_COMPACT_RATIO,
            drawer_open: false,
            drawer_tab: WorkDrawerTab::default(),
            worktree_panel_open: false,
            worktree_merge_strategy: MergeStrategy::Squash,
            worktree_auto_commit: false,
            worktree_cleanup_after_merge: true,
            worktree_merge_confirm_pending: false,
            worktree_merge_feedback: None,
            renaming_session: None,
            hovered_session: None,
            pinned_sessions: Vec::new(),
            dirty_delete_prompt: None,
            theme_mode: UiThemeMode::default(),
            settings_tab: SettingsTab::default(),
            model_menu_open: false,
            search_open: false,
            search_query: String::new(),
            context_inspector_open: false,
            copied_code_key: None,
        }
    }

    /// Metadata of one known session.
    pub fn session_meta(&self, id: &SessionId) -> Option<&SessionMeta> {
        self.sessions.iter().find(|meta| &meta.id == id)
    }

    /// Metadata of the session on screen.
    pub fn active_meta(&self) -> Option<&SessionMeta> {
        self.session_meta(self.active_session_id.as_ref()?)
    }

    /// View model of the session on screen, once it has been hydrated.
    pub fn active_state(&self) -> Option<&AppState> {
        self.states.get(self.active_session_id.as_ref()?)
    }

    /// Mutable view model of the session on screen.
    pub fn active_state_mut(&mut self) -> Option<&mut AppState> {
        let id = self.active_session_id.clone()?;
        self.states.get_mut(&id)
    }

    /// Flips the sidebar.
    pub fn toggle_sidebar(&mut self) {
        self.sidebar_collapsed = !self.sidebar_collapsed;
    }

    /// Switches the active colour palette mode.
    pub fn set_theme_mode(&mut self, mode: UiThemeMode) {
        self.theme_mode = mode;
    }

    /// Switches the active Settings modal section tab.
    pub fn set_settings_tab(&mut self, tab: SettingsTab) {
        self.settings_tab = tab;
    }

    /// Toggles the composer's quick profile switcher menu.
    pub fn toggle_model_menu(&mut self) {
        self.model_menu_open = !self.model_menu_open;
    }

    /// Closes the composer's quick profile switcher menu.
    pub fn close_model_menu(&mut self) {
        self.model_menu_open = false;
    }

    /// Tracks which sidebar row currently has pointer hover.
    pub fn set_hovered_session(&mut self, id: Option<SessionId>) {
        self.hovered_session = id;
    }

    /// Display title of the currently active session, falling back to `New chat`.
    pub fn active_session_title(&self) -> String {
        self.active_meta()
            .map(|meta| meta.title.trim())
            .filter(|title| !title.is_empty())
            .unwrap_or("New chat")
            .to_string()
    }

    /// Short workspace folder label shown inside the composer bottom toolbar.
    pub fn active_workspace_name(&self) -> String {
        let path = self
            .active_state()
            .map(|state| &state.workspace)
            .or_else(|| self.active_meta().map(|meta| &meta.workspace))
            .unwrap_or(&self.primary_workspace);
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| path.display().to_string())
    }

    /// Flips the settings panel.
    pub fn toggle_settings(&mut self) {
        self.settings_open = !self.settings_open;
        if self.settings_open {
            self.model_menu_open = false;
            self.search_open = false;
            self.context_inspector_open = false;
        }
    }

    /// Toggles the right Worktree & Files drawer.
    pub fn toggle_drawer(&mut self) {
        self.drawer_open = !self.drawer_open;
        self.sync_worktree_panel_flag();
        if self.drawer_open {
            self.context_inspector_open = false;
            if self.drawer_tab == WorkDrawerTab::Worktree {
                self.worktree_merge_feedback = None;
            }
        }
    }

    /// Opens the right drawer on a specific tab.
    pub fn open_drawer(&mut self, tab: WorkDrawerTab) {
        self.drawer_open = true;
        self.drawer_tab = tab;
        self.context_inspector_open = false;
        self.sync_worktree_panel_flag();
        if tab == WorkDrawerTab::Worktree {
            self.worktree_merge_feedback = None;
        }
    }

    /// Closes the right drawer.
    pub fn close_drawer(&mut self) {
        self.drawer_open = false;
        self.worktree_panel_open = false;
    }

    /// Selects a tab inside the right drawer.
    pub fn set_drawer_tab(&mut self, tab: WorkDrawerTab) {
        self.drawer_tab = tab;
        self.sync_worktree_panel_flag();
    }

    fn sync_worktree_panel_flag(&mut self) {
        let has_worktree = self
            .active_state()
            .is_some_and(|state| state.worktree_branch.is_some());
        self.worktree_panel_open =
            self.drawer_open && self.drawer_tab == WorkDrawerTab::Worktree && has_worktree;
    }

    /// Flips the worktree panel; opens the right drawer on the Worktree tab when a worktree exists.
    pub fn toggle_worktree_panel(&mut self) {
        let has_worktree = self
            .active_state()
            .is_some_and(|state| state.worktree_branch.is_some());
        if !has_worktree {
            self.worktree_panel_open = false;
            return;
        }
        if self.drawer_open && self.drawer_tab == WorkDrawerTab::Worktree {
            self.drawer_open = false;
        } else {
            self.drawer_open = true;
            self.drawer_tab = WorkDrawerTab::Worktree;
            self.worktree_merge_feedback = None;
        }
        self.sync_worktree_panel_flag();
    }

    /// Pins or unpins a sidebar session.
    pub fn toggle_pin_session(&mut self, id: &SessionId) {
        if let Some(pos) = self.pinned_sessions.iter().position(|known| known == id) {
            self.pinned_sessions.remove(pos);
        } else {
            self.pinned_sessions.push(id.clone());
        }
    }

    /// Whether `id` is currently pinned at the top of the sidebar.
    pub fn is_pinned(&self, id: &SessionId) -> bool {
        self.pinned_sessions.iter().any(|known| known == id)
    }

    /// Splits known sessions into `(pinned, recents)` while preserving newest-first order.
    pub fn ordered_sessions(&self) -> (Vec<&SessionMeta>, Vec<&SessionMeta>) {
        let mut pinned = Vec::new();
        let mut recents = Vec::new();
        for meta in &self.sessions {
            if self.is_pinned(&meta.id) {
                pinned.push(meta);
            } else {
                recents.push(meta);
            }
        }
        (pinned, recents)
    }

    /// Opens or closes the `Ctrl+K` Search & Command Palette modal.
    pub fn toggle_search(&mut self) {
        self.search_open = !self.search_open;
        if self.search_open {
            self.search_query.clear();
            self.model_menu_open = false;
            self.context_inspector_open = false;
            self.settings_open = false;
        }
    }

    /// Closes the Search & Command Palette modal.
    pub fn close_search(&mut self) {
        self.search_open = false;
    }

    /// Updates the search palette filter query.
    pub fn set_search_query(&mut self, query: impl Into<String>) {
        self.search_query = query.into();
    }

    /// Filters sessions by case-insensitive title or workspace path substring.
    pub fn filter_sessions(&self, query: &str) -> Vec<&SessionMeta> {
        let needle = query.trim().to_ascii_lowercase();
        self.sessions
            .iter()
            .filter(|meta| {
                needle.is_empty()
                    || meta.title.to_ascii_lowercase().contains(&needle)
                    || meta
                        .workspace
                        .display()
                        .to_string()
                        .to_ascii_lowercase()
                        .contains(&needle)
            })
            .collect()
    }

    /// Filters built-in palette commands matching `query`.
    pub fn filter_commands(query: &str, worktree_available: bool) -> Vec<CommandItem> {
        let needle = query.trim().to_ascii_lowercase();
        let all = [
            CommandItem {
                action: CommandAction::NewChat,
                label: "New chat",
                shortcut: "Ctrl+N",
                enabled: true,
            },
            CommandItem {
                action: CommandAction::NewWorktree,
                label: "New isolated Worktree session",
                shortcut: "",
                enabled: worktree_available,
            },
            CommandItem {
                action: CommandAction::ToggleSidebar,
                label: "Toggle left sidebar",
                shortcut: "Ctrl+B",
                enabled: true,
            },
            CommandItem {
                action: CommandAction::ToggleDrawer,
                label: "Toggle Worktree & Files drawer",
                shortcut: "",
                enabled: true,
            },
            CommandItem {
                action: CommandAction::CompactContext,
                label: "Compact conversation context",
                shortcut: "",
                enabled: true,
            },
            CommandItem {
                action: CommandAction::ToggleTheme,
                label: "Switch Warm Dark / Warm Light theme",
                shortcut: "",
                enabled: true,
            },
            CommandItem {
                action: CommandAction::OpenSettings,
                label: "Open Settings",
                shortcut: "Ctrl+,",
                enabled: true,
            },
        ];
        all.into_iter()
            .filter(|cmd| needle.is_empty() || cmd.label.to_ascii_lowercase().contains(&needle))
            .collect()
    }

    /// Toggles the top-right Context Usage Inspector popover.
    pub fn toggle_context_inspector(&mut self) {
        self.context_inspector_open = !self.context_inspector_open;
        if self.context_inspector_open {
            self.model_menu_open = false;
            self.search_open = false;
        }
    }

    /// Closes the Context Usage Inspector popover.
    pub fn close_context_inspector(&mut self) {
        self.context_inspector_open = false;
    }

    /// Marks one code block key as recently copied (for transient `Copied` UI feedback).
    pub fn mark_code_copied(&mut self, key: String) {
        self.copied_code_key = Some(key);
    }

    /// Clears transient `Copied` state when the timer expires for `key`.
    pub fn clear_code_copied(&mut self, key: &str) -> bool {
        if self.copied_code_key.as_deref() == Some(key) {
            self.copied_code_key = None;
            true
        } else {
            false
        }
    }

    /// Asks the kernel to compact the active session; `None` while it is busy.
    pub fn compact_active_session(&mut self) -> Option<BridgeCommand> {
        let session_id = self.active_session_id.clone()?;
        if self.states.get(&session_id)?.is_busy() {
            return None;
        }
        Some(BridgeCommand::CompactSession { session_id })
    }

    /// Builds the merge request for `session_id`, or `None` when it has no worktree.
    pub fn start_worktree_merge(
        &mut self,
        session_id: &SessionId,
        commit_message: String,
    ) -> Option<BridgeCommand> {
        let meta = self.session_meta(session_id)?;
        meta.worktree_branch.as_ref()?;
        self.worktree_merge_confirm_pending = false;
        self.worktree_merge_feedback = None;
        Some(BridgeCommand::MergeWorktree {
            session_id: session_id.clone(),
            options: WorktreeMergeOptions {
                strategy: self.worktree_merge_strategy.clone(),
                commit_message,
                auto_commit_worktree: self.worktree_auto_commit,
                cleanup_after_merge: self.worktree_cleanup_after_merge,
            },
        })
    }
    /// Selects the merge strategy used by the next merge request.
    pub fn set_merge_strategy(&mut self, strategy: MergeStrategy) {
        self.worktree_merge_strategy = strategy;
    }

    /// The default commit message for merging the active worktree into its base branch.
    pub fn default_merge_message(&self) -> String {
        let Some(meta) = self.active_meta() else {
            return String::new();
        };
        let Some(branch) = meta.worktree_branch.as_deref() else {
            return String::new();
        };
        let base = meta.worktree_base_branch.as_deref().unwrap_or("main");
        format!("merge worktree {branch} into {base}")
    }

    /// The `(base_branch, branch)` pair of the active worktree, if it has one.
    pub fn active_worktree_branches(&self) -> Option<(String, String)> {
        let meta = self.active_meta()?;
        let branch = meta.worktree_branch.clone()?;
        let base = meta
            .worktree_base_branch
            .clone()
            .unwrap_or_else(|| "main".to_string());
        Some((base, branch))
    }

    /// Usage ratio of the active session's context window.
    pub fn active_context_usage_ratio(&self) -> f32 {
        self.active_state()
            .map_or(0.0, AppState::context_usage_ratio)
    }

    /// Applies the active profile's model and context budget to every hydrated session.
    fn apply_settings_budget(&mut self) {
        let Some(profile) = self.settings.active_profile().cloned() else {
            return;
        };
        self.default_model = profile.model.clone();
        self.active_context_window_tokens = profile.context_window_tokens;
        self.active_auto_compact_ratio = profile.auto_compact_ratio;
        for state in self.states.values_mut() {
            state.model = profile.model.clone();
            state.context_window_tokens = profile.context_window_tokens;
            state.auto_compact_ratio = profile.auto_compact_ratio;
        }
    }

    /// Sidebar badge of one session.
    pub fn session_status(&self, id: &SessionId) -> SidebarStatus {
        let Some(state) = self.states.get(id) else {
            return SidebarStatus::Idle;
        };
        if state.agent_state == AgentState::AwaitingApproval || state.pending_approval.is_some() {
            SidebarStatus::AwaitingApproval
        } else if matches!(
            state.agent_state,
            AgentState::Thinking | AgentState::ExecutingTool | AgentState::Cancelling
        ) {
            SidebarStatus::Running
        } else if state.has_error {
            SidebarStatus::Error
        } else {
            SidebarStatus::Idle
        }
    }

    /// Makes `id` the session on screen and asks the bridge to open (resume) it.
    ///
    /// Opening is idempotent on the bridge side and also restarts the runtime of a closed
    /// session, so a freshly selected session can accept commands immediately.
    pub fn select_session(&mut self, id: &SessionId) -> Option<BridgeCommand> {
        self.session_meta(id)?;
        self.active_session_id = Some(id.clone());
        self.renaming_session = None;
        self.dirty_delete_prompt = None;
        Some(BridgeCommand::OpenSession {
            session_id: id.clone(),
        })
    }

    /// Reduces one bridge event, keeping background sessions out of the active timeline.
    pub fn apply_bridge_event(&mut self, event: BridgeEvent) -> WorkbenchEffect {
        match event {
            BridgeEvent::SessionsLoaded { sessions } => {
                self.sessions = sessions;
                if let Some(active) = self.active_session_id.clone()
                    && self.session_meta(&active).is_none()
                {
                    self.active_session_id = None;
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::SessionCreated { meta } => {
                self.active_session_id = Some(meta.id.clone());
                self.upsert_meta(meta);
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::SessionOpened { meta, records } => {
                let state = AppState::from_meta_and_records(&meta, &records);
                let activate = self
                    .active_session_id
                    .as_ref()
                    .is_none_or(|active| active == &meta.id);
                self.states.insert(meta.id.clone(), state);
                self.upsert_meta(meta.clone());
                if activate {
                    self.active_session_id = Some(meta.id);
                    WorkbenchEffect::RESET
                } else {
                    WorkbenchEffect::REPAINT
                }
            }
            BridgeEvent::SessionUpdated { meta } => {
                self.upsert_meta(meta);
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::SessionDeleted { session_id } => {
                self.sessions.retain(|meta| meta.id != session_id);
                self.states.remove(&session_id);
                self.pinned_sessions.retain(|id| id != &session_id);
                if self
                    .dirty_delete_prompt
                    .as_ref()
                    .is_some_and(|prompt| prompt.session_id == session_id)
                {
                    self.dirty_delete_prompt = None;
                }
                if self.renaming_session.as_ref() == Some(&session_id) {
                    self.renaming_session = None;
                }
                if self.active_session_id.as_ref() == Some(&session_id) {
                    self.active_session_id = self.sessions.first().map(|meta| meta.id.clone());
                    return WorkbenchEffect::RESET;
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::DeleteNeedsForce {
                session_id,
                worktree_path,
                status,
            } => {
                self.dirty_delete_prompt = Some(DirtyDeletePrompt {
                    session_id,
                    worktree_path,
                    status,
                });
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::WorkspaceGitStatus {
                workspace,
                is_git_repo,
            } => {
                let touches_active = self
                    .active_state()
                    .is_some_and(|state| state.workspace == workspace);
                if workspace == self.primary_workspace || touches_active {
                    self.worktree_available = is_git_repo;
                    return WorkbenchEffect::REPAINT;
                }
                WorkbenchEffect::NONE
            }
            BridgeEvent::WorktreeDiffLoaded {
                session_id,
                summary,
            } => {
                if let Some(state) = self.states.get_mut(&session_id) {
                    state.worktree_diff = Some(summary);
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::SettingsLoaded {
                settings,
                needs_onboarding,
            } => {
                self.settings = settings;
                self.settings_onboarding = needs_onboarding;
                self.settings_open = needs_onboarding;
                self.apply_settings_budget();
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::SettingsSaved { settings } => {
                self.settings = settings;
                self.settings_onboarding = self.settings.needs_onboarding();
                self.apply_settings_budget();
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::ConnectionTestFinished {
                profile_id,
                ok,
                message,
                latency_ms,
            } => {
                let current = self
                    .editing_profile_id
                    .as_deref()
                    .is_none_or(|editing| editing == profile_id);
                if current {
                    self.connection_test = if ok {
                        ConnectionTestState::Succeeded {
                            message,
                            latency_ms,
                        }
                    } else {
                        ConnectionTestState::Failed { message }
                    };
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::WorktreeMerged { session_id, result } => {
                self.worktree_merge_confirm_pending = false;
                let cleaned_up = result.cleaned_up;
                self.worktree_merge_feedback = Some(WorktreeMergeFeedback::Merged(result));
                if let Some(state) = self.states.get_mut(&session_id) {
                    state.worktree_diff = None;
                    if cleaned_up {
                        state.worktree_branch = None;
                    }
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::WorktreeMergeMainDirty { path, status, .. } => {
                self.worktree_merge_confirm_pending = false;
                self.worktree_merge_feedback = Some(WorktreeMergeFeedback::MainDirty {
                    path: path.display().to_string(),
                    status,
                });
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::WorktreeMergeConflict {
                base_branch,
                branch,
                conflicts,
                ..
            } => {
                self.worktree_merge_confirm_pending = false;
                self.worktree_merge_feedback = Some(WorktreeMergeFeedback::Conflict {
                    base_branch,
                    branch,
                    conflicts,
                });
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::Agent { session_id, event } => {
                self.ensure_state(&session_id);
                let active = self.active_session_id.as_ref() == Some(&session_id);
                let usage = matches!(&event, AgentEvent::UsageUpdated { .. });
                let effect = match self.states.get_mut(&session_id) {
                    Some(state) => state.apply_event(event),
                    None => ReduceEffect::NONE,
                };
                if usage
                    && let Some(state) = self.states.get(&session_id)
                    && let Some(meta) = self.sessions.iter_mut().find(|meta| meta.id == session_id)
                {
                    meta.prompt_tokens = state.prompt_tokens;
                    meta.completion_tokens = state.completion_tokens;
                }
                session_effect(active, effect)
            }
            BridgeEvent::Error {
                session_id,
                message,
            } => {
                let target = session_id.or_else(|| self.active_session_id.clone());
                let active = target.is_some() && target == self.active_session_id;
                if let Some(id) = target {
                    self.ensure_state(&id);
                    if let Some(state) = self.states.get_mut(&id) {
                        state.has_error = true;
                        let effect = state.push_notice(NoticeLevel::Error, message);
                        return session_effect(active, effect);
                    }
                }
                if let Some(state) = self.active_state_mut() {
                    state.has_error = true;
                    let effect = state.push_notice(NoticeLevel::Error, message);
                    return session_effect(true, effect);
                }
                WorkbenchEffect::REPAINT
            }
        }
    }

    /// Records the prompt locally and returns the command for the active session.
    pub fn submit_user_message(&mut self, text: &str) -> Option<BridgeCommand> {
        let session_id = self.active_session_id.clone()?;
        let command = self
            .states
            .get_mut(&session_id)?
            .submit_user_message(text)?;
        self.refresh_title(&session_id, text);
        Some(BridgeCommand::SendAgentCommand {
            session_id,
            command,
        })
    }

    /// Approves the approval the active session is blocked on.
    pub fn approve_pending(&mut self) -> Option<BridgeCommand> {
        self.command_for_active(AppState::approve_pending)
    }

    /// Rejects the approval the active session is blocked on.
    pub fn reject_pending(&mut self, reason: Option<String>) -> Option<BridgeCommand> {
        self.command_for_active(|state| state.reject_pending(reason))
    }

    /// Cancels the turn the active session is running.
    pub fn cancel_current_turn(&mut self) -> Option<BridgeCommand> {
        self.command_for_active(AppState::cancel_current_turn)
    }

    /// Resolves a tool-reported path against the active session's workspace.
    pub fn resolve_editor_path(&self, raw_path: &str) -> PathBuf {
        let path = Path::new(raw_path);
        if path.is_absolute() {
            return path.to_path_buf();
        }
        let base = self
            .active_state()
            .map(|state| state.workspace.clone())
            .unwrap_or_else(|| self.primary_workspace.clone());
        base.join(path)
    }

    fn command_for_active(
        &mut self,
        reduce: impl FnOnce(&mut AppState) -> Option<UserCommand>,
    ) -> Option<BridgeCommand> {
        let session_id = self.active_session_id.clone()?;
        let command = reduce(self.states.get_mut(&session_id)?)?;
        Some(BridgeCommand::SendAgentCommand {
            session_id,
            command,
        })
    }

    /// Replaces a session's metadata, or inserts it as the newest entry.
    fn upsert_meta(&mut self, meta: SessionMeta) {
        match self
            .sessions
            .iter_mut()
            .find(|existing| existing.id == meta.id)
        {
            Some(existing) => *existing = meta,
            None => self.sessions.insert(0, meta),
        }
    }

    /// Makes sure a view model exists for `id`, replaying its metadata when it does.
    fn ensure_state(&mut self, id: &SessionId) {
        if self.states.contains_key(id) {
            return;
        }
        let state = match self.sessions.iter().find(|meta| &meta.id == id) {
            Some(meta) => AppState::from_meta_and_records(meta, &[]),
            None => AppState::new(self.primary_workspace.clone(), self.default_model.clone()),
        };
        self.states.insert(id.clone(), state);
    }

    /// Replaces the placeholder title with one derived from the first prompt.
    fn refresh_title(&mut self, id: &SessionId, text: &str) {
        let Some(meta) = self.sessions.iter_mut().find(|meta| &meta.id == id) else {
            return;
        };
        if meta.title == DEFAULT_SESSION_TITLE {
            meta.title = derive_session_title(text);
        }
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

#[cfg(test)]
mod workbench_tests {
    use super::*;
    use quench_core::{ApprovalKind, ProviderProfile};
    use serde_json::json;

    fn meta(id: &str, title: &str) -> SessionMeta {
        SessionMeta::new(
            SessionId::new(id).expect("valid session id"),
            title,
            PathBuf::from("C:/work"),
            "deepseek-chat",
        )
    }

    #[test]
    fn extract_file_target_accepts_both_argument_spellings() {
        assert_eq!(
            extract_file_target("read_file", &json!({"path": "a.rs", "start_line": 5})),
            Some(("a.rs".to_string(), Some(5)))
        );
        assert_eq!(
            extract_file_target("edit_file", &json!({"file_path": "src/b.rs", "line": 7})),
            Some(("src/b.rs".to_string(), Some(7)))
        );
        assert_eq!(
            extract_file_target("write_file", &json!({"file_path": "c.rs"})),
            Some(("c.rs".to_string(), None))
        );
        // 0 is not a 1-based line.
        assert_eq!(
            extract_file_target("write_file", &json!({"path": "c.rs", "start_line": 0})),
            Some(("c.rs".to_string(), None))
        );
        // Non file tools and blank paths carry no target.
        assert_eq!(
            extract_file_target("run_command", &json!({"path": "c.rs"})),
            None
        );
        assert_eq!(
            extract_file_target("read_file", &json!({"file_path": "   "})),
            None
        );
    }

    #[test]
    fn background_agent_events_update_the_sidebar_only() {
        let mut workbench = WorkbenchState::new("C:/work", "deepseek-chat");
        let alpha = meta("sess-alpha", "alpha");
        let beta = meta("sess-beta", "beta");
        let gamma = meta("sess-gamma", "gamma");
        workbench.apply_bridge_event(BridgeEvent::SessionsLoaded {
            sessions: vec![gamma.clone(), beta.clone(), alpha.clone()],
        });
        workbench.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: alpha.clone(),
            records: Vec::new(),
        });
        assert_eq!(workbench.active_session_id.as_ref(), Some(&alpha.id));
        assert!(workbench.submit_user_message("first prompt").is_some());
        let active_rows = workbench.active_state().expect("active state").items.len();
        assert_eq!(active_rows, 1);

        // A background turn starts: repaint for the badge, but never a timeline move.
        let effect = workbench.apply_bridge_event(BridgeEvent::Agent {
            session_id: beta.id.clone(),
            event: AgentEvent::StateChanged {
                state: AgentState::Thinking,
            },
        });
        assert!(effect.repaint);
        assert!(!effect.active_scroller_reset);
        assert!(!effect.active_appended);
        assert!(!effect.active_updated_last);
        assert_eq!(workbench.session_status(&beta.id), SidebarStatus::Running);
        assert_eq!(workbench.session_status(&alpha.id), SidebarStatus::Idle);
        assert_eq!(workbench.active_session_id.as_ref(), Some(&alpha.id));
        assert_eq!(
            workbench.active_state().expect("active state").items.len(),
            active_rows
        );

        // A background approval request turns the badge amber.
        workbench.apply_bridge_event(BridgeEvent::Agent {
            session_id: beta.id.clone(),
            event: AgentEvent::ApprovalPending {
                request: ApprovalRequest {
                    turn_id: 1,
                    call_id: "call-1".to_string(),
                    kind: ApprovalKind::ToolExecution {
                        tool_name: "run_command".to_string(),
                        summary: "cargo test".to_string(),
                        arguments: json!({ "command": "cargo test" }),
                    },
                },
            },
        });
        assert_eq!(
            workbench.session_status(&beta.id),
            SidebarStatus::AwaitingApproval
        );
        assert_eq!(workbench.active_session_id.as_ref(), Some(&alpha.id));

        // A background error flags the session once it is idle again.
        let effect = workbench.apply_bridge_event(BridgeEvent::Error {
            session_id: Some(gamma.id.clone()),
            message: "provider returned 500".to_string(),
        });
        assert!(effect.repaint);
        assert!(!effect.active_appended);
        assert_eq!(workbench.session_status(&gamma.id), SidebarStatus::Error);
        assert!(workbench.states.get(&gamma.id).expect("state").has_error);
        assert_eq!(workbench.active_session_id.as_ref(), Some(&alpha.id));
        assert!(!workbench.states.get(&alpha.id).expect("state").has_error);
    }

    #[test]
    fn usage_updates_mirror_into_the_session_metadata() {
        let mut workbench = WorkbenchState::new("C:/work", "deepseek-chat");
        let alpha = meta("sess-alpha", "alpha");
        workbench.apply_bridge_event(BridgeEvent::SessionsLoaded {
            sessions: vec![alpha.clone()],
        });
        workbench.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: alpha.clone(),
            records: Vec::new(),
        });
        workbench.apply_bridge_event(BridgeEvent::Agent {
            session_id: alpha.id.clone(),
            event: AgentEvent::UsageUpdated {
                turn_id: 1,
                prompt_tokens: 11,
                completion_tokens: 4,
            },
        });
        let persisted = workbench.session_meta(&alpha.id).expect("metadata");
        assert_eq!(persisted.prompt_tokens, 11);
        assert_eq!(persisted.completion_tokens, 4);
    }

    #[test]
    fn from_meta_and_records_restores_transcript_cards_notices_and_usage() {
        let mut session = meta("sess-1", "persisted");
        session.worktree_branch = Some("quench/abc".to_string());
        session.prompt_tokens = 120;
        session.completion_tokens = 45;

        let records = vec![
            SessionRecord::UserMessage {
                timestamp_ms: 1,
                turn_id: 1,
                content: "fix the build".to_string(),
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 2,
                turn_id: 1,
                content: "On it.".to_string(),
                reasoning_content: None,
                tool_calls: Vec::new(),
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 3,
                turn_id: 1,
                content: String::new(),
                reasoning_content: Some("thinking".to_string()),
                tool_calls: Vec::new(),
            },
            SessionRecord::ToolCallRequested {
                timestamp_ms: 4,
                turn_id: 1,
                call_id: "call-ok".to_string(),
                tool_name: "read_file".to_string(),
                arguments: json!({ "file_path": "src/lib.rs", "start_line": 12 }),
            },
            SessionRecord::ApprovalResolved {
                timestamp_ms: 5,
                turn_id: 1,
                call_id: "call-ok".to_string(),
                tool_name: "read_file".to_string(),
                decision: ApprovalDecision::Approve,
            },
            SessionRecord::ToolCallFinished {
                timestamp_ms: 6,
                turn_id: 1,
                call_id: "call-ok".to_string(),
                tool_name: "read_file".to_string(),
                output: "fn main() {}".to_string(),
                is_error: false,
            },
            SessionRecord::ToolCallRequested {
                timestamp_ms: 7,
                turn_id: 1,
                call_id: "call-failed".to_string(),
                tool_name: "edit_file".to_string(),
                arguments: json!({ "path": "src/main.rs", "line": 3 }),
            },
            SessionRecord::ToolCallFinished {
                timestamp_ms: 8,
                turn_id: 1,
                call_id: "call-failed".to_string(),
                tool_name: "edit_file".to_string(),
                output: "anchor not found".to_string(),
                is_error: true,
            },
            SessionRecord::ToolCallRequested {
                timestamp_ms: 9,
                turn_id: 2,
                call_id: "call-rejected".to_string(),
                tool_name: "write_file".to_string(),
                arguments: json!({ "path": "README.md" }),
            },
            SessionRecord::ApprovalResolved {
                timestamp_ms: 10,
                turn_id: 2,
                call_id: "call-rejected".to_string(),
                tool_name: "write_file".to_string(),
                decision: ApprovalDecision::Reject {
                    reason: Some("not now".to_string()),
                },
            },
            SessionRecord::ToolCallRequested {
                timestamp_ms: 11,
                turn_id: 3,
                call_id: "call-cancelled".to_string(),
                tool_name: "run_command".to_string(),
                arguments: json!({ "command": "cargo test" }),
            },
            SessionRecord::TurnCancelled {
                timestamp_ms: 12,
                turn_id: 3,
            },
            SessionRecord::Error {
                timestamp_ms: 13,
                turn_id: Some(2),
                message: "approval rejected".to_string(),
            },
            SessionRecord::UsageUpdated {
                timestamp_ms: 14,
                turn_id: 1,
                prompt_tokens: 99,
                completion_tokens: 1,
            },
        ];

        let state = AppState::from_meta_and_records(&session, &records);
        assert_eq!(state.workspace, PathBuf::from("C:/work"));
        assert_eq!(state.model, "deepseek-chat");
        assert_eq!(state.worktree_branch.as_deref(), Some("quench/abc"));
        // Persisted counters win over replayed usage records: never double counted.
        assert_eq!(state.prompt_tokens, 120);
        assert_eq!(state.completion_tokens, 45);
        assert!(state.has_error);
        assert_eq!(state.items.len(), 8);

        let cards: Vec<&TimelineItem> = state
            .items
            .iter()
            .filter(|item| item.as_tool_card().is_some())
            .collect();
        assert_eq!(cards.len(), 4);

        let ok = &cards[0];
        assert!(matches!(
            ok,
            TimelineItem::ToolCallCard { file_path, line, status, output, .. }
                if file_path.as_deref() == Some("src/lib.rs")
                    && *line == Some(12)
                    && *status == ToolCardStatus::Succeeded
                    && output == "fn main() {}"
        ));

        let failed = &cards[1];
        assert!(matches!(
            failed,
            TimelineItem::ToolCallCard { file_path, line, status, .. }
                if file_path.as_deref() == Some("src/main.rs")
                    && *line == Some(3)
                    && *status == ToolCardStatus::Failed
        ));

        let rejected = &cards[2];
        assert!(matches!(
            rejected,
            TimelineItem::ToolCallCard { status, line, .. }
                if *status == ToolCardStatus::Rejected && line.is_none()
        ));

        let cancelled = &cards[3];
        assert!(matches!(
            cancelled,
            TimelineItem::ToolCallCard { status, .. } if *status == ToolCardStatus::Cancelled
        ));

        let notices = state
            .items
            .iter()
            .filter(|item| matches!(item, TimelineItem::SystemNotice { .. }))
            .count();
        assert_eq!(notices, 2);
        let assistants: Vec<&TimelineItem> = state
            .items
            .iter()
            .filter(|item| item.as_assistant().is_some())
            .collect();
        // The empty assistant message (reasoning only) is not rendered as a row.
        assert_eq!(assistants.len(), 1);
        assert_eq!(
            assistants[0].as_assistant(),
            Some((&1_u64, "On it.", false))
        );
    }

    #[test]
    fn sessions_loaded_created_opened_and_forced_delete_flow() {
        let mut workbench = WorkbenchState::new("C:/work", "deepseek-chat");
        let alpha = meta("sess-alpha", "alpha");
        let beta = meta("sess-beta", "beta");
        let effect = workbench.apply_bridge_event(BridgeEvent::SessionsLoaded {
            sessions: vec![beta.clone(), alpha.clone()],
        });
        assert!(effect.repaint);
        assert_eq!(workbench.sessions.len(), 2);
        assert_eq!(workbench.active_session_id, None);

        let command = workbench.select_session(&alpha.id).expect("open command");
        assert!(matches!(command, BridgeCommand::OpenSession { .. }));
        assert_eq!(workbench.active_session_id.as_ref(), Some(&alpha.id));
        assert!(
            workbench
                .select_session(&SessionId::new("sess-missing").expect("id"))
                .is_none()
        );

        let created = meta("sess-created", DEFAULT_SESSION_TITLE);
        let effect = workbench.apply_bridge_event(BridgeEvent::SessionCreated {
            meta: created.clone(),
        });
        assert!(effect.repaint);
        assert_eq!(
            workbench.sessions.first().map(|meta| meta.id.clone()),
            Some(created.id.clone())
        );
        assert_eq!(workbench.active_session_id.as_ref(), Some(&created.id));
        assert!(workbench.active_state().is_none());

        let effect = workbench.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: created.clone(),
            records: Vec::new(),
        });
        assert!(effect.active_scroller_reset);
        assert!(workbench.active_state().is_some());

        let effect = workbench.apply_bridge_event(BridgeEvent::WorkspaceGitStatus {
            workspace: PathBuf::from("C:/work"),
            is_git_repo: true,
        });
        assert!(effect.repaint);
        assert!(workbench.worktree_available);

        let diff = WorktreeDiffSummary {
            base_branch: "main".to_string(),
            files: Vec::new(),
            total_insertions: 3,
            total_deletions: 1,
        };
        workbench.apply_bridge_event(BridgeEvent::WorktreeDiffLoaded {
            session_id: created.id.clone(),
            summary: diff,
        });
        let summary = workbench
            .active_state()
            .and_then(|state| state.worktree_diff.as_ref())
            .expect("diff summary");
        assert_eq!(summary.total_insertions, 3);

        let effect = workbench.apply_bridge_event(BridgeEvent::DeleteNeedsForce {
            session_id: created.id.clone(),
            worktree_path: PathBuf::from("C:/work/.quench/worktrees/sess-created"),
            status: "?? src/main.rs".to_string(),
        });
        assert!(effect.repaint);
        let prompt = workbench.dirty_delete_prompt.as_ref().expect("prompt");
        assert_eq!(prompt.session_id, created.id);
        assert_eq!(prompt.status, "?? src/main.rs");

        let effect = workbench.apply_bridge_event(BridgeEvent::SessionDeleted {
            session_id: prompt.session_id.clone(),
        });
        assert!(effect.active_scroller_reset);
        assert!(workbench.dirty_delete_prompt.is_none());
        assert!(!workbench.states.contains_key(&created.id));
        // The newest remaining session takes over.
        assert_eq!(workbench.active_session_id.as_ref(), Some(&beta.id));
    }

    #[test]
    fn select_session_and_sidebar_toggle_keep_the_active_timeline_clean() {
        let mut workbench = WorkbenchState::new("C:/work", "deepseek-chat");
        let alpha = meta("sess-alpha", "alpha");
        let beta = meta("sess-beta", "beta");
        workbench.apply_bridge_event(BridgeEvent::SessionsLoaded {
            sessions: vec![beta.clone(), alpha.clone()],
        });
        workbench.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: alpha.clone(),
            records: Vec::new(),
        });
        workbench.submit_user_message("alpha prompt");

        assert!(!workbench.sidebar_collapsed);
        workbench.toggle_sidebar();
        assert!(workbench.sidebar_collapsed);
        workbench.toggle_sidebar();
        assert!(!workbench.sidebar_collapsed);

        // Switching sessions is a clean change: the new session starts without rows.
        workbench.select_session(&beta.id).expect("open command");
        assert_eq!(workbench.active_session_id.as_ref(), Some(&beta.id));
        assert!(workbench.active_state().is_none());

        // Relative tool paths resolve against the active workspace.
        workbench.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: beta.clone(),
            records: Vec::new(),
        });
        assert_eq!(
            workbench.resolve_editor_path("src/main.rs"),
            PathBuf::from("C:/work/src/main.rs")
        );
        let abs = std::env::temp_dir().join("other").join("file.rs");
        let abs_str = abs.to_string_lossy().into_owned();
        assert_eq!(workbench.resolve_editor_path(&abs_str), abs);
        // Custom titles stay untouched, while the placeholder title adopts the first prompt.
        assert_eq!(
            workbench
                .session_meta(&alpha.id)
                .map(|meta| meta.title.as_str()),
            Some("alpha")
        );

        let untitled = meta("sess-untitled", DEFAULT_SESSION_TITLE);
        workbench.apply_bridge_event(BridgeEvent::SessionCreated {
            meta: untitled.clone(),
        });
        workbench.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: untitled.clone(),
            records: Vec::new(),
        });
        assert!(workbench.submit_user_message("hello untitled").is_some());
        assert_eq!(
            workbench
                .session_meta(&untitled.id)
                .map(|meta| meta.title.as_str()),
            Some("hello untitled")
        );
    }
    fn profile(id: &str, model: &str) -> ProviderProfile {
        ProviderProfile {
            id: id.to_string(),
            name: "Test".to_string(),
            api_base: "https://api.example.com/v1".to_string(),
            model: model.to_string(),
            api_key: "sk-test-secret".to_string(),
            max_steps: 10,
            context_window_tokens: 32_768,
            auto_compact_ratio: 0.6,
        }
    }

    #[test]
    fn compacted_records_replay_as_a_collapsible_divider() {
        let records = vec![
            SessionRecord::UserMessage {
                timestamp_ms: 1,
                turn_id: 1,
                content: "one".to_string(),
            },
            SessionRecord::Compacted {
                timestamp_ms: 2,
                turn_id: None,
                summary: "the user asked for a long migration plan with follow-ups".to_string(),
                kept_messages: Vec::new(),
                before_messages: 9,
                after_messages: 2,
            },
        ];
        let mut state =
            AppState::from_meta_and_records(&meta("sess-compacted", "compacted"), &records);
        let (id, before, after, preview, expanded) = state
            .items
            .iter()
            .find_map(|item| match item {
                TimelineItem::ContextCompacted {
                    id,
                    before_messages,
                    after_messages,
                    summary_preview,
                    expanded,
                } => Some((
                    *id,
                    *before_messages,
                    *after_messages,
                    summary_preview.clone(),
                    *expanded,
                )),
                _ => None,
            })
            .expect("compaction divider");
        assert_eq!((before, after), (9, 2));
        assert!(!expanded);
        assert!(preview.starts_with("the user asked"));
        assert!(state.toggle_compacted_card(id));
        assert!(matches!(
            state.items.last(),
            Some(TimelineItem::ContextCompacted { expanded: true, .. })
        ));
        assert!(!state.toggle_compacted_card(id + 1_000));
    }

    #[test]
    fn retry_notice_clears_on_the_next_progress_event() {
        let mut state = AppState::new("C:/work", "deepseek-chat");
        let effect = state.apply_event(AgentEvent::Retrying {
            turn_id: 4,
            attempt: 2,
            max_attempts: 5,
            delay_ms: 1_500,
            reason: "rate limited".to_string(),
        });
        assert!(effect.repaint);
        let notice = state.retry_status.as_ref().expect("retry notice");
        assert_eq!(
            (notice.attempt, notice.max_attempts, notice.delay_ms),
            (2, 5, 1_500)
        );
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 4,
            delta: "hello".to_string(),
        });
        assert!(state.retry_status.is_none());
        state.apply_event(AgentEvent::Retrying {
            turn_id: 4,
            attempt: 3,
            max_attempts: 5,
            delay_ms: 2_000,
            reason: "rate limited".to_string(),
        });
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Idle,
        });
        assert!(state.retry_status.is_none());
    }

    #[test]
    fn context_usage_ratio_combines_reported_tokens_with_streamed_text() {
        let mut state = AppState::new("C:/work", "deepseek-chat");
        state.context_window_tokens = 1_000;
        assert_eq!(state.context_usage_ratio(), 0.0);
        state.last_prompt_tokens = Some(400);
        assert!((state.context_usage_ratio() - 0.4).abs() < 1e-6);
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 1,
            delta: "x".repeat(400),
        });
        assert!((state.context_usage_ratio() - 0.5).abs() < 1e-6);
        state.apply_event(AgentEvent::UsageUpdated {
            turn_id: 1,
            prompt_tokens: 50,
            completion_tokens: 5,
        });
        assert_eq!(state.last_prompt_tokens, Some(50));
        assert_eq!(state.estimated_context_chars, 0);
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 1,
            delta: "y".repeat(100_000),
        });
        assert_eq!(state.context_usage_ratio(), 1.0);
    }

    #[test]
    fn context_compacted_event_resets_the_estimate_and_appends_a_divider() {
        let mut state = AppState::new("C:/work", "deepseek-chat");
        state.last_prompt_tokens = Some(900);
        state.estimated_context_chars = 400;
        let effect = state.apply_event(AgentEvent::ContextCompacted {
            turn_id: Some(7),
            before_messages: 24,
            after_messages: 6,
            summary_preview: "summary text".to_string(),
        });
        assert!(effect.appended);
        assert_eq!(state.last_prompt_tokens, None);
        assert_eq!(state.estimated_context_chars, 0);
        assert!(matches!(
            state.items.last(),
            Some(TimelineItem::ContextCompacted {
                before_messages: 24,
                after_messages: 6,
                expanded: false,
                ..
            })
        ));
    }

    #[test]
    fn settings_loaded_applies_the_active_budget_and_opens_onboarding() {
        let mut workbench = WorkbenchState::new("C:/work", "deepseek-chat");
        let mut settings = AppSettings::default();
        assert!(settings.needs_onboarding());
        workbench.apply_bridge_event(BridgeEvent::SettingsLoaded {
            settings: settings.clone(),
            needs_onboarding: true,
        });
        assert!(workbench.settings_open);
        assert!(workbench.settings_onboarding);
        assert_eq!(
            workbench.active_context_window_tokens,
            DEFAULT_CONTEXT_WINDOW_TOKENS
        );

        settings.active_profile_id = Some("p1".to_string());
        settings.profiles.push(profile("p1", "qwen3-coder"));
        workbench.apply_bridge_event(BridgeEvent::SettingsLoaded {
            settings,
            needs_onboarding: false,
        });
        assert!(!workbench.settings_open);
        assert_eq!(workbench.default_model, "qwen3-coder");
        assert_eq!(workbench.active_context_window_tokens, 32_768);
        assert!((workbench.active_auto_compact_ratio - 0.6).abs() < 1e-6);

        workbench.apply_bridge_event(BridgeEvent::SettingsSaved {
            settings: AppSettings::default(),
        });
        assert!(workbench.settings_onboarding);
    }

    #[test]
    fn connection_test_state_follows_the_finished_event() {
        let mut workbench = WorkbenchState::new("C:/work", "deepseek-chat");
        workbench.connection_test = ConnectionTestState::Testing;
        workbench.apply_bridge_event(BridgeEvent::ConnectionTestFinished {
            profile_id: "p1".to_string(),
            ok: true,
            message: "ok".to_string(),
            latency_ms: 42,
        });
        assert_eq!(
            workbench.connection_test,
            ConnectionTestState::Succeeded {
                message: "ok".to_string(),
                latency_ms: 42
            }
        );
        workbench.apply_bridge_event(BridgeEvent::ConnectionTestFinished {
            profile_id: "p1".to_string(),
            ok: false,
            message: "401 unauthorized".to_string(),
            latency_ms: 0,
        });
        assert_eq!(
            workbench.connection_test,
            ConnectionTestState::Failed {
                message: "401 unauthorized".to_string()
            }
        );
    }

    #[test]
    fn merge_intent_requires_a_worktree_and_carries_the_panel_options() {
        let mut workbench = WorkbenchState::new("C:/work", "deepseek-chat");
        let mut session = meta("sess-merge", "merge");
        workbench.apply_bridge_event(BridgeEvent::SessionsLoaded {
            sessions: vec![session.clone()],
        });
        workbench.select_session(&session.id);
        assert!(
            workbench
                .start_worktree_merge(&session.id, "msg".to_string())
                .is_none()
        );

        session.worktree_branch = Some("quench/sess-merge".to_string());
        workbench.apply_bridge_event(BridgeEvent::SessionUpdated {
            meta: session.clone(),
        });
        workbench.worktree_auto_commit = true;
        workbench.worktree_cleanup_after_merge = false;
        let command = workbench
            .start_worktree_merge(&session.id, "merge it".to_string())
            .expect("merge command");
        match command {
            BridgeCommand::MergeWorktree {
                session_id,
                options,
            } => {
                assert_eq!(session_id, session.id);
                assert_eq!(options.commit_message, "merge it");
                assert!(options.auto_commit_worktree);
                assert!(!options.cleanup_after_merge);
                assert_eq!(options.strategy, MergeStrategy::Squash);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn merge_events_track_feedback_and_clear_the_session_worktree() {
        let mut workbench = WorkbenchState::new("C:/work", "deepseek-chat");
        let session = meta("sess-feedback", "feedback");
        workbench.apply_bridge_event(BridgeEvent::SessionCreated {
            meta: session.clone(),
        });
        workbench.apply_bridge_event(BridgeEvent::WorktreeMergeMainDirty {
            session_id: session.id.clone(),
            path: "C:/work".into(),
            status: " M src/main.rs".to_string(),
        });
        assert!(matches!(
            workbench.worktree_merge_feedback,
            Some(WorktreeMergeFeedback::MainDirty { ref status, .. })
                if status == " M src/main.rs"
        ));
        workbench.apply_bridge_event(BridgeEvent::WorktreeMergeConflict {
            session_id: session.id.clone(),
            base_branch: "main".to_string(),
            branch: "quench/x".to_string(),
            conflicts: vec!["src/lib.rs".to_string()],
        });
        match workbench.worktree_merge_feedback.as_ref() {
            Some(WorktreeMergeFeedback::Conflict {
                base_branch,
                branch,
                conflicts,
            }) => {
                assert_eq!(base_branch, "main");
                assert_eq!(branch, "quench/x");
                assert_eq!(conflicts, &vec!["src/lib.rs".to_string()]);
            }
            other => panic!("unexpected feedback: {other:?}"),
        }

        let mut merged = meta("sess-merged", "merged");
        merged.worktree_branch = Some("quench/sess-merged".to_string());
        workbench.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: merged.clone(),
            records: Vec::new(),
        });
        assert_eq!(
            workbench
                .states
                .get(&merged.id)
                .and_then(|state| state.worktree_branch.clone()),
            Some("quench/sess-merged".to_string())
        );
        workbench.apply_bridge_event(BridgeEvent::WorktreeMerged {
            session_id: merged.id.clone(),
            result: WorktreeMergeResult {
                base_branch: "main".to_string(),
                source_branch: "quench/sess-merged".to_string(),
                strategy: MergeStrategy::Squash,
                merge_commit: "abc1234".to_string(),
                changed_files: 3,
                cleaned_up: true,
            },
        });
        assert!(matches!(
            workbench.worktree_merge_feedback,
            Some(WorktreeMergeFeedback::Merged(_))
        ));
        assert_eq!(
            workbench
                .states
                .get(&merged.id)
                .and_then(|state| state.worktree_branch.clone()),
            None
        );
    }

    #[test]
    fn compact_intent_requires_an_idle_hydrated_session() {
        let mut workbench = WorkbenchState::new("C:/work", "deepseek-chat");
        assert!(workbench.compact_active_session().is_none());
        let session = meta("sess-compact-intent", "compact");
        workbench.apply_bridge_event(BridgeEvent::SessionCreated {
            meta: session.clone(),
        });
        workbench.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: session.clone(),
            records: Vec::new(),
        });
        workbench.select_session(&session.id);
        match workbench.compact_active_session() {
            Some(BridgeCommand::CompactSession { session_id }) => {
                assert_eq!(session_id, session.id);
            }
            other => panic!("unexpected command: {other:?}"),
        }
        if let Some(state) = workbench.active_state_mut() {
            state.agent_state = AgentState::Thinking;
        }
        assert!(workbench.compact_active_session().is_none());
    }

    #[test]
    fn theme_mode_settings_tab_and_model_menu_transitions() {
        let mut workbench = WorkbenchState::new("C:/work/Quench", "deepseek-chat");
        assert_eq!(workbench.theme_mode, UiThemeMode::WarmDark);
        assert_eq!(workbench.settings_tab, SettingsTab::Providers);
        assert!(!workbench.model_menu_open);
        assert_eq!(workbench.active_session_title(), "New chat");
        assert_eq!(workbench.active_workspace_name(), "Quench");

        workbench.set_theme_mode(UiThemeMode::WarmLight);
        assert_eq!(workbench.theme_mode, UiThemeMode::WarmLight);

        workbench.set_settings_tab(SettingsTab::Appearance);
        assert_eq!(workbench.settings_tab, SettingsTab::Appearance);

        workbench.toggle_model_menu();
        assert!(workbench.model_menu_open);
        workbench.toggle_settings();
        assert!(workbench.settings_open);
        assert!(
            !workbench.model_menu_open,
            "opening settings dismisses the inline model popover"
        );
    }

    #[test]
    fn drawer_pin_search_slash_and_touched_files_behave_cleanly() {
        let mut workbench = WorkbenchState::new("C:/work/Quench", "deepseek-chat");
        let a = meta("sess-a", "Fix parser");
        let b = meta("sess-b", "Audit UI");
        workbench.apply_bridge_event(BridgeEvent::SessionCreated { meta: a.clone() });
        workbench.apply_bridge_event(BridgeEvent::SessionCreated { meta: b.clone() });

        workbench.toggle_pin_session(&a.id);
        let (pinned, recents) = workbench.ordered_sessions();
        assert_eq!(pinned.len(), 1);
        assert_eq!(pinned[0].id, a.id);
        assert_eq!(recents.len(), 1);
        assert_eq!(recents[0].id, b.id);

        assert_eq!(workbench.filter_sessions("audit").len(), 1);
        assert!(
            !WorkbenchState::filter_commands("theme", true).is_empty(),
            "command palette must match theme command"
        );

        workbench.open_drawer(WorkDrawerTab::Files);
        assert!(workbench.drawer_open);
        assert_eq!(workbench.drawer_tab, WorkDrawerTab::Files);
        workbench.close_drawer();
        assert!(!workbench.drawer_open);

        workbench.toggle_search();
        assert!(workbench.search_open);
        workbench.toggle_context_inspector();
        assert!(workbench.context_inspector_open);
        assert!(!workbench.search_open);

        assert_eq!(matching_slash_commands("/com").len(), 1);
        assert_eq!(matching_slash_commands("/com")[0].name, "/compact");
        assert!(matching_slash_commands("/compact now").is_empty());

        let items = vec![
            TimelineItem::ToolCallCard {
                id: 1,
                turn_id: 1,
                call_id: "1".into(),
                tool_name: "read_file".into(),
                file_path: Some("src/lib.rs".into()),
                line: Some(12),
                summary: "src/lib.rs".into(),
                arguments_pretty: String::new(),
                status: ToolCardStatus::Succeeded,
                expanded: false,
                duration_ms: Some(10),
                output: String::new(),
                command_output: String::new(),
                command_output_truncated: false,
                started_at: None,
            },
            TimelineItem::ToolCallCard {
                id: 2,
                turn_id: 1,
                call_id: "2".into(),
                tool_name: "edit_file".into(),
                file_path: Some("src/lib.rs".into()),
                line: Some(40),
                summary: "src/lib.rs".into(),
                arguments_pretty: String::new(),
                status: ToolCardStatus::Succeeded,
                expanded: false,
                duration_ms: Some(20),
                output: String::new(),
                command_output: String::new(),
                command_output_truncated: false,
                started_at: None,
            },
        ];
        let touched = session_touched_files(&items);
        assert_eq!(touched.len(), 1);
        assert_eq!(touched[0].kind, FileTouchKind::Edit);
        assert_eq!(touched[0].path, "src/lib.rs");

        assert_eq!(tail_lines("a\nb\nc\nd", 2), "c\nd");
    }
}
