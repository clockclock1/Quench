//! The Quench workbench window: a session sidebar next to a four-region conversation column.
//!
//! Layout:
//! 1. `views::sidebar` 鈥?every session with its status light, create / rename / delete;
//! 2. `views::top_bar` 鈥?sidebar toggle, workspace switch, worktree branch, model, runtime lamp,
//!    context gauge, Compact and Settings;
//! 3. `views::timeline` 鈥?a virtualised chat stream backed by `MessageScroller`;
//! 4. `views::approval` 鈥?the human-in-the-loop dock, only while an approval is pending;
//! 5. `views::composer` 鈥?the multiline input with an IME-safe Enter, Send / Stop and the amber
//!    retry bar;
//! 6. `views::settings` 鈥?the provider / budget overlay;
//! 7. `views::worktree_panel` 鈥?the worktree diff review and merge sheet.
//!
//! This module owns no agent logic and no filesystem access. Every intent is reduced by
//! [`WorkbenchState`] into a [`BridgeCommand`] that leaves through [`TokioAgentBridge::send`],
//! and every [`BridgeEvent`] re-enters through [`WorkbenchState::apply_bridge_event`]. Sessions
//! stream concurrently: an event for a background session updates its sidebar badge and its own
//! timeline without ever moving the visible one.

#[path = "app_ask_card.rs"]
mod ask_card;

#[path = "app_update_handoff.rs"]
mod app_update_handoff;

#[cfg(all(test, feature = "ui-test-support"))]
#[path = "app_conversation_width_preview.rs"]
mod conversation_width_preview;

#[cfg(all(test, feature = "ui-test-support"))]
#[path = "app_clipboard_image_tests.rs"]
mod clipboard_image_tests;

#[cfg(all(test, windows, feature = "ui-test-support"))]
#[path = "app_browser_diagnostic_probe.rs"]
mod browser_diagnostic_probe;
#[cfg(all(test, windows, feature = "ui-test-support"))]
#[path = "app_drawer_resize_probe.rs"]
mod drawer_resize_probe;

#[cfg(all(test, windows, feature = "ui-test-support"))]
#[path = "app_mist_preview.rs"]
mod mist_preview;
#[cfg(all(test, windows, feature = "ui-test-support"))]
#[path = "app_sidebar_polish_gallery.rs"]
mod sidebar_polish_gallery;

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use crate::timeline_scroll::MessageScrollerState;
use gpui_kit::AnimationExt as _;
use gpui_kit::StyledImage as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::TitleBar;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme as _, Disableable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, KeyBinding, KeyBindingContextPredicate, KeystrokeEvent,
    MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement, PathPromptOptions, Render,
    SharedString, StatefulInteractiveElement as _, Styled, Subscription, Task, Unbind, WeakEntity,
    Window, WindowOptions, actions, div, px,
};

use crate::bridge::{BridgeCommand, BridgeEvent, TokioAgentBridge};
use crate::i18n::{self, LanguageSetting, Locale, TextKey, t};
use crate::icons::Icons;
use crate::state::PaletteTarget as Target;
use crate::state::{
    CommandAction, ComposerCompletion, DockTab, NoticeLevel, SettingsTab, UiThemeMode,
    WorkDrawerTab, WorkbenchEffect, WorkbenchState, extract_at_mention,
    matching_slash_commands_for_locale, welcome_suggestions_for_locale,
};
use crate::theme::{
    AppearanceTypography, FontScale, TEXT_SMALL_PX, TEXT_WELCOME_PX, ThemeTokens,
    apply_native_type_scale, apply_style_to_gpui,
};
use crate::views::composer::{ComposerActions, ComposerIntent, ComposerProps};
use crate::views::context_popover::ContextPopoverActions;
use crate::views::search_modal::{self, SearchModalActions};
use crate::views::settings::{SettingsActions, SettingsInputs};
use crate::views::shortcuts_overlay::ShortcutsOverlayActions;
use crate::views::sidebar::SidebarActions;
use crate::views::top_bar::TokenUsage;
use crate::views::worktree_drawer::{WorktreePanelActions, WorktreePanelView};
use quench_core::{
    AgentConfig, AgentEvent, AgentMode, McpServerConfig, MergeStrategy, PermissionMode,
    ProviderKind, ProviderProfile, SessionId, ThinkingLevel, ToolPermission,
};

actions!(
    quench_ui,
    [
        CancelTurn,
        ToggleSearch,
        ToggleSidebar,
        NewChat,
        ToggleSettings,
        ToggleDrawer,
        ToggleFullscreen,
        /// Ctrl+V inside the composer: attach a clipboard image when there is one.
        PasteImage,
        /// Ctrl+Shift+A: pick image files and attach them as vision input.
        AttachImage,
        /// F1: show the keyboard-shortcut cheat sheet.
        ToggleShortcuts
    ]
);

/// Preferred width of the workbench window.
pub const WINDOW_WIDTH: f32 = 1160.0;
/// Preferred height of the workbench window.
pub const WINDOW_HEIGHT: f32 = 780.0;
/// Window title.
pub const WINDOW_TITLE: &str = "Quench";

/// Bound a single foreground update during a burst of bridge events.
const BRIDGE_EVENTS_PER_SLICE: usize = 64;

const BRIDGE_RAW_PER_SLICE: usize = 1024;
const BRIDGE_STREAM_BYTES_PER_SLICE: usize = 128 * 1024;

/// Merge only adjacent events of the same kind, turn, session and (for commands) stream.
/// A tool/completion/cancellation event is always an ordering barrier.
fn append_bridge_event(out: &mut Vec<BridgeEvent>, event: BridgeEvent) {
    match (out.last_mut(), event) {
        (
            Some(BridgeEvent::Agent {
                session_id: prev_sid,
                event:
                    quench_core::AgentEvent::TextDelta {
                        turn_id: prev_turn,
                        delta: prev_delta,
                    },
            }),
            BridgeEvent::Agent {
                session_id: next_sid,
                event:
                    quench_core::AgentEvent::TextDelta {
                        turn_id: next_turn,
                        delta: next_delta,
                    },
            },
        ) if *prev_sid == next_sid && *prev_turn == next_turn => {
            prev_delta.push_str(&next_delta);
        }
        (
            Some(BridgeEvent::Agent {
                session_id: prev_sid,
                event:
                    quench_core::AgentEvent::ReasoningDelta {
                        turn_id: prev_turn,
                        delta: prev_delta,
                    },
            }),
            BridgeEvent::Agent {
                session_id: next_sid,
                event:
                    quench_core::AgentEvent::ReasoningDelta {
                        turn_id: next_turn,
                        delta: next_delta,
                    },
            },
        ) if *prev_sid == next_sid && *prev_turn == next_turn => {
            prev_delta.push_str(&next_delta);
        }
        (
            Some(BridgeEvent::Agent {
                session_id: prev_sid,
                event:
                    quench_core::AgentEvent::CommandOutput {
                        turn_id: prev_turn,
                        call_id: prev_call,
                        stream: prev_stream,
                        chunk: prev_chunk,
                    },
            }),
            BridgeEvent::Agent {
                session_id: next_sid,
                event:
                    quench_core::AgentEvent::CommandOutput {
                        turn_id: next_turn,
                        call_id: next_call,
                        stream: next_stream,
                        chunk: next_chunk,
                    },
            },
        ) if *prev_sid == next_sid
            && *prev_turn == next_turn
            && *prev_call == next_call
            && *prev_stream == next_stream =>
        {
            prev_chunk.push_str(&next_chunk);
        }
        (_, other) => out.push(other),
    }
}

fn collect_bridge_slice(
    first: BridgeEvent,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<BridgeEvent>,
    out: &mut Vec<BridgeEvent>,
) {
    debug_assert!(out.is_empty());
    let mut bytes = 0usize;
    let mut next = first;
    for n in 1..=BRIDGE_RAW_PER_SLICE {
        bytes = bytes.saturating_add(match &next {
            BridgeEvent::Agent {
                event:
                    quench_core::AgentEvent::TextDelta { delta, .. }
                    | quench_core::AgentEvent::ReasoningDelta { delta, .. },
                ..
            } => delta.len(),
            BridgeEvent::Agent {
                event: quench_core::AgentEvent::CommandOutput { chunk, .. },
                ..
            } => chunk.len(),
            _ => 0,
        });
        append_bridge_event(out, next);
        if n == BRIDGE_RAW_PER_SLICE
            || out.len() >= BRIDGE_EVENTS_PER_SLICE
            || bytes >= BRIDGE_STREAM_BYTES_PER_SLICE
        {
            break;
        }
        match events.try_recv() {
            Ok(event) => next = event,
            Err(_) => break,
        }
    }
}

/// Maximum images a single message may carry.
///
/// Every image is base64-inlined into the request, so the cap keeps one paste from building a
/// request that no provider will accept.
pub(crate) const MAX_PENDING_IMAGES: usize = 6;

/// The composer toolbar cannot shrink its buttons (`gpui-component` hard-codes
/// `flex_shrink_0`), so it degrades to icon-only chips once the conversation
/// column falls below this width.
const COMPOSER_COMPACT_WIDTH: f32 = 560.0;

/// Live navigation never overwrites an address the user is still editing.
fn same_provider_discovery(requested: &ProviderProfile, current: &ProviderProfile) -> bool {
    current.id == requested.id
        && current.kind == requested.kind
        && current.api_base == requested.api_base
        && current.api_key == requested.api_key
}

/// Whether `profile` has enough connection info to automatically query `GET /models`.
///
/// Remote endpoints require a non-empty API key so typing a base URL alone does not fire
/// unauthenticated 401 requests; loopback endpoints (Ollama, LM Studio, local gateways) may
/// auto-fetch immediately without a key.
fn can_auto_fetch_models(profile: &ProviderProfile) -> bool {
    quench_core::settings::valid_provider_setup_base(&profile.api_base)
        && (!profile.api_key.trim().is_empty()
            || quench_core::llm::is_local_endpoint(&profile.api_base))
}

fn set_saved_default_model(
    settings: &mut quench_core::AppSettings,
    provider_id: &str,
    model: &str,
) -> bool {
    let Some(provider) = settings
        .profiles
        .iter_mut()
        .find(|profile| profile.id == provider_id)
    else {
        return false;
    };
    if model.is_empty()
        || (model != provider.model && !provider.available_models.iter().any(|id| id == model))
    {
        return false;
    }
    provider.model = model.to_string();
    settings.active_profile_id = Some(provider_id.to_string());
    true
}

fn browser_can_mirror_address(focused: bool, input: &str, baseline: &str) -> bool {
    !focused || input == baseline
}

/// GPUI's logical focus is distinct from Win32 keyboard focus. A native browser
/// child can retain the OS focus after the workbench has focused the editor.
fn reclaim_native_composer_focus(window: &Window) {
    #[cfg(windows)]
    if let Some(parent) = window_parent_hwnd(window) {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
        use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsChild};
        let parent = HWND(parent as *mut _);
        // No foreground activation or focus stealing from another application.
        // This is called only when the application intentionally focuses its composer.
        unsafe {
            if GetForegroundWindow() == parent {
                let current = GetFocus();
                if current != parent && (current.0.is_null() || IsChild(parent, current).as_bool())
                {
                    let _ = SetFocus(Some(parent));
                }
            }
        }
    }
    #[cfg(not(windows))]
    let _ = window;
}

/// The platform window handle of `window`, used to parent the WebView2 host.
pub(crate) fn window_parent_hwnd(window: &Window) -> Option<isize> {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let native: &dyn HasWindowHandle = window;
        if let Ok(handle) = native.window_handle()
            && let RawWindowHandle::Win32(win32) = handle.as_raw()
        {
            return Some(win32.hwnd.get());
        }
        None
    }

    #[cfg(not(windows))]
    {
        let _ = window;
        None
    }
}
/// `true` when a successful call of `tool_name` may have changed files inside the workspace, which
/// invalidates the worktree diff the drawer is showing.
fn tool_may_change_workspace_files(tool_name: &str) -> bool {
    matches!(tool_name, "edit_file" | "write_file")
}

/// `true` when `event` reports the outcome of a merge attempt. Those events rewrite the base branch
/// and can delete the worktree, so the cached diff summary must be refetched even though no tool
/// ran.
fn worktree_event_invalidates_diff(event: &BridgeEvent, active: Option<&SessionId>) -> bool {
    match event {
        BridgeEvent::WorktreeMerged { session_id, .. }
        | BridgeEvent::WorktreeMergeConflict { session_id, .. }
        | BridgeEvent::WorktreeMergeMainDirty { session_id, .. }
        | BridgeEvent::WorktreeMergeSourceDirty { session_id, .. } => Some(session_id) == active,
        _ => false,
    }
}

/// A bridge call appended one row to the active timeline.
const APPENDED: WorkbenchEffect = WorkbenchEffect {
    repaint: true,
    active_scroller_reset: false,
    active_appended: true,
    active_updated_last: false,
};

/// Resolves a stable shortcut command id to the GPUI action it dispatches.
///
/// This is the only place that knows the mapping, so the table in [`crate::shortcuts`] stays
/// authoritative for labels, defaults and contexts while this module owns the actions.
pub(crate) struct ShortcutCommand;

impl ShortcutCommand {
    /// The action bound to `id`, or `None` for an unknown id.
    pub(crate) fn action_for(id: &str) -> Option<Box<dyn Action>> {
        let action: Box<dyn Action> = match id {
            "cancel_turn" => Box::new(CancelTurn),
            "toggle_search" => Box::new(ToggleSearch),
            "new_chat" => Box::new(NewChat),
            "toggle_sidebar" => Box::new(ToggleSidebar),
            "toggle_drawer" => Box::new(ToggleDrawer),
            "toggle_fullscreen" => Box::new(ToggleFullscreen),
            "toggle_settings" => Box::new(ToggleSettings),
            "toggle_shortcuts" => Box::new(ToggleShortcuts),
            "attach_image" => Box::new(AttachImage),
            _ => return None,
        };
        Some(action)
    }
}

/// Parses a key-context source into the predicate a binding is gated on.
fn shortcut_predicate(context: Option<&str>) -> Option<Rc<KeyBindingContextPredicate>> {
    context
        .and_then(|source| KeyBindingContextPredicate::parse(source).ok())
        .map(Rc::new)
}

/// Builds one binding, returning `None` when the keystroke cannot be parsed.
///
/// A corrupt user override must not panic the way `KeyBinding::new` would, so callers fall
/// back to the default keystroke instead.
fn load_binding(
    keystroke: &str,
    action: Box<dyn Action>,
    context: Option<&str>,
    cx: &App,
) -> Option<KeyBinding> {
    KeyBinding::load(
        keystroke,
        action,
        shortcut_predicate(context),
        false,
        None,
        cx,
    )
    .ok()
}

/// Installs every shortcut with its default keystroke.
///
/// Called once during app start-up; user overrides arrive later through
/// [`QuenchApp::apply_keybindings`] when the settings file has been read.
pub fn init(cx: &mut App) {
    let mut bindings = Vec::with_capacity(crate::shortcuts::SHORTCUTS.len());
    for shortcut in crate::shortcuts::SHORTCUTS.iter() {
        let Some(action) = ShortcutCommand::action_for(shortcut.id) else {
            continue;
        };
        match load_binding(shortcut.default_keystroke, action, shortcut.context, cx) {
            Some(binding) => bindings.push(binding),
            None => tracing::warn!(
                shortcut = shortcut.id,
                keystroke = shortcut.default_keystroke,
                "built-in shortcut does not parse"
            ),
        }
    }
    cx.bind_keys(bindings);
}

fn root_needs_animation_frame(dock: bool, approval: bool, composer: bool) -> bool {
    dock || approval || composer
}

#[cfg(all(test, windows, feature = "ui-test-support"))]
#[path = "app_frame_pacing_tests.rs"]
mod frame_pacing_tests;

/// Window options for the workbench: 1160 脳 780, titled `Quench`.
pub fn window_options() -> WindowOptions {
    // The marker is process-local and only set by the isolated QA launcher.
    // An optimized preview can therefore be identified without changing normal titles.
    let title = match std::env::var("QUENCH_DEBUG_PREVIEW").as_deref() {
        Ok("1") => "Quench · 调试预览",
        Ok("menu") => "Quench · 菜单调试预览",
        Ok("projects") => "Quench · 项目调试预览",
        _ => WINDOW_TITLE,
    };
    WindowOptions {
        window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds {
            origin: Default::default(),
            size: gpui_kit::size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)),
        })),
        titlebar: Some(gpui_kit::TitlebarOptions {
            title: Some(SharedString::from(title)),
            ..TitleBar::title_bar_options()
        }),
        // Animate on the display's native VSync clock (60–240Hz+). A settled UI requests
        // zero animation frames; retain the framework's separate thermal/power limits.
        inactive_frame_interval: None,
        ..TitleBar::window_options()
    }
}

/// Target of a timeline toggle click (a tool card, a thinking block, or a compaction divider).
enum TimelineToggleKey {
    Tool(String),
    Reasoning(crate::state::ItemId),
    Compacted(crate::state::ItemId),
}

fn timeline_toggle_key(item: &crate::state::TimelineItem) -> Option<TimelineToggleKey> {
    match item {
        crate::state::TimelineItem::ToolCallCard { call_id, .. } => {
            Some(TimelineToggleKey::Tool(call_id.clone()))
        }
        crate::state::TimelineItem::AssistantMessage { id, .. } => {
            Some(TimelineToggleKey::Reasoning(*id))
        }
        crate::state::TimelineItem::ContextCompacted { id, .. } => {
            Some(TimelineToggleKey::Compacted(*id))
        }
        _ => None,
    }
}

/// A single open card, identified by its stable project id, regardless of display order.
fn toggle_project_card_id(expanded: &mut Option<String>, project: String) {
    *expanded = (expanded.as_deref() != Some(project.as_str())).then_some(project);
}

/// Only a completion for the same form submission consumes the request.
fn take_matching_project_add(
    pending: &mut Option<(u64, bool)>,
    incoming: Option<u64>,
) -> Option<bool> {
    let (expected, clone) = (*pending)?;
    if incoming != Some(expected) {
        return None;
    }
    *pending = None;
    Some(clone)
}

/// Wraps a closure that needs the app entity again, so panels can report intents.
type AppCallback = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

/// Tracks the off-thread check for deleted project folders.
///
/// `is_dir` can block for seconds on a sleeping disk or a dead network share, so it never runs
/// inside a frame. Render starts at most one check and reads the last finished answer.
#[derive(Default)]
struct WorkspacePresence {
    stamp: Option<crate::state::IndexStamp>,
    checked: Option<std::time::Instant>,
    in_flight: bool,
    paths: std::sync::Arc<Vec<PathBuf>>,
}

fn callback(
    weak: WeakEntity<QuenchApp>,
    run: impl Fn(&mut QuenchApp, &mut Window, &mut Context<QuenchApp>) + 'static,
) -> AppCallback {
    std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
        let _ = weak.update(cx, |app, cx| run(app, window, cx));
    })
}

/// Which pane boundary is currently being drag-resized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResizePane {
    Reading,
    Sidebar,
    Drawer,
}

#[derive(Default)]
struct ExitConfirmation {
    pending: bool,
}

#[derive(PartialEq, Eq, Debug)]
enum ExitAction {
    Close,
    Prompt,
    Wait,
}

impl ExitConfirmation {
    fn request(&mut self, interrupts_tasks: bool) -> ExitAction {
        if self.pending {
            ExitAction::Wait
        } else if interrupts_tasks {
            self.pending = true;
            ExitAction::Prompt
        } else {
            ExitAction::Close
        }
    }

    fn answer(&mut self, answer: Option<usize>) -> bool {
        std::mem::take(&mut self.pending) && answer == Some(1)
    }
}

/// Only the exact bridge response can consume a manual retry. A session switch
/// invalidates automatic resubmission even when the user switches back.
#[derive(Default)]
struct ManualRerun {
    serial: u64,
    pending: Option<(SessionId, u64, u64, crate::state::ItemId)>,
}
impl ManualRerun {
    fn begin(&mut self, session: SessionId, epoch: u64, card: crate::state::ItemId) -> Option<u64> {
        if self.pending.is_some() {
            return None;
        }
        self.serial = self.serial.checked_add(1)?;
        self.pending = Some((session, self.serial, epoch, card));
        Some(self.serial)
    }
    fn finish(
        &mut self,
        session: &SessionId,
        ticket: Option<u64>,
        epoch: u64,
    ) -> Option<crate::state::ItemId> {
        if !self
            .pending
            .as_ref()
            .is_some_and(|(id, n, _, _)| id == session && Some(*n) == ticket)
        {
            return None;
        }
        self.pending
            .take()
            .and_then(|(_, _, at, card)| (at == epoch).then_some(card))
    }
}

/// Never discard either the rewound turn prompt or an existing unsent draft.
fn merge_rewound_draft(existing: &str, prompt: &str) -> String {
    if prompt.is_empty() {
        existing.to_owned()
    } else if existing.trim().is_empty() || existing == prompt {
        prompt.to_owned()
    } else {
        format!("{prompt}\n\n{existing}")
    }
}

/// Returns `true` when a window-anchored context menu (snapped within an 8px margin)
/// extends into the right docked browser pane starting at `browser_left`.
fn floating_menu_overlaps_browser(
    raw_x: f32,
    menu_w: f32,
    viewport_w: f32,
    browser_left: f32,
) -> bool {
    let max_x = (viewport_w - menu_w - 8.0).max(8.0);
    let left = raw_x.clamp(8.0, max_x);
    left + menu_w > browser_left
}

#[cfg(test)]
mod manual_rerun_tests {
    use super::*;
    #[test]
    fn double_click_stale_receipt_and_reentered_session_never_replay() {
        let a = SessionId::new("a").unwrap();
        let b = SessionId::new("b").unwrap();
        let mut gate = ManualRerun::default();
        let first = gate.begin(a.clone(), 1, 17).unwrap();
        assert_eq!(gate.begin(a.clone(), 1, 17), None);
        assert_eq!(gate.begin(b.clone(), 2, 17), None);
        assert!(gate.finish(&a, None, 1).is_none());
        assert!(gate.finish(&b, Some(first), 1).is_none());
        assert!(
            gate.finish(&a, Some(first), 3).is_none(),
            "switch away and back"
        );
        let next = gate.begin(a.clone(), 3, 17).unwrap();
        assert_ne!(first, next);
        assert!(gate.finish(&a, Some(first), 3).is_none());
        assert_eq!(gate.finish(&a, Some(next), 3), Some(17));
        assert!(gate.finish(&a, Some(next), 3).is_none());
    }

    #[test]
    fn merge_rewound_draft_never_discards_prompt_or_existing_draft() {
        assert_eq!(merge_rewound_draft("", "deploy now"), "deploy now");
        assert_eq!(merge_rewound_draft("   \n", "deploy now"), "deploy now");
        assert_eq!(
            merge_rewound_draft("deploy now", "deploy now"),
            "deploy now"
        );
        assert_eq!(
            merge_rewound_draft("follow up note", "deploy now"),
            "deploy now\n\nfollow up note"
        );
        assert_eq!(merge_rewound_draft("existing", ""), "existing");
    }

    #[test]
    fn floating_menu_hides_browser_only_when_it_actually_overlaps() {
        // 1440px window with a 560px docked browser pane starting at x=880.
        assert!(!super::floating_menu_overlaps_browser(
            180., 248., 1440., 880.
        ));
        assert!(!super::floating_menu_overlaps_browser(
            631., 248., 1440., 880.
        ));
        assert!(super::floating_menu_overlaps_browser(
            640., 248., 1440., 880.
        ));
        assert!(super::floating_menu_overlaps_browser(
            1400., 228., 1440., 880.
        ));
    }
}

/// The root view of the workbench.
pub struct QuenchApp {
    /// GPUI-free multi-session state.
    workbench: WorkbenchState,
    /// Kernel bridge; `None` when the runtime is not running.
    bridge: Option<TokioAgentBridge>,
    /// Virtual list powering the timeline.
    scroller: Entity<MessageScrollerState>,
    /// Multiline composer input.
    textarea: Entity<TextareaState>,
    /// Optional rejection reason.
    reason_input: Entity<InputState>,
    /// Inline session-title editor.
    rename_input: Entity<InputState>,
    project_name_input: Entity<InputState>,
    /// `Ctrl+K` Search & Command Palette input.
    search_input: Entity<InputState>,
    composer_model_search: Entity<InputState>,
    composer_model_highlight: Option<usize>,
    composer_model_scroll: gpui_kit::ScrollHandle,
    composer_model_save: Option<crate::views::composer::ComposerModelChoice>,
    composer_model_target: Option<SessionId>,
    /// Dispatch this explicit plan action only after its execution setting was saved.
    execute_plan_after_save: Option<SessionId>,
    inspector_focus: FocusHandle,
    inspector_scroll: gpui_kit::ScrollHandle,
    composer_model_focus: FocusHandle,
    composer_reasoning_focus: FocusHandle,
    composer_reasoning_slider: Entity<gpui_kit::base::slider::SliderState>,
    _composer_reasoning_subscription: Subscription,
    composer_model_source: Option<crate::views::composer::ComposerModelSource>,
    composer_model_recents: Vec<(String, String)>,
    composer_reset_model_query: bool,
    composer_focus_after_picker: bool,
    composer_mode_focus: FocusHandle,
    composer_mode_rows: [FocusHandle; 3],
    drawer_launcher_focus: FocusHandle,
    drawer_tab_close_focus: FocusHandle,
    dock_tabs_scroll: gpui_kit::ScrollHandle,
    dock_tabs_reveal: std::cell::Cell<Option<(DockTab, usize, u32)>>,
    file_preview_tabs_scroll: gpui_kit::ScrollHandle,
    file_preview_tabs_reveal: std::cell::Cell<Option<(u64, u32)>>,
    composer_permission_focus: FocusHandle,
    composer_permission_rows: [FocusHandle; 3],
    _composer_model_search_subscription: Subscription,
    layout: crate::motion::Layout,
    left_dock: crate::motion::Dock,
    right_dock: crate::motion::Dock,
    pane_motion: crate::motion::PaneMotion,
    composer_dock: crate::motion::ComposerDockMotion,
    composer_send_epoch: u64,
    approval_motion: crate::motion::ApprovalMotion,
    motion_trace: Option<crate::motion::DockRenderTrace>,
    home_recents: crate::views::home::HomeRecents,
    workspace_presence: WorkspacePresence,
    /// Width of the Mist icon rail; zero in every other style.
    rail_width: f32,
    /// Locale, style and turn state the composer placeholder was last written for.
    placeholder_key: Option<(Locale, bool, u8)>,
    approval_trace: Option<crate::motion::DockRenderTrace>,
    palette_scroll: gpui_kit::ScrollHandle,
    lookup_task: Option<Task<()>>,
    settings_focus: crate::views::settings::SettingsFocus,
    settings_error: Option<(SettingsTab, String)>,
    pending_file_prompt: Option<crate::bridge::FileChange>,
    requested_update: Option<quench_core::ReleaseAsset>,
    update_launching: bool,
    #[cfg(windows)]
    update_attempt: Option<crate::update_handoff::attempt::Attempt>,
    last_update_blockers: Vec<&'static str>,
    /// Safe, local-only update notice; never a provider URL or raw OS error.
    update_handoff_notice: Option<String>,
    /// Dropping this process-local one-package consent cancels the pending idle check.
    deferred_update: Option<Task<()>>,
    /// Active 320ms ease-out theme/style crossfade `(from, to, started_at)`.
    theme_transition: Option<(ThemeTokens, ThemeTokens, std::time::Instant)>,
    theme_transition_task: Option<Task<()>>,
    /// Keep dispatch paused until the preceding bridge field is dropped during teardown.
    #[cfg(windows)]
    update_exit_lease: Option<tokio::sync::watch::Sender<()>>,
    /// Coalesce repeated X, Alt+F4 and tray quit requests into one confirmation.
    exit_confirmation: ExitConfirmation,
    /// True once confirmed shutdown is draining on a helper thread so the UI stays responsive.
    exit_in_progress: bool,
    unavailable_workspace: Option<(PathBuf, PathBuf)>,
    /// Sidebar session filter input.
    filter_input: Entity<InputState>,
    /// Provider-profile fields bound by the settings panel.
    settings_inputs: SettingsInputs,
    provider_setup_test: Option<(String, ProviderProfile)>,
    provider_model_request: Option<(String, ProviderProfile)>,
    provider_save_pending: Option<ProviderProfile>,
    provider_setup_test_serial: u64,
    /// Monotonic token cancelling stale debounced auto-fetch timers in Provider Editor.
    provider_auto_fetch_serial: u64,
    /// In-flight background refresh triggered from the composer model picker: `(request_id, profile_id)`.
    composer_model_refresh: Option<(String, String)>,
    editing_subagent: Option<String>,
    editing_mcp_server: Option<String>,
    mcp_details: Option<String>,
    mcp_confirm_delete: Option<String>,
    mcp_admin_pending: Option<Vec<McpServerConfig>>,
    mcp_editor_http: bool,
    mcp_editor_pending: Option<McpServerConfig>,
    pending_mcp_editor_return_focus: bool,
    editing_workspace_mode: Option<(PathBuf, String)>,
    mode_editor_tab: crate::views::settings::ModeEditorTab,
    editing_workspace_skill: Option<(PathBuf, String)>,
    skill_form_owner: Option<(PathBuf, quench_core::SkillScope)>,
    skill_form_revision: u64,
    skill_group_collapsed: [bool; 2],
    skill_filter: crate::views::settings::SkillCatalogFilter,
    skill_source_filter: Option<crate::views::settings::SkillCatalogGroup>,
    skill_list_scroll: Option<gpui_kit::Point<gpui_kit::Pixels>>,
    skill_read_only: bool,
    skill_edit_ready: bool,
    pending_skill_edit: Option<(String, String, String)>,
    bound_shortcut_overrides: std::collections::BTreeMap<String, String>,
    /// Commit message used by the worktree merge panel.
    commit_message_input: Entity<InputState>,
    /// Address bar of the embedded browser panel.
    browser_address_input: Entity<InputState>,
    /// Inline path input inside the Files tab for creating a new file or folder.
    file_create_input: Entity<InputState>,
    /// Syntax-highlighted read-only editor state for the right-side Files preview pane.
    preview_editor: Entity<gpui_kit::component::input::EditorState>,
    /// Last synced `(path, preview_revision, highlight_line)` for `preview_editor`.
    preview_editor_sync_key: Option<(String, u64, Option<usize>)>,
    /// Command input inside the built-in Terminal tab.
    terminal_command_input: Entity<InputState>,
    /// Command queued to execute as soon as a newly opened built-in terminal tab becomes ready.
    pending_terminal_command: Option<String>,
    /// Native persistent system tray icon attached to the main window (removed cleanly on drop).
    tray_icon: Option<crate::tray::PersistentTrayIcon>,
    /// Only the primary workbench persists a restorable, normal window rectangle.
    window_placement: Option<crate::window_placement::Tracker>,
    _placement_bounds_subscription: Subscription,
    _placement_display_subscription: Subscription,
    /// Cached native window handle for taskbar attention flash.
    native_hwnd: Option<isize>,
    /// Focus target for the root view (receives `Esc` and shortcuts).
    focus_handle: FocusHandle,
    /// Kept alive so the composer keeps forwarding `Enter` presses.
    _composer_subscription: Subscription,
    /// Kept alive so search input edits filter live.
    _search_subscription: Subscription,
    /// Kept alive so the sidebar filter narrows the session list live.
    _filter_subscription: Subscription,
    /// Kept alive so `Enter` in the browser address bar navigates.
    _browser_subscription: Subscription,
    /// Kept alive so `Enter` submits inline rename, project rename, file creation, and denial reason inputs.
    _inline_submit_subscriptions: Vec<Subscription>,
    /// Kept alive so the Settings Studio search bar filters tabs live.
    _settings_search_subscription: Subscription,
    _project_query_subscription: Subscription,
    _catalog_query_subscriptions: [Subscription; 3],
    _provider_model_search_subscription: Subscription,
    _provider_secondary_search_subscriptions: Vec<Subscription>,
    _provider_discovery_input_subscriptions: Vec<Subscription>,
    _provider_manual_model_subscription: Subscription,
    catalog_queries: [String; 3],
    catalog_editor: Option<SettingsTab>,
    project_add_serial: u64,
    project_add_request: Option<(u64, bool)>,
    clear_project_clone_fields: bool,
    projects_sort_by_name: bool,
    expanded_project_card: Option<String>,
    scheduled_create_open: bool,
    project_query: String,
    relocate_destination: Option<std::path::PathBuf>,
    /// Last native child visibility, physical bounds, drag passthrough and theme, keyed by WRY HWND.
    browser_host_visible: Option<(isize, bool)>,
    browser_host_bounds: Option<(isize, [i32; 4])>,
    browser_host_passthrough: Option<(isize, bool)>,
    browser_host_theme: Option<(isize, bool, u32)>,
    /// Last address reported by WebView2, independent of the local edit draft.
    browser_synced_url: Option<String>,
    /// Text last filled by the host or explicitly submitted, not an unsent draft.
    browser_address_baseline: String,
    browser_input_tab: Option<(SessionId, u64)>,
    browser_input_drafts: std::collections::HashMap<(SessionId, u64), String>,
    browser_input_reset: bool,
    browser_restore_requested: bool,
    /// Pending URL requested by a page (`target="_blank"` / `window.open`) to open in a new tab.
    pending_browser_new_tab_url: Option<String>,
    /// Kept alive so the composer autocomplete panel owns arrow/Tab/Enter/Esc keys.
    _key_interceptor: Subscription,
    /// Index of the idle composer placeholder hint currently shown.
    /// Background event pump.
    pump: Option<Task<()>>,
    /// Cancels the idle update timer when this workbench or its bridge goes away.
    automatic_update_task: Option<Task<()>>,
    open_folder_task: Option<Task<()>>,
    /// Number of timeline items the scroller currently knows about.
    rendered_items: usize,
    /// Which session the virtual list currently describes, even between
    /// a reducer changing the selection and its subsequent layout reset.
    scroller_session: Option<SessionId>,
    /// Startup failure rendered above the timeline, if any.
    startup_error: Option<String>,
    /// Set on startup restore or explicit navigation, including a pending new-chat request.
    initial_sessions_loaded: bool,
    /// Deferred sync of settings inputs when settings arrive before a `Window` is in hand.
    pending_settings_sync: bool,
    pending_provider_setup_saved_focus: bool,
    /// Deferred default commit message fill when opening the worktree panel.
    /// Deferred placeholder refresh once the persisted language has been applied.
    pending_placeholder_sync: bool,
    /// Images the user attached to the composer with a paste, not sent yet.
    pending_images: Vec<String>,
    /// Session currently awaiting a `TurnRewound` response so the failed turn can be auto-retried.
    manual_rerun: ManualRerun,
    /// Open `重新运行整轮` confirmation prompt `(session_id, failure_card_id)` so rapid clicks cannot open duplicates.
    rerun_dialog_open: Option<(SessionId, crate::state::ItemId)>,
    /// Sessions currently awaiting a `ForkTurn` / `ForkUserEntry` / `RewindTurn` reply (blocks double-clicks).
    turn_action_inflight: std::collections::HashSet<SessionId>,
    image_drafts: std::collections::HashMap<SessionId, Vec<String>>,
    attachment_jobs: std::collections::HashMap<SessionId, usize>,
    attachment_pickers: usize,
    draft_owner: Option<SessionId>,
    composer_owner_pending: bool,
    sync_draft: bool,
    pending_voice_text: std::collections::HashMap<SessionId, String>,
    session_epoch: u64,
    // Changes on any transcript reset (including a same-session rewind).
    timeline_epoch: u64,
    switching: Option<SessionId>,
    session_preview_serial: u64,
    failed_session_previews: std::collections::HashSet<SessionId>,
    session_scroll_anchors: Vec<(SessionId, gpui_kit::ListOffset)>,
    loading: bool,
    pending_worktree_msg_sync: bool,
    pending_memory_sync: bool,
    pending_preview_url: Option<String>,
    pending_hit: Option<(SessionId, usize)>,
    highlighted_block: Option<usize>,
    highlight_epoch: u64,
    /// Active drag-to-resize boundary, if the user is dragging the sidebar or right drawer edge.
    dragging_pane: Option<ResizePane>,
    drawer_grab_inset: f32,
    /// Transient bottom-right feedback toast (`(serial, message)`).
    toast: Option<(u64, SharedString)>,
    toast_serial: u64,
    agent_run_tick_pending: bool,
}

impl QuenchApp {
    /// Builds the workbench, starting the agent bridge for `config` and loading the sessions.
    pub fn new(
        config: AgentConfig,
        owns_data_directory: bool,
        browser_archive: crate::browser_workspace::Archive,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build::<true>(config, owns_data_directory, browser_archive, window, cx)
    }

    // The native UI regression test mounts this exact window without starting a runtime,
    // inspecting existing sessions, installing a tray icon, or persisting window state.
    fn build<const DESKTOP_IO: bool>(
        config: AgentConfig,
        owns_data_directory: bool,
        browser_archive: crate::browser_workspace::Archive,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut workbench = WorkbenchState::new(config.workspace.clone(), config.model.clone());
        workbench.browser_archive = browser_archive;
        workbench.active_context_window_tokens = config.effective_context_window_tokens();
        apply_style_to_gpui(workbench.ui_style, workbench.theme_mode, cx);
        let desktop_root = DESKTOP_IO.then(|| quench_core::data_root().ok()).flatten();
        let (bridge, events, startup_error) =
            match DESKTOP_IO.then(|| TokioAgentBridge::start(config.clone())) {
                None => (None, None, None),
                Some(Ok((bridge, events))) => {
                    if let Err(error) = bridge.send(BridgeCommand::LoadSettings) {
                        tracing::warn!(%error, "failed to request the settings");
                    }
                    if let Err(error) = bridge.send(BridgeCommand::LoadProjects) {
                        tracing::warn!(%error, "failed to request projects");
                    }
                    let load_sessions = BridgeCommand::LoadDesktopSessions {
                        marker_root: desktop_root.clone(),
                        prune: owns_data_directory,
                    };
                    if let Err(error) = bridge.send(load_sessions) {
                        tracing::warn!(%error, "failed to request the session list");
                    }
                    (Some(bridge), Some(events), None)
                }
                Some(Err(error)) => {
                    let message = format!("failed to start the agent runtime: {error}");
                    (None, None, Some(message))
                }
            };

        let locale = workbench.locale;
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        let textarea = cx.new(|cx| {
            let mut state =
                TextareaState::new(window, cx).placeholder(t(locale, TextKey::ComposerPlaceholder));
            state.set_submit_on_enter(workbench.settings.enter_to_send.unwrap_or(true), cx);
            state
        });
        let reason_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(locale, TextKey::RejectFeedbackPlaceholder))
        });
        let rename_input = cx.new(|cx| InputState::new(window, cx));
        let project_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Project display name"));
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(locale, TextKey::SearchPlaceholder))
        });
        let composer_model_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(locale, TextKey::ComposerFindModel))
        });
        let composer_model_search_subscription = cx.subscribe_in(
            &composer_model_search,
            window,
            |this: &mut Self, _, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) && this.workbench.model_menu_open {
                    this.composer_model_highlight = None;
                    this.composer_model_scroll.set_offset(Default::default());
                    cx.notify();
                }
            },
        );
        let composer_model_focus = cx.focus_handle();
        let composer_reasoning_focus = cx.focus_handle();
        use gpui_kit::base::slider::{SliderEvent, SliderState, SliderValue};
        let composer_reasoning_slider = cx.new(|_| SliderState::new().min(0.).max(3.).step(1.));
        let composer_reasoning_subscription = cx.subscribe_in(
            &composer_reasoning_slider,
            window,
            |this: &mut Self, _, event: &SliderEvent, _window, cx| {
                if !this.workbench.model_menu_open || this.composer_model_blocked() {
                    return;
                }
                // The native range owns mouse capture, click, keyboard and
                // accessibility. Do not persist while the thumb is moving.
                match event {
                    SliderEvent::Change(_) => cx.notify(),
                    SliderEvent::Release(SliderValue::Single(value)) => {
                        if let Some(level) = crate::views::composer::LEGACY_THINKING_LEVELS
                            .get(value.round() as usize)
                        {
                            this.choose_thinking_level(*level, cx);
                        }
                    }
                    SliderEvent::Release(_) => {}
                }
            },
        );
        let composer_mode_focus = cx.focus_handle();
        let composer_mode_rows = std::array::from_fn(|_| cx.focus_handle());
        let drawer_launcher_focus = cx.focus_handle();
        let drawer_tab_close_focus = cx.focus_handle();
        let composer_permission_focus = cx.focus_handle();
        let composer_permission_rows = std::array::from_fn(|_| cx.focus_handle());
        let filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(locale, TextKey::FilterProjectsPlaceholder))
        });
        let filter_subscription = cx.subscribe_in(
            &filter_input,
            window,
            |this: &mut Self, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = state.read(cx).value().to_string();
                    this.workbench.set_sidebar_filter(query);
                    cx.notify();
                }
            },
        );
        // Composer autocomplete owns Up/Down/Enter/Tab/Esc while it is open. GPUI dispatches
        // keystroke interceptors before the keymap, so this wins over the input's own bindings.
        let close_app = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            close_app
                .update(cx, |app: &mut Self, cx| app.may_close(window, cx))
                .unwrap_or(true)
        });
        let weak_app = cx.weak_entity();
        let key_interceptor = cx.intercept_keystrokes(move |event, window, cx| {
            let consumed = weak_app
                .update(cx, |app, cx| {
                    if app.composer_owner_pending && !app.update_launching {
                        app.sync_composer_editor(window, cx);
                    }
                    // Shortcut recording outranks everything: while a row is armed the next
                    // keystroke belongs to the recorder, never to the composer or the keymap.
                    if app.update_launching {
                        if event.keystroke.key == "escape" {
                            app.cancel_update_and_return(window, cx);
                        }
                        // Let the visible cancel button receive keyboard focus/activation,
                        // but never dispatch workspace shortcuts while the idle lease is held.
                        return !(event.keystroke.modifiers == Default::default()
                            && matches!(event.keystroke.key.as_str(), "tab" | "enter" | "space"));
                    }
                    app.handle_shortcut_recording_key(&event.keystroke, window, cx)
                        || app.handle_composer_picker_key(event, window, cx)
                        || app.handle_completion_key(event, window, cx)
                })
                .unwrap_or(false);
            if consumed {
                cx.stop_propagation();
            }
        });
        let settings_inputs = SettingsInputs::new(locale, window, cx);
        let commit_message_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t(locale, TextKey::CommitMessage)));
        let browser_address_input = cx
            .new(|cx| InputState::new(window, cx).placeholder(t(locale, TextKey::BrowserTabHint)));
        let file_create_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("path/to/new_file.rs"));
        let preview_editor = cx.new(|cx| {
            gpui_kit::component::input::EditorState::new(window, cx)
                .line_number(true)
                .soft_wrap(false)
                .searchable(true)
        });
        let terminal_command_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(match locale {
                Locale::ZhCn => "输入命令并按 Enter 在内置终端运行…",
                Locale::ZhTw => "輸入指令並按 Enter 在內建終端機執行…",
                _ => "Type a command and press Enter…",
            })
        });
        let window_placement = desktop_root.clone().and_then(|root| {
            crate::window_placement::Tracker::start(root, !cfg!(windows) || owns_data_directory)
        });
        let placement_bounds_subscription = cx
            .observe_window_bounds(window, |app: &mut Self, window, cx| {
                app.record_placement(window, cx)
            });
        let placement_display_subscription = cx
            .observe_window_display(window, |app: &mut Self, window, cx| {
                app.record_placement(window, cx)
            });
        let initial = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let _ = initial.update(cx, |app, cx| app.record_placement(window, cx));
        });
        let native_hwnd = DESKTOP_IO.then(|| window_parent_hwnd(window)).flatten();
        #[cfg(windows)]
        if let Some(hwnd) = native_hwnd {
            crate::window_placement::enable_native_window_transitions(hwnd);
        }
        let tray_icon = native_hwnd.map(|hwnd| {
            let icon = crate::tray::PersistentTrayIcon::attach(hwnd, "Quench — Coding Agent");
            icon.set_locale(locale);
            icon
        });
        let focus_handle = cx.focus_handle();
        let composer_subscription =
            crate::views::composer::subscribe(&textarea, window, cx, |this, intent, cx| {
                this.handle_composer_intent(intent, cx)
            });
        // The address bar has no per-key hook of its own: `PressEnter` arrives as an input event.
        let browser_subscription = cx.subscribe_in(
            &browser_address_input,
            window,
            |this: &mut Self, state, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let typed = state.read(cx).value().to_string();
                    if !this.browser_input_reset && !typed.trim().is_empty() {
                        let parent = window_parent_hwnd(window);
                        this.navigate_browser(&typed, parent, cx);
                    }
                }
                InputEvent::Blur => cx.notify(),
                _ => {}
            },
        );
        let inline_submit_subscriptions = vec![
            cx.subscribe_in(
                &rename_input,
                window,
                |this: &mut Self, _state, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.commit_rename(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &project_name_input,
                window,
                |this: &mut Self, state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. })
                        && let Some(owner) = this.workbench.sidebar_project_menu.clone()
                        && let Some(project) = this
                            .workbench
                            .projects
                            .iter()
                            .find(|p| p.path == owner)
                            .cloned()
                    {
                        let name = state.read(cx).value().to_string();
                        this.workbench.project_feedback = None;
                        this.dispatch(
                            BridgeCommand::RenameProject {
                                id: project.id,
                                name,
                            },
                            cx,
                        );
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &file_create_input,
                window,
                |this: &mut Self, state, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        let rel_path = state.read(cx).value().trim().to_string();
                        if !rel_path.is_empty() {
                            let workspace = this.workbench.active_workspace_path();
                            this.dispatch(
                                BridgeCommand::CreateWorkspaceEntry {
                                    workspace,
                                    rel_path,
                                    is_dir: false,
                                },
                                cx,
                            );
                            state.update(cx, |s, cx| s.set_value(String::new(), window, cx));
                        }
                    }
                },
            ),
            cx.subscribe_in(
                &terminal_command_input,
                window,
                |this: &mut Self, _state, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        if this.workbench.terminal_sub_tab
                            == crate::state::TerminalSubTab::Background
                        {
                            this.start_terminal_background(window, cx);
                        } else {
                            this.submit_terminal_command(window, cx);
                        }
                    }
                },
            ),
            cx.subscribe_in(
                &reason_input,
                window,
                |this: &mut Self, _state, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.reject(window, cx);
                    }
                },
            ),
        ];
        let search_subscription = cx.subscribe_in(
            &search_input,
            window,
            |this: &mut Self, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let query = state.read(cx).value().to_string();
                    this.workbench.set_search_query(query);
                    this.palette_scroll.set_offset(Default::default());
                    let root = this.workbench.active_workspace_path();
                    let file_cmd = this.workbench.refresh_file_hits(&root);
                    let transcript_cmd = this.workbench.refresh_transcript_hits();
                    this.lookup_task =
                        (file_cmd.is_some() || transcript_cmd.is_some()).then(|| {
                            cx.spawn(async move |this, cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(120))
                                    .await;
                                let _ = this.update(cx, |app, cx| {
                                    if app.workbench.search_open {
                                        if let Some(cmd) = file_cmd {
                                            app.dispatch(cmd, cx);
                                        }
                                        if let Some(cmd) = transcript_cmd {
                                            app.dispatch(cmd, cx);
                                        }
                                    }
                                });
                            })
                        });
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    if this.workbench.search_open
                        && let Some(target) = search_modal::current(&this.workbench)
                    {
                        this.activate_result(target, window, cx);
                    }
                }
                InputEvent::Focus | InputEvent::Blur => {}
            },
        );
        let project_query_subscription = cx.subscribe_in(
            &settings_inputs.project_query,
            window,
            |this: &mut Self, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.settings_inputs.dismiss_project_actions(cx);
                    this.project_query = state.read(cx).value().to_string();
                    cx.notify();
                }
            },
        );
        let catalog_query_subscriptions = std::array::from_fn(|index| {
            cx.subscribe_in(
                &settings_inputs.catalog_query[index],
                window,
                move |this: &mut Self, state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.catalog_queries[index] = state.read(cx).value().to_string();
                        if index == 0 {
                            this.skill_group_collapsed = [false; 2];
                        }
                        cx.notify();
                    }
                },
            )
        });
        let provider_model_search_subscription = cx.subscribe_in(
            &settings_inputs.provider_model_search,
            window,
            |this: &mut Self, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.settings_inputs.provider_model_filter = state.read(cx).value().to_string();
                    this.settings_inputs
                        .provider_catalog_scroll
                        .set_offset(Default::default());
                    cx.notify();
                }
            },
        );
        let provider_secondary_search_subscriptions = [
            (&settings_inputs.provider_chosen_search, false),
            (&settings_inputs.provider_preset_search, true),
        ]
        .into_iter()
        .map(|(field, is_preset)| {
            cx.subscribe_in(
                field,
                window,
                move |this: &mut Self, state, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let value = state.read(cx).value().to_string();
                        if is_preset {
                            this.settings_inputs.provider_preset_query = value;
                        } else {
                            this.settings_inputs.provider_chosen_query = value;
                            this.settings_inputs
                                .provider_configured_scroll
                                .set_offset(Default::default());
                        }
                        cx.notify();
                    }
                },
            )
        })
        .collect();
        let provider_discovery_input_subscriptions =
            [&settings_inputs.api_base, &settings_inputs.api_key]
                .into_iter()
                .map(|field| {
                    cx.subscribe_in(
                        field,
                        window,
                        |this: &mut Self, _, event: &InputEvent, _, cx| {
                            if matches!(event, InputEvent::Change) {
                                this.clear_provider_discovery();
                                this.settings_inputs.provider_enrolled_metadata.clear();
                                this.settings_inputs.provider_catalog_base = this
                                    .settings_inputs
                                    .api_base
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .to_owned();
                                if this.workbench.settings_open
                                    && this.workbench.settings_tab == SettingsTab::Providers
                                    && (this.workbench.provider_editor_open
                                        || this.uses_inline_provider_recovery())
                                {
                                    this.schedule_provider_auto_fetch(550, cx);
                                }
                                cx.notify();
                            }
                        },
                    )
                })
                .collect();
        let provider_manual_model_subscription = cx.subscribe_in(
            &settings_inputs.provider_manual_model,
            window,
            |this: &mut Self, _state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. })
                    && this.workbench.settings_open
                    && this.workbench.settings_tab == SettingsTab::Providers
                {
                    this.add_provider_manual_model(window, cx);
                }
            },
        );
        let settings_search_subscription = cx.subscribe_in(
            &settings_inputs.settings_search,
            window,
            |this: &mut Self, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = state.read(cx).value().to_string();
                    this.workbench.set_settings_search(query);
                    cx.notify();
                }
            },
        );

        let mut app = Self {
            workbench,
            bridge,
            scroller,
            textarea,
            reason_input,
            rename_input,
            project_name_input,
            search_input,
            composer_model_search,
            composer_model_highlight: None,
            composer_model_scroll: Default::default(),
            composer_model_save: None,
            composer_model_target: None,
            execute_plan_after_save: None,
            inspector_focus: cx.focus_handle(),
            inspector_scroll: Default::default(),
            composer_model_focus,
            composer_reasoning_focus,
            composer_reasoning_slider,
            _composer_reasoning_subscription: composer_reasoning_subscription,
            composer_model_source: None,
            composer_model_recents: Vec::new(),
            composer_reset_model_query: false,
            composer_focus_after_picker: false,
            composer_mode_focus,
            composer_mode_rows,
            drawer_launcher_focus,
            drawer_tab_close_focus,
            dock_tabs_scroll: gpui_kit::ScrollHandle::new(),
            dock_tabs_reveal: std::cell::Cell::new(None),
            file_preview_tabs_scroll: gpui_kit::ScrollHandle::new(),
            file_preview_tabs_reveal: std::cell::Cell::new(None),
            composer_permission_focus,
            composer_permission_rows,
            _composer_model_search_subscription: composer_model_search_subscription,
            layout: Default::default(),
            left_dock: Default::default(),
            right_dock: Default::default(),
            pane_motion: Default::default(),
            composer_dock: Default::default(),
            composer_send_epoch: 0,
            approval_motion: Default::default(),
            motion_trace: crate::motion::DockRenderTrace::from_env(),
            home_recents: Default::default(),
            workspace_presence: Default::default(),
            rail_width: 0.,
            placeholder_key: None,
            approval_trace: crate::motion::DockRenderTrace::for_surface("approval"),
            palette_scroll: Default::default(),
            lookup_task: None,
            settings_focus: Default::default(),
            settings_error: None,
            pending_file_prompt: None,
            requested_update: None,
            update_launching: false,
            #[cfg(windows)]
            update_attempt: None,
            update_handoff_notice: None,
            last_update_blockers: Vec::new(),
            deferred_update: None,
            theme_transition: None,
            theme_transition_task: None,
            #[cfg(windows)]
            update_exit_lease: None,
            exit_confirmation: ExitConfirmation::default(),
            exit_in_progress: false,
            unavailable_workspace: None,
            filter_input,
            settings_inputs,
            provider_setup_test: None,
            provider_model_request: None,
            provider_save_pending: None,
            provider_setup_test_serial: 0,
            provider_auto_fetch_serial: 0,
            composer_model_refresh: None,
            editing_subagent: None,
            editing_mcp_server: None,
            mcp_details: None,
            mcp_confirm_delete: None,
            mcp_admin_pending: None,
            mcp_editor_http: false,
            mcp_editor_pending: None,
            pending_mcp_editor_return_focus: false,
            editing_workspace_mode: None,
            mode_editor_tab: Default::default(),
            editing_workspace_skill: None,
            skill_form_owner: None,
            skill_form_revision: 0,
            skill_group_collapsed: [false; 2],
            skill_filter: Default::default(),
            skill_source_filter: None,
            skill_list_scroll: None,
            skill_read_only: false,
            skill_edit_ready: false,
            pending_skill_edit: None,
            bound_shortcut_overrides: Default::default(),
            commit_message_input,
            browser_address_input,
            file_create_input,
            preview_editor,
            preview_editor_sync_key: None,
            terminal_command_input,
            pending_terminal_command: None,
            tray_icon,
            window_placement,
            _placement_bounds_subscription: placement_bounds_subscription,
            _placement_display_subscription: placement_display_subscription,
            native_hwnd,
            focus_handle,
            _composer_subscription: composer_subscription,
            _search_subscription: search_subscription,
            _filter_subscription: filter_subscription,
            _key_interceptor: key_interceptor,
            _browser_subscription: browser_subscription,
            _inline_submit_subscriptions: inline_submit_subscriptions,
            _settings_search_subscription: settings_search_subscription,
            _project_query_subscription: project_query_subscription,
            _catalog_query_subscriptions: catalog_query_subscriptions,
            _provider_model_search_subscription: provider_model_search_subscription,
            _provider_secondary_search_subscriptions: provider_secondary_search_subscriptions,
            _provider_discovery_input_subscriptions: provider_discovery_input_subscriptions,
            _provider_manual_model_subscription: provider_manual_model_subscription,
            catalog_queries: Default::default(),
            catalog_editor: None,
            project_add_serial: 0,
            project_add_request: None,
            clear_project_clone_fields: false,
            projects_sort_by_name: false,
            expanded_project_card: None,
            scheduled_create_open: false,
            project_query: String::new(),
            relocate_destination: None,
            pump: None,
            automatic_update_task: None,
            open_folder_task: None,
            rendered_items: 0,
            scroller_session: None,
            startup_error,
            initial_sessions_loaded: false,
            browser_host_visible: None,
            browser_host_bounds: None,
            browser_host_passthrough: None,
            browser_host_theme: None,
            browser_synced_url: None,
            browser_address_baseline: String::new(),
            browser_input_tab: None,
            browser_input_drafts: Default::default(),
            browser_input_reset: true,
            browser_restore_requested: false,
            pending_browser_new_tab_url: None,
            pending_settings_sync: false,
            pending_provider_setup_saved_focus: false,
            pending_placeholder_sync: false,
            pending_worktree_msg_sync: false,
            pending_memory_sync: false,
            pending_preview_url: None,
            pending_images: Vec::new(),
            manual_rerun: Default::default(),
            rerun_dialog_open: None,
            turn_action_inflight: Default::default(),
            image_drafts: Default::default(),
            attachment_jobs: Default::default(),
            attachment_pickers: 0,
            draft_owner: None,
            composer_owner_pending: false,
            sync_draft: false,
            pending_voice_text: Default::default(),
            session_epoch: 0,
            timeline_epoch: 0,
            switching: None,
            session_preview_serial: 0,
            failed_session_previews: Default::default(),
            session_scroll_anchors: Vec::new(),
            loading: false,
            pending_hit: None,
            highlighted_block: None,
            highlight_epoch: 0,
            dragging_pane: None,
            drawer_grab_inset: 0.,
            toast: None,
            toast_serial: 0,
            agent_run_tick_pending: false,
        };
        if let Some(message) = app.startup_error.clone()
            && let Some(state) = app.workbench.active_state_mut()
        {
            state.push_notice(NoticeLevel::Error, message);
        }
        if let Some(parent) = native_hwnd {
            app.dispatch(BridgeCommand::BrowserReparent { parent }, cx);
        }
        if let Some(events) = events {
            app.spawn_pump(events, cx);
            // Check installation identity after initialization; never launch anything on startup.
            cx.on_next_frame(window, move |app, _window, cx| {
                app.dispatch(
                    BridgeCommand::InitializeUpdateCache {
                        primary: owns_data_directory,
                    },
                    cx,
                );
            });
            // Windows supports multiple open windows sharing one data directory. Only the
            // owner schedules network checks; manual checks remain available everywhere.
            // SingleInstanceGuard is currently Windows-only.
            if !cfg!(windows) || owns_data_directory {
                app.start_automatic_update_checks(cx);
            }
            if let Some(root) = desktop_root
                && (!cfg!(windows) || owns_data_directory)
            {
                app.start_open_folder_watcher(root, window, cx);
            }
        }
        app
    }

    /// Watches `<data_root>/open-folder-request.txt` so Windows Explorer's folder context menu
    /// can register and open projects both on cold start and in an already-running instance.
    fn start_open_folder_watcher(
        &mut self,
        data_root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_folder_task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                let ready = this
                    .update(cx, |app, _| app.initial_sessions_loaded)
                    .unwrap_or(false);
                if !ready {
                    continue;
                }
                let root = data_root.clone();
                let Some(folder) = cx
                    .background_executor()
                    .spawn(async move { crate::tray::consume_open_folder_request(&root) })
                    .await
                else {
                    continue;
                };
                if this
                    .update_in(cx, |app, window, cx| {
                        app.workbench.scheduled_page_open = false;
                        app.workbench.settings_open = false;
                        app.dispatch(
                            BridgeCommand::RegisterProjectFolder {
                                path: folder.clone(),
                                request_id: None,
                            },
                            cx,
                        );
                        app.create_session(folder, false, cx);
                        if let Some(tray) = &app.tray_icon {
                            tray.show_for_exit_prompt();
                        }
                        window.activate_window();
                        app.textarea.update(cx, |state, cx| state.focus(window, cx));
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    /// Start after the first window can paint; network and disk I/O stay in the bridge.
    fn start_automatic_update_checks(&mut self, cx: &mut Context<Self>) {
        self.automatic_update_task = Some(cx.spawn(async move |this, cx| {
            let mut delay = Duration::from_secs(5);
            loop {
                cx.background_executor().timer(delay).await;
                let Ok(next) = this.update(cx, |app, cx| {
                    if app.update_launching {
                        return Duration::from_secs(30);
                    }
                    let now = std::time::Instant::now();
                    if let Some(cmd) = app.workbench.begin_update_check(true, now) {
                        app.dispatch_update_operation(cmd, cx);
                    }
                    app.workbench
                        .next_update_check_in(std::time::Instant::now())
                }) else {
                    break;
                };
                // A manual completion may bring a long deadline forward (e.g. an offline
                // retry after 30 min instead of 1 h). Re-read state before that can be due.
                // This only wakes the timer: the monotonic gate prevents extra network calls.
                delay = next.min(Duration::from_secs(5 * 60));
            }
        }));
    }

    /// Wait for real bridge work instead of polling at an unrelated 16 ms cadence.
    /// Small ordered batches and an 8 ms cooperative pause under sustained backlog
    /// keep Win32 input/paint messages responsive even during heavy tool/SSE bursts.
    fn spawn_pump(
        &mut self,
        mut events: tokio::sync::mpsc::UnboundedReceiver<BridgeEvent>,
        cx: &mut Context<Self>,
    ) {
        self.pump = Some(cx.spawn(async move |this, cx| {
            let mut batch = Vec::with_capacity(BRIDGE_EVENTS_PER_SLICE);
            while let Some(first) = events.recv().await {
                collect_bridge_slice(first, &mut events, &mut batch);
                if this
                    .update(cx, |app, cx| {
                        for event in batch.drain(..) {
                            app.apply_bridge_event(event, cx);
                        }
                    })
                    .is_err()
                {
                    return;
                }
                if !events.is_empty() {
                    cx.background_executor()
                        .timer(Duration::from_millis(8))
                        .await;
                }
            }
            let _ = this.update(cx, |app, cx| app.on_runtime_closed(cx));
        }));
    }

    /// Records that the kernel runtime went away.
    fn on_runtime_closed(&mut self, cx: &mut Context<Self>) {
        self.pump = None;
        self.requested_update = None;
        #[cfg(windows)]
        {
            self.update_attempt = None;
        }
        self.update_launching = false;
        self.deferred_update = None;
        self.automatic_update_task = None;
        self.open_folder_task = None;
        let locale = self.workbench.locale;
        let disconnected = || i18n::t(locale, TextKey::RuntimeDisconnected).to_owned();
        if self.workbench.checking_updates {
            self.workbench
                .apply_bridge_event(BridgeEvent::UpdateCheckFinished {
                    release: None,
                    error: Some(disconnected()),
                });
        }
        if self.workbench.downloading_update {
            self.workbench
                .apply_bridge_event(BridgeEvent::UpdateDownloadFinished {
                    ok: false,
                    message: disconnected(),
                });
        }
        if self.startup_error.is_none()
            && let Some(state) = self.workbench.active_state_mut()
        {
            state.push_notice(
                NoticeLevel::Warning,
                i18n::t(locale, TextKey::RuntimeDisconnected),
            );
        }
        self.sync_scroller(APPENDED, cx);
        cx.notify();
    }

    /// Pushes an unlocalised (already formatted) error notice onto the active session.
    #[cfg(windows)]
    pub(crate) fn notify_error_text(&mut self, message: String, cx: &mut Context<Self>) {
        if let Some(state) = self.workbench.active_state_mut() {
            state.push_notice(NoticeLevel::Error, message);
        }
        cx.notify();
    }

    /// Pushes a localised error notice onto the active session, if there is one.
    pub(crate) fn notify_error(&mut self, key: TextKey, cx: &mut Context<Self>) {
        let locale = self.workbench.locale;
        if let Some(state) = self.workbench.active_state_mut() {
            state.push_notice(NoticeLevel::Error, i18n::t(locale, key));
        }
        cx.notify();
    }

    /// Reduces one bridge event into the workbench and keeps the scroller in step.
    pub fn apply_bridge_event(&mut self, mut event: BridgeEvent, cx: &mut Context<Self>) {
        if let BridgeEvent::BrowserScoped {
            owner,
            epoch,
            event: inner,
        } = event
        {
            if owner != self.workbench.active_session_id || epoch != self.workbench.browser_epoch {
                return;
            }
            event = *inner;
        }
        let browser_nav = matches!(
            &event,
            BridgeEvent::BrowserState { .. } | BridgeEvent::BrowserReveal
        );
        let committed_tab = match &event {
            BridgeEvent::BrowserState {
                tab_id,
                address: Some(_),
                ..
            } => Some(*tab_id),
            _ => None,
        };
        if let BridgeEvent::SessionDeleted { session_id } = &event {
            self.browser_input_drafts
                .retain(|(id, _), _| id != session_id);
            if let Some(t) = self.window_placement.as_ref() {
                t.browser(session_id.clone(), None);
            }
        }
        if let BridgeEvent::Agent { session_id, event } = &event {
            match event {
                AgentEvent::SupplementApplied {
                    turn_id,
                    request_id,
                    ..
                } => {
                    self.workbench
                        .settle_supplement(session_id, *turn_id, *request_id, true);
                    self.persist_queued_for(&session_id.clone(), cx);
                }
                AgentEvent::SupplementRejected {
                    turn_id,
                    request_id,
                    ..
                } => {
                    let (draft, intent) = self.workbench.settle_supplement_with_intent(
                        session_id,
                        *turn_id,
                        *request_id,
                        false,
                    );
                    if let Some(draft) = draft {
                        self.restore_supplement_draft(session_id, draft, cx);
                    }
                    if intent == Some(crate::state::WithdrawIntent::MoveToQueue) {
                        self.show_toast(
                            match self.workbench.locale {
                                Locale::ZhCn => "已撤回并移入待发送队列",
                                Locale::ZhTw => "已撤回並移入待傳送佇列",
                                _ => "Moved back to queue",
                            },
                            cx,
                        );
                    }
                    self.persist_queued_for(&session_id.clone(), cx);
                }
                _ => {}
            }
        }
        if let BridgeEvent::ConnectionTestFinished { profile_id, .. } = &mut event
            && profile_id.starts_with("quench-setup-test:")
        {
            if !self
                .provider_setup_test
                .as_ref()
                .is_some_and(|(id, _)| id == profile_id)
            {
                return;
            }
            let (_, tested) = self.provider_setup_test.take().expect("matched setup test");
            let current = self.composed_profile(cx).0;
            if !self.workbench.settings_open || current != tested {
                self.workbench.connection_test = crate::state::ConnectionTestState::Idle;
                cx.notify();
                return;
            }
            *profile_id = tested.id;
        }
        if let BridgeEvent::ProviderModelsFetched {
            profile_id,
            models,
            metadata,
            error,
        } = &event
            && profile_id.starts_with("quench-composer-model-refresh:")
        {
            let Some((_, target_profile_id)) = self
                .composer_model_refresh
                .as_ref()
                .is_some_and(|(req_id, _)| req_id == profile_id)
                .then(|| self.composer_model_refresh.take())
                .flatten()
            else {
                return;
            };
            let locale = self.workbench.locale;
            if let Some(err) = error {
                let msg = match locale {
                    Locale::ZhCn => format!("刷新模型目录失败：{err}"),
                    Locale::ZhTw => format!("重新整理模型目錄失敗：{err}"),
                    _ => format!("Failed to refresh models: {err}"),
                };
                self.show_toast(msg, cx);
            } else {
                if !metadata.is_empty() {
                    let mut settings = self.workbench.settings.clone();
                    let entry = settings
                        .provider_model_metadata
                        .entry(target_profile_id)
                        .or_default();
                    for (model_id, meta) in metadata {
                        entry.insert(model_id.clone(), meta.clone());
                    }
                    self.workbench.settings = settings.clone();
                    self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                }
                let count = models.len();
                let msg = match locale {
                    Locale::ZhCn => format!("已同步服务模型目录（发现 {count} 个模型）"),
                    Locale::ZhTw => format!("已同步服務模型目錄（發現 {count} 個模型）"),
                    _ => format!("Model directory refreshed ({count} models discovered)"),
                };
                self.show_toast(msg, cx);
            }
            cx.notify();
            return;
        }
        if let BridgeEvent::ProviderModelsFetched {
            profile_id,
            models,
            metadata,
            error,
        } = &event
            && profile_id.starts_with("quench-model-fetch:")
        {
            if !self
                .provider_model_request
                .as_ref()
                .is_some_and(|(id, _)| id == profile_id)
            {
                return;
            }
            let (_, requested) = self
                .provider_model_request
                .take()
                .expect("matched model fetch");
            let (current, _) = self.composed_profile(cx);
            self.workbench.fetching_models = false;
            if self.workbench.settings_open
                && self.workbench.settings_tab == SettingsTab::Providers
                && same_provider_discovery(&requested, &current)
            {
                self.workbench.fetched_models_error.clone_from(error);
                self.settings_inputs
                    .provider_discovered_models
                    .clone_from(models);
                self.settings_inputs
                    .provider_discovered_metadata
                    .clone_from(metadata);
                let inputs = &mut self.settings_inputs;
                // Fetching discovers candidates only. Nothing is enrolled until the
                // user selects a model (or chooses Select all).
                for id in &inputs.provider_model_draft {
                    if let Some(detail) = metadata.get(id) {
                        inputs
                            .provider_enrolled_metadata
                            .insert(id.clone(), detail.clone());
                    }
                }
            }
            cx.notify();
            return;
        }
        match event {
            BridgeEvent::DesktopSessionReused { session_id } => {
                self.select_session(session_id, cx);
                return;
            }
            BridgeEvent::SessionPreview {
                session_id,
                request,
                result,
            } => {
                if self.session_preview_serial != request
                    || self.switching.as_ref() != Some(&session_id)
                    || self.workbench.active_session_id.as_ref() != Some(&session_id)
                {
                    // A very long completed history can still be in flight while selection
                    // changes. Free it off the GUI thread instead of stalling the new view.
                    cx.background_executor()
                        .spawn(async move {
                            drop(result);
                        })
                        .detach();
                    return;
                }
                self.switching = None;
                self.loading = false;
                match result {
                    Ok(prepared) => {
                        let mut retired = self
                            .workbench
                            .install_browsed_transcript(
                                session_id.clone(),
                                prepared.state,
                                prepared.estimated_bytes,
                            )
                            .into_iter()
                            .collect::<Vec<_>>();
                        retired.extend(self.workbench.prune_browsed_transcripts());
                        self.release_transcripts(retired, cx);
                        self.finish_session_selection(&session_id, cx);
                        self.reveal_hit(&session_id, cx);
                    }
                    Err(message) => {
                        self.failed_session_previews.insert(session_id.clone());
                        let effect = self.workbench.apply_bridge_event(BridgeEvent::Error {
                            session_id: Some(session_id),
                            message,
                        });
                        self.sync_scroller(effect, cx);
                    }
                }
                cx.notify();
                return;
            }
            BridgeEvent::FileChangeReady(change) => {
                if self.workbench.accepts_file_request(&change.request) {
                    self.pending_file_prompt = Some(change);
                    cx.notify();
                }
                return;
            }
            BridgeEvent::WorkspaceUnavailable {
                workspace,
                suggestion,
            } => {
                self.unavailable_workspace = Some((workspace, suggestion));
                cx.notify();
                return;
            }
            BridgeEvent::BrowserNewTabRequested { ref url } => {
                self.pending_browser_new_tab_url = Some(url.clone());
                cx.notify();
                return;
            }
            BridgeEvent::SettingsSaveFailed { ref message } if self.workbench.settings_open => {
                self.provider_save_pending = None;
                self.mcp_editor_pending = None;
                self.mcp_admin_pending = None;
                self.settings_error = Some((self.workbench.settings_tab, message.clone()));
                cx.notify();
                return;
            }
            BridgeEvent::AttachmentsReady {
                session_id,
                files,
                images,
                rejected,
            } => {
                if let Some(count) = self.attachment_jobs.get_mut(&session_id) {
                    *count -= 1;
                    if *count == 0 {
                        self.attachment_jobs.remove(&session_id);
                    }
                }
                if self.workbench.session_meta(&session_id).is_none() {
                    return;
                }
                self.workbench.attach_files_for(session_id.clone(), files);
                let active = self.workbench.active_session_id.as_ref() == Some(&session_id);
                let unsupported = !images.is_empty() && !self.can_stage_images_for(&session_id);
                let pending = if active {
                    &mut self.pending_images
                } else {
                    self.image_drafts.entry(session_id.clone()).or_default()
                };
                let available = MAX_PENDING_IMAGES.saturating_sub(pending.len());
                let rejected = rejected || images.len() > available;
                if !unsupported {
                    pending.extend(images.into_iter().take(available));
                }
                let key = if unsupported {
                    Some(TextKey::AttachImageUnsupported)
                } else if rejected {
                    Some(TextKey::AttachmentRejected)
                } else {
                    None
                };
                if let Some(key) = key {
                    if active {
                        self.notify_error(key, cx);
                    } else if let Some(state) = self.workbench.states.get_mut(&session_id) {
                        state.push_notice(
                            NoticeLevel::Error,
                            t(self.workbench.locale, key).to_string(),
                        );
                    }
                }
                cx.notify();
                return;
            }
            BridgeEvent::TurnForked {
                source,
                session_id,
                action,
                prompt,
                images,
            } => {
                use crate::bridge::TurnAction;
                self.turn_action_inflight.remove(&source);
                if self.workbench.active_session_id.as_ref() != Some(&source) {
                    return;
                }
                // The bridge opened the new runtime before emitting TurnForked.
                let _ = self.workbench.select_session(&session_id);
                self.sync_draft_owner(cx);
                self.sync_scroller(WorkbenchEffect::RESET, cx);
                if action != TurnAction::Branch {
                    if !images.is_empty() && !self.active_profile_accepts_images() {
                        self.workbench.save_draft_text(&session_id, prompt);
                        self.notify_error(TextKey::AttachImageUnsupported, cx);
                    } else {
                        self.pending_images = images;
                        if action == TurnAction::Regenerate {
                            self.submit_or_queue(prompt, cx);
                        } else {
                            self.workbench.save_draft_text(&session_id, prompt);
                        }
                    }
                }
                cx.notify();
                return;
            }
            BridgeEvent::TurnRewound {
                retry_ticket,
                session_id,
                meta,
                records,
                prompt,
                images,
                restore_draft,
                resend,
                rollback_outcome,
                snapshots,
            } => {
                self.turn_action_inflight.remove(&session_id);
                let locale = self.workbench.locale;
                let had_retry_ticket = retry_ticket.is_some();
                let replay = self
                    .manual_rerun
                    .finish(&session_id, retry_ticket, self.session_epoch)
                    .is_some_and(|id| {
                        self.workbench
                            .active_state()
                            .and_then(crate::state::AppState::continuable_failure)
                            == Some(id)
                    });
                let effect = self.workbench.apply_bridge_event(BridgeEvent::TurnRewound {
                    retry_ticket,
                    session_id: session_id.clone(),
                    meta,
                    records,
                    prompt: prompt.clone(),
                    images: images.clone(),
                    restore_draft,
                    resend,
                    rollback_outcome: rollback_outcome.clone(),
                    snapshots,
                });
                if self.workbench.active_session_id.as_ref() == Some(&session_id) {
                    self.sync_scroller(effect, cx);
                    if replay || resend {
                        if !images.is_empty() && !self.active_profile_accepts_images() {
                            self.preserve_rewound_draft(&session_id, prompt, images);
                            self.notify_error(TextKey::AttachImageUnsupported, cx);
                        } else {
                            let Some(command) = self
                                .workbench
                                .submit_user_message_with_images(&prompt, images.clone())
                            else {
                                // The turn is already rewound on disk: never drop the prompt/images.
                                self.preserve_rewound_draft(&session_id, prompt, images);
                                let saved_msg = match locale {
                                    Locale::ZhCn => {
                                        "本轮已撤回，未能自动重发；原消息已放回输入框，请直接发送。"
                                    }
                                    Locale::ZhTw => {
                                        "本輪已撤回，未能自動重送；原訊息已放回輸入框，請直接傳送。"
                                    }
                                    _ => {
                                        "Turn rewound, but automatic resend was skipped; your prompt is restored to the composer."
                                    }
                                };
                                self.show_toast(saved_msg, cx);
                                cx.notify();
                                return;
                            };
                            self.dispatch(command, cx);
                            self.sync_scroller(APPENDED, cx);
                            let retry_toast = match (locale, resend) {
                                (Locale::ZhCn, true) => "正在重新生成…",
                                (Locale::ZhTw, true) => "正在重新產生…",
                                (_, true) => "Regenerating response…",
                                (Locale::ZhCn, false) => "正在重试本轮任务…",
                                (Locale::ZhTw, false) => "正在重試本輪任務…",
                                (_, false) => "Retrying turn…",
                            };
                            self.show_toast(retry_toast, cx);
                        }
                        cx.notify();
                        return;
                    }
                    let restored_fallback = !restore_draft && had_retry_ticket;
                    if restore_draft || restored_fallback {
                        if !images.is_empty() && !self.active_profile_accepts_images() {
                            self.preserve_rewound_draft(&session_id, prompt, images);
                            self.notify_error(TextKey::AttachImageUnsupported, cx);
                        } else {
                            self.preserve_rewound_draft(&session_id, prompt, images);
                        }
                    }
                    if let Some(outcome) = rollback_outcome.as_ref() {
                        self.sync_preview_after_rollback(outcome, cx);
                    }
                    let files_list: Vec<&str> = rollback_outcome
                        .as_ref()
                        .map(|o| {
                            o.restored_files
                                .iter()
                                .chain(o.deleted_files.iter())
                                .map(String::as_str)
                                .collect()
                        })
                        .unwrap_or_default();
                    let files_touched = files_list.len();
                    let file_names = if files_list.len() <= 2 {
                        files_list.join(", ")
                    } else {
                        format!("{}, {} 等", files_list[0], files_list[1])
                    };
                    let restored_any = restore_draft || restored_fallback;
                    let toast_msg = match (locale, restored_any, files_touched) {
                        (Locale::ZhCn, true, n) if n > 0 => {
                            format!("已撤回历史并还原 {n} 个文件（{file_names}），已填入输入框")
                        }
                        (Locale::ZhCn, true, _) if restored_fallback => {
                            "本轮已撤回，原消息已放回输入框，请直接发送。".to_string()
                        }
                        (Locale::ZhCn, true, _) => {
                            "已撤回本轮会话历史，已填入输入框可编辑重发".to_string()
                        }
                        (Locale::ZhCn, false, n) if n > 0 => {
                            format!("已撤回历史并还原 {n} 个文件（{file_names}）")
                        }
                        (Locale::ZhCn, false, _) => "已撤回会话历史".to_string(),
                        (Locale::ZhTw, true, n) if n > 0 => {
                            format!("已撤回並還原 {n} 個檔案（{file_names}），可編輯後重送")
                        }
                        (Locale::ZhTw, true, _) if restored_fallback => {
                            "本輪已撤回，原訊息已放回輸入框，請直接傳送。".to_string()
                        }
                        (Locale::ZhTw, true, _) => "已撤回會話歷史，可編輯後重送".to_string(),
                        (Locale::ZhTw, false, n) if n > 0 => {
                            format!("已撤回會話歷史並還原 {n} 個檔案（{file_names}）")
                        }
                        (Locale::ZhTw, false, _) => "已撤回會話歷史".to_string(),
                        (_, true, n) if n > 0 => {
                            format!(
                                "Rewound turn & restored {n} file(s) ({file_names}) — ready to edit"
                            )
                        }
                        (_, true, _) if restored_fallback => {
                            "Turn rewound; your prompt is restored to the composer.".to_string()
                        }
                        (_, true, _) => "Rewound turn — ready to edit & resend".to_string(),
                        (_, false, n) if n > 0 => {
                            format!("Rewound history & restored {n} file(s) ({file_names})")
                        }
                        (_, false, _) => "Conversation history rewound".to_string(),
                    };
                    self.show_toast(toast_msg, cx);
                } else if restore_draft || resend || had_retry_ticket {
                    // User switched away while the rewind was in flight: preserve the prompt in that session's draft.
                    self.preserve_rewound_draft(&session_id, prompt, images);
                }
                cx.notify();
                return;
            }
            BridgeEvent::GenerativePreviewReady { ref url } => {
                self.pending_preview_url = Some(url.clone());
            }
            BridgeEvent::Agent {
                ref session_id,
                event: AgentEvent::ApprovalPending { ref request },
            } if self.workbench.settings.desktop_notifications
                && self.workbench.active_session_id.as_ref() != Some(session_id) =>
            {
                let target = match &request.kind {
                    quench_core::ApprovalKind::RecoveredToolBatch { .. } => {
                        "regenerated tool calls"
                    }
                    quench_core::ApprovalKind::Diff { preview, .. } => {
                        preview.display_path.as_str()
                    }
                    quench_core::ApprovalKind::ToolExecution { tool_name, .. } => {
                        tool_name.as_str()
                    }
                };
                self.dispatch(
                    BridgeCommand::SendDesktopNotification {
                        title: "Quench — Approval Required".to_string(),
                        body: format!("Background session requests approval for {target}"),
                    },
                    cx,
                );
            }
            BridgeEvent::Agent {
                ref session_id,
                event: AgentEvent::TurnCompleted { .. },
            } if self.workbench.settings.desktop_notifications
                && self.workbench.active_session_id.as_ref() != Some(session_id) =>
            {
                self.dispatch(
                    BridgeCommand::SendDesktopNotification {
                        title: "Quench — Task Completed".to_string(),
                        body: "A background agent session finished its turn.".to_string(),
                    },
                    cx,
                );
            }
            BridgeEvent::VoiceDeploymentFinished {
                removed,
                error: None,
            } => {
                let mut voice = self.workbench.settings.voice.clone();
                if removed {
                    voice.use_managed_whisper = false;
                } else {
                    voice.use_local_whisper = true;
                    voice.use_managed_whisper = true;
                    voice.microphone_enabled = true;
                }
                self.workbench.set_voice(voice);
                self.dispatch(
                    BridgeCommand::SaveSettings {
                        settings: self.workbench.settings.clone(),
                    },
                    cx,
                );
            }
            BridgeEvent::VoiceRecordingState {
                error: Some(ref error),
                ..
            } => self.show_toast(error.clone(), cx),
            BridgeEvent::AudioTranscribed {
                ref session_id,
                ref mut text,
                ..
            } if self.draft_owner.as_ref() == Some(session_id) => {
                if let Some(text) = text.take().filter(|s| !s.trim().is_empty()) {
                    let pending = self
                        .pending_voice_text
                        .entry(session_id.clone())
                        .or_default();
                    if !pending.is_empty() {
                        pending.push(' ');
                    }
                    pending.push_str(&text);
                }
            }
            BridgeEvent::TurnSnapshotRolledBack {
                ref session_id,
                ref outcome,
                ref error,
            } if self.workbench.active_session_id.as_ref() == Some(session_id) => {
                let locale = self.workbench.locale;
                if let Some(err) = error {
                    let msg = match locale {
                        Locale::ZhCn => format!("快照还原失败：{err}"),
                        Locale::ZhTw => format!("快照還原失敗：{err}"),
                        _ => format!("Snapshot rollback failed: {err}"),
                    };
                    self.show_toast(msg, cx);
                } else if let Some(out) = outcome {
                    self.sync_preview_after_rollback(out, cx);
                    let count = out.restored_files.len() + out.deleted_files.len();
                    let names: Vec<&str> = out
                        .restored_files
                        .iter()
                        .chain(out.deleted_files.iter())
                        .map(String::as_str)
                        .collect();
                    let detail = if names.is_empty() {
                        String::new()
                    } else if names.len() <= 2 {
                        format!("（{}）", names.join(", "))
                    } else {
                        format!("（{}, {} 等）", names[0], names[1])
                    };
                    let msg = match locale {
                        Locale::ZhCn => {
                            format!("已还原第 #{} 轮的 {count} 个文件{detail}", out.turn_id)
                        }
                        Locale::ZhTw => {
                            format!("已還原第 #{} 輪的 {count} 個檔案{detail}", out.turn_id)
                        }
                        _ => format!("Restored {count} file(s) from turn #{}", out.turn_id),
                    };
                    self.show_toast(msg, cx);
                }
            }
            BridgeEvent::WorkspaceGitStatusLoaded {
                ref workspace,
                summary: Some(ref summary),
            } if *workspace == self.workbench.active_workspace_path()
                && self.workbench.drawer_open
                && self.workbench.drawer_tab == WorkDrawerTab::Review
                && !self.workbench.review_show_snapshots =>
            {
                let next_path = self
                    .workbench
                    .review_selected_file
                    .as_ref()
                    .filter(|sel| summary.files.iter().any(|f| &f.path == *sel))
                    .cloned()
                    .or_else(|| summary.files.first().map(|f| f.path.clone()));
                if let Some(path) = next_path {
                    self.workbench.review_selected_file = Some(path.clone());
                    self.dispatch(
                        BridgeCommand::LoadWorkspaceFileDiff {
                            workspace: workspace.clone(),
                            path,
                        },
                        cx,
                    );
                }
            }
            BridgeEvent::ManualRetryAborted {
                ref session_id,
                ticket,
            } => {
                self.turn_action_inflight.remove(session_id);
                self.manual_rerun
                    .finish(session_id, Some(ticket), self.session_epoch);
                cx.notify();
                return;
            }
            _ => {}
        }
        let initial = match &event {
            BridgeEvent::DesktopSessionsLoaded { initial, .. } => Some(initial.clone()),
            _ => None,
        };
        let created = matches!(&event, BridgeEvent::SessionCreated { .. });
        if created {
            self.remember_session_scroll(cx);
        }
        let deleted_active = if let BridgeEvent::SessionDeleted { session_id } = &event {
            if self
                .rerun_dialog_open
                .as_ref()
                .is_some_and(|(sid, _)| sid == session_id)
            {
                self.rerun_dialog_open = None;
            }
            self.image_drafts.remove(session_id);
            self.session_scroll_anchors
                .retain(|(id, _)| id != session_id);
            self.failed_session_previews.remove(session_id);
            self.workbench.active_session_id.as_ref() == Some(session_id)
        } else {
            false
        };
        let opened = match &event {
            BridgeEvent::SessionOpened { meta, .. } => Some(meta.id.clone()),
            _ => None,
        };
        let settings_loaded = matches!(&event, BridgeEvent::SettingsLoaded { .. });
        let settings_saved = matches!(&event, BridgeEvent::SettingsSaved { .. });
        let was_onboarding = self.workbench.settings_onboarding;
        let provider_saved = matches!(&event, BridgeEvent::SettingsSaved { settings }
            if self.provider_save_pending.as_ref().is_some_and(|p| settings.profiles.contains(p)));
        if matches!(&event, BridgeEvent::SettingsSaveFailed { .. }) {
            self.composer_model_save = None;
            self.composer_model_target = None;
        } else if self
            .composer_model_save
            .as_ref()
            .is_some_and(|choice| match &event {
                BridgeEvent::SessionUpdated { meta }
                    if self.composer_model_target.as_ref() == Some(&meta.id) =>
                {
                    meta.model_selection.as_ref().is_some_and(|s| {
                        s.profile_id == choice.profile_id && s.model == choice.model
                    })
                }
                _ => false,
            })
        {
            let active = self.composer_model_target.take() == self.workbench.active_session_id;
            if let Some(chosen) = self.composer_model_save.take() {
                let record = (chosen.profile_id, chosen.model);
                self.composer_model_recents.retain(|item| item != &record);
                self.composer_model_recents.insert(0, record);
                self.composer_model_recents.truncate(8);
                if active {
                    self.composer_reset_model_query = true;
                }
            }
        }
        if matches!(&event, BridgeEvent::SettingsSaveFailed { .. })
            || matches!(&event, BridgeEvent::SettingsSaved {settings} if self.mcp_admin_pending.as_ref() == Some(&settings.mcp_servers))
        {
            self.mcp_admin_pending = None;
        }
        if let BridgeEvent::SettingsSaved { settings } = &event
            && self
                .mcp_editor_pending
                .as_ref()
                .is_some_and(|entry| settings.mcp_servers.contains(entry))
        {
            if let Some(name) = self.editing_mcp_server.take() {
                self.workbench.mcp_test_status.remove(&name);
            }
            self.mcp_editor_pending = None;
            self.catalog_editor = None;
            self.pending_mcp_editor_return_focus = true;
        }
        if let BridgeEvent::ProjectAddFinished {
            request_id,
            feedback,
            ..
        } = &event
            && let Some(clone) =
                take_matching_project_add(&mut self.project_add_request, *request_id)
            && feedback.as_ref().is_some_and(|(ok, _)| *ok)
            && self.catalog_editor == Some(SettingsTab::Projects)
        {
            self.catalog_editor = None;
            self.clear_project_clone_fields = clone;
        }
        let sync_tray = settings_loaded || settings_saved;
        if settings_saved {
            self.settings_error = None;
        }
        let project_context_loaded = matches!(&event, BridgeEvent::ProjectContextLoaded { .. });
        // A successful file-writing tool changes the worktree diff, but the kernel emits no "diff
        // changed" event. Without re-querying here the drawer keeps showing the summary it fetched
        // when it was opened and the user has to press refresh by hand.
        let snapshot_updated_session = match &event {
            BridgeEvent::Agent {
                session_id,
                event: AgentEvent::TurnSnapshotUpdated { .. },
            } => Some(session_id.clone()),
            _ => None,
        };
        let compacted_session = match &event {
            BridgeEvent::Agent {
                session_id,
                event: AgentEvent::ContextCompacted { .. },
            } => Some(session_id.clone()),
            _ => None,
        };
        let wrote_files = matches!(
            &event,
            BridgeEvent::Agent {
                event:
                    AgentEvent::ToolCallFinished {
                        tool_name,
                        is_error: false,
                        ..
                    },
                ..
            } if tool_may_change_workspace_files(tool_name)
        );
        // A merge attempt rewrites the base branch and may delete the worktree, so the cached diff
        // summary no longer describes anything. `WorktreeMerged` also clears it outright, which
        // leaves the panel spinning on `DiffPending` unless the query is re-dispatched here.
        let worktree_changed =
            worktree_event_invalidates_diff(&event, self.workbench.active_session_id.as_ref());
        let activity = match &event {
            BridgeEvent::Agent { session_id, .. } => Some((
                session_id.clone(),
                self.workbench
                    .states
                    .get(session_id)
                    .is_some_and(|s| s.is_busy()),
            )),
            _ => None,
        };
        if opened.is_some() && opened == self.switching {
            self.cancel_session_preview();
        }
        if let BridgeEvent::SkillDeleted {
            workspace,
            scope,
            skill_id,
            error: None,
        } = &event
            && self.skill_context_matches(workspace, scope)
            && self
                .editing_workspace_skill
                .as_ref()
                .is_some_and(|(w, id)| w == workspace && id == skill_id)
        {
            self.skill_form_revision = self.skill_form_revision.wrapping_add(1);
            self.editing_workspace_skill = None;
            self.pending_skill_edit = None;
            self.skill_form_owner = None;
            self.catalog_editor = None;
        }
        let drafts_loaded = matches!(&event, BridgeEvent::ComposerDraftsLoaded { .. });
        if let BridgeEvent::SkillSaved {
            workspace,
            scope,
            revision,
            skill_id: Some(id),
            error: None,
        } = &event
            && self.skill_form_revision == *revision
            && self.skill_context_matches(workspace, scope)
            && self.catalog_editor == Some(SettingsTab::Skills)
        {
            self.editing_workspace_skill = Some((workspace.clone(), id.clone()));
            self.skill_edit_ready = true;
        }
        if let BridgeEvent::WorkspaceSkillEditLoaded {
            workspace,
            scope,
            revision,
            skill_id,
            result,
        } = &event
            && self
                .editing_workspace_skill
                .as_ref()
                .is_some_and(|(owner, id)| owner == workspace && id == skill_id)
            && self.skill_form_revision == *revision
            && self.skill_context_matches(workspace, scope)
        {
            match result {
                Ok(draft) => {
                    self.skill_edit_ready = true;
                    self.pending_skill_edit = Some(draft.clone());
                }
                Err(error) => self.workbench.skill_save_feedback = Some((false, error.clone())),
            }
        }
        let resume_permission_queue = match &event {
            BridgeEvent::SessionExecutionSaved { meta }
                if self.workbench.queue_waited_for_execution_save(meta) =>
            {
                Some(meta.id.clone())
            }
            _ => None,
        };
        let execution_result = match &event {
            BridgeEvent::SessionExecutionSaved { meta }
                if self.execute_plan_after_save.as_ref() == Some(&meta.id)
                    && self.workbench.active_meta().is_some_and(|m| {
                        m.id == meta.id && meta.execution_revision > m.execution_revision
                    }) =>
            {
                Some(meta.execution_modes().0 == AgentMode::Agent)
            }
            BridgeEvent::Error {
                session_id: Some(id),
                ..
            } if self.execute_plan_after_save.as_ref() == Some(id) => Some(false),
            _ => None,
        };
        if let BridgeEvent::Error {
            session_id: Some(id),
            ..
        } = &event
        {
            self.turn_action_inflight.remove(id);
        }
        let inspect_update = matches!(&event, BridgeEvent::UpdateCheckFinished { release:Some(release),.. } if release.verified_metadata)
            || matches!(
                &event,
                BridgeEvent::UpdateDownloadFinished { ok: false, .. }
            );
        let effect = self.workbench.apply_bridge_event(event);
        if drafts_loaded
            && let Some(id) = self.draft_owner.as_ref()
            && !self.workbench.draft_text_for(id).is_empty()
            && self.textarea.read(cx).value().is_empty()
        {
            self.sync_draft = true;
        }
        if browser_nav {
            self.remember_browser();
        }
        // Keep bridge metadata synchronized only with current owner/epoch committed receipts.
        // This is not navigation and never forwards an unsafe live address for automatic restore.
        if let Some(tab_id) = committed_tab
            && let Some(owner) = self.workbench.active_session_id.clone()
            && let Some(tab) = self
                .workbench
                .browser_tabs
                .iter()
                .find(|tab| tab.id == tab_id)
        {
            let address = tab
                .url
                .as_deref()
                .and_then(quench_core::browser_metadata::restorable_archive_address);
            self.dispatch(
                BridgeCommand::BrowserRememberTab {
                    owner,
                    epoch: self.workbench.browser_epoch,
                    tab_id,
                    address,
                },
                cx,
            );
        }
        if inspect_update && let Some(cmd) = self.workbench.inspect_update_cache() {
            self.dispatch(cmd, cx);
        }
        self.persist_completion_receipts(cx);
        if let Some(ok) = execution_result {
            let target = self.execute_plan_after_save.take();
            if ok && target == self.workbench.active_session_id {
                self.submit_or_queue("Proceed and implement the approved plan above.".into(), cx);
            }
        }
        if provider_saved {
            self.provider_save_pending = None;
            self.clear_provider_setup_draft();
            self.workbench.provider_editor_open = false;
            self.settings_focus = Default::default();
            self.pending_settings_sync = true;
        }
        if settings_saved
            && was_onboarding
            && !self.workbench.settings_onboarding
            && self.workbench.settings_open
            && self.workbench.settings_tab == SettingsTab::Providers
        {
            // The save control disappears when the first model becomes active. Move focus to a
            // surviving Settings entry so Escape still closes the dialog instead of being lost.
            self.pending_provider_setup_saved_focus = true;
            self.clear_provider_setup_draft();
        }
        let preview_scope_changed = self.workbench.sync_preview_scope();
        if (self.workbench.model_menu_open && self.composer_model_blocked())
            || (self.workbench.mode_menu_open && self.composer_controls_blocked())
            || (self.workbench.permission_menu_open && self.composer_permission_blocked())
        {
            self.workbench.close_all_composer_popovers();
            self.composer_focus_after_picker = true;
        }
        if sync_tray && let Some(tray) = &self.tray_icon {
            tray.set_close_to_tray(self.workbench.settings.close_to_tray);
            tray.set_locale(self.workbench.locale);
        }
        if sync_tray {
            self.apply_power_preferences();
        }
        if project_context_loaded {
            self.pending_memory_sync = true;
        }
        self.sync_draft_owner(cx);
        if let Some(id) = resume_permission_queue
            && self
                .workbench
                .states
                .get(&id)
                .is_some_and(|state| !state.is_busy())
        {
            self.run_next_queued_for(id, cx);
        }
        if let Some((id, was_busy)) = activity {
            let busy = self.workbench.states.get(&id).is_some_and(|s| s.is_busy());
            if was_busy && !busy {
                if let Some(hwnd) = self.native_hwnd {
                    crate::tray::flash_taskbar_unread(hwnd);
                }
                self.run_next_queued_for(id, cx);
            }
            if busy != was_busy {
                self.apply_power_preferences();
            }
        }
        if let Some(initial) = initial {
            self.open_initial_session(initial, cx);
        }
        if deleted_active && let Some(id) = self.workbench.active_session_id.clone() {
            self.select_session(id, cx);
        }
        if let Some(opened_id) = opened.as_ref()
            && Some(opened_id) == self.workbench.active_session_id.as_ref()
        {
            self.workbench.restore_session_drawer_tab(opened_id);
            self.dispatch(
                BridgeCommand::LoadTurnSnapshots {
                    session_id: opened_id.clone(),
                },
                cx,
            );
        }
        if let Some(sid) = snapshot_updated_session
            && self.workbench.active_session_id.as_ref() == Some(&sid)
        {
            self.dispatch(BridgeCommand::LoadTurnSnapshots { session_id: sid }, cx);
        }
        if let Some(sid) = compacted_session
            && self.workbench.drawer_open
            && self.workbench.drawer_tab == WorkDrawerTab::Compression
            && self.workbench.active_session_id.as_ref() == Some(&sid)
        {
            self.workbench.acp_loading.insert(sid.clone());
            self.dispatch(BridgeCommand::LoadAcpStatus { session_id: sid }, cx);
        }
        if settings_loaded {
            let enter_to_send = self.workbench.settings.enter_to_send.unwrap_or(true);
            self.textarea
                .update(cx, |input, cx| input.set_submit_on_enter(enter_to_send, cx));
            self.pending_settings_sync = true;
            self.pending_placeholder_sync = true;
            apply_style_to_gpui(self.workbench.ui_style, self.workbench.theme_mode, cx);
            apply_native_type_scale(
                AppearanceTypography::from_settings(&self.workbench.settings).interface,
                cx,
            );
            // Shortcut overrides can only be applied once the keymap exists and the settings
            // document has been read, so this is the earliest correct moment.
            self.apply_keybindings(cx);
        }
        self.sync_scroller(effect, cx);
        if let Some(id) = opened.as_ref() {
            self.reveal_hit(id, cx);
        }
        // The drawer may already be showing the worktree tab for a session whose diff was never
        // requested (freshly created or freshly opened), or one whose files a tool just changed.
        // Without this the panel spins on `DiffPending` or shows a stale summary until the user
        // clicks refresh by hand.
        if (created || opened.is_some() || wrote_files || worktree_changed || preview_scope_changed)
            && self.workbench.drawer_open
        {
            match self.workbench.drawer_tab {
                WorkDrawerTab::Worktree => {
                    self.pending_worktree_msg_sync = true;
                    self.refresh_worktree_diff(cx);
                }
                WorkDrawerTab::Review => {
                    self.refresh_workspace_review(cx);
                }
                WorkDrawerTab::Files => {
                    self.refresh_workspace_tree(cx);
                }
                WorkDrawerTab::Compression => {
                    self.refresh_acp_status(cx);
                }
                WorkDrawerTab::Home
                | WorkDrawerTab::Terminal
                | WorkDrawerTab::Subagents
                | WorkDrawerTab::Browser => {}
            }
        }
        if let Some(cmd) = self.pending_terminal_command.clone()
            && let Some(term_id) = self.workbench.active_terminal_id.clone()
            && self
                .workbench
                .terminal_sessions
                .iter()
                .any(|s| s.id == term_id && s.running)
        {
            self.pending_terminal_command = None;
            self.dispatch(
                BridgeCommand::SendTerminalInput {
                    id: term_id,
                    line: cmd,
                },
                cx,
            );
        }
        if effect.repaint || preview_scope_changed {
            cx.notify();
        }
    }

    /// Navigate once through the same cancellable preview path as a sidebar click.
    /// A startup receipt can never send a prompt or take focus back from the user.
    fn open_initial_session(&mut self, initial: Option<SessionId>, cx: &mut Context<Self>) {
        use crate::state::StartupNavigation;
        match self
            .workbench
            .resolve_startup_selection(&mut self.initial_sessions_loaded, initial)
        {
            StartupNavigation::Keep => {}
            StartupNavigation::Welcome => {
                if let Some(tracker) = &self.window_placement {
                    tracker.viewed_session(None);
                }
            }
            StartupNavigation::Open(id) => self.select_session(id, cx),
        }
    }

    /// Prompts the user to pick a local project folder, registers it in the sidebar, and opens a
    /// fresh session in that workspace.
    fn prompt_add_project_and_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = match self.workbench.locale {
            Locale::ZhCn => "选择要添加的本地项目文件夹",
            Locale::ZhTw => "選擇要新增的本地專案資料夾",
            _ => "Add a local project folder",
        };
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |app, window, cx| {
                    app.workbench.scheduled_page_open = false;
                    app.workbench.settings_open = false;
                    app.dispatch(
                        BridgeCommand::RegisterProjectFolder {
                            path: path.clone(),
                            request_id: None,
                        },
                        cx,
                    );
                    app.create_session(path, false, cx);
                    app.textarea.update(cx, |state, cx| state.focus(window, cx));
                });
            }
        })
        .detach();
    }

    /// Starts a new session in the active (or first registered) project, or prompts to add a
    /// project folder first when the workbench is completely empty.
    fn start_new_task_or_pick_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_modals_for_navigation(window, cx);
        if self.workbench.active_meta().is_some() {
            let workspace = self.workbench.active_base_workspace_path();
            self.create_session(workspace, false, cx);
            self.textarea
                .update(cx, |state, cx| state.focus(window, cx));
        } else if let Some(first) = self.workbench.projects.first().map(|p| p.path.clone()) {
            self.create_session(first, false, cx);
            self.textarea
                .update(cx, |state, cx| state.focus(window, cx));
        } else {
            self.prompt_add_project_and_start(window, cx);
        }
    }

    /// Returns `true` when a full-screen modal or dedicated page currently covers the composer.
    fn is_composer_obscured(&self) -> bool {
        self.workbench.settings_open
            || self.workbench.search_open
            || self.workbench.shortcuts_open
            || self.workbench.lightbox_image.is_some()
            || self.workbench.pending_rewind.is_some()
            || self.workbench.scheduled_page_open
            || self.exit_confirmation.pending
    }

    /// Force-closes the Settings overlay (including any open sub-editor) without stepping back
    /// only one level, so switching to another top-level surface never lands behind Settings.
    fn close_settings_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_inputs.dismiss_project_actions(cx);
        self.settings_inputs.dismiss_appearance_picker(cx);
        self.catalog_editor = None;
        self.clear_provider_setup_draft();
        self.workbench.provider_editor_open = false;
        self.workbench.settings_open = false;
        self.expanded_project_card = None;
        self.workbench.set_settings_search(String::new());
        self.settings_focus = Default::default();
        self.settings_error = None;
        self.settings_inputs
            .settings_search
            .update(cx, |state, cx| state.set_value("", window, cx));
    }

    /// Closes top-level modals, inline rename, and transient overlays before navigating to a new
    /// session or dedicated page.
    fn dismiss_modals_for_navigation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workbench.settings_open {
            self.close_settings_overlay(window, cx);
        }
        self.workbench.scheduled_page_open = false;
        self.scheduled_create_open = false;
        self.workbench.close_search();
        self.workbench.close_shortcuts();
        self.workbench.lightbox_image = None;
        let _ = self.workbench.close_rewind_prompt();
        if self.workbench.renaming_session.is_some() {
            self.cancel_rename(window, cx);
        }
        self.workbench.dirty_delete_prompt = None;
        self.workbench.close_transient_overlays();
    }

    /// Keeps [`MessageScrollerState`] in step with the active [`crate::state::AppState`].
    ///
    /// Streaming only remeasures the last row, so the virtual list keeps its smart sticky-bottom
    /// behaviour instead of yanking a reader who scrolled up back to the tail.
    fn sync_scroller(&mut self, effect: WorkbenchEffect, cx: &mut Context<Self>) {
        let (blocks_len, has_live) = self
            .workbench
            .active_state()
            .map(|state| {
                (
                    state.items.blocks().len(),
                    crate::state::visible_live_activity(state).is_some(),
                )
            })
            .unwrap_or((0, false));
        let wanted = blocks_len + usize::from(has_live);
        if effect.active_scroller_reset || self.scroller_session != self.workbench.active_session_id
        {
            self.timeline_epoch = self.timeline_epoch.wrapping_add(1);
            self.scroller_session
                .clone_from(&self.workbench.active_session_id);
            self.rendered_items = wanted;
            self.scroller
                .update(cx, |scroller, cx| scroller.reset(wanted, cx));
            return;
        }
        if wanted == self.rendered_items {
            if (effect.active_updated_last || effect.active_appended) && wanted > 0 {
                let from = blocks_len.saturating_sub(1).min(wanted - 1);
                self.scroller.update(cx, |scroller, cx| {
                    scroller.remeasure_items(from..wanted, cx);
                });
            }
            return;
        }
        // Other reducer effects only append rows or replace the live tail.
        // Starting the spinner, receiving the first token and finishing a
        // turn must not rebuild the list or yank a reader back to the bottom.
        self.rendered_items = wanted;
        self.scroller.update(cx, |scroller, cx| {
            scroller.update_tail(wanted, cx);
            if blocks_len > 0 && has_live {
                scroller.remeasure_items(blocks_len - 1..wanted, cx);
            }
        });
    }

    /// Sends one bridge command, surfacing bridge failures as a timeline notice.
    fn begin_project_add(&mut self, clone: bool) -> u64 {
        self.project_add_serial = self.project_add_serial.wrapping_add(1);
        self.project_add_request = Some((self.project_add_serial, clone));
        self.project_add_serial
    }

    fn dispatch_project_add(&mut self, command: BridgeCommand, cx: &mut Context<Self>) {
        let sent = self
            .bridge
            .as_ref()
            .ok_or_else(|| i18n::t(self.workbench.locale, TextKey::RuntimeNotRunning).to_owned())
            .and_then(|bridge| bridge.send(command));
        if let Err(error) = sent {
            self.project_add_request = None;
            self.workbench.project_feedback = Some((false, error));
        }
        cx.notify();
    }

    /// If a send fails there will be no completion event: release the corresponding UI slot.
    fn dispatch_update_operation(&mut self, command: BridgeCommand, cx: &mut Context<Self>) {
        let download = matches!(&command, BridgeCommand::DownloadAndInstallUpdate { .. });
        let result = self
            .bridge
            .as_ref()
            .ok_or_else(|| i18n::t(self.workbench.locale, TextKey::RuntimeNotRunning).to_owned())
            .and_then(|bridge| bridge.send(command));
        if let Err(message) = result {
            let event = if download {
                BridgeEvent::UpdateDownloadFinished { ok: false, message }
            } else {
                BridgeEvent::UpdateCheckFinished {
                    release: None,
                    error: Some(message),
                }
            };
            self.workbench.apply_bridge_event(event);
        }
        cx.notify();
    }

    fn dispatch(&mut self, command: BridgeCommand, _cx: &mut Context<Self>) {
        if matches!(
            command,
            BridgeCommand::CreateSession { .. }
                | BridgeCommand::CreateOrReuseDesktopSession { .. }
                | BridgeCommand::ForkSession { .. }
                | BridgeCommand::ForkTurn { .. }
        ) {
            self.initial_sessions_loaded = true;
        }
        let continue_owner = match &command {
            BridgeCommand::ContinueFailedTurn {
                session_id, ticket, ..
            } => Some((session_id.clone(), *ticket)),
            _ => None,
        };
        let retry_owner = match &command {
            BridgeCommand::RewindTurn {
                session_id,
                retry_ticket: Some(ticket),
                ..
            } => Some((session_id.clone(), *ticket)),
            BridgeCommand::RewindTurn { session_id, .. } if self.manual_rerun.pending.is_some() => {
                self.turn_action_inflight.remove(session_id);
                return;
            }
            _ => None,
        };
        let turn_action_owner = match &command {
            BridgeCommand::ForkTurn { session_id, .. }
            | BridgeCommand::ForkUserEntry { session_id, .. }
            | BridgeCommand::RewindTurn { session_id, .. } => Some(session_id.clone()),
            _ => None,
        };
        let execution_owner = match &command {
            BridgeCommand::UpdateSessionModes { session_id, .. }
            | BridgeCommand::SelectCustomMode { session_id, .. } => Some(session_id.clone()),
            _ => None,
        };
        let Some(bridge) = self.bridge.as_ref() else {
            if let Some((session_id, ticket)) = continue_owner {
                self.workbench
                    .apply_bridge_event(BridgeEvent::ManualContinuationSettled {
                        session_id,
                        ticket,
                        delivered: false,
                    });
            }
            if let Some((id, ticket)) = retry_owner {
                self.manual_rerun
                    .finish(&id, Some(ticket), self.session_epoch);
            }
            if let Some(id) = execution_owner {
                self.workbench.cancel_execution_save(&id);
            }
            if let Some(id) = turn_action_owner {
                self.turn_action_inflight.remove(&id);
            }
            let locale = self.workbench.locale;
            if let Some(state) = self.workbench.active_state_mut() {
                state.push_notice(
                    NoticeLevel::Error,
                    i18n::t(locale, TextKey::RuntimeNotRunning),
                );
            }
            return;
        };
        let attachment_owner = match &command {
            BridgeCommand::PrepareAttachments { session_id, .. }
            | BridgeCommand::PrepareDroppedPaths { session_id, .. } => Some(session_id.clone()),
            _ => None,
        };
        if let Err(error) = bridge.send(command) {
            if let Some((session_id, ticket)) = continue_owner {
                self.workbench
                    .apply_bridge_event(BridgeEvent::ManualContinuationSettled {
                        session_id,
                        ticket,
                        delivered: false,
                    });
            }
            if let Some((id, ticket)) = retry_owner {
                self.manual_rerun
                    .finish(&id, Some(ticket), self.session_epoch);
            }
            if let Some(id) = execution_owner {
                self.workbench.cancel_execution_save(&id);
            }
            if let Some(id) = turn_action_owner {
                self.turn_action_inflight.remove(&id);
            }
            if let Some(state) = self.workbench.active_state_mut() {
                state.push_notice(NoticeLevel::Error, error);
            }
        } else if let Some(owner) = attachment_owner {
            *self.attachment_jobs.entry(owner).or_default() += 1;
            _cx.notify();
        }
    }

    fn inherited_new_session_defaults(&self) -> crate::bridge::NewSessionDefaults {
        let Some(meta) = self
            .workbench
            .active_session_id
            .as_ref()
            .and_then(|id| self.workbench.session_meta(id))
        else {
            return crate::bridge::NewSessionDefaults::default();
        };
        let model_selection = meta
            .model_selection
            .clone()
            .filter(|m| m.available(&self.workbench.settings));
        let (agent, permission) = meta.execution_modes();
        let inherited_agent = if agent == AgentMode::Goal {
            AgentMode::Agent
        } else {
            agent
        };
        crate::bridge::NewSessionDefaults {
            model_selection,
            execution_modes: Some((inherited_agent, permission)),
        }
    }

    fn persist_composer_draft(
        &mut self,
        session_id: &SessionId,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(
            BridgeCommand::SaveComposerDraft {
                session_id: session_id.clone(),
                text: text.to_string(),
            },
            cx,
        );
    }

    fn persist_queued_for(&mut self, session_id: &SessionId, cx: &mut Context<Self>) {
        let items = self.workbench.persisted_queued_prompts(session_id);
        self.dispatch(
            BridgeCommand::SaveQueuedPrompts {
                session_id: session_id.clone(),
                items,
            },
            cx,
        );
    }

    fn persist_active_queued(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.workbench.active_session_id.clone() {
            self.persist_queued_for(&id, cx);
        }
    }

    /// The bridge validates the selected directory before creating a session.
    fn create_session(&mut self, workspace: PathBuf, use_worktree: bool, cx: &mut Context<Self>) {
        self.remember_session_scroll(cx);
        self.workbench.scheduled_page_open = false;
        self.scheduled_create_open = false;
        let inherit = self.inherited_new_session_defaults();
        if use_worktree {
            self.dispatch(
                BridgeCommand::CreateSession {
                    workspace,
                    title: None,
                    use_worktree,
                    inherit,
                },
                cx,
            );
        } else {
            let current = self.workbench.active_session_id.clone();
            let protected = self
                .workbench
                .sessions
                .iter()
                .filter(|meta| self.session_has_local_activity(&meta.id, cx))
                .map(|meta| meta.id.clone())
                .collect();
            self.dispatch(
                BridgeCommand::CreateOrReuseDesktopSession {
                    workspace,
                    current,
                    protected,
                    inherit,
                },
                cx,
            );
        }
        cx.notify();
    }

    fn handle_composer_intent(&mut self, intent: ComposerIntent, cx: &mut Context<Self>) -> bool {
        if self.workbench.active_worker_parent().is_some() {
            return false;
        }
        match intent {
            ComposerIntent::Send(text) => self.submit_or_queue(text, cx),
            ComposerIntent::Stop => {
                self.request_cancel(cx);
                false
            }
            ComposerIntent::Paste => {
                // Text pastes fall through to the textarea; only an image is intercepted, so a
                // copied snippet still lands where the caret is.
                if self.attach_clipboard_image(cx) {
                    cx.notify();
                }
                false
            }
            // Non-send intents never consume the draft.
            ComposerIntent::None => false,
        }
    }

    fn preserve_rewound_draft(
        &mut self,
        session_id: &SessionId,
        prompt: String,
        images: Vec<String>,
    ) {
        let existing = self.workbench.draft_text_for(session_id).to_owned();
        let merged = merge_rewound_draft(&existing, &prompt);
        if !merged.is_empty() {
            self.workbench.save_draft_text(session_id, merged);
        }
        if !images.is_empty() {
            let target = if self.draft_owner.as_ref() == Some(session_id) {
                &mut self.pending_images
            } else {
                self.image_drafts.entry(session_id.clone()).or_default()
            };
            for img in images {
                if target.len() < MAX_PENDING_IMAGES && !target.contains(&img) {
                    target.push(img);
                }
            }
        }
        if self.workbench.active_session_id.as_ref() == Some(session_id) {
            self.sync_draft = true;
        }
    }

    fn failure_controls(&self) -> crate::views::timeline::FailureControls {
        use crate::views::timeline::{FailureAvailability as A, FailureControls as C};
        if let Some(card) = self.workbench.active_continuation_card() {
            return C {
                target: Some(card),
                availability: A::Continuing,
            };
        }
        let Some(state) = self.workbench.active_state() else {
            return C::default();
        };
        let target = state.latest_failure();
        let active_id = self.workbench.active_session_id.as_ref();
        let availability = if self.workbench.active_worker_parent().is_some() {
            A::ReadOnly
        } else if self.manual_rerun.pending.is_some()
            || self
                .rerun_dialog_open
                .as_ref()
                .is_some_and(|(sid, _)| Some(sid) == active_id)
            || active_id.is_some_and(|id| self.turn_action_inflight.contains(id))
        {
            A::Rerunning
        } else if self.bridge.is_none() || self.session_preview_pending() {
            A::Unavailable
        } else if self.workbench.execution_save_pending()
            || self.composer_model_save.is_some()
            || self.provider_save_pending.is_some()
        {
            A::SavingSettings
        } else if !self.workbench.active_queued_prompts().is_empty() {
            A::Queued
        } else if state.is_busy() || state.pending_approval.is_some() {
            A::Waiting
        } else if target.is_some_and(|card| state.failure_user_turn_index(card).is_none()) {
            A::Unavailable
        } else {
            A::Ready
        };
        C {
            target,
            availability,
        }
    }

    fn continuable_failure(&self) -> Option<crate::state::ItemId> {
        self.failure_controls().ready()
    }

    fn on_turn_failure(
        &mut self,
        id: crate::state::ItemId,
        action: crate::views::timeline::FailureAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::views::timeline::FailureAction;
        if matches!(action, FailureAction::OpenStepSettings) {
            self.open_settings_at(SettingsTab::Ai, window, cx);
            self.settings_focus
                .reveal(TextKey::MaxStepsLabel, window, cx);
            return;
        }
        if matches!(action, FailureAction::Retry) {
            if self.rerun_dialog_open.is_some() || self.continuable_failure() != Some(id) {
                return;
            }
            let Some(session_id) = self.workbench.active_session_id.clone() else {
                return;
            };
            let epoch = self.session_epoch;
            let locale = self.workbench.locale;
            let (title, detail, confirm) = match locale {
                Locale::ZhCn => (
                    "重新运行整轮？",
                    "这将移除这一轮的对话记录并再次提交原请求，不会撤销已发生的文件修改或外部操作。工具可能重复执行。若要保留进度，请取消并选择「从此处继续」。",
                    "重新运行",
                ),
                Locale::ZhTw => (
                    "重新執行整輪？",
                    "這會移除此輪的對話記錄並再次提交原請求，不會復原已發生的檔案變更或外部操作。工具可能重複執行。若要保留進度，請取消並選擇「從此處繼續」。",
                    "重新執行",
                ),
                _ => (
                    "Rerun the entire turn?",
                    "This discards this turn's conversation records and submits the original request again. Existing file changes and external actions are not undone; tools may run again. To keep progress, cancel and choose Continue from here.",
                    "Rerun",
                ),
            };
            self.rerun_dialog_open = Some((session_id.clone(), id));
            cx.notify();
            let answer = window.prompt(
                gpui_kit::PromptLevel::Warning,
                title,
                Some(detail),
                &[
                    gpui_kit::PromptButton::cancel(t(locale, TextKey::PromptCancel)),
                    gpui_kit::PromptButton::new(confirm),
                ],
                cx,
            );
            cx.spawn_in(window, async move |this, cx| {
                let confirmed = answer.await.ok() == Some(1);
                let _ = this.update_in(cx, |app, _, cx| {
                    if app
                        .rerun_dialog_open
                        .as_ref()
                        .is_some_and(|(sid, card)| sid == &session_id && *card == id)
                    {
                        app.rerun_dialog_open = None;
                    }
                    if !confirmed {
                        cx.notify();
                        return;
                    }
                    if app.session_epoch != epoch
                        || app.workbench.active_session_id.as_ref() != Some(&session_id)
                        || app.continuable_failure() != Some(id)
                        || app.turn_action_inflight.contains(&session_id)
                    {
                        cx.notify();
                        return;
                    }
                    let Some(turn) = app
                        .workbench
                        .active_state()
                        .and_then(|state| state.failure_user_turn_index(id))
                    else {
                        cx.notify();
                        return;
                    };
                    let has_images = app
                        .workbench
                        .active_state()
                        .and_then(|state| {
                            state
                                .items
                                .iter()
                                .filter_map(|item| match item {
                                    crate::state::TimelineItem::UserMessage { images, .. } => {
                                        Some(!images.is_empty())
                                    }
                                    _ => None,
                                })
                                .nth(turn)
                        })
                        .unwrap_or(false);
                    if has_images && !app.active_profile_accepts_images() {
                        app.notify_error(TextKey::AttachImageUnsupported, cx);
                        cx.notify();
                        return;
                    }
                    let Some(expected_failure_turn) = app
                        .workbench
                        .active_state()
                        .and_then(|state| state.failure_turn_id(id))
                    else {
                        cx.notify();
                        return;
                    };
                    let Some(ticket) = app.manual_rerun.begin(session_id.clone(), epoch, id) else {
                        cx.notify();
                        return;
                    };
                    app.turn_action_inflight.insert(session_id.clone());
                    cx.notify();
                    app.dispatch(
                        BridgeCommand::RewindTurn {
                            retry_ticket: Some(ticket),
                            expected_failure_turn: Some(expected_failure_turn),
                            session_id,
                            turn,
                            rollback_files: false,
                            restore_draft: false,
                            resend: false,
                            user_entry: false,
                        },
                        cx,
                    );
                });
            })
            .detach();
            return;
        }
        if matches!(action, FailureAction::Continue) {
            if self.continuable_failure() == Some(id) {
                let prompt = match self.workbench.locale {
                    Locale::ZhCn => {
                        "从中断处继续当前任务，使用已有工具结果，不要重复已完成的操作。"
                    }
                    Locale::ZhTw => {
                        "從中斷處繼續目前的任務，使用既有的工具結果，不要重複已完成的操作。"
                    }
                    Locale::Ja => {
                        "これまでのツール結果を使い、完了した操作を繰り返さずに中断したところから続けてください。"
                    }
                    Locale::Ko => {
                        "기존 도구 결과를 사용하고 완료된 작업을 반복하지 말고 중단된 지점에서 계속하세요."
                    }
                    Locale::De => {
                        "Setze die Aufgabe mit den vorhandenen Werkzeugergebnissen fort, ohne abgeschlossene Schritte zu wiederholen."
                    }
                    Locale::Es => {
                        "Continúa desde la interrupción usando los resultados existentes, sin repetir las operaciones completadas."
                    }
                    Locale::Fr => {
                        "Reprends là où la tâche a été interrompue en utilisant les résultats existants, sans répéter les opérations terminées."
                    }
                    Locale::PtBr => {
                        "Continue de onde parou usando os resultados existentes, sem repetir operações concluídas."
                    }
                    Locale::En => {
                        "Continue from the interruption, using existing tool results without repeating completed operations."
                    }
                };
                // This explicit recovery command is not composer-originated. The bridge
                // checks the exact failed turn, preserving all previous tool results and the draft.
                if let Some(command) = self.workbench.begin_failure_continuation(id, prompt) {
                    self.workbench.close_all_composer_popovers();
                    self.dispatch(command, cx);
                    cx.notify();
                }
            }
            return;
        }
        if self.workbench.active_state_mut().is_some_and(|state| {
            state.change_failure_presentation(id, matches!(action, FailureAction::Dismiss))
        }) {
            self.scroller
                .update(cx, |scroller, cx| scroller.remeasure_anchored(cx));
            cx.notify();
        }
    }

    pub(crate) fn composer_submission_ready(&self) -> bool {
        self.workbench.active_worker_parent().is_none()
            && self.manual_rerun.pending.is_none()
            && self.workbench.active_continuation_card().is_none()
            && !self.composer_owner_pending
            && !self.sync_draft
            && self
                .draft_owner
                .as_ref()
                .is_none_or(|id| !self.pending_voice_text.contains_key(id))
            && self.draft_owner == self.workbench.active_session_id
            && !self.session_preview_pending()
            && !self.attachments_loading()
            && !self.workbench.execution_save_pending()
            && !self.workbench.settings_onboarding
            && !self.workbench.settings_open
            && !self.workbench.search_open
            && !self.workbench.shortcuts_open
            && !self.workbench.scheduled_page_open
            && !self.workbench.drawer_is_maximized()
            && self.workbench.active_state().is_some()
    }

    fn submit_or_queue(&mut self, text: String, cx: &mut Context<Self>) -> bool {
        if !self.composer_submission_ready() {
            return false;
        }
        let trimmed = text.trim();
        if let Some(bg_cmd) = trimmed.strip_prefix("/bg ").map(str::trim)
            && !bg_cmd.is_empty()
        {
            let workspace = self.workbench.active_workspace_path();
            self.dispatch(
                BridgeCommand::StartBackgroundTask {
                    workspace,
                    command: bg_cmd.to_string(),
                    shell_id: self.workbench.selected_terminal_shell.clone(),
                },
                cx,
            );
            self.workbench.record_history(&text);
            cx.notify();
            return true;
        }
        if let Some(img_prompt) = trimmed.strip_prefix("/imagine ").map(str::trim)
            && !img_prompt.is_empty()
        {
            let workspace = self.workbench.active_workspace_path();
            let Some(session_id) = self.workbench.active_session_id.clone() else {
                return false;
            };
            self.dispatch(
                BridgeCommand::GenerateImage {
                    session_id,
                    workspace,
                    prompt: img_prompt.to_string(),
                    size: "1024x1024".to_string(),
                },
                cx,
            );
            if let Some(state) = self.workbench.active_state_mut() {
                state.push_notice(NoticeLevel::Info, format!("Generating image: {img_prompt}"));
            }
            self.workbench.record_history(&text);
            cx.notify();
            return true;
        }
        let mut outgoing = text.clone();
        let desktop_invocation =
            if let Some(rest) = trimmed.strip_prefix("/freefall ").map(str::trim) {
                Some((quench_core::ComputerBackendKind::Freefall, rest))
            } else if let Some(rest) = trimmed.strip_prefix("/cua ").map(str::trim) {
                Some((quench_core::ComputerBackendKind::Cua, rest))
            } else {
                trimmed
                    .strip_prefix("/computer ")
                    .map(str::trim)
                    .map(|rest| (self.workbench.settings.computer_backend, rest))
            };
        if let Some((backend, task)) = desktop_invocation
            && !task.is_empty()
        {
            if !self.workbench.settings.computer_use {
                let locale = self.workbench.locale;
                if let Some(state) = self.workbench.active_state_mut() {
                    state.push_notice(
                        NoticeLevel::Warning,
                        match locale {
                            Locale::ZhCn => {
                                "请先在「设置 → 行为」中开启计算机使用（内置纯 Rust 后台模式，不影响前台鼠标）。"
                            }
                            Locale::ZhTw => {
                                "請先在「設定 → 行為」中開啟電腦使用（內建純 Rust 背景模式，不影響前景滑鼠）。"
                            }
                            _ => {
                                "Enable Computer Use in Settings → Behavior first (built-in pure-Rust background mode; never affects foreground mouse)."
                            }
                        },
                    );
                }
                cx.notify();
                return false;
            }
            quench_core::set_computer_backend(backend);
            let locale = self.workbench.locale;
            if let Some(state) = self.workbench.active_state_mut() {
                state.push_notice(
                    NoticeLevel::Info,
                    match locale {
                        Locale::ZhCn => format!(
                            "已使用内置 {} 后台引擎（不影响前台鼠标或焦点）",
                            backend.label()
                        ),
                        Locale::ZhTw => format!(
                            "已使用內建 {} 背景引擎（不影響前景滑鼠或焦點）",
                            backend.label()
                        ),
                        _ => format!(
                            "Using built-in {} background backend (no foreground mouse/focus interference)",
                            backend.label()
                        ),
                    },
                );
            }
            outgoing = format!(
                "[Desktop control via built-in {} (background-only; NEVER move the foreground mouse, activate windows, or steal focus)]\n\
                 Call `list_windows` first to resolve the target `window_id` and `pid`, then use `screenshot`/`ui_tree`/`click`/`type_text`/`press_key`/`scroll` strictly on that background window.\n\n\
                 User request: {task}",
                backend.label()
            );
        }
        let unsupported = !self.pending_images.is_empty() && !self.active_profile_accepts_images();
        let preview_failed = self
            .workbench
            .active_session_id
            .as_ref()
            .is_some_and(|id| self.failed_session_previews.contains(id));
        if unsupported || self.workbench.active_state().is_none() || preview_failed {
            if unsupported {
                self.notify_error(TextKey::AttachImageUnsupported, cx);
            }
            return false;
        }
        // Preserve draft images until the queue or runtime accepts the submission.
        let images = self.pending_images.clone();
        if trimmed.is_empty() && images.is_empty() && self.workbench.active_attachments().is_empty()
        {
            return false;
        }
        // A new prompt dismisses any composer popover the user left open, so the conversation is
        // not covered by a menu that no longer refers to what is happening.
        self.workbench.close_all_composer_popovers();
        let busy = self
            .workbench
            .active_state()
            .is_some_and(|state| state.is_busy());
        if busy {
            let attachments = self.workbench.active_attachments().to_vec();
            if self
                .workbench
                .enqueue_with_images(outgoing.clone(), attachments, images)
                .is_some()
            {
                self.composer_send_epoch = self.composer_send_epoch.wrapping_add(1);
                self.workbench.clear_active_attachments();
                self.pending_images.clear();
                self.workbench.record_history(&text);
                if let Some(id) = self.workbench.active_session_id.clone() {
                    self.workbench.save_draft_text(&id, String::new());
                    self.persist_composer_draft(&id, "", cx);
                    self.persist_queued_for(&id, cx);
                }
                cx.notify();
                return true;
            }
            return false;
        }
        if let Some(command) = self.workbench.submit_composer(&outgoing, images) {
            self.composer_send_epoch = self.composer_send_epoch.wrapping_add(1);
            self.pending_images.clear();
            self.workbench.record_history(&text);
            if let Some(id) = self.workbench.active_session_id.clone() {
                self.workbench.save_draft_text(&id, String::new());
                self.persist_composer_draft(&id, "", cx);
            }
            self.dispatch(command, cx);
            self.sync_scroller(APPENDED, cx);
            self.scroller
                .update(cx, |scroller, cx| scroller.scroll_to_end(cx));
            true
        } else {
            false
        }
    }

    /// Whether the exact model selected by this session can consume image input.
    pub(crate) fn active_profile_accepts_images(&self) -> bool {
        match self.workbench.composer_settings().active_profile() {
            // Use the model's own metadata/override/catalog, never a service-wide flag.
            Some(profile) => self
                .workbench
                .settings
                .resolved_model_supports_vision(profile, &profile.model),
            None => true,
        }
    }

    /// A busy conversation may supplement its pinned model or queue for the next
    /// one. Resolve the exact destination at send time (runtime receipt for supplements).
    pub(crate) fn attachments_loading(&self) -> bool {
        self.workbench
            .active_session_id
            .as_ref()
            .is_some_and(|id| self.attachment_jobs.contains_key(id))
    }

    fn can_stage_images_for(&self, id: &SessionId) -> bool {
        self.workbench.states.get(id).is_some_and(|s| s.is_busy())
            || self.session_accepts_images(id)
    }

    fn session_accepts_images(&self, id: &SessionId) -> bool {
        if self.workbench.active_session_id.as_ref() == Some(id) {
            return self.active_profile_accepts_images();
        }
        let settings = &self.workbench.settings;
        self.workbench
            .session_meta(id)
            .and_then(|meta| {
                quench_core::session_model::SessionModel::resolve(
                    settings,
                    meta.model_selection.as_ref(),
                    &meta.model,
                )
            })
            .and_then(|choice| {
                settings
                    .profiles
                    .iter()
                    .find(|p| p.id == choice.profile_id)
                    .map(|p| settings.resolved_model_supports_vision(p, &choice.model))
            })
            .unwrap_or(true)
    }

    /// Consume image clipboard entries, even invalid ones, so a failed upload
    /// cannot quietly fall back to pasting unrelated clipboard text.
    pub(crate) fn attach_clipboard_image(&mut self, cx: &mut Context<Self>) -> bool {
        if self.workbench.active_worker_parent().is_some() {
            return false;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        self.attach_clipboard_item(&item, cx)
    }

    fn attach_clipboard_item(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        use gpui_kit::ClipboardEntry;
        if self.workbench.active_worker_parent().is_some() {
            return false;
        }
        let Some(session_id) = self.workbench.active_session_id.clone() else {
            return false;
        };
        let mut entries = item
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                ClipboardEntry::Image(image) => Some(image),
                _ => None,
            })
            .peekable();
        // Native image bytes take precedence over file or plain-text
        // representations of the same clipboard item. Explorer file copies are
        // explicit paths; image imports may be outside the workspace, while
        // ordinary file references are still constrained by prepare().
        if entries.peek().is_none() {
            let paths: Vec<_> = item
                .entries()
                .iter()
                .filter_map(|entry| match entry {
                    ClipboardEntry::ExternalPaths(paths) => Some(paths.paths()),
                    _ => None,
                })
                .flatten()
                .cloned()
                .collect();
            if paths.is_empty() {
                return false;
            }
            self.stage_dropped_paths(paths, cx);
            return true;
        }
        if !self.can_stage_images_for(&session_id) {
            self.notify_error(TextKey::AttachImageUnsupported, cx);
            return true;
        }
        let available = MAX_PENDING_IMAGES.saturating_sub(self.pending_images.len());
        if available == 0 {
            self.notify_error(TextKey::AttachImageLimitReached, cx);
            return true;
        }
        // Do not duplicate arbitrary oversized native image buffers. Keep a
        // bounded batch of input bytes and normalize on the background worker.
        let mut remaining_bytes = crate::attachments::MAX_IMAGE_IMPORT_BYTES;
        let mut overflow = false;
        let batch: Vec<_> = entries
            .by_ref()
            .take(available)
            .filter_map(|image| {
                if image.bytes.is_empty() || image.bytes.len() > remaining_bytes {
                    overflow = true;
                    None
                } else {
                    remaining_bytes -= image.bytes.len();
                    Some(image.bytes.clone())
                }
            })
            .collect();
        overflow |= entries.next().is_some();
        if batch.is_empty() {
            self.notify_error(TextKey::AttachmentRejected, cx);
            return true;
        }
        *self.attachment_jobs.entry(session_id.clone()).or_default() += 1;
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            let count = batch.len();
            let urls: Vec<_> = batch
                .into_iter()
                .filter_map(|bytes| crate::attachments::encode_image_data_url(&bytes))
                .collect();
            let rejected = overflow || urls.len() != count;
            (urls, rejected)
        });
        cx.spawn(async move |this, cx| {
            let (images, rejected) = job.await;
            let _ = this.update(cx, |app, cx| {
                app.apply_bridge_event(
                    BridgeEvent::AttachmentsReady {
                        session_id,
                        files: vec![],
                        images,
                        rejected,
                    },
                    cx,
                );
            });
        })
        .detach();
        true
    }

    /// Opens a file dialog and attaches every picked image.
    pub(crate) fn attach_image_from_dialog(&mut self, cx: &mut Context<Self>) {
        self.pick_attachments(true, cx);
    }

    fn stage_dropped_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if let Some(session_id) = self.workbench.active_session_id.clone() {
            self.dispatch(
                BridgeCommand::PrepareDroppedPaths {
                    session_id,
                    workspace: self.workbench.active_workspace_path(),
                    paths,
                },
                cx,
            );
        }
    }

    fn pick_attachments(&mut self, images_only: bool, cx: &mut Context<Self>) {
        if self.workbench.active_worker_parent().is_some() {
            return;
        }
        let label = if images_only {
            TextKey::AttachImageTitle
        } else {
            TextKey::AttachFilesTip
        };
        let Some(session_id) = self.workbench.active_session_id.clone() else {
            return;
        };
        let workspace = self.workbench.active_workspace_path();
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(t(self.workbench.locale, label).into()),
        });
        self.attachment_pickers += 1;
        cx.spawn(async move |this, cx| {
            let result = picked.await;
            let _ = this.update(cx, |app, cx| {
                app.attachment_pickers = app.attachment_pickers.saturating_sub(1);
                if let Ok(Ok(Some(paths))) = result {
                    let cmd = if images_only {
                        BridgeCommand::PrepareAttachments {
                            session_id,
                            workspace,
                            paths,
                            images_only: true,
                        }
                    } else {
                        BridgeCommand::PrepareDroppedPaths {
                            session_id,
                            workspace,
                            paths,
                        }
                    };
                    app.dispatch(cmd, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// How many images are waiting to be sent.
    pub(crate) fn pending_image_count(&self) -> usize {
        self.pending_images.len()
    }

    /// Approximate decoded payload size of every pending image, for the chip tooltip.
    ///
    /// Base64 inflates by 4/3, so the encoded length is scaled back down to give the user
    /// the size they would recognise from the file listing.
    pub(crate) fn pending_image_bytes(&self) -> usize {
        self.pending_images
            .iter()
            .map(|url| {
                let encoded = url
                    .split_once(";base64,")
                    .map(|(_, tail)| tail.len())
                    .unwrap_or(0);
                encoded / 4 * 3
            })
            .sum()
    }

    /// Keeps history cursors, `@mention` autocomplete and the saved draft in sync with the composer.
    pub(crate) fn on_composer_text_changed(&mut self, text: &str, cx: &mut Context<Self>) {
        // Late native input notifications from a previous session must never overwrite
        // the newly selected chat's draft before its editor has been synchronized.
        if self.composer_owner_pending || self.draft_owner != self.workbench.active_session_id {
            return;
        }
        self.workbench.reset_history_cursor();
        // Any edit re-arms a completion panel the user dismissed with `Esc`.
        self.workbench.rearm_completion();
        if let Some(session_id) = self.workbench.active_session_id.clone() {
            self.workbench
                .save_draft_text(&session_id, text.to_string());
            self.persist_composer_draft(&session_id, text, cx);
        }
        let cursor = self.textarea.read(cx).cursor();
        let query = text
            .get(..cursor)
            .and_then(extract_at_mention)
            .map(str::to_string);
        let changed = query != self.workbench.mention_query;
        self.workbench.set_mention_query(query.clone());
        if let Some(query) =
            query.filter(|q| changed && crate::state::strip_chat_mention_prefix(q).is_none())
        {
            let workspace = self.workbench.active_workspace_path();
            self.dispatch(BridgeCommand::ListWorkspaceFiles { workspace, query }, cx);
        }
        cx.notify();
    }

    /// Replaces the in-progress `@` query with the picked workspace path.
    fn pick_mention(
        &mut self,
        candidate: crate::state::MentionCandidate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = self.textarea.read(cx).value().to_string();
        let cursor = self.textarea.read(cx).cursor();
        if !self.workbench.mention_candidates.contains(&candidate) {
            return;
        }
        let Some(query) = self.workbench.mention_query.as_deref() else {
            return;
        };
        let Some((next, caret)) = crate::state::pick_mention_at(&draft, cursor, query, &candidate)
        else {
            return;
        };
        let prefix = &next[..caret];
        let position = gpui_kit::component::input::Position::new(
            prefix.bytes().filter(|b| *b == b'\n').count() as u32,
            prefix.rsplit('\n').next().unwrap_or("").chars().count() as u32,
        );
        let path = candidate.path_token();
        if let crate::state::MentionCandidate::Conversation { id, .. } = candidate {
            let Some(owner) = self.workbench.active_session_id.clone() else {
                return;
            };
            self.dispatch(
                BridgeCommand::RegisterConversationReference {
                    owner,
                    source: id,
                    token: crate::state::render_at_mention(&path)
                        .trim_end()
                        .to_string(),
                },
                cx,
            );
        }
        self.textarea.update(cx, |state, cx| {
            state.set_value(next.clone(), window, cx);
            state.set_cursor_position(position, window, cx);
        });
        self.workbench.clear_mentions();
        self.on_composer_text_changed(&next, cx);
    }

    /// Opens the native file picker and stages the chosen files on the composer.
    fn attach_files(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.pick_attachments(false, cx);
    }

    /// Detaches one staged attachment chip from the composer.
    fn detach_file(&mut self, path: String, cx: &mut Context<Self>) {
        self.workbench.remove_attached_file(&path);
        cx.notify();
    }

    /// Switches agent mode for the composer and the active session.
    fn choose_agent_mode(&mut self, mode: AgentMode, cx: &mut Context<Self>) {
        let command = self.workbench.set_agent_mode(mode);
        self.workbench.close_all_composer_popovers();
        if let Some(command) = command {
            self.dispatch(command, cx);
        }
        cx.notify();
    }

    /// Switches permission mode for the composer and the active session.
    fn choose_permission_mode(&mut self, mode: PermissionMode, cx: &mut Context<Self>) {
        if self.composer_permission_blocked() {
            return;
        }
        let command = self.workbench.set_permission_mode(mode);
        self.workbench.close_all_composer_popovers();
        if let Some(command) = command {
            self.dispatch(command, cx);
        }
        cx.notify();
    }

    /// Moves queued prompt `id` one slot closer to the front.
    fn promote_queued(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.workbench.promote_queued_prompt(id) {
            self.persist_active_queued(cx);
            cx.notify();
        }
    }

    /// Drops queued prompt `id`.
    fn remove_queued(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.workbench.remove_queued_prompt(id) {
            self.persist_active_queued(cx);
            cx.notify();
        }
    }

    /// Drops every removable queued/held prompt for the active session.
    fn clear_queued(&mut self, cx: &mut Context<Self>) {
        if self.workbench.clear_queued_prompts() {
            self.persist_active_queued(cx);
            cx.notify();
        }
    }

    /// Requests atomic withdrawal of an unconsumed mid-turn supplement (`注入中`) so the
    /// user can cancel it, pull it back into the editor, or demote it into the FIFO queue.
    fn withdraw_pending_steer(
        &mut self,
        turn_id: quench_core::TurnId,
        request_id: u64,
        intent: crate::state::WithdrawIntent,
        cx: &mut Context<Self>,
    ) {
        if let Some(command) = self
            .workbench
            .begin_withdraw_supplement(turn_id, request_id, intent)
        {
            if let Some(bridge) = &self.bridge {
                let _ = bridge.send(command);
            }
            cx.notify();
        }
    }

    /// Steers the running turn with the current composer draft (or gracefully queues when the
    /// turn is transitioning and cannot accept a supplement right now).
    fn steer_composer_draft(
        &mut self,
        draft: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.attachments_loading()
            || self.workbench.settings_onboarding
            || self.workbench.execution_save_pending()
            || self.workbench.settings_open
            || self.workbench.model_menu_open
            || self.workbench.mode_menu_open
            || self.workbench.permission_menu_open
        {
            return false;
        }
        if !crate::views::composer::has_composer_payload(
            draft,
            self.workbench.active_attachments(),
            self.pending_images.len(),
        ) {
            return false;
        }
        if let Some(command) = self
            .workbench
            .begin_draft_supplement(draft, &self.pending_images)
        {
            if self.dispatch_supplement(command, cx) {
                self.composer_send_epoch = self.composer_send_epoch.wrapping_add(1);
                self.workbench.record_history(draft);
                self.pending_images.clear();
                self.workbench.clear_active_attachments();
                self.textarea
                    .update(cx, |state, cx| state.set_value("", window, cx));
                self.on_composer_text_changed("", cx);
                cx.notify();
                return true;
            }
            return false;
        }
        // Gracefully fall back to queuing when the turn is momentarily between safe boundaries
        // (e.g. starting/cancelling) instead of leaving the user's message stranded.
        if self.submit_or_queue(draft.to_string(), cx) {
            self.textarea
                .update(cx, |state, cx| state.set_value("", window, cx));
            self.on_composer_text_changed("", cx);
            self.show_toast(
                match self.workbench.locale {
                    Locale::ZhCn => "当前步骤暂不可注入，已加入队列",
                    Locale::ZhTw => "目前步驟暫不可注入，已加入佇列",
                    _ => "Turn is transitioning; added to queue",
                },
                cx,
            );
            cx.notify();
            return true;
        }
        self.notify_error(TextKey::SupplementUnavailable, cx);
        false
    }

    /// Restore the exact rejected payload without overwriting newer edits or starting a new turn.
    fn restore_supplement_draft(
        &mut self,
        owner: &SessionId,
        draft: crate::state::QueuedPrompt,
        cx: &mut Context<Self>,
    ) {
        let active = self.workbench.active_session_id.as_ref() == Some(owner);
        let no_images = if active {
            self.pending_images.is_empty()
        } else {
            self.image_drafts.get(owner).is_none_or(Vec::is_empty)
        };
        if no_images
            && self.workbench.draft_text_for(owner).trim().is_empty()
            && self
                .workbench
                .attached_files
                .get(owner)
                .is_none_or(Vec::is_empty)
        {
            self.workbench.save_draft_text(owner, draft.text.clone());
            self.persist_composer_draft(owner, &draft.text, cx);
            self.workbench
                .attach_files_for(owner.clone(), draft.attachments);
            if active {
                self.pending_images = draft.images;
                self.sync_draft = true;
            } else if !draft.images.is_empty() {
                self.image_drafts.insert(owner.clone(), draft.images);
            }
        } else {
            self.workbench
                .queued_prompts
                .entry(owner.clone())
                .or_default()
                .push(draft);
            if active {
                self.show_toast(
                    match self.workbench.locale {
                        Locale::ZhCn => "输入框已有草稿，已暂存到待发送队列",
                        Locale::ZhTw => "輸入框已有草稿，已暫存到待傳送佇列",
                        _ => "Draft is non-empty; kept in queue",
                    },
                    cx,
                );
            }
        }
    }

    /// The local bridge accepting a command is not yet an acknowledgment from the turn. Keep the
    /// reserved queue item / draft backup until SupplementApplied or SupplementRejected arrives.
    fn dispatch_supplement(&mut self, command: BridgeCommand, cx: &mut Context<Self>) -> bool {
        let BridgeCommand::SendAgentCommand {
            session_id,
            command:
                quench_core::UserCommand::Supplement {
                    turn_id,
                    request_id,
                    ..
                },
            ..
        } = &command
        else {
            return false;
        };
        let (id, turn, request) = (session_id.clone(), *turn_id, *request_id);
        let sent = self
            .bridge
            .as_ref()
            .is_some_and(|bridge| bridge.send(command).is_ok());
        if !sent {
            self.workbench.settle_supplement(&id, turn, request, false);
            self.persist_queued_for(&id, cx);
            self.notify_error(TextKey::SupplementUnavailable, cx);
        } else {
            self.show_toast(t(self.workbench.locale, TextKey::SupplementPending), cx);
        }
        sent
    }

    /// Deliver a queued item into the live turn; never cancel it or restart the session to steer it.
    fn send_queued_now(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.session_preview_pending()
            || self.workbench.settings_onboarding
            || self.workbench.execution_save_pending()
        {
            return;
        }
        let Some(item) = self
            .workbench
            .active_queued_prompts()
            .iter()
            .find(|p| p.id == id)
        else {
            return;
        };
        if matches!(
            item.delivery,
            crate::state::QueuedDelivery::SupplementPending { .. }
        ) {
            return;
        }
        if !item.images.is_empty()
            && !self.workbench.active_state().is_some_and(|s| s.is_busy())
            && !self.active_profile_accepts_images()
        {
            self.notify_error(TextKey::AttachImageUnsupported, cx);
            return;
        }
        if self.workbench.active_state().is_some_and(|s| s.is_busy()) {
            if let Some(command) = self.workbench.begin_queued_supplement(id) {
                if self.dispatch_supplement(command, cx) {
                    self.composer_send_epoch = self.composer_send_epoch.wrapping_add(1);
                    self.persist_active_queued(cx);
                }
            } else {
                self.notify_error(TextKey::SupplementUnavailable, cx);
            }
        } else if self.bridge.is_some() && self.workbench.prioritize_queued_prompt(id) {
            self.run_next_queued(cx);
        }
        cx.notify();
    }

    /// Pops queued prompt `id` back into the composer (restoring its attachments/images).
    /// When the composer already holds an unsent draft, swaps the two payloads cleanly so
    /// neither message is lost (Claude Code / Codex Desktop parity).
    fn edit_queued(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let draft_text = self.textarea.read(cx).value().to_string();
        let had_draft = crate::views::composer::has_composer_payload(
            &draft_text,
            self.workbench.active_attachments(),
            self.pending_images.len(),
        );
        let draft_images = std::mem::take(&mut self.pending_images);
        if let Some(item) =
            self.workbench
                .swap_queued_prompt_with_draft(id, draft_text, draft_images.clone())
        {
            self.pending_images = item.images;
            let text = item.text;
            self.workbench.close_all_composer_popovers();
            self.textarea.update(cx, |state, cx| {
                state.set_value(text.clone(), window, cx);
                state.focus(window, cx);
            });
            // `set_value` does not emit `InputEvent::Change`, so resync the draft state here.
            self.on_composer_text_changed(&text, cx);
            self.persist_active_queued(cx);
            if had_draft {
                self.show_toast(
                    match self.workbench.locale {
                        Locale::ZhCn => "已与当前草稿交换并进入编辑",
                        Locale::ZhTw => "已與目前草稿交換並進入編輯",
                        _ => "Swapped with current draft",
                    },
                    cx,
                );
            }
            cx.notify();
        } else {
            self.pending_images = draft_images;
        }
    }

    /// Starts the next queued prompt once the previous turn has gone idle.
    fn run_next_queued(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.workbench.active_session_id.clone() else {
            return;
        };
        self.run_next_queued_for(session_id, cx);
    }

    fn run_next_queued_for(&mut self, session_id: SessionId, cx: &mut Context<Self>) {
        let active = self.workbench.active_session_id.as_ref() == Some(&session_id);
        if self
            .workbench
            .queued_prompts
            .get(&session_id)
            .and_then(|q| {
                q.iter()
                    .find(|p| p.delivery == crate::state::QueuedDelivery::Queued)
            })
            .is_some_and(|item| !item.images.is_empty())
            && !self.session_accepts_images(&session_id)
        {
            if active {
                self.notify_error(TextKey::AttachImageUnsupported, cx);
            }
            return;
        }
        if let Some(command) = self.workbench.next_queued_command(&session_id) {
            self.dispatch(command, cx);
            self.persist_queued_for(&session_id, cx);
            if active {
                self.sync_scroller(APPENDED, cx);
            }
        }
        cx.notify();
    }

    /// The floating composer capsule callbacks.
    fn composer_actions(&self, weak: WeakEntity<Self>) -> ComposerActions {
        // A deferred pointer activation must not change whichever chat was opened after this paint.
        let owner = self.workbench.active_meta().map(|m| {
            (
                m.id.clone(),
                m.workspace.clone(),
                m.execution_revision,
                m.model_selection_revision,
            )
        });
        let owns = move |app: &Self| {
            owner.as_ref().is_some_and(|(id, path, execution, model)| {
                app.workbench.active_meta().is_some_and(|m| {
                    &m.id == id
                        && &m.workspace == path
                        && m.execution_revision == *execution
                        && m.model_selection_revision == *model
                })
            })
        };
        ComposerActions {
            focus_editor: Some(callback(weak.clone(), |app, window, cx| {
                if app.workbench.has_transient_overlay() {
                    app.workbench.close_transient_overlays();
                }
                app.restore_composer_focus(window, cx);
                cx.notify();
            })),
            drop_paths: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |paths, cx| {
                    let _ = weak.update(cx, |app, cx| app.stage_dropped_paths(paths, cx));
                }
            })),
            paste_clipboard: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |item: &ClipboardItem, _window: &mut Window, cx: &mut App| {
                    weak.update(cx, |app, cx| {
                        let handled = app.attach_clipboard_item(item, cx);
                        if handled {
                            cx.notify();
                        }
                        handled
                    })
                    .unwrap_or(false)
                }
            })),
            primary: Some(callback(weak.clone(), |app, window, cx| {
                app.primary_action(window, cx)
            })),
            stop: Some(callback(weak.clone(), |app, _window, cx| {
                app.request_cancel(cx)
            })),
            cancel_voice: Some(callback(weak.clone(), |app, _window, cx| {
                app.dispatch(BridgeCommand::DiscardVoiceRecording, cx);
            })),
            toggle_voice: Some(callback(weak.clone(), |app, _window, cx| {
                app.toggle_voice_recording(cx)
            })),
            attach_files: Some(callback(weak.clone(), |app, window, cx| {
                app.attach_files(window, cx)
            })),
            remove_attachment: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |path: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.detach_file(path, cx));
                }
            })),
            remove_image: Some(Rc::new({
                let weak = weak.clone();
                let owns = owns.clone();
                move |index, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if owns(app) && index < app.pending_images.len() {
                            app.pending_images.remove(index);
                            cx.notify();
                        }
                    });
                }
            })),
            preview_image: Some(Rc::new({
                let weak = weak.clone();
                let owns = owns.clone();
                move |index, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if owns(app)
                            && let Some(url) = app.pending_images.get(index)
                        {
                            app.workbench.lightbox_image = Some(url.clone());
                            cx.notify();
                        }
                    });
                }
            })),
            toggle_mode_menu: Some(callback(weak.clone(), |app, window, cx| {
                app.toggle_composer_mode(window, cx);
            })),
            select_agent_mode: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owns = owns.clone();
                move |mode: AgentMode, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if !owns(app) {
                            return;
                        }
                        app.choose_agent_mode(mode, cx);
                        if window.last_input_was_keyboard() {
                            window.focus(&app.composer_mode_focus, cx);
                        } else {
                            app.restore_composer_focus(window, cx);
                        }
                    });
                }
            })),
            toggle_permission_menu: Some(callback(weak.clone(), |app, window, cx| {
                app.toggle_composer_permission(window, cx);
            })),
            select_permission_mode: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owns = owns.clone();
                move |mode: PermissionMode, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if !owns(app) {
                            return;
                        }
                        app.choose_permission_mode(mode, cx);
                        if window.last_input_was_keyboard() {
                            window.focus(&app.composer_permission_focus, cx);
                        } else {
                            app.restore_composer_focus(window, cx);
                        }
                    });
                }
            })),
            select_thinking_level: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owns = owns.clone();
                move |level: ThinkingLevel, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if owns(app) {
                            app.choose_thinking_level(level, cx)
                        }
                    });
                }
            })),
            toggle_context_inspector: Some(callback(weak.clone(), |app, window, cx| {
                let will_open = !app.workbench.context_inspector_open;
                if will_open {
                    app.workbench.close_transient_overlays();
                }
                app.workbench.toggle_context_inspector();
                if app.workbench.context_inspector_open {
                    app.inspector_scroll.set_offset(Default::default());
                    window.focus(&app.inspector_focus, cx);
                } else {
                    app.restore_composer_focus(window, cx);
                }
                cx.notify();
            })),
            toggle_model_menu: Some(callback(weak.clone(), |app, window, cx| {
                app.toggle_composer_model(window, cx);
            })),
            select_model: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owns = owns.clone();
                move |choice, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if owns(app) {
                            app.choose_composer_model(choice.clone(), cx)
                        }
                    });
                }
            })),
            select_model_source: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |source: crate::views::composer::ComposerModelSource,
                      _window: &mut Window,
                      cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.composer_model_source = Some(source);
                        app.composer_model_highlight = None;
                        app.composer_model_scroll.set_offset(Default::default());
                        cx.notify();
                    });
                }
            })),
            refresh_models: Some(callback(weak.clone(), |app, _window, cx| {
                app.refresh_composer_models(cx);
            })),
            open_settings: Some(callback(weak.clone(), |app, window, cx| {
                app.workbench.close_model_menu();
                app.open_settings_at(SettingsTab::Providers, window, cx)
            })),
            run_slash_command: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |command: &'static str, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.run_slash_command(command, window, cx));
                }
            })),
            pick_mention: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |path: crate::state::MentionCandidate, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.pick_mention(path, window, cx));
                }
            })),
            promote_queued: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: u64, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.promote_queued(id, cx));
                }
            })),
            edit_queued: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: u64, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.edit_queued(id, window, cx));
                }
            })),
            remove_queued: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: u64, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.remove_queued(id, cx));
                }
            })),
            demote_queued: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: u64, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.workbench.demote_queued_prompt(id) {
                            app.persist_active_queued(cx);
                            cx.notify();
                        }
                    });
                }
            })),
            reorder_queued: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owns = owns.clone();
                move |dragged_id: u64, target_id: u64, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if owns(app) && app.workbench.move_queued_prompt(dragged_id, target_id) {
                            app.persist_active_queued(cx);
                            cx.notify();
                        }
                    });
                }
            })),
            clear_queued: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owns = owns.clone();
                move |_window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if owns(app) {
                            app.clear_queued(cx);
                        }
                    });
                }
            })),
            withdraw_steer: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owns = owns.clone();
                move |turn_id, request_id, intent, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if owns(app) {
                            app.withdraw_pending_steer(turn_id, request_id, intent, cx);
                        }
                    });
                }
            })),
            steer_draft: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owns = owns.clone();
                move |window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if owns(app) && app.workbench.active_state().is_some_and(|s| s.is_busy()) {
                            let draft = app.textarea.read(cx).value().to_string();
                            app.steer_composer_draft(&draft, window, cx);
                        }
                    });
                }
            })),
            send_queued_now: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owns = owns.clone();
                // Do not reinterpret a click painted for an old turn as "start a new turn".
                let queue_target = |app: &Self| {
                    app.workbench
                        .active_state()
                        .map(|s| (s.is_busy(), s.supplement_target()))
                };
                let painted = queue_target(self);
                move |id: u64, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if owns(app) && painted == queue_target(app) {
                            app.send_queued_now(id, cx)
                        }
                    });
                }
            })),
        }
    }

    /// Cancels the running turn of the active session, if any.
    pub fn request_cancel(&mut self, cx: &mut Context<Self>) {
        if self.workbench.active_worker_parent().is_some() {
            return;
        }
        if let Some(command) = self.workbench.cancel_current_turn() {
            self.dispatch(command, cx);
            self.sync_scroller(APPENDED, cx);
        }
        cx.notify();
    }

    /// Restores keyboard focus to the composer (or window root) after dismissing a modal/overlay.
    fn restore_composer_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workbench.active_worker_parent().is_some() {
            self.focus_handle.focus(window, cx);
            return;
        }
        reclaim_native_composer_focus(window);
        self.textarea
            .update(cx, |state, cx| state.focus(window, cx));
    }

    fn textarea_composing(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.textarea.update(cx, |state, cx| {
            gpui_kit::EntityInputHandler::marked_text_range(state, window, cx).is_some()
        })
    }

    fn focused_composer_ime(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.textarea.read(cx).focus_handle(cx).is_focused(window) {
            return self.textarea_composing(window, cx);
        }
        if self
            .composer_model_search
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return self.composer_model_search.update(cx, |state, cx| {
                gpui_kit::EntityInputHandler::marked_text_range(state, window, cx).is_some()
            });
        }
        false
    }

    /// Handles `Esc`: dismisses modal overlays/popovers in visual z-order first, otherwise cancels
    /// the active turn.
    fn on_escape_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An IME candidate Escape belongs to the editor, not Stop or a modal.
        if self.focused_composer_ime(window, cx) {
            return;
        }
        if self.exit_confirmation.pending {
            let _ = self.exit_confirmation.answer(Some(0));
            self.restore_composer_focus(window, cx);
            cx.notify();
            return;
        }
        if self.workbench.lightbox_image.take().is_some() {
            self.restore_composer_focus(window, cx);
            cx.notify();
            return;
        }
        if self.workbench.settings_open {
            if self.workbench.settings_tab == SettingsTab::Providers
                && !self.uses_inline_provider_recovery()
                && (self.workbench.provider_editor_open
                    || self.catalog_editor == Some(SettingsTab::Providers))
            {
                self.cancel_provider_editor(window, cx);
                return;
            }
            if self.catalog_editor == Some(SettingsTab::Mcp)
                && self.workbench.settings_tab == SettingsTab::Mcp
            {
                self.dismiss_mcp_editor(window, cx);
                return;
            }
            if self.catalog_editor == Some(SettingsTab::Skills)
                && self.workbench.settings_tab == SettingsTab::Skills
            {
                self.close_skill_editor(window, cx);
                return;
            }
            if self.settings_inputs.dismiss_project_actions(cx)
                || self.settings_inputs.dismiss_appearance_picker(cx)
            {
                return;
            }
            self.dismiss_settings(window, cx);
            self.restore_composer_focus(window, cx);
            return;
        }
        if self.workbench.close_rewind_prompt() {
            self.restore_composer_focus(window, cx);
            cx.notify();
            return;
        }
        if self.workbench.shortcuts_open {
            self.workbench.close_shortcuts();
            self.restore_composer_focus(window, cx);
            cx.notify();
            return;
        }
        if self.workbench.search_open {
            self.workbench.close_search();
            self.restore_composer_focus(window, cx);
            cx.notify();
            return;
        }
        if self.workbench.file_link_menu.take().is_some()
            || self.workbench.web_link_menu.take().is_some()
        {
            cx.notify();
            return;
        }
        if self.workbench.renaming_session.is_some() {
            self.cancel_rename(window, cx);
            self.restore_composer_focus(window, cx);
            return;
        }
        if self.workbench.dirty_delete_prompt.take().is_some() {
            cx.notify();
            return;
        }
        if self.workbench.scheduled_page_open {
            if self.scheduled_create_open {
                self.scheduled_create_open = false;
            } else {
                self.workbench.scheduled_page_open = false;
                self.restore_composer_focus(window, cx);
            }
            cx.notify();
            return;
        }
        if self.workbench.context_inspector_open {
            self.workbench.close_context_inspector();
            self.restore_composer_focus(window, cx);
            cx.notify();
            return;
        }
        if self.workbench.session_menu.is_some() {
            self.workbench.close_session_menu();
            cx.notify();
            return;
        }
        if self.workbench.mode_menu_open
            || self.workbench.permission_menu_open
            || self.workbench.model_menu_open
        {
            let focus = if self.workbench.model_menu_open {
                self.composer_model_focus.clone()
            } else if self.workbench.permission_menu_open {
                self.composer_permission_focus.clone()
            } else {
                self.composer_mode_focus.clone()
            };
            self.workbench.close_all_composer_popovers();
            window.focus(&focus, cx);
            cx.notify();
            return;
        }
        if self.workbench.sidebar_project_menu.take().is_some() {
            self.restore_composer_focus(window, cx);
            cx.notify();
            return;
        }
        self.request_cancel(cx);
    }

    /// Toggles the `Ctrl+K` Search & Command Palette modal and focuses its input when opened.
    fn toggle_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_scroll.set_offset(Default::default());
        let will_open = !self.workbench.search_open;
        if will_open {
            if self.workbench.settings_open {
                self.close_settings_overlay(window, cx);
            }
            self.workbench.close_shortcuts();
            self.workbench.lightbox_image = None;
            let _ = self.workbench.close_rewind_prompt();
            if self.workbench.renaming_session.is_some() {
                self.cancel_rename(window, cx);
            }
            self.workbench.close_transient_overlays();
        }
        self.workbench.toggle_search();
        if self.workbench.search_open {
            self.search_input.update(cx, |state, cx| {
                state.set_value("", window, cx);
                state.focus(window, cx);
            });
        } else {
            self.restore_composer_focus(window, cx);
        }
        cx.notify();
    }

    /// Toggles the right Worktree & Files inspector drawer, loading git diff stats if on a worktree.
    fn toggle_drawer(&mut self, cx: &mut Context<Self>) {
        self.workbench.close_transient_overlays();
        self.workbench.toggle_drawer();
        self.workbench
            .record_active_session_drawer_layout(self.layout.width);
        self.persist_layout(cx);
        if self.workbench.drawer_open {
            self.prepare_drawer_content(self.workbench.drawer_tab, false, cx);
        }
        cx.notify();
    }

    /// Shows a transient bottom-right toast pill for 2.2 seconds.
    fn show_toast(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.toast_serial = self.toast_serial.wrapping_add(1);
        let serial = self.toast_serial;
        self.toast = Some((serial, message.into()));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(2200))
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.toast.as_ref().is_some_and(|(id, _)| *id == serial) {
                    app.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Marks one code block as recently copied (`Copied` for 1.5s).
    fn on_code_copied(&mut self, key: String, cx: &mut Context<Self>) {
        self.workbench.mark_code_copied(key.clone());
        self.show_toast(t(self.workbench.locale, TextKey::Copied), cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.workbench.clear_code_copied(&key) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn activate_result(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let live_hit = match &target {
            Target::TranscriptHit(id, record) => self
                .workbench
                .states
                .get(id)
                .filter(|s| s.is_busy())
                .and_then(|s| {
                    let hit = self
                        .workbench
                        .transcript_hits
                        .iter()
                        .find(|h| &h.id == id && h.record_index == Some(*record))?;
                    s.transcript_row(*record)
                        .or_else(|| s.live_snippet_row(&hit.snippet))
                }),
            _ => None,
        };
        self.workbench.close_search();
        match target {
            Target::Command(action) => self.run_command_action(action, window, cx),
            Target::File(path) => {
                self.workbench.open_drawer(WorkDrawerTab::Files);
                self.workbench
                    .record_active_session_drawer_layout(self.layout.width);
                self.persist_layout(cx);
                self.open_preview(&path, cx);
            }
            Target::Session(id) => self.select_session(id, cx),
            Target::TranscriptHit(id, record) => {
                self.select_session(id.clone(), cx);
                if let Some(block) = live_hit.and_then(|row| {
                    self.workbench
                        .active_state_mut()?
                        .reveal_transcript_row(row)
                }) {
                    self.highlight_hit(block, cx);
                } else {
                    self.pending_hit = Some((id, record));
                }
            }
            Target::Setting(tab, key) => {
                self.set_settings_tab(tab, cx);
                self.ensure_settings_open(window, cx);
                self.settings_focus.reveal(key, window, cx);
                if tab == SettingsTab::Providers && key != TextKey::SettingsModels {
                    self.workbench.provider_editor_open = true;
                }
                let revision = self.workbench.search_revision;
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(1800))
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        if app.workbench.search_revision == revision {
                            app.settings_focus.key = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    /// Runs a command chosen from the `Ctrl+K` Command Palette.
    fn run_command_action(
        &mut self,
        action: CommandAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workbench.close_search();
        match action {
            CommandAction::NewChat => {
                let workspace = self.workbench.active_base_workspace_path();
                self.create_session(workspace, false, cx);
            }
            CommandAction::NewWorktree => {
                if self.workbench.worktree_available {
                    // Same rule as the sidebar: isolate the workspace the user is looking at, not the
                    // process launch directory that `primary_workspace` still holds after a restart.
                    let workspace = self.workbench.active_workspace_path();
                    self.create_session(workspace, true, cx);
                }
            }
            CommandAction::OpenFolder => {
                let workspace = self.workbench.active_workspace_path();
                self.open_folder_in_explorer(workspace, cx);
            }
            CommandAction::OpenInEditor => {
                let workspace = self.workbench.active_workspace_path();
                self.open_path_in_editor(workspace, cx);
            }
            CommandAction::OpenInTerminal => {
                let workspace = self.workbench.active_workspace_path();
                self.open_in_terminal(workspace, None, cx);
            }
            CommandAction::CopyWorkspacePath => {
                let path = self
                    .workbench
                    .active_workspace_path()
                    .to_string_lossy()
                    .into_owned();
                cx.write_to_clipboard(ClipboardItem::new_string(path));
                self.show_toast(t(self.workbench.locale, TextKey::Copied), cx);
            }
            CommandAction::ToggleSidebar => self.toggle_sidebar(cx),
            CommandAction::ToggleDrawer => self.toggle_drawer(cx),
            CommandAction::CompactContext => self.compact_active_session(cx),
            CommandAction::ExportMarkdown => {
                if let Some(md) = self.workbench.export_active_markdown() {
                    cx.write_to_clipboard(ClipboardItem::new_string(md));
                    self.show_toast(t(self.workbench.locale, TextKey::Copied), cx);
                }
            }
            CommandAction::ToggleTheme => {
                let next = self.workbench.theme_mode.toggled();
                self.set_theme_mode(next, cx);
            }
            CommandAction::ToggleShortcuts => self.toggle_shortcuts(window, cx),
            CommandAction::OpenSettings => self.toggle_settings(window, cx),
        }
    }

    /// Runs a slash command selected from the composer's `/` autocomplete menu.
    fn run_slash_command(
        &mut self,
        cmd: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.textarea.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        self.on_composer_text_changed("", cx);
        let prefill =
            |this: &mut Self, prefix: &'static str, window: &mut Window, cx: &mut Context<Self>| {
                this.textarea.update(cx, |state, cx| {
                    state.set_value(prefix, window, cx);
                    state.set_cursor_position(
                        gpui_kit::component::input::Position::new(0, prefix.chars().count() as u32),
                        window,
                        cx,
                    );
                    state.focus(window, cx);
                });
                this.on_composer_text_changed(prefix, cx);
                cx.notify();
            };
        match cmd {
            "/acp" => {
                if let Some(session_id) = self.workbench.active_session_id.clone() {
                    self.workbench.acp_notice_pending.insert(session_id.clone());
                    self.workbench.acp_loading.insert(session_id.clone());
                    self.dispatch(BridgeCommand::LoadAcpStatus { session_id }, cx);
                }
            }
            "/compact" => self.compact_active_session(cx),
            "/new" => self.run_command_action(CommandAction::NewChat, window, cx),
            "/worktree" => self.run_command_action(CommandAction::NewWorktree, window, cx),
            "/drawer" => self.toggle_drawer(cx),
            "/export" => self.run_command_action(CommandAction::ExportMarkdown, window, cx),
            "/theme" => self.run_command_action(CommandAction::ToggleTheme, window, cx),
            "/settings" => self.run_command_action(CommandAction::OpenSettings, window, cx),
            "/clear" => cx.notify(),
            "/bg" => prefill(self, "/bg ", window, cx),
            "/imagine" => prefill(self, "/imagine ", window, cx),
            "/freefall" => prefill(self, "/freefall ", window, cx),
            "/cua" => prefill(self, "/cua ", window, cx),
            "/computer" => prefill(self, "/computer ", window, cx),
            "/voice" => self.pick_audio_to_transcribe(cx),
            "/mic" => self.toggle_voice_recording(cx),
            "/import" => self.import_transcript(window, cx),
            "/revoke" => match self.workbench.revoke_session_approvals() {
                Some(command) => {
                    self.dispatch(command, cx);
                }
                None => {
                    let locale = self.workbench.locale;
                    if let Some(state) = self.workbench.active_state_mut() {
                        state.push_notice(
                            NoticeLevel::Info,
                            i18n::t(locale, TextKey::SlashRevokeNone),
                        );
                    }
                    cx.notify();
                }
            },
            _ => {}
        }
    }

    /// Draft starters never send a message or overwrite existing input.
    fn fill_suggestion(&mut self, text: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.textarea.update(cx, |state, cx| {
            if state.value().trim().is_empty() {
                state.set_value(text, window, cx);
                let last_line = text.split('\n').count().saturating_sub(1) as u32;
                state.set_cursor_position(
                    gpui_kit::component::input::Position::new(last_line, u32::MAX),
                    window,
                    cx,
                );
            } else {
                state.focus(window, cx);
            }
        });
        cx.notify();
    }

    /// Accepts the highlighted autocomplete row, or closes the panel when there is nothing to pick.
    fn accept_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let locale = self.workbench.locale;
        let busy = self
            .workbench
            .active_state()
            .is_some_and(|state| state.is_busy());
        let draft = self.textarea.read(cx).value().to_string();
        match self.workbench.composer_completion(locale, &draft, busy) {
            ComposerCompletion::Slash { .. } => {
                let matches = matching_slash_commands_for_locale(locale, &draft);
                if let Some(cmd) = matches
                    .get(self.workbench.slash_selected.min(matches.len() - 1))
                    .map(|cmd| cmd.name)
                {
                    self.run_slash_command(cmd, window, cx);
                }
            }
            ComposerCompletion::Mention { .. } => {
                if let Some(path) = self.workbench.selected_mention().cloned() {
                    self.pick_mention(path, window, cx);
                }
            }
            ComposerCompletion::None => {}
        }
    }

    /// Moves the autocomplete highlight by `delta` rows, wrapping at both ends.
    fn move_completion(&mut self, delta: isize, cx: &mut Context<Self>) {
        let busy = self
            .workbench
            .active_state()
            .is_some_and(|state| state.is_busy());
        let draft = self.textarea.read(cx).value().to_string();
        if self.workbench.move_composer_completion(&draft, busy, delta) {
            cx.notify();
        }
    }

    /// Recalls sent prompts with `Up`/`Down`, starting only from an empty draft.
    fn recall_history(&mut self, older: bool, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.textarea.read(cx).value().to_string();
        // Only start recalling from an empty draft, but keep stepping once a recall is in progress.
        let recalling = self.workbench.history_cursor.is_some();
        if !recalling && !current.is_empty() {
            return;
        }
        let recalled = if older {
            self.workbench.history_prev().map(str::to_string)
        } else {
            self.workbench.history_next().map(str::to_string)
        };
        // `history_prev`/`history_next` already advanced the browse cursor; capture it
        // so the draft resync below cannot reset it and force every step to restart.
        let cursor_after = self.workbench.history_cursor;
        if let Some(text) = recalled {
            self.textarea.update(cx, |state, cx| {
                state.set_value(text.clone(), window, cx);
                state.focus(window, cx);
            });
            // `set_value` does not emit `InputEvent::Change`, so resync the draft state here.
            self.on_composer_text_changed(&text, cx);
            self.workbench.history_cursor = cursor_after;
            cx.notify();
        }
    }

    fn composer_controls_blocked(&self) -> bool {
        self.workbench.active_worker_parent().is_some()
            || self.workbench.active_continuation_card().is_some()
            || self.manual_rerun.pending.is_some()
            || self.workbench.active_meta().is_none()
            || self.workbench.execution_save_pending()
            || self
                .workbench
                .active_state()
                .is_some_and(|session| session.is_busy())
    }

    fn composer_model_blocked(&self) -> bool {
        self.workbench.active_worker_parent().is_some()
            || self.workbench.active_continuation_card().is_some()
            || self.manual_rerun.pending.is_some()
            || self.session_preview_pending()
            || self.workbench.active_meta().is_none()
            || self.workbench.execution_save_pending()
    }

    fn toggle_composer_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer_model_blocked() {
            return;
        }
        let will_open = !self.workbench.model_menu_open;
        if will_open {
            self.workbench.close_session_menu();
            self.workbench.sidebar_project_menu = None;
            self.workbench.file_link_menu = None;
            self.workbench.close_context_inspector();
        }
        self.workbench.toggle_model_menu();
        if self.workbench.model_menu_open {
            self.composer_model_search.update(cx, |state, cx| {
                state.set_value("", window, cx);
                state.focus(window, cx);
            });
            use crate::views::composer::ComposerModelSource;
            self.composer_model_source = if self.composer_model_recents.is_empty() {
                self.workbench
                    .composer_settings()
                    .active_profile_id
                    .clone()
                    .map(ComposerModelSource::Profile)
            } else {
                Some(ComposerModelSource::Recent)
            };
            let current = crate::views::composer::LEGACY_THINKING_LEVELS
                .iter()
                .position(|level| *level == self.workbench.thinking_level)
                .unwrap_or(0);
            self.composer_reasoning_slider.update(cx, |slider, cx| {
                slider.set_value(current as f32, window, cx)
            });
            self.composer_model_highlight = crate::views::composer::scoped_model_choices(
                self.workbench.composer_settings(),
                "",
                self.composer_model_source.as_ref(),
                &self.composer_model_recents,
            )
            .iter()
            .position(|choice| choice.selected);
            self.composer_model_scroll.set_offset(Default::default());
        } else {
            window.focus(&self.composer_model_focus, cx);
        }
        cx.notify();
    }

    fn toggle_composer_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer_controls_blocked() {
            return;
        }
        if !self.workbench.mode_menu_open {
            self.workbench.close_session_menu();
            self.workbench.sidebar_project_menu = None;
            self.workbench.file_link_menu = None;
            self.workbench.close_context_inspector();
        }
        self.workbench.toggle_mode_menu();
        let focus = if self.workbench.mode_menu_open {
            let index = match self.workbench.agent_mode {
                AgentMode::Agent => 0,
                AgentMode::Plan => 1,
                AgentMode::Goal => 2,
            };
            &self.composer_mode_rows[index]
        } else {
            &self.composer_mode_focus
        };
        window.focus(focus, cx);
        cx.notify();
    }

    fn dismiss_composer_permission(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.workbench.permission_menu_open {
            return false;
        }
        self.workbench.close_all_composer_popovers();
        window.focus(&self.composer_permission_focus, cx);
        cx.notify();
        true
    }

    fn composer_permission_blocked(&self) -> bool {
        self.workbench.active_worker_parent().is_some()
            || self.workbench.active_meta().is_none()
            || self.workbench.execution_save_pending()
            || self.workbench.agent_mode == AgentMode::Goal
    }

    fn toggle_composer_permission(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer_permission_blocked() {
            return;
        }
        if !self.workbench.permission_menu_open {
            self.workbench.close_session_menu();
            self.workbench.sidebar_project_menu = None;
            self.workbench.file_link_menu = None;
            self.workbench.close_context_inspector();
        }
        self.workbench.toggle_permission_menu();
        if self.workbench.permission_menu_open {
            let index = match self.workbench.permission_mode {
                PermissionMode::Ask => 0,
                PermissionMode::AcceptEdits => 1,
                PermissionMode::Auto => 2,
            };
            window.focus(&self.composer_permission_rows[index], cx);
        } else {
            window.focus(&self.composer_permission_focus, cx);
        }
        cx.notify();
    }

    fn choose_composer_model(
        &mut self,
        choice: crate::views::composer::ComposerModelChoice,
        cx: &mut Context<Self>,
    ) {
        if self.composer_model_blocked()
            || self.composer_model_save.is_some()
            || (choice.selected && !self.workbench.needs_session_model_choice())
        {
            return;
        }
        if let Some(id) = self.workbench.active_session_id.clone() {
            let command = BridgeCommand::SetSessionModel {
                session_id: id.clone(),
                profile_id: choice.profile_id.clone(),
                model: choice.model.clone(),
            };
            self.composer_model_target = Some(id);
            self.composer_model_save = Some(choice);
            self.dispatch(command, cx);
            cx.notify();
        }
    }

    fn handle_composer_picker_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if event.keystroke.modifiers.modified() || self.focused_composer_ime(window, cx) {
            return false;
        }
        let key = event.keystroke.key.as_str();
        if key == "escape"
            && (self.workbench.mode_menu_open
                || self.workbench.permission_menu_open
                || self.workbench.model_menu_open)
        {
            self.on_escape_action(window, cx);
            return true;
        }
        if self.workbench.mode_menu_open {
            let current = self
                .composer_mode_rows
                .iter()
                .position(|row| row.is_focused(window));
            if let (Some(current), "up" | "down" | "home" | "end") = (current, key) {
                let count = self.composer_mode_rows.len();
                let next = match key {
                    "up" => (current + count - 1) % count,
                    "down" => (current + 1) % count,
                    "home" => 0,
                    _ => count - 1,
                };
                window.focus(&self.composer_mode_rows[next], cx);
                return true;
            }
        }
        if self.workbench.permission_menu_open {
            let current = self
                .composer_permission_rows
                .iter()
                .position(|row| row.is_focused(window));
            if let (Some(current), "up" | "down" | "home" | "end") = (current, key) {
                let next = match key {
                    "up" => (current + 2) % 3,
                    "down" => (current + 1) % 3,
                    "home" => 0,
                    _ => 2,
                };
                window.focus(&self.composer_permission_rows[next], cx);
                return true;
            }
        }
        if !self.workbench.model_menu_open
            || !self
                .composer_model_search
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            return false;
        }
        let model_search_ime = self.composer_model_search.update(cx, |state, cx| {
            gpui_kit::EntityInputHandler::marked_text_range(state, window, cx).is_some()
        });
        if model_search_ime {
            return false;
        }
        if !matches!(key, "up" | "down" | "enter") {
            return false;
        }
        let query = self.composer_model_search.read(cx).value().to_string();
        let choices = crate::views::composer::scoped_model_choices(
            self.workbench.composer_settings(),
            &query,
            self.composer_model_source.as_ref(),
            &self.composer_model_recents,
        );
        if !choices.is_empty() {
            if key == "enter" {
                let choice = self
                    .composer_model_highlight
                    .and_then(|index| choices.get(index))
                    .unwrap_or(&choices[0])
                    .clone();
                self.choose_composer_model(choice, cx);
            } else {
                let next = self.composer_model_highlight.map_or(
                    if key == "up" { choices.len() - 1 } else { 0 },
                    |index| {
                        if key == "up" {
                            (index + choices.len() - 1) % choices.len()
                        } else {
                            (index + 1) % choices.len()
                        }
                    },
                );
                self.composer_model_highlight = Some(next);
                let headers =
                    if self.workbench.settings.profiles.len() > 1 && !query.trim().is_empty() {
                        1 + choices[..=next]
                            .windows(2)
                            .filter(|pair| pair[0].profile_id != pair[1].profile_id)
                            .count()
                    } else {
                        0
                    };
                self.composer_model_scroll.scroll_to_item(next + headers);
                cx.notify();
            }
        }
        true
    }

    /// Routes `Up`/`Down`/`Enter`/`Tab`/`Esc` to the composer autocomplete before GPUI's keymap.
    ///
    /// Returns `true` when the keystroke was consumed.
    fn handle_completion_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.session_preview_pending() || self.composer_owner_pending {
            return false;
        }
        if self.workbench.search_open
            && self
                .search_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            && !event.keystroke.modifiers.modified()
        {
            let search_ime = self.search_input.update(cx, |state, cx| {
                gpui_kit::EntityInputHandler::marked_text_range(state, window, cx).is_some()
            });
            if search_ime {
                return false;
            }
            let delta = match event.keystroke.key.as_str() {
                "up" => -1,
                "down" => 1,
                _ => return false,
            };
            search_modal::step(&mut self.workbench, delta, &self.palette_scroll);
            cx.notify();
            return true;
        }
        if !self.textarea.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        if self.textarea_composing(window, cx) {
            return false;
        }
        let keystroke = &event.keystroke;
        let plain = !keystroke.modifiers.modified();
        let locale = self.workbench.locale;
        let busy = self
            .workbench
            .active_state()
            .is_some_and(|state| state.is_busy());
        let draft = self.textarea.read(cx).value().to_string();
        let completion = self.workbench.composer_completion(locale, &draft, busy);

        // `Ctrl+Enter` / `⌘+Enter` works universally in the focused composer:
        // - Idle: always sends immediately (even when `enter_to_send` is enabled).
        // - Busy: steers the running turn (gracefully falling back to FIFO queue when
        //   the turn is transitioning and cannot accept a supplement).
        if crate::views::composer::is_supplement_chord(keystroke) {
            if completion.is_open() {
                return false;
            }
            if busy {
                self.steer_composer_draft(&draft, window, cx);
                return true;
            }
            if !self.composer_submission_ready()
                || self.attachments_loading()
                || self.workbench.settings_open
                || self.workbench.model_menu_open
                || self.workbench.mode_menu_open
                || self.workbench.permission_menu_open
            {
                return true;
            }
            if !crate::views::composer::has_composer_payload(
                &draft,
                self.workbench.active_attachments(),
                self.pending_images.len(),
            ) {
                return true;
            }
            if self.submit_or_queue(draft, cx) {
                self.textarea
                    .update(cx, |state, cx| state.set_value("", window, cx));
                self.on_composer_text_changed("", cx);
            }
            return true;
        }
        // `Ctrl+Shift+Enter` / `⌘+Shift+Enter` queues a follow-up while busy — essential
        // when `enter_to_send` is off so keyboard users can still queue without switching modes.
        if busy && crate::views::composer::is_queue_chord(keystroke) {
            if completion.is_open()
                || !self.composer_submission_ready()
                || self.attachments_loading()
                || self.workbench.settings_open
                || self.workbench.model_menu_open
                || self.workbench.mode_menu_open
                || self.workbench.permission_menu_open
            {
                return true;
            }
            if !crate::views::composer::has_composer_payload(
                &draft,
                self.workbench.active_attachments(),
                self.pending_images.len(),
            ) {
                return true;
            }
            if self.submit_or_queue(draft, cx) {
                self.textarea
                    .update(cx, |state, cx| state.set_value("", window, cx));
                self.on_composer_text_changed("", cx);
            }
            return true;
        }
        if completion.is_open() {
            match (keystroke.key.as_str(), plain) {
                ("up", true) => {
                    if completion.rows() > 0 {
                        self.move_completion(-1, cx);
                        return true;
                    }
                    return false;
                }
                ("down", true) => {
                    if completion.rows() > 0 {
                        self.move_completion(1, cx);
                        return true;
                    }
                    return false;
                }
                ("enter" | "tab", true) => {
                    if completion.rows() > 0 {
                        self.accept_completion(window, cx);
                        return true;
                    }
                    self.workbench.dismiss_completion();
                    cx.notify();
                    return false;
                }
                ("escape", true) => {
                    self.workbench.dismiss_completion();
                    cx.notify();
                    return true;
                }
                _ => {}
            }
            return false;
        }

        // No panel open: `Up`/`Down` step through sent-prompt history only at the first/last line
        // so multiline prompts can still be navigated freely with arrow keys.
        let recalling = self.workbench.history_cursor.is_some();
        if plain {
            let (on_first_line, on_last_line) = if !draft.contains('\n') {
                (true, true)
            } else {
                let utf16_caret = self.textarea.update(cx, |state, cx| {
                    gpui_kit::EntityInputHandler::selected_text_range(state, false, window, cx)
                        .map(|sel| sel.range.start)
                });
                match utf16_caret {
                    Some(pos) => {
                        let mut utf16 = 0usize;
                        let mut byte_idx = draft.len();
                        for (i, ch) in draft.char_indices() {
                            if utf16 >= pos {
                                byte_idx = i;
                                break;
                            }
                            utf16 += ch.len_utf16();
                        }
                        let before = &draft[..byte_idx];
                        let after = &draft[byte_idx..];
                        (!before.contains('\n'), !after.contains('\n'))
                    }
                    None => (false, false),
                }
            };
            match keystroke.key.as_str() {
                "up" if draft.is_empty() || (recalling && on_first_line) => {
                    self.recall_history(true, window, cx);
                    return true;
                }
                "down" if recalling && on_last_line => {
                    self.recall_history(false, window, cx);
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    fn current_theme_tokens(&self) -> ThemeTokens {
        const THEME_TRANSITION_DURATION: Duration = Duration::from_millis(360);
        if let Some((from, to, started)) = &self.theme_transition {
            let p = (started.elapsed().as_secs_f32() / THEME_TRANSITION_DURATION.as_secs_f32())
                .clamp(0.0, 1.0);
            if p < 1.0 {
                // Smooth ease-out approximating prototype `cubic-bezier(.2, .8, .25, 1)`.
                let eased = 1.0 - (1.0 - p).powi(3);
                return from.lerp(to, eased);
            }
        }
        ThemeTokens::for_style(self.workbench.ui_style, self.workbench.theme_mode)
    }

    fn start_theme_transition(
        &mut self,
        from: ThemeTokens,
        style: crate::state::UiStyle,
        mode: UiThemeMode,
        cx: &mut Context<Self>,
    ) {
        let to = ThemeTokens::for_style(style, mode);
        if from.mode == to.mode && from.style == to.style {
            return;
        }
        if cx.reduce_motion() {
            self.theme_transition = None;
            self.theme_transition_task = None;
            crate::theme::apply_tokens_to_gpui_ext(&to, mode, true, cx);
            return;
        }
        let started = std::time::Instant::now();
        self.theme_transition = Some((from, to.clone(), started));
        let initial = self.current_theme_tokens();
        // Defer discrete dark/light polarity flip until p >= 0.5 in render() to avoid frame-0 flash.
        crate::theme::apply_tokens_to_gpui_ext(&initial, mode, false, cx);
        self.theme_transition_task = None;
    }

    /// Switches the top-level UI style (`Classic` Pi shell vs `TemperedSteel` prototype v5 shell) and persists it.
    fn set_ui_style(&mut self, style: crate::state::UiStyle, cx: &mut Context<Self>) {
        let from = self.current_theme_tokens();
        self.workbench.set_ui_style(style);
        self.workbench.settings.ui_style = Some(style.as_str().to_string());
        self.workbench.settings.theme = Some(self.workbench.theme_mode.as_str().to_string());
        self.start_theme_transition(from, self.workbench.ui_style, self.workbench.theme_mode, cx);
        apply_native_type_scale(
            AppearanceTypography::from_settings(&self.workbench.settings).interface,
            cx,
        );
        let settings = self.workbench.settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    /// Switches the active palette preset immediately and persists it to `settings.json`.
    fn set_theme_mode(&mut self, mode: UiThemeMode, cx: &mut Context<Self>) {
        let from = self.current_theme_tokens();
        self.workbench.set_theme_mode(mode);
        self.workbench.settings.ui_style = Some(self.workbench.ui_style.as_str().to_string());
        self.workbench.settings.theme = Some(mode.as_str().to_string());
        self.start_theme_transition(from, self.workbench.ui_style, mode, cx);
        apply_native_type_scale(
            AppearanceTypography::from_settings(&self.workbench.settings).interface,
            cx,
        );
        let settings = self.workbench.settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    /// Handles one click on the Mist icon rail.
    fn run_rail_action(
        &mut self,
        action: crate::views::mist::RailAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::views::mist::RailAction;
        match action {
            RailAction::ToggleSidebar => self.toggle_sidebar(cx),
            RailAction::NewTask => self.start_new_task_or_pick_project(window, cx),
            RailAction::Chat => {
                if self.workbench.scheduled_page_open {
                    self.workbench.scheduled_page_open = false;
                    cx.notify();
                } else {
                    self.toggle_sidebar(cx);
                }
            }
            // A second click on the open tool folds it away again.
            RailAction::Tool(tab)
                if self.workbench.drawer_open && self.workbench.drawer_tab == tab =>
            {
                self.toggle_drawer(cx);
            }
            RailAction::Tool(tab) => self.open_dock_tool(tab, window, cx),
            RailAction::Update => {
                let open = self.sidebar_actions(cx.weak_entity()).updates;
                window.defer(cx, move |window, cx| open(window, cx));
            }
            RailAction::Scheduled => {
                let open = self.sidebar_actions(cx.weak_entity()).open_scheduled_tasks;
                window.defer(cx, move |window, cx| open(window, cx));
            }
            RailAction::Settings => {
                let open = self.sidebar_actions(cx.weak_entity()).open_settings;
                window.defer(cx, move |window, cx| open(window, cx));
            }
        }
    }

    /// Words the composer for the current turn. Writes only when the wording actually changes.
    fn sync_mist_placeholder(&mut self, mist: bool, window: &mut Window, cx: &mut Context<Self>) {
        let locale = self.workbench.locale;
        let phase = self.workbench.active_state().map_or(0, |state| {
            if state.pending_approval.is_some() {
                2
            } else {
                u8::from(state.is_busy())
            }
        });
        let key = (locale, mist, if mist { phase } else { 0 });
        if self.placeholder_key == Some(key) || (!mist && self.placeholder_key.is_none()) {
            return;
        }
        self.placeholder_key = Some(key);
        let text = match (mist, phase) {
            (true, 2) => crate::views::mist::copy(
                locale,
                "不满意？说说想怎么改",
                "不滿意？說說想怎麼改",
                "Not right? Say what to change",
            ),
            (true, 1) => crate::views::mist::copy(
                locale,
                "补充一句，下一步会读到",
                "補充一句，下一步會讀到",
                "Add a note for the next step",
            ),
            (true, _) => crate::views::mist::copy(
                locale,
                "描述任务，@ 引用文件，/ 使用命令",
                "描述任務，@ 引用檔案，/ 使用命令",
                "Describe a task, @ for files, / for commands",
            ),
            _ => t(locale, TextKey::ComposerPlaceholder),
        };
        self.textarea
            .update(cx, |state, cx| state.set_placeholder(text, window, cx));
    }

    /// Re-applies every input placeholder for the active locale.
    ///
    /// `InputState` freezes its placeholder at construction time, so the initial values are
    /// seeded from the OS locale. Settings arrive asynchronously, which means a pinned language
    /// would otherwise leave stale placeholders behind until the app restarted.
    fn sync_input_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let locale = self.workbench.locale;
        let textarea = self.textarea.clone();
        textarea.update(cx, |state, cx| {
            state.set_placeholder(t(locale, TextKey::ComposerPlaceholder), window, cx);
        });
        self.placeholder_key = None;
        let filter_input = self.filter_input.clone();
        filter_input.update(cx, |state, cx| {
            state.set_placeholder(t(locale, TextKey::FilterProjectsPlaceholder), window, cx);
        });
        self.composer_model_search.update(cx, |state, cx| {
            state.set_placeholder(t(locale, TextKey::ComposerFindModel), window, cx);
        });
        let search_input = self.search_input.clone();
        search_input.update(cx, |state, cx| {
            state.set_placeholder(t(locale, TextKey::SearchPlaceholder), window, cx);
        });
        self.settings_inputs
            .settings_search
            .update(cx, |state, cx| {
                state.set_placeholder(t(locale, TextKey::SettingsSearchPlaceholder), window, cx);
            });
        let reason_input = self.reason_input.clone();
        reason_input.update(cx, |state, cx| {
            state.set_placeholder(t(locale, TextKey::RejectFeedbackPlaceholder), window, cx);
        });
        let commit_message_input = self.commit_message_input.clone();
        commit_message_input.update(cx, |state, cx| {
            state.set_placeholder(t(locale, TextKey::CommitMessage), window, cx);
        });
    }

    /// Applies a UI language preference (Auto or explicit locale) and persists it.
    fn set_language(
        &mut self,
        setting: LanguageSetting,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workbench.set_language_setting(setting);
        if let Some(tray) = &self.tray_icon {
            tray.set_locale(self.workbench.locale);
        }
        self.sync_input_placeholders(window, cx);
        let mut settings = self.workbench.settings.clone();
        settings.language = Some(setting.as_str().to_string());
        self.workbench.settings = settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    /// Applies the timeline reading scale and persists it.
    fn set_reading_scale(&mut self, scale: FontScale, cx: &mut Context<Self>) {
        self.workbench.set_font_scale(scale);
        let mut settings = self.workbench.settings.clone();
        settings.font_scale = Some(scale.as_str().to_string());
        self.workbench.settings = settings.clone();
        self.scroller
            .update(cx, |scroller, cx| scroller.remeasure(cx));
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    fn set_appearance_type_scale(&mut self, scale: f32, reply: bool, cx: &mut Context<Self>) {
        let next = quench_core::settings::normalize_type_scale(scale);
        let current = AppearanceTypography::from_settings(&self.workbench.settings);
        let previous = if reply {
            current.reply
        } else {
            current.interface
        };
        if next == previous {
            return;
        }
        if reply {
            self.workbench.settings.reply_font_scale_factor = Some(next);
        } else {
            self.workbench.settings.ui_font_scale = Some(next);
            apply_native_type_scale(next, cx);
        }
        self.scroller
            .update(cx, |scroller, cx| scroller.remeasure(cx));
        self.dispatch(
            BridgeCommand::SaveSettings {
                settings: self.workbench.settings.clone(),
            },
            cx,
        );
        cx.notify();
    }

    /// Turns the opt-in screen-control tools on or off and persists the choice.
    ///
    /// The bridge registers those tools while spawning a session, so a running
    /// conversation keeps its previous tool set until a new session starts.
    fn set_computer_use(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.workbench.set_computer_use(enabled);
        let settings = self.workbench.settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    fn set_computer_backend(
        &mut self,
        backend: quench_core::ComputerBackendKind,
        cx: &mut Context<Self>,
    ) {
        self.workbench.set_computer_backend(backend);
        let settings = self.workbench.settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    /// Rebinds the shortcuts whose effective keystroke differs from the built-in default.
    ///
    /// `gpui` only ever appends bindings, so an override cannot be installed by replacing the
    /// default. Instead the new keystroke is added and the default one is neutralised with
    /// `Unbind`, which only suppresses the matching action and leaves the rest of the keymap
    /// (including everything `gpui-component` registered) intact.
    pub(crate) fn apply_keybindings(&mut self, cx: &mut App) {
        let overrides = self.workbench.settings.keybindings.clone();
        let unbound = &self.workbench.settings.unbound_keybindings;
        let mut bindings = Vec::new();
        let old_overrides =
            std::mem::replace(&mut self.bound_shortcut_overrides, overrides.clone());
        for shortcut in crate::shortcuts::SHORTCUTS.iter() {
            let Some(previous) = old_overrides.get(shortcut.id) else {
                continue;
            };
            if (shortcut.id == crate::shortcuts::EMERGENCY_STOP_ID
                && crate::shortcuts::normalize_keystroke(previous) == "escape")
                || (overrides.get(shortcut.id) == Some(previous) && !unbound.contains(shortcut.id))
            {
                continue;
            }
            if let Some(action) = ShortcutCommand::action_for(shortcut.id)
                && let Some(binding) = load_binding(
                    previous,
                    Box::new(Unbind(action.name().into())),
                    shortcut.context,
                    cx,
                )
            {
                bindings.push(binding);
            }
        }
        for shortcut in crate::shortcuts::SHORTCUTS.iter() {
            let Some(action) = ShortcutCommand::action_for(shortcut.id) else {
                continue;
            };
            let action_name = SharedString::from(action.name());
            let Some(effective) =
                crate::shortcuts::configured_keystroke(shortcut, &overrides, unbound)
            else {
                if let Some(binding) = load_binding(
                    shortcut.default_keystroke,
                    Box::new(Unbind(action_name)),
                    shortcut.context,
                    cx,
                ) {
                    bindings.push(binding);
                }
                continue;
            };
            if effective == crate::shortcuts::normalize_keystroke(shortcut.default_keystroke) {
                // Back on the default. `gpui` cannot remove a binding, so re-asserting the
                // default keystroke here is what lifts a suppression installed by an earlier
                // override: bindings added later win at equal depth.
                if let Some(binding) =
                    load_binding(shortcut.default_keystroke, action, shortcut.context, cx)
                {
                    bindings.push(binding);
                }
                continue;
            }
            // The override itself first, then the suppression of the default it replaces.
            match load_binding(&effective, action, shortcut.context, cx) {
                Some(binding) => bindings.push(binding),
                None => {
                    tracing::warn!(
                        shortcut = shortcut.id,
                        keystroke = %effective,
                        "user shortcut override does not parse; keeping the default"
                    );
                    continue;
                }
            }
            if shortcut.id == crate::shortcuts::EMERGENCY_STOP_ID {
                // The custom stop key is additional, never a replacement for Escape.
                continue;
            }
            let unbind: Box<dyn Action> = Box::new(Unbind(action_name));
            if let Some(binding) =
                load_binding(shortcut.default_keystroke, unbind, shortcut.context, cx)
            {
                bindings.push(binding);
            }
        }
        if !bindings.is_empty() {
            cx.bind_keys(bindings);
        }
    }

    /// Records a shortcut while keeping explicit unbinding distinct from restoring its default.
    fn record_shortcut(&mut self, id: &'static str, keystroke: &str, cx: &mut Context<Self>) {
        let Some(shortcut) = crate::shortcuts::shortcut_by_id(id) else {
            return;
        };
        let mut settings = self.workbench.settings.clone();
        let use_default = keystroke.is_empty();
        let candidate = if use_default {
            shortcut.default_keystroke
        } else {
            keystroke
        };
        let normalized = match crate::shortcuts::validate_binding_with_unbound(
            id,
            candidate,
            &settings.keybindings,
            &settings.unbound_keybindings,
        ) {
            Ok(Some(normalized)) => normalized,
            Ok(None) | Err(crate::shortcuts::ShortcutError::InvalidKey) => {
                self.notify_error(TextKey::ShortcutInvalid, cx);
                return;
            }
            Err(crate::shortcuts::ShortcutError::Reserved) => {
                self.notify_error(TextKey::ShortcutReserved, cx);
                return;
            }
            Err(crate::shortcuts::ShortcutError::Conflict { .. }) => {
                self.notify_error(TextKey::ShortcutConflict, cx);
                return;
            }
        };
        let Some(action) = ShortcutCommand::action_for(id) else {
            return;
        };
        if load_binding(&normalized, action, shortcut.context, cx).is_none() {
            self.notify_error(TextKey::ShortcutInvalid, cx);
            return;
        }
        settings.unbound_keybindings.remove(id);
        if use_default
            || normalized == crate::shortcuts::normalize_keystroke(shortcut.default_keystroke)
        {
            settings.keybindings.remove(id);
        } else {
            settings.keybindings.insert(id.to_string(), normalized);
        }
        self.save_shortcut_settings(settings, cx);
    }

    fn unbind_shortcut(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if id == crate::shortcuts::EMERGENCY_STOP_ID
            || crate::shortcuts::shortcut_by_id(id).is_none()
        {
            return;
        }
        let mut settings = self.workbench.settings.clone();
        settings.unbound_keybindings.insert(id.to_string());
        self.save_shortcut_settings(settings, cx);
    }

    fn save_shortcut_settings(
        &mut self,
        settings: quench_core::AppSettings,
        cx: &mut Context<Self>,
    ) {
        self.workbench.settings = settings.clone();
        self.apply_keybindings(cx);
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    /// Routes a keystroke to the armed shortcut row, if any.
    ///
    /// Returns `true` when the keystroke was consumed by the recorder, which lets the global
    /// interceptor stop propagation so the composer and keymap never see it. Escape cancels.
    fn handle_shortcut_recording_key(
        &mut self,
        keystroke: &gpui_kit::Keystroke,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(id) = self.settings_inputs.recording_shortcut.clone() else {
            return false;
        };
        let Some(id) = crate::shortcuts::SHORTCUTS
            .iter()
            .find(|shortcut| shortcut.id == id)
            .map(|shortcut| shortcut.id)
        else {
            self.settings_inputs.recording_shortcut = None;
            return false;
        };
        self.settings_inputs.recording_shortcut = None;
        if keystroke.key == "escape" {
            cx.notify();
            return true;
        }
        match crate::shortcuts::keystroke_to_binding(keystroke) {
            Some(captured) => self.record_shortcut(id, &captured, cx),
            None => self.notify_error(TextKey::ShortcutInvalid, cx),
        }
        cx.notify();
        true
    }

    /// Stores one built-in tool's approval policy and persists the whole settings document.
    fn set_tool_permission(
        &mut self,
        name: &str,
        permission: ToolPermission,
        cx: &mut Context<Self>,
    ) {
        let mut settings = self.workbench.settings.clone();
        settings
            .tool_permissions
            .insert(name.to_string(), permission);
        self.workbench.settings = settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    /// Sets how many levels of `task` subagents may nest and persists the choice.
    fn set_subagent_depth(&mut self, depth: usize, cx: &mut Context<Self>) {
        let mut settings = self.workbench.settings.clone();
        settings.max_subagent_depth = Some(depth.clamp(0, 4));
        self.workbench.settings = settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    fn set_max_active_subagents(&mut self, limit: usize, cx: &mut Context<Self>) {
        let mut settings = self.workbench.settings.clone();
        settings.max_active_subagents = Some(limit.clamp(1, 32));
        self.workbench.settings = settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    /// Changes the protocol of the current draft only.
    fn set_provider_kind(&mut self, kind: ProviderKind, cx: &mut Context<Self>) {
        self.settings_inputs.provider_kind_draft = Some(kind);
        self.clear_provider_discovery();
        self.settings_inputs.provider_enrolled_metadata.clear();
        self.workbench.connection_test = crate::state::ConnectionTestState::Idle;
        self.provider_setup_test = None;
        if self.workbench.settings_open
            && self.workbench.settings_tab == SettingsTab::Providers
            && (self.workbench.provider_editor_open || self.uses_inline_provider_recovery())
        {
            self.schedule_provider_auto_fetch(120, cx);
        }
        cx.notify();
    }

    fn project_actions_owner(&self, id: &str) -> Option<&quench_core::ProjectRecord> {
        if !self.workbench.settings_open
            || self.workbench.settings_tab != SettingsTab::Projects
            || self.expanded_project_card.as_deref() != Some(id)
            || self.bridge.is_none()
        {
            return None;
        }
        let query = self.project_query.trim().to_lowercase();
        self.workbench.projects.iter().find(|project| {
            project.id == id
                && (query.is_empty()
                    || project.name.to_lowercase().contains(&query)
                    || project
                        .path
                        .to_string_lossy()
                        .to_lowercase()
                        .contains(&query))
        })
    }

    /// Switches the active Settings modal section tab.
    fn set_settings_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        if self.workbench.settings_tab != tab {
            self.expanded_project_card = None;
            self.settings_inputs.dismiss_project_actions(cx);
            self.settings_inputs.dismiss_appearance_picker(cx);
            self.settings_focus = Default::default();
        }
        self.workbench.set_settings_tab(tab);
        if tab == SettingsTab::Skills {
            let workspace = self.workbench.active_workspace_path();
            self.dispatch(
                BridgeCommand::LoadSkills {
                    workspace,
                    scope: self.workbench.skill_scope.clone(),
                },
                cx,
            );
        } else if matches!(
            tab,
            SettingsTab::Projects | SettingsTab::Instructions | SettingsTab::Modes
        ) {
            let workspace = self.workbench.active_workspace_path();
            self.dispatch(BridgeCommand::LoadProjectContext { workspace }, cx);
        } else if tab == SettingsTab::Automation {
            self.dispatch(BridgeCommand::LoadScheduledTasks, cx);
        } else if tab == SettingsTab::Network {
            self.dispatch(BridgeCommand::LoadStorageStats, cx);
        }
        cx.notify();
    }

    fn pick_audio_to_transcribe(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.workbench.active_session_id.clone() else {
            return;
        };
        let prompt = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Select audio file to transcribe (WAV / MP3 / M4A / WebM)".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = prompt.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |app, cx| {
                    app.dispatch(BridgeCommand::TranscribeAudioFile { session_id, path }, cx);
                });
            }
        })
        .detach();
    }

    fn add_scheduled_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .settings_inputs
            .sched_name
            .read(cx)
            .value()
            .trim()
            .to_string();
        let prompt = self
            .settings_inputs
            .sched_prompt
            .read(cx)
            .value()
            .trim()
            .to_string();
        if name.is_empty() || prompt.is_empty() {
            return;
        }
        let schedule_raw = self
            .settings_inputs
            .sched_interval
            .read(cx)
            .value()
            .trim()
            .to_string();
        let parsed_schedule = if schedule_raw.is_empty() {
            Some((60, None))
        } else if let Ok(minutes) = schedule_raw.parse::<u64>() {
            (minutes > 0).then_some((minutes, None))
        } else {
            quench_core::CronSchedule::parse(&schedule_raw)
                .ok()
                .map(|_| (60, Some(schedule_raw)))
        };
        let model = self
            .settings_inputs
            .sched_model
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let mode = self
            .settings_inputs
            .sched_mode
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let perm = self
            .settings_inputs
            .sched_permission
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let agent_mode = match mode.as_str() {
            "" => Some(None),
            "agent" => Some(Some(quench_core::AgentMode::Agent)),
            "plan" => Some(Some(quench_core::AgentMode::Plan)),
            "goal" => Some(Some(quench_core::AgentMode::Goal)),
            _ => None,
        };
        let permission_mode = match perm.as_str() {
            "" => Some(None),
            "ask" => Some(Some(quench_core::PermissionMode::Ask)),
            "accept-edits" => Some(Some(quench_core::PermissionMode::AcceptEdits)),
            "auto" => Some(Some(quench_core::PermissionMode::Auto)),
            _ => None,
        };
        let (Some((interval_minutes, cron)), Some(agent_mode), Some(permission_mode)) =
            (parsed_schedule, agent_mode, permission_mode)
        else {
            self.settings_error = Some((
                SettingsTab::Automation,
                "Use positive minutes or a UTC cron expression, and one of the displayed mode and permission values.".into(),
            ));
            cx.notify();
            return;
        };
        self.settings_error = None;
        let id = format!("sched-{}", quench_core::now_epoch_ms());
        let task = quench_core::ScheduledTask {
            id,
            name,
            workspace: self.workbench.active_workspace_path(),
            prompt,
            interval_minutes,
            cron,
            model_override: (!model.is_empty()).then_some(model),
            agent_mode,
            permission_mode,
            enabled: true,
            last_run_ms: Some(quench_core::now_epoch_ms()),
            last_status: None,
        };
        self.scheduled_create_open = false;
        self.dispatch(BridgeCommand::UpsertScheduledTask { task }, cx);
        self.settings_inputs
            .sched_name
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.settings_inputs
            .sched_prompt
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn webui_port_input(&self, cx: &App) -> u16 {
        self.settings_inputs
            .webui_port
            .read(cx)
            .value()
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0)
            .unwrap_or(17890)
    }

    fn start_webui_server(&mut self, cx: &mut Context<Self>) {
        let port = self.webui_port_input(cx);
        let allow_lan = self.workbench.settings.webui_allow_lan;
        let mut settings = self.workbench.settings.clone();
        settings.webui_port = Some(port);
        self.workbench.settings = settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        self.dispatch(BridgeCommand::StartWebUi { port, allow_lan }, cx);
    }

    fn toggle_webui_allow_lan(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let port = self.webui_port_input(cx);
        let mut settings = self.workbench.settings.clone();
        settings.webui_allow_lan = enabled;
        settings.webui_port = Some(port);
        self.workbench.settings = settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        if self.workbench.webui_status.is_some() {
            self.dispatch(
                BridgeCommand::StartWebUi {
                    port,
                    allow_lan: enabled,
                },
                cx,
            );
        }
        cx.notify();
    }

    fn apply_power_preferences(&self) {
        let settings = &self.workbench.settings;
        let prevent_system_sleep = settings.keep_awake_while_app_running
            || (settings.keep_awake && self.workbench.states.values().any(|state| state.is_busy()));
        crate::tray::set_idle_blockers(prevent_system_sleep, settings.prevent_screen_sleep);
    }

    fn save_global_instructions(&mut self, cx: &mut Context<Self>) {
        let text = self
            .settings_inputs
            .global_instructions
            .read(cx)
            .value()
            .trim()
            .to_owned();
        if text.len() > quench_core::instructions::MAX_INSTRUCTION_BYTES {
            self.settings_error = Some((
                SettingsTab::Instructions,
                match self.workbench.locale {
                    Locale::ZhCn | Locale::ZhTw => "全局指令不能超过 16 KiB。".into(),
                    _ => "Global instructions cannot exceed 16 KiB.".into(),
                },
            ));
            cx.notify();
            return;
        }
        let mut settings = self.workbench.settings.clone();
        settings.global_instructions = text;
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
    }

    fn save_project_memory(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workbench.active_workspace_path();
        let content = self
            .settings_inputs
            .project_memory
            .read(cx)
            .value()
            .to_string();
        self.dispatch(BridgeCommand::SaveProjectMemory { workspace, content }, cx);
    }

    fn load_mode_form(
        &mut self,
        id: String,
        duplicate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mode) = self
            .workbench
            .discovered_modes
            .iter()
            .find(|mode| mode.id == id)
            .cloned()
        else {
            return;
        };
        if !duplicate && mode.source != quench_core::ModeSource::Workspace {
            return;
        }
        self.mode_editor_tab = Default::default();
        self.editing_workspace_mode =
            (!duplicate).then(|| (self.workbench.active_workspace_path(), id));
        self.workbench.new_mode_read_only = mode.read_only;
        let name = if duplicate {
            let suffix = match self.workbench.locale {
                Locale::ZhCn => "副本",
                Locale::ZhTw => "副本",
                _ => "copy",
            };
            format!("{} {suffix}", mode.name)
        } else {
            mode.name
        };
        self.settings_inputs
            .mode_name
            .update(cx, |input, cx| input.set_value(name, window, cx));
        self.settings_inputs.mode_desc.update(cx, |input, cx| {
            input.set_value(mode.description, window, cx)
        });
        self.settings_inputs
            .mode_body
            .update(cx, |input, cx| input.set_value(mode.body, window, cx));
        self.settings_inputs.mode_tools.update(cx, |input, cx| {
            input.set_value(mode.tools.unwrap_or_default().join(", "), window, cx)
        });
        self.settings_inputs.mode_steps.update(cx, |input, cx| {
            input.set_value(
                mode.max_steps.map(|n| n.to_string()).unwrap_or_default(),
                window,
                cx,
            )
        });
        cx.notify();
    }

    fn save_workspace_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .settings_inputs
            .mode_name
            .read(cx)
            .value()
            .trim()
            .to_string();
        if name.is_empty() {
            return;
        }
        let description = self
            .settings_inputs
            .mode_desc
            .read(cx)
            .value()
            .trim()
            .to_string();
        let max_steps = self
            .settings_inputs
            .mode_steps
            .read(cx)
            .value()
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|&n| n > 0);
        let tools_raw = self
            .settings_inputs
            .mode_tools
            .read(cx)
            .value()
            .trim()
            .to_string();
        let tools = if tools_raw.is_empty() {
            None
        } else {
            let parsed: Vec<String> = tools_raw
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            (!parsed.is_empty()).then_some(parsed)
        };
        let body = self
            .settings_inputs
            .mode_body
            .read(cx)
            .value()
            .trim()
            .to_string();
        let id = name
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>()
            .trim_matches('-')
            .to_string();
        let workspace = self.workbench.active_workspace_path();
        let (id, permission) = if let Some((owner, original_id)) =
            self.editing_workspace_mode.take()
        {
            if workspace != owner {
                self.workbench.mode_save_feedback = Some((
                    false,
                    match self.workbench.locale {
                        Locale::ZhCn | Locale::ZhTw => {
                            "项目已切换，请重新打开要编辑的模式。".to_owned()
                        }
                        _ => "The project changed. Open the mode again before editing.".to_owned(),
                    },
                ));
                cx.notify();
                return;
            }
            let permission = self
                .workbench
                .discovered_modes
                .iter()
                .find(|mode| mode.id == original_id)
                .and_then(|mode| mode.permission);
            (original_id, permission)
        } else {
            let base = if id.is_empty() {
                "custom-mode".to_string()
            } else {
                id
            };
            let taken = |candidate: &str| {
                quench_core::modes::DEFAULT_MODES
                    .iter()
                    .any(|(id, _, _)| *id == candidate)
                    || self
                        .workbench
                        .discovered_modes
                        .iter()
                        .any(|mode| mode.id == candidate)
            };
            let mut candidate = base.clone();
            let mut suffix = 2;
            while taken(&candidate) {
                candidate = format!("{base}-{suffix}");
                suffix += 1;
            }
            (candidate, None)
        };
        let mode = quench_core::ModeDefinition {
            id,
            name,
            description,
            body,
            read_only: self.workbench.new_mode_read_only,
            max_steps,
            permission,
            tools,
            source: quench_core::ModeSource::Workspace,
        };
        self.dispatch(BridgeCommand::SaveWorkspaceMode { workspace, mode }, cx);
        self.settings_inputs
            .mode_name
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.settings_inputs
            .mode_desc
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.settings_inputs
            .mode_steps
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.settings_inputs
            .mode_tools
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.settings_inputs
            .mode_body
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn activate_custom_mode(&mut self, mode_id: Option<String>, cx: &mut Context<Self>) {
        if self.composer_controls_blocked() {
            return;
        }
        let mode = if let Some(mode_id) = mode_id {
            let Some(mode) = self
                .workbench
                .discovered_modes
                .iter()
                .find(|m| m.id == mode_id)
                .cloned()
            else {
                return;
            };
            Some(mode)
        } else {
            None
        };
        if let Some(command) = self.workbench.request_custom_mode(mode) {
            self.dispatch(command, cx);
        }
        cx.notify();
    }

    fn save_proxy_settings(&mut self, cx: &mut Context<Self>) {
        let mut settings = self.workbench.settings.clone();
        settings.proxy.url = self
            .settings_inputs
            .proxy_url
            .read(cx)
            .value()
            .trim()
            .to_string();
        settings.proxy.no_proxy = self
            .settings_inputs
            .proxy_no_proxy
            .read(cx)
            .value()
            .trim()
            .to_string();
        self.workbench.settings = settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    fn set_proxy_mode(
        &mut self,
        mode: quench_core::config::NetworkProxyMode,
        cx: &mut Context<Self>,
    ) {
        let mut settings = self.workbench.settings.clone();
        settings.proxy.set_mode(mode);
        self.workbench.settings = settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    fn toggle_credential_vault(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let mut settings = self.workbench.settings.clone();
        settings.use_credential_vault = enabled;
        self.workbench.settings = settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    fn skill_context_matches(
        &self,
        workspace: &std::path::Path,
        scope: &quench_core::SkillScope,
    ) -> bool {
        self.workbench.active_workspace_path() == workspace && self.workbench.skill_scope == *scope
    }

    fn open_skill_editor(&mut self) {
        if self.catalog_editor != Some(SettingsTab::Skills) {
            self.skill_list_scroll = Some(self.settings_focus.scroll_offset());
        }
        self.settings_focus.set_scroll_offset(Default::default());
        self.catalog_editor = Some(SettingsTab::Skills);
    }

    fn close_skill_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.catalog_editor = None;
        self.reset_skill_form(window, cx);
        let offset = self.skill_list_scroll.take().unwrap_or_default();
        self.settings_focus.set_scroll_offset(offset);
        let focus = self.settings_focus.clone();
        window.on_next_frame(move |w, _| {
            focus.set_scroll_offset(offset);
            w.refresh();
        });
        cx.notify();
    }

    fn reset_skill_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.skill_form_revision = self.skill_form_revision.wrapping_add(1);
        self.skill_form_owner = Some((
            self.workbench.active_workspace_path(),
            self.workbench.skill_scope.clone(),
        ));
        self.skill_read_only = false;
        self.skill_edit_ready = false;
        self.editing_workspace_skill = None;
        self.pending_skill_edit = None;
        self.settings_inputs
            .skill_name
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.settings_inputs
            .skill_desc
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.settings_inputs
            .skill_body
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn edit_workspace_skill(
        &mut self,
        skill_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self
            .workbench
            .discovered_skills
            .iter()
            .find(|s| s.toggle_key == skill_id || (s.id == skill_id && s.managed))
        else {
            return;
        };
        let readonly = !entry.managed;
        let skill_id = entry.toggle_key.clone();
        self.reset_skill_form(window, cx);
        self.skill_read_only = readonly;
        let workspace = self.workbench.active_workspace_path();
        self.editing_workspace_skill = Some((workspace.clone(), skill_id.clone()));
        self.workbench.skill_save_feedback = None;
        self.dispatch(
            BridgeCommand::LoadWorkspaceSkillEdit {
                workspace,
                scope: self.workbench.skill_scope.clone(),
                revision: self.skill_form_revision,
                skill_id,
            },
            cx,
        );
    }

    fn edit_custom_subagent(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self
            .workbench
            .settings
            .custom_subagents
            .iter()
            .find(|item| item.id == id)
            .cloned()
        else {
            return;
        };
        self.editing_subagent = Some(id);
        self.settings_inputs
            .subagent_name
            .update(cx, |input, cx| input.set_value(profile.name, window, cx));
        self.settings_inputs.subagent_desc.update(cx, |input, cx| {
            input.set_value(profile.description, window, cx)
        });
        self.settings_inputs
            .subagent_prompt
            .update(cx, |input, cx| {
                input.set_value(profile.system_prompt, window, cx)
            });
        self.settings_inputs.subagent_model.update(cx, |input, cx| {
            input.set_value(profile.model.unwrap_or_default(), window, cx)
        });
        self.settings_inputs
            .subagent_fallback
            .update(cx, |input, cx| {
                input.set_value(profile.fallback_model.unwrap_or_default(), window, cx)
            });
        cx.notify();
    }

    fn save_custom_subagent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .settings_inputs
            .subagent_name
            .read(cx)
            .value()
            .trim()
            .to_string();
        if name.is_empty() {
            return;
        }
        let desc = self
            .settings_inputs
            .subagent_desc
            .read(cx)
            .value()
            .trim()
            .to_string();
        let model = {
            let v = self
                .settings_inputs
                .subagent_model
                .read(cx)
                .value()
                .trim()
                .to_string();
            (!v.is_empty()).then_some(v)
        };
        let fallback_model = {
            let v = self
                .settings_inputs
                .subagent_fallback
                .read(cx)
                .value()
                .trim()
                .to_string();
            (!v.is_empty()).then_some(v)
        };
        let system_prompt = self
            .settings_inputs
            .subagent_prompt
            .read(cx)
            .value()
            .trim()
            .to_string();
        let id = name
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>()
            .trim_matches('-')
            .to_string();
        let id = if let Some(existing) = self.editing_subagent.take() {
            existing
        } else {
            let base = if id.is_empty() { "subagent".into() } else { id };
            let mut candidate = base.clone();
            let mut suffix = 2;
            while self
                .workbench
                .settings
                .custom_subagents
                .iter()
                .any(|item| item.id == candidate)
            {
                candidate = format!("{base}-{suffix}");
                suffix += 1;
            }
            candidate
        };
        let persona = quench_core::CustomSubagent {
            id: id.clone(),
            name,
            description: desc,
            system_prompt,
            model,
            fallback_model,
        };
        let mut settings = self.workbench.settings.clone();
        if let Some(existing) = settings.custom_subagents.iter_mut().find(|s| s.id == id) {
            *existing = persona;
        } else {
            settings.custom_subagents.push(persona);
        }
        self.workbench.settings = settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        self.settings_inputs
            .subagent_name
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.settings_inputs
            .subagent_desc
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.settings_inputs
            .subagent_model
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.settings_inputs
            .subagent_fallback
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.settings_inputs
            .subagent_prompt
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.catalog_editor = None;
        cx.notify();
    }

    fn delete_custom_subagent(&mut self, id: String, cx: &mut Context<Self>) {
        if self.editing_subagent.as_deref() == Some(&id) {
            self.editing_subagent = None;
        }
        let mut settings = self.workbench.settings.clone();
        settings.custom_subagents.retain(|s| s.id != id);
        self.workbench.settings = settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    /// Switches reasoning effort level for the active session and persists it.
    fn choose_thinking_level(&mut self, level: ThinkingLevel, cx: &mut Context<Self>) {
        if self.composer_model_blocked()
            || self.composer_model_save.is_some()
            || level == self.workbench.thinking_level
            || !crate::views::composer::composer_thinking_levels(self.workbench.composer_settings())
                .contains(&level)
        {
            return;
        }
        if let Some(command) = self.workbench.set_thinking_level(level) {
            self.dispatch(command, cx);
        }
        cx.notify();
    }

    /// Fetches live models from `GET <api_base>/models` for the profile currently in Settings.
    fn fetch_provider_models(&mut self, cx: &mut Context<Self>) {
        self.provider_auto_fetch_serial = self.provider_auto_fetch_serial.wrapping_add(1);
        let (mut profile, _) = self.composed_profile(cx);
        if self.workbench.fetching_models {
            return;
        }
        if self.bridge.is_none() || !self.validate_provider_base(&profile.api_base, cx) {
            return;
        }
        self.clear_provider_discovery();
        self.provider_setup_test_serial = self.provider_setup_test_serial.wrapping_add(1);
        let request_id = format!("quench-model-fetch:{}", self.provider_setup_test_serial);
        self.provider_model_request = Some((request_id.clone(), profile.clone()));
        profile.id = request_id;
        self.workbench.fetching_models = true;
        self.workbench.fetched_models_error = None;
        self.dispatch(BridgeCommand::FetchProviderModels { profile }, cx);
        cx.notify();
    }

    /// Schedules an automatic silent model-catalog fetch after `debounce_ms` (0 = immediate).
    fn schedule_provider_auto_fetch(&mut self, debounce_ms: u64, cx: &mut Context<Self>) {
        self.provider_auto_fetch_serial = self.provider_auto_fetch_serial.wrapping_add(1);
        let serial = self.provider_auto_fetch_serial;
        if debounce_ms == 0 {
            self.try_auto_fetch_provider_models(cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(debounce_ms))
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.provider_auto_fetch_serial == serial {
                    app.try_auto_fetch_provider_models(cx);
                }
            });
        })
        .detach();
    }

    /// Automatically queries `GET /models` when the Provider Editor is open with valid credentials.
    fn try_auto_fetch_provider_models(&mut self, cx: &mut Context<Self>) {
        if self.bridge.is_none()
            || !self.workbench.settings_open
            || self.workbench.settings_tab != SettingsTab::Providers
            || !(self.workbench.provider_editor_open || self.uses_inline_provider_recovery())
            || self.workbench.fetching_models
        {
            return;
        }
        let (mut profile, _) = self.composed_profile(cx);
        if !can_auto_fetch_models(&profile) {
            return;
        }
        self.provider_setup_test_serial = self.provider_setup_test_serial.wrapping_add(1);
        let request_id = format!("quench-model-fetch:{}", self.provider_setup_test_serial);
        self.provider_model_request = Some((request_id.clone(), profile.clone()));
        profile.id = request_id;
        self.workbench.fetching_models = true;
        self.workbench.fetched_models_error = None;
        self.dispatch(BridgeCommand::FetchProviderModels { profile }, cx);
        cx.notify();
    }

    /// Refreshes live model metadata for the active (or selected rail) provider from the composer.
    fn refresh_composer_models(&mut self, cx: &mut Context<Self>) {
        if self.bridge.is_none() || self.composer_model_refresh.is_some() {
            return;
        }
        let target = match &self.composer_model_source {
            Some(crate::views::composer::ComposerModelSource::Profile(id)) => self
                .workbench
                .settings
                .profiles
                .iter()
                .find(|profile| profile.id == *id)
                .cloned(),
            _ => self.workbench.settings.active_profile().cloned(),
        };
        let Some(mut profile) = target else {
            return;
        };
        if !can_auto_fetch_models(&profile) {
            let msg = match self.workbench.locale {
                Locale::ZhCn => "请先在「设置 → 模型」中补全该服务的接口地址与 API Key",
                Locale::ZhTw => "請先在「設定 → 模型」中補齊該服務的介面位址與 API Key",
                _ => "Configure API base URL and key in Settings → Models first",
            };
            self.show_toast(msg, cx);
            return;
        }
        let target_id = profile.id.clone();
        self.provider_setup_test_serial = self.provider_setup_test_serial.wrapping_add(1);
        let request_id = format!(
            "quench-composer-model-refresh:{}",
            self.provider_setup_test_serial
        );
        self.composer_model_refresh = Some((request_id.clone(), target_id));
        profile.id = request_id;
        self.dispatch(BridgeCommand::FetchProviderModels { profile }, cx);
        cx.notify();
    }

    fn clear_provider_discovery(&mut self) {
        self.provider_auto_fetch_serial = self.provider_auto_fetch_serial.wrapping_add(1);
        self.settings_inputs.provider_discovered_models.clear();
        self.settings_inputs
            .provider_catalog_scroll
            .set_offset(Default::default());
        self.settings_inputs.provider_discovered_metadata.clear();
        self.provider_model_request = None;
        self.workbench.fetching_models = false;
        self.workbench.fetched_models_error = None;
    }

    fn toggle_discovered_model(
        &mut self,
        model: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workbench.fetching_models
            && self
                .settings_inputs
                .provider_discovered_models
                .contains(&model)
        {
            self.pick_fetched_model(model, window, cx);
        }
    }

    fn select_visible_provider_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workbench.fetching_models {
            return;
        }
        let query = self
            .settings_inputs
            .provider_model_filter
            .trim()
            .to_lowercase();
        let matching = self
            .settings_inputs
            .provider_discovered_models
            .iter()
            .filter(|id| query.is_empty() || id.to_lowercase().contains(&query))
            .cloned()
            .collect::<Vec<_>>();
        let clear = matching
            .iter()
            .all(|id| self.settings_inputs.provider_model_draft.contains(id));
        for id in matching {
            if self.settings_inputs.provider_model_draft.contains(&id) == clear {
                self.pick_fetched_model(id, window, cx);
            }
        }
    }

    fn toggle_model_advanced(
        &mut self,
        model: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.settings_inputs.provider_model_draft.contains(&model) {
            return;
        }
        if self.settings_inputs.provider_expanded_model.as_deref() == Some(&model) {
            self.settings_inputs.provider_expanded_model = None;
        } else {
            let inputs = &mut self.settings_inputs;
            if !inputs.provider_model_fields.contains_key(&model) {
                let config = inputs
                    .provider_model_overrides
                    .get(&model)
                    .cloned()
                    .unwrap_or_default();
                let mut fields = crate::views::settings::ProviderModelFields::new(
                    self.workbench.locale,
                    &config,
                    window,
                    cx,
                );
                fields.subscriptions = fields
                    .inputs()
                    .iter()
                    .map(|field| {
                        let model = model.clone();
                        cx.subscribe_in(
                            field,
                            window,
                            move |app: &mut Self, _, event: &InputEvent, _, cx| {
                                if !matches!(event, InputEvent::Change) {
                                    return;
                                }
                                let inputs = &mut app.settings_inputs;
                                if let Some(fields) = inputs.provider_model_fields.get(&model) {
                                    let mut draft = inputs
                                        .provider_model_overrides
                                        .get(&model)
                                        .cloned()
                                        .unwrap_or_default();
                                    if fields.read_into(&mut draft, cx).is_ok() {
                                        inputs
                                            .provider_model_overrides
                                            .insert(model.clone(), draft);
                                        cx.notify();
                                    }
                                }
                            },
                        )
                    })
                    .collect();
                inputs.provider_model_fields.insert(model.clone(), fields);
            }
            inputs.provider_expanded_model = Some(model);
        }
        cx.notify();
    }

    fn change_model_advanced(
        &mut self,
        model: String,
        change: crate::views::settings::ModelAdvancedChange,
        cx: &mut Context<Self>,
    ) {
        use crate::views::settings::ModelAdvancedChange;
        if self.settings_inputs.provider_expanded_model.as_deref() != Some(&model) {
            return;
        }
        let inputs = &mut self.settings_inputs;
        let requested_level = match change {
            ModelAdvancedChange::ToggleThinking(level) => Some(level),
            ModelAdvancedChange::DefaultThinking(level) => level,
            _ => None,
        };
        if requested_level.is_some_and(|level| {
            !crate::views::settings::service_permits_thinking_level(
                inputs.provider_enrolled_metadata.get(&model),
                level,
            )
        }) {
            return;
        }
        let published = inputs.automatic_model_facts(&model, true).0;
        let draft = inputs
            .provider_model_overrides
            .entry(model.clone())
            .or_default();
        match change {
            ModelAdvancedChange::ToggleThinking(level) => {
                let mut levels = crate::views::settings::provider_model_draft_thinking(
                    Some(draft),
                    published.as_ref(),
                );
                if levels.contains(&level) {
                    levels.retain(|candidate| *candidate != level);
                } else {
                    levels.push(level);
                }
                if draft
                    .default_thinking_level
                    .is_some_and(|level| level != ThinkingLevel::Off && !levels.contains(&level))
                {
                    draft.default_thinking_level = None;
                }
                draft.reasoning_levels = Some(levels);
            }
            ModelAdvancedChange::DefaultThinking(level) => {
                inputs.provider_touched_thinking_defaults.insert(model);
                draft.default_thinking_level = level;
            }
            ModelAdvancedChange::ReasoningEffort(value) => draft.supports_reasoning_effort = value,
            ModelAdvancedChange::Vision(value) => draft.supports_vision = value,
            ModelAdvancedChange::ContextWindow(value) => draft.context_window_tokens = value,
            ModelAdvancedChange::MaxOutput(value) => draft.max_output_tokens = value,
        }
        cx.notify();
    }

    /// Enrolls/removes a model in this provider draft; never applies it directly.
    fn pick_fetched_model(
        &mut self,
        model_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.settings_inputs.provider_editor_default_model.clone();
        if let Some(index) = self
            .settings_inputs
            .provider_model_draft
            .iter()
            .position(|id| id == &model_id)
        {
            self.settings_inputs.provider_model_draft.remove(index);
            if self.settings_inputs.provider_expanded_model.as_deref() == Some(&model_id) {
                self.settings_inputs.provider_expanded_model = None;
            }
            self.settings_inputs
                .provider_enrolled_metadata
                .remove(&model_id);
            if model_id == current {
                let next = self
                    .settings_inputs
                    .provider_model_draft
                    .first()
                    .cloned()
                    .unwrap_or_default();
                self.choose_provider_default_model(next, window, cx);
            }
        } else if self.settings_inputs.provider_model_draft.len() < 512 {
            self.settings_inputs
                .provider_model_draft
                .push(model_id.clone());
            if let Some(detail) = self
                .settings_inputs
                .provider_discovered_metadata
                .get(&model_id)
            {
                self.settings_inputs
                    .provider_enrolled_metadata
                    .insert(model_id.clone(), detail.clone());
            }
            if current.trim().is_empty() {
                self.choose_provider_default_model(model_id, window, cx);
            }
        }
        cx.notify();
    }

    fn choose_provider_default_model(
        &mut self,
        model_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_inputs
            .provider_editor_default_model
            .clone_from(&model_id);
        self.settings_inputs
            .model
            .update(cx, |state, cx| state.set_value(model_id, window, cx));
        cx.notify();
    }

    fn add_provider_manual_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self
            .settings_inputs
            .provider_manual_model
            .read(cx)
            .value()
            .trim()
            .to_string();
        if model.is_empty() || model.len() > 512 || model.chars().any(char::is_whitespace) {
            self.provider_editor_error(
                "Enter a model ID without whitespace.",
                "请输入不含空格的模型 ID。",
                "請輸入不含空格的模型 ID。",
                cx,
            );
            return;
        }
        if self
            .settings_inputs
            .provider_model_draft
            .iter()
            .any(|id| id == &model)
        {
            self.provider_editor_error(
                "That model is already configured.",
                "该模型已配置。",
                "該模型已設定。",
                cx,
            );
            return;
        }
        if self.settings_inputs.provider_model_draft.len() >= 512 {
            self.provider_editor_error(
                "This provider already has 512 models.",
                "此服务已配置 512 个模型。",
                "此服務已設定 512 個模型。",
                cx,
            );
            return;
        }
        self.settings_error = None;
        self.pick_fetched_model(model, window, cx);
        self.settings_inputs
            .provider_manual_model
            .update(cx, |state, cx| state.set_value("", window, cx));
    }

    fn provider_editor_error(
        &mut self,
        en: &'static str,
        zh: &'static str,
        tw: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.settings_error = Some((
            SettingsTab::Providers,
            crate::views::settings::model_copy(self.workbench.locale, en, zh, tw).to_string(),
        ));
        cx.notify();
    }

    fn cancel_provider_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.provider_save_pending.is_some() {
            return;
        }
        if self.catalog_editor == Some(SettingsTab::Providers) {
            self.catalog_editor = None;
            if self.workbench.provider_editor_open || self.uses_inline_provider_recovery() {
                self.settings_inputs
                    .name
                    .update(cx, |input, cx| input.focus(window, cx));
            } else {
                self.settings_inputs
                    .settings_search
                    .update(cx, |input, cx| input.focus(window, cx));
            }
            cx.notify();
            return;
        }
        if self.uses_inline_provider_recovery() {
            self.dismiss_settings(window, cx);
            return;
        }
        self.catalog_editor = None;
        self.workbench.provider_editor_open = false;
        self.workbench.editing_profile_id = self.workbench.settings.active_profile_id.clone();
        self.settings_focus = Default::default();
        self.settings_error = None;
        self.load_settings_fields(window, cx);
        self.settings_inputs
            .settings_search
            .update(cx, |input, cx| input.focus(window, cx));
    }

    /// Toggles whether collapsible thinking blocks appear in the timeline.
    fn set_show_thinking(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.workbench.show_thinking = enabled;
        let mut settings = self.workbench.settings.clone();
        settings.show_thinking = Some(enabled);
        self.workbench.settings = settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    fn edit_mcp_server(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self
            .workbench
            .settings
            .mcp_servers
            .iter()
            .find(|server| server.name == name)
            .cloned()
        else {
            return;
        };
        self.clear_mcp_form(window, cx);
        self.catalog_editor = Some(SettingsTab::Mcp);
        self.editing_mcp_server = Some(name);
        self.mcp_editor_http = entry.is_http();
        self.settings_inputs.mcp_url.update(cx, |input, cx| {
            input.set_masked(entry.is_http(), window, cx)
        });
        self.settings_inputs.mcp_args.update(cx, |input, cx| {
            input.set_masked(!entry.args.is_empty(), window, cx)
        });
        self.settings_inputs.mcp_name.update(cx, |input, cx| {
            input.set_value(entry.name, window, cx);
            input.focus(window, cx);
        });
        self.settings_inputs
            .mcp_target
            .update(cx, |input, cx| input.set_value(entry.command, window, cx));
        self.settings_inputs.mcp_url.update(cx, |input, cx| {
            input.set_value(entry.url.unwrap_or_default(), window, cx)
        });
        self.settings_inputs.mcp_args.update(cx, |input, cx| {
            let args = if entry.args.is_empty() {
                String::new()
            } else {
                serde_json::to_string(&entry.args).unwrap_or_default()
            };
            input.set_value(args, window, cx)
        });
        cx.notify();
    }

    fn clear_mcp_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_mcp_server = None;
        self.mcp_editor_http = false;
        self.mcp_confirm_delete = None;
        self.settings_inputs
            .mcp_secret_map
            .update(cx, |input, cx| input.set_masked(true, window, cx));
        for input in [
            &self.settings_inputs.mcp_url,
            &self.settings_inputs.mcp_args,
        ] {
            input.update(cx, |input, cx| input.set_masked(false, window, cx));
        }
        self.settings_error = None;
        for input in [
            &self.settings_inputs.mcp_name,
            &self.settings_inputs.mcp_target,
            &self.settings_inputs.mcp_url,
            &self.settings_inputs.mcp_args,
            &self.settings_inputs.mcp_secret_map,
        ] {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
    }

    fn dismiss_mcp_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mcp_editor_pending.is_some() {
            return;
        }
        self.catalog_editor = None;
        self.clear_mcp_form(window, cx);
        window.focus(&self.settings_inputs.mcp_editor_trigger, cx);
        cx.notify();
    }

    fn toggle_mcp_enabled(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let mut settings = self.workbench.settings.clone();
        let Some(entry) = settings
            .mcp_servers
            .iter_mut()
            .find(|entry| entry.name == name)
        else {
            return;
        };
        if self.mcp_admin_pending.is_some() {
            return;
        }
        entry.disabled = !entry.disabled;
        self.workbench.mcp_test_status.remove(&name);
        self.settings_inputs.load_mcp_servers(&settings, window, cx);
        self.persist_mcp_admin(settings, cx);
        cx.notify();
    }

    fn persist_mcp_admin(&mut self, settings: quench_core::AppSettings, cx: &mut Context<Self>) {
        if self.mcp_admin_pending.is_some() {
            return;
        }
        self.mcp_admin_pending = Some(settings.mcp_servers.clone());
        self.settings_error = None;
        let result = self
            .bridge
            .as_ref()
            .ok_or_else(|| i18n::t(self.workbench.locale, TextKey::RuntimeNotRunning).to_owned())
            .and_then(|bridge| bridge.send(BridgeCommand::SaveSettings { settings }));
        if let Err(error) = result {
            self.mcp_admin_pending = None;
            self.settings_error = Some((SettingsTab::Mcp, error));
            cx.notify();
        }
    }

    /// Adds or edits one server from the visual Settings -> MCP form.
    fn add_mcp_server(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.mcp_editor_pending.is_some() {
            return;
        }
        let http = self.mcp_editor_http;
        let name = self
            .settings_inputs
            .mcp_name
            .read(cx)
            .value()
            .trim()
            .to_string();
        let target_input = if http {
            &self.settings_inputs.mcp_url
        } else {
            &self.settings_inputs.mcp_target
        };
        let target = target_input.read(cx).value().trim().to_string();
        let args_raw = self.settings_inputs.mcp_args.read(cx).value().to_string();
        if name.is_empty() || target.is_empty() {
            let message = match self.workbench.locale {
                Locale::ZhCn => "请填写服务器名称和连接地址或命令。",
                Locale::ZhTw => "請填寫伺服器名稱及連線位址或命令。",
                _ => "Enter a server name and its URL or command.",
            };
            self.settings_error = Some((SettingsTab::Mcp, message.into()));
            cx.notify();
            return;
        }
        let mut settings = self.workbench.settings.clone();
        let edited = self.editing_mcp_server.as_deref();
        if settings
            .mcp_servers
            .iter()
            .any(|item| item.name.eq_ignore_ascii_case(&name) && edited != Some(item.name.as_str()))
        {
            self.settings_error = Some((
                SettingsTab::Mcp,
                match self.workbench.locale {
                    Locale::ZhCn | Locale::ZhTw => "已存在同名的 MCP 服务。".into(),
                    _ => "An MCP server with this name already exists.".into(),
                },
            ));
            cx.notify();
            return;
        }
        let existing = settings
            .mcp_servers
            .iter()
            .find(|item| Some(item.name.as_str()) == edited);
        let args = if http {
            Vec::new()
        } else {
            match quench_core::parse_mcp_editor_args(&args_raw) {
                Ok(v) => v,
                Err(_) => {
                    let msg = match self.workbench.locale {
                        Locale::ZhCn | Locale::ZhTw => {
                            "请检查启动参数引号，或使用 JSON 字符串数组。"
                        }
                        _ => "Check argument quoting, or use a JSON string array.",
                    };
                    self.settings_error = Some((SettingsTab::Mcp, msg.into()));
                    cx.notify();
                    return;
                }
            }
        };
        let mut server = if http {
            let mut entry = McpServerConfig::http(
                name.clone(),
                &target,
                std::iter::empty::<(String, String)>(),
            );
            // Preserve secrets only for the identical endpoint. Replacing a URL never forwards
            // these headers or the OAuth client identity to a different server.
            if let Some(old) = existing.filter(|old| old.url.as_deref() == Some(target.as_str())) {
                entry.oauth_enabled = old.oauth_enabled;
                entry.oauth_client_id = old.oauth_client_id.clone();
            }
            entry
        } else {
            McpServerConfig::new(name.clone(), &target, args)
        };
        let secret_map = self
            .settings_inputs
            .mcp_secret_map
            .read(cx)
            .value()
            .to_string();
        if let Err(reason) = server.apply_management_credentials(existing, &secret_map) {
            let msg = match (reason, self.workbench.locale) {
                ("changed_target", Locale::ZhCn | Locale::ZhTw) => {
                    "连接目标已变更。为避免泄露，请重新输入凭证，或填 {} 清除旧凭证。"
                }
                ("changed_target", _) => {
                    "Connection target changed. Enter replacement credentials or {} to discard the old ones."
                }
                (_, Locale::ZhCn | Locale::ZhTw) => "请填写 JSON 字符串键值对象。",
                _ => "Enter a JSON object with string keys and values.",
            };
            self.settings_error = Some((SettingsTab::Mcp, msg.into()));
            cx.notify();
            return;
        }
        // Saving a definition is not permission to launch a new server.
        server.disabled = true;
        if let Some(old) = existing {
            server.disabled = old.disabled;
            server.disabled_tools = old.disabled_tools.clone();
        }
        if let Err(error) = server.validate() {
            self.settings_error = Some((SettingsTab::Mcp, error.to_string()));
            cx.notify();
            return;
        }
        self.mcp_editor_pending = Some(server.clone());
        if let Some(pos) = settings
            .mcp_servers
            .iter()
            .position(|item| Some(item.name.as_str()) == edited)
        {
            settings.mcp_servers[pos] = server;
        } else {
            settings.mcp_servers.push(server);
        }
        self.settings_error = None;
        let send_result = self
            .bridge
            .as_ref()
            .ok_or_else(|| i18n::t(self.workbench.locale, TextKey::RuntimeNotRunning).to_owned())
            .and_then(|bridge| bridge.send(BridgeCommand::SaveSettings { settings }));
        if let Err(error) = send_result {
            self.mcp_editor_pending = None;
            self.settings_error = Some((SettingsTab::Mcp, error));
        }
        cx.notify();
    }

    /// Removes one MCP server by name and persists settings.
    fn remove_mcp_server(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.mcp_confirm_delete.as_deref() != Some(name.as_str()) {
            self.mcp_confirm_delete = Some(name);
            cx.notify();
            return;
        }
        self.mcp_confirm_delete = None;
        self.mcp_details = None;
        if self.editing_mcp_server.as_deref() == Some(name.as_str()) {
            self.dismiss_mcp_editor(window, cx);
        }
        self.workbench.mcp_test_status.remove(&name);
        let mut settings = self.workbench.settings.clone();
        settings.mcp_servers.retain(|s| s.name != name);
        self.settings_inputs.load_mcp_servers(&settings, window, cx);
        self.persist_mcp_admin(settings, cx);
        cx.notify();
    }

    fn save_skill_preference(
        &mut self,
        keys: Vec<String>,
        managed_group: Option<bool>,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if keys.is_empty() || self.workbench.skill_preferences_pending {
            return;
        }
        let command = BridgeCommand::SetSkillEnabled {
            workspace: self.workbench.active_workspace_path(),
            scope: self.workbench.skill_scope.clone(),
            revision: self.workbench.skill_catalog_revision,
            managed_group,
            keys,
            enabled,
            expected_disabled: self.workbench.settings.disabled_skills.clone(),
        };
        self.workbench.skill_save_feedback = None;
        if self
            .bridge
            .as_ref()
            .is_some_and(|bridge| bridge.send(command).is_ok())
        {
            self.workbench.skill_preferences_pending = true;
        } else {
            self.workbench.skill_save_feedback = Some((
                false,
                t(self.workbench.locale, TextKey::RuntimeNotRunning).into(),
            ));
        }
        cx.notify();
    }

    /// Flip the validated row, then wait for the durable, scoped receipt.
    fn toggle_skill_enabled(&mut self, skill_id: String, cx: &mut Context<Self>) {
        let Some(row) = self
            .workbench
            .discovered_skills
            .iter()
            .find(|s| s.toggle_key == skill_id)
        else {
            return;
        };
        let key = row.toggle_key.clone();
        let enabled = !self.workbench.skill_scope.enabled_in(
            &self.workbench.active_workspace_path(),
            &self.workbench.settings.disabled_skills,
            &key,
        );
        self.save_skill_preference(vec![key], None, enabled, cx);
    }

    fn set_skill_group_enabled(
        &mut self,
        group: crate::views::settings::SkillCatalogGroup,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if self.workbench.skill_scope != quench_core::SkillScope::Global {
            return;
        }
        let managed = group == crate::views::settings::SkillCatalogGroup::Quench;
        let keys = self
            .workbench
            .discovered_skills
            .iter()
            .filter(|s| s.managed == managed)
            .map(|s| s.toggle_key.clone())
            .collect();
        self.save_skill_preference(keys, Some(managed), enabled, cx);
    }

    fn confirm_skill_group_enabled(
        &mut self,
        group: crate::views::settings::SkillCatalogGroup,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scope = self.workbench.skill_scope.clone();
        if scope != quench_core::SkillScope::Global || self.workbench.skill_preferences_pending {
            return;
        }
        let workspace = self.workbench.active_workspace_path();
        let revision = self.workbench.skill_catalog_revision;
        let managed = group == crate::views::settings::SkillCatalogGroup::Quench;
        let check_enabled =
            scope.enabled_checker(&workspace, &self.workbench.settings.disabled_skills);
        let (total, changed) = self
            .workbench
            .discovered_skills
            .iter()
            .filter(|s| s.managed == managed)
            .fold((0usize, 0usize), |(total, changed), row| {
                (
                    total + 1,
                    changed + usize::from(check_enabled(&row.toggle_key) != enabled),
                )
            });
        if changed == 0 {
            return;
        }
        let zh = matches!(self.workbench.locale, Locale::ZhCn | Locale::ZhTw);
        let group_name = if managed {
            "Quench"
        } else if zh {
            "公共兼容"
        } else {
            "Public & compatible"
        };
        let verb = if zh {
            if enabled { "启用" } else { "停用" }
        } else if enabled {
            "Enable"
        } else {
            "Disable"
        };
        let title = if zh {
            format!("{verb} {group_name} 组的技能？")
        } else {
            format!("{verb} skills in {group_name}?")
        };
        let detail = if zh {
            format!(
                "将在全局范围内更改 {changed}/{total} 项技能的启停偏好（包括当前筛选隐藏的技能）。不会删除或修改任何技能文件，也不会改变其他组或项目的设置。"
            )
        } else {
            format!(
                "Change {changed} of {total} skill preferences in this global group, including filtered-out entries. No skill files are edited or removed, and other groups and projects are unchanged."
            )
        };
        let answer = window.prompt(
            gpui_kit::PromptLevel::Info,
            &title,
            Some(&detail),
            &[
                gpui_kit::PromptButton::cancel(t(self.workbench.locale, TextKey::PromptCancel)),
                gpui_kit::PromptButton::new(verb),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await.ok() != Some(1) {
                return;
            }
            let _ = this.update_in(cx, |app, _, cx| {
                if app.skill_context_matches(&workspace, &scope)
                    && app.workbench.skill_catalog_revision == revision
                    && !app.workbench.skill_preferences_pending
                {
                    app.set_skill_group_enabled(group, enabled, cx);
                }
            });
        })
        .detach();
    }

    /// Saves a new workspace skill from Settings -> Skills.
    fn save_workspace_skill(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.skill_read_only || self.editing_workspace_skill.is_some() && !self.skill_edit_ready
        {
            return;
        }
        let Some((workspace, scope)) = self.skill_form_owner.clone() else {
            return;
        };
        if !self.skill_context_matches(&workspace, &scope) {
            self.workbench.skill_save_feedback = Some((
                false,
                if matches!(self.workbench.locale, Locale::ZhCn | Locale::ZhTw) {
                    "范围已切换，请重新打开编辑器。"
                } else {
                    "The scope changed. Reopen the editor."
                }
                .into(),
            ));
            cx.notify();
            return;
        }
        let name = self
            .settings_inputs
            .skill_name
            .read(cx)
            .value()
            .trim()
            .to_string();
        let description = self
            .settings_inputs
            .skill_desc
            .read(cx)
            .value()
            .trim()
            .to_string();
        let body = self
            .settings_inputs
            .skill_body
            .read(cx)
            .value()
            .trim()
            .to_string();
        if name.is_empty() || body.is_empty() {
            self.workbench.skill_save_feedback = Some((
                false,
                if matches!(self.workbench.locale, Locale::ZhCn | Locale::ZhTw) {
                    "请填写技能名称和说明正文。"
                } else {
                    "Enter a skill name and instruction body."
                }
                .into(),
            ));
            cx.notify();
            return;
        }
        let existing_id = match &self.editing_workspace_skill {
            Some((owner, id)) if owner == &workspace => Some(id.clone()),
            Some(_) => {
                self.workbench.skill_save_feedback = Some((
                    false,
                    match self.workbench.locale {
                        Locale::ZhCn | Locale::ZhTw => {
                            "项目已切换，请重新打开要编辑的技能。".to_owned()
                        }
                        _ => "The project changed. Open the skill again before editing.".to_owned(),
                    },
                ));
                cx.notify();
                return;
            }
            None => None,
        };
        self.workbench.skill_save_feedback = None;
        self.dispatch(
            BridgeCommand::SaveWorkspaceSkill {
                workspace,
                scope,
                revision: self.skill_form_revision,
                existing_id,
                name,
                description,
                body,
            },
            cx,
        );
        cx.notify();
    }

    fn confirm_skill_delete(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(record) = self
            .workbench
            .discovered_skills
            .iter()
            .find(|s| (s.toggle_key == id || s.id == id) && s.managed)
        else {
            return;
        };
        let id = record.toggle_key.clone();
        let workspace = self.workbench.active_workspace_path();
        let scope = self.workbench.skill_scope.clone();
        let zh = matches!(self.workbench.locale, Locale::ZhCn | Locale::ZhTw);
        let scope_label = match &scope {
            quench_core::SkillScope::Global => {
                if zh {
                    "全局".to_string()
                } else {
                    "Global".to_string()
                }
            }
            quench_core::SkillScope::Workspace => workspace.display().to_string(),
            quench_core::SkillScope::Agent(agent) => agent.clone(),
        };
        let detail = format!("{} · {} [{}]", record.name, scope_label, record.id);
        let answer = window.prompt(
            gpui_kit::PromptLevel::Warning,
            if zh {
                "删除此范围的技能？"
            } else {
                "Delete this skill from this scope?"
            },
            Some(&detail),
            &[
                gpui_kit::PromptButton::cancel(t(self.workbench.locale, TextKey::PromptCancel)),
                gpui_kit::PromptButton::new(if zh { "删除" } else { "Delete" }),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await.ok() != Some(1) {
                return;
            }
            let _ = this.update_in(cx, |app, _, cx| {
                if app.skill_context_matches(&workspace, &scope)
                    && app
                        .workbench
                        .discovered_skills
                        .iter()
                        .any(|s| s.toggle_key == id && s.managed)
                {
                    app.dispatch(
                        BridgeCommand::DeleteWorkspaceSkill {
                            workspace,
                            scope,
                            skill_id: id,
                        },
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    /// Refreshes uncommitted Git changes and per-turn snapshots for the active workspace.
    fn refresh_workspace_review(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workbench.active_workspace_path();
        self.dispatch(BridgeCommand::LoadWorkspaceGitStatus { workspace }, cx);
        if let Some(session_id) = self.workbench.active_session_id.clone() {
            self.dispatch(BridgeCommand::LoadTurnSnapshots { session_id }, cx);
        }
    }

    /// Reloads or closes open file previews affected by a snapshot or rewind rollback.
    fn sync_preview_after_rollback(
        &mut self,
        outcome: &quench_core::RollbackOutcome,
        cx: &mut Context<Self>,
    ) {
        let norm = |p: &str| p.replace('\\', "/");
        if let Some(open_path) = self.workbench.preview_path.clone() {
            let open_norm = norm(&open_path);
            if outcome.deleted_files.iter().any(|p| norm(p) == open_norm) {
                self.workbench.close_preview_tab(&open_path);
            } else if outcome.restored_files.iter().any(|p| norm(p) == open_norm) {
                self.open_preview(&open_path, cx);
            }
        }
        for deleted in &outcome.deleted_files {
            self.workbench.close_preview_tab(deleted);
        }
    }

    /// Loads the inline unified diff of one file in the Review drawer tab.
    fn select_review_file(&mut self, path: String, cx: &mut Context<Self>) {
        let workspace = self.workbench.active_workspace_path();
        self.workbench.review_selected_file = Some(path.clone());
        self.workbench.review_file_diff = None;
        self.workbench.review_file_error = None;
        self.dispatch(BridgeCommand::LoadWorkspaceFileDiff { workspace, path }, cx);
        cx.notify();
    }

    fn confirm_file_change(&mut self, path: String, revert: bool, cx: &mut Context<Self>) {
        if let Some(request) = self.workbench.file_request(path, revert) {
            self.dispatch(BridgeCommand::PrepareFileChange(request), cx);
        }
    }

    fn record_placement(&mut self, window: &Window, cx: &App) {
        // The final snapshot is explicitly captured before the writer barrier. Don't
        // enqueue later geometry while waiting to close a frozen update window.
        #[cfg(windows)]
        if self.update_exit_lease.is_some()
            || self
                .update_attempt
                .as_ref()
                .is_some_and(|a| a.phase == crate::update_handoff::attempt::Phase::Save)
        {
            return;
        }
        if let Some(tracker) = self.window_placement.as_mut() {
            tracker.capture(window, cx);
        }
    }

    fn snapshot_window_placement(&mut self, window: &Window, cx: &App) {
        if let Some(t) = self.window_placement.as_mut() {
            t.capture(window, cx);
        }
        // Flush the current owner metadata even when identical to the last observation;
        // a previous disk write may have failed. The writer validates local paths.
        if let Some(t) = self.window_placement.as_ref()
            && let Some(id) = self.workbench.active_session_id.clone()
        {
            let workspace = self
                .workbench
                .session_meta(&id)
                .map(|meta| meta.workspace.clone());
            t.browser_scoped(id, Some(self.workbench.browser_snapshot()), workspace);
            t.viewed_session(self.workbench.active_session_id.clone());
        }
    }

    fn finish_window_placement(&mut self, window: &Window, cx: &App) {
        self.snapshot_window_placement(window, cx);
        // Joining the writer flushes the last browser/selection and geometry observations.
        drop(self.window_placement.take());
    }

    /// Shuts down the background runtime off the UI thread so the Win32 message pump keeps
    /// servicing WebView2 / `BrowserHost` teardown `SendMessage` calls without `(未响应)`.
    fn begin_confirmed_exit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exit_in_progress {
            return;
        }
        self.exit_in_progress = true;
        self.exit_confirmation.pending = false;
        self.finish_window_placement(window, cx);
        let bridge = self.bridge.take();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        if let Some(bridge) = bridge {
            let _ = std::thread::Builder::new()
                .name("quench-exit-shutdown".to_string())
                .spawn(move || {
                    bridge.shutdown();
                    let _ = done_tx.send(());
                });
        } else {
            let _ = done_tx.send(());
        }
        cx.notify();
        cx.spawn_in(window, async move |_this, cx| {
            let _ = cx
                .background_executor()
                .spawn(async move {
                    let _ = done_rx.recv_timeout(std::time::Duration::from_millis(2500));
                })
                .await;
            let _ = cx.update(|window, cx| {
                window.remove_window();
                cx.quit();
            });
        })
        .detach();
    }

    /// Called only for a real exit. The Windows tray subclass handles hide before this hook.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        #[cfg(windows)]
        if self.update_exit_lease.is_some() {
            return true;
        }
        if self.update_launching {
            self.cancel_update_and_return(window, cx);
            return false;
        }
        match self.exit_confirmation.request(
            self.workbench.exit_interrupts_tasks()
                || self
                    .bridge
                    .as_ref()
                    .is_some_and(TokioAgentBridge::has_active_workers),
        ) {
            ExitAction::Wait => return false,
            ExitAction::Close => {
                self.finish_window_placement(window, cx);
                return true;
            }
            ExitAction::Prompt => {}
        }
        if let Some(tray) = &self.tray_icon {
            tray.show_for_exit_prompt();
        }
        // Render the themed in-app exit confirmation modal instead of an OS dialog.
        cx.notify();
        false
    }

    fn install_would_interrupt(&self) -> bool {
        self.workbench.exit_interrupts_tasks()
            || self
                .workbench
                .terminal_sessions
                .iter()
                .any(|term| term.running)
            || self
                .bridge
                .as_ref()
                .is_some_and(TokioAgentBridge::has_active_workers)
    }

    /// Consent is scoped to an explicit user request for this verified release.
    fn advance_requested_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(asset) = self.requested_update.clone() else {
            return;
        };
        if !self.workbench.is_current_update(&asset) || !self.workbench.can_install_silently(&asset)
        {
            self.requested_update = None;
            return;
        }
        if self.workbench.downloading_update {
            return;
        }
        self.requested_update = None;
        let Some((staged, package)) = self.workbench.staged_update.clone() else {
            return;
        };
        if staged == asset && self.deferred_update.is_none() {
            self.defer_confirmed_install(asset, package, window, cx);
        }
    }

    #[cfg(windows)]
    fn matches_update(
        &self,
        asset: &quench_core::ReleaseAsset,
        package: &quench_core::DownloadedUpdate,
    ) -> bool {
        self.workbench.can_install_silently(asset)
            && self.workbench.is_current_update(asset)
            && self
                .workbench
                .staged_update
                .as_ref()
                .is_some_and(|(a, p)| a == asset && p == package)
    }

    fn deferred_exit_ui_blockers(&self, cx: &App) -> Vec<&'static str> {
        let locale = self.workbench.locale;
        let pick = |zh: &'static str, tw: &'static str, en: &'static str| match locale {
            Locale::ZhCn => zh,
            Locale::ZhTw => tw,
            _ => en,
        };
        let mut out = Vec::new();
        if self.workbench.exit_interrupts_tasks()
            || self
                .bridge
                .as_ref()
                .is_some_and(TokioAgentBridge::has_active_workers)
            || self.manual_rerun.pending.is_some()
        {
            out.push(pick("运行中任务", "執行中工作", "active task"));
        }
        if self.workbench.terminal_sessions.iter().any(|t| t.running) {
            out.push(pick(
                "打开的终端（空闲也需先关闭）",
                "開啟的終端機（閒置也需先關閉）",
                "open terminal",
            ));
        }
        if !self.textarea.read(cx).value().trim().is_empty()
            || self
                .workbench
                .draft_texts
                .values()
                .any(|d| !d.trim().is_empty())
        {
            out.push(pick(
                "未发送草稿（含其他会话）",
                "未傳送草稿（含其他對話）",
                "unsent draft",
            ));
        }
        if !self.pending_images.is_empty()
            || self.image_drafts.values().any(|v| !v.is_empty())
            || self.workbench.update_has_pending_attachments_or_queue()
            || self.pending_file_prompt.is_some()
            || self.attachment_pickers != 0
            || self.attachment_jobs.values().any(|n| *n != 0)
        {
            out.push(pick(
                "待发送附件或排队消息",
                "待傳送附件或排隊訊息",
                "pending attachment or queue",
            ));
        }
        if self.workbench.voice_recording
            || self.workbench.voice_transcribing
            || self.workbench.voice_test_busy
            || self.workbench.voice_deploy_busy
            || !self.pending_voice_text.is_empty()
        {
            out.push(pick("语音任务", "語音工作", "voice task"));
        }
        if self.provider_save_pending.is_some()
            || self.composer_model_save.is_some()
            || self.workbench.update_has_pending_saves()
            || (self.workbench.settings_open
                && (self.workbench.provider_editor_open || self.catalog_editor.is_some()))
        {
            out.push(pick(
                "模型编辑或保存",
                "模型編輯或儲存",
                "model editor or pending save",
            ));
        }
        if self.workbench.checking_updates || self.workbench.downloading_update {
            out.push(pick("更新检查/下载", "更新檢查/下載", "update transfer"));
        }
        if self.exit_confirmation.pending {
            out.push(pick("退出确认", "退出確認", "exit confirmation"));
        }
        out
    }

    #[cfg(windows)]
    fn deferred_exit_blockers(&self, cx: &App) -> Vec<&'static str> {
        let mut out = self.deferred_exit_ui_blockers(cx);
        if quench_core::updates::sibling_cli_in_use() {
            let locale = self.workbench.locale;
            out.push(match locale {
                Locale::ZhCn => "运行中的命令行/TUI (quench.exe)",
                Locale::ZhTw => "執行中的命令列/TUI (quench.exe)",
                _ => "running CLI/TUI (quench.exe)",
            });
        }
        out
    }

    fn deferred_exit_busy(&self, cx: &App) -> bool {
        self.install_would_interrupt()
            || self.workbench.checking_updates
            || self.workbench.downloading_update
            || self.workbench.voice_recording
            || self.workbench.voice_transcribing
            || self.workbench.voice_test_busy
            || self.workbench.voice_deploy_busy
            || !self.pending_voice_text.is_empty()
            || self.attachment_pickers != 0
            || self.exit_confirmation.pending
            || self.manual_rerun.pending.is_some()
            || self.pending_file_prompt.is_some()
            || self.attachment_jobs.values().any(|n| *n != 0)
            || self.provider_save_pending.is_some()
            || self.composer_model_save.is_some()
            || (self.workbench.settings_open
                && (self.workbench.provider_editor_open || self.catalog_editor.is_some()))
            || !self.textarea.read(cx).value().trim().is_empty()
            || self.workbench.update_has_unsent_work()
            || !self.pending_images.is_empty()
            || self.image_drafts.values().any(|v| !v.is_empty())
    }

    #[cfg(not(windows))]
    fn defer_confirmed_install(
        &mut self,
        _asset: quench_core::ReleaseAsset,
        _package: quench_core::DownloadedUpdate,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }

    fn show_pending_prompts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::PromptLevel;
        self.advance_requested_update(window, cx);
        let locale = self.workbench.locale;
        let cancel = t(locale, TextKey::PromptCancel);
        if let Some((workspace, suggestion)) = self.unavailable_workspace.take() {
            let title = t(locale, TextKey::WorkspaceUnavailableTitle);
            let detail = i18n::fmt_workspace_unavailable_detail(
                locale,
                &workspace.display().to_string(),
                &suggestion.display().to_string(),
            );
            let answer = window.prompt(
                PromptLevel::Warning,
                title,
                Some(&detail),
                &[cancel, t(locale, TextKey::PromptChooseFolder)],
                cx,
            );
            cx.spawn_in(window, async move |this, cx| {
                if matches!(answer.await, Ok(1)) {
                    let _ = this.update_in(cx, |app, w, cx| app.switch_workspace(w, cx));
                }
            })
            .detach();
            return;
        }
        let Some(change) = self.pending_file_prompt.take() else {
            return;
        };
        let request = &change.request;
        if !self.workbench.accepts_file_request(request) {
            return;
        }
        let (title_key, confirm_key) = match change.status.as_deref() {
            None => (TextKey::DeleteFileTitle, TextKey::DeleteFileConfirm),
            Some("?") => (
                TextKey::DeleteUntrackedTitle,
                TextKey::DeleteUntrackedConfirm,
            ),
            Some(_) => (TextKey::DiscardChangesTitle, TextKey::DiscardChangesConfirm),
        };
        let title = t(locale, title_key);
        let confirm = t(locale, confirm_key);
        let project = request
            .workspace
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let target = format!(
            "{} / {}\n{}",
            project,
            request.path,
            request.workspace.display()
        );
        let answer = window.prompt(
            PromptLevel::Warning,
            title,
            Some(&target),
            &[cancel, confirm],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if matches!(answer.await, Ok(1)) {
                let _ = this.update(cx, |app, cx| {
                    if app.workbench.accepts_file_request(&change.request) {
                        app.dispatch(BridgeCommand::ApplyFileChange(change), cx);
                    }
                });
            }
        })
        .detach();
    }

    /// Refreshes the full workspace file tree shown in the Files drawer tab.
    fn refresh_workspace_tree(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workbench.active_workspace_path();
        self.dispatch(BridgeCommand::ListWorkspaceTree { workspace }, cx);
    }

    /// The composer's primary button: Send while idle, queue the draft while a turn runs.
    fn primary_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dismiss_composer_permission(window, cx)
            || self.session_preview_pending()
            || self.attachments_loading()
        {
            return;
        }
        if self.workbench.settings_onboarding {
            self.open_settings_at(SettingsTab::Providers, window, cx);
            return;
        }
        if self.workbench.active_state().is_none() {
            if let Some(first) = self.workbench.projects.first().map(|p| p.path.clone()) {
                self.create_session(first, false, cx);
            } else {
                let hint = match self.workbench.locale {
                    Locale::ZhCn => "请先添加一个本地项目文件夹",
                    Locale::ZhTw => "請先新增一個本地專案資料夾",
                    _ => "Add a local project folder first",
                };
                self.show_toast(hint, cx);
                self.prompt_add_project_and_start(window, cx);
            }
            return;
        }
        if !self.composer_submission_ready() || self.textarea_composing(window, cx) {
            return;
        }
        let text = self.textarea.read(cx).value().to_string();
        if self.submit_or_queue(text, cx) {
            self.textarea
                .update(cx, |state, cx| state.set_value("", window, cx));
            self.on_composer_text_changed("", cx);
            self.restore_composer_focus(window, cx);
        }
        cx.notify();
    }

    fn approval_scope_is_current(&self, scope: &crate::motion::ApprovalScope) -> bool {
        scope.matches(
            self.workbench.active_session_id.as_ref(),
            self.workbench
                .active_state()
                .and_then(|state| state.pending_approval.as_ref()),
        )
    }

    /// Approves the active session's pending request.
    fn approve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(command) = self.workbench.approve_pending() {
            self.dispatch(command, cx);
            self.sync_scroller(APPENDED, cx);
            self.textarea
                .update(cx, |input, cx| input.focus(window, cx));
        }
        self.clear_reason_input(window, cx);
    }

    /// Approves the active session's pending request for the rest of the session.
    fn approve_for_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(command) = self.workbench.approve_pending_for_session() {
            self.dispatch(command, cx);
            self.sync_scroller(APPENDED, cx);
            self.textarea
                .update(cx, |input, cx| input.focus(window, cx));
        }
        self.clear_reason_input(window, cx);
    }

    /// Rejects the active session's pending request, forwarding a typed reason when non-blank.
    fn reject(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reason = self.reason_input.read(cx).value().to_string();
        let reason = if reason.trim().is_empty() {
            None
        } else {
            Some(reason)
        };
        if let Some(command) = self.workbench.reject_pending(reason) {
            self.dispatch(command, cx);
            self.sync_scroller(APPENDED, cx);
            self.textarea
                .update(cx, |input, cx| input.focus(window, cx));
        }
        self.clear_reason_input(window, cx);
    }

    fn clear_reason_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reason_input.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        cx.notify();
    }

    /// Toggles the sidebar.
    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.workbench.close_session_menu();
        self.workbench.sidebar_project_menu = None;
        self.workbench.project_feedback = None;
        if self.layout.left == 0. && !self.workbench.sidebar_collapsed && self.workbench.drawer_open
        {
            self.workbench.close_drawer();
        } else {
            self.workbench.toggle_sidebar();
            if !self.workbench.sidebar_collapsed && self.layout.width < 984. {
                self.workbench.close_drawer();
            }
        }
        self.workbench
            .record_active_session_drawer_layout(self.layout.width);
        self.persist_layout(cx);
        cx.notify();
    }

    fn persist_completion_receipts(&mut self, cx: &mut Context<Self>) {
        for (session_id, receipt) in self.workbench.take_completion_receipts() {
            self.dispatch(
                BridgeCommand::SetCompletionReceipt {
                    session_id,
                    receipt,
                },
                cx,
            );
        }
    }

    fn save_drawer_visibility_change(&mut self, was_open: bool, cx: &mut Context<Self>) {
        if self.workbench.drawer_open != was_open {
            self.workbench
                .record_active_session_drawer_layout(self.layout.width);
            self.persist_layout(cx);
        }
    }

    fn remember_browser(&mut self) {
        if let Some(id) = self.workbench.active_session_id.clone() {
            let snap = self.workbench.browser_snapshot();
            if self.workbench.browser_archive.set(&id, Some(snap.clone()))
                && let Some(t) = self.window_placement.as_ref()
            {
                let workspace = self
                    .workbench
                    .session_meta(&id)
                    .map(|meta| meta.workspace.clone());
                t.browser_scoped(id, Some(snap), workspace);
            }
        }
    }
    fn persist_layout(&mut self, cx: &mut Context<Self>) {
        self.remember_browser();
        let settings = &self.workbench.settings;
        self.dispatch(
            BridgeCommand::SaveLayout {
                reading_width: settings.reading_width,
                drawer_width_ratio: settings.drawer_width_ratio,
                session_drawer_layouts: settings.session_drawer_layouts.clone(),
                collapsed_projects: settings.collapsed_projects.clone(),
                project_order: settings.project_order.clone(),
                sidebar_sort: settings.sidebar_sort.clone(),
                sidebar_show_archived: settings.sidebar_show_archived,
            },
            cx,
        );
    }

    fn sync_draft_owner(&mut self, cx: &mut Context<Self>) {
        if self.draft_owner == self.workbench.active_session_id {
            return;
        }
        if !self.composer_owner_pending
            && !self.sync_draft
            && let Some(old) = self.draft_owner.clone()
            && self.workbench.session_meta(&old).is_some()
        {
            // Capture the editor's current preedit as part of the old draft. Some IMEs
            // do not emit Change until their composition is explicitly committed.
            let old_text = self.textarea.read(cx).value().to_string();
            self.workbench.save_draft_text(&old, old_text.clone());
            self.persist_composer_draft(&old, &old_text, cx);
        }
        self.pending_hit = None;
        self.highlighted_block = None;
        if let Some(old) = self.draft_owner.take()
            && !self.pending_images.is_empty()
            && self.workbench.session_meta(&old).is_some()
        {
            self.image_drafts
                .insert(old, std::mem::take(&mut self.pending_images));
        }
        self.draft_owner = self.workbench.active_session_id.clone();
        self.pending_preview_url = None;
        self.pending_browser_new_tab_url = None;
        self.browser_input_reset = true;
        self.browser_restore_requested = false;
        self.browser_host_bounds = None;
        self.browser_host_visible = None;
        self.browser_host_passthrough = None;
        self.browser_host_theme = None;
        self.dispatch(
            BridgeCommand::SwitchBrowserSession {
                owner: self.draft_owner.clone(),
                epoch: self.workbench.browser_epoch,
                active: self.workbench.active_browser_tab_id,
                tabs: self
                    .workbench
                    .browser_tabs
                    .iter()
                    .map(|t| {
                        (
                            t.id,
                            t.url.as_deref().and_then(
                                quench_core::browser_metadata::restorable_archive_address,
                            ),
                            t.zoom,
                        )
                    })
                    .collect(),
            },
            cx,
        );
        if let Some(tracker) = self.window_placement.as_ref() {
            tracker.viewed_session(self.draft_owner.clone());
        }
        self.pending_images = self
            .draft_owner
            .as_ref()
            .and_then(|id| self.image_drafts.remove(id))
            .unwrap_or_default();
        self.workbench.clear_mentions();
        self.workbench.close_transient_overlays();
        self.workbench.close_search();
        self.workbench.close_shortcuts();
        self.workbench.renaming_session = None;
        self.sync_draft = true;
        self.composer_owner_pending = true;
        self.session_epoch = self.session_epoch.wrapping_add(1);
        self.cancel_session_preview();
    }

    /// Resolve pending editor ownership before any new keystroke, not only during paint.
    fn sync_composer_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A transcription is a pending insertion, not a replacement of active native IME preedit.
        if !self.pending_voice_text.is_empty() {
            let composing = self.textarea_composing(window, cx) && !self.composer_owner_pending;
            let ready: Vec<_> = self
                .pending_voice_text
                .keys()
                .filter(|id| !composing || self.draft_owner.as_ref() != Some(*id))
                .cloned()
                .collect();
            for id in ready {
                let Some(transcript) = self.pending_voice_text.remove(&id) else {
                    continue;
                };
                if self.workbench.session_meta(&id).is_none() {
                    continue;
                }
                let active = self.draft_owner.as_ref() == Some(&id);
                let original = if active && !self.composer_owner_pending && !self.sync_draft {
                    self.textarea.read(cx).value().to_string()
                } else {
                    self.workbench.draft_text_for(&id).to_owned()
                };
                self.workbench.save_draft_text(
                    &id,
                    if original.is_empty() {
                        transcript
                    } else {
                        format!("{original} {transcript}")
                    },
                );
                if active {
                    self.sync_draft = true;
                }
            }
        }
        if self.sync_draft && (self.composer_owner_pending || !self.textarea_composing(window, cx))
        {
            self.sync_draft = false;
            let owner_changed = self.composer_owner_pending;
            let text = self
                .draft_owner
                .as_ref()
                .map(|id| self.workbench.draft_text_for(id).to_owned())
                .unwrap_or_default();
            // Avoid equal-value replacement within a session. Across owners, reset
            // selection/undo even for equal text so editing cannot replay another draft.
            self.textarea.update(cx, |input, cx| {
                if owner_changed
                    && gpui_kit::EntityInputHandler::marked_text_range(input, window, cx).is_some()
                {
                    gpui_kit::EntityInputHandler::unmark_text(input, window, cx);
                }
                if owner_changed || input.value().as_ref() != text {
                    input.set_value(text, window, cx);
                }
            });
            self.composer_owner_pending = false;
            if owner_changed
                && !self.workbench.settings_open
                && !self.workbench.search_open
                && !self.workbench.shortcuts_open
                && !self.workbench.scheduled_page_open
                && !self.workbench.drawer_is_maximized()
            {
                self.restore_composer_focus(window, cx);
            }
        }
    }

    /// Switches the visible session and resumes its runtime.
    fn reveal_hit(&mut self, id: &SessionId, cx: &mut Context<Self>) {
        let Some((target, record)) = &self.pending_hit else {
            return;
        };
        if target != id || self.workbench.active_session_id.as_ref() != Some(id) {
            return;
        }
        let block = self
            .workbench
            .active_state_mut()
            .and_then(|s| s.reveal_transcript_row(s.transcript_row(*record)?));
        self.pending_hit = None;
        let Some(block) = block else {
            return;
        };
        self.highlight_hit(block, cx);
    }

    fn highlight_hit(&mut self, block: usize, cx: &mut Context<Self>) {
        self.highlight_epoch = self.highlight_epoch.wrapping_add(1);
        let epoch = self.highlight_epoch;
        self.highlighted_block = Some(block);
        self.scroller
            .update(cx, |s, cx| s.scroll_to_item(block, cx));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(2400))
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.highlight_epoch == epoch {
                    app.highlighted_block = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Keystrokes and actions can still edit the draft while a cold history loads,
    /// but it must not be sent until that history is attached to the target session.
    pub(crate) fn session_preview_pending(&self) -> bool {
        self.switching.is_some()
    }

    fn cancel_session_preview(&mut self) {
        if self.switching.take().is_some()
            && let Some(bridge) = self.bridge.as_ref()
        {
            bridge.preview_session(None);
        }
        self.loading = false;
    }

    fn release_transcripts(&self, retired: Vec<crate::state::AppState>, cx: &mut Context<Self>) {
        if !retired.is_empty() {
            cx.background_executor()
                .spawn(async move {
                    drop(retired);
                })
                .detach();
        }
    }

    fn remember_session_scroll(&mut self, cx: &App) {
        let Some(id) = self.workbench.active_session_id.clone() else {
            return;
        };
        if self.scroller_session.as_ref() != Some(&id)
            || self.workbench.active_state().is_none()
            || self.switching.is_some()
        {
            return;
        }
        self.session_scroll_anchors
            .retain(|(saved, _)| saved != &id);
        let scroller = self.scroller.read(cx);
        if !scroller.is_following_tail() {
            self.session_scroll_anchors
                .push((id, scroller.logical_scroll_top()));
            if self.session_scroll_anchors.len() > 128 {
                self.session_scroll_anchors.remove(0);
            }
        }
    }

    fn session_has_local_activity(&self, id: &SessionId, cx: &Context<Self>) -> bool {
        self.workbench.has_browser_work(id)
            || self.browser_input_drafts.keys().any(|(sid, _)| sid == id)
            || (self.workbench.active_session_id.as_ref() == Some(id)
                && !self.browser_input_reset
                && self.browser_address_input.read(cx).value().as_str()
                    != self.browser_address_baseline)
            || !self.workbench.draft_text_for(id).is_empty()
            || self
                .workbench
                .attached_files
                .get(id)
                .is_some_and(|paths| !paths.is_empty())
            || self
                .workbench
                .queued_prompts
                .get(id)
                .is_some_and(|queue| !queue.is_empty())
            || self
                .image_drafts
                .get(id)
                .is_some_and(|images| !images.is_empty())
            || (self.draft_owner.as_ref() == Some(id) && !self.pending_images.is_empty())
            || self.workbench.states.get(id).is_some_and(|state| {
                state.is_busy() || !state.items.is_empty() || state.pending_approval.is_some()
            })
    }

    fn finish_session_selection(&mut self, id: &SessionId, cx: &mut Context<Self>) {
        self.workbench.restore_session_drawer_tab(id);
        self.dispatch(
            BridgeCommand::WatchSession {
                session_id: Some(id.clone()),
            },
            cx,
        );
        self.sync_scroller(WorkbenchEffect::RESET, cx);
        if let Some((_, offset)) = self
            .session_scroll_anchors
            .iter()
            .find(|(saved, _)| saved == id)
        {
            let offset = *offset;
            self.scroller.update(cx, |scroller, cx| {
                scroller.scroll_to_offset(offset, cx);
            });
        }
        self.dispatch(
            BridgeCommand::LoadTurnSnapshots {
                session_id: id.clone(),
            },
            cx,
        );
        if self.workbench.drawer_open {
            match self.workbench.drawer_tab {
                WorkDrawerTab::Worktree => {
                    self.pending_worktree_msg_sync = true;
                    self.refresh_worktree_diff(cx);
                }
                WorkDrawerTab::Review => self.refresh_workspace_review(cx),
                WorkDrawerTab::Files => {
                    self.refresh_workspace_tree(cx);
                    if self.workbench.preview.is_none()
                        && let Some(path) = self.workbench.preview_path.clone()
                        && let Some(command) = self.workbench.select_preview_tab(&path)
                    {
                        self.dispatch(command, cx);
                    }
                }
                WorkDrawerTab::Compression => {
                    self.refresh_acp_status(cx);
                }
                WorkDrawerTab::Home
                | WorkDrawerTab::Terminal
                | WorkDrawerTab::Subagents
                | WorkDrawerTab::Browser => {}
            }
        }
    }

    fn select_session(&mut self, session_id: SessionId, cx: &mut Context<Self>) {
        if self.workbench.session_meta(&session_id).is_none() {
            return;
        }
        self.initial_sessions_loaded = true;
        self.workbench.scheduled_page_open = false;
        self.scheduled_create_open = false;
        if self.workbench.active_session_id.as_ref() == Some(&session_id)
            && self.scroller_session.as_ref() == Some(&session_id)
            && !self.failed_session_previews.contains(&session_id)
            && (self.workbench.active_state().is_some()
                || self.switching.as_ref() == Some(&session_id))
        {
            self.workbench.close_session_menu();
            cx.notify();
            return;
        }
        self.pending_hit = None;
        self.highlighted_block = None;
        self.remember_session_scroll(cx);
        self.cancel_session_preview();
        if self.failed_session_previews.remove(&session_id)
            && self.workbench.states.get(&session_id).is_some_and(|state| {
                !state.is_busy()
                    && state
                        .items
                        .iter()
                        .all(|item| matches!(item, crate::state::TimelineItem::SystemNotice { .. }))
            })
        {
            self.workbench.states.remove(&session_id);
        }
        let old_session_id = self.workbench.active_session_id.clone();
        let delete_empty_old = old_session_id.as_ref().and_then(|old_id| {
            if old_id == &session_id {
                return None;
            }
            let meta = self.workbench.session_meta(old_id)?;
            if meta.prompt_tokens > 0
                || meta.completion_tokens > 0
                || meta.pinned
                || meta.parent_session_id.is_some()
                || meta.worktree_path.is_some()
            {
                return None;
            }
            let has_state_and_empty = self.workbench.states.get(old_id).is_some_and(|s| {
                !s.is_busy() && s.items.is_empty() && s.pending_approval.is_none()
            });
            if !has_state_and_empty || self.session_has_local_activity(old_id, cx) {
                return None;
            }
            Some(old_id.clone())
        });
        let old_workspace = self.workbench.active_workspace_path();
        if self.workbench.active_session_id.as_ref() != Some(&session_id) {
            self.execute_plan_after_save = None;
        }
        let _ = self.workbench.select_session(&session_id);
        self.persist_completion_receipts(cx);
        self.sync_draft_owner(cx);
        if let Some(empty_id) = delete_empty_old {
            self.dispatch(
                BridgeCommand::WatchSession {
                    session_id: Some(session_id.clone()),
                },
                cx,
            );
            self.dispatch(
                BridgeCommand::DeleteSessionIfEmpty {
                    session_id: empty_id,
                },
                cx,
            );
        }
        let retired = self.workbench.prune_browsed_transcripts();
        self.release_transcripts(retired, cx);
        let workspace = self.workbench.active_workspace_path();
        if workspace != old_workspace {
            self.workbench.worktree_available = false;
        }
        self.workbench.file_link_menu = None;
        self.dispatch(BridgeCommand::ProbeWorkspaceGit { workspace }, cx);
        if self.workbench.workspace_tree_files.is_empty() {
            self.refresh_workspace_tree(cx);
        }
        if self.workbench.active_state().is_some() {
            self.finish_session_selection(&session_id, cx);
        } else if let Some(bridge) = self.bridge.as_ref() {
            self.session_preview_serial = self.session_preview_serial.wrapping_add(1);
            let request = self.session_preview_serial;
            self.switching = Some(session_id.clone());
            bridge.preview_session(Some((session_id.clone(), request)));
            self.sync_scroller(WorkbenchEffect::RESET, cx);
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::motion::SESSION_PREVIEW_INDICATOR_DELAY)
                    .await;
                let _ = this.update(cx, |app, cx| {
                    if app.session_preview_serial == request
                        && app.switching.as_ref() == Some(&session_id)
                    {
                        app.loading = true;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// Opens the inline title editor for `session_id` and focuses its input.
    fn start_rename(&mut self, session_id: SessionId, window: &mut Window, cx: &mut Context<Self>) {
        let title = self
            .workbench
            .session_meta(&session_id)
            .map(|meta| meta.title.clone())
            .unwrap_or_default();
        self.workbench.renaming_session = Some(session_id);
        self.rename_input.update(cx, |state, cx| {
            state.set_value(title, window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    /// Commits the inline title editor.
    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session_id) = self.workbench.renaming_session.clone() else {
            return;
        };
        let title = self.rename_input.read(cx).value().to_string();
        let title = title.trim().to_string();
        if title.is_empty() {
            self.cancel_rename(window, cx);
            return;
        }
        self.dispatch(BridgeCommand::RenameSession { session_id, title }, cx);
        self.workbench.renaming_session = None;
        self.rename_input.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        cx.notify();
    }

    /// Abandons the inline title editor.
    fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workbench.renaming_session = None;
        self.rename_input.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        cx.notify();
    }

    /// Asks the bridge to delete `session_id`; a dirty worktree answers with a force prompt.
    fn delete_session(&mut self, session_id: SessionId, cx: &mut Context<Self>) {
        self.dispatch(
            BridgeCommand::DeleteSession {
                session_id,
                force_worktree: false,
            },
            cx,
        );
        cx.notify();
    }

    /// Deletes a session and its dirty worktree after the user confirmed.
    fn force_delete_session(&mut self, session_id: SessionId, cx: &mut Context<Self>) {
        self.workbench.dirty_delete_prompt = None;
        self.dispatch(
            BridgeCommand::DeleteSession {
                session_id,
                force_worktree: true,
            },
            cx,
        );
        cx.notify();
    }

    /// Leaves the dirty worktree alone.
    fn cancel_delete(&mut self, cx: &mut Context<Self>) {
        self.workbench.dirty_delete_prompt = None;
        cx.notify();
    }

    /// Archives or unarchives a session without touching its transcript.
    fn set_session_archived(
        &mut self,
        session_id: SessionId,
        archived: bool,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(
            BridgeCommand::SetSessionArchived {
                session_id,
                archived,
            },
            cx,
        );
        cx.notify();
    }

    /// Pins or unpins a session in the sidebar.
    fn set_session_pinned(&mut self, session_id: SessionId, pinned: bool, cx: &mut Context<Self>) {
        self.dispatch(BridgeCommand::SetSessionPinned { session_id, pinned }, cx);
        cx.notify();
    }

    /// Opens a directory in the OS file manager on the background worker thread.
    fn open_folder_in_explorer(&mut self, workspace: PathBuf, cx: &mut Context<Self>) {
        self.dispatch(
            BridgeCommand::RevealInExplorer {
                workspace,
                rel_path: ".".to_string(),
            },
            cx,
        );
    }

    /// Opens Quench's built-in integrated Terminal tab rooted at `workspace` (or `rel_path`
    /// inside it), without popping out an external PowerShell window.
    fn open_in_terminal(
        &mut self,
        workspace: PathBuf,
        rel_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let was_open = self.workbench.drawer_open;
        self.workbench.open_drawer(WorkDrawerTab::Terminal);
        self.save_drawer_visibility_change(was_open, cx);
        let needs_new = self.workbench.terminal_sessions.is_empty()
            || rel_path.as_deref().is_some_and(|p| !p.trim().is_empty())
            || self
                .workbench
                .terminal_sessions
                .iter()
                .all(|s| s.workspace != workspace || !s.running);
        if needs_new {
            self.dispatch(
                BridgeCommand::OpenTerminal {
                    workspace,
                    rel_cwd: rel_path,
                    shell_id: self.workbench.selected_terminal_shell.clone(),
                },
                cx,
            );
        }
        cx.notify();
    }

    /// Explicitly opens an external OS terminal window when requested from the Terminal header.
    fn open_in_external_terminal(
        &mut self,
        workspace: PathBuf,
        rel_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(
            BridgeCommand::OpenInTerminal {
                workspace,
                rel_path,
            },
            cx,
        );
    }

    /// Runs the command currently typed in the built-in Terminal input bar.
    fn submit_terminal_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cmd = self
            .terminal_command_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if cmd.is_empty() {
            return;
        }
        self.terminal_command_input
            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.workbench.terminal_history.push(cmd.clone());
        self.workbench.terminal_history_cursor = None;
        self.run_in_builtin_terminal(cmd, cx);
    }

    /// Sends `cmd` to the active running built-in terminal tab, auto-opening one first if needed.
    fn run_in_builtin_terminal(&mut self, cmd: String, cx: &mut Context<Self>) {
        if let Some(active_id) = self.workbench.active_terminal_id.clone()
            && self
                .workbench
                .terminal_sessions
                .iter()
                .any(|s| s.id == active_id && s.running)
        {
            self.dispatch(
                BridgeCommand::SendTerminalInput {
                    id: active_id,
                    line: cmd,
                },
                cx,
            );
        } else {
            self.pending_terminal_command = Some(cmd);
            let workspace = self.workbench.active_workspace_path();
            self.dispatch(
                BridgeCommand::OpenTerminal {
                    workspace,
                    rel_cwd: None,
                    shell_id: self.workbench.selected_terminal_shell.clone(),
                },
                cx,
            );
        }
        cx.notify();
    }

    /// Launches the typed terminal command as a managed background process.
    fn start_terminal_background(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cmd = self
            .terminal_command_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if cmd.is_empty() {
            return;
        }
        self.terminal_command_input
            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        let workspace = self.workbench.active_workspace_path();
        self.workbench.terminal_sub_tab = crate::state::TerminalSubTab::Background;
        self.dispatch(
            BridgeCommand::StartBackgroundTask {
                workspace,
                command: cmd,
                shell_id: self.workbench.selected_terminal_shell.clone(),
            },
            cx,
        );
        cx.notify();
    }

    /// Callbacks wired into the built-in Terminal workspace tab.
    fn terminal_panel_actions(
        &self,
        weak: WeakEntity<Self>,
    ) -> std::rc::Rc<crate::views::terminal_panel::TerminalPanelActions> {
        std::rc::Rc::new(crate::views::terminal_panel::TerminalPanelActions {
            select_sub_tab: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |tab: crate::state::TerminalSubTab, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.terminal_sub_tab = tab;
                        app.workbench.terminal_shell_picker_open = false;
                        if tab == crate::state::TerminalSubTab::Background {
                            app.dispatch(BridgeCommand::ListBackgroundTasks, cx);
                        }
                        cx.notify();
                    });
                }
            })),
            toggle_shell_picker: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |_window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.terminal_shell_picker_open =
                            !app.workbench.terminal_shell_picker_open;
                        cx.notify();
                    });
                }
            })),
            select_shell: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |shell_id: String, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.selected_terminal_shell = Some(shell_id.clone());
                        app.workbench.terminal_shell_picker_open = false;
                        if app.workbench.terminal_sessions.is_empty() {
                            let workspace = app.workbench.active_workspace_path();
                            app.dispatch(
                                BridgeCommand::OpenTerminal {
                                    workspace,
                                    rel_cwd: None,
                                    shell_id: Some(shell_id),
                                },
                                cx,
                            );
                        }
                        cx.notify();
                    });
                }
            })),
            new_terminal: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |shell_id: Option<String>, window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.terminal_sub_tab = crate::state::TerminalSubTab::Console;
                        app.workbench.terminal_shell_picker_open = false;
                        let workspace = app.workbench.active_workspace_path();
                        let chosen =
                            shell_id.or_else(|| app.workbench.selected_terminal_shell.clone());
                        app.dispatch(
                            BridgeCommand::OpenTerminal {
                                workspace,
                                rel_cwd: None,
                                shell_id: chosen,
                            },
                            cx,
                        );
                        app.terminal_command_input
                            .update(cx, |input, cx| input.focus(window, cx));
                        cx.notify();
                    });
                }
            })),
            select_terminal: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: String, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.active_terminal_id = Some(id);
                        cx.notify();
                    });
                }
            })),
            close_terminal: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: String, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.dispatch(BridgeCommand::CloseTerminal { id }, cx);
                    });
                }
            })),
            restart_terminal: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: String, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.dispatch(BridgeCommand::RestartTerminal { id }, cx);
                    });
                }
            })),
            clear_terminal: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: String, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.dispatch(BridgeCommand::ClearTerminal { id }, cx);
                    });
                }
            })),
            copy_output: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |text: String, _window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    let _ = weak.update(cx, |app, cx| {
                        app.show_toast(t(app.workbench.locale, TextKey::Copied), cx);
                    });
                }
            })),
            run_command: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |window, cx| {
                    let _ = weak.update(cx, |app, cx| app.submit_terminal_command(window, cx));
                }
            })),
            run_in_background: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |window, cx| {
                    let _ = weak.update(cx, |app, cx| app.start_terminal_background(window, cx));
                }
            })),
            replay_command: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |cmd: String, _window, cx| {
                    let _ = weak.update(cx, |app, cx| app.run_in_builtin_terminal(cmd, cx));
                }
            })),
            toggle_bg_task: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: String, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.workbench.expanded_bg_task.as_deref() == Some(id.as_str()) {
                            app.workbench.expanded_bg_task = None;
                        } else {
                            app.workbench.expanded_bg_task = Some(id);
                            app.dispatch(BridgeCommand::ListBackgroundTasks, cx);
                        }
                        cx.notify();
                    });
                }
            })),
            stop_bg_task: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: String, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.dispatch(BridgeCommand::StopBackgroundTask { id }, cx);
                    });
                }
            })),
            remove_bg_task: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: String, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.dispatch(BridgeCommand::RemoveBackgroundTask { id }, cx);
                    });
                }
            })),
            open_external_terminal: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |_window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        let ws = app.workbench.active_workspace_path();
                        app.open_in_external_terminal(ws, None, cx);
                    });
                }
            })),
        })
    }

    /// Opens a workspace directory or file in the configured external editor.
    fn open_path_in_editor(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.dispatch(BridgeCommand::OpenInEditor { path, line: None }, cx);
    }

    /// Exports one session's transcript as Markdown to its workspace directory.
    fn export_session_markdown(&mut self, session_id: SessionId, cx: &mut Context<Self>) {
        let base_dir = self
            .workbench
            .session_meta(&session_id)
            .map(|meta| {
                meta.worktree_path
                    .clone()
                    .unwrap_or_else(|| meta.workspace.clone())
            })
            .unwrap_or_else(|| self.workbench.active_workspace_path());
        let dest_path = base_dir.join(format!("quench-session-{}.md", session_id.as_str()));
        self.dispatch(
            BridgeCommand::ExportSessionMarkdown {
                session_id,
                dest_path,
            },
            cx,
        );
    }

    /// Copies the session's transcript into a new session and opens the copy.
    fn fork_session(&mut self, session_id: SessionId, cx: &mut Context<Self>) {
        self.dispatch(
            BridgeCommand::ForkSession {
                session_id,
                title: None,
            },
            cx,
        );
        cx.notify();
    }

    /// Asks the bridge to open a file in the configured editor.
    fn open_in_editor(&mut self, raw_path: &str, line: Option<u32>, cx: &mut Context<Self>) {
        let path = self.workbench.resolve_editor_path(raw_path);
        self.dispatch(BridgeCommand::OpenInEditor { path, line }, cx);
    }

    /// Loads one workspace file into the read-only drawer preview.
    fn open_preview(&mut self, path: &str, cx: &mut Context<Self>) {
        let was_open = self.workbench.drawer_open;
        if let Some(command) = self.workbench.open_preview(path.to_string()) {
            self.remember_browser();
            self.save_drawer_visibility_change(was_open, cx);
            self.dispatch(command, cx);
        }
        cx.notify();
    }

    /// Opens a workspace file in the right-side `Files` drawer preview tab.
    fn open_file_in_right_files_tab(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        self.workbench.open_drawer(WorkDrawerTab::Files);
        self.workbench
            .record_active_session_drawer_layout(self.layout.width);
        self.persist_layout(cx);
        if self.workbench.workspace_tree_files.is_empty() {
            self.refresh_workspace_tree(cx);
        }
        self.open_preview(rel_path, cx);
    }

    /// Previews a workspace HTML/SVG artifact inside the right-side embedded browser.
    fn preview_file_in_right_browser(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let workspace = self.workbench.active_workspace_path();
        self.dispatch(
            BridgeCommand::PreviewWorkspaceFileInBrowser {
                owner: self.workbench.active_session_id.clone(),
                workspace,
                rel_path: rel_path.to_string(),
            },
            cx,
        );
        cx.notify();
    }

    /// Left-click target for workspace artifact links in chat messages:
    /// opens `.html`/`.htm`/`.svg` directly in the right embedded browser on Windows
    /// (falling back to the right Files preview elsewhere), and opens all other files
    /// directly in the right Files preview drawer.
    fn open_artifact_in_right_drawer(
        &mut self,
        rel_path: &str,
        line: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        self.workbench.file_link_menu = None;
        if cfg!(windows)
            && line.is_none()
            && crate::views::timeline::is_browser_previewable_artifact(rel_path)
        {
            self.preview_file_in_right_browser(rel_path, cx);
            return;
        }
        if line.is_none() && crate::views::timeline::is_reveal_only_artifact(rel_path) {
            self.reveal_file_in_explorer(rel_path, cx);
            return;
        }
        self.workbench.preview_highlight_line = line.map(|l| l as usize);
        self.open_file_in_right_files_tab(rel_path, cx);
    }

    fn open_file_with_default_app(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let workspace = self.workbench.active_workspace_path();
        self.dispatch(
            BridgeCommand::OpenWithDefaultApp {
                workspace,
                rel_path: rel_path.to_string(),
            },
            cx,
        );
    }

    fn open_file_with_app_picker(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let workspace = self.workbench.active_workspace_path();
        self.dispatch(
            BridgeCommand::OpenWithAppPicker {
                workspace,
                rel_path: rel_path.to_string(),
            },
            cx,
        );
    }

    fn reveal_file_in_explorer(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let workspace = self.workbench.active_workspace_path();
        self.dispatch(
            BridgeCommand::RevealInExplorer {
                workspace,
                rel_path: rel_path.to_string(),
            },
            cx,
        );
    }

    /// Drops the drawer preview and returns to the touched-file list.
    fn close_preview(&mut self, cx: &mut Context<Self>) {
        self.workbench.close_preview();
        cx.notify();
    }
    /// Synchronizes the omnibox text to match the currently active browser tab.
    fn sync_browser_address_for_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self
            .workbench
            .active_session_id
            .clone()
            .map(|sid| (sid, self.workbench.active_browser_tab_id));
        let display = self
            .workbench
            .browser_current
            .as_deref()
            .map(quench_core::browser::format_browser_address_for_display)
            .unwrap_or_default();
        let next = crate::browser_workspace::switch_address_draft(
            &mut self.browser_input_drafts,
            self.browser_input_tab
                .take()
                .filter(|(owner, id)| self.workbench.owns_browser_tab(owner, *id)),
            key.as_ref(),
            self.browser_address_input.read(cx).value().as_str(),
            &self.browser_address_baseline,
            &display,
        );
        self.browser_input_tab = key;
        self.browser_address_baseline = display;
        self.browser_synced_url = self.workbench.browser_current.clone();
        self.browser_address_input
            .update(cx, |input, cx| input.set_value(next, window, cx));
    }

    /// Loads an address in the active embedded browser tab, opening the drawer on its tab.
    fn navigate_browser(&mut self, address: &str, parent: Option<isize>, cx: &mut Context<Self>) {
        let first_page = !self.has_open_dock_page();
        self.workbench.open_drawer(WorkDrawerTab::Browser);
        self.workbench
            .record_active_session_drawer_layout(self.layout.width);
        self.persist_layout(cx);
        let tab_id = self.workbench.active_browser_tab_id;
        if let Some(url) = self.workbench.submit_browser_address(address) {
            self.browser_address_baseline = address.to_owned();
            let command = if first_page {
                BridgeCommand::BrowserOpenTab {
                    tab_id,
                    address: Some(url),
                    activate: true,
                    parent,
                }
            } else {
                BridgeCommand::BrowserNavigate {
                    tab_id: Some(tab_id),
                    address: url,
                    parent,
                }
            };
            self.dispatch(command, cx);
        }
        cx.notify();
    }

    /// Opens a fresh blank browser tab, switches to it, and focuses the address bar.
    fn open_new_browser_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_open = self.workbench.drawer_open;
        let page = self.workbench.launch_new_dock_page();
        self.save_drawer_visibility_change(was_open, cx);
        if let Some(tab_id) = page {
            let parent = window_parent_hwnd(window);
            self.sync_browser_address_for_active_tab(window, cx);
            self.browser_address_input
                .update(cx, |input, cx| input.focus(window, cx));
            {
                self.dispatch(
                    BridgeCommand::BrowserOpenTab {
                        tab_id,
                        address: None,
                        activate: true,
                        parent,
                    },
                    cx,
                );
            }
            self.remember_browser();
            cx.notify();
        }
    }

    /// Opens `url` in a new browser tab (or reuses an existing matching/blank tab when `reuse_existing`).
    fn open_url_in_browser_tab(
        &mut self,
        url: &str,
        reuse_existing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first_page = !self.has_open_dock_page();
        self.workbench.open_drawer(WorkDrawerTab::Browser);
        self.workbench
            .record_active_session_drawer_layout(self.layout.width);
        self.persist_layout(cx);
        let Some(normalized) = self.workbench.submit_browser_address(url) else {
            self.remember_browser();
            cx.notify();
            return;
        };
        let parent = window_parent_hwnd(window);
        let (tab_id, created_new) = if first_page {
            (self.workbench.active_browser_tab_id, true)
        } else if reuse_existing {
            self.workbench.resolve_tab_for_url(&normalized)
        } else if let Some(new_id) = self.workbench.open_browser_tab(true) {
            (new_id, true)
        } else {
            (self.workbench.active_browser_tab_id, false)
        };
        let display = quench_core::browser::format_browser_address_for_display(&normalized);
        self.browser_address_baseline.clone_from(&display);
        self.browser_synced_url = Some(normalized.clone());
        self.browser_address_input
            .update(cx, |input, cx| input.set_value(display, window, cx));
        if created_new {
            self.dispatch(
                BridgeCommand::BrowserOpenTab {
                    tab_id,
                    address: Some(normalized),
                    activate: true,
                    parent,
                },
                cx,
            );
        } else {
            {
                self.dispatch(BridgeCommand::BrowserSelectTab { tab_id, parent }, cx);
            }
            self.dispatch(
                BridgeCommand::BrowserNavigate {
                    tab_id: Some(tab_id),
                    address: normalized,
                    parent,
                },
                cx,
            );
        }
        self.remember_browser();
        cx.notify();
    }

    /// Switches to an existing browser tab and updates the omnibox.
    fn select_browser_tab(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if !self.workbench.select_browser_tab(tab_id) {
            return;
        }
        let was_open = self.workbench.drawer_open;
        self.workbench.open_drawer(WorkDrawerTab::Browser);
        self.save_drawer_visibility_change(was_open, cx);
        self.sync_browser_address_for_active_tab(window, cx);
        if self
            .workbench
            .active_browser_tab()
            .is_some_and(|p| p.is_blank())
        {
            self.browser_address_input
                .update(cx, |input, cx| input.focus(window, cx));
        }
        let parent = window_parent_hwnd(window);
        self.dispatch(BridgeCommand::BrowserSelectTab { tab_id, parent }, cx);
        self.remember_browser();
        cx.notify();
    }

    /// Close the native page, then reveal its mixed-strip neighbor, not a phantom blank tab.
    fn close_browser_tab(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let was_open = self.workbench.drawer_open;
        let was_foreground = self.workbench.active_dock_tab() == Some(DockTab::Page(tab_id));
        let Some(outcome) = self.workbench.close_browser_tab(tab_id) else {
            return;
        };
        self.save_drawer_visibility_change(was_open, cx);
        if let Some(sid) = self.workbench.active_session_id.as_ref() {
            self.browser_input_drafts.remove(&(sid.clone(), tab_id));
        }
        let fallback = match outcome {
            // The replacement ID is the same session's hidden blank backing
            // tab. Closing the last visible page must not leave the bridge on
            // its destroyed native tab, even when another dock tool is shown.
            crate::state::BrowserTabCloseOutcome::ReplacedWithBlank { new_tab_id, .. } => {
                Some(new_tab_id)
            }
            crate::state::BrowserTabCloseOutcome::Closed { switched: true, .. } => {
                Some(self.workbench.active_browser_tab_id)
            }
            _ => None,
        };
        self.dispatch(
            BridgeCommand::BrowserCloseTab {
                tab_id,
                fallback_active: fallback,
            },
            cx,
        );
        if was_foreground {
            if self
                .workbench
                .active_dock_tab()
                .is_some_and(|entry| matches!(entry, DockTab::Page(_)))
            {
                // The fallback can be an archived tab with no native document yet.
                self.dispatch(
                    BridgeCommand::BrowserSelectTab {
                        tab_id: self.workbench.active_browser_tab_id,
                        parent: window_parent_hwnd(window),
                    },
                    cx,
                );
                self.sync_browser_address_for_active_tab(window, cx);
                self.focus_drawer_content(WorkDrawerTab::Browser, window, cx);
            } else {
                self.dispatch(BridgeCommand::BrowserSetVisible { visible: false }, cx);
                self.show_neighbor_after_close(window, cx);
            }
        }
        self.remember_browser();
        cx.notify();
    }

    /// Moves the embedded browser back (`-1`), forward (`1`) or reloads it (`0`).
    fn browser_step(&mut self, delta: i32, _window: &mut Window, cx: &mut Context<Self>) {
        match delta {
            -1 if self.workbench.browser_can_go_back => {
                self.dispatch(BridgeCommand::BrowserGo { delta }, cx);
            }
            1 if self.workbench.browser_can_go_forward => {
                self.dispatch(BridgeCommand::BrowserGo { delta }, cx);
            }
            0 if !self.workbench.browser_retry_blocked()
                && (self.workbench.browser_host_hwnd != 0
                    || self
                        .workbench
                        .active_browser_tab()
                        .is_some_and(|tab| tab.url.is_some())) =>
            {
                self.dispatch(BridgeCommand::BrowserReload, cx);
            }
            _ => {}
        }
    }

    /// Toggles Win32 mouse passthrough on the WRY child window so pane resize drags never stall.
    fn set_browser_mouse_passthrough(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let hwnd = self.workbench.browser_host_hwnd;
        if hwnd == 0 {
            self.browser_host_passthrough = None;
            return;
        }
        if self.browser_host_passthrough != Some((hwnd, enabled)) {
            self.browser_host_passthrough = Some((hwnd, enabled));
            self.dispatch(BridgeCommand::BrowserSetMousePassthrough { enabled }, cx);
        }
    }

    /// Opens WebView2 DevTools for the embedded browser.
    fn browser_open_devtools(&mut self, cx: &mut Context<Self>) {
        if self.workbench.browser_host_hwnd != 0 {
            self.dispatch(BridgeCommand::BrowserOpenDevTools, cx);
        }
    }

    /// Adjusts (`Some(delta)`) or resets (`None` -> 100%) embedded browser zoom.
    fn browser_adjust_zoom(&mut self, delta: Option<f64>, cx: &mut Context<Self>) {
        if self.workbench.browser_host_hwnd == 0 {
            return;
        }
        let next = match delta {
            Some(d) => ((self.workbench.browser_zoom + d) * 20.0).round() / 20.0,
            None => 1.0,
        }
        .clamp(0.5, 2.0);
        self.workbench.set_active_browser_zoom(next);
        self.remember_browser();
        self.dispatch(BridgeCommand::BrowserSetZoom { factor: next }, cx);
        cx.notify();
    }

    /// Opens the embedded browser's current URL in the OS default browser.
    fn browser_open_external(&mut self, cx: &mut Context<Self>) {
        let candidate = self
            .workbench
            .browser_current
            .clone()
            .filter(|url| !url.trim().is_empty() && url != "about:blank")
            .unwrap_or_else(|| {
                self.browser_address_input
                    .read(cx)
                    .value()
                    .trim()
                    .to_owned()
            });
        if let Ok(url) = quench_core::browser::normalize_browser_address(&candidate) {
            cx.open_url(&url);
        }
    }

    fn resize_pane_at(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_pane_drag(cx);
            return;
        }
        let Some(pane) = self.dragging_pane else {
            return;
        };
        let x = f32::from(event.position.x) - self.rail_width;
        match pane {
            ResizePane::Reading => {
                let desired = ((x - self.layout.center()).abs() * 2. - 12.
                    + 2. * crate::theme::conversation_content_gutter(self.layout.column()))
                .clamp(480., self.layout.column().clamp(480., 1400.));
                self.workbench.settings.reading_width = Some(desired.round() as u16);
            }
            ResizePane::Sidebar => self.workbench.set_sidebar_width(x),
            ResizePane::Drawer => {
                let win_w = f32::from(window.viewport_size().width) - self.rail_width;
                self.workbench
                    .set_drawer_width_for_viewport(win_w - x + self.drawer_grab_inset, win_w);
            }
        }
        cx.notify();
    }

    fn finish_pane_drag(&mut self, cx: &mut Context<Self>) {
        let Some(pane) = self.dragging_pane.take() else {
            return;
        };
        self.set_browser_mouse_passthrough(false, cx);
        if pane == ResizePane::Drawer {
            self.scroller.read(cx).end_divider_drag();
        } else if pane == ResizePane::Reading {
            // The list's outer width didn't change; the reading-column width did.
            self.scroller
                .update(cx, |scroller, cx| scroller.remeasure(cx));
        }
        if matches!(pane, ResizePane::Reading | ResizePane::Drawer) {
            self.persist_layout(cx);
        }
        cx.notify();
    }

    /// Starts a background check when the index changed or the last answer is stale.
    /// Only an already scheduled frame can trigger it, so an idle window stays idle.
    fn refresh_workspace_presence(&mut self, cx: &mut Context<Self>) {
        const STALE: Duration = Duration::from_secs(10);
        let stamp = self.workbench.index_stamp();
        let changed = self.workspace_presence.stamp != Some(stamp);
        let stale = self
            .workspace_presence
            .checked
            .is_none_or(|at| at.elapsed() >= STALE);
        if self.workspace_presence.in_flight || !(changed || stale) {
            return;
        }
        if changed {
            let paths: std::collections::BTreeSet<&std::path::Path> = self
                .workbench
                .projects
                .iter()
                .map(|project| project.path.as_path())
                .chain(
                    self.workbench
                        .sessions
                        .iter()
                        .map(|meta| meta.primary_workspace.as_path()),
                )
                .collect();
            self.workspace_presence.paths =
                std::sync::Arc::new(paths.into_iter().map(PathBuf::from).collect());
            self.workspace_presence.stamp = Some(stamp);
        }
        self.workspace_presence.in_flight = true;
        let paths = self.workspace_presence.paths.clone();
        cx.spawn(async move |this, cx| {
            let missing = cx
                .background_executor()
                .spawn(async move {
                    paths
                        .iter()
                        .filter(|path| !path.is_dir())
                        .cloned()
                        .collect::<std::collections::HashSet<PathBuf>>()
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.workspace_presence.in_flight = false;
                app.workspace_presence.checked = Some(std::time::Instant::now());
                if app.workbench.missing_workspaces != missing {
                    app.workbench.missing_workspaces = missing;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn drawer_grip_width(&self) -> f32 {
        if self.layout.overlay || self.layout.drawer_maximized {
            0.
        } else {
            self.layout.right.clamp(0., 8.)
        }
    }

    /// Keeps the native WRY child window aligned with the right browser viewport frame.
    ///
    /// During splitter drags the WebView stays **visible and live-resizing** while Win32 mouse
    /// passthrough (`EnableWindow(hwnd, FALSE)`) routes pointer events cleanly to GPUI so there
    /// is never a black screen or stalled drag.
    fn sync_browser_panel(
        &mut self,
        tab_in_titlebar: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hwnd = self.workbench.browser_host_hwnd;
        if !self.workbench.browser_panel_visible() {
            self.browser_restore_requested = false;
        }
        if hwnd == 0 {
            if self.workbench.browser_panel_visible()
                && !self.workbench.settings_open
                && !self.workbench.search_open
                && !self.workbench.shortcuts_open
                && self.layout.right >= 120.
                && !self.browser_restore_requested
                && self
                    .workbench
                    .active_browser_tab()
                    .is_some_and(|t| !t.is_blank())
            {
                self.browser_restore_requested = true;
                if let Some(parent) = window_parent_hwnd(window) {
                    self.dispatch(BridgeCommand::BrowserReparent { parent }, cx);
                }
                self.dispatch(BridgeCommand::BrowserSetVisible { visible: true }, cx);
            }
            self.browser_host_visible = None;
            self.browser_host_bounds = None;
            self.browser_host_passthrough = None;
            self.browser_host_theme = None;
            return;
        }
        let palette = ThemeTokens::for_style(self.workbench.ui_style, self.workbench.theme_mode);
        let dark = palette.canvas.l < 0.5;
        let bg_hex = palette.hex.canvas;
        if self.browser_host_theme != Some((hwnd, dark, bg_hex)) {
            self.browser_host_theme = Some((hwnd, dark, bg_hex));
            let bg = (
                ((bg_hex >> 16) & 0xFF) as u8,
                ((bg_hex >> 8) & 0xFF) as u8,
                (bg_hex & 0xFF) as u8,
                255,
            );
            self.dispatch(BridgeCommand::BrowserSetTheme { dark, bg }, cx);
        }
        // An already visible child can follow the closing clip to zero instead of
        // exposing an empty native slot on the very first closing frame. Never bring
        // a hidden page back for an exit, and don't let the exiting HWND take input.
        let retiring = !self.workbench.drawer_open
            && self.workbench.drawer_tab == WorkDrawerTab::Browser
            && self.right_dock.moving()
            && self.browser_host_visible == Some((hwnd, true));
        self.set_browser_mouse_passthrough(self.dragging_pane.is_some() || retiring, cx);

        // A failed native document is not verified content. Hide only its
        // active WebView so the dock can show a real error and explicit retry.
        // A reused native browser HWND can display about:blank over GPUI's
        // empty page. Keep it hidden until the selected tab starts navigation.
        // This does not gate BrowserNavigate or materialize a new host, and
        // hiding never suspends native navigation or its completion receipts.
        let blank_placeholder = crate::views::worktree_drawer::show_blank_browser_placeholder(
            self.workbench.active_dock_tab(),
            &self.workbench.browser_tabs,
            self.workbench.browser_loading,
            self.workbench.browser_error.as_deref(),
        );
        let viewport = window.viewport_size();
        // Mist insets the panel from the window's right and bottom edges and starts it lower.
        let (inset, lower) = if self.workbench.ui_style.is_mist() {
            (
                crate::theme::MIST_PANE_GAP,
                crate::theme::MIST_PANE_GAP + crate::views::mist::CAPTION_HEIGHT
                    - crate::theme::TOP_BAR_HEIGHT,
            )
        } else {
            (0., 0.)
        };
        let vp_w = f32::from(viewport.width);
        let browser_left = vp_w - self.layout.right - inset;
        let composer_popover_open = self.workbench.permission_menu_open
            || self.workbench.model_menu_open
            || self.workbench.mode_menu_open;
        let popover_overlaps_browser =
            self.layout.overlay && (composer_popover_open || self.workbench.context_inspector_open);
        let file_menu_overlaps = self.workbench.file_link_menu.as_ref().is_some_and(|menu| {
            self.layout.overlay
                || floating_menu_overlaps_browser(menu.position.0, 228.0, vp_w, browser_left)
        });
        let web_menu_overlaps = self.workbench.web_link_menu.as_ref().is_some_and(|menu| {
            self.layout.overlay
                || floating_menu_overlaps_browser(menu.position.0, 248.0, vp_w, browser_left)
        });
        let showing = (self.workbench.browser_panel_visible() || retiring)
            && !blank_placeholder
            && self.workbench.browser_error.is_none()
            && self.layout.right > 2. * crate::views::worktree_drawer::BROWSER_PANEL_SIDE
            && !popover_overlaps_browser
            && !file_menu_overlaps
            && !web_menu_overlaps
            && !self.workbench.settings_open
            && !self.workbench.search_open
            && !self.workbench.shortcuts_open
            && self.workbench.pending_rewind.is_none()
            && self.workbench.lightbox_image.is_none()
            && !self.exit_confirmation.pending;
        let rect = showing
            .then(|| {
                crate::motion::browser_host_rect(
                    f32::from(viewport.width) - inset,
                    f32::from(viewport.height),
                    self.layout.right - self.drawer_grip_width() - inset,
                    [
                        crate::views::worktree_drawer::browser_panel_top(tab_in_titlebar) + lower,
                        crate::views::worktree_drawer::BROWSER_PANEL_SIDE,
                        crate::views::worktree_drawer::BROWSER_PANEL_BOTTOM + inset,
                    ],
                    window.scale_factor(),
                )
            })
            .flatten();
        if let Some([x, y, width, height]) = rect {
            let bounds = (hwnd, [x, y, width, height]);
            if self.browser_host_bounds != Some(bounds) {
                self.browser_host_bounds = Some(bounds);
                self.dispatch(
                    BridgeCommand::BrowserSetBounds {
                        x,
                        y,
                        width,
                        height,
                    },
                    cx,
                );
            }
        }
        let visible = rect.is_some();
        if self.browser_host_visible != Some((hwnd, visible)) {
            self.browser_host_visible = Some((hwnd, visible));
            self.dispatch(BridgeCommand::BrowserSetVisible { visible }, cx);
        }
    }
    fn toggle_timeline_item(
        &mut self,
        index: usize,
        key: TimelineToggleKey,
        cx: &mut Context<Self>,
    ) {
        let follow_live = self.workbench.settings.dialogue_display.follow_live_items;
        let Some(state) = self.workbench.active_state_mut() else {
            return;
        };
        if let Some(block) = state.items.blocks().iter().position(|block| match block {
            crate::state::TimelineBlock::Single(row) => *row == index,
            crate::state::TimelineBlock::AssistantTurn { indices, .. } => indices.contains(&index),
        }) {
            self.scroller
                .update(cx, |s, cx| s.remeasure_anchored_range(block..block + 1, cx));
        }
        match key {
            TimelineToggleKey::Tool(call_id) => {
                if state.toggle_tool_at(index, &call_id) {
                    cx.notify();
                }
            }
            TimelineToggleKey::Reasoning(id) => {
                if state.toggle_reasoning_with_follow_live(id, follow_live) {
                    cx.notify();
                }
            }
            TimelineToggleKey::Compacted(id) => {
                state.toggle_compacted_card(id);
                cx.notify();
            }
        }
    }

    /// Opens the native directory picker; on success a session starts in the chosen workspace.
    fn switch_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(SharedString::from(i18n::t(
                self.workbench.locale,
                TextKey::ChooseWorkspaceTitle,
            ))),
        });

        cx.spawn_in(window, async move |this, cx| {
            let picked = match receiver.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Ok(None)) => None,
                Ok(Err(error)) => {
                    tracing::warn!(%error, "directory picker failed");
                    None
                }
                Err(error) => {
                    tracing::warn!(%error, "directory picker was dropped");
                    None
                }
            };
            if let Some(path) = picked {
                let _ = this.update_in(cx, |app, _window, cx| {
                    app.on_workspace_picked(path, cx);
                });
            }
        })
        .detach();
    }

    /// Opens the native file picker and imports the chosen transcript as a new session.
    ///
    /// The file is read off the main thread; a failed read or an unparseable transcript
    /// surfaces as a localised notice instead of an empty session.
    fn import_transcript(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(i18n::t(
                self.workbench.locale,
                TextKey::ImportTranscriptTitle,
            ))),
        });

        cx.spawn_in(window, async move |this, cx| {
            let picked = match receiver.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Ok(None)) => None,
                Ok(Err(error)) => {
                    tracing::warn!(%error, "transcript picker failed");
                    None
                }
                Err(error) => {
                    tracing::warn!(%error, "transcript picker was dropped");
                    None
                }
            };
            let Some(path) = picked else {
                return;
            };
            let read = tokio::task::spawn_blocking(move || std::fs::read_to_string(&path)).await;
            let read = match read {
                Ok(inner) => inner,
                Err(error) => Err(std::io::Error::other(error.to_string())),
            };
            let _ = this.update_in(cx, |app, _window, cx| {
                let locale = app.workbench.locale;
                match read {
                    Ok(text) if !text.trim().is_empty() => {
                        app.dispatch(
                            BridgeCommand::ImportTranscript {
                                transcript: text,
                                workspace: None,
                            },
                            cx,
                        );
                    }
                    Ok(_) => {
                        if let Some(state) = app.workbench.active_state_mut() {
                            state.push_notice(
                                NoticeLevel::Warning,
                                i18n::t(locale, TextKey::ImportTranscriptEmpty),
                            );
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error, "reading the transcript failed");
                        if let Some(state) = app.workbench.active_state_mut() {
                            state.push_notice(
                                NoticeLevel::Error,
                                i18n::t(locale, TextKey::ImportTranscriptFailed),
                            );
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Starts a session in the picked workspace and probes its git state.
    fn on_workspace_picked(&mut self, workspace: PathBuf, cx: &mut Context<Self>) {
        self.workbench.primary_workspace = workspace.clone();
        self.workbench.worktree_available = false;
        self.dispatch(
            BridgeCommand::ProbeWorkspaceGit {
                workspace: workspace.clone(),
            },
            cx,
        );
        self.create_session(workspace, false, cx);
    }

    /// Read-only access to the workbench view model.
    pub fn workbench(&self) -> &WorkbenchState {
        &self.workbench
    }

    // ----------------------------------------------------------------- provider settings

    /// Opens the settings overlay if it is currently closed, keeping it open if already visible.
    fn ensure_settings_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.workbench.settings_open {
            self.settings_error = None;
            self.workbench.toggle_settings();
            self.load_settings_fields(window, cx);
        }
        cx.notify();
    }

    /// Opens the settings studio directly on `tab` (or switches to `tab` if already open).
    fn open_settings_at(&mut self, tab: SettingsTab, window: &mut Window, cx: &mut Context<Self>) {
        self.set_settings_tab(tab, cx);
        if !self.workbench.settings_open {
            self.toggle_settings(window, cx);
        } else {
            cx.notify();
        }
    }

    /// Flips the settings overlay, reloading the fields whenever it opens.
    fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workbench.settings_open {
            self.dismiss_settings(window, cx);
            return;
        }
        self.workbench.close_search();
        self.workbench.close_shortcuts();
        self.workbench.lightbox_image = None;
        let _ = self.workbench.close_rewind_prompt();
        if self.workbench.renaming_session.is_some() {
            self.cancel_rename(window, cx);
        }
        self.workbench.close_transient_overlays();
        self.settings_focus = Default::default();
        self.settings_error = None;
        self.workbench.toggle_settings();
        self.load_settings_fields(window, cx);
        if self.uses_inline_provider_recovery()
            && self.workbench.settings_tab == SettingsTab::Providers
        {
            self.settings_inputs
                .name
                .update(cx, |input, cx| input.focus(window, cx));
            self.schedule_provider_auto_fetch(0, cx);
        } else {
            self.settings_inputs
                .settings_search
                .update(cx, |input, cx| input.focus(window, cx));
        }
        self.dispatch(BridgeCommand::LoadProjects, cx);
        cx.notify();
    }

    /// Every return path clears the settings-only search and restores keyboard focus.
    fn dismiss_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.catalog_editor == Some(SettingsTab::Mcp) {
            self.dismiss_mcp_editor(window, cx);
            return;
        }
        if self.workbench.settings_tab == SettingsTab::Providers
            && self.workbench.provider_editor_open
            && !self.uses_inline_provider_recovery()
        {
            self.cancel_provider_editor(window, cx);
            return;
        }
        self.settings_inputs.dismiss_project_actions(cx);
        self.settings_inputs.dismiss_appearance_picker(cx);
        if self.catalog_editor == Some(SettingsTab::Providers) {
            self.catalog_editor = None;
        }
        self.clear_provider_setup_draft();
        self.workbench.provider_editor_open = false;
        self.workbench.settings_open = false;
        self.expanded_project_card = None;
        self.workbench.set_settings_search(String::new());
        self.settings_focus = Default::default();
        self.settings_error = None;
        self.settings_inputs
            .settings_search
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.textarea
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn clear_provider_setup_draft(&mut self) {
        self.settings_inputs.provider_kind_draft = None;
        self.settings_inputs.provider_preset_draft = None;
        self.settings_inputs.provider_model_draft.clear();
        self.settings_inputs.provider_catalog_base.clear();
        self.settings_inputs.provider_initial_models.clear();
        self.settings_inputs
            .provider_touched_thinking_defaults
            .clear();
        self.settings_inputs.provider_model_fields.clear();
        self.settings_inputs.provider_model_overrides.clear();
        self.settings_inputs.provider_expanded_model = None;
        self.clear_provider_discovery();
        self.settings_inputs.provider_enrolled_metadata.clear();
        self.settings_inputs.provider_model_filter.clear();
        self.settings_inputs
            .provider_configured_scroll
            .set_offset(Default::default());
        self.settings_inputs.provider_default_picker_open = false;
        self.settings_inputs.provider_connection_open = false;
        self.settings_inputs.provider_manual_entry_open = false;
        self.settings_inputs.provider_editor_default_model.clear();
        if self.workbench.settings_onboarding || self.provider_setup_test.is_some() {
            self.workbench.connection_test = crate::state::ConnectionTestState::Idle;
        }
        self.provider_setup_test = None;
    }

    fn uses_inline_provider_recovery(&self) -> bool {
        self.workbench.settings_onboarding && !self.workbench.settings.profiles.is_empty()
    }

    /// Copies the profile under edit into the panel's input entities.
    fn load_settings_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_provider_setup_draft();
        let profile = self.stored_profile().unwrap_or_else(|| ProviderProfile {
            id: "default".to_string(),
            name: String::new(),
            kind: quench_core::ProviderKind::OpenAi,
            api_base: String::new(),
            model: String::new(),
            api_key: String::new(),
            available_models: Vec::new(),
        });
        self.workbench.editing_profile_id = Some(profile.id.clone());
        self.seed_provider_model_draft(&profile, window, cx);
        self.settings_inputs.provider_initial_models = self
            .settings_inputs
            .provider_model_draft
            .iter()
            .cloned()
            .collect();
        self.settings_inputs.load(
            &profile,
            self.workbench.settings.editor_command.as_deref(),
            window,
            cx,
        );
        self.settings_inputs.provider_enrolled_metadata = self
            .workbench
            .settings
            .provider_model_metadata
            .get(&profile.id)
            .cloned()
            .unwrap_or_default();
        self.settings_inputs.provider_model_overrides = self
            .workbench
            .settings
            .provider_model_overrides
            .get(&profile.id)
            .cloned()
            .unwrap_or_default();
        self.settings_inputs
            .load_mcp_servers(&self.workbench.settings, window, cx);
        self.settings_inputs
            .global_instructions
            .update(cx, |s, cx| {
                s.set_value(
                    self.workbench.settings.global_instructions.clone(),
                    window,
                    cx,
                );
            });
        self.settings_inputs.proxy_url.update(cx, |s, cx| {
            s.set_value(self.workbench.settings.proxy.url.clone(), window, cx);
        });
        self.settings_inputs.proxy_no_proxy.update(cx, |s, cx| {
            s.set_value(self.workbench.settings.proxy.no_proxy.clone(), window, cx);
        });
        self.settings_inputs.project_memory.update(cx, |s, cx| {
            s.set_value(self.workbench.project_memory_loaded.clone(), window, cx);
        });
        self.settings_inputs.webui_port.update(cx, |s, cx| {
            s.set_value(
                self.workbench
                    .settings
                    .webui_port
                    .unwrap_or(17890)
                    .to_string(),
                window,
                cx,
            );
        });
        self.settings_inputs
            .load_studio(&self.workbench.settings, window, cx);
        cx.notify();
    }

    fn seed_provider_model_draft(
        &mut self,
        profile: &ProviderProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_inputs
            .provider_catalog_base
            .clone_from(&profile.api_base);
        self.settings_inputs
            .provider_editor_default_model
            .clone_from(&profile.model);
        self.settings_inputs
            .provider_model_draft
            .clone_from(&profile.available_models);
        if !profile.model.is_empty()
            && !self
                .settings_inputs
                .provider_model_draft
                .contains(&profile.model)
        {
            self.settings_inputs
                .provider_model_draft
                .insert(0, profile.model.clone());
        }
        for field in [
            &self.settings_inputs.provider_manual_model,
            &self.settings_inputs.provider_model_search,
            &self.settings_inputs.provider_chosen_search,
            &self.settings_inputs.provider_preset_search,
        ] {
            field.update(cx, |state, cx| state.set_value("", window, cx));
        }
    }

    /// The stored profile the panel edits: the selected one, else the active one.
    fn stored_profile(&self) -> Option<ProviderProfile> {
        crate::views::settings::editing_profile(
            &self.workbench.settings,
            self.workbench.editing_profile_id.as_deref(),
        )
    }

    /// The stored profile + editor command with the edited fields folded in.
    fn composed_profile(&self, cx: &Context<Self>) -> (ProviderProfile, Option<String>) {
        let mut profile = self
            .settings_inputs
            .provider_preset_draft
            .clone()
            .or_else(|| self.stored_profile())
            .unwrap_or_else(|| ProviderProfile {
                id: "default".to_string(),
                name: String::new(),
                kind: quench_core::ProviderKind::OpenAi,
                api_base: String::new(),
                model: String::new(),
                api_key: String::new(),
                available_models: Vec::new(),
            });
        let mut editor = self.workbench.settings.editor_command.clone();
        self.settings_inputs.apply(&mut profile, &mut editor, cx);
        profile
            .model
            .clone_from(&self.settings_inputs.provider_editor_default_model);
        if let Some(kind) = self.settings_inputs.provider_kind_draft {
            profile.kind = kind;
        }
        profile
            .available_models
            .clone_from(&self.settings_inputs.provider_model_draft);
        if !profile.model.is_empty() && !profile.available_models.contains(&profile.model) {
            profile.available_models.insert(0, profile.model.clone());
        }
        (profile, editor)
    }

    /// Replaces (or appends) `profile` in memory and persists the whole settings document.
    fn persist_profile(
        &mut self,
        profile: ProviderProfile,
        activate: bool,
        cx: &mut Context<Self>,
    ) {
        if self.provider_save_pending.is_some() {
            return;
        }
        if profile.name.is_empty()
            || profile.model.is_empty()
            || profile.model.chars().any(char::is_whitespace)
        {
            self.provider_editor_error(
                "Enter a service name and a valid default model ID.",
                "请输入服务名称和有效的默认模型 ID。",
                "請輸入服務名稱與有效的預設模型 ID。",
                cx,
            );
            return;
        }
        if !self.validate_provider_base(&profile.api_base, cx) {
            return;
        }
        self.settings_error = None;
        let settings = match self.settings_inputs.service_settings(
            &self.workbench.settings,
            &profile,
            activate,
            cx,
        ) {
            Ok(settings) => settings,
            Err(id) => {
                let message = crate::views::settings::model_copy(
                    self.workbench.locale,
                    "Use an alias up to 100 characters, a context window of at least 1024, and a positive output limit that does not exceed the context window. Leave a limit empty for Auto.",
                    "别名最多 100 个字符；上下文至少为 1024，最大输出须为正整数且不超过上下文。留空则自动。",
                    "別名最多 100 個字元；上下文至少為 1024，最大輸出須為正整數且不超過上下文。留空則自動。",
                );
                self.settings_error = Some((SettingsTab::Providers, format!("{id}: {message}")));
                self.settings_inputs.provider_expanded_model = Some(id.clone());
                cx.notify();
                return;
            }
        };
        self.workbench.editing_profile_id = Some(profile.id.clone());
        self.provider_save_pending = Some(profile);
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    /// Stores the edited fields in memory and persists them through the bridge.
    fn save_settings(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let (profile, editor) = self.composed_profile(cx);
        self.settings_error = None;
        let mut settings = self.workbench.settings.clone();
        match self.workbench.settings_tab {
            SettingsTab::Editor => settings.editor_command = editor,
            SettingsTab::Mcp => {
                let text = self.settings_inputs.mcp_servers_text(cx);
                if !text.trim().is_empty() {
                    self.dispatch(
                        BridgeCommand::PreviewMcpText {
                            text: crate::bridge::McpImportText(text),
                        },
                        cx,
                    );
                }
                return;
            }
            _ => {
                let activate = self.workbench.settings_onboarding
                    && self.workbench.settings_tab == SettingsTab::Providers;
                self.persist_profile(profile, activate, cx);
                return;
            }
        }
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    fn activate_profile(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let (profile, _) = self.composed_profile(cx);
        self.persist_profile(profile, true, cx);
    }

    /// Opens a new provider draft; choosing a template does not save or activate it.
    fn add_settings_template(
        &mut self,
        mut profile: ProviderProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = self.workbench.settings.clone();
        let existing_draft_id = (self.workbench.provider_editor_open
            && self.catalog_editor == Some(SettingsTab::Providers))
        .then(|| self.workbench.editing_profile_id.clone())
        .flatten();
        let base_id = profile.id.clone();
        if let Some(id) = existing_draft_id {
            profile.id = id;
        } else if settings.profiles.iter().any(|known| known.id == base_id) {
            let mut suffix = 2usize;
            while settings
                .profiles
                .iter()
                .any(|known| known.id == format!("{base_id}-{suffix}"))
            {
                suffix += 1;
            }
            profile.id = format!("{base_id}-{suffix}");
            if !profile.name.is_empty() {
                profile.name = format!("{} ({suffix})", profile.name);
            }
        }
        let id = profile.id.clone();
        self.clear_provider_setup_draft();
        self.catalog_editor = None;
        self.settings_error = None;
        self.workbench.provider_editor_open = true;
        self.workbench.editing_profile_id = Some(id.clone());
        self.set_provider_kind(profile.kind, cx);
        self.seed_provider_model_draft(&profile, window, cx);
        self.settings_inputs
            .load(&profile, settings.editor_command.as_deref(), window, cx);
        // A newly selected service starts with its own connection material, even
        // when replacing an existing service by stable ID.
        self.settings_inputs.load_studio(&settings, window, cx);
        self.settings_inputs.provider_preset_draft = Some(profile);
        self.settings_inputs
            .name
            .update(cx, |input, cx| input.focus(window, cx));
        self.schedule_provider_auto_fetch(0, cx);
        cx.notify();
    }

    /// Removes the profile on screen; the last remaining profile is kept.
    fn delete_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.workbench.editing_profile_id.clone() else {
            return;
        };
        let mut settings = self.workbench.settings.clone();
        if settings.profiles.len() <= 1 {
            return;
        }
        settings.profiles.retain(|known| known.id != id);
        settings.provider_model_metadata.remove(&id);
        settings.provider_model_overrides.remove(&id);
        if settings.active_profile_id.as_deref() == Some(id.as_str()) {
            settings.active_profile_id = settings.profiles.first().map(|known| known.id.clone());
        }
        self.workbench.editing_profile_id = settings
            .active_profile_id
            .clone()
            .or_else(|| settings.profiles.first().map(|known| known.id.clone()));
        self.workbench.settings = settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        self.load_settings_fields(window, cx);
    }

    /// Probes the profile on screen; the key itself stays on the background thread.
    fn test_connection(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.workbench.connection_test,
            crate::state::ConnectionTestState::Testing
        ) {
            return;
        }
        let (mut profile, _) = self.composed_profile(cx);
        if !self.validate_provider_base(&profile.api_base, cx) {
            return;
        }
        self.provider_setup_test_serial = self.provider_setup_test_serial.wrapping_add(1);
        let request = format!("quench-setup-test:{}", self.provider_setup_test_serial);
        self.provider_setup_test = Some((request.clone(), profile.clone()));
        profile.id = request;
        self.workbench.connection_test = crate::state::ConnectionTestState::Testing;
        self.dispatch(BridgeCommand::TestConnection { profile }, cx);
        cx.notify();
    }

    // ----------------------------------------------------------------- worktree merge

    fn validate_provider_base(&mut self, base: &str, cx: &mut Context<Self>) -> bool {
        if quench_core::settings::valid_provider_setup_base(base) {
            self.settings_error = None;
            true
        } else {
            self.provider_editor_error(
                "Enter an HTTP or HTTPS base URL without embedded credentials.",
                "请输入不含账号密码的 HTTP 或 HTTPS API 地址。",
                "請輸入不含帳號密碼的 HTTP 或 HTTPS API 位址。",
                cx,
            );
            false
        }
    }

    /// Flips the merge sheet, refreshing the worktree diff when it opens.
    fn toggle_worktree_panel(&mut self, cx: &mut Context<Self>) {
        let was_open = self.workbench.drawer_open;
        self.workbench.toggle_worktree_panel();
        self.save_drawer_visibility_change(was_open, cx);
        if self.workbench.worktree_panel_open {
            self.pending_worktree_msg_sync = true;
            self.refresh_worktree_diff(cx);
        }
        cx.notify();
    }

    /// Asks the bridge for a fresh diff summary of the active worktree.
    fn refresh_worktree_diff(&mut self, cx: &mut Context<Self>) {
        self.workbench.worktree_diff_error = None;
        if let Some(session_id) = self.workbench.active_session_id.clone() {
            self.dispatch(BridgeCommand::QueryWorktreeDiff { session_id }, cx);
        }
    }

    /// Copies the equivalent manual `git` command for the conflict case.
    fn copy_manual_merge_command(&mut self, cx: &mut Context<Self>) {
        let Some(meta) = self.workbench.active_meta() else {
            return;
        };
        let Some(branch) = meta.worktree_branch.as_deref() else {
            return;
        };
        let base_branch = meta.worktree_base_branch.as_deref().unwrap_or("main");
        let command = quench_core::worktree::manual_merge_command(
            base_branch,
            branch,
            self.workbench.worktree_merge_strategy.clone(),
        );
        cx.write_to_clipboard(ClipboardItem::new_string(command));
    }

    /// Asks the runtime to compact the active conversation.
    fn compact_active_session(&mut self, cx: &mut Context<Self>) {
        if let Some(command) = self.workbench.compact_active_session() {
            self.dispatch(command, cx);
        }
        cx.notify();
    }

    /// Arms confirmation on first click, then merges the active worktree into its base branch.
    fn merge_active_worktree(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.workbench.active_session_id.clone() else {
            return;
        };
        if !self.workbench.worktree_merge_confirm_pending {
            self.workbench.worktree_merge_confirm_pending = true;
            cx.notify();
            return;
        }
        let raw = self.commit_message_input.read(cx).value().to_string();
        let trimmed = raw.trim().to_string();
        let message = if trimmed.is_empty()
            && let Some(meta) = self.workbench.active_meta()
            && let Some(branch) = meta.worktree_branch.as_deref()
        {
            let base = meta.worktree_base_branch.as_deref().unwrap_or("main");
            crate::views::worktree_panel::default_commit_message(branch, base)
        } else {
            trimmed
        };
        if let Some(command) = self.workbench.start_worktree_merge(&session_id, message) {
            self.dispatch(command, cx);
        }
        cx.notify();
    }

    /// Rebuilds a session on an orphaned worktree left behind by an earlier run.
    fn adopt_orphan_worktree(&mut self, short_id: String, cx: &mut Context<Self>) {
        let workspace = self.orphan_list_workspace();
        self.dispatch(
            BridgeCommand::AdoptOrphanWorktree {
                workspace,
                short_id,
            },
            cx,
        );
        cx.notify();
    }

    /// Removes an orphaned worktree; `force` discards its uncommitted changes.
    fn clean_orphan_worktree(&mut self, short_id: String, force: bool, cx: &mut Context<Self>) {
        let workspace = self.orphan_list_workspace();
        self.dispatch(
            BridgeCommand::CleanOrphanWorktree {
                workspace,
                short_id,
                force,
            },
            cx,
        );
        cx.notify();
    }

    /// The workspace the current orphan list belongs to, falling back to the active one.
    ///
    /// The list is computed for the launch workspace, while the *active* workspace follows the open
    /// session; an adoption must target the registry that produced the row.
    fn orphan_list_workspace(&self) -> PathBuf {
        self.workbench
            .orphan_workspace
            .clone()
            .unwrap_or_else(|| self.workbench.active_base_workspace_path())
    }

    /// Callbacks the sidebar reports intents through.
    fn sidebar_actions(&self, weak: WeakEntity<Self>) -> SidebarActions {
        fn with(
            weak: WeakEntity<QuenchApp>,
            run: impl Fn(&mut QuenchApp, SessionId, &mut Window, &mut Context<QuenchApp>) + 'static,
        ) -> crate::views::sidebar::SessionCallback {
            std::rc::Rc::new(move |value: SessionId, window: &mut Window, cx: &mut App| {
                let _ = weak.update(cx, |app, cx| run(app, value, window, cx));
            })
        }

        fn plain(
            weak: WeakEntity<QuenchApp>,
            run: impl Fn(&mut QuenchApp, &mut Window, &mut Context<QuenchApp>) + 'static,
        ) -> crate::views::sidebar::SidebarCallback {
            std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
                let _ = weak.update(cx, |app, cx| run(app, window, cx));
            })
        }

        fn orphan(
            weak: WeakEntity<QuenchApp>,
            run: impl Fn(&mut QuenchApp, String, &mut Window, &mut Context<QuenchApp>) + 'static,
        ) -> crate::views::sidebar::OrphanCallback {
            std::rc::Rc::new(move |short_id: String, window: &mut Window, cx: &mut App| {
                let _ = weak.update(cx, |app, cx| run(app, short_id, window, cx));
            })
        }

        fn orphan_clean(
            weak: WeakEntity<QuenchApp>,
            run: impl Fn(&mut QuenchApp, String, bool, &mut Window, &mut Context<QuenchApp>) + 'static,
        ) -> crate::views::sidebar::OrphanCleanCallback {
            std::rc::Rc::new(
                move |short_id: String, force: bool, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| run(app, short_id, force, window, cx));
                },
            )
        }

        let hover_weak = weak.clone();
        SidebarActions {
            toggle_archived: Rc::new({
                let weak = weak.clone();
                move |cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.settings.sidebar_show_archived = Some(
                            !app.workbench
                                .settings
                                .sidebar_show_archived
                                .unwrap_or(false),
                        );
                        app.workbench.close_session_menu();
                        app.workbench.sidebar_project_menu = None;
                        app.persist_layout(cx);
                        cx.notify();
                    });
                }
            }),
            new_task: plain(weak.clone(), |app, window, cx| {
                app.start_new_task_or_pick_project(window, cx);
            }),
            open_scheduled_tasks: plain(weak.clone(), |app, window, cx| {
                app.dismiss_modals_for_navigation(window, cx);
                app.workbench.scheduled_page_open = true;
                app.dispatch(BridgeCommand::LoadScheduledTasks, cx);
                cx.notify();
            }),
            projects: plain(weak.clone(), |app, window, cx| {
                app.prompt_add_project_and_start(window, cx);
            }),
            project_name_input: self.project_name_input.clone(),
            rename_project: Rc::new({
                let weak = weak.clone();
                move |id, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        let name = app.project_name_input.read(cx).value().to_string();
                        app.workbench.project_feedback = None;
                        app.dispatch(BridgeCommand::RenameProject { id, name }, cx);
                        cx.notify();
                    });
                }
            }),
            project_menu: Rc::new({
                let weak = weak.clone();
                move |path, window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        let same = app.workbench.sidebar_project_menu.as_ref() == Some(&path);
                        if !same
                            && let Some(p) = app.workbench.projects.iter().find(|p| p.path == path)
                        {
                            let name = p.name.clone();
                            app.project_name_input.update(cx, |state, cx| {
                                state.set_value(name, window, cx);
                                state.focus(window, cx);
                            });
                        }
                        app.workbench.project_feedback = None;
                        app.workbench.close_transient_overlays();
                        app.workbench.sidebar_project_menu = (!same).then_some(path);
                        cx.notify();
                    });
                }
            }),
            dismiss_project_menu: Rc::new({
                let weak = weak.clone();
                move |path, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.workbench.sidebar_project_menu.as_ref() == Some(&path) {
                            app.workbench.sidebar_project_menu = None;
                            cx.notify();
                        }
                    });
                }
            }),
            project_flags: Rc::new({
                let weak = weak.clone();
                move |id, archived, pinned, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.sidebar_project_menu = None;
                        app.dispatch(
                            BridgeCommand::SetProjectFlags {
                                id,
                                archived,
                                pinned,
                            },
                            cx,
                        );
                        cx.notify();
                    });
                }
            }),
            remove_project: Rc::new({
                let weak = weak.clone();
                move |id, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.sidebar_project_menu = None;
                        app.dispatch(BridgeCommand::DeleteProject { id }, cx);
                        cx.notify();
                    });
                }
            }),
            delete_workspace_sessions: Rc::new({
                let weak = weak.clone();
                move |workspace, window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.sidebar_project_menu = None;
                        let ws_canon = std::fs::canonicalize(&workspace).ok();
                        let same_ws = |p: &std::path::Path| {
                            if p == workspace {
                                return true;
                            }
                            if let (Some(pc), Some(tc)) =
                                (std::fs::canonicalize(p).ok(), ws_canon.as_deref())
                            {
                                if pc == tc {
                                    return true;
                                }
                                #[cfg(windows)]
                                {
                                    return pc
                                        .to_string_lossy()
                                        .eq_ignore_ascii_case(&tc.to_string_lossy());
                                }
                            }
                            #[cfg(windows)]
                            {
                                p.to_string_lossy()
                                    .eq_ignore_ascii_case(&workspace.to_string_lossy())
                            }
                            #[cfg(not(windows))]
                            {
                                false
                            }
                        };
                        let count = app
                            .workbench
                            .sessions
                            .iter()
                            .filter(|m| same_ws(&m.primary_workspace) || same_ws(&m.workspace))
                            .count();
                        let locale = app.workbench.locale;
                        if count == 0 {
                            let (title, msg, ok_lbl) = match locale {
                                Locale::ZhCn => (
                                    "删除整个工作区的会话",
                                    "该工作区暂无可删除的会话。",
                                    "知道了",
                                ),
                                Locale::ZhTw => (
                                    "刪除整個工作區的會話",
                                    "該工作區暫無可刪除的會話。",
                                    "知道了",
                                ),
                                _ => (
                                    "Delete all workspace sessions",
                                    "No sessions to delete in this workspace.",
                                    "OK",
                                ),
                            };
                            drop(window.prompt(
                                gpui_kit::PromptLevel::Info,
                                title,
                                Some(msg),
                                &[gpui_kit::PromptButton::ok(ok_lbl)],
                                cx,
                            ));
                            return;
                        }
                        let ws_name = app
                            .workbench
                            .projects
                            .iter()
                            .find(|p| same_ws(&p.path))
                            .map(|p| p.name.clone())
                            .or_else(|| {
                                workspace
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .map(str::to_string)
                            })
                            .unwrap_or_else(|| workspace.display().to_string());
                        let (title, detail, cancel_lbl, confirm_lbl) = match locale {
                            Locale::ZhCn => (
                                "删除整个工作区的会话",
                                format!(
                                    "确定永久删除工作区「{ws_name}」下的全部 {count} 个会话吗？（包含子代理和已归档会话，项目目录文件不会被删除，此操作不可撤销。）"
                                ),
                                "取消",
                                "全部删除",
                            ),
                            Locale::ZhTw => (
                                "刪除整個工作區的會話",
                                format!(
                                    "確定永久刪除工作區「{ws_name}」下的全部 {count} 個會話嗎？（包含子代理與已封存會話，專案目錄檔案不會被刪除，此操作無法復原。）"
                                ),
                                "取消",
                                "全部刪除",
                            ),
                            _ => (
                                "Delete all workspace sessions",
                                format!(
                                    "Permanently delete all {count} sessions in \"{ws_name}\"? (Includes subagent and archived sessions. Files on disk will not be deleted. This cannot be undone.)"
                                ),
                                "Cancel",
                                "Delete all",
                            ),
                        };
                        let answer = window.prompt(
                            gpui_kit::PromptLevel::Warning,
                            title,
                            Some(&detail),
                            &[
                                gpui_kit::PromptButton::cancel(cancel_lbl),
                                gpui_kit::PromptButton::new(confirm_lbl),
                            ],
                            cx,
                        );
                        let target = workspace.clone();
                        cx.spawn_in(window, async move |this, cx| {
                            if answer.await.ok() != Some(1) {
                                return;
                            }
                            let _ = this.update_in(cx, |app, _, cx| {
                                app.dispatch(
                                    BridgeCommand::DeleteWorkspaceSessions {
                                        workspace: target,
                                        force_worktree: false,
                                    },
                                    cx,
                                );
                                cx.notify();
                            });
                        })
                        .detach();
                    });
                }
            }),
            register_project: Rc::new({
                let weak = weak.clone();
                move |path, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.dispatch(
                            BridgeCommand::RegisterProjectFolder {
                                path,
                                request_id: None,
                            },
                            cx,
                        );
                        cx.notify();
                    });
                }
            }),
            manage_projects: plain(weak.clone(), |app, window, cx| {
                app.open_settings_at(SettingsTab::Projects, window, cx)
            }),
            updates: plain(weak.clone(), |app, window, cx| {
                app.open_settings_at(SettingsTab::Info, window, cx)
            }),
            new_project_session: Rc::new({
                let weak = weak.clone();
                move |path, cx| {
                    let _ = weak.update(cx, |app, cx| app.create_session(path, false, cx));
                }
            }),
            new_project_worktree_session: Rc::new({
                let weak = weak.clone();
                move |path, cx| {
                    let _ = weak.update(cx, |app, cx| app.create_session(path, true, cx));
                }
            }),
            open_folder: Rc::new({
                let weak = weak.clone();
                move |path, cx| {
                    let _ = weak.update(cx, |app, cx| app.open_folder_in_explorer(path, cx));
                }
            }),
            open_in_editor: Rc::new({
                let weak = weak.clone();
                move |path, cx| {
                    let _ = weak.update(cx, |app, cx| app.open_path_in_editor(path, cx));
                }
            }),
            open_in_terminal: Rc::new({
                let weak = weak.clone();
                move |path, cx| {
                    let _ = weak.update(cx, |app, cx| app.open_in_terminal(path, None, cx));
                }
            }),
            load_more: Rc::new({
                let weak = weak.clone();
                move |workspace, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        let expanded = app
                            .workbench
                            .sidebar_recent_pages
                            .get(&workspace)
                            .copied()
                            .is_some_and(|p| p > 1);
                        if expanded {
                            app.workbench.sidebar_recent_pages.remove(&workspace);
                        } else {
                            app.workbench.sidebar_recent_pages.insert(workspace, 10_000);
                        }
                        cx.notify();
                    });
                }
            }),
            project: std::rc::Rc::new({
                let weak = weak.clone();
                move |target, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        let folded = &mut app.workbench.settings.collapsed_projects;
                        if let Some(i) = folded.iter().position(|p| p == &target) {
                            folded.remove(i);
                        } else {
                            folded.push(target);
                        }
                        app.workbench.close_session_menu();
                        app.workbench.sidebar_project_menu = None;
                        app.persist_layout(cx);
                        cx.notify();
                    });
                }
            }),
            select: with(weak.clone(), |app, id, window, cx| {
                if !app.dismiss_composer_permission(window, cx) {
                    app.select_session(id, cx);
                }
            }),
            hover: std::rc::Rc::new(move |id, entered, _window, cx| {
                let _ = hover_weak.update(cx, |app, cx| {
                    let next = if entered {
                        Some(id)
                    } else if app.workbench.hovered_session.as_ref() == Some(&id) {
                        None
                    } else {
                        return;
                    };
                    if app.workbench.hovered_session != next {
                        app.workbench.set_hovered_session(next);
                        cx.notify();
                    }
                });
            }),
            toggle_menu: Rc::new({
                let weak = weak.clone();
                move |id, place, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.workbench.sidebar_menu_place.as_deref() != Some(place.as_str()) {
                            app.workbench.close_session_menu();
                        }
                        let opening = app.workbench.session_menu.as_ref() != Some(&id);
                        if opening {
                            app.workbench.close_all_composer_popovers();
                            app.workbench.sidebar_project_menu = None;
                            app.workbench.project_feedback = None;
                            app.workbench.file_link_menu = None;
                        }
                        app.workbench.sidebar_menu_place = Some(place);
                        app.workbench.toggle_session_menu(id);
                        cx.notify();
                    });
                }
            }),
            toggle_pin: with(weak.clone(), |app, id, _window, cx| {
                app.workbench.close_session_menu();
                let pinned = app
                    .workbench
                    .sessions
                    .iter()
                    .find(|meta| meta.id == id)
                    .map(|meta| !meta.pinned)
                    .unwrap_or(true);
                app.set_session_pinned(id, pinned, cx);
            }),
            export_markdown: with(weak.clone(), |app, id, _window, cx| {
                app.workbench.close_session_menu();
                app.export_session_markdown(id, cx);
            }),
            start_rename: with(weak.clone(), |app, id, window, cx| {
                app.workbench.close_session_menu();
                app.start_rename(id, window, cx);
            }),
            commit_rename: with(weak.clone(), |app, id, window, cx| {
                if app.workbench.renaming_session.as_ref() == Some(&id) {
                    app.commit_rename(window, cx);
                }
            }),
            cancel_rename: plain(weak.clone(), |app, window, cx| {
                app.cancel_rename(window, cx);
            }),
            delete: with(weak.clone(), |app, id, _window, cx| {
                app.workbench.close_session_menu();
                app.delete_session(id, cx);
            }),
            force_delete: with(weak.clone(), |app, id, _window, cx| {
                app.force_delete_session(id, cx);
            }),
            cancel_delete: plain(weak.clone(), |app, _window, cx| app.cancel_delete(cx)),
            toggle_archive: with(weak.clone(), |app, id, _window, cx| {
                app.workbench.close_session_menu();
                let archived = app
                    .workbench
                    .sessions
                    .iter()
                    .find(|meta| meta.id == id)
                    .map(|meta| !meta.archived)
                    .unwrap_or(true);
                app.set_session_archived(id, archived, cx);
            }),
            fork: with(weak.clone(), |app, id, _window, cx| {
                app.workbench.close_session_menu();
                app.fork_session(id, cx);
            }),
            adopt_orphan: orphan(weak.clone(), |app, short_id, _window, cx| {
                app.adopt_orphan_worktree(short_id, cx);
            }),
            clean_orphan: orphan_clean(weak.clone(), |app, short_id, force, _window, cx| {
                app.clean_orphan_worktree(short_id, force, cx);
            }),
            open_settings: plain(weak.clone(), |app, window, cx| {
                app.toggle_settings(window, cx)
            }),
        }
    }

    /// The settings overlay callbacks.
    fn toggle_voice_recording(&mut self, cx: &mut Context<Self>) {
        if self.workbench.active_worker_parent().is_some() && !self.workbench.voice_recording {
            return;
        }
        if self.workbench.voice_transcribing
            || self.workbench.voice_deploy_busy
            || self.workbench.voice_test_busy
        {
            return;
        }
        if self.workbench.voice_recording {
            self.dispatch(BridgeCommand::StopVoiceRecording, cx);
        } else if self.workbench.settings.voice.microphone_enabled {
            if let Some(session_id) = self.workbench.active_session_id.clone() {
                self.dispatch(BridgeCommand::StartVoiceRecording { session_id }, cx);
            }
        } else {
            self.notify_error(TextKey::SettingsVoiceEnableBeforeRecording, cx);
        }
    }

    fn set_preference(
        &mut self,
        key: crate::views::settings::Preference,
        value: bool,
        cx: &mut Context<Self>,
    ) {
        use crate::views::settings::Preference;
        let mut settings = self.workbench.settings.clone();
        match key {
            Preference::EnterToSend => {
                settings.enter_to_send = Some(value);
                self.textarea
                    .update(cx, |input, cx| input.set_submit_on_enter(value, cx));
            }
            Preference::AutoCollapseThinking => settings.auto_collapse_thinking = Some(value),
            Preference::ContextUsage => settings.show_context_usage = Some(value),
            Preference::ContextRemaining => settings.context_usage_remaining = Some(value),
            Preference::RunningProcess => settings.dialogue_display.expand_running = value,
            Preference::FollowLiveItems => settings.dialogue_display.follow_live_items = value,
            Preference::ToolDurations => settings.dialogue_display.tool_durations = value,
            Preference::ChangedFiles => settings.dialogue_display.changed_files = value,
            Preference::TurnStats => settings.dialogue_display.turn_stats = value,
            Preference::TranscriptCommandFirst => settings.transcript_command_first = value,
            Preference::TranscriptEmbeddedLinks => settings.transcript_links_embedded = Some(value),
            Preference::SidebarRunningIndicators => {
                settings.sidebar_running_indicators = Some(value)
            }
            Preference::SidebarSessionTimestamps => {
                settings.sidebar_session_timestamps = Some(value)
            }
            Preference::SidebarModule(module) => {
                if module
                    .parent()
                    .is_some_and(|parent| !settings.sidebar_module_enabled(parent))
                {
                    return;
                }
                settings.set_sidebar_module(module, value);
                if !value && module == quench_core::settings::SidebarModule::Projects {
                    self.workbench.sidebar_project_menu = None;
                }
            }
            Preference::Microphone => {
                settings.voice.microphone_enabled = value;
                if !value {
                    self.dispatch(BridgeCommand::DiscardVoiceRecording, cx);
                }
            }
        }
        if settings.dialogue_display != self.workbench.settings.dialogue_display
            && self.rendered_items > 0
        {
            let count = self.rendered_items;
            self.scroller
                .update(cx, |scroller, cx| scroller.remeasure_items(0..count, cx));
        }
        self.workbench.settings = settings.clone();
        self.dispatch(BridgeCommand::SaveSettings { settings }, cx);
        cx.notify();
    }

    fn copy_agent_guide(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        use quench_core::{WorkspaceRoot, agent_guide};
        let workspace = self.workbench.active_workspace_path();
        let wd = workspace.clone();
        let job = cx.background_executor().spawn(async move {
            WorkspaceRoot::new(&wd)
                .map_err(quench_core::CoreError::from)
                .and_then(|root| agent_guide::export_guide(&root))
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |app, cx| {
                if app.workbench.active_workspace_path() != workspace {
                    return;
                }
                app.settings_inputs.guide_note = Some(match result {
                    Ok(path) => {
                        let prompt = format!(
                            "{}\n{}",
                            t(app.workbench.locale, TextKey::AgentGuideRead),
                            agent_guide::GUIDE_PATH
                        );
                        cx.write_to_clipboard(ClipboardItem::new_string(prompt));
                        format!("✓  {}", path.display())
                    }
                    Err(error) => error.to_string(),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn review_agent_preference(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use quench_core::{FileSettingsStore, WorkspaceRoot, agent_guide::Proposal};
        let workspace = self.workbench.active_workspace_path();
        let wd = workspace.clone();
        let job = cx.background_executor().spawn(async move {
            let root = WorkspaceRoot::new(&wd).map_err(|e| e.to_string())?;
            let store = FileSettingsStore::default_location()
                .map_err(|e| e.to_string())?
                .path()
                .to_owned();
            let proposal = Proposal::read(&root).map_err(|e| e.to_string())?;
            Ok::<_, String>((root, store, proposal))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = job.await;
            let _ = this.update_in(cx, |app, window, cx| {
                if app.workbench.active_workspace_path() != workspace {
                    return;
                }
                let (root, store, proposal) = match result {
                    Ok(v) => v,
                    Err(error) => {
                        app.settings_inputs.guide_note = Some(error);
                        cx.notify();
                        return;
                    }
                };
                if let Err(err) = proposal.check(&app.workbench.settings, &root, &store) {
                    app.settings_inputs.guide_note = Some(err.to_string());
                    cx.notify();
                    return;
                }
                let locale = app.workbench.locale;
                let detail = format!(
                    "{}\n{}\n\n{}: {} → {}",
                    t(locale, TextKey::AgentGuideScope),
                    root.root().display(),
                    proposal.key.name(),
                    proposal.before,
                    proposal.after
                );
                let answer = window.prompt(
                    gpui_kit::PromptLevel::Info,
                    t(locale, TextKey::AgentGuideReview),
                    Some(&detail),
                    &[
                        gpui_kit::PromptButton::cancel(t(locale, TextKey::PromptCancel)),
                        gpui_kit::PromptButton::new(t(locale, TextKey::AgentGuideApply)),
                    ],
                    cx,
                );
                cx.spawn_in(window, async move |this, cx| {
                    if answer.await.ok() != Some(1) {
                        return;
                    }
                    let doc_root = root.clone();
                    let current = cx
                        .background_executor()
                        .spawn(async move { Proposal::read(&doc_root) })
                        .await;
                    let _ = this.update_in(cx, |app, _, cx| {
                        if app.workbench.active_workspace_path() != workspace {
                            return;
                        }
                        let mut settings = app.workbench.settings.clone();
                        let result = current.and_then(|on_disk| {
                            proposal.apply_reviewed(&on_disk, &mut settings, &root, &store)
                        });
                        match result {
                            Ok(()) => {
                                app.settings_inputs.guide_note = Some(format!(
                                    "{}: {} → {}",
                                    proposal.key.name(),
                                    proposal.before,
                                    proposal.after
                                ));
                                app.workbench.settings = settings.clone();
                                app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                            }
                            Err(error) => app.settings_inputs.guide_note = Some(error.to_string()),
                        }
                        cx.notify();
                    });
                })
                .detach();
            });
        })
        .detach();
    }

    fn settings_actions(&self, weak: WeakEntity<Self>) -> SettingsActions {
        let skill_context = (
            self.workbench.active_workspace_path(),
            self.workbench.skill_scope.clone(),
        );
        SettingsActions {
            toggle_guide: Some(callback(weak.clone(), |app, _, cx| {
                app.settings_inputs.agent_guide_open = !app.settings_inputs.agent_guide_open;
                cx.notify()
            })),
            copy_guide_instruction: Some(callback(weak.clone(), Self::copy_agent_guide)),
            review_preference: Some(callback(weak.clone(), Self::review_agent_preference)),
            set_sidebar_page_size: Some(Rc::new({
                let weak = weak.clone();
                move |count, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.settings.sidebar_recent_page_size = Some(count);
                        app.workbench.sidebar_recent_pages.clear();
                        app.dispatch(
                            BridgeCommand::SaveSettings {
                                settings: app.workbench.settings.clone(),
                            },
                            cx,
                        );
                        cx.notify();
                    });
                }
            })),
            set_preference: Some(Rc::new({
                let weak = weak.clone();
                move |key, value, _, cx| {
                    let _ = weak.update(cx, |app, cx| app.set_preference(key, value, cx));
                }
            })),
            reset_sidebar_modules: Some(callback(weak.clone(), |app, _window, cx| {
                app.workbench.settings.reset_sidebar_modules();
                app.dispatch(
                    BridgeCommand::SaveSettings {
                        settings: app.workbench.settings.clone(),
                    },
                    cx,
                );
                cx.notify();
            })),
            reset_shortcuts: Some(callback(weak.clone(), |app, _window, cx| {
                app.workbench.settings.keybindings.clear();
                app.workbench.settings.unbound_keybindings.clear();
                app.settings_inputs.recording_shortcut = None;
                app.apply_keybindings(cx);
                app.dispatch(
                    BridgeCommand::SaveSettings {
                        settings: app.workbench.settings.clone(),
                    },
                    cx,
                );
                cx.notify();
            })),
            set_voice_provider: Some(Rc::new({
                let weak = weak.clone();
                move |id: String, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if !id.is_empty()
                            && !app
                                .workbench
                                .settings
                                .profiles
                                .iter()
                                .any(|profile| profile.id == id)
                        {
                            return;
                        }
                        app.workbench.settings.voice.provider_profile_id =
                            (!id.is_empty()).then_some(id);
                        app.dispatch(
                            BridgeCommand::SaveSettings {
                                settings: app.workbench.settings.clone(),
                            },
                            cx,
                        );
                        cx.notify();
                    });
                }
            })),
            set_reply_font_family: Some(Rc::new({
                let weak = weak.clone();
                move |font, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.settings.reply_font_family =
                            (!font.is_empty()).then_some(font);
                        app.dispatch(
                            BridgeCommand::SaveSettings {
                                settings: app.workbench.settings.clone(),
                            },
                            cx,
                        );
                        cx.notify();
                    });
                }
            })),
            set_code_font_family: Some(Rc::new({
                let weak = weak.clone();
                move |font, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.settings.code_font_family =
                            (!font.is_empty()).then_some(font);
                        app.dispatch(
                            BridgeCommand::SaveSettings {
                                settings: app.workbench.settings.clone(),
                            },
                            cx,
                        );
                        cx.notify();
                    });
                }
            })),
            set_ui_font: Some(Rc::new({
                let weak = weak.clone();
                move |font: String, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.settings.ui_font_family = (!font.is_empty()).then_some(font);
                        app.dispatch(
                            BridgeCommand::SaveSettings {
                                settings: app.workbench.settings.clone(),
                            },
                            cx,
                        );
                        cx.notify();
                    });
                }
            })),
            set_ui_type_scale: Some(Rc::new({
                let weak = weak.clone();
                move |scale, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.set_appearance_type_scale(scale, false, cx)
                    });
                }
            })),
            set_reply_type_scale: Some(Rc::new({
                let weak = weak.clone();
                move |scale, _, cx| {
                    let _ =
                        weak.update(cx, |app, cx| app.set_appearance_type_scale(scale, true, cx));
                }
            })),
            inherit_prompt_scale: Some(callback(weak.clone(), |app, _, cx| {
                if app.workbench.settings.font_scale.take().is_some() {
                    app.workbench.font_scale = FontScale::Default;
                    app.scroller
                        .update(cx, |scroller, cx| scroller.remeasure(cx));
                    app.dispatch(
                        BridgeCommand::SaveSettings {
                            settings: app.workbench.settings.clone(),
                        },
                        cx,
                    );
                    cx.notify();
                }
            })),
            focus: self.settings_focus.clone(),
            toggle_catalog_editor: Some(callback(weak.clone(), |app, window, cx| {
                let tab = app.workbench.settings_tab;
                if tab == SettingsTab::Mcp {
                    if app.catalog_editor == Some(tab) {
                        app.dismiss_mcp_editor(window, cx);
                    } else {
                        app.clear_mcp_form(window, cx);
                        app.catalog_editor = Some(tab);
                        app.settings_inputs
                            .mcp_name
                            .update(cx, |input, cx| input.focus(window, cx));
                        cx.notify();
                    }
                    return;
                }
                let closing = app.catalog_editor == Some(tab);
                if tab == SettingsTab::Skills {
                    if closing {
                        app.close_skill_editor(window, cx);
                    } else {
                        app.reset_skill_form(window, cx);
                        app.open_skill_editor();
                        app.settings_inputs
                            .skill_name
                            .update(cx, |input, cx| input.focus(window, cx));
                        cx.notify();
                    }
                    return;
                }
                if tab == SettingsTab::Projects && app.project_add_request.is_some() {
                    return;
                }
                app.catalog_editor = (!closing).then_some(tab);
                match tab {
                    SettingsTab::Providers if !closing => {
                        app.settings_inputs
                            .provider_preset_search
                            .update(cx, |input, cx| {
                                input.set_value("", window, cx);
                                input.focus(window, cx);
                            });
                    }
                    SettingsTab::Subagents => {
                        app.editing_subagent = None;
                        for input in [
                            &app.settings_inputs.subagent_name,
                            &app.settings_inputs.subagent_desc,
                            &app.settings_inputs.subagent_model,
                            &app.settings_inputs.subagent_fallback,
                        ] {
                            input.update(cx, |state, cx| state.set_value("", window, cx));
                        }
                        app.settings_inputs
                            .subagent_prompt
                            .update(cx, |state, cx| state.set_value("", window, cx));
                    }
                    _ => {}
                }
                cx.notify();
            })),
            sort_projects_by_name: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |by_name, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.settings_inputs.dismiss_project_actions(cx);
                        app.projects_sort_by_name = by_name;
                        cx.notify();
                    });
                }
            })),
            save_error: self
                .settings_error
                .as_ref()
                .filter(|(tab, _)| *tab == self.workbench.settings_tab)
                .map(|(_, message)| message.clone()),
            close: Some(callback(weak.clone(), |app, window, cx| {
                app.toggle_settings(window, cx);
            })),
            select_tab: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |tab: SettingsTab, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        // Drop the search focus ring when switching tabs by pointer/click.
                        if app
                            .settings_inputs
                            .settings_search
                            .read(cx)
                            .focus_handle(cx)
                            .is_focused(window)
                        {
                            window.blur(cx);
                        }
                        app.set_settings_tab(tab, cx);
                    });
                }
            })),
            set_ui_style: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |style: crate::state::UiStyle, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.set_ui_style(style, cx));
                }
            })),
            set_theme: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |mode: UiThemeMode, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.set_theme_mode(mode, cx));
                }
            })),
            set_language: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |setting: LanguageSetting, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.set_language(setting, window, cx));
                }
            })),
            set_font_scale: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |scale: FontScale, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.set_reading_scale(scale, cx));
                }
            })),
            set_computer_use: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |enabled: bool, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.set_computer_use(enabled, cx));
                }
            })),
            set_computer_backend: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |backend: quench_core::ComputerBackendKind,
                      _window: &mut Window,
                      cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.set_computer_backend(backend, cx));
                }
            })),
            set_tool_permission: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |name: &str, permission: ToolPermission, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.set_tool_permission(name, permission, cx);
                    });
                }
            })),
            set_subagent_depth: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |depth: usize, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.set_subagent_depth(depth, cx));
                }
            })),
            set_max_active_subagents: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |limit: usize, _: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.set_max_active_subagents(limit, cx));
                }
            })),
            set_provider_kind: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |kind: ProviderKind, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.set_provider_kind(kind, cx));
                }
            })),
            save: Some(callback(weak.clone(), |app, window, cx| {
                app.save_settings(window, cx);
            })),
            test: Some(callback(weak.clone(), |app, _window, cx| {
                app.test_connection(cx);
            })),
            toggle_default_provider_model: Some(callback(weak.clone(), |app, _window, cx| {
                app.settings_inputs.provider_default_picker_open =
                    !app.settings_inputs.provider_default_picker_open;
                cx.notify();
            })),
            set_default_provider_model: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |provider_id, model, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        let mut settings = app.workbench.settings.clone();
                        if !set_saved_default_model(&mut settings, &provider_id, &model) {
                            return;
                        }
                        app.settings_inputs.provider_default_picker_open = false;
                        app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                        cx.notify();
                    });
                }
            })),
            choose_provider_default_model: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |model, window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.choose_provider_default_model(model, window, cx)
                    });
                }
            })),
            add_provider_manual_model: Some(callback(weak.clone(), |app, window, cx| {
                app.add_provider_manual_model(window, cx)
            })),
            cancel_provider_editor: Some(callback(weak.clone(), |app, window, cx| {
                app.cancel_provider_editor(window, cx)
            })),
            fetch_models: Some(callback(weak.clone(), |app, _window, cx| {
                app.fetch_provider_models(cx);
            })),
            toggle_provider_connection: Some(callback(weak.clone(), |app, _window, cx| {
                app.settings_inputs.provider_connection_open =
                    !app.settings_inputs.provider_connection_open;
                cx.notify();
            })),
            toggle_provider_manual_entry: Some(callback(weak.clone(), |app, window, cx| {
                app.settings_inputs.provider_manual_entry_open =
                    !app.settings_inputs.provider_manual_entry_open;
                if app.settings_inputs.provider_manual_entry_open {
                    let input = app.settings_inputs.provider_manual_model.clone();
                    cx.on_next_frame(window, move |app, window, cx| {
                        if app.workbench.settings_open
                            && app.workbench.settings_tab == SettingsTab::Providers
                            && app.settings_inputs.provider_manual_entry_open
                        {
                            input.update(cx, |state, cx| state.focus(window, cx));
                        }
                    });
                }
                cx.notify();
            })),
            toggle_discovered_model: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |model_id: String, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.toggle_discovered_model(model_id, window, cx)
                    });
                }
            })),
            select_visible_provider_models: Some(callback(weak.clone(), |app, window, cx| {
                app.select_visible_provider_models(window, cx);
            })),
            change_provider_service: Some(callback(weak.clone(), |app, window, cx| {
                app.catalog_editor = Some(SettingsTab::Providers);
                app.settings_inputs
                    .provider_form_scroll
                    .set_offset(gpui_kit::point(px(0.), px(0.)));
                app.settings_inputs
                    .provider_preset_search
                    .update(cx, |input, cx| {
                        input.set_value("", window, cx);
                        input.focus(window, cx);
                    });
                cx.notify();
            })),
            toggle_model_advanced: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id, window, cx| {
                    let _ = weak.update(cx, |app, cx| app.toggle_model_advanced(id, window, cx));
                }
            })),
            change_model_advanced: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id, change, _window, cx| {
                    let _ = weak.update(cx, |app, cx| app.change_model_advanced(id, change, cx));
                }
            })),
            pick_fetched_model: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |model_id: String, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.pick_fetched_model(model_id, window, cx));
                }
            })),
            set_show_thinking: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |enabled: bool, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.set_show_thinking(enabled, cx));
                }
            })),
            add_mcp_server: Some(callback(weak.clone(), |app, window, cx| {
                app.add_mcp_server(window, cx);
            })),
            start_mcp_oauth: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |name, _window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.dispatch(BridgeCommand::StartMcpOAuth { name }, cx);
                    });
                }
            })),
            disconnect_mcp_oauth: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |name, _window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.dispatch(BridgeCommand::DisconnectMcpOAuth { name }, cx);
                    });
                }
            })),
            edit_mcp_server: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |name, window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.edit_mcp_server(name, window, cx);
                        cx.notify();
                    });
                }
            })),
            reset_mcp_form: Some(callback(weak.clone(), |app, window, cx| {
                app.dismiss_mcp_editor(window, cx)
            })),
            set_mcp_editor_http: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |http, window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.mcp_editor_pending.is_none() && app.mcp_editor_http != http {
                            // A draft environment value must never silently become an HTTP credential.
                            app.settings_inputs.mcp_secret_map.update(cx, |state, cx| {
                                state.set_value("", window, cx);
                                state.set_masked(true, window, cx);
                            });
                            app.mcp_editor_http = http;
                            app.settings_error = None;
                            cx.notify();
                        }
                    });
                }
            })),
            toggle_mcp_enabled: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |name, window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.toggle_mcp_enabled(name, window, cx));
                }
            })),
            test_mcp_server: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |name, _window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.dispatch(BridgeCommand::TestMcpServer { name }, cx)
                    });
                }
            })),
            mcp_admin_busy: self.mcp_admin_pending.is_some(),
            mcp_details: self.mcp_details.clone(),
            mcp_confirm_delete: self.mcp_confirm_delete.clone(),
            show_mcp_details: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |name, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        app.mcp_details =
                            (app.mcp_details.as_deref() != Some(name.as_str())).then_some(name);
                        app.mcp_confirm_delete = None;
                        cx.notify();
                    });
                }
            })),
            cancel_mcp_delete: Some(callback(weak.clone(), |app, _, cx| {
                app.mcp_confirm_delete = None;
                cx.notify();
            })),
            remove_mcp_server: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |name: String, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.remove_mcp_server(name, window, cx));
                }
            })),
            import_external_mcp: Some(callback(weak.clone(), |app, _window, cx| {
                let workspace = app.workbench.active_base_workspace_path();
                app.dispatch(
                    BridgeCommand::ImportExternalConfigs {
                        workspace,
                        file: None,
                    },
                    cx,
                );
            })),
            new_mcp_session: Some(callback(weak.clone(), |app, window, cx| {
                app.start_new_task_or_pick_project(window, cx);
            })),
            pick_mcp_file: Some(callback(weak.clone(), |app, window, cx| {
                let label = if matches!(app.workbench.locale, Locale::ZhCn | Locale::ZhTw) {
                    "选择 MCP JSON 配置文件"
                } else {
                    "Choose an MCP JSON configuration"
                };
                let pick = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some(label.into()),
                });
                cx.spawn_in(window, async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = pick.await
                        && let Some(path) = paths.into_iter().next()
                    {
                        let _ = this.update_in(cx, |app, _window, cx| {
                            let workspace = app.workbench.active_base_workspace_path();
                            app.dispatch(
                                BridgeCommand::ImportExternalConfigs {
                                    workspace,
                                    file: Some(path),
                                },
                                cx,
                            );
                        });
                    }
                })
                .detach();
            })),
            confirm_mcp_import: self.workbench.mcp_import_preview.is_some().then(|| {
                callback(weak.clone(), |app, _window, cx| {
                    if let Some(preview) = app.workbench.mcp_import_preview.clone() {
                        app.dispatch(BridgeCommand::ApplyMcpImport { preview }, cx);
                    }
                })
            }),
            dismiss_mcp_import: Some(callback(weak.clone(), |app, _window, cx| {
                app.workbench.mcp_import_preview = None;
                app.workbench.external_import_feedback = None;
                cx.notify();
            })),
            toggle_mcp_raw_json: Some(callback(weak.clone(), |app, _window, cx| {
                app.workbench.mcp_raw_json_open = !app.workbench.mcp_raw_json_open;
                cx.notify();
            })),
            skill_group_collapsed: self.skill_group_collapsed,
            set_skill_group_collapsed: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owner = skill_context.clone();
                move |group, collapsed, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.skill_context_matches(&owner.0, &owner.1) {
                            app.skill_group_collapsed[group.index()] = collapsed;
                            cx.notify();
                        }
                    });
                }
            })),
            set_skill_group_enabled: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owner = skill_context.clone();
                let revision = self.workbench.skill_catalog_revision;
                move |group, enabled, window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.skill_context_matches(&owner.0, &owner.1)
                            && app.workbench.skill_catalog_revision == revision
                        {
                            app.confirm_skill_group_enabled(group, enabled, window, cx);
                        }
                    });
                }
            })),
            skill_filter: self.skill_filter,
            skill_source_filter: self.skill_source_filter,
            skill_edit_id: self
                .editing_workspace_skill
                .as_ref()
                .map(|(_, id)| id.clone()),
            skill_editor_ready: self.skill_edit_ready,
            skill_preferences_pending: self.workbench.skill_preferences_pending,
            set_skill_filter: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owner = skill_context.clone();
                move |filter, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.skill_context_matches(&owner.0, &owner.1) {
                            app.skill_filter = filter;
                            app.skill_group_collapsed = [false; 2];
                            app.settings_focus.set_scroll_offset(Default::default());
                            cx.notify();
                        }
                    });
                }
            })),
            set_skill_source_filter: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owner = skill_context.clone();
                move |filter, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.skill_context_matches(&owner.0, &owner.1) {
                            app.skill_source_filter = filter;
                            app.skill_group_collapsed = [false; 2];
                            app.settings_focus.set_scroll_offset(Default::default());
                            cx.notify();
                        }
                    });
                }
            })),
            skill_workspace: skill_context.0.clone(),
            skill_scope: skill_context.1.clone(),
            skill_editing: self.editing_workspace_skill.is_some(),
            skill_read_only: self.skill_read_only,
            set_skill_scope: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owner = skill_context.clone();
                move |scope, window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if !app.skill_context_matches(&owner.0, &owner.1)
                            || app.workbench.skill_scope == scope
                        {
                            return;
                        }
                        app.workbench.skill_scope = scope;
                        app.skill_list_scroll = None;
                        app.skill_source_filter = None;
                        app.skill_group_collapsed = [false; 2];
                        app.settings_focus.set_scroll_offset(Default::default());
                        app.workbench.discovered_skills.clear();
                        app.workbench.skill_save_feedback = None;
                        app.catalog_editor = None;
                        app.reset_skill_form(window, cx);
                        app.dispatch(
                            BridgeCommand::LoadSkills {
                                workspace: owner.0.clone(),
                                scope: app.workbench.skill_scope.clone(),
                            },
                            cx,
                        );
                        cx.notify();
                    });
                }
            })),
            toggle_skill: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owner = skill_context.clone();
                let revision = self.workbench.skill_catalog_revision;
                move |id, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.skill_context_matches(&owner.0, &owner.1)
                            && app.workbench.skill_catalog_revision == revision
                        {
                            app.toggle_skill_enabled(id, cx);
                        }
                    });
                }
            })),
            edit_skill: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owner = skill_context.clone();
                move |id, window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.skill_context_matches(&owner.0, &owner.1) {
                            app.open_skill_editor();
                            app.edit_workspace_skill(id, window, cx);
                            cx.notify();
                        }
                    });
                }
            })),
            delete_skill: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owner = skill_context.clone();
                move |id, window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.skill_context_matches(&owner.0, &owner.1) {
                            app.confirm_skill_delete(id, window, cx);
                        }
                    });
                }
            })),
            save_skill: Some(callback(weak.clone(), |app, window, cx| {
                app.save_workspace_skill(window, cx)
            })),
            refresh_skills: Some(callback(weak.clone(), |app, _, cx| {
                app.dispatch(
                    BridgeCommand::LoadSkills {
                        workspace: app.workbench.active_workspace_path(),
                        scope: app.workbench.skill_scope.clone(),
                    },
                    cx,
                );
            })),
            set_builtin_role: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id, enabled, _window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        let mut settings = app.workbench.settings.clone();
                        settings.set_builtin_subagent_enabled(id, enabled);
                        app.workbench.settings = settings.clone();
                        app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                        cx.notify();
                    });
                }
            })),
            edit_subagent: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id, window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.catalog_editor = Some(SettingsTab::Subagents);
                        app.edit_custom_subagent(id, window, cx);
                        cx.notify();
                    });
                }
            })),
            save_subagent: Some(callback(weak.clone(), |app, window, cx| {
                app.save_custom_subagent(window, cx);
            })),
            delete_subagent: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.delete_custom_subagent(id, cx));
                }
            })),
            clear_archived: Some(callback(weak.clone(), |app, _window, cx| {
                app.dispatch(BridgeCommand::ClearArchivedSessions, cx);
            })),
            save_global_instructions: Some(callback(weak.clone(), |app, _window, cx| {
                app.save_global_instructions(cx)
            })),
            open_project_instruction: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |path, _window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        let workspace = app.workbench.active_workspace_path();
                        app.dispatch(
                            BridgeCommand::OpenProjectInstruction { workspace, path },
                            cx,
                        );
                    });
                }
            })),
            save_project_memory: Some(callback(weak.clone(), |app, _window, cx| {
                app.save_project_memory(cx);
            })),
            refresh_project_context: Some(callback(weak.clone(), |app, _window, cx| {
                let workspace = app.workbench.active_workspace_path();
                app.dispatch(BridgeCommand::LoadProjectContext { workspace }, cx);
            })),
            mode_editor_metadata: Some(callback(weak.clone(), |app, _, cx| {
                app.mode_editor_tab = crate::views::settings::ModeEditorTab::Mode;
                cx.notify();
            })),
            mode_editor_prompt: Some(callback(weak.clone(), |app, _, cx| {
                app.mode_editor_tab = crate::views::settings::ModeEditorTab::Prompt;
                cx.notify();
            })),
            toggle_new_mode_read_only: Some(callback(weak.clone(), |app, _window, cx| {
                app.workbench.new_mode_read_only = !app.workbench.new_mode_read_only;
                cx.notify();
            })),
            edit_workspace_mode: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id, window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.load_mode_form(id, false, window, cx));
                }
            })),
            duplicate_workspace_mode: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id, window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.load_mode_form(id, true, window, cx));
                }
            })),
            save_workspace_mode: Some(callback(weak.clone(), |app, window, cx| {
                app.save_workspace_mode(window, cx);
            })),
            delete_workspace_mode: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        let workspace = app.workbench.active_workspace_path();
                        app.dispatch(BridgeCommand::DeleteWorkspaceMode { workspace, id }, cx);
                    });
                }
            })),
            activate_custom_mode: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owner = self
                    .workbench
                    .active_meta()
                    .map(|m| (m.id.clone(), m.workspace.clone(), m.execution_revision));
                move |id: Option<String>, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if owner.as_ref().is_some_and(|(session, path, rev)| {
                            app.workbench.active_meta().is_some_and(|m| {
                                &m.id == session
                                    && &m.workspace == path
                                    && m.execution_revision == *rev
                            })
                        }) {
                            app.activate_custom_mode(id, cx);
                        }
                    });
                }
            })),
            set_proxy_mode: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |mode, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.set_proxy_mode(mode, cx));
                }
            })),
            save_proxy: Some(callback(weak.clone(), |app, _window, cx| {
                app.save_proxy_settings(cx);
            })),
            toggle_credential_vault: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |enabled: bool, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.toggle_credential_vault(enabled, cx));
                }
            })),
            add_scheduled_task: Some(callback(weak.clone(), |app, window, cx| {
                app.add_scheduled_task(window, cx);
            })),
            open_scheduled_run: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if let Ok(session_id) = SessionId::new(id) {
                            app.workbench.settings_open = false;
                            app.select_session(session_id, cx);
                        }
                    });
                }
            })),
            run_scheduled_task: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.dispatch(BridgeCommand::RunScheduledTaskNow { id }, cx);
                    });
                }
            })),
            delete_scheduled_task: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.dispatch(BridgeCommand::DeleteScheduledTask { id }, cx);
                    });
                }
            })),
            start_webui: Some(callback(weak.clone(), |app, _window, cx| {
                app.start_webui_server(cx);
            })),
            stop_webui: Some(callback(weak.clone(), |app, _window, cx| {
                app.dispatch(BridgeCommand::StopWebUi, cx);
            })),
            toggle_webui_allow_lan: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |enabled: bool, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.toggle_webui_allow_lan(enabled, cx);
                    });
                }
            })),
            rotate_webui_code: Some(callback(weak.clone(), |app, _window, cx| {
                app.dispatch(BridgeCommand::RotateWebUiCode, cx);
            })),
            save_webui_password: Some(callback(weak.clone(), |app, window, cx| {
                let raw = app
                    .settings_inputs
                    .webui_password
                    .read(cx)
                    .value()
                    .to_string();
                if raw.is_empty() {
                    app.show_toast(
                        match app.workbench.locale {
                            Locale::ZhCn => "密码不能为空。",
                            Locale::ZhTw => "密碼不能為空。",
                            _ => "Password cannot be empty.",
                        },
                        cx,
                    );
                    return;
                }
                if raw.chars().count() > quench_core::WEBUI_PASSWORD_MAX_CHARS {
                    app.show_toast(
                        match app.workbench.locale {
                            Locale::ZhCn => "密码长度不能超过 256 个字符。",
                            Locale::ZhTw => "密碼長度不能超過 256 個字元。",
                            _ => "Password cannot exceed 256 characters.",
                        },
                        cx,
                    );
                    return;
                }
                app.dispatch(
                    BridgeCommand::SetWebUiPassword {
                        password: Some(raw),
                    },
                    cx,
                );
                app.settings_inputs
                    .webui_password
                    .update(cx, |input, cx| input.set_value(String::new(), window, cx));
                app.show_toast(
                    match app.workbench.locale {
                        Locale::ZhCn => "已保存 WebUI 固定密码。",
                        Locale::ZhTw => "已儲存 WebUI 固定密碼。",
                        _ => "Saved fixed WebUI password.",
                    },
                    cx,
                );
            })),
            clear_webui_password: Some(callback(weak.clone(), |app, window, cx| {
                app.dispatch(BridgeCommand::SetWebUiPassword { password: None }, cx);
                app.settings_inputs
                    .webui_password
                    .update(cx, |input, cx| input.set_value(String::new(), window, cx));
                app.show_toast(
                    match app.workbench.locale {
                        Locale::ZhCn => "已清除 WebUI 固定密码。",
                        Locale::ZhTw => "已清除 WebUI 固定密碼。",
                        _ => "Cleared fixed WebUI password.",
                    },
                    cx,
                );
            })),
            toggle_webui_device_approve: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |device_id: String, can_approve: bool, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.dispatch(
                            BridgeCommand::SetWebUiDeviceApprove {
                                device_id,
                                can_approve,
                            },
                            cx,
                        );
                    });
                }
            })),
            revoke_webui_device: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |device_id: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.dispatch(BridgeCommand::RevokeWebUiDevice { device_id }, cx);
                    });
                }
            })),
            open_webui_url: Some(std::rc::Rc::new({
                move |url: String, _window: &mut Window, cx: &mut App| {
                    cx.open_url(&url);
                }
            })),
            copy_webui_url: Some(std::rc::Rc::new({
                move |url: String, _window: &mut Window, cx: &mut App| {
                    cx.write_to_clipboard(ClipboardItem::new_string(url));
                }
            })),
            toggle_notifications: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |enabled: bool, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        let mut settings = app.workbench.settings.clone();
                        settings.desktop_notifications = enabled;
                        app.workbench.settings = settings.clone();
                        app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                        cx.notify();
                    });
                }
            })),
            test_notification: Some(callback(weak.clone(), |app, _window, cx| {
                app.dispatch(
                    BridgeCommand::SendDesktopNotification {
                        title: "Quench".to_string(),
                        body: "Desktop & system-tray notifications are active.".to_string(),
                    },
                    cx,
                );
            })),
            check_updates: Some(callback(weak.clone(), |app, _window, cx| {
                if let Some(cmd) = app
                    .workbench
                    .begin_update_check(false, std::time::Instant::now())
                {
                    app.dispatch_update_operation(cmd, cx);
                }
            })),
            open_release_url: Some(std::rc::Rc::new(|url: String, _window, cx: &mut App| {
                // These are Quench's public project links, not arbitrary URLs returned by a provider.
                if url.starts_with("https://github.com/clockclock1/Quench/") {
                    cx.open_url(&url);
                }
            })),
            activate: Some(callback(weak.clone(), |app, window, cx| {
                app.activate_profile(window, cx);
            })),
            delete_profile: Some(callback(weak.clone(), |app, window, cx| {
                app.delete_profile(window, cx);
            })),
            select_profile: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |profile_id: String, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.editing_profile_id = Some(profile_id);
                        app.workbench.provider_editor_open = true;
                        app.workbench.connection_test = crate::state::ConnectionTestState::Idle;
                        app.settings_inputs
                            .provider_form_scroll
                            .set_offset(gpui_kit::point(px(0.), px(0.)));
                        app.load_settings_fields(window, cx);
                        app.settings_inputs
                            .name
                            .update(cx, |input, cx| input.focus(window, cx));
                        app.schedule_provider_auto_fetch(0, cx);
                        cx.notify();
                    });
                }
            })),
            add_template: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |template: ProviderProfile, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.add_settings_template(template, window, cx);
                    });
                }
            })),
            record_shortcut: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: &'static str, window: &mut Window, cx: &mut App| {
                    let _ = window;
                    let _ = weak.update(cx, |app, cx| {
                        app.settings_inputs.recording_shortcut = Some(id.to_string());
                        cx.notify();
                    });
                }
            })),
            set_shortcut: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: &'static str, keystroke: Option<String>, _window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.settings_inputs.recording_shortcut = None;
                        match keystroke {
                            Some(value) => app.record_shortcut(id, &value, cx),
                            None => app.record_shortcut(id, "", cx),
                        }
                    });
                }
            })),
            unbind_shortcut: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: &'static str, _window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.settings_inputs.recording_shortcut = None;
                        app.unbind_shortcut(id, cx);
                    });
                }
            })),
            activate_profile_id: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |profile_id: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.workbench.set_active_profile(&profile_id) {
                            let settings = app.workbench.settings.clone();
                            app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                            cx.notify();
                        }
                    });
                }
            })),
            move_profile: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |profile_id: String, delta: isize, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.workbench.move_profile_order(&profile_id, delta) {
                            let settings = app.workbench.settings.clone();
                            app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                            cx.notify();
                        }
                    });
                }
            })),
            delete_profile_by_id: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |profile_id: String, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.editing_profile_id = Some(profile_id);
                        app.delete_profile(window, cx);
                    });
                }
            })),
            set_default_agent_mode: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |mode: AgentMode, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.dispatch(
                            BridgeCommand::SaveAgentDefaults {
                                agent_mode: Some(mode),
                                permission_mode: None,
                                archive_days: None,
                            },
                            cx,
                        );
                    });
                }
            })),
            set_default_permission_mode: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |mode: PermissionMode, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.dispatch(
                            BridgeCommand::SaveAgentDefaults {
                                agent_mode: None,
                                permission_mode: Some(mode),
                                archive_days: None,
                            },
                            cx,
                        );
                    });
                }
            })),
            set_session_archive_days: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |days, _window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.dispatch(
                            BridgeCommand::SaveAgentDefaults {
                                agent_mode: None,
                                permission_mode: None,
                                archive_days: Some(days),
                            },
                            cx,
                        );
                    });
                }
            })),
            set_default_thinking_level: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |level: ThinkingLevel, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.set_default_thinking_level(level);
                        let settings = app.workbench.settings.clone();
                        app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                        cx.notify();
                    });
                }
            })),
            set_model_idle_timeout: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |value: String, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        let Ok(seconds) = value.trim().parse::<u32>() else {
                            let (_, _, _, hint) =
                                crate::views::settings_studio::model_timeout_labels(
                                    app.workbench.locale,
                                );
                            app.show_toast(hint.to_string(), cx);
                            return;
                        };
                        app.settings_inputs
                            .model_idle_timeout
                            .update(cx, |input, cx| {
                                input.set_value(seconds.to_string(), window, cx);
                            });
                        app.workbench.settings.model_idle_timeout_secs = Some(seconds);
                        let settings = app.workbench.settings.clone();
                        app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                        cx.notify();
                    });
                }
            })),
            set_max_steps: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |steps: usize, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.settings.behavior_max_steps = steps;
                        let settings = app.workbench.settings.clone();
                        app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                        let msg = if steps == quench_core::UNLIMITED_MAX_STEPS {
                            match app.workbench.locale {
                                Locale::ZhCn => "已将单轮最大工具步数设为「不限制」".to_string(),
                                Locale::ZhTw => "已將單輪最大工具步數設為「不限制」".to_string(),
                                _ => "Max tool steps per turn set to Unlimited".to_string(),
                            }
                        } else {
                            match app.workbench.locale {
                                Locale::ZhCn => {
                                    format!("已将单轮最大工具步数设为 {steps} 步")
                                }
                                Locale::ZhTw => {
                                    format!("已將單輪最大工具步數設為 {steps} 步")
                                }
                                _ => format!("Max tool steps per turn set to {steps}"),
                            }
                        };
                        app.show_toast(msg, cx);
                        cx.notify();
                    });
                }
            })),
            select_web_search_backend: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |kind: String, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        let Some(backend) = app.settings_inputs.switch_search_backend(
                            &app.workbench.settings.web_search_backend,
                            &kind,
                            window,
                            cx,
                        ) else {
                            return;
                        };
                        app.workbench.set_web_search_backend(backend);
                        let settings = app.workbench.settings.clone();
                        app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                        cx.notify();
                    });
                }
            })),
            toggle_tool_budget: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |enabled: bool, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        let mut policy = app.workbench.settings.tool_budget.clone();
                        policy.enabled = enabled;
                        app.workbench.set_tool_budget(policy);
                        let settings = app.workbench.settings.clone();
                        app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                        cx.notify();
                    });
                }
            })),
            toggle_acp_enabled: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |enabled: bool, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.settings.acp_enabled = Some(enabled);
                        let settings = app.workbench.settings.clone();
                        app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                        cx.notify();
                    });
                }
            })),
            toggle_acp_ccr: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |enabled: bool, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.settings.acp_ccr_enabled = enabled;
                        let settings = app.workbench.settings.clone();
                        app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                        cx.notify();
                    });
                }
            })),
            voice_deploy_busy: self.workbench.voice_deploy_busy,
            voice_deploy_bytes: self.workbench.voice_deploy_bytes,
            voice_deploy_error: self.workbench.voice_deploy_error.clone(),
            voice_remove_confirm: self.workbench.voice_remove_confirm,
            voice_capture_busy: self.workbench.voice_recording
                || self.workbench.voice_transcribing
                || self.workbench.voice_test_busy,
            voice_test_busy: self.workbench.voice_test_busy,
            voice_test_result: self.workbench.voice_test_result.clone(),
            test_voice: Some(callback(weak.clone(), |app, _, cx| {
                if app.workbench.voice_recording
                    || app.workbench.voice_transcribing
                    || app.workbench.voice_deploy_busy
                    || app.workbench.voice_test_busy
                {
                    return;
                }
                app.workbench.voice_test_busy = true;
                app.workbench.voice_test_result = None;
                app.dispatch(BridgeCommand::TestVoiceConnection, cx);
                cx.notify();
            })),
            use_managed_voice: Some(callback(weak.clone(), |app, _, cx| {
                let mut voice = app.workbench.settings.voice.clone();
                voice.use_local_whisper = true;
                voice.use_managed_whisper = true;
                app.workbench.set_voice(voice);
                app.dispatch(
                    BridgeCommand::SaveSettings {
                        settings: app.workbench.settings.clone(),
                    },
                    cx,
                );
                cx.notify();
            })),
            use_manual_voice: Some(callback(weak.clone(), |app, _, cx| {
                let mut voice = app.workbench.settings.voice.clone();
                voice.use_local_whisper = true;
                voice.use_managed_whisper = false;
                app.workbench.set_voice(voice);
                app.dispatch(
                    BridgeCommand::SaveSettings {
                        settings: app.workbench.settings.clone(),
                    },
                    cx,
                );
                cx.notify();
            })),
            deploy_voice: Some(callback(weak.clone(), |app, _, cx| {
                if app.workbench.voice_deploy_busy
                    || app.workbench.voice_recording
                    || app.workbench.voice_transcribing
                {
                    return;
                }
                app.workbench.voice_deploy_busy = true;
                app.workbench.voice_deploy_bytes = 0;
                app.workbench.voice_deploy_error = None;
                app.workbench.voice_remove_confirm = false;
                app.dispatch(BridgeCommand::ManageVoiceDeployment { remove: false }, cx);
                cx.notify();
            })),
            remove_voice: Some(callback(weak.clone(), |app, _, cx| {
                if app.workbench.voice_deploy_busy
                    || app.workbench.voice_recording
                    || app.workbench.voice_transcribing
                {
                    return;
                }
                if !app.workbench.voice_remove_confirm {
                    app.workbench.voice_remove_confirm = true;
                    cx.notify();
                    return;
                }
                app.workbench.voice_remove_confirm = false;
                app.workbench.voice_deploy_busy = true;
                app.workbench.voice_deploy_error = None;
                app.dispatch(BridgeCommand::ManageVoiceDeployment { remove: true }, cx);
                cx.notify();
            })),
            cancel_voice_deploy: Some(callback(weak.clone(), |app, _, cx| {
                app.workbench.voice_remove_confirm = false;
                app.dispatch(BridgeCommand::CancelVoiceDeployment, cx);
                cx.notify();
            })),
            toggle_local_whisper: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |enabled: bool, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        let mut voice = app.workbench.settings.voice.clone();
                        voice.use_local_whisper = enabled;
                        app.workbench.set_voice(voice);
                        let settings = app.workbench.settings.clone();
                        app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                        cx.notify();
                    });
                }
            })),
            save_ai_settings: Some(callback(weak.clone(), |app, window, cx| {
                let mut settings = app.workbench.settings.clone();
                app.settings_inputs.apply_ai_studio(&mut settings, cx);
                app.workbench.settings = settings.clone();
                app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                app.load_settings_fields(window, cx);
            })),
            set_image_gen_target: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |profile_id: Option<String>,
                      model: String,
                      window: &mut Window,
                      cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.settings.image_gen.profile_id = profile_id;
                        app.workbench.settings.image_gen.model = model;
                        let settings = app.workbench.settings.clone();
                        app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                        app.load_settings_fields(window, cx);
                        cx.notify();
                    });
                }
            })),
            set_video_gen_target: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |profile_id: Option<String>,
                      model: String,
                      window: &mut Window,
                      cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.settings.video_gen.profile_id = profile_id;
                        app.workbench.settings.video_gen.model = model;
                        let settings = app.workbench.settings.clone();
                        app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                        app.load_settings_fields(window, cx);
                        cx.notify();
                    });
                }
            })),
            set_close_to_tray: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |enabled: bool, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.set_close_to_tray(enabled);
                        if let Some(tray) = &app.tray_icon {
                            tray.set_close_to_tray(enabled);
                        }
                        let settings = app.workbench.settings.clone();
                        app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                        cx.notify();
                    });
                }
            })),
            set_keep_awake: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |enabled: bool, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.set_keep_awake(enabled);
                        app.apply_power_preferences();
                        let settings = app.workbench.settings.clone();
                        app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                        cx.notify();
                    });
                }
            })),
            set_app_keep_awake: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |enabled, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.settings.keep_awake_while_app_running = enabled;
                        app.apply_power_preferences();
                        app.dispatch(
                            BridgeCommand::SaveSettings {
                                settings: app.workbench.settings.clone(),
                            },
                            cx,
                        );
                        cx.notify();
                    });
                }
            })),
            set_prevent_screen_sleep: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |enabled, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.settings.prevent_screen_sleep = enabled;
                        app.apply_power_preferences();
                        app.dispatch(
                            BridgeCommand::SaveSettings {
                                settings: app.workbench.settings.clone(),
                            },
                            cx,
                        );
                        cx.notify();
                    });
                }
            })),
            set_turn_ceiling: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |ceiling: quench_core::TurnPermissionCeiling,
                      _window: &mut Window,
                      cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.set_turn_permission_ceiling(ceiling);
                        let settings = app.workbench.settings.clone();
                        app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                        cx.notify();
                    });
                }
            })),
            add_external_grant: Some(callback(weak.clone(), |app, window, cx| {
                let raw = app
                    .settings_inputs
                    .external_grant_path
                    .read(cx)
                    .value()
                    .trim()
                    .to_string();
                if raw.is_empty() {
                    return;
                }
                if app
                    .workbench
                    .add_external_path_grant(std::path::PathBuf::from(raw))
                {
                    let settings = app.workbench.settings.clone();
                    app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                    app.settings_inputs
                        .external_grant_path
                        .update(cx, |s, cx| s.set_value("", window, cx));
                    cx.notify();
                }
            })),
            remove_external_grant: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |raw: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if app
                            .workbench
                            .remove_external_path_grant(std::path::Path::new(&raw))
                        {
                            let settings = app.workbench.settings.clone();
                            app.dispatch(BridgeCommand::SaveSettings { settings }, cx);
                            cx.notify();
                        }
                    });
                }
            })),
            open_import_dialog: Some(callback(weak.clone(), |app, window, cx| {
                app.toggle_settings(window, cx);
                app.import_transcript(window, cx);
            })),
            notify_project_actions: Some(callback(weak.clone(), |_, _, cx| {
                cx.notify();
            })),
            open_project_workspace: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |project_id: String, window, cx: &mut App| {
                    let _ = weak.update(cx, |_, cx| {
                        // This callback runs while GPUI is updating the native PopupMenu.
                        // Let the menu finish dismissing before closing Settings, which
                        // may otherwise try to update that very same menu entity.
                        cx.spawn_in(window, async move |this, cx| {
                            let _ = this.update_in(cx, |app, window, cx| {
                                let Some(path) = app
                                    .project_actions_owner(&project_id)
                                    .filter(|project| !project.archived)
                                    .map(|project| project.path.clone())
                                else {
                                    return;
                                };
                                app.workbench.primary_workspace = path.clone();
                                app.dismiss_settings(window, cx);
                                app.create_session(path, false, cx);
                            });
                        })
                        .detach();
                    });
                }
            })),
            toggle_project_card: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |project, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.workbench.settings_open
                            && app.workbench.settings_tab == SettingsTab::Projects
                            && app.workbench.projects.iter().any(|p| p.id == project)
                        {
                            app.settings_inputs.dismiss_project_actions(cx);
                            toggle_project_card_id(&mut app.expanded_project_card, project);
                            cx.notify();
                        }
                    });
                }
            })),
            open_project_card_session: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |project_id, session_id, window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if !app.workbench.settings_open
                            || app.workbench.settings_tab != SettingsTab::Projects
                            || app.expanded_project_card.as_deref() != Some(project_id.as_str())
                            || app.settings_inputs.project_actions_are_open()
                            || app.bridge.is_none()
                        {
                            return;
                        }
                        let project = app.workbench.projects.iter().find(|p| p.id == project_id);
                        let session = app.workbench.session_meta(&session_id);
                        if let (Some(project), Some(session)) = (project, session)
                            && crate::state::can_open_project_card_session(project, session)
                        {
                            app.select_session(session_id.clone(), cx);
                            if app.workbench.active_session_id.as_ref() == Some(&session_id) {
                                app.dismiss_settings(window, cx);
                            }
                        }
                    });
                }
            })),
            add_project_folder: Some(callback(weak.clone(), |app, window, cx| {
                if app.project_add_request.is_some() {
                    return;
                }
                let receiver = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Add a local project folder".into()),
                });
                cx.spawn_in(window, async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = receiver.await
                        && let Some(path) = paths.into_iter().next()
                    {
                        let _ = this.update_in(cx, |app, _window, cx| {
                            let request_id = app.begin_project_add(false);
                            let command = BridgeCommand::RegisterProjectFolder {
                                path,
                                request_id: Some(request_id),
                            };
                            app.dispatch_project_add(command, cx);
                        });
                    }
                })
                .detach();
            })),
            set_project_flags: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: String, archived, pinned, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        let Some(project) = app.project_actions_owner(&id) else {
                            return;
                        };
                        if archived.is_some_and(|value| value == project.archived)
                            || pinned.is_some_and(|value| value == project.pinned)
                        {
                            return;
                        }
                        app.dispatch(
                            BridgeCommand::SetProjectFlags {
                                id,
                                archived,
                                pinned,
                            },
                            cx,
                        );
                    });
                }
            })),
            delete_project: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |id: String, _window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.project_actions_owner(&id).is_none() {
                            return;
                        }
                        app.dispatch(BridgeCommand::DeleteProject { id }, cx);
                    });
                }
            })),
            clone_project_repo: Some(callback(weak.clone(), |app, _window, cx| {
                if app.project_add_request.is_some() {
                    return;
                }
                let url = app
                    .settings_inputs
                    .project_clone_url
                    .read(cx)
                    .value()
                    .trim()
                    .to_string();
                let dest = app
                    .settings_inputs
                    .project_clone_dest
                    .read(cx)
                    .value()
                    .trim()
                    .to_string();
                if url.is_empty() || dest.is_empty() {
                    return;
                }
                let dest_dir = std::path::PathBuf::from(dest);
                let name = dest_dir
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "repo".to_string());
                let request_id = app.begin_project_add(true);
                let loading = match app.workbench.locale {
                    Locale::ZhCn => "正在克隆项目…",
                    Locale::ZhTw => "正在複製專案…",
                    _ => "Cloning project…",
                };
                app.workbench.project_feedback = Some((true, loading.into()));
                app.dispatch_project_add(
                    BridgeCommand::CloneProjectRepo {
                        url,
                        dest_dir,
                        name,
                        request_id: Some(request_id),
                    },
                    cx,
                );
                cx.notify();
            })),
            discover_external_sessions: Some(callback(weak.clone(), |app, _window, cx| {
                app.dispatch(BridgeCommand::DiscoverExternalSessions, cx);
            })),
            import_external_path: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |raw: String, window, cx: &mut App| {
                    let _ = weak.update(cx, |_app, cx| {
                        let path = std::path::PathBuf::from(raw);
                        cx.spawn_in(window, async move |this, cx| {
                            let content =
                                tokio::task::spawn_blocking(move || std::fs::read_to_string(&path))
                                    .await
                                    .ok()
                                    .and_then(Result::ok);
                            if let Some(transcript) = content
                                && !transcript.trim().is_empty()
                            {
                                let _ = this.update_in(cx, |app, window, cx| {
                                    app.toggle_settings(window, cx);
                                    app.dispatch(
                                        BridgeCommand::ImportTranscript {
                                            transcript,
                                            workspace: None,
                                        },
                                        cx,
                                    );
                                });
                            }
                        })
                        .detach();
                    });
                }
            })),
            export_active_markdown: Some(callback(weak.clone(), |app, _window, cx| {
                if let Some(session_id) = app.workbench.active_session_id.clone() {
                    let dest_path = app
                        .workbench
                        .active_workspace_path()
                        .join(format!("quench-session-{}.md", session_id.as_str()));
                    app.dispatch(
                        BridgeCommand::ExportSessionMarkdown {
                            session_id,
                            dest_path,
                        },
                        cx,
                    );
                }
            })),
            choose_relocate_dir: Some(callback(weak.clone(), |_app, window, cx| {
                let receiver = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Choose an empty folder for the data copy".into()),
                });
                cx.spawn_in(window, async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = receiver.await
                        && let Some(path) = paths.into_iter().next()
                    {
                        let _ = this.update_in(cx, |app, window, cx| {
                            app.settings_inputs.relocate_dest.update(cx, |input, cx| {
                                input.set_value(path.to_string_lossy().into_owned(), window, cx)
                            });
                            app.relocate_destination = None;
                            cx.notify();
                        });
                    }
                })
                .detach();
            })),
            confirm_relocate_dir: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |confirmed, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        let destination = app.relocate_destination.take();
                        if confirmed && let Some(dest_dir) = destination {
                            app.dispatch(BridgeCommand::RelocateDataDir { dest_dir }, cx);
                        }
                        cx.notify();
                    });
                }
            })),
            relocate_data_dir: Some(callback(weak.clone(), |app, _window, cx| {
                let raw = app
                    .settings_inputs
                    .relocate_dest
                    .read(cx)
                    .value()
                    .trim()
                    .to_string();
                if raw.is_empty() {
                    return;
                }
                app.relocate_destination = Some(std::path::PathBuf::from(raw));
                cx.notify();
            })),
            reveal_cached_update: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |asset, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if !app.update_launching
                            && app.deferred_update.is_none()
                            && app.requested_update.is_none()
                            && app.workbench.is_current_update(&asset)
                            && let Some((staged, package)) = &app.workbench.staged_update
                            && staged == &asset
                        {
                            app.update_handoff_notice = None;
                            app.dispatch(
                                BridgeCommand::RevealUpdatePackage {
                                    package: package.clone(),
                                },
                                cx,
                            );
                        }
                    });
                }
            })),
            force_install_update: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |asset: quench_core::ReleaseAsset, window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.force_update_now(Some(asset), window, cx);
                    });
                }
            })),
            download_install_update: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |asset: quench_core::ReleaseAsset, _window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.update_launching {
                            return;
                        }
                        if app.requested_update.is_some() || app.deferred_update.is_some() {
                            app.cancel_update_before_commit(cx);
                            return;
                        }
                        app.update_handoff_notice = None;
                        if app.workbench.is_current_update(&asset)
                            && app
                                .workbench
                                .staged_update
                                .as_ref()
                                .is_some_and(|(staged, _)| staged == &asset)
                        {
                            if app.workbench.can_install_silently(&asset) {
                                app.requested_update = Some(asset.clone());
                            } else if let Some((_, package)) = &app.workbench.staged_update {
                                app.dispatch(
                                    BridgeCommand::RevealUpdatePackage {
                                        package: package.clone(),
                                    },
                                    cx,
                                );
                            }
                            cx.notify();
                        } else if let Some(cmd) = app.workbench.begin_update_download(asset.clone())
                        {
                            if app.workbench.can_install_silently(&asset) {
                                app.requested_update = Some(asset);
                            }
                            app.dispatch_update_operation(cmd, cx);
                        }
                    });
                }
            })),
        }
    }

    /// Focus the selected tool without moving focus onto a destructive tab action.
    fn focus_drawer_content(
        &mut self,
        tab: WorkDrawerTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match tab {
            WorkDrawerTab::Home => window.focus(&self.drawer_launcher_focus, cx),
            // A user opening Browser can enter an address immediately.
            // Agent-initiated previews do not use this handler.
            WorkDrawerTab::Browser => self.browser_address_input.update(cx, |input, cx| {
                input.focus(window, cx);
            }),
            WorkDrawerTab::Terminal => self.terminal_command_input.update(cx, |input, cx| {
                input.focus(window, cx);
            }),
            _ => {
                // Never steal focus onto the top `×` close button when switching
                // between the workspace dock tabs (avoids focus ring highlight
                // and accidental close on Space/Enter).
                if self.drawer_tab_close_focus.is_focused(window) {
                    window.blur(cx);
                }
            }
        }
    }

    /// Only initialize the selected tool; the launcher never runs a file or Git scan.
    fn prepare_drawer_content(
        &mut self,
        tab: WorkDrawerTab,
        explicit_tool_selection: bool,
        cx: &mut Context<Self>,
    ) {
        match tab {
            WorkDrawerTab::Review => self.refresh_workspace_review(cx),
            WorkDrawerTab::Files => self.refresh_workspace_tree(cx),
            WorkDrawerTab::Terminal => {
                // Closing an adjacent tab or merely revealing the dock must not spawn a shell.
                if explicit_tool_selection && self.workbench.terminal_sessions.is_empty() {
                    let workspace = self.workbench.active_workspace_path();
                    self.dispatch(
                        BridgeCommand::OpenTerminal {
                            workspace,
                            rel_cwd: None,
                            shell_id: self.workbench.selected_terminal_shell.clone(),
                        },
                        cx,
                    );
                }
            }
            WorkDrawerTab::Worktree => {
                if self.workbench.worktree_panel_open
                    && let Some(session_id) = self.workbench.active_session_id.clone()
                {
                    self.pending_worktree_msg_sync = true;
                    self.dispatch(BridgeCommand::QueryWorktreeDiff { session_id }, cx);
                }
            }
            WorkDrawerTab::Compression => {
                self.refresh_acp_status(cx);
            }
            WorkDrawerTab::Home | WorkDrawerTab::Subagents | WorkDrawerTab::Browser => {}
        }
    }

    fn refresh_acp_status(&mut self, cx: &mut Context<Self>) {
        if let Some(session_id) = self.workbench.active_session_id.clone() {
            self.workbench.acp_loading.insert(session_id.clone());
            self.dispatch(BridgeCommand::LoadAcpStatus { session_id }, cx);
            cx.notify();
        }
    }

    /// Opens a launcher choice without duplicating tools or creating a hidden second page.
    fn open_dock_tool(&mut self, tab: WorkDrawerTab, window: &mut Window, cx: &mut Context<Self>) {
        if tab == WorkDrawerTab::Browser {
            if !self.has_open_dock_page() {
                self.open_new_browser_tab(window, cx);
            } else {
                self.select_browser_tab(self.workbench.active_browser_tab_id, window, cx);
            }
            return;
        }
        let changed = self.workbench.drawer_tab != tab;
        let was_open = self.workbench.drawer_open;
        self.workbench.open_drawer(tab);
        self.save_drawer_visibility_change(was_open, cx);
        self.focus_drawer_content(tab, window, cx);
        if changed {
            self.prepare_drawer_content(tab, true, cx);
            self.remember_browser();
        }
        cx.notify();
    }

    fn has_open_dock_page(&self) -> bool {
        self.workbench
            .drawer_tab_order
            .iter()
            .any(|entry| matches!(entry, DockTab::Page(_)))
    }

    /// A tab next to the closed entry can be a different tool or a different native WebView.
    fn show_neighbor_after_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.workbench.drawer_open {
            self.dragging_pane = None;
            self.set_browser_mouse_passthrough(false, cx);
            return;
        }
        let tab = self.workbench.drawer_tab;
        if let Some(DockTab::Page(id)) = self.workbench.active_dock_tab() {
            self.select_browser_tab(id, window, cx);
        } else {
            self.focus_drawer_content(tab, window, cx);
            self.prepare_drawer_content(tab, false, cx);
        }
    }

    /// The right Worktree & Files drawer callbacks.
    fn worktree_actions(&self, weak: WeakEntity<Self>) -> WorktreePanelActions {
        let preview_owner = self.workbench.active_session_id.clone();
        let preview_workspace = self.workbench.active_workspace_path();
        WorktreePanelActions {
            panel_maximized: self.workbench.drawer_is_maximized(),
            toggle_panel_maximized: Some(callback(weak.clone(), |app, w, cx| {
                if app.workbench.toggle_drawer_maximized() {
                    app.dragging_pane = None;
                    app.set_browser_mouse_passthrough(false, cx);
                    if app.workbench.drawer_is_maximized() {
                        app.workbench.close_all_composer_popovers();
                        if app.textarea.read(cx).focus_handle(cx).is_focused(w) {
                            w.blur(cx);
                        }
                    }
                    cx.notify();
                }
            })),
            select_tab: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owner = preview_owner.clone();
                move |tab, w, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.workbench.active_session_id == owner {
                            app.open_dock_tool(tab, w, cx);
                        }
                    });
                }
            })),
            select_dock_tab: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owner = preview_owner.clone();
                move |entry, w, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.workbench.active_session_id == owner
                            && app.workbench.drawer_tab_order.contains(&entry)
                        {
                            match entry {
                                DockTab::Page(id) => app.select_browser_tab(id, w, cx),
                                DockTab::Tool(tab) => app.open_dock_tool(tab, w, cx),
                            }
                        }
                    });
                }
            })),
            close_tab: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owner = preview_owner.clone();
                move |entry, w, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.workbench.active_session_id != owner
                            || !app.workbench.drawer_tab_order.contains(&entry)
                        {
                            return;
                        }
                        match entry {
                            DockTab::Page(id) => app.close_browser_tab(id, w, cx),
                            DockTab::Tool(tab) => {
                                let was_open = app.workbench.drawer_open;
                                let active = app.workbench.active_dock_tab();
                                if app.workbench.close_drawer_tab(tab) {
                                    app.save_drawer_visibility_change(was_open, cx);
                                    if app.workbench.active_dock_tab() != active {
                                        app.show_neighbor_after_close(w, cx);
                                    }
                                    app.remember_browser();
                                    cx.notify();
                                }
                            }
                        }
                    });
                }
            })),
            move_tab: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owner = preview_owner.clone();
                move |entry, delta, _window, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.workbench.active_session_id == owner
                            && app.workbench.move_dock_tab(entry, delta)
                        {
                            app.remember_browser();
                            cx.notify();
                        }
                    });
                }
            })),
            refresh: Some(callback(weak.clone(), |app, _window, cx| {
                app.refresh_worktree_diff(cx);
                cx.notify();
            })),
            refresh_review: Some(callback(weak.clone(), |app, _window, cx| {
                app.refresh_workspace_review(cx);
                cx.notify();
            })),
            select_review_file: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |path: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.select_review_file(path, cx));
                }
            })),
            revert_review_file: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |path: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.confirm_file_change(path, true, cx));
                }
            })),
            set_review_snapshots_mode: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |show_snaps: bool, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.review_show_snapshots = show_snaps;
                        if show_snaps
                            && let Some(session_id) = app.workbench.active_session_id.clone()
                        {
                            app.dispatch(BridgeCommand::LoadTurnSnapshots { session_id }, cx);
                        }
                        cx.notify();
                    });
                }
            })),
            select_snapshot_file: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |turn_id: quench_core::TurnId,
                      path: String,
                      _window: &mut Window,
                      cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.selected_snapshot_file = Some((turn_id, path));
                        cx.notify();
                    });
                }
            })),
            rollback_snapshot: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |turn_id: quench_core::TurnId,
                      file_path: Option<String>,
                      _window: &mut Window,
                      cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if let Some(session_id) = app.workbench.active_session_id.clone() {
                            let workspace = app.workbench.active_workspace_path();
                            app.dispatch(
                                BridgeCommand::RollbackTurnSnapshot {
                                    session_id,
                                    workspace,
                                    turn_id,
                                    file_path,
                                },
                                cx,
                            );
                        }
                    });
                }
            })),
            create_workspace_entry: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |is_dir: bool, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        let rel_path = app.file_create_input.read(cx).value().trim().to_string();
                        if rel_path.is_empty() {
                            return;
                        }
                        let workspace = app.workbench.active_workspace_path();
                        app.dispatch(
                            BridgeCommand::CreateWorkspaceEntry {
                                workspace,
                                rel_path,
                                is_dir,
                            },
                            cx,
                        );
                        app.file_create_input
                            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
                    });
                }
            })),
            delete_workspace_entry: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |rel_path: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.confirm_file_change(rel_path, false, cx);
                    });
                }
            })),
            reveal_in_explorer: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |rel_path: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.reveal_file_in_explorer(&rel_path, cx);
                    });
                }
            })),
            open_default_app: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |rel_path: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.open_file_with_default_app(&rel_path, cx);
                    });
                }
            })),
            open_with_app: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |rel_path: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.open_file_with_app_picker(&rel_path, cx);
                    });
                }
            })),
            preview_in_browser: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |rel_path: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.preview_file_in_right_browser(&rel_path, cx);
                    });
                }
            })),
            open_in_terminal: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |rel_path: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        let workspace = app.workbench.active_workspace_path();
                        app.open_in_terminal(workspace, Some(rel_path), cx);
                    });
                }
            })),
            close_review_diff: Some(callback(weak.clone(), |app, _window, cx| {
                app.workbench.review_selected_file = None;
                app.workbench.review_file_diff = None;
                app.workbench.review_file_error = None;
                cx.notify();
            })),
            insert_file_mention: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |rel_path: String, window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        let cur = app.textarea.read(cx).value().to_string();
                        let next = if cur.trim().is_empty() {
                            format!("@{rel_path} ")
                        } else if cur.ends_with(' ') || cur.ends_with('\n') {
                            format!("{cur}@{rel_path} ")
                        } else {
                            format!("{cur} @{rel_path} ")
                        };
                        app.textarea
                            .update(cx, |state, cx| state.set_value(next, window, cx));
                        cx.notify();
                    });
                }
            })),
            refresh_tree: Some(callback(weak.clone(), |app, _window, cx| {
                app.refresh_workspace_tree(cx);
                cx.notify();
            })),
            toggle_tree_dir: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |dir: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.toggle_tree_dir(&dir);
                        cx.notify();
                    });
                }
            })),
            select_review_turn: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |turn: Option<usize>, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.review_turn_filter = turn;
                        cx.notify();
                    });
                }
            })),
            agent_run_actions: crate::views::agent_runs::AgentRunActions {
                select: Some(std::rc::Rc::new({
                    let weak = weak.clone();
                    let owner = self.workbench.active_session_id.clone();
                    move |id, _, cx| {
                        let _ = weak.update(cx, |app, cx| {
                            if owner.is_none() || app.workbench.active_session_id != owner {
                                return;
                            }
                            if let Some(s) = app.workbench.active_state_mut() {
                                s.selected_work_run = id.filter(|id| {
                                    s.work_runs.values().flatten().any(|job| &job.id == id)
                                });
                            }
                            app.workbench.pending_legacy_worker = None;
                            app.workbench.inspected_worker = None;
                            cx.notify();
                        });
                    }
                })),
                manage: Some(callback(weak.clone(), |app, w, cx| {
                    app.open_settings_at(SettingsTab::Subagents, w, cx)
                })),
            },
            compression_actions: crate::views::compression_panel::CompressionPanelActions {
                refresh: Some(callback(weak.clone(), |app, _, cx| {
                    app.refresh_acp_status(cx);
                })),
                compact_now: Some(callback(weak.clone(), |app, _, cx| {
                    app.compact_active_session(cx);
                })),
                toggle_block: Some(std::rc::Rc::new({
                    let weak = weak.clone();
                    move |block_id: String, _, cx| {
                        let _ = weak.update(cx, |app, cx| {
                            if !app.workbench.expanded_acp_blocks.remove(&block_id) {
                                app.workbench.expanded_acp_blocks.insert(block_id);
                            }
                            cx.notify();
                        });
                    }
                })),
            },
            inspect_worker: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |session_id: SessionId, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if !app.workbench.sessions.iter().any(|m| {
                            m.id == session_id
                                && m.parent_session_id.is_some()
                                && m.parent_session_id == app.workbench.active_session_id
                        }) {
                            return;
                        }
                        app.workbench.pending_legacy_worker = Some(session_id.clone());
                        app.workbench.inspected_worker = None;
                        app.dispatch(BridgeCommand::LoadWorkerTranscript { session_id }, cx);
                        cx.notify();
                    });
                }
            })),
            set_strategy: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |strategy: MergeStrategy, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        app.workbench.worktree_merge_strategy = strategy;
                        cx.notify();
                    });
                }
            })),
            toggle_auto_commit: Some(callback(weak.clone(), |app, _window, cx| {
                app.workbench.worktree_auto_commit = !app.workbench.worktree_auto_commit;
                cx.notify();
            })),
            toggle_cleanup: Some(callback(weak.clone(), |app, _window, cx| {
                app.workbench.worktree_cleanup_after_merge =
                    !app.workbench.worktree_cleanup_after_merge;
                cx.notify();
            })),
            merge: Some(callback(weak.clone(), |app, _window, cx| {
                app.merge_active_worktree(cx);
            })),
            cancel_merge: Some(callback(weak.clone(), |app, _window, cx| {
                app.workbench.worktree_merge_confirm_pending = false;
                cx.notify();
            })),
            copy_git_command: Some(callback(weak.clone(), |app, _window, cx| {
                app.copy_manual_merge_command(cx);
            })),
            create_worktree: Some(callback(weak.clone(), |app, _window, cx| {
                let workspace = app.workbench.active_workspace_path();
                app.create_session(workspace, true, cx);
            })),
            open_editor: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |path: String, line: Option<u32>, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| app.open_in_editor(&path, line, cx));
                }
            })),
            preview_file: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owner = preview_owner.clone();
                let workspace = preview_workspace.clone();
                move |path: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.workbench.active_session_id == owner
                            && app.workbench.active_workspace_path() == workspace
                        {
                            app.open_preview(&path, cx);
                        }
                    });
                }
            })),
            select_preview_tab: Some(std::rc::Rc::new({
                let weak = weak.clone();
                let owner = preview_owner.clone();
                let workspace = preview_workspace.clone();
                move |path: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.workbench.active_session_id == owner
                            && app.workbench.active_workspace_path() == workspace
                            && let Some(command) = app.workbench.select_preview_tab(&path)
                        {
                            app.remember_browser();
                            app.dispatch(command, cx);
                            cx.notify();
                        }
                    });
                }
            })),
            close_preview_tab: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |path: String, _window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.workbench.active_session_id == preview_owner
                            && app.workbench.active_workspace_path() == preview_workspace
                        {
                            if let Some(command) = app.workbench.close_preview_tab(&path) {
                                app.dispatch(command, cx);
                            }
                            app.remember_browser();
                            cx.notify();
                        }
                    });
                }
            })),
            close_preview: Some({
                let owner = self.workbench.active_session_id.clone();
                let workspace = self.workbench.active_workspace_path();
                callback(weak.clone(), move |app, _window, cx| {
                    if app.workbench.active_session_id == owner
                        && app.workbench.active_workspace_path() == workspace
                        && app.workbench.preview_tabs.is_empty()
                    {
                        app.close_preview(cx);
                    }
                })
            }),
            toggle_preview_markdown: Some(callback(weak.clone(), |app, _window, cx| {
                app.workbench.toggle_preview_markdown_rendered();
                cx.notify();
            })),
            browser_navigate: Some(std::rc::Rc::new({
                let weak = weak.clone();
                move |address: String, window: &mut Window, cx: &mut App| {
                    let parent = window_parent_hwnd(window);
                    let _ = weak.update(cx, |app, cx| app.navigate_browser(&address, parent, cx));
                }
            })),
            browser_back: self.workbench.browser_can_go_back.then(|| {
                callback(weak.clone(), |app, window, cx| {
                    app.browser_step(-1, window, cx);
                })
            }),
            browser_forward: self.workbench.browser_can_go_forward.then(|| {
                callback(weak.clone(), |app, window, cx| {
                    app.browser_step(1, window, cx);
                })
            }),
            browser_retry_blocked: self.workbench.browser_retry_blocked(),
            browser_reload: ((self.workbench.browser_host_hwnd != 0
                || self.workbench.browser_current.is_some())
                && !self.workbench.browser_retry_blocked())
            .then(|| {
                callback(weak.clone(), |app, window, cx| {
                    app.browser_step(0, window, cx);
                })
            }),
            browser_open_devtools: (self.workbench.browser_host_hwnd != 0).then(|| {
                callback(weak.clone(), |app, _window, cx| {
                    app.browser_open_devtools(cx);
                })
            }),
            browser_zoom_in: (self.workbench.browser_host_hwnd != 0).then(|| {
                callback(weak.clone(), |app, _window, cx| {
                    app.browser_adjust_zoom(Some(0.1), cx);
                })
            }),
            browser_zoom_out: (self.workbench.browser_host_hwnd != 0).then(|| {
                callback(weak.clone(), |app, _window, cx| {
                    app.browser_adjust_zoom(Some(-0.1), cx);
                })
            }),
            browser_zoom_reset: (self.workbench.browser_host_hwnd != 0).then(|| {
                callback(weak.clone(), |app, _window, cx| {
                    app.browser_adjust_zoom(None, cx);
                })
            }),
            browser_open_external: Some(callback(weak.clone(), |app, _window, cx| {
                app.browser_open_external(cx);
            })),
            browser_new_tab: Some({
                let owner = self.workbench.active_session_id.clone();
                callback(weak.clone(), move |app, window, cx| {
                    if app.workbench.active_session_id == owner {
                        app.open_new_browser_tab(window, cx);
                    }
                })
            }),
        }
    }

    /// The `Ctrl+K` Search & Command Palette modal overlay, rendered only while open.
    fn render_search_modal(
        &self,
        weak: WeakEntity<Self>,
        tokens: &ThemeTokens,
        viewport_height: f32,
    ) -> Option<gpui_kit::AnyElement> {
        if !self.workbench.search_open {
            return None;
        }
        let close = callback(weak.clone(), |app, window, cx| {
            app.workbench.close_search();
            app.restore_composer_focus(window, cx);
            cx.notify();
        });
        let select = weak.clone();
        Some(
            search_modal::render(
                &self.workbench,
                self.search_input.clone(),
                &self.palette_scroll,
                SearchModalActions {
                    close: Some(close),
                    activate: std::rc::Rc::new(move |target, w, cx| {
                        let _ = select.update(cx, |app, cx| app.activate_result(target, w, cx));
                    }),
                    highlight: std::rc::Rc::new(move |target, _, cx| {
                        let _ = weak.update(cx, |app, cx| {
                            if app.workbench.selection.as_ref() != Some(&target) {
                                app.workbench.selection = Some(target);
                                cx.notify();
                            }
                        });
                    }),
                },
                tokens,
                viewport_height,
            )
            .into_any_element(),
        )
    }

    /// Toggles the `F1` keyboard-shortcut cheat sheet.
    fn toggle_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let will_open = !self.workbench.shortcuts_open;
        if will_open {
            if self.workbench.settings_open {
                self.close_settings_overlay(window, cx);
            }
            self.workbench.close_search();
            self.workbench.lightbox_image = None;
            let _ = self.workbench.close_rewind_prompt();
            if self.workbench.renaming_session.is_some() {
                self.cancel_rename(window, cx);
            }
            self.workbench.close_transient_overlays();
        }
        self.workbench.toggle_shortcuts();
        if !self.workbench.shortcuts_open {
            self.restore_composer_focus(window, cx);
        }
        cx.notify();
    }

    /// The keyboard-shortcut cheat sheet, rendered only while it is open.
    fn render_shortcuts_overlay(
        &self,
        weak: WeakEntity<Self>,
        tokens: &ThemeTokens,
    ) -> Option<gpui_kit::AnyElement> {
        if !self.workbench.shortcuts_open {
            return None;
        }
        let close_h = weak;
        Some(
            crate::views::shortcuts_overlay::render(
                &self.workbench,
                ShortcutsOverlayActions {
                    close: Some(std::rc::Rc::new(move |window, cx| {
                        let _ = close_h.update(cx, |app, cx| {
                            app.workbench.close_shortcuts();
                            app.restore_composer_focus(window, cx);
                            cx.notify();
                        });
                    })),
                },
                tokens,
            )
            .into_any_element(),
        )
    }
    /// The settings overlay, rendered only while it is open.
    fn render_settings(
        &self,
        width: f32,
        height: f32,
        weak: WeakEntity<Self>,
        focused: Option<gpui_kit::FocusHandle>,
        tokens: &ThemeTokens,
        cx: &App,
    ) -> Option<gpui_kit::AnyElement> {
        if !self.workbench.settings_open {
            return None;
        }
        Some(
            crate::views::settings::render(
                width,
                height,
                self.workbench.locale,
                &self.workbench.settings,
                self.workbench.editing_profile_id.as_deref(),
                self.workbench.settings_onboarding,
                self.workbench.settings_tab,
                self.workbench.theme_mode,
                self.workbench.language_setting,
                self.workbench.font_scale,
                self.workbench.show_thinking,
                &self.workbench.connection_test,
                self.workbench.fetching_models,
                self.workbench.fetched_models_error.as_deref(),
                self.workbench.mcp_connected_tools,
                &self.workbench.mcp_failures,
                &self.workbench.mcp_oauth_status,
                self.workbench.mcp_raw_json_open,
                self.workbench.external_import_feedback.as_deref(),
                &self.workbench.discovered_skills,
                self.workbench.skill_save_feedback.as_ref(),
                self.workbench.storage_stats.as_ref(),
                self.workbench.storage_cleanup_feedback.as_deref(),
                crate::views::settings::ExtendedSettingsView {
                    instructions: &self.workbench.project_instructions_list,
                    memory_feedback: self.workbench.project_memory_feedback.as_ref(),
                    modes: &self.workbench.discovered_modes,
                    active_custom_mode_id: self.workbench.active_custom_mode_id.as_deref(),
                    active_custom_mode_matches: self.workbench.active_custom_mode_matches,
                    can_select_custom_mode: !self.composer_controls_blocked(),
                    new_mode_read_only: self.workbench.new_mode_read_only,
                    mode_editor_tab: self.mode_editor_tab,
                    mode_feedback: self.workbench.mode_save_feedback.as_ref(),
                    mcp_editor_id: self.editing_mcp_server.as_deref(),
                    mcp_editor_http: self.mcp_editor_http,
                    mcp_editor_saving: self.mcp_editor_pending.is_some(),
                    mcp_test_status: &self.workbench.mcp_test_status,
                    scheduled_tasks: &self.workbench.scheduled_tasks,
                    scheduled_runs: &self.workbench.scheduled_runs,
                    webui_status: self.workbench.webui_status.as_ref(),
                    webui_error: self.workbench.webui_error.as_deref(),
                    latest_release: self.workbench.latest_release.as_ref(),
                    update_check_error: self.workbench.update_check_error.as_deref(),
                    checking_updates: self.workbench.checking_updates,
                    downloading_update: self.workbench.downloading_update,
                    update_download_bytes: self.workbench.update_download_bytes,
                    update_download_speed: self.workbench.update_download_speed,
                    settings_search: &self.workbench.settings_search,
                    provider_editor_open: self.workbench.provider_editor_open,
                    projects: &self.workbench.projects,
                    project_sessions: &self.workbench.sessions,
                    expanded_project_card: self.expanded_project_card.as_deref(),
                    project_query: &self.project_query,
                    catalog_queries: &self.catalog_queries,
                    catalog_editor: self.catalog_editor,
                    projects_sort_by_name: self.projects_sort_by_name,
                    project_add_pending: self.project_add_request.is_some(),
                    project_feedback: self.workbench.project_feedback.as_ref(),
                    discovered_external_sessions: &self.workbench.discovered_external_sessions,
                    external_scan_done: self.workbench.external_scan_done,
                    export_feedback: self.workbench.export_feedback.as_ref(),
                    relocate_feedback: self.workbench.relocate_feedback.as_ref(),
                    relocate_destination: self.relocate_destination.as_deref(),
                    update_download_feedback: self.workbench.update_download_feedback.as_ref(),
                    update_install_failed: self.workbench.update_install_failed,
                    update_handoff_status: self.update_handoff_status().or_else(|| {
                        if self.workbench.staged_update.is_some() {
                            let blockers = self.deferred_exit_ui_blockers(cx);
                            if !blockers.is_empty() {
                                return Some(match self.workbench.locale {
                                    Locale::ZhCn => {
                                        format!("当前阻塞项：{}", blockers.join("、"))
                                    }
                                    Locale::ZhTw => {
                                        format!("目前阻擋項：{}", blockers.join("、"))
                                    }
                                    _ => format!("Currently blocking: {}", blockers.join(", ")),
                                });
                            }
                        }
                        None
                    }),
                    update_work_busy: self.deferred_exit_busy(cx),
                    update_queued: self.requested_update.is_some()
                        || self.deferred_update.is_some(),
                    update_silent_supported: self
                        .workbench
                        .current_update_asset()
                        .is_some_and(|asset| self.workbench.can_install_silently(asset)),
                    staged_update_asset: self
                        .workbench
                        .staged_update
                        .as_ref()
                        .map(|(asset, _)| asset),
                },
                focused,
                &self.settings_inputs,
                self.settings_actions(weak),
                tokens,
            )
            .into_any_element(),
        )
    }

    /// Keeps the syntax-highlighted read-only `preview_editor` in sync with the loaded text preview.
    fn sync_preview_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workbench.drawer_tab != WorkDrawerTab::Files {
            return;
        }
        let Some(path) = self.workbench.preview_path.clone() else {
            return;
        };
        let Some(crate::state::PreviewState::Ready(quench_core::WorkspacePreview::Text {
            content,
            ..
        })) = self.workbench.preview.as_ref()
        else {
            return;
        };
        let key = (
            path.clone(),
            self.workbench.preview_revision,
            self.workbench.preview_highlight_line,
        );
        if self.preview_editor_sync_key.as_ref() == Some(&key) {
            return;
        }
        let lang = crate::views::worktree_drawer::syntax_language_for_path(&path);
        let text = crate::views::worktree_drawer::clamp_preview_source(content);
        let highlight_line = self.workbench.preview_highlight_line;
        self.preview_editor_sync_key = Some(key);
        self.preview_editor.update(cx, |editor, cx| {
            editor.set_highlighter(lang, cx);
            editor.set_value(text, window, cx);
            if let Some(line) = highlight_line {
                let row = line.saturating_sub(1) as u32;
                editor.set_cursor_position(
                    gpui_kit::component::input::Position::new(row, 0),
                    window,
                    cx,
                );
            }
        });
    }

    /// The right 360px Worktree & Files drawer, rendered only while open.
    fn render_worktree_panel(
        &self,
        weak: WeakEntity<Self>,
        tokens: &ThemeTokens,
        gpui_theme: &gpui_kit::component::Theme,
        title_lane_width: Option<f32>,
        actions: Option<std::rc::Rc<WorktreePanelActions>>,
    ) -> Option<gpui_kit::AnyElement> {
        let actions = actions?;
        // Keep the native browser and the terminal rows on the same sampled edge as the clip.
        let rendered_width = match self.workbench.drawer_tab {
            WorkDrawerTab::Browser | WorkDrawerTab::Terminal => self.layout.right,
            _ => self.right_dock.render_width(),
        };
        let inset = if tokens.is_mist() {
            crate::theme::MIST_PANE_GAP
        } else {
            0.
        };
        let rendered_width = (rendered_width - self.drawer_grip_width() - inset).max(0.);
        let worktree_view = self.workbench.active_meta().and_then(|meta| {
            let branch = meta.worktree_branch.clone()?;
            let base_branch = meta
                .worktree_base_branch
                .clone()
                .unwrap_or_else(|| "main".to_string());
            let diff = self
                .workbench
                .active_state()
                .and_then(|state| state.worktree_diff.clone());
            Some(WorktreePanelView {
                branch,
                base_branch,
                diff,
                diff_error: self.workbench.worktree_diff_error.clone(),
                strategy: self.workbench.worktree_merge_strategy.clone(),
                auto_commit: self.workbench.worktree_auto_commit,
                cleanup_after_merge: self.workbench.worktree_cleanup_after_merge,
                confirm_pending: self.workbench.worktree_merge_confirm_pending,
                feedback: self.workbench.worktree_merge_feedback.clone(),
            })
        });
        let items = self.workbench.active_state().map(|state| &state.items);
        let touched = match self.workbench.drawer_tab {
            WorkDrawerTab::Files => items.map(|items| items.touched_files()).unwrap_or_default(),
            _ => &[],
        };
        let review_turn_files = match self.workbench.drawer_tab {
            WorkDrawerTab::Review => items
                .map(|items| items.review_turn_files())
                .unwrap_or_default(),
            _ => &[],
        };
        // Only inspect durable child metadata for historical (pre-telemetry) workers.
        // A missing parent is never a wildcard. Reused child ids may represent multiple runs.
        let workers: Vec<_> = if self.workbench.drawer_tab == WorkDrawerTab::Subagents
            && let Some(parent) = self.workbench.active_session_id.as_ref()
        {
            let linked: std::collections::HashSet<_> = self
                .workbench
                .active_state()
                .into_iter()
                .flat_map(|s| s.work_runs.values().flatten())
                .filter_map(|j| j.worker.as_ref())
                .collect();
            self.workbench
                .sessions
                .iter()
                .filter(|m| m.parent_session_id.as_ref() == Some(parent) && !linked.contains(&m.id))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        if let Some(entry) = self.workbench.active_dock_tab()
            && let Some(index) = self
                .workbench
                .drawer_tab_order
                .iter()
                .position(|t| *t == entry)
        {
            // A window resize can shrink the titlebar lane while the pane itself
            // stays fixed; reveal the active item against its real scroll viewport.
            let strip_width = title_lane_width.unwrap_or(rendered_width);
            let key = (entry, index, strip_width.to_bits());
            if self.dock_tabs_reveal.replace(Some(key)) != Some(key) {
                self.dock_tabs_scroll.scroll_to_item(index);
            }
        } else {
            self.dock_tabs_reveal.set(None);
        }
        if self.workbench.drawer_tab == WorkDrawerTab::Files
            && let Some(active) = self.workbench.preview_path.as_ref()
            && let Some(index) = self
                .workbench
                .preview_tabs
                .iter()
                .position(|tab| tab == active)
        {
            let key = (self.workbench.preview_revision, rendered_width.to_bits());
            if self.file_preview_tabs_reveal.replace(Some(key)) != Some(key) {
                self.file_preview_tabs_scroll.scroll_to_item(index);
            }
        } else {
            self.file_preview_tabs_reveal.set(None);
        }
        let agent_commands: Vec<crate::views::terminal_panel::AgentCommandEntry> =
            if self.workbench.drawer_tab == WorkDrawerTab::Terminal {
                items
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|item| match item {
                                crate::state::TimelineItem::ToolCallCard {
                                    tool_name,
                                    summary,
                                    output,
                                    command_output,
                                    status,
                                    ..
                                } if tool_name == "run_command" => {
                                    let raw_out = if !command_output.trim().is_empty() {
                                        command_output.as_str()
                                    } else {
                                        output.as_str()
                                    };
                                    let preview = raw_out
                                        .lines()
                                        .rev()
                                        .map(str::trim)
                                        .find(|l| !l.is_empty())
                                        .unwrap_or("")
                                        .chars()
                                        .take(120)
                                        .collect();
                                    Some(crate::views::terminal_panel::AgentCommandEntry {
                                        command: summary.clone(),
                                        status: *status,
                                        output_preview: preview,
                                    })
                                }
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .take(5)
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
        let terminal_actions = self.terminal_panel_actions(weak.clone());
        Some(
            crate::views::worktree_drawer::render(
                self.workbench.locale,
                rendered_width,
                self.workbench.drawer_tab,
                title_lane_width.is_some(),
                &self.drawer_tab_close_focus,
                &self.drawer_launcher_focus,
                self.workbench.worktree_available,
                worktree_view,
                self.workbench.workspace_git_status.as_ref(),
                self.workbench.review_selected_file.as_deref(),
                self.workbench.review_file_diff.as_deref(),
                self.workbench.review_file_error.as_deref(),
                review_turn_files,
                self.workbench.review_turn_filter,
                touched,
                &self.workbench.workspace_tree_files_arc(),
                &self.workbench.collapsed_tree_dirs,
                self.workbench.active_state(),
                &workers,
                self.workbench.inspected_worker.as_ref(),
                self.workbench.preview_path.clone(),
                self.workbench.preview.as_ref(),
                self.commit_message_input.clone(),
                self.browser_address_input.clone(),
                crate::views::worktree_drawer::DrawerExtras {
                    open_tabs: &self.workbench.drawer_tab_order,
                    active_dock_tab: self.workbench.active_dock_tab(),
                    dock_tabs_scroll: &self.dock_tabs_scroll,
                    turn_snapshots: &self.workbench.turn_snapshots,
                    review_show_snapshots: self.workbench.review_show_snapshots,
                    selected_snapshot_file: self
                        .workbench
                        .selected_snapshot_file
                        .as_ref()
                        .map(|(t, p)| (*t, p.as_str())),
                    preview_highlight_line: self.workbench.preview_highlight_line,
                    preview_tabs: &self.workbench.preview_tabs,
                    preview_tabs_scroll: &self.file_preview_tabs_scroll,
                    preview_capacity_reached: self.workbench.preview_capacity_reached,

                    file_manager_status: self
                        .workbench
                        .file_manager_status
                        .as_ref()
                        .map(|(ok, m)| (*ok, m.as_str())),
                    new_entry_input: self.file_create_input.clone(),
                    preview_editor: self.preview_editor.clone(),
                    preview_markdown_rendered: self.workbench.preview_markdown_rendered,
                    gpui_theme,
                    terminal_state: crate::views::terminal_panel::TerminalPanelState {
                        host_env: self.workbench.host_env.as_ref(),
                        sub_tab: self.workbench.terminal_sub_tab,
                        shell_picker_open: self.workbench.terminal_shell_picker_open,
                        sessions: &self.workbench.terminal_sessions,
                        active_id: self.workbench.active_terminal_id.as_deref(),
                        selected_shell_id: self.workbench.selected_terminal_shell.as_deref(),
                        terminal_error: self.workbench.terminal_error.as_deref(),
                        background_tasks: &self.workbench.background_tasks,
                        expanded_bg_task: self.workbench.expanded_bg_task.as_deref(),
                        bg_error: self.workbench.bg_task_error.as_deref(),
                        agent_commands: &agent_commands,
                        command_input: self.terminal_command_input.clone(),
                        mono_font: gpui_theme.mono_font_family.clone(),
                    },
                    terminal_actions,
                    browser_loading: self.workbench.browser_loading,
                    browser_title: self.workbench.browser_title.as_deref(),
                    browser_error: self.workbench.browser_error.as_deref(),
                    browser_zoom: self.workbench.browser_zoom,
                    browser_tabs: &self.workbench.browser_tabs,
                    acp_overview: self
                        .workbench
                        .active_session_id
                        .as_ref()
                        .and_then(|id| self.workbench.acp_overviews.get(id)),
                    acp_loading: self
                        .workbench
                        .active_session_id
                        .as_ref()
                        .is_some_and(|id| self.workbench.acp_loading.contains(id)),
                    expanded_acp_blocks: &self.workbench.expanded_acp_blocks,
                    has_active_session: self.workbench.active_session_id.is_some(),
                },
                actions,
                tokens,
            )
            .into_any_element(),
        )
    }

    /// Compact PI-Desktop TaskDock bar above the composer showing managed background shell tasks.
    fn render_task_dock(
        &self,
        weak: WeakEntity<Self>,
        tokens: &ThemeTokens,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<gpui_kit::AnyElement> {
        if self.workbench.background_tasks.is_empty() && self.workbench.bg_task_error.is_none() {
            return None;
        }
        let locale = self.workbench.locale;
        let refresh_h = weak.clone();
        let mut dock = div()
            .id("background-task-dock")
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .w_full()
            .max_w(px(crate::theme::conversation_content_cap(
                tokens.column_width,
                tokens.reading_width,
            )))
            .p(px(10.0))
            .rounded(px(crate::theme::CARD_RADIUS))
            .bg(tokens.surface)
            .border_1()
            .border_color(tokens.border_subtle)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(Icons::square_terminal(13.0, tokens.accent))
                            .child(
                                Label::new(SharedString::from(format!(
                                    "{} ({})",
                                    t(locale, TextKey::BackgroundTasksTitle),
                                    self.workbench.background_tasks.len()
                                )))
                                .id("task-dock-title")
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(tokens.text_primary),
                            ),
                    )
                    .child(
                        Button::new("task-dock-refresh")
                            .icon(Icons::refresh(11.0, tokens.text_muted))
                            .xsmall()
                            .ghost()
                            .on_click(move |_, _window, cx| {
                                let _ = refresh_h.update(cx, |app, cx| {
                                    app.dispatch(BridgeCommand::ListBackgroundTasks, cx);
                                });
                            }),
                    ),
            );
        if let Some(err) = &self.workbench.bg_task_error {
            dock = dock.child(
                Label::new(SharedString::from(err.clone()))
                    .id("task-dock-error")
                    .text_size(px(crate::theme::TEXT_MICRO_PX))
                    .text_color(tokens.status_error),
            );
        }
        for (idx, task) in self.workbench.background_tasks.iter().enumerate() {
            let is_expanded = self.workbench.expanded_bg_task.as_deref() == Some(task.id.as_str());
            let toggle_h = weak.clone();
            let stop_h = weak.clone();
            let rem_h = weak.clone();
            let toggle_id = task.id.clone();
            let stop_id = task.id.clone();
            let rem_id = task.id.clone();
            let dot_color = if task.running {
                tokens.accent
            } else if task.exit_code == Some(0) {
                tokens.status_ok
            } else {
                tokens.status_error
            };
            let mut row_box = div().flex().flex_col().gap(px(4.0)).child(
                div()
                    .id(SharedString::from(format!("bg-task-row-{idx}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(crate::theme::ITEM_RADIUS))
                    .bg(tokens.surface_deep)
                    .cursor_pointer()
                    .on_click(move |_, _window, cx| {
                        let _ = toggle_h.update(cx, |app, cx| {
                            if app.workbench.expanded_bg_task.as_deref() == Some(toggle_id.as_str())
                            {
                                app.workbench.expanded_bg_task = None;
                            } else {
                                app.workbench.expanded_bg_task = Some(toggle_id.clone());
                                app.dispatch(BridgeCommand::ListBackgroundTasks, cx);
                            }
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .flex_1()
                            .min_w(px(0.0))
                            .child(div().size(px(7.0)).rounded_full().bg(dot_color))
                            .child(
                                Label::new(SharedString::from(format!(
                                    "{} · {}",
                                    task.id, task.command
                                )))
                                .id(SharedString::from(format!("bg-task-cmd-{idx}")))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(crate::theme::TEXT_MONO_PX))
                                .text_color(tokens.text_primary),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .children(task.running.then(|| {
                                Button::new(SharedString::from(format!("bg-stop-{idx}")))
                                    .icon(Icons::stop(11.0, tokens.status_error))
                                    .xsmall()
                                    .ghost()
                                    .on_click(move |_, _window, cx| {
                                        cx.stop_propagation();
                                        let _ = stop_h.update(cx, |app, cx| {
                                            app.dispatch(
                                                BridgeCommand::StopBackgroundTask {
                                                    id: stop_id.clone(),
                                                },
                                                cx,
                                            );
                                        });
                                    })
                            }))
                            .children((!task.running).then(|| {
                                Button::new(SharedString::from(format!("bg-rem-{idx}")))
                                    .icon(Icons::close(11.0, tokens.text_muted))
                                    .xsmall()
                                    .ghost()
                                    .on_click(move |_, _window, cx| {
                                        cx.stop_propagation();
                                        let _ = rem_h.update(cx, |app, cx| {
                                            app.dispatch(
                                                BridgeCommand::RemoveBackgroundTask {
                                                    id: rem_id.clone(),
                                                },
                                                cx,
                                            );
                                        });
                                    })
                            })),
                    ),
            );
            let log_open = is_expanded && !task.logs.trim().is_empty();
            let log_motion = crate::motion::DisclosureMotion::sample(
                gpui_kit::ElementId::Name(format!("task-dock-log-disc-{}", task.id).into()),
                log_open,
                crate::motion::DISCLOSURE_MS,
                window,
                cx,
            );
            let log_body = log_open.then(|| {
                div()
                    .id(SharedString::from(format!("bg-task-log-{idx}")))
                    .max_h(px(120.0))
                    .overflow_y_scroll()
                    .p(px(8.0))
                    .rounded(px(crate::theme::ITEM_RADIUS))
                    .bg(tokens.canvas)
                    .text_size(px(crate::theme::TEXT_MONO_PX))
                    .text_color(tokens.text_secondary)
                    .child(SharedString::from(crate::state::tail_lines(&task.logs, 24)))
                    .into_any_element()
            });
            row_box = row_box.children(log_motion.body(log_body, 0.0, None, 0.0));
            dock = dock.child(row_box);
        }
        Some(
            div()
                .flex_none()
                .flex()
                .flex_row()
                .justify_center()
                .w_full()
                .px(px(crate::theme::conversation_content_gutter(
                    tokens.column_width,
                ) + crate::theme::CHAT_SCROLL_GUTTER))
                .pb(px(6.0))
                .child(dock.relative().with_animation(
                    "task-dock-in",
                    crate::motion::pop_in(),
                    |el, p| {
                        el.top(px(crate::motion::slide_up(p, 5.0)))
                            .opacity(crate::motion::settle_opacity(p))
                    },
                ))
                .into_any_element(),
        )
    }
}

impl Render for QuenchApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.update_launching {
            return self.render_update_handoff(cx);
        }
        self.show_pending_prompts(window, cx);
        self.refresh_workspace_presence(cx);
        self.workbench.sync_preview_scope();
        self.sync_composer_editor(window, cx);
        if std::mem::take(&mut self.composer_focus_after_picker)
            && !self.workbench.settings_open
            && !self.workbench.search_open
            && !self.workbench.shortcuts_open
            && !self.workbench.scheduled_page_open
            && !self.workbench.drawer_is_maximized()
        {
            let picker_owned = self
                .composer_model_search
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
                || self.composer_reasoning_focus.is_focused(window)
                || self
                    .composer_mode_rows
                    .iter()
                    .any(|focus| focus.is_focused(window))
                || self
                    .composer_permission_rows
                    .iter()
                    .any(|focus| focus.is_focused(window));
            if picker_owned || window.focused(cx).is_none() {
                self.restore_composer_focus(window, cx);
            }
        }
        if self.pending_placeholder_sync {
            self.pending_placeholder_sync = false;
            self.sync_input_placeholders(window, cx);
        }
        if std::mem::take(&mut self.browser_input_reset) {
            self.sync_browser_address_for_active_tab(window, cx);
        }
        if self.browser_synced_url != self.workbench.browser_current
            && let Some(current) = self.workbench.browser_current.clone()
        {
            let input = self.browser_address_input.clone();
            let state = input.read(cx);
            let focused = state.focus_handle(cx).is_focused(window);
            let value = state.value();
            if browser_can_mirror_address(focused, value.as_ref(), &self.browser_address_baseline) {
                let display = quench_core::browser::format_browser_address_for_display(&current);
                let changed = value.as_ref() != display;
                self.browser_address_baseline.clone_from(&display);
                self.browser_synced_url = Some(current);
                if changed {
                    input.update(cx, |state, cx| state.set_value(display, window, cx));
                }
            }
        }
        if std::mem::take(&mut self.pending_provider_setup_saved_focus)
            && self.workbench.settings_open
            && self.workbench.settings_tab == SettingsTab::Providers
        {
            self.settings_inputs
                .settings_search
                .update(cx, |input, cx| input.focus(window, cx));
        }
        let viewport_width = f32::from(window.viewport_size().width);
        let mist = self.workbench.ui_style.is_mist();
        self.rail_width = if mist {
            crate::views::mist::RAIL_WIDTH
        } else {
            0.
        };
        self.sync_mist_placeholder(mist, window, cx);
        // Everything right of the rail is laid out as if it were the whole window.
        let width = (viewport_width - self.rail_width).max(0.);
        let height = f32::from(window.viewport_size().height);
        let welcome_spacer = if mist && height >= 560. {
            crate::views::mist::home_bottom_spacer(height)
        } else {
            crate::motion::welcome_composer_bottom_spacer(height)
        };
        if self.workbench.drawer_open
            && self.workbench.drawer_tab == WorkDrawerTab::Subagents
            && !self.agent_run_tick_pending
            && self
                .workbench
                .active_state()
                .is_some_and(super::views::agent_runs::needs_clock)
        {
            self.agent_run_tick_pending = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let _ = this.update(cx, |app, cx| {
                    app.agent_run_tick_pending = false;
                    if app.workbench.drawer_open
                        && app.workbench.drawer_tab == WorkDrawerTab::Subagents
                        && app
                            .workbench
                            .active_state()
                            .is_some_and(super::views::agent_runs::needs_clock)
                    {
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        let target_layout = self.workbench.target_pane_layout(width);
        let instant =
            cx.reduce_motion() || self.dragging_pane.is_some() || self.layout.width != width;
        let now = std::time::Instant::now();
        let layout = self.pane_motion.sample(
            target_layout,
            &mut self.left_dock,
            &mut self.right_dock,
            now,
            instant,
        );
        if (self.layout.column() - layout.column()).abs() > f32::EPSILON {
            self.scroller.read(cx).prepare_width_change();
        }
        if self.dragging_pane != Some(ResizePane::Drawer) {
            self.scroller.read(cx).end_divider_drag();
        }
        self.layout = layout;
        let (left, right) = (layout.left, layout.right);
        let dock_moving = self.left_dock.moving()
            || self.right_dock.moving()
            || self.pane_motion.focus_transitioning();
        if let Some(trace) = self.motion_trace.as_mut() {
            trace.observe(dock_moving, now);
        }
        let focus_progress = self.pane_motion.focus_progress();
        let tab_reveal = self.right_dock.fraction();
        let unmasked = crate::views::top_bar::unmasked_caption_width(
            width,
            right,
            tab_reveal,
            self.right_dock.render_width(),
        );
        let (drawer_title_lane, caption_left) =
            crate::views::top_bar::workspace_caption_layout_phase(
                if mist {
                    width - crate::theme::MIST_PANE_GAP
                } else {
                    width
                },
                if mist {
                    // Leave the grip and the pane's own inset free of tabs.
                    (unmasked - 3. * crate::theme::MIST_PANE_GAP).max(0.)
                } else {
                    unmasked
                },
                left,
                focus_progress,
            );
        self.sync_browser_panel(drawer_title_lane.is_some(), window, cx);
        if std::mem::take(&mut self.pending_mcp_editor_return_focus)
            && self.workbench.settings_open
            && self.workbench.settings_tab == SettingsTab::Mcp
        {
            self.clear_mcp_form(window, cx);
            self.settings_inputs
                .load_mcp_servers(&self.workbench.settings, window, cx);
            window.focus(&self.settings_inputs.mcp_editor_trigger, cx);
        }
        if std::mem::take(&mut self.clear_project_clone_fields) {
            for field in [
                &self.settings_inputs.project_clone_url,
                &self.settings_inputs.project_clone_dest,
            ] {
                field.update(cx, |input, cx| input.set_value("", window, cx));
            }
        }
        if self.pending_settings_sync && self.workbench.settings_open {
            self.pending_settings_sync = false;
            self.load_settings_fields(window, cx);
        }
        if let Some(url) = self.pending_preview_url.take() {
            self.open_url_in_browser_tab(&url, true, window, cx);
        }
        if let Some(url) = self.pending_browser_new_tab_url.take() {
            self.open_url_in_browser_tab(&url, false, window, cx);
        }
        if let Some((name, description, body)) = self.pending_skill_edit.take() {
            self.settings_inputs
                .skill_name
                .update(cx, |s, cx| s.set_value(name, window, cx));
            self.settings_inputs
                .skill_desc
                .update(cx, |s, cx| s.set_value(description, window, cx));
            self.settings_inputs
                .skill_body
                .update(cx, |s, cx| s.set_value(body, window, cx));
        }
        if self.pending_memory_sync {
            self.pending_memory_sync = false;
            self.settings_inputs.project_memory.update(cx, |s, cx| {
                s.set_value(self.workbench.project_memory_loaded.clone(), window, cx);
            });
        }
        if self.pending_worktree_msg_sync && self.workbench.worktree_panel_open {
            self.pending_worktree_msg_sync = false;
            if let Some(meta) = self.workbench.active_meta().cloned()
                && let Some(branch) = meta.worktree_branch.as_deref()
            {
                let base = meta.worktree_base_branch.as_deref().unwrap_or("main");
                let msg = crate::views::worktree_panel::default_commit_message(branch, base);
                self.commit_message_input
                    .update(cx, |state, cx| state.set_value(msg, window, cx));
            }
        }

        let gpui_theme = cx.theme().clone();
        let typography = AppearanceTypography::from_settings(&self.workbench.settings);
        let mut tokens = self.current_theme_tokens();
        let mut theme_fade_overlay: Option<(gpui_kit::Hsla, f32)> = None;
        if let Some((from, to, started)) = &self.theme_transition {
            const THEME_TRANSITION_DURATION: Duration = Duration::from_millis(360);
            let p = (started.elapsed().as_secs_f32() / THEME_TRANSITION_DURATION.as_secs_f32())
                .clamp(0.0, 1.0);
            if p >= 1.0 {
                let target = to.clone();
                self.theme_transition = None;
                crate::theme::apply_tokens_to_gpui_ext(
                    &target,
                    self.workbench.theme_mode,
                    true,
                    cx,
                );
                tokens = target;
            } else {
                let eased = 1.0 - (1.0 - p).powi(3);
                // Soft cross-fade tint veil helps dark/light and style swaps feel silky
                // across non-interpolated glyphs, icons, and component borders.
                theme_fade_overlay = Some((from.canvas, (1.0 - eased) * 0.22));
                crate::theme::apply_tokens_to_gpui_ext(
                    &tokens,
                    self.workbench.theme_mode,
                    p >= 0.5,
                    cx,
                );
                window.request_animation_frame();
            }
        }
        tokens.ui_font_scale = typography.interface;
        tokens.reading_width = self
            .workbench
            .settings
            .reading_width
            .map(f32::from)
            .unwrap_or(crate::theme::CONTENT_MAX_WIDTH)
            .clamp(480., 1400.);
        let (pane_left, pane_right) = if layout.overlay {
            crate::theme::mist_pane_insets(tokens.style, 0., 0.)
        } else {
            crate::theme::mist_pane_insets(tokens.style, left, right)
        };
        tokens.column_width = (layout.column() - pane_left - pane_right).max(0.);
        let weak = cx.weak_entity();
        self.sync_preview_editor(window, cx);

        let active_state = self.workbench.active_state();
        let workspace_name = self.workbench.active_workspace_name();
        let session_title = self.workbench.active_session_title();
        let model = active_state
            .map(|state| state.model.clone())
            .unwrap_or_else(|| self.workbench.default_model.clone());
        let busy = active_state.is_some_and(|state| state.is_busy());
        let usage = active_state
            .map(TokenUsage::from_state)
            .unwrap_or(TokenUsage {
                prompt: 0,
                completion: 0,
            });
        let branch = self
            .workbench
            .active_meta()
            .and_then(|meta| meta.worktree_branch.clone());
        let items = active_state
            .map(|state| state.items.clone())
            .unwrap_or_default();
        let pending = active_state.and_then(|state| state.pending_approval.as_ref());
        let approval_frame = self.approval_motion.update(
            if self.workbench.scheduled_page_open {
                None
            } else {
                self.workbench.active_session_id.as_ref()
            },
            pending,
            now,
            instant,
        );
        let approval_moving = approval_frame.as_ref().is_some_and(|frame| frame.moving);
        if let Some(trace) = self.approval_trace.as_mut() {
            trace.observe(approval_moving, now);
        }
        let sidebar_visible = left > 0.;
        let session_preview_pending = self.session_preview_pending();
        let worker_parent = self.workbench.active_worker_parent().cloned();
        let worker_transcript = worker_parent.is_some();
        let is_empty_welcome = !worker_transcript
            && !session_preview_pending
            && items.is_empty()
            && approval_frame.is_none();
        // A reading width the user chose always wins over the design default.
        if mist && self.workbench.settings.reading_width.is_none() {
            tokens.reading_width = if is_empty_welcome {
                crate::views::mist::HOME_WIDTH
            } else {
                crate::views::mist::READING_WIDTH
            };
        }
        let composer_bottom_spacer = self.composer_dock.sample(
            self.session_epoch,
            is_empty_welcome && !self.workbench.scheduled_page_open,
            welcome_spacer,
            now,
            instant,
        );
        let composer_dock_moving = self.composer_dock.moving();
        // All root-owned moving surfaces share the next native display callback.
        // Widget-owned transitions schedule themselves; do not invent a separate refresh timer.
        if root_needs_animation_frame(dock_moving, approval_moving, composer_dock_moving) {
            window.request_animation_frame();
        }

        let locale = self.workbench.locale;
        let retry_text = active_state
            .and_then(|state| state.retry_status.as_ref())
            .map(|notice| {
                crate::i18n::fmt_retry_notice(
                    locale,
                    notice.attempt,
                    notice.max_attempts,
                    notice.delay_ms,
                    &notice.reason,
                )
            });
        let context_ratio = self.workbench.active_context_usage_ratio();
        let context_compaction_policy = self.workbench.active_context_compaction_policy();
        let context_tokens_used = active_state.map_or(0, |state| state.context_tokens_used());
        let worktree_diff_counts = active_state
            .and_then(|s| s.worktree_diff.as_ref())
            .map(|d| (d.total_insertions, d.total_deletions));

        let dock_actions = (self.right_dock.width > 0.)
            .then(|| std::rc::Rc::new(self.worktree_actions(weak.clone())));
        let project_name = workspace_name.to_string();
        let top_bar = {
            let toggle_handle = weak.clone();
            let worktree_handle = weak.clone();
            let search_handle = weak.clone();
            let drawer_handle = weak.clone();
            let close_handle = weak.clone();
            let agent_state = active_state
                .map(|state| state.agent_state)
                .unwrap_or(quench_core::AgentState::Idle);
            crate::views::top_bar::render_titled(
                locale,
                if mist {
                    width - crate::theme::MIST_PANE_GAP
                } else {
                    width
                },
                &session_title,
                Some(project_name.as_str()),
                !is_empty_welcome,
                agent_state,
                !sidebar_visible,
                caption_left,
                self.workbench.drawer_open,
                focus_progress,
                drawer_title_lane.and_then(|width| {
                    let actions = dock_actions.clone()?;
                    let strip = crate::views::worktree_drawer::render_tab_strip(
                        locale,
                        self.workbench.active_dock_tab(),
                        &self.workbench.drawer_tab_order,
                        &self.workbench.browser_tabs,
                        &self.dock_tabs_scroll,
                        &self.drawer_tab_close_focus,
                        actions,
                        &tokens,
                        width,
                    );
                    Some((
                        width * tab_reveal,
                        div()
                            .w(px(width))
                            .h_full()
                            .opacity(tab_reveal)
                            .child(strip)
                            .into_any_element(),
                    ))
                }),
                branch.as_deref(),
                worktree_diff_counts,
                move |window, cx| {
                    let _ = close_handle.update(cx, |app, cx| {
                        if !app
                            .tray_icon
                            .as_ref()
                            .is_some_and(|tray| tray.request_close())
                            && app.may_close(window, cx)
                        {
                            app.begin_confirmed_exit(window, cx);
                        }
                    });
                },
                move |_window: &mut Window, cx: &mut App| {
                    let _ = toggle_handle.update(cx, |app, cx| app.toggle_sidebar(cx));
                },
                move |_window: &mut Window, cx: &mut App| {
                    let _ = worktree_handle.update(cx, |app, cx| app.toggle_worktree_panel(cx));
                },
                move |window: &mut Window, cx: &mut App| {
                    let _ = search_handle.update(cx, |app, cx| app.toggle_search(window, cx));
                },
                move |_window: &mut Window, cx: &mut App| {
                    let _ = drawer_handle.update(cx, |app, cx| app.toggle_drawer(cx));
                },
                &tokens,
            )
        };

        let composer_focused = self.textarea.read(cx).focus_handle(cx).is_focused(window);
        let draft_text = self.textarea.read(cx).value().to_string();
        let show_context_pill = self.workbench.settings.show_context_usage.unwrap_or(true)
            && crate::views::top_bar::should_show_context_pill(
                !is_empty_welcome
                    && self
                        .workbench
                        .active_state()
                        .is_some_and(|state| state.session_stats().turns > 0),
                context_ratio,
                usage,
            );
        // The todo strip sits directly above the composer so a long plan never pushes the
        // conversation out of view the way a full timeline card would.
        let todo_strip = if mist {
            None
        } else {
            use crate::views::todo_strip::{TodoStrip, render};
            let owner = self.workbench.active_session_id.clone();
            let plan = self.workbench.active_state();
            let turn_id = plan.and_then(|s| s.todo_turn_id);
            let revision = plan.map_or(0, |s| s.todo_revision);
            let view = weak.clone();
            render(
                TodoStrip::for_parent(plan, locale, self.session_epoch, height),
                &tokens,
                move |_, cx| {
                    let _ = view.update(cx, |app, cx| {
                        if owner == app.workbench.active_session_id
                            && let Some(state) = app.workbench.active_state_mut()
                            && state.todo_turn_id == turn_id
                            && state.todo_revision == revision
                        {
                            state.toggle_checklist();
                            cx.notify();
                        }
                    });
                },
                window,
                cx,
            )
        };
        if self.composer_reset_model_query {
            self.composer_reset_model_query = false;
            if self.workbench.model_menu_open && !self.focused_composer_ime(window, cx) {
                self.composer_model_search.update(cx, |state, cx| {
                    state.set_value("", window, cx);
                    state.focus(window, cx);
                });
                self.composer_model_source = self
                    .workbench
                    .composer_settings()
                    .active_profile_id
                    .clone()
                    .map(crate::views::composer::ComposerModelSource::Profile);
            }
        }
        let composer_model_query = self.composer_model_search.read(cx).value().to_string();
        let composer = if let Some(parent) = worker_parent {
            let open_parent = self.workbench.session_meta(&parent).is_some().then(|| {
                callback(weak.clone(), move |app, _, cx| {
                    app.select_session(parent.clone(), cx);
                    let was_open = app.workbench.drawer_open;
                    app.workbench.open_drawer(WorkDrawerTab::Subagents);
                    app.save_drawer_visibility_change(was_open, cx);
                })
            });
            crate::views::agent_runs::worker_transcript_notice(locale, open_parent, &tokens)
        } else {
            let actions = self.composer_actions(weak.clone());
            let pending_supplements = self.workbench.active_pending_supplements();
            let queue_idle = self.workbench.active_queued_prompts().is_empty()
                && pending_supplements.is_empty()
                && retry_text.is_none()
                && self.workbench.background_tasks.is_empty()
                && self.workbench.bg_task_error.is_none();
            let reviewing = approval_frame.is_some();
            let dock_header = (mist && !reviewing && !is_empty_welcome)
                .then(|| self.workbench.active_state())
                .flatten()
                .and_then(|state| {
                    let owner = self.workbench.active_session_id.clone();
                    let view = weak.clone();
                    crate::views::mist::docked_progress(
                        locale,
                        state,
                        move |_, cx| {
                            let _ = view.update(cx, |app, cx| {
                                if owner == app.workbench.active_session_id
                                    && let Some(state) = app.workbench.active_state_mut()
                                {
                                    state.toggle_checklist();
                                    cx.notify();
                                }
                            });
                        },
                        &tokens,
                        window,
                    )
                });
            crate::views::composer::render_with_dock(
                ComposerProps {
                    locale,
                    textarea: self.textarea.clone(),
                    draft_text: &draft_text,
                    image_bytes: self.pending_image_bytes(),
                    image_preview_url: self.pending_images.first().map(String::as_str),
                    busy,
                    session_preview_pending: session_preview_pending || self.attachments_loading(),
                    selections_locked: self.composer_controls_blocked(),
                    permission_selection_locked: self.composer_permission_blocked(),
                    model_selection_locked: self.composer_model_blocked(),
                    execution_save_pending: self.workbench.execution_save_pending(),
                    focused: composer_focused,
                    needs_model_setup: self.workbench.settings_onboarding,
                    viewport_height: height,
                    viewport_width: width,
                    model_name: if self.workbench.needs_session_model_choice() {
                        match locale {
                            crate::i18n::Locale::ZhCn => "请重新选择模型",
                            crate::i18n::Locale::ZhTw => "請重新選擇模型",
                            _ => "Choose a replacement model",
                        }
                    } else {
                        self.workbench
                            .composer_settings()
                            .active_profile()
                            .map_or(model.as_str(), |profile| profile.model.as_str())
                    },
                    settings: self.workbench.composer_settings(),
                    agent_mode: self.workbench.agent_mode,
                    permission_mode: self.workbench.permission_mode,
                    thinking_level: self.workbench.thinking_level,
                    mode_menu_open: self.workbench.mode_menu_open,
                    permission_menu_open: self.workbench.permission_menu_open,
                    model_menu_open: self.workbench.model_menu_open,
                    model_search_input: self.composer_model_search.clone(),
                    model_query: &composer_model_query,
                    model_highlight: self.composer_model_highlight,
                    model_scroll: self.composer_model_scroll.clone(),
                    reasoning_focus: self.composer_reasoning_focus.clone(),
                    reasoning_slider: self.composer_reasoning_slider.clone(),
                    reasoning_preview: self
                        .composer_reasoning_slider
                        .read(cx)
                        .value()
                        .end()
                        .round() as usize,
                    model_source: self.composer_model_source.as_ref(),
                    model_recents: &self.composer_model_recents,
                    model_save_pending: self.composer_model_save.is_some(),
                    refreshing_models: self.composer_model_refresh.is_some(),
                    model_picker_focus: self.composer_model_focus.clone(),
                    mode_picker_focus: self.composer_mode_focus.clone(),
                    mode_row_focus: self.composer_mode_rows.clone(),
                    permission_picker_focus: self.composer_permission_focus.clone(),
                    permission_row_focus: self.composer_permission_rows.clone(),
                    attachments: self.workbench.active_attachments(),
                    image_count: self.pending_image_count(),
                    queued_prompts: self.workbench.active_queued_prompts(),
                    pending_supplements: &pending_supplements,
                    mention_query: self.workbench.mention_query.as_deref(),
                    mention_candidates: &self.workbench.mention_candidates,
                    mention_selected: self.workbench.mention_selected,
                    slash_selected: self.workbench.slash_selected,
                    show_context_pill,
                    context_ratio,
                    context_compaction_policy,
                    retrying: retry_text,
                    completion_dismissed: self.workbench.completion_dismissed()
                        || session_preview_pending,
                    compact_toolbar: crate::theme::conversation_content_width(
                        tokens.column_width,
                        tokens.reading_width,
                    ) < COMPOSER_COMPACT_WIDTH,
                    voice_enabled: self.workbench.voice_input_ready(),
                    voice_recording: self.workbench.voice_recording,
                    voice_transcribing: self.workbench.voice_transcribing,
                    send_epoch: self.composer_send_epoch,
                },
                crate::views::composer::ComposerDock {
                    header: dock_header,
                    joined: mist && reviewing && queue_idle,
                    roomy: mist && is_empty_welcome,
                    project: (mist && is_empty_welcome).then(|| {
                        let projects = self
                            .workbench
                            .projects
                            .iter()
                            .filter(|project| !project.archived)
                            .map(|project| {
                                (
                                    SharedString::from(project.name.clone()),
                                    project.path.clone(),
                                )
                            })
                            .collect();
                        let current = self.workbench.active_workspace_path();
                        let shown = current.clone();
                        let view = weak.clone();
                        crate::views::mist::project_picker(
                            locale,
                            SharedString::from(workspace_name.to_string()),
                            current,
                            projects,
                            Rc::new(move |choice, window, cx| {
                                let _ = view.update(cx, |app, cx| match choice {
                                    Some(path) if path == shown => {}
                                    Some(path) => app.create_session(path, false, cx),
                                    None => app.prompt_add_project_and_start(window, cx),
                                });
                            }),
                            &tokens,
                        )
                    }),
                },
                actions,
                &tokens,
                window,
                cx,
            )
            .into_any_element()
        };

        let sidebar = sidebar_visible.then(|| {
            let actions = self.sidebar_actions(weak.clone());
            crate::views::sidebar::render(
                &self.workbench,
                &model,
                self.rename_input.clone(),
                self.filter_input.clone(),
                actions,
                &tokens,
                self.left_dock.content_width(),
                window,
                cx,
            )
        });

        let settings_panel = self.render_settings(
            viewport_width,
            height,
            weak.clone(),
            window.focused(cx),
            &tokens,
            cx,
        );
        let settings_backdrop_opacity = gpui_kit::base::motion::transition(
            ("settings-backdrop", "dismiss"),
            if self.workbench.settings_open { 1. } else { 0. },
            gpui_kit::base::motion::Transition::new(Duration::from_millis(crate::motion::FAST_MS)),
            window,
            cx,
        );
        let settings_exit_shade = (!self.workbench.settings_open && settings_backdrop_opacity > 0.)
            .then(|| {
                // Exit paint only: the settings inputs and their key handlers
                // are discarded immediately; the returned view never has a hitbox.
                gpui_kit::canvas(|_, _, _| {}, |_, _, _, _| {})
                    .absolute()
                    .inset_0()
                    .bg(tokens.scrim.opacity(settings_backdrop_opacity))
            });
        let shortcuts_overlay = self.render_shortcuts_overlay(weak.clone(), &tokens);
        let rewind_modal = self.workbench.pending_rewind.as_ref().map(|pending| {
            let affected = self.workbench.rewind_affected_files(pending);
            let close_h = weak.clone();
            let toggle_h = weak.clone();
            let confirm_h = weak.clone();
            let target_session = pending.session_id.clone();
            let target_turn = pending.turn;
            let rollback_files = pending.rollback_files && !affected.is_empty();
            let regenerate = pending.regenerate;
            let user_entry = pending.user_entry;
            crate::views::rewind_modal::render(
                locale,
                pending,
                &affected,
                crate::views::rewind_modal::RewindModalActions {
                    close: Some(std::rc::Rc::new(move |window, cx| {
                        let _ = close_h.update(cx, |app, cx| {
                            app.workbench.close_rewind_prompt();
                            app.restore_composer_focus(window, cx);
                            cx.notify();
                        });
                    })),
                    toggle_files: Some(std::rc::Rc::new(move |_window, cx| {
                        let _ = toggle_h.update(cx, |app, cx| {
                            if let Some(live) = app.workbench.pending_rewind.as_mut() {
                                live.rollback_files = !live.rollback_files;
                                live.user_toggled_files = true;
                                cx.notify();
                            }
                        });
                    })),
                    confirm: Some(std::rc::Rc::new(move |restore_draft, window, cx| {
                        let _ = confirm_h.update(cx, |app, cx| {
                            app.workbench.close_rewind_prompt();
                            if !app.turn_action_inflight.insert(target_session.clone()) {
                                return;
                            }
                            app.dispatch(
                                BridgeCommand::RewindTurn {
                                    retry_ticket: None,
                                    expected_failure_turn: None,
                                    session_id: target_session.clone(),
                                    turn: target_turn,
                                    rollback_files,
                                    restore_draft,
                                    resend: regenerate,
                                    user_entry,
                                },
                                cx,
                            );
                            if restore_draft {
                                app.restore_composer_focus(window, cx);
                            }
                            cx.notify();
                        });
                    })),
                },
                &tokens,
            )
            .into_any_element()
        });
        let search_modal = self.render_search_modal(
            weak.clone(),
            &tokens,
            f32::from(window.viewport_size().height),
        );
        let worktree_panel = self.render_worktree_panel(
            weak.clone(),
            &tokens,
            cx.theme(),
            drawer_title_lane,
            dock_actions,
        );
        let context_popover = self.workbench.context_inspector_open.then(|| {
            let close_h = weak.clone();
            let compact_h = weak.clone();
            crate::views::context_popover::render(
                locale,
                &model,
                usage,
                self.workbench
                    .active_state()
                    .map(|state| state.session_stats().clone()),
                self.workbench
                    .active_state()
                    .and_then(|s| s.last_prompt_tokens),
                self.workbench
                    .active_state()
                    .and_then(|s| s.request_context),
                gpui_kit::size(
                    px(layout.column()),
                    px((height - crate::theme::TOP_BAR_HEIGHT).max(0.)),
                ),
                context_tokens_used,
                self.workbench.displayed_context_window(),
                self.workbench.larger_configured_context_budget(),
                context_compaction_policy,
                context_ratio,
                self.workbench
                    .settings
                    .context_usage_remaining
                    .unwrap_or(false),
                busy,
                ContextPopoverActions {
                    focus: Some(self.inspector_focus.clone()),
                    scroll: self.inspector_scroll.clone(),
                    close: Some(std::rc::Rc::new(move |window, cx| {
                        let _ = close_h.update(cx, |app, cx| {
                            app.workbench.close_context_inspector();
                            app.restore_composer_focus(window, cx);
                            cx.notify();
                        });
                    })),
                    compact: Some(std::rc::Rc::new(move |window, cx| {
                        let _ = compact_h.update(cx, |app, cx| {
                            app.workbench.close_context_inspector();
                            app.restore_composer_focus(window, cx);
                            app.compact_active_session(cx);
                        });
                    })),
                },
                &tokens,
            )
            .into_any_element()
        });

        let scheduled = self.workbench.scheduled_page_open.then(|| {
            let toggle_form = callback(weak.clone(), |app, _, cx| {
                app.scheduled_create_open = !app.scheduled_create_open;
                cx.notify();
            });
            div()
                .flex_1()
                .min_h(px(0.))
                .size_full()
                .child(crate::views::settings::render_scheduled_page(
                    locale,
                    &self.workbench.scheduled_tasks,
                    &self.workbench.scheduled_runs,
                    self.scheduled_create_open,
                    self.settings_error
                        .as_ref()
                        .filter(|(tab, _)| *tab == SettingsTab::Automation)
                        .map(|(_, message)| message.as_str()),
                    toggle_form,
                    &self.settings_inputs,
                    self.settings_actions(weak.clone()),
                    &tokens,
                ))
                .into_any_element()
        });
        // Keep the viewport and composer siblings: the content can change without
        // remounting or moving the bottom dock.
        let mut welcome_starters_below: Option<gpui_kit::AnyElement> = None;
        let conversation = if scheduled.is_some() {
            div().into_any_element()
        } else if session_preview_pending {
            div()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .children(self.loading.then(|| {
                    div()
                        .id("session-loading-indicator")
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .rounded(px(12.))
                        .bg(tokens.surface)
                        .border_1()
                        .border_color(tokens.border_subtle)
                        .px(px(14.))
                        .py(px(10.))
                        .child(
                            div()
                                .flex_none()
                                .child(Icons::clock(15., tokens.accent))
                                .with_animation(
                                    "cold-preview-clock",
                                    crate::motion::generation_wait_cycle(),
                                    |icon, phase| {
                                        icon.opacity(crate::motion::generation_dot_opacity(
                                            phase, 0,
                                        ))
                                    },
                                ),
                        )
                        .child(
                            Label::new(t(locale, TextKey::LoadingConversation))
                                .id("session-loading-label")
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.text_secondary),
                        )
                        .with_animation(
                            crate::motion::scoped_id(
                                "session-preview-indicator",
                                self.session_preview_serial,
                            ),
                            crate::motion::enter(crate::motion::FAST_MS),
                            |el, p| el.opacity(p),
                        )
                }))
                .into_any_element()
        } else if is_empty_welcome {
            let wide_starters =
                crate::theme::conversation_content_width(tokens.column_width, tokens.reading_width)
                    >= 620.;
            let allow_starters = height >= if wide_starters { 470. } else { 540. };
            let can_insert = draft_text.trim().is_empty();
            let content_padding = crate::theme::conversation_content_gutter(tokens.column_width)
                + crate::theme::CHAT_SCROLL_GUTTER;
            let has_any_project =
                self.workbench.active_meta().is_some() || !self.workbench.projects.is_empty();

            if allow_starters {
                let mut chips = div()
                    .id("welcome-starters")
                    .w_full()
                    .max_w(px(crate::theme::conversation_content_cap(
                        tokens.column_width,
                        tokens.reading_width,
                    )))
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .when(!tokens.is_mist(), |chips| chips.justify_center())
                    .gap(px(8.0));
                let prompts = if mist && locale == Locale::ZhCn {
                    [
                        "解释这个代码库的结构",
                        "运行测试并修复失败项",
                        "审查当前改动",
                    ]
                } else {
                    welcome_suggestions_for_locale(locale)
                };
                for (idx, prompt) in prompts.into_iter().enumerate() {
                    let fill_h = weak.clone();
                    let mark = match idx {
                        0 => Icons::folder(13., tokens.text_muted),
                        1 => Icons::check(13., tokens.text_muted),
                        _ => Icons::branch(13., tokens.text_muted),
                    };
                    let hover_bg = tokens.hover;
                    let is_steel = tokens.is_steel();
                    let steel_hover_border = tokens.accent;
                    let chip: gpui_kit::AnyElement = {
                        let base = div()
                            .relative()
                            .rounded(px(if is_steel { 12. } else { 999. }))
                            .when(!mist, |chip| chip.border_1())
                            .border_color(if is_steel {
                                tokens.border
                            } else {
                                tokens.border_subtle.opacity(0.85)
                            })
                            .bg(if is_steel {
                                tokens.surface
                            } else if mist {
                                tokens.user_bubble
                            } else {
                                tokens.surface.opacity(0.55)
                            })
                            .hover(move |s| {
                                if is_steel {
                                    s.bg(hover_bg).border_color(steel_hover_border)
                                } else {
                                    s.bg(hover_bg)
                                }
                            })
                            .child(
                                crate::views::controls::action_button(
                                    window.last_input_was_keyboard(),
                                    ("welcome-starter", idx),
                                )
                                .ghost()
                                .tab_stop(true)
                                .accessibility_label(prompt)
                                .tooltip(if can_insert {
                                    t(locale, TextKey::WelcomeInsertDraft)
                                } else {
                                    t(locale, TextKey::WelcomeDraftInProgress)
                                })
                                .disabled(!can_insert)
                                .h(px(if is_steel {
                                    44.
                                } else if mist {
                                    32.
                                } else {
                                    30.
                                }))
                                .px(px(if is_steel {
                                    16.
                                } else if mist {
                                    14.
                                } else {
                                    12.
                                }))
                                .rounded(px(if is_steel { 12. } else { 999. }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .children((!mist).then_some(mark))
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_size(tokens.ui_text(if mist {
                                                    12.5
                                                } else {
                                                    TEXT_SMALL_PX
                                                }))
                                                .text_color(tokens.text_secondary)
                                                .child(prompt),
                                        ),
                                )
                                .on_click(move |_, window, cx| {
                                    let _ = fill_h.update(cx, |app, cx| {
                                        app.fill_suggestion(prompt, window, cx);
                                    });
                                }),
                            );
                        if cx.reduce_motion() {
                            base.into_any_element()
                        } else {
                            let delay = (idx as f32 * 0.14).min(0.42);
                            base.with_animation(
                                gpui_kit::ElementId::Name(
                                    format!("welcome-starter-in-{}-{idx}", self.session_epoch)
                                        .into(),
                                ),
                                gpui_kit::Animation::new(std::time::Duration::from_millis(340)),
                                move |el, p| {
                                    let local = ((p - delay) / (1.0 - delay)).clamp(0.0, 1.0);
                                    let inv = 1.0 - local;
                                    let eased = 1.0 - inv * inv * inv;
                                    el.top(px(crate::motion::slide_up(eased, 12.0)))
                                        .opacity(crate::motion::disclosure_opacity(eased))
                                },
                            )
                            .into_any_element()
                        }
                    };
                    chips = chips.child(chip);
                }
                let recents = tokens
                    .is_mist()
                    .then(|| {
                        let room = welcome_spacer - 44.;
                        let open = weak.clone();
                        crate::views::home::render_recents(
                            locale,
                            &self.workbench,
                            self.home_recents.sync(&self.workbench),
                            crate::views::home::rows_that_fit(room),
                            Rc::new(move |id, _, cx| {
                                let _ = open.update(cx, |app, cx| app.select_session(id, cx));
                            }),
                            &tokens,
                            window.last_input_was_keyboard(),
                        )
                    })
                    .flatten();
                welcome_starters_below = Some(
                    div()
                        .w_full()
                        .px(px(content_padding))
                        .pt(px(12.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .child(chips)
                        .children(recents.map(|list| {
                            div()
                                .w_full()
                                .max_w(px(crate::theme::conversation_content_cap(
                                    tokens.column_width,
                                    tokens.reading_width,
                                )))
                                .child(list)
                        }))
                        .into_any_element(),
                );
            }

            let workspace_chip = (has_any_project && !mist).then(|| {
                div()
                    .id("welcome-workspace-pill")
                    .min_w(px(0.))
                    .max_w(px(320.))
                    .h(px(26.))
                    .px(px(11.))
                    .rounded_full()
                    .bg(tokens.surface.opacity(0.65))
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(Icons::folder(12., tokens.text_muted))
                    .child(
                        div()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(tokens.text_secondary)
                            .child(workspace_name.clone()),
                    )
                    .into_any_element()
            });

            div()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .w_full()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_end()
                        .px(px(content_padding))
                        .pb(px(if height >= 570. && !mist { 26. } else { 16. }))
                        .child(
                            div()
                                .id("welcome-workspace")
                                .w_full()
                                .max_w(px(crate::theme::conversation_content_cap(
                                    tokens.column_width,
                                    tokens.reading_width,
                                )))
                                .flex()
                                .flex_col()
                                .when(tokens.is_mist(), |hero| hero.items_start())
                                .when(!tokens.is_mist(), |hero| hero.items_center())
                                .gap(px(12.))
                                .children((!tokens.is_mist()).then(|| {
                                    if tokens.is_steel() {
                                        div()
                                            .flex()
                                            .flex_none()
                                            .items_center()
                                            .justify_center()
                                            .size(px(56.))
                                            .rounded(px(15.))
                                            .shadow(tokens.shadow_card())
                                            .child(Icons::brand_mark(56.))
                                    } else {
                                        div()
                                            .flex()
                                            .flex_none()
                                            .items_center()
                                            .justify_center()
                                            .size(px(40.))
                                            .rounded(px(12.))
                                            .bg(tokens.accent_tint)
                                            .border_1()
                                            .border_color(tokens.accent.opacity(0.24))
                                            .shadow(tokens.shadow_card())
                                            .child(Icons::sparkles(20., tokens.accent))
                                    }
                                }))
                                .child(
                                    Label::new(t(locale, TextKey::WelcomeTitle))
                                        .id("welcome-title")
                                        .text_center()
                                        .when(mist, |title| title.line_height(px(36.)))
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .text_size(tokens.ui_text(if wide_starters {
                                            TEXT_WELCOME_PX + 4.
                                        } else {
                                            TEXT_WELCOME_PX
                                        }))
                                        .text_color(tokens.text_primary),
                                )
                                .children(workspace_chip),
                        ),
                )
                .relative()
                .with_animation(
                    crate::motion::scoped_id("welcome-in", self.session_epoch),
                    crate::motion::enter(crate::motion::SLOW_MS),
                    |el, p| {
                        el.top(px(crate::motion::slide_up(p, 16.0)))
                            .opacity(crate::motion::disclosure_opacity(p))
                    },
                )
                .into_any_element()
        } else {
            let image_h = weak.clone();
            let turn_h = weak.clone();
            let toggle_card_handle = weak.clone();
            let failure_handle = weak.clone();
            let toggle_group_handle = weak.clone();
            let copy_code_handle = weak.clone();
            let open_timeline_handle = weak.clone();
            let open_transcript_link = weak.clone();
            let open_artifact_link = weak.clone();
            let context_artifact_link = weak.clone();
            let context_web_link = weak.clone();
            let mermaid_handle = weak.clone();
            let inspect_sub_handle = weak.clone();
            let timeline_session = self.workbench.active_session_id.clone();
            let card_session = timeline_session.clone();
            let failure_session = timeline_session.clone();
            let timeline_epoch = self.timeline_epoch;
            let click_items = items.clone();
            let (
                disclosures,
                process_search_reveal,
                turn_presentation,
                turn_started_at,
                fresh_sent_item_id,
                fresh_sealed_item_id,
                fresh_item_ids,
            ) = {
                let now = std::time::Instant::now();
                self.workbench
                    .active_state()
                    .map(|s| {
                        (
                            s.process_disclosures.clone(),
                            s.process_search_reveal,
                            s.turn_presentation.clone(),
                            s.turn_started_at,
                            s.fresh_sent_item_id(now),
                            s.fresh_sealed_item_id(now),
                            s.fresh_item_ids(now),
                        )
                    })
                    .unwrap_or_default()
            };
            let generated_preview_owner = self.workbench.active_session_id.clone();
            let live_activity = self
                .workbench
                .active_state()
                .and_then(crate::state::visible_live_activity);
            let ask_card = active_state.and_then(|s| s.active_ask_form()).map(|form| {
                let session = self.workbench.active_session_id.clone();
                let key = SharedString::from(format!("ask-dock-{:?}-{}", session, form.call_id));
                let view = weak.clone();
                let submit_owner = weak.clone();
                let call_id = form.call_id.clone();
                window.use_keyed_state(key, cx, move |window, cx| {
                    ask_card::AskChoiceDock::new(
                        form,
                        Rc::new(move |cx| {
                            if let Some(app) = view.upgrade() {
                                let wb = &app.read(cx).workbench;
                                let mut tokens = ThemeTokens::for_mode(wb.theme_mode);
                                tokens.reading_width = wb
                                    .settings
                                    .reading_width
                                    .map(f32::from)
                                    .unwrap_or(crate::theme::CONTENT_MAX_WIDTH)
                                    .clamp(480., 1400.);
                                tokens.column_width = app.read(cx).layout.column();
                                tokens.ui_font_scale =
                                    AppearanceTypography::from_settings(&wb.settings).interface;
                                (wb.locale, tokens)
                            } else {
                                (Locale::En, ThemeTokens::for_mode(UiThemeMode::PiDark))
                            }
                        }),
                        Rc::new(move |text, cx| {
                            submit_owner
                                .update(cx, |app, cx| {
                                    let Some(id) = session.as_ref() else {
                                        return false;
                                    };
                                    let Some(bridge) = app.bridge.as_ref() else {
                                        return false;
                                    };
                                    if app.startup_error.is_some()
                                        || app.failed_session_previews.contains(id)
                                        || !app.workbench.submit_ask_answer(
                                            id,
                                            &call_id,
                                            &text,
                                            |cmd| bridge.send(cmd).is_ok(),
                                        )
                                    {
                                        return false;
                                    }
                                    app.sync_scroller(APPENDED, cx);
                                    app.scroller
                                        .update(cx, |scroller, cx| scroller.scroll_to_end(cx));
                                    cx.notify();
                                    true
                                })
                                .unwrap_or(false)
                        }),
                        window,
                        cx,
                    )
                })
            });

            let timeline = crate::views::timeline::render(
                self.workbench.locale,
                model.clone(),
                self.workbench.font_scale,
                typography,
                self.workbench.settings.reply_font_family.clone(),
                self.workbench.settings.code_font_family.clone(),
                self.workbench.show_thinking,
                items,
                self.highlighted_block,
                self.scroller.clone(),
                self.workbench.copied_code_key.clone(),
                disclosures,
                process_search_reveal,
                self.workbench
                    .settings
                    .auto_collapse_thinking
                    .unwrap_or(true),
                self.workbench.settings.transcript_command_first,
                self.workbench.settings.dialogue_display,
                cfg!(windows)
                    && self
                        .workbench
                        .settings
                        .transcript_links_embedded
                        .unwrap_or(false),
                move |url, window, cx| {
                    let _ = open_transcript_link.update(cx, |app, cx| {
                        let parent = window_parent_hwnd(window);
                        app.navigate_browser(&url, parent, cx);
                    });
                },
                self.workbench.active_workspace_path(),
                self.workbench.workspace_tree_files_arc(),
                move |rel_path: String, line: Option<u32>, _window: &mut Window, cx: &mut App| {
                    let _ = open_artifact_link.update(cx, |app, cx| {
                        app.open_artifact_in_right_drawer(&rel_path, line, cx);
                    });
                },
                move |rel_path: String,
                      line: Option<u32>,
                      pos: gpui_kit::Point<gpui_kit::Pixels>,
                      _window: &mut Window,
                      cx: &mut App| {
                    let _ = context_artifact_link.update(cx, |app, cx| {
                        app.workbench.close_transient_overlays();
                        app.workbench.file_link_menu = Some(crate::state::FileLinkContextMenu {
                            rel_path,
                            line,
                            position: (f32::from(pos.x), f32::from(pos.y)),
                        });
                        cx.notify();
                    });
                },
                move |url: String,
                      pos: gpui_kit::Point<gpui_kit::Pixels>,
                      _window: &mut Window,
                      cx: &mut App| {
                    let _ = context_web_link.update(cx, |app, cx| {
                        app.workbench.close_transient_overlays();
                        app.workbench.web_link_menu = Some(crate::state::WebLinkContextMenu {
                            url,
                            position: (f32::from(pos.x), f32::from(pos.y)),
                        });
                        cx.notify();
                    });
                },
                turn_presentation,
                self.workbench
                    .active_state()
                    .and_then(|s| s.retry_status.clone()),
                turn_started_at,
                (if layout.overlay {
                    width
                } else {
                    width - left - right
                }) - pane_left
                    - pane_right,
                self.workbench
                    .active_state()
                    .map_or(quench_core::AgentState::Idle, |state| state.agent_state),
                self.failure_controls(),
                move |id, action, window, cx| {
                    let _ = failure_handle.update(cx, |app, cx| {
                        if app.workbench.active_session_id == failure_session
                            && app.timeline_epoch == timeline_epoch
                        {
                            app.on_turn_failure(id, action, window, cx);
                        }
                    });
                },
                show_context_pill.then_some((
                    active_state.map_or(self.workbench.active_context_window_tokens, |s| {
                        s.context_window_tokens
                    }),
                    self.workbench
                        .settings
                        .context_usage_remaining
                        .unwrap_or(false),
                )),
                live_activity,
                move |url, cx| {
                    let _ = image_h.update(cx, |app, cx| {
                        app.workbench.lightbox_image = Some(url);
                        cx.notify();
                    });
                },
                move |target, action, cx| {
                    let _ = turn_h.update(cx, |app, cx| {
                        if app.workbench.active_worker_parent().is_none()
                            && let Some(session_id) = app.workbench.active_session_id.clone()
                            && app.workbench.active_state().is_some_and(|s| !s.is_busy())
                            && !app.turn_action_inflight.contains(&session_id)
                        {
                            match target {
                                crate::views::timeline::TurnActionTarget::Turn(turn) => {
                                    if action == crate::bridge::TurnAction::Edit {
                                        if let Some(sid) = app.workbench.open_rewind_prompt(turn) {
                                            app.dispatch(
                                                BridgeCommand::LoadTurnSnapshots {
                                                    session_id: sid,
                                                },
                                                cx,
                                            );
                                            cx.notify();
                                        }
                                    } else if action == crate::bridge::TurnAction::Regenerate {
                                        let has_images = app
                                            .workbench
                                            .active_state()
                                            .and_then(|state| {
                                                state
                                                    .items
                                                    .iter()
                                                    .filter_map(|item| {
                                                        match item {
                                                        crate::state::TimelineItem::UserMessage {
                                                            images,
                                                            ..
                                                        } => Some(!images.is_empty()),
                                                        _ => None,
                                                    }
                                                    })
                                                    .nth(turn)
                                            })
                                            .unwrap_or(false);
                                        if has_images && !app.active_profile_accepts_images() {
                                            app.notify_error(TextKey::AttachImageUnsupported, cx);
                                            return;
                                        }
                                        if let Some(sid) =
                                            app.workbench.open_regenerate_prompt(turn)
                                        {
                                            let needs_confirm =
                                                app.workbench.pending_rewind.as_ref().is_some_and(
                                                    |p| {
                                                        p.turns_removed > 1
                                                            || !app
                                                                .workbench
                                                                .rewind_affected_files(p)
                                                                .is_empty()
                                                    },
                                                );
                                            if needs_confirm {
                                                app.dispatch(
                                                    BridgeCommand::LoadTurnSnapshots {
                                                        session_id: sid,
                                                    },
                                                    cx,
                                                );
                                            } else {
                                                if !app
                                                    .turn_action_inflight
                                                    .insert(session_id.clone())
                                                {
                                                    return;
                                                }
                                                app.workbench.close_rewind_prompt();
                                                app.dispatch(
                                                    BridgeCommand::RewindTurn {
                                                        session_id,
                                                        retry_ticket: None,
                                                        expected_failure_turn: None,
                                                        turn,
                                                        rollback_files: false,
                                                        restore_draft: false,
                                                        resend: true,
                                                        user_entry: false,
                                                    },
                                                    cx,
                                                );
                                            }
                                            cx.notify();
                                        }
                                    } else {
                                        app.turn_action_inflight.insert(session_id.clone());
                                        app.dispatch(
                                            BridgeCommand::ForkTurn {
                                                session_id,
                                                turn,
                                                action,
                                            },
                                            cx,
                                        );
                                    }
                                }
                                crate::views::timeline::TurnActionTarget::UserEntry(entry) => {
                                    if action == crate::bridge::TurnAction::Edit {
                                        if let Some(sid) =
                                            app.workbench.open_user_entry_rewind_prompt(entry)
                                        {
                                            app.dispatch(
                                                BridgeCommand::LoadTurnSnapshots {
                                                    session_id: sid,
                                                },
                                                cx,
                                            );
                                            cx.notify();
                                        }
                                    } else if action == crate::bridge::TurnAction::Regenerate {
                                        let has_images = app
                                            .workbench
                                            .active_state()
                                            .and_then(|state| {
                                                state
                                                    .items
                                                    .iter()
                                                    .filter_map(|item| {
                                                        match item {
                                                        crate::state::TimelineItem::UserMessage {
                                                            images,
                                                            ..
                                                        }
                                                        | crate::state::TimelineItem::Supplement {
                                                            images,
                                                            ..
                                                        } => Some(!images.is_empty()),
                                                        _ => None,
                                                    }
                                                    })
                                                    .nth(entry)
                                            })
                                            .unwrap_or(false);
                                        if has_images && !app.active_profile_accepts_images() {
                                            app.notify_error(TextKey::AttachImageUnsupported, cx);
                                            return;
                                        }
                                        if let Some(sid) =
                                            app.workbench.open_user_entry_regenerate_prompt(entry)
                                        {
                                            let needs_confirm =
                                                app.workbench.pending_rewind.as_ref().is_some_and(
                                                    |p| {
                                                        p.turns_removed > 1
                                                            || !app
                                                                .workbench
                                                                .rewind_affected_files(p)
                                                                .is_empty()
                                                    },
                                                );
                                            if needs_confirm {
                                                app.dispatch(
                                                    BridgeCommand::LoadTurnSnapshots {
                                                        session_id: sid,
                                                    },
                                                    cx,
                                                );
                                            } else {
                                                if !app
                                                    .turn_action_inflight
                                                    .insert(session_id.clone())
                                                {
                                                    return;
                                                }
                                                app.workbench.close_rewind_prompt();
                                                app.dispatch(
                                                    BridgeCommand::RewindTurn {
                                                        session_id,
                                                        retry_ticket: None,
                                                        expected_failure_turn: None,
                                                        turn: entry,
                                                        rollback_files: false,
                                                        restore_draft: false,
                                                        resend: true,
                                                        user_entry: true,
                                                    },
                                                    cx,
                                                );
                                            }
                                            cx.notify();
                                        }
                                    } else {
                                        app.turn_action_inflight.insert(session_id.clone());
                                        app.dispatch(
                                            BridgeCommand::ForkUserEntry {
                                                session_id,
                                                entry,
                                                action,
                                            },
                                            cx,
                                        );
                                    }
                                }
                            }
                        }
                    });
                },
                move |index: usize, _window: &mut Window, cx: &mut App| {
                    let _ = toggle_card_handle.update(cx, |app, cx| {
                        if app.timeline_epoch != timeline_epoch
                            || app.workbench.active_session_id != card_session
                        {
                            return;
                        }
                        let expected = click_items.get(index);
                        let key = app
                            .workbench
                            .active_state()
                            .and_then(|state| state.items.get(index))
                            .filter(|current| expected.is_some_and(|old| old.id() == current.id()))
                            .and_then(timeline_toggle_key);
                        if let Some(key) = key {
                            app.toggle_timeline_item(index, key, cx);
                        }
                    });
                },
                move |block, key: crate::state::ProcessDisclosure, open: bool, cx: &mut App| {
                    let _ = toggle_group_handle.update(cx, |app, cx| {
                        if app.workbench.active_session_id != timeline_session
                            || app.timeline_epoch != timeline_epoch
                        {
                            return;
                        }
                        let follow_live = app.workbench.settings.dialogue_display.follow_live_items;
                        if let Some(state) = app.workbench.active_state_mut() {
                            if !state.disclosure_belongs_to_block(block, key) {
                                return;
                            }
                            state.set_process_disclosure_with_follow_live(key, open, follow_live);
                        }
                        let wanted = app
                            .workbench
                            .active_state()
                            .map(|s| {
                                s.items.blocks().len()
                                    + usize::from(crate::state::visible_live_activity(s).is_some())
                            })
                            .unwrap_or(0);
                        app.scroller.update(cx, |scroller, cx| {
                            if scroller.item_count() != wanted {
                                scroller.update_tail(wanted, cx);
                            }
                            scroller.remeasure_anchored_range(block..block + 1, cx);
                        });
                        cx.notify();
                    });
                },
                move |text: String, cx: &mut App| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                },
                move |key: String, cx: &mut App| {
                    let _ = copy_code_handle.update(cx, |app, cx| {
                        app.on_code_copied(key, cx);
                    });
                },
                move |lang: String, src: String, _window: &mut Window, cx: &mut App| {
                    let _ = mermaid_handle.update(cx, |app, cx| {
                        app.dispatch(
                            BridgeCommand::OpenGenerativePreview {
                                owner: generated_preview_owner.clone(),
                                lang,
                                snippet: src,
                            },
                            cx,
                        );
                    });
                },
                move |_window: &mut Window, cx: &mut App| {
                    let _ = inspect_sub_handle.update(cx, |app, cx| {
                        let was_open = app.workbench.drawer_open;
                        app.workbench.open_drawer(WorkDrawerTab::Subagents);
                        app.save_drawer_visibility_change(was_open, cx);
                        if let Some(s) = app.workbench.active_state_mut() {
                            s.selected_work_run = None;
                        }
                        app.workbench.pending_legacy_worker = None;
                        app.workbench.inspected_worker = None;
                        cx.notify();
                    });
                },
                move |path: String, line: Option<u32>, _window: &mut Window, cx: &mut App| {
                    let _ = open_timeline_handle.update(cx, |app, cx| {
                        app.open_in_editor(&path, line, cx);
                    });
                },
                self.timeline_epoch,
                fresh_sent_item_id,
                fresh_sealed_item_id,
                fresh_item_ids,
                &tokens,
                &gpui_theme,
                window,
                cx,
            );

            let approval = approval_frame.as_ref().map(|frame| {
                let approve_handle = weak.clone();
                let reject_handle = weak.clone();
                let cancel_handle = weak.clone();
                let session_handle = weak.clone();
                let open_handle = weak.clone();
                let approve_scope = frame.scope.clone();
                let reject_scope = frame.scope.clone();
                let cancel_scope = frame.scope.clone();
                let session_scope = frame.scope.clone();
                let open_scope = frame.scope.clone();
                crate::views::approval::render(
                    self.workbench.locale,
                    &frame.request,
                    self.reason_input.clone(),
                    frame,
                    move |window: &mut Window, cx: &mut App| {
                        let _ = approve_handle.update(cx, |app, cx| {
                            if app.approval_scope_is_current(&approve_scope) {
                                app.approve(window, cx);
                            }
                        });
                    },
                    move |window: &mut Window, cx: &mut App| {
                        let _ = reject_handle.update(cx, |app, cx| {
                            if app.approval_scope_is_current(&reject_scope) {
                                app.reject(window, cx);
                            }
                        });
                    },
                    move |window: &mut Window, cx: &mut App| {
                        let _ = session_handle.update(cx, |app, cx| {
                            if app.approval_scope_is_current(&session_scope) {
                                app.approve_for_session(window, cx);
                            }
                        });
                    },
                    move |_window: &mut Window, cx: &mut App| {
                        let _ = cancel_handle.update(cx, |app, cx| {
                            if app.approval_scope_is_current(&cancel_scope) {
                                app.request_cancel(cx);
                            }
                        });
                    },
                    move |path: String, line: Option<u32>, _window: &mut Window, cx: &mut App| {
                        let _ = open_handle.update(cx, |app, cx| {
                            if app.approval_scope_is_current(&open_scope) {
                                app.open_in_editor(&path, line, cx);
                            }
                        });
                    },
                    &tokens,
                    &gpui_theme,
                )
            });

            let goal_bar = (self.workbench.agent_mode == AgentMode::Goal).then(|| {
                let exit_h = weak.clone();
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .w_full()
                    .px(px(crate::theme::conversation_content_gutter(
                        tokens.column_width,
                    ) + crate::theme::CHAT_SCROLL_GUTTER))
                    .pt(px(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .w_full()
                            .max_w(px(crate::theme::conversation_content_cap(
                                tokens.column_width,
                                tokens.reading_width,
                            )))
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded(px(crate::theme::ITEM_RADIUS))
                            .bg(tokens.tile)
                            .border_1()
                            .border_color(tokens.accent.opacity(0.4))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(Icons::target(13.0, tokens.accent))
                                    .child(
                                        Label::new(t(locale, TextKey::GoalActiveBanner))
                                            .id("goal-active-banner")
                                            .text_size(px(TEXT_SMALL_PX))
                                            .text_color(tokens.text_primary),
                                    ),
                            )
                            .child(
                                Button::new("goal-exit-btn")
                                    .disabled(self.composer_controls_blocked())
                                    .label(t(locale, TextKey::GoalSwitchToAgent))
                                    .xsmall()
                                    .outline()
                                    .on_click(move |_, _window, cx| {
                                        let _ = exit_h.update(cx, |app, cx| {
                                            app.choose_agent_mode(AgentMode::Agent, cx);
                                        });
                                    }),
                            )
                            .relative()
                            .with_animation("goal-banner-in", crate::motion::pop_in(), |el, p| {
                                el.top(px(crate::motion::slide_down(p, 4.0)))
                                    .opacity(crate::motion::settle_opacity(p))
                            }),
                    )
            });

            let plan_ready = if pending.is_none() && ask_card.is_none() {
                active_state.and_then(|s| s.plan_ready_for_execution(self.workbench.agent_mode))
            } else {
                None
            };
            let plan_bar = plan_ready.map(|_plan_text| {
                let exec_h = weak.clone();
                let refine_h = weak.clone();
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .justify_center()
                    .w_full()
                    .px(px(crate::theme::conversation_content_gutter(
                        tokens.column_width,
                    ) + crate::theme::CHAT_SCROLL_GUTTER))
                    .pb(px(6.0))
                    .child(
                        div()
                            .id("plan-approval-bar")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .w_full()
                            .max_w(px(crate::theme::conversation_content_cap(
                                tokens.column_width,
                                tokens.reading_width,
                            )))
                            .px(px(14.0))
                            .py(px(8.0))
                            .rounded(px(crate::theme::CARD_RADIUS))
                            .bg(tokens.surface)
                            .border_1()
                            .border_color(tokens.accent.opacity(0.5))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(Icons::compass(14.0, tokens.accent))
                                    .child(
                                        Label::new(t(locale, TextKey::PlanReadyBanner))
                                            .id("plan-ready-label")
                                            .text_size(px(TEXT_SMALL_PX))
                                            .text_color(tokens.text_primary),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        Button::new("plan-refine-btn")
                                            .label(t(locale, TextKey::PlanEditInComposer))
                                            .xsmall()
                                            .outline()
                                            .on_click(move |_, window, cx| {
                                                let _ = refine_h.update(cx, |app, cx| {
                                                    app.textarea.update(cx, |s, cx| {
                                                        s.focus(window, cx);
                                                    });
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("plan-execute-now-btn")
                                            .disabled(self.composer_controls_blocked())
                                            .icon(Icons::play(11.0, tokens.accent_fg))
                                            .label(t(locale, TextKey::PlanExecuteNow))
                                            .xsmall()
                                            .primary()
                                            .on_click(move |_, _window, cx| {
                                                let _ = exec_h.update(cx, |app, cx| {
                                                    if app.composer_controls_blocked() {
                                                        return;
                                                    }
                                                    app.choose_agent_mode(AgentMode::Agent, cx);
                                                    if app.workbench.execution_save_pending() {
                                                        app.execute_plan_after_save =
                                                            app.workbench.active_session_id.clone();
                                                    }
                                                });
                                            }),
                                    ),
                            )
                            .relative()
                            .with_animation(
                                "plan-approval-bar-in",
                                crate::motion::surface_in(),
                                |el, p| {
                                    el.top(px(crate::motion::slide_up(p, 5.0)))
                                        .opacity(crate::motion::settle_opacity(p))
                                },
                            ),
                    )
            });

            let transcript = div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .child(timeline)
                // A paint-only canvas cannot capture pointer/focus. The restored
                // reading position is visible immediately under the brief veil;
                // neither the list's geometry nor the composer animates.
                .child(
                    gpui_kit::canvas(|_, _, _| {}, |_, _, _, _| {})
                        .absolute()
                        .inset_0()
                        .with_animation(
                            crate::motion::scoped_id("session-ready-veil", self.session_epoch),
                            crate::motion::surface_in(),
                            move |surface, t| surface.bg(tokens.canvas.opacity(0.48 * (1. - t))),
                        ),
                );
            div()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .flex()
                .flex_col()
                .children((!worker_transcript).then_some(goal_bar).flatten())
                .child(transcript)
                .children((!worker_transcript).then_some(approval).flatten())
                .children((!worker_transcript).then_some(ask_card).flatten())
                .children((!worker_transcript).then_some(plan_bar).flatten())
                .children(todo_strip)
                .into_any_element()
        };
        let main_area = scheduled.unwrap_or_else(|| {
            div()
                .id("conversation-shell")
                .relative()
                .flex_1()
                .min_w(px(0.))
                .min_h(px(0.))
                .w_full()
                .flex()
                .flex_col()
                .child(conversation)
                .children(if worker_transcript {
                    None
                } else {
                    self.render_task_dock(weak.clone(), &tokens, window, cx)
                })
                .child(composer)
                .children(context_popover)
                .when(composer_bottom_spacer > 0.5, |shell| {
                    let target_spacer = welcome_spacer.max(1.0);
                    let chips_opacity = (composer_bottom_spacer / target_spacer).clamp(0.0, 1.0);
                    shell.child(
                        div()
                            .id("composer-welcome-bottom-spacer")
                            .flex_none()
                            .w_full()
                            .h(px(composer_bottom_spacer))
                            .overflow_hidden()
                            .children(
                                welcome_starters_below
                                    .map(|el| div().w_full().opacity(chips_opacity).child(el)),
                            ),
                    )
                })
                .into_any_element()
        });

        let overlay_active = layout.overlay && (sidebar.is_some() || worktree_panel.is_some());
        let overlay_scrim = overlay_active.then(|| {
            let dismiss = weak.clone();
            div()
                .id("overlay-pane-scrim")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(tokens
                    .scrim
                    .opacity(self.left_dock.fraction().max(self.right_dock.fraction())))
                .when(target_layout.overlay, |scrim| {
                    scrim
                        .occlude()
                        .on_scroll(|_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Left, move |_, _window, cx| {
                            cx.stop_propagation();
                            let _ = dismiss.update(cx, |app, cx| {
                                if app.workbench.drawer_open {
                                    app.workbench.close_drawer();
                                } else if !app.workbench.sidebar_collapsed {
                                    app.workbench.toggle_sidebar();
                                }
                                app.workbench
                                    .record_active_session_drawer_layout(app.layout.width);
                                app.persist_layout(cx);
                                cx.notify();
                            });
                        })
                })
        });
        let mut sidebar = sidebar.map(|rail| {
            let shell = div()
                .flex_none()
                .w(px(left))
                .h_full()
                .overflow_hidden()
                .bg(tokens.workbench_rail())
                .when(mist, |shell| {
                    shell.pt(px(crate::views::mist::SIDEBAR_CAPTION))
                })
                .child(rail);
            if layout.overlay {
                shell
                    .absolute()
                    .left_0()
                    .top_0()
                    .shadow(tokens.shadow_dialog())
                    .occlude()
            } else {
                shell
            }
        });
        let sidebar_resize_handle = (sidebar_visible && !layout.overlay).then(|| {
            let drag_h = weak.clone();
            let dragging = self.dragging_pane == Some(ResizePane::Sidebar);
            let hover_bar = tokens.accent.opacity(0.45);
            div()
                .id("sidebar-resize-handle")
                .flex_none()
                .w(px(4.0))
                .h_full()
                .ml(px(-2.0))
                .mr(px(-2.0))
                .cursor_col_resize()
                .when(dragging, |s| s.bg(tokens.accent.opacity(0.65)))
                .hover(move |s| s.bg(hover_bar))
                .on_mouse_down(MouseButton::Left, move |_, _window, cx| {
                    let _ = drag_h.update(cx, |app, cx| {
                        app.dragging_pane = Some(ResizePane::Sidebar);
                        cx.notify();
                    });
                })
        });

        let drawer_resize_handle = (worktree_panel.is_some()
            && !layout.overlay
            && !self.workbench.drawer_is_maximized()
            && !self.pane_motion.focus_transitioning())
        .then(|| {
            let drag_h = weak.clone();
            let dragging = self.dragging_pane == Some(ResizePane::Drawer);
            let hover_bar = tokens.accent.opacity(0.45);
            div()
                .id("drawer-resize-handle")
                .debug_selector(|| "drawer-resize-handle".into())
                .absolute()
                .left_0()
                .top_0()
                .w(px(self.drawer_grip_width()))
                .h_full()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .cursor_col_resize()
                .group("drawer-resize-grip")
                .on_mouse_down(MouseButton::Left, move |event, _window, cx| {
                    cx.stop_propagation();
                    let _ = drag_h.update(cx, |app, cx| {
                        if event.click_count == 2 {
                            app.dragging_pane = None;
                            app.workbench.set_drawer_width_for_viewport(
                                crate::theme::DRAWER_WIDTH,
                                app.layout.width,
                            );
                            app.set_browser_mouse_passthrough(false, cx);
                            app.persist_layout(cx);
                            cx.notify();
                            return;
                        }
                        app.drawer_grab_inset = f32::from(event.position.x)
                            - app.rail_width
                            - (app.layout.width - app.layout.right);
                        app.scroller.read(cx).begin_divider_drag();
                        app.dragging_pane = Some(ResizePane::Drawer);
                        app.set_browser_mouse_passthrough(true, cx);
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .w(px(2.0))
                        .h_full()
                        .when(dragging, |s| s.bg(tokens.accent.opacity(0.75)))
                        .group_hover("drawer-resize-grip", move |s| s.bg(hover_bar)),
                )
        });

        let worktree_panel = worktree_panel.map(|panel| {
            let mut panel = Some(panel);
            let shell = div()
                .relative()
                .pl(px(self.drawer_grip_width()))
                .flex_none()
                .w(px(right))
                .h_full()
                .overflow_hidden()
                .bg(tokens.workbench_rail())
                .opacity(self.right_dock.fraction())
                .when(!mist, |shell| {
                    shell.child(panel.take().unwrap_or_else(|| div().into_any_element()))
                })
                .when(mist, |shell| {
                    shell
                        .pt(px(crate::theme::MIST_PANE_GAP))
                        .pr(px(crate::theme::MIST_PANE_GAP))
                        .pb(px(crate::theme::MIST_PANE_GAP))
                        .child(
                            div()
                                .debug_selector(|| "mist-tool-pane".into())
                                .size_full()
                                .pt(px(crate::views::mist::CAPTION_HEIGHT))
                                .rounded(px(crate::theme::MIST_PANE_RADIUS))
                                .overflow_hidden()
                                .bg(tokens.canvas)
                                .shadow(tokens.shadow_pane())
                                .children(panel.take()),
                        )
                })
                .children(drawer_resize_handle);
            if layout.overlay {
                shell
                    .absolute()
                    .right_0()
                    .top_0()
                    .shadow(tokens.shadow_dialog())
                    .occlude()
            } else {
                shell
            }
        });
        let mist_rail = mist.then(|| {
            let state = crate::views::mist::RailState {
                sidebar_collapsed: !sidebar_visible,
                attention: self.workbench.states.values().any(|state| {
                    state.pending_approval.is_some()
                        || state.agent_state == quench_core::AgentState::AwaitingApproval
                }),
                tool: self
                    .workbench
                    .drawer_open
                    .then_some(self.workbench.drawer_tab),
                scheduled: self.workbench.scheduled_page_open,
                settings: self.workbench.settings_open,
                update: crate::views::sidebar::pending_update(locale, &self.workbench),
            };
            let handle = weak.clone();
            crate::views::mist::render_rail(
                locale,
                &state,
                window.last_input_was_keyboard(),
                Rc::new(move |action, window, cx| {
                    let _ = handle.update(cx, |app, cx| app.run_rail_action(action, window, cx));
                }),
                &tokens,
            )
        });
        let mut handles = Vec::new();
        if !self.workbench.drawer_is_maximized()
            && !self.pane_motion.focus_transitioning()
            && layout.column() > tokens.reading_width + 32.
            && !layout.overlay
            && !is_empty_welcome
        {
            let reach =
                crate::theme::conversation_content_width(tokens.column_width, tokens.reading_width)
                    * 0.5
                    + 6.;
            let dragging_reading = self.dragging_pane == Some(ResizePane::Reading);
            let center = layout.center() + (pane_left - pane_right) / 2.;
            for (idx, x) in [center - reach, center + reach].into_iter().enumerate() {
                let drag = weak.clone();
                let tint = tokens.accent.opacity(0.42);
                handles.push(
                    div()
                        .id(("reading-width", idx))
                        .absolute()
                        .left(px(x - 3.))
                        .top_0()
                        .bottom(px(140.))
                        .w(px(6.))
                        .cursor_col_resize()
                        .when(dragging_reading, |s| s.bg(tokens.accent.opacity(0.60)))
                        .hover(move |s| s.bg(tint))
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            let _ = drag.update(cx, |app, cx| {
                                app.dragging_pane = Some(ResizePane::Reading);
                                cx.notify();
                            });
                        }),
                );
            }
        }
        let body_row = div()
            .relative()
            .flex()
            .flex_row()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .children(if layout.overlay { None } else { sidebar.take() })
            .children(sidebar_resize_handle)
            .when(!layout.drawer_maximized, |row| {
                let pane = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .bg(tokens.canvas);
                if tokens.is_mist() {
                    row.child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w(px(0.0))
                            .h_full()
                            .pl(px(pane_left))
                            .pr(px(pane_right))
                            .pt(px(crate::theme::MIST_PANE_GAP))
                            .pb(px(crate::theme::MIST_PANE_GAP))
                            .bg(tokens.window_chrome())
                            .child(
                                pane.debug_selector(|| "mist-conversation-pane".into())
                                    .pt(px(crate::views::mist::CAPTION_HEIGHT))
                                    .rounded(px(crate::theme::MIST_PANE_RADIUS))
                                    .overflow_hidden()
                                    .shadow(tokens.shadow_pane())
                                    .child(main_area),
                            ),
                    )
                } else {
                    row.child(pane.child(main_area))
                }
            })
            .children(handles)
            .children(overlay_scrim)
            .children(sidebar)
            .children(worktree_panel)
            .when(self.dragging_pane == Some(ResizePane::Drawer), |row| {
                // Keep subsequent diagonal moves/releases with the original drag,
                // even above a chat thumb, nested scroll pane, or control.
                let resize = weak.clone();
                let release = weak.clone();
                row.child(
                    div()
                        .id("drawer-drag-shield")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .cursor_col_resize()
                        .on_mouse_move(move |event, window, cx| {
                            cx.stop_propagation();
                            let _ =
                                resize.update(cx, |app, cx| app.resize_pane_at(event, window, cx));
                        })
                        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            let _ = release.update(cx, |app, cx| app.finish_pane_drag(cx));
                        }),
                )
            });

        // Complete the click on a topmost transparent shield, rather than merely
        // reacting to bubbling mouse-down (which children can stop and which can
        // leave mouse-up free to trigger the underlying control).
        let permission_backdrop = (self.workbench.permission_menu_open
            || self.workbench.mode_menu_open
            || self.workbench.model_menu_open)
            .then(|| {
                let close = weak.clone();
                let close_r = weak.clone();
                gpui_kit::deferred(
                    div()
                        .id("composer-permission-backdrop")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_scroll(|_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                            cx.stop_propagation();
                            let _ = close_r.update(cx, |app, cx| {
                                app.workbench.close_all_composer_popovers();
                                app.restore_composer_focus(window, cx);
                                cx.notify();
                            });
                        })
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            let _ = close.update(cx, |app, cx| {
                                app.workbench.close_all_composer_popovers();
                                app.restore_composer_focus(window, cx);
                                cx.notify();
                            });
                        }),
                )
                .with_priority(2)
            });
        let web_link_menu_overlay = self.workbench.web_link_menu.as_ref().map(|menu| {
            let url = menu.url.clone();
            let (raw_x, raw_y) = menu.position;
            let menu_w = 248.0_f32;
            let vp = window.viewport_size();
            let click_pos = gpui_kit::point(px(raw_x), px(raw_y));
            let close_bg = weak.clone();
            let close_bg_r = weak.clone();
            let row_hover = tokens.tile_hover;
            let text_primary = tokens.text_primary;
            let text_muted = tokens.text_muted;
            let accent = tokens.accent;
            let locale = self.workbench.locale;

            type MenuPressFn = Box<dyn Fn(&mut Window, &mut App)>;
            let menu_item = |id: &'static str,
                             icon: gpui_kit::AnyElement,
                             label: &'static str,
                             on_press: MenuPressFn| {
                div()
                    .id(id)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .w_full()
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(row_hover))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        on_press(window, cx);
                    })
                    .child(icon)
                    .child(
                        Label::new(label)
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(text_primary),
                    )
            };

            let display_url: String = if url.chars().count() > 42 {
                let prefix: String = url.chars().take(39).collect();
                format!("{prefix}…")
            } else {
                url.clone()
            };

            let mut card = div()
                .id("web-link-context-menu-card")
                .w(px(menu_w))
                .p(px(5.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .rounded(px(10.0))
                .bg(tokens.surface)
                .border_1()
                .border_color(tokens.border)
                .shadow(tokens.shadow_popover())
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w_full()
                        .px(px(10.0))
                        .py(px(5.0))
                        .mb(px(2.0))
                        .border_b_1()
                        .border_color(tokens.border_subtle)
                        .child(
                            Label::new(display_url)
                                .text_size(tokens.ui_text(crate::theme::TEXT_MICRO_PX))
                                .text_color(text_muted)
                                .truncate(),
                        ),
                );

            // 1. Open in OS default browser.
            {
                let target = url.clone();
                let h = weak.clone();
                card = card.child(menu_item(
                    "wlm-open-external",
                    Icons::globe(13.0, accent).into_any_element(),
                    match locale {
                        Locale::ZhCn => "在默认浏览器中打开",
                        Locale::ZhTw => "在預設瀏覽器中開啟",
                        _ => "Open in default browser",
                    },
                    Box::new(move |_, cx| {
                        let _ = h.update(cx, |app, cx| {
                            app.workbench.web_link_menu = None;
                            cx.notify();
                        });
                        cx.open_url(&target);
                    }),
                ));
            }

            // 2. Open in built-in browser panel (Windows WebView2).
            #[cfg(windows)]
            {
                let target = url.clone();
                let h = weak.clone();
                card = card.child(menu_item(
                    "wlm-open-embedded",
                    Icons::external_link(13.0, text_muted).into_any_element(),
                    match locale {
                        Locale::ZhCn => "在内置浏览器中打开",
                        Locale::ZhTw => "在內建瀏覽器中開啟",
                        _ => "Open in built-in browser",
                    },
                    Box::new(move |window, cx| {
                        let _ = h.update(cx, |app, cx| {
                            app.workbench.web_link_menu = None;
                            let parent = window_parent_hwnd(window);
                            app.navigate_browser(&target, parent, cx);
                        });
                    }),
                ));
            }

            // 3. Copy link.
            {
                let target = url.clone();
                let h = weak.clone();
                let toast_msg = match locale {
                    Locale::ZhCn => "已复制链接",
                    Locale::ZhTw => "已複製連結",
                    _ => "Copied link",
                };
                card = card.child(menu_item(
                    "wlm-copy-url",
                    Icons::copy(13.0, text_muted).into_any_element(),
                    match locale {
                        Locale::ZhCn => "复制链接",
                        Locale::ZhTw => "複製連結",
                        _ => "Copy link",
                    },
                    Box::new(move |_, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(target.clone()));
                        let _ = h.update(cx, |app, cx| {
                            app.workbench.web_link_menu = None;
                            app.show_toast(toast_msg, cx);
                        });
                    }),
                ));
            }

            let menu_anim_id = gpui_kit::ElementId::Name(
                format!("web-link-menu-in-{}-{}", raw_x as i32, raw_y as i32).into(),
            );
            gpui_kit::deferred(
                div()
                    .id("web-link-context-menu-layer")
                    .child(
                        gpui_kit::anchored()
                            .position_mode(gpui_kit::AnchoredPositionMode::Window)
                            .position(gpui_kit::point(px(0.0), px(0.0)))
                            .child(
                                div()
                                    .id("web-link-context-menu-backdrop")
                                    .w(vp.width)
                                    .h(vp.height)
                                    .occlude()
                                    .on_scroll(|_, _, cx| cx.stop_propagation())
                                    .on_mouse_down(MouseButton::Middle, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        cx.stop_propagation();
                                        let _ = close_bg.update(cx, |app, cx| {
                                            app.workbench.web_link_menu = None;
                                            cx.notify();
                                        });
                                    })
                                    .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                                        cx.stop_propagation();
                                        let _ = close_bg_r.update(cx, |app, cx| {
                                            app.workbench.web_link_menu = None;
                                            cx.notify();
                                        });
                                    })
                                    .on_mouse_up(MouseButton::Right, |_, _, cx| {
                                        cx.stop_propagation();
                                    }),
                            ),
                    )
                    .child(
                        gpui_kit::anchored()
                            .position_mode(gpui_kit::AnchoredPositionMode::Window)
                            .position(click_pos)
                            .snap_to_window_with_margin(px(8.0))
                            .child(card.with_animation(
                                menu_anim_id,
                                crate::motion::pop_in(),
                                |el, p| el.opacity(crate::motion::settle_opacity(p)),
                            )),
                    ),
            )
            .with_priority(3)
        });
        let file_link_menu_overlay = self.workbench.file_link_menu.as_ref().map(|menu| {
            let rel_path = menu.rel_path.clone();
            let line = menu.line;
            let (raw_x, raw_y) = menu.position;
            let is_web_previewable =
                crate::views::timeline::is_browser_previewable_artifact(&rel_path);
            let menu_w = 228.0_f32;
            let vp = window.viewport_size();
            let click_pos = gpui_kit::point(px(raw_x), px(raw_y));
            let close_bg = weak.clone();
            let close_bg_r = weak.clone();
            let row_hover = tokens.tile_hover;
            let text_primary = tokens.text_primary;
            let text_muted = tokens.text_muted;
            let accent = tokens.accent;
            let full_path = self.workbench.active_workspace_path().join(&rel_path);
            let full_path_str = full_path.display().to_string();

            let menu_item = |id: &'static str,
                             icon: gpui_kit::AnyElement,
                             label: &'static str,
                             on_press: Box<dyn Fn(&mut App)>| {
                div()
                    .id(id)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .w_full()
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(row_hover))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        on_press(cx);
                    })
                    .child(icon)
                    .child(
                        Label::new(label)
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(text_primary),
                    )
            };

            let mut card = div()
                .id("file-link-context-menu-card")
                .w(px(menu_w))
                .p(px(5.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .rounded(px(10.0))
                .bg(tokens.surface)
                .border_1()
                .border_color(tokens.border)
                .shadow(tokens.shadow_popover())
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w_full()
                        .px(px(10.0))
                        .py(px(5.0))
                        .mb(px(2.0))
                        .border_b_1()
                        .border_color(tokens.border_subtle)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(tokens.ui_text(crate::theme::TEXT_MICRO_PX))
                        .text_color(text_muted)
                        .child(SharedString::from(rel_path.clone())),
                );

            if is_web_previewable && cfg!(windows) {
                let h = weak.clone();
                let p = rel_path.clone();
                card = card.child(menu_item(
                    "flm-preview-browser",
                    Icons::globe(13.0, accent).into_any_element(),
                    match locale {
                        Locale::ZhCn => "在右侧浏览器预览",
                        Locale::ZhTw => "在右側瀏覽器預覽",
                        _ => "Preview in right browser",
                    },
                    Box::new(move |cx| {
                        let _ = h.update(cx, |app, cx| {
                            app.workbench.file_link_menu = None;
                            app.preview_file_in_right_browser(&p, cx);
                        });
                    }),
                ));
            }

            {
                let h = weak.clone();
                let p = rel_path.clone();
                card = card.child(menu_item(
                    "flm-open-right-files",
                    Icons::file(
                        13.0,
                        if is_web_previewable {
                            text_muted
                        } else {
                            accent
                        },
                    )
                    .into_any_element(),
                    match locale {
                        Locale::ZhCn => "在右侧面板打开",
                        Locale::ZhTw => "在右側面板開啟",
                        _ => "Open in right panel",
                    },
                    Box::new(move |cx| {
                        let _ = h.update(cx, |app, cx| {
                            app.workbench.file_link_menu = None;
                            app.workbench.preview_highlight_line = line.map(|l| l as usize);
                            app.open_file_in_right_files_tab(&p, cx);
                        });
                    }),
                ));
            }

            card = card.child(
                div()
                    .w_full()
                    .h(px(1.0))
                    .my(px(2.0))
                    .bg(tokens.border_subtle),
            );

            {
                let h = weak.clone();
                let p = rel_path.clone();
                card = card.child(menu_item(
                    "flm-open-default-app",
                    Icons::external_link(13.0, text_muted).into_any_element(),
                    match locale {
                        Locale::ZhCn => "使用默认应用打开",
                        Locale::ZhTw => "使用預設應用程式開啟",
                        _ => "Open with default app",
                    },
                    Box::new(move |cx| {
                        let _ = h.update(cx, |app, cx| {
                            app.workbench.file_link_menu = None;
                            app.open_file_with_default_app(&p, cx);
                            cx.notify();
                        });
                    }),
                ));
            }

            {
                let h = weak.clone();
                let p = rel_path.clone();
                card = card.child(menu_item(
                    "flm-open-with-app",
                    Icons::settings(13.0, text_muted).into_any_element(),
                    match locale {
                        Locale::ZhCn => "用其他应用打开…",
                        Locale::ZhTw => "使用其他應用程式開啟…",
                        _ => "Open with another app…",
                    },
                    Box::new(move |cx| {
                        let _ = h.update(cx, |app, cx| {
                            app.workbench.file_link_menu = None;
                            app.open_file_with_app_picker(&p, cx);
                            cx.notify();
                        });
                    }),
                ));
            }

            {
                let h = weak.clone();
                let p = rel_path.clone();
                card = card.child(menu_item(
                    "flm-open-editor",
                    Icons::code(13.0, text_muted).into_any_element(),
                    i18n::t(locale, TextKey::OpenInEditor),
                    Box::new(move |cx| {
                        let _ = h.update(cx, |app, cx| {
                            app.workbench.file_link_menu = None;
                            app.open_in_editor(&p, line, cx);
                            cx.notify();
                        });
                    }),
                ));
            }

            {
                let h = weak.clone();
                let p = rel_path.clone();
                card = card.child(menu_item(
                    "flm-reveal-explorer",
                    Icons::folder_open(13.0, text_muted).into_any_element(),
                    match locale {
                        Locale::ZhCn => "在资源管理器中打开",
                        Locale::ZhTw => "在檔案管理員中開啟",
                        _ => "Reveal in File Explorer",
                    },
                    Box::new(move |cx| {
                        let _ = h.update(cx, |app, cx| {
                            app.workbench.file_link_menu = None;
                            app.reveal_file_in_explorer(&p, cx);
                            cx.notify();
                        });
                    }),
                ));
            }

            card = card.child(
                div()
                    .w_full()
                    .h(px(1.0))
                    .my(px(2.0))
                    .bg(tokens.border_subtle),
            );

            {
                let h = weak.clone();
                let p = full_path_str;
                let toast_msg = match locale {
                    Locale::ZhCn => "已复制文件路径",
                    Locale::ZhTw => "已複製檔案路徑",
                    _ => "Copied file path",
                };
                card = card.child(menu_item(
                    "flm-copy-path",
                    Icons::copy(13.0, text_muted).into_any_element(),
                    match locale {
                        Locale::ZhCn => "复制完整路径",
                        Locale::ZhTw => "複製完整路徑",
                        _ => "Copy full path",
                    },
                    Box::new(move |cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(p.clone()));
                        let _ = h.update(cx, |app, cx| {
                            app.workbench.file_link_menu = None;
                            app.show_toast(toast_msg, cx);
                        });
                    }),
                ));
            }

            let menu_anim_id = gpui_kit::ElementId::Name(
                format!(
                    "file-link-menu-in-{rel_path}-{}-{}",
                    raw_x as i32, raw_y as i32
                )
                .into(),
            );
            gpui_kit::deferred(
                div()
                    .id("file-link-context-menu-layer")
                    .child(
                        gpui_kit::anchored()
                            .position_mode(gpui_kit::AnchoredPositionMode::Window)
                            .position(gpui_kit::point(px(0.0), px(0.0)))
                            .child(
                                div()
                                    .id("file-link-context-menu-backdrop")
                                    .w(vp.width)
                                    .h(vp.height)
                                    .occlude()
                                    .on_scroll(|_, _, cx| cx.stop_propagation())
                                    .on_mouse_down(MouseButton::Middle, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        cx.stop_propagation();
                                        let _ = close_bg.update(cx, |app, cx| {
                                            app.workbench.file_link_menu = None;
                                            cx.notify();
                                        });
                                    })
                                    .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                                        cx.stop_propagation();
                                        let _ = close_bg_r.update(cx, |app, cx| {
                                            app.workbench.file_link_menu = None;
                                            cx.notify();
                                        });
                                    })
                                    .on_mouse_up(MouseButton::Right, |_, _, cx| {
                                        cx.stop_propagation();
                                    }),
                            ),
                    )
                    .child(
                        gpui_kit::anchored()
                            .position_mode(gpui_kit::AnchoredPositionMode::Window)
                            .position(click_pos)
                            .snap_to_window_with_margin(px(8.0))
                            .child(card.with_animation(
                                menu_anim_id,
                                crate::motion::pop_in(),
                                |el, p| el.opacity(crate::motion::settle_opacity(p)),
                            )),
                    ),
            )
            .with_priority(3)
        });

        let cancel_h = weak.clone();
        let search_h = weak.clone();
        let sidebar_h = weak.clone();
        let new_chat_h = weak.clone();
        let settings_h = weak.clone();
        let drawer_h = weak.clone();
        let paste_h = weak.clone();
        let shortcuts_h = weak.clone();
        let attach_h = weak.clone();
        let dismiss_h = weak.clone();
        let move_h = weak.clone();
        let up_h = weak.clone();
        let active_resize = self.dragging_pane.is_some();
        div()
            .id("quench-root")
            .when(tokens.ui_font_scale != 1., |root| {
                root.text_size(tokens.ui_text(16.))
            })
            .when_some(
                self.workbench.settings.ui_font_family.clone(),
                |root, font| root.font_family(font),
            )
            .key_context("Quench")
            .track_focus(&self.focus_handle)
            .on_mouse_down(MouseButton::Left, move |_, _window, cx| {
                let _ = dismiss_h.update(cx, |app, cx| {
                    if app.workbench.has_transient_overlay() {
                        app.workbench.close_transient_overlays();
                        cx.notify();
                    }
                });
            })
            .on_mouse_move(move |event: &MouseMoveEvent, window, cx| {
                // Ordinary hover does not need a mutable borrow of the entire workbench.
                if event.pressed_button != Some(MouseButton::Left) {
                    // A release outside the native window can be delivered as a
                    // pointer re-entry without buttons. Don't strand the shield.
                    if active_resize {
                        let _ = move_h.update(cx, |app, cx| app.finish_pane_drag(cx));
                    }
                    return;
                }
                let _ = move_h.update(cx, |app, cx| app.resize_pane_at(event, window, cx));
            })
            .on_mouse_up(MouseButton::Left, move |_: &MouseUpEvent, _window, cx| {
                let _ = up_h.update(cx, |app, cx| app.finish_pane_drag(cx));
            })
            .on_mouse_up_out(MouseButton::Left, {
                let up_out_h = cx.entity().downgrade();
                move |_: &MouseUpEvent, _window, cx| {
                    let _ = up_out_h.update(cx, |app, cx| app.finish_pane_drag(cx));
                }
            })
            .on_action(move |_: &CancelTurn, window, cx| {
                let _ = cancel_h.update(cx, |app, cx| app.on_escape_action(window, cx));
            })
            .on_action(move |_: &ToggleSearch, window, cx| {
                let _ = search_h.update(cx, |app, cx| app.toggle_search(window, cx));
            })
            .on_action(move |_: &ToggleSidebar, window, cx| {
                let _ = sidebar_h.update(cx, |app, cx| {
                    if app.workbench.renaming_session.is_some() {
                        app.cancel_rename(window, cx);
                    }
                    app.toggle_sidebar(cx);
                });
            })
            .on_action(move |_: &NewChat, window, cx| {
                let _ = new_chat_h.update(cx, |app, cx| {
                    app.dismiss_modals_for_navigation(window, cx);
                    let workspace = app.workbench.active_base_workspace_path();
                    app.create_session(workspace, false, cx);
                    app.restore_composer_focus(window, cx);
                });
            })
            .on_action(move |_: &ToggleSettings, window, cx| {
                let _ = settings_h.update(cx, |app, cx| app.toggle_settings(window, cx));
            })
            .on_action(move |_: &ToggleDrawer, _window, cx| {
                let _ = drawer_h.update(cx, |app, cx| app.toggle_drawer(cx));
            })
            .on_action(|_: &ToggleFullscreen, window, _cx| window.toggle_fullscreen())
            .on_action(move |_: &PasteImage, _window, cx| {
                let _ = paste_h.update(cx, |app, cx| {
                    if app.is_composer_obscured() {
                        return;
                    }
                    if app.attach_clipboard_image(cx) {
                        cx.notify();
                    }
                });
            })
            .on_action(move |_: &AttachImage, _window, cx| {
                let _ = attach_h.update(cx, |app, cx| {
                    if app.is_composer_obscured() {
                        return;
                    }
                    app.attach_image_from_dialog(cx);
                });
            })
            .on_action(move |_: &ToggleShortcuts, window, cx| {
                let _ = shortcuts_h.update(cx, |app, cx| app.toggle_shortcuts(window, cx));
            })
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(if mist {
                tokens.window_chrome()
            } else {
                tokens.canvas
            })
            .text_color(tokens.text_primary)
            .map(|root| match mist_rail {
                None => root.child(top_bar).child(body_row),
                // The panes reach the top edge, so the bar floats above their caption rows.
                Some(rail) => root.child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_1()
                        .min_h(px(0.))
                        .w_full()
                        .child(rail)
                        .child(
                            div()
                                .relative()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w(px(0.))
                                .h_full()
                                .child(body_row)
                                .child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .right(px(crate::theme::MIST_PANE_GAP))
                                        .child(top_bar),
                                ),
                        ),
                ),
            })
            .children(permission_backdrop)
            .children(file_link_menu_overlay)
            .children(web_link_menu_overlay)
            .children(search_modal)
            .children(shortcuts_overlay)
            .children(rewind_modal)
            .children(settings_exit_shade)
            .children(settings_panel)
            .children(theme_fade_overlay.map(|(tint, alpha)| {
                div()
                    .absolute()
                    .inset_0()
                    .bg(tint.opacity(alpha))
            }))
            .children(self.toast.as_ref().map(|(serial, message)| {
                div()
                    .id(crate::motion::scoped_id("quench-toast", *serial))
                    .absolute()
                    .right(px(18.0))
                    .bottom(px(18.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(7.0))
                    .px(px(12.0))
                    .py(px(7.0))
                    .rounded(px(10.0))
                    .bg(tokens.surface)
                    .border_1()
                    .border_color(tokens.border)
                    .shadow(tokens.shadow_card())
                    .child(Icons::check(13.0, tokens.status_ok))
                    .child(
                        Label::new(message.clone())
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(tokens.text_primary),
                    )
                    .with_animation(
                        crate::motion::scoped_id("quench-toast-in", *serial),
                        crate::motion::pop_in(),
                        |el, p| {
                            el.bottom(px(18.0 - crate::motion::slide_up(p, 10.0)))
                                .opacity(crate::motion::settle_opacity(p))
                        },
                    )
            }))
            .children(self.workbench.lightbox_image.as_ref().map(|url| {
                let close_scrim = weak.clone();
                let close_btn = weak.clone();
                let size_bytes = url.len() * 3 / 4;
                let mime = url
                    .strip_prefix("data:")
                    .and_then(|rest| rest.split(';').next())
                    .unwrap_or("image");
                let viewport = window.viewport_size();
                let (card_max_w, card_max_h, img_max_w, img_max_h) =
                    image_lightbox_bounds(f32::from(viewport.width), f32::from(viewport.height));
                let lightbox_scrim = tokens.scrim;
                div()
                    .id("image-lightbox-overlay")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(24.0))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        let _ = close_scrim.update(cx, |app, cx| {
                            app.workbench.lightbox_image = None;
                            app.restore_composer_focus(window, cx);
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .id("image-lightbox-card")
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .min_w(px(320.0))
                            .max_w(px(card_max_w))
                            .max_h(px(card_max_h))
                            .p(px(14.0))
                            .rounded(px(crate::theme::CARD_RADIUS))
                            .bg(tokens.surface)
                            .border_1()
                            .border_color(tokens.border_subtle)
                            .shadow(tokens.shadow_dialog())
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .relative()
                            .with_animation(
                                "lightbox-card-in",
                                crate::motion::surface_in(),
                                |el, p| {
                                    el.top(px(crate::motion::slide_up(p, 8.0)))
                                        .opacity(crate::motion::settle_opacity(p))
                                },
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.0))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_baseline()
                                            .gap(px(8.0))
                                            .min_w(px(0.0))
                                            .child(
                                                Label::new(t(locale, TextKey::ImagePreviewTitle))
                                                    .id("lightbox-title")
                                                    .text_size(px(crate::theme::TEXT_UI_PX))
                                                    .text_color(tokens.text_primary),
                                            )
                                            .child(
                                                Label::new(SharedString::from(format!(
                                                    "{mime} · {}",
                                                    crate::attachments::image_size_label(
                                                        size_bytes
                                                    )
                                                )))
                                                .id("lightbox-meta")
                                                .text_size(px(TEXT_SMALL_PX))
                                                .text_color(tokens.text_muted),
                                            ),
                                    )
                                    .child(
                                        Button::new("lightbox-close")
                                            .icon(Icons::close(14.0, tokens.text_secondary))
                                            .xsmall()
                                            .ghost()
                                            .on_click(move |_, window, cx| {
                                                let _ = close_btn.update(cx, |app, cx| {
                                                    app.workbench.lightbox_image = None;
                                                    app.restore_composer_focus(window, cx);
                                                    cx.notify();
                                                });
                                            }),
                                    ),
                            )
                            .child({
                                let decoded = crate::views::gpui_image_from_data_url(url);
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .min_h(px(0.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .overflow_hidden()
                                    .p(px(6.0))
                                    .rounded(px(crate::theme::ITEM_RADIUS))
                                    .bg(tokens.surface_deep)
                                    .border_1()
                                    .border_color(tokens.border_subtle)
                                    .child(match decoded {
                                        Some(img) => gpui_kit::img(img)
                                            .with_fallback(move || {
                                                div()
                                                    .child(t(locale, TextKey::ImagePreviewFailed))
                                                    .into_any_element()
                                            })
                                            .max_w(px(img_max_w))
                                            .max_h(px(img_max_h))
                                            .object_fit(gpui_kit::ObjectFit::Contain)
                                            .rounded(px(crate::theme::ITEM_RADIUS))
                                            .into_any_element(),
                                        None => div()
                                            .child(t(locale, TextKey::ImagePreviewFailed))
                                            .into_any_element(),
                                    })
                            }),
                    )
                    .with_animation(
                        "image-lightbox-scrim-in",
                        crate::motion::pop_in(),
                        move |el, p| el.bg(lightbox_scrim.opacity(crate::motion::fade(p))),
                    )
            }))
            .children(self.exit_confirmation.pending.then(|| {
                let cancel_scrim = weak.clone();
                let cancel_btn = weak.clone();
                let quit_btn = weak.clone();
                let exit_scrim = tokens.scrim;
                let detail = match locale {
                    Locale::ZhCn => "退出将中断仍在运行中的任务与后台工作，并保留已有会话记录。",
                    Locale::ZhTw => "結束將中斷仍在執行中的任務與背景工作，並保留已有會話記錄。",
                    _ => "Quitting will stop active tasks and background work while keeping your saved session history.",
                };
                div()
                    .id("exit-confirm-overlay")
                    .debug_selector(|| "exit-confirm-overlay".into())
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(24.0))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        let _ = cancel_scrim.update(cx, |app, cx| {
                            let _ = app.exit_confirmation.answer(Some(0));
                            app.restore_composer_focus(window, cx);
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .id("exit-confirm-card")
                            .relative()
                            .flex()
                            .flex_col()
                            .gap(px(14.0))
                            .w(px(400.0))
                            .max_w_full()
                            .p(px(20.0))
                            .rounded(px(crate::theme::CARD_RADIUS))
                            .bg(tokens.surface)
                            .border_1()
                            .border_color(tokens.border_subtle)
                            .shadow(tokens.shadow_dialog())
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_start()
                                    .gap(px(12.0))
                                    .child(
                                        div()
                                            .flex_none()
                                            .size(px(34.0))
                                            .rounded(px(10.0))
                                            .bg(tokens.status_approval.opacity(0.14))
                                            .border_1()
                                            .border_color(tokens.status_approval.opacity(0.28))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(Icons::alert(17.0, tokens.status_approval)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .flex()
                                            .flex_col()
                                            .gap(px(5.0))
                                            .child(
                                                Label::new(t(locale, TextKey::ExitWhileRunning))
                                                    .id("exit-confirm-title")
                                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                    .text_size(tokens.ui_text(crate::theme::TEXT_UI_PX + 1.0))
                                                    .text_color(tokens.text_primary),
                                            )
                                            .child(
                                                div()
                                                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                                    .text_color(tokens.text_secondary)
                                                    .child(detail),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_end()
                                    .gap(px(8.0))
                                    .pt(px(2.0))
                                    .child(
                                        Button::new("exit-confirm-cancel")
                                            .debug_selector(|| "exit-confirm-cancel".into())
                                            .outline()
                                            .small()
                                            .label(t(locale, TextKey::PromptCancel))
                                            .on_click(move |_, window, cx| {
                                                let _ = cancel_btn.update(cx, |app, cx| {
                                                    let _ = app.exit_confirmation.answer(Some(0));
                                                    app.restore_composer_focus(window, cx);
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("exit-confirm-quit")
                                            .debug_selector(|| "exit-confirm-quit".into())
                                            .danger()
                                            .small()
                                            .label(t(locale, TextKey::TrayQuit))
                                            .on_click(move |_, window, cx| {
                                                let _ = quit_btn.update(cx, |app, cx| {
                                                    if app.exit_confirmation.answer(Some(1)) {
                                                        app.begin_confirmed_exit(window, cx);
                                                    }
                                                });
                                            }),
                                    ),
                            )
                            .with_animation(
                                "exit-confirm-card-in",
                                crate::motion::surface_in(),
                                |el, p| {
                                    el.top(px(crate::motion::slide_up(p, 10.0)))
                                        .opacity(crate::motion::settle_opacity(p))
                                },
                            ),
                    )
                    .with_animation(
                        "exit-confirm-scrim-in",
                        crate::motion::pop_in(),
                        move |el, p| el.bg(exit_scrim.opacity(crate::motion::fade(p))),
                    )
            }))
            .into_any_element()
    }
}

/// Computes responsive `(card_max_w, card_max_h, img_max_w, img_max_h)` for the
/// image preview lightbox so high-resolution images fill most of the viewport
/// while narrow windows stay padded and usable.
fn image_lightbox_bounds(viewport_w: f32, viewport_h: f32) -> (f32, f32, f32, f32) {
    const OVERLAY_PAD: f32 = 24.0;
    const CARD_PAD: f32 = 14.0;
    const FRAME_PAD: f32 = 6.0;
    const HEADER_CHROME_H: f32 = 40.0;
    const MAX_CARD_W: f32 = 1600.0;

    let card_max_w = (viewport_w - OVERLAY_PAD * 2.0).clamp(320.0, MAX_CARD_W);
    let card_max_h = (viewport_h - OVERLAY_PAD * 2.0).max(260.0);
    let img_max_w = (card_max_w - CARD_PAD * 2.0 - FRAME_PAD * 2.0).max(240.0);
    let img_max_h = (card_max_h - CARD_PAD * 2.0 - FRAME_PAD * 2.0 - HEADER_CHROME_H).max(180.0);
    (card_max_w, card_max_h, img_max_w, img_max_h)
}

#[cfg(test)]
mod tests {
    #[test]
    fn image_lightbox_bounds_scale_with_viewport_and_stay_padded() {
        let (card_w, card_h, img_w, img_h) = super::image_lightbox_bounds(1280.0, 800.0);
        assert_eq!((card_w, card_h), (1232.0, 752.0));
        assert_eq!((img_w, img_h), (1192.0, 672.0));

        let (wide_card_w, wide_card_h, wide_img_w, wide_img_h) =
            super::image_lightbox_bounds(2560.0, 1440.0);
        assert_eq!(wide_card_w, 1600.0);
        assert_eq!(wide_card_h, 1392.0);
        assert_eq!(wide_img_w, 1560.0);
        assert_eq!(wide_img_h, 1312.0);

        let (tiny_card_w, tiny_card_h, tiny_img_w, tiny_img_h) =
            super::image_lightbox_bounds(200.0, 200.0);
        assert!(tiny_card_w >= 320.0 && tiny_card_h >= 260.0);
        assert!(tiny_img_w >= 240.0 && tiny_img_h >= 180.0);
    }
    #[test]
    fn root_frame_demand_stops_when_idle_and_respects_every_active_surface() {
        for mask in 0..8 {
            assert_eq!(
                super::root_needs_animation_frame(mask & 1 != 0, mask & 2 != 0, mask & 4 != 0),
                mask != 0
            );
        }
        assert!(super::window_options().inactive_frame_interval.is_none());
    }
    #[test]
    fn reported_progress_burst_is_bounded_and_keeps_tool_turn_and_session_barriers() {
        use super::{BridgeEvent, collect_bridge_slice};
        use quench_core::{AgentEvent, SessionId};
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let first = SessionId::generate();
        let second = SessionId::generate();
        let send = |id: &SessionId, event| {
            tx.send(BridgeEvent::Agent {
                session_id: id.clone(),
                event,
            })
            .unwrap()
        };
        for _ in 0..4096 {
            send(
                &first,
                AgentEvent::ReasoningDelta {
                    turn_id: 1,
                    delta: "x".into(),
                },
            );
        }
        send(
            &first,
            AgentEvent::ToolCallRequested {
                turn_id: 1,
                call_id: "test".into(),
                tool_name: "mock".into(),
                arguments: serde_json::json!({}),
            },
        );
        send(
            &first,
            AgentEvent::ReasoningDelta {
                turn_id: 1,
                delta: "after".into(),
            },
        );
        send(
            &second,
            AgentEvent::ReasoningDelta {
                turn_id: 1,
                delta: "other-session".into(),
            },
        );
        send(
            &first,
            AgentEvent::ReasoningDelta {
                turn_id: 2,
                delta: "other-turn".into(),
            },
        );
        send(&first, AgentEvent::TurnCancelled { turn_id: 2 });
        let mut ordered = Vec::new();
        let mut slices = 0;
        while let Ok(first) = rx.try_recv() {
            let mut slice = Vec::new();
            collect_bridge_slice(first, &mut rx, &mut slice);
            ordered.extend(slice);
            slices += 1;
        }
        assert_eq!(
            slices, 5,
            "4 bursts and one barrier batch (previously 65 foreground updates)"
        );
        assert_eq!(ordered.len(), 9);
        for item in &ordered[..4] {
            assert!(
                matches!(item, BridgeEvent::Agent{session_id,event:AgentEvent::ReasoningDelta{turn_id:1,delta}} if session_id==&first && delta=="x".repeat(1024).as_str())
            );
        }
        assert!(matches!(
            &ordered[4],
            BridgeEvent::Agent {
                event: AgentEvent::ToolCallRequested { .. },
                ..
            }
        ));
        assert!(
            matches!(&ordered[5], BridgeEvent::Agent{event:AgentEvent::ReasoningDelta{delta,..},..} if delta=="after")
        );
        assert!(
            matches!(&ordered[6], BridgeEvent::Agent{session_id,event:AgentEvent::ReasoningDelta{delta,..}} if session_id==&second && delta=="other-session")
        );
        assert!(matches!(
            &ordered[7],
            BridgeEvent::Agent {
                event: AgentEvent::ReasoningDelta { turn_id: 2, .. },
                ..
            }
        ));
        assert!(matches!(
            &ordered[8],
            BridgeEvent::Agent {
                event: AgentEvent::TurnCancelled { turn_id: 2 },
                ..
            }
        ));
    }

    #[test]
    fn exit_guard_defaults_to_keep_running_and_coalesces_requests() {
        use super::{ExitAction, ExitConfirmation};
        let mut guard = ExitConfirmation::default();
        assert_eq!(guard.request(false), ExitAction::Close);
        for cancelled in [None, Some(0)] {
            assert_eq!(guard.request(true), ExitAction::Prompt);
            assert_eq!(guard.request(true), ExitAction::Wait);
            assert!(!guard.answer(cancelled));
        }
        assert_eq!(guard.request(true), ExitAction::Prompt);
        assert!(guard.answer(Some(1)));
        assert!(!guard.answer(Some(1)));
    }

    use super::{
        browser_can_mirror_address, tool_may_change_workspace_files,
        worktree_event_invalidates_diff,
    };
    use crate::bridge::BridgeEvent;
    use quench_core::{SessionId, WorktreeMergeResult, worktree::MergeStrategy};

    #[test]
    fn provider_models_default_accepts_only_models_saved_under_that_provider() {
        let mut settings = quench_core::AppSettings {
            profiles: quench_core::AppSettings::preset_templates(),
            active_profile_id: Some("openai".into()),
            ..Default::default()
        };
        let openai = settings.profiles[0].model.clone();
        settings.profiles[1].available_models = vec!["manual/reasoner".into()];
        assert!(!super::set_saved_default_model(
            &mut settings,
            "openai",
            "manual/reasoner"
        ));
        assert!(!super::set_saved_default_model(
            &mut settings,
            "missing",
            &openai
        ));
        assert!(super::set_saved_default_model(
            &mut settings,
            "deepseek",
            "manual/reasoner"
        ));
        assert_eq!(settings.active_profile_id.as_deref(), Some("deepseek"));
        assert_eq!(settings.profiles[0].model, openai);
        assert_eq!(settings.profiles[1].model, "manual/reasoner");
    }

    #[test]
    fn provider_models_discovery_ignores_selection_but_rejects_endpoint_or_key_changes() {
        let source = quench_core::AppSettings::preset_templates().remove(0);
        let mut current = source.clone();
        current.model = "another-model".into();
        current.available_models = vec!["a".into(), "b".into()];
        assert!(super::same_provider_discovery(&source, &current));
        current.api_base = "http://localhost:8000/v1".into();
        assert!(!super::same_provider_discovery(&source, &current));
        current.api_base.clone_from(&source.api_base);
        current.api_key = "synthetic-test-key".into();
        assert!(!super::same_provider_discovery(&source, &current));
        current.api_key.clone_from(&source.api_key);
        current.id = "separate-endpoint".into();
        assert!(!super::same_provider_discovery(&source, &current));
    }

    #[test]
    fn auto_fetch_requires_key_for_remote_but_allows_loopback_endpoints() {
        let mut remote = quench_core::AppSettings::preset_templates().remove(0);
        remote.api_base = "https://api.openai.com/v1".into();
        remote.api_key.clear();
        assert!(!super::can_auto_fetch_models(&remote));
        remote.api_key = "sk-test-token".into();
        assert!(super::can_auto_fetch_models(&remote));
        remote.api_base = "not a url".into();
        assert!(!super::can_auto_fetch_models(&remote));

        let mut local = quench_core::AppSettings::preset_templates().remove(0);
        local.api_base = "http://127.0.0.1:11434/v1".into();
        local.api_key.clear();
        assert!(super::can_auto_fetch_models(&local));
    }

    #[test]
    fn project_cards_expand_only_one_stable_id_and_click_again_closes() {
        let mut open = None;
        super::toggle_project_card_id(&mut open, "a".into());
        assert_eq!(open.as_deref(), Some("a"));
        super::toggle_project_card_id(&mut open, "b".into());
        assert_eq!(open.as_deref(), Some("b"));
        super::toggle_project_card_id(&mut open, "b".into());
        assert_eq!(open, None);
    }

    #[test]
    fn project_result_consumes_only_the_matching_form_request() {
        let mut local = Some((100, false));
        assert_eq!(super::take_matching_project_add(&mut local, None), None);
        assert_eq!(super::take_matching_project_add(&mut local, Some(99)), None);
        assert_eq!(local, Some((100, false)));
        assert_eq!(
            super::take_matching_project_add(&mut local, Some(100)),
            Some(false)
        );
        assert_eq!(local, None);
        let mut clone = Some((101, true));
        assert_eq!(
            super::take_matching_project_add(&mut clone, Some(101)),
            Some(true)
        );
    }

    #[test]
    fn browser_events_do_not_overwrite_a_focused_unsent_address() {
        assert!(!browser_can_mirror_address(
            true,
            "my draft",
            "http://example.test/"
        ));
        assert!(browser_can_mirror_address(
            true,
            "http://example.test/",
            "http://example.test/"
        ));
        assert!(browser_can_mirror_address(
            false,
            "my draft",
            "http://example.test/"
        ));
    }

    fn merge_result() -> WorktreeMergeResult {
        WorktreeMergeResult {
            base_branch: "main".to_string(),
            source_branch: "quench/s-1".to_string(),
            strategy: MergeStrategy::Squash,
            merge_commit: "abc1234".to_string(),
            changed_files: 1,
            cleaned_up: true,
        }
    }

    /// Merge results rewrite the base branch and can delete the worktree, so the drawer must refetch.
    #[test]
    fn merge_outcomes_trigger_a_worktree_diff_refresh() {
        let events = [
            BridgeEvent::WorktreeMerged {
                session_id: SessionId("s-1".to_string()),
                result: merge_result(),
            },
            BridgeEvent::WorktreeMergeMainDirty {
                session_id: SessionId("s-1".to_string()),
                path: std::path::PathBuf::from("/repo"),
                status: " M a.rs".to_string(),
            },
            BridgeEvent::WorktreeMergeSourceDirty {
                session_id: SessionId("s-1".to_string()),
                path: std::path::PathBuf::from("/repo/wt"),
                status: " M a.rs".to_string(),
            },
            BridgeEvent::WorktreeMergeConflict {
                session_id: SessionId("s-1".to_string()),
                base_branch: "main".to_string(),
                branch: "quench/s-1".to_string(),
                conflicts: vec!["a.rs".to_string()],
            },
        ];
        for event in events {
            assert!(worktree_event_invalidates_diff(
                &event,
                Some(&SessionId("s-1".into()))
            ));
            assert!(!worktree_event_invalidates_diff(
                &event,
                Some(&SessionId("other".into()))
            ));
        }
        assert!(!worktree_event_invalidates_diff(
            &BridgeEvent::SessionsLoaded { sessions: vec![] },
            None
        ));
    }

    #[test]
    fn only_file_writing_tools_invalidate_the_worktree_diff() {
        assert!(tool_may_change_workspace_files("edit_file"));
        assert!(tool_may_change_workspace_files("write_file"));
        assert!(!tool_may_change_workspace_files("read_file"));
        assert!(!tool_may_change_workspace_files("run_command"));
        assert!(!tool_may_change_workspace_files("grep_search"));
    }

    #[test]
    fn a_missing_workspace_offers_the_launch_dir_as_a_suggestion() {
        // Regression: a merged worktree is deleted, but the session metadata still names it. A new
        // session created from that session inherited the dead path and every tool call failed.
        let scratch = tempfile::tempdir().expect("temp dir");
        let live = scratch.path().join("live");
        std::fs::create_dir(&live).expect("create live dir");
        let dead = scratch.path().join("merged-worktree");

        assert_eq!(
            crate::bridge::resolve_session_workspace(live.clone(), scratch.path().to_path_buf()),
            Ok(live)
        );
        assert_eq!(
            crate::bridge::resolve_session_workspace(dead, scratch.path().to_path_buf()),
            Err(scratch.path().to_owned())
        );
    }
}
