//! Pure-data state machine for the Quench interactive TUI.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use quench_core::{
    AgentConfig, AgentEvent, AgentMode, AgentState, ApprovalKind, ApprovalRequest, PermissionMode,
    ProviderProfile, SessionId, SessionMeta, SessionRecord, SettingsStore, TodoItem, TodoStatus,
    WorkSnapshot, models,
};

/// Maximum buffered live output characters kept per tool card.
const MAX_TOOL_OUTPUT_CHARS: usize = 8_000;
/// Maximum input history entries remembered across turns.
const MAX_HISTORY: usize = 200;

/// Built-in slash commands exposed in the `/` completion popover.
#[derive(Debug, Clone, Copy)]
pub struct SlashCommand {
    pub name: &'static str,
    pub args: &'static str,
}

pub const SLASH_COMMANDS: &[SlashCommand] = &[
    SlashCommand {
        name: "/help",
        args: "",
    },
    SlashCommand {
        name: "/model",
        args: "[name]",
    },
    SlashCommand {
        name: "/resume",
        args: "[id]",
    },
    SlashCommand {
        name: "/new",
        args: "",
    },
    SlashCommand {
        name: "/compact",
        args: "",
    },
    SlashCommand {
        name: "/mode",
        args: "[agent|plan|goal]",
    },
    SlashCommand {
        name: "/permission",
        args: "[ask|accept-edits|auto]",
    },
    SlashCommand {
        name: "/thinking",
        args: "[off|low|medium|high|max]",
    },
    SlashCommand {
        name: "/todos",
        args: "",
    },
    SlashCommand {
        name: "/agents",
        args: "",
    },
    SlashCommand {
        name: "/skills",
        args: "",
    },
    SlashCommand {
        name: "/cost",
        args: "",
    },
    SlashCommand {
        name: "/context",
        args: "",
    },
    SlashCommand {
        name: "/copy",
        args: "",
    },
    SlashCommand {
        name: "/attach",
        args: "<path>",
    },
    SlashCommand {
        name: "/detach",
        args: "",
    },
    SlashCommand {
        name: "/theme",
        args: "[name|next]",
    },
    SlashCommand {
        name: "/settings",
        args: "[reload]",
    },
    SlashCommand {
        name: "/update",
        args: "[check|download|apply]",
    },
    SlashCommand {
        name: "/clear",
        args: "",
    },
    SlashCommand {
        name: "/quit",
        args: "",
    },
];

/// Status of one tool call card in the transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCardStatus {
    Running,
    AwaitingApproval,
    Succeeded,
    Failed,
}

/// One entry in the scrollable conversation transcript.
#[derive(Debug, Clone)]
pub enum TranscriptEntry {
    User {
        text: String,
    },
    Assistant {
        text: String,
        streaming: bool,
    },
    Reasoning {
        text: String,
        streaming: bool,
    },
    ToolCall {
        name: String,
        args_summary: String,
        output: String,
        status: ToolCardStatus,
        started_at: Instant,
        elapsed_ms: Option<u64>,
    },
    DiffNotice {
        tool_name: String,
        path: String,
        additions: usize,
        deletions: usize,
        approved: bool,
        reason: Option<String>,
    },
    System {
        text: String,
    },
    Error {
        text: String,
    },
}

/// Action entry inside the floating right-click context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextAction {
    OpenUrl(String),
    CopyUrl(String),
    Copy,
    CopyMarkdown,
    Cut,
    Paste,
    SelectAll,
    CopyLastReply,
    CopyLastReplyMarkdown,
}

/// Hit-test region for a rendered URL visible in the transcript viewport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlHit {
    pub row: u16,
    pub x_start: u16,
    pub x_end: u16,
    pub url: String,
}

/// Floating right-click context menu anchored at terminal coordinates.
#[derive(Debug, Clone)]
pub struct ContextMenuState {
    pub col: u16,
    pub row: u16,
    pub selected: usize,
    pub items: Vec<(ContextAction, bool)>,
}

/// Multi-line composer state with cursor, selection & history navigation.
#[derive(Debug, Default)]
pub struct ComposerState {
    pub text: String,
    /// UTF-8 byte offset within `text`.
    pub cursor: usize,
    /// Selection anchor byte offset when a range is highlighted (`Ctrl+A`, `Shift+Arrow`, mouse drag).
    pub selection_anchor: Option<usize>,
    pub history: Vec<String>,
    pub history_index: Option<usize>,
    pub draft_before_history: String,
}

impl ComposerState {
    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.selection_anchor = None;
        self.history_index = None;
    }

    pub fn set_text(&mut self, value: String) {
        self.cursor = value.len();
        self.selection_anchor = None;
        self.text = value;
    }

    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let anchor = self.selection_anchor?;
        let a = anchor.min(self.text.len());
        let b = self.cursor.min(self.text.len());
        if a == b {
            None
        } else {
            Some((a.min(b), a.max(b)))
        }
    }

    pub fn selected_text(&self) -> Option<&str> {
        let (start, end) = self.selection_range()?;
        self.text.get(start..end)
    }

    pub fn clear_selection(&mut self) {
        self.selection_anchor = None;
    }

    pub fn select_all(&mut self) {
        if self.text.is_empty() {
            self.selection_anchor = None;
            self.cursor = 0;
        } else {
            self.selection_anchor = Some(0);
            self.cursor = self.text.len();
        }
    }

    pub fn delete_selection(&mut self) -> bool {
        let Some((start, end)) = self.selection_range() else {
            self.selection_anchor = None;
            return false;
        };
        self.text.drain(start..end);
        self.cursor = start;
        self.selection_anchor = None;
        self.history_index = None;
        true
    }

    pub fn insert_char(&mut self, ch: char) {
        self.delete_selection();
        self.text.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
        self.history_index = None;
    }

    pub fn insert_str(&mut self, s: &str) {
        self.delete_selection();
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        self.text.insert_str(self.cursor, &normalized);
        self.cursor += normalized.len();
        self.history_index = None;
    }

    pub fn backspace(&mut self) {
        if self.delete_selection() {
            return;
        }
        if self.cursor == 0 {
            return;
        }
        let prev = prev_char_boundary(&self.text, self.cursor);
        self.text.drain(prev..self.cursor);
        self.cursor = prev;
        self.history_index = None;
    }

    pub fn delete(&mut self) {
        if self.delete_selection() {
            return;
        }
        if self.cursor >= self.text.len() {
            return;
        }
        let next = next_char_boundary(&self.text, self.cursor);
        self.text.drain(self.cursor..next);
        self.history_index = None;
    }

    pub fn delete_word_back(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let mut pos = self.cursor;
        while pos > 0 {
            let prev = prev_char_boundary(&self.text, pos);
            let ch = self.text[prev..pos].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            pos = prev;
        }
        while pos > 0 {
            let prev = prev_char_boundary(&self.text, pos);
            let ch = self.text[prev..pos].chars().next().unwrap_or(' ');
            if ch.is_whitespace() {
                break;
            }
            pos = prev;
        }
        self.text.drain(pos..self.cursor);
        self.cursor = pos;
        self.history_index = None;
    }

    pub fn kill_to_start(&mut self) {
        let line_start = self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1);
        if line_start < self.cursor {
            self.text.drain(line_start..self.cursor);
            self.cursor = line_start;
        } else if self.cursor > 0 {
            self.backspace();
        }
    }

    pub fn kill_to_end(&mut self) {
        let line_end = self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |i| self.cursor + i);
        if line_end > self.cursor {
            self.text.drain(self.cursor..line_end);
        } else if self.cursor < self.text.len() {
            self.delete();
        }
    }

    pub fn move_left(&mut self) {
        if self.cursor > 0 {
            self.cursor = prev_char_boundary(&self.text, self.cursor);
        }
    }

    pub fn move_right(&mut self) {
        if self.cursor < self.text.len() {
            self.cursor = next_char_boundary(&self.text, self.cursor);
        }
    }

    pub fn move_word_left(&mut self) {
        let mut pos = self.cursor;
        while pos > 0 {
            let prev = prev_char_boundary(&self.text, pos);
            let ch = self.text[prev..pos].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            pos = prev;
        }
        while pos > 0 {
            let prev = prev_char_boundary(&self.text, pos);
            let ch = self.text[prev..pos].chars().next().unwrap_or(' ');
            if ch.is_whitespace() {
                break;
            }
            pos = prev;
        }
        self.cursor = pos;
    }

    pub fn move_word_right(&mut self) {
        let mut pos = self.cursor;
        while pos < self.text.len() {
            let next = next_char_boundary(&self.text, pos);
            let ch = self.text[pos..next].chars().next().unwrap_or(' ');
            if ch.is_whitespace() {
                break;
            }
            pos = next;
        }
        while pos < self.text.len() {
            let next = next_char_boundary(&self.text, pos);
            let ch = self.text[pos..next].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            pos = next;
        }
        self.cursor = pos;
    }

    pub fn move_home(&mut self) {
        self.cursor = self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1);
    }

    pub fn move_end(&mut self) {
        self.cursor = self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |i| self.cursor + i);
    }

    /// Returns `(line_index, col_chars)` for cursor rendering.
    #[cfg(test)]
    pub fn cursor_line_col(&self) -> (usize, usize) {
        let before = &self.text[..self.cursor];
        let line = before.bytes().filter(|&b| b == b'\n').count();
        let col_start = before.rfind('\n').map_or(0, |i| i + 1);
        let col = super::markdown::display_width(&before[col_start..]);
        (line, col)
    }

    /// Moves cursor up one logical line; returns `false` if already on the first line.
    pub fn move_up_line(&mut self) -> bool {
        let before = &self.text[..self.cursor];
        let Some(prev_nl) = before.rfind('\n') else {
            return false;
        };
        let col_chars = before[prev_nl + 1..].chars().count();
        let prev_line_start = before[..prev_nl].rfind('\n').map_or(0, |i| i + 1);
        let target = before[prev_line_start..prev_nl]
            .char_indices()
            .nth(col_chars)
            .map_or(prev_nl, |(off, _)| prev_line_start + off);
        self.cursor = target;
        true
    }

    /// Moves cursor down one logical line; returns `false` if already on the last line.
    pub fn move_down_line(&mut self) -> bool {
        let before = &self.text[..self.cursor];
        let cur_line_start = before.rfind('\n').map_or(0, |i| i + 1);
        let col_chars = before[cur_line_start..].chars().count();
        let Some(rel_nl) = self.text[self.cursor..].find('\n') else {
            return false;
        };
        let next_start = self.cursor + rel_nl + 1;
        let next_end = self.text[next_start..]
            .find('\n')
            .map_or(self.text.len(), |i| next_start + i);
        let target = self.text[next_start..next_end]
            .char_indices()
            .nth(col_chars)
            .map_or(next_end, |(off, _)| next_start + off);
        self.cursor = target;
        true
    }

    pub fn push_history(&mut self, value: &str) {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.history.last().is_some_and(|last| last == trimmed) {
            return;
        }
        self.history.push(trimmed.to_string());
        if self.history.len() > MAX_HISTORY {
            self.history.remove(0);
        }
    }

    pub fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next = match self.history_index {
            None => {
                self.draft_before_history = self.text.clone();
                self.history.len() - 1
            }
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_index = Some(next);
        self.set_text(self.history[next].clone());
    }

    pub fn history_next(&mut self) {
        let Some(current) = self.history_index else {
            return;
        };
        if current + 1 >= self.history.len() {
            self.history_index = None;
            let draft = std::mem::take(&mut self.draft_before_history);
            self.set_text(draft);
        } else {
            let next = current + 1;
            self.history_index = Some(next);
            self.set_text(self.history[next].clone());
        }
    }
}

