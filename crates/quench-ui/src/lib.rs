//! Quench desktop shell: collapsible session sidebar next to the four-region workbench.
//!
//! Architectural contract (see `AGENTS.md`):
//! - this crate is the only one allowed to depend on `gpui-kit`;
//! - it talks to the kernel exclusively through [`BridgeCommand`] / [`BridgeEvent`] over
//!   [`TokioAgentBridge`] — no LLM calls, no file IO, no shell commands and no direct
//!   `quench-tools` dependency here;
//! - every [`quench_core::AgentRuntime`], session persistence write and git worktree operation
//!   lives on a background OS thread (`quench-tokio-runtime`) so GPUI never blocks;
//! - every piece of view logic that can be unit-tested lives in [`state`], which is GPUI-free.

pub mod app;
pub mod attachments;
pub mod bridge;
#[cfg(windows)]
pub mod browser_host;
#[cfg(not(windows))]
pub mod browser_host;
pub mod browser_workspace;
pub mod i18n;
pub mod icons;
pub mod motion;
pub mod notify;
pub mod shortcuts;
pub mod state;
pub mod theme;
mod timeline_scroll;
pub mod tray;
pub mod update_handoff;
pub mod views;
pub mod window_placement;

pub use app::{
    CancelTurn, NewChat, QuenchApp, ToggleDrawer, ToggleSearch, ToggleSettings, ToggleShortcuts,
    ToggleSidebar, WINDOW_HEIGHT, WINDOW_TITLE, WINDOW_WIDTH, init, window_options,
};
pub use bridge::{BridgeCommand, BridgeEvent, RUNTIME_THREAD_NAME, TokioAgentBridge};
pub use i18n::{LanguageSetting, Locale, TextKey, detect_system_locale, t};
pub use icons::Icons;
pub use state::{
    AppState, CommandAction, CommandItem, ConnectionTestState, DirtyDeletePrompt, FileTouchKind,
    NoticeLevel, QueuedPrompt, ReduceEffect, RetryNotice, SettingsTab, SidebarStatus, SlashCommand,
    TimelineItem, ToolCardStatus, TouchedFile, UiThemeMode, WorkDrawerTab, WorkbenchEffect,
    WorkbenchState, WorktreeMergeFeedback, apply_at_mention, extract_at_mention,
    format_prompt_with_attachments,
};
pub use theme::{FontScale, ThemeTokens, apply_to_gpui, palette_hex};
