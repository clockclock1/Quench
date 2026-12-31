//! The pure-Rust view model behind the Quench desktop workbench.
//!
//! This module owns every piece of session state the UI renders and every state transition the
//! kernel's [`AgentEvent`] stream drives. It deliberately depends on **no** GPUI type: the whole
//! reducer can be exercised headless, so the interaction rules (streaming text, tool cards,
//! approvals, cancellation, usage accounting) are unit tested without opening a window.
//!
//! The only side effect an intent method has is returning the [`UserCommand`] the caller must hand
//! to [`crate::bridge::TokioAgentBridge::send`]; nothing here talks to the kernel or the disk.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use quench_core::session::DEFAULT_SESSION_TITLE;

use quench_core::{
    AgentEvent, AgentMode, AgentState, AppSettings, ApprovalDecision, ApprovalRequest, AskQuestion,
    BackgroundTaskInfo, DEFAULT_CONTEXT_WINDOW_TOKENS, DiscoveredExternalSession, HostEnvironment,
    ImageGenConfig, MergeStrategy, ModeDefinition, PermissionMode, ProjectRecord, ReleaseInfo,
    RemoteProbeResult, ScheduledTask, SessionId, SessionMeta, SessionRecord, SessionSearchHit,
    StorageStats, TerminalSessionInfo, ThinkingLevel, ToolBudgetPolicy, TurnId,
    TurnPermissionCeiling, TurnSnapshot, UserCommand, VoiceConfig, WebSearchBackend, WebUiStatus,
    WorktreeDiffSummary, WorktreeMergeOptions, WorktreeMergeResult, WorktreeRecord,
    parse_ask_questions,
};
use serde_json::Value;

use crate::bridge::{BridgeCommand, BridgeEvent, SkillSummary};
use crate::i18n::{LanguageSetting, Locale, TextKey, t};
use crate::theme::FontScale;

/// Character ceiling for one tool's streamed command output, so a chatty command cannot grow the
/// session without bound. Applied to the retained text, the rest is dropped and reported.
pub const MAX_COMMAND_OUTPUT_CHARS: usize = 64 * 1024;

/// Suffix appended to a truncated command-output buffer.
pub const TRUNCATED_MARKER: &str = "\n… [output truncated]";

/// Stable palette identity across asynchronous file results and keyboard movement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PaletteTarget {
    Command(CommandAction),
    Setting(SettingsTab, TextKey),
    Session(SessionId),
    TranscriptHit(SessionId, usize),
    File(String),
}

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
    /// Total attempts including the original request.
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
    /// The worktree being merged has uncommitted changes and auto-commit is off.
    SourceDirty {
        /// Worktree path.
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
        /// Image attachments shared by the live row and render snapshots.
        images: Vec<std::sync::Arc<str>>,
    },
    /// Additional user input in an existing turn; never a new conversation boundary.
    Supplement {
        id: ItemId,
        turn_id: TurnId,
        text: String,
        images: Vec<std::sync::Arc<str>>,
    },
    /// An assistant message, possibly still streaming.
    AssistantMessage {
        /// Stable row id.
        id: ItemId,
        /// Turn the message belongs to.
        turn_id: TurnId,
        /// Accumulated Markdown text.
        text: String,
        /// Accumulated model reasoning / thinking text, when emitted by the provider.
        reasoning: String,
        /// Whether the collapsible thinking block is currently expanded.
        reasoning_expanded: bool,
        /// Whether text or reasoning deltas may still be appended.
        streaming: bool,
        /// Wall-clock duration of the turn once finished, in milliseconds.
        elapsed_ms: Option<u128>,
        /// Per-turn `(prompt_tokens, completion_tokens)` snapshot once finished.
        turn_tokens: Option<(u32, u32)>,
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
    /// A compaction checkpoint in a turn, or an independent manual action.
    ContextCompacted {
        /// Stable row id.
        id: ItemId,
        /// Automatic checkpoints belong to the turn that triggered them.
        turn_id: Option<TurnId>,
        /// Message count before compaction.
        before_messages: usize,
        /// Message count after compaction.
        after_messages: usize,
        /// First characters of the generated summary.
        summary_preview: String,
        /// Whether the summary preview is expanded.
        expanded: bool,
    },
    /// A failed turn anchored to the real runtime turn id; controls affect presentation only.
    TurnFailure {
        id: ItemId,
        turn_id: TurnId,
        message: String,
        expanded: bool,
        dismissed: bool,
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
            | Self::Supplement { id, .. }
            | Self::AssistantMessage { id, .. }
            | Self::ToolCallCard { id, .. }
            | Self::ContextCompacted { id, .. }
            | Self::TurnFailure { id, .. }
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

    /// The trailing timeline block changed height/disclosure state in place and must remeasure.
    pub const UPDATED_LAST: Self = Self {
        repaint: true,
        appended: false,
        updated_last: true,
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
    if tool_name == "web_search"
        && let Some(queries) = arguments.get("queries").and_then(Value::as_array)
    {
        let joined = queries
            .iter()
            .filter_map(Value::as_str)
            .take(3)
            .collect::<Vec<_>>()
            .join(" · ");
        if !joined.is_empty() {
            return joined;
        }
    }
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
    if text.len() <= MAX_COMMAND_OUTPUT_CHARS || text.chars().count() <= MAX_COMMAND_OUTPUT_CHARS {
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
/// A render snapshot with copy-on-write pages. A streaming delta must not
/// duplicate 100,000 immutable messages merely because the previous frame
/// still owns a snapshot. Only the changed item and its pointer page detach.
#[derive(Debug, Clone, Default)]
pub struct TimelineItems {
    pages: std::sync::Arc<Vec<TimelinePage>>,
    len: usize,
    streaming_rows: Vec<usize>,
    // Immutable display-stage starts; never recompute from changing tool statuses.
    activity_starts: std::sync::Arc<Vec<usize>>,
    pending_activity_turn: Option<TurnId>,
    blocks: std::sync::Arc<std::sync::OnceLock<Vec<TimelineBlock>>>,
    turn_positions: std::sync::Arc<std::sync::OnceLock<TurnPositions>>,
    touched_files: std::sync::Arc<std::sync::OnceLock<Vec<TouchedFile>>>,
    review_turn_files: std::sync::Arc<std::sync::OnceLock<ReviewTurnFiles>>,
}

type ReviewTurnFiles = Vec<(usize, Vec<String>)>;

type TimelinePage = std::sync::Arc<Vec<std::sync::Arc<TimelineItem>>>;
const TIMELINE_PAGE_LEN: usize = 64;

pub(crate) type TurnPositions = std::sync::Arc<[(usize, usize)]>;

/// Common read-only access for a live paged transcript and ordinary row slices.
pub trait TimelineRows: std::ops::Index<usize, Output = TimelineItem> {
    /// Number of rows.
    fn row_count(&self) -> usize;
    /// Row at an index, if present.
    fn row(&self, index: usize) -> Option<&TimelineItem>;
    /// A known new model response starts here (legacy slices may lack boundaries).
    fn activity_starts(&self, _index: usize) -> bool {
        false
    }
    /// Rows in display order.
    fn rows(&self) -> impl ExactSizeIterator<Item = &TimelineItem> + DoubleEndedIterator {
        (0..self.row_count()).map(|index| &self[index])
    }
}

impl TimelineRows for [TimelineItem] {
    fn row_count(&self) -> usize {
        self.len()
    }
    fn row(&self, index: usize) -> Option<&TimelineItem> {
        self.get(index)
    }
    fn rows(&self) -> impl ExactSizeIterator<Item = &TimelineItem> + DoubleEndedIterator {
        self.iter()
    }
}

impl TimelineRows for Vec<TimelineItem> {
    fn row_count(&self) -> usize {
        self.len()
    }
    fn row(&self, index: usize) -> Option<&TimelineItem> {
        self.get(index)
    }
    fn rows(&self) -> impl ExactSizeIterator<Item = &TimelineItem> + DoubleEndedIterator {
        self.iter()
    }
}

impl<const N: usize> TimelineRows for [TimelineItem; N] {
    fn row_count(&self) -> usize {
        N
    }
    fn row(&self, index: usize) -> Option<&TimelineItem> {
        self.get(index)
    }
    fn rows(&self) -> impl ExactSizeIterator<Item = &TimelineItem> + DoubleEndedIterator {
        self.iter()
    }
}

impl TimelineRows for TimelineItems {
    fn row_count(&self) -> usize {
        self.len()
    }
    fn activity_starts(&self, index: usize) -> bool {
        self.activity_starts.binary_search(&index).is_ok()
    }
    fn row(&self, index: usize) -> Option<&TimelineItem> {
        self.get(index)
    }
    fn rows(&self) -> impl ExactSizeIterator<Item = &TimelineItem> + DoubleEndedIterator {
        self.iter()
    }
}

impl TimelineItems {
    /// Number of rows in the snapshot.
    pub fn len(&self) -> usize {
        self.len
    }
    /// True if there are no rows in the snapshot.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    /// Returns a row without copying its payload.
    pub fn get(&self, index: usize) -> Option<&TimelineItem> {
        self.pages
            .get(index / TIMELINE_PAGE_LEN)?
            .get(index % TIMELINE_PAGE_LEN)
            .map(std::sync::Arc::as_ref)
    }
    pub(crate) fn row_handle(&self, index: usize) -> Option<&std::sync::Arc<TimelineItem>> {
        self.pages
            .get(index / TIMELINE_PAGE_LEN)?
            .get(index % TIMELINE_PAGE_LEN)
    }

    /// Traverses rows in display order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &TimelineItem> + DoubleEndedIterator {
        (0..self.len).map(|index| &self[index])
    }
    /// First row, if present.
    pub fn first(&self) -> Option<&TimelineItem> {
        self.get(0)
    }
    /// Last row, if present.
    pub fn last(&self) -> Option<&TimelineItem> {
        self.get(self.len.checked_sub(1)?)
    }

    fn invalidate_layout(&mut self) {
        if self.blocks.get().is_some() || std::sync::Arc::strong_count(&self.blocks) > 1 {
            self.blocks = Default::default();
            self.turn_positions = Default::default();
        }
        if self.touched_files.get().is_some()
            || std::sync::Arc::strong_count(&self.touched_files) > 1
        {
            self.touched_files = Default::default();
        }
        if self.review_turn_files.get().is_some()
            || std::sync::Arc::strong_count(&self.review_turn_files) > 1
        {
            self.review_turn_files = Default::default();
        }
    }

    /// The next new process row in this turn begins a display activity phase.
    fn begin_activity_phase(&mut self, turn_id: TurnId) {
        self.pending_activity_turn = Some(turn_id);
    }

    /// Add an item to the transcript.
    pub fn push(&mut self, item: TimelineItem) {
        self.invalidate_layout();
        if let Some(turn_id) = process_turn(&item)
            && self.pending_activity_turn == Some(turn_id)
        {
            std::sync::Arc::make_mut(&mut self.activity_starts).push(self.len);
            self.pending_activity_turn = None;
        }
        if matches!(
            &item,
            TimelineItem::AssistantMessage {
                streaming: true,
                ..
            }
        ) {
            self.streaming_rows.push(self.len);
        }
        let pages = std::sync::Arc::make_mut(&mut self.pages);
        if self.len.is_multiple_of(TIMELINE_PAGE_LEN) {
            pages.push(std::sync::Arc::new(Vec::with_capacity(TIMELINE_PAGE_LEN)));
        }
        std::sync::Arc::make_mut(&mut pages[self.len / TIMELINE_PAGE_LEN])
            .push(std::sync::Arc::new(item));
        self.len += 1;
    }

    fn row_mut(&mut self, index: usize) -> Option<&mut TimelineItem> {
        let pages = std::sync::Arc::make_mut(&mut self.pages);
        let page = std::sync::Arc::make_mut(pages.get_mut(index / TIMELINE_PAGE_LEN)?);
        Some(std::sync::Arc::make_mut(
            page.get_mut(index % TIMELINE_PAGE_LEN)?,
        ))
    }

    // Appending streaming text changes neither grouping nor turn positions.
    fn streaming_tail(&mut self) -> Option<&mut TimelineItem> {
        self.row_mut(self.len.checked_sub(1)?)
    }

    /// Reuse the same grouping for measurement, search and rendering.
    pub fn blocks(&self) -> &[TimelineBlock] {
        self.blocks.get_or_init(|| group_timeline_blocks(self))
    }

    pub(crate) fn touched_files(&self) -> &[TouchedFile] {
        self.touched_files
            .get_or_init(|| session_touched_files(self))
    }

    pub(crate) fn review_turn_files(&self) -> &[(usize, Vec<String>)] {
        self.review_turn_files
            .get_or_init(|| turn_modified_files_by_turn(self))
    }

    /// User-turn positions do not change with streaming payloads.
    pub(crate) fn turn_positions(&self) -> TurnPositions {
        self.turn_positions
            .get_or_init(|| {
                self.blocks()
                    .iter()
                    .enumerate()
                    .filter_map(|(block, item)| match *item {
                        TimelineBlock::Single(i)
                            if matches!(self.get(i), Some(TimelineItem::UserMessage { .. })) =>
                        {
                            Some((block, i))
                        }
                        _ => None,
                    })
                    .collect()
            })
            .clone()
    }
}

impl std::ops::Index<usize> for TimelineItems {
    type Output = TimelineItem;
    fn index(&self, index: usize) -> &Self::Output {
        &self.pages[index / TIMELINE_PAGE_LEN][index % TIMELINE_PAGE_LEN]
    }
}

impl std::ops::IndexMut<usize> for TimelineItems {
    fn index_mut(&mut self, index: usize) -> &mut Self::Output {
        self.invalidate_layout();
        let pages = std::sync::Arc::make_mut(&mut self.pages);
        let page = std::sync::Arc::make_mut(&mut pages[index / TIMELINE_PAGE_LEN]);
        std::sync::Arc::make_mut(&mut page[index % TIMELINE_PAGE_LEN])
    }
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
    /// Observed metrics for this session only, independent of the active model profile.
    session_metrics: quench_core::metrics::SessionMetrics,
    /// Runtime-supplied owner, not an inferred previous turn.
    live_turn_id: Option<TurnId>,
    /// Streamed text repaints must not repeatedly scan the entire session history.
    session_stats_cache: std::sync::OnceLock<quench_core::metrics::SessionStats>,
    /// Cumulative prompt tokens.
    pub prompt_tokens: u64,
    /// Cumulative completion tokens.
    pub completion_tokens: u64,
    /// Conversation timeline in display order.
    pub items: TimelineItems,
    record_rows: HashMap<usize, usize>,
    /// A choice is scoped to this session; missing means automatic.
    pub process_disclosures: HashMap<ProcessDisclosure, bool>,
    /// Active reveal set by the transcript search; reset by a new manual fold.
    pub process_search_reveal: Option<usize>,
    /// Recorded duration and terminal status independent of current runtime activity.
    pub turn_presentation: std::sync::Arc<HashMap<TurnId, TurnPresentation>>,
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
    /// Latest request's category estimates, keyed independently from lifetime billing counters.
    pub request_context: Option<quench_core::metrics::RequestContext>,
    request_context_key: Option<(TurnId, u64)>,
    /// Context window assumed for this session's model.
    pub context_window_tokens: u32,
    /// The picker may change while this turn still reports usage against the previous model.
    next_model_budget: Option<(String, u32)>,
    /// Characters produced since the last usage report, for the live context gauge.
    pub estimated_context_chars: usize,
    /// Whether the last turn failed; shown as an error badge in the sidebar.
    pub has_error: bool,
    /// UI locale used for timeline notices owned by this session.
    pub locale: Locale,
    /// Number of tool names the user approved for the rest of this session.
    pub session_approvals: u32,
    /// Latest checklist the agent published through the `todo` tool.
    ///
    /// Replaced wholesale on every [`quench_core::AgentEvent::TodosUpdated`]: the tool
    /// never patches, so the newest list is always the truth.
    pub todos: Vec<quench_core::TodoItem>,
    /// Local disclosure state; switching chats must not open an unrelated task list.
    pub todos_expanded: bool,
    /// Identity and one-shot completion fold for this session's displayed checklist.
    pub(crate) todo_turn_id: Option<TurnId>,
    /// True after `TurnCompleted` eagerly resets `agent_state` to `Idle`, until the
    /// matching `StateChanged { Idle }` arrives so its `updated_last` effect is preserved.
    awaiting_idle_settle: bool,
    pub(crate) todo_revision: u64,
    /// Explicit disclosure overrides automatic folding of this plan.
    todo_manual: Option<bool>,
    /// Selected delegation only within this parent conversation.
    pub(crate) selected_work_run: Option<SessionId>,
    pub(crate) work_runs: std::collections::BTreeMap<TurnId, Vec<quench_core::WorkSnapshot>>,
    /// Local monotonic receipt of each job's latest distinct transient pulse. Never
    /// restored from disk or refreshed by unrelated trace revisions.
    pub(crate) work_generation_seen: std::collections::HashMap<(TurnId, SessionId), (u64, Instant)>,
    todo_min_turn: Option<TurnId>,
    todos_auto_folded: bool,
    /// Latest per-turn snapshot summary `(turn_id, files_changed, insertions, deletions)`.
    pub latest_snapshot_summary: Option<(TurnId, usize, usize, usize)>,
    /// Start instant of the currently active turn, used to populate per-turn elapsed time.
    pub(crate) turn_started_at: Option<Instant>,
    /// Transient `(item_id, sent_at)` for the most recently submitted message or supplement.
    /// Drives the one-shot send-flight entrance in the timeline; never persisted.
    pub(crate) last_sent_item: Option<(ItemId, Instant)>,
    /// Transient `(item_id, sealed_at)` for the most recently sealed streaming assistant reply.
    /// Drives the one-shot footer settle transition in the timeline; never persisted.
    pub(crate) last_sealed_item: Option<(ItemId, Instant)>,
    /// Transient map of freshly arrived live thinking/tool rows for smooth entrance animations.
    /// Never populated during history replay or session loads, and never persisted.
    fresh_items: HashMap<ItemId, Instant>,
    /// Latest `(prompt, completion)` token counts seen during the active turn.
    turn_latest_usage: Option<(u32, u32)>,
    next_id: ItemId,
}

/// An unanswered `ask` tool form surfaced at the end of the latest idle turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveAskForm {
    /// Call id of the `ask` tool invocation.
    pub call_id: String,
    /// Optional header title for the form.
    pub header: String,
    /// Parsed structured questions with selectable options.
    pub questions: Vec<AskQuestion>,
}

impl AppState {
    /// Creates an empty session for `workspace` and `model`.
    pub fn new(workspace: impl Into<PathBuf>, model: impl Into<String>) -> Self {
        Self {
            workspace: workspace.into(),
            model: model.into(),
            agent_state: AgentState::Idle,
            session_metrics: Default::default(),
            live_turn_id: None,
            session_stats_cache: Default::default(),
            prompt_tokens: 0,
            completion_tokens: 0,
            items: TimelineItems::default(),
            record_rows: HashMap::new(),
            process_disclosures: HashMap::new(),
            process_search_reveal: None,
            turn_presentation: Default::default(),
            pending_approval: None,
            worktree_branch: None,
            worktree_diff: None,
            retry_status: None,
            last_prompt_tokens: None,
            request_context: None,
            request_context_key: None,
            context_window_tokens: DEFAULT_CONTEXT_WINDOW_TOKENS,
            next_model_budget: None,
            estimated_context_chars: 0,
            has_error: false,
            locale: LanguageSetting::Auto.resolve(),
            session_approvals: 0,
            todos: Vec::new(),
            todos_expanded: false,
            todo_turn_id: None,
            awaiting_idle_settle: false,
            todo_revision: 0,
            todo_manual: None,
            selected_work_run: None,
            work_runs: Default::default(),
            work_generation_seen: Default::default(),
            todo_min_turn: None,
            todos_auto_folded: false,
            latest_snapshot_summary: None,
            turn_started_at: None,
            last_sent_item: None,
            last_sealed_item: None,
            fresh_items: HashMap::new(),
            turn_latest_usage: None,
            next_id: 1,
        }
    }

    /// A click from a painted block may not target a different row after a reset.
    pub(crate) fn disclosure_belongs_to_block(&self, block: usize, key: ProcessDisclosure) -> bool {
        let Some(block) = self.items.blocks().get(block) else {
            return false;
        };
        match key {
            ProcessDisclosure::Turn(turn) => {
                matches!(block, TimelineBlock::AssistantTurn { turn_id, .. } if *turn_id == turn)
            }
            ProcessDisclosure::UserPrompt(id)
            | ProcessDisclosure::Activity(id)
            | ProcessDisclosure::Thinking(id)
            | ProcessDisclosure::Detail(id) => match block {
                TimelineBlock::Single(row) => self.items[*row].id() == id,
                TimelineBlock::AssistantTurn { indices, .. } => {
                    indices.clone().any(|i| self.items[i].id() == id)
                }
            },
        }
    }

    /// Changes only the selected session's disclosure choice.
    pub fn set_process_disclosure(&mut self, key: ProcessDisclosure, open: bool) {
        self.set_process_disclosure_with_follow_live(key, open, false);
    }

    /// Same as [`Self::set_process_disclosure`], except that when `follow_live_items` is
    /// enabled and the user re-expands an actively streaming thinking block, no sticky pin is
    /// recorded so it still auto-collapses once that thinking block finishes streaming.
    pub fn set_process_disclosure_with_follow_live(
        &mut self,
        key: ProcessDisclosure,
        open: bool,
        follow_live_items: bool,
    ) {
        let is_live_reexpand = follow_live_items
            && open
            && self.agent_state != AgentState::Idle
            && matches!(key, ProcessDisclosure::Thinking(id) if self.is_live_thinking_item(id));
        if is_live_reexpand {
            self.process_disclosures.remove(&key);
        } else {
            self.process_disclosures.insert(key, open);
        }
        if let ProcessDisclosure::Thinking(id) | ProcessDisclosure::Detail(id) = key {
            let index = self.items.iter().position(|item| item.id() == id);
            if let Some(index) = index {
                match self.items.row_mut(index) {
                    Some(TimelineItem::AssistantMessage {
                        reasoning_expanded, ..
                    }) => *reasoning_expanded = open,
                    Some(
                        TimelineItem::ToolCallCard { expanded, .. }
                        | TimelineItem::ContextCompacted { expanded, .. },
                    ) => *expanded = open,
                    _ => {}
                }
            }
        }
        if !open && !matches!(key, ProcessDisclosure::UserPrompt(_)) {
            self.process_search_reveal = None;
        }
    }

    fn is_live_thinking_item(&self, item_id: ItemId) -> bool {
        matches!(
            self.items.last(),
            Some(TimelineItem::AssistantMessage {
                id,
                text,
                reasoning,
                streaming: true,
                ..
            }) if *id == item_id && text.trim().is_empty() && !reasoning.trim().is_empty()
        )
    }

    /// Settle automatic details in this turn. Explicitly opened/closed sections
    /// and an active search reveal are never reset by a terminal event.
    fn mark_turn_live(&mut self, turn_id: TurnId) {
        if self
            .turn_presentation
            .get(&turn_id)
            .is_some_and(|p| p.live_seen || p.outcome.is_some())
        {
            return;
        }
        std::sync::Arc::make_mut(&mut self.turn_presentation)
            .entry(turn_id)
            .or_default()
            .live_seen = true;
    }

    fn collapse_finished_turn_disclosures(
        &mut self,
        turn_id: TurnId,
        auto_collapse_thinking: bool,
    ) {
        if let Some(p) = std::sync::Arc::make_mut(&mut self.turn_presentation).get_mut(&turn_id) {
            p.live_seen = false;
        }
        // Overrides are deliberate user choices. Automatic settling may change
        // default presentation, never the user's pins or search location.
        let mut collapse_rows = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            match item {
                TimelineItem::AssistantMessage {
                    id,
                    turn_id: owner,
                    reasoning_expanded,
                    ..
                } if *owner == turn_id => {
                    if auto_collapse_thinking
                        && *reasoning_expanded
                        && !self
                            .process_disclosures
                            .contains_key(&ProcessDisclosure::Thinking(*id))
                        && self.process_search_reveal != Some(index)
                    {
                        collapse_rows.push(index);
                    }
                }
                TimelineItem::ToolCallCard {
                    id,
                    turn_id: owner,
                    expanded,
                    ..
                }
                | TimelineItem::ContextCompacted {
                    id,
                    turn_id: Some(owner),
                    expanded,
                    ..
                } if *owner == turn_id
                    && *expanded
                    && !self
                        .process_disclosures
                        .contains_key(&ProcessDisclosure::Detail(*id))
                    && self.process_search_reveal != Some(index) =>
                {
                    collapse_rows.push(index);
                }
                _ => {}
            }
        }
        for index in collapse_rows {
            match self.items.row_mut(index) {
                Some(
                    TimelineItem::ToolCallCard { expanded, .. }
                    | TimelineItem::ContextCompacted { expanded, .. },
                ) => *expanded = false,
                Some(TimelineItem::AssistantMessage {
                    reasoning_expanded, ..
                }) if auto_collapse_thinking => *reasoning_expanded = false,
                _ => {}
            }
        }
    }

    /// Toggles the collapsible thinking block on assistant message `id`.
    pub fn toggle_reasoning(&mut self, item_id: ItemId) -> bool {
        self.toggle_reasoning_with_follow_live(item_id, false)
    }

    /// Same as [`Self::toggle_reasoning`], avoiding a sticky pin when re-expanding an
    /// actively streaming thinking block in `follow_live_items` mode so it still
    /// auto-collapses when streaming finishes.
    pub fn toggle_reasoning_with_follow_live(
        &mut self,
        item_id: ItemId,
        follow_live_items: bool,
    ) -> bool {
        let is_live = follow_live_items
            && self.agent_state != AgentState::Idle
            && self.is_live_thinking_item(item_id);
        let index = self.items.iter().position(
            |item| matches!(item, TimelineItem::AssistantMessage { id, .. } if *id == item_id),
        );
        if let Some(TimelineItem::AssistantMessage {
            reasoning_expanded, ..
        }) = index.and_then(|index| self.items.row_mut(index))
        {
            *reasoning_expanded = !*reasoning_expanded;
            if is_live && *reasoning_expanded {
                self.process_disclosures
                    .remove(&ProcessDisclosure::Thinking(item_id));
            } else {
                self.process_disclosures
                    .insert(ProcessDisclosure::Thinking(item_id), *reasoning_expanded);
            }
            if !*reasoning_expanded {
                self.process_search_reveal = None;
            }
            return true;
        }
        false
    }

    /// Returns the unanswered `ask` form if the latest turn ended with an `ask` tool call.
    pub fn active_ask_form(&self) -> Option<ActiveAskForm> {
        if self.is_busy() {
            return None;
        }
        for item in self.items.iter().rev() {
            match item {
                TimelineItem::UserMessage { .. } => return None,
                TimelineItem::ToolCallCard {
                    call_id,
                    tool_name,
                    arguments_pretty,
                    status,
                    ..
                } if tool_name == "ask" && *status == ToolCardStatus::Succeeded => {
                    let parsed_value: Value = serde_json::from_str(arguments_pretty).ok()?;
                    let questions = parse_ask_questions(&parsed_value).ok()?;
                    let header = parsed_value
                        .get("header")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Question")
                        .to_string();
                    return Some(ActiveAskForm {
                        call_id: call_id.clone(),
                        header,
                        questions,
                    });
                }
                _ => {}
            }
        }
        None
    }

    /// Returns the latest assistant plan text when in Plan mode and ready to execute.
    pub fn plan_ready_for_execution(&self, mode: AgentMode) -> Option<String> {
        if mode != AgentMode::Plan || self.is_busy() || self.pending_approval.is_some() {
            return None;
        }
        for item in self.items.iter().rev() {
            match item {
                TimelineItem::UserMessage { .. } => return None,
                TimelineItem::AssistantMessage {
                    text,
                    streaming: false,
                    ..
                } if !text.trim().is_empty() => return Some(text.clone()),
                _ => {}
            }
        }
        None
    }

    /// When true the compact strip shows just its summary, not a preview of
    /// pending rows. Opening the details explicitly still shows the full list.
    pub fn todos_auto_folded(&self) -> bool {
        self.todos_auto_folded
    }

    pub(crate) fn toggle_checklist(&mut self) {
        if self.todos.is_empty() {
            return;
        }
        self.todos_expanded = !self.todos_expanded;
        self.todo_manual = Some(self.todos_expanded);
    }
    pub(crate) fn todo_summary_only(&self) -> bool {
        self.todo_manual == Some(false) || self.todos_auto_folded
    }
    pub(crate) fn checklist_context(&self) -> ChecklistContext {
        use ChecklistContext as C;
        let Some(owner) = self.todo_turn_id else {
            return C::Idle;
        };
        match self.turn_presentation.get(&owner).and_then(|p| p.outcome) {
            Some(TurnOutcome::Completed) => return C::Completed,
            Some(TurnOutcome::Stopped) => return C::Stopped,
            Some(TurnOutcome::Failed) => return C::Failed,
            None => {}
        }
        if self.todo_min_turn.is_some_and(|current| current > owner)
            || self.live_turn_id.is_some_and(|id| id != owner)
        {
            return C::Idle;
        }
        if self
            .retry_status
            .as_ref()
            .is_some_and(|r| r.turn_id == owner)
        {
            return C::Retrying;
        }
        match self.agent_state {
            AgentState::AwaitingApproval => C::Waiting,
            AgentState::ExecutingTool | AgentState::Thinking => C::Live,
            _ => C::Idle,
        }
    }

    fn apply_work(&mut self, turn: TurnId, job: quench_core::WorkSnapshot) {
        let rows = self.work_runs.entry(turn).or_default();
        let existing = rows.iter().position(|j| j.id == job.id);
        if existing.is_some_and(|i| {
            rows[i].phase.settled() || job.details.revision < rows[i].details.revision
        }) {
            return;
        }
        let key = (turn, job.id.clone());
        if job.phase == quench_core::WorkPhase::Running
            && let Some(pulse) = job.details.generation
        {
            let entry = self
                .work_generation_seen
                .entry(key)
                .or_insert((pulse.sequence, Instant::now()));
            if entry.0 < pulse.sequence {
                *entry = (pulse.sequence, Instant::now());
            }
        } else {
            self.work_generation_seen.remove(&key);
        }
        if let Some(i) = existing {
            rows[i] = job;
        } else {
            rows.push(job);
        }
    }
    pub(crate) fn work_generation_age(
        &self,
        turn: TurnId,
        job: &quench_core::WorkSnapshot,
        now: Instant,
    ) -> Option<std::time::Duration> {
        let pulse = job.details.generation?;
        self.work_generation_seen
            .get(&(turn, job.id.clone()))
            .filter(|(seq, _)| *seq == pulse.sequence)
            .map(|(_, received)| now.saturating_duration_since(*received))
    }
    fn start_todo_turn(&mut self, minimum: Option<TurnId>) {
        // A new prompt owns the next write, not a new empty checklist.
        self.todo_min_turn = self.todo_min_turn.max(minimum);
    }

    fn all_todos_settled(&self) -> bool {
        !self.todos.is_empty()
            && self.todos.iter().all(|i| {
                matches!(
                    i.status,
                    quench_core::TodoStatus::Completed | quench_core::TodoStatus::Cancelled
                )
            })
    }

    fn fold_todos_once(&mut self, turn_id: TurnId) {
        if self.todo_turn_id == Some(turn_id) && !self.todos.is_empty() && !self.todos_auto_folded {
            if self.all_todos_settled() {
                // When every task is completed/cancelled, always collapse to minimum even if
                // the user expanded the checklist while it was still running.
                self.todos_expanded = false;
                self.todo_manual = None;
            } else if self.todo_manual.is_none() {
                self.todos_expanded = false;
            }
            self.todos_auto_folded = true;
        }
    }

    fn apply_todo_snapshot(
        &mut self,
        turn_id: TurnId,
        revision: u64,
        items: Vec<quench_core::TodoItem>,
        owner_terminal: bool,
    ) -> ReduceEffect {
        if (self.todo_revision != 0 && revision <= self.todo_revision)
            || (revision == 0
                && self
                    .todo_min_turn
                    .max(self.todo_turn_id)
                    .is_some_and(|min| turn_id < min))
        {
            return ReduceEffect::NONE;
        }
        let advanced = self.todo_revision < revision;
        self.todo_revision = revision;
        if self.todo_turn_id.is_some() && self.todos == items {
            let changed_owner = self.todo_turn_id != Some(turn_id);
            self.todo_turn_id = Some(turn_id);
            return if changed_owner || advanced {
                ReduceEffect::REPAINT
            } else {
                ReduceEffect::NONE
            };
        }
        let owner_changed = self.todo_turn_id != Some(turn_id);
        if owner_changed || items.is_empty() || self.todos.is_empty() {
            self.todos_expanded = false;
            self.todo_manual = None;
        }
        self.todo_turn_id = Some(turn_id);
        self.todos = items;
        self.todos_auto_folded = false;
        if owner_terminal || self.all_todos_settled() {
            self.fold_todos_once(turn_id);
        }
        ReduceEffect::REPAINT
    }
    /// An async browse/open from disk may arrive behind an in-process commit. A genuine rewind
    /// instead replaces the whole AppState and does not go through this merge.
    fn preserve_open_checklist(&mut self, live: &Self) {
        if self.todo_revision < live.todo_revision {
            self.todos.clone_from(&live.todos);
            self.todo_turn_id = live.todo_turn_id;
            self.todo_revision = live.todo_revision;
            self.todo_min_turn = live.todo_min_turn.max(self.todo_min_turn);
            self.todos_auto_folded = live.todos_auto_folded;
            if let Some(owner) = live.todo_turn_id
                && let Some(p) = live.turn_presentation.get(&owner)
                && p.outcome.is_some()
            {
                std::sync::Arc::make_mut(&mut self.turn_presentation).insert(owner, *p);
            }
        }
        if self.todo_turn_id == live.todo_turn_id
            && self.todo_revision == live.todo_revision
            && self.todos == live.todos
        {
            self.todo_min_turn = self.todo_min_turn.max(live.todo_min_turn);
            if let Some(owner) = self.todo_turn_id
                && let Some(p) = live.turn_presentation.get(&owner)
                && p.outcome.is_some()
                && self
                    .turn_presentation
                    .get(&owner)
                    .and_then(|p| p.outcome)
                    .is_none()
            {
                std::sync::Arc::make_mut(&mut self.turn_presentation).insert(owner, *p);
                self.fold_todos_once(owner);
            }
            if !self.todos.is_empty()
                && let Some(open) = live.todo_manual
            {
                self.todo_manual = Some(open);
                self.todos_expanded = open;
            }
        }
    }

    /// Rebuilds a session from its persisted metadata and transcript.
    ///
    /// The reducer state is replayed from the append-only record log, so a reopened session shows
    /// the same turns, tool cards, notices and token counters it had when it was last closed.
    pub fn from_meta_and_records(meta: &SessionMeta, records: &[SessionRecord]) -> Self {
        Self::from_records_while(meta, records, &|| true).expect("unconditional transcript replay")
    }

    pub(crate) fn from_records_while(
        meta: &SessionMeta,
        records: &[SessionRecord],
        keep_going: &dyn Fn() -> bool,
    ) -> Option<Self> {
        let mut state = Self::new(meta.workspace.clone(), meta.model.clone());
        state.worktree_branch = meta.worktree_branch.clone();
        state.prompt_tokens = meta.prompt_tokens;
        state.completion_tokens = meta.completion_tokens;
        // Usage records are only replayed when the metadata carries no counters, so the two
        // sources are never summed twice.
        let replay_usage = meta.prompt_tokens == 0 && meta.completion_tokens == 0;
        let mut turn_times: HashMap<TurnId, (u64, u64, usize)> = HashMap::new();
        let mut call_times = HashMap::new();
        let mut call_cards = HashMap::new();
        let mut turn_cards: HashMap<TurnId, Vec<usize>> = HashMap::new();
        let mut legacy_todos = HashMap::new();
        let mut typed_todo_turn = None;

        for (record_index, record) in records.iter().enumerate() {
            if !keep_going() {
                return None;
            }
            state.session_metrics.observe_record(record);
            let before = state.items.len();
            let timestamp = record.timestamp_ms();
            if timestamp != 0
                && let Some(turn_id) = record.turn_id()
            {
                turn_times
                    .entry(turn_id)
                    .and_modify(|times| {
                        times.0 = times.0.min(timestamp);
                        times.1 = times.1.max(timestamp);
                        times.2 = times.2.saturating_add(1);
                    })
                    .or_insert((timestamp, timestamp, 1));
            }
            // Legacy logs can split narration from tools and may even lack a request row.
            // Later tool activity disproves a supposed final step, not an explicit stop/failure.
            if matches!(
                record,
                SessionRecord::Supplement { .. }
                    | SessionRecord::ToolCallRequested { .. }
                    | SessionRecord::ApprovalResolved { .. }
                    | SessionRecord::ToolCallFinished { .. }
            ) && let Some(turn_id) = record.turn_id()
                && let Some(p) =
                    std::sync::Arc::make_mut(&mut state.turn_presentation).get_mut(&turn_id)
                && p.outcome == Some(TurnOutcome::Completed)
            {
                p.outcome = None;
            }
            match record {
                SessionRecord::Supplement {
                    turn_id,
                    content,
                    images,
                    ..
                } => {
                    state.push_supplement(*turn_id, content.to_owned(), images.clone());
                }
                SessionRecord::UserMessage {
                    turn_id,
                    content,
                    images,
                    ..
                } => {
                    state.start_todo_turn(Some(*turn_id));
                    legacy_todos.clear();
                    let id = state.alloc_id();
                    state.items.push(TimelineItem::UserMessage {
                        id,
                        text: content.clone(),
                        images: images
                            .iter()
                            .map(|s| std::sync::Arc::from(s.as_str()))
                            .collect(),
                    });
                }
                SessionRecord::AssistantMessage {
                    turn_id,
                    content,
                    reasoning_content,
                    tool_calls,
                    ..
                } => {
                    // The runtime persists the final assistant step immediately before
                    // returning Completed. Narration that requests tools is not a final answer.
                    let turns = std::sync::Arc::make_mut(&mut state.turn_presentation);
                    let presentation = turns.entry(*turn_id).or_default();
                    if tool_calls.is_empty() {
                        presentation.outcome = Some(TurnOutcome::Completed);
                    } else if presentation.outcome == Some(TurnOutcome::Completed) {
                        presentation.outcome = None;
                    }
                    state.items.begin_activity_phase(*turn_id);
                    let reasoning = reasoning_content.clone().unwrap_or_default();
                    // A provider may persist a reasoning-only step just before a tool.
                    // Keep its own source row so tools and later answer do not move it.
                    if content.trim().is_empty() && reasoning.trim().is_empty() {
                        continue;
                    }
                    let id = state.alloc_id();
                    state.items.push(TimelineItem::AssistantMessage {
                        id,
                        turn_id: *turn_id,
                        text: content.clone(),
                        reasoning,
                        reasoning_expanded: false,
                        streaming: false,
                        elapsed_ms: None,
                        turn_tokens: None,
                    });
                }
                SessionRecord::ToolCallRequested {
                    turn_id,
                    call_id,
                    tool_name,
                    arguments,
                    ..
                } => {
                    if tool_name == "todo" && typed_todo_turn != Some(*turn_id) {
                        legacy_todos.insert((*turn_id, call_id.as_str()), arguments);
                    }
                    if timestamp != 0 {
                        call_times.insert((*turn_id, call_id.as_str()), timestamp);
                    }
                    call_cards.insert((*turn_id, call_id.as_str()), before);
                    turn_cards.entry(*turn_id).or_default().push(before);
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
                    call_id,
                    decision,
                    turn_id,
                    ..
                } => {
                    if matches!(decision, ApprovalDecision::Reject { .. }) {
                        legacy_todos.remove(&(*turn_id, call_id.as_str()));
                    }
                    let status = match decision {
                        ApprovalDecision::Approve | ApprovalDecision::ApproveForSession => {
                            ToolCardStatus::Running
                        }
                        ApprovalDecision::Reject { .. } => ToolCardStatus::Rejected,
                    };
                    if let Some(&index) = call_cards.get(&(*turn_id, call_id.as_str()))
                        && let TimelineItem::ToolCallCard {
                            status: card_status,
                            started_at,
                            ..
                        } = &mut state.items[index]
                    {
                        *card_status = status;
                        if status == ToolCardStatus::Running && started_at.is_none() {
                            *started_at = Some(Instant::now());
                        }
                    }
                }
                SessionRecord::ToolCallFinished {
                    call_id,
                    turn_id,
                    tool_name,
                    output,
                    is_error,
                    ..
                } => {
                    if let Some(args) = legacy_todos.remove(&(*turn_id, call_id.as_str()))
                        && tool_name == "todo"
                        && !is_error
                        && typed_todo_turn != Some(*turn_id)
                        && let Ok(items) = quench_core::parse_todo_items(args)
                    {
                        state.apply_todo_snapshot(*turn_id, 0, items, false);
                    }
                    let status = if *is_error {
                        ToolCardStatus::Failed
                    } else {
                        ToolCardStatus::Succeeded
                    };
                    if let Some(&index) = call_cards.get(&(*turn_id, call_id.as_str()))
                        && let TimelineItem::ToolCallCard {
                            status: card_status,
                            output: card_output,
                            duration_ms,
                            ..
                        } = &mut state.items[index]
                    {
                        if *card_status != ToolCardStatus::Rejected {
                            *card_status = status;
                        }
                        *duration_ms =
                            call_times
                                .remove(&(*turn_id, call_id.as_str()))
                                .and_then(|start| {
                                    (timestamp != 0)
                                        .then(|| u128::from(timestamp.saturating_sub(start)))
                                });
                        card_output.clone_from(output);
                        state.record_rows.insert(record_index, index);
                    }
                }
                SessionRecord::WorkUpdated { turn_id, job, .. } => {
                    let mut historical = job.clone();
                    historical.details.generation = None;
                    state.apply_work(*turn_id, historical)
                }
                SessionRecord::TodosUpdated {
                    turn_id,
                    revision,
                    items,
                    ..
                } => {
                    typed_todo_turn = typed_todo_turn.max(Some(*turn_id));
                    state.apply_todo_snapshot(*turn_id, *revision, items.clone(), false);
                }
                SessionRecord::UsageUpdated {
                    turn_id,
                    prompt_tokens,
                    completion_tokens,
                    ..
                } => {
                    state.last_prompt_tokens = Some(*prompt_tokens);
                    state.estimated_context_chars = 0;
                    if replay_usage {
                        state.prompt_tokens += u64::from(*prompt_tokens);
                        state.completion_tokens += u64::from(*completion_tokens);
                    }
                    let p = std::sync::Arc::make_mut(&mut state.turn_presentation)
                        .entry(*turn_id)
                        .or_default();
                    p.last_usage = Some((*prompt_tokens, *completion_tokens));
                    p.record_context_tokens(u64::from(*prompt_tokens), true);
                }
                // Metrics never create transcript rows or advance its scrolling anchor.
                SessionRecord::TurnMetrics {
                    turn_id, metrics, ..
                } => {
                    state.observe_request_context(*turn_id, metrics.context);
                }
                SessionRecord::TurnCancelled { turn_id, .. } => {
                    std::sync::Arc::make_mut(&mut state.turn_presentation)
                        .entry(*turn_id)
                        .or_default()
                        .outcome = Some(TurnOutcome::Stopped);
                    for &index in turn_cards.get(turn_id).into_iter().flatten() {
                        if let TimelineItem::ToolCallCard { status, .. } = &mut state.items[index]
                            && status.is_pending()
                        {
                            *status = ToolCardStatus::Cancelled;
                        }
                    }
                    state.push_notice(
                        NoticeLevel::Warning,
                        crate::i18n::fmt_turn_cancelled(state.locale, *turn_id),
                    );
                }
                SessionRecord::Compacted {
                    turn_id,
                    summary,
                    before_messages,
                    after_messages,
                    ..
                } => {
                    state.request_context = None;
                    state.last_prompt_tokens = None;
                    state.estimated_context_chars = 0;
                    let id = state.alloc_id();
                    state.items.push(TimelineItem::ContextCompacted {
                        id,
                        turn_id: *turn_id,
                        before_messages: *before_messages,
                        after_messages: *after_messages,
                        summary_preview: summary_preview(summary),
                        expanded: false,
                    });
                }
                SessionRecord::ModelRetry { turn_id, .. } => {
                    state.record_retry(*turn_id);
                }
                SessionRecord::ModelInterrupted {
                    turn_id,
                    partial_text,
                    exhausted,
                    ..
                } => {
                    let p = std::sync::Arc::make_mut(&mut state.turn_presentation)
                        .entry(*turn_id)
                        .or_default();
                    p.interrupted = Some(ModelStopCause::from_exhausted(*exhausted));
                    p.outcome = None;
                    // This is incomplete output, not an AssistantMessage success receipt.
                    if !partial_text.is_empty() {
                        let id = state.alloc_id();
                        state.items.push(TimelineItem::AssistantMessage {
                            id,
                            turn_id: *turn_id,
                            text: partial_text.clone(),
                            reasoning: String::new(),
                            reasoning_expanded: false,
                            streaming: false,
                            elapsed_ms: None,
                            turn_tokens: None,
                        });
                    }
                }
                SessionRecord::Error {
                    turn_id, message, ..
                } => {
                    state.has_error = true;
                    if let Some(turn_id) = turn_id {
                        std::sync::Arc::make_mut(&mut state.turn_presentation)
                            .entry(*turn_id)
                            .or_default()
                            .outcome = Some(TurnOutcome::Failed);
                    }
                    if let Some(turn_id) = turn_id {
                        state.push_turn_failure(*turn_id, message.clone());
                    } else {
                        state.push_notice(NoticeLevel::Error, message.clone());
                    }
                }
            }
            if state.items.len() > before {
                state.record_rows.insert(record_index, before);
            }
        }
        // A journal without a terminal record is not proof of a still-live child after restart.
        for job in state.work_runs.values_mut().flatten() {
            if !job.phase.settled() {
                job.phase = quench_core::WorkPhase::Unconfirmed;
            }
        }
        // Replay can see narration, more tools, and only then the final answer
        // or a failure. Resolve successful completion from the full history.
        if let Some(turn_id) = state.todo_turn_id
            && state
                .turn_presentation
                .get(&turn_id)
                .is_some_and(|p| p.outcome.is_some())
        {
            state.fold_todos_once(turn_id);
        }
        for (turn_id, (start, end, count)) in turn_times {
            let p = std::sync::Arc::make_mut(&mut state.turn_presentation)
                .entry(turn_id)
                .or_default();
            if end != 0 {
                p.completed_at_ms = Some(end);
            }
            if count >= 2 {
                p.elapsed_ms = Some(u128::from(end.saturating_sub(start)));
            }
        }
        Some(state)
    }

    /// Approximate retained bytes for the browse cache, including the strings/attachments
    /// that dominate memory. Structural indices and allocation overhead are budgeted per row.
    pub(crate) fn cached_transcript_bytes(&self) -> usize {
        let overhead = self
            .items
            .len()
            .saturating_mul(std::mem::size_of::<TimelineItem>() + 128)
            .saturating_add(
                self.record_rows
                    .capacity()
                    .saturating_mul(2 * std::mem::size_of::<usize>()),
            );
        self.items.iter().fold(overhead, |bytes, item| {
            let payload = match item {
                TimelineItem::UserMessage { text, images, .. }
                | TimelineItem::Supplement { text, images, .. } => text
                    .capacity()
                    .saturating_add(images.iter().map(|image| image.len() + 32).sum()),
                TimelineItem::AssistantMessage {
                    text, reasoning, ..
                } => text.capacity() + reasoning.capacity(),
                TimelineItem::ToolCallCard {
                    call_id,
                    tool_name,
                    summary,
                    file_path,
                    arguments_pretty,
                    output,
                    command_output,
                    ..
                } => {
                    [
                        call_id,
                        tool_name,
                        summary,
                        arguments_pretty,
                        output,
                        command_output,
                    ]
                    .iter()
                    .map(|s| s.capacity())
                    .sum::<usize>()
                        + file_path.as_ref().map_or(0, String::capacity)
                }
                TimelineItem::ContextCompacted {
                    summary_preview, ..
                } => summary_preview.capacity(),
                TimelineItem::TurnFailure { message, .. } => message.capacity(),
                TimelineItem::SystemNotice { text, .. } => text.capacity(),
            };
            bytes.saturating_add(payload)
        })
    }

    #[cfg(test)]
    fn transcript_block(&self, record: usize) -> Option<usize> {
        self.block_containing(&self.transcript_row(record)?)
    }

    pub(crate) fn transcript_row(&self, record: usize) -> Option<usize> {
        self.record_rows.get(&record).copied()
    }

    pub(crate) fn reveal_transcript_row(&mut self, row: usize) -> Option<usize> {
        let block = self.block_containing(&row)?;
        self.process_search_reveal = Some(row);
        if let Some(
            TimelineItem::ToolCallCard { expanded, .. }
            | TimelineItem::ContextCompacted { expanded, .. },
        ) = self.items.row_mut(row)
        {
            *expanded = true;
        }
        Some(block)
    }

    // Live turns have not been replayed from JSONL yet. Match the search excerpt
    // without reloading the runtime and discarding deltas or a pending approval.
    pub(crate) fn live_snippet_row(&self, snippet: &str) -> Option<usize> {
        let needle = snippet.trim_matches('…').trim();
        if needle.is_empty() {
            return None;
        }
        let matches = |text: &str| {
            text.contains(needle)
                || text
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .contains(needle)
        };
        self.items.iter().rposition(|item| match item {
            TimelineItem::UserMessage { text, .. }
            | TimelineItem::Supplement { text, .. }
            | TimelineItem::SystemNotice { text, .. } => matches(text),
            TimelineItem::AssistantMessage {
                text, reasoning, ..
            } => matches(text) || matches(reasoning),
            TimelineItem::ToolCallCard { output, .. } => matches(output),
            TimelineItem::TurnFailure {
                message, dismissed, ..
            } => !dismissed && matches(message),
            TimelineItem::ContextCompacted {
                summary_preview, ..
            } => matches(summary_preview),
        })
    }

    fn block_containing(&self, row: &usize) -> Option<usize> {
        self.items.blocks().iter().position(|block| match block {
            TimelineBlock::Single(i) => i == row,
            TimelineBlock::AssistantTurn { indices, .. } => indices.contains(row),
        })
    }
    /// Total tokens reported so far.
    pub fn total_tokens(&self) -> u64 {
        self.prompt_tokens + self.completion_tokens
    }

    /// Whether a turn is in flight.
    pub fn is_busy(&self) -> bool {
        !matches!(self.agent_state, AgentState::Idle)
    }

    fn configure_next_model(&mut self, model: String, budget: u32) {
        if self.is_busy() {
            self.next_model_budget = Some((model, budget));
        } else {
            self.next_model_budget = None;
            self.model = model;
            self.context_window_tokens = budget;
        }
    }

    pub(crate) fn supplement_target(&self) -> Option<TurnId> {
        let id = self.live_turn_id?;
        (matches!(
            self.agent_state,
            AgentState::Thinking | AgentState::ExecutingTool | AgentState::AwaitingApproval
        ) && !self
            .turn_presentation
            .get(&id)
            .is_some_and(|p| p.outcome.is_some()))
        .then_some(id)
    }

    fn push_supplement(
        &mut self,
        turn_id: TurnId,
        text: String,
        images: Vec<String>,
    ) -> ReduceEffect {
        self.seal_streaming();
        let id = self.alloc_id();
        self.last_sent_item = Some((id, Instant::now()));
        self.push_item(TimelineItem::Supplement {
            id,
            turn_id,
            text,
            images: images.into_iter().map(Into::into).collect(),
        })
    }

    /// Milliseconds elapsed since the active turn started, while a turn is running.
    pub fn active_turn_elapsed_ms(&self) -> Option<u128> {
        self.turn_started_at
            .map(|started| started.elapsed().as_millis())
    }

    /// Returns the id of a freshly submitted message or supplement while it is still eligible
    /// for its one-shot send-flight entrance animation.
    pub(crate) fn fresh_sent_item_id(&self, now: Instant) -> Option<ItemId> {
        const FRESH_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);
        let (id, sent_at) = self.last_sent_item?;
        (now.saturating_duration_since(sent_at) < FRESH_WINDOW).then_some(id)
    }

    /// Returns the id of a freshly sealed assistant reply while its footer settle animation
    /// is still eligible to play.
    pub(crate) fn fresh_sealed_item_id(&self, now: Instant) -> Option<ItemId> {
        const FRESH_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);
        let (id, sealed_at) = self.last_sealed_item?;
        (now.saturating_duration_since(sealed_at) < FRESH_WINDOW).then_some(id)
    }

    fn mark_fresh_item(&mut self, id: ItemId) {
        let now = Instant::now();
        self.fresh_items
            .retain(|_, at| now.saturating_duration_since(*at) < std::time::Duration::from_secs(2));
        self.fresh_items.insert(id, now);
    }

    /// Returns IDs of freshly arrived live thinking/tool items eligible for entrance motion.
    pub(crate) fn fresh_item_ids(&self, now: Instant) -> Vec<ItemId> {
        const FRESH_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);
        if self.fresh_items.is_empty() {
            return Vec::new();
        }
        self.fresh_items
            .iter()
            .filter_map(|(id, at)| {
                (now.saturating_duration_since(*at) < FRESH_WINDOW).then_some(*id)
            })
            .collect()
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

    fn record_retry(&mut self, turn_id: TurnId) {
        let p = std::sync::Arc::make_mut(&mut self.turn_presentation)
            .entry(turn_id)
            .or_default();
        p.retry_notices = p.retry_notices.saturating_add(1);
    }

    fn push_turn_failure(&mut self, turn_id: TurnId, message: String) -> ReduceEffect {
        let id = self.alloc_id();
        self.push_item(TimelineItem::TurnFailure {
            id,
            turn_id,
            message,
            expanded: true,
            dismissed: false,
        })
    }

    /// Latest visible failure, even while the runtime is settling its terminal event.
    pub(crate) fn latest_failure(&self) -> Option<ItemId> {
        self.items
            .iter()
            .rev()
            .find_map(|item| match item {
                TimelineItem::UserMessage { .. } => Some(None),
                TimelineItem::TurnFailure { id, dismissed, .. } => {
                    Some((!*dismissed).then_some(*id))
                }
                _ => None,
            })
            .flatten()
    }

    /// Only the latest failure of an idle turn may resume via a new prompt.
    pub(crate) fn continuable_failure(&self) -> Option<ItemId> {
        if self.is_busy() || self.pending_approval.is_some() {
            return None;
        }
        self.latest_failure()
    }

    pub(crate) fn failure_turn_id(&self, target: ItemId) -> Option<TurnId> {
        self.items.iter().find_map(|item| match item {
            TimelineItem::TurnFailure {
                id,
                turn_id,
                dismissed: false,
                ..
            } if *id == target => Some(*turn_id),
            _ => None,
        })
    }

    /// Zero-based user turn index that owns the failure card `target`, if one exists.
    pub(crate) fn failure_user_turn_index(&self, target: ItemId) -> Option<usize> {
        let pos = self.items.iter().position(|item| {
            matches!(item, TimelineItem::TurnFailure { id, dismissed: false, .. } if *id == target)
        })?;
        let user_count = self
            .items
            .iter()
            .take(pos)
            .filter(|item| matches!(item, TimelineItem::UserMessage { .. }))
            .count();
        user_count.checked_sub(1)
    }

    /// Collapse or hide the card without changing the stored transcript or the turn outcome.
    pub(crate) fn change_failure_presentation(&mut self, target: ItemId, dismiss: bool) -> bool {
        let index = self.items.iter().position(|item| {
            matches!(item, TimelineItem::TurnFailure { id, dismissed: false, .. } if *id == target)
        });
        if let Some(TimelineItem::TurnFailure {
            expanded,
            dismissed,
            ..
        }) = index.and_then(|index| self.items.row_mut(index))
        {
            if dismiss {
                *dismissed = true;
            } else {
                *expanded = !*expanded;
            }
            return true;
        }
        false
    }

    /// Records what the user typed and returns the command to send.
    ///
    /// Rejects blank input and refuses to start a turn while one is running.
    pub fn submit_user_message(&mut self, text: &str) -> Option<UserCommand> {
        self.submit_user_message_with_images(text, Vec::new())
    }

    /// Submits a user message together with inline `data:` image URLs.
    ///
    /// A message that carries images but no text is accepted; a message with neither is not.
    pub fn submit_user_message_with_images(
        &mut self,
        text: &str,
        images: Vec<String>,
    ) -> Option<UserCommand> {
        let trimmed = text.trim();
        if (trimmed.is_empty() && images.is_empty()) || self.is_busy() {
            return None;
        }
        let previous = self
            .todo_turn_id
            .max(self.turn_presentation.keys().copied().max());
        self.start_todo_turn(previous.map(|id| id.saturating_add(1)));
        let id = self.alloc_id();
        self.last_sent_item = Some((id, Instant::now()));
        self.items.push(TimelineItem::UserMessage {
            id,
            images: images
                .iter()
                .map(|s| std::sync::Arc::from(s.as_str()))
                .collect(),
            text: text.to_string(),
        });
        self.has_error = false;
        Some(UserCommand::SendMessage {
            content: text.to_string(),
            images,
        })
    }

    /// Ends any streaming assistant message.
    fn seal_streaming(&mut self) -> bool {
        // A UI notice or compaction divider can appear after a live row.
        // Seal only tracked live rows without scanning or copying history.
        let mut changed = false;
        while let Some(index) = self.items.streaming_rows.pop() {
            if let Some(TimelineItem::AssistantMessage { id, streaming, .. }) =
                self.items.row_mut(index)
                && *streaming
            {
                let sealed_id = *id;
                *streaming = false;
                self.last_sealed_item = Some((sealed_id, Instant::now()));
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

    /// Provider call IDs can repeat on a later turn (including custom providers).
    fn turn_tool_card_index(&self, turn: TurnId, call_id: &str) -> Option<usize> {
        self.items.iter().rposition(|row| {
            matches!(row, TimelineItem::ToolCallCard {
            turn_id, call_id: id, ..
        } if *turn_id == turn && id == call_id)
        })
    }

    /// Cached until the next measured checkpoint; independent of model selection and occupancy.
    pub(crate) fn session_stats(&self) -> &quench_core::metrics::SessionStats {
        self.session_stats_cache
            .get_or_init(|| self.session_metrics.stats())
    }

    /// Applies one kernel event to the state.
    pub fn apply_event(&mut self, event: AgentEvent) -> ReduceEffect {
        self.apply_event_with_folding(event, true)
    }

    fn apply_event_with_folding(
        &mut self,
        event: AgentEvent,
        auto_collapse_thinking: bool,
    ) -> ReduceEffect {
        match event {
            AgentEvent::SupplementApplied {
                turn_id,
                content,
                images,
                ..
            } => self.push_supplement(turn_id, content, images),
            AgentEvent::SupplementRejected { reason, .. } => {
                self.push_notice(NoticeLevel::Warning, reason)
            }
            event @ AgentEvent::TurnMetrics { turn_id, .. } => {
                if let AgentEvent::TurnMetrics { metrics, .. } = &event {
                    self.observe_request_context(turn_id, metrics.context);
                }
                self.live_turn_id = Some(turn_id);
                self.mark_turn_live(turn_id);
                self.session_metrics.observe_event(&event);
                self.session_stats_cache.take();
                ReduceEffect::REPAINT
            }
            AgentEvent::StateChanged { state } => {
                let changed = self.agent_state != state;
                let thinking = state == AgentState::Thinking;
                let settled = state == AgentState::Idle && (changed || self.awaiting_idle_settle);
                if state == AgentState::Idle {
                    self.awaiting_idle_settle = false;
                }
                self.agent_state = state;
                if state == AgentState::Idle {
                    self.live_turn_id = None;
                    if let Some((model, budget)) = self.next_model_budget.take() {
                        self.configure_next_model(model, budget);
                    }
                }
                if thinking {
                    self.has_error = false;
                    if self.turn_started_at.is_none() {
                        self.turn_started_at = Some(Instant::now());
                        self.turn_latest_usage = None;
                    }
                }
                let cleared_retry =
                    state != AgentState::Thinking && self.retry_status.take().is_some();
                if settled {
                    ReduceEffect::UPDATED_LAST
                } else if changed || thinking || cleared_retry {
                    ReduceEffect::REPAINT
                } else {
                    ReduceEffect::NONE
                }
            }
            AgentEvent::ReasoningDelta { turn_id, delta } => {
                self.retry_status = None;
                self.mark_turn_live(turn_id);
                let can_append = matches!(
                    self.items.last(),
                    Some(TimelineItem::AssistantMessage { turn_id: id, streaming: true, .. })
                        if *id == turn_id
                );
                if can_append {
                    if let Some(TimelineItem::AssistantMessage { reasoning, .. }) =
                        self.items.streaming_tail()
                    {
                        reasoning.push_str(&delta);
                    }
                    ReduceEffect {
                        repaint: true,
                        appended: false,
                        updated_last: true,
                    }
                } else {
                    let id = self.alloc_id();
                    self.mark_fresh_item(id);
                    self.push_item(TimelineItem::AssistantMessage {
                        id,
                        turn_id,
                        text: String::new(),
                        reasoning: delta,
                        reasoning_expanded: true,
                        streaming: true,
                        elapsed_ms: None,
                        turn_tokens: None,
                    })
                }
            }
            AgentEvent::TextDelta { turn_id, delta } => {
                self.retry_status = None;
                self.mark_turn_live(turn_id);
                self.estimated_context_chars += delta.len();
                let can_append = matches!(
                    self.items.last(),
                    Some(TimelineItem::AssistantMessage { turn_id: id, streaming: true, .. })
                        if *id == turn_id
                );
                if can_append {
                    if let Some(TimelineItem::AssistantMessage {
                        id,
                        text,
                        reasoning,
                        reasoning_expanded,
                        ..
                    }) = self.items.streaming_tail()
                    {
                        if auto_collapse_thinking
                            && text.is_empty()
                            && !reasoning.is_empty()
                            && !self
                                .process_disclosures
                                .contains_key(&ProcessDisclosure::Thinking(*id))
                        {
                            *reasoning_expanded = false;
                        }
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
                        reasoning: String::new(),
                        reasoning_expanded: false,
                        streaming: true,
                        elapsed_ms: None,
                        turn_tokens: None,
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
                self.mark_turn_live(turn_id);
                if auto_collapse_thinking
                    && let Some(TimelineItem::AssistantMessage {
                        id,
                        reasoning,
                        reasoning_expanded,
                        ..
                    }) = self.items.streaming_tail()
                    && !reasoning.is_empty()
                    && !self
                        .process_disclosures
                        .contains_key(&ProcessDisclosure::Thinking(*id))
                {
                    *reasoning_expanded = false;
                }
                self.seal_streaming();
                let summary = summarize_arguments(&tool_name, &arguments);
                let arguments_pretty = pretty_arguments(&arguments);
                let (file_path, line) = extract_file_target(&tool_name, &arguments)
                    .map_or((None, None), |(path, line)| (Some(path), line));
                let id = self.alloc_id();
                self.mark_fresh_item(id);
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
            AgentEvent::CommandOutput {
                turn_id,
                call_id,
                chunk,
                ..
            } => {
                let Some(index) = self.turn_tool_card_index(turn_id, &call_id) else {
                    return ReduceEffect::NONE;
                };
                // Output does not affect block boundaries, turn positions, or touched
                // files. Generic mutable indexing discards those whole-history caches.
                let Some(TimelineItem::ToolCallCard {
                    command_output,
                    command_output_truncated,
                    started_at,
                    ..
                }) = self.items.row_mut(index)
                else {
                    return ReduceEffect::NONE;
                };
                if *command_output_truncated {
                    return ReduceEffect::NONE;
                }
                command_output.push_str(&chunk);
                if command_output.len() > MAX_COMMAND_OUTPUT_CHARS {
                    let (clamped, truncated) = clamp_command_output(command_output);
                    if truncated {
                        *command_output = clamped;
                        *command_output_truncated = true;
                    }
                }
                if started_at.is_none() {
                    *started_at = Some(Instant::now());
                }
                ReduceEffect {
                    repaint: true,
                    appended: false,
                    // Several underlying events may share one visible turn row.
                    updated_last: self.items.blocks().last().is_some_and(|block| match block {
                        TimelineBlock::AssistantTurn { indices, .. } => indices.contains(&index),
                        TimelineBlock::Single(i) => *i == index,
                    }),
                }
            }
            AgentEvent::ToolCallFinished {
                turn_id,
                call_id,
                output,
                is_error,
                ..
            } => {
                let matches_pending = self.pending_approval.as_ref().is_some_and(|request| {
                    request.turn_id == turn_id && request.call_id == call_id
                });
                if matches_pending {
                    self.pending_approval = None;
                }
                let Some(index) = self.turn_tool_card_index(turn_id, &call_id) else {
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
                    if *status != ToolCardStatus::Rejected {
                        *status = if is_error {
                            ToolCardStatus::Failed
                        } else {
                            ToolCardStatus::Succeeded
                        };
                    }
                    *card_output = output;
                    *duration_ms = started_at
                        .take()
                        .map(|started| started.elapsed().as_millis());
                }
                ReduceEffect::UPDATED_LAST
            }
            AgentEvent::UsageUpdated {
                turn_id,
                prompt_tokens,
                completion_tokens,
            } => {
                self.prompt_tokens += u64::from(prompt_tokens);
                self.completion_tokens += u64::from(completion_tokens);
                self.last_prompt_tokens = Some(prompt_tokens);
                self.turn_latest_usage = Some((prompt_tokens, completion_tokens));
                self.estimated_context_chars = 0;
                let p = std::sync::Arc::make_mut(&mut self.turn_presentation)
                    .entry(turn_id)
                    .or_default();
                p.last_usage = Some((prompt_tokens, completion_tokens));
                p.record_context_tokens(u64::from(prompt_tokens), true);
                ReduceEffect::REPAINT
            }
            AgentEvent::TurnCompleted {
                turn_id,
                final_text,
            } => {
                self.fold_todos_once(turn_id);
                self.retry_status = None;
                self.live_turn_id = None;
                self.agent_state = AgentState::Idle;
                self.awaiting_idle_settle = true;
                if let Some((model, budget)) = self.next_model_budget.take() {
                    self.configure_next_model(model, budget);
                }
                let elapsed = self.turn_started_at.take().map(|s| s.elapsed().as_millis());
                let usage_snap = self.turn_latest_usage.take();
                let p = std::sync::Arc::make_mut(&mut self.turn_presentation)
                    .entry(turn_id)
                    .or_default();
                p.outcome = Some(TurnOutcome::Completed);
                if let Some(ms) = elapsed {
                    p.elapsed_ms = Some(ms);
                }
                p.completed_at_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .map(|d| d.as_millis() as u64);
                if usage_snap.is_some() {
                    p.last_usage = usage_snap;
                }
                self.collapse_finished_turn_disclosures(turn_id, auto_collapse_thinking);
                let mut effect = ReduceEffect::UPDATED_LAST;
                let has_streaming = matches!(
                    self.items.last(),
                    Some(TimelineItem::AssistantMessage { turn_id: id, streaming: true, .. })
                        if *id == turn_id
                );
                if has_streaming
                    && let Some(TimelineItem::AssistantMessage {
                        id,
                        text,
                        streaming,
                        reasoning_expanded,
                        elapsed_ms,
                        turn_tokens,
                        ..
                    }) = self.items.streaming_tail()
                {
                    // Backfill when the stream produced nothing but the kernel has final text.
                    if text.is_empty() && !final_text.is_empty() {
                        text.clone_from(&final_text);
                    }
                    let sealed_id = *id;
                    *streaming = false;
                    self.last_sealed_item = Some((sealed_id, Instant::now()));
                    if auto_collapse_thinking
                        && !self
                            .process_disclosures
                            .contains_key(&ProcessDisclosure::Thinking(*id))
                    {
                        *reasoning_expanded = false;
                    }
                    *elapsed_ms = elapsed;
                    *turn_tokens = usage_snap;
                    effect = ReduceEffect {
                        repaint: true,
                        appended: false,
                        updated_last: true,
                    };
                    // Also handle a stream with an intervening UI notice.
                    self.seal_streaming();
                } else if self.seal_streaming() {
                    effect = ReduceEffect::UPDATED;
                }
                if self.pending_approval.take().is_some() {
                    effect = effect.merge(ReduceEffect::UPDATED);
                }
                effect
            }
            AgentEvent::TurnCancelled { turn_id } => {
                self.fold_todos_once(turn_id);
                self.retry_status = None;
                let p = std::sync::Arc::make_mut(&mut self.turn_presentation)
                    .entry(turn_id)
                    .or_default();
                p.outcome = Some(TurnOutcome::Stopped);
                if let Some(ms) = self.turn_started_at.take().map(|s| s.elapsed().as_millis()) {
                    p.elapsed_ms = Some(ms);
                }
                p.completed_at_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .map(|d| d.as_millis() as u64);
                self.collapse_finished_turn_disclosures(turn_id, auto_collapse_thinking);
                let mut effect = ReduceEffect::UPDATED_LAST;
                if self.seal_streaming() {
                    effect = ReduceEffect::UPDATED;
                }
                let pending: Vec<_> = self
                    .items
                    .iter()
                    .enumerate()
                    .rev()
                    .filter_map(|(index, item)| {
                        matches!(item, TimelineItem::ToolCallCard { turn_id: owner, status, .. }
                            if *owner == turn_id && status.is_pending())
                        .then_some(index)
                    })
                    .collect();
                for index in pending {
                    if let Some(TimelineItem::ToolCallCard {
                        status,
                        started_at,
                        duration_ms,
                        ..
                    }) = self.items.row_mut(index)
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
                effect.merge(self.push_notice(
                    NoticeLevel::Warning,
                    crate::i18n::fmt_turn_cancelled(self.locale, turn_id),
                ))
            }
            AgentEvent::Error { turn_id, message } => {
                if let Some(id) = turn_id {
                    self.fold_todos_once(id);
                }
                self.retry_status = None;
                if let Some(turn_id) = turn_id {
                    let elapsed_ms = self
                        .turn_started_at
                        .take()
                        .map(|started| started.elapsed().as_millis());
                    self.turn_latest_usage = None;
                    let p = std::sync::Arc::make_mut(&mut self.turn_presentation)
                        .entry(turn_id)
                        .or_default();
                    p.outcome = Some(TurnOutcome::Failed);
                    if let Some(ms) = elapsed_ms {
                        p.elapsed_ms = Some(ms);
                    }
                    p.completed_at_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .ok()
                        .map(|d| d.as_millis() as u64);
                    self.collapse_finished_turn_disclosures(turn_id, auto_collapse_thinking);
                }
                self.has_error = true;
                let mut effect = ReduceEffect::UPDATED_LAST;
                if self.seal_streaming() {
                    effect = ReduceEffect::UPDATED;
                }
                if self.pending_approval.take().is_some() {
                    effect = ReduceEffect::UPDATED;
                }
                effect.merge(match turn_id {
                    Some(turn_id) => self.push_turn_failure(turn_id, message),
                    None => self.push_notice(NoticeLevel::Error, message),
                })
            }
            AgentEvent::ModelInterrupted {
                turn_id, exhausted, ..
            } => {
                // The live transcript already contains the output deltas. Only restore
                // partial_text on cold replay; never append the same visible text twice.
                std::sync::Arc::make_mut(&mut self.turn_presentation)
                    .entry(turn_id)
                    .or_default()
                    .interrupted = Some(ModelStopCause::from_exhausted(exhausted));
                self.retry_status = None;
                ReduceEffect::REPAINT
            }
            AgentEvent::Retrying {
                turn_id,
                attempt,
                max_attempts,
                delay_ms,
                reason,
            } => {
                if self.live_turn_id.is_some_and(|id| id != turn_id)
                    || self
                        .turn_presentation
                        .get(&turn_id)
                        .is_some_and(|p| p.outcome.is_some())
                {
                    return ReduceEffect::NONE;
                }
                self.record_retry(turn_id);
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
                turn_id,
                before_messages,
                after_messages,
                summary_preview,
            } => {
                self.last_prompt_tokens = None;
                self.request_context = None;
                self.estimated_context_chars = 0;
                // ACP reports a fold between its tool request and its durable result.
                // Keep one activity entry, just as it appears when the transcript reopens.
                if matches!(self.items.last(), Some(TimelineItem::ToolCallCard {
                    turn_id: owner, tool_name, status: ToolCardStatus::Running, ..
                }) if Some(*owner) == turn_id && tool_name == "compress")
                {
                    return ReduceEffect::REPAINT;
                }
                let id = self.alloc_id();
                self.push_item(TimelineItem::ContextCompacted {
                    id,
                    turn_id,
                    before_messages,
                    after_messages,
                    summary_preview,
                    expanded: false,
                })
            }
            AgentEvent::WorkUpdated { turn_id, job } => {
                self.apply_work(turn_id, job);
                ReduceEffect::REPAINT
            }
            // The durable worker monitor transforms its own raw pulse into an
            // identity-bound WorkUpdated; the main runtime's speed is separate.
            AgentEvent::GenerationPulse { .. } => ReduceEffect::NONE,
            AgentEvent::TodosUpdated {
                turn_id,
                revision,
                items,
            } => {
                let completed = self
                    .turn_presentation
                    .get(&turn_id)
                    .is_some_and(|p| p.outcome.is_some());
                self.apply_todo_snapshot(turn_id, revision, items, completed)
            }
            AgentEvent::TurnSnapshotUpdated {
                turn_id,
                files_changed,
                insertions,
                deletions,
            } => {
                self.latest_snapshot_summary =
                    Some((turn_id, files_changed, insertions, deletions));
                ReduceEffect::REPAINT
            }
        }
    }

    /// Flips the compacted-conversation summary card; returns the new expanded state.
    pub fn toggle_compacted_card(&mut self, id: ItemId) -> bool {
        let index = self.items.iter().position(
            |item| matches!(item, TimelineItem::ContextCompacted { id: owner, .. } if *owner == id),
        );
        if let Some(TimelineItem::ContextCompacted { expanded, .. }) =
            index.and_then(|index| self.items.row_mut(index))
        {
            *expanded = !*expanded;
            self.process_disclosures
                .insert(ProcessDisclosure::Detail(id), *expanded);
            if !*expanded {
                self.process_search_reveal = None;
            }
            return *expanded;
        }
        false
    }

    fn observe_request_context(
        &mut self,
        turn_id: TurnId,
        incoming: Option<quench_core::metrics::RequestContext>,
    ) {
        let Some(snapshot) = incoming else {
            return;
        };
        let key = (turn_id, snapshot.request);
        if self.request_context_key.is_some_and(|old| old > key) {
            return;
        }
        if self.request_context_key != Some(key) {
            self.items.begin_activity_phase(turn_id);
            self.request_context_key = Some(key);
            self.last_prompt_tokens = snapshot.reported_prompt;
            self.estimated_context_chars = 0;
        } else if self.request_context.is_none() {
            // A compaction invalidated this snapshot. A subsequent tool timing checkpoint
            // still contains the same old request; don't resurrect it until the next request.
            return;
        } else if let Some(prompt) = snapshot.reported_prompt {
            self.last_prompt_tokens = Some(prompt);
        }
        let p = std::sync::Arc::make_mut(&mut self.turn_presentation)
            .entry(turn_id)
            .or_default();
        if let Some(prompt) = snapshot.reported_prompt {
            p.record_context_tokens(u64::from(prompt), true);
        } else {
            p.record_context_tokens(snapshot.estimated_tokens(), false);
        }
        self.request_context = Some(snapshot);
    }

    /// Estimated prompt tokens currently in context (reported prompt tokens plus incremental text).
    ///
    /// Guards against implausibly tiny upstream `prompt_tokens` readings (`< 25%` of a
    /// substantial local estimate `>= 16_000`) by falling back to `request_context.display_tokens()`.
    pub fn context_tokens_used(&self) -> u64 {
        let base = if let Some(rep) = self.last_prompt_tokens {
            let rep_u64 = u64::from(rep);
            if let Some(ctx) = self.request_context {
                let est = ctx.estimated_tokens();
                if est >= 16_000 && rep_u64 < est / 4 {
                    est
                } else {
                    rep_u64
                }
            } else {
                rep_u64
            }
        } else {
            self.request_context
                .map_or(0, quench_core::metrics::RequestContext::display_tokens)
        };
        base.saturating_add((self.estimated_context_chars / 4) as u64)
    }

    /// Fraction of the context window the conversation occupies, clamped to `0..=1`.
    ///
    /// The provider's prompt-token count is authoritative; text produced after the last usage
    /// report is estimated at four characters per token so the gauge moves while a turn streams.
    pub fn context_usage_ratio(&self) -> f32 {
        if self.context_window_tokens == 0 {
            return 0.0;
        }
        (self.context_tokens_used() as f32 / self.context_window_tokens as f32).clamp(0.0, 1.0)
    }

    /// Expands or collapses the tool card for `call_id`; returns the new expanded state.
    pub fn toggle_tool_card(&mut self, call_id: &str) -> bool {
        match self.tool_card_index(call_id) {
            Some(index) => {
                if let TimelineItem::ToolCallCard { id, expanded, .. } = &mut self.items[index] {
                    *expanded = !*expanded;
                    self.process_disclosures
                        .insert(ProcessDisclosure::Detail(*id), *expanded);
                    if !*expanded {
                        self.process_search_reveal = None;
                    }
                    return *expanded;
                }
                false
            }
            None => false,
        }
    }

    /// Toggle the exact clicked row rather than a later occurrence of a provider's call ID.
    pub(crate) fn toggle_tool_at(&mut self, index: usize, expected: &str) -> bool {
        if let Some(TimelineItem::ToolCallCard {
            id,
            call_id,
            expanded,
            ..
        }) = self.items.row_mut(index)
            && call_id == expected
        {
            *expanded = !*expanded;
            self.process_disclosures
                .insert(ProcessDisclosure::Detail(*id), *expanded);
            if !*expanded {
                self.process_search_reveal = None;
            }
            return true;
        }
        false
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
        self.resolve_pending_approval(ApprovalDecision::Approve)
    }

    /// Approves the pending request for every later call to the same tool in this
    /// session, and returns the command to send.
    pub fn approve_pending_for_session(&mut self) -> Option<UserCommand> {
        if self.pending_approval.as_ref().is_some_and(|r| {
            matches!(
                &r.kind,
                quench_core::ApprovalKind::RecoveredToolBatch { .. }
            )
        }) {
            return None;
        }
        self.resolve_pending_approval(ApprovalDecision::ApproveForSession)
    }

    /// Rejects the pending request (optionally with a reason) and returns the command to send.
    pub fn reject_pending(&mut self, reason: Option<String>) -> Option<UserCommand> {
        let reason = reason
            .map(|reason| reason.trim().to_string())
            .filter(|r| !r.is_empty());
        self.resolve_pending_approval(ApprovalDecision::Reject { reason })
    }

    /// Revokes every session-wide approval and returns the command to send.
    pub fn revoke_session_approvals(&mut self) -> Option<UserCommand> {
        if self.session_approvals == 0 {
            return None;
        }
        self.session_approvals = 0;
        Some(UserCommand::ClearSessionApprovals)
    }

    fn resolve_pending_approval(&mut self, decision: ApprovalDecision) -> Option<UserCommand> {
        let request = self.pending_approval.take()?;
        let status = if matches!(decision, ApprovalDecision::Reject { .. }) {
            ToolCardStatus::Rejected
        } else {
            ToolCardStatus::Running
        };
        self.set_card_status(&request.call_id, status);
        if matches!(decision, ApprovalDecision::ApproveForSession) {
            self.session_approvals = self.session_approvals.saturating_add(1);
        }
        Some(UserCommand::RespondApproval {
            call_id: request.call_id,
            decision,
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
    /// A background turn completed and has not been viewed yet.
    Completed,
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

/// An orphaned worktree whose cleanup needs a forced confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrphanCleanupPrompt {
    /// Registry id of the worktree.
    pub short_id: String,
    /// Absolute checkout path.
    pub path: PathBuf,
    /// Short `git status` excerpt explaining why confirmation is needed.
    pub status: String,
}

/// Minimum query length before the palette walks the workspace for file hits.
///
/// One character matches almost every file, so the section would be noise rather than a shortcut.
pub const FILE_HIT_MIN_QUERY_CHARS: usize = 2;

/// Files listed in the palette's file section; deeper matches are reachable by typing more.
pub const FILE_HIT_LIMIT: usize = 8;

pub(crate) const MAX_PREVIEW_TABS: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
struct PreviewScope {
    owner: Option<SessionId>,
    workspace: PathBuf,
}

/// Worker transcripts belong to their parent detail view, not the conversation rail.
pub(crate) fn is_main_conversation(meta: &SessionMeta) -> bool {
    meta.parent_session_id.is_none()
}

/// One repository's slice of the sidebar: the main conversations that started from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionGroup<'a> {
    /// The repository the group's sessions started from, shown as the heading.
    pub workspace: &'a Path,
    /// Whether this group holds pinned sessions.
    pub pinned: bool,
    /// The group's main conversations, newest first.
    pub sessions: Vec<&'a SessionMeta>,
}

/// Buckets already-ordered sessions by their primary workspace.
///
/// `order` is preserved inside a bucket and between buckets: the first bucket to appear is the one
/// whose leading session is newest, which keeps the "most recent work is on top" reading the flat
/// list had.
fn group_by_workspace(sessions: Vec<&SessionMeta>, pinned: bool) -> Vec<SessionGroup<'_>> {
    let mut groups: Vec<SessionGroup<'_>> = Vec::new();
    for meta in sessions {
        let workspace = meta.primary_workspace.as_path();
        match groups.iter_mut().find(|group| group.workspace == workspace) {
            Some(group) => group.sessions.push(meta),
            None => groups.push(SessionGroup {
                workspace,
                pinned,
                sessions: vec![meta],
            }),
        }
    }
    groups
}
/// Settings Project cards intentionally use exact workspace identity, never
/// path prefixes, directory basenames, or the active workspace as a substitute.
pub(crate) fn project_card_contains_session(
    project: &ProjectRecord,
    session: &SessionMeta,
) -> bool {
    session.primary_workspace == project.path && is_main_conversation(session) && !session.archived
}

/// Settings can reveal metadata for an archived card, but cannot open it.
pub(crate) fn can_open_project_card_session(
    project: &ProjectRecord,
    session: &SessionMeta,
) -> bool {
    !project.archived && project_card_contains_session(project, session)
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

/// High-level desktop UI style / skin (completely separate visual layout & palette family).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiStyle {
    /// Original Claude Code-style interface with 18 classic themes.
    Classic,
    /// Tempered Steel prototype v5 interface with 12 dedicated themes.
    #[default]
    TemperedSteel,
    /// Mist: quiet neutral window with floating rounded panes; orange only marks work that needs you.
    Mist,
}

impl UiStyle {
    /// Resolves persisted `ui_style` while keeping legacy configs (which only saved `theme`) on `Classic`.
    pub fn from_setting(style_raw: Option<&str>, theme_raw: Option<&str>) -> Self {
        match style_raw.map(str::trim) {
            Some(s) if s.eq_ignore_ascii_case("classic") => Self::Classic,
            Some(s) if s.eq_ignore_ascii_case("tempered-steel") => Self::TemperedSteel,
            Some(s) if s.eq_ignore_ascii_case("mist") => Self::Mist,
            _ => match theme_raw.map(str::trim) {
                Some(t)
                    if t.eq_ignore_ascii_case("mist-light")
                        || t.eq_ignore_ascii_case("mist-dark") =>
                {
                    Self::Mist
                }
                Some(t)
                    if t.eq_ignore_ascii_case("tempered-steel-dark")
                        || t.eq_ignore_ascii_case("tempered-steel-light") =>
                {
                    Self::TemperedSteel
                }
                Some(t) if !t.is_empty() => Self::Classic,
                _ => Self::TemperedSteel,
            },
        }
    }

    /// Stable string key persisted in `settings.json`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::TemperedSteel => "tempered-steel",
            Self::Mist => "mist",
        }
    }

    /// Whether this style is the Tempered Steel prototype v5 interface.
    pub const fn is_steel(self) -> bool {
        matches!(self, Self::TemperedSteel)
    }

    /// Whether this style is the floating-pane Mist interface.
    pub const fn is_mist(self) -> bool {
        matches!(self, Self::Mist)
    }
}

/// Palette mode for the desktop workbench (defaults to [`Self::TemperedSteelDark`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiThemeMode {
    /// Tempered Steel dark palette: cool steel-gray surfaces with hot orange accent and steel-blue focus.
    #[default]
    TemperedSteelDark,
    /// Tempered Steel light palette: crisp cool paper surfaces with burnt orange accent and steel-blue focus.
    TemperedSteelLight,
    /// Neutral monochrome dark palette aligned with PI-Desktop (`#151923` canvas).
    PiDark,
    /// Crisp neutral light palette aligned with PI-Desktop (`#F6F8FC` canvas).
    PiLight,
    /// Warm charcoal palette aligned with Claude Dark (`#262624` canvas, terracotta accent).
    WarmDark,
    /// Warm cream palette aligned with Claude Light (`#FAF9F5` canvas, terracotta accent).
    WarmLight,
    /// Deep indigo midnight palette inspired by Tokyo Night.
    TokyoNight,
    /// Crisp cool daylight counterpart to Tokyo Night.
    TokyoLight,
    /// Velvet plum-slate dark palette inspired by Catppuccin Mocha.
    CatppuccinMocha,
    /// Soft cool daylight palette inspired by Catppuccin Latte.
    CatppuccinLatte,
    /// Arctic frost slate dark palette inspired by Nord.
    Nord,
    /// Crisp snowstorm light counterpart to Nord.
    NordLight,
    /// Classic charcoal & sky-blue developer palette inspired by One Dark Pro.
    OneDark,
    /// Clean daylight counterpart to One Dark Pro.
    OneLight,
    /// Warm retro espresso & amber gold palette inspired by Gruvbox Dark.
    GruvboxDark,
    /// Warm vintage parchment counterpart to Gruvbox Dark.
    GruvboxLight,
    /// Calm moss slate & sage green palette inspired by Everforest Dark.
    EverforestDark,
    /// Soft botanical daylight counterpart to Everforest Dark.
    EverforestLight,
    /// Pure black workbench with neutral elevated fills.
    PureBlack,
    /// Pure white workbench with neutral elevated fills.
    PureWhite,
    /// Mist daylight: white panes on a cool grey window with ink actions.
    MistLight,
    /// Mist night: the same layout on neutral charcoal.
    MistDark,
}

impl UiThemeMode {
    /// Original 18 Claude Code-style themes (zero deleted).
    pub const CLASSIC_ALL: [Self; 18] = [
        Self::PiDark,
        Self::PiLight,
        Self::WarmDark,
        Self::WarmLight,
        Self::TokyoNight,
        Self::TokyoLight,
        Self::CatppuccinMocha,
        Self::CatppuccinLatte,
        Self::Nord,
        Self::NordLight,
        Self::OneDark,
        Self::OneLight,
        Self::GruvboxDark,
        Self::GruvboxLight,
        Self::EverforestDark,
        Self::EverforestLight,
        Self::PureBlack,
        Self::PureWhite,
    ];

    /// Dedicated 12 Tempered Steel prototype v5 themes from `原型.html`.
    pub const STEEL_ALL: [Self; 12] = [
        Self::TemperedSteelDark,
        Self::TemperedSteelLight,
        Self::TokyoNight,
        Self::Nord,
        Self::CatppuccinMocha,
        Self::PureBlack,
        Self::WarmDark,
        Self::GruvboxDark,
        Self::EverforestDark,
        Self::OneDark,
        Self::CatppuccinLatte,
        Self::PureWhite,
    ];

    /// The two palettes of the Mist style.
    pub const MIST_ALL: [Self; 2] = [Self::MistLight, Self::MistDark];

    /// All shipped theme presets in display order (every dark palette pairs with a light twin).
    pub const ALL: [Self; 22] = [
        Self::MistLight,
        Self::MistDark,
        Self::TemperedSteelDark,
        Self::TemperedSteelLight,
        Self::PiDark,
        Self::PiLight,
        Self::WarmDark,
        Self::WarmLight,
        Self::TokyoNight,
        Self::TokyoLight,
        Self::CatppuccinMocha,
        Self::CatppuccinLatte,
        Self::Nord,
        Self::NordLight,
        Self::OneDark,
        Self::OneLight,
        Self::GruvboxDark,
        Self::GruvboxLight,
        Self::EverforestDark,
        Self::EverforestLight,
        Self::PureBlack,
        Self::PureWhite,
    ];

    /// Parses a persisted `settings.json` theme key (`None` defaults to `TemperedSteelDark`).
    pub fn from_setting(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some(s) if s.eq_ignore_ascii_case("tempered-steel-dark") => Self::TemperedSteelDark,
            Some(s) if s.eq_ignore_ascii_case("tempered-steel-light") => Self::TemperedSteelLight,
            Some(s) if s.eq_ignore_ascii_case("pi-dark") => Self::PiDark,
            Some(s) if s.eq_ignore_ascii_case("pi-light") => Self::PiLight,
            Some(s) if s.eq_ignore_ascii_case("warm-dark") || s.eq_ignore_ascii_case("dark") => {
                Self::WarmDark
            }
            Some(s) if s.eq_ignore_ascii_case("warm-light") || s.eq_ignore_ascii_case("light") => {
                Self::WarmLight
            }
            Some(s) if s.eq_ignore_ascii_case("tokyo-night") => Self::TokyoNight,
            Some(s) if s.eq_ignore_ascii_case("tokyo-light") => Self::TokyoLight,
            Some(s) if s.eq_ignore_ascii_case("catppuccin-mocha") => Self::CatppuccinMocha,
            Some(s) if s.eq_ignore_ascii_case("catppuccin-latte") => Self::CatppuccinLatte,
            Some(s) if s.eq_ignore_ascii_case("nord") => Self::Nord,
            Some(s) if s.eq_ignore_ascii_case("nord-light") => Self::NordLight,
            Some(s) if s.eq_ignore_ascii_case("one-dark") => Self::OneDark,
            Some(s) if s.eq_ignore_ascii_case("one-light") => Self::OneLight,
            Some(s) if s.eq_ignore_ascii_case("gruvbox-dark") => Self::GruvboxDark,
            Some(s) if s.eq_ignore_ascii_case("gruvbox-light") => Self::GruvboxLight,
            Some(s) if s.eq_ignore_ascii_case("everforest-dark") => Self::EverforestDark,
            Some(s) if s.eq_ignore_ascii_case("everforest-light") => Self::EverforestLight,
            Some(s) if s.eq_ignore_ascii_case("pure-black") => Self::PureBlack,
            Some(s) if s.eq_ignore_ascii_case("pure-white") => Self::PureWhite,
            Some(s) if s.eq_ignore_ascii_case("mist-light") => Self::MistLight,
            Some(s) if s.eq_ignore_ascii_case("mist-dark") => Self::MistDark,
            _ => Self::TemperedSteelDark,
        }
    }

    /// Stable string key persisted in `settings.json`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TemperedSteelDark => "tempered-steel-dark",
            Self::TemperedSteelLight => "tempered-steel-light",
            Self::PiDark => "pi-dark",
            Self::PiLight => "pi-light",
            Self::WarmDark => "warm-dark",
            Self::WarmLight => "warm-light",
            Self::TokyoNight => "tokyo-night",
            Self::TokyoLight => "tokyo-light",
            Self::CatppuccinMocha => "catppuccin-mocha",
            Self::CatppuccinLatte => "catppuccin-latte",
            Self::Nord => "nord",
            Self::NordLight => "nord-light",
            Self::OneDark => "one-dark",
            Self::OneLight => "one-light",
            Self::GruvboxDark => "gruvbox-dark",
            Self::GruvboxLight => "gruvbox-light",
            Self::EverforestDark => "everforest-dark",
            Self::EverforestLight => "everforest-light",
            Self::PureBlack => "pure-black",
            Self::PureWhite => "pure-white",
            Self::MistLight => "mist-light",
            Self::MistDark => "mist-dark",
        }
    }

    /// Toggles dark ↔ light within the same palette family.
    pub const fn toggled(self) -> Self {
        match self {
            Self::TemperedSteelDark => Self::TemperedSteelLight,
            Self::TemperedSteelLight => Self::TemperedSteelDark,
            Self::PiDark => Self::PiLight,
            Self::PiLight => Self::PiDark,
            Self::WarmDark => Self::WarmLight,
            Self::WarmLight => Self::WarmDark,
            Self::TokyoNight => Self::TokyoLight,
            Self::TokyoLight => Self::TokyoNight,
            Self::CatppuccinMocha => Self::CatppuccinLatte,
            Self::CatppuccinLatte => Self::CatppuccinMocha,
            Self::Nord => Self::NordLight,
            Self::NordLight => Self::Nord,
            Self::OneDark => Self::OneLight,
            Self::OneLight => Self::OneDark,
            Self::GruvboxDark => Self::GruvboxLight,
            Self::GruvboxLight => Self::GruvboxDark,
            Self::EverforestDark => Self::EverforestLight,
            Self::EverforestLight => Self::EverforestDark,
            Self::PureBlack => Self::PureWhite,
            Self::PureWhite => Self::PureBlack,
            Self::MistLight => Self::MistDark,
            Self::MistDark => Self::MistLight,
        }
    }

    /// Whether this theme uses the Tempered Steel palette & styling tokens.
    pub const fn is_tempered_steel(self) -> bool {
        matches!(self, Self::TemperedSteelDark | Self::TemperedSteelLight)
    }

    /// Whether this theme belongs to the Mist style.
    pub const fn is_mist(self) -> bool {
        matches!(self, Self::MistLight | Self::MistDark)
    }

    /// Human-readable label shown in Settings -> Appearance.
    pub fn label(self) -> &'static str {
        match self {
            Self::TemperedSteelDark => "Tempered Steel Dark",
            Self::TemperedSteelLight => "Tempered Steel Light",
            Self::PiDark => "Quench Dark",
            Self::PiLight => "Quench Light",
            Self::WarmDark => "Warm Dark",
            Self::WarmLight => "Warm Light",
            Self::TokyoNight => "Tokyo Night",
            Self::TokyoLight => "Tokyo Day",
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::CatppuccinLatte => "Catppuccin Latte",
            Self::Nord => "Nord Dark",
            Self::NordLight => "Nord Light",
            Self::OneDark => "One Dark Pro",
            Self::OneLight => "One Light",
            Self::GruvboxDark => "Gruvbox Dark",
            Self::GruvboxLight => "Gruvbox Light",
            Self::EverforestDark => "Everforest Dark",
            Self::EverforestLight => "Everforest Light",
            Self::PureBlack => "Pure Black",
            Self::PureWhite => "Pure White",
            Self::MistLight => "Mist Light",
            Self::MistDark => "Mist Dark",
        }
    }

    /// Short description shown in Settings -> Appearance.
    pub fn description(self) -> &'static str {
        match self {
            Self::TemperedSteelDark => {
                "Tempered steel dark surfaces with hot orange accent and steel-blue focus"
            }
            Self::TemperedSteelLight => {
                "Crisp steel daylight surfaces with burnt orange accent and steel-blue focus"
            }
            Self::PiDark => "Cool graphite surfaces with a periwinkle accent",
            Self::PiLight => "Soft daylight surfaces with a blue accent",
            Self::WarmDark => "Warm charcoal surfaces (#262624) with terracotta accents",
            Self::WarmLight => "Warm parchment canvas (#FAF9F5) with terracotta accents",
            Self::TokyoNight => "Midnight indigo surfaces with electric blue accents",
            Self::TokyoLight => "Crisp cool daylight surfaces with indigo blue accents",
            Self::CatppuccinMocha => "Velvet plum-slate dark surfaces with lavender mauve accents",
            Self::CatppuccinLatte => "Soft cool daylight surfaces with vibrant purple accents",
            Self::Nord => "Arctic slate surfaces with frost cyan accents",
            Self::NordLight => "Snowstorm frost surfaces with deep fjord blue accents",
            Self::OneDark => "Classic Atom/Zed charcoal surfaces with sky blue accents",
            Self::OneLight => "Clean neutral light surfaces with crisp cobalt accents",
            Self::GruvboxDark => "Warm retro espresso surfaces with amber gold accents",
            Self::GruvboxLight => "Warm vintage cream surfaces with burnt ochre accents",
            Self::EverforestDark => "Calm forest moss surfaces with sage green accents",
            Self::EverforestLight => "Soft botanical paper surfaces with deep pine green accents",
            Self::PureBlack => "Pure black canvas (#000000) with neutral surfaces",
            Self::PureWhite => "Pure white canvas (#FFFFFF) with neutral surfaces",
            Self::MistLight => "White panes on cool grey with ink actions",
            Self::MistDark => "Charcoal panes with light ink actions",
        }
    }

    /// Whether this mode uses dark surfaces.
    pub fn is_dark(self) -> bool {
        matches!(
            self,
            Self::TemperedSteelDark
                | Self::PiDark
                | Self::WarmDark
                | Self::TokyoNight
                | Self::CatppuccinMocha
                | Self::Nord
                | Self::OneDark
                | Self::GruvboxDark
                | Self::EverforestDark
                | Self::PureBlack
                | Self::MistDark
        )
    }
}

/// Scoped UI identities. A manual open/closed state never rewrites event data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProcessDisclosure {
    /// Expansion of a sent user prompt, scoped to this message in its session.
    UserPrompt(ItemId),
    Turn(TurnId),
    Activity(ItemId),
    Thinking(ItemId),
    /// Explicit tool or compaction detail; independent of automatic group folding.
    Detail(ItemId),
}

// These anchors exist only in the UI process. They are not persisted to the
// conversation journal or model context. A rebuild remaps exact matching rows,
// not raw ItemIds that may be reused after a rewind or a session switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct DisclosureRowAnchor {
    turn: Option<TurnId>,
    user: u64,
    fingerprint: u64,
    occurrence: u32,
}
#[derive(Debug, Clone, Copy)]
enum DisclosureAnchor {
    Turn(TurnId, u64),
    Row(ProcessDisclosure, DisclosureRowAnchor),
}
#[derive(Debug, Default)]
struct DisclosureSnapshot {
    pins: Vec<(DisclosureAnchor, bool)>,
    reveal: Option<DisclosureRowAnchor>,
}

fn disclosure_anchors(
    items: &TimelineItems,
) -> (HashMap<ItemId, DisclosureRowAnchor>, HashMap<TurnId, u64>) {
    use std::hash::{Hash, Hasher};
    let mut rows = HashMap::new();
    let mut turns = HashMap::new();
    let mut occurrences = HashMap::<(Option<TurnId>, u64, u64), u32>::new();
    let mut user = 0u64;
    let mut ordinal = 0usize;
    for item in items.iter() {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        std::mem::discriminant(item).hash(&mut h);
        match item {
            TimelineItem::UserMessage { text, images, .. } => {
                ordinal += 1;
                ordinal.hash(&mut h);
                text.hash(&mut h);
                images.hash(&mut h);
                user = h.finish();
            }
            TimelineItem::AssistantMessage {
                text, reasoning, ..
            } => {
                text.hash(&mut h);
                reasoning.hash(&mut h);
            }
            TimelineItem::Supplement { text, images, .. } => {
                text.hash(&mut h);
                images.hash(&mut h);
            }
            TimelineItem::ToolCallCard {
                call_id,
                tool_name,
                arguments_pretty,
                ..
            } => {
                call_id.hash(&mut h);
                tool_name.hash(&mut h);
                arguments_pretty.hash(&mut h);
            }
            TimelineItem::ContextCompacted {
                before_messages,
                after_messages,
                summary_preview,
                ..
            } => {
                before_messages.hash(&mut h);
                after_messages.hash(&mut h);
                summary_preview.hash(&mut h);
            }
            _ => continue,
        }
        let turn = process_turn(item);
        let fingerprint = h.finish();
        if let Some(turn_id) = turn {
            // A reused turn number and identical original prompt alone cannot
            // inherit the previous execution's choice after a transcript rewrite.
            turns.entry(turn_id).or_insert_with(|| {
                let mut boundary = std::collections::hash_map::DefaultHasher::new();
                (user, fingerprint).hash(&mut boundary);
                boundary.finish()
            });
        }
        let occurrence = occurrences.entry((turn, user, fingerprint)).or_default();
        let anchor = DisclosureRowAnchor {
            turn,
            user,
            fingerprint,
            occurrence: *occurrence,
        };
        *occurrence = occurrence.saturating_add(1);
        rows.insert(item.id(), anchor);
    }
    (rows, turns)
}

impl AppState {
    fn capture_disclosures(&self) -> DisclosureSnapshot {
        if self.process_disclosures.is_empty() && self.process_search_reveal.is_none() {
            return DisclosureSnapshot::default();
        }
        let (rows, turns) = disclosure_anchors(&self.items);
        let pins = self
            .process_disclosures
            .iter()
            .filter_map(|(&key, &open)| {
                let anchor = match key {
                    ProcessDisclosure::Turn(turn) => {
                        DisclosureAnchor::Turn(turn, *turns.get(&turn)?)
                    }
                    ProcessDisclosure::Activity(id)
                    | ProcessDisclosure::Thinking(id)
                    | ProcessDisclosure::Detail(id)
                    | ProcessDisclosure::UserPrompt(id) => {
                        DisclosureAnchor::Row(key, *rows.get(&id)?)
                    }
                };
                Some((anchor, open))
            })
            .collect();
        let reveal = self
            .process_search_reveal
            .and_then(|row| self.items.get(row))
            .and_then(|item| rows.get(&item.id()).copied());
        DisclosureSnapshot { pins, reveal }
    }

    fn restore_disclosures(&mut self, snapshot: DisclosureSnapshot) {
        if snapshot.pins.is_empty() && snapshot.reveal.is_none() {
            return;
        }
        let (rows, turns) = disclosure_anchors(&self.items);
        let by_anchor: HashMap<_, _> = rows.into_iter().map(|(id, anchor)| (anchor, id)).collect();
        for (anchor, open) in snapshot.pins {
            let key = match anchor {
                DisclosureAnchor::Turn(turn, user) if turns.get(&turn) == Some(&user) => {
                    ProcessDisclosure::Turn(turn)
                }
                DisclosureAnchor::Turn(_, _) => continue,
                DisclosureAnchor::Row(old, row) => {
                    let Some(&id) = by_anchor.get(&row) else {
                        continue;
                    };
                    match old {
                        ProcessDisclosure::Activity(_) => ProcessDisclosure::Activity(id),
                        ProcessDisclosure::Thinking(_) => ProcessDisclosure::Thinking(id),
                        ProcessDisclosure::Detail(_) => ProcessDisclosure::Detail(id),
                        ProcessDisclosure::UserPrompt(_) => ProcessDisclosure::UserPrompt(id),
                        ProcessDisclosure::Turn(_) => continue,
                    }
                }
            };
            self.process_disclosures.insert(key, open);
            match key {
                ProcessDisclosure::Detail(id) | ProcessDisclosure::Thinking(id) => {
                    let index = self.items.iter().position(|row| row.id() == id);
                    if let Some(index) = index {
                        match self.items.row_mut(index) {
                            Some(
                                TimelineItem::ToolCallCard { expanded, .. }
                                | TimelineItem::ContextCompacted { expanded, .. },
                            ) => *expanded = open,
                            Some(TimelineItem::AssistantMessage {
                                reasoning_expanded, ..
                            }) => *reasoning_expanded = open,
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(id) = snapshot
            .reveal
            .and_then(|anchor| by_anchor.get(&anchor).copied())
        {
            let row = self.items.iter().position(|item| item.id() == id);
            if let Some(row) = row {
                self.reveal_transcript_row(row);
            }
        }
    }
}

/// State of the turn that last changed this session's plan, not the activity of the selected tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ChecklistContext {
    #[default]
    Idle,
    Live,
    Waiting,
    Retrying,
    Completed,
    Stopped,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnOutcome {
    Completed,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelStopCause {
    RetryLimit,
    UnsafeReplay,
}
impl ModelStopCause {
    fn from_exhausted(exhausted: bool) -> Self {
        if exhausted {
            Self::RetryLimit
        } else {
            Self::UnsafeReplay
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TurnPresentation {
    /// Number of real backoffs scheduled in this turn (some may have been cancelled).
    pub retry_notices: u32,
    /// The runtime retained an interrupted model checkpoint before the final error.
    pub interrupted: Option<ModelStopCause>,
    pub outcome: Option<TurnOutcome>,
    pub elapsed_ms: Option<u128>,
    /// Unix epoch milliseconds when this turn finished (live or replayed).
    pub completed_at_ms: Option<u64>,
    /// Last reported `(prompt_tokens, completion_tokens)` for this turn (live or replayed).
    pub last_usage: Option<(u32, u32)>,
    /// Last known context input tokens for this turn (authoritative prompt count or estimate).
    pub context_tokens: Option<u64>,
    /// Whether `context_tokens` came from an authoritative provider prompt-token count.
    pub context_tokens_authoritative: bool,
    /// True once this turn received live runtime events in this process (including
    /// while the session was running in the background) and has not yet settled.
    pub live_seen: bool,
}

impl TurnPresentation {
    /// Records context input tokens for this turn without downgrading an authoritative
    /// provider prompt-token count to an estimate.
    pub fn record_context_tokens(&mut self, tokens: u64, authoritative: bool) {
        if tokens == 0 {
            return;
        }
        if authoritative || !self.context_tokens_authoritative {
            self.context_tokens = Some(tokens);
            self.context_tokens_authoritative = authoritative;
        }
    }
}

/// Consecutive assistant and tool records with the same turn share one scroller row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimelineBlock {
    Single(usize),
    AssistantTurn {
        indices: std::ops::Range<usize>,
        turn_id: TurnId,
    },
}

fn process_turn(item: &TimelineItem) -> Option<TurnId> {
    match item {
        TimelineItem::AssistantMessage { turn_id, .. }
        | TimelineItem::ToolCallCard { turn_id, .. } => Some(*turn_id),
        TimelineItem::ContextCompacted { turn_id, .. } => *turn_id,
        // `Supplement` is a first-class top-level user row, never nested inside
        // an assistant process disclosure group.
        _ => None,
    }
}

/// Build layout boundaries from immutable record identity, not streaming text/status.
pub fn group_timeline_blocks(items: &(impl TimelineRows + ?Sized)) -> Vec<TimelineBlock> {
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < items.row_count() {
        if let Some(turn_id) = process_turn(&items[i]) {
            let mut j = i + 1;
            while j < items.row_count() && process_turn(&items[j]) == Some(turn_id) {
                j += 1;
            }
            blocks.push(TimelineBlock::AssistantTurn {
                indices: i..j,
                turn_id,
            });
            i = j;
        } else {
            blocks.push(TimelineBlock::Single(i));
            i += 1;
        }
    }
    blocks
}

/// Keep the newest suffix rather than the stale beginning of a streaming thought.
pub fn thinking_excerpt(text: &str, max_chars: usize) -> String {
    // split_whitespace().rev() scans to the *start* of an unbroken word
    // before yielding it; long CJK output/URLs made every new token rescan
    // the entire stream. Only walk enough characters to fill the excerpt.
    let mut chars = Vec::with_capacity(max_chars.min(320).saturating_add(1));
    let mut gap = false;
    for ch in text.chars().rev() {
        if ch.is_whitespace() {
            gap = !chars.is_empty();
            continue;
        }
        if gap {
            chars.push(' ');
            gap = false;
        }
        chars.push(ch);
        if chars.len() > max_chars {
            break;
        }
    }
    let truncated = chars.len() > max_chars;
    chars.truncate(max_chars);
    let mut out = String::new();
    if truncated {
        out.push('\u{2026}');
    }
    out.extend(chars.into_iter().rev());
    out
}

/// Collects deduplicated files edited or written inside a specific tool-call slice (`TurnChangesCard`).
pub fn turn_modified_files(
    items: &(impl TimelineRows + ?Sized),
    indices: &[usize],
) -> Vec<TouchedFile> {
    let mut out: Vec<TouchedFile> = Vec::new();
    for &idx in indices {
        let Some(TimelineItem::ToolCallCard {
            tool_name,
            file_path,
            line,
            status,
            ..
        }) = items.row(idx)
        else {
            continue;
        };
        if *status != ToolCardStatus::Succeeded {
            continue;
        }
        let kind = match tool_name.as_str() {
            "write_file" => FileTouchKind::Write,
            "edit_file" => FileTouchKind::Edit,
            _ => continue,
        };
        let Some(path) = file_path.as_ref().filter(|p| !p.trim().is_empty()) else {
            continue;
        };
        if let Some(existing) = out.iter_mut().find(|f| &f.path == path) {
            existing.kind = kind;
            if line.is_some() {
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

/// Tool names whose calls dispatch one or more subagent workers.
const SUBAGENT_TOOL_NAMES: [&str; 3] = ["task", "spawn_subagent", "session_create"];

/// Character ceiling for the single-line thinking preview of a collapsed row.
pub const THINKING_PREVIEW_CHARS: usize = 60;

/// Character ceiling for a worker label inside an inline subagent topology card.
pub const SUBAGENT_LABEL_CHARS: usize = 32;

/// Whether `tool_name` delegates work to a subagent worker.
pub fn is_subagent_tool(tool_name: &str) -> bool {
    SUBAGENT_TOOL_NAMES.contains(&tool_name)
}

/// Collapses `text` to one line and keeps at most `max_chars` characters, marking truncation.
pub fn single_line_preview(text: &str, max_chars: usize) -> String {
    // Skip hard breaks and stop at the preview budget, even for a long script.
    let mut chars = text
        .split_whitespace()
        .enumerate()
        .flat_map(|(i, word)| (i != 0).then_some(' ').into_iter().chain(word.chars()));
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        head + "…"
    } else {
        head
    }
}

/// Whether `items[index]` is process commentary rather than the turn's final answer.
///
/// A model narrates before it acts: every `AssistantMessage` that a `ToolCallCard` follows
/// inside the same turn belongs to the activity flow and must never own a Turn Footer.
pub fn is_intermediate_assistant(items: &(impl TimelineRows + ?Sized), index: usize) -> bool {
    let Some(TimelineItem::AssistantMessage {
        turn_id, streaming, ..
    }) = items.row(index)
    else {
        return false;
    };
    if *streaming {
        return false;
    }
    for index in index + 1..items.row_count() {
        let item = &items[index];
        match item {
            TimelineItem::ToolCallCard {
                turn_id: tool_turn, ..
            }
            | TimelineItem::Supplement {
                turn_id: tool_turn, ..
            } => return tool_turn == turn_id,
            TimelineItem::AssistantMessage {
                turn_id: next_turn, ..
            }
            | TimelineItem::ContextCompacted {
                turn_id: Some(next_turn),
                ..
            } if next_turn == turn_id => {}
            _ => return false,
        }
    }
    false
}

/// Whether `items[index]` is the final answer of its turn and owns the Turn Footer.
pub fn is_final_answer(items: &(impl TimelineRows + ?Sized), index: usize) -> bool {
    let Some(TimelineItem::AssistantMessage {
        text, streaming, ..
    }) = items.row(index)
    else {
        return false;
    };
    !streaming && !text.trim().is_empty() && !is_intermediate_assistant(items, index)
}

/// What the live activity row at the timeline tail is waiting on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveActivityKind {
    /// The model has not produced a token yet.
    Thinking,
    /// A tool call is executing.
    ExecutingTool,
    /// The kernel is blocked on a user approval.
    AwaitingApproval,
    /// A cancellation is unwinding the turn.
    Cancelling,
}

/// Snapshot of the work in flight, rendered as a pulsing row so the tail never sits blank.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveActivity {
    /// Why the turn has not produced visible output.
    pub kind: LiveActivityKind,
    /// Single-line reasoning preview when the model is emitting thinking text.
    pub reasoning_preview: Option<String>,
    /// Row whose reasoning the preview came from, so the row can expand it.
    pub reasoning_item: Option<ItemId>,
    /// Running tool as `(tool_name, summary)`.
    pub active_tool: Option<(String, String)>,
    /// Milliseconds elapsed since the turn started.
    pub elapsed_ms: Option<u128>,
}

/// Computes the live activity row for `state`.
///
/// Returns `None` when no turn is in flight, or when the tail already renders streaming answer
/// text, so the indicator never duplicates visible output.
pub fn live_activity(state: &AppState) -> Option<LiveActivity> {
    let kind = match state.agent_state {
        AgentState::Idle => return None,
        AgentState::Thinking => LiveActivityKind::Thinking,
        AgentState::ExecutingTool => LiveActivityKind::ExecutingTool,
        AgentState::AwaitingApproval => LiveActivityKind::AwaitingApproval,
        AgentState::Cancelling => LiveActivityKind::Cancelling,
    };
    if !matches!(
        kind,
        LiveActivityKind::AwaitingApproval | LiveActivityKind::Cancelling
    ) && matches!(
        state.items.last(),
        Some(TimelineItem::AssistantMessage { streaming: true, text, .. })
            if !text.trim().is_empty()
    ) {
        return None;
    }
    let current_turn = || {
        state
            .items
            .iter()
            .rev()
            .take_while(|item| !matches!(item, TimelineItem::UserMessage { .. }))
    };
    let reasoning = (kind == LiveActivityKind::Thinking)
        .then(|| {
            current_turn().find_map(|item| match item {
                TimelineItem::AssistantMessage { id, reasoning, .. }
                    if !reasoning.trim().is_empty() =>
                {
                    Some((*id, thinking_excerpt(reasoning, THINKING_PREVIEW_CHARS)))
                }
                _ => None,
            })
        })
        .flatten();
    let active_tool = matches!(
        kind,
        LiveActivityKind::ExecutingTool | LiveActivityKind::AwaitingApproval
    )
    .then(|| {
        current_turn().find_map(|item| match item {
            TimelineItem::ToolCallCard {
                tool_name,
                summary,
                status,
                ..
            } if (kind == LiveActivityKind::ExecutingTool
                && *status == ToolCardStatus::Running)
                || (kind == LiveActivityKind::AwaitingApproval
                    && *status == ToolCardStatus::PendingApproval) =>
            {
                Some((tool_name.clone(), summary.clone()))
            }
            _ => None,
        })
    })
    .flatten();
    let (reasoning_item, reasoning_preview) = reasoning
        .map(|(id, preview)| (Some(id), Some(preview)))
        .unwrap_or_default();
    Some(LiveActivity {
        kind,
        reasoning_preview,
        reasoning_item,
        active_tool,
        elapsed_ms: state.active_turn_elapsed_ms(),
    })
}

/// Only add a standalone status row while the turn has no process content to own it.
pub fn visible_live_activity(state: &AppState) -> Option<LiveActivity> {
    if state.agent_state == AgentState::Idle {
        return None;
    }
    if state.agent_state == AgentState::Cancelling {
        return live_activity(state);
    }
    let process_visible = state
        .items
        .iter()
        .rev()
        .take_while(|item| !matches!(item, TimelineItem::UserMessage { .. }))
        .any(|item| match item {
            TimelineItem::ToolCallCard { .. }
            | TimelineItem::ContextCompacted {
                turn_id: Some(_), ..
            } => true,
            TimelineItem::AssistantMessage {
                text,
                reasoning,
                streaming,
                ..
            } => !text.trim().is_empty() || (*streaming && !reasoning.trim().is_empty()),
            _ => false,
        });
    (!process_visible).then(|| live_activity(state)).flatten()
}

/// One worker row inside the inline subagent topology card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentWorker {
    /// Call id of the owning tool card.
    pub call_id: String,
    /// Role or job title of the worker.
    pub label: String,
    /// One-line description of the job the worker runs.
    pub summary: String,
    /// Current status of the owning card.
    pub status: ToolCardStatus,
}

/// Extracts the worker rows of every subagent call in `indices`.
///
/// A `task` fan-out (`jobs: [...]`) yields one row per job so the topology card shows the
/// parallel shape; a single call yields exactly one row.
pub fn subagent_workers(
    items: &(impl TimelineRows + ?Sized),
    indices: &[usize],
) -> Vec<SubagentWorker> {
    let mut workers = Vec::new();
    for &index in indices {
        let Some(TimelineItem::ToolCallCard {
            call_id,
            tool_name,
            summary,
            arguments_pretty,
            status,
            ..
        }) = items.row(index)
        else {
            continue;
        };
        if !is_subagent_tool(tool_name) {
            continue;
        }
        let parsed = serde_json::from_str::<Value>(arguments_pretty).ok();
        let jobs = parsed
            .as_ref()
            .and_then(|value| value.get("jobs"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if jobs.is_empty() {
            workers.push(SubagentWorker {
                call_id: call_id.clone(),
                label: subagent_label(parsed.as_ref(), tool_name, summary),
                summary: subagent_job_summary(parsed.as_ref(), summary),
                status: *status,
            });
        } else {
            for job in &jobs {
                workers.push(SubagentWorker {
                    call_id: call_id.clone(),
                    label: subagent_label(Some(job), tool_name, summary),
                    summary: subagent_job_summary(Some(job), summary),
                    status: *status,
                });
            }
        }
    }
    workers
}

/// Resolves a worker's role label from its arguments, falling back to the card summary.
fn subagent_label(value: Option<&Value>, tool_name: &str, fallback: &str) -> String {
    const LABEL_KEYS: [&str; 4] = ["description", "subagent", "name", "role"];
    if let Some(Value::Object(map)) = value {
        for key in LABEL_KEYS {
            if let Some(text) = map.get(key).and_then(Value::as_str) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return single_line_preview(trimmed, SUBAGENT_LABEL_CHARS);
                }
            }
        }
    }
    let fallback = fallback.trim();
    if fallback.is_empty() {
        tool_name.to_string()
    } else {
        single_line_preview(fallback, SUBAGENT_LABEL_CHARS)
    }
}

/// Resolves the one-line job description preview of a worker row.
fn subagent_job_summary(value: Option<&Value>, fallback: &str) -> String {
    const SUMMARY_KEYS: [&str; 2] = ["prompt", "description"];
    if let Some(Value::Object(map)) = value {
        for key in SUMMARY_KEYS {
            if let Some(text) = map.get(key).and_then(Value::as_str) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return single_line_preview(trimmed, THINKING_PREVIEW_CHARS * 2);
                }
            }
        }
    }
    single_line_preview(fallback, THINKING_PREVIEW_CHARS * 2)
}

/// A settings destination, independent of the conversation beneath the modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Appearance,
    Conversation,
    Shortcuts,
    Voice,
    Ai,
    Providers,
    Instructions,
    Skills,
    Mcp,
    Subagents,
    Modes,
    Projects,
    Network,
    Info,
    Automation,
    Import,
    Editor,
}

/// Visual groups in the Settings rail. They are not separate navigation levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsGroup {
    Preferences,
    Agent,
    Workspace,
    System,
    Extensions,
}

impl SettingsGroup {
    /// Groups in rail order.
    pub const ALL: [Self; 5] = [
        Self::Preferences,
        Self::Agent,
        Self::Workspace,
        Self::System,
        Self::Extensions,
    ];

    /// Localized heading key for this rail group.
    pub fn text_key(self) -> TextKey {
        match self {
            Self::Preferences => TextKey::SettingsGroupPreferences,
            Self::Agent => TextKey::SettingsGroupAgent,
            Self::Workspace => TextKey::SettingsGroupWorkspace,
            Self::System => TextKey::SettingsGroupSystem,
            Self::Extensions => TextKey::SettingsGroupExtensions,
        }
    }

    /// Ordered destinations in this group.
    pub const fn tabs(self) -> &'static [SettingsTab] {
        match self {
            Self::Preferences => &[
                SettingsTab::Appearance,
                SettingsTab::Conversation,
                SettingsTab::Shortcuts,
                SettingsTab::Voice,
            ],
            Self::Agent => &[
                SettingsTab::Ai,
                SettingsTab::Providers,
                SettingsTab::Instructions,
                SettingsTab::Skills,
                SettingsTab::Mcp,
                SettingsTab::Subagents,
                SettingsTab::Modes,
            ],
            Self::Workspace => &[SettingsTab::Projects],
            Self::System => &[SettingsTab::Network, SettingsTab::Info],
            Self::Extensions => &[
                SettingsTab::Automation,
                SettingsTab::Import,
                SettingsTab::Editor,
            ],
        }
    }
}

impl SettingsTab {
    /// English title, also used for settings search.
    pub fn label(self) -> &'static str {
        t(Locale::En, self.text_key())
    }

    /// Top-level group, used by the filtering rail.
    pub fn group(self) -> SettingsGroup {
        match self {
            Self::Appearance | Self::Conversation | Self::Shortcuts | Self::Voice => {
                SettingsGroup::Preferences
            }
            Self::Ai
            | Self::Providers
            | Self::Instructions
            | Self::Skills
            | Self::Mcp
            | Self::Subagents
            | Self::Modes => SettingsGroup::Agent,
            Self::Projects => SettingsGroup::Workspace,
            Self::Network | Self::Info => SettingsGroup::System,
            Self::Automation | Self::Import | Self::Editor => SettingsGroup::Extensions,
        }
    }

    /// Every destination, in settings rail order.
    pub const ALL: [Self; 17] = [
        Self::Appearance,
        Self::Conversation,
        Self::Shortcuts,
        Self::Voice,
        Self::Ai,
        Self::Providers,
        Self::Instructions,
        Self::Skills,
        Self::Mcp,
        Self::Subagents,
        Self::Modes,
        Self::Projects,
        Self::Network,
        Self::Info,
        Self::Automation,
        Self::Import,
        Self::Editor,
    ];

    /// Find destinations by localized or English label and feature aliases.
    pub fn matching_tabs(query: &str, locale: Locale) -> Vec<Self> {
        let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        Self::ALL
            .into_iter()
            .filter(|tab| {
                let en = tab.label().to_lowercase();
                let localized = t(locale, tab.text_key()).to_lowercase();
                terms.iter().all(|term| {
                    en.contains(term)
                        || localized.contains(term)
                        || tab
                            .search_keywords()
                            .iter()
                            .any(|alias| alias.contains(term))
                })
            })
            .collect()
    }

    /// Localized navigation title key.
    pub const fn text_key(self) -> TextKey {
        match self {
            Self::Appearance => TextKey::TabAppearance,
            Self::Conversation => TextKey::SettingsConversation,
            Self::Shortcuts => TextKey::TabShortcuts,
            Self::Voice => TextKey::SettingsVoice,
            Self::Ai => TextKey::SettingsBehavior,
            Self::Providers => TextKey::SettingsModels,
            Self::Instructions => TextKey::SettingsInstructions,
            Self::Skills => TextKey::SkillsTab,
            Self::Mcp => TextKey::McpTab,
            Self::Subagents => TextKey::SubagentsTab,
            Self::Modes => TextKey::ModesTab,
            Self::Projects => TextKey::ProjectsTab,
            Self::Network => TextKey::SettingsSystem,
            Self::Info => TextKey::SettingsInfo,
            Self::Automation => TextKey::SettingsSchedules,
            Self::Import => TextKey::ImportSession,
            Self::Editor => TextKey::TabEditor,
        }
    }

    fn search_keywords(self) -> &'static [&'static str] {
        match self {
            Self::Appearance => &[
                "theme",
                "appearance",
                "language",
                "font",
                "颜色",
                "外观",
                "主题",
                "语言",
                "字号",
            ],
            Self::Conversation => &[
                "tool durations",
                "modified files",
                "turn stats",
                "running process",
                "工具耗时",
                "修改文件",
                "回复统计",
                "运行过程",
                "reasoning",
                "thinking",
                "transcript",
                "composer",
                "思考",
                "推理",
                "消息",
            ],
            Self::Shortcuts => &["shortcut", "keyboard", "hotkey", "快捷键", "按键"],
            Self::Voice => &[
                "voice", "whisper", "audio", "speech", "语音", "音频", "转录",
            ],
            Self::Ai => &[
                "ai",
                "agent",
                "behavior",
                "search",
                "tavily",
                "brave",
                "searxng",
                "duckduckgo",
                "tool budget",
                "tool",
                "permission",
                "safety",
                "grant",
                "path",
                "computer use",
                "image",
                "行为",
                "工具",
                "权限",
                "安全",
                "路径",
                "绘图",
                "图片",
            ],
            Self::Providers => &[
                "provider",
                "model",
                "api key",
                "llm",
                "vendor",
                "供应商",
                "密钥",
                "接口",
                "模型",
                "厂商",
            ],
            Self::Instructions => &[
                "instruction",
                "memory",
                "agents.md",
                "claude.md",
                "指令",
                "规则",
                "记忆",
            ],
            Self::Skills => &["skill", "技能"],
            Self::Mcp => &["mcp", "server", "stdio", "oauth", "服务器", "协议"],
            Self::Subagents => &["subagent", "worker", "parallel", "子智能体", "子代理"],
            Self::Modes => &["mode", "custom mode", "prompt", "模式", "自定义模式"],
            Self::Projects => &[
                "project",
                "git clone",
                "workspace",
                "项目",
                "工作区",
                "克隆",
            ],
            Self::Network => &[
                "system",
                "network",
                "proxy",
                "lan",
                "webui",
                "pairing",
                "storage",
                "tray",
                "power",
                "notification",
                "vault",
                "系统",
                "网络",
                "代理",
                "存储",
                "迁移",
                "托盘",
                "省电",
                "配对",
                "密钥库",
            ],
            Self::Info => &[
                "about",
                "info",
                "version",
                "upgrade",
                "update",
                "release",
                "changelog",
                "关于",
                "信息",
                "版本",
                "升级",
                "更新",
            ],
            Self::Automation => &[
                "cron",
                "schedule",
                "automation",
                "定时",
                "计划任务",
                "自动化",
            ],
            Self::Import => &[
                "import",
                "export",
                "transcript",
                "session",
                "导入",
                "导出",
                "会话",
            ],
            Self::Editor => &["editor", "vim", "nvim", "vscode", "编辑器"],
        }
    }
}

#[cfg(test)]
mod settings_navigation_tests {
    use super::*;

    #[test]
    fn visible_destinations_have_a_single_canonical_order() {
        use SettingsTab::*;
        let core = [
            Appearance,
            Conversation,
            Shortcuts,
            Voice,
            Ai,
            Providers,
            Instructions,
            Skills,
            Mcp,
            Subagents,
            Modes,
            Projects,
            Network,
            Info,
        ];
        let grouped: Vec<_> = SettingsGroup::ALL
            .into_iter()
            .flat_map(SettingsGroup::tabs)
            .copied()
            .collect();
        assert_eq!(grouped, SettingsTab::ALL);
        assert_eq!(&grouped[..core.len()], core.as_slice());
        assert_eq!(
            core.map(|tab| t(Locale::ZhCn, tab.text_key())),
            [
                "外观",
                "对话",
                "快捷键",
                "语音",
                "行为",
                "模型",
                "指令",
                "技能",
                "MCP",
                "子智能体",
                "模式",
                "项目",
                "系统",
                "信息",
            ]
        );
        for group in SettingsGroup::ALL {
            for tab in group.tabs() {
                assert_eq!(tab.group(), group);
            }
        }
    }

    #[test]
    fn moved_controls_remain_searchable_from_their_new_destinations() {
        assert_eq!(
            matching_settings_tabs("代理", Locale::ZhCn),
            [SettingsTab::Subagents, SettingsTab::Network]
        );
        for query in ["云同步", "远程主机", "SSH", "S3"] {
            assert!(matching_settings_tabs(query, Locale::ZhCn).is_empty());
        }
        assert_eq!(
            matching_settings_tabs("computer use", Locale::En),
            [SettingsTab::Ai]
        );
        assert_eq!(matching_settings_tabs("not-a-setting", Locale::En), []);
    }
}

/// Pure Rust search over settings tabs (see [`SettingsTab::matching_tabs`]).
pub fn matching_settings_tabs(query: &str, locale: Locale) -> Vec<SettingsTab> {
    SettingsTab::matching_tabs(query, locale)
}

/// Active sub-view inside the built-in Terminal workspace drawer tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TerminalSubTab {
    /// Full-height interactive multi-tab shell console.
    #[default]
    Console,
    /// Dedicated background process manager with live streaming logs.
    Background,
    /// Host OS, detected shell versions, CLI tools & recent Agent commands.
    Environment,
}

/// Active tab inside the collapsible right Work Panel drawer.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum WorkDrawerTab {
    /// Workspace panel launcher; opening it does not scan files or Git.
    #[default]
    Home,
    /// Uncommitted Git changes & inline unified diff + revert (works in any Git repo).
    Review,
    /// Git worktree diff stats, strategy selector and merge controls.
    Worktree,
    /// Workspace file tree & files read/edited during the active session.
    Files,
    /// Built-in interactive multi-shell terminal & background process runner.
    Terminal,
    /// Subagent / worker transcript inspector.
    Subagents,
    /// Live Billion-Context (ACP) compression & hard compaction checkpoint inspector.
    Compression,
    /// Embedded WebView2 browser panel (Windows only; elsewhere the system browser opens).
    Browser,
}

/// An actual tab in the shared work-panel strip. The launcher and browser
/// content modes are not themselves closable tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DockTab {
    Tool(WorkDrawerTab),
    Page(u64),
}

impl WorkDrawerTab {
    /// Segmented tab label inside the right drawer.
    pub fn label(self) -> &'static str {
        match self {
            Self::Home => "Workspace",
            Self::Review => "Review",
            Self::Worktree => "Worktree",
            Self::Files => "Files",
            Self::Terminal => "Terminal",
            Self::Subagents => "Subagents",
            Self::Compression => "Compression",
            Self::Browser => "Browser",
        }
    }
}
/// Welcome screen quick-start prompt chips (clicking inserts into composer).
pub const WELCOME_SUGGESTIONS: [&str; 3] = [
    "Explain this codebase",
    "Run cargo test & fix failures",
    "Review git diff",
];

/// Localized welcome screen quick-start prompt chips.
pub fn welcome_suggestions_for_locale(locale: Locale) -> [&'static str; 3] {
    [
        t(locale, TextKey::ChipExplain),
        t(locale, TextKey::ChipTests),
        t(locale, TextKey::ChipGitDiff),
    ]
}

/// Action triggered by an item in the Search & Command Palette modal (`Ctrl+K`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandAction {
    NewChat,
    NewWorktree,
    OpenFolder,
    OpenInEditor,
    OpenInTerminal,
    CopyWorkspacePath,
    ToggleSidebar,
    ToggleDrawer,
    CompactContext,
    ExportMarkdown,
    ToggleTheme,
    ToggleShortcuts,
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

/// Which composer autocomplete panel is currently open above the capsule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerCompletion {
    /// No autocomplete panel is open.
    None,
    /// The `/` slash command list is open with `rows` matches.
    Slash { rows: usize },
    /// The `@` workspace file list is open with `rows` candidates.
    Mention { rows: usize },
}

impl ComposerCompletion {
    /// Number of selectable rows in the open panel, `0` when none is open.
    pub fn rows(self) -> usize {
        match self {
            ComposerCompletion::None => 0,
            ComposerCompletion::Slash { rows } | ComposerCompletion::Mention { rows } => rows,
        }
    }

    /// Whether any autocomplete panel is open.
    pub fn is_open(self) -> bool {
        !matches!(self, ComposerCompletion::None)
    }
}

/// Built-in workbench slash commands (English fallback for headless tests).
pub const SLASH_COMMANDS: [SlashCommand; 17] = [
    SlashCommand {
        name: "/acp",
        description: "Inspect Billion-Context compression blocks & compressible ranges",
    },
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
        name: "/export",
        description: "Copy active session transcript as Markdown",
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
    SlashCommand {
        name: "/revoke",
        description: "Revoke approvals granted for this session",
    },
    SlashCommand {
        name: "/import",
        description: "Import a transcript file as a new session",
    },
    SlashCommand {
        name: "/bg",
        description: "Start a background shell command in TaskDock",
    },
    SlashCommand {
        name: "/imagine",
        description: "Generate an AI image into .quench/generated/",
    },
    SlashCommand {
        name: "/voice",
        description: "Transcribe an audio file (Whisper) into the composer",
    },
    SlashCommand {
        name: "/freefall",
        description: "Run background desktop control with built-in Freefall (default)",
    },
    SlashCommand {
        name: "/cua",
        description: "Run background desktop control with built-in pure-Rust Cua",
    },
    SlashCommand {
        name: "/computer",
        description: "Run background desktop control with the active backend",
    },
];

/// Localized built-in workbench slash commands.
pub fn slash_commands_for_locale(locale: Locale) -> [SlashCommand; 17] {
    [
        SlashCommand {
            name: "/acp",
            description: match locale {
                Locale::ZhCn => "查看 Billion-Context 分层压缩状态与可折叠区间",
                Locale::ZhTw => "檢視 Billion-Context 分層壓縮狀態與可摺疊區間",
                _ => "Inspect Billion-Context compression blocks & compressible ranges",
            },
        },
        SlashCommand {
            name: "/compact",
            description: t(locale, TextKey::SlashCompactDesc),
        },
        SlashCommand {
            name: "/new",
            description: t(locale, TextKey::SlashNewDesc),
        },
        SlashCommand {
            name: "/worktree",
            description: t(locale, TextKey::SlashWorktreeDesc),
        },
        SlashCommand {
            name: "/drawer",
            description: t(locale, TextKey::SlashDrawerDesc),
        },
        SlashCommand {
            name: "/export",
            description: t(locale, TextKey::SlashExportDesc),
        },
        SlashCommand {
            name: "/theme",
            description: t(locale, TextKey::SlashThemeDesc),
        },
        SlashCommand {
            name: "/settings",
            description: t(locale, TextKey::SlashSettingsDesc),
        },
        SlashCommand {
            name: "/clear",
            description: t(locale, TextKey::SlashClearDesc),
        },
        SlashCommand {
            name: "/revoke",
            description: t(locale, TextKey::SlashRevokeDesc),
        },
        SlashCommand {
            name: "/import",
            description: t(locale, TextKey::SlashImportDesc),
        },
        SlashCommand {
            name: "/bg",
            description: t(locale, TextKey::SlashBgDesc),
        },
        SlashCommand {
            name: "/imagine",
            description: t(locale, TextKey::SlashImagineDesc),
        },
        SlashCommand {
            name: "/voice",
            description: t(locale, TextKey::SlashVoiceDesc),
        },
        SlashCommand {
            name: "/freefall",
            description: match locale {
                Locale::ZhCn => "调用内置 Freefall 后台操控桌面（默认，不影响前台鼠标）",
                Locale::ZhTw => "呼叫內建 Freefall 背景操控桌面（預設，不影響前景滑鼠）",
                _ => "Run background desktop control with built-in Freefall (default)",
            },
        },
        SlashCommand {
            name: "/cua",
            description: match locale {
                Locale::ZhCn => "调用内置纯 Rust Cua 后台操控桌面（不影响前台鼠标）",
                Locale::ZhTw => "呼叫內建純 Rust Cua 背景操控桌面（不影響前景滑鼠）",
                _ => "Run background desktop control with built-in pure-Rust Cua",
            },
        },
        SlashCommand {
            name: "/computer",
            description: match locale {
                Locale::ZhCn => "调用当前默认后台桌面操控引擎（默认 Freefall）",
                Locale::ZhTw => "呼叫目前預設背景桌面操控引擎（預設 Freefall）",
                _ => "Run background desktop control with the active backend",
            },
        },
    ]
}

/// Returns matching built-in slash commands while the first line starts with `/`.
pub fn matching_slash_commands(draft: &str) -> Vec<SlashCommand> {
    matching_slash_commands_for_locale(Locale::En, draft)
}

/// Returns localized matching built-in slash commands while the first line starts with `/`.
pub fn matching_slash_commands_for_locale(locale: Locale, draft: &str) -> Vec<SlashCommand> {
    let trimmed = draft.trim_start();
    if !trimmed.starts_with('/') || trimmed.chars().any(char::is_whitespace) {
        return Vec::new();
    }
    let query = trimmed.to_ascii_lowercase();
    slash_commands_for_locale(locale)
        .into_iter()
        .filter(|cmd| cmd.name.starts_with(&query))
        .collect()
}

/// User's requested disposition when withdrawing an unconsumed mid-turn supplement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WithdrawIntent {
    /// Discard the withdrawn message silently.
    Discard,
    /// Restore the withdrawn message back into the composer (or hold if draft changed).
    Edit,
    /// Move the withdrawn message to the front of the FIFO queue for the next turn.
    MoveToQueue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum QueuedDelivery {
    #[default]
    Queued,
    /// Do not start a new turn while this request is awaiting its acknowledgment.
    SupplementPending { turn_id: TurnId, request_id: u64 },
    /// A failed supplement remains editable but must not silently start a new turn.
    Held,
}

/// Follow-up prompt queued in the composer while a session is currently running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedPrompt {
    pub id: u64,
    pub delivery: QueuedDelivery,
    pub text: String,
    pub attachments: Vec<String>,
    /// Inline image URLs retained with this prompt until dispatch or editing.
    pub images: Vec<String>,
}

fn supplement_command(
    session_id: SessionId,
    turn_id: TurnId,
    request_id: u64,
    item: &QueuedPrompt,
) -> BridgeCommand {
    BridgeCommand::SendAgentCommand {
        session_id,
        command: UserCommand::Supplement {
            turn_id,
            request_id,
            content: format_prompt_with_attachments(&item.text, &item.attachments),
            images: item.images.clone(),
        },
        // Supplements exclusively target the existing live runtime; never resurrect an idle one.
        resume: None,
    }
}

/// A typed completion prevents a workspace filename from impersonating a chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MentionCandidate {
    File(String),
    Conversation { id: SessionId, title: String },
}
impl From<String> for MentionCandidate {
    fn from(s: String) -> Self {
        Self::File(s)
    }
}
impl From<&str> for MentionCandidate {
    fn from(s: &str) -> Self {
        Self::File(s.to_owned())
    }
}
/// Maximum title characters kept in an inserted conversation reference token.
const MENTION_CHAT_TITLE_CHARS: usize = 12;

/// Strips a conversation-only `@` filter prefix (`chat:`, `会话:`, or full-width `会话：`).
pub(crate) fn strip_chat_mention_prefix(query: &str) -> Option<&str> {
    query
        .strip_prefix("chat:")
        .or_else(|| query.strip_prefix("会话:"))
        .or_else(|| query.strip_prefix("会话："))
}

/// Sanitizes, collapses whitespace, and caps a conversation title for mention tokens.
fn compact_chat_title(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '"' | '@' | '[' | ']') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut iter = collapsed.chars();
    let prefix: String = iter.by_ref().take(MENTION_CHAT_TITLE_CHARS).collect();
    if iter.next().is_some() {
        let trimmed = prefix.trim_end_matches(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '，' | '。' | '、' | '；' | '：' | ',' | '.' | ';' | ':' | '「' | '（' | '('
                )
        });
        format!("{trimmed}…")
    } else {
        prefix
    }
}

/// Returns `true` when `prev` may immediately precede an `@` mention trigger.
///
/// Blocks ASCII word/email-local characters (so `email@domain.com`, `x@"a b`,
/// `user:pass@host`, and `@@` do not open the popover), while allowing whitespace,
/// punctuation, brackets, emoji, and CJK text directly before `@` (e.g. `阿文的保护@`).
fn is_mention_boundary(prev: char) -> bool {
    !prev.is_ascii_alphanumeric() && !matches!(prev, '.' | '_' | '-' | '+' | '%' | '@' | ':')
}

impl MentionCandidate {
    pub fn text(&self) -> &str {
        match self {
            Self::File(s) => s,
            Self::Conversation { title, .. } => title,
        }
    }
    pub fn path_token(&self) -> String {
        match self {
            Self::File(s) => s.clone(),
            Self::Conversation { id, title } => {
                let compact = compact_chat_title(title);
                if compact.is_empty() {
                    format!("chat:{}", id.as_str())
                } else {
                    format!("chat:{compact} [{}]", id.as_str())
                }
            }
        }
    }
}

/// Extracts the active `@query` token at the trailing end of `draft`, if any.
///
/// Triggers when `@` sits at position 0 or immediately follows a valid boundary
/// (whitespace, CJK text, punctuation, brackets, or emoji — not ASCII identifiers
/// or email local parts). The unquoted form stops at the first whitespace; the
/// quoted form `@"…"` (used for paths/tokens containing spaces) runs until its
/// closing quote and is reported without the quotes while still being typed.
/// A complete quoted mention yields `None`.
pub fn extract_at_mention(draft: &str) -> Option<&str> {
    let at_idx = draft.rfind('@')?;
    if at_idx > 0 {
        let prev = draft[..at_idx].chars().next_back()?;
        if !is_mention_boundary(prev) {
            return None;
        }
    }
    let rest = &draft[at_idx + 1..];
    if let Some(quoted) = rest.strip_prefix('"') {
        if quoted.contains('"') {
            return None;
        }
        return Some(quoted);
    }
    if rest.chars().any(char::is_whitespace) {
        return None;
    }
    Some(rest)
}

/// Replace the active token immediately before the caret without touching the remainder.
pub(crate) fn pick_mention_at(
    draft: &str,
    cursor: usize,
    query: &str,
    candidate: &MentionCandidate,
) -> Option<(String, usize)> {
    let prefix = draft.get(..cursor)?;
    if extract_at_mention(prefix) != Some(query) {
        return None;
    }
    let mut updated = apply_at_mention(prefix, &candidate.path_token());
    let caret = updated.len();
    updated.push_str(&draft[cursor..]);
    Some((updated, caret))
}

/// Renders a mention token, quoting paths that contain whitespace.
pub(crate) fn render_at_mention(path: &str) -> String {
    if path.chars().any(char::is_whitespace) {
        format!("@\"{path}\" ")
    } else {
        format!("@{path} ")
    }
}

/// Replaces the active trailing `@query` token in `draft` with the picked path.
pub fn apply_at_mention(draft: &str, path: &str) -> String {
    let rendered = render_at_mention(path);
    let Some(at_idx) = draft.rfind('@') else {
        let mut out = draft.to_string();
        if !out.is_empty() && !out.ends_with(char::is_whitespace) {
            out.push(' ');
        }
        out.push_str(&rendered);
        return out;
    };
    let valid_prefix = at_idx == 0
        || draft[..at_idx]
            .chars()
            .next_back()
            .is_some_and(is_mention_boundary);
    // The trailing token must still be an in-progress mention: either unquoted
    // with no whitespace, or a quoted form that has not been closed yet.
    let rest = &draft[at_idx + 1..];
    let in_progress = match rest.strip_prefix('"') {
        Some(quoted) => !quoted.contains('"'),
        None => !rest.chars().any(char::is_whitespace),
    };
    if !valid_prefix || !in_progress {
        return draft.to_string();
    }
    let mut out = String::with_capacity(at_idx + rendered.len());
    out.push_str(&draft[..at_idx]);
    out.push_str(&rendered);
    out
}

/// Only long messages receive a disclosure control in the conversation.
pub(crate) fn is_long_prompt(text: &str) -> bool {
    const LIMIT_CHARS: usize = 1200;
    const LIMIT_LINES: usize = 12;
    text.len() > LIMIT_CHARS * 4
        || text.chars().nth(LIMIT_CHARS).is_some()
        || text.lines().nth(LIMIT_LINES).is_some()
}

/// Keep the original indentation and line endings of pasted long prompts.
/// Short chat messages retain the composer's usual whitespace trimming.
pub(crate) fn composer_text(text: &str) -> &str {
    let trimmed = text.trim();
    if !trimmed.is_empty() && is_long_prompt(text) {
        text
    } else {
        trimmed
    }
}

/// Formats a user prompt together with attached relative file paths.
pub fn format_prompt_with_attachments(text: &str, attachments: &[String]) -> String {
    let text = composer_text(text);
    if attachments.is_empty() {
        return text.to_string();
    }
    let mut out = String::new();
    if !text.is_empty() {
        out.push_str(text);
        out.push_str("\n\n");
    }
    out.push_str("[Attached files]\n");
    for path in attachments {
        out.push_str("- ");
        out.push_str(path);
        out.push('\n');
    }
    out.trim_end().to_string()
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

/// One visible row in the collapsible workspace directory tree (`Drawer -> Files`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTreeRow {
    /// Workspace-relative forward-slashed path (`crates/quench-core` or `Cargo.toml`).
    pub path: String,
    /// Display basename for this level (`quench-core` or `Cargo.toml`).
    pub label: String,
    /// Zero-based indentation depth.
    pub depth: usize,
    /// `true` for folder rows, `false` for files.
    pub is_dir: bool,
    /// `true` when `is_dir` and currently collapsed.
    pub collapsed: bool,
}

/// Converts a flat list of workspace-relative file paths into an indented collapsible folder tree.
///
/// Builds a borrowed `&str` directory trie in `O(n · depth)` without re-splitting strings during
/// sorting or allocating intermediate ancestor buffers, and skips descending into collapsed folders.
pub fn build_folder_tree(files: &[String], collapsed: &HashSet<String>) -> Vec<FileTreeRow> {
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct TreeNode<'a> {
        dirs: BTreeMap<&'a str, TreeNode<'a>>,
        files: BTreeMap<&'a str, &'a str>,
    }

    let mut root = TreeNode::default();
    for file in files {
        let mut node = &mut root;
        let mut rest = file.as_str();
        loop {
            match rest.split_once('/') {
                Some((seg, tail)) => {
                    if !seg.is_empty() {
                        node = node.dirs.entry(seg).or_default();
                    }
                    rest = tail;
                }
                None => {
                    if !rest.is_empty() {
                        node.files.entry(rest).or_insert(file.as_str());
                    }
                    break;
                }
            }
        }
    }

    fn emit<'a>(
        node: &TreeNode<'a>,
        prefix: &mut String,
        depth: usize,
        collapsed: &HashSet<String>,
        out: &mut Vec<FileTreeRow>,
    ) {
        let base_len = prefix.len();
        for (name, child) in &node.dirs {
            if base_len > 0 {
                prefix.push('/');
            }
            prefix.push_str(name);
            let is_collapsed = collapsed.contains(prefix.as_str());
            out.push(FileTreeRow {
                path: prefix.clone(),
                label: (*name).to_string(),
                depth,
                is_dir: true,
                collapsed: is_collapsed,
            });
            if !is_collapsed {
                emit(child, prefix, depth + 1, collapsed, out);
            }
            prefix.truncate(base_len);
        }
        for (name, full_path) in &node.files {
            out.push(FileTreeRow {
                path: (*full_path).to_string(),
                label: (*name).to_string(),
                depth,
                is_dir: false,
                collapsed: false,
            });
        }
    }

    let mut out = Vec::with_capacity(files.len());
    let mut prefix = String::new();
    emit(&root, &mut prefix, 0, collapsed, &mut out);
    out
}

/// Groups unique edited/written files by 1-based user turn number for Per-Turn Git Review filtering.
pub fn turn_modified_files_by_turn(
    items: &(impl TimelineRows + ?Sized),
) -> Vec<(usize, Vec<String>)> {
    let mut turns: Vec<(usize, Vec<String>)> = Vec::new();
    let mut current_turn = 0usize;
    for item in items.rows() {
        match item {
            TimelineItem::UserMessage { .. } => {
                current_turn += 1;
            }
            TimelineItem::ToolCallCard {
                tool_name,
                file_path: Some(path),
                status: ToolCardStatus::Succeeded,
                ..
            } if matches!(tool_name.as_str(), "edit_file" | "write_file") && current_turn > 0 => {
                let norm = path.replace('\\', "/");
                if let Some(entry) = turns.last_mut().filter(|(t, _)| *t == current_turn) {
                    if !entry.1.contains(&norm) {
                        entry.1.push(norm);
                    }
                } else {
                    turns.push((current_turn, vec![norm]));
                }
            }
            _ => {}
        }
    }
    turns
}

/// Decodes a `data:image/<ext>;base64,<payload>` URL into `(mime_type, raw_bytes)` for real GPUI rendering.
pub fn decode_data_url_image(data_url: &str) -> Option<(String, Vec<u8>)> {
    use base64::Engine as _;
    let rest = data_url.strip_prefix("data:")?;
    let (header, b64) = rest.split_once(";base64,")?;
    if !header.starts_with("image/") {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .ok()?;
    Some((header.to_string(), bytes))
}

/// Collects unique files touched via `read_file`, `edit_file`, or `write_file`, newest touch first.
///
/// Write/Edit takes priority over Read when the same path appears multiple times.
pub fn session_touched_files(items: &(impl TimelineRows + ?Sized)) -> Vec<TouchedFile> {
    let mut out: Vec<TouchedFile> = Vec::new();
    for item in items.rows().rev() {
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

/// Load state of the read-only work-panel file preview.
#[derive(Debug, Clone, PartialEq)]
pub enum PreviewState {
    /// Requested from the bridge; nothing to render yet.
    Loading,
    /// Loaded body, rendered by file kind.
    Ready(quench_core::WorkspacePreview),
    /// The file could not be read; the message is shown instead.
    Failed(String),
}

/// Every session the workbench knows about plus the one shown in the main column.
///
/// The shell owns exactly one of these. It is GPUI-free, so the multi-session rules (background
/// streams, sidebar badges, delete confirmation, editor path resolution) are unit tested headless.
/// Net workspace file action performed when rolling back from a user turn onward.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewindFileAction {
    /// Restore an existing file to its pre-turn contents.
    Restore,
    /// Remove a file that did not exist prior to the rewound turn.
    Delete,
    /// Binary or oversized file whose body was not captured verbatim.
    Skip,
}

/// One workspace file shown in the Rewind & Edit confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindFilePreview {
    /// Workspace-relative path.
    pub path: String,
    /// Net rollback action across all rewound turns.
    pub action: RewindFileAction,
    /// Cumulative insertions across the rewound turns.
    pub insertions: usize,
    /// Cumulative deletions across the rewound turns.
    pub deletions: usize,
}

/// Pending in-place rewind / edit confirmation for a user turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRewind {
    /// Active session owning the rewound turn.
    pub session_id: SessionId,
    /// Zero-based user message index to rewind before.
    pub turn: usize,
    /// Number of user turns removed from conversation history (`turn` and all later turns).
    pub turns_removed: usize,
    /// Compact preview of the selected user message.
    pub prompt_preview: String,
    /// Distinct turn IDs from `turn` onward used to preview file snapshots.
    pub affected_turn_ids: Vec<TurnId>,
    /// Whether to also roll back recorded file changes from `turn` onward.
    pub rollback_files: bool,
    /// True once the user manually toggles `rollback_files`.
    pub user_toggled_files: bool,
    /// When `true`, confirming rewinds in-place and immediately regenerates this turn.
    pub regenerate: bool,
    /// When `true`, `turn` counts both `UserMessage` and `Supplement` entries equally.
    pub user_entry: bool,
}

/// Active right-click context menu anchored to a workspace artifact hyperlink in the timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct FileLinkContextMenu {
    /// Workspace-relative file path.
    pub rel_path: String,
    /// Optional 1-based line number carried by the link.
    pub line: Option<u32>,
    /// Window-local anchor coordinates `(x, y)` in logical pixels.
    pub position: (f32, f32),
}

/// Active right-click context menu anchored to an HTTP(S) web hyperlink in the timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct WebLinkContextMenu {
    /// Validated `http://` or `https://` URL.
    pub url: String,
    /// Window-local anchor coordinates `(x, y)` in logical pixels.
    pub position: (f32, f32),
}

/// Maximum number of concurrent tabs kept open in the embedded browser.
pub const MAX_BROWSER_TABS: usize = 16;

/// One live page tab inside the right-side embedded WRY browser.
#[derive(Debug, Clone, PartialEq)]
pub struct BrowserTabState {
    /// Monotonic tab identifier shared with [`crate::browser_host::BrowserHost`].
    pub id: u64,
    /// Last reported live URL for this tab (`None` for a fresh blank tab).
    pub url: Option<String>,
    /// A saved URL awaits native commit. Ignore the host's initial blank page.
    pub restore_pending: bool,
    /// A previously visible address was intentionally omitted from durable metadata.
    pub restore_blocked: bool,
    /// Latest document `<title>` reported by the page.
    pub title: Option<String>,
    /// Latest diagnostic for this tab only. Ephemeral; never written into the conversation.
    pub error: Option<String>,
    /// A locally rejected address never reached the native host. Disable retry
    /// until the user submits a corrected address; a native reload would load
    /// a different, previously committed document.
    pub address_rejected: bool,
    /// Whether this tab's main frame is currently loading.
    pub loading: bool,
    /// Whether this tab has a native back entry.
    pub can_go_back: bool,
    /// Whether this tab has a native forward entry.
    pub can_go_forward: bool,
    /// Per-tab zoom factor (`0.5..=2.0`, default `1.0`).
    pub zoom: f64,
}

impl BrowserTabState {
    /// Creates a fresh blank browser tab.
    pub fn blank(id: u64) -> Self {
        Self {
            id,
            url: None,
            restore_pending: false,
            restore_blocked: false,
            title: None,
            error: None,
            address_rejected: false,
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            zoom: 1.0,
        }
    }

    /// Returns `true` when this tab has never loaded a page yet.
    pub fn is_blank(&self) -> bool {
        self.url
            .as_deref()
            .is_none_or(|u| u.is_empty() || u == "about:blank")
            && self.title.as_deref().is_none_or(str::is_empty)
    }

    /// Short display title for the browser tab strip.
    pub fn display_label(&self, locale: crate::i18n::Locale) -> String {
        if let Some(title) = self
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            return title.to_owned();
        }
        if let Some(url) = self
            .url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty() && *u != "about:blank")
        {
            if let Some(path) = url
                .strip_prefix("file:///")
                .or_else(|| url.strip_prefix("file://localhost/"))
            {
                let without_query = path.split(['?', '#']).next().unwrap_or(path);
                let leaf = without_query
                    .rsplit(['/', '\\'])
                    .find(|seg| !seg.is_empty())
                    .unwrap_or(without_query);
                let decoded = decode_percent_utf8(leaf);
                if !decoded.is_empty() {
                    return decoded;
                }
            }
            if let Some((_, rest)) = url.split_once("://") {
                let host = rest.split(['/', '?', '#']).next().unwrap_or(rest).trim();
                if !host.is_empty() {
                    return host.to_owned();
                }
            }
            return url.to_owned();
        }
        match locale {
            crate::i18n::Locale::ZhCn => "新标签页".to_owned(),
            crate::i18n::Locale::ZhTw => "新分頁".to_owned(),
            _ => "New Tab".to_owned(),
        }
    }
}

/// Decodes `%XX` UTF-8 sequences in a `file:///` filename for human-readable tab labels.
fn decode_percent_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_owned())
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Outcome of closing one browser tab in [`WorkbenchState::close_browser_tab`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserTabCloseOutcome {
    /// Closed `closed_id`; `next_active_id` is now active (may be unchanged if an inactive tab closed).
    Closed {
        closed_id: u64,
        next_active_id: u64,
        switched: bool,
    },
    /// Closed the last remaining tab and replaced it with a fresh blank `new_tab_id`.
    ReplacedWithBlank { closed_id: u64, new_tab_id: u64 },
}

/// One startup receipt may navigate; explicit navigation always takes priority.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum StartupNavigation {
    Keep,
    Welcome,
    Open(SessionId),
}

#[derive(Debug)]
struct PendingContinuation {
    ticket: u64,
    card: ItemId,
    turn_id: TurnId,
    prompt: String,
    recorded: bool,
}

/// Cheap change marker for projections derived from the session/project index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct IndexStamp {
    revision: u64,
    sessions: (usize, usize),
    projects: (usize, usize),
}

#[derive(Debug)]
pub struct WorkbenchState {
    /// Persisted metadata, newest first.
    pub sessions: Vec<SessionMeta>,
    /// Bumped whenever session or project identity, title or order changes, so frame-time
    /// projections can validate in O(1) instead of walking the whole history.
    pub(crate) index_revision: u64,
    /// Workspaces a background check found missing. Render only reads this set.
    pub(crate) missing_workspaces: std::collections::HashSet<PathBuf>,
    pending_completion_receipts: Vec<(SessionId, quench_core::CompletionReceipt)>,
    /// Session whose timeline is displayed.
    pub active_session_id: Option<SessionId>,
    /// Hydrated view model per session.
    pub states: HashMap<SessionId, AppState>,
    // Oldest first. Live agent states are not disposable browse snapshots.
    browsed_transcripts: Vec<(SessionId, usize)>,
    parked_disclosures: HashMap<SessionId, DisclosureSnapshot>,
    /// Repository the shell started from.
    pub primary_workspace: PathBuf,
    /// Model new sessions start with.
    pub default_model: String,
    /// Whether the left sidebar is collapsed.
    pub sidebar_collapsed: bool,
    /// Bumped every time the sidebar is shown or hidden.
    ///
    /// The reference plays a one-shot `sidebar-in` / `sidebar-out` transition on the
    /// *transition*, not on every render. GPUI keys an animation by its element id, so
    /// embedding this counter in the id makes each toggle start one fresh playback
    /// instead of restarting the fade on every repaint.
    pub sidebar_epoch: u64,
    pub worktree_available: bool,
    /// Persisted user settings; the settings panel edits a copy and saves via the bridge.
    pub settings: AppSettings,
    /// Whether the settings panel is on screen.
    pub settings_open: bool,
    pub scheduled_page_open: bool,
    /// Whether the settings panel shows the first-run onboarding flow.
    pub settings_onboarding: bool,
    /// Profile the settings panel is editing.
    pub editing_profile_id: Option<String>,
    /// Connection probe result for the profile being edited.
    pub connection_test: ConnectionTestState,
    /// Context window applied to sessions created from now on.
    pub active_context_window_tokens: u32,
    /// Whether the right Worktree & Files drawer is open.
    pub drawer_open: bool,
    /// Temporary preview presentation; never replaces the saved split/rail width.
    drawer_maximized: bool,
    /// Active tab inside the right drawer.
    pub drawer_tab: WorkDrawerTab,
    /// Workspace-relative path of the file shown in the drawer preview, when open.
    pub preview_path: Option<String>,
    /// Load state of [`Self::preview_path`].
    pub preview: Option<PreviewState>,
    preview_scope: Option<PreviewScope>,
    /// Open file paths for the active preview scope. No file contents are cached per tab.
    pub preview_tabs: Vec<String>,
    /// An attempt to open another distinct tab reached the bounded tab count.
    pub preview_capacity_reached: bool,
    /// Native handle of the running browser host window, `0` before it starts.
    pub browser_host_hwnd: isize,
    /// Open tabs in the embedded browser (always contains at least one tab).
    pub browser_tabs: Vec<BrowserTabState>,
    /// Only exact session IDs may reclaim tab state; never use project paths or titles.
    pub(crate) browser_epoch: u64,
    parked_browser_tabs: HashMap<SessionId, (Vec<BrowserTabState>, u64)>,
    pub(crate) browser_archive: crate::browser_workspace::Archive,
    /// Currently selected tab ID in [`Self::browser_tabs`].
    pub active_browser_tab_id: u64,
    next_browser_tab_id: u64,
    /// Last address reported by the active browser tab, independent of the edit draft.
    pub browser_current: Option<String>,
    /// Whether the native browser has a back entry.
    pub browser_can_go_back: bool,
    /// Whether the native browser has a forward entry.
    pub browser_can_go_forward: bool,
    /// Whether the embedded browser is currently loading a page.
    pub browser_loading: bool,
    /// Latest document title reported by the embedded browser.
    pub browser_title: Option<String>,
    /// Current zoom factor applied to the embedded browser (`0.5..=2.0`).
    pub browser_zoom: f64,
    /// Why the browser panel failed to start or load, if it did.
    pub browser_error: Option<String>,
    /// Worktrees recorded under the workspace that no session owns any more.
    pub orphan_worktrees: Vec<WorktreeRecord>,
    /// Workspace the current orphan list was computed for.
    pub orphan_workspace: Option<PathBuf>,
    /// Cleanup waiting for a forced confirmation because that checkout is dirty.
    pub orphan_cleanup_prompt: Option<OrphanCleanupPrompt>,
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
    parked_worktree_feedback: HashMap<SessionId, (Option<WorktreeMergeFeedback>, Option<String>)>,
    /// Reason the last worktree diff query failed, shown in the drawer instead of `DiffPending`.
    pub worktree_diff_error: Option<String>,
    /// Session whose title is being edited inline.
    pub renaming_session: Option<SessionId>,
    /// Session row currently under the pointer (reveals subtle rename/delete actions).
    pub hovered_session: Option<SessionId>,
    /// Pinned session ids shown at the top of the sidebar.
    pub pinned_sessions: Vec<SessionId>,
    /// Delete waiting for a forced confirmation.
    pub dirty_delete_prompt: Option<DirtyDeletePrompt>,
    /// Active UI style (`Classic` Pi interface vs `TemperedSteel` prototype v5 interface).
    pub ui_style: UiStyle,
    /// Current UI palette mode (`TemperedSteelDark` by default on fresh installs).
    pub theme_mode: UiThemeMode,
    /// Language preference persisted in `settings.json` (`Auto` by default).
    pub language_setting: LanguageSetting,
    /// Active resolved UI locale derived from `language_setting`.
    pub locale: Locale,
    /// Reading text scale applied to timeline prose & mono blocks.
    pub font_scale: FontScale,
    /// Active agent execution mode (`Agent`, `Plan`, or `Goal`).
    pub agent_mode: AgentMode,
    /// Active approval permission policy (`Ask`, `AcceptEdits`, or `Auto`).
    pub permission_mode: PermissionMode,
    pending_execution_saves: HashMap<SessionId, u64>,
    pending_continuations: HashMap<SessionId, PendingContinuation>,
    continuation_serial: u64,
    /// A failed or unconfirmed in-flight change must never drain queued work under the old mode.
    queued_permission_holds: HashMap<SessionId, u64>,
    /// Whether the composer's agent mode picker popover is open.
    pub mode_menu_open: bool,
    /// Whether the composer's permission policy picker popover is open.
    pub permission_menu_open: bool,
    /// Active tab inside the Settings modal.
    pub settings_tab: SettingsTab,
    /// Live query in the Settings Studio sidebar search field.
    pub settings_search: String,
    /// Whether the service setup dialog is open.
    pub provider_editor_open: bool,
    /// Whether the inline composer profile quick-switcher popover is open.
    pub model_menu_open: bool,
    /// Whether the `Ctrl+K` Search & Command Palette modal is open.
    pub search_open: bool,
    /// Current query inside the Search & Command Palette modal.
    pub search_query: String,
    /// Workspace files matching [`Self::search_query`], freshened by
    /// [`Self::refresh_file_hits`] on every keystroke.
    pub file_hits: Vec<String>,
    /// Monotonic id for rejecting late background searches.
    pub search_revision: u64,
    /// Selected result, retained by identity when files arrive.
    pub(crate) selection: Option<PaletteTarget>,
    /// Whether the `F1` keyboard-shortcut cheat sheet is open.
    pub shortcuts_open: bool,
    /// Whether the top-right Context Usage Inspector popover is open.
    pub context_inspector_open: bool,
    /// Code block key currently showing a transient `Copied` badge.
    pub copied_code_key: Option<String>,
    /// Per-session file attachments staged inside the composer pill strip.
    pub attached_files: HashMap<SessionId, Vec<String>>,
    /// Per-session unsent composer draft text preserved across session switching.
    pub draft_texts: HashMap<SessionId, String>,
    /// Per-session FIFO queue of follow-up prompts waiting for `Idle`.
    pub queued_prompts: HashMap<SessionId, Vec<QueuedPrompt>>,
    /// Monotonic id generator for queued prompts.
    pub next_queue_id: u64,
    // Backups are outside the FIFO: a direct supplement is never a subsequent turn.
    pending_supplement_drafts: HashMap<(SessionId, TurnId, u64), QueuedPrompt>,
    /// Requested disposition for an in-flight `WithdrawSupplement` command.
    pending_withdraw_intents: HashMap<(SessionId, TurnId, u64), WithdrawIntent>,
    /// Sent prompt history for Up/Down recall in the composer.
    pub input_history: Vec<String>,
    /// Current recall offset inside `input_history`, if browsing history.
    pub history_cursor: Option<usize>,
    /// Active `@query` token being autocompleted in the composer, if any.
    pub mention_query: Option<String>,
    /// Workspace relative file paths matching `mention_query`.
    pub mention_candidates: Vec<MentionCandidate>,
    /// Highlighted row inside the `@` mention popover.
    pub mention_selected: usize,
    /// Highlighted row inside the `/` slash command popover.
    pub slash_selected: usize,
    /// Sessions whose autocomplete was dismissed with `Esc`, until their draft is edited.
    dismissed_completions: HashSet<SessionId>,
    pub sidebar_filter: String,
    pub(crate) sidebar_recent_pages: std::collections::BTreeMap<PathBuf, usize>,
    /// Dynamic left sidebar width in logical pixels (drag-resizable).
    pub(crate) sidebar_menu_place: Option<String>,
    pub(crate) sidebar_project_menu: Option<PathBuf>,
    pub sidebar_width: f32,
    /// Dynamic right work drawer width in logical pixels (drag-resizable).
    pub drawer_width: f32,
    /// Proportional right drawer width relative to window width (`0.15..=0.85`), remembered per
    /// session and globally so resizing the window preserves the split ratio.
    pub drawer_width_ratio: Option<f32>,
    /// Session row currently showing its overflow (`⋯` / right-click) action popover.
    pub session_menu: Option<SessionId>,
    /// Multi-step activity groups manually expanded by the user.
    pub expanded_activity_groups: HashSet<ItemId>,
    /// Multi-step activity groups manually collapsed by the user.
    pub collapsed_activity_groups: HashSet<ItemId>,
    /// Highlighted row index inside the Mode / Permission / Model / Search popovers.
    pub mode_selected: usize,
    pub permission_selected: usize,
    pub model_selected: usize,
    pub search_selected: usize,
    /// Active reasoning effort level (`Off` / `Low` / `Medium` / `High`).
    pub thinking_level: ThinkingLevel,
    /// Cached projection for this session's composer; provider Settings always edits the real defaults.
    composer_model_settings: Option<AppSettings>,
    /// Whether assistant thinking blocks are shown in the timeline.
    pub show_thinking: bool,
    /// Whether a `FetchProviderModels` call is currently in flight.
    pub fetching_models: bool,
    /// Last error returned by `FetchProviderModels`, if any.
    pub fetched_models_error: Option<String>,
    /// Uncommitted Git status for the active workspace (works in normal repos & worktrees).
    pub workspace_git_status: Option<WorktreeDiffSummary>,
    /// File currently selected for inline diff preview in the Review tab.
    pub review_selected_file: Option<String>,
    /// Inline unified diff text of `review_selected_file`.
    pub review_file_diff: Option<String>,
    /// Error loading diff for `review_selected_file`.
    pub review_file_error: Option<String>,
    /// Message-owned per-turn snapshots for the active session (works in non-Git workspaces too).
    pub turn_snapshots: Vec<TurnSnapshot>,
    /// Active in-place Rewind & Edit confirmation dialog state, if open.
    pub pending_rewind: Option<PendingRewind>,
    /// When `true`, the Review tab shows per-turn snapshots & rollback instead of Git working tree.
    pub review_show_snapshots: bool,
    /// Selected `(turn_id, rel_path)` inside the Turn Snapshots review pane.
    pub selected_snapshot_file: Option<(TurnId, String)>,
    /// Optional 1-based line highlighted in the Files preview pane when jumping to a file line.
    pub preview_highlight_line: Option<usize>,
    /// When `true`, Markdown files in the Files preview pane render via `TextView::markdown`;
    /// when `false`, they show line-numbered raw source text.
    pub preview_markdown_rendered: bool,
    /// Invalidates work when the originating drawer is no longer active.
    pub(crate) file_revision: u64,
    pub(crate) preview_revision: u64,
    /// Latest file-manager create/rename/delete/reveal feedback `(ok, message)`.
    pub file_manager_status: Option<(bool, String)>,
    /// Latest structured ACP compression snapshot per session for the Compression drawer tab.
    pub acp_overviews: HashMap<SessionId, quench_core::acp::AcpOverview>,
    /// Sessions currently awaiting a `LoadAcpStatus` response.
    pub acp_loading: HashSet<SessionId>,
    /// Sessions whose next `AcpStatusLoaded` should also post a `/acp` notice in the timeline.
    pub acp_notice_pending: HashSet<SessionId>,
    /// Block IDs currently expanded inside the Compression drawer tab.
    pub expanded_acp_blocks: HashSet<String>,
    /// Whether live microphone voice recording is currently active.
    pub voice_recording: bool,
    pub voice_transcribing: bool,
    /// Whether a managed local Whisper deployment was detected on the background thread.
    pub voice_managed_present: bool,
    pub voice_deploy_busy: bool,
    pub voice_deploy_bytes: u64,
    pub voice_deploy_error: Option<String>,
    pub voice_remove_confirm: bool,
    pub voice_test_busy: bool,
    pub voice_test_result: Option<Result<(), String>>,
    /// Latest live-voice error message, if any.
    pub voice_error: Option<String>,
    /// User-customized ordering of right-hand Work Panel tabs.
    pub drawer_tab_order: Vec<DockTab>,
    /// Per-session remembered right-hand Work Panel tab so switching sessions restores context.
    pub session_drawer_tabs: HashMap<SessionId, WorkDrawerTab>,
    session_open_tools: HashMap<SessionId, Vec<DockTab>>,
    session_preview_tabs: HashMap<SessionId, (Vec<String>, Option<String>)>,
    /// Whether the quick radial action menu overlay is open.
    pub radial_menu_open: bool,
    /// Sorted workspace relative file paths for the Files tab directory tree.
    pub workspace_tree_files: Vec<String>,
    /// Shared read-only snapshot synced with `workspace_tree_files` so per-frame
    /// timeline renders never clone thousands of path strings.
    workspace_tree_files_shared: std::sync::Arc<[String]>,
    /// Active right-click context menu for an artifact hyperlink in the timeline.
    pub file_link_menu: Option<FileLinkContextMenu>,
    /// Active right-click context menu for an HTTP(S) web link in the timeline.
    pub web_link_menu: Option<WebLinkContextMenu>,
    /// Total connected MCP tools across healthy servers.
    pub mcp_connected_tools: usize,
    /// MCP server connection failures as `(server_name, error)`.
    pub mcp_failures: Vec<(String, String)>,
    /// Volatile OAuth status for the saved HTTP MCP rows.
    pub mcp_oauth_status: std::collections::HashMap<String, crate::bridge::McpOAuthStatus>,
    /// On-demand probe results for MCP rows (None means a probe is running).
    pub mcp_test_status: HashMap<String, Option<Result<usize, String>>>,
    /// Whether the raw JSON editor disclosure in Settings -> MCP is expanded.
    pub mcp_raw_json_open: bool,
    /// Discovered user & workspace skills for Settings -> Skills.
    pub discovered_skills: Vec<SkillSummary>,
    /// Generation used to reject stale rendered skill actions.
    pub skill_catalog_revision: u64,
    /// At most one preference transaction is pending; UI never toggles optimistically.
    pub skill_preferences_pending: bool,
    /// Management scope currently displayed by the Skills pane.
    pub skill_scope: quench_core::SkillScope,
    /// Feedback `(ok, message)` after creating/saving a skill.
    pub skill_save_feedback: Option<(bool, String)>,
    /// Data URL of an image currently zoomed in the full-screen lightbox, if any.
    pub lightbox_image: Option<String>,
    /// Managed background shell tasks displayed in the bottom TaskDock & Terminal panel.
    pub background_tasks: Vec<BackgroundTaskInfo>,
    /// Currently expanded background task id showing its live log box.
    pub expanded_bg_task: Option<String>,
    /// Last error from starting/stopping a background task.
    pub bg_task_error: Option<String>,
    /// Probed host OS, installed shells (with versions), and CLI tools.
    pub host_env: Option<HostEnvironment>,
    /// Open built-in interactive terminal tabs.
    pub terminal_sessions: Vec<TerminalSessionInfo>,
    /// Currently selected built-in terminal tab id (`term-1`, ...).
    pub active_terminal_id: Option<String>,
    /// Selected shell id for newly opened terminal tabs or background commands.
    pub selected_terminal_shell: Option<String>,
    /// Active sub-view inside the built-in Terminal panel (Console / Background / Environment).
    pub terminal_sub_tab: TerminalSubTab,
    /// Whether the compact inline shell-picker bar is expanded in the Console tab.
    pub terminal_shell_picker_open: bool,
    /// Last error from a built-in terminal operation.
    pub terminal_error: Option<String>,
    /// Local command history for the built-in terminal input box.
    pub terminal_history: Vec<String>,
    /// Active cursor inside [`Self::terminal_history`] when stepping with Up/Down.
    pub terminal_history_cursor: Option<usize>,
    /// Full-text transcript search hits for the active `Ctrl+K` query.
    pub transcript_hits: Vec<SessionSearchHit>,
    /// Persisted session store disk usage summary for Settings -> Tools/Storage.
    pub storage_stats: Option<StorageStats>,
    /// Feedback message after importing external MCP configs or clearing archived sessions.
    pub external_import_feedback: Option<String>,
    /// Read-only import candidates awaiting confirmation in Settings → MCP.
    pub mcp_import_preview: Option<quench_core::ExternalConfigImport>,
    /// Feedback after clearing archived sessions.
    pub storage_cleanup_feedback: Option<String>,
    /// Optional 1-based turn index filtering the Git Review changed-files list.
    pub review_turn_filter: Option<usize>,
    /// Collapsed directory paths inside the right-drawer collapsible workspace tree.
    pub collapsed_tree_dirs: HashSet<String>,
    /// Inspected worker/subagent session metadata and timeline rows in Drawer -> Subagents.
    pub inspected_worker: Option<(SessionMeta, TimelineItems)>,
    pub(crate) pending_legacy_worker: Option<SessionId>,
    /// Loaded workspace instruction files as `(relative_path, bytes)` for Settings -> Projects.
    pub project_instructions_list: Vec<(String, usize)>,
    /// Current `.quench/MEMORY.md` text loaded from disk.
    pub project_memory_loaded: String,
    /// Feedback after saving `.quench/MEMORY.md`.
    pub project_memory_feedback: Option<(bool, String)>,
    /// Discovered custom modes for Settings -> Modes.
    pub discovered_modes: Vec<ModeDefinition>,
    /// Active custom mode override, if selected.
    pub active_custom_mode_id: Option<String>,
    pub active_custom_mode_matches: bool,
    /// Toggle for the Modes creator form's read-only flag.
    pub new_mode_read_only: bool,
    /// Feedback after saving/deleting a workspace custom mode.
    pub mode_save_feedback: Option<(bool, String)>,
    /// Feedback after encrypted settings Sync Push / Sync Pull.
    pub sync_feedback: Option<(bool, String)>,
    /// Persisted recurring scheduled tasks.
    pub scheduled_tasks: Vec<ScheduledTask>,
    /// Recent scheduled execution history.
    pub scheduled_runs: Vec<quench_core::ScheduledRunRecord>,
    /// Live scheduler sessions owned by this bridge, independent of shared history.
    owned_scheduled_sessions: HashSet<String>,
    /// Live LAN WebUI status, when running.
    pub webui_status: Option<WebUiStatus>,
    /// Error from starting LAN WebUI, if any.
    pub webui_error: Option<String>,
    /// Latest SSH probe outcome per remote host id.
    pub remote_probes: HashMap<String, RemoteProbeResult>,
    /// Latest GitHub release metadata from [`BridgeCommand::CheckForUpdates`].
    pub latest_release: Option<ReleaseInfo>,
    /// Error from checking for updates, if any.
    pub update_check_error: Option<String>,
    /// Whether an update check is currently in flight.
    pub checking_updates: bool,
    /// Whether the current explicitly requested installer download is active.
    pub downloading_update: bool,
    /// A previous handoff of this exact, reverified package was not confirmed installed.
    pub(crate) update_install_failed: bool,
    /// Capability of this *installation*, not just the host OS.
    pub(crate) update_silent_supported: bool,
    /// Invalidates cache-inspection receipts after a new request or explicit transfer.
    update_cache_generation: u64,
    /// Verified installer, including one revalidated after restart. Not consent to execute.
    pub(crate) staged_update: Option<(quench_core::ReleaseAsset, quench_core::DownloadedUpdate)>,
    /// Received and total bytes in the current download, including resumed bytes.
    pub update_download_bytes: Option<(u64, u64)>,
    /// Smoothed transfer speed (bytes/sec) for the active download.
    pub update_download_speed: Option<u64>,
    /// Last `(timestamp, received_bytes)` sample used to compute download speed.
    update_download_sample: Option<(Instant, u64)>,
    /// Monotonic deadline for the next background check, based on the last result.
    next_update_check: Option<Instant>,
    /// Persisted workspace projects from `ProjectStore`.
    pub projects: Vec<ProjectRecord>,
    /// Latest feedback from project save/delete/clone.
    pub project_feedback: Option<(bool, String)>,
    /// Auto-discovered external agent sessions (Claude Code / Codex / OpenCode / PI).
    pub discovered_external_sessions: Vec<DiscoveredExternalSession>,
    /// Whether an external session scan has completed at least once.
    pub external_scan_done: bool,
    /// Latest feedback from exporting a session to Markdown.
    pub export_feedback: Option<(bool, String)>,
    /// Latest feedback from S3/R2 cloud sync push or pull.
    pub s3_feedback: Option<(bool, String)>,
    /// Latest feedback from data directory relocation.
    pub relocate_feedback: Option<(bool, String)>,
    /// Latest feedback from downloading/verifying/launching an update.
    pub update_download_feedback: Option<(bool, String)>,
}

impl WorkbenchState {
    /// Creates an empty workbench bound to `primary_workspace`.
    pub fn new(primary_workspace: impl Into<PathBuf>, default_model: impl Into<String>) -> Self {
        let language_setting = LanguageSetting::Auto;
        let locale = language_setting.resolve();
        Self {
            sessions: Vec::new(),
            active_session_id: None,
            states: HashMap::new(),
            index_revision: 0,
            missing_workspaces: Default::default(),
            pending_completion_receipts: Vec::new(),
            browsed_transcripts: Vec::new(),
            parked_disclosures: HashMap::new(),
            primary_workspace: primary_workspace.into(),
            default_model: default_model.into(),
            sidebar_collapsed: false,
            sidebar_epoch: 0,
            worktree_available: false,
            browser_current: None,
            browser_error: None,
            browser_host_hwnd: 0,
            browser_tabs: vec![BrowserTabState::blank(1)],
            browser_epoch: 0,
            parked_browser_tabs: Default::default(),
            browser_archive: Default::default(),
            active_browser_tab_id: 1,
            next_browser_tab_id: 2,
            browser_can_go_back: false,
            browser_can_go_forward: false,
            browser_loading: false,
            browser_title: None,
            browser_zoom: 1.0,
            settings: AppSettings::default(),
            settings_open: false,
            scheduled_page_open: false,
            settings_onboarding: false,
            editing_profile_id: None,
            connection_test: ConnectionTestState::Idle,
            active_context_window_tokens: DEFAULT_CONTEXT_WINDOW_TOKENS,
            drawer_open: false,
            drawer_maximized: false,
            drawer_tab: WorkDrawerTab::default(),
            preview_path: None,
            preview: None,
            preview_scope: None,
            preview_tabs: Vec::new(),
            preview_capacity_reached: false,
            orphan_worktrees: Vec::new(),
            orphan_cleanup_prompt: None,
            orphan_workspace: None,
            worktree_panel_open: false,
            worktree_merge_strategy: MergeStrategy::Squash,
            worktree_auto_commit: false,
            worktree_cleanup_after_merge: true,
            worktree_merge_confirm_pending: false,
            worktree_merge_feedback: None,
            parked_worktree_feedback: Default::default(),
            worktree_diff_error: None,
            renaming_session: None,
            hovered_session: None,
            pinned_sessions: Vec::new(),
            dirty_delete_prompt: None,
            ui_style: UiStyle::default(),
            theme_mode: UiThemeMode::default(),
            language_setting,
            locale,
            font_scale: FontScale::default(),
            agent_mode: AgentMode::default(),
            permission_mode: PermissionMode::default(),
            pending_execution_saves: HashMap::new(),
            pending_continuations: HashMap::new(),
            continuation_serial: 0,
            queued_permission_holds: HashMap::new(),
            mode_menu_open: false,
            settings_search: String::new(),
            provider_editor_open: false,
            permission_menu_open: false,
            settings_tab: SettingsTab::default(),
            model_menu_open: false,
            search_open: false,
            search_query: String::new(),
            file_hits: Vec::new(),
            search_revision: 0,
            selection: None,
            shortcuts_open: false,
            context_inspector_open: false,
            copied_code_key: None,
            attached_files: HashMap::new(),
            draft_texts: HashMap::new(),
            queued_prompts: HashMap::new(),
            next_queue_id: 1,
            pending_supplement_drafts: HashMap::new(),
            pending_withdraw_intents: HashMap::new(),
            input_history: Vec::new(),
            history_cursor: None,
            mention_query: None,
            mention_candidates: Vec::new(),
            mention_selected: 0,
            slash_selected: 0,
            dismissed_completions: HashSet::new(),
            sidebar_filter: String::new(),
            sidebar_recent_pages: Default::default(),
            sidebar_menu_place: None,
            sidebar_project_menu: None,
            sidebar_width: crate::theme::SIDEBAR_WIDTH,
            drawer_width: crate::theme::DRAWER_WIDTH,
            drawer_width_ratio: None,
            session_menu: None,
            expanded_activity_groups: HashSet::new(),
            collapsed_activity_groups: HashSet::new(),
            mode_selected: 0,
            permission_selected: 0,
            model_selected: 0,
            search_selected: 0,
            thinking_level: ThinkingLevel::default(),
            composer_model_settings: None,
            show_thinking: true,
            fetching_models: false,
            fetched_models_error: None,
            workspace_git_status: None,
            review_selected_file: None,
            review_file_diff: None,
            review_file_error: None,
            turn_snapshots: Vec::new(),
            pending_rewind: None,
            review_show_snapshots: false,
            selected_snapshot_file: None,
            preview_highlight_line: None,
            preview_markdown_rendered: true,
            file_revision: 0,
            preview_revision: 0,
            file_manager_status: None,
            acp_overviews: HashMap::new(),
            acp_loading: HashSet::new(),
            acp_notice_pending: HashSet::new(),
            expanded_acp_blocks: HashSet::new(),
            voice_recording: false,
            voice_transcribing: false,
            voice_managed_present: false,
            voice_deploy_busy: false,
            voice_deploy_bytes: 0,
            voice_deploy_error: None,
            voice_remove_confirm: false,
            voice_test_busy: false,
            voice_test_result: None,
            voice_error: None,
            drawer_tab_order: Vec::new(),
            session_drawer_tabs: HashMap::new(),
            session_open_tools: HashMap::new(),
            session_preview_tabs: HashMap::new(),
            radial_menu_open: false,
            workspace_tree_files: Vec::new(),
            workspace_tree_files_shared: std::sync::Arc::from([]),
            file_link_menu: None,
            web_link_menu: None,
            mcp_connected_tools: 0,
            mcp_failures: Vec::new(),
            mcp_oauth_status: std::collections::HashMap::new(),
            mcp_test_status: HashMap::new(),
            mcp_raw_json_open: false,
            discovered_skills: Vec::new(),
            skill_catalog_revision: 0,
            skill_preferences_pending: false,
            skill_scope: quench_core::SkillScope::Workspace,
            skill_save_feedback: None,
            lightbox_image: None,
            background_tasks: Vec::new(),
            expanded_bg_task: None,
            bg_task_error: None,
            host_env: None,
            terminal_sessions: Vec::new(),
            active_terminal_id: None,
            selected_terminal_shell: None,
            terminal_sub_tab: TerminalSubTab::default(),
            terminal_shell_picker_open: false,
            terminal_error: None,
            terminal_history: Vec::new(),
            terminal_history_cursor: None,
            transcript_hits: Vec::new(),
            storage_stats: None,
            external_import_feedback: None,
            mcp_import_preview: None,
            storage_cleanup_feedback: None,
            review_turn_filter: None,
            collapsed_tree_dirs: HashSet::new(),
            inspected_worker: None,
            pending_legacy_worker: None,
            project_instructions_list: Vec::new(),
            project_memory_loaded: String::new(),
            project_memory_feedback: None,
            discovered_modes: Vec::new(),
            active_custom_mode_id: None,
            active_custom_mode_matches: false,
            new_mode_read_only: false,
            mode_save_feedback: None,
            sync_feedback: None,
            scheduled_tasks: Vec::new(),
            scheduled_runs: Vec::new(),
            owned_scheduled_sessions: HashSet::new(),
            webui_status: None,
            webui_error: None,
            remote_probes: HashMap::new(),
            latest_release: None,
            update_check_error: None,
            checking_updates: false,
            downloading_update: false,
            staged_update: None,
            update_install_failed: false,
            update_silent_supported: false,
            update_cache_generation: 0,
            update_download_bytes: None,
            update_download_speed: None,
            update_download_sample: None,
            next_update_check: None,
            projects: Vec::new(),
            project_feedback: None,
            discovered_external_sessions: Vec::new(),
            external_scan_done: false,
            export_feedback: None,
            s3_feedback: None,
            relocate_feedback: None,
            update_download_feedback: None,
        }
    }

    /// Time until a background check may start. Only wake briefly while the updater is busy.
    pub(crate) fn next_update_check_in(&self, now: Instant) -> Duration {
        if self.checking_updates || self.downloading_update {
            return Duration::from_secs(60);
        }
        self.next_update_check
            .map_or(Duration::ZERO, |due| due.saturating_duration_since(now))
    }

    /// Both timer and button must acquire the same in-flight slot before dispatching.
    pub(crate) fn begin_update_check(
        &mut self,
        automatic: bool,
        now: Instant,
    ) -> Option<BridgeCommand> {
        if self.checking_updates
            || self.downloading_update
            || (automatic && !self.next_update_check_in(now).is_zero())
        {
            return None;
        }
        self.checking_updates = true;
        self.update_check_error = None;
        Some(BridgeCommand::CheckForUpdates)
    }

    /// Only an explicitly clicked, current, verified platform asset can start an installation.
    pub(crate) fn begin_update_download(
        &mut self,
        asset: quench_core::ReleaseAsset,
    ) -> Option<BridgeCommand> {
        if self.downloading_update || self.checking_updates || !self.is_current_update(&asset) {
            return None;
        }
        self.downloading_update = true;
        self.update_cache_generation = self.update_cache_generation.wrapping_add(1);
        self.update_install_failed = false;
        self.staged_update = None;
        // Keep a disk-verified resume offset visible until the transfer reports its actual position.
        self.update_download_feedback = None;
        Some(BridgeCommand::DownloadAndInstallUpdate { asset })
    }

    pub(crate) fn current_update_asset(&self) -> Option<&quench_core::ReleaseAsset> {
        let release = self
            .latest_release
            .as_ref()
            .filter(|r| r.verified_metadata && r.has_update)?;
        quench_core::pick_platform_asset(&release.assets, std::env::consts::OS)
            .filter(|a| a.has_checksum_source())
    }

    pub(crate) fn inspect_update_cache(&mut self) -> Option<BridgeCommand> {
        if self.downloading_update {
            return None;
        }
        let asset = self.current_update_asset()?.clone();
        self.update_cache_generation = self.update_cache_generation.wrapping_add(1);
        Some(BridgeCommand::InspectUpdateCache {
            asset,
            generation: self.update_cache_generation,
        })
    }

    pub(crate) fn can_install_silently(&self, asset: &quench_core::ReleaseAsset) -> bool {
        self.update_silent_supported
            && self.is_current_update(asset)
            && self.latest_release.as_ref().is_some_and(|release| {
                release.tag_name.trim_start_matches('v') == "0.17.0"
                    || quench_core::is_newer_version("0.17.0", &release.tag_name)
            })
            && asset.name.to_ascii_lowercase().ends_with(".exe")
            && crate::update_handoff::needs_exit(std::path::Path::new(&asset.name), cfg!(windows))
    }

    /// These live inputs are not restored by the installed app's automatic restart.
    pub(crate) fn update_has_unsent_work(&self) -> bool {
        self.draft_texts
            .values()
            .any(|draft| !draft.trim().is_empty())
            || self.update_has_pending_attachments_or_queue()
            || self.update_has_pending_saves()
    }

    pub(crate) fn update_has_pending_attachments_or_queue(&self) -> bool {
        self.queued_prompts.values().any(|queue| !queue.is_empty())
            || self.attached_files.values().any(|files| !files.is_empty())
            || !self.pending_supplement_drafts.is_empty()
    }

    pub(crate) fn update_has_pending_saves(&self) -> bool {
        !self.pending_execution_saves.is_empty() || !self.pending_continuations.is_empty()
    }

    pub(crate) fn is_current_update(&self, asset: &quench_core::ReleaseAsset) -> bool {
        self.current_update_asset() == Some(asset)
    }

    /// Selects a new reasoning effort level and emits [`BridgeCommand::SetThinkingLevel`].
    pub fn set_thinking_level(&mut self, level: ThinkingLevel) -> Option<BridgeCommand> {
        self.active_session_id
            .clone()
            .map(|session_id| BridgeCommand::SetThinkingLevel { session_id, level })
    }

    /// Send an ask-card response literally, never as a composer shortcut or with its attachments.
    pub(crate) fn submit_ask_answer(
        &mut self,
        session: &SessionId,
        call_id: &str,
        text: &str,
        send: impl FnOnce(BridgeCommand) -> bool,
    ) -> bool {
        if self.active_worker_parent().is_some()
            || text.trim().is_empty()
            || self.execution_save_pending()
            || self.active_session_id.as_ref() != Some(session)
            || self
                .active_state()
                .and_then(AppState::active_ask_form)
                .is_none_or(|f| f.call_id != call_id)
        {
            return false;
        }
        // Do not optimistically dismiss the form if the backend channel is closed.
        if !send(BridgeCommand::SendAgentCommand {
            session_id: session.clone(),
            command: UserCommand::SendMessage {
                content: text.to_owned(),
                images: vec![],
            },
            resume: Some(crate::bridge::DesktopResumeConfig { model: None }),
        }) {
            return false;
        }
        // The synchronous enqueue above cannot mutate this exclusively borrowed workbench.
        // Mirror the accepted turn using the same timeline/title bookkeeping as chat.
        self.submit_user_message(text).is_some()
    }

    /// Toggles whether a discovered skill id is enabled in `settings.disabled_skills`.
    pub fn toggle_skill_enabled(&mut self, skill_id: &str) {
        if let Some(pos) = self
            .settings
            .disabled_skills
            .iter()
            .position(|id| id == skill_id)
        {
            self.settings.disabled_skills.remove(pos);
        } else {
            self.settings.disabled_skills.push(skill_id.to_string());
        }
    }

    /// Returns `true` when `skill_id` is currently enabled.
    pub fn is_skill_enabled(&self, skill_id: &str) -> bool {
        !self
            .settings
            .disabled_skills
            .iter()
            .any(|id| id == skill_id)
    }

    /// Updates the resizable sidebar width clamped within `[SIDEBAR_WIDTH_MIN, 440.0]`.
    pub fn set_sidebar_width(&mut self, width: f32) {
        self.sidebar_width = width.clamp(crate::theme::SIDEBAR_WIDTH_MIN, 440.0);
    }

    /// Updates the resizable right drawer width in pixels (no artificial 640px cap).
    pub fn set_drawer_width(&mut self, width: f32) {
        if self.drawer_is_maximized() {
            return;
        }
        self.drawer_width = width.clamp(300., 2400.);
    }

    /// Updates the resizable right drawer width and remembers its proportional ratio for both the
    /// active session and as the fallback ratio for future sessions.
    pub fn set_drawer_width_for_viewport(&mut self, width: f32, viewport: f32) {
        if self.drawer_is_maximized() {
            return;
        }
        let clamped_px = width.clamp(300., viewport.max(300.));
        self.set_drawer_width(clamped_px);
        if viewport > 1.0 {
            let ratio = (clamped_px / viewport).clamp(0.15, 0.85);
            self.drawer_width_ratio = Some(ratio);
            self.settings.drawer_width_ratio = Some(ratio);
            if let Some(sid) = self.active_session_id.as_ref() {
                self.settings.session_drawer_layouts.insert(
                    sid.as_str().to_string(),
                    quench_core::SessionDrawerLayout {
                        sidebar_collapsed: self.sidebar_collapsed,
                        open: self.drawer_open,
                        width_ratio: ratio,
                    },
                );
            }
        }
    }

    /// Records both sidebars' visibility and the right drawer width ratio so switching
    /// sessions or restarting restores it faithfully.
    pub fn record_active_session_drawer_layout(&mut self, viewport: f32) {
        let Some(sid) = self.active_session_id.as_ref() else {
            return;
        };
        let key = sid.as_str().to_string();
        let ratio = self
            .settings
            .session_drawer_layouts
            .get(&key)
            .map(|layout| layout.width_ratio)
            .or(self.drawer_width_ratio)
            .or(self.settings.drawer_width_ratio)
            .unwrap_or_else(|| {
                if viewport > 1.0 {
                    (self.requested_drawer_width(viewport) / viewport).clamp(0.15, 0.85)
                } else {
                    0.32
                }
            })
            .clamp(0.15, 0.85);
        self.settings.session_drawer_layouts.insert(
            key,
            quench_core::SessionDrawerLayout {
                sidebar_collapsed: self.sidebar_collapsed,
                open: self.drawer_open,
                width_ratio: ratio,
            },
        );
    }

    /// Target geometry before dock animations; both visibility choices belong to the selected session.
    pub(crate) fn target_pane_layout(&self, width: f32) -> crate::motion::Layout {
        let split = crate::motion::Layout::fit(
            width,
            if self.sidebar_collapsed {
                0.
            } else {
                self.sidebar_width
            },
            if self.drawer_open {
                self.requested_drawer_width(width)
            } else {
                0.
            },
        );
        if self.drawer_is_maximized() {
            split.maximize_drawer()
        } else {
            split
        }
    }

    pub fn requested_drawer_width(&self, viewport: f32) -> f32 {
        if let Some(sid) = self.active_session_id.as_ref()
            && let Some(saved) = self.settings.session_drawer_layouts.get(sid.as_str())
            && saved.width_ratio.is_finite()
            && viewport > 1.0
        {
            return (saved.width_ratio.clamp(0.15, 0.85) * viewport)
                .clamp(300., viewport.max(300.));
        }
        if let Some(ratio) = self.drawer_width_ratio
            && ratio.is_finite()
            && viewport > 1.0
        {
            return (ratio.clamp(0.15, 0.85) * viewport).clamp(300., viewport.max(300.));
        }
        self.drawer_width
    }

    /// Toggles the overflow (`⋯` / right-click) menu for `id`.
    pub fn toggle_session_menu(&mut self, id: SessionId) {
        if self.session_menu.as_ref() == Some(&id) {
            self.session_menu = None;
        } else {
            self.close_all_composer_popovers();
            self.session_menu = Some(id);
        }
    }

    /// Closes any open sidebar session overflow menu.
    pub fn close_session_menu(&mut self) {
        self.session_menu = None;
    }

    /// Whether a multi-step activity group starting at `first_id` should render expanded.
    ///
    /// Automatic disclosure (PI-Desktop pattern): running or failed groups stay open unless the
    /// user explicitly collapsed them; completed multi-step groups start collapsed unless expanded.
    pub fn is_activity_group_expanded(
        &self,
        first_id: ItemId,
        any_running: bool,
        any_failed: bool,
    ) -> bool {
        if self.expanded_activity_groups.contains(&first_id) {
            return true;
        }
        if self.collapsed_activity_groups.contains(&first_id) {
            return false;
        }
        any_running || any_failed
    }

    /// Toggles open/closed disclosure for a multi-step activity group.
    pub fn toggle_activity_group(&mut self, first_id: ItemId, any_running: bool, any_failed: bool) {
        let open = self.is_activity_group_expanded(first_id, any_running, any_failed);
        if open {
            self.expanded_activity_groups.remove(&first_id);
            self.collapsed_activity_groups.insert(first_id);
        } else {
            self.collapsed_activity_groups.remove(&first_id);
            self.expanded_activity_groups.insert(first_id);
        }
    }

    /// A late startup snapshot is informational after the user has chosen another target.
    pub(crate) fn resolve_startup_selection(
        &self,
        handled: &mut bool,
        initial: Option<SessionId>,
    ) -> StartupNavigation {
        if std::mem::replace(handled, true) || self.active_session_id.is_some() {
            StartupNavigation::Keep
        } else if let Some(id) =
            initial.filter(|id| self.session_meta(id).is_some_and(|m| !m.archived))
        {
            StartupNavigation::Open(id)
        } else {
            StartupNavigation::Welcome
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

    /// Worker transcripts keep their specialized runtime under the parent.
    pub(crate) fn active_worker_parent(&self) -> Option<&SessionId> {
        self.active_meta()?.parent_session_id.as_ref()
    }

    /// Opens the in-place Rewind & Edit confirmation prompt for zero-based user turn `turn`.
    ///
    /// Returns the active [`SessionId`] so the caller can refresh its turn snapshots on the bridge.
    pub fn open_rewind_prompt(&mut self, turn: usize) -> Option<SessionId> {
        self.open_rewind_prompt_mode(turn, false, false)
    }

    /// Opens the in-place confirmation modal configured for regenerating from `turn`.
    pub fn open_regenerate_prompt(&mut self, turn: usize) -> Option<SessionId> {
        self.open_rewind_prompt_mode(turn, true, false)
    }

    /// Opens the in-place Rewind & Edit confirmation prompt for a zero-based user input
    /// index counting both `UserMessage` and mid-turn `Supplement` equally.
    pub fn open_user_entry_rewind_prompt(&mut self, entry: usize) -> Option<SessionId> {
        self.open_rewind_prompt_mode(entry, false, true)
    }

    /// Opens the in-place confirmation modal configured for regenerating from a zero-based
    /// user input index counting both `UserMessage` and mid-turn `Supplement` equally.
    pub fn open_user_entry_regenerate_prompt(&mut self, entry: usize) -> Option<SessionId> {
        self.open_rewind_prompt_mode(entry, true, true)
    }

    fn open_rewind_prompt_mode(
        &mut self,
        turn: usize,
        regenerate: bool,
        user_entry: bool,
    ) -> Option<SessionId> {
        if self.active_worker_parent().is_some() {
            return None;
        }
        let session_id = self.active_session_id.clone()?;
        let state = self.states.get(&session_id)?;
        if state.is_busy() {
            return None;
        }
        let user_positions: Vec<(usize, &str)> = state
            .items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| match item {
                TimelineItem::UserMessage { text, .. } => Some((idx, text.as_str())),
                TimelineItem::Supplement { text, .. } if user_entry => Some((idx, text.as_str())),
                _ => None,
            })
            .collect();
        let &(start_idx, raw_prompt) = user_positions.get(turn)?;
        let turns_removed = user_positions.len().saturating_sub(turn);
        let kept_turns: std::collections::HashSet<TurnId> = if user_entry {
            state
                .items
                .iter()
                .take(start_idx)
                .filter_map(|item| match item {
                    TimelineItem::AssistantMessage { turn_id, .. }
                    | TimelineItem::ToolCallCard { turn_id, .. }
                    | TimelineItem::TurnFailure { turn_id, .. }
                    | TimelineItem::Supplement { turn_id, .. } => Some(*turn_id),
                    _ => None,
                })
                .collect()
        } else {
            Default::default()
        };
        let mut affected_turn_ids = Vec::new();
        for item in state.items.iter().skip(start_idx) {
            let tid = match item {
                TimelineItem::AssistantMessage { turn_id, .. }
                | TimelineItem::ToolCallCard { turn_id, .. }
                | TimelineItem::TurnFailure { turn_id, .. } => Some(*turn_id),
                _ => None,
            };
            if let Some(tid) = tid
                && !kept_turns.contains(&tid)
                && !affected_turn_ids.contains(&tid)
            {
                affected_turn_ids.push(tid);
            }
        }
        affected_turn_ids.sort_unstable();
        let single_line = raw_prompt.split_whitespace().collect::<Vec<_>>().join(" ");
        let prompt_preview = if single_line.chars().count() > 140 {
            let truncated: String = single_line.chars().take(140).collect();
            format!("{truncated}…")
        } else {
            single_line
        };
        let mut pending = PendingRewind {
            session_id: session_id.clone(),
            turn,
            turns_removed,
            prompt_preview,
            affected_turn_ids,
            rollback_files: false,
            user_toggled_files: false,
            regenerate,
            user_entry,
        };
        pending.rollback_files = !self.rewind_affected_files(&pending).is_empty();
        self.pending_rewind = Some(pending);
        Some(session_id)
    }

    /// Dismisses the Rewind & Edit confirmation dialog without modifying history or files.
    pub fn close_rewind_prompt(&mut self) -> bool {
        self.pending_rewind.take().is_some()
    }

    /// Computes the deduplicated workspace file actions that rolling back `pending` will perform.
    pub fn rewind_affected_files(&self, pending: &PendingRewind) -> Vec<RewindFilePreview> {
        let mut matching: Vec<&TurnSnapshot> = self
            .turn_snapshots
            .iter()
            .filter(|snap| pending.affected_turn_ids.contains(&snap.turn_id))
            .collect();
        // Walk newest-first so the earliest pre-turn state determines the net final action,
        // matching `SnapshotStore::rollback_turns`.
        matching.sort_by_key(|b| std::cmp::Reverse(b.turn_id));

        let mut by_path: BTreeMap<String, RewindFilePreview> = BTreeMap::new();
        for snap in matching {
            for file in &snap.files {
                let action = match file.before {
                    quench_core::FileSnapshotState::Missing => RewindFileAction::Delete,
                    quench_core::FileSnapshotState::Text { .. } => RewindFileAction::Restore,
                    quench_core::FileSnapshotState::BinaryOrLarge { .. } => RewindFileAction::Skip,
                };
                by_path
                    .entry(file.path.clone())
                    .and_modify(|entry| {
                        entry.action = action;
                        entry.insertions += file.insertions;
                        entry.deletions += file.deletions;
                    })
                    .or_insert(RewindFilePreview {
                        path: file.path.clone(),
                        action,
                        insertions: file.insertions,
                        deletions: file.deletions,
                    });
            }
        }
        by_path.into_values().collect()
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
        // One-shot enter/exit playback: the sidebar view keys its animation by this
        // epoch, so each toggle restarts exactly one transition.
        self.sidebar_epoch = self.sidebar_epoch.wrapping_add(1);
    }

    /// Whether voice input is enabled AND backed by a configured transcription backend.
    pub fn voice_input_ready(&self) -> bool {
        let voice = &self.settings.voice;
        if !voice.microphone_enabled {
            return false;
        }
        if voice.use_local_whisper {
            if voice.use_managed_whisper {
                self.voice_managed_present
            } else {
                !voice.local_model_path.trim().is_empty()
            }
        } else {
            let profile = voice
                .provider_profile_id
                .as_deref()
                .and_then(|id| self.settings.profiles.iter().find(|p| p.id == id))
                .or_else(|| self.settings.active_profile());
            profile.is_some_and(|p| !p.api_base.trim().is_empty())
        }
    }

    /// Switches the active workbench UI style and coerces `theme_mode` into that style's catalog if needed.
    pub fn set_ui_style(&mut self, style: UiStyle) {
        self.ui_style = style;
        match style {
            UiStyle::Classic => {
                if !Self::theme_in(style, self.theme_mode) {
                    self.theme_mode = if self.theme_mode.is_dark() {
                        UiThemeMode::PiDark
                    } else {
                        UiThemeMode::PiLight
                    };
                }
            }
            UiStyle::TemperedSteel => {
                if !Self::theme_in(style, self.theme_mode) {
                    self.theme_mode = if self.theme_mode.is_dark() {
                        UiThemeMode::TemperedSteelDark
                    } else {
                        UiThemeMode::TemperedSteelLight
                    };
                }
            }
            UiStyle::Mist => {
                if !Self::theme_in(style, self.theme_mode) {
                    self.theme_mode = if self.theme_mode.is_dark() {
                        UiThemeMode::MistDark
                    } else {
                        UiThemeMode::MistLight
                    };
                }
            }
        }
    }

    fn theme_in(style: UiStyle, mode: UiThemeMode) -> bool {
        match style {
            UiStyle::Classic => UiThemeMode::CLASSIC_ALL.contains(&mode),
            UiStyle::TemperedSteel => UiThemeMode::STEEL_ALL.contains(&mode),
            UiStyle::Mist => UiThemeMode::MIST_ALL.contains(&mode),
        }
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
        let next = !self.model_menu_open;
        self.close_all_composer_popovers();
        self.model_menu_open = next;
    }

    /// Closes the composer's quick profile switcher menu.
    pub fn close_model_menu(&mut self) {
        self.model_menu_open = false;
    }

    /// Toggles the composer's agent execution mode popover (`Agent` / `Plan` / `Goal`).
    pub fn toggle_mode_menu(&mut self) {
        let next = !self.mode_menu_open;
        self.close_all_composer_popovers();
        self.mode_menu_open = next;
    }

    /// Toggles the composer's permission policy popover (`Ask` / `Accept Edits` / `Auto`).
    pub fn toggle_permission_menu(&mut self) {
        let next = !self.permission_menu_open;
        self.close_all_composer_popovers();
        self.permission_menu_open = next;
    }

    /// Updates the language setting and re-resolves [`Self::locale`] immediately.
    /// Every live session mirrors it so timeline notices are localized too.
    pub fn set_language_setting(&mut self, setting: LanguageSetting) {
        self.language_setting = setting;
        self.locale = setting.resolve();
        for state in self.states.values_mut() {
            state.locale = self.locale;
        }
    }

    /// Closes every composer-anchored popover (mode, permission, model/reasoning, context inspector).
    pub fn close_all_composer_popovers(&mut self) {
        self.mode_menu_open = false;
        self.permission_menu_open = false;
        self.model_menu_open = false;
        self.context_inspector_open = false;
    }

    /// Returns `true` when any transient popover, dropdown, or context menu is open.
    pub fn has_transient_overlay(&self) -> bool {
        self.mode_menu_open
            || self.permission_menu_open
            || self.model_menu_open
            || self.context_inspector_open
            || self.session_menu.is_some()
            || self.sidebar_project_menu.is_some()
            || self.file_link_menu.is_some()
            || self.web_link_menu.is_some()
    }

    /// Closes every transient popover, dropdown, and context menu in one step.
    pub fn close_transient_overlays(&mut self) {
        self.close_all_composer_popovers();
        self.close_session_menu();
        self.sidebar_project_menu = None;
        self.project_feedback = None;
        self.file_link_menu = None;
        self.web_link_menu = None;
    }

    /// Updates the reading text scale used in the conversation timeline.
    pub fn set_font_scale(&mut self, scale: FontScale) {
        self.font_scale = scale;
    }

    /// Turns the opt-in screen-control tools on or off in the persisted settings.
    ///
    /// The bridge registers these tools when a session spawns, so the change reaches the
    /// conversation only after a new session starts.
    pub fn set_computer_use(&mut self, enabled: bool) {
        self.settings.computer_use = enabled;
    }

    pub fn set_computer_backend(&mut self, backend: quench_core::ComputerBackendKind) {
        self.settings.computer_backend = backend;
        quench_core::set_computer_backend(backend);
    }

    /// A selection applies only to the identified chat. Do not project an unconfirmed
    /// permission into the UI, or copy it into the next runtime configuration.
    pub fn set_agent_mode(&mut self, mode: AgentMode) -> Option<BridgeCommand> {
        self.mode_menu_open = false;
        if self.active_state().is_some_and(AppState::is_busy) {
            return None;
        }
        self.request_execution_modes(mode, self.permission_mode)
    }

    pub fn set_permission_mode(&mut self, mode: PermissionMode) -> Option<BridgeCommand> {
        self.permission_menu_open = false;
        if self.agent_mode == AgentMode::Goal {
            return None;
        }
        self.request_execution_modes(self.agent_mode, mode)
    }

    fn request_execution_modes(
        &mut self,
        agent_mode: AgentMode,
        permission_mode: PermissionMode,
    ) -> Option<BridgeCommand> {
        if self.execution_save_pending() {
            return None;
        }
        let meta = self.active_meta()?;
        let (session_id, workspace, revision) = (
            meta.id.clone(),
            meta.workspace.clone(),
            meta.execution_revision,
        );
        self.pending_execution_saves
            .insert(session_id.clone(), revision);
        if self.active_state().is_some_and(AppState::is_busy)
            || self.queued_permission_holds.contains_key(&session_id)
        {
            self.queued_permission_holds
                .insert(session_id.clone(), revision);
        }
        Some(BridgeCommand::UpdateSessionModes {
            session_id,
            workspace,
            expected_revision: revision,
            agent_mode,
            permission_mode,
        })
    }

    pub(crate) fn request_custom_mode(
        &mut self,
        mode: Option<ModeDefinition>,
    ) -> Option<BridgeCommand> {
        if self.active_state().is_some_and(AppState::is_busy) || self.execution_save_pending() {
            return None;
        }
        let meta = self.active_meta()?;
        let (session_id, workspace, revision) = (
            meta.id.clone(),
            meta.workspace.clone(),
            meta.execution_revision,
        );
        self.pending_execution_saves
            .insert(session_id.clone(), revision);
        Some(BridgeCommand::SelectCustomMode {
            session_id,
            workspace,
            expected_revision: revision,
            mode,
        })
    }

    pub(crate) fn queue_waited_for_execution_save(&self, meta: &SessionMeta) -> bool {
        self.queued_permission_holds
            .get(&meta.id)
            .is_some_and(|&revision| meta.execution_revision == revision.saturating_add(1))
    }

    pub(crate) fn execution_save_pending(&self) -> bool {
        self.active_session_id
            .as_ref()
            .is_some_and(|id| self.pending_execution_saves.contains_key(id))
    }

    pub(crate) fn active_continuation_card(&self) -> Option<ItemId> {
        Some(
            self.pending_continuations
                .get(self.active_session_id.as_ref()?)?
                .card,
        )
    }

    pub(crate) fn continuation_pending_for(&self, id: &SessionId) -> bool {
        self.pending_continuations.contains_key(id)
    }

    /// Request a same-session follow-up without touching the composer draft or its attachments.
    /// A visible user message is created only after the bridge delivers the command.
    pub(crate) fn begin_failure_continuation(
        &mut self,
        card: ItemId,
        prompt: &str,
    ) -> Option<BridgeCommand> {
        let session_id = self.active_session_id.clone()?;
        if self.active_worker_parent().is_some()
            || self.execution_save_pending()
            || self.continuation_pending_for(&session_id)
            || !self.active_queued_prompts().is_empty()
        {
            return None;
        }
        let state = self.active_state()?;
        if state.continuable_failure() != Some(card) {
            return None;
        }
        let turn_id = state.failure_turn_id(card)?;
        self.keep_live_transcript(&session_id);
        let ticket = self.continuation_serial.checked_add(1)?;
        self.continuation_serial = ticket;
        self.pending_continuations.insert(
            session_id.clone(),
            PendingContinuation {
                ticket,
                card,
                turn_id,
                prompt: prompt.to_owned(),
                recorded: false,
            },
        );
        Some(BridgeCommand::ContinueFailedTurn {
            session_id,
            turn_id,
            ticket,
            prompt: prompt.to_owned(),
        })
    }

    fn record_continuation(&mut self, id: &SessionId) -> bool {
        let Some(pending) = self.pending_continuations.get_mut(id) else {
            return false;
        };
        if pending.recorded {
            return false;
        }
        let Some(state) = self.states.get_mut(id) else {
            return false;
        };
        // The acceptance and runtime Thinking events may reach the UI in either order.
        // Record exactly once, before processing Thinking and streamed turn output.
        if !state
            .latest_failure()
            .is_some_and(|card| state.failure_turn_id(card) == Some(pending.turn_id))
        {
            return false;
        }
        if state
            .submit_user_message_with_images(&pending.prompt, Vec::new())
            .is_none()
        {
            return false;
        }
        pending.recorded = true;
        self.keep_live_transcript(id);
        true
    }

    pub(crate) fn cancel_execution_save(&mut self, id: &SessionId) {
        self.pending_execution_saves.remove(id);
    }

    fn restore_session_execution_settings(&mut self) {
        (self.agent_mode, self.permission_mode) = self
            .active_meta()
            .map(SessionMeta::execution_modes)
            .unwrap_or((AgentMode::Agent, PermissionMode::Ask));
        let saved = self
            .active_meta()
            .and_then(SessionMeta::scoped_execution)
            .and_then(|e| e.custom_mode.as_ref());
        let matches = saved.is_some_and(|s| self.discovered_modes.iter().any(|m| s.matches(m)));
        self.active_custom_mode_id = saved.map(|s| s.id.clone());
        self.active_custom_mode_matches = matches;
    }

    /// Returns the workspace directory of the active session (or primary workspace).
    pub fn active_workspace_path(&self) -> PathBuf {
        self.active_state()
            .map(|state| state.workspace.clone())
            .or_else(|| self.active_meta().map(|meta| meta.workspace.clone()))
            .unwrap_or_else(|| self.primary_workspace.clone())
    }

    /// Returns the repository root a *new* session should inherit.
    ///
    /// [`Self::active_workspace_path`] answers "where does the active session live", which for an
    /// isolated session is the worktree directory. Spawning a new session there would nest one
    /// worktree inside another and, once the worktree is merged and cleaned up, leave the new
    /// session pointing at a directory that no longer exists.
    pub fn active_base_workspace_path(&self) -> PathBuf {
        self.active_meta()
            .map(|meta| meta.primary_workspace.clone())
            .unwrap_or_else(|| self.active_workspace_path())
    }

    /// Staged attachments for the active session.
    pub fn active_attachments(&self) -> &[String] {
        self.active_session_id
            .as_ref()
            .and_then(|id| self.attached_files.get(id))
            .map_or(&[], Vec::as_slice)
    }

    /// Adds unique non-empty relative paths to the active session's staged attachments.
    pub fn attach_files(&mut self, paths: impl IntoIterator<Item = String>) {
        let Some(session_id) = self.active_session_id.clone() else {
            return;
        };
        self.attach_files_for(session_id, paths);
    }

    pub(crate) fn attach_files_for(
        &mut self,
        session_id: SessionId,
        paths: impl IntoIterator<Item = String>,
    ) {
        if self.session_meta(&session_id).is_none() {
            return;
        }
        let list = self.attached_files.entry(session_id).or_default();
        for path in paths {
            let trimmed = path.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !list.iter().any(|known| known == trimmed) {
                list.push(trimmed.to_string());
            }
        }
    }

    /// Removes one staged attachment path from the active session.
    pub fn remove_attached_file(&mut self, path: &str) {
        let Some(session_id) = self.active_session_id.as_ref() else {
            return;
        };
        if let Some(list) = self.attached_files.get_mut(session_id) {
            list.retain(|entry| entry != path);
        }
    }

    /// Clears staged attachments on the active session.
    pub fn clear_active_attachments(&mut self) {
        if let Some(session_id) = self.active_session_id.as_ref() {
            self.attached_files.remove(session_id);
        }
    }

    /// Saves the unsent draft text of `session_id` before switching sessions.
    pub fn save_draft_text(&mut self, session_id: &SessionId, text: String) {
        if text.is_empty() {
            self.draft_texts.remove(session_id);
        } else {
            self.draft_texts.insert(session_id.clone(), text);
        }
    }

    /// Returns the stored unsent draft text for `session_id`, if any.
    pub fn draft_text_for(&self, session_id: &SessionId) -> &str {
        self.draft_texts.get(session_id).map_or("", String::as_str)
    }

    /// Queued prompts waiting on the active session.
    pub fn active_queued_prompts(&self) -> &[QueuedPrompt] {
        self.active_session_id
            .as_ref()
            .and_then(|id| self.queued_prompts.get(id))
            .map_or(&[], Vec::as_slice)
    }

    /// Direct mid-turn supplements (`Ctrl+Enter`) awaiting runtime acknowledgment for the
    /// active session. Kept strictly outside the FIFO queue so they can never start a new turn.
    pub fn active_pending_supplements(&self) -> Vec<QueuedPrompt> {
        let Some(session_id) = self.active_session_id.as_ref() else {
            return Vec::new();
        };
        let mut items: Vec<(u64, QueuedPrompt)> = self
            .pending_supplement_drafts
            .iter()
            .filter_map(|((owner, turn_id, request_id), draft)| {
                if owner != session_id {
                    return None;
                }
                let mut visible = draft.clone();
                visible.delivery = QueuedDelivery::SupplementPending {
                    turn_id: *turn_id,
                    request_id: *request_id,
                };
                Some((*request_id, visible))
            })
            .collect();
        items.sort_by_key(|(req_id, _)| *req_id);
        items.into_iter().map(|(_, item)| item).collect()
    }

    /// Clears all removable queued/held items for the active session, preserving any
    /// in-flight `SupplementPending` item awaiting its runtime acknowledgment.
    pub fn clear_queued_prompts(&mut self) -> bool {
        let Some(session_id) = self.active_session_id.as_ref() else {
            return false;
        };
        let Some(queue) = self.queued_prompts.get_mut(session_id) else {
            return false;
        };
        let before = queue.len();
        queue.retain(|item| matches!(item.delivery, QueuedDelivery::SupplementPending { .. }));
        queue.len() != before
    }

    /// Todo list of the active session, empty when no session is open.
    pub fn active_todos(&self) -> &[quench_core::TodoItem] {
        self.active_state()
            .map_or(&[], |state| state.todos.as_slice())
    }

    /// Appends a follow-up prompt to the active session's FIFO queue.
    pub fn enqueue_prompt(&mut self, text: String, attachments: Vec<String>) -> Option<u64> {
        self.enqueue_with_images(text, attachments, Vec::new())
    }

    pub(crate) fn enqueue_with_images(
        &mut self,
        text: String,
        attachments: Vec<String>,
        images: Vec<String>,
    ) -> Option<u64> {
        let session_id = self.active_session_id.clone()?;
        let text = composer_text(&text);
        if text.is_empty() && attachments.is_empty() && images.is_empty() {
            return None;
        }
        let id = self.next_queue_id;
        self.next_queue_id = self.next_queue_id.saturating_add(1);
        self.queued_prompts
            .entry(session_id)
            .or_default()
            .push(QueuedPrompt {
                id,
                delivery: QueuedDelivery::Queued,
                text: text.to_owned(),
                attachments,
                images,
            });
        Some(id)
    }

    pub(crate) fn begin_queued_supplement(&mut self, id: u64) -> Option<BridgeCommand> {
        let session_id = self.active_session_id.clone()?;
        let turn_id = self.active_state()?.supplement_target()?;
        let item = self
            .queued_prompts
            .get_mut(&session_id)?
            .iter_mut()
            .find(|p| p.id == id)?;
        if matches!(item.delivery, QueuedDelivery::SupplementPending { .. }) {
            return None;
        }
        let request_id = self.next_queue_id;
        self.next_queue_id = self.next_queue_id.saturating_add(1);
        item.delivery = QueuedDelivery::SupplementPending {
            turn_id,
            request_id,
        };
        Some(supplement_command(session_id, turn_id, request_id, item))
    }

    pub(crate) fn begin_draft_supplement(
        &mut self,
        text: &str,
        images: &[String],
    ) -> Option<BridgeCommand> {
        let session_id = self.active_session_id.clone()?;
        let turn_id = self.active_state()?.supplement_target()?;
        let attachments = self.active_attachments().to_vec();
        if composer_text(text).is_empty() && attachments.is_empty() && images.is_empty() {
            return None;
        }
        let request_id = self.next_queue_id;
        self.next_queue_id = self.next_queue_id.saturating_add(1);
        let item = QueuedPrompt {
            id: request_id,
            text: text.to_owned(),
            attachments,
            images: images.to_vec(),
            delivery: QueuedDelivery::Held,
        };
        let command = supplement_command(session_id.clone(), turn_id, request_id, &item);
        self.pending_supplement_drafts
            .insert((session_id, turn_id, request_id), item);
        Some(command)
    }

    /// Prepares a `WithdrawSupplement` command for either a direct pending steer or a
    /// queue-promoted `SupplementPending` item, recording how to dispose of it if the
    /// runtime confirms withdrawal before consuming it.
    pub(crate) fn begin_withdraw_supplement(
        &mut self,
        turn_id: TurnId,
        request_id: u64,
        intent: WithdrawIntent,
    ) -> Option<BridgeCommand> {
        let session_id = self.active_session_id.clone()?;
        let exists_direct =
            self.pending_supplement_drafts
                .contains_key(&(session_id.clone(), turn_id, request_id));
        let exists_queued = self.queued_prompts.get(&session_id).is_some_and(|q| {
            q.iter().any(|p| {
                p.delivery
                    == QueuedDelivery::SupplementPending {
                        turn_id,
                        request_id,
                    }
            })
        });
        if !exists_direct && !exists_queued {
            return None;
        }
        self.pending_withdraw_intents
            .insert((session_id.clone(), turn_id, request_id), intent);
        Some(BridgeCommand::SendAgentCommand {
            session_id,
            command: UserCommand::WithdrawSupplement {
                turn_id,
                request_id,
            },
            resume: None,
        })
    }

    /// Returns a rejected draft to the GUI for recovery into its original session only.
    pub(crate) fn settle_supplement(
        &mut self,
        session_id: &SessionId,
        turn_id: TurnId,
        request_id: u64,
        applied: bool,
    ) -> Option<QueuedPrompt> {
        let (draft, _) =
            self.settle_supplement_with_intent(session_id, turn_id, request_id, applied);
        draft
    }

    /// Settles an in-flight supplement and returns any payload plus the recorded
    /// [`WithdrawIntent`] when rejected after an explicit user withdrawal.
    pub(crate) fn settle_supplement_with_intent(
        &mut self,
        session_id: &SessionId,
        turn_id: TurnId,
        request_id: u64,
        applied: bool,
    ) -> (Option<QueuedPrompt>, Option<WithdrawIntent>) {
        let key = (session_id.clone(), turn_id, request_id);
        let intent = self.pending_withdraw_intents.remove(&key);
        let mut from_queue = None;
        if let Some(queue) = self.queued_prompts.get_mut(session_id)
            && let Some(index) = queue.iter().position(|p| {
                p.delivery
                    == (QueuedDelivery::SupplementPending {
                        turn_id,
                        request_id,
                    })
            })
        {
            if applied {
                queue.remove(index);
            } else {
                match intent {
                    Some(WithdrawIntent::Discard) => {
                        queue.remove(index);
                    }
                    Some(WithdrawIntent::Edit) => {
                        let mut item = queue.remove(index);
                        item.delivery = QueuedDelivery::Held;
                        from_queue = Some(item);
                    }
                    Some(WithdrawIntent::MoveToQueue) => {
                        queue[index].delivery = QueuedDelivery::Queued;
                        queue[..=index].rotate_right(1);
                    }
                    None => {
                        queue[index].delivery = QueuedDelivery::Held;
                    }
                }
            }
        }
        let draft = self.pending_supplement_drafts.remove(&key);
        if applied {
            return (None, None);
        }
        let payload = draft.or(from_queue);
        if let (Some(WithdrawIntent::MoveToQueue), Some(mut item)) = (intent, payload.clone()) {
            item.delivery = QueuedDelivery::Queued;
            self.queued_prompts
                .entry(session_id.clone())
                .or_default()
                .insert(0, item);
            return (None, intent);
        }
        if intent == Some(WithdrawIntent::Discard) {
            return (None, intent);
        }
        (payload, intent)
    }

    /// Removes queued prompt `id` from the active session.
    pub fn remove_queued_prompt(&mut self, id: u64) -> bool {
        let Some(session_id) = self.active_session_id.as_ref() else {
            return false;
        };
        let Some(queue) = self.queued_prompts.get_mut(session_id) else {
            return false;
        };
        let before = queue.len();
        queue.retain(|item| {
            item.id != id || matches!(item.delivery, QueuedDelivery::SupplementPending { .. })
        });
        queue.len() != before
    }

    /// Moves queued prompt `id` one slot closer to the front of the active session's FIFO queue,
    /// skipping non-`Queued` (`Held` or `SupplementPending`) entries so visual rank always changes.
    pub fn promote_queued_prompt(&mut self, id: u64) -> bool {
        let Some(session_id) = self.active_session_id.as_ref() else {
            return false;
        };
        let Some(queue) = self.queued_prompts.get_mut(session_id) else {
            return false;
        };
        let Some(pos) = queue
            .iter()
            .position(|item| item.id == id && item.delivery == QueuedDelivery::Queued)
        else {
            return false;
        };
        let Some(prev) = queue[..pos]
            .iter()
            .rposition(|item| item.delivery == QueuedDelivery::Queued)
        else {
            return false;
        };
        queue.swap(pos, prev);
        true
    }

    /// Moves queued prompt `id` one slot further back in the active session's FIFO queue,
    /// skipping non-`Queued` (`Held` or `SupplementPending`) entries so visual rank always changes.
    pub fn demote_queued_prompt(&mut self, id: u64) -> bool {
        let Some(session_id) = self.active_session_id.as_ref() else {
            return false;
        };
        let Some(queue) = self.queued_prompts.get_mut(session_id) else {
            return false;
        };
        let Some(pos) = queue
            .iter()
            .position(|item| item.id == id && item.delivery == QueuedDelivery::Queued)
        else {
            return false;
        };
        let Some(rel_next) = queue[pos + 1..]
            .iter()
            .position(|item| item.delivery == QueuedDelivery::Queued)
        else {
            return false;
        };
        queue.swap(pos, pos + 1 + rel_next);
        true
    }

    /// Explicitly select the item to send next when the session is already idle.
    pub(crate) fn prioritize_queued_prompt(&mut self, id: u64) -> bool {
        let Some(queue) = self
            .active_session_id
            .as_ref()
            .and_then(|session| self.queued_prompts.get_mut(session))
        else {
            return false;
        };
        let Some(index) = queue.iter().position(|item| item.id == id) else {
            return false;
        };
        if matches!(
            queue[index].delivery,
            QueuedDelivery::SupplementPending { .. }
        ) {
            return false;
        }
        queue[index].delivery = QueuedDelivery::Queued;
        queue[..=index].rotate_right(1);
        if let Some(session) = &self.active_session_id {
            self.queued_permission_holds.remove(session);
        }
        true
    }

    /// Removes queued prompt `id` and hands it back so the caller can run it immediately.
    pub fn take_queued_prompt_for_send(&mut self, id: u64) -> Option<QueuedPrompt> {
        let session_id = self.active_session_id.clone()?;
        let queue = self.queued_prompts.get_mut(&session_id)?;
        let pos = queue.iter().position(|item| {
            item.id == id && !matches!(item.delivery, QueuedDelivery::SupplementPending { .. })
        })?;
        Some(queue.remove(pos))
    }

    /// Moves queued item `dragged_id` onto `target_id`'s position among `Queued` items
    /// without disturbing in-flight `SupplementPending` or `Held` items.
    pub fn move_queued_prompt(&mut self, dragged_id: u64, target_id: u64) -> bool {
        if dragged_id == target_id {
            return false;
        }
        let Some(session_id) = self.active_session_id.as_ref() else {
            return false;
        };
        let Some(queue) = self.queued_prompts.get_mut(session_id) else {
            return false;
        };
        let Some(from) = queue
            .iter()
            .position(|item| item.id == dragged_id && item.delivery == QueuedDelivery::Queued)
        else {
            return false;
        };
        let Some(to) = queue
            .iter()
            .position(|item| item.id == target_id && item.delivery == QueuedDelivery::Queued)
        else {
            return false;
        };
        let item = queue.remove(from);
        queue.insert(to, item);
        true
    }

    /// Exports one session's queued/held prompts in a restart-safe snapshot.
    /// In-flight `SupplementPending` entries are downgraded to `held = true` so
    /// restarting never silently replays them as a fresh turn.
    pub(crate) fn persisted_queued_prompts(
        &self,
        session_id: &SessionId,
    ) -> Vec<crate::bridge::PersistedQueuedPrompt> {
        self.queued_prompts
            .get(session_id)
            .map(|items| {
                items
                    .iter()
                    .map(|item| crate::bridge::PersistedQueuedPrompt {
                        id: item.id,
                        text: item.text.clone(),
                        attachments: item.attachments.clone(),
                        images: item.images.clone(),
                        held: item.delivery != QueuedDelivery::Queued,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Pops queued prompt `id` into the composer, atomically swapping any current draft
    /// payload (`draft_text`, `active_attachments`, `draft_images`) back into that slot
    /// so neither message is ever lost.
    pub(crate) fn swap_queued_prompt_with_draft(
        &mut self,
        id: u64,
        draft_text: String,
        draft_images: Vec<String>,
    ) -> Option<QueuedPrompt> {
        let session_id = self.active_session_id.clone()?;
        let draft_attachments = self.active_attachments().to_vec();
        let has_draft = !draft_text.trim().is_empty()
            || !draft_attachments.is_empty()
            || !draft_images.is_empty();
        let pos = self
            .queued_prompts
            .get(&session_id)?
            .iter()
            .position(|item| {
                item.id == id && !matches!(item.delivery, QueuedDelivery::SupplementPending { .. })
            })?;
        let item = {
            let queue = self.queued_prompts.get_mut(&session_id)?;
            if has_draft {
                let replacement_id = self.next_queue_id;
                self.next_queue_id = self.next_queue_id.saturating_add(1);
                let inherited_delivery = queue[pos].delivery;
                let replacement = QueuedPrompt {
                    id: replacement_id,
                    delivery: inherited_delivery,
                    text: draft_text,
                    attachments: draft_attachments,
                    images: draft_images,
                };
                std::mem::replace(&mut queue[pos], replacement)
            } else {
                queue.remove(pos)
            }
        };
        self.clear_active_attachments();
        if !item.attachments.is_empty() {
            self.attach_files(item.attachments.clone());
        }
        Some(item)
    }

    /// Pops queued prompt `id` back into the active composer (restoring its attachments).
    pub fn take_queued_prompt_for_edit(&mut self, id: u64) -> Option<QueuedPrompt> {
        let session_id = self.active_session_id.clone()?;
        if !self.draft_text_for(&session_id).trim().is_empty()
            || !self.active_attachments().is_empty()
        {
            return None;
        }
        let queue = self.queued_prompts.get_mut(&session_id)?;
        let pos = queue.iter().position(|item| {
            item.id == id && !matches!(item.delivery, QueuedDelivery::SupplementPending { .. })
        })?;
        let item = queue.remove(pos);
        if !item.attachments.is_empty() {
            self.attach_files(item.attachments.clone());
        }
        Some(item)
    }

    /// Dequeues the next waiting prompt for `session_id`, if any.
    pub fn pop_next_queued_prompt(&mut self, session_id: &SessionId) -> Option<QueuedPrompt> {
        let queue = self.queued_prompts.get_mut(session_id)?;
        let pos = queue
            .iter()
            .position(|item| item.delivery == QueuedDelivery::Queued)?;
        Some(queue.remove(pos))
    }

    /// Records a sent prompt into input history (deduplicating adjacent entries).
    pub fn record_history(&mut self, prompt: &str) {
        let prompt = composer_text(prompt);
        self.history_cursor = None;
        if prompt.is_empty() {
            return;
        }
        if self.input_history.last().is_some_and(|last| last == prompt) {
            return;
        }
        self.input_history.push(prompt.to_string());
        if self.input_history.len() > 100 {
            let drain = self.input_history.len() - 100;
            self.input_history.drain(..drain);
        }
    }

    /// Steps backward in sent prompt history.
    pub fn history_prev(&mut self) -> Option<&str> {
        if self.input_history.is_empty() {
            return None;
        }
        let next_idx = match self.history_cursor {
            None => self.input_history.len() - 1,
            Some(0) => 0,
            Some(idx) => idx - 1,
        };
        self.history_cursor = Some(next_idx);
        self.input_history.get(next_idx).map(String::as_str)
    }

    /// Steps forward in sent prompt history (`""` clears once past the newest entry).
    pub fn history_next(&mut self) -> Option<&str> {
        let idx = self.history_cursor?;
        if idx + 1 >= self.input_history.len() {
            self.history_cursor = None;
            return Some("");
        }
        let next_idx = idx + 1;
        self.history_cursor = Some(next_idx);
        self.input_history.get(next_idx).map(String::as_str)
    }

    /// Resets the history recall cursor when the user manually edits the draft.
    pub fn reset_history_cursor(&mut self) {
        self.history_cursor = None;
    }

    /// Never allow a previous query's candidates to be picked while the new
    /// workspace search is in flight.
    pub fn set_mention_query(&mut self, query: Option<String>) {
        if query != self.mention_query || query.is_none() {
            self.mention_selected = 0;
            self.mention_candidates.clear();
        }
        let changed = self.mention_query != query;
        self.mention_query = query;
        if changed && self.mention_query.is_some() {
            self.update_mention_rows(Vec::new());
        }
    }

    fn update_mention_rows(&mut self, mut files: Vec<String>) {
        let raw = self.mention_query.as_deref().unwrap_or("");
        let only = strip_chat_mention_prefix(raw);
        let query = only.unwrap_or(raw).trim().to_lowercase();
        let scope = self.active_meta().map(|m| m.primary_workspace.as_path());
        let mut chats: Vec<_> = self
            .sessions
            .iter()
            .filter(|m| {
                Some(m.primary_workspace.as_path()) == scope
                    && self.active_session_id.as_ref() != Some(&m.id)
                    && m.parent_session_id.is_none()
                    && !m.archived
                    && (m.title.to_lowercase().contains(&query)
                        || m.id.as_str().to_lowercase().contains(&query))
            })
            .collect();
        chats.sort_by_key(|m| std::cmp::Reverse(m.updated_at_ms));
        if only.is_some() {
            files.clear();
        }
        if !chats.is_empty() {
            files.truncate(8);
        }
        let keep = Self::MENTION_ROWS.saturating_sub(files.len());
        self.mention_candidates = files
            .into_iter()
            .map(MentionCandidate::File)
            .chain(
                chats
                    .into_iter()
                    .take(keep)
                    .map(|m| MentionCandidate::Conversation {
                        id: m.id.clone(),
                        title: m.title.clone(),
                    }),
            )
            .collect();
    }

    /// Clears active `@` mention autocomplete state.
    pub fn clear_mentions(&mut self) {
        self.mention_query = None;
        self.mention_candidates.clear();
    }

    /// Number of `@` mention rows the composer popover renders at once.
    pub const MENTION_ROWS: usize = 12;

    /// Wraps `current` by `delta` within `0..rows`, returning `0` when `rows` is empty.
    pub fn wrap_row(current: usize, delta: isize, rows: usize) -> usize {
        if rows == 0 {
            return 0;
        }
        let current = current.min(rows - 1) as isize;
        (current + delta).rem_euclid(rows as isize) as usize
    }

    /// Number of selectable rows in the `@` mention popover right now.
    pub fn mention_row_count(&self) -> usize {
        self.mention_candidates.len().min(Self::MENTION_ROWS)
    }

    /// Which composer autocomplete panel is showing right now, if any.
    pub fn composer_completion(
        &self,
        locale: Locale,
        draft: &str,
        busy: bool,
    ) -> ComposerCompletion {
        if self.completion_dismissed() {
            return ComposerCompletion::None;
        }
        let picker_open = self.model_menu_open || self.mode_menu_open || self.permission_menu_open;
        if picker_open {
            return ComposerCompletion::None;
        }
        // Slash commands are idle-only, but @ references also belong to
        // queued drafts and supplements while a turn is running.
        if !busy {
            let slash_rows = matching_slash_commands_for_locale(locale, draft).len();
            if slash_rows > 0 {
                return ComposerCompletion::Slash { rows: slash_rows };
            }
        }
        if self.mention_query.is_some() {
            return ComposerCompletion::Mention {
                rows: self.mention_row_count(),
            };
        }
        ComposerCompletion::None
    }

    /// Whether the active session's autocomplete was dismissed.
    pub(crate) fn completion_dismissed(&self) -> bool {
        self.active_session_id
            .as_ref()
            .is_some_and(|id| self.dismissed_completions.contains(id))
    }

    /// Hides the active session's autocomplete panel until its next composer edit.
    pub fn dismiss_completion(&mut self) {
        if let Some(id) = self.active_session_id.as_ref() {
            self.dismissed_completions.insert(id.clone());
        }
        self.clear_mentions();
    }

    /// Re-arms autocomplete after an edit and resets both highlight rows.
    pub fn rearm_completion(&mut self) {
        if let Some(id) = self.active_session_id.as_ref() {
            self.dismissed_completions.remove(id);
        }
        self.reset_completion_selection();
    }

    /// The keyboard navigation path shared by the desktop input and mounted
    /// completion tests; selection uses exactly the rendered candidate count.
    pub(crate) fn move_composer_completion(
        &mut self,
        draft: &str,
        busy: bool,
        delta: isize,
    ) -> bool {
        match self.composer_completion(self.locale, draft, busy) {
            ComposerCompletion::Slash { rows } => self.move_slash_selection(delta, rows),
            ComposerCompletion::Mention { .. } => self.move_mention_selection(delta),
            ComposerCompletion::None => return false,
        }
        true
    }

    /// Moves the highlighted `@` mention row by `delta`, wrapping at both ends.
    pub fn move_mention_selection(&mut self, delta: isize) {
        self.mention_selected =
            Self::wrap_row(self.mention_selected, delta, self.mention_row_count());
    }

    /// Moves the highlighted `/` slash row by `delta` across `rows` matches, wrapping at both ends.
    pub fn move_slash_selection(&mut self, delta: isize, rows: usize) {
        self.slash_selected = Self::wrap_row(self.slash_selected, delta, rows);
    }

    /// Resets both autocomplete highlights after the draft or the candidate list changes.
    pub fn reset_completion_selection(&mut self) {
        self.mention_selected = 0;
        self.slash_selected = 0;
    }

    /// The `@` path under the highlight, when the popover has rows.
    pub fn selected_mention(&self) -> Option<&MentionCandidate> {
        let last = self.mention_row_count().checked_sub(1)?;
        self.mention_candidates.get(self.mention_selected.min(last))
    }

    /// Updates the sidebar project filter query.
    pub fn set_sidebar_filter(&mut self, query: impl Into<String>) {
        self.sidebar_filter = query.into();
    }

    /// Returns `(pinned, recents)` matching [`Self::sidebar_filter`] (case-insensitive).
    ///
    /// Archived sessions are hidden unless they are the active one, so archiving the
    /// conversation you are reading never makes it disappear from under you.
    ///
    /// Worker transcripts remain in `sessions` for their parent and direct navigation.
    /// Pinning, archive visibility and an active child never promote one into the sidebar.
    pub fn filtered_ordered_sessions(&self) -> (Vec<&SessionMeta>, Vec<&SessionMeta>) {
        let (pinned, recents) = self.ordered_sessions();
        let needle = self.sidebar_filter.trim().to_ascii_lowercase();
        let active = self.active_session_id.as_ref();
        let matches = |meta: &&SessionMeta| -> bool {
            if !is_main_conversation(meta) {
                return false;
            }
            if meta.archived
                && !self.settings.sidebar_show_archived.unwrap_or(false)
                && Some(&meta.id) != active
            {
                return false;
            }
            if needle.is_empty() {
                return true;
            }
            meta.title.to_ascii_lowercase().contains(&needle)
                || meta
                    .workspace
                    .display()
                    .to_string()
                    .to_ascii_lowercase()
                    .contains(&needle)
                || meta
                    .worktree_branch
                    .as_deref()
                    .is_some_and(|b| b.to_ascii_lowercase().contains(&needle))
        };
        (
            pinned.into_iter().filter(matches).collect(),
            recents.into_iter().filter(matches).collect(),
        )
    }

    /// Splits matching sessions into per-workspace groups, for a sidebar that is grouped rather
    /// than one flat list.
    ///
    /// Each group is headed by its `primary_workspace` — the repository a session started from,
    /// so the worktrees of one repository stay together instead of each worktree claiming its own
    /// heading — and carries the same main-conversation order [`Self::filtered_ordered_sessions`] produces.
    /// Groups are ordered by their most recent session, so the repository you touched last is on
    /// top, and the pinned group always leads.
    pub fn session_groups(&self) -> Vec<SessionGroup<'_>> {
        let (pinned, recents) = self.filtered_ordered_sessions();
        let mut groups = group_by_workspace(pinned, true);
        groups.extend(group_by_workspace(recents, false));
        groups.retain(|group| {
            !self
                .projects
                .iter()
                .any(|project| project.archived && project.path == group.workspace)
                || self.settings.sidebar_show_archived.unwrap_or(false)
                || group
                    .sessions
                    .iter()
                    .any(|session| self.active_session_id.as_ref() == Some(&session.id))
        });
        groups.sort_by_key(|g| {
            (
                !g.pinned,
                !self
                    .projects
                    .iter()
                    .any(|project| project.pinned && project.path == g.workspace),
                self.settings
                    .project_order
                    .iter()
                    .position(|p| p == g.workspace)
                    .unwrap_or(usize::MAX),
            )
        });
        groups
    }

    /// Move a project to the target slot, retaining the order of hidden projects.
    pub fn reorder_project(&mut self, source: &Path, target: &Path) -> bool {
        if source == target {
            return false;
        }
        let mut order = self.settings.project_order.clone();
        for group in self.session_groups() {
            if !group.pinned && !order.iter().any(|p| p == group.workspace) {
                order.push(group.workspace.to_path_buf());
            }
        }
        let (Some(from), Some(to)) = (
            order.iter().position(|p| p == source),
            order.iter().position(|p| p == target),
        ) else {
            return false;
        };
        let path = order.remove(from);
        order.insert(to, path);
        self.settings.project_order = order;
        true
    }

    /// Number of archived sessions, shown as a hint in the sidebar.
    pub fn archived_session_count(&self) -> usize {
        self.sessions.iter().filter(|meta| meta.archived).count()
    }

    /// Renders the active conversation timeline into clean Markdown for export.
    pub fn export_active_markdown(&self) -> Option<String> {
        let meta = self.active_meta()?;
        let state = self.active_state()?;
        let mut out = String::new();
        out.push_str("# ");
        out.push_str(&meta.title);
        out.push_str("\n\n");
        out.push_str("- Workspace: `");
        out.push_str(&meta.workspace.display().to_string());
        out.push_str("`\n");
        if let Some(branch) = &meta.worktree_branch {
            out.push_str("- Worktree branch: `");
            out.push_str(branch);
            out.push_str("`\n");
        }
        out.push_str("- Model: `");
        out.push_str(&state.model);
        out.push_str("`\n\n---\n\n");

        for item in state.items.iter() {
            match item {
                TimelineItem::Supplement { text, .. } => {
                    out.push_str("## User supplement\n\n");
                    out.push_str(text);
                    out.push_str("\n\n");
                }
                TimelineItem::UserMessage { text, .. } => {
                    out.push_str("## User\n\n");
                    out.push_str(text);
                    out.push_str("\n\n");
                }
                TimelineItem::AssistantMessage { text, .. } => {
                    out.push_str("## Assistant\n\n");
                    out.push_str(text);
                    out.push_str("\n\n");
                }
                TimelineItem::ToolCallCard {
                    tool_name,
                    summary,
                    status,
                    output,
                    ..
                } => {
                    out.push_str(&format!(
                        "- **Tool `{tool_name}`** (`{status:?}`): `{summary}`\n"
                    ));
                    if !output.trim().is_empty() {
                        out.push_str("\n```text\n");
                        out.push_str(output.trim_end());
                        out.push_str("\n```\n\n");
                    }
                }
                TimelineItem::ContextCompacted {
                    before_messages,
                    after_messages,
                    summary_preview,
                    ..
                } => {
                    out.push_str(&format!(
                        "> [Compacted {before_messages} -> {after_messages} messages] {summary_preview}\n\n"
                    ));
                }
                TimelineItem::SystemNotice { level, text, .. } => {
                    out.push_str(&format!("> [{level:?}] {text}\n\n"));
                }
                TimelineItem::TurnFailure {
                    turn_id, message, ..
                } => {
                    let error = crate::i18n::fmt_turn_error(self.locale, *turn_id, message);
                    out.push_str(&format!("> [Error] {error}\n\n"));
                }
            }
        }
        Some(out.trim_end().to_string())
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

    /// Flips the settings studio, clearing transient search/editor state on close.
    pub fn toggle_settings(&mut self) {
        self.settings_open = !self.settings_open;
        if self.settings_open {
            self.close_transient_overlays();
            self.close_search();
            self.close_shortcuts();
        } else {
            self.settings_search.clear();
            self.provider_editor_open = false;
        }
    }

    /// Closes the settings studio back to the conversation without dropping session state.
    pub fn close_settings(&mut self) {
        self.settings_open = false;
        self.settings_search.clear();
        self.provider_editor_open = false;
    }

    /// Replaces the Settings Studio search query.
    pub fn set_settings_search(&mut self, query: String) {
        self.settings_search = query;
    }

    /// Toggles the basic service editor.
    pub fn toggle_provider_editor(&mut self) {
        self.provider_editor_open = !self.provider_editor_open;
    }

    /// Sets whether closing the main window hides to the system tray.
    pub fn set_close_to_tray(&mut self, enabled: bool) {
        self.settings.close_to_tray = enabled;
    }

    /// Sets whether the machine is kept awake while a session is active.
    pub fn set_keep_awake(&mut self, enabled: bool) {
        self.settings.keep_awake = enabled;
    }

    /// Sets the default agent mode persisted in settings.
    pub fn set_default_agent_mode(&mut self, mode: AgentMode) {
        self.settings.agent_mode = mode;
    }

    /// Sets the default reasoning/thinking level persisted in settings.
    pub fn set_default_thinking_level(&mut self, level: ThinkingLevel) {
        self.settings.thinking_level = level;
    }

    /// Sets the per-turn permission ceiling persisted in settings.
    pub fn set_turn_permission_ceiling(&mut self, ceiling: TurnPermissionCeiling) {
        self.settings.turn_permission_ceiling = ceiling;
    }

    /// Appends an external path grant if absent; returns whether it was added.
    pub fn add_external_path_grant(&mut self, path: PathBuf) -> bool {
        if path.as_os_str().is_empty() || self.settings.external_path_grants.contains(&path) {
            return false;
        }
        self.settings.external_path_grants.push(path);
        true
    }

    /// Removes an external path grant; returns whether it existed.
    pub fn remove_external_path_grant(&mut self, path: &Path) -> bool {
        let before = self.settings.external_path_grants.len();
        self.settings.external_path_grants.retain(|p| p != path);
        self.settings.external_path_grants.len() != before
    }

    /// Replaces the web search backend persisted in settings.
    pub fn set_web_search_backend(&mut self, backend: WebSearchBackend) {
        self.settings.web_search_backend = backend;
    }

    /// Replaces the dynamic tool budget policy persisted in settings.
    pub fn set_tool_budget(&mut self, policy: ToolBudgetPolicy) {
        self.settings.tool_budget = policy;
    }

    /// Replaces the image generation config persisted in settings.
    pub fn set_image_gen(&mut self, config: ImageGenConfig) {
        self.settings.image_gen = config;
    }

    /// Replaces the voice/whisper config persisted in settings.
    pub fn set_voice(&mut self, config: VoiceConfig) {
        self.settings.voice = config;
    }

    /// Moves a profile in the ordered provider list; returns whether the order changed.
    pub fn move_profile_order(&mut self, profile_id: &str, delta: isize) -> bool {
        self.settings.move_profile(profile_id, delta)
    }

    /// Marks the profile with `profile_id` as the active default.
    pub fn set_active_profile(&mut self, profile_id: &str) -> bool {
        let exists = self
            .settings
            .profiles
            .iter()
            .any(|profile| profile.id == profile_id);
        if !exists {
            return false;
        }
        self.settings.active_profile_id = Some(profile_id.to_string());
        true
    }

    pub(crate) fn file_request(
        &mut self,
        path: String,
        revert: bool,
    ) -> Option<crate::bridge::FileRequest> {
        self.file_revision = self.file_revision.wrapping_add(1);
        Some(crate::bridge::FileRequest {
            owner: self.active_session_id.clone()?,
            workspace: self.active_workspace_path(),
            path,
            revert,
            revision: self.file_revision,
        })
    }

    pub(crate) fn accepts_file_request(&self, request: &crate::bridge::FileRequest) -> bool {
        self.drawer_open
            && !self.settings_open
            && self.file_revision == request.revision
            && self.active_session_id.as_ref() == Some(&request.owner)
            && self.active_workspace_path() == request.workspace
            && self.drawer_tab
                == if request.revert {
                    WorkDrawerTab::Review
                } else {
                    WorkDrawerTab::Files
                }
    }

    /// O(1) identity of the session/project index. Length and address also catch direct pushes.
    pub(crate) fn index_stamp(&self) -> IndexStamp {
        IndexStamp {
            revision: self.index_revision,
            sessions: (self.sessions.as_ptr() as usize, self.sessions.len()),
            projects: (self.projects.as_ptr() as usize, self.projects.len()),
        }
    }

    fn touch_index(&mut self) {
        self.index_revision = self.index_revision.wrapping_add(1);
    }

    fn update_completion_receipt(&mut self, id: &SessionId, unread: bool) {
        if let Some(meta) = self.sessions.iter_mut().find(|m| &m.id == id)
            && meta.completion_receipt.set_unread(unread)
        {
            self.pending_completion_receipts
                .push((id.clone(), meta.completion_receipt));
        }
    }

    pub(crate) fn take_completion_receipts(
        &mut self,
    ) -> Vec<(SessionId, quench_core::CompletionReceipt)> {
        std::mem::take(&mut self.pending_completion_receipts)
    }

    fn activate(&mut self, id: Option<SessionId>) {
        if let Some(id) = id.as_ref() {
            self.update_completion_receipt(id, false);
        }
        if self.active_session_id == id {
            return;
        }
        // Do not carry another conversation's temporary preview into its restored split.
        self.drawer_maximized = false;
        let old_workspace = self.active_workspace_path();
        self.remember_preview_tabs();
        self.switch_browser_workspace(id.as_ref());
        if let Some(old) = self
            .active_session_id
            .clone()
            .filter(|sid| self.session_meta(sid).is_some())
            && (self.worktree_merge_feedback.is_some() || self.worktree_diff_error.is_some())
        {
            self.parked_worktree_feedback.insert(
                old,
                (
                    self.worktree_merge_feedback.take(),
                    self.worktree_diff_error.take(),
                ),
            );
        }
        self.active_session_id = id;
        self.clear_preview_buffer();
        if let Some(sid) = self.active_session_id.clone() {
            self.restore_session_drawer_tab(&sid);
        } else {
            self.drawer_open = false;
            self.sync_worktree_panel_flag();
        }
        if self.active_workspace_path() != old_workspace {
            self.discovered_modes.clear();
        }
        self.restore_composer_model();
        self.restore_session_execution_settings();
        self.lightbox_image = None;
        self.file_revision = self.file_revision.wrapping_add(1);
        self.workspace_tree_files.clear();
        self.workspace_tree_files_shared = std::sync::Arc::from([]);
        self.workspace_git_status = None;
        self.file_manager_status = None;
        self.review_selected_file = None;
        self.review_file_diff = None;
        self.review_file_error = None;
        self.review_turn_filter = None;
        self.worktree_merge_confirm_pending = false;
        (self.worktree_merge_feedback, self.worktree_diff_error) = self
            .active_session_id
            .as_ref()
            .and_then(|id| self.parked_worktree_feedback.remove(id))
            .unwrap_or_default();
        self.turn_snapshots.clear();
        self.pending_rewind = None;
        self.selected_snapshot_file = None;
        self.inspected_worker = None;
        self.pending_legacy_worker = None;
        self.collapsed_tree_dirs.clear();
        self.project_memory_loaded.clear();
        self.project_memory_feedback = None;
        self.project_instructions_list.clear();
        self.discovered_modes.clear();
        self.discovered_skills.clear();
    }

    fn set_merge_feedback(&mut self, owner: SessionId, feedback: WorktreeMergeFeedback) {
        if self.active_session_id.as_ref() == Some(&owner) {
            self.worktree_merge_confirm_pending = false;
            self.worktree_merge_feedback = Some(feedback);
        } else if self.session_meta(&owner).is_some() {
            self.parked_worktree_feedback.entry(owner).or_default().0 = Some(feedback);
        }
    }

    fn fresh_browser_tab(&mut self) -> BrowserTabState {
        let id = self.next_browser_tab_id;
        self.next_browser_tab_id += 1;
        BrowserTabState::blank(id)
    }
    fn switch_browser_workspace(&mut self, next: Option<&SessionId>) {
        self.browser_epoch = self.browser_epoch.wrapping_add(1);
        if let Some(old) = self
            .active_session_id
            .as_ref()
            .filter(|id| self.session_meta(id).is_some())
            .cloned()
        {
            self.parked_browser_tabs.insert(
                old,
                (
                    std::mem::take(&mut self.browser_tabs),
                    self.active_browser_tab_id,
                ),
            );
        }
        let parked = next.and_then(|id| self.parked_browser_tabs.remove(id));
        let (tabs, active) = if let Some(parked) = parked {
            parked
        } else if let Some((owner, mut snap)) = next.and_then(|id| {
            self.browser_archive
                .get(id)
                .map(|s| (id.clone(), s.clone()))
        }) {
            // Only local candidates need filesystem validation; this is a one-time
            // bounded cold selection, not a per-frame or per-token operation.
            let workspace = self.session_meta(&owner).map(|meta| meta.workspace.clone());
            snap.validate_workspace(workspace.as_deref());
            self.session_drawer_tabs.entry(owner).or_insert(snap.drawer);
            let blocked = snap.blocked_tabs.clone();
            let visible: Vec<_> = (0..snap.tabs.len())
                .filter(|i| snap.has_visible_page(*i))
                .collect();
            let tabs: Vec<_> = snap.tabs.into_iter().enumerate().map(|(i, (url, zoom))| {
                    let mut tab = self.fresh_browser_tab();
                    tab.restore_pending = url.is_some();
                    tab.restore_blocked = blocked.contains(&i);
                    tab.url = url;
                    tab.zoom = zoom;
                    if tab.restore_blocked {
                        tab.error = Some(match self.locale {
                            Locale::ZhCn => "此页面地址因隐私或工作区限制未被保留，请重新输入地址。",
                            Locale::ZhTw => "此頁面位址因隱私或工作區限制未被保留，請重新輸入位址。",
                            _ => "This page address was not retained for privacy or workspace safety. Enter its address again.",
                        }.into());
                    } else if tab.url.is_none() && visible.contains(&i) {
                        tab.error = Some(match self.locale {
                            Locale::ZhCn => "此标签页没有已保存的地址，请输入地址。",
                            Locale::ZhTw => "此分頁沒有已儲存的位址，請輸入位址。",
                            _ => "This tab has no saved address. Enter an address to continue.",
                        }.into());
                    }
                    tab
                })
                .collect();
            let active = tabs[snap.active].id;
            (tabs, active)
        } else {
            let blank = self.fresh_browser_tab();
            let active = blank.id;
            (vec![blank], active)
        };
        self.browser_tabs = tabs;
        self.active_browser_tab_id = active;
        self.browser_host_hwnd = 0;
        self.browser_error = None;
        self.sync_active_browser_tab_mirrors();
        self.restore_tool_strip(next);
    }
    pub(crate) fn owns_browser_tab(&self, owner: &SessionId, id: u64) -> bool {
        if self.active_session_id.as_ref() == Some(owner) {
            self.browser_tabs.iter().any(|t| t.id == id)
        } else {
            self.parked_browser_tabs
                .get(owner)
                .is_some_and(|s| s.0.iter().any(|t| t.id == id))
        }
    }
    pub(crate) fn has_browser_work(&self, id: &SessionId) -> bool {
        let tabs = if self.active_session_id.as_ref() == Some(id) {
            Some(&self.browser_tabs)
        } else {
            self.parked_browser_tabs.get(id).map(|s| &s.0)
        };
        tabs.is_some_and(|t| t.len() > 1 || t.iter().any(|v| !v.is_blank()))
            || self.browser_archive.get(id).is_some()
    }
    /// The sync is never a browser navigation; it only updates bounded local metadata.
    pub(crate) fn browser_snapshot(&self) -> crate::browser_workspace::Snapshot {
        crate::browser_workspace::Snapshot::capture(
            &self.browser_tabs,
            self.active_browser_tab_id,
            self.drawer_tab,
            &self.drawer_tab_order,
            self.drawer_open,
            self.drawer_width_ratio.or(self.settings.drawer_width_ratio),
        )
        .with_previews(&self.preview_tabs, self.preview_path.as_deref())
    }

    /// Toggles the right Worktree & Files drawer.
    pub fn toggle_drawer(&mut self) {
        self.file_revision = self.file_revision.wrapping_add(1);
        self.drawer_open = !self.drawer_open;
        self.drawer_maximized = false;
        self.sync_worktree_panel_flag();
        if self.drawer_open {
            self.context_inspector_open = false;
            if self.drawer_tab == WorkDrawerTab::Worktree {
                self.worktree_merge_feedback = None;
            }
        }
    }
    /// Records a browser address typed by the user and normalizes it for loading.
    ///
    /// Returns the URL the host should load, or an error message stored in
    /// [`Self::browser_error`] when the input is not a loadable address.
    pub fn submit_browser_address(&mut self, raw: &str) -> Option<String> {
        let result = quench_core::browser::normalize_browser_address(raw);
        self.browser_error = result.as_ref().err().map(ToString::to_string);
        let error = self.browser_error.clone();
        if let Some(tab) = self.browser_tab_mut(self.active_browser_tab_id) {
            tab.address_rejected = error.is_some();
            if error.is_none() {
                tab.restore_blocked = false;
            }
            tab.error = error;
        }
        result.ok()
    }

    /// A retry/reload must not navigate the previous document after an input
    /// that was rejected before reaching the native browser.
    pub fn browser_retry_blocked(&self) -> bool {
        self.active_browser_tab()
            .is_some_and(|tab| tab.address_rejected || tab.restore_blocked)
    }

    /// Whether the drawer currently shows the embedded browser panel.
    pub fn browser_panel_visible(&self) -> bool {
        self.drawer_open && self.drawer_tab == WorkDrawerTab::Browser
    }

    /// Returns the currently active browser tab, if present.
    pub fn active_browser_tab(&self) -> Option<&BrowserTabState> {
        self.browser_tabs
            .iter()
            .find(|t| t.id == self.active_browser_tab_id)
            .or_else(|| self.browser_tabs.first())
    }

    fn browser_tab_mut(&mut self, tab_id: u64) -> Option<&mut BrowserTabState> {
        self.browser_tabs.iter_mut().find(|t| t.id == tab_id)
    }

    /// Synchronizes top-level convenience mirror fields (`browser_current`, `browser_title`, …)
    /// from [`Self::active_browser_tab_id`].
    fn sync_active_browser_tab_mirrors(&mut self) {
        if let Some(tab) = self.active_browser_tab().cloned() {
            self.active_browser_tab_id = tab.id;
            self.browser_current = tab.url;
            self.browser_title = tab.title;
            self.browser_error = tab.error;
            self.browser_loading = tab.loading;
            self.browser_can_go_back = tab.can_go_back;
            self.browser_can_go_forward = tab.can_go_forward;
            self.browser_zoom = tab.zoom;
        }
    }

    /// Launch a blank page from the tool picker. Use the invisible seed only
    /// for the first visible page; even a visible blank page owns its own tab.
    pub fn launch_new_dock_page(&mut self) -> Option<u64> {
        let existing = self
            .drawer_tab_order
            .iter()
            .any(|tab| matches!(tab, DockTab::Page(_)));
        if existing && self.browser_tabs.len() >= MAX_BROWSER_TABS {
            return None;
        }
        self.open_drawer(WorkDrawerTab::Browser);
        if existing {
            self.open_browser_tab(true)
        } else {
            Some(self.active_browser_tab_id)
        }
    }

    /// Allocates and appends a new browser tab (up to [`MAX_BROWSER_TABS`]).
    ///
    /// When the tab cap is reached, falls back to activating the current tab and returns `None`.
    pub fn open_browser_tab(&mut self, activate: bool) -> Option<u64> {
        if self.browser_tabs.len() >= MAX_BROWSER_TABS {
            return None;
        }
        let id = self.next_browser_tab_id;
        self.next_browser_tab_id = self.next_browser_tab_id.saturating_add(1);
        self.browser_tabs.push(BrowserTabState::blank(id));
        self.drawer_tab_order.push(DockTab::Page(id));
        if activate {
            self.active_browser_tab_id = id;
            self.browser_error = None;
            self.sync_active_browser_tab_mirrors();
        }
        self.remember_tool_strip();
        Some(id)
    }

    /// Picks the target tab for opening `url` (e.g. a workspace preview link):
    /// - Reuses an already-open tab displaying the exact same URL (`(id, false)`);
    /// - Reuses the active tab if it is completely blank (`(id, false)`);
    /// - Otherwise allocates a brand-new tab (`(id, true)`), falling back to the active tab at cap.
    pub fn resolve_tab_for_url(&mut self, url: &str) -> (u64, bool) {
        if let Some(existing_id) = self
            .browser_tabs
            .iter()
            .find(|t| t.url.as_deref() == Some(url))
            .map(|t| t.id)
        {
            self.select_browser_tab(existing_id);
            return (existing_id, false);
        }
        if let Some(active) = self.active_browser_tab()
            && active.is_blank()
        {
            return (active.id, false);
        }
        if let Some(new_id) = self.open_browser_tab(true) {
            return (new_id, true);
        }
        (self.active_browser_tab_id, false)
    }

    /// Selects an existing browser tab and updates the active mirror fields.
    pub fn select_browser_tab(&mut self, tab_id: u64) -> bool {
        if !self.browser_tabs.iter().any(|t| t.id == tab_id) {
            return false;
        }
        self.active_browser_tab_id = tab_id;
        self.browser_error = None;
        self.sync_active_browser_tab_mirrors();
        true
    }

    /// Updates the zoom factor on the active browser tab.
    pub fn set_active_browser_zoom(&mut self, factor: f64) {
        let active_id = self.active_browser_tab_id;
        if let Some(tab) = self.browser_tab_mut(active_id) {
            tab.zoom = factor;
        }
        self.sync_active_browser_tab_mirrors();
    }

    /// Close a real page, not the browser content mode. The last page leaves an
    /// invisible blank backing record for the next launch, not an immortal tab.
    pub fn close_browser_tab(&mut self, tab_id: u64) -> Option<BrowserTabCloseOutcome> {
        let pos = self.browser_tabs.iter().position(|t| t.id == tab_id)?;
        let was_active = self.active_browser_tab_id == tab_id;
        let was_selected = self.active_dock_tab() == Some(DockTab::Page(tab_id));
        let dock_index = self
            .drawer_tab_order
            .iter()
            .position(|x| *x == DockTab::Page(tab_id));
        if let Some(i) = dock_index {
            self.drawer_tab_order.remove(i);
        }
        self.browser_tabs.remove(pos);
        let last = self.browser_tabs.is_empty();
        if last {
            let blank = self.fresh_browser_tab();
            self.active_browser_tab_id = blank.id;
            self.browser_tabs.push(blank);
        } else if was_active {
            self.active_browser_tab_id = self.browser_tabs[pos.min(self.browser_tabs.len() - 1)].id;
        }
        if was_active {
            self.browser_error = None;
            self.sync_active_browser_tab_mirrors();
        }
        if was_selected {
            self.select_dock_neighbor(dock_index.unwrap_or(0));
        } else {
            self.remember_tool_strip();
        }
        let next_active_id = self.active_browser_tab_id;
        if last {
            Some(BrowserTabCloseOutcome::ReplacedWithBlank {
                closed_id: tab_id,
                new_tab_id: next_active_id,
            })
        } else {
            Some(BrowserTabCloseOutcome::Closed {
                closed_id: tab_id,
                next_active_id,
                switched: was_active,
            })
        }
    }

    /// Reveal a tool without collapsing the pane or duplicating its tab.
    pub fn open_drawer(&mut self, tab: WorkDrawerTab) {
        self.drawer_open = true;
        self.context_inspector_open = false;
        self.set_drawer_tab(tab);
    }

    /// Presentation-only, never a native maximize or a write to layout preferences.
    pub fn drawer_is_maximized(&self) -> bool {
        self.drawer_open && self.drawer_maximized
    }

    /// Toggle preview for an open pane. Returns whether the command changed the view.
    pub fn toggle_drawer_maximized(&mut self) -> bool {
        if !self.drawer_open {
            return false;
        }
        self.drawer_maximized = !self.drawer_maximized;
        true
    }

    /// Hide the whole dock; the open tools and selection survive.
    pub fn close_drawer(&mut self) {
        self.file_revision = self.file_revision.wrapping_add(1);
        self.drawer_open = false;
        self.drawer_maximized = false;
        self.worktree_panel_open = false;
    }

    fn remember_tool_strip(&mut self) {
        if let Some(id) = self.active_session_id.clone() {
            self.session_drawer_tabs.insert(id.clone(), self.drawer_tab);
            self.session_open_tools
                .insert(id, self.drawer_tab_order.clone());
        }
    }

    fn restore_tool_strip(&mut self, owner: Option<&SessionId>) {
        let archived = owner.and_then(|id| self.browser_archive.get(id));
        self.drawer_tab = owner
            .and_then(|id| self.session_drawer_tabs.get(id).copied())
            .or_else(|| archived.map(|s| s.drawer))
            .unwrap_or_default();
        self.drawer_tab_order = owner
            .and_then(|id| self.session_open_tools.get(id).cloned())
            .or_else(|| archived.map(|s| s.restored_dock_order(&self.browser_tabs)))
            .unwrap_or_default();
        if let Some(entry) = self.active_dock_tab() {
            self.ensure_dock_entry(entry);
        }
    }

    /// The browser remains a content mode for native webview ownership; each
    /// webpage, rather than the mode, owns a tab in the shared header.
    pub fn active_dock_tab(&self) -> Option<DockTab> {
        match self.drawer_tab {
            WorkDrawerTab::Home => None,
            WorkDrawerTab::Browser => Some(DockTab::Page(self.active_browser_tab_id)),
            tool => Some(DockTab::Tool(tool)),
        }
    }

    fn ensure_dock_entry(&mut self, entry: DockTab) {
        if !self.drawer_tab_order.contains(&entry) {
            self.drawer_tab_order.push(entry);
        }
    }

    pub fn set_drawer_tab(&mut self, tab: WorkDrawerTab) {
        match tab {
            WorkDrawerTab::Home => (),
            WorkDrawerTab::Browser => {
                self.ensure_dock_entry(DockTab::Page(self.active_browser_tab_id))
            }
            tool => self.ensure_dock_entry(DockTab::Tool(tool)),
        }
        if self.drawer_tab != tab {
            self.file_revision = self.file_revision.wrapping_add(1);
            if tab == WorkDrawerTab::Worktree {
                self.worktree_merge_feedback = None;
            }
        }
        self.drawer_tab = tab;
        self.remember_tool_strip();
        self.sync_worktree_panel_flag();
    }

    fn select_dock_neighbor(&mut self, index: usize) {
        match self
            .drawer_tab_order
            .get(index)
            .or_else(|| self.drawer_tab_order.last())
            .copied()
        {
            Some(DockTab::Page(id)) => {
                self.select_browser_tab(id);
                self.set_drawer_tab(WorkDrawerTab::Browser);
            }
            Some(DockTab::Tool(tool)) => self.set_drawer_tab(tool),
            None => {
                self.set_drawer_tab(WorkDrawerTab::Home);
                self.drawer_open = false;
                self.drawer_maximized = false;
                self.sync_worktree_panel_flag();
            }
        }
    }

    /// Closing a background tool does not navigate; final close shows the launcher.
    pub fn close_drawer_tab(&mut self, tab: WorkDrawerTab) -> bool {
        let Some(index) = self
            .drawer_tab_order
            .iter()
            .position(|t| *t == DockTab::Tool(tab))
        else {
            return false;
        };
        self.drawer_tab_order.remove(index);
        if self.drawer_tab == tab {
            self.select_dock_neighbor(index);
        } else {
            self.remember_tool_strip();
        }
        true
    }

    /// Move an actual tab across any mixture of tools and webpages.
    pub fn move_dock_tab(&mut self, tab: DockTab, delta: isize) -> bool {
        let Some(pos) = self.drawer_tab_order.iter().position(|t| *t == tab) else {
            return false;
        };
        let Some(dest) = pos
            .checked_add_signed(delta)
            .filter(|&i| i < self.drawer_tab_order.len() && i != pos)
        else {
            return false;
        };
        self.drawer_tab_order.remove(pos);
        self.drawer_tab_order.insert(dest, tab);
        self.remember_tool_strip();
        true
    }

    /// Restores the remembered right-drawer tab, open state, and proportional width for
    /// `session_id` when available.
    pub fn restore_session_drawer_tab(&mut self, session_id: &SessionId) {
        self.restore_tool_strip(Some(session_id));
        let archived_layout = self
            .browser_archive
            .get(session_id)
            .map(|snap| (snap.drawer_open, snap.drawer_width_ratio));
        let has_saved_layout = if let Some(saved) = self
            .settings
            .session_drawer_layouts
            .get(session_id.as_str())
            .copied()
        {
            self.sidebar_collapsed = saved.sidebar_collapsed;
            self.drawer_open = saved.open;
            self.drawer_width_ratio = Some(saved.width_ratio.clamp(0.15, 0.85));
            true
        } else {
            self.sidebar_collapsed = false;
            self.drawer_open = false;
            self.drawer_width_ratio = self
                .settings
                .drawer_width_ratio
                .map(|r| r.clamp(0.15, 0.85));
            false
        };
        // Only fall back to the browser archive when `settings.session_drawer_layouts`
        // has no authoritative entry for this session, so a fresh toggle or resize drag
        // is never overwritten by an older archive snapshot.
        if !has_saved_layout && let Some((open, ratio)) = archived_layout {
            if let Some(open) = open {
                self.drawer_open = open;
            }
            if let Some(ratio) = ratio {
                self.drawer_width_ratio = Some(ratio);
            }
            if open.is_some() || ratio.is_some() {
                let ratio = self.drawer_width_ratio.unwrap_or(0.32).clamp(0.15, 0.85);
                self.settings.session_drawer_layouts.insert(
                    session_id.as_str().to_owned(),
                    quench_core::SessionDrawerLayout {
                        sidebar_collapsed: self.sidebar_collapsed,
                        open: self.drawer_open,
                        width_ratio: ratio,
                    },
                );
            }
        }
        self.restore_preview_tabs_for(session_id);
        if !self.drawer_open {
            self.drawer_maximized = false;
        }
        self.sync_worktree_panel_flag();
    }

    fn clear_preview_buffer(&mut self) {
        self.preview_revision = self.preview_revision.wrapping_add(1);
        self.preview_highlight_line = None;
        self.preview_path = None;
        self.preview = None;
        self.preview_scope = None;
        self.preview_tabs.clear();
        self.preview_capacity_reached = false;
    }

    fn remember_preview_tabs(&mut self) {
        if let Some(id) = self
            .active_session_id
            .clone()
            .filter(|sid| self.session_meta(sid).is_some())
        {
            if self.preview_tabs.is_empty() {
                self.session_preview_tabs.remove(&id);
            } else {
                self.session_preview_tabs
                    .insert(id, (self.preview_tabs.clone(), self.preview_path.clone()));
            }
        }
    }

    fn restore_preview_tabs_for(&mut self, session_id: &SessionId) {
        let restored = self
            .session_preview_tabs
            .get(session_id)
            .cloned()
            .or_else(|| {
                self.browser_archive
                    .get(session_id)
                    .map(|snap| (snap.preview_tabs.clone(), snap.active_preview.clone()))
            });
        let Some((tabs, active)) = restored else {
            return;
        };
        let mut clean = Vec::new();
        for path in tabs {
            if clean.len() >= MAX_PREVIEW_TABS {
                break;
            }
            if let Some(p) = crate::browser_workspace::sanitize_preview_path(&path)
                && !clean.contains(&p)
            {
                clean.push(p);
            }
        }
        if clean.is_empty() {
            return;
        }
        let chosen = active
            .and_then(|p| crate::browser_workspace::sanitize_preview_path(&p))
            .filter(|p| clean.contains(p))
            .or_else(|| clean.last().cloned());
        self.preview_tabs = clean;
        self.preview_path = chosen;
        self.preview = None;
        self.preview_scope = Some(self.current_preview_scope());
        self.preview_capacity_reached = false;
    }

    fn current_preview_scope(&self) -> PreviewScope {
        PreviewScope {
            owner: self.active_session_id.clone(),
            workspace: self.active_workspace_path(),
        }
    }

    /// Drop stale paths and loaded contents if the same session moved to a different root.
    pub(crate) fn sync_preview_scope(&mut self) -> bool {
        let changed = self
            .preview_scope
            .as_ref()
            .is_some_and(|scope| *scope != self.current_preview_scope());
        if changed {
            self.close_preview();
            self.workspace_tree_files.clear();
            self.workspace_tree_files_shared = std::sync::Arc::from([]);
            self.collapsed_tree_dirs.clear();
        }
        changed
    }

    /// Open a path in the active read-only pane; tabs exist only with a valid session.
    pub fn open_preview(&mut self, path: impl Into<String>) -> Option<BridgeCommand> {
        self.sync_preview_scope();
        let path = path.into();
        let scope = self.current_preview_scope();
        if scope
            .owner
            .as_ref()
            .is_some_and(|id| self.session_meta(id).is_some())
            && !self.preview_tabs.contains(&path)
        {
            if self.preview_tabs.len() == MAX_PREVIEW_TABS {
                self.preview_capacity_reached = true;
                return None;
            }
            self.preview_tabs.push(path.clone());
        }
        self.preview_capacity_reached = false;
        let cmd = self.load_preview(path, scope);
        self.remember_preview_tabs();
        Some(cmd)
    }

    fn load_preview(&mut self, path: String, scope: PreviewScope) -> BridgeCommand {
        self.preview_revision = self.preview_revision.wrapping_add(1);
        self.preview_highlight_line = None;
        self.preview_scope = Some(scope.clone());
        self.preview_path = Some(path.clone());
        self.preview = Some(PreviewState::Loading);
        self.open_drawer(WorkDrawerTab::Files);
        BridgeCommand::PreviewWorkspaceFile {
            owner: scope.owner,
            revision: self.preview_revision,
            workspace: scope.workspace,
            path,
        }
    }

    /// Re-read an already-open tab without caching another file body.
    pub(crate) fn select_preview_tab(&mut self, path: &str) -> Option<BridgeCommand> {
        self.sync_preview_scope();
        if !self.preview_tabs.iter().any(|tab| tab == path) {
            return None;
        }
        self.preview_capacity_reached = false;
        let cmd = self.load_preview(path.to_owned(), self.current_preview_scope());
        self.remember_preview_tabs();
        Some(cmd)
    }

    /// Close a tab; preserve the active file on unrelated closes and choose a neighbour otherwise.
    pub(crate) fn close_preview_tab(&mut self, path: &str) -> Option<BridgeCommand> {
        self.sync_preview_scope();
        let index = self.preview_tabs.iter().position(|tab| tab == path)?;
        self.preview_tabs.remove(index);
        self.preview_capacity_reached = false;
        if self.preview_path.as_deref() != Some(path) {
            self.remember_preview_tabs();
            return None;
        }
        if self.preview_tabs.is_empty() {
            self.close_preview();
            None
        } else {
            let next = self.preview_tabs[index.min(self.preview_tabs.len() - 1)].clone();
            let cmd = self.load_preview(next, self.current_preview_scope());
            self.remember_preview_tabs();
            Some(cmd)
        }
    }

    /// Drops the scoped preview and returns the Files tab to the file tree.
    pub fn close_preview(&mut self) {
        self.clear_preview_buffer();
        self.remember_preview_tabs();
    }

    /// Toggles Markdown preview between rendered `TextView::markdown` and raw source lines.
    pub fn toggle_preview_markdown_rendered(&mut self) {
        self.preview_markdown_rendered = !self.preview_markdown_rendered;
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
        self.open_drawer(WorkDrawerTab::Worktree);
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
        self.set_search_query(String::new());
        if self.search_open {
            self.close_transient_overlays();
            self.settings_open = false;
            self.close_shortcuts();
        }
    }

    /// Closes the Search & Command Palette modal.
    pub fn close_search(&mut self) {
        self.search_open = false;
        self.set_search_query(String::new());
    }

    /// Replaces the orphan-worktree list pushed by the bridge.
    ///
    /// A confirmation prompt whose worktree vanished from the list is dropped: the action it
    /// guarded can no longer be retried.
    pub fn set_orphans(&mut self, orphans: Vec<WorktreeRecord>) {
        let prompt_still_listed = self.orphan_cleanup_prompt.as_ref().is_none_or(|prompt| {
            orphans
                .iter()
                .any(|record| record.short_id == prompt.short_id)
        });
        if !prompt_still_listed {
            self.orphan_cleanup_prompt = None;
        }
        self.orphan_worktrees = orphans;
    }

    /// Records that removing one orphan needs a forced second confirmation.
    pub fn set_orphan_cleanup_prompt(&mut self, prompt: OrphanCleanupPrompt) {
        self.orphan_cleanup_prompt = Some(prompt);
    }

    /// Opens or closes the `F1` keyboard-shortcut cheat sheet.
    pub fn toggle_shortcuts(&mut self) {
        self.shortcuts_open = !self.shortcuts_open;
        if self.shortcuts_open {
            self.settings_open = false;
            self.close_search();
            self.close_transient_overlays();
        }
    }

    /// Closes the keyboard-shortcut cheat sheet.
    pub fn close_shortcuts(&mut self) {
        self.shortcuts_open = false;
    }

    /// Updates the search palette filter query.
    pub fn set_search_query(&mut self, query: impl Into<String>) {
        self.search_query = query.into();
        self.selection = None;
        self.file_hits.clear();
        self.transcript_hits.clear();
        self.search_revision = self.search_revision.wrapping_add(1);
    }

    /// Clear old results and prepare a bounded lookup for the bridge.
    pub fn refresh_file_hits(&mut self, root: &Path) -> Option<BridgeCommand> {
        self.file_hits.clear();
        let query = self.search_query.trim();
        (query.chars().count() >= FILE_HIT_MIN_QUERY_CHARS).then(|| BridgeCommand::SearchFiles {
            workspace: root.to_owned(),
            query: query.to_owned(),
            revision: self.search_revision,
        })
    }

    /// Prepares a full-text transcript search command for the active `Ctrl+K` query.
    pub fn refresh_transcript_hits(&mut self) -> Option<BridgeCommand> {
        self.transcript_hits.clear();
        let query = self.search_query.trim();
        (query.chars().count() >= FILE_HIT_MIN_QUERY_CHARS).then(|| {
            BridgeCommand::SearchTranscripts {
                query: query.to_owned(),
                revision: self.search_revision,
            }
        })
    }

    /// Toggles collapsed state of one folder path in the right-drawer workspace file tree.
    pub fn toggle_tree_dir(&mut self, dir: &str) {
        if !self.collapsed_tree_dirs.remove(dir) {
            self.collapsed_tree_dirs.insert(dir.to_string());
        }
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

    /// Filters built-in palette commands matching `query` (English fallback).
    pub fn filter_commands(query: &str, worktree_available: bool) -> Vec<CommandItem> {
        Self::filter_commands_for_locale(Locale::En, query, worktree_available)
    }

    /// Filters localized built-in palette commands matching `query`.
    pub fn filter_commands_for_locale(
        locale: Locale,
        query: &str,
        worktree_available: bool,
    ) -> Vec<CommandItem> {
        let needle = query.trim().to_ascii_lowercase();
        let zh = |en: &'static str, cn: &'static str, tw: &'static str| match locale {
            Locale::ZhCn => cn,
            Locale::ZhTw => tw,
            _ => en,
        };
        let all = [
            (
                CommandItem {
                    action: CommandAction::NewChat,
                    label: t(locale, TextKey::CmdNewChat),
                    shortcut: "Ctrl+N",
                    enabled: true,
                },
                "new chat session",
            ),
            (
                CommandItem {
                    action: CommandAction::NewWorktree,
                    label: t(locale, TextKey::CmdNewWorktree),
                    shortcut: "",
                    enabled: worktree_available,
                },
                "new worktree branch",
            ),
            (
                CommandItem {
                    action: CommandAction::OpenFolder,
                    label: zh(
                        "Open workspace folder",
                        "打开工作区文件夹",
                        "開啟工作區資料夾",
                    ),
                    shortcut: "",
                    enabled: true,
                },
                "open folder explorer finder reveal",
            ),
            (
                CommandItem {
                    action: CommandAction::OpenInEditor,
                    label: zh(
                        "Open workspace in editor",
                        "在编辑器中打开工作区",
                        "在編輯器中開啟工作區",
                    ),
                    shortcut: "",
                    enabled: true,
                },
                "open editor vscode cursor zed",
            ),
            (
                CommandItem {
                    action: CommandAction::OpenInTerminal,
                    label: zh(
                        "Open workspace in terminal",
                        "在终端中打开工作区",
                        "在終端機中開啟工作區",
                    ),
                    shortcut: "",
                    enabled: true,
                },
                "open terminal shell powershell",
            ),
            (
                CommandItem {
                    action: CommandAction::CopyWorkspacePath,
                    label: zh("Copy workspace path", "复制工作区路径", "複製工作區路徑"),
                    shortcut: "",
                    enabled: true,
                },
                "copy workspace path",
            ),
            (
                CommandItem {
                    action: CommandAction::ToggleSidebar,
                    label: t(locale, TextKey::CmdToggleSidebar),
                    shortcut: "Ctrl+B",
                    enabled: true,
                },
                "toggle sidebar",
            ),
            (
                CommandItem {
                    action: CommandAction::ToggleDrawer,
                    label: t(locale, TextKey::CmdToggleDrawer),
                    shortcut: "Ctrl+J",
                    enabled: true,
                },
                "toggle drawer files review worktree",
            ),
            (
                CommandItem {
                    action: CommandAction::CompactContext,
                    label: t(locale, TextKey::CmdCompact),
                    shortcut: "",
                    enabled: true,
                },
                "compact context",
            ),
            (
                CommandItem {
                    action: CommandAction::ExportMarkdown,
                    label: t(locale, TextKey::CmdExportMarkdown),
                    shortcut: "",
                    enabled: true,
                },
                "export markdown transcript",
            ),
            (
                CommandItem {
                    action: CommandAction::ToggleTheme,
                    label: t(locale, TextKey::CmdToggleTheme),
                    shortcut: "",
                    enabled: true,
                },
                "toggle theme dark light",
            ),
            (
                CommandItem {
                    action: CommandAction::ToggleShortcuts,
                    label: zh("Keyboard shortcuts", "快捷键一览", "快速鍵一覽"),
                    shortcut: "F1",
                    enabled: true,
                },
                "keyboard shortcuts keybindings help",
            ),
            (
                CommandItem {
                    action: CommandAction::OpenSettings,
                    label: t(locale, TextKey::CmdOpenSettings),
                    shortcut: "Ctrl+,",
                    enabled: true,
                },
                "open settings preferences",
            ),
        ];
        all.into_iter()
            .filter(|(cmd, keywords)| {
                needle.is_empty()
                    || cmd.label.to_ascii_lowercase().contains(&needle)
                    || keywords.contains(&needle)
            })
            .map(|(cmd, _)| cmd)
            .collect()
    }

    /// Toggles the top-right Context Usage Inspector popover.
    pub fn toggle_context_inspector(&mut self) {
        let next = !self.context_inspector_open;
        self.close_all_composer_popovers();
        self.context_inspector_open = next;
        if self.context_inspector_open {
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

    /// An actual exit stops the bridge and all its sessions, not just the visible one.
    pub(crate) fn exit_interrupts_tasks(&self) -> bool {
        self.states.values().any(AppState::is_busy)
            || self.background_tasks.iter().any(|task| task.running)
            || !self.owned_scheduled_sessions.is_empty()
    }

    /// Returns an O(1) shared snapshot of `workspace_tree_files` for rendering.
    pub(crate) fn workspace_tree_files_arc(&self) -> std::sync::Arc<[String]> {
        if self.workspace_tree_files.is_empty() {
            return std::sync::Arc::from([]);
        }
        if self.workspace_tree_files_shared.len() == self.workspace_tree_files.len() {
            return self.workspace_tree_files_shared.clone();
        }
        std::sync::Arc::from(self.workspace_tree_files.as_slice())
    }

    /// Capacity of the model actually used by this session (or the selected default on welcome).
    pub(crate) fn displayed_context_window(&self) -> u32 {
        self.active_state()
            .map_or(self.active_context_window_tokens, |s| {
                s.context_window_tokens
            })
    }

    /// Show why the effective window can be smaller than this exact model's requested window.
    pub(crate) fn larger_configured_context_budget(&self) -> Option<u32> {
        let profile = self.composer_settings().active_profile()?;
        let model = self
            .active_state()
            .map_or(profile.model.as_str(), |s| s.model.as_str());
        let budget = self
            .settings
            .provider_model_override(&profile.id, model)
            .and_then(|manual| manual.context_window_tokens)?;
        (budget > self.displayed_context_window()).then_some(budget)
    }

    /// Historical projection starts without live settings. Bind its exact model at installation,
    /// not while replaying records on the worker, where settings may have since changed.
    fn hydrate_session_budget(&self, state: &mut AppState, meta: Option<&SessionMeta>) {
        state.locale = self.locale;
        let choice = meta.and_then(|m| {
            quench_core::session_model::SessionModel::resolve(
                &self.settings,
                m.model_selection.as_ref(),
                &m.model,
            )
        });
        let profile = choice
            .as_ref()
            .and_then(|c| self.settings.profiles.iter().find(|p| p.id == c.profile_id));
        let model = choice
            .filter(|_| meta.is_some_and(|m| m.model_selection.is_some()))
            .map_or_else(|| state.model.clone(), |c| c.model);
        let budget = profile
            .or_else(|| self.settings.active_profile())
            .map_or(self.active_context_window_tokens, |p| {
                self.settings.resolved_model_context_window(p, &model)
            });
        state.configure_next_model(model, budget);
    }

    /// Usage ratio of the active session's context window.
    pub fn active_context_usage_ratio(&self) -> f32 {
        self.active_state()
            .map_or(0.0, AppState::context_usage_ratio)
    }

    /// Automatic compaction thresholds from the current model's effective window and ACP setting.
    pub fn active_context_compaction_policy(
        &self,
    ) -> quench_core::compaction::ContextCompactionPolicy {
        self.settings
            .context_compaction_policy_for_window(self.displayed_context_window())
    }

    /// Applies persisted appearance & operating mode preferences from `self.settings`.
    fn apply_settings_preferences(&mut self) {
        if self.settings.theme.is_some() {
            self.ui_style = UiStyle::from_setting(
                self.settings.ui_style.as_deref(),
                self.settings.theme.as_deref(),
            );
            self.theme_mode = UiThemeMode::from_setting(self.settings.theme.as_deref());
        }
        let language_setting = LanguageSetting::from_setting(self.settings.language.as_deref());
        self.language_setting = language_setting;
        self.locale = language_setting.resolve();
        self.font_scale = FontScale::from_setting(self.settings.font_scale.as_deref());
        self.restore_session_execution_settings();
        self.restore_composer_model();
        self.show_thinking = self.settings.show_thinking.unwrap_or(true);
    }

    pub(crate) fn needs_session_model_choice(&self) -> bool {
        self.active_meta()
            .and_then(|m| m.model_selection.as_ref())
            .is_some_and(|s| !s.available(&self.settings))
    }

    pub(crate) fn composer_settings(&self) -> &AppSettings {
        self.composer_model_settings
            .as_ref()
            .unwrap_or(&self.settings)
    }

    fn restore_composer_model(&mut self) {
        let choice = self.active_meta().and_then(|meta| {
            quench_core::session_model::SessionModel::resolve(
                &self.settings,
                meta.model_selection.as_ref(),
                &meta.model,
            )
        });
        self.thinking_level = choice
            .as_ref()
            .map(|c| c.thinking_level)
            .unwrap_or_else(|| {
                self.settings
                    .active_profile()
                    .map_or(self.settings.thinking_level, |p| {
                        self.settings.resolved_model_default_thinking(p, &p.model)
                    })
            });
        self.composer_model_settings = choice.map(|c| c.project(&self.settings));
    }

    /// Update global defaults for future chats; recalculate each existing chat independently.
    fn apply_settings_budget(&mut self) {
        let Some(profile) = self.settings.active_profile().cloned() else {
            return;
        };
        self.default_model = profile.model.clone();
        let context_window = self
            .settings
            .resolved_model_context_window(&profile, &profile.model);
        self.active_context_window_tokens = context_window;
        for (id, state) in &mut self.states {
            // The bridge keeps an in-flight automation's captured configuration.
            if self.owned_scheduled_sessions.contains(id.as_str()) {
                continue;
            }
            let choice = self
                .sessions
                .iter()
                .find(|meta| &meta.id == id)
                .and_then(|meta| {
                    quench_core::session_model::SessionModel::resolve(
                        &self.settings,
                        meta.model_selection.as_ref(),
                        &meta.model,
                    )
                });
            let selected = choice
                .as_ref()
                .and_then(|c| self.settings.profiles.iter().find(|p| p.id == c.profile_id))
                .unwrap_or(&profile);
            let model = choice.map_or_else(|| selected.model.clone(), |c| c.model);
            let budget = self
                .settings
                .resolved_model_context_window(selected, &model);
            state.configure_next_model(model, budget);
            state.locale = self.locale;
        }
    }

    /// Sidebar badge of one session.
    pub fn session_status(&self, id: &SessionId) -> SidebarStatus {
        self.session_status_from_state(id, || {
            self.session_meta(id)
                .is_some_and(|m| m.completion_receipt.unread)
        })
    }
    /// Rendering a known row must not scan the whole session index.
    pub(crate) fn session_status_for_meta(&self, meta: &SessionMeta) -> SidebarStatus {
        self.session_status_from_state(&meta.id, || meta.completion_receipt.unread)
    }
    fn session_status_from_state(
        &self,
        id: &SessionId,
        unread: impl FnOnce() -> bool,
    ) -> SidebarStatus {
        let settled = || {
            if unread() {
                SidebarStatus::Completed
            } else {
                SidebarStatus::Idle
            }
        };
        let Some(state) = self.states.get(id) else {
            return settled();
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
            settled()
        }
    }

    /// Makes `id` the session on screen and asks the bridge to open (resume) it.
    ///
    /// Opening is idempotent on the bridge side and also restarts the runtime of a closed
    /// session, so a freshly selected session can accept commands immediately.
    pub fn select_session(&mut self, id: &SessionId) -> Option<BridgeCommand> {
        self.session_meta(id)?;
        self.activate(Some(id.clone()));
        self.renaming_session = None;
        self.dirty_delete_prompt = None;
        self.history_cursor = None;
        self.clear_mentions();
        self.close_all_composer_popovers();
        if let Some(index) = self
            .browsed_transcripts
            .iter()
            .position(|(cached, _)| cached == id)
        {
            let recent = self.browsed_transcripts.remove(index);
            self.browsed_transcripts.push(recent);
        }
        Some(BridgeCommand::OpenSession {
            session_id: id.clone(),
        })
    }

    pub(crate) fn install_browsed_transcript(
        &mut self,
        id: SessionId,
        mut state: AppState,
        estimated_bytes: usize,
    ) -> Option<AppState> {
        if self.active_session_id.as_ref() != Some(&id)
            || self.session_meta(&id).is_none()
            || self.states.contains_key(&id)
        {
            return Some(state);
        }
        let meta = self.session_meta(&id);
        if let Some(choice) = meta.and_then(|m| {
            quench_core::session_model::SessionModel::resolve(
                &self.settings,
                m.model_selection.as_ref(),
                &m.model,
            )
        }) {
            state.model = choice.model;
        }
        self.hydrate_session_budget(&mut state, meta);
        if let Some(snapshot) = self.parked_disclosures.remove(&id) {
            state.restore_disclosures(snapshot);
        }
        self.states.insert(id.clone(), state);
        self.browsed_transcripts.push((id, estimated_bytes));
        None
    }

    /// Keep a small, weighted LRU of disposable saved transcripts. The visible history
    /// is never truncated, even if a single active session exceeds the warm-cache budget.
    pub(crate) fn prune_browsed_transcripts(&mut self) -> Vec<AppState> {
        const MAX_BROWSED_SESSIONS: usize = 8;
        // Leave room for a 50,000-turn history and the other conversation
        // being compared. A single oversized active transcript is exempt,
        // but cannot crowd out the bounded cache once it is left.
        const MAX_BROWSED_BYTES: usize = 96 * 1024 * 1024;
        let mut retired = Vec::new();
        while self.browsed_transcripts.len() > MAX_BROWSED_SESSIONS
            || self
                .browsed_transcripts
                .iter()
                .map(|(_, bytes)| *bytes)
                .fold(0usize, usize::saturating_add)
                > MAX_BROWSED_BYTES
        {
            let Some(index) = self.browsed_transcripts.iter().position(|(id, _)| {
                self.active_session_id.as_ref() != Some(id)
                    && self
                        .states
                        .get(id)
                        .is_none_or(|state| !state.is_busy() && state.pending_approval.is_none())
            }) else {
                break;
            };
            let (id, _) = self.browsed_transcripts.remove(index);
            if let Some(state) = self.states.remove(&id) {
                let snapshot = state.capture_disclosures();
                if !snapshot.pins.is_empty() || snapshot.reveal.is_some() {
                    self.parked_disclosures.insert(id, snapshot);
                }
                retired.push(state);
            }
        }
        retired
    }

    fn keep_live_transcript(&mut self, id: &SessionId) {
        self.browsed_transcripts.retain(|(cached, _)| cached != id);
    }

    /// Reduces one bridge event, keeping background sessions out of the active timeline.
    pub fn apply_bridge_event(&mut self, event: BridgeEvent) -> WorkbenchEffect {
        let is_exec_saved = matches!(&event, BridgeEvent::SessionExecutionSaved { .. });
        if let BridgeEvent::SessionExecutionSaved { meta } = &event
            && self.queue_waited_for_execution_save(meta)
        {
            self.queued_permission_holds.remove(&meta.id);
        }
        match event {
            BridgeEvent::BrowserScoped {
                owner,
                epoch,
                event,
            } => {
                if owner == self.active_session_id && epoch == self.browser_epoch {
                    return self.apply_bridge_event(*event);
                }
                WorkbenchEffect::NONE
            }
            BridgeEvent::BrowserStarted { hwnd } => {
                self.browser_host_hwnd = hwnd;
                if hwnd == 0 {
                    for tab in &mut self.browser_tabs {
                        tab.restore_pending =
                            tab.url.as_deref().is_some_and(|url| url != "about:blank");
                    }
                }
                if !self.browser_retry_blocked()
                    && !self
                        .active_browser_tab()
                        .is_some_and(|tab| tab.restore_blocked)
                {
                    self.browser_error = None;
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::BrowserReveal => {
                self.open_drawer(WorkDrawerTab::Browser);
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::BrowserState {
                tab_id,
                address,
                can_go_back,
                can_go_forward,
            } => {
                if let Some(tab) = self.browser_tab_mut(tab_id) {
                    if let Some(address) = address {
                        if address == "about:blank" {
                            // Cold materialization may report its initial blank document.
                            // Do not replace the last archived URL until a real commit.
                            if !tab.restore_pending && !tab.restore_blocked {
                                tab.url = None;
                                tab.title = None;
                            }
                        } else {
                            tab.url = Some(address);
                            tab.restore_pending = false;
                            tab.restore_blocked = false;
                        }
                    }
                    tab.can_go_back = can_go_back;
                    tab.can_go_forward = can_go_forward;
                }
                if tab_id == self.active_browser_tab_id {
                    self.sync_active_browser_tab_mirrors();
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::BrowserLoading { tab_id, loading } => {
                if let Some(tab) = self.browser_tab_mut(tab_id) {
                    tab.loading = loading;
                    if loading && !tab.address_rejected {
                        tab.error = None;
                    }
                }
                if tab_id == self.active_browser_tab_id {
                    self.sync_active_browser_tab_mirrors();
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::BrowserTitle { tab_id, title } => {
                let trimmed = title.trim();
                let next_title =
                    (!trimmed.is_empty() && trimmed != "about:blank").then(|| trimmed.to_owned());
                if let Some(tab) = self.browser_tab_mut(tab_id)
                    && !tab.restore_pending
                    && !tab.restore_blocked
                {
                    tab.title = next_title;
                }
                if tab_id == self.active_browser_tab_id {
                    self.sync_active_browser_tab_mirrors();
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::BrowserNewTabRequested { .. } => WorkbenchEffect::REPAINT,
            BridgeEvent::BrowserFailed { tab_id, message } => {
                // The tool receives its own reply through ToolCallFinished. Native events have
                // no call ID and may come from a manual or background tab; never manufacture
                // chat rows for them. Repeated notifications replace one tab-local diagnostic.
                let id = tab_id.unwrap_or(self.active_browser_tab_id);
                if let Some(tab) = self.browser_tab_mut(id) {
                    tab.loading = false;
                    if !tab.address_rejected {
                        tab.error = Some(message);
                    }
                    if id == self.active_browser_tab_id {
                        self.sync_active_browser_tab_mirrors();
                    }
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::DesktopSessionsLoaded { mut sessions, .. } => {
                // A user can open/create a session while the startup snapshot is in transit.
                // The startup list must never clear their newer navigation.
                if let Some(meta) = self.active_meta() {
                    if let Some(stale) = sessions.iter_mut().find(|m| m.id == meta.id) {
                        *stale = meta.clone();
                    } else {
                        sessions.push(meta.clone());
                    }
                }
                self.apply_bridge_event(BridgeEvent::SessionsLoaded { sessions })
            }
            BridgeEvent::SessionsLoaded { mut sessions } => {
                for m in &mut sessions {
                    if let Some(current) = self.session_meta(&m.id) {
                        m.preserve_newer_model(current);
                    }
                }
                self.sessions = sessions;
                self.touch_index();
                if let Some(id) = self.active_session_id.clone() {
                    self.update_completion_receipt(&id, false);
                }
                self.restore_session_execution_settings();
                self.restore_composer_model();
                if let Some(active) = self.active_session_id.clone()
                    && self.session_meta(&active).is_none()
                {
                    self.activate(None);
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::SessionCreated { meta } => {
                let id = meta.id.clone();
                self.upsert_meta(meta);
                self.activate(Some(id));
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::SessionPreview { .. } | BridgeEvent::DesktopSessionReused { .. } => {
                WorkbenchEffect::NONE
            }
            BridgeEvent::RuntimeHistoryPrepared {
                session_id,
                mut state,
            } => {
                if self.states.contains_key(&session_id) || self.session_meta(&session_id).is_none()
                {
                    return WorkbenchEffect::NONE;
                }
                self.hydrate_session_budget(&mut state, self.session_meta(&session_id));
                if let Some(snapshot) = self.parked_disclosures.remove(&session_id) {
                    state.restore_disclosures(snapshot);
                }
                let active = self.active_session_id.as_ref() == Some(&session_id);
                self.states.insert(session_id, *state);
                if active {
                    WorkbenchEffect::RESET
                } else {
                    WorkbenchEffect::REPAINT
                }
            }
            BridgeEvent::SessionOpened { mut meta, records } => {
                if let Some(current) = self.session_meta(&meta.id) {
                    meta.preserve_newer_model(current);
                }
                self.keep_live_transcript(&meta.id);
                if self.states.get(&meta.id).is_some_and(AppState::is_busy) {
                    return WorkbenchEffect::REPAINT;
                }
                let mut state = AppState::from_meta_and_records(&meta, &records);
                // Reopening within this process can race an active or just-settled detached worker.
                // Disk-only recovery remains unconfirmed; actual in-process events win over it.
                if let Some(live) = self.states.get(&meta.id) {
                    state.preserve_open_checklist(live);
                    state.restore_disclosures(live.capture_disclosures());
                    for (turn, jobs) in &live.work_runs {
                        for job in jobs {
                            state.apply_work(*turn, job.clone());
                        }
                    }
                    state.work_generation_seen = live.work_generation_seen.clone();
                } else if let Some(snapshot) = self.parked_disclosures.remove(&meta.id) {
                    state.restore_disclosures(snapshot);
                }
                self.hydrate_session_budget(&mut state, Some(&meta));
                let activate = self
                    .active_session_id
                    .as_ref()
                    .is_none_or(|active| active == &meta.id);
                self.states.insert(meta.id.clone(), state);
                self.upsert_meta(meta.clone());
                if activate {
                    self.activate(Some(meta.id));
                    self.restore_session_execution_settings();
                    self.restore_composer_model();
                    WorkbenchEffect::RESET
                } else {
                    WorkbenchEffect::REPAINT
                }
            }
            BridgeEvent::ManualRetryAborted { .. } => WorkbenchEffect::NONE,
            BridgeEvent::ManualContinuationSettled {
                session_id,
                ticket,
                delivered,
            } => {
                if !self
                    .pending_continuations
                    .get(&session_id)
                    .is_some_and(|pending| pending.ticket == ticket)
                {
                    return WorkbenchEffect::NONE;
                }
                if !delivered {
                    self.pending_continuations.remove(&session_id);
                    return WorkbenchEffect::REPAINT;
                }
                let appended = self.record_continuation(&session_id);
                // Keep the send gate until Thinking arrives, even if the bridge receipt arrives first.
                session_effect(
                    self.active_session_id.as_ref() == Some(&session_id),
                    if appended {
                        ReduceEffect::APPENDED
                    } else {
                        ReduceEffect::REPAINT
                    },
                )
            }
            BridgeEvent::TurnRewound {
                session_id,
                meta,
                records,
                snapshots,
                ..
            } => {
                self.keep_live_transcript(&session_id);
                let snapshot = self
                    .states
                    .get(&session_id)
                    .map(AppState::capture_disclosures)
                    .or_else(|| self.parked_disclosures.remove(&session_id));
                let mut state = AppState::from_meta_and_records(&meta, &records);
                if let Some(snapshot) = snapshot {
                    state.restore_disclosures(snapshot);
                }
                self.hydrate_session_budget(&mut state, Some(&meta));
                self.states.insert(session_id.clone(), state);
                self.upsert_meta(meta);
                if self
                    .pending_rewind
                    .as_ref()
                    .is_some_and(|p| p.session_id == session_id)
                {
                    self.pending_rewind = None;
                }
                if self.active_session_id.as_ref() == Some(&session_id) {
                    self.turn_snapshots = snapshots;
                    self.restore_session_execution_settings();
                    self.restore_composer_model();
                    WorkbenchEffect::RESET
                } else {
                    WorkbenchEffect::REPAINT
                }
            }
            BridgeEvent::SessionExecutionSaved { meta } | BridgeEvent::SessionUpdated { meta } => {
                let changed = self
                    .session_meta(&meta.id)
                    .is_none_or(|old| old.model_selection != meta.model_selection);
                let id = meta.id.clone();
                if self
                    .pending_execution_saves
                    .get(&id)
                    .is_some_and(|previous| {
                        meta.execution_revision > *previous
                            || (is_exec_saved && meta.execution_revision >= *previous)
                    })
                {
                    self.cancel_execution_save(&id);
                }
                self.upsert_meta(meta);
                if Some(&id) == self.active_session_id.as_ref() {
                    self.restore_session_execution_settings();
                }
                if changed {
                    if let Some(mut state) = self.states.remove(&id) {
                        self.hydrate_session_budget(&mut state, self.session_meta(&id));
                        self.states.insert(id.clone(), state);
                    }
                    if Some(&id) == self.active_session_id.as_ref() {
                        self.restore_composer_model();
                    }
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::SessionDeleted { session_id } => {
                self.parked_worktree_feedback.remove(&session_id);
                self.parked_browser_tabs.remove(&session_id);
                self.browser_archive.set(&session_id, None);
                self.sessions.retain(|meta| meta.id != session_id);
                self.touch_index();
                self.states.remove(&session_id);
                self.parked_disclosures.remove(&session_id);
                self.keep_live_transcript(&session_id);
                self.attached_files.remove(&session_id);
                self.draft_texts.remove(&session_id);
                self.dismissed_completions.remove(&session_id);
                self.queued_prompts.remove(&session_id);
                self.pending_continuations.remove(&session_id);
                self.pending_supplement_drafts
                    .retain(|(owner, _, _), _| owner != &session_id);
                self.pending_withdraw_intents
                    .retain(|(owner, _, _), _| owner != &session_id);
                self.pinned_sessions.retain(|id| id != &session_id);
                self.cancel_execution_save(&session_id);
                self.queued_permission_holds.remove(&session_id);
                self.session_drawer_tabs.remove(&session_id);
                self.session_open_tools.remove(&session_id);
                self.session_preview_tabs.remove(&session_id);
                self.acp_overviews.remove(&session_id);
                self.acp_loading.remove(&session_id);
                self.acp_notice_pending.remove(&session_id);
                self.settings
                    .session_drawer_layouts
                    .remove(session_id.as_str());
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
                    self.activate(
                        self.sessions
                            .iter()
                            .find(|meta| is_main_conversation(meta) && !meta.archived)
                            .map(|meta| meta.id.clone()),
                    );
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
            BridgeEvent::OrphanWorktreesListed { workspace, orphans } => {
                self.orphan_workspace = Some(workspace);
                self.set_orphans(orphans);
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::OrphanWorktreeDirty {
                short_id,
                path,
                status,
            } => {
                self.set_orphan_cleanup_prompt(OrphanCleanupPrompt {
                    short_id,
                    path,
                    status,
                });
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::OrphanWorktreeCleaned { short_id } => {
                if self
                    .orphan_cleanup_prompt
                    .as_ref()
                    .is_some_and(|prompt| prompt.short_id == short_id)
                {
                    self.orphan_cleanup_prompt = None;
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::WorkspaceGitStatus {
                workspace,
                is_git_repo,
            } => {
                if self.active_workspace_path() == workspace {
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
                    if self.active_session_id.as_ref() == Some(&session_id) {
                        self.worktree_diff_error = None;
                    } else if let Some(parked) = self.parked_worktree_feedback.get_mut(&session_id)
                    {
                        parked.1 = None;
                    }
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::WorktreeDiffFailed {
                session_id,
                message,
            } => {
                if let Some(state) = self.states.get_mut(&session_id) {
                    state.worktree_diff = None;
                }
                if self.active_session_id.as_ref() == Some(&session_id) {
                    self.worktree_diff_error = Some(message);
                } else if self.session_meta(&session_id).is_some() {
                    self.parked_worktree_feedback
                        .entry(session_id)
                        .or_default()
                        .1 = Some(message);
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::SettingsLoaded {
                settings,
                needs_onboarding,
            } => {
                self.settings = settings;
                self.settings_onboarding = needs_onboarding;
                // The welcome view offers an explicit setup action. Loading settings must not
                // interrupt the user's typing or move focus into an unexpected modal.
                self.apply_settings_preferences();
                self.apply_settings_budget();
                self.drawer_width_ratio = self
                    .settings
                    .drawer_width_ratio
                    .filter(|r| r.is_finite())
                    .map(|r| r.clamp(0.15, 0.85));
                if let Some(active) = self.active_session_id.clone()
                    && self
                        .settings
                        .session_drawer_layouts
                        .contains_key(active.as_str())
                {
                    self.restore_session_drawer_tab(&active);
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::AgentDefaultsSaved { settings } => {
                self.settings = settings;
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::SettingsSaved { mut settings } => {
                // Saving unrelated settings (theme, model, search, voice, etc.) must never
                // reopen a closed right dock or overwrite live per-session pane layout.
                settings.session_drawer_layouts =
                    std::mem::take(&mut self.settings.session_drawer_layouts);
                if self.drawer_width_ratio.is_some() {
                    settings.drawer_width_ratio = self.settings.drawer_width_ratio;
                }
                self.settings = settings;
                self.settings_onboarding = self.settings.needs_onboarding();
                self.apply_settings_preferences();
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
                let cleaned_up = result.cleaned_up;
                self.set_merge_feedback(session_id.clone(), WorktreeMergeFeedback::Merged(result));
                if let Some(state) = self.states.get_mut(&session_id) {
                    state.worktree_diff = None;
                    if cleaned_up {
                        state.worktree_branch = None;
                    }
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::WorktreeMergeMainDirty {
                session_id,
                path,
                status,
            } => {
                self.set_merge_feedback(
                    session_id,
                    WorktreeMergeFeedback::MainDirty {
                        path: path.display().to_string(),
                        status,
                    },
                );
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::WorktreeMergeSourceDirty {
                session_id,
                path,
                status,
            } => {
                self.set_merge_feedback(
                    session_id,
                    WorktreeMergeFeedback::SourceDirty {
                        path: path.display().to_string(),
                        status,
                    },
                );
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::WorktreeMergeConflict {
                base_branch,
                branch,
                conflicts,
                session_id,
            } => {
                self.set_merge_feedback(
                    session_id,
                    WorktreeMergeFeedback::Conflict {
                        base_branch,
                        branch,
                        conflicts,
                    },
                );
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::Agent { session_id, event } => {
                self.keep_live_transcript(&session_id);
                self.ensure_state(&session_id);
                let active = self.active_session_id.as_ref() == Some(&session_id);
                let prev_status = (!active).then(|| self.session_status(&session_id));
                // A turn can fail before its first Thinking event (e.g. the workspace
                // vanished). A terminal/checkpoint for a strictly newer turn proves it
                // was delivered; the previous failed turn's late events do not unlock it.
                let continuation_started =
                    self.pending_continuations
                        .get(&session_id)
                        .is_some_and(|pending| {
                            matches!(
                                &event,
                                AgentEvent::StateChanged {
                                    state: AgentState::Thinking
                                }
                            ) || match &event {
                                AgentEvent::Error {
                                    turn_id: Some(turn_id),
                                    ..
                                }
                                | AgentEvent::TurnCancelled { turn_id }
                                | AgentEvent::ModelInterrupted { turn_id, .. }
                                | AgentEvent::TurnCompleted { turn_id, .. } => {
                                    *turn_id > pending.turn_id
                                }
                                _ => false,
                            }
                        });
                let continuation_appended =
                    continuation_started && self.record_continuation(&session_id);
                if continuation_started {
                    self.pending_continuations.remove(&session_id);
                }
                match &event {
                    AgentEvent::TurnCompleted { turn_id, .. } => {
                        let duplicate = self
                            .states
                            .get(&session_id)
                            .and_then(|s| s.turn_presentation.get(turn_id))
                            .is_some_and(|t| t.outcome == Some(TurnOutcome::Completed));
                        if !duplicate {
                            self.update_completion_receipt(&session_id, !active);
                        }
                    }
                    AgentEvent::StateChanged {
                        state: AgentState::Thinking,
                    }
                    | AgentEvent::TurnCancelled { .. }
                    | AgentEvent::Error {
                        turn_id: Some(_), ..
                    } => {
                        self.update_completion_receipt(&session_id, false);
                    }
                    _ => {}
                }
                let usage = matches!(&event, AgentEvent::UsageUpdated { .. });
                let effect = match self.states.get_mut(&session_id) {
                    Some(state) => state.apply_event_with_folding(
                        event,
                        self.settings.auto_collapse_thinking.unwrap_or(true),
                    ),
                    None => ReduceEffect::NONE,
                };
                if usage
                    && let Some(state) = self.states.get(&session_id)
                    && let Some(meta) = self.sessions.iter_mut().find(|meta| meta.id == session_id)
                {
                    meta.prompt_tokens = state.prompt_tokens;
                    meta.completion_tokens = state.completion_tokens;
                }
                let mut wb = session_effect(active, effect);
                if continuation_appended {
                    wb.active_appended |= active;
                    wb.repaint = true;
                }
                if !active {
                    let status_changed =
                        prev_status.is_some_and(|prev| prev != self.session_status(&session_id));
                    wb.repaint = status_changed;
                }
                wb
            }
            BridgeEvent::AttachmentsReady { .. } | BridgeEvent::TurnForked { .. } => {
                WorkbenchEffect::NONE
            }
            BridgeEvent::ProviderModelsFetched {
                profile_id,
                models,
                error,
                ..
            } => {
                self.fetching_models = false;
                self.fetched_models_error = error;
                if !models.is_empty()
                    && let Some(profile) = self
                        .settings
                        .profiles
                        .iter_mut()
                        .find(|p| p.id == profile_id)
                {
                    profile.available_models = models;
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::WorkspaceGitStatusLoaded { workspace, summary } => {
                if workspace == self.active_workspace_path() {
                    let is_non_git = summary.is_none();
                    self.workspace_git_status = summary;
                    if is_non_git && !self.turn_snapshots.is_empty() {
                        self.review_show_snapshots = true;
                    }
                    WorkbenchEffect::REPAINT
                } else {
                    WorkbenchEffect::NONE
                }
            }
            BridgeEvent::WorkspaceFileDiffLoaded {
                workspace,
                path,
                diff,
                error,
            } => {
                if workspace == self.active_workspace_path()
                    && self.review_selected_file.as_deref() == Some(path.as_str())
                {
                    self.review_file_diff = if error.is_none() { Some(diff) } else { None };
                    self.review_file_error = error;
                    WorkbenchEffect::REPAINT
                } else {
                    WorkbenchEffect::NONE
                }
            }
            BridgeEvent::WorkspaceFileReverted {
                workspace,
                path,
                error,
            } => {
                if workspace == self.active_workspace_path() {
                    if error.is_none()
                        && self.review_selected_file.as_deref() == Some(path.as_str())
                    {
                        self.review_selected_file = None;
                        self.review_file_diff = None;
                        self.review_file_error = None;
                    } else if let Some(msg) = error {
                        self.review_file_error = Some(msg);
                    }
                    WorkbenchEffect::REPAINT
                } else {
                    WorkbenchEffect::NONE
                }
            }
            BridgeEvent::WorkspaceTreeLoaded { workspace, files } => {
                if workspace == self.active_workspace_path() {
                    self.workspace_tree_files_shared = std::sync::Arc::from(files.as_slice());
                    self.workspace_tree_files = files;
                    WorkbenchEffect::REPAINT
                } else {
                    WorkbenchEffect::NONE
                }
            }
            BridgeEvent::WorkspaceSkillEditLoaded { .. } => WorkbenchEffect::REPAINT,
            BridgeEvent::SkillsLoaded {
                workspace,
                scope,
                skills,
            } => {
                if workspace == self.active_workspace_path() && scope == self.skill_scope {
                    self.discovered_skills = skills;
                    self.skill_catalog_revision = self.skill_catalog_revision.wrapping_add(1);
                    WorkbenchEffect::REPAINT
                } else {
                    WorkbenchEffect::NONE
                }
            }
            BridgeEvent::SkillPreferencesSaved {
                workspace,
                scope,
                revision,
                disabled,
                error,
            } => {
                self.skill_preferences_pending = false;
                if let Some(disabled) = disabled {
                    self.settings.disabled_skills = disabled;
                }
                let current =
                    workspace == self.active_workspace_path() && scope == self.skill_scope;
                if current && revision == self.skill_catalog_revision {
                    self.skill_save_feedback = error.map(|message| (false, message));
                    self.skill_catalog_revision = self.skill_catalog_revision.wrapping_add(1);
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::SkillSaved {
                workspace,
                scope,
                skill_id,
                error,
                ..
            } => {
                if workspace != self.active_workspace_path() || scope != self.skill_scope {
                    return WorkbenchEffect::NONE;
                }
                self.skill_save_feedback = match (skill_id, error) {
                    (Some(id), None) => Some((true, id)),
                    (_, Some(msg)) => Some((false, msg)),
                    _ => None,
                };
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::SkillDeleted {
                workspace,
                scope,
                skill_id,
                error,
                ..
            } => {
                if workspace != self.active_workspace_path() || scope != self.skill_scope {
                    return WorkbenchEffect::NONE;
                }
                self.skill_save_feedback = match error {
                    None => Some((true, format!("Deleted {skill_id}"))),
                    Some(msg) => Some((false, msg)),
                };
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::McpImportPreview { mut preview } => {
                preview.retain_new(&self.settings.mcp_servers);
                let cn = matches!(self.locale, Locale::ZhCn | Locale::ZhTw);
                let names: Vec<_> = preview
                    .mcp_servers
                    .iter()
                    .map(|s| s.name.as_str())
                    .collect();
                let mut lines = vec![match (cn, names.is_empty()) {
                    (true, true) => "没有可导入的新服务。".into(),
                    (true, false) => format!("待导入（默认停用）：{}", names.join("、")),
                    (false, true) => "No new servers to import.".into(),
                    (false, false) => format!("Preview (disabled): {}", names.join(", ")),
                }];
                lines.extend(preview.issues.iter().cloned());
                self.external_import_feedback = Some(lines.join("\n"));
                self.mcp_import_preview = (!names.is_empty()).then_some(preview);
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::McpImportFinished {
                added,
                issues,
                success,
            } => {
                let cn = matches!(self.locale, Locale::ZhCn | Locale::ZhTw);
                let mut lines = vec![match (success, cn) {
                    (true, true) => format!("已导入 {added} 个服务。请检查配置后按需启用。"),
                    (true, false) => {
                        format!("Imported {added} inactive servers. Review before enabling.")
                    }
                    (false, true) => "导入未保存。".into(),
                    (false, false) => "Import was not saved.".into(),
                }];
                lines.extend(issues);
                self.external_import_feedback = Some(lines.join("\n"));
                if success {
                    self.mcp_import_preview = None;
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::HostEnvironmentLoaded { env } => {
                if self.selected_terminal_shell.is_none() {
                    self.selected_terminal_shell = env
                        .default_interactive_shell()
                        .map(|shell| shell.id.clone());
                }
                self.host_env = Some(env);
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::TerminalsUpdated {
                sessions,
                active_id,
                error,
            } => {
                if let Some(id) = active_id
                    && sessions.iter().any(|s| s.id == id)
                {
                    self.active_terminal_id = Some(id);
                } else if self
                    .active_terminal_id
                    .as_deref()
                    .is_none_or(|cur| !sessions.iter().any(|s| s.id == cur))
                {
                    self.active_terminal_id = sessions.first().map(|s| s.id.clone());
                }
                self.terminal_sessions = sessions;
                self.terminal_error = error;
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::BackgroundTasksUpdated { tasks, error } => {
                self.background_tasks = tasks;
                self.bg_task_error = error;
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::TranscriptSearchResults { revision, hits } => {
                if self.search_open && revision == self.search_revision {
                    self.transcript_hits = hits;
                    WorkbenchEffect::REPAINT
                } else {
                    WorkbenchEffect::NONE
                }
            }
            BridgeEvent::StorageStatsLoaded { stats } => {
                self.storage_stats = Some(stats);
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::ArchivedSessionsCleared { removed } => {
                self.storage_cleanup_feedback = Some(format!("-{removed}"));
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::WorkerTranscriptLoaded { meta, records } => {
                if meta.parent_session_id.is_none()
                    || meta.parent_session_id != self.active_session_id
                    || self.pending_legacy_worker.as_ref() != Some(&meta.id)
                    || self.drawer_tab != WorkDrawerTab::Subagents
                    || !self.drawer_open
                {
                    return WorkbenchEffect::NONE;
                }
                self.pending_legacy_worker = None;
                let state = AppState::from_meta_and_records(&meta, &records);
                self.inspected_worker = Some((meta, state.items));
                self.open_drawer(WorkDrawerTab::Subagents);
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::ProjectContextLoaded {
                workspace,
                instructions,
                memory,
                modes,
            } => {
                if workspace == self.active_workspace_path() {
                    self.project_instructions_list = instructions;
                    self.project_memory_loaded = memory;
                    self.discovered_modes = modes;
                    self.restore_session_execution_settings();
                    WorkbenchEffect::REPAINT
                } else {
                    WorkbenchEffect::NONE
                }
            }
            BridgeEvent::ProjectMemorySaved { ok, message } => {
                self.project_memory_feedback = Some((ok, message));
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::WorkspaceModeSaved { ok, message } => {
                self.mode_save_feedback = Some((ok, message));
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::SyncFinished { ok, message } => {
                self.sync_feedback = Some((ok, message));
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::SessionModelConfigured {
                session_id,
                model,
                context_window_tokens,
            } => {
                if let Some(state) = self.states.get_mut(&session_id) {
                    state.configure_next_model(model.clone(), context_window_tokens);
                }
                if let Some(meta) = self.sessions.iter_mut().find(|meta| meta.id == session_id) {
                    meta.model = model;
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::ScheduledTasksLoaded {
                tasks,
                runs,
                owned_running_sessions,
            } => {
                self.owned_scheduled_sessions = owned_running_sessions.into_iter().collect();
                self.scheduled_tasks = tasks;
                self.scheduled_runs = runs;
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::WebUiStatusChanged { status, error } => {
                self.webui_status = status;
                self.webui_error = error;
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::RemoteHostProbed { result } => {
                self.remote_probes.insert(result.host_id.clone(), result);
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::VoiceConnectionTestFinished(error) => {
                if self.voice_test_busy {
                    self.voice_test_busy = false;
                    self.voice_test_result = Some(error.map_or(Ok(()), Err));
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::VoiceTranscriptionState(active) => {
                self.voice_transcribing = active;
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::VoiceDeploymentProgress(bytes) => {
                self.voice_deploy_bytes = bytes;
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::VoiceManagedPresence(present) => {
                self.voice_managed_present = present;
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::VoiceDeploymentFinished { removed, error } => {
                if error.is_none() {
                    self.voice_managed_present = !removed;
                }
                self.voice_deploy_busy = false;
                self.voice_remove_confirm = false;
                self.voice_deploy_error = error;
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::VoiceRecordingState { recording, error } => {
                self.voice_recording = recording;
                self.voice_error = error;
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::SettingsSaveFailed { message } => {
                self.apply_bridge_event(BridgeEvent::Error {
                    session_id: None,
                    message,
                })
            }
            BridgeEvent::ComposerDraftsLoaded { drafts } => {
                for (session_id, text) in drafts {
                    if !text.is_empty() && self.draft_text_for(&session_id).is_empty() {
                        self.save_draft_text(&session_id, text);
                    }
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::QueuedPromptsLoaded { queues } => {
                for (session_id, items) in queues {
                    // Never clobber prompts already queued during this session launch.
                    if self
                        .queued_prompts
                        .get(&session_id)
                        .is_some_and(|existing| !existing.is_empty())
                    {
                        continue;
                    }
                    let mut restored = Vec::with_capacity(items.len());
                    for item in items {
                        let id = item.id.max(self.next_queue_id);
                        self.next_queue_id = self.next_queue_id.max(id.saturating_add(1));
                        restored.push(QueuedPrompt {
                            id,
                            delivery: if item.held {
                                QueuedDelivery::Held
                            } else {
                                QueuedDelivery::Queued
                            },
                            text: item.text,
                            attachments: item.attachments,
                            images: item.images,
                        });
                    }
                    if !restored.is_empty() {
                        self.queued_prompts.insert(session_id, restored);
                    }
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::AudioTranscribed {
                session_id,
                text,
                error,
            } => {
                if self.session_meta(&session_id).is_some() {
                    if let Some(transcript) = text.filter(|s| !s.trim().is_empty()) {
                        let existing = self.draft_text_for(&session_id);
                        let combined = if existing.trim().is_empty() {
                            transcript
                        } else {
                            format!("{existing} {transcript}")
                        };
                        self.save_draft_text(&session_id, combined);
                    } else if let Some(err) = error
                        && let Some(state) = self.states.get_mut(&session_id)
                    {
                        state.push_notice(NoticeLevel::Error, err);
                    }
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::ImageGenerated {
                session_id,
                image,
                error,
            } => {
                if let Some(state) = self.states.get_mut(&session_id) {
                    if let Some(img) = image {
                        if self.active_session_id.as_ref() == Some(&session_id) {
                            self.lightbox_image = Some(img.data_url);
                        }
                        state.push_notice(
                            NoticeLevel::Info,
                            format!("Generated image saved to {}", img.relative_path),
                        );
                    } else if let Some(err) = error {
                        state.push_notice(NoticeLevel::Error, err);
                    }
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::WorkspaceUnavailable { .. }
            | BridgeEvent::FileChangeReady(_)
            | BridgeEvent::GenerativePreviewReady { .. } => WorkbenchEffect::REPAINT,
            BridgeEvent::UpdateCheckFinished { release, error } => {
                self.checking_updates = false;
                // Keep the last known release across transient failures. Mirrors can suggest
                // a newer tag, but cannot displace a verified, available update or downgrade
                // an authoritative version to a stale hint.
                let previous = self.current_update_asset().cloned();
                let verified = release.as_ref().is_some_and(|r| r.verified_metadata);
                if let Some(new) = release
                    && (new.verified_metadata
                        || !self.latest_release.as_ref().is_some_and(|old| {
                            old.verified_metadata
                                && (old.has_update
                                    || !quench_core::is_newer_version(&old.tag_name, &new.tag_name))
                        }))
                {
                    self.latest_release = Some(new);
                }
                if self.current_update_asset() != previous.as_ref() {
                    self.staged_update = None;
                    self.update_install_failed = false;
                    self.update_download_bytes = None;
                    self.update_download_speed = None;
                    self.update_download_sample = None;
                    self.update_download_feedback = None;
                    self.update_cache_generation = self.update_cache_generation.wrapping_add(1);
                }
                let interval = if error.is_none() && verified {
                    Duration::from_secs(60 * 60)
                } else {
                    Duration::from_secs(30 * 60)
                };
                self.next_update_check = Some(Instant::now() + interval);
                self.update_check_error = error;
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::UpdateRevealFailed { path, message } => {
                if self
                    .staged_update
                    .as_ref()
                    .is_some_and(|(_, p)| p.file_path == path)
                {
                    self.update_download_feedback = Some((false, message));
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::UpdateInstallCapability { supported } => {
                self.update_silent_supported = supported;
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::UpdateCacheInspected {
                asset,
                generation,
                cached,
            } => {
                use quench_core::updates::CachedDownload;
                if self.downloading_update
                    || generation != self.update_cache_generation
                    || !self.is_current_update(&asset)
                {
                    return WorkbenchEffect::NONE;
                }
                self.update_download_bytes = None;
                self.update_download_speed = None;
                self.update_download_sample = None;
                self.update_install_failed = false;
                self.staged_update = None;
                match cached {
                    Some(CachedDownload::Partial { received })
                        if received > 0 && received <= asset.size_bytes =>
                    {
                        self.update_download_bytes = Some((received, asset.size_bytes));
                    }
                    Some(CachedDownload::Verified {
                        package,
                        retry_install,
                    }) if package.bytes == asset.size_bytes
                        && package.file_path.file_name()
                            == Some(std::ffi::OsStr::new(&asset.name)) =>
                    {
                        self.update_install_failed = retry_install;
                        self.staged_update = Some((asset, package));
                    }
                    _ => {}
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::UpdateDownloadProgress { received, total } => {
                if self.downloading_update {
                    let now = Instant::now();
                    if let Some((prev_at, prev_bytes)) = self.update_download_sample {
                        if received < prev_bytes {
                            self.update_download_sample = Some((now, received));
                            self.update_download_speed = None;
                        } else {
                            let elapsed = now.saturating_duration_since(prev_at);
                            if elapsed >= Duration::from_millis(150) {
                                let delta = received.saturating_sub(prev_bytes);
                                let inst = (delta as f64 / elapsed.as_secs_f64()) as u64;
                                self.update_download_speed =
                                    Some(match self.update_download_speed {
                                        Some(prev) => {
                                            ((prev as f64 * 0.65) + (inst as f64 * 0.35)) as u64
                                        }
                                        None => inst,
                                    });
                                self.update_download_sample = Some((now, received));
                            }
                        }
                    } else {
                        self.update_download_sample = Some((now, received));
                    }
                    self.update_download_bytes = Some((received, total));
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::UpdateInstallerReady { asset, package } => {
                if !self.downloading_update {
                    return WorkbenchEffect::REPAINT;
                }
                self.downloading_update = false;
                self.update_download_bytes = None;
                self.update_download_feedback = None;
                self.staged_update = (self.is_current_update(&asset)
                    && package.bytes == asset.size_bytes
                    && package.file_path.file_name() == Some(std::ffi::OsStr::new(&asset.name)))
                .then_some((asset, package));
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::UpdateDownloadFinished { ok, message } => {
                self.downloading_update = false;
                self.update_download_bytes = None;
                self.update_download_speed = None;
                self.update_download_sample = None;
                self.update_download_feedback = Some((ok, message));
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::ProjectsLoaded { projects, feedback }
            | BridgeEvent::ProjectAddFinished {
                projects, feedback, ..
            } => {
                if !projects.is_empty() || feedback.as_ref().is_none_or(|(ok, _)| *ok) {
                    self.projects = projects;
                    self.touch_index();
                }
                if feedback.is_some() {
                    self.project_feedback = feedback;
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::ExternalSessionsDiscovered { sessions } => {
                self.discovered_external_sessions = sessions;
                self.external_scan_done = true;
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::SessionMarkdownExported { ok, message } => {
                self.export_feedback = Some((ok, message));
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::S3SyncFinished {
                ok,
                message,
                settings,
            } => {
                self.s3_feedback = Some((ok, message));
                if let Some(updated) = settings {
                    self.settings = updated;
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::DataDirRelocated { ok, message } => {
                self.relocate_feedback = Some((ok, message));
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::AcpStatusLoaded {
                session_id,
                report,
                overview,
            } => {
                self.acp_loading.remove(&session_id);
                if let Some(ov) = overview {
                    self.acp_overviews.insert(session_id.clone(), ov);
                }
                if self.acp_notice_pending.remove(&session_id)
                    && let Some(state) = self.states.get_mut(&session_id)
                {
                    state.push_notice(NoticeLevel::Info, report);
                }
                if self.active_session_id.as_ref() == Some(&session_id) {
                    WorkbenchEffect::REPAINT
                } else {
                    WorkbenchEffect::NONE
                }
            }
            BridgeEvent::TurnSnapshotsLoaded {
                session_id,
                snapshots,
            } => {
                if self.active_session_id.as_ref() == Some(&session_id) {
                    self.turn_snapshots = snapshots;
                    if !self.turn_snapshots.is_empty() && self.workspace_git_status.is_none() {
                        self.review_show_snapshots = true;
                    }
                    let selection_valid =
                        self.selected_snapshot_file
                            .as_ref()
                            .is_some_and(|(tid, path)| {
                                self.turn_snapshots.iter().any(|snap| {
                                    snap.turn_id == *tid
                                        && snap.files.iter().any(|f| f.path == *path)
                                })
                            });
                    if !selection_valid {
                        self.selected_snapshot_file =
                            self.turn_snapshots.iter().rev().find_map(|snap| {
                                snap.files
                                    .first()
                                    .map(|file| (snap.turn_id, file.path.clone()))
                            });
                    }
                    if let Some(pending) = self.pending_rewind.clone()
                        && pending.session_id == session_id
                        && !pending.user_toggled_files
                    {
                        let has_files = !self.rewind_affected_files(&pending).is_empty();
                        if let Some(live) = self.pending_rewind.as_mut() {
                            live.rollback_files = has_files;
                        }
                    }
                    WorkbenchEffect::REPAINT
                } else {
                    WorkbenchEffect::NONE
                }
            }
            BridgeEvent::TurnSnapshotRolledBack {
                session_id,
                outcome,
                error,
            } => {
                if self.active_session_id.as_ref() == Some(&session_id) {
                    if let Some(err) = error {
                        self.review_file_error = Some(err);
                    } else if let Some(out) = outcome {
                        self.review_file_error = None;
                        let count = out.restored_files.len() + out.deleted_files.len();
                        let status = match self.locale {
                            Locale::ZhCn => {
                                format!("已回滚第 #{} 轮（还原 {} 个文件）", out.turn_id, count)
                            }
                            Locale::ZhTw => {
                                format!("已還原第 #{} 輪（還原 {} 個檔案）", out.turn_id, count)
                            }
                            _ => format!(
                                "Rolled back turn #{} ({count} file(s) restored)",
                                out.turn_id
                            ),
                        };
                        self.file_manager_status = Some((true, status));
                    }
                    WorkbenchEffect::REPAINT
                } else {
                    WorkbenchEffect::NONE
                }
            }
            BridgeEvent::WorkspaceFileMutated {
                workspace,
                ok,
                message,
            } => {
                if workspace == self.active_workspace_path() {
                    self.file_manager_status = Some((ok, message));
                    WorkbenchEffect::REPAINT
                } else {
                    WorkbenchEffect::NONE
                }
            }
            BridgeEvent::McpServerTested { name, result } => {
                self.mcp_test_status.insert(name, result);
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::McpOAuthStatus { name, status } => {
                if status == crate::bridge::McpOAuthStatus::Disconnected {
                    self.mcp_oauth_status.remove(&name);
                } else {
                    self.mcp_oauth_status.insert(name, status);
                }
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::McpStatusUpdated {
                connected_tools,
                failures,
            } => {
                self.mcp_connected_tools = connected_tools;
                self.mcp_failures = failures;
                WorkbenchEffect::REPAINT
            }
            BridgeEvent::SearchResults {
                workspace,
                revision,
                files,
            } => {
                if self.search_open
                    && revision == self.search_revision
                    && workspace == self.active_workspace_path()
                {
                    self.file_hits = files;
                    WorkbenchEffect::REPAINT
                } else {
                    WorkbenchEffect::NONE
                }
            }
            BridgeEvent::WorkspaceFilesListed {
                workspace,
                query,
                files,
            } => {
                if workspace == self.active_workspace_path()
                    && self.mention_query.as_deref() == Some(query.as_str())
                {
                    self.update_mention_rows(files);
                    self.mention_selected = 0;
                    WorkbenchEffect::REPAINT
                } else {
                    WorkbenchEffect::NONE
                }
            }
            BridgeEvent::WorkspaceFilePreviewed {
                owner,
                revision,
                workspace,
                path,
                preview,
                error,
            } => {
                let scope_changed = self.sync_preview_scope();
                if revision == self.preview_revision
                    && owner == self.active_session_id
                    && self
                        .preview_scope
                        .as_ref()
                        .is_some_and(|scope| scope.owner == owner && scope.workspace == workspace)
                    && workspace == self.active_workspace_path()
                    && self.preview_path.as_deref() == Some(path.as_str())
                {
                    self.preview = Some(match (preview, error) {
                        (Some(preview), _) => PreviewState::Ready(preview),
                        (None, failure) => PreviewState::Failed(
                            failure.unwrap_or_else(|| "preview unavailable".to_string()),
                        ),
                    });
                    WorkbenchEffect::REPAINT
                } else if scope_changed {
                    WorkbenchEffect::REPAINT
                } else {
                    WorkbenchEffect::NONE
                }
            }
            BridgeEvent::Error {
                session_id,
                message,
            } => {
                if let Some(id) = session_id.as_ref() {
                    self.cancel_execution_save(id);
                }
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
        self.submit_user_message_with_images(text, Vec::new())
    }

    /// Consume only the files belonging to this draft, after the session accepts it.
    pub(crate) fn submit_composer(
        &mut self,
        text: &str,
        images: Vec<String>,
    ) -> Option<BridgeCommand> {
        let text = format_prompt_with_attachments(text, self.active_attachments());
        let command = self.submit_user_message_with_images(&text, images)?;
        self.clear_active_attachments();
        Some(command)
    }

    /// Records a prompt with inline images and returns the command for the active session.
    pub fn submit_user_message_with_images(
        &mut self,
        text: &str,
        images: Vec<String>,
    ) -> Option<BridgeCommand> {
        self.submit_to(self.active_session_id.clone()?, text, images)
    }

    pub(crate) fn next_queued_command(&mut self, id: &SessionId) -> Option<BridgeCommand> {
        if self
            .session_meta(id)
            .is_some_and(|meta| meta.parent_session_id.is_some())
            || self.states.get(id)?.is_busy()
            || self.pending_execution_saves.contains_key(id)
            || self.continuation_pending_for(id)
            || self.queued_permission_holds.contains_key(id)
        {
            return None;
        }
        let item = self.pop_next_queued_prompt(id)?;
        let text = format_prompt_with_attachments(&item.text, &item.attachments);
        self.submit_to(id.clone(), &text, item.images)
    }

    fn submit_to(
        &mut self,
        session_id: SessionId,
        text: &str,
        images: Vec<String>,
    ) -> Option<BridgeCommand> {
        if self
            .session_meta(&session_id)
            .is_some_and(|meta| meta.parent_session_id.is_some())
            || self.pending_execution_saves.contains_key(&session_id)
            || self.continuation_pending_for(&session_id)
        {
            return None;
        }
        let command = self
            .states
            .get_mut(&session_id)?
            .submit_user_message_with_images(text, images)?;
        self.keep_live_transcript(&session_id);
        self.refresh_title(&session_id, text);
        let sent_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        if let Some(meta) = self.sessions.iter_mut().find(|m| m.id == session_id) {
            meta.last_user_message_at_ms = meta.last_user_message_at_ms.max(sent_ms);
            meta.updated_at_ms = meta.updated_at_ms.max(sent_ms);
        }
        self.touch_index();
        // The store, not a global profile currently shown in another chat, is the
        // authoritative source even for a legacy transcript with only a model name.
        Some(BridgeCommand::SendAgentCommand {
            session_id,
            command,
            resume: Some(crate::bridge::DesktopResumeConfig { model: None }),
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

    /// Approves the pending request for the rest of the session.
    pub fn approve_pending_for_session(&mut self) -> Option<BridgeCommand> {
        self.command_for_active(AppState::approve_pending_for_session)
    }

    /// Revokes every approval granted for the rest of the active session.
    pub fn revoke_session_approvals(&mut self) -> Option<BridgeCommand> {
        self.command_for_active(AppState::revoke_session_approvals)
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
            resume: None,
        })
    }

    /// Replaces a session's metadata, or inserts it as the newest entry.
    fn upsert_meta(&mut self, mut meta: SessionMeta) {
        let viewed = self
            .active_session_id
            .as_ref()
            .filter(|id| *id == &meta.id)
            .cloned();
        match self
            .sessions
            .iter_mut()
            .find(|existing| existing.id == meta.id)
        {
            Some(existing) => {
                meta.preserve_newer_model(existing);
                *existing = meta;
            }
            None => self.sessions.insert(0, meta),
        }
        self.touch_index();
        if let Some(id) = viewed {
            self.update_completion_receipt(&id, false);
        }
    }

    /// Makes sure a view model exists for `id`, replaying its metadata when it does.
    fn ensure_state(&mut self, id: &SessionId) {
        if self.states.contains_key(id) {
            return;
        }
        let mut state = match self.sessions.iter().find(|meta| &meta.id == id) {
            Some(meta) => AppState::from_meta_and_records(meta, &[]),
            None => {
                let mut state =
                    AppState::new(self.primary_workspace.clone(), self.default_model.clone());
                state.locale = self.locale;
                state
            }
        };
        self.hydrate_session_budget(&mut state, self.session_meta(id));
        self.states.insert(id.clone(), state);
    }

    /// Replaces the placeholder title with one derived from the first prompt.
    fn refresh_title(&mut self, id: &SessionId, text: &str) {
        let Some(meta) = self.sessions.iter_mut().find(|meta| &meta.id == id) else {
            return;
        };
        if meta.title == DEFAULT_SESSION_TITLE {
            meta.title = derive_session_title(text);
            self.touch_index();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quench_core::{ApprovalKind, DiffPreview};
    use serde_json::json;

    fn updater_release_fixture(verified: bool) -> ReleaseInfo {
        let name = format!(
            "quench-v99.0.0-{}-{}.zip",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        serde_json::from_value(json!({
            "tag_name": "v99.0.0", "name": "test", "body": "", "published_at": "",
            "html_url": "https://github.com/clockclock1/Quench/releases/tag/v99.0.0",
            "verified_metadata": verified, "has_update": true, "assets": [{
                "name": name,
                "download_url": format!("https://github.com/clockclock1/Quench/releases/download/v99.0.0/{name}"),
                "size_bytes": 100, "checksum": { "Github": format!("sha256:{}", "12".repeat(32)) }
            }]
        })).unwrap()
    }

    #[test]
    fn updater_auto_check_and_manual_check_share_one_slot_and_retain_verified_release() {
        let mut work = WorkbenchState::new("test", "test");
        let now = Instant::now();
        assert!(matches!(
            work.begin_update_check(true, now),
            Some(BridgeCommand::CheckForUpdates)
        ));
        assert!(work.begin_update_check(false, now).is_none());
        work.apply_bridge_event(BridgeEvent::UpdateCheckFinished {
            release: Some(updater_release_fixture(true)),
            error: None,
        });
        assert!(
            work.begin_update_check(true, now + Duration::from_secs(59 * 60))
                .is_none()
        );
        assert!(matches!(
            work.begin_update_check(true, now + Duration::from_secs(61 * 60)),
            Some(BridgeCommand::CheckForUpdates)
        ));
        work.apply_bridge_event(BridgeEvent::UpdateCheckFinished {
            release: Some(updater_release_fixture(true)),
            error: None,
        });
        assert!(matches!(
            work.begin_update_check(false, now),
            Some(BridgeCommand::CheckForUpdates)
        ));
        work.apply_bridge_event(BridgeEvent::UpdateCheckFinished {
            release: None,
            error: Some("offline".into()),
        });
        assert!(work.latest_release.as_ref().unwrap().verified_metadata);
        assert_eq!(work.update_check_error.as_deref(), Some("offline"));
        assert!(
            work.begin_update_check(true, now + Duration::from_secs(29 * 60))
                .is_none()
        );
        assert!(matches!(
            work.begin_update_check(true, now + Duration::from_secs(31 * 60)),
            Some(BridgeCommand::CheckForUpdates)
        ));
        let mut hint = updater_release_fixture(false);
        hint.assets.clear();
        work.apply_bridge_event(BridgeEvent::UpdateCheckFinished {
            release: Some(hint),
            error: None,
        });
        let mut newer_hint = updater_release_fixture(false);
        newer_hint.tag_name = "v100.0.0".into();
        newer_hint.assets.clear();
        work.apply_bridge_event(BridgeEvent::UpdateCheckFinished {
            release: Some(newer_hint),
            error: None,
        });
        let saved = work.latest_release.as_ref().unwrap();
        assert_eq!(saved.tag_name, "v99.0.0");
        assert!(saved.verified_metadata);
        assert_eq!(saved.assets.len(), 1);
        assert!(
            !work.downloading_update,
            "a successful check never starts a download"
        );
    }

    #[test]
    fn updater_download_requires_explicit_current_verified_asset_and_excludes_other_requests() {
        let mut work = WorkbenchState::new("test", "test");
        let release = updater_release_fixture(true);
        let asset = release.assets[0].clone();
        assert!(work.begin_update_download(asset.clone()).is_none());
        work.latest_release = Some(updater_release_fixture(false));
        assert!(
            work.begin_update_download(asset.clone()).is_none(),
            "mirrored hints cannot install"
        );
        work.latest_release = Some(release);
        assert!(matches!(
            work.begin_update_download(asset.clone()),
            Some(BridgeCommand::DownloadAndInstallUpdate { .. })
        ));
        assert!(work.begin_update_download(asset.clone()).is_none());
        assert!(work.begin_update_check(false, Instant::now()).is_none());
        work.apply_bridge_event(BridgeEvent::UpdateDownloadProgress {
            received: 40,
            total: 100,
        });
        assert_eq!(work.update_download_bytes, Some((40, 100)));
        work.apply_bridge_event(BridgeEvent::UpdateDownloadFinished {
            ok: false,
            message: "offline".into(),
        });
        assert!(!work.downloading_update);
        assert_eq!(work.update_download_bytes, None);
        work.apply_bridge_event(BridgeEvent::UpdateDownloadProgress {
            received: 50,
            total: 100,
        });
        assert_eq!(
            work.update_download_bytes, None,
            "late frames cannot resurrect completed transfers"
        );
        assert!(work.begin_update_check(false, Instant::now()).is_some());
        assert!(work.begin_update_download(asset).is_none());
    }

    #[test]
    fn updater_cached_state_restores_resume_and_retry_only_for_exact_release_and_generation() {
        use quench_core::updates::CachedDownload;
        let mut work = WorkbenchState::new("test", "test");
        work.latest_release = Some(updater_release_fixture(false));
        assert!(
            work.inspect_update_cache().is_none(),
            "mirror hint cannot validate an install"
        );
        let release = updater_release_fixture(true);
        let asset = release.assets[0].clone();
        work.apply_bridge_event(BridgeEvent::UpdateCheckFinished {
            release: Some(release.clone()),
            error: None,
        });
        let probe = |work: &mut WorkbenchState| {
            let Some(BridgeCommand::InspectUpdateCache { generation, .. }) =
                work.inspect_update_cache()
            else {
                panic!("no cache probe")
            };
            generation
        };
        let event = |generation, cached| BridgeEvent::UpdateCacheInspected {
            generation,
            asset: asset.clone(),
            cached: Some(cached),
        };
        let first = probe(&mut work);
        work.apply_bridge_event(event(first, CachedDownload::Partial { received: 42 }));
        assert_eq!(work.update_download_bytes, Some((42, asset.size_bytes)));
        assert!(
            !work.downloading_update && work.staged_update.is_none(),
            "restored partial does not initiate a transfer"
        );
        assert!(work.begin_update_download(asset.clone()).is_some());
        work.apply_bridge_event(event(first, CachedDownload::Missing));
        assert_eq!(
            work.update_download_bytes,
            Some((42, asset.size_bytes)),
            "late inspection can't erase a resumed offset"
        );
        work.apply_bridge_event(BridgeEvent::UpdateDownloadFinished {
            ok: false,
            message: "network interrupted".into(),
        });
        let second = probe(&mut work);
        let package = quench_core::DownloadedUpdate {
            file_path: std::path::PathBuf::from("cache").join(&asset.name),
            bytes: asset.size_bytes,
            sha256: "ab".repeat(32),
        };
        work.apply_bridge_event(event(
            second,
            CachedDownload::Verified {
                package: package.clone(),
                retry_install: true,
            },
        ));
        assert_eq!(work.staged_update.as_ref(), Some(&(asset.clone(), package)));
        assert!(work.update_install_failed);
        assert!(!work.downloading_update);
        assert!(
            !work.can_install_silently(&asset),
            "portable ZIP must never request exit"
        );
        work.apply_bridge_event(event(first, CachedDownload::Missing));
        assert!(
            work.staged_update.is_some(),
            "stale cache receipt cannot replace restored package"
        );
        let mut no_update = release;
        no_update.has_update = false;
        work.apply_bridge_event(BridgeEvent::UpdateCheckFinished {
            release: Some(no_update),
            error: None,
        });
        assert!(work.staged_update.is_none() && !work.update_install_failed);
        work.apply_bridge_event(event(second, CachedDownload::Partial { received: 42 }));
        assert!(
            work.update_download_bytes.is_none(),
            "another version's bytes are never displayed"
        );
    }

    #[test]
    fn update_idle_guard_preserves_parked_drafts_and_attachments() {
        let mut work = WorkbenchState::new("test", "test");
        let id = SessionId::generate();
        assert!(!work.update_has_unsent_work());
        work.draft_texts
            .insert(id.clone(), "unsent elsewhere".into());
        assert!(work.update_has_unsent_work());
        work.draft_texts.clear();
        work.attached_files.insert(id, vec!["fixture.txt".into()]);
        assert!(work.update_has_unsent_work());
        work.attached_files.clear();
        assert!(!work.update_has_unsent_work());
    }

    #[cfg(windows)]
    #[test]
    fn update_handshake_requires_current_verified_protocol_release() {
        let mut work = WorkbenchState::new("test", "test");
        let mut release = updater_release_fixture(true);
        release.assets[0].name = release.assets[0].name.replace(".zip", ".exe");
        let asset = release.assets[0].clone();
        work.update_silent_supported = true;
        release.tag_name = "v0.16.0".into();
        work.latest_release = Some(release.clone());
        assert!(!work.can_install_silently(&asset));
        release.tag_name = "v0.17.0".into();
        work.latest_release = Some(release.clone());
        assert!(work.can_install_silently(&asset));
        release.verified_metadata = false;
        work.latest_release = Some(release);
        assert!(!work.can_install_silently(&asset));
    }

    #[test]
    fn update_handoff_ready_requires_an_explicit_current_matching_download() {
        let mut work = WorkbenchState::new("test", "test");
        let release = updater_release_fixture(true);
        let asset = release.assets[0].clone();
        let package = quench_core::DownloadedUpdate {
            file_path: std::path::PathBuf::from("cache").join(&asset.name),
            sha256: "aa".repeat(32),
            bytes: asset.size_bytes,
        };
        let event = BridgeEvent::UpdateInstallerReady {
            asset: asset.clone(),
            package: package.clone(),
        };
        work.latest_release = Some(release.clone());
        work.apply_bridge_event(event.clone());
        assert!(work.staged_update.is_none());
        assert!(work.begin_update_download(asset.clone()).is_some());
        work.apply_bridge_event(event.clone());
        assert_eq!(work.staged_update, Some((asset.clone(), package.clone())));
        assert!(!work.downloading_update && work.update_download_feedback.is_none());
        assert!(work.begin_update_download(asset.clone()).is_some());
        let mut wrong = package.clone();
        wrong.bytes += 1;
        work.apply_bridge_event(BridgeEvent::UpdateInstallerReady {
            asset: asset.clone(),
            package: wrong,
        });
        assert!(work.staged_update.is_none());
        assert!(work.begin_update_download(asset.clone()).is_some());
        work.latest_release = None;
        work.apply_bridge_event(event);
        assert!(work.staged_update.is_none());
    }

    #[test]
    fn browser_address_and_history_belong_to_native_events() {
        let mut work = WorkbenchState::new("C:/work", "test");
        assert!(!work.browser_panel_visible());
        work.apply_bridge_event(BridgeEvent::BrowserReveal);
        assert!(work.browser_panel_visible());
        assert_eq!(
            work.submit_browser_address("example.test"),
            Some("https://example.test".into())
        );
        assert!(
            work.browser_current.is_none(),
            "typing or submitting does not change the live source"
        );
        work.apply_bridge_event(BridgeEvent::BrowserState {
            tab_id: 1,
            address: Some("https://example.test/redirected".into()),
            can_go_back: false,
            can_go_forward: true,
        });
        assert_eq!(
            work.browser_current.as_deref(),
            Some("https://example.test/redirected")
        );
        assert!(!work.browser_can_go_back);
        assert!(work.browser_can_go_forward);
    }

    #[test]
    fn rejected_address_blocks_retry_of_prior_document_until_corrected_submission() {
        let mut work = WorkbenchState::new("fixture", "fixture");
        let tab = work.active_browser_tab_id;
        work.apply_bridge_event(BridgeEvent::BrowserStarted { hwnd: 1 });
        work.apply_bridge_event(BridgeEvent::BrowserState {
            tab_id: tab,
            address: Some("https://example.test/old".into()),
            can_go_back: false,
            can_go_forward: false,
        });
        assert!(!work.browser_retry_blocked());
        assert!(work.submit_browser_address("javascript:void(0)").is_none());
        let rejected = work.browser_error.clone().unwrap();
        assert!(work.browser_retry_blocked());
        // Stale native receipts describe the prior document, not the rejected input.
        work.apply_bridge_event(BridgeEvent::BrowserLoading {
            tab_id: tab,
            loading: true,
        });
        work.apply_bridge_event(BridgeEvent::BrowserFailed {
            tab_id: Some(tab),
            message: "old navigation".into(),
        });
        assert_eq!(work.browser_error.as_deref(), Some(rejected.as_str()));
        assert_eq!(
            work.browser_current.as_deref(),
            Some("https://example.test/old")
        );
        let other = work.open_browser_tab(true).unwrap();
        assert_ne!(other, tab);
        assert!(!work.browser_retry_blocked());
        work.select_browser_tab(tab);
        assert!(work.browser_retry_blocked());
        assert!(
            work.submit_browser_address("https://example.test/new")
                .is_some()
        );
        assert!(!work.browser_retry_blocked());
        assert!(work.browser_error.is_none());
    }

    #[test]
    fn browser_diagnostics_are_tab_scoped_and_clear_on_new_navigation_only() {
        let mut w = WorkbenchState::new("fixture", "fixture");
        let a = w.active_browser_tab_id;
        let b = w.open_browser_tab(true).unwrap();
        let failed = |id, s: &str| BridgeEvent::BrowserFailed {
            tab_id: Some(id),
            message: s.into(),
        };
        w.apply_bridge_event(failed(a, "network failure"));
        w.apply_bridge_event(failed(a, "network failure"));
        assert!(w.browser_error.is_none());
        w.select_browser_tab(a);
        assert_eq!(w.browser_error.as_deref(), Some("network failure"));
        w.apply_bridge_event(BridgeEvent::BrowserState {
            tab_id: a,
            address: None,
            can_go_back: false,
            can_go_forward: false,
        });
        w.apply_bridge_event(BridgeEvent::BrowserLoading {
            tab_id: a,
            loading: false,
        });
        assert_eq!(w.browser_error.as_deref(), Some("network failure"));
        w.apply_bridge_event(BridgeEvent::BrowserLoading {
            tab_id: a,
            loading: true,
        });
        assert!(w.browser_error.is_none());
        w.close_browser_tab(a);
        w.apply_bridge_event(failed(a, "late notification after close"));
        assert_eq!(w.active_browser_tab_id, b);
        assert!(w.browser_error.is_none());
    }

    #[test]
    fn delayed_tool_error_with_recycled_provider_id_stays_on_its_own_turn() {
        let mut chat = AppState::new("fixture", "fixture");
        for turn_id in 1..=2 {
            chat.apply_event(AgentEvent::ToolCallRequested {
                turn_id,
                call_id: "0".into(),
                tool_name: "browser_navigate".into(),
                arguments: json!({"url":"https://example.invalid/"}),
            });
        }
        chat.apply_event(AgentEvent::ToolCallFinished {
            turn_id: 1,
            call_id: "0".into(),
            tool_name: "browser_navigate".into(),
            output: "first tab failed".into(),
            is_error: true,
        });
        assert!(
            matches!(&chat.items[0], TimelineItem::ToolCallCard { turn_id:1, status: ToolCardStatus::Failed, output, .. } if output=="first tab failed")
        );
        assert!(
            matches!(&chat.items[1], TimelineItem::ToolCallCard { turn_id:2, status: ToolCardStatus::Running, output, .. } if output.is_empty())
        );
    }

    #[test]
    fn browser_multi_tab_lifecycle_preserves_per_tab_state_and_labels() {
        let mut work = WorkbenchState::new("C:/work", "test");
        assert_eq!(work.browser_tabs.len(), 1);
        assert_eq!(work.active_browser_tab_id, 1);

        // Load a page in tab 1.
        work.apply_bridge_event(BridgeEvent::BrowserState {
            tab_id: 1,
            address: Some("https://docs.rs/wry".into()),
            can_go_back: true,
            can_go_forward: false,
        });
        work.apply_bridge_event(BridgeEvent::BrowserTitle {
            tab_id: 1,
            title: "wry - Rust".into(),
        });
        work.set_active_browser_zoom(1.2);
        assert_eq!(work.browser_title.as_deref(), Some("wry - Rust"));
        assert!((work.browser_zoom - 1.2).abs() < 1e-6);

        // Opening a local file preview allocates tab 2 instead of overwriting tab 1.
        let (tab2, is_new) = work.resolve_tab_for_url("file:///C:/demo/%E9%B9%88%E9%B9%95.html");
        assert!(is_new);
        assert_eq!(tab2, 2);
        assert_eq!(work.active_browser_tab_id, 2);
        assert!(work.browser_current.is_none());
        assert!(!work.browser_can_go_back);
        assert!((work.browser_zoom - 1.0).abs() < 1e-6);

        work.apply_bridge_event(BridgeEvent::BrowserState {
            tab_id: 2,
            address: Some("file:///C:/demo/%E9%B9%88%E9%B9%95.html".into()),
            can_go_back: false,
            can_go_forward: false,
        });
        assert_eq!(
            work.active_browser_tab()
                .unwrap()
                .display_label(crate::i18n::Locale::ZhCn),
            "鹈鹕.html"
        );

        // Background updates on tab 1 do not overwrite tab 2's active mirrors.
        work.apply_bridge_event(BridgeEvent::BrowserLoading {
            tab_id: 1,
            loading: true,
        });
        assert!(!work.browser_loading);

        // Switching back to tab 1 restores tab 1's URL, title, loading, history, and zoom.
        assert!(work.select_browser_tab(1));
        assert_eq!(work.browser_current.as_deref(), Some("https://docs.rs/wry"));
        assert_eq!(work.browser_title.as_deref(), Some("wry - Rust"));
        assert!(work.browser_loading);
        assert!(work.browser_can_go_back);
        assert!((work.browser_zoom - 1.2).abs() < 1e-6);

        // Closing tab 1 activates tab 2; closing the last remaining tab replaces it with a fresh blank tab.
        assert_eq!(
            work.close_browser_tab(1),
            Some(BrowserTabCloseOutcome::Closed {
                closed_id: 1,
                next_active_id: 2,
                switched: true,
            })
        );
        assert_eq!(work.active_browser_tab_id, 2);
        assert_eq!(
            work.close_browser_tab(2),
            Some(BrowserTabCloseOutcome::ReplacedWithBlank {
                closed_id: 2,
                new_tab_id: 3,
            })
        );
        assert_eq!(work.browser_tabs.len(), 1);
        assert_eq!(work.active_browser_tab_id, 3);
        assert!(work.browser_current.is_none());
    }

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

    fn meta(id: &str, workspace: &str, updated_at_ms: u64) -> SessionMeta {
        let id = SessionId::new(id).expect("valid session id");
        let mut meta = SessionMeta::new(id, "t", workspace, "m");
        meta.updated_at_ms = updated_at_ms;
        meta
    }

    #[test]
    fn disclosure_pins_survive_session_switch_and_browsed_transcript_eviction() {
        let mut w = WorkbenchState::new("C:/alpha", "fixture");
        let a = meta("session-disclosure-a", "C:/alpha", 1);
        let b = meta("session-disclosure-b", "C:/alpha", 2);
        w.sessions = vec![a.clone(), b.clone()];
        let prepared = |m: &SessionMeta| {
            AppState::from_meta_and_records(
                m,
                &[
                    SessionRecord::UserMessage {
                        timestamp_ms: 1,
                        turn_id: 1,
                        content: "saved view".into(),
                        images: vec!["image-data".into()],
                    },
                    SessionRecord::AssistantMessage {
                        timestamp_ms: 2,
                        turn_id: 1,
                        content: "answer".into(),
                        reasoning_content: Some("reason".into()),
                        tool_calls: vec![],
                    },
                ],
            )
        };
        w.select_session(&a.id);
        assert!(
            w.install_browsed_transcript(a.id.clone(), prepared(&a), 60 * 1024 * 1024)
                .is_none()
        );
        let thought = w.active_state().unwrap().items[1].id();
        let state = w.active_state_mut().unwrap();
        state.set_process_disclosure(ProcessDisclosure::Turn(1), false);
        state.set_process_disclosure(ProcessDisclosure::Thinking(thought), true);
        w.select_session(&b.id);
        assert!(
            w.install_browsed_transcript(b.id.clone(), prepared(&b), 60 * 1024 * 1024)
                .is_none()
        );
        assert!(w.active_state().unwrap().process_disclosures.is_empty());
        assert_eq!(w.prune_browsed_transcripts().len(), 1);
        assert!(!w.states.contains_key(&a.id));
        w.select_session(&a.id);
        assert!(
            w.install_browsed_transcript(a.id.clone(), prepared(&a), 60 * 1024 * 1024)
                .is_none()
        );
        let state = w.active_state().unwrap();
        assert_eq!(
            state.process_disclosures.get(&ProcessDisclosure::Turn(1)),
            Some(&false)
        );
        assert_eq!(
            state
                .process_disclosures
                .get(&ProcessDisclosure::Thinking(state.items[1].id())),
            Some(&true)
        );
    }

    #[test]
    fn browsed_transcript_cache_weights_payloads_and_preserves_live_state() {
        let mut w = WorkbenchState::new("C:/alpha", "m");
        let a = meta("session-cache-a", "C:/alpha", 1);
        let b = meta("session-cache-b", "C:/alpha", 2);
        let c = meta("session-cache-c", "C:/alpha", 3);
        w.sessions = vec![a.clone(), b.clone(), c.clone()];
        let prepared = |m: &SessionMeta| {
            AppState::from_meta_and_records(
                m,
                &[SessionRecord::UserMessage {
                    timestamp_ms: 1,
                    turn_id: 1,
                    content: "saved view".into(),
                    images: vec!["A".repeat(16 * 1024)],
                }],
            )
        };
        let weight = prepared(&a).cached_transcript_bytes();
        assert!(weight >= 16 * 1024);
        w.select_session(&a.id);
        w.save_draft_text(&a.id, "retain draft".into());
        assert!(
            w.install_browsed_transcript(a.id.clone(), prepared(&a), 40 * 1024 * 1024)
                .is_none()
        );
        w.select_session(&b.id);
        assert!(
            w.install_browsed_transcript(b.id.clone(), prepared(&b), 64 * 1024 * 1024)
                .is_none()
        );
        assert_eq!(w.prune_browsed_transcripts().len(), 1);
        assert!(!w.states.contains_key(&a.id));
        assert_eq!(w.draft_text_for(&a.id), "retain draft");
        assert!(w.active_state().is_some());
        // A stale result cannot install A over B.
        assert!(
            w.install_browsed_transcript(a.id.clone(), prepared(&a), weight)
                .is_some()
        );
        // Browsing and submission do not synthesize execution settings for the bridge.
        w.settings.agent_mode = AgentMode::Agent;
        assert!(matches!(
            w.submit_user_message("start a real turn"),
            Some(BridgeCommand::SendAgentCommand {
                resume: Some(_),
                ..
            }),
        ));
        w.select_session(&c.id);
        assert!(w.prune_browsed_transcripts().is_empty());
        assert!(
            matches!(w.states.get(&b.id).and_then(|state| state.items.get(1)),
            Some(TimelineItem::UserMessage { text, .. }) if text == "start a real turn")
        );
    }

    #[test]
    fn browsed_transcript_cache_has_a_count_limit_and_refreshes_lru() {
        let mut w = WorkbenchState::new("C:/alpha", "m");
        let sessions = (0..9)
            .map(|i| meta(&format!("session-cache-{i}"), "C:/alpha", i))
            .collect::<Vec<_>>();
        w.sessions = sessions.clone();
        for session in &sessions[..8] {
            w.select_session(&session.id);
            assert!(
                w.install_browsed_transcript(
                    session.id.clone(),
                    AppState::from_meta_and_records(session, &[]),
                    1
                )
                .is_none()
            );
        }
        w.select_session(&sessions[0].id); // warm access makes first newest
        w.select_session(&sessions[8].id);
        assert!(
            w.install_browsed_transcript(
                sessions[8].id.clone(),
                AppState::from_meta_and_records(&sessions[8], &[]),
                1
            )
            .is_none()
        );
        assert_eq!(w.prune_browsed_transcripts().len(), 1);
        assert_eq!(w.states.len(), 8);
        assert!(w.states.contains_key(&sessions[0].id));
        assert!(!w.states.contains_key(&sessions[1].id));
    }

    #[test]
    fn replay_builds_full_large_history_and_can_cancel() {
        let session = meta("session-canonical-scale", "C:/alpha", 0);
        let records = (0..50_000)
            .map(|index| SessionRecord::UserMessage {
                timestamp_ms: index,
                turn_id: index,
                content: format!("line {index}"),
                images: vec![],
            })
            .collect::<Vec<_>>();
        let replayed = AppState::from_meta_and_records(&session, &records);
        assert_eq!(replayed.items.len(), 50_000);
        assert_eq!(replayed.items.blocks().len(), 50_000);
        assert_eq!(replayed.transcript_row(49_999), Some(49_999));
        let checks = std::cell::Cell::new(0);
        assert!(
            AppState::from_records_while(&session, &records, &|| {
                checks.set(checks.get() + 1);
                checks.get() <= 100
            })
            .is_none()
        );
        assert_eq!(checks.get(), 101);
    }

    #[test]
    fn file_hits_need_a_query_long_enough_to_be_useful() {
        let mut workbench = WorkbenchState::new("C:/alpha", "m");
        workbench.file_hits = vec!["stale.rs".to_string()];

        // A single character would match nearly every file, so the stale list is cleared rather
        // than grown.
        workbench.set_search_query("a");
        assert!(
            workbench
                .refresh_file_hits(Path::new("C:/definitely/missing"))
                .is_none()
        );
        assert!(workbench.file_hits.is_empty());
    }

    #[test]
    fn file_hits_survive_an_unreadable_workspace() {
        let mut workbench = WorkbenchState::new("C:/alpha", "m");
        workbench.set_search_query("lib");
        // A walk failure must not interrupt typing: it just yields no hits.
        assert!(matches!(
            workbench.refresh_file_hits(Path::new("C:/definitely/missing")),
            Some(BridgeCommand::SearchFiles { .. })
        ));
        assert!(workbench.file_hits.is_empty());
    }

    #[test]
    fn changing_sessions_expires_file_actions_and_same_name_previews() {
        let mut w = WorkbenchState::new("a", "m");
        let a = meta("one", "a", 3);
        let b = meta("two", "b", 2);
        w.sessions = vec![a.clone(), b.clone()];
        w.select_session(&a.id);
        w.drawer_open = true;
        w.drawer_tab = WorkDrawerTab::Files;
        w.open_preview("same.rs");
        let revision = w.preview_revision;
        let workspace = w.active_workspace_path();
        let req = w.file_request("same.rs".into(), false).unwrap();
        assert!(w.accepts_file_request(&req));
        w.select_session(&b.id);
        assert!(w.preview.is_none());
        w.open_preview("same.rs");
        w.apply_bridge_event(BridgeEvent::WorkspaceFilePreviewed {
            owner: Some(a.id.clone()),
            revision,
            workspace,
            path: "same.rs".into(),
            preview: None,
            error: Some("old error".into()),
        });
        assert_eq!(w.preview, Some(PreviewState::Loading));
        assert!(!w.accepts_file_request(&req));
        w.select_session(&a.id);
        assert!(!w.accepts_file_request(&req));
    }

    #[test]
    fn background_queue_transcript_and_attachments_follow_original_session() {
        let mut w = WorkbenchState::new("a", "m");
        let a = meta("one", "a", 3);
        let b = meta("two", "b", 2);
        for m in [&a, &b] {
            w.apply_bridge_event(BridgeEvent::SessionOpened {
                meta: m.clone(),
                records: vec![],
            });
        }
        w.apply_bridge_event(BridgeEvent::Agent {
            session_id: a.id.clone(),
            event: AgentEvent::StateChanged {
                state: AgentState::Thinking,
            },
        });
        w.enqueue_prompt("next".into(), vec![]).unwrap();
        assert!(w.next_queued_command(&a.id).is_none());
        w.save_draft_text(&a.id, "original".into());
        w.select_session(&b.id);
        w.enqueue_prompt("B".into(), vec![]).unwrap();
        w.apply_bridge_event(BridgeEvent::Agent {
            session_id: a.id.clone(),
            event: AgentEvent::StateChanged {
                state: AgentState::Idle,
            },
        });
        w.attach_files_for(a.id.clone(), ["one.rs".into()]);
        w.apply_bridge_event(BridgeEvent::AudioTranscribed {
            session_id: a.id.clone(),
            text: Some("voice".into()),
            error: None,
        });
        assert!(w.active_attachments().is_empty());
        assert_eq!(w.draft_text_for(&b.id), "");
        assert_eq!(w.draft_text_for(&a.id), "original voice");
        assert!(
            matches!(w.next_queued_command(&a.id),Some(BridgeCommand::SendAgentCommand{session_id,command:UserCommand::SendMessage{content,..},..}) if session_id==a.id && content=="next")
        );
        assert!(w.next_queued_command(&a.id).is_none());
        assert!(w.active_state().unwrap().items.is_empty());
        w.apply_bridge_event(BridgeEvent::Agent {
            session_id: b.id.clone(),
            event: AgentEvent::StateChanged {
                state: AgentState::Cancelling,
            },
        });
        w.select_session(&a.id);
        w.apply_bridge_event(BridgeEvent::Agent {
            session_id: b.id.clone(),
            event: AgentEvent::TurnCancelled { turn_id: 1 },
        });
        assert!(
            matches!(w.next_queued_command(&b.id),Some(BridgeCommand::SendAgentCommand{session_id,..}) if session_id==b.id)
        );
        assert_eq!(w.active_attachments(), ["one.rs"]);
    }

    #[test]
    fn deletion_selects_an_openable_non_archived_session_or_clears_the_active_id() {
        let mut w = WorkbenchState::new("a", "m");
        let a = meta("a", "a", 3);
        let mut archived = meta("hidden", "c", 2);
        archived.archived = true;
        let b = meta("b", "b", 1);
        let worker = meta("worker", "b", 9).with_parent(&b.id);
        w.sessions = vec![a.clone(), worker, archived, b.clone()];
        w.select_session(&a.id);
        w.apply_bridge_event(BridgeEvent::SessionDeleted { session_id: a.id });
        assert_eq!(w.active_session_id.as_ref(), Some(&b.id));
        assert!(
            matches!(w.select_session(&b.id),Some(BridgeCommand::OpenSession{session_id})if session_id==b.id)
        );
        w.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: b.clone(),
            records: vec![],
        });
        assert!(w.submit_user_message("ready").is_some());
        w.apply_bridge_event(BridgeEvent::SessionDeleted { session_id: b.id });
        assert!(w.active_session_id.is_none());
    }

    #[test]
    fn project_order_survives_settings_round_trip_and_session_activity() {
        let mut state = WorkbenchState::new("a", "m");
        state.sessions = vec![
            meta("one", "a", 3),
            meta("two", "b", 2),
            meta("three", "c", 1),
        ];
        assert!(state.reorder_project(Path::new("c"), Path::new("a")));
        assert!(!state.reorder_project(Path::new("c"), Path::new("c")));
        state.settings.collapsed_projects.push("b".into());
        state.sessions[1].updated_at_ms = 4;
        state.settings =
            serde_json::from_value(serde_json::to_value(&state.settings).unwrap()).unwrap();
        let paths: Vec<_> = state
            .session_groups()
            .into_iter()
            .map(|g| g.workspace)
            .collect();
        assert_eq!(paths, vec![Path::new("c"), Path::new("a"), Path::new("b")]);
        assert_eq!(state.settings.collapsed_projects[0], Path::new("b"));
    }

    #[test]
    fn session_groups_bucket_by_primary_workspace() {
        let mut workbench = WorkbenchState::new("C:/alpha", "m");
        // Two repositories interleaved in time: the newest session is in `beta`, so `beta` has to
        // lead even though `alpha` supplies the first two rows of the flat ordering.
        workbench.sessions = vec![
            meta("b1", "C:/beta", 300),
            meta("a1", "C:/alpha", 200),
            meta("a2", "C:/alpha", 100),
        ];
        workbench.active_session_id = SessionId::new("a2").ok();

        let groups = workbench.session_groups();
        let headings: Vec<_> = groups
            .iter()
            .map(|group| group.workspace.to_string_lossy().into_owned())
            .collect();
        assert_eq!(headings, vec!["C:/beta", "C:/alpha"]);
        assert_eq!(groups[0].sessions.len(), 1);
        // Flat newest-first order survives inside a bucket.
        let alpha: Vec<_> = groups[1]
            .sessions
            .iter()
            .map(|meta| meta.id.as_str())
            .collect();
        assert_eq!(alpha, vec!["a1", "a2"]);
        assert!(groups.iter().all(|group| !group.pinned));
    }

    #[test]
    fn session_groups_keep_pinned_ahead_of_recents() {
        let mut workbench = WorkbenchState::new("C:/alpha", "m");
        workbench.sessions = vec![meta("r1", "C:/alpha", 500), meta("p1", "C:/beta", 100)];
        workbench
            .pinned_sessions
            .push(SessionId::new("p1").expect("valid id"));

        let groups = workbench.session_groups();
        assert!(groups[0].pinned, "the pinned group must lead");
        assert_eq!(groups[0].sessions[0].id.as_str(), "p1");
        assert!(!groups[1].pinned);
        assert_eq!(groups[1].sessions[0].id.as_str(), "r1");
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
                content: "hello".to_string(),
                images: Vec::new(),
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
                if *text == crate::i18n::fmt_turn_cancelled(state.locale, 1)
        ));
        assert_eq!(state.agent_state, AgentState::Idle);
    }

    #[test]
    fn cancel_notice_follows_the_workbench_language() {
        let mut workbench = WorkbenchState::new("C:/work", "deepseek-chat");
        let a = SessionMeta::new(
            SessionId::new("sess-locale").expect("valid session id"),
            "Locale probe",
            PathBuf::from("C:/work"),
            "deepseek-chat",
        );
        workbench.apply_bridge_event(BridgeEvent::SessionCreated { meta: a.clone() });
        workbench.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: a.clone(),
            records: Vec::new(),
        });
        workbench.select_session(&a.id);
        workbench.set_language_setting(LanguageSetting::Fixed(Locale::ZhCn));

        let state = workbench.active_state_mut().expect("active state");
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
        state.apply_event(AgentEvent::TurnCancelled { turn_id: 4 });
        assert!(
            matches!(
                state.items.last(),
                Some(TimelineItem::SystemNotice { text, .. }) if text == "第 4 轮已取消"
            ),
            "the cancellation notice is localized for the active session"
        );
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
            Some(TimelineItem::TurnFailure { turn_id: 1, message, expanded: true, dismissed: false, .. })
                if message == "provider unreachable"
        ));
    }

    #[test]
    fn failure_user_turn_index_maps_to_owning_user_prompt() {
        let mut state = AppState::new(".", "gpt-4o-mini");
        let _ = state.submit_user_message("first prompt");
        state.apply_event(AgentEvent::TurnCompleted {
            turn_id: 1,
            final_text: "done".into(),
        });
        let _ = state.submit_user_message("second prompt");
        state.apply_event(AgentEvent::Error {
            turn_id: Some(2),
            message: "maximum of 20 steps reached without a final answer; turn aborted".into(),
        });
        let failure_id = state.continuable_failure().expect("latest failure");
        assert_eq!(state.failure_user_turn_index(failure_id), Some(1));
    }

    #[test]
    fn turn_failure_actions_do_not_replay_or_delete_runtime_history() {
        let persisted = SessionRecord::Error {
            timestamp_ms: 42,
            turn_id: Some(42),
            message: "raw <untrusted> [link](https://example.test)".into(),
        };
        let records = [persisted];
        let mut state = AppState::from_meta_and_records(&meta("failure", "Fixture", 42), &records);
        let id = state.continuable_failure().expect("idle replayed failure");
        assert!(state.change_failure_presentation(id, false));
        assert!(matches!(
            state.items.last(),
            Some(TimelineItem::TurnFailure {
                expanded: false,
                dismissed: false,
                ..
            })
        ));
        assert_eq!(state.continuable_failure(), Some(id));
        state.agent_state = AgentState::Thinking;
        assert_eq!(state.continuable_failure(), None);
        state.agent_state = AgentState::Idle;
        state.pending_approval = Some(diff_request("fixture"));
        assert_eq!(state.continuable_failure(), None);
        state.pending_approval = None;
        assert!(
            matches!(state.submit_user_message("continue"), Some(UserCommand::SendMessage {
            content, images
        }) if content == "continue" && images.is_empty())
        );
        assert_eq!(state.continuable_failure(), None);
        assert!(state.change_failure_presentation(id, true));
        assert!(
            matches!(state.items.first(), Some(TimelineItem::TurnFailure {
            turn_id: 42, dismissed: true, message, ..
        }) if message.contains("<untrusted>"))
        );
        let replay = AppState::from_meta_and_records(&meta("failure", "Fixture", 42), &records);
        assert_eq!(replay.continuable_failure(), Some(id));
    }

    #[test]
    fn failed_turn_stops_its_clock_before_a_fresh_turn() {
        let mut state = started_state();
        let old_start = Instant::now() - Duration::from_secs(60);
        state.turn_started_at = Some(old_start);
        state.turn_latest_usage = Some((10, 20));
        state.apply_event(AgentEvent::Error {
            turn_id: Some(1),
            message: "known failure".into(),
        });
        assert!(
            state.turn_presentation[&1]
                .elapsed_ms
                .is_some_and(|ms| ms >= 60_000)
        );
        assert_eq!(state.turn_started_at, None);
        assert_eq!(state.turn_latest_usage, None);
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Idle,
        });
        let recovery_start = Instant::now();
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
        assert!(
            state
                .turn_started_at
                .is_some_and(|start| start >= recovery_start)
        );
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 2,
            delta: "ok".into(),
        });
        state.apply_event(AgentEvent::TurnCompleted {
            turn_id: 2,
            final_text: "ok".into(),
        });
        assert!(
            state.turn_presentation[&2]
                .elapsed_ms
                .is_some_and(|ms| { ms <= recovery_start.elapsed().as_millis() })
        );
    }

    #[test]
    fn failure_continuation_receipt_preserves_draft_and_waits_for_runtime_start() {
        for receipt_first in [false, true] {
            let mut w = WorkbenchState::new("C:/work", "fixture");
            let session = meta("failure", "C:/work", 13);
            let records = vec![
                SessionRecord::UserMessage { timestamp_ms: 1, turn_id: 13, content: "repair".into(), images: vec![] },
                SessionRecord::ModelInterrupted { timestamp_ms: 2, turn_id: 13, partial_text: "retained".into(), had_reasoning: false, exhausted: true },
                SessionRecord::Error { timestamp_ms: 3, turn_id: Some(13), message: "Tool arguments include a field not supported by this tool; Regenerated output did not match the visible prefix".into() },
            ];
            w.apply_bridge_event(BridgeEvent::SessionOpened {
                meta: session.clone(),
                records,
            });
            w.save_draft_text(&session.id, "unsent draft".into());
            w.attach_files(["draft.rs".into()]);
            let id = w.active_state().unwrap().continuable_failure().unwrap();
            let before = w.active_state().unwrap().items.len();
            let cmd = w
                .begin_failure_continuation(id, "continue existing work")
                .unwrap();
            let BridgeCommand::ContinueFailedTurn {
                ticket, turn_id, ..
            } = cmd
            else {
                panic!("wrong command")
            };
            assert_eq!(turn_id, 13);
            assert_eq!(w.active_continuation_card(), Some(id));
            assert!(w.begin_failure_continuation(id, "duplicate").is_none());
            assert!(w.submit_user_message("other").is_none());
            assert_eq!(w.active_state().unwrap().items.len(), before);
            // A stale receipt cannot unlock or append to this conversation.
            w.apply_bridge_event(BridgeEvent::ManualContinuationSettled {
                session_id: session.id.clone(),
                ticket: ticket + 1,
                delivered: false,
            });
            assert_eq!(w.active_continuation_card(), Some(id));
            let accepted = BridgeEvent::ManualContinuationSettled {
                session_id: session.id.clone(),
                ticket,
                delivered: true,
            };
            let thinking = BridgeEvent::Agent {
                session_id: session.id.clone(),
                event: AgentEvent::StateChanged {
                    state: AgentState::Thinking,
                },
            };
            if receipt_first {
                w.apply_bridge_event(accepted.clone());
                assert_eq!(w.active_continuation_card(), Some(id));
                w.apply_bridge_event(thinking);
            } else {
                w.apply_bridge_event(thinking);
                w.apply_bridge_event(accepted.clone());
            }
            w.apply_bridge_event(accepted);
            let state = w.active_state().unwrap();
            assert_eq!(state.items.len(), before + 1);
            assert!(
                matches!(state.items.last(), Some(TimelineItem::UserMessage { text, images, .. }) if text == "continue existing work" && images.is_empty())
            );
            assert!(state.items.iter().any(|item| matches!(item, TimelineItem::AssistantMessage { text, .. } if text == "retained")));
            assert_eq!(state.agent_state, AgentState::Thinking);
            assert_eq!(w.active_continuation_card(), None);
            assert_eq!(w.draft_text_for(&session.id), "unsent draft");
            assert_eq!(w.active_attachments(), ["draft.rs"]);
        }
    }

    #[test]
    fn accepted_continuation_releases_gate_on_new_error_before_thinking_in_either_receipt_order() {
        for receipt_first in [false, true] {
            let mut w = WorkbenchState::new("C:/work", "fixture");
            let session = meta("failure", "C:/work", 13);
            w.apply_bridge_event(BridgeEvent::SessionOpened {
                meta: session.clone(),
                records: vec![
                    SessionRecord::UserMessage {
                        timestamp_ms: 1,
                        turn_id: 13,
                        content: "repair".into(),
                        images: vec![],
                    },
                    SessionRecord::Error {
                        timestamp_ms: 2,
                        turn_id: Some(13),
                        message: "interrupted".into(),
                    },
                ],
            });
            let id = w.active_state().unwrap().continuable_failure().unwrap();
            let BridgeCommand::ContinueFailedTurn { ticket, .. } =
                w.begin_failure_continuation(id, "continue").unwrap()
            else {
                panic!()
            };
            let receipt = BridgeEvent::ManualContinuationSettled {
                session_id: session.id.clone(),
                ticket,
                delivered: true,
            };
            let idle = BridgeEvent::Agent {
                session_id: session.id.clone(),
                event: AgentEvent::StateChanged {
                    state: AgentState::Idle,
                },
            };
            if receipt_first {
                w.apply_bridge_event(receipt.clone());
            }
            // The previous turn's delayed Idle is not evidence of the new turn starting.
            w.apply_bridge_event(idle.clone());
            assert_eq!(w.active_continuation_card(), Some(id));
            w.apply_bridge_event(BridgeEvent::Agent {
                session_id: session.id.clone(),
                event: AgentEvent::Error {
                    turn_id: Some(14),
                    message: "workspace unavailable".into(),
                },
            });
            if !receipt_first {
                w.apply_bridge_event(receipt);
            }
            w.apply_bridge_event(idle);
            assert_eq!(w.active_continuation_card(), None);
            let state = w.active_state().unwrap();
            assert_eq!(state.items.iter().filter(|item| matches!(item, TimelineItem::UserMessage { text, .. } if text == "continue")).count(), 1);
            assert!(
                matches!(state.items.last(), Some(TimelineItem::TurnFailure { turn_id: 14, message, .. }) if message == "workspace unavailable")
            );
            assert_ne!(state.continuable_failure(), Some(id));
            assert!(state.continuable_failure().is_some());
        }
    }

    #[test]
    fn rejected_failure_continuation_retains_latest_card_without_phantom_prompt() {
        let mut w = WorkbenchState::new("C:/work", "fixture");
        let session = meta("failure", "C:/work", 13);
        w.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: session.clone(),
            records: vec![
                SessionRecord::UserMessage {
                    timestamp_ms: 1,
                    turn_id: 13,
                    content: "repair".into(),
                    images: vec![],
                },
                SessionRecord::Error {
                    timestamp_ms: 2,
                    turn_id: Some(13),
                    message: "interrupted".into(),
                },
            ],
        });
        let id = w.active_state().unwrap().continuable_failure().unwrap();
        let before = w.active_state().unwrap().items.len();
        let BridgeCommand::ContinueFailedTurn { ticket, .. } =
            w.begin_failure_continuation(id, "continue").unwrap()
        else {
            panic!()
        };
        w.apply_bridge_event(BridgeEvent::ManualContinuationSettled {
            session_id: session.id.clone(),
            ticket,
            delivered: false,
        });
        assert_eq!(w.active_continuation_card(), None);
        assert_eq!(w.active_state().unwrap().items.len(), before);
        assert_eq!(w.active_state().unwrap().continuable_failure(), Some(id));
        assert!(w.begin_failure_continuation(id, "try again").is_some());
    }

    #[test]
    fn separate_followup_submission_keeps_existing_composer_text() {
        let mut w = WorkbenchState::new("C:/work", "fixture");
        let session = meta("failure", "C:/work", 42);
        w.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: session.clone(),
            records: Vec::new(),
        });
        w.save_draft_text(&session.id, "unsent composer draft".into());
        assert!(matches!(
            w.submit_user_message_with_images("continue", Vec::new()),
            Some(BridgeCommand::SendAgentCommand {
                session_id,
                command: UserCommand::SendMessage { content, images },
                ..
            }) if session_id == session.id && content == "continue" && images.is_empty()
        ));
        assert_eq!(w.draft_text_for(&session.id), "unsent composer draft");
    }

    #[test]
    fn non_turn_error_remains_a_notice_with_no_continue_action() {
        let mut state = AppState::new("fixture", "fixture");
        state.apply_event(AgentEvent::Error {
            turn_id: None,
            message: "bridge down".into(),
        });
        assert!(
            matches!(state.items.last(), Some(TimelineItem::SystemNotice {
            level: NoticeLevel::Error, text, ..
        }) if text == "bridge down")
        );
        assert_eq!(state.continuable_failure(), None);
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
    fn sidebar_completion_is_unread_only_for_the_background_session_until_opened() {
        let mut w = WorkbenchState::new("C:/fixture", "model");
        let a = meta("sess-alpha", "A");
        let b = meta("sess-beta", "B");
        let c = meta("sess-gamma", "C");
        w.apply_bridge_event(BridgeEvent::SessionsLoaded {
            sessions: vec![a.clone(), b.clone(), c.clone()],
        });
        w.select_session(&a.id);
        let send = |w: &mut WorkbenchState, id: &SessionId, event| {
            w.apply_bridge_event(BridgeEvent::Agent {
                session_id: id.clone(),
                event,
            })
        };
        let start = || AgentEvent::StateChanged {
            state: AgentState::Thinking,
        };
        let idle = || AgentEvent::StateChanged {
            state: AgentState::Idle,
        };
        let finish = |turn_id| AgentEvent::TurnCompleted {
            turn_id,
            final_text: "done".into(),
        };
        for m in [&a, &b, &c] {
            send(&mut w, &m.id, start());
            assert_eq!(w.session_status(&m.id), SidebarStatus::Running);
            send(&mut w, &m.id, finish(1));
            send(&mut w, &m.id, idle());
        }
        assert_eq!(w.session_status(&a.id), SidebarStatus::Idle); // already visible
        assert_eq!(w.session_status(&b.id), SidebarStatus::Completed);
        assert_eq!(w.session_status(&c.id), SidebarStatus::Completed);
        let stale = w.sessions.clone();
        let mut reopened = WorkbenchState::new("C:/fixture", "model");
        reopened.apply_bridge_event(BridgeEvent::SessionsLoaded {
            sessions: stale.clone(),
        });
        assert!(reopened.states.is_empty());
        assert_eq!(reopened.session_status(&b.id), SidebarStatus::Completed);
        reopened.select_session(&b.id);
        assert_eq!(reopened.session_status(&b.id), SidebarStatus::Idle);
        assert_eq!(reopened.session_status(&c.id), SidebarStatus::Completed);
        w.select_session(&b.id);
        assert_eq!(w.session_status(&b.id), SidebarStatus::Idle);
        assert_eq!(w.session_status(&c.id), SidebarStatus::Completed);
        w.select_session(&a.id);
        w.apply_bridge_event(BridgeEvent::SessionsLoaded { sessions: stale });
        send(&mut w, &b.id, finish(1)); // duplicate terminal event is not a new completion
        assert_eq!(w.session_status(&b.id), SidebarStatus::Idle);
        // Running takes priority; selecting it does not complete the turn.
        send(&mut w, &c.id, start());
        w.select_session(&c.id);
        assert_eq!(w.session_status(&c.id), SidebarStatus::Running);
        send(&mut w, &c.id, finish(2));
        send(&mut w, &c.id, idle());
        assert_eq!(w.session_status(&c.id), SidebarStatus::Idle);
        assert_eq!(w.take_completion_receipts().len(), 4);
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
    fn session_metrics_follow_active_session_not_profile_and_replay_is_idempotent() {
        let a = meta("metrics-a", "a");
        let b = meta("metrics-b", "b");
        let counters: quench_core::metrics::TurnMetrics = serde_json::from_value(json!({
            "revision": 2, "steps": 3, "prompt": 41, "output": 7, "total": 48
        }))
        .unwrap();
        let records = vec![SessionRecord::TurnMetrics {
            timestamp_ms: 1,
            turn_id: 1,
            metrics: counters.clone(),
        }];
        let mut workbench = WorkbenchState::new("C:/work", "model-one");
        workbench.apply_bridge_event(BridgeEvent::SessionsLoaded {
            sessions: vec![a.clone(), b.clone()],
        });
        workbench.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: a.clone(),
            records,
        });
        workbench.apply_bridge_event(BridgeEvent::Agent {
            session_id: a.id.clone(),
            event: AgentEvent::TurnMetrics {
                turn_id: 1,
                metrics: counters,
            },
        });
        let active = workbench.active_state_mut().unwrap();
        active.model = "model-two".into();
        assert!(active.items.is_empty(), "telemetry isn't a transcript row");
        assert_eq!(active.session_metrics.stats().total_tokens, Some(48));
        workbench.select_session(&b.id);
        workbench.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: b,
            records: Vec::new(),
        });
        assert_eq!(
            workbench
                .active_state()
                .unwrap()
                .session_metrics
                .stats()
                .turns,
            0
        );
        assert_eq!(workbench.states[&a.id].session_metrics.stats().steps, 3);
    }

    #[test]
    fn process_status_replay_uses_terminal_records_not_tool_errors() {
        let m = meta("process-test", "a");
        let request = SessionRecord::ToolCallRequested {
            timestamp_ms: 2,
            turn_id: 1,
            call_id: "x".into(),
            tool_name: "run_command".into(),
            arguments: serde_json::json!({}),
        };
        let failed = SessionRecord::ToolCallFinished {
            timestamp_ms: 3,
            turn_id: 1,
            call_id: "x".into(),
            tool_name: "run_command".into(),
            output: "error".into(),
            is_error: true,
        };
        let message = |content: &str, tool_calls: Vec<quench_core::ToolCall>| {
            SessionRecord::AssistantMessage {
                timestamp_ms: 4,
                turn_id: 1,
                content: content.into(),
                reasoning_content: None,
                tool_calls,
            }
        };
        let outcome = |records: &[SessionRecord]| {
            AppState::from_meta_and_records(&m, records)
                .turn_presentation
                .get(&1)
                .and_then(|p| p.outcome)
        };
        let mut records = vec![
            message(
                "trying",
                vec![quench_core::ToolCall::new("x", "run_command", "{}")],
            ),
            request.clone(),
            failed,
        ];
        assert_eq!(
            outcome(&records),
            None,
            "completed/failed tool != completed/failed turn"
        );
        // An empty final reply still has a terminal assistant step in Quench's log.
        records.push(message("", vec![]));
        assert_eq!(outcome(&records), Some(TurnOutcome::Completed));
        records.push(SessionRecord::Compacted {
            timestamp_ms: 5,
            turn_id: Some(1),
            summary: "checkpoint".into(),
            kept_messages: Vec::new(),
            before_messages: 4,
            after_messages: 1,
        });
        assert_eq!(outcome(&records), Some(TurnOutcome::Completed));
        // Legacy narration can be followed by a separately logged request.
        assert_eq!(
            outcome(&[message("working on it", vec![]), request.clone()]),
            None
        );
        assert_eq!(
            outcome(&[
                request.clone(),
                SessionRecord::TurnCancelled {
                    timestamp_ms: 7,
                    turn_id: 1
                }
            ]),
            Some(TurnOutcome::Stopped)
        );
        assert_eq!(
            outcome(&[
                request,
                SessionRecord::Error {
                    timestamp_ms: 7,
                    turn_id: Some(1),
                    message: "provider failed".into()
                }
            ]),
            Some(TurnOutcome::Failed)
        );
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
    fn image_only_rows_survive_replay_and_share_render_snapshots() {
        let image = "data:image/png;base64,dGVzdA==".to_owned();
        let mut live = AppState::new("a", "m");
        live.submit_user_message_with_images("", vec![image.clone()])
            .unwrap();
        let records = vec![
            SessionRecord::UsageUpdated {
                timestamp_ms: 1,
                turn_id: 1,
                prompt_tokens: 1,
                completion_tokens: 1,
            },
            SessionRecord::UserMessage {
                timestamp_ms: 2,
                turn_id: 1,
                content: String::new(),
                images: vec![image],
            },
        ];
        let mut replay = AppState::from_meta_and_records(&meta("a", "test"), &records);
        assert!(live.items.iter().eq(replay.items.iter()));
        assert!(matches!(&live.items[0],TimelineItem::UserMessage{images,..} if images.len()==1));
        assert_eq!(replay.transcript_block(0), None);
        assert_eq!(replay.transcript_block(1), Some(0));
        let original = replay.items.clone();
        assert!(std::ptr::eq(original.blocks(), replay.items.blocks()));
        assert!(std::ptr::eq(&original[0], &replay.items[0]));
        assert_eq!(original.turn_positions().as_ref(), &[(0, 0)]);
        assert!(std::sync::Arc::ptr_eq(
            &original.turn_positions(),
            &replay.items.turn_positions()
        ));
        replay.push_notice(NoticeLevel::Info, "changed");
        assert_eq!(original.blocks().len(), 1);
        assert_eq!(replay.items.blocks().len(), 2);
        let user = original[0].clone();
        replay.items.push(user);
        assert_eq!(original.turn_positions().as_ref(), &[(0, 0)]);
        assert_eq!(replay.items.turn_positions().as_ref(), &[(0, 0), (2, 2)]);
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
                images: Vec::new(),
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
        assert_eq!(state.items.len(), 9);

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
        assert_eq!(notices, 1);
        assert!(state.items.iter().any(|item| matches!(item,
            TimelineItem::TurnFailure { turn_id: 2, message, expanded: true, dismissed: false, .. }
                if message == "approval rejected"
        )));
        let assistants: Vec<&TimelineItem> = state
            .items
            .iter()
            .filter(|item| item.as_assistant().is_some())
            .collect();
        // Keep the reasoning-only row for the process disclosure.
        assert_eq!(assistants.len(), 2);
        assert!(assistants.iter().any(|item| matches!(item,
            TimelineItem::AssistantMessage { text, reasoning, .. } if text.is_empty() && !reasoning.is_empty())));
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

        workbench.apply_bridge_event(BridgeEvent::WorktreeDiffFailed {
            session_id: created.id.clone(),
            message: "git exited with status 128".to_string(),
        });
        assert!(
            workbench
                .active_state()
                .expect("active state")
                .worktree_diff
                .is_none(),
            "a failed query clears the stale summary"
        );
        assert_eq!(
            workbench.worktree_diff_error.as_deref(),
            Some("git exited with status 128"),
            "the drawer can explain why the diff is missing"
        );
        workbench.apply_bridge_event(BridgeEvent::WorktreeDiffLoaded {
            session_id: created.id.clone(),
            summary: WorktreeDiffSummary {
                base_branch: "main".to_string(),
                files: Vec::new(),
                total_insertions: 5,
                total_deletions: 0,
            },
        });
        assert!(
            workbench.worktree_diff_error.is_none(),
            "a successful reload clears the error"
        );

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
        // Every toggle bumps the animation epoch exactly once, so the sidebar plays a
        // single enter/exit transition per click rather than on every repaint.
        assert_eq!(workbench.sidebar_epoch, 2);
        workbench.toggle_sidebar();
        assert_eq!(workbench.sidebar_epoch, 3);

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
            kind: quench_core::ProviderKind::OpenAi,
            api_base: "https://api.example.com/v1".to_string(),
            model: model.to_string(),
            api_key: "sk-test-secret".to_string(),
            available_models: Vec::new(),
        }
    }

    #[test]
    fn queued_prompt_survives_idle_before_permission_save_and_failure() {
        for success in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let mut meta = SessionMeta::new(SessionId::generate(), "A", root.path(), "fixture");
            let id = meta.id.clone();
            let mut w = WorkbenchState::new(root.path(), "fixture");
            w.apply_bridge_event(BridgeEvent::SessionOpened {
                meta: meta.clone(),
                records: vec![],
            });
            w.apply_bridge_event(BridgeEvent::Agent {
                session_id: id.clone(),
                event: AgentEvent::StateChanged {
                    state: AgentState::Thinking,
                },
            });
            let queued = w.enqueue_prompt("next".into(), vec![]).unwrap();
            assert!(w.set_permission_mode(PermissionMode::AcceptEdits).is_some());
            w.apply_bridge_event(BridgeEvent::Agent {
                session_id: id.clone(),
                event: AgentEvent::StateChanged {
                    state: AgentState::Idle,
                },
            });
            assert!(w.next_queued_command(&id).is_none());
            assert_eq!(w.active_queued_prompts()[0].id, queued);
            if success {
                let mut execution = quench_core::session::SessionExecution::bind(&meta).unwrap();
                execution.permission_mode = PermissionMode::AcceptEdits;
                meta.execution = Some(execution);
                meta.execution_revision += 1;
                w.apply_bridge_event(BridgeEvent::SessionExecutionSaved { meta });
            } else {
                w.apply_bridge_event(BridgeEvent::Error {
                    session_id: Some(id.clone()),
                    message: "save failed".into(),
                });
                assert!(w.next_queued_command(&id).is_none());
                assert!(w.prioritize_queued_prompt(queued));
            }
            assert!(w.next_queued_command(&id).is_some());
            assert!(w.next_queued_command(&id).is_none());
        }
    }

    #[test]
    fn session_execution_choices_confirm_once_and_late_metadata_cannot_elevate_other_chats() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = SessionMeta::new(SessionId::generate(), "A", dir.path(), "fixture");
        let b = SessionMeta::new(SessionId::generate(), "B", dir.path(), "fixture");
        let mut w = WorkbenchState::new(dir.path(), "fixture");
        // Old histories get no implicitly elevated mode from a global default.
        w.settings.agent_mode = AgentMode::Goal;
        w.settings.permission_mode = PermissionMode::Auto;
        w.apply_bridge_event(BridgeEvent::SessionsLoaded {
            sessions: vec![a.clone(), b.clone()],
        });
        w.select_session(&a.id).unwrap();
        assert_eq!(
            (w.agent_mode, w.permission_mode),
            (AgentMode::Agent, PermissionMode::Ask)
        );
        let choice = w.set_permission_mode(PermissionMode::Auto).unwrap();
        assert!(
            matches!(choice,BridgeCommand::UpdateSessionModes{ref session_id,ref workspace,expected_revision:0,..} if *session_id==a.id && workspace==dir.path())
        );
        assert!(w.execution_save_pending());
        assert_eq!(w.permission_mode, PermissionMode::Ask);
        let stale = a.clone();
        let mut e = quench_core::session::SessionExecution::bind(&a).unwrap();
        e.permission_mode = PermissionMode::Auto;
        a.execution = Some(e);
        a.execution_revision = 1;
        w.select_session(&b.id).unwrap();
        w.apply_bridge_event(BridgeEvent::SessionExecutionSaved { meta: a.clone() });
        assert_eq!(w.permission_mode, PermissionMode::Ask);
        w.apply_bridge_event(BridgeEvent::SessionsLoaded {
            sessions: vec![stale.clone(), b.clone()],
        });
        w.select_session(&a.id).unwrap();
        assert_eq!(w.permission_mode, PermissionMode::Auto);
        w.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: stale,
            records: vec![],
        });
        assert_eq!(w.permission_mode, PermissionMode::Auto);
        assert!(w.set_permission_mode(PermissionMode::Ask).is_some());
        w.apply_bridge_event(BridgeEvent::Error {
            session_id: Some(a.id.clone()),
            message: "simulated save failure".into(),
        });
        assert!(!w.execution_save_pending());
        assert_eq!(w.permission_mode, PermissionMode::Auto);
        let mut moved = a.clone();
        moved.workspace = dir.path().join("another");
        w.apply_bridge_event(BridgeEvent::SessionUpdated { meta: moved });
        assert_eq!(
            (w.agent_mode, w.permission_mode),
            (AgentMode::Agent, PermissionMode::Ask)
        );
    }

    #[test]
    fn composer_selection_restores_on_switch_preview_and_settings_reload() {
        use quench_core::session_model::SessionModel;
        let a = profile("local-a", "shared");
        let mut b = profile("local-b", "shared");
        b.available_models = vec!["alt".into()];
        let settings = AppSettings {
            active_profile_id: Some(a.id.clone()),
            profiles: vec![a, b],
            ..Default::default()
        };
        let mut w = WorkbenchState::new("fixture", "default");
        w.apply_bridge_event(BridgeEvent::SettingsLoaded {
            settings: settings.clone(),
            needs_onboarding: false,
        });
        let mut one = meta("one", "one");
        let mut two = meta("two", "two");
        one.model_selection =
            SessionModel::pick(&settings, "local-b", "alt", Some(ThinkingLevel::High));
        two.model_selection =
            SessionModel::pick(&settings, "local-a", "shared", Some(ThinkingLevel::Low));
        for m in [&one, &two] {
            w.apply_bridge_event(BridgeEvent::SessionCreated { meta: m.clone() });
        }
        assert_eq!(w.thinking_level, ThinkingLevel::Low);
        w.select_session(&one.id);
        assert_eq!(
            w.composer_settings().active_profile().unwrap().id,
            "local-b"
        );
        assert_eq!(w.composer_settings().active_profile().unwrap().model, "alt");
        assert_eq!(w.thinking_level, ThinkingLevel::High);
        let archive = AppState::from_meta_and_records(&one, &[]);
        w.install_browsed_transcript(one.id.clone(), archive, 128);
        assert_eq!(w.active_state().unwrap().model, "alt");
        w.apply_bridge_event(BridgeEvent::SettingsSaved {
            settings: settings.clone(),
        });
        assert_eq!(w.thinking_level, ThinkingLevel::High);
        assert_eq!(w.active_state().unwrap().model, "alt");
        w.select_session(&two.id);
        assert_eq!(
            w.composer_settings().active_profile().unwrap().id,
            "local-a"
        );
        assert_eq!(w.thinking_level, ThinkingLevel::Low);
        assert_eq!(w.settings, settings);
        let mut removed = settings;
        removed.profiles.retain(|p| p.id != "local-b");
        w.apply_bridge_event(BridgeEvent::SettingsSaved { settings: removed });
        w.select_session(&one.id);
        assert_eq!(
            w.composer_settings().active_profile().unwrap().id,
            "local-a"
        );
        assert_eq!(w.active_state().unwrap().model, "shared");
    }

    #[test]
    fn manual_compaction_replays_as_a_standalone_expandable_activity() {
        let records = vec![
            SessionRecord::UserMessage {
                timestamp_ms: 1,
                turn_id: 1,
                content: "one".to_string(),
                images: Vec::new(),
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
                    ..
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
    fn replayed_checkpoint_stays_with_its_turn_and_manual_action_stays_independent() {
        let assistant = |turn_id| SessionRecord::AssistantMessage {
            timestamp_ms: 1,
            turn_id,
            content: "answer".into(),
            reasoning_content: None,
            tool_calls: vec![],
        };
        let checkpoint = |turn_id| SessionRecord::Compacted {
            timestamp_ms: 2,
            turn_id,
            summary: "checkpoint detail".into(),
            kept_messages: vec![],
            before_messages: 12,
            after_messages: 4,
        };
        let records = [
            checkpoint(Some(5)),
            assistant(5),
            checkpoint(None),
            assistant(6),
        ];
        let mut state = AppState::from_meta_and_records(&meta("fixture", "folds"), &records);
        assert_eq!(
            state.items.blocks(),
            [
                TimelineBlock::AssistantTurn {
                    indices: 0..2,
                    turn_id: 5
                },
                TimelineBlock::Single(2),
                TimelineBlock::AssistantTurn {
                    indices: 3..4,
                    turn_id: 6
                },
            ]
        );
        assert_eq!(state.reveal_transcript_row(0), Some(0));
        assert!(matches!(
            state.items.get(0),
            Some(TimelineItem::ContextCompacted { expanded: true, .. })
        ));
    }

    #[test]
    fn nested_stream_output_reuses_layout_and_remeasures_the_visible_turn() {
        let mut state = AppState::new("C:/scratch", "fixture");
        for id in ["stream", "other"] {
            state.apply_event(AgentEvent::ToolCallRequested {
                turn_id: 4,
                call_id: id.into(),
                tool_name: "run_command".into(),
                arguments: serde_json::json!({"command":"echo ok"}),
            });
        }
        let before = state.items.clone();
        let blocks = before.blocks();
        let effect = state.apply_event(AgentEvent::CommandOutput {
            turn_id: 4,
            call_id: "stream".into(),
            chunk: "first line".into(),
            stream: quench_core::OutputStream::Stdout,
        });
        assert!(effect.updated_last);
        assert!(
            std::ptr::eq(blocks, state.items.blocks()),
            "streaming must not invalidate the structural index"
        );
        assert!(
            matches!(&before[0], TimelineItem::ToolCallCard { command_output, .. } if command_output.is_empty())
        );
        assert!(
            matches!(&state.items[0], TimelineItem::ToolCallCard { command_output, .. } if command_output == "first line")
        );
        let effect = state.apply_event(AgentEvent::ToolCallFinished {
            turn_id: 4,
            call_id: "stream".into(),
            tool_name: "run_command".into(),
            output: "finished".into(),
            is_error: false,
        });
        assert!(effect.updated_last);
        assert!(
            matches!(&state.items[0], TimelineItem::ToolCallCard { command_output, output, status:ToolCardStatus::Succeeded, .. }
            if command_output == "first line" && output == "finished")
        );
    }

    #[test]
    fn acp_fold_does_not_insert_a_duplicate_transient_checkpoint() {
        let mut state = AppState::new("C:/scratch", "fixture");
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 4,
            call_id: "fold".into(),
            tool_name: "compress".into(),
            arguments: serde_json::json!({"content":"note"}),
        });
        state.last_prompt_tokens = Some(800);
        let effect = state.apply_event(AgentEvent::ContextCompacted {
            turn_id: Some(4),
            before_messages: 8,
            after_messages: 3,
            summary_preview: "folded".into(),
        });
        assert!(effect.repaint && !effect.appended);
        assert_eq!(state.last_prompt_tokens, None);
        assert_eq!(state.items.len(), 1);
        assert_eq!(
            state.items.blocks(),
            [TimelineBlock::AssistantTurn {
                indices: 0..1,
                turn_id: 4
            }]
        );
    }

    #[test]
    fn model_interrupt_replay_retains_partial_once_without_faking_a_running_or_successful_retry() {
        let meta = preview_fixture_session("retry", "project");
        let mut records = vec![
            SessionRecord::ModelRetry {
                timestamp_ms: 1,
                turn_id: 7,
                attempt: 1,
                max_attempts: 3,
                delay_ms: 500,
                reason: "stream interrupted".into(),
            },
            SessionRecord::ModelInterrupted {
                timestamp_ms: 2,
                turn_id: 7,
                partial_text: "Partial visible answer".into(),
                had_reasoning: true,
                exhausted: false,
            },
        ];
        let unfinished = AppState::from_meta_and_records(&meta, &records);
        assert!(unfinished.retry_status.is_none());
        assert_eq!(unfinished.turn_presentation[&7].outcome, None);
        records.push(SessionRecord::Error {
            timestamp_ms: 3,
            turn_id: Some(7),
            message: "stream interrupted".into(),
        });
        let state = AppState::from_meta_and_records(&meta, &records);
        let p = state.turn_presentation[&7];
        assert_eq!(
            (p.retry_notices, p.interrupted, p.outcome),
            (
                1,
                Some(ModelStopCause::UnsafeReplay),
                Some(TurnOutcome::Failed)
            )
        );
        assert!(state.retry_status.is_none());
        assert_eq!(state.items.iter().filter(|x|matches!(x,TimelineItem::AssistantMessage{text,reasoning,streaming:false,..} if text=="Partial visible answer" && reasoning.is_empty())).count(),1);
        assert_eq!(
            state
                .items
                .iter()
                .filter(|x| matches!(x, TimelineItem::TurnFailure { .. }))
                .count(),
            1
        );
        let mut live = AppState::new("C:/work", "fixture");
        live.apply_event(AgentEvent::TextDelta {
            turn_id: 7,
            delta: "Partial visible answer".into(),
        });
        live.apply_event(AgentEvent::ModelInterrupted {
            turn_id: 7,
            partial_text: "Partial visible answer".into(),
            had_reasoning: true,
            exhausted: false,
        });
        live.apply_event(AgentEvent::Error {
            turn_id: Some(7),
            message: "interrupted".into(),
        });
        assert_eq!(live.items.iter().filter(|x|matches!(x,TimelineItem::AssistantMessage{text,..} if text=="Partial visible answer")).count(),1);
        assert!(
            matches!(live.apply_event(AgentEvent::Retrying {turn_id:7,attempt:2,max_attempts:3,delay_ms:1000,reason:"late".into()}), e if !e.repaint)
        );
        assert!(live.retry_status.is_none());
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
    fn last_request_context_is_session_scoped_replayable_and_never_uses_lifetime_as_input() {
        use quench_core::metrics::{RequestContext, TurnMetrics};
        let session = preview_fixture_session("ctx-a", "project");
        let legacy = SessionRecord::UsageUpdated {
            timestamp_ms: 1,
            turn_id: 1,
            prompt_tokens: 813,
            completion_tokens: 100,
        };
        let ctx = RequestContext {
            request: 2,
            system: 4,
            conversation: 10,
            tool_schemas: 6,
            reported_prompt: Some(29),
            ..Default::default()
        };
        let mut metrics = TurnMetrics::default();
        metrics.context = Some(ctx);
        let checkpoint = SessionRecord::TurnMetrics {
            timestamp_ms: 2,
            turn_id: 2,
            metrics,
        };
        let replay = |records: &[SessionRecord]| {
            use quench_core::{FileSessionStore, SessionStore as _};
            let dir = tempfile::tempdir().unwrap();
            let store = FileSessionStore::open(dir.path()).unwrap();
            store.save_meta(&session).unwrap();
            for record in records {
                store.append_record(&session.id, record).unwrap();
            }
            drop(store);
            let reopened = FileSessionStore::open(dir.path()).unwrap();
            AppState::from_meta_and_records(
                &reopened.load_meta(&session.id).unwrap().unwrap(),
                &reopened.load_records(&session.id).unwrap(),
            )
        };
        let legacy_state = replay(std::slice::from_ref(&legacy));
        assert_eq!(legacy_state.context_tokens_used(), 813);
        assert!(legacy_state.request_context.is_none());
        let measured = replay(&[legacy.clone(), checkpoint.clone()]);
        assert_eq!(measured.context_tokens_used(), 29);
        assert_eq!(measured.request_context, Some(ctx));
        assert_eq!(measured.prompt_tokens, 813);
        let fresh =
            AppState::from_meta_and_records(&preview_fixture_session("ctx-b", "project"), &[]);
        assert_eq!(fresh.context_tokens_used(), 0);
        let compact = SessionRecord::Compacted {
            timestamp_ms: 3,
            turn_id: None,
            summary: "sum".into(),
            kept_messages: vec![],
            before_messages: 4,
            after_messages: 2,
        };
        assert!(
            replay(&[checkpoint.clone(), compact, checkpoint])
                .request_context
                .is_none()
        );
        let mut estimate = TurnMetrics::default();
        estimate.context = Some(RequestContext {
            reported_prompt: None,
            ..ctx
        });
        let estimated = replay(&[
            legacy,
            SessionRecord::TurnMetrics {
                timestamp_ms: 4,
                turn_id: 3,
                metrics: estimate,
            },
        ]);
        assert_eq!(estimated.last_prompt_tokens, None);
        assert_eq!(estimated.context_tokens_used(), 20);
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
    fn automatic_compaction_resets_usage_and_joins_its_turn() {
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
                turn_id: Some(7),
                before_messages: 24,
                after_messages: 6,
                expanded: false,
                ..
            })
        ));
    }

    #[test]
    fn hydrated_context_matches_runtime_and_meter_after_reload_and_switch() {
        let primary = profile("first", "private-large");
        let second = profile("second", "other");
        let mut settings = AppSettings {
            active_profile_id: Some(primary.id.clone()),
            profiles: vec![primary.clone(), second],
            ..Default::default()
        };
        // Set explicit budgets for two models. The third uses only its advertised facts.
        for (id, model, window) in [
            ("first", "private-large", 1_050_000),
            ("second", "other", 32_768),
        ] {
            settings
                .provider_model_overrides
                .entry(id.into())
                .or_default()
                .insert(
                    model.into(),
                    quench_core::ProviderModelOverride {
                        context_window_tokens: Some(window),
                        ..Default::default()
                    },
                );
        }
        settings
            .provider_model_metadata
            .entry(primary.id.clone())
            .or_default()
            .insert(
                "server-limited".into(),
                quench_core::ProviderModelMetadata {
                    context_window_tokens: Some(65_536),
                    ..Default::default()
                },
            );
        // The exact 1.05M manual correction wins, even if an earlier discovery said 64K.
        settings
            .provider_model_metadata
            .get_mut(&primary.id)
            .unwrap()
            .insert(
                "private-large".into(),
                quench_core::ProviderModelMetadata {
                    context_window_tokens: Some(65_536),
                    ..Default::default()
                },
            );
        let settings: AppSettings =
            serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        let mut w = WorkbenchState::new("C:/fixture", "startup");
        w.apply_bridge_event(BridgeEvent::SettingsLoaded {
            settings: settings.clone(),
            needs_onboarding: false,
        });
        let mut saved = meta("restored", "fixture");
        saved.model = "server-limited".into();
        w.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: saved.clone(),
            records: vec![],
        });
        assert_eq!(w.displayed_context_window(), 65_536);
        assert_eq!(w.larger_configured_context_budget(), None);
        w.states.get_mut(&saved.id).unwrap().last_prompt_tokens = Some(32_768);
        assert!((w.active_context_usage_ratio() - 0.5).abs() < 1e-6);

        // Browsing after a restart resumes on the chosen provider model, not the archived one.
        w.states.remove(&saved.id);
        let archived = AppState::from_meta_and_records(&saved, &[]);
        assert!(
            w.install_browsed_transcript(saved.id.clone(), archived, 128)
                .is_none()
        );
        assert_eq!(
            w.displayed_context_window(),
            settings
                .to_agent_config(".")
                .effective_context_window_tokens()
        );
        assert_eq!(w.displayed_context_window(), 1_050_000);
        assert_eq!(w.larger_configured_context_budget(), None);
        w.states.get_mut(&saved.id).unwrap().last_prompt_tokens = Some(525_000);
        assert!((w.active_context_usage_ratio() - 0.5).abs() < 1e-6);

        let mut switched = settings;
        switched.active_profile_id = Some("second".into());
        w.apply_bridge_event(BridgeEvent::SettingsSaved { settings: switched });
        assert_eq!(w.active_state().unwrap().model, "other");
        assert_eq!(w.displayed_context_window(), 32_768);
    }

    #[test]
    fn closing_checks_live_work_from_other_sessions_and_background_jobs() {
        let mut w = WorkbenchState::new("C:/fixture", "model");
        let other = meta("offscreen", "fixture");
        let id = other.id.clone();
        w.states
            .insert(id.clone(), AppState::from_meta_and_records(&other, &[]));
        assert!(!w.exit_interrupts_tasks());
        for state in [
            AgentState::Thinking,
            AgentState::AwaitingApproval,
            AgentState::ExecutingTool,
            AgentState::Cancelling,
        ] {
            w.states.get_mut(&id).unwrap().agent_state = state;
            assert!(w.exit_interrupts_tasks());
        }
        w.states.get_mut(&id).unwrap().agent_state = AgentState::Idle;
        let job = BackgroundTaskInfo {
            id: "fixture".into(),
            command: String::new(),
            shell_name: String::new(),
            workspace: ".".into(),
            pid: None,
            running: true,
            exit_code: None,
            started_at_ms: 0,
            logs: String::new(),
        };
        w.background_tasks.push(job);
        assert!(w.exit_interrupts_tasks());
        w.background_tasks[0].running = false;
        assert!(!w.exit_interrupts_tasks());
        w.owned_scheduled_sessions.insert("local".into());
        assert!(w.exit_interrupts_tasks());
        w.owned_scheduled_sessions.clear();
        assert!(!w.exit_interrupts_tasks());
    }

    #[test]
    fn settings_loaded_applies_the_active_budget_without_interrupting_the_user() {
        let mut workbench = WorkbenchState::new("C:/work", "deepseek-chat");
        let mut settings = AppSettings::default();
        assert!(settings.needs_onboarding());
        workbench.apply_bridge_event(BridgeEvent::SettingsLoaded {
            settings: settings.clone(),
            needs_onboarding: true,
        });
        assert!(!workbench.settings_open);
        assert!(workbench.settings_onboarding);
        assert_eq!(
            workbench.active_context_window_tokens,
            DEFAULT_CONTEXT_WINDOW_TOKENS
        );

        settings.active_profile_id = Some("p1".to_string());
        settings.profiles.push(profile("p1", "qwen3-coder"));
        settings
            .provider_model_overrides
            .entry("p1".into())
            .or_default()
            .insert(
                "qwen3-coder".into(),
                quench_core::ProviderModelOverride {
                    context_window_tokens: Some(32_768),
                    ..Default::default()
                },
            );
        workbench.apply_bridge_event(BridgeEvent::SettingsLoaded {
            settings,
            needs_onboarding: false,
        });
        assert!(!workbench.settings_open);
        assert_eq!(workbench.default_model, "qwen3-coder");
        assert_eq!(workbench.active_context_window_tokens, 32_768);

        workbench.apply_bridge_event(BridgeEvent::SettingsSaved {
            settings: AppSettings::default(),
        });
        assert!(workbench.settings_onboarding);
    }

    #[test]
    fn context_compaction_policy_tracks_acp_and_ignores_obsolete_service_ratio() {
        use quench_core::compaction::ContextCompactionPolicy::{Adaptive, Fixed};
        let mut w = WorkbenchState::new("C:/work", "deepseek-chat");
        let mut raw = serde_json::to_value(profile("custom", "deepseek-chat")).unwrap();
        raw["auto_compact_ratio"] = serde_json::json!(0.97);
        w.settings.profiles = vec![serde_json::from_value(raw).unwrap()];
        assert!(w.set_active_profile("custom"));
        let adaptive = Adaptive {
            high_pressure: 0.75,
            fallback: 0.92,
            emergency: 0.95,
        };
        for acp in [None, Some(false), Some(true)] {
            let mut settings = w.settings.clone();
            settings.acp_enabled = acp;
            w.apply_bridge_event(BridgeEvent::SettingsSaved { settings });
            assert_eq!(
                w.active_context_compaction_policy(),
                if acp == Some(false) {
                    Fixed {
                        threshold: quench_core::DEFAULT_AUTO_COMPACT_RATIO,
                    }
                } else {
                    adaptive
                }
            );
            assert_eq!(
                w.active_context_compaction_policy(),
                w.settings
                    .to_agent_config("C:/work")
                    .context_compaction_policy()
            );
        }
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
        // The background owner's successful merge must not replace the visible owner's conflict.
        assert!(matches!(
            workbench.worktree_merge_feedback,
            Some(WorktreeMergeFeedback::Conflict { .. })
        ));
        workbench.apply_bridge_event(BridgeEvent::WorktreeDiffFailed {
            session_id: merged.id.clone(),
            message: "background path".into(),
        });
        assert!(workbench.worktree_diff_error.is_none());
        workbench.select_session(&merged.id);
        assert!(matches!(
            workbench.worktree_merge_feedback,
            Some(WorktreeMergeFeedback::Merged(_))
        ));
        assert_eq!(
            workbench.worktree_diff_error.as_deref(),
            Some("background path")
        );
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
        assert_eq!(workbench.theme_mode, UiThemeMode::TemperedSteelDark);
        assert_eq!(
            UiThemeMode::from_setting(Some("pi-dark")),
            UiThemeMode::PiDark
        );
        assert_eq!(
            UiThemeMode::from_setting(Some("tempered-steel-light")),
            UiThemeMode::TemperedSteelLight
        );
        assert_eq!(workbench.settings_tab, SettingsTab::Appearance);
        assert!(!workbench.model_menu_open);
        assert_eq!(workbench.active_session_title(), "New chat");
        assert_eq!(workbench.active_workspace_name(), "Quench");

        workbench.set_theme_mode(UiThemeMode::WarmLight);
        assert_eq!(workbench.theme_mode, UiThemeMode::WarmLight);
        assert_eq!(workbench.theme_mode.toggled(), UiThemeMode::WarmDark);
        assert_eq!(
            UiThemeMode::from_setting(Some("pi-light")),
            UiThemeMode::PiLight
        );
        assert_eq!(
            UiThemeMode::from_setting(Some("warm-dark")),
            UiThemeMode::WarmDark
        );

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
    fn timeline_blocks_group_consecutive_tools_and_collect_turn_changes() {
        let items = vec![
            TimelineItem::UserMessage {
                id: 1,
                images: vec![],
                text: "Fix bug".into(),
            },
            TimelineItem::ToolCallCard {
                id: 2,
                turn_id: 1,
                call_id: "c1".into(),
                tool_name: "read_file".into(),
                file_path: Some("src/lib.rs".into()),
                line: Some(1),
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
                id: 3,
                turn_id: 1,
                call_id: "c2".into(),
                tool_name: "edit_file".into(),
                file_path: Some("src/lib.rs".into()),
                line: Some(24),
                summary: "src/lib.rs".into(),
                arguments_pretty: String::new(),
                status: ToolCardStatus::Succeeded,
                expanded: false,
                duration_ms: Some(25),
                output: String::new(),
                command_output: String::new(),
                command_output_truncated: false,
                started_at: None,
            },
            TimelineItem::AssistantMessage {
                id: 4,
                turn_id: 1,
                text: "Done".into(),
                reasoning: String::new(),
                reasoning_expanded: false,
                streaming: false,
                elapsed_ms: None,
                turn_tokens: None,
            },
        ];
        let blocks = group_timeline_blocks(&items);
        assert_eq!(
            blocks,
            vec![
                TimelineBlock::Single(0),
                TimelineBlock::AssistantTurn {
                    indices: 1..4,
                    turn_id: 1
                },
            ]
        );

        let modified = turn_modified_files(&items, &[1, 2]);
        assert_eq!(modified.len(), 1);
        assert_eq!(modified[0].path, "src/lib.rs");
        assert_eq!(modified[0].kind, FileTouchKind::Edit);

        let mut wb = WorkbenchState::new("C:/work/Quench", "deepseek");
        assert!(!wb.is_activity_group_expanded(2, false, false));
        assert!(wb.is_activity_group_expanded(2, true, false));
        wb.toggle_activity_group(2, false, false);
        assert!(wb.is_activity_group_expanded(2, false, false));
        wb.toggle_activity_group(2, false, false);
        assert!(!wb.is_activity_group_expanded(2, false, false));
    }

    #[test]
    fn behavior_defaults_do_not_change_an_open_sessions_execution_policy() {
        let mut wb = WorkbenchState::new("workspace", "test");
        let old = SessionMeta::new(SessionId::generate(), "Existing", "workspace", "test");
        wb.apply_bridge_event(BridgeEvent::SessionCreated { meta: old.clone() });
        assert_eq!(wb.agent_mode, AgentMode::Agent);
        assert_eq!(wb.permission_mode, PermissionMode::Ask);
        let mut new_settings = wb.settings.clone();
        new_settings.agent_mode = AgentMode::Plan;
        new_settings.permission_mode = PermissionMode::AcceptEdits;
        wb.apply_bridge_event(BridgeEvent::AgentDefaultsSaved {
            settings: new_settings,
        });
        assert_eq!(wb.agent_mode, AgentMode::Agent);
        assert_eq!(wb.permission_mode, PermissionMode::Ask);
        let workspace = tempfile::tempdir().unwrap();
        let mut fresh = SessionMeta::new(SessionId::generate(), "Fresh", workspace.path(), "test");
        let mut prefs = quench_core::session::SessionExecution::bind(&fresh).unwrap();
        prefs.agent_mode = AgentMode::Plan;
        prefs.permission_mode = PermissionMode::Ask;
        fresh.execution = Some(prefs); // Captured by creation from the new defaults.
        wb.apply_bridge_event(BridgeEvent::SessionCreated { meta: fresh });
        assert_eq!(wb.agent_mode, AgentMode::Plan);
        assert_eq!(wb.permission_mode, PermissionMode::Ask);
        wb.activate(Some(old.id));
        assert_eq!(wb.agent_mode, AgentMode::Agent);
        assert_eq!(wb.permission_mode, PermissionMode::Ask);
    }

    #[test]
    fn computer_use_toggle_is_persisted_on_the_settings_snapshot() {
        let mut workbench = WorkbenchState::new("C:/work/Quench", "deepseek-chat");
        assert!(
            workbench.settings.computer_use,
            "built-in background computer control must be enabled by default"
        );

        workbench.set_settings_tab(SettingsTab::Ai);
        assert_eq!(workbench.settings_tab, SettingsTab::Ai);
        assert_eq!(SettingsTab::Ai.label(), "Behavior");

        workbench.set_computer_use(false);
        assert!(!workbench.settings.computer_use);
        workbench.set_computer_use(true);
        assert!(workbench.settings.computer_use);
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

        assert_eq!(matching_slash_commands("/compa").len(), 1);
        assert_eq!(matching_slash_commands("/compa")[0].name, "/compact");
        assert_eq!(matching_slash_commands("/compu").len(), 1);
        assert_eq!(matching_slash_commands("/compu")[0].name, "/computer");
        assert_eq!(matching_slash_commands("/free").len(), 1);
        assert_eq!(matching_slash_commands("/free")[0].name, "/freefall");
        assert_eq!(matching_slash_commands("/cua").len(), 1);
        assert_eq!(matching_slash_commands("/cua")[0].name, "/cua");
        assert!(matching_slash_commands("/compact now").is_empty());
        assert!(matching_slash_commands("/compact\tnow").is_empty());
        assert!(matching_slash_commands("/compact\u{3000}now").is_empty());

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

    #[test]
    fn prompt_queue_fifo_promote_and_edit_restore_attachments() {
        let mut workbench = WorkbenchState::new("C:/work/Quench", "deepseek-chat");
        let a = meta("sess-q", "Queue test");
        workbench.apply_bridge_event(BridgeEvent::SessionCreated { meta: a.clone() });

        assert_eq!(workbench.enqueue_prompt("  ".into(), Vec::new()), None);
        let q1 = workbench
            .enqueue_prompt("First".into(), vec!["a.rs".into()])
            .unwrap();
        let q2 = workbench
            .enqueue_prompt("Second".into(), vec!["b.rs".into()])
            .unwrap();
        assert_eq!(workbench.active_queued_prompts().len(), 2);

        assert!(!workbench.promote_queued_prompt(q1));
        assert!(workbench.promote_queued_prompt(q2));
        assert_eq!(workbench.active_queued_prompts()[0].id, q2);

        let edited = workbench.take_queued_prompt_for_edit(q2).unwrap();
        assert_eq!(edited.text, "Second");
        assert_eq!(workbench.active_attachments(), &["b.rs".to_string()]);

        let popped = workbench.pop_next_queued_prompt(&a.id).unwrap();
        assert_eq!(popped.id, q1);
        assert!(workbench.active_queued_prompts().is_empty());
    }

    #[test]
    fn supplement_ack_is_scoped_and_rejection_never_dequeues_as_a_new_turn() {
        let mut wb = WorkbenchState::new("project", "m");
        let session = meta("supplement", "scope");
        wb.apply_bridge_event(BridgeEvent::SessionCreated {
            meta: session.clone(),
        });
        wb.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: session.clone(),
            records: vec![],
        });
        let sid = session.id;
        let state = wb.active_state_mut().unwrap();
        state.apply_event(AgentEvent::TurnMetrics {
            turn_id: 7,
            metrics: Default::default(),
        });
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::ExecutingTool,
        });
        let a = wb.enqueue_prompt("unchanged".into(), vec![]).unwrap();
        let b = wb
            .enqueue_prompt("selected".into(), vec!["src/main.rs".into()])
            .unwrap();
        let Some(BridgeCommand::SendAgentCommand {
            session_id,
            command:
                UserCommand::Supplement {
                    request_id,
                    turn_id: 7,
                    content,
                    ..
                },
            resume: None,
        }) = wb.begin_queued_supplement(b)
        else {
            panic!("expected supplement")
        };
        assert_eq!(session_id, sid);
        assert!(content.contains("src/main.rs"));
        assert!(wb.begin_queued_supplement(b).is_none());
        assert!(!wb.remove_queued_prompt(b));
        assert!(!wb.prioritize_queued_prompt(b));
        let other = SessionId::generate();
        for (owner, turn) in [(&other, 7), (&sid, 8)] {
            wb.settle_supplement(owner, turn, request_id, true);
            assert_eq!(wb.active_queued_prompts().len(), 2);
        }
        wb.settle_supplement(&sid, 7, request_id, false);
        assert_eq!(wb.pop_next_queued_prompt(&sid).unwrap().id, a);
        assert!(wb.pop_next_queued_prompt(&sid).is_none());
        assert_eq!(wb.active_queued_prompts()[0].delivery, QueuedDelivery::Held);
        let Some(BridgeCommand::SendAgentCommand {
            command:
                UserCommand::Supplement {
                    request_id: new_request,
                    ..
                },
            ..
        }) = wb.begin_queued_supplement(b)
        else {
            panic!("expected retry")
        };
        assert_ne!(request_id, new_request);
        wb.settle_supplement(&sid, 7, request_id, false);
        wb.settle_supplement(&sid, 7, new_request, true);
        assert!(wb.active_queued_prompts().is_empty());
        assert_eq!(
            wb.active_state().unwrap().agent_state,
            AgentState::ExecutingTool
        );
    }

    #[test]
    fn direct_supplement_never_enters_fifo_and_rejection_returns_original_payload() {
        let mut wb = WorkbenchState::new("project", "m");
        let session = meta("supplement-draft", "scope");
        wb.apply_bridge_event(BridgeEvent::SessionCreated {
            meta: session.clone(),
        });
        wb.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: session.clone(),
            records: vec![],
        });
        let state = wb.active_state_mut().unwrap();
        state.apply_event(AgentEvent::TurnMetrics {
            turn_id: 8,
            metrics: Default::default(),
        });
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
        wb.attach_files(["src/main.rs".into()]);
        let images = vec!["data:image/png;base64,AA==".to_owned()];
        let Some(BridgeCommand::SendAgentCommand {
            command: UserCommand::Supplement { request_id, .. },
            ..
        }) = wb.begin_draft_supplement(" note ", &images)
        else {
            panic!("expected supplement")
        };
        assert!(wb.active_queued_prompts().is_empty());
        assert!(
            wb.settle_supplement(&session.id, 9, request_id, false)
                .is_none()
        );
        let backup = wb
            .settle_supplement(&session.id, 8, request_id, false)
            .unwrap();
        assert_eq!(backup.text, " note ");
        assert_eq!(backup.attachments, vec!["src/main.rs"]);
        assert_eq!(backup.images, images);
        assert!(wb.active_queued_prompts().is_empty());
    }

    #[test]
    fn active_pending_supplements_stay_outside_fifo_and_clear_keeps_pending_items() {
        let mut wb = WorkbenchState::new("project", "m");
        let session = meta("queue-ux", "Queue UX");
        wb.apply_bridge_event(BridgeEvent::SessionCreated {
            meta: session.clone(),
        });
        wb.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: session.clone(),
            records: vec![],
        });
        let state = wb.active_state_mut().unwrap();
        state.apply_event(AgentEvent::TurnMetrics {
            turn_id: 5,
            metrics: Default::default(),
        });
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
        let q1 = wb.enqueue_prompt("first".into(), vec![]).unwrap();
        let q2 = wb.enqueue_prompt("second".into(), vec![]).unwrap();
        assert!(wb.begin_queued_supplement(q1).is_some());
        assert!(wb.begin_draft_supplement("direct steer", &[]).is_some());
        // Direct supplement appears in active_pending_supplements, never in active_queued_prompts.
        assert_eq!(wb.active_pending_supplements().len(), 1);
        assert_eq!(wb.active_pending_supplements()[0].text, "direct steer");
        assert_eq!(wb.active_queued_prompts().len(), 2);
        // Clear removes `q2` (Queued) while keeping `q1` (SupplementPending).
        assert!(wb.clear_queued_prompts());
        assert_eq!(wb.active_queued_prompts().len(), 1);
        assert_eq!(wb.active_queued_prompts()[0].id, q1);
        assert!(!wb.clear_queued_prompts());
        assert_ne!(q1, q2);
    }

    #[test]
    fn withdraw_intent_handles_discard_edit_and_move_to_queue() {
        let mut wb = WorkbenchState::new("project", "m");
        let session = meta("withdraw-ux", "Withdraw UX");
        wb.apply_bridge_event(BridgeEvent::SessionCreated {
            meta: session.clone(),
        });
        wb.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: session.clone(),
            records: vec![],
        });
        let sid = session.id;
        let state = wb.active_state_mut().unwrap();
        state.apply_event(AgentEvent::TurnMetrics {
            turn_id: 3,
            metrics: Default::default(),
        });
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });

        // 1. Discard a direct pending supplement.
        let Some(BridgeCommand::SendAgentCommand {
            command: UserCommand::Supplement { request_id: r1, .. },
            ..
        }) = wb.begin_draft_supplement("drop me", &[])
        else {
            panic!("expected supplement")
        };
        assert!(
            wb.begin_withdraw_supplement(3, r1, WithdrawIntent::Discard)
                .is_some()
        );
        let (draft, intent) = wb.settle_supplement_with_intent(&sid, 3, r1, false);
        assert!(draft.is_none());
        assert_eq!(intent, Some(WithdrawIntent::Discard));
        assert!(wb.active_pending_supplements().is_empty());
        assert!(wb.active_queued_prompts().is_empty());

        // 2. Edit a direct pending supplement returns its exact payload.
        let Some(BridgeCommand::SendAgentCommand {
            command: UserCommand::Supplement { request_id: r2, .. },
            ..
        }) = wb.begin_draft_supplement("edit me", &[])
        else {
            panic!("expected supplement")
        };
        assert!(
            wb.begin_withdraw_supplement(3, r2, WithdrawIntent::Edit)
                .is_some()
        );
        let (draft, intent) = wb.settle_supplement_with_intent(&sid, 3, r2, false);
        assert_eq!(intent, Some(WithdrawIntent::Edit));
        assert_eq!(draft.unwrap().text, "edit me");

        // 3. MoveToQueue places a direct pending supplement at the front of the FIFO queue.
        let existing = wb.enqueue_prompt("later".into(), vec![]).unwrap();
        let Some(BridgeCommand::SendAgentCommand {
            command: UserCommand::Supplement { request_id: r3, .. },
            ..
        }) = wb.begin_draft_supplement("queue me first", &[])
        else {
            panic!("expected supplement")
        };
        assert!(
            wb.begin_withdraw_supplement(3, r3, WithdrawIntent::MoveToQueue)
                .is_some()
        );
        let (draft, intent) = wb.settle_supplement_with_intent(&sid, 3, r3, false);
        assert!(draft.is_none());
        assert_eq!(intent, Some(WithdrawIntent::MoveToQueue));
        assert_eq!(wb.active_queued_prompts().len(), 2);
        assert_eq!(wb.active_queued_prompts()[0].text, "queue me first");
        assert_eq!(
            wb.active_queued_prompts()[0].delivery,
            QueuedDelivery::Queued
        );
        assert_eq!(wb.active_queued_prompts()[1].id, existing);
    }

    #[test]
    fn editing_queued_prompt_preserves_an_unrelated_composer_draft() {
        let mut workbench = WorkbenchState::new("C:/work/Quench", "deepseek-chat");
        let a = meta("sess-q-draft", "Queue test");
        workbench.apply_bridge_event(BridgeEvent::SessionCreated { meta: a.clone() });
        let queued = workbench
            .enqueue_prompt("Queued".into(), vec!["queued.rs".into()])
            .expect("prompt queued");

        workbench.save_draft_text(&a.id, "Unsent".into());
        assert!(workbench.take_queued_prompt_for_edit(queued).is_none());
        assert_eq!(workbench.draft_text_for(&a.id), "Unsent");
        assert_eq!(workbench.active_queued_prompts()[0].id, queued);

        workbench.save_draft_text(&a.id, String::new());
        workbench.attach_files(["draft.rs".to_owned()]);
        assert!(workbench.take_queued_prompt_for_edit(queued).is_none());
        assert_eq!(workbench.active_attachments(), ["draft.rs"]);

        workbench.clear_active_attachments();
        let edited = workbench
            .take_queued_prompt_for_edit(queued)
            .expect("composer is empty");
        assert_eq!(edited.text, "Queued");
        assert_eq!(workbench.active_attachments(), ["queued.rs"]);
        assert!(workbench.active_queued_prompts().is_empty());
    }

    #[test]
    fn swap_move_and_top_level_supplement_grouping_work_cleanly() {
        let mut wb = WorkbenchState::new("project", "m");
        let session = meta("swap-drag", "Swap and drag");
        wb.apply_bridge_event(BridgeEvent::SessionCreated {
            meta: session.clone(),
        });
        wb.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: session.clone(),
            records: vec![],
        });
        let q1 = wb
            .enqueue_with_images(
                "queued one".into(),
                vec!["a.rs".into()],
                vec!["data:image/png;base64,AA==".into()],
            )
            .unwrap();
        let q2 = wb.enqueue_prompt("queued two".into(), vec![]).unwrap();
        let q3 = wb.enqueue_prompt("queued three".into(), vec![]).unwrap();

        // Drag reorder q3 onto q1's position -> [q3, q1, q2].
        assert!(wb.move_queued_prompt(q3, q1));
        let order: Vec<u64> = wb.active_queued_prompts().iter().map(|p| p.id).collect();
        assert_eq!(order, vec![q3, q1, q2]);

        // Swap q1 with a non-empty draft -> draft replaces q1's slot; q1 + attachments return.
        wb.attach_files(["draft.rs".into()]);
        let swapped = wb
            .swap_queued_prompt_with_draft(
                q1,
                "my draft".into(),
                vec!["data:image/png;base64,BB==".into()],
            )
            .unwrap();
        assert_eq!(swapped.text, "queued one");
        assert_eq!(swapped.attachments, vec!["a.rs"]);
        assert_eq!(wb.active_attachments(), ["a.rs"]);
        assert_eq!(wb.active_queued_prompts()[1].text, "my draft");
        assert_eq!(wb.active_queued_prompts()[1].attachments, vec!["draft.rs"]);

        // Persisted snapshot downgrades SupplementPending to held = true (never auto-replayed).
        let state = wb.active_state_mut().unwrap();
        state.apply_event(AgentEvent::TurnMetrics {
            turn_id: 2,
            metrics: Default::default(),
        });
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
        assert!(wb.begin_queued_supplement(q2).is_some());
        let saved = wb.persisted_queued_prompts(&session.id);
        assert_eq!(saved.len(), 3);
        assert!(!saved[0].held);
        assert!(saved[2].held);

        // Promote / demote skip non-Queued (`Held` / `SupplementPending`) entries cleanly.
        let draft_id = wb.active_queued_prompts()[1].id;
        assert!(!wb.promote_queued_prompt(q2));
        assert!(wb.demote_queued_prompt(q3));
        let reordered: Vec<u64> = wb
            .active_queued_prompts()
            .iter()
            .filter(|p| p.delivery == QueuedDelivery::Queued)
            .map(|p| p.id)
            .collect();
        assert_eq!(reordered, vec![draft_id, q3]);
        assert!(wb.promote_queued_prompt(q3));
        let restored: Vec<u64> = wb
            .active_queued_prompts()
            .iter()
            .filter(|p| p.delivery == QueuedDelivery::Queued)
            .map(|p| p.id)
            .collect();
        assert_eq!(restored, vec![q3, draft_id]);

        // Swapping a `Held` item with a draft must keep the replacement `Held` (never auto-run).
        wb.queued_prompts
            .get_mut(&session.id)
            .unwrap()
            .push(QueuedPrompt {
                id: 99,
                delivery: QueuedDelivery::Held,
                text: "held item".into(),
                attachments: vec![],
                images: vec![],
            });
        let swapped_held = wb
            .swap_queued_prompt_with_draft(99, "replacement draft".into(), vec![])
            .unwrap();
        assert_eq!(swapped_held.text, "held item");
        let last = wb.active_queued_prompts().last().unwrap();
        assert_eq!(last.text, "replacement draft");
        assert_eq!(last.delivery, QueuedDelivery::Held);

        // Top-level Supplement splits AssistantTurn into independent blocks.
        let mut s = AppState::new("C:/fixture", "fixture");
        s.submit_user_message("start").unwrap();
        s.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
        s.apply_event(AgentEvent::ReasoningDelta {
            turn_id: 1,
            delta: "step 1".into(),
        });
        s.apply_event(AgentEvent::SupplementApplied {
            turn_id: 1,
            request_id: 10,
            content: "mid-turn steer".into(),
            images: vec![],
        });
        s.apply_event(AgentEvent::TextDelta {
            turn_id: 1,
            delta: "final".into(),
        });
        assert_eq!(
            s.items.blocks(),
            &[
                TimelineBlock::Single(0),
                TimelineBlock::AssistantTurn {
                    indices: 1..2,
                    turn_id: 1
                },
                TimelineBlock::Single(2),
                TimelineBlock::AssistantTurn {
                    indices: 3..4,
                    turn_id: 1
                },
            ]
        );
    }

    #[test]
    fn mention_query_change_discards_old_options_before_bridge_replies() {
        let mut workbench = WorkbenchState::new("C:/qa-workspace", "test");
        workbench.set_mention_query(Some("old".into()));
        workbench.mention_candidates = vec!["old-first.md".into(), "old-second.md".into()];
        workbench.mention_selected = 1;
        workbench.set_mention_query(Some("old".into()));
        assert_eq!(workbench.mention_selected, 1);
        assert_eq!(workbench.mention_candidates.len(), 2);

        workbench.set_mention_query(Some("new".into()));
        assert_eq!(workbench.mention_selected, 0);
        assert!(workbench.mention_candidates.is_empty());
        workbench.apply_bridge_event(BridgeEvent::WorkspaceFilesListed {
            workspace: workbench.active_workspace_path(),
            query: "old".into(),
            files: vec!["old-second.md".into()],
        });
        assert!(workbench.mention_candidates.is_empty());
    }

    #[test]
    fn at_mention_extraction_and_application_respect_word_boundaries() {
        assert_eq!(extract_at_mention("@src/lib"), Some("src/lib"));
        assert_eq!(extract_at_mention("inspect @Cargo"), Some("Cargo"));
        assert_eq!(extract_at_mention("阿文的保护@"), Some(""));
        assert_eq!(extract_at_mention("阿文的保护@src"), Some("src"));
        assert_eq!(extract_at_mention("看看（@"), Some(""));
        assert_eq!(extract_at_mention("🙂@de"), Some("de"));
        assert_eq!(extract_at_mention("email@domain.com"), None);
        assert_eq!(extract_at_mention("user.name@host"), None);
        assert_eq!(extract_at_mention("user:pass@host"), None);
        assert_eq!(extract_at_mention("foo@@bar"), None);
        assert_eq!(extract_at_mention("check @foo bar"), None);

        assert_eq!(
            apply_at_mention("inspect @Car", "Cargo.toml"),
            "inspect @Cargo.toml "
        );
        assert_eq!(
            apply_at_mention("阿文的保护@", "src/lib.rs"),
            "阿文的保护@src/lib.rs "
        );
        assert_eq!(apply_at_mention("@", "README.md"), "@README.md ");
    }

    #[test]
    fn conversation_mention_token_compacts_long_titles_and_matches_registered_form() {
        let long = MentionCandidate::Conversation {
            id: SessionId::new("s-my6mduj63").unwrap(),
            title: "请用单个 HTML 文件（不依赖任何外部库或 CDN）实现一个可交互的 2D「落沙物理模拟器」。"
                .into(),
        };
        let token = long.path_token();
        assert_eq!(token, "chat:请用单个 HTML 文件… [s-my6mduj63]");
        assert_eq!(
            render_at_mention(&token).trim_end(),
            "@\"chat:请用单个 HTML 文件… [s-my6mduj63]\""
        );

        let empty = MentionCandidate::Conversation {
            id: SessionId::new("s-empty").unwrap(),
            title: "  \"[]\"  ".into(),
        };
        let empty_token = empty.path_token();
        assert_eq!(empty_token, "chat:s-empty");
        assert_eq!(render_at_mention(&empty_token).trim_end(), "@chat:s-empty");

        assert_eq!(strip_chat_mention_prefix("chat:abc"), Some("abc"));
        assert_eq!(strip_chat_mention_prefix("会话:abc"), Some("abc"));
        assert_eq!(strip_chat_mention_prefix("会话：abc"), Some("abc"));
        assert_eq!(strip_chat_mention_prefix("src/lib.rs"), None);
    }

    #[test]
    fn session_reference_mention_replaces_only_current_token_at_unicode_caret() {
        let preceding = "第一行\n🙂 @de";
        let draft = format!("{preceding} 等会检查");
        let pick = MentionCandidate::Conversation {
            id: SessionId::new("abc").unwrap(),
            title: "方案".into(),
        };
        let (next, caret) = pick_mention_at(&draft, preceding.len(), "de", &pick).unwrap();
        assert_eq!(&next[..caret], "第一行\n🙂 @\"chat:方案 [abc]\" ");
        assert_eq!(&next[caret..], " 等会检查");
        assert!(pick_mention_at(&draft, preceding.len(), "stale", &pick).is_none());
        assert!(pick_mention_at(&draft, 1, "", &pick).is_none());
    }

    #[test]
    fn at_mention_supports_quoted_paths_with_spaces() {
        // A quoted mention in progress reports the inner text without the quote.
        assert_eq!(extract_at_mention("@\"my dir\""), None);
        assert_eq!(extract_at_mention("@\"my dir"), Some("my dir"));
        assert_eq!(extract_at_mention("see @\"docs/a b"), Some("docs/a b"));
        // The quote only opens a mention at a word boundary.
        assert_eq!(extract_at_mention("x@\"a b"), None);

        // Picking a path with a space quotes it so the token stays a single mention.
        assert_eq!(
            apply_at_mention("@\"my d", "my dir/notes.md"),
            "@\"my dir/notes.md\" "
        );
        // Picking a path without a space stays unquoted.
        assert_eq!(apply_at_mention("@src", "src/lib.rs"), "@src/lib.rs ");
        // A closed mention is no longer in progress, so applying is a no-op.
        assert_eq!(
            apply_at_mention("keep @\"done\" tail", "src/lib.rs"),
            "keep @\"done\" tail"
        );
    }

    #[test]
    fn attachments_format_cleanly_and_deduplicate() {
        let mut workbench = WorkbenchState::new("C:/work/Quench", "deepseek-chat");
        workbench.apply_bridge_event(BridgeEvent::SessionCreated {
            meta: meta("sess-att", "Attach"),
        });
        workbench.attach_files([
            "src/lib.rs".to_string(),
            "src/lib.rs".to_string(),
            "  ".to_string(),
            "README.md".to_string(),
        ]);
        assert_eq!(workbench.active_attachments().len(), 2);

        let formatted =
            format_prompt_with_attachments("Review these", workbench.active_attachments());
        assert!(formatted.contains("Review these"));
        assert!(formatted.contains("[Attached files]"));
        assert!(formatted.contains("- src/lib.rs"));
        assert!(formatted.contains("- README.md"));

        let attachments_only = format_prompt_with_attachments("", workbench.active_attachments());
        assert!(attachments_only.starts_with("[Attached files]"));
    }

    #[test]
    fn long_prompt_keeps_indentation_through_enter_queue_history_and_file_references() {
        use crate::views::composer::{ComposerIntent, enter_intent};
        let mut state = WorkbenchState::new("project", "m");
        let source = meta("sess-long-draft", "Draft");
        state.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: source.clone(),
            records: vec![],
        });
        for original in [
            "    code();\r\n".repeat(13),
            format!("    {}  ", "字".repeat(1201)),
        ] {
            let ComposerIntent::Send(sent) = enter_intent(&original, false, false) else {
                panic!("nonblank prompt must send");
            };
            assert_eq!(sent, original);
            state.record_history(&sent);
            assert_eq!(state.history_prev(), Some(original.as_str()));
            state
                .enqueue_prompt(sent, vec!["src/main.rs".into()])
                .unwrap();
            let queued = state.next_queued_command(&source.id).unwrap();
            assert!(matches!(queued, BridgeCommand::SendAgentCommand {
                command: UserCommand::SendMessage { content, .. }, ..
            } if content == format!("{original}\n\n[Attached files]\n- src/main.rs")));
            let direct = state.submit_composer(&original, vec![]).unwrap();
            assert!(matches!(direct, BridgeCommand::SendAgentCommand {
                command: UserCommand::SendMessage { content, .. }, ..
            } if content == original));
        }
    }

    #[test]
    fn composer_sends_file_only_drafts_once_and_keeps_queued_images_with_their_turn() {
        let mut state = WorkbenchState::new("project", "m");
        let source = meta("sess-draft", "Draft");
        state.apply_bridge_event(BridgeEvent::SessionCreated {
            meta: source.clone(),
        });
        state.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: source.clone(),
            records: vec![],
        });
        state.attach_files(["src/main.rs".into()]);
        let command = state.submit_composer("", vec![]).unwrap();
        assert!(
            matches!(command,BridgeCommand::SendAgentCommand{ command:UserCommand::SendMessage{content,images}, .. }
            if content=="[Attached files]\n- src/main.rs" && images.is_empty())
        );
        assert!(state.active_attachments().is_empty());
        assert!(state.submit_composer("", vec![]).is_none());
        state.enqueue_prompt("next".into(), vec![]).unwrap();
        let images = vec!["data:image/png;base64,AA==".to_string()];
        let id = state
            .enqueue_with_images(String::new(), vec![], images.clone())
            .unwrap();
        assert!(state.prioritize_queued_prompt(id));
        let first = state.pop_next_queued_prompt(&source.id).unwrap();
        assert_eq!(first.images, images);
        assert_eq!(
            state.pop_next_queued_prompt(&source.id).unwrap().text,
            "next"
        );
    }

    #[test]
    fn input_history_and_popover_mutual_exclusion() {
        let mut workbench = WorkbenchState::new("C:/work/Quench", "deepseek-chat");
        workbench.record_history("first");
        workbench.record_history("first");
        workbench.record_history("second");
        assert_eq!(workbench.history_prev(), Some("second"));
        assert_eq!(workbench.history_prev(), Some("first"));
        assert_eq!(workbench.history_prev(), Some("first"));
        assert_eq!(workbench.history_next(), Some("second"));
        assert_eq!(workbench.history_next(), Some(""));
        assert_eq!(workbench.history_next(), None);

        workbench.toggle_mode_menu();
        assert!(workbench.mode_menu_open);
        workbench.toggle_permission_menu();
        assert!(!workbench.mode_menu_open);
        assert!(workbench.permission_menu_open);
        workbench.toggle_model_menu();
        assert!(!workbench.permission_menu_open);
        assert!(workbench.model_menu_open);

        assert!(workbench.set_agent_mode(AgentMode::Goal).is_none());
        assert!(workbench.set_permission_mode(PermissionMode::Ask).is_none());
    }

    #[test]
    fn sidebar_filter_language_and_markdown_export() {
        let mut workbench = WorkbenchState::new("C:/work/Quench", "deepseek-chat");
        let a = meta("sess-1", "Fix parser bug");
        let b = meta("sess-2", "Design token refresh");
        workbench.apply_bridge_event(BridgeEvent::SessionCreated { meta: a.clone() });
        workbench.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: a.clone(),
            records: Vec::new(),
        });
        workbench.apply_bridge_event(BridgeEvent::SessionCreated { meta: b });
        workbench.select_session(&a.id);

        workbench.set_sidebar_filter("parser");
        let (pinned, recents) = workbench.filtered_ordered_sessions();
        assert!(pinned.is_empty());
        assert_eq!(recents.len(), 1);
        assert_eq!(recents[0].id, a.id);

        workbench.set_language_setting(LanguageSetting::Fixed(Locale::ZhCn));
        assert_eq!(workbench.locale, Locale::ZhCn);
        assert_eq!(
            matching_slash_commands_for_locale(Locale::ZhCn, "/exp").len(),
            1
        );

        let _ = workbench.submit_user_message("Explain main");
        let md = workbench.export_active_markdown().unwrap();
        assert!(md.contains("# Fix parser bug"));
        assert!(md.contains("## User"));
        assert!(md.contains("Explain main"));
    }

    #[test]
    fn active_workspace_path_prefers_the_open_session_over_the_launch_dir() {
        // Regression: creating a worktree session used the process launch directory instead of
        // the workspace the user is looking at, so `git worktree add` ran in the wrong repo
        // whenever the app was started from a different folder.
        let mut workbench = WorkbenchState::new("C:/launch-dir", "deepseek-chat");
        assert_eq!(
            workbench.active_workspace_path(),
            PathBuf::from("C:/launch-dir")
        );

        let mut session = meta("sess-workspace", "workspace");
        session.workspace = PathBuf::from("D:/quench-e2e");
        session.primary_workspace = PathBuf::from("D:/quench-e2e");
        workbench.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: session,
            records: Vec::new(),
        });

        assert_eq!(
            workbench.active_workspace_path(),
            PathBuf::from("D:/quench-e2e")
        );
    }

    #[test]
    fn new_sessions_inherit_the_repo_root_not_the_worktree_dir() {
        // Regression: "new chat" inherited the *active session's* directory. In an isolated
        // worktree session that is the worktree itself, so the fresh session pointed at a
        // directory that disappears once the worktree is merged and cleaned up.
        let mut workbench = WorkbenchState::new("D:/quench-final", "deepseek-chat");

        let mut session = meta("sess-worktree", "worktree session");
        session.workspace = PathBuf::from("D:/.quench-worktrees/quench-final/s-abc");
        session.primary_workspace = PathBuf::from("D:/quench-final");
        session.worktree_branch = Some("quench/s-abc".to_string());
        session.worktree_path = Some(PathBuf::from("D:/.quench-worktrees/quench-final/s-abc"));
        session.worktree_base_branch = Some("main".to_string());
        workbench.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: session,
            records: Vec::new(),
        });

        assert_eq!(
            workbench.active_workspace_path(),
            PathBuf::from("D:/.quench-worktrees/quench-final/s-abc"),
            "the active session still lives in its worktree"
        );
        assert_eq!(
            workbench.active_base_workspace_path(),
            PathBuf::from("D:/quench-final"),
            "a new session must start from the repository root"
        );
    }

    #[test]
    fn archived_sessions_hide_from_the_sidebar_unless_active() {
        let mut workbench = WorkbenchState::new("C:/work", "deepseek-chat");
        let mut alpha = meta("sess-alpha", "alpha");
        let mut beta = meta("sess-beta", "beta");
        alpha.archived = true;
        beta.archived = true;
        workbench.apply_bridge_event(BridgeEvent::SessionsLoaded {
            sessions: vec![alpha.clone(), beta.clone()],
        });
        assert_eq!(
            workbench.archived_session_count(),
            2,
            "both sessions start archived"
        );

        // Nothing is active yet, so every archived session is hidden.
        let (_, recents) = workbench.filtered_ordered_sessions();
        assert!(recents.is_empty(), "archived sessions hide when inactive");

        // Opening alpha makes it the active session, which keeps it visible even
        // though it is archived: archiving what you are reading must not make it
        // disappear from under you.
        workbench.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: alpha.clone(),
            records: Vec::new(),
        });
        let (_, recents) = workbench.filtered_ordered_sessions();
        let ids: Vec<&str> = recents.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["sess-alpha"]);

        // Unarchiving beta brings it back into the list alongside the active one.
        beta.archived = false;
        workbench.apply_bridge_event(BridgeEvent::SessionUpdated { meta: beta });
        let (_, recents) = workbench.filtered_ordered_sessions();
        let ids: Vec<&str> = recents.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["sess-alpha", "sess-beta"]);
        assert_eq!(workbench.archived_session_count(), 1);
    }

    #[test]
    fn all_tools_share_one_panel_width_and_fit_the_viewport() {
        let mut state = WorkbenchState::new("project", "model");
        for tab in [
            WorkDrawerTab::Files,
            WorkDrawerTab::Review,
            WorkDrawerTab::Browser,
        ] {
            state.set_drawer_tab(tab);
            assert_eq!(
                state.requested_drawer_width(1160.),
                crate::theme::DRAWER_WIDTH
            );
            let fit = crate::motion::Layout::fit(
                800.,
                state.sidebar_width,
                state.requested_drawer_width(800.),
            );
            assert!(!fit.overlay && fit.column() >= 444.);
        }
        state.set_drawer_width(450.);
        state.set_drawer_tab(WorkDrawerTab::Files);
        assert_eq!(state.requested_drawer_width(1160.), 450.);
    }

    #[test]
    fn live_tool_tabs_select_reorder_and_close_without_collapsing() {
        use WorkDrawerTab::{Files, Home, Review, Terminal};
        let mut w = WorkbenchState::new("project", "model");
        for t in [Files, Review, Terminal, Files] {
            w.open_drawer(t);
        }
        assert_eq!(
            w.drawer_tab_order,
            [Files, Review, Terminal].map(DockTab::Tool)
        );
        w.close_drawer();
        w.toggle_drawer();
        assert_eq!(w.drawer_tab, Files);
        assert!(w.move_dock_tab(DockTab::Tool(Files), 2));
        assert_eq!(
            w.drawer_tab_order,
            [Review, Terminal, Files].map(DockTab::Tool)
        );
        w.close_drawer_tab(Review);
        assert_eq!(w.drawer_tab, Files);
        w.close_drawer_tab(Files);
        assert_eq!(w.drawer_tab, Terminal);
        w.set_drawer_tab(Home);
        assert_eq!(w.drawer_tab_order, [Terminal].map(DockTab::Tool));
        w.set_drawer_tab(Terminal);
        w.close_drawer_tab(Terminal);
        assert!(!w.drawer_open && w.drawer_tab_order.is_empty());
        assert_eq!(w.drawer_tab, Home);
    }

    #[test]
    fn panel_preview_maximizes_beside_rail_and_restores_saved_split_without_touching_tabs() {
        use WorkDrawerTab::{Files, Terminal};
        let mut w = WorkbenchState::new("project", "test");
        let a = preview_fixture_session("preview-a", "project");
        let b = preview_fixture_session("preview-b", "project");
        w.sessions = vec![a.clone(), b.clone()];
        w.select_session(&a.id);
        assert!(!w.toggle_drawer_maximized());
        w.open_drawer(Files);
        w.set_drawer_width_for_viewport(420., 1280.);
        let saved = w.settings.session_drawer_layouts.clone();
        let px_width = w.drawer_width;
        let ratio = w.drawer_width_ratio;
        let split = w.target_pane_layout(1280.);
        assert!(split.left > 0. && split.column() > 0.);
        assert!(w.toggle_drawer_maximized());
        let wide = w.target_pane_layout(1280.);
        assert!(wide.drawer_maximized && !wide.overlay);
        assert_eq!(wide.left, split.left);
        assert_eq!(wide.column(), 0.);
        assert_eq!(wide.right, 1280. - split.left);
        // The normal chat minimum cannot creep back in when frame widths are sampled.
        assert_eq!(wide.with_sampled_widths(wide.left, wide.right).column(), 0.);
        w.set_drawer_width(300.);
        w.set_drawer_width_for_viewport(1100., 1280.);
        w.record_active_session_drawer_layout(1280.);
        assert_eq!(w.settings.session_drawer_layouts, saved);
        assert_eq!((w.drawer_width, w.drawer_width_ratio), (px_width, ratio));
        w.open_drawer(Terminal);
        assert!(w.drawer_is_maximized());
        assert_eq!(w.active_dock_tab(), Some(DockTab::Tool(Terminal)));
        let order = w.drawer_tab_order.clone();
        assert!(w.toggle_drawer_maximized());
        assert!(!w.drawer_is_maximized());
        assert_eq!(w.target_pane_layout(1280.).right, split.right);
        assert_eq!(w.drawer_tab_order, order);
        assert!(w.toggle_drawer_maximized());
        w.select_session(&b.id);
        assert!(!w.drawer_is_maximized());
        w.select_session(&a.id);
        assert!(w.drawer_open && !w.drawer_is_maximized());
        assert_eq!(w.drawer_tab_order, order);
        let mut cold = WorkbenchState::new("project", "test");
        cold.sessions = vec![a.clone()];
        cold.settings = w.settings.clone();
        cold.select_session(&a.id);
        assert!(cold.drawer_open && !cold.drawer_is_maximized());
        assert_eq!(cold.target_pane_layout(1280.).right, split.right);
    }

    #[test]
    fn compact_overlay_preview_fills_only_the_client_and_resets_on_close() {
        let mut w = WorkbenchState::new("project", "test");
        w.open_drawer(WorkDrawerTab::Browser);
        let before = w.target_pane_layout(500.);
        assert!(before.overlay);
        let page = w.active_dock_tab();
        assert!(w.toggle_drawer_maximized());
        let full = w.target_pane_layout(500.);
        assert!(!full.overlay);
        assert_eq!((full.left, full.right, full.column()), (0., 500., 0.));
        let rect =
            crate::motion::browser_host_rect(500., 600., full.right, [80., 4., 4.], 1.25).unwrap();
        assert_eq!(rect, [5, 100, 615, 645]);
        assert_eq!(w.active_dock_tab(), page);
        w.close_drawer();
        assert!(!w.drawer_is_maximized());
        w.toggle_drawer();
        let restored = w.target_pane_layout(500.);
        assert!(restored.overlay && !restored.drawer_maximized);
        assert_eq!((restored.left, restored.right), (before.left, before.right));
        assert!(w.toggle_drawer_maximized());
        w.toggle_drawer();
        w.toggle_drawer();
        assert!(!w.drawer_is_maximized());
    }

    #[test]
    fn right_drawer_remembers_ratio_and_open_state_per_session() {
        let mut workbench = WorkbenchState::new("project", "model");
        let a = preview_fixture_session("sess-a", "project");
        let b = preview_fixture_session("sess-b", "project");
        let c = preview_fixture_session("sess-c", "project");
        workbench.sessions = vec![a.clone(), b.clone(), c.clone()];

        workbench.active_session_id = Some(a.id.clone());
        workbench.open_drawer(WorkDrawerTab::Browser);
        workbench.sidebar_collapsed = true;
        // Drag past legacy 640px cap on a 1600px viewport -> 960px (60% ratio).
        workbench.set_drawer_width_for_viewport(960., 1600.);
        workbench.record_active_session_drawer_layout(1600.);
        assert!((workbench.requested_drawer_width(1600.) - 960.).abs() < 0.5);
        // Resizing window to 2000px preserves the 60% proportion (1200px).
        assert!((workbench.requested_drawer_width(2000.) - 1200.).abs() < 0.5);

        // Session B has its own drawer state: open at 30% (480px on 1600px).
        workbench.active_session_id = Some(b.id.clone());
        workbench.restore_session_drawer_tab(&b.id);
        assert!(!workbench.drawer_open);
        workbench.open_drawer(WorkDrawerTab::Files);
        workbench.set_drawer_width_for_viewport(480., 1600.);
        workbench.record_active_session_drawer_layout(1600.);
        assert!((workbench.requested_drawer_width(1600.) - 480.).abs() < 0.5);

        // Session C never opened the drawer -> stays closed, inherits fallback ratio.
        workbench.active_session_id = Some(c.id.clone());
        workbench.restore_session_drawer_tab(&c.id);
        assert!(!workbench.drawer_open);

        assert!(!workbench.sidebar_collapsed);
        // Switching back to A restores open + 60% ratio.
        workbench.active_session_id = Some(a.id.clone());
        workbench.restore_session_drawer_tab(&a.id);
        assert!(workbench.drawer_open);
        assert!((workbench.requested_drawer_width(1600.) - 960.).abs() < 0.5);

        assert!(workbench.sidebar_collapsed);
        // Switching back to B restores open + 30% ratio.
        workbench.active_session_id = Some(b.id.clone());
        workbench.restore_session_drawer_tab(&b.id);
        assert!(!workbench.sidebar_collapsed);
        assert!(workbench.drawer_open);
        assert!((workbench.requested_drawer_width(1600.) - 480.).abs() < 0.5);
    }

    #[test]
    fn drawer_opens_to_launcher_and_preserves_the_selected_panel_on_toggle() {
        let mut workbench = WorkbenchState::new("project", "model");
        assert!(!workbench.drawer_open);
        assert_eq!(workbench.drawer_width, crate::theme::DRAWER_WIDTH);
        workbench.toggle_drawer();
        assert_eq!(workbench.drawer_tab, WorkDrawerTab::Home);
        assert!(!workbench.worktree_panel_open);
        assert!(!workbench.browser_panel_visible());
        workbench.set_drawer_tab(WorkDrawerTab::Files);
        workbench.toggle_drawer();
        workbench.toggle_drawer();
        assert_eq!(workbench.drawer_tab, WorkDrawerTab::Files);
    }

    fn preview_fixture_session(id: &str, root: &str) -> SessionMeta {
        SessionMeta::new(
            SessionId::new(id).expect("fixture id"),
            "Preview fixture",
            root,
            "m",
        )
    }

    #[test]
    fn preview_tab_selection_and_close_release_only_the_selected_body() {
        let mut w = WorkbenchState::new("a", "m");
        let a = preview_fixture_session("file-owner", "a");
        w.sessions = vec![a.clone()];
        w.select_session(&a.id);
        for path in ["first.rs", "middle.rs", "right.rs", "middle.rs"] {
            assert!(w.open_preview(path).is_some());
        }
        assert_eq!(w.preview_tabs, ["first.rs", "middle.rs", "right.rs"]);
        let old = w.preview_revision;
        assert!(matches!(w.select_preview_tab("middle.rs"),
            Some(BridgeCommand::PreviewWorkspaceFile { owner: Some(owner), revision, path, .. })
            if owner == a.id && revision != old && path == "middle.rs"));
        w.apply_bridge_event(BridgeEvent::WorkspaceFilePreviewed {
            owner: Some(a.id.clone()),
            revision: w.preview_revision,
            workspace: PathBuf::from("a"),
            path: "middle.rs".into(),
            preview: None,
            error: Some("loaded marker".into()),
        });
        let current = w.preview_revision;
        assert!(w.close_preview_tab("first.rs").is_none());
        assert_eq!(w.preview_revision, current);
        assert_eq!(
            w.preview,
            Some(PreviewState::Failed("loaded marker".into()))
        );
        assert!(matches!(w.close_preview_tab("middle.rs"),
            Some(BridgeCommand::PreviewWorkspaceFile { path, .. }) if path == "right.rs"));
        w.open_preview("left.rs");
        w.open_preview("right-pair.rs");
        assert!(matches!(w.close_preview_tab("right-pair.rs"),
            Some(BridgeCommand::PreviewWorkspaceFile { path, .. }) if path == "left.rs"));
        assert!(w.close_preview_tab("right.rs").is_none());
        assert!(w.close_preview_tab("left.rs").is_none());
        assert!(w.preview_tabs.is_empty() && w.preview.is_none() && w.preview_path.is_none());
        assert_eq!(w.drawer_tab, WorkDrawerTab::Files);
        assert!(w.drawer_open);
    }

    #[test]
    fn preview_tab_response_must_match_session_even_at_same_root_and_same_revision() {
        let mut w = WorkbenchState::new("a", "m");
        let a = preview_fixture_session("shared-one", "a");
        let b = preview_fixture_session("shared-two", "a");
        w.sessions = vec![a.clone(), b.clone()];
        w.select_session(&a.id);
        w.open_preview("same.txt");
        w.select_session(&b.id);
        assert!(w.preview_tabs.is_empty() && w.preview.is_none());
        w.open_preview("same.txt");
        let current = w.preview_revision;
        w.apply_bridge_event(BridgeEvent::WorkspaceFilePreviewed {
            owner: Some(a.id),
            revision: current,
            workspace: PathBuf::from("a"),
            path: "same.txt".into(),
            preview: None,
            error: Some("wrong owner".into()),
        });
        assert_eq!(w.preview, Some(PreviewState::Loading));
        w.apply_bridge_event(BridgeEvent::WorkspaceFilePreviewed {
            owner: Some(b.id),
            revision: current,
            workspace: PathBuf::from("a"),
            path: "same.txt".into(),
            preview: None,
            error: Some("current owner".into()),
        });
        assert_eq!(
            w.preview,
            Some(PreviewState::Failed("current owner".into()))
        );
    }

    #[test]
    fn changing_actual_worktree_invalidates_previews_without_changing_session_id() {
        let mut w = WorkbenchState::new("base", "m");
        let a = preview_fixture_session("worktree-owner", "base");
        w.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: a.clone(),
            records: vec![],
        });
        w.open_preview("same.txt");
        let old = w.preview_revision;
        w.workspace_tree_files = vec!["old-root.txt".into()];
        w.collapsed_tree_dirs.insert("old".into());
        w.active_state_mut().unwrap().workspace = PathBuf::from("isolated-worktree");
        let stale = w.apply_bridge_event(BridgeEvent::WorkspaceFilePreviewed {
            owner: Some(a.id.clone()),
            revision: old,
            workspace: PathBuf::from("base"),
            path: "same.txt".into(),
            preview: None,
            error: Some("previous root".into()),
        });
        assert!(stale.repaint);
        assert!(w.preview.is_none() && w.preview_tabs.is_empty());
        assert!(w.workspace_tree_files.is_empty() && w.collapsed_tree_dirs.is_empty());
        w.apply_bridge_event(BridgeEvent::WorkspaceTreeLoaded {
            workspace: PathBuf::from("base"),
            files: vec!["still-old.txt".into()],
        });
        assert!(w.workspace_tree_files.is_empty());
        assert!(matches!(w.open_preview("same.txt"),
            Some(BridgeCommand::PreviewWorkspaceFile { owner: Some(owner), workspace, .. })
                if owner == a.id && workspace.as_path() == Path::new("isolated-worktree")));
    }

    #[test]
    fn preview_tabs_bound_path_collection_and_leave_unscoped_preview_single() {
        let mut w = WorkbenchState::new("a", "m");
        w.open_preview("single");
        assert!(w.preview_tabs.is_empty());
        let a = preview_fixture_session("capped-owner", "a");
        w.sessions = vec![a.clone()];
        w.select_session(&a.id);
        for i in 0..MAX_PREVIEW_TABS {
            assert!(w.open_preview(format!("{i}.rs")).is_some());
        }
        let current = w.preview_revision;
        assert!(w.open_preview("overflow.rs").is_none());
        assert_eq!(w.preview_revision, current);
        assert_eq!(w.preview_tabs.len(), MAX_PREVIEW_TABS);
        assert!(w.preview_capacity_reached);
        assert!(w.open_preview("0.rs").is_some());
        assert_eq!(w.preview_tabs.len(), MAX_PREVIEW_TABS);
        assert!(!w.preview_capacity_reached);
    }

    #[test]
    fn opening_a_file_preview_switches_the_drawer_to_the_files_tab() {
        let mut workbench = WorkbenchState::new("C:/work/quench", "deepseek-chat");

        let command = workbench.open_preview("crates/quench-ui/src/app.rs");
        assert!(workbench.drawer_open);
        assert_eq!(workbench.drawer_tab, WorkDrawerTab::Files);
        assert_eq!(
            workbench.preview_path.as_deref(),
            Some("crates/quench-ui/src/app.rs")
        );
        assert_eq!(workbench.preview, Some(PreviewState::Loading));
        match command {
            Some(BridgeCommand::PreviewWorkspaceFile { path, .. }) => {
                assert_eq!(path, "crates/quench-ui/src/app.rs");
            }
            other => panic!("expected a preview command, got {other:?}"),
        }

        workbench.apply_bridge_event(BridgeEvent::WorkspaceFilePreviewed {
            owner: None,
            revision: workbench.preview_revision,
            workspace: workbench.active_workspace_path(),
            path: "crates/quench-ui/src/app.rs".to_string(),
            preview: Some(quench_core::WorkspacePreview::Text {
                path: "crates/quench-ui/src/app.rs".to_string(),
                content: "fn main() {}".to_string(),
                truncated: false,
                bytes: 13,
            }),
            error: None,
        });
        assert!(matches!(
            workbench.preview,
            Some(PreviewState::Ready(
                quench_core::WorkspacePreview::Text { .. }
            ))
        ));

        // A late answer for a file the user already navigated away from must not replace it.
        workbench.apply_bridge_event(BridgeEvent::WorkspaceFilePreviewed {
            owner: None,
            revision: workbench.preview_revision,
            workspace: workbench.active_workspace_path(),
            path: "crates/quench-ui/src/main.rs".to_string(),
            preview: None,
            error: Some("stale".to_string()),
        });
        assert!(matches!(workbench.preview, Some(PreviewState::Ready(_))));

        workbench.close_preview();
        assert!(workbench.preview.is_none());
        assert!(workbench.preview_path.is_none());
    }

    #[test]
    fn a_failed_preview_keeps_the_attempt_on_screen() {
        let mut workbench = WorkbenchState::new("C:/work/quench", "deepseek-chat");
        workbench.open_preview("missing.rs");
        workbench.apply_bridge_event(BridgeEvent::WorkspaceFilePreviewed {
            owner: None,
            revision: workbench.preview_revision,
            workspace: workbench.active_workspace_path(),
            path: "missing.rs".to_string(),
            preview: None,
            error: Some("no such file".to_string()),
        });
        match &workbench.preview {
            Some(PreviewState::Failed(message)) => assert_eq!(message, "no such file"),
            other => panic!("expected a failed preview, got {other:?}"),
        }
        assert_eq!(workbench.preview_path.as_deref(), Some("missing.rs"));
    }

    #[test]
    fn versioned_checklist_receipts_survive_next_input_stale_disk_and_explicit_clear() {
        use quench_core::{TodoItem, TodoStatus as T};
        let make = |status| {
            vec![TodoItem {
                content: "Review build".into(),
                status,
            }]
        };
        let update = |id, revision, status| AgentEvent::TodosUpdated {
            turn_id: id,
            revision,
            items: make(status),
        };
        let mut s = AppState::new("root", "model");
        s.apply_event(update(1, 3, T::Pending));
        s.apply_event(AgentEvent::TurnCompleted {
            turn_id: 1,
            final_text: "paused".into(),
        });
        s.toggle_checklist();
        assert!(s.submit_user_message("continue").is_some());
        assert_eq!(s.todos, make(T::Pending));
        // The prior successful write arrived after the optimistic new prompt.
        s.apply_event(update(1, 4, T::Blocked));
        assert_eq!(s.todos, make(T::Blocked));
        assert!(s.todos_expanded);
        s.apply_event(update(2, 5, T::InProgress));
        s.apply_event(update(1, 4, T::Blocked));
        assert_eq!(s.todos, make(T::InProgress));
        s.toggle_checklist();
        let disk = SessionRecord::TodosUpdated {
            timestamp_ms: 1,
            turn_id: 1,
            revision: 4,
            items: make(T::Blocked),
        };
        let meta = preview_fixture_session("plan", "root");
        let mut w = WorkbenchState::new("root", "model");
        w.states.insert(meta.id.clone(), s);
        w.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: meta.clone(),
            records: vec![disk.clone()],
        });
        assert_eq!(w.active_state().unwrap().todos, make(T::InProgress));
        assert!(w.active_state().unwrap().todos_expanded);
        w.active_state_mut()
            .unwrap()
            .apply_event(AgentEvent::TodosUpdated {
                turn_id: 2,
                revision: 6,
                items: vec![],
            });
        w.apply_bridge_event(BridgeEvent::SessionOpened {
            meta,
            records: vec![disk],
        });
        assert!(w.active_state().unwrap().todos.is_empty());
        assert_eq!(w.active_state().unwrap().todo_revision, 6);
    }

    #[test]
    fn stale_legacy_worker_response_never_switches_session_or_resurrects_a_closed_drawer() {
        let mut w = WorkbenchState::new("project", "model");
        let a = preview_fixture_session("a", "project");
        let b = preview_fixture_session("b", "project");
        let mut child = preview_fixture_session("worker", "project");
        child.parent_session_id = Some(a.id.clone());
        let response = || BridgeEvent::WorkerTranscriptLoaded {
            meta: child.clone(),
            records: Vec::new(),
        };
        w.active_session_id = Some(b.id.clone());
        w.drawer_open = true;
        w.drawer_tab = WorkDrawerTab::Subagents;
        w.pending_legacy_worker = Some(child.id.clone());
        w.apply_bridge_event(response());
        assert!(w.inspected_worker.is_none());
        w.active_session_id = Some(a.id.clone());
        w.drawer_open = false;
        w.apply_bridge_event(response());
        assert!(!w.drawer_open && w.inspected_worker.is_none());
        w.drawer_open = true;
        w.pending_legacy_worker = Some(b.id.clone());
        w.apply_bridge_event(response());
        assert!(w.inspected_worker.is_none());
        w.pending_legacy_worker = Some(child.id.clone());
        w.apply_bridge_event(response());
        assert_eq!(w.inspected_worker.unwrap().0.id, child.id);
    }

    #[test]
    fn sidebar_worker_sessions_stay_in_history_but_out_of_pinned_and_recent_groups() {
        let parent = SessionMeta::new(
            SessionId::new("s-parent").expect("id"),
            "fan out",
            "C:/work/quench",
            "deepseek-chat",
        );
        let first = SessionMeta::new(
            SessionId::new("s-worker-a").expect("id"),
            "worker a",
            "C:/work/quench",
            "deepseek-chat",
        )
        .with_parent(&parent.id);
        let second = SessionMeta::new(
            SessionId::new("s-worker-b").expect("id"),
            "worker b",
            "C:/work/quench",
            "deepseek-chat",
        )
        .with_parent(&parent.id);
        let later = SessionMeta::new(
            SessionId::new("s-later").expect("id"),
            "later session",
            "C:/work/quench",
            "deepseek-chat",
        );

        let mut workbench = WorkbenchState::new("C:/work/quench", "deepseek-chat");
        let worker_id = first.id.clone();
        workbench.pinned_sessions.push(second.id.clone());
        workbench.sessions = vec![later, second, first, parent];
        assert!(workbench.select_session(&worker_id).is_some());
        assert!(workbench.session_meta(&worker_id).is_some());
        assert_eq!(workbench.sessions.len(), 4);

        let (pinned, recents) = workbench.filtered_ordered_sessions();
        assert!(pinned.is_empty());
        let ids: Vec<&str> = recents.iter().map(|meta| meta.id.as_str()).collect();
        assert_eq!(
            ids,
            ["s-later", "s-parent"],
            "an active or pinned worker cannot occupy a main conversation row"
        );
        workbench.sidebar_filter = "worker".into();
        assert!(workbench.session_groups().is_empty());
        assert!(workbench.session_meta(&worker_id).is_some());
    }
}

#[cfg(test)]
mod orphan_panel_tests {
    use super::*;
    use crate::bridge::BridgeEvent;

    fn record(short_id: &str) -> WorktreeRecord {
        WorktreeRecord {
            short_id: short_id.to_string(),
            branch: format!("quench/{short_id}"),
            path: PathBuf::from(format!("C:/repo/.quench-worktrees/{short_id}")),
            base_branch: "main".to_string(),
            created_ms: 0,
            title: None,
        }
    }

    #[test]
    fn orphan_listings_and_cleanup_prompts_track_the_bridge() {
        let mut workbench = WorkbenchState::new("C:/repo", "deepseek-chat");

        workbench.apply_bridge_event(BridgeEvent::OrphanWorktreesListed {
            workspace: PathBuf::from("C:/repo"),
            orphans: vec![record("s-aaa"), record("s-bbb")],
        });
        assert_eq!(workbench.orphan_worktrees.len(), 2);
        assert!(workbench.orphan_cleanup_prompt.is_none());

        workbench.apply_bridge_event(BridgeEvent::OrphanWorktreeDirty {
            short_id: "s-bbb".to_string(),
            path: PathBuf::from("C:/repo/.quench-worktrees/s-bbb"),
            status: " M lib.rs".to_string(),
        });
        match workbench.orphan_cleanup_prompt.as_ref() {
            Some(prompt) => {
                assert_eq!(prompt.short_id, "s-bbb");
                assert_eq!(prompt.status, " M lib.rs");
            }
            None => panic!("a dirty cleanup must ask for confirmation"),
        }

        // A refresh that still lists the worktree keeps its confirmation retryable.
        workbench.apply_bridge_event(BridgeEvent::OrphanWorktreesListed {
            workspace: PathBuf::from("C:/repo"),
            orphans: vec![record("s-bbb")],
        });
        assert_eq!(workbench.orphan_worktrees.len(), 1);
        assert!(workbench.orphan_cleanup_prompt.is_some());

        workbench.apply_bridge_event(BridgeEvent::OrphanWorktreeCleaned {
            short_id: "s-bbb".to_string(),
        });
        assert!(workbench.orphan_cleanup_prompt.is_none());
    }

    #[test]
    fn a_vanished_orphan_drops_its_stale_confirmation() {
        let mut workbench = WorkbenchState::new("C:/repo", "deepseek-chat");
        workbench.set_orphan_cleanup_prompt(OrphanCleanupPrompt {
            short_id: "s-gone".to_string(),
            path: PathBuf::from("C:/repo/.quench-worktrees/s-gone"),
            status: " M lib.rs".to_string(),
        });

        workbench.set_orphans(vec![record("s-other")]);
        assert!(
            workbench.orphan_cleanup_prompt.is_none(),
            "a confirmation for a worktree the registry no longer lists can never be retried"
        );
    }
}

#[cfg(test)]
mod conversation_presentation_tests {
    use super::*;
    use crate::bridge::BridgeEvent;

    #[test]
    fn reasoning_remains_expanded_when_auto_collapse_is_disabled() {
        let mut state = AppState::new("C:/work/quench", "reasoning-model");
        state.apply_event_with_folding(
            AgentEvent::ReasoningDelta {
                turn_id: 1,
                delta: "working".into(),
            },
            false,
        );
        state.apply_event_with_folding(
            AgentEvent::TextDelta {
                turn_id: 1,
                delta: "answer".into(),
            },
            false,
        );
        state.apply_event_with_folding(
            AgentEvent::TurnCompleted {
                turn_id: 1,
                final_text: "answer".into(),
            },
            false,
        );
        assert!(matches!(
            state.items.last(),
            Some(TimelineItem::AssistantMessage {
                reasoning_expanded: true,
                streaming: false,
                ..
            })
        ));
    }

    #[test]
    fn thinking_stream_auto_collapses_on_answer_and_toggles() {
        let mut state = AppState::new("C:/work/quench", "deepseek-r1");
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
        state.apply_event(AgentEvent::ReasoningDelta {
            turn_id: 1,
            delta: "step 1 ".into(),
        });
        state.apply_event(AgentEvent::ReasoningDelta {
            turn_id: 1,
            delta: "step 2".into(),
        });
        let msg_id = match state.items.last() {
            Some(TimelineItem::AssistantMessage {
                id,
                reasoning,
                reasoning_expanded,
                ..
            }) => {
                assert_eq!(reasoning, "step 1 step 2");
                assert!(*reasoning_expanded, "expanded while actively thinking");
                *id
            }
            other => panic!("expected assistant message, got {other:?}"),
        };
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 1,
            delta: "final answer".into(),
        });
        state.apply_event(AgentEvent::UsageUpdated {
            turn_id: 1,
            prompt_tokens: 200,
            completion_tokens: 50,
        });
        state.apply_event(AgentEvent::TurnCompleted {
            turn_id: 1,
            final_text: "final answer".into(),
        });
        match state.items.last() {
            Some(TimelineItem::AssistantMessage {
                reasoning_expanded,
                elapsed_ms,
                turn_tokens,
                ..
            }) => {
                assert!(!*reasoning_expanded, "auto-collapsed once answer arrived");
                assert!(elapsed_ms.is_some());
                assert_eq!(*turn_tokens, Some((200, 50)));
            }
            other => panic!("expected assistant message, got {other:?}"),
        }
        assert!(state.toggle_reasoning(msg_id));
        assert!(matches!(
            state.items.last(),
            Some(TimelineItem::AssistantMessage {
                reasoning_expanded: true,
                ..
            })
        ));
    }

    #[test]
    fn active_ask_form_supports_single_and_multi_select_answers() {
        let mut state = AppState::new("C:/work/quench", "deepseek-chat");
        state.submit_user_message("help");
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 1,
            call_id: "ask-1".into(),
            tool_name: "ask".into(),
            arguments: serde_json::json!({
                "header": "Database",
                "questions": [
                    { "question": "Engine?", "options": ["SQLite", "Postgres"], "multi_select": false },
                    { "question": "Features?", "options": ["FTS", "JSON"], "multi_select": true }
                ]
            }),
        });
        state.apply_event(AgentEvent::ToolCallFinished {
            turn_id: 1,
            call_id: "ask-1".into(),
            tool_name: "ask".into(),
            output: "waiting".into(),
            is_error: false,
        });
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Idle,
        });

        let form = state.active_ask_form().expect("ask form");
        assert_eq!(form.header, "Database");
        assert_eq!(form.questions.len(), 2);

        let owner = SessionId::new("ask-owner").unwrap();
        let mut wb = WorkbenchState::new("C:/work/quench", "deepseek-chat");
        wb.active_session_id = Some(owner.clone());
        wb.states.insert(owner.clone(), state);
        wb.save_draft_text(&owner, "keep this draft".into());
        wb.attached_files
            .insert(owner.clone(), vec!["keep.rs".into()]);
        assert!(!wb.submit_ask_answer(&owner, "wrong-call", "stale", |_| panic!("stale")));
        assert!(!wb.submit_ask_answer(&owner, "ask-1", "  ", |_| panic!("blank")));
        assert!(!wb.submit_ask_answer(&owner, "ask-1", "/bg literal answer", |_| false));
        assert!(wb.active_state().unwrap().active_ask_form().is_some());
        assert!(
            wb.submit_ask_answer(&owner, "ask-1", "/bg literal answer", |cmd| matches!(
                cmd,
                BridgeCommand::SendAgentCommand { .. }
            ))
        );
        assert!(!wb.submit_ask_answer(&owner, "ask-1", "duplicate", |_| panic!("duplicate")));
        assert_eq!(wb.draft_text_for(&owner), "keep this draft");
        assert_eq!(wb.active_attachments(), ["keep.rs"]);
    }

    #[test]
    fn plan_ready_and_models_fetched_and_skills_toggle() {
        let mut state = AppState::new("C:/work/quench", "deepseek-chat");
        state.submit_user_message("design plan");
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 1,
            delta: "Step 1: edit".into(),
        });
        state.apply_event(AgentEvent::TurnCompleted {
            turn_id: 1,
            final_text: "Step 1: edit".into(),
        });
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Idle,
        });
        assert!(state.plan_ready_for_execution(AgentMode::Plan).is_some());
        assert!(state.plan_ready_for_execution(AgentMode::Agent).is_none());

        let mut wb = WorkbenchState::new("C:/work/quench", "deepseek-chat");
        let mut p = AppSettings::preset_templates().remove(0);
        p.id = "p1".into();
        wb.settings.profiles.push(p);
        wb.apply_bridge_event(BridgeEvent::ProviderModelsFetched {
            profile_id: "p1".into(),
            models: vec!["gpt-4o".into(), "o3-mini".into()],
            metadata: Default::default(),
            error: None,
        });
        assert_eq!(
            wb.settings.profiles[0].available_models,
            vec!["gpt-4o".to_string(), "o3-mini".to_string()]
        );

        assert!(wb.is_skill_enabled("ws/review"));
        wb.toggle_skill_enabled("ws/review");
        assert!(!wb.is_skill_enabled("ws/review"));
        wb.toggle_skill_enabled("ws/review");
        assert!(wb.is_skill_enabled("ws/review"));
    }

    #[test]
    fn batch1_folder_tree_turn_review_and_image_decode_work() {
        let files = vec![
            "Cargo.toml".to_string(),
            "crates/core/src/lib.rs".to_string(),
            "crates/core/Cargo.toml".to_string(),
            "README.md".to_string(),
        ];
        let mut collapsed = HashSet::new();
        let open_rows = build_folder_tree(&files, &collapsed);
        assert!(open_rows.iter().any(|r| r.is_dir && r.path == "crates"));
        assert!(
            open_rows
                .iter()
                .any(|r| !r.is_dir && r.path == "crates/core/src/lib.rs" && r.depth == 3)
        );
        collapsed.insert("crates".to_string());
        let folded_rows = build_folder_tree(&files, &collapsed);
        assert!(
            !folded_rows
                .iter()
                .any(|r| r.path == "crates/core/src/lib.rs")
        );
        assert!(folded_rows.iter().any(|r| r.path == "Cargo.toml"));

        // Data URL image decoding
        let png_b64 = "data:image/png;base64,iVBORw0KGgo=";
        let (mime, bytes) = decode_data_url_image(png_b64).expect("valid data url");
        assert_eq!(mime, "image/png");
        assert!(!bytes.is_empty());
        assert!(decode_data_url_image("https://example.com/a.png").is_none());

        // Turn modified files grouping
        let items = vec![
            TimelineItem::UserMessage {
                id: 1,
                images: vec![],
                text: "turn 1".into(),
            },
            TimelineItem::ToolCallCard {
                id: 2,
                turn_id: 1,
                call_id: "c1".into(),
                tool_name: "edit_file".into(),
                summary: "src/a.rs".into(),
                file_path: Some("src/a.rs".into()),
                line: None,
                arguments_pretty: "{}".into(),
                status: ToolCardStatus::Succeeded,
                expanded: false,
                duration_ms: Some(10),
                output: "ok".into(),
                command_output: String::new(),
                command_output_truncated: false,
                started_at: None,
            },
        ];
        let by_turn = turn_modified_files_by_turn(&items);
        assert_eq!(by_turn, vec![(1, vec!["src/a.rs".to_string()])]);
    }

    fn assistant_row(id: ItemId, turn_id: TurnId, text: &str, streaming: bool) -> TimelineItem {
        TimelineItem::AssistantMessage {
            id,
            turn_id,
            text: text.to_string(),
            reasoning: String::new(),
            reasoning_expanded: false,
            streaming,
            elapsed_ms: None,
            turn_tokens: None,
        }
    }

    fn tool_row(id: ItemId, turn_id: TurnId, call_id: &str, tool_name: &str) -> TimelineItem {
        TimelineItem::ToolCallCard {
            id,
            turn_id,
            call_id: call_id.to_string(),
            tool_name: tool_name.to_string(),
            summary: "src/a.rs".to_string(),
            file_path: None,
            line: None,
            arguments_pretty: "{}".to_string(),
            status: ToolCardStatus::Running,
            expanded: false,
            duration_ms: None,
            output: String::new(),
            command_output: String::new(),
            command_output_truncated: false,
            started_at: None,
        }
    }

    #[test]
    fn paged_timeline_keeps_order_at_page_and_double_ended_boundaries() {
        for len in [0, 1, 63, 64, 65, 127, 128, 129] {
            let mut items = TimelineItems::default();
            for id in 0..len {
                items.push(assistant_row(id, id, "正文", false));
            }
            assert_eq!(items.len(), len as usize);
            assert!(items.iter().map(TimelineItem::id).eq(0..len));
            assert!(items.iter().rev().map(TimelineItem::id).eq((0..len).rev()));
            assert!(items.get(len as usize).is_none());
            assert_eq!(items.last().map(TimelineItem::id), len.checked_sub(1));
            assert_eq!(items.blocks().len(), len as usize);
        }
    }

    #[test]
    fn one_hundred_thousand_history_rows_are_not_copied_by_live_deltas() {
        let mut state = AppState::new("workspace", "model");
        for turn in 0..50_000 {
            state.items.push(TimelineItem::UserMessage {
                id: 2 * turn,
                text: "查看历史".to_owned(),
                images: Vec::new(),
            });
            state
                .items
                .push(assistant_row(2 * turn + 1, turn, "历史正文", false));
        }
        state
            .items
            .push(assistant_row(100_000, 50_000, "开始", true));
        let old = state.items.clone();
        assert_eq!(old.turn_positions().last(), Some(&(99_998, 99_998)));
        for _ in 0..64 {
            let before_frame = state.items.clone();
            state.apply_event(AgentEvent::TextDelta {
                turn_id: 50_000,
                delta: "继续".into(),
            });
            assert!(std::ptr::eq(before_frame.blocks(), state.items.blocks()));
        }
        for index in [0, 63, 64, 49_999, 50_000, 99_999] {
            assert!(std::ptr::eq(&old[index], &state.items[index]));
        }
        assert!(!std::ptr::eq(&old[100_000], &state.items[100_000]));
        assert_eq!(old[100_000].as_assistant().unwrap().1, "开始");
        assert_eq!(
            state.items[100_000]
                .as_assistant()
                .unwrap()
                .1
                .matches("继续")
                .count(),
            64
        );
    }

    #[test]
    fn notice_after_a_stream_does_not_leave_an_old_streaming_row_open() {
        let mut state = AppState::new("workspace", "model");
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 1,
            delta: "active".into(),
        });
        state.push_notice(NoticeLevel::Warning, "between deltas");
        assert!(state.seal_streaming());
        assert_eq!(
            state.items[0]
                .as_assistant()
                .map(|(_, _, streaming)| streaming),
            Some(false)
        );
        assert!(!state.seal_streaming());
    }

    #[test]
    fn huge_unicode_thinking_suffix_matches_short_reference() {
        let text = format!("{}　\t🙂 β  回答\r\n  尾巴", "旧".repeat(100_000));
        let reference = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for max in [0, 1, 4, 7, 32, 100_030] {
            let expected = match reference.char_indices().rev().nth(max) {
                Some((index, ch)) => format!("…{}", &reference[index + ch.len_utf8()..]),
                None => reference.clone(),
            };
            assert_eq!(thinking_excerpt(&text, max), expected);
        }
    }

    #[test]
    fn large_tool_history_is_shared_and_streaming_keeps_the_same_groups() {
        let mut state = AppState::new("workspace", "model");
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
        for i in 0..512 {
            let mut tool = tool_row(i, 1, &format!("c{i}"), "read_file");
            if let TimelineItem::ToolCallCard { output, .. } = &mut tool {
                *output = "a".repeat(8192);
            }
            state.items.push(tool);
        }
        state.items.push(assistant_row(512, 1, "live", true));
        let previous = state.items.clone();
        assert_eq!(previous.blocks().len(), 1);
        for _ in 0..100 {
            let snapshot = state.items.clone();
            assert!(std::ptr::eq(&previous[0], &snapshot[0]));
            assert!(std::ptr::eq(previous.blocks(), snapshot.blocks()));
        }
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 1,
            delta: " update".into(),
        });
        assert!(std::ptr::eq(previous.blocks(), state.items.blocks()));
        assert_eq!(state.live_snippet_row("live update"), Some(512));
        assert!(
            matches!(previous.last(),Some(TimelineItem::AssistantMessage{text,..}) if text=="live")
        );
    }

    #[test]
    fn commentary_before_a_tool_call_never_owns_the_turn_footer() {
        let items = vec![
            TimelineItem::UserMessage {
                id: 1,
                images: vec![],
                text: "list the tree".into(),
            },
            assistant_row(2, 7, "Let me inspect the workspace first.", false),
            tool_row(3, 7, "c1", "glob"),
            assistant_row(4, 7, "Two crates, done.", false),
        ];
        assert!(is_intermediate_assistant(&items, 1));
        assert!(!is_intermediate_assistant(&items, 3));
        assert!(!is_intermediate_assistant(&items, 0));
        assert!(is_final_answer(&items, 3));
        assert!(!is_final_answer(&items, 1));
        // A later turn's tool card must not retroactively demote the final answer.
        let mut next_turn = items.clone();
        next_turn.push(tool_row(5, 8, "c2", "read_file"));
        assert!(!is_intermediate_assistant(&next_turn, 3));
        assert!(is_final_answer(&next_turn, 3));
        // A streaming answer is never final yet.
        let streaming = vec![assistant_row(1, 9, "partial", true)];
        assert!(!is_intermediate_assistant(&streaming, 0));
        assert!(!is_final_answer(&streaming, 0));
        // Blank answers own no footer either.
        let blank = vec![assistant_row(1, 9, "   ", false)];
        assert!(!is_final_answer(&blank, 0));
    }

    #[test]
    fn live_activity_fills_the_gap_until_answer_text_streams() {
        let mut state = AppState::new("C:/work", "deepseek");
        assert!(live_activity(&state).is_none(), "idle turns show nothing");

        state.agent_state = AgentState::Thinking;
        state.turn_started_at = Some(Instant::now() - Duration::from_secs(3));
        let thinking = live_activity(&state).expect("thinking turn renders an indicator");
        assert_eq!(thinking.kind, LiveActivityKind::Thinking);
        assert!(thinking.reasoning_preview.is_none());
        assert!(thinking.active_tool.is_none());
        assert!(thinking.elapsed_ms.is_some_and(|ms| ms >= 3_000));

        let long_reasoning = format!("{}\n{}", "字".repeat(80), "第二行".repeat(30));
        state.items.push(TimelineItem::AssistantMessage {
            id: 5,
            turn_id: 1,
            text: String::new(),
            reasoning: long_reasoning,
            reasoning_expanded: false,
            streaming: true,
            elapsed_ms: None,
            turn_tokens: None,
        });
        let with_reasoning = live_activity(&state).expect("reasoning preview while thinking");
        assert_eq!(with_reasoning.reasoning_item, Some(5));
        let preview = with_reasoning.reasoning_preview.expect("reasoning preview");
        assert!(preview.chars().count() <= THINKING_PREVIEW_CHARS + 1);
        assert!(!preview.contains('\n'));
        assert!(
            preview.starts_with('…'),
            "expected tail-trimmed live reasoning preview, got {preview:?}"
        );
        assert!(
            preview.ends_with("第二行"),
            "expected newest suffix in live reasoning preview, got {preview:?}"
        );

        state.items.push(tool_row(6, 1, "c1", "run_command"));
        state.agent_state = AgentState::ExecutingTool;
        let executing = live_activity(&state).expect("tool wait renders an indicator");
        assert_eq!(executing.kind, LiveActivityKind::ExecutingTool);
        assert_eq!(
            executing.active_tool,
            Some(("run_command".to_string(), "src/a.rs".to_string()))
        );

        state
            .items
            .push(assistant_row(7, 1, "Streaming the answer now", true));
        assert!(
            live_activity(&state).is_none(),
            "streaming answer text replaces the indicator"
        );
    }

    #[test]
    fn live_activity_does_not_reuse_previous_turn_reasoning_or_tools() {
        let mut state = AppState::new("C:/work", "deepseek");
        state.items.push(TimelineItem::AssistantMessage {
            id: 1,
            turn_id: 1,
            text: String::new(),
            reasoning: "Old reasoning".into(),
            reasoning_expanded: false,
            streaming: false,
            elapsed_ms: None,
            turn_tokens: None,
        });
        state.items.push(tool_row(2, 1, "old", "run_command"));
        state.items.push(TimelineItem::UserMessage {
            id: 3,
            images: vec![],
            text: "New turn".into(),
        });
        state.agent_state = AgentState::Thinking;
        let thinking = live_activity(&state).expect("model wait is visible");
        assert!(thinking.reasoning_preview.is_none());
        assert!(thinking.active_tool.is_none());

        state.agent_state = AgentState::ExecutingTool;
        assert!(live_activity(&state).unwrap().active_tool.is_none());

        state
            .items
            .push(assistant_row(4, 2, "Streaming partial output", true));
        state.agent_state = AgentState::Cancelling;
        let cancelling = live_activity(&state).expect("progress is still shown while stopping");
        assert_eq!(cancelling.kind, LiveActivityKind::Cancelling);
        assert!(cancelling.reasoning_preview.is_none());
    }

    #[test]
    fn subagent_workers_expand_fan_out_jobs_into_parallel_rows() {
        assert!(is_subagent_tool("task"));
        assert!(is_subagent_tool("spawn_subagent"));
        assert!(is_subagent_tool("session_create"));
        assert!(!is_subagent_tool("read_file"));

        let mut items = vec![
            tool_row(1, 1, "c1", "read_file"),
            TimelineItem::ToolCallCard {
                id: 2,
                turn_id: 1,
                call_id: "c2".into(),
                tool_name: "task".into(),
                summary: "{\"jobs\":[]}".into(),
                file_path: None,
                line: None,
                arguments_pretty: serde_json::json!({
                    "jobs": [
                        {"description": "audit reducer", "prompt": "Check every transition\nin state.rs"},
                        {"description": "audit views", "prompt": "Check timeline.rs rendering"}
                    ]
                })
                .to_string(),
                status: ToolCardStatus::Running,
                expanded: false,
                duration_ms: None,
                output: String::new(),
                command_output: String::new(),
                command_output_truncated: false,
                started_at: None,
            },
            TimelineItem::ToolCallCard {
                id: 3,
                turn_id: 1,
                call_id: "c3".into(),
                tool_name: "task".into(),
                summary: "solo job".into(),
                file_path: None,
                line: None,
                arguments_pretty: serde_json::json!({
                    "description": "solo sweep",
                    "prompt": "Look for TODOs"
                })
                .to_string(),
                status: ToolCardStatus::Succeeded,
                expanded: false,
                duration_ms: Some(1200),
                output: "ok".into(),
                command_output: String::new(),
                command_output_truncated: false,
                started_at: None,
            },
        ];
        let workers = subagent_workers(&items, &[0, 1, 2]);
        assert_eq!(workers.len(), 3);
        assert_eq!(workers[0].label, "audit reducer");
        assert_eq!(workers[0].summary, "Check every transition in state.rs");
        assert_eq!(workers[0].status, ToolCardStatus::Running);
        assert_eq!(workers[1].label, "audit views");
        assert_eq!(workers[2].label, "solo sweep");
        assert_eq!(workers[2].summary, "Look for TODOs");
        assert_eq!(workers[2].status, ToolCardStatus::Succeeded);

        // A non-subagent group yields no topology rows at all.
        items.truncate(1);
        assert!(subagent_workers(&items, &[0]).is_empty());
    }

    #[test]
    fn nested_process_disclosures_are_manual_and_session_scoped() {
        let mut left = AppState::new("one", "qa");
        let right = AppState::new("two", "qa");
        let turn = ProcessDisclosure::Turn(1);
        let group = ProcessDisclosure::Activity(1);
        let thought = ProcessDisclosure::Thinking(1);
        left.set_process_disclosure(group, true);
        left.set_process_disclosure(thought, false);
        left.set_process_disclosure(turn, false);
        assert_eq!(left.process_disclosures.get(&group), Some(&true));
        assert_eq!(left.process_disclosures.get(&thought), Some(&false));
        assert_eq!(left.process_disclosures.get(&turn), Some(&false));
        assert!(right.process_disclosures.is_empty());
    }

    #[test]
    fn finished_turn_preserves_explicit_turn_activity_and_tool_disclosures() {
        let mut state = AppState::new("workspace", "model");
        state.submit_user_message("build svg").unwrap();
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 1,
            call_id: "call-1".into(),
            tool_name: "run_command".into(),
            arguments: serde_json::json!({ "command": "echo hi" }),
        });
        let tool_id = state.items.last().expect("tool").id();
        state.toggle_tool_card("call-1");
        state.set_process_disclosure(ProcessDisclosure::Turn(1), true);
        state.set_process_disclosure(ProcessDisclosure::Activity(tool_id), true);
        state.apply_event(AgentEvent::ToolCallFinished {
            turn_id: 1,
            call_id: "call-1".into(),
            tool_name: "run_command".into(),
            output: "hi".into(),
            is_error: false,
        });

        let effect = state.apply_event(AgentEvent::TurnCompleted {
            turn_id: 1,
            final_text: String::new(),
        });
        assert!(effect.repaint);
        assert!(effect.updated_last);
        assert_eq!(
            state.process_disclosures.get(&ProcessDisclosure::Turn(1)),
            Some(&true)
        );
        assert_eq!(
            state
                .process_disclosures
                .get(&ProcessDisclosure::Activity(tool_id)),
            Some(&true)
        );
        assert_eq!(
            state
                .process_disclosures
                .get(&ProcessDisclosure::Detail(tool_id)),
            Some(&true)
        );
        assert!(matches!(
            state.items.last(),
            Some(TimelineItem::ToolCallCard { expanded: true, .. })
        ));

        let idle_effect = state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Idle,
        });
        assert!(idle_effect.updated_last);

        // Manual expansion after completion stays preserved.
        state.set_process_disclosure(ProcessDisclosure::Turn(1), true);
        assert_eq!(
            state.process_disclosures.get(&ProcessDisclosure::Turn(1)),
            Some(&true)
        );
    }

    #[test]
    fn disclosure_replay_remaps_rows_and_does_not_transfer_reused_call_ids_or_rewound_turns() {
        let session = SessionMeta::new(
            SessionId::new("disclosure").unwrap(),
            "disclosure",
            "C:/work",
            "fixture",
        );
        let mut records = Vec::new();
        for turn_id in [1, 2] {
            records.push(SessionRecord::UserMessage {
                timestamp_ms: turn_id * 10,
                turn_id,
                content: format!("prompt {turn_id}"),
                images: vec![],
            });
            records.push(SessionRecord::ToolCallRequested {
                timestamp_ms: turn_id * 10 + 1,
                turn_id,
                call_id: "shared".into(),
                tool_name: "run_command".into(),
                arguments: serde_json::json!({"command":"echo hello"}),
            });
            records.push(SessionRecord::ToolCallFinished {
                timestamp_ms: turn_id * 10 + 2,
                turn_id,
                call_id: "shared".into(),
                tool_name: "run_command".into(),
                output: "hello".into(),
                is_error: false,
            });
            records.push(SessionRecord::AssistantMessage {
                timestamp_ms: turn_id * 10 + 3,
                turn_id,
                content: "answer".into(),
                reasoning_content: Some("shown".into()),
                tool_calls: vec![],
            });
        }
        let mut shifted = vec![SessionRecord::Error {
            timestamp_ms: 0,
            turn_id: None,
            message: "temporary UI notice".into(),
        }];
        shifted.extend(records.clone());
        let mut old = AppState::from_meta_and_records(&session, &shifted);
        let old_first = old
            .items
            .iter()
            .find(|r| matches!(r, TimelineItem::ToolCallCard { turn_id: 1, .. }))
            .unwrap()
            .id();
        let old_second = old
            .items
            .iter()
            .find(|r| matches!(r, TimelineItem::ToolCallCard { turn_id: 2, .. }))
            .unwrap()
            .id();
        old.set_process_disclosure(ProcessDisclosure::Turn(1), true);
        old.set_process_disclosure(ProcessDisclosure::Turn(2), false);
        old.set_process_disclosure(ProcessDisclosure::Activity(old_first), true);
        old.set_process_disclosure(ProcessDisclosure::Activity(old_second), false);
        let second_index = old.items.iter().position(|r| r.id() == old_second).unwrap();
        assert!(old.toggle_tool_at(second_index, "shared"));
        let mut fresh = AppState::from_meta_and_records(&session, &records);
        fresh.restore_disclosures(old.capture_disclosures());
        let first = fresh
            .items
            .iter()
            .find(|r| matches!(r, TimelineItem::ToolCallCard { turn_id: 1, .. }))
            .unwrap()
            .id();
        let second = fresh
            .items
            .iter()
            .find(|r| matches!(r, TimelineItem::ToolCallCard { turn_id: 2, .. }))
            .unwrap()
            .id();
        assert_ne!(first, old_first);
        assert_eq!(
            fresh
                .process_disclosures
                .get(&ProcessDisclosure::Activity(first)),
            Some(&true)
        );
        assert_eq!(
            fresh
                .process_disclosures
                .get(&ProcessDisclosure::Activity(second)),
            Some(&false)
        );
        assert_eq!(
            fresh
                .process_disclosures
                .get(&ProcessDisclosure::Detail(second)),
            Some(&true)
        );
        assert_eq!(
            fresh.process_disclosures.get(&ProcessDisclosure::Turn(1)),
            Some(&true)
        );
        assert_eq!(
            fresh.process_disclosures.get(&ProcessDisclosure::Turn(2)),
            Some(&false)
        );
        let mut rewound = AppState::from_meta_and_records(&session, &records[..4]);
        rewound.restore_disclosures(old.capture_disclosures());
        assert_eq!(
            rewound.process_disclosures.get(&ProcessDisclosure::Turn(1)),
            Some(&true)
        );
        assert!(
            !rewound
                .process_disclosures
                .contains_key(&ProcessDisclosure::Turn(2))
        );
        assert!(
            !rewound
                .process_disclosures
                .contains_key(&ProcessDisclosure::Detail(second))
        );
        assert!(!rewound.disclosure_belongs_to_block(1, ProcessDisclosure::Turn(2)));
    }

    #[test]
    fn activity_phase_boundary_is_immutable_for_streamed_rows_and_replay() {
        let mut state = AppState::new("workspace", "model");
        // Construct metrics through Default to avoid changing protected runtime counters.
        let request = |n| {
            let mut metrics = quench_core::metrics::TurnMetrics::default();
            metrics.context = Some(quench_core::metrics::RequestContext {
                request: n,
                ..Default::default()
            });
            AgentEvent::TurnMetrics {
                turn_id: 7,
                metrics,
            }
        };
        state.apply_event(request(1));
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 7,
            call_id: "a".into(),
            tool_name: "read_file".into(),
            arguments: serde_json::json!({"path":"a"}),
        });
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 7,
            call_id: "b".into(),
            tool_name: "read_file".into(),
            arguments: serde_json::json!({"path":"b"}),
        });
        state.apply_event(AgentEvent::ToolCallFinished {
            turn_id: 7,
            call_id: "a".into(),
            tool_name: "read_file".into(),
            output: "a".into(),
            is_error: false,
        });
        state.apply_event(AgentEvent::ToolCallFinished {
            turn_id: 7,
            call_id: "b".into(),
            tool_name: "read_file".into(),
            output: "b".into(),
            is_error: false,
        });
        let frozen = state.items.clone();
        state.apply_event(request(2));
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 7,
            call_id: "c".into(),
            tool_name: "read_file".into(),
            arguments: serde_json::json!({"path":"c"}),
        });
        assert!(frozen.activity_starts(0));
        assert!(!frozen.activity_starts(1));
        assert!(!frozen.activity_starts(2));
        assert!(state.items.activity_starts(2));
        state.apply_event(request(2)); // same request metrics updates cannot split its tool batch
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 7,
            call_id: "d".into(),
            tool_name: "read_file".into(),
            arguments: serde_json::json!({"path":"d"}),
        });
        assert!(!state.items.activity_starts(3));
        let session = SessionMeta::new(
            SessionId::new("phase").unwrap(),
            "phase",
            "C:/work",
            "fixture",
        );
        let mut records = vec![SessionRecord::UserMessage {
            timestamp_ms: 1,
            turn_id: 7,
            content: "do work".into(),
            images: vec![],
        }];
        for calls in [["a", "b"], ["c", "d"]] {
            records.push(SessionRecord::AssistantMessage {
                timestamp_ms: 2,
                turn_id: 7,
                content: String::new(),
                reasoning_content: None,
                tool_calls: calls
                    .iter()
                    .map(|call| quench_core::ToolCall::new(*call, "read_file", "{}"))
                    .collect(),
            });
            for call in calls {
                records.push(SessionRecord::ToolCallRequested {
                    timestamp_ms: 3,
                    turn_id: 7,
                    call_id: call.into(),
                    tool_name: "read_file".into(),
                    arguments: serde_json::json!({}),
                });
                records.push(SessionRecord::ToolCallFinished {
                    timestamp_ms: 4,
                    turn_id: 7,
                    call_id: call.into(),
                    tool_name: "read_file".into(),
                    output: "ok".into(),
                    is_error: false,
                });
            }
        }
        let replay = AppState::from_meta_and_records(&session, &records);
        assert!(replay.items.activity_starts(1));
        assert!(!replay.items.activity_starts(2));
        assert!(replay.items.activity_starts(3));
        assert!(!replay.items.activity_starts(4));
    }

    #[test]
    fn disclosure_turn_and_thinking_manual_choices_survive_failure_and_streaming() {
        let mut state = AppState::new("workspace", "model");
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
        state.apply_event(AgentEvent::ReasoningDelta {
            turn_id: 7,
            delta: "first".into(),
        });
        let id = state.items[0].id();
        state.set_process_disclosure(ProcessDisclosure::Thinking(id), true);
        state.set_process_disclosure(ProcessDisclosure::Turn(7), false);
        state.apply_event(AgentEvent::ReasoningDelta {
            turn_id: 7,
            delta: " second".into(),
        });
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 7,
            delta: "visible progress".into(),
        });
        state.apply_event(AgentEvent::Error {
            turn_id: Some(7),
            message: "interrupted".into(),
        });
        assert_eq!(
            state
                .process_disclosures
                .get(&ProcessDisclosure::Thinking(id)),
            Some(&true)
        );
        assert_eq!(
            state.process_disclosures.get(&ProcessDisclosure::Turn(7)),
            Some(&false)
        );
        assert!(
            matches!(state.items[0], TimelineItem::AssistantMessage { reasoning_expanded:true, ref reasoning, .. } if reasoning == "first second")
        );
        assert!(matches!(
            state.items.last(),
            Some(TimelineItem::TurnFailure { .. })
        ));
    }

    #[test]
    fn replay_keeps_reasoning_only_steps_and_denial_after_tool_result() {
        let records = [
            SessionRecord::UserMessage {
                timestamp_ms: 1_000,
                turn_id: 1,
                content: "start".into(),
                images: vec![],
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 1_050,
                turn_id: 1,
                content: String::new(),
                reasoning_content: Some("public thought".into()),
                tool_calls: vec![],
            },
            SessionRecord::ToolCallRequested {
                timestamp_ms: 1_100,
                turn_id: 1,
                call_id: "q".into(),
                tool_name: "run_command".into(),
                arguments: serde_json::json!({"command":"echo fixture"}),
            },
            SessionRecord::ApprovalResolved {
                timestamp_ms: 1_200,
                turn_id: 1,
                call_id: "q".into(),
                tool_name: "run_command".into(),
                decision: ApprovalDecision::Reject { reason: None },
            },
            SessionRecord::ToolCallFinished {
                timestamp_ms: 1_220,
                turn_id: 1,
                call_id: "q".into(),
                tool_name: "run_command".into(),
                output: "denied".into(),
                is_error: true,
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 1_500,
                turn_id: 1,
                content: "terminal answer".into(),
                reasoning_content: None,
                tool_calls: vec![],
            },
        ];
        let fixture = SessionMeta::new(
            SessionId::new("qa").unwrap(),
            "test",
            "workspace",
            "qa-model",
        );
        let mut state = AppState::from_meta_and_records(&fixture, &records);
        assert!(
            matches!(&state.items[1], TimelineItem::AssistantMessage { reasoning, text, .. }
            if reasoning == "public thought" && text.is_empty())
        );
        assert_eq!(
            state.items.blocks()[1],
            TimelineBlock::AssistantTurn {
                indices: 1..4,
                turn_id: 1
            }
        );
        assert_eq!(state.turn_presentation[&1].elapsed_ms, Some(500));
        assert_eq!(state.transcript_row(4), Some(2));
        assert_eq!(state.reveal_transcript_row(2), Some(1));
        assert!(matches!(
            &state.items[2],
            TimelineItem::ToolCallCard {
                status: ToolCardStatus::Rejected,
                expanded: true,
                duration_ms: Some(120),
                ..
            }
        ));
    }

    #[test]
    fn cached_turn_boundary_does_not_jump_when_reasoning_gets_answer_deltas() {
        let mut state = AppState::new("workspace", "model");
        state.submit_user_message("prompt").unwrap();
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
        assert!(visible_live_activity(&state).is_some());
        state.apply_event(AgentEvent::ReasoningDelta {
            turn_id: 1,
            delta: "a thought".into(),
        });
        assert!(visible_live_activity(&state).is_none());
        let prior = state.items.blocks().to_vec();
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 1,
            delta: "first words".into(),
        });
        assert_eq!(state.items.blocks(), prior);
    }

    #[test]
    fn single_line_preview_collapses_whitespace_before_truncating() {
        assert_eq!(single_line_preview("  a \n b\tc  ", 20), "a b c");
        assert_eq!(single_line_preview("abcdef", 6), "abcdef");
        assert_eq!(single_line_preview("abcdefg", 6), "abcdef…");
        assert_eq!(single_line_preview("中文测试文本", 2), "中文…");
    }

    #[test]
    fn is_markdown_path_recognizes_common_extensions() {
        assert!(is_markdown_path("README.md"));
        assert!(is_markdown_path("docs/SPEC.MD"));
        assert!(is_markdown_path("guide.markdown"));
        assert!(is_markdown_path("page.mdx"));
        assert!(!is_markdown_path("src/main.rs"));
        assert!(!is_markdown_path("README.txt"));
        assert!(!is_markdown_path("markdown"));
    }

    #[test]
    fn preview_markdown_rendered_defaults_true_and_toggles() {
        let mut wb = WorkbenchState::new("/tmp/ws", "m");
        assert!(wb.preview_markdown_rendered);
        wb.toggle_preview_markdown_rendered();
        assert!(!wb.preview_markdown_rendered);
        wb.toggle_preview_markdown_rendered();
        assert!(wb.preview_markdown_rendered);
    }

    #[test]
    fn background_session_text_delta_skips_active_window_repaint() {
        let mut wb = WorkbenchState::new("/tmp/ws", "m");
        let active = SessionMeta::new(
            SessionId::new("sess-active").expect("id"),
            "Active",
            "/tmp/ws",
            "m",
        );
        let bg = SessionMeta::new(
            SessionId::new("sess-bg").expect("id"),
            "Background",
            "/tmp/ws",
            "m",
        );
        wb.apply_bridge_event(BridgeEvent::SessionsLoaded {
            sessions: vec![active.clone(), bg.clone()],
        });
        wb.select_session(&active.id);

        // Starting a turn on a background session changes its sidebar status dot -> must repaint.
        let started = wb.apply_bridge_event(BridgeEvent::Agent {
            session_id: bg.id.clone(),
            event: AgentEvent::StateChanged {
                state: AgentState::Thinking,
            },
        });
        assert!(started.repaint);

        // Subsequent streaming deltas on the already-running background session must not repaint.
        let delta = wb.apply_bridge_event(BridgeEvent::Agent {
            session_id: bg.id.clone(),
            event: AgentEvent::TextDelta {
                turn_id: 1,
                delta: "token".into(),
            },
        });
        assert!(!delta.repaint);
        assert!(!delta.active_updated_last);
    }

    #[test]
    fn command_palette_includes_desktop_open_actions_and_english_fallback() {
        // Exercise the real Ctrl+K query path without relying on a hard-coded command count.
        for (locale, removed) in [
            (Locale::ZhCn, "计划产物"),
            (Locale::ZhTw, "計畫產物"),
            (Locale::En, "open plans"),
        ] {
            assert!(WorkbenchState::filter_commands_for_locale(locale, removed, true).is_empty());
            assert!(
                WorkbenchState::filter_commands_for_locale(locale, "toggle drawer", false)
                    .iter()
                    .any(|c| c.action == CommandAction::ToggleDrawer)
            );
        }
        let cmds = WorkbenchState::filter_commands_for_locale(Locale::ZhCn, "terminal", true);
        assert!(
            cmds.iter()
                .any(|c| c.action == CommandAction::OpenInTerminal)
        );
        let folder_cmds = WorkbenchState::filter_commands_for_locale(Locale::ZhCn, "folder", true);
        assert!(
            folder_cmds
                .iter()
                .any(|c| c.action == CommandAction::OpenFolder)
        );
        let editor_cmds = WorkbenchState::filter_commands_for_locale(Locale::ZhCn, "editor", true);
        assert!(
            editor_cmds
                .iter()
                .any(|c| c.action == CommandAction::OpenInEditor)
        );
    }

    #[test]
    fn non_git_review_auto_switches_to_snapshots_and_selects_newest_file() {
        let mut wb = WorkbenchState::new("/tmp/non-git", "m");
        let meta = SessionMeta::new(
            SessionId::new("sess-snap").expect("id"),
            "Snap Session",
            "/tmp/non-git",
            "m",
        );
        wb.apply_bridge_event(BridgeEvent::SessionsLoaded {
            sessions: vec![meta.clone()],
        });
        wb.select_session(&meta.id);
        assert!(!wb.review_show_snapshots);

        let snapshots = vec![
            quench_core::TurnSnapshot {
                turn_id: 1,
                created_at_ms: 100,
                files: vec![quench_core::FileTurnSnapshot {
                    path: "a.html".into(),
                    before: quench_core::FileSnapshotState::Missing,
                    after: quench_core::FileSnapshotState::Text {
                        content: "<svg/>".into(),
                        sha256: "abc".into(),
                    },
                    unified_diff: "--- a/a.html\n+++ b/a.html\n@@ -0,0 +1 @@\n+<svg/>\n".into(),
                    insertions: 1,
                    deletions: 0,
                    rolled_back: false,
                }],
            },
            quench_core::TurnSnapshot {
                turn_id: 2,
                created_at_ms: 200,
                files: vec![quench_core::FileTurnSnapshot {
                    path: "b.js".into(),
                    before: quench_core::FileSnapshotState::Text {
                        content: "old".into(),
                        sha256: "111".into(),
                    },
                    after: quench_core::FileSnapshotState::Text {
                        content: "new".into(),
                        sha256: "222".into(),
                    },
                    unified_diff: "--- a/b.js\n+++ b/b.js\n@@ -1 +1 @@\n-old\n+new\n".into(),
                    insertions: 1,
                    deletions: 1,
                    rolled_back: false,
                }],
            },
        ];

        // Non-Git status arrives before snapshots.
        wb.apply_bridge_event(BridgeEvent::WorkspaceGitStatusLoaded {
            workspace: PathBuf::from("/tmp/non-git"),
            summary: None,
        });
        wb.apply_bridge_event(BridgeEvent::TurnSnapshotsLoaded {
            session_id: meta.id.clone(),
            snapshots: snapshots.clone(),
        });
        assert!(wb.review_show_snapshots);
        assert_eq!(wb.selected_snapshot_file, Some((2, "b.js".into())));

        // Also works when snapshots arrive before non-Git status.
        wb.review_show_snapshots = false;
        wb.apply_bridge_event(BridgeEvent::WorkspaceGitStatusLoaded {
            workspace: PathBuf::from("/tmp/non-git"),
            summary: None,
        });
        assert!(wb.review_show_snapshots);
    }

    #[test]
    fn background_session_events_track_live_seen_and_settle_disclosures() {
        let mut wb = WorkbenchState::new("/tmp/ws", "test-model");
        wb.settings.auto_collapse_thinking = Some(true);
        let fg = SessionMeta::new(SessionId::new("fg").unwrap(), "fg", "/tmp/ws", "test-model");
        let bg = SessionMeta::new(SessionId::new("bg").unwrap(), "bg", "/tmp/ws", "test-model");
        wb.apply_bridge_event(BridgeEvent::SessionsLoaded {
            sessions: vec![fg.clone(), bg.clone()],
        });
        wb.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: fg.clone(),
            records: Vec::new(),
        });
        // Open bg in state map without making it active.
        wb.states
            .insert(bg.id.clone(), AppState::new("/tmp/ws", "test-model"));
        assert_eq!(wb.active_session_id.as_ref(), Some(&fg.id));

        wb.apply_bridge_event(BridgeEvent::Agent {
            session_id: bg.id.clone(),
            event: AgentEvent::ReasoningDelta {
                turn_id: 3,
                delta: "thinking silently".into(),
            },
        });
        wb.apply_bridge_event(BridgeEvent::Agent {
            session_id: bg.id.clone(),
            event: AgentEvent::ToolCallRequested {
                turn_id: 3,
                call_id: "c1".into(),
                tool_name: "read_file".into(),
                arguments: serde_json::json!({"path": "a.rs"}),
            },
        });
        wb.apply_bridge_event(BridgeEvent::Agent {
            session_id: bg.id.clone(),
            event: AgentEvent::ToolCallFinished {
                turn_id: 3,
                call_id: "c1".into(),
                tool_name: "read_file".into(),
                output: "fn main() {}".into(),
                is_error: false,
            },
        });
        let bg_live = wb.states.get(&bg.id).unwrap();
        assert!(
            bg_live
                .turn_presentation
                .get(&3)
                .is_some_and(|p| p.live_seen),
            "background turn must record live_seen even before switching"
        );

        // User briefly pins the reasoning block open, then switches away before turn finishes.
        let reasoning_id = bg_live.items[0].id();
        wb.states
            .get_mut(&bg.id)
            .unwrap()
            .set_process_disclosure(ProcessDisclosure::Thinking(reasoning_id), true);

        wb.apply_bridge_event(BridgeEvent::Agent {
            session_id: bg.id.clone(),
            event: AgentEvent::TurnCompleted {
                turn_id: 3,
                final_text: "done".into(),
            },
        });
        let bg_done = wb.states.get(&bg.id).unwrap();
        assert!(
            bg_done
                .turn_presentation
                .get(&3)
                .is_some_and(|p| !p.live_seen && p.outcome == Some(TurnOutcome::Completed)),
            "completed background turn must clear live_seen"
        );
        assert!(
            matches!(
                bg_done.items[0],
                TimelineItem::AssistantMessage {
                    reasoning_expanded: true,
                    ..
                }
            ),
            "explicit manual pin must survive background completion"
        );
        assert!(
            matches!(
                bg_done.items[1],
                TimelineItem::ToolCallCard {
                    expanded: false,
                    ..
                }
            ),
            "unpinned tool card must settle collapsed on background completion"
        );
    }

    #[test]
    fn transient_and_modal_overlays_are_mutually_exclusive() {
        let mut wb = WorkbenchState::new(PathBuf::from("/tmp/ws"), "m");
        let sid = SessionId::from("s1");

        // Dirty every transient overlay at once and verify has/close helpers.
        wb.mode_menu_open = true;
        wb.permission_menu_open = true;
        wb.model_menu_open = true;
        wb.context_inspector_open = true;
        wb.session_menu = Some(sid.clone());
        wb.sidebar_project_menu = Some("/tmp/ws".into());
        wb.project_feedback = Some((false, "msg".into()));
        wb.file_link_menu = Some(FileLinkContextMenu {
            rel_path: "README.md".into(),
            line: None,
            position: (10.0, 20.0),
        });
        assert!(wb.has_transient_overlay());
        wb.close_transient_overlays();
        assert!(!wb.has_transient_overlay());
        assert!(wb.project_feedback.is_none());

        // Opening Search clears transient overlays, Settings, and Shortcuts.
        wb.settings_open = true;
        wb.shortcuts_open = true;
        wb.session_menu = Some(sid.clone());
        wb.sidebar_project_menu = Some("/tmp/ws".into());
        wb.toggle_search();
        assert!(wb.search_open);
        assert!(!wb.settings_open);
        assert!(!wb.shortcuts_open);
        assert!(!wb.has_transient_overlay());

        // Opening Settings clears transient overlays, Search, and Shortcuts.
        wb.shortcuts_open = true;
        wb.session_menu = Some(sid.clone());
        wb.file_link_menu = Some(FileLinkContextMenu {
            rel_path: "a.rs".into(),
            line: Some(1),
            position: (0.0, 0.0),
        });
        wb.toggle_settings();
        assert!(wb.settings_open);
        assert!(!wb.search_open);
        assert!(!wb.shortcuts_open);
        assert!(!wb.has_transient_overlay());

        // Opening Shortcuts clears transient overlays, Settings, and Search.
        wb.search_open = true;
        wb.sidebar_project_menu = Some("/tmp/ws".into());
        wb.toggle_shortcuts();
        assert!(wb.shortcuts_open);
        assert!(!wb.settings_open);
        assert!(!wb.search_open);
        assert!(!wb.has_transient_overlay());
    }

    #[test]
    fn drawer_layout_in_settings_wins_over_stale_archive_and_preview_tabs_switch_per_session() {
        let mut wb = WorkbenchState::new(PathBuf::from("/tmp/ws"), "m");
        let a = SessionMeta::new(SessionId::from("sa"), "A", "/tmp/ws", "m");
        let b = SessionMeta::new(SessionId::from("sb"), "B", "/tmp/ws", "m");
        wb.sessions = vec![a.clone(), b.clone()];

        // Open A with Files preview tabs and a saved drawer layout (open=true, ratio=0.45).
        wb.select_session(&a.id);
        wb.open_preview("src/a.rs");
        wb.open_preview("src/lib.rs");
        wb.select_preview_tab("src/a.rs");
        wb.set_drawer_width_for_viewport(450., 1000.);
        wb.record_active_session_drawer_layout(1000.);

        // Simulate a stale browser_archive claiming A was closed at 0.30.
        let mut stale = wb.browser_snapshot();
        stale.drawer_open = Some(false);
        stale.drawer_width_ratio = Some(0.30);
        wb.browser_archive.set(&a.id, Some(stale));

        // Switch to B and open a different preview file.
        wb.select_session(&b.id);
        assert!(wb.preview_tabs.is_empty());
        wb.open_preview("src/b.rs");

        // Switch back to A: authoritative settings layout (open=true, 0.45) wins over stale archive,
        // and A's own preview tabs return intact.
        wb.select_session(&a.id);
        assert!(wb.drawer_open);
        assert_eq!(wb.drawer_width_ratio, Some(0.45));
        assert_eq!(wb.preview_tabs, vec!["src/a.rs", "src/lib.rs"]);
        assert_eq!(wb.preview_path.as_deref(), Some("src/a.rs"));

        // Switch back to B: B's preview tab is also intact.
        wb.select_session(&b.id);
        assert_eq!(wb.preview_tabs, vec!["src/b.rs"]);
        assert_eq!(wb.preview_path.as_deref(), Some("src/b.rs"));
    }

    #[test]
    fn settings_saved_never_reopens_a_closed_right_drawer() {
        let mut wb = WorkbenchState::new(PathBuf::from("/tmp/ws"), "m");
        let a = SessionMeta::new(SessionId::from("sa"), "A", "/tmp/ws", "m");
        wb.sessions = vec![a.clone()];
        wb.select_session(&a.id);

        // Record an open drawer snapshot in stale settings (simulating an older form payload).
        wb.open_drawer(WorkDrawerTab::Files);
        wb.record_active_session_drawer_layout(1280.);
        let stale_settings = wb.settings.clone();
        assert!(stale_settings.session_drawer_layouts["sa"].open);

        // User closes the drawer live.
        wb.close_drawer();
        wb.record_active_session_drawer_layout(1280.);
        assert!(!wb.drawer_open);

        // Unrelated SettingsSaved returns the stale payload where open=true.
        wb.apply_bridge_event(BridgeEvent::SettingsSaved {
            settings: stale_settings,
        });
        assert!(!wb.drawer_open, "SettingsSaved must not reopen right dock");
        assert!(!wb.settings.session_drawer_layouts["sa"].open);
    }

    #[test]
    fn completed_checklist_collapses_even_after_manual_expand_and_turn_completed_resets_idle() {
        use quench_core::{TodoItem, TodoStatus as T};
        let mut s = AppState::new("root", "model");
        s.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
        assert!(s.is_busy());
        s.apply_event(AgentEvent::TodosUpdated {
            turn_id: 1,
            revision: 1,
            items: vec![
                TodoItem {
                    content: "Step 1".into(),
                    status: T::InProgress,
                },
                TodoItem {
                    content: "Step 2".into(),
                    status: T::Pending,
                },
            ],
        });
        // User manually expands while running.
        s.toggle_checklist();
        assert!(s.todos_expanded);
        assert_eq!(s.todo_manual, Some(true));

        // All tasks complete: checklist must auto-collapse to minimum even though manually expanded.
        s.apply_event(AgentEvent::TodosUpdated {
            turn_id: 1,
            revision: 2,
            items: vec![
                TodoItem {
                    content: "Step 1".into(),
                    status: T::Completed,
                },
                TodoItem {
                    content: "Step 2".into(),
                    status: T::Completed,
                },
            ],
        });
        assert!(!s.todos_expanded);
        assert_eq!(s.todo_manual, None);
        assert!(s.todos_auto_folded());

        // TurnCompleted alone (even without a following StateChanged::Idle) must return to Idle
        // so the session can immediately accept the next task.
        s.apply_event(AgentEvent::TurnCompleted {
            turn_id: 1,
            final_text: "done".into(),
        });
        assert!(!s.is_busy());
        assert_eq!(s.agent_state, AgentState::Idle);
        assert!(s.submit_user_message("next task").is_some());
    }

    #[test]
    fn voice_input_ready_requires_enabled_and_configured_backend() {
        let mut wb = WorkbenchState::new("C:/work/Quench", "deepseek-chat");
        assert!(!wb.voice_input_ready());

        // Remote mode without any profile configured.
        wb.settings.voice.microphone_enabled = true;
        wb.settings.voice.use_local_whisper = false;
        assert!(!wb.voice_input_ready());

        // Remote mode with an active profile that has api_base.
        wb.settings.profiles.push(quench_core::ProviderProfile {
            id: "p1".into(),
            name: "OpenAI".into(),
            kind: quench_core::ProviderKind::OpenAi,
            api_base: "https://api.openai.com/v1".into(),
            model: "whisper-1".into(),
            api_key: "sk-test-placeholder".into(),
            available_models: Vec::new(),
        });
        wb.settings.active_profile_id = Some("p1".into());
        assert!(wb.voice_input_ready());

        // Local managed mode requires managed deployment present.
        wb.settings.voice.use_local_whisper = true;
        wb.settings.voice.use_managed_whisper = true;
        wb.voice_managed_present = false;
        assert!(!wb.voice_input_ready());
        wb.voice_managed_present = true;
        assert!(wb.voice_input_ready());

        // Local manual mode requires non-empty model path.
        wb.settings.voice.use_managed_whisper = false;
        wb.settings.voice.local_model_path.clear();
        assert!(!wb.voice_input_ready());
        wb.settings.voice.local_model_path = "C:/models/ggml-tiny.bin".into();
        assert!(wb.voice_input_ready());

        // Disabled microphone always hides the button.
        wb.settings.voice.microphone_enabled = false;
        assert!(!wb.voice_input_ready());
    }

    #[test]
    fn turn_presentation_keeps_per_turn_stats_across_live_and_replay() {
        let mut live = AppState::new(".", "fixture-model");
        live.apply_event(AgentEvent::UsageUpdated {
            turn_id: 1,
            prompt_tokens: 4_000,
            completion_tokens: 200,
        });
        live.apply_event(AgentEvent::UsageUpdated {
            turn_id: 2,
            prompt_tokens: 20_000,
            completion_tokens: 800,
        });
        let p1 = live.turn_presentation[&1];
        let p2 = live.turn_presentation[&2];
        assert_eq!(p1.last_usage, Some((4_000, 200)));
        assert_eq!(p1.context_tokens, Some(4_000));
        assert_eq!(p2.last_usage, Some((20_000, 800)));
        assert_eq!(p2.context_tokens, Some(20_000));

        let meta = SessionMeta::new(SessionId::generate(), "s", ".", "fixture-model");
        let records = vec![
            SessionRecord::UserMessage {
                timestamp_ms: 1_000,
                turn_id: 1,
                content: "hi".into(),
                images: vec![],
            },
            SessionRecord::UsageUpdated {
                timestamp_ms: 2_500,
                turn_id: 1,
                prompt_tokens: 4_000,
                completion_tokens: 200,
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 3_000,
                turn_id: 1,
                content: "one".into(),
                reasoning_content: None,
                tool_calls: vec![],
            },
            SessionRecord::UserMessage {
                timestamp_ms: 10_000,
                turn_id: 2,
                content: "more".into(),
                images: vec![],
            },
            SessionRecord::UsageUpdated {
                timestamp_ms: 15_000,
                turn_id: 2,
                prompt_tokens: 20_000,
                completion_tokens: 800,
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 16_000,
                turn_id: 2,
                content: "two".into(),
                reasoning_content: None,
                tool_calls: vec![],
            },
        ];
        let replayed = AppState::from_meta_and_records(&meta, &records);
        let r1 = replayed.turn_presentation[&1];
        let r2 = replayed.turn_presentation[&2];
        assert_eq!(r1.elapsed_ms, Some(2_000));
        assert_eq!(r1.completed_at_ms, Some(3_000));
        assert_eq!(r1.last_usage, Some((4_000, 200)));
        assert_eq!(r1.context_tokens, Some(4_000));
        assert_eq!(r2.elapsed_ms, Some(6_000));
        assert_eq!(r2.completed_at_ms, Some(16_000));
        assert_eq!(r2.last_usage, Some((20_000, 800)));
        assert_eq!(r2.context_tokens, Some(20_000));

        // Same-millisecond turns with multiple records still keep elapsed_ms = 0 and completed_at_ms.
        let instant_records = vec![
            SessionRecord::UserMessage {
                timestamp_ms: 5_000,
                turn_id: 3,
                content: "fast".into(),
                images: vec![],
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 5_000,
                turn_id: 3,
                content: "done".into(),
                reasoning_content: None,
                tool_calls: vec![],
            },
        ];
        let instant = AppState::from_meta_and_records(&meta, &instant_records);
        let r3 = instant.turn_presentation[&3];
        assert_eq!(r3.elapsed_ms, Some(0));
        assert_eq!(r3.completed_at_ms, Some(5_000));
    }

    #[test]
    fn whitespace_only_drafts_do_not_block_updates() {
        let mut w = WorkbenchState::new(".", "mock");
        let id = SessionId::new("s-whitespace-draft").unwrap();
        w.draft_texts.insert(id.clone(), "   \n\t ".into());
        assert!(!w.update_has_unsent_work());
        w.draft_texts.insert(id, "hello".into());
        assert!(w.update_has_unsent_work());
    }

    #[test]
    fn session_execution_saved_with_same_revision_clears_pending_save() {
        let mut w = WorkbenchState::new(".", "mock");
        let mut meta = SessionMeta::new(
            SessionId::new("s-exec-rev").unwrap(),
            "Rev check",
            PathBuf::from("."),
            "mock",
        );
        meta.execution_revision = 3;
        w.upsert_meta(meta.clone());
        w.pending_execution_saves.insert(meta.id.clone(), 3);
        assert!(w.update_has_pending_saves());

        // An unrelated `SessionUpdated` at the same revision must NOT clear an in-flight save.
        w.apply_bridge_event(BridgeEvent::SessionUpdated { meta: meta.clone() });
        assert!(w.update_has_pending_saves());

        // An authoritative `SessionExecutionSaved` at the same revision clears it cleanly.
        w.apply_bridge_event(BridgeEvent::SessionExecutionSaved { meta });
        assert!(!w.update_has_pending_saves());
    }
}

/// Returns `true` when `path` ends with a Markdown file extension (`.md`, `.markdown`, `.mdx`).
pub fn is_markdown_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".markdown") || lower.ends_with(".mdx")
}