fn prev_char_boundary(s: &str, pos: usize) -> usize {
    let mut p = pos.saturating_sub(1);
    while p > 0 && !s.is_char_boundary(p) {
        p -= 1;
    }
    p
}

fn next_char_boundary(s: &str, pos: usize) -> usize {
    let mut p = (pos + 1).min(s.len());
    while p < s.len() && !s.is_char_boundary(p) {
        p += 1;
    }
    p
}

/// Active completion popover anchored above the composer.
#[derive(Debug, Clone)]
pub enum CompletionPopup {
    Slash {
        matches: Vec<usize>,
        selected: usize,
    },
    Mention {
        /// Byte offset of the `@` trigger in composer text.
        trigger_start: usize,
        matches: Vec<String>,
        selected: usize,
    },
}

/// One selectable model entry across saved profiles or current config.
#[derive(Debug, Clone)]
pub struct ModelChoice {
    pub profile_id: Option<String>,
    pub profile_name: String,
    pub model: String,
    pub is_current: bool,
    pub context_window: u32,
}

/// Selectable action buttons inside the interactive `/update` modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateAction {
    Check,
    Download,
    CancelDownload,
    Apply,
    Close,
}

/// Current lifecycle phase of the TUI updater.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdatePhase {
    Idle,
    Checking,
    Downloading,
    Failed,
}

/// Interactive overlay modal.
#[derive(Debug, Clone)]
pub enum ModalState {
    Help,
    ModelPicker {
        items: Vec<ModelChoice>,
        filter: String,
        selected: usize,
    },
    ThemePicker {
        selected: usize,
        previous: super::theme::TuiThemeId,
    },
    SessionPicker {
        items: Vec<SessionMeta>,
        filter: String,
        selected: usize,
    },
    Info {
        title: String,
        lines: Vec<String>,
    },
    Update,
}

/// Active approval modal state for a pending tool/diff request.
#[derive(Debug, Clone)]
pub struct ApprovalModal {
    pub request: ApprovalRequest,
    /// 0=Approve, 1=Approve for session, 2=Reject, 3=Reject with reason.
    pub selected: usize,
    pub typing_reason: bool,
    pub reason: String,
    pub diff_scroll: usize,
}

/// Which optional side/drawer panel is visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidePanel {
    None,
    Todos,
    Agents,
}

/// Top-level TUI application state.
pub struct TuiState {
    pub glyphs: super::glyphs::Glyphs,
    pub locale: super::i18n::TuiLocale,
    pub theme_id: super::theme::TuiThemeId,
    pub workspace: PathBuf,
    pub config: AgentConfig,
    pub profiles: Vec<ProviderProfile>,
    pub session_id: SessionId,
    pub session_title: String,
    pub agent_state: AgentState,
    pub transcript: Vec<TranscriptEntry>,
    pub composer: ComposerState,
    pub pending_images: Vec<super::attachments::AttachedImage>,
    pub pending_files: Vec<String>,
    pub popup: Option<CompletionPopup>,
    pub modal: Option<ModalState>,
    pub approval: Option<ApprovalModal>,
    pub side_panel: SidePanel,
    pub expand_reasoning: bool,
    pub show_thinking: bool,
    pub dialogue_display: quench_core::settings::DialogueDisplay,
    pub enter_to_send: bool,
    pub transcript_command_first: bool,
    pub expand_tool_output: bool,
    pub show_context_usage: bool,
    pub context_usage_remaining: bool,
    pub todos: Vec<TodoItem>,
    pub work_runs: HashMap<SessionId, WorkSnapshot>,
    pub scroll_from_bottom: usize,
    pub last_rendered_lines: usize,
    pub last_viewport_height: usize,
    pub last_popup_page: usize,
    pub popup_scroll: usize,
    pub picker_scroll: usize,
    pub modal_scroll: usize,
    pub last_modal_max_scroll: usize,
    pub last_modal_page: usize,
    pub last_approval_max_scroll: usize,
    pub last_approval_page: usize,
    pub total_prompt_tokens: u64,
    pub total_completion_tokens: u64,
    pub last_context_prompt_tokens: u64,
    pub request_context: Option<quench_core::metrics::RequestContext>,
    pub request_context_key: Option<(quench_core::TurnId, u64)>,
    pub estimated_context_chars: usize,
    pub session_metrics: quench_core::metrics::SessionMetrics,
    pub context_compacted_since_request: bool,
    pub turn_started_at: Option<Instant>,
    pub retry_notice: Option<String>,
    pub last_ctrl_c: Option<Instant>,
    pub spinner_tick: usize,
    pub tool_index_by_call: HashMap<String, usize>,
    pub should_quit: bool,
    pub status_flash: Option<(String, Instant)>,
    pub last_snapshot_summary: Option<String>,
    pub available_update_tag: Option<String>,
    pub latest_release: Option<quench_core::ReleaseInfo>,
    pub staged_update: Option<quench_core::DownloadedUpdate>,
    pub update_busy: bool,
    pub update_phase: UpdatePhase,
    pub update_progress: Option<(u64, u64)>,
    pub update_partial_bytes: u64,
    pub update_error: Option<String>,
    pub update_notice: Option<String>,
    pub update_selected_action: usize,
    pub update_cancel: Option<tokio_util::sync::CancellationToken>,
    pub context_menu: Option<ContextMenuState>,
    pub last_composer_area: Option<ratatui::layout::Rect>,
    pub last_composer_start_line: usize,
    pub last_context_menu_area: Option<ratatui::layout::Rect>,
    pub dragging_composer_selection: bool,
    pub visible_url_hits: Vec<UrlHit>,
}

