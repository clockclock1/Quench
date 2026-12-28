//! Minimal 40px split integrated title bar matching both sidebar and main canvas.
//!
//! Layout inside `gpui_kit::component::TitleBar` (`h = 40px`):
//! - Left rail header: Quench branding and a trailing sidebar toggle; when collapsed,
//!   only the toggle remains at the leading edge;
//! - Center draggable canvas strip (`bg = canvas`): truncated session title (localized new-task title when empty)
//!   + optional clickable Worktree pill (`[branch] <name> · +N -M`);
//! - Right action cluster (before native Min/Max/Close): search and the right drawer toggle.

use super::controls::FocusVisibleButton as _;
use gpui_kit::AnimationExt as _;
use gpui_kit::component::TitleBar;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::{Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, FontWeight, Hsla, InteractiveElement as _, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div, px,
};
use quench_core::AgentState;

use crate::i18n::{self, Locale, TextKey, t};
use crate::icons::Icons;
use crate::state::AppState;
use crate::theme::{
    ITEM_RADIUS, PILL_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, TEXT_UI_PX, TOP_BAR_HEIGHT, ThemeTokens,
};

const COLLAPSED_NAV_WIDTH: f32 = 34.;
const BRANCH_PILL_WIDTH: f32 = 196.;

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

fn sidebar_control_lane_width(sidebar_width: f32) -> f32 {
    sidebar_width.max(COLLAPSED_NAV_WIDTH)
}

// Keep the toggle in a fixed slot immediately before the system caption controls.
// Opening the dock may only add width on the *left* of that slot.
const ACTION_GAP: f32 = 4.;
const CAPTION_INSET: f32 = 6.;
const TOGGLE_HIT_SIZE: f32 = 24.;

/// Space for the shared dock tabs in the window titlebar. Keep room for
/// system buttons, search, the pane toggle and a genuine window drag surface.
/// A narrow drawer may borrow a little space from the session title so the
/// active tab and the two fixed actions stay usable.
pub(crate) fn workspace_tab_lane(
    window_width: f32,
    visible_width: f32,
    sidebar_width: f32,
) -> Option<f32> {
    const MIN_TABS: f32 = 160.;
    // GPUI custom Windows titlebar: measured end of the strip to the outer window edge,
    // including the three caption buttons, pane toggle, padding and gaps.
    const CAPTION_AND_TOGGLE: f32 = 138.;
    const OTHER_CHROME_AND_DRAG: f32 = 138.;
    let available = window_width
        - sidebar_control_lane_width(sidebar_width)
        - CAPTION_AND_TOGGLE
        - OTHER_CHROME_AND_DRAG;
    (visible_width > 0. && available >= MIN_TABS)
        .then(|| (visible_width - CAPTION_AND_TOGGLE).clamp(MIN_TABS, available))
}

/// Work-panel focus mode removes the conversation header as well as the chat.
/// The search and left rail toggle remain accessible before the work tabs.
pub(crate) fn workspace_caption_layout(
    width: f32,
    panel: f32,
    left: f32,
    maximized: bool,
) -> (Option<f32>, f32) {
    if !maximized {
        return (workspace_tab_lane(width, panel, left), left);
    }
    // On a visible navigation rail, let search use its trailing space so the
    // first tab lines up with the expanded workspace. On a compact window keep
    // a short leading lane for navigation, search and dragging.
    let sidebar = (left - 74.).max(COLLAPSED_NAV_WIDTH);
    let available = (width - sidebar - 64. - 138.).max(0.);
    let tabs = (panel - 138.).min(available);
    ((tabs >= 140.).then_some(tabs), sidebar)
}

/// Blend the two caption allocations on the same display tick as the drawer.
/// Both ends leave the fixed system-control and drawer-toggle slot untouched.
pub(crate) fn workspace_caption_layout_phase(
    width: f32,
    panel: f32,
    left: f32,
    focus: f32,
) -> (Option<f32>, f32) {
    let split = workspace_caption_layout(width, panel, left, false);
    if focus <= 0. {
        return split;
    }
    let full = workspace_caption_layout(width, panel, left, true);
    if focus >= 1. {
        return full;
    }
    let mix = |a: f32, b: f32| a + (b - a) * focus;
    let lane = match (split.0, full.0) {
        (Some(a), Some(b)) => Some(mix(a, b)),
        (a, b) => a.or(b),
    };
    (lane, mix(split.1, full.1))
}

