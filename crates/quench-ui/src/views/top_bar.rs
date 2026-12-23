//! Minimal 40px split integrated title bar matching both sidebar and main canvas.
//!
//! Layout inside `gpui_kit::component::TitleBar` (`h = 40px`):
//! - Left rail header: Quench branding and a trailing sidebar toggle; when collapsed,
//!   only the toggle remains at the leading edge;
//! - Center draggable canvas strip (`bg = canvas`): truncated session title (localized new-task title when empty)
//!   + optional clickable Worktree pill (`[branch] <name> · +N -M`);
//! - Right action cluster (before native Min/Max/Close): plans, grouped New Task/Search, and
//!   the right drawer toggle.

use super::controls::FocusVisibleButton as _;
use gpui_kit::AnimationExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::TitleBar;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, FontWeight, Hsla, InteractiveElement as _, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div, px,
};
use quench_core::AgentState;

use crate::i18n::{self, Locale, TextKey, t};
use crate::icons::Icons;
use crate::state::{AppState, WorkDrawerTab};
use crate::theme::{
    ITEM_RADIUS, PILL_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, TEXT_UI_PX, TOP_BAR_HEIGHT, ThemeTokens,
};

const COLLAPSED_NAV_WIDTH: f32 = 34.;
const BRANCH_PILL_WIDTH: f32 = 196.;

fn top_label(locale: Locale, en: &'static str, zh: &'static str, tw: &'static str) -> &'static str {
    match locale {
        Locale::ZhCn => zh,
        Locale::ZhTw => tw,
        _ => en,
    }
}

/// Callback used by top-bar quick-launch buttons.
pub type QuickOpenHandler = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

/// Isolates interactive titlebar children from the parent `WindowControlArea::Drag` hitbox.
///
/// `gpui-component::TitleBar` assigns `WindowControlArea::Drag` to its bar so Windows returns
/// `HTCAPTION` from `WM_NCHITTEST`. Marking this wrapper `.occlude()` (`HitboxBehavior::BlockMouse`)
/// stops GPUI's hit-test right behind the child button so `on_hit_test_window_control` returns
/// `None` (`HTCLIENT`) over every titlebar button, while keeping empty bar space draggable.
/// Stopping left-button propagation after the child handles the press/release prevents
/// `TitleBar`'s own drag state from arming on any platform.
fn titlebar_interactive(child: impl IntoElement) -> impl IntoElement {
    div()
        .flex_none()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(child)
}

/// Optional quick-launch callbacks for the active workspace (Explorer, Editor, Terminal).
#[derive(Clone, Default)]
pub struct WorkspaceQuickActions {
    /// Open the active workspace/worktree folder in the OS file manager.
    pub open_folder: Option<QuickOpenHandler>,
    /// Open the active workspace/worktree in the external editor.
    pub open_editor: Option<QuickOpenHandler>,
    /// Open an interactive OS terminal in the active workspace/worktree.
    pub open_terminal: Option<QuickOpenHandler>,
}

fn sidebar_control_lane_width(sidebar_width: f32) -> f32 {
    sidebar_width.max(COLLAPSED_NAV_WIDTH)
}

/// Add room between the pane controls and native caption cluster only on wider windows.
fn trailing_chrome_spacing(viewport_width: f32) -> (f32, f32) {
    let wide = ((viewport_width - 760.) / 300.).clamp(0., 1.);
    (4. + 6. * wide, 8. + 25. * wide)
}

/// Reserve the pane's share of the titlebar without displacing the native
/// buttons. Narrow or overlay layouts use the pane's own accessible header.
pub(crate) fn workspace_tab_lane(
    window_width: f32,
    target_width: f32,
    visible_width: f32,
    overlay: bool,
) -> Option<f32> {
    (window_width >= 1020. && target_width >= 300. && !overlay)
        .then(|| (visible_width - 170.).max(0.))
}

/// Localized label of a runtime state.
pub fn state_label(locale: Locale, state: AgentState) -> &'static str {
    i18n::state_label(locale, state)
}

/// Low-saturation status colour for `state`.
pub fn state_color(state: AgentState, tokens: &ThemeTokens) -> Hsla {
    tokens.agent_state_color(state)
}