impl TuiState {
    pub fn new(
        workspace: PathBuf,
        config: AgentConfig,
        profiles: Vec<ProviderProfile>,
        session_id: SessionId,
        session_title: String,
    ) -> Self {
        Self {
            glyphs: super::glyphs::Glyphs::detect(),
            locale: super::i18n::TuiLocale::detect(None),
            theme_id: super::theme::TuiThemeId::default(),
            workspace,
            config,
            profiles,
            session_id,
            session_title,
            agent_state: AgentState::Idle,
            transcript: Vec::new(),
            composer: ComposerState::default(),
            pending_images: Vec::new(),
            pending_files: Vec::new(),
            popup: None,
            modal: None,
            approval: None,
            side_panel: SidePanel::None,
            expand_reasoning: false,
            show_thinking: true,
            dialogue_display: quench_core::settings::DialogueDisplay::default(),
            enter_to_send: true,
            transcript_command_first: false,
            expand_tool_output: false,
            show_context_usage: true,
            context_usage_remaining: false,
            todos: Vec::new(),
            work_runs: HashMap::new(),
            scroll_from_bottom: 0,
            last_rendered_lines: 0,
            last_viewport_height: 20,
            last_popup_page: 8,
            popup_scroll: 0,
            picker_scroll: 0,
            modal_scroll: 0,
            last_modal_max_scroll: 0,
            last_modal_page: 12,
            last_approval_max_scroll: 0,
            last_approval_page: 6,
            total_prompt_tokens: 0,
            total_completion_tokens: 0,
            last_context_prompt_tokens: 0,
            request_context: None,
            request_context_key: None,
            estimated_context_chars: 0,
            session_metrics: quench_core::metrics::SessionMetrics::default(),
            context_compacted_since_request: false,
            turn_started_at: None,
            retry_notice: None,
            last_ctrl_c: None,
            spinner_tick: 0,
            tool_index_by_call: HashMap::new(),
            should_quit: false,
            status_flash: None,
            last_snapshot_summary: None,
            available_update_tag: None,
            latest_release: None,
            staged_update: None,
            update_busy: false,
            update_phase: UpdatePhase::Idle,
            update_progress: None,
            update_partial_bytes: 0,
            update_error: None,
            update_notice: None,
            update_selected_action: 0,
            update_cancel: None,
            context_menu: None,
            last_composer_area: None,
            last_composer_start_line: 0,
            last_context_menu_area: None,
            dragging_composer_selection: false,
            visible_url_hits: Vec::new(),
        }
    }

    /// Returns `true` if any image or file attachment is queued in the composer.
    pub fn has_attachments(&self) -> bool {
        !self.pending_images.is_empty() || !self.pending_files.is_empty()
    }

    /// Clears all pending composer image and file attachments.
    pub fn clear_attachments(&mut self) {
        self.pending_images.clear();
        self.pending_files.clear();
    }

    /// Removes the most recently added file or image attachment, returning `true` if one was removed.
    pub fn pop_last_attachment(&mut self) -> bool {
        if self.pending_files.pop().is_some() {
            true
        } else {
            self.pending_images.pop().is_some()
        }
    }

    /// Returns the validated URL visible under terminal cell `(col, row)`, if any.
    pub fn url_at(&self, col: u16, row: u16) -> Option<&str> {
        self.visible_url_hits
            .iter()
            .find(|hit| hit.row == row && col >= hit.x_start && col < hit.x_end)
            .map(|hit| hit.url.as_str())
    }

    /// Returns the latest non-empty assistant reply text in the transcript, if any.
    pub fn last_assistant_text(&self) -> Option<&str> {
        self.transcript.iter().rev().find_map(|entry| match entry {
            TranscriptEntry::Assistant { text, .. } if !text.trim().is_empty() => {
                Some(text.as_str())
            }
            _ => None,
        })
    }

    /// Returns the currently active button row for `ModalState::Update`.
    pub fn update_actions(&self) -> Vec<UpdateAction> {
        match self.update_phase {
            UpdatePhase::Checking => vec![UpdateAction::Close],
            UpdatePhase::Downloading => vec![UpdateAction::CancelDownload, UpdateAction::Close],
            UpdatePhase::Idle | UpdatePhase::Failed => {
                if self.staged_update.is_some() {
                    vec![
                        UpdateAction::Apply,
                        UpdateAction::Check,
                        UpdateAction::Close,
                    ]
                } else if self.latest_release.as_ref().is_some_and(|r| r.has_update) {
                    vec![
                        UpdateAction::Download,
                        UpdateAction::Check,
                        UpdateAction::Close,
                    ]
                } else {
                    vec![UpdateAction::Check, UpdateAction::Close]
                }
            }
        }
    }

    pub fn flash(&mut self, msg: impl Into<String>) {
        self.status_flash = Some((msg.into(), Instant::now()));
    }

    pub fn active_flash(&self) -> Option<&str> {
        let (msg, at) = self.status_flash.as_ref()?;
        (at.elapsed() < Duration::from_secs(4)).then_some(msg.as_str())
    }