/// Infer the unclipped title lane from this frame's width/opacity, not the
/// previous or next target. That keeps search and tabs continuous if an
/// opening drawer is expanded, then closed, before reaching either target.
pub(crate) fn unmasked_caption_width(
    viewport: f32,
    sampled: f32,
    reveal: f32,
    initial: f32,
) -> f32 {
    if reveal > 0.001 {
        (sampled / reveal).clamp(0., viewport)
    } else {
        initial.min(viewport)
    }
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

/// Shared callback invoked by IDE mode titlebar controls.
pub type TopBarAction = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

/// Top-bar controls for IDE mode (left file explorer + project-scoped session switcher).
pub struct IdeTopBar {
    /// Whether IDE mode is currently active.
    pub enabled: bool,
    /// Display name of the active project/folder.
    pub project_name: String,
    /// Number of sessions belonging strictly to the active project.
    pub session_count: usize,
    /// Whether the project-scoped session switcher dropdown is currently open.
    pub session_menu_open: bool,
    /// Toggle between standard session-rail layout and IDE layout.
    pub on_toggle_mode: TopBarAction,
    /// Open native folder/project picker in IDE mode.
    pub on_open_folder: TopBarAction,
    /// Toggle the project-scoped session switcher dropdown.
    pub on_toggle_session_menu: TopBarAction,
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
    focus_progress: f32,
    drawer_title_lane: Option<(f32, gpui_kit::AnyElement)>,
    worktree_branch: Option<&str>,
    worktree_diff_counts: Option<(usize, usize)>,
    ide_bar: Option<IdeTopBar>,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    on_toggle_sidebar: impl Fn(&mut Window, &mut App) + 'static,
    on_open_worktree: impl Fn(&mut Window, &mut App) + 'static,
    on_open_search: impl Fn(&mut Window, &mut App) + 'static,
    on_toggle_drawer: impl Fn(&mut Window, &mut App) + 'static,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let drawer_maximized = focus_progress >= 1.;
    let left_reserved = sidebar_control_lane_width(sidebar_width);
    let new_task = super::sidebar::new_task_label(locale);
    let ide_enabled = ide_bar.as_ref().is_some_and(|ide| ide.enabled);
    let branch_reserved = if worktree_branch.is_some() {
        BRANCH_PILL_WIDTH
    } else {
        0.
    };
    let ide_reserved = if ide_enabled { 184.0 } else { 0.0 };
    let extra_chrome = drawer_title_lane
        .as_ref()
        .map_or(0., |(width, _)| *width + ACTION_GAP);
    let show_status_pill =
        !drawer_maximized && agent_state != AgentState::Idle && viewport_width >= 760.;
    let status_reserved = if show_status_pill { 108.0 } else { 0.0 };
    let title_budget = (viewport_width
        - left_reserved
        - branch_reserved
        - status_reserved
        - ide_reserved
        - 248.0
        - extra_chrome)
        .clamp(0.0, 460.0);
    let visible_title = (!drawer_maximized && title_budget >= 48.0).then(|| {
        display_session_title(session_title, has_messages)
            .unwrap_or(new_task)
            .to_owned()
    });

    let brand = div()
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(Icons::brand_mark(20.0))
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

    let ide_toggle_button = ide_bar.as_ref().map(|ide| {
        let on_toggle_ide = ide.on_toggle_mode.clone();
        let active = ide.enabled;
        let tip = if active {
            super::settings::model_copy(
                locale,
                "Exit IDE mode (show session list)",
                "退出 IDE 模式（返回会话列表）",
                "退出 IDE 模式（返回工作階段列表）",
            )
        } else {
            super::settings::model_copy(
                locale,
                "IDE mode (file explorer + chat)",
                "IDE 模式（左侧文件管理器 + 右侧对话）",
                "IDE 模式（左側檔案總管 + 右側對話）",
            )
        };
        let label = super::settings::model_copy(locale, "IDE", "IDE", "IDE");
        titlebar_interactive(
            Button::new("toggle-ide-mode")
                .debug_selector(|| "topbar-ide-toggle".into())
                .icon(Icons::code(
                    13.0,
                    if active {
                        tokens.accent
                    } else {
                        tokens.text_secondary
                    },
                ))
                .label(label)
                .small()
                .ghost()
                .selected(active)
                .h(px(26.0))
                .px(px(8.0))
                .rounded(px(ITEM_RADIUS))
                .tooltip(tip)
                .accessibility_label(tip)
                .tab_stop(true)
                .on_click(move |_, window, cx| on_toggle_ide(window, cx))
                .keyboard_focus_ring(),
        )
    });

    let center_cluster = div()
        .opacity(1. - focus_progress.clamp(0., 1.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .pl(px(12.0))
        .pr(px(8.0))
        .children(
            ide_bar
                .as_ref()
                .filter(|ide| ide.enabled && !drawer_maximized)
                .map(|ide| {
                    let on_open_folder = ide.on_open_folder.clone();
                    let folder_name = ide.project_name.clone();
                    let hover_bg = tokens.tile_hover;
                    let keyline = tokens.border_focus;
                    let folder_tip = super::settings::model_copy(
                        locale,
                        "Open or switch project folder",
                        "打开或切换项目文件夹",
                        "開啟或切換專案資料夾",
                    );
                    titlebar_interactive(
                        div()
                            .id("ide-open-folder-top")
                            .debug_selector(|| "ide-open-folder-top".into())
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .max_w(px(164.0))
                            .overflow_hidden()
                            .h(px(24.0))
                            .px(px(8.0))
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
                                gpui_kit::component::tooltip::Tooltip::new(folder_tip)
                                    .build(window, cx)
                            })
                            .on_click(move |_, window, cx| on_open_folder(window, cx))
                            .child(Icons::folder_open(12.0, tokens.accent))
                            .child(
                                Label::new(SharedString::from(folder_name))
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                    .text_color(tokens.text_primary),
                            ),
                    )
                }),
        )
        .children(visible_title.map(|title| {
            if let Some(ide) = ide_bar.as_ref().filter(|ide| ide.enabled) {
                let on_toggle_menu = ide.on_toggle_session_menu.clone();
                let count = ide.session_count;
                let open = ide.session_menu_open;
                let hover_bg = tokens.tile_hover;
                let keyline = tokens.border_focus;
                let tip = super::settings::model_copy(
                    locale,
                    "Switch chat in this project",
                    "切换当前项目中的会话",
                    "切換目前專案中的工作階段",
                );
                return titlebar_interactive(
                    div()
                        .id("ide-session-switcher")
                        .debug_selector(|| "ide-session-switcher".into())
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .max_w(px(title_budget.max(96.0)))
                        .overflow_hidden()
                        .h(px(26.0))
                        .px(px(9.0))
                        .rounded(px(ITEM_RADIUS))
                        .bg(if open {
                            tokens.tile_hover
                        } else {
                            tokens.canvas.opacity(0.0)
                        })
                        .border_1()
                        .border_color(if open {
                            tokens.border
                        } else {
                            tokens.border_subtle
                        })
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .focus_visible(move |s| s.border_color(keyline))
                        .tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx)
                        })
                        .on_click(move |_, window, cx| on_toggle_menu(window, cx))
                        .child(
                            Label::new(SharedString::from(title))
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(tokens.ui_text(TEXT_UI_PX))
                                .text_color(tokens.text_primary),
                        )
                        .children((count > 0).then(|| {
                            Label::new(SharedString::from(count.to_string()))
                                .flex_none()
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted)
                        }))
                        .child(if open {
                            Icons::chevron_up(12.0, tokens.text_secondary)
                        } else {
                            Icons::chevron_down(12.0, tokens.text_secondary)
                        }),
                )
                .into_any_element();
            }
            let anim_id = SharedString::from(format!("topbar-title-in-{title}"));
            div()
                .relative()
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
                .with_animation(anim_id, crate::motion::pop_in(), |el, p| {
                    el.top(px(crate::motion::slide_up(p, 4.0)))
                        .opacity(crate::motion::settle_opacity(p))
                })
                .into_any_element()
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
                .relative()
                .with_animation("topbar-status-in", crate::motion::pop_in(), |el, p| {
                    el.top(px(crate::motion::slide_up(p, 3.0)))
                        .opacity(crate::motion::settle_opacity(p))
                })
        }))
        .children(worktree_branch.filter(|_| !drawer_maximized).map(|branch| {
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
        .gap(px(ACTION_GAP))
        .pr(px(CAPTION_INSET))
        .children(ide_toggle_button)
        .child(titlebar_interactive(
            Button::new("open-search")
                .debug_selector(|| "topbar-search".into())
                .icon(Icons::search(14., tokens.text_secondary))
                .small()
                .ghost()
                .w(px(28.))
                .h(px(28.))
                .rounded(px(ITEM_RADIUS))
                .tooltip(t(locale, TextKey::SearchCommandsTip))
                .accessibility_label(t(locale, TextKey::SearchCommandsTip))
                .tab_stop(true)
                .on_click(move |_, window, cx| on_open_search(window, cx))
                .keyboard_focus_ring(),
        ))
        .children(drawer_title_lane.map(|(width, strip)| {
            // Only tab and action hitboxes intercept the titlebar's native drag.
            // Leave the spare lane itself transparent to native caption gestures.
            div()
                .id("workspace-titlebar-tab-lane")
                .debug_selector(|| "titlebar-dock-lane".into())
                .overflow_hidden()
                .flex_none()
                .w(px(width))
                .h_full()
                .child(strip)
        }))
        .child(titlebar_interactive(
            div()
                .id("titlebar-drawer-toggle-slot")
                .size(px(TOGGLE_HIT_SIZE + 2.))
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
                        .debug_selector(|| "topbar-drawer-toggle".into())
                        .icon(Icons::panel_right(14.0, drawer_icon_color))
                        .small()
                        .size(px(TOGGLE_HIT_SIZE))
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

#[cfg(all(test, windows, feature = "ui-test-support"))]
#[path = "native_dock_motion_probe.rs"]
mod native_dock_motion_probe;

#[cfg(all(test, feature = "ui-test-support"))]
#[path = "top_bar_window_tests.rs"]
mod dock_window_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::UiThemeMode;

    #[cfg(feature = "ui-test-support")]
    #[gpui_kit::test]
    fn titlebar_search_and_drawer_remain_interactive_without_the_shortcut_groups(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{AppContext as _, Context, Render};
        use std::{cell::Cell, rc::Rc};
        struct Bar(Rc<Cell<u8>>);
        impl Render for Bar {
            fn render(&mut self, w: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let search = self.0.clone();
                let toggle = self.0.clone();
                super::render(
                    Locale::En,
                    f32::from(w.viewport_size().width),
                    "Fixture",
                    true,
                    AgentState::Idle,
                    false,
                    180.,
                    false,
                    0.,
                    None,
                    None,
                    None,
                    None,
                    |_, _| {},
                    |_, _| {},
                    |_, _| {},
                    move |_, _| search.set(search.get() + 1),
                    move |_, _| toggle.set(toggle.get() + 2),
                    &ThemeTokens::for_mode(UiThemeMode::PureWhite),
                )
                .into_any_element()
            }
        }
        cx.update(gpui_kit::init);
        let count = Rc::new(Cell::new(0));
        let result = count.clone();
        let (_, v) = cx.add_window_view(|w, cx| {
            let bar = cx.new(|_| Bar(result));
            gpui_kit::base::Root::new(bar, w, cx)
        });
        for width in [760., 1250.] {
            v.simulate_resize(gpui_kit::size(px(width), px(640.)));
            v.run_until_parked();
            v.update(|w, cx| w.draw(cx).clear(cx));
            let search = v.debug_bounds("topbar-search").unwrap();
            let drawer = v.debug_bounds("topbar-drawer-toggle").unwrap();
            assert!(search.right() <= drawer.left() && drawer.left() - search.right() <= px(14.));
            for pos in [search.center(), drawer.center()] {
                v.simulate_click(pos, Default::default());
            }
        }
        assert_eq!(
            count.get(),
            6,
            "search and drawer toggle respond at both widths"
        );
    }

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
    fn dock_tabs_share_caption_space_without_crowding_window_controls() {
        assert_eq!(workspace_tab_lane(1160., 500., 240.), Some(362.));
        assert_eq!(workspace_tab_lane(1160., 300., 240.), Some(162.));
        assert_eq!(workspace_tab_lane(760., 300., 0.), Some(162.));
        assert_eq!(workspace_tab_lane(500., 300., 0.), Some(162.));
        assert_eq!(workspace_tab_lane(460., 300., 0.), None);
        assert_eq!(workspace_tab_lane(1160., 0., 240.), None);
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