/// Compact token counts used for tooltip and Context Inspector diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenUsage {
    /// Cumulative prompt tokens.
    pub prompt: u64,
    /// Cumulative completion tokens.
    pub completion: u64,
}

impl TokenUsage {
    /// Reads the usage snapshot out of the view model.
    pub fn from_state(state: &AppState) -> Self {
        Self {
            prompt: state.prompt_tokens,
            completion: state.completion_tokens,
        }
    }

    /// Prompt + completion.
    pub fn total(&self) -> u64 {
        self.prompt + self.completion
    }

    /// One-line summary, e.g. `prompt 120 · completion 45 · total 165`.
    pub fn summary(&self) -> String {
        format!(
            "prompt {} · completion {} · total {}",
            self.prompt,
            self.completion,
            self.total()
        )
    }
}

/// Compact percent text shown inside the top-bar context capsule (`32%`).
pub fn context_percent_label(ratio: f32) -> String {
    let ratio = ratio.clamp(0., 1.);
    let percent = (ratio * 100.).round() as u32;
    match percent {
        0 if ratio > 0. => "<1%".into(),
        100 if ratio < 1. => ">99%".into(),
        _ => format!("{percent}%"),
    }
}

/// Detailed context tooltip string (`ctx 42% · 53.8k/128k`).
pub fn context_pill(ratio: f32, used_tokens: u64, window_tokens: u32) -> String {
    let percent = context_percent_label(ratio);
    format!(
        "ctx {percent} · {}/{}",
        short_tokens(used_tokens),
        short_tokens(u64::from(window_tokens))
    )
}

/// Whether the context occupancy capsule should be rendered.
///
/// A recorded turn has useful session statistics even without token telemetry.
/// A new, unmetered welcome screen does not need this entry.
pub fn should_show_context_pill(
    has_recorded_turns: bool,
    context_ratio: f32,
    usage: TokenUsage,
) -> bool {
    usage.total() > 0 || context_ratio > 0. || has_recorded_turns
}

/// Returns the header session title to display, suppressing default placeholder titles while empty.
pub fn display_session_title(session_title: &str, has_messages: bool) -> Option<&str> {
    let trimmed = session_title.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !has_messages
        && (trimmed.eq_ignore_ascii_case("new session") || trimmed.eq_ignore_ascii_case("new chat"))
    {
        return None;
    }
    Some(trimmed)
}

/// Formats the titlebar worktree pill label (`quench/abcd · +12 -4` when diff counts exist).
pub fn worktree_pill_label(branch: &str, diff_counts: Option<(usize, usize)>) -> String {
    match diff_counts {
        Some((add, del)) if add > 0 || del > 0 => format!("{branch} · +{add} -{del}"),
        _ => branch.to_string(),
    }
}

fn short_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        return tokens.to_string();
    }
    let thousands = tokens as f64 / 1_000.0;
    if thousands < 100.0 {
        let text = format!("{thousands:.1}");
        let text = text.trim_end_matches(".0").to_string();
        format!("{text}k")
    } else {
        format!("{:.0}k", thousands)
    }
}