    pub fn spinner_glyph(&self) -> &'static str {
        self.glyphs.spinner_frame(self.spinner_tick)
    }

    pub fn is_busy(&self) -> bool {
        !matches!(self.agent_state, AgentState::Idle)
    }

    /// Applies desktop UI display, behavior, and interaction preferences from [`AppSettings`].
    pub fn apply_app_settings(&mut self, settings: &quench_core::AppSettings) {
        self.show_thinking = settings.show_thinking.unwrap_or(true);
        self.expand_reasoning = !settings.auto_collapse_thinking.unwrap_or(true);
        self.dialogue_display = settings.dialogue_display;
        self.show_context_usage = settings.show_context_usage.unwrap_or(true);
        self.context_usage_remaining = settings.context_usage_remaining.unwrap_or(false);
        self.enter_to_send = settings.enter_to_send.unwrap_or(true);
        self.transcript_command_first = settings.transcript_command_first;
        self.locale = super::i18n::TuiLocale::detect(settings.language.as_deref());
        self.theme_id = super::theme::TuiThemeId::from_app_settings(
            settings.tui_theme.as_deref(),
            settings.ui_style.as_deref(),
            settings.theme.as_deref(),
        );
        super::theme::set_active(self.theme_id);
    }

    /// Resets all per-session counters and derived metrics (used on `/new` and session switch).
    pub fn reset_session_counters(&mut self) {
        self.total_prompt_tokens = 0;
        self.total_completion_tokens = 0;
        self.last_context_prompt_tokens = 0;
        self.request_context = None;
        self.request_context_key = None;
        self.estimated_context_chars = 0;
        self.session_metrics = quench_core::metrics::SessionMetrics::default();
        self.context_compacted_since_request = false;
        self.last_snapshot_summary = None;
        self.retry_notice = None;
        self.turn_started_at = None;
        self.approval = None;
    }

    /// Mirrors Desktop UI's `observe_request_context`: resets stale `reported_prompt`
    /// whenever a new `(turn_id, request)` arrives so failed/unbilled requests immediately
    /// reflect their actual outbound estimate instead of clinging to the previous turn's count.
    fn observe_request_context(
        &mut self,
        turn_id: quench_core::TurnId,
        incoming: Option<quench_core::metrics::RequestContext>,
    ) {
        let Some(ctx) = incoming else {
            return;
        };
        let key = (turn_id, ctx.request);
        if self.request_context_key.is_some_and(|old| old > key) {
            return;
        }
        if self.request_context_key != Some(key) {
            self.request_context_key = Some(key);
            self.last_context_prompt_tokens = ctx.reported_prompt.map_or(0, u64::from);
            self.estimated_context_chars = 0;
            self.context_compacted_since_request = false;
        } else if self.context_compacted_since_request {
            return;
        } else if let Some(p) = ctx.reported_prompt {
            self.last_context_prompt_tokens = u64::from(p);
        }
        self.request_context = Some(ctx);
    }

    /// Estimated prompt tokens currently occupying the active model's context window.
    /// Mirrors Desktop UI: authoritative `prompt_tokens` (or latest request estimate)
    /// plus streaming incremental text estimated at ~4 characters per token, guarding
    /// against absurd `<25%` upstream proxy plunges (`>= 16k` local estimate).
    pub fn context_tokens_used(&self) -> u64 {
        let base = if self.last_context_prompt_tokens > 0 {
            if let Some(ctx) = self.request_context {
                let est = ctx.estimated_tokens();
                if est >= 16_000 && self.last_context_prompt_tokens < est / 4 {
                    est
                } else {
                    self.last_context_prompt_tokens
                }
            } else {
                self.last_context_prompt_tokens
            }
        } else {
            self.request_context
                .map_or(0, quench_core::metrics::RequestContext::display_tokens)
        };
        base.saturating_add((self.estimated_context_chars / 4) as u64)
    }

    pub fn context_ratio(&self) -> f64 {
        let window = self.config.effective_context_window_tokens();
        if window == 0 {
            return 0.0;
        }
        (self.context_tokens_used() as f64 / f64::from(window)).clamp(0.0, 1.0)
    }

    pub fn estimated_cost(&self) -> Option<String> {
        let stats = self.session_metrics.stats();
        let (p, c) = stats
            .prompt_tokens
            .zip(stats.completion_tokens)
            .filter(|&(p, c)| p > 0 || c > 0)
            .unwrap_or((self.total_prompt_tokens, self.total_completion_tokens));
        let usd = models::estimate_cost_usd(&self.config.model, p, c)?;
        Some(models::format_cost_usd(usd))
    }

    pub fn todo_counts(&self) -> (usize, usize) {
        let done = self
            .todos
            .iter()
            .filter(|i| i.status == TodoStatus::Completed)
            .count();
        (done, self.todos.len())
    }

    pub fn scroll_up(&mut self, lines: usize) {
        let max_scroll = self
            .last_rendered_lines
            .saturating_sub(self.last_viewport_height);
        self.scroll_from_bottom = (self.scroll_from_bottom + lines).min(max_scroll);
    }

    pub fn scroll_down(&mut self, lines: usize) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(lines);
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_from_bottom = 0;
    }

    pub fn scroll_to_top(&mut self) {
        self.scroll_from_bottom = self
            .last_rendered_lines
            .saturating_sub(self.last_viewport_height);
    }

    /// Replays persisted [`SessionRecord`]s into visible transcript entries.
    pub fn load_from_records(&mut self, records: &[SessionRecord]) {
        self.transcript.clear();
        self.tool_index_by_call.clear();
        self.todos.clear();
        self.work_runs.clear();
        self.reset_session_counters();
        for record in records {
            self.session_metrics.observe_record(record);
            match record {
                SessionRecord::UserMessage {
                    content, images, ..
                } => {
                    let text = if images.is_empty() {
                        content.clone()
                    } else if content.trim().is_empty() {
                        self.locale.attached_images_badge(images.len())
                    } else {
                        format!(
                            "{}\n{}",
                            self.locale.attached_images_badge(images.len()),
                            content
                        )
                    };
                    self.transcript.push(TranscriptEntry::User { text });
                }
                SessionRecord::Supplement { content, .. } => {
                    self.transcript.push(TranscriptEntry::User {
                        text: format!("{} {content}", self.locale.supplement_tag()),
                    });
                }
                SessionRecord::AssistantMessage {
                    content,
                    reasoning_content,
                    ..
                } => {
                    if let Some(r) = reasoning_content
                        && !r.trim().is_empty()
                    {
                        self.transcript.push(TranscriptEntry::Reasoning {
                            text: r.clone(),
                            streaming: false,
                        });
                    }
                    if !content.trim().is_empty() {
                        self.transcript.push(TranscriptEntry::Assistant {
                            text: content.clone(),
                            streaming: false,
                        });
                    }
                }
                SessionRecord::ToolCallRequested {
                    call_id,
                    tool_name,
                    arguments,
                    ..
                } => {
                    let idx = self.transcript.len();
                    self.transcript.push(TranscriptEntry::ToolCall {
                        name: tool_name.clone(),
                        args_summary: summarize_args(arguments, self.glyphs.ellipsis),
                        output: String::new(),
                        status: ToolCardStatus::Running,
                        started_at: Instant::now(),
                        elapsed_ms: None,
                    });
                    self.tool_index_by_call.insert(call_id.clone(), idx);
                }
                SessionRecord::ToolCallFinished {
                    call_id,
                    output,
                    is_error,
                    ..
                } => {
                    if let Some(&idx) = self.tool_index_by_call.get(call_id)
                        && let Some(TranscriptEntry::ToolCall {
                            output: slot,
                            status,
                            ..
                        }) = self.transcript.get_mut(idx)
                    {
                        let cleaned = strip_ansi_escapes(output);
                        *slot = clip_tail(&cleaned, MAX_TOOL_OUTPUT_CHARS, self.glyphs.ellipsis);
                        *status = if *is_error {
                            ToolCardStatus::Failed
                        } else {
                            ToolCardStatus::Succeeded
                        };
                    }
                }
                SessionRecord::Compacted {
                    before_messages,
                    after_messages,
                    ..
                } => {
                    self.last_context_prompt_tokens = 0;
                    self.request_context = None;
                    self.estimated_context_chars = 0;
                    self.context_compacted_since_request = true;
                    self.transcript.push(TranscriptEntry::System {
                        text: self.locale.compacted_msg(
                            *before_messages,
                            *after_messages,
                            self.glyphs.arrow,
                        ),
                    });
                }
                SessionRecord::TodosUpdated { items, .. } => {
                    self.todos = items.clone();
                }
                SessionRecord::WorkUpdated { job, .. } => {
                    self.work_runs.insert(job.id.clone(), job.clone());
                }
                SessionRecord::UsageUpdated {
                    prompt_tokens,
                    completion_tokens,
                    ..
                } => {
                    self.total_prompt_tokens += u64::from(*prompt_tokens);
                    self.total_completion_tokens += u64::from(*completion_tokens);
                    self.last_context_prompt_tokens = u64::from(*prompt_tokens);
                    self.estimated_context_chars = 0;
                    self.context_compacted_since_request = false;
                }
                SessionRecord::TurnMetrics {
                    turn_id, metrics, ..
                } => {
                    self.observe_request_context(*turn_id, metrics.context);
                }
                SessionRecord::TurnCancelled { .. } => {
                    self.transcript.push(TranscriptEntry::System {
                        text: self.locale.turn_cancelled().to_string(),
                    });
                }
                SessionRecord::Error { message, .. } => {
                    self.transcript.push(TranscriptEntry::Error {
                        text: message.clone(),
                    });
                }
                _ => {}
            }
        }
        self.scroll_to_bottom();
    }

    /// Applies an [`AgentEvent`] from the runtime to the TUI state.
    pub fn apply_event(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::StateChanged { state } => {
                self.agent_state = state;
                match state {
                    AgentState::Idle => {
                        self.turn_started_at = None;
                        self.retry_notice = None;
                        self.finish_streaming_entries();
                        if self.approval.is_some() {
                            self.approval = None;
                        }
                    }
                    AgentState::Thinking if self.turn_started_at.is_none() => {
                        self.turn_started_at = Some(Instant::now());
                    }
                    _ => {}
                }
            }
            AgentEvent::ReasoningDelta { delta, .. } => {
                self.retry_notice = None;
                self.estimated_context_chars =
                    self.estimated_context_chars.saturating_add(delta.len());
                if let Some(TranscriptEntry::Reasoning {
                    text,
                    streaming: true,
                }) = self.transcript.last_mut()
                {
                    text.push_str(&delta);
                } else {
                    self.transcript.push(TranscriptEntry::Reasoning {
                        text: delta,
                        streaming: true,
                    });
                }
            }
            AgentEvent::TextDelta { delta, .. } => {
                self.retry_notice = None;
                self.estimated_context_chars =
                    self.estimated_context_chars.saturating_add(delta.len());
                // Seal any active reasoning block when visible text begins.
                if let Some(TranscriptEntry::Reasoning { streaming, .. }) =
                    self.transcript.last_mut()
                {
                    *streaming = false;
                }
                if let Some(TranscriptEntry::Assistant {
                    text,
                    streaming: true,
                }) = self.transcript.last_mut()
                {
                    text.push_str(&delta);
                } else {
                    self.transcript.push(TranscriptEntry::Assistant {
                        text: delta,
                        streaming: true,
                    });
                }
            }
            AgentEvent::ToolCallRequested {
                call_id,
                tool_name,
                arguments,
                ..
            } => {
                self.finish_streaming_entries();
                let idx = self.transcript.len();
                self.transcript.push(TranscriptEntry::ToolCall {
                    name: tool_name,
                    args_summary: summarize_args(&arguments, self.glyphs.ellipsis),
                    output: String::new(),
                    status: ToolCardStatus::Running,
                    started_at: Instant::now(),
                    elapsed_ms: None,
                });
                self.tool_index_by_call.insert(call_id, idx);
            }
            AgentEvent::ApprovalPending { request } => {
                if let Some(&idx) = self.tool_index_by_call.get(&request.call_id)
                    && let Some(TranscriptEntry::ToolCall { status, .. }) =
                        self.transcript.get_mut(idx)
                {
                    *status = ToolCardStatus::AwaitingApproval;
                }
                self.last_approval_max_scroll = 0;
                self.approval = Some(ApprovalModal {
                    request,
                    selected: 0,
                    typing_reason: false,
                    reason: String::new(),
                    diff_scroll: 0,
                });
            }
            AgentEvent::CommandOutput {
                call_id,
                stream: _,
                chunk,
                ..
            } => {
                if let Some(&idx) = self.tool_index_by_call.get(&call_id)
                    && let Some(TranscriptEntry::ToolCall { output, .. }) =
                        self.transcript.get_mut(idx)
                {
                    output.push_str(&strip_ansi_escapes(&chunk));
                    if output.len() > MAX_TOOL_OUTPUT_CHARS * 2 {
                        *output = clip_tail(output, MAX_TOOL_OUTPUT_CHARS, self.glyphs.ellipsis);
                    }
                }
            }
            AgentEvent::ToolCallFinished {
                call_id,
                tool_name,
                output,
                is_error,
                ..
            } => {
                let cleaned = strip_ansi_escapes(&output);
                if let Some(&idx) = self.tool_index_by_call.get(&call_id) {
                    if let Some(TranscriptEntry::ToolCall {
                        output: slot,
                        status,
                        started_at,
                        elapsed_ms,
                        ..
                    }) = self.transcript.get_mut(idx)
                    {
                        *slot = clip_tail(&cleaned, MAX_TOOL_OUTPUT_CHARS, self.glyphs.ellipsis);
                        *status = if is_error {
                            ToolCardStatus::Failed
                        } else {
                            ToolCardStatus::Succeeded
                        };
                        *elapsed_ms = Some(started_at.elapsed().as_millis() as u64);
                    }
                } else {
                    self.transcript.push(TranscriptEntry::ToolCall {
                        name: tool_name,
                        args_summary: String::new(),
                        output: clip_tail(&cleaned, MAX_TOOL_OUTPUT_CHARS, self.glyphs.ellipsis),
                        status: if is_error {
                            ToolCardStatus::Failed
                        } else {
                            ToolCardStatus::Succeeded
                        },
                        started_at: Instant::now(),
                        elapsed_ms: Some(0),
                    });
                }
            }
            AgentEvent::UsageUpdated {
                prompt_tokens,
                completion_tokens,
                ..
            } => {
                self.total_prompt_tokens += u64::from(prompt_tokens);
                self.total_completion_tokens += u64::from(completion_tokens);
                self.last_context_prompt_tokens = u64::from(prompt_tokens);
                self.estimated_context_chars = 0;
                self.context_compacted_since_request = false;
            }
            AgentEvent::TurnCompleted { .. } => {
                self.finish_streaming_entries();
                self.retry_notice = None;
                self.estimated_context_chars = 0;
            }
            AgentEvent::TurnCancelled { .. } => {
                self.finish_streaming_entries();
                self.approval = None;
                self.retry_notice = None;
                self.transcript.push(TranscriptEntry::System {
                    text: self.locale.turn_cancelled().to_string(),
                });
            }
            AgentEvent::Error { message, .. } => {
                self.finish_streaming_entries();
                self.retry_notice = None;
                self.transcript
                    .push(TranscriptEntry::Error { text: message });
            }
            AgentEvent::Retrying {
                attempt,
                max_attempts,
                delay_ms,
                reason,
                ..
            } => {
                self.retry_notice = Some(self.locale.label_retrying(
                    attempt,
                    max_attempts.saturating_sub(1),
                    delay_ms,
                    &reason,
                ));
            }
            AgentEvent::ContextCompacted {
                before_messages,
                after_messages,
                ..
            } => {
                self.last_context_prompt_tokens = 0;
                self.request_context = None;
                self.estimated_context_chars = 0;
                self.context_compacted_since_request = true;
                self.transcript.push(TranscriptEntry::System {
                    text: self.locale.compacted_msg(
                        before_messages,
                        after_messages,
                        self.glyphs.arrow,
                    ),
                });
            }
            AgentEvent::ModelInterrupted { .. } => {
                self.finish_streaming_entries();
                self.transcript.push(TranscriptEntry::System {
                    text: self.locale.model_interrupted().to_string(),
                });
            }
            AgentEvent::TodosUpdated { items, .. } => {
                self.todos = items;
            }
            AgentEvent::WorkUpdated { job, .. } => {
                self.work_runs.insert(job.id.clone(), job);
            }
            AgentEvent::SupplementApplied { content, .. } => {
                self.transcript.push(TranscriptEntry::User {
                    text: format!("{} {content}", self.locale.steer_tag()),
                });
            }
            AgentEvent::SupplementRejected { reason, .. } => {
                self.flash(self.locale.supplement_rejected_msg(&reason));
            }
            AgentEvent::TurnSnapshotUpdated {
                files_changed,
                insertions,
                deletions,
                ..
            } => {
                self.last_snapshot_summary = Some(self.locale.snapshot_summary(
                    files_changed,
                    insertions,
                    deletions,
                ));
            }
            AgentEvent::TurnMetrics {
                turn_id,
                ref metrics,
            } => {
                self.session_metrics.observe_event(&event);
                self.observe_request_context(turn_id, metrics.context);
            }
            AgentEvent::GenerationPulse { .. } => {}
        }
    }

    fn finish_streaming_entries(&mut self) {
        for entry in &mut self.transcript {
            match entry {
                TranscriptEntry::Assistant { streaming, .. }
                | TranscriptEntry::Reasoning { streaming, .. } => *streaming = false,
                _ => {}
            }
        }
    }

    /// Recomputes the `/` or `@` completion popup based on current composer text & cursor.
    pub fn refresh_popup(&mut self) {
        let before = &self.composer.text[..self.composer.cursor];
        // Slash command completion only at start of the whole message.
        if before.starts_with('/')
            && !before.contains(char::is_whitespace)
            && !before.contains('\n')
        {
            let query = before.to_lowercase();
            let matches: Vec<usize> = SLASH_COMMANDS
                .iter()
                .enumerate()
                .filter(|(_, cmd)| cmd.name.starts_with(&query) || cmd.name.contains(&query[1..]))
                .map(|(i, _)| i)
                .collect();
            if matches.is_empty() {
                self.popup = None;
                self.popup_scroll = 0;
            } else {
                let len = matches.len();
                let selected = match &self.popup {
                    Some(CompletionPopup::Slash { selected, .. }) => (*selected).min(len - 1),
                    _ => {
                        self.popup_scroll = 0;
                        0
                    }
                };
                self.popup = Some(CompletionPopup::Slash { matches, selected });
                self.popup_scroll = clamp_scroll_to_selection(
                    selected,
                    self.popup_scroll,
                    self.last_popup_page.max(1),
                    len,
                );
            }
            return;
        }

        // `@` file mention completion anywhere after start or whitespace.
        if let Some(at_pos) = find_active_mention(before) {
            let query = before[at_pos + 1..].to_string();
            let matches = quench_core::list_workspace_files(&self.workspace, &query, 12);
            if matches.is_empty() {
                self.popup = None;
                self.popup_scroll = 0;
            } else {
                let len = matches.len();
                let selected = match &self.popup {
                    Some(CompletionPopup::Mention { selected, .. }) => (*selected).min(len - 1),
                    _ => {
                        self.popup_scroll = 0;
                        0
                    }
                };
                self.popup = Some(CompletionPopup::Mention {
                    trigger_start: at_pos,
                    matches,
                    selected,
                });
                self.popup_scroll = clamp_scroll_to_selection(
                    selected,
                    self.popup_scroll,
                    self.last_popup_page.max(1),
                    len,
                );
            }
            return;
        }

        self.popup = None;
        self.popup_scroll = 0;
    }

    /// Accepts the currently highlighted popup item into the composer.
    /// Returns `true` if a popup item was applied.
    pub fn accept_popup(&mut self) -> bool {
        let Some(popup) = self.popup.take() else {
            return false;
        };
        match popup {
            CompletionPopup::Slash {
                matches, selected, ..
            } => {
                let Some(&idx) = matches.get(selected) else {
                    return false;
                };
                let cmd = SLASH_COMMANDS[idx];
                let insert = if cmd.args.is_empty() {
                    cmd.name.to_string()
                } else {
                    format!("{} ", cmd.name)
                };
                self.composer.set_text(insert);
                true
            }
            CompletionPopup::Mention {
                trigger_start,
                matches,
                selected,
                ..
            } => {
                let Some(path) = matches.get(selected) else {
                    return false;
                };
                let after = self.composer.text[self.composer.cursor..].to_string();
                let prefix = self.composer.text[..trigger_start].to_string();
                let replacement = if path.contains(' ') {
                    format!("@\"{path}\" ")
                } else {
                    format!("@{path} ")
                };
                let new_cursor = prefix.len() + replacement.len();
                self.composer.text = format!("{prefix}{replacement}{after}");
                self.composer.cursor = new_cursor;
                true
            }
        }
    }

    pub fn open_model_picker(&mut self) {
        let saved_settings = quench_core::FileSettingsStore::default_location()
            .ok()
            .and_then(|s| s.load_settings().ok().flatten());
        let mut items = Vec::new();
        for profile in &self.profiles {
            let mut models_list = profile.available_models.clone();
            if !profile.model.is_empty() && !models_list.contains(&profile.model) {
                models_list.insert(0, profile.model.clone());
            }
            for model in models_list {
                let is_current = model == self.config.model
                    && profile.api_base.trim_end_matches('/')
                        == self.config.api_base.trim_end_matches('/');
                let context_window = saved_settings
                    .as_ref()
                    .map(|s| s.resolved_model_context_window(profile, &model))
                    .unwrap_or_else(|| quench_core::models::context_window_or(&model, 0));
                items.push(ModelChoice {
                    profile_id: Some(profile.id.clone()),
                    profile_name: profile.name.clone(),
                    model,
                    is_current,
                    context_window,
                });
            }
        }
        if items.is_empty() {
            items.push(ModelChoice {
                profile_id: None,
                profile_name: "env".to_string(),
                model: self.config.model.clone(),
                is_current: true,
                context_window: self.config.effective_context_window_tokens(),
            });
        }
        let selected = items.iter().position(|m| m.is_current).unwrap_or(0);
        self.modal_scroll = 0;
        self.last_modal_max_scroll = 0;
        self.modal = Some(ModalState::ModelPicker {
            items,
            filter: String::new(),
            selected,
        });
    }

    pub fn cycle_permission_mode(&mut self) -> PermissionMode {
        let next = match self.config.permission_mode {
            PermissionMode::Ask => PermissionMode::AcceptEdits,
            PermissionMode::AcceptEdits => PermissionMode::Auto,
            PermissionMode::Auto => PermissionMode::Ask,
        };
        self.config.permission_mode = next;
        next
    }

    pub fn cycle_agent_mode(&mut self) -> AgentMode {
        let next = match self.config.agent_mode {
            AgentMode::Agent => AgentMode::Plan,
            AgentMode::Plan => AgentMode::Goal,
            AgentMode::Goal => AgentMode::Agent,
        };
        self.config.agent_mode = next;
        next
    }

    pub fn record_approval_outcome(
        &mut self,
        request: &ApprovalRequest,
        approved: bool,
        reason: Option<String>,
    ) {
        if let ApprovalKind::Diff { tool_name, preview } = &request.kind {
            self.transcript.push(TranscriptEntry::DiffNotice {
                tool_name: tool_name.clone(),
                path: preview.display_path.clone(),
                additions: preview.additions,
                deletions: preview.deletions,
                approved,
                reason,
            });
        }
    }
}

/// Keeps `scroll` within `[0, total - visible]` and ensures `selected` stays visible
/// inside the viewport without snapping backward on small Up/Down steps.
pub fn clamp_scroll_to_selection(
    selected: usize,
    scroll: usize,
    visible: usize,
    total: usize,
) -> usize {
    if total <= visible || visible == 0 {
        return 0;
    }
    let max_offset = total - visible;
    let mut next = scroll.min(max_offset);
    let sel = selected.min(total - 1);
    if sel < next {
        next = sel;
    } else if sel >= next + visible {
        next = sel + 1 - visible;
    }
    next.min(max_offset)
}

/// Advances or retreats both `selected` and `scroll` by one full page (`visible` rows),
/// matching standard pager / Codex CLI / OpenCode behavior.
pub fn page_list_state(
    selected: usize,
    scroll: usize,
    visible: usize,
    total: usize,
    forward: bool,
) -> (usize, usize) {
    if total == 0 {
        return (0, 0);
    }
    let step = visible.max(1);
    let max_offset = total.saturating_sub(visible);
    if forward {
        let next_sel = selected.saturating_add(step).min(total - 1);
        let next_scroll = scroll.saturating_add(step).min(max_offset);
        let clamped = clamp_scroll_to_selection(next_sel, next_scroll, visible, total);
        (next_sel, clamped)
    } else {
        let next_sel = selected.saturating_sub(step);
        let next_scroll = scroll.saturating_sub(step);
        let clamped = clamp_scroll_to_selection(next_sel, next_scroll, visible, total);
        (next_sel, clamped)
    }
}