/// Renders the minimal 40px split integrated title/header bar.
///
/// The left segment seamlessly matches the sidebar background with **no bottom hairline**,
/// eliminating the boxed cross-grid look; context occupancy is owned solely by the composer
/// toolbar so `• 0%` never duplicates across the screen.
#[allow(clippy::too_many_arguments)]
pub fn render(
    locale: Locale,
    viewport_width: f32,
    session_title: &str,
    has_messages: bool,
    agent_state: AgentState,
    sidebar_collapsed: bool,
    sidebar_width: f32,
    drawer_open: bool,
    drawer_title_lane: Option<(f32, WorkDrawerTab)>,
    _drawer_tab_close_focus: &gpui_kit::FocusHandle,
    worktree_branch: Option<&str>,
    worktree_diff_counts: Option<(usize, usize)>,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    on_toggle_sidebar: impl Fn(&mut Window, &mut App) + 'static,
    on_open_worktree: impl Fn(&mut Window, &mut App) + 'static,
    on_new_task: impl Fn(&mut Window, &mut App) + 'static,
    on_open_search: impl Fn(&mut Window, &mut App) + 'static,
    on_toggle_drawer: impl Fn(&mut Window, &mut App) + 'static,
    _on_close_drawer_tab: impl Fn(&mut Window, &mut App) + 'static,
    on_open_plans: impl Fn(&mut Window, &mut App) + 'static,
    quick_open: WorkspaceQuickActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let left_reserved = sidebar_control_lane_width(sidebar_width);
    let new_task = super::sidebar::new_task_label(locale);
    let branch_reserved = if worktree_branch.is_some() {
        BRANCH_PILL_WIDTH
    } else {
        0.
    };
    let (action_gap, caption_gap) = trailing_chrome_spacing(viewport_width);
    // Right action group, native controls, and padding. Reserve the additional
    // wide-window gaps here too so conversation titles still truncate safely.
    let extra_chrome = (action_gap - 4.) * 2.
        + (caption_gap - 8.)
        + drawer_title_lane.map_or(0., |(width, _)| width + action_gap);
    let show_quick_open = viewport_width >= 880.
        && (quick_open.open_folder.is_some()
            || quick_open.open_editor.is_some()
            || quick_open.open_terminal.is_some());
    let quick_open_reserved = if show_quick_open { 96.0 } else { 0.0 };
    let show_status_pill = agent_state != AgentState::Idle && viewport_width >= 760.;
    let status_reserved = if show_status_pill { 108.0 } else { 0.0 };
    let title_budget = (viewport_width
        - left_reserved
        - branch_reserved
        - status_reserved
        - quick_open_reserved
        - 304.0
        - extra_chrome)
        .clamp(0.0, 460.0);
    let visible_title = (title_budget >= 48.0).then(|| {
        display_session_title(session_title, has_messages)
            .unwrap_or(new_task)
            .to_owned()
    });

    let brand = div()
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(7.0))
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(22.0))
                .rounded(px(6.0))
                .bg(tokens.accent_tint)
                .border_1()
                .border_color(tokens.accent.opacity(0.24))
                .child(Icons::brand(13.0, tokens.accent)),
        )
        .child(
            Label::new("Quench")
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(tokens.ui_text(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        );
    let show_brand = !sidebar_collapsed && sidebar_width >= 124.;
    let left_header = div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .justify_end()
        .when(show_brand, |left| left.justify_between())
        .w(px(left_reserved))
        .h_full()
        .overflow_hidden()
        .pl(px(if show_brand { 12. } else { 0. }))
        .pr(px(if sidebar_collapsed { 0. } else { 8. }))
        .bg(if sidebar_collapsed {
            tokens.canvas
        } else {
            tokens.workbench_rail()
        })
        .when(!sidebar_collapsed, |left| {
            left.border_r_1().border_color(tokens.border_subtle)
        })
        .children(show_brand.then_some(brand))
        .child(titlebar_interactive(
            Button::new("toggle-sidebar")
                .icon(Icons::sidebar(15.0, tokens.text_secondary))
                .small()
                .ghost()
                .w(px(28.0))
                .h(px(28.0))
                .tooltip(t(locale, TextKey::ToggleSidebarTip))
                .accessibility_label(t(locale, TextKey::ToggleSidebarTip))
                .tab_stop(true)
                .on_click(move |_, window, cx| on_toggle_sidebar(window, cx))
                .keyboard_focus_ring(),
        ));

    let center_cluster = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .pl(px(12.0))
        .pr(px(8.0))
        .children(visible_title.map(|title| {
            div()
                .flex_none()
                .max_w(px(title_budget))
                .overflow_hidden()
                .child(
                    Label::new(SharedString::from(title))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(tokens.ui_text(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
        }))
        .children(show_status_pill.then(|| {
            let color = state_color(agent_state, tokens);
            let label = state_label(locale, agent_state);
            let dot = div().flex_none().size(px(6.0)).rounded_full().bg(color);
            let indicator = if matches!(
                agent_state,
                AgentState::Thinking | AgentState::ExecutingTool | AgentState::Cancelling
            ) {
                dot.with_animation("topbar-status-pulse", crate::motion::pulse(), |el, p| {
                    el.opacity(p)
                })
                .into_any_element()
            } else {
                dot.into_any_element()
            };
            div()
                .id("topbar-agent-status")
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .h(px(22.0))
                .px(px(8.0))
                .rounded(px(PILL_RADIUS))
                .bg(color.opacity(0.14))
                .border_1()
                .border_color(color.opacity(0.30))
                .child(indicator)
                .child(
                    Label::new(label)
                        .whitespace_nowrap()
                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color),
                )
                .with_animation("topbar-status-in", crate::motion::pop_in(), |el, p| {
                    el.opacity(crate::motion::settle_opacity(p))
                })
        }))
        .children(worktree_branch.map(|branch| {
            let label = worktree_pill_label(branch, worktree_diff_counts);
            let hover_bg = tokens.tile_hover;
            let keyline = tokens.border_focus;
            let tooltip_label = label.clone();
            let accessibility = label.clone();
            titlebar_interactive(
                div()
                    .id("open-worktree-panel")
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .max_w(px(BRANCH_PILL_WIDTH))
                    .overflow_hidden()
                    .h(px(24.0))
                    .px(px(10.0))
                    .rounded(px(PILL_RADIUS))
                    .bg(tokens.tile)
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .focus_visible(move |s| s.border_color(keyline))
                    .active(|s| s.opacity(0.8))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tooltip_label.clone())
                            .build(window, cx)
                    })
                    .on_click(move |_, window, cx| on_open_worktree(window, cx))
                    .child(Icons::branch(12.0, tokens.text_secondary))
                    .child(
                        Label::new(SharedString::from(accessibility))
                            .min_w(px(0.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(tokens.text_primary),
                    ),
            )
        }));

    let drawer_icon_color = if drawer_open {
        tokens.text_primary
    } else {
        tokens.text_secondary
    };

    let right_cluster = div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(action_gap))
        .pr(px(caption_gap))
        .children(show_quick_open.then(|| {
            let open_folder = quick_open.open_folder.clone();
            let open_editor = quick_open.open_editor.clone();
            let open_terminal = quick_open.open_terminal.clone();
            let folder_tip = top_label(locale, "Open folder", "打开文件夹", "開啟資料夾");
            let editor_tip =
                top_label(locale, "Open in editor", "在编辑器中打开", "在編輯器中開啟");
            let term_tip = top_label(locale, "Open in terminal", "在终端中打开", "在終端機中開啟");
            titlebar_interactive(
                div()
                    .flex()
                    .items_center()
                    .rounded(px(10.))
                    .bg(tokens.tile)
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .p(px(2.))
                    .children(open_folder.map(|cb| {
                        Button::new("topbar-open-folder")
                            .icon(Icons::folder_open(13., tokens.text_secondary))
                            .small()
                            .ghost()
                            .w(px(26.))
                            .h(px(26.))
                            .rounded(px(ITEM_RADIUS))
                            .tooltip(folder_tip)
                            .accessibility_label(folder_tip)
                            .tab_stop(true)
                            .on_click(move |_, window, cx| cb(window, cx))
                            .keyboard_focus_ring()
                    }))
                    .children(open_editor.map(|cb| {
                        Button::new("topbar-open-editor")
                            .icon(Icons::external_link(13., tokens.text_secondary))
                            .small()
                            .ghost()
                            .w(px(26.))
                            .h(px(26.))
                            .rounded(px(ITEM_RADIUS))
                            .tooltip(editor_tip)
                            .accessibility_label(editor_tip)
                            .tab_stop(true)
                            .on_click(move |_, window, cx| cb(window, cx))
                            .keyboard_focus_ring()
                    }))
                    .children(open_terminal.map(|cb| {
                        Button::new("topbar-open-terminal")
                            .icon(Icons::terminal(13., tokens.text_secondary))
                            .small()
                            .ghost()
                            .w(px(26.))
                            .h(px(26.))
                            .rounded(px(ITEM_RADIUS))
                            .tooltip(term_tip)
                            .accessibility_label(term_tip)
                            .tab_stop(true)
                            .on_click(move |_, window, cx| cb(window, cx))
                            .keyboard_focus_ring()
                    })),
            )
        }))
        .child(titlebar_interactive(
            Button::new("open-plans")
                .icon(Icons::files(14.0, tokens.text_secondary))
                .small()
                .ghost()
                .rounded(px(ITEM_RADIUS))
                .tooltip(t(locale, TextKey::PlansTitle))
                .accessibility_label(t(locale, TextKey::PlansTitle))
                .tab_stop(true)
                .on_click(move |_, window, cx| on_open_plans(window, cx))
                .keyboard_focus_ring(),
        ))
        .child(titlebar_interactive(
            div()
                .flex()
                .items_center()
                .rounded(px(10.))
                .bg(tokens.tile)
                .border_1()
                .border_color(tokens.border_subtle)
                .p(px(2.))
                .child(
                    Button::new("topbar-new-task")
                        .icon(Icons::new_task(14., tokens.text_secondary))
                        .small()
                        .ghost()
                        .w(px(26.))
                        .h(px(26.))
                        .rounded(px(ITEM_RADIUS))
                        .tooltip(new_task)
                        .accessibility_label(new_task)
                        .tab_stop(true)
                        .on_click(move |_, window, cx| on_new_task(window, cx))
                        .keyboard_focus_ring(),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(1.0))
                        .h(px(14.0))
                        .mx(px(1.0))
                        .bg(tokens.border_subtle),
                )
                .child(
                    Button::new("open-search")
                        .icon(Icons::search(14.0, tokens.text_secondary))
                        .small()
                        .ghost()
                        .w(px(26.))
                        .h(px(26.))
                        .rounded(px(ITEM_RADIUS))
                        .tooltip(t(locale, TextKey::SearchCommandsTip))
                        .accessibility_label(t(locale, TextKey::SearchCommandsTip))
                        .tab_stop(true)
                        .on_click(move |_, window, cx| on_open_search(window, cx))
                        .keyboard_focus_ring(),
                ),
        ))
        .children(drawer_title_lane.map(|(width, _tab)| {
            // Keep the titlebar space above the right drawer calm and draggable; the drawer's
            // own flush IDE tab strip owns pane switching and closing without duplicate chrome.
            div()
                .id("workspace-titlebar-tab-lane")
                .flex_none()
                .w(px(width))
                .h_full()
        }))
        .child(titlebar_interactive(
            div()
                .rounded(px(ITEM_RADIUS))
                .border_1()
                .border_color(if drawer_open {
                    tokens.border
                } else {
                    tokens.canvas.opacity(0.0)
                })
                .bg(if drawer_open {
                    tokens.tile_hover
                } else {
                    tokens.canvas.opacity(0.0)
                })
                .child(
                    Button::new("toggle-work-drawer")
                        .icon(Icons::panel_right(14.0, drawer_icon_color))
                        .small()
                        .ghost()
                        .rounded(px(ITEM_RADIUS))
                        .tooltip(t(locale, TextKey::ToggleDrawerTip))
                        .accessibility_label(t(locale, TextKey::ToggleDrawerTip))
                        .tab_stop(true)
                        .on_click(move |_, window, cx| on_toggle_drawer(window, cx))
                        .keyboard_focus_ring(),
                ),
        ));

    TitleBar::new()
        .on_close_window(move |_, window, cx| on_close(window, cx))
        .h(px(TOP_BAR_HEIGHT))
        .pl(px(0.0))
        .border_b_0()
        .bg(tokens.canvas)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .h_full()
                .child(left_header)
                .child(center_cluster),
        )
        .child(right_cluster)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::UiThemeMode;

    #[test]
    fn token_usage_sums_and_formats() {
        let usage = TokenUsage {
            prompt: 120,
            completion: 45,
        };
        assert_eq!(usage.total(), 165);
        assert_eq!(usage.summary(), "prompt 120 · completion 45 · total 165");
    }

    #[test]
    fn every_runtime_state_has_a_distinct_label_and_known_palette_colour() {
        let tokens = ThemeTokens::for_mode(UiThemeMode::WarmDark);
        let states = [
            AgentState::Idle,
            AgentState::Thinking,
            AgentState::AwaitingApproval,
            AgentState::ExecutingTool,
            AgentState::Cancelling,
        ];
        let mut labels = Vec::new();
        for state in states {
            let label = state_label(Locale::En, state);
            assert!(!label.is_empty());
            labels.push(label);
            let _ = state_color(state, &tokens);
        }
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), states.len(), "labels must be distinct");
        assert_eq!(
            state_color(AgentState::Thinking, &tokens),
            tokens.status_running
        );
        assert_eq!(
            state_color(AgentState::AwaitingApproval, &tokens),
            tokens.status_approval
        );
        assert_eq!(
            state_color(AgentState::Cancelling, &tokens),
            tokens.status_error
        );
        assert_eq!(state_color(AgentState::Idle, &tokens), tokens.status_idle);
    }

    #[test]
    fn usage_snapshot_mirrors_the_view_model() {
        let mut state = AppState::new("C:/work", "m");
        state.prompt_tokens = 7;
        state.completion_tokens = 9;
        let usage = TokenUsage::from_state(&state);
        assert_eq!(usage.prompt, 7);
        assert_eq!(usage.completion, 9);
    }

    #[test]
    fn context_pill_and_percent_label_format_cleanly() {
        assert_eq!(context_percent_label(0.0), "0%");
        assert_eq!(context_percent_label(0.0003), "<1%");
        assert_eq!(context_percent_label(0.324), "32%");
        assert_eq!(context_pill(0.0, 0, 128_000), "ctx 0% · 0/128k");
        assert_eq!(context_pill(0.42, 53_800, 128_000), "ctx 42% · 53.8k/128k");
        assert_eq!(context_pill(0.999, 900, 128_000), "ctx >99% · 900/128k");
    }

    #[test]
    fn empty_session_hides_zero_context_pill_and_default_title() {
        let zero = TokenUsage {
            prompt: 0,
            completion: 0,
        };
        assert!(!should_show_context_pill(false, 0.0, zero));
        assert!(should_show_context_pill(true, 0.0, zero));
        assert!(should_show_context_pill(
            false,
            0.0,
            TokenUsage {
                prompt: 12,
                completion: 0,
            }
        ));
        assert!(should_show_context_pill(false, 0.05, zero));

        assert_eq!(display_session_title("New chat", false), None);
        assert_eq!(display_session_title("New Session", false), None);
        assert_eq!(display_session_title("   ", false), None);
        assert_eq!(
            display_session_title("Fix parser", false),
            Some("Fix parser")
        );
        assert_eq!(display_session_title("New chat", true), Some("New chat"));
    }

    #[test]
    fn sidebar_control_reaches_the_trailing_edge_then_fits_in_the_collapsed_lane() {
        for width in [0., 8., COLLAPSED_NAV_WIDTH] {
            assert_eq!(sidebar_control_lane_width(width), COLLAPSED_NAV_WIDTH);
        }
        assert_eq!(sidebar_control_lane_width(80.), 80.);
        assert_eq!(sidebar_control_lane_width(274.), 274.);
    }

    #[test]
    fn pane_tab_moves_only_into_a_wide_docked_titlebar() {
        assert_eq!(workspace_tab_lane(1160., 310., 310., false), Some(140.));
        assert_eq!(workspace_tab_lane(1160., 310., 170., false), Some(0.));
        assert_eq!(workspace_tab_lane(800., 310., 310., false), None);
        assert_eq!(workspace_tab_lane(1160., 310., 310., true), None);
        assert_eq!(workspace_tab_lane(1160., 0., 310., false), None);
    }

    #[test]
    fn titlebar_action_spacing_stays_compact_and_interpolates_for_wide_windows() {
        assert_eq!(trailing_chrome_spacing(734.), (4., 8.));
        assert_eq!(trailing_chrome_spacing(910.), (7., 20.5));
        assert_eq!(trailing_chrome_spacing(1160.), (10., 33.));
    }

    #[test]
    fn worktree_pill_formats_branch_with_optional_diff_counts() {
        assert_eq!(worktree_pill_label("quench/1234", None), "quench/1234");
        assert_eq!(
            worktree_pill_label("quench/1234", Some((0, 0))),
            "quench/1234"
        );
        assert_eq!(
            worktree_pill_label("quench/1234", Some((12, 4))),
            "quench/1234 · +12 -4"
        );
    }
}