fn find_active_mention(before_cursor: &str) -> Option<usize> {
    let at = before_cursor.rfind('@')?;
    if at > 0 {
        let prev = before_cursor[..at].chars().next_back()?;
        if !prev.is_whitespace() && !matches!(prev, '(' | '[' | '{' | ',' | ';') {
            return None;
        }
    }
    let query = &before_cursor[at + 1..];
    if query.contains(char::is_whitespace) || query.contains('\n') {
        return None;
    }
    Some(at)
}

fn summarize_args(args: &serde_json::Value, ellipsis: &str) -> String {
    if let Some(obj) = args.as_object() {
        for key in ["path", "file_path", "command", "query", "pattern", "url"] {
            if let Some(val) = obj.get(key).and_then(|v| v.as_str()) {
                return clip_one_line(val, 80, ellipsis);
            }
        }
    }
    clip_one_line(&args.to_string(), 80, ellipsis)
}

fn clip_one_line(s: &str, max_chars: usize, ellipsis: &str) -> String {
    let compact = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() <= max_chars {
        return compact;
    }
    let head: String = compact.chars().take(max_chars).collect();
    format!("{head}{ellipsis}")
}

fn clip_tail(s: &str, max_chars: usize, ellipsis: &str) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let skip = count - max_chars;
    let tail: String = s.chars().skip(skip).collect();
    format!("{ellipsis}(truncated)\n{tail}")
}

/// Returns `true` for an auto-generated placeholder session title in any supported locale.
pub fn is_default_session_title(title: &str) -> bool {
    matches!(title.trim(), "" | "New session" | "新会话" | "新會話")
}

/// Formats a token count compactly (`850`, `53.8k`, `124k`, `1M`, `1.2M`).
pub fn format_short_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        let m = n as f64 / 1_000_000.0;
        if (m - m.round()).abs() < 0.05 {
            format!("{}M", m.round() as u64)
        } else {
            format!("{m:.1}M")
        }
    } else if n >= 1_000 {
        let k = n as f64 / 1_000.0;
        if k >= 100.0 || (k - k.round()).abs() < 0.05 {
            format!("{}k", k.round() as u64)
        } else {
            format!("{k:.1}k")
        }
    } else {
        n.to_string()
    }
}

/// Formats a context occupancy fraction (`0%`, `<1%`, `12%`, `>99%`, `100%`).
pub fn format_context_percent(ratio: f64) -> String {
    let clamped = ratio.clamp(0.0, 1.0);
    let pct = (clamped * 100.0).round() as u32;
    match pct {
        0 if clamped > 0.0 => "<1%".to_string(),
        100 if clamped < 1.0 => ">99%".to_string(),
        _ => format!("{pct}%"),
    }
}

/// Strips ANSI CSI/OSC escape sequences (e.g. `\x1b[32;1m`, `\x1b[0m`, or orphaned `[32;1m`
/// fragments left by non-TTY PowerShell output) so tool cards stay readable.
pub fn strip_ansi_escapes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                    continue;
                }
                Some(']') => {
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                    continue;
                }
                _ => continue,
            }
        }
        // Some Windows shells emit bare `[32;1m` / `[0m` after ESC was stripped upstream.
        if ch == '[' {
            let mut look = chars.clone();
            let mut digits = 0usize;
            let mut valid = true;
            let mut found_m = false;
            for c in look.by_ref() {
                if c.is_ascii_digit() {
                    digits += 1;
                } else if c == ';' && digits > 0 {
                    // keep scanning SGR parameter list
                } else if c == 'm' && digits > 0 && digits <= 8 {
                    found_m = true;
                    break;
                } else {
                    valid = false;
                    break;
                }
                if digits > 12 {
                    valid = false;
                    break;
                }
            }
            if valid && found_m {
                chars = look;
                continue;
            }
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state() -> TuiState {
        let tmp = std::env::temp_dir();
        TuiState::new(
            tmp.clone(),
            AgentConfig::new(tmp),
            Vec::new(),
            SessionId::generate(),
            "test".to_string(),
        )
    }

    #[test]
    fn composer_supports_multiline_cursor_and_history() {
        let mut c = ComposerState::default();
        c.insert_str("line one");
        c.insert_char('\n');
        c.insert_str("line two");
        assert_eq!(c.cursor_line_col(), (1, 8));
        assert!(c.move_up_line());
        assert_eq!(c.cursor_line_col(), (0, 8));
        assert!(!c.move_up_line());
        assert!(c.move_down_line());
        assert_eq!(c.cursor_line_col(), (1, 8));
        c.delete_word_back();
        assert_eq!(c.text, "line one\nline ");
        c.push_history("first prompt");
        c.push_history("second prompt");
        c.clear();
        c.history_prev();
        assert_eq!(c.text, "second prompt");
        c.history_prev();
        assert_eq!(c.text, "first prompt");
        c.history_next();
        assert_eq!(c.text, "second prompt");
        c.history_next();
        assert!(c.text.is_empty());
    }

    #[test]
    fn slash_popup_filters_and_accepts() {
        let mut state = test_state();
        state.composer.set_text("/mod".to_string());
        state.refresh_popup();
        match &state.popup {
            Some(CompletionPopup::Slash { matches, .. }) => {
                assert!(matches.iter().any(|&i| SLASH_COMMANDS[i].name == "/model"));
            }
            other => panic!("expected slash popup, got {other:?}"),
        }
        assert!(state.accept_popup());
        assert_eq!(state.composer.text, "/model ");
        assert!(state.popup.is_none());
    }

    #[test]
    fn mention_popup_finds_workspace_files_and_replaces_trigger() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("hello_tui.rs"), "fn main() {}").unwrap();
        let mut state = TuiState::new(
            tmp.path().to_path_buf(),
            AgentConfig::new(tmp.path()),
            Vec::new(),
            SessionId::generate(),
            "test".to_string(),
        );
        state.composer.set_text("check @hello".to_string());
        state.refresh_popup();
        assert!(matches!(state.popup, Some(CompletionPopup::Mention { .. })));
        assert!(state.accept_popup());
        assert_eq!(state.composer.text, "check @hello_tui.rs ");
    }

    #[test]
    fn events_stream_reasoning_text_tools_and_usage() {
        let mut state = test_state();
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
        state.apply_event(AgentEvent::ReasoningDelta {
            turn_id: 1,
            delta: "think ".into(),
        });
        state.apply_event(AgentEvent::ReasoningDelta {
            turn_id: 1,
            delta: "more".into(),
        });
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 1,
            delta: "hi".into(),
        });
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 1,
            call_id: "c1".into(),
            tool_name: "read_file".into(),
            arguments: serde_json::json!({"path": "Cargo.toml"}),
        });
        state.apply_event(AgentEvent::ToolCallFinished {
            turn_id: 1,
            call_id: "c1".into(),
            tool_name: "read_file".into(),
            output: "[workspace]".into(),
            is_error: false,
        });
        state.apply_event(AgentEvent::UsageUpdated {
            turn_id: 1,
            prompt_tokens: 100,
            completion_tokens: 25,
        });
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Idle,
        });

        assert_eq!(state.transcript.len(), 3);
        assert_eq!(state.total_prompt_tokens, 100);
        assert_eq!(state.total_completion_tokens, 25);
        assert!(!state.is_busy());
    }

    #[test]
    fn permission_and_mode_cycle_round_trip() {
        let mut state = test_state();
        assert_eq!(state.config.permission_mode, PermissionMode::Ask);
        assert_eq!(state.cycle_permission_mode(), PermissionMode::AcceptEdits);
        assert_eq!(state.cycle_permission_mode(), PermissionMode::Auto);
        assert_eq!(state.cycle_permission_mode(), PermissionMode::Ask);
        assert_eq!(state.cycle_agent_mode(), AgentMode::Plan);
        assert_eq!(state.cycle_agent_mode(), AgentMode::Goal);
        assert_eq!(state.cycle_agent_mode(), AgentMode::Agent);
    }

    #[test]
    fn ascii_mode_never_leaks_unicode_ellipsis_or_arrow() {
        let mut state = test_state();
        state.glyphs = super::super::glyphs::Glyphs::ascii();
        state.locale = super::super::i18n::TuiLocale::En;

        let long_cmd = "python -c \"import calc; assert calc.add(2, 3) == 5 and calc.add(-1, 1) == 0 and calc.add(10, 20) == 30\"";
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 1,
            call_id: "c1".into(),
            tool_name: "run_command".into(),
            arguments: serde_json::json!({"command": long_cmd}),
        });
        state.apply_event(AgentEvent::ToolCallFinished {
            turn_id: 1,
            call_id: "c1".into(),
            tool_name: "run_command".into(),
            output: "x".repeat(MAX_TOOL_OUTPUT_CHARS + 20),
            is_error: false,
        });
        state.apply_event(AgentEvent::ContextCompacted {
            turn_id: Some(1),
            before_messages: 12,
            after_messages: 4,
            summary_preview: "ok".into(),
        });

        match &state.transcript[0] {
            TranscriptEntry::ToolCall {
                args_summary,
                output,
                ..
            } => {
                assert!(
                    args_summary.is_ascii() && args_summary.ends_with("..."),
                    "unexpected args_summary: {args_summary:?}"
                );
                assert!(
                    output.is_ascii() && output.starts_with("...(truncated)\n"),
                    "unexpected output prefix: {:?}",
                    &output[..20]
                );
            }
            other => panic!("expected ToolCall, got {other:?}"),
        }
        match &state.transcript[1] {
            TranscriptEntry::System { text } => {
                assert!(
                    text.is_ascii() && text.contains("12 -> 4"),
                    "unexpected compaction notice: {text:?}"
                );
            }
            other => panic!("expected System, got {other:?}"),
        }
    }

    #[test]
    fn composer_selection_select_all_replace_and_delete() {
        let mut c = ComposerState::default();
        c.set_text("hello 你好".into());
        c.select_all();
        assert_eq!(c.selected_text(), Some("hello 你好"));

        // Typing replaces selection cleanly.
        c.insert_char('X');
        assert_eq!(c.text, "X");
        assert_eq!(c.selected_text(), None);
        assert_eq!(c.cursor, 1);

        // Selecting and deleting via backspace clears buffer.
        c.insert_str(" world");
        c.select_all();
        c.backspace();
        assert!(c.text.is_empty());
        assert_eq!(c.cursor, 0);
        assert_eq!(c.selection_anchor, None);

        // UTF-8 safe partial selection replacement.
        c.set_text("abc你好xyz".into());
        c.selection_anchor = Some(3);
        c.cursor = 9;
        assert_eq!(c.selected_text(), Some("你好"));
        c.insert_str("世界");
        assert_eq!(c.text, "abc世界xyz");
        assert_eq!(c.cursor, 9);
    }

    #[test]
    fn page_list_state_advances_viewport_smoothly_and_never_snaps() {
        // total=15, visible=10, starting at 5/15 (selected=4, scroll=0).
        let (sel, scr) = page_list_state(4, 0, 10, 15, true);
        assert_eq!((sel, scr), (14, 5));

        // Moving Up from 11/15 (selected=10, scroll=5) to 10/15 (selected=9) keeps window at 5!
        let kept = clamp_scroll_to_selection(9, 5, 10, 15);
        assert_eq!(kept, 5);

        // Moving Up from 6/15 (selected=5, scroll=5) to 5/15 (selected=4) shifts by 1 row!
        let stepped = clamp_scroll_to_selection(4, 5, 10, 15);
        assert_eq!(stepped, 4);

        // PageUp from bottom returns cleanly to top.
        let (sel_up, scr_up) = page_list_state(14, 5, 10, 15, false);
        assert_eq!((sel_up, scr_up), (4, 0));
    }

    #[test]
    fn load_from_records_resets_previous_session_usage_and_handles_compaction() {
        let mut state = test_state();
        state.total_prompt_tokens = 2_659_318;
        state.total_completion_tokens = 95_324;
        state.last_context_prompt_tokens = 123_971;

        let records = vec![
            SessionRecord::UsageUpdated {
                timestamp_ms: 1,
                turn_id: 1,
                prompt_tokens: 50_000,
                completion_tokens: 1_000,
            },
            SessionRecord::Compacted {
                timestamp_ms: 2,
                turn_id: Some(1),
                summary: "summary".to_string(),
                kept_messages: Vec::new(),
                before_messages: 20,
                after_messages: 4,
            },
        ];
        state.load_from_records(&records);
        assert_eq!(state.total_prompt_tokens, 50_000);
        assert_eq!(state.total_completion_tokens, 1_000);
        assert_eq!(state.last_context_prompt_tokens, 0);
        assert_eq!(state.context_tokens_used(), 0);
    }

    #[test]
    fn strip_ansi_and_format_helpers_work_cleanly() {
        assert_eq!(
            strip_ansi_escapes("\x1b[32;1mName\x1b[0m  [32;1mLength[0m"),
            "Name  Length"
        );
        assert_eq!(strip_ansi_escapes("arr[0] = items[1]"), "arr[0] = items[1]");
        assert_eq!(format_short_tokens(1_000_000), "1M");
        assert_eq!(format_short_tokens(123_971), "124k");
        assert_eq!(format_context_percent(0.004), "<1%");
        assert_eq!(format_context_percent(0.996), ">99%");
        assert!(is_default_session_title("New session"));
        assert!(is_default_session_title("新会话"));
        assert!(is_default_session_title("新會話"));
        assert!(!is_default_session_title("修复 bug"));
    }

    #[test]
    fn turn_metrics_replay_restores_context_and_survives_stale_post_compact_snapshot() {
        let mut state = test_state();
        let mut m1 = quench_core::metrics::TurnMetrics::default();
        m1.context = Some(quench_core::metrics::RequestContext {
            request: 1,
            system: 2_000,
            conversation: 4_000,
            tool_schemas: 6_000,
            tool_calls: 0,
            tool_results: 0,
            reasoning: 0,
            images: 0,
            reported_prompt: Some(80_000),
        });
        let records = vec![
            SessionRecord::TurnMetrics {
                timestamp_ms: 1,
                turn_id: 1,
                metrics: m1.clone(),
            },
            SessionRecord::Compacted {
                timestamp_ms: 2,
                turn_id: Some(1),
                summary: "sum".to_string(),
                kept_messages: Vec::new(),
                before_messages: 10,
                after_messages: 2,
            },
            // Stale post-compaction checkpoint carrying old reported_prompt must not resurrect it.
            SessionRecord::TurnMetrics {
                timestamp_ms: 3,
                turn_id: 1,
                metrics: m1,
            },
        ];
        state.load_from_records(&records[..1]);
        assert_eq!(state.context_tokens_used(), 80_000);

        state.load_from_records(&records);
        assert_eq!(state.context_tokens_used(), 0);
    }

    #[test]
    fn unbilled_new_request_replaces_stale_prompt_and_guards_plunge() {
        let mut state = test_state();
        let mut m4 = quench_core::metrics::TurnMetrics::default();
        m4.context = Some(quench_core::metrics::RequestContext {
            request: 151,
            system: 2_228,
            conversation: 816,
            tool_schemas: 6_360,
            tool_calls: 16_737,
            tool_results: 15_520,
            reasoning: 0,
            images: 0,
            reported_prompt: Some(53_154),
        });
        let mut m5 = quench_core::metrics::TurnMetrics::default();
        m5.context = Some(quench_core::metrics::RequestContext {
            request: 1,
            system: 2_236,
            conversation: 5_122,
            tool_schemas: 6_360,
            tool_calls: 55_842,
            tool_results: 126_319,
            reasoning: 0,
            images: 0,
            reported_prompt: None,
        });
        let mut glitch = quench_core::metrics::TurnMetrics::default();
        glitch.context = Some(quench_core::metrics::RequestContext {
            request: 1,
            system: 2_228,
            conversation: 19_114,
            tool_schemas: 6_360,
            tool_calls: 81_755,
            tool_results: 99_004,
            reasoning: 68_543,
            images: 0,
            reported_prompt: Some(8_416),
        });

        // New unbilled request (turn 5 req 1) must replace stale 53,154 with 195,879.
        state.load_from_records(&[
            SessionRecord::TurnMetrics {
                timestamp_ms: 1,
                turn_id: 4,
                metrics: m4,
            },
            SessionRecord::TurnMetrics {
                timestamp_ms: 2,
                turn_id: 5,
                metrics: m5,
            },
        ]);
        assert_eq!(state.context_tokens_used(), 195_879);

        // Upstream plunge (277,004 est vs 8,416 reported) falls back to 277,004.
        state.load_from_records(&[SessionRecord::TurnMetrics {
            timestamp_ms: 3,
            turn_id: 21,
            metrics: glitch,
        }]);
        assert_eq!(state.context_tokens_used(), 277_004);
    }

    #[test]
    fn apply_app_settings_syncs_desktop_display_and_input_preferences() {
        let mut state = test_state();
        let settings = quench_core::AppSettings {
            show_thinking: Some(false),
            auto_collapse_thinking: Some(false),
            show_context_usage: Some(false),
            context_usage_remaining: Some(true),
            enter_to_send: Some(false),
            transcript_command_first: true,
            language: Some("zh-TW".to_string()),
            dialogue_display: quench_core::settings::DialogueDisplay {
                tool_durations: false,
                changed_files: false,
                turn_stats: false,
                expand_running: false,
                follow_live_items: false,
            },
            ..Default::default()
        };

        state.apply_app_settings(&settings);
        assert!(!state.show_thinking);
        assert!(state.expand_reasoning);
        assert!(!state.show_context_usage);
        assert!(state.context_usage_remaining);
        assert!(!state.enter_to_send);
        assert!(state.transcript_command_first);
        assert_eq!(state.locale, super::super::i18n::TuiLocale::ZhTw);
        assert!(!state.dialogue_display.tool_durations);
        assert!(!state.dialogue_display.changed_files);
        assert!(!state.dialogue_display.turn_stats);
        assert!(!state.dialogue_display.expand_running);
        assert!(!state.dialogue_display.follow_live_items);
    }
}
