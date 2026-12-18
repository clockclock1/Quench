//! Minimal 40px split integrated title bar matching both sidebar and main canvas.
//!
//! Layout inside `gpui_kit::component::TitleBar` (`h = 40px`):
//! - Left rail header (`248px` when sidebar is open, `bg = sidebar`): sidebar toggle + `Quench`
//!   brand mark; collapses cleanly into a compact left header when the sidebar is hidden;
//! - Center draggable canvas strip (`bg = canvas`): truncated session title (suppressed when empty)
//!   + optional clickable Worktree pill (`[branch] <name> · +N -M`);
//! - Right action cluster (left of native Min/Max/Close controls): plan artifacts, Search
//!   (`Ctrl+K`), Context occupancy pill (only when `usage > 0%`, toggles Context Inspector), and
//!   Right Drawer toggle.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::TitleBar;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::{
    App, Hsla, InteractiveElement as _, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use quench_core::AgentState;

use crate::i18n::{self, Locale, TextKey, t};
use crate::icons::Icons;
use crate::state::AppState;
use crate::theme::{
    ITEM_RADIUS, PILL_RADIUS, TEXT_SMALL_PX, TEXT_UI_PX, TOP_BAR_HEIGHT, ThemeTokens,
};

const BRAND_LANE_WIDTH: f32 = 118.;
const BRANCH_PILL_WIDTH: f32 = 140.;

fn brand_lane_width(sidebar_width: f32) -> f32 {
    sidebar_width.max(BRAND_LANE_WIDTH)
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
    let percent = (ratio.clamp(0.0, 1.0) * 100.0).round() as u32;
    format!("{percent}%")
}

/// Detailed context tooltip string (`ctx 42% · 53.8k/128k`).
pub fn context_pill(ratio: f32, used_tokens: u64, window_tokens: u32) -> String {
    let percent = (ratio.clamp(0.0, 1.0) * 100.0).round() as u32;
    format!(
        "ctx {percent}% · {}/{}",
        short_tokens(used_tokens),
        short_tokens(u64::from(window_tokens))
    )
}

/// Whether the context occupancy capsule should be rendered.
///
/// Never renders a noisy `0%` pill when no tokens have been reported or estimated yet.
pub fn should_show_context_pill(
    _has_messages: bool,
    context_ratio: f32,
    usage: TokenUsage,
) -> bool {
    let percent = (context_ratio.clamp(0.0, 1.0) * 100.0).round() as u32;
    usage.total() > 0 || percent > 0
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
    sidebar_collapsed: bool,
    sidebar_width: f32,
    drawer_open: bool,
    worktree_branch: Option<&str>,
    worktree_diff_counts: Option<(usize, usize)>,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    on_toggle_sidebar: impl Fn(&mut Window, &mut App) + 'static,
    on_open_worktree: impl Fn(&mut Window, &mut App) + 'static,
    on_open_search: impl Fn(&mut Window, &mut App) + 'static,
    on_toggle_drawer: impl Fn(&mut Window, &mut App) + 'static,
    on_open_plans: impl Fn(&mut Window, &mut App) + 'static,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let left_reserved = brand_lane_width(sidebar_width);
    let branch_reserved = if worktree_branch.is_some() {
        BRANCH_PILL_WIDTH
    } else {
        0.
    };
    // Right action buttons (~108px) + native Windows controls (~148px) + padding (~32px).
    let title_budget = (viewport_width - left_reserved - branch_reserved - 288.0).clamp(0.0, 460.0);
    let visible_title = (title_budget >= 48.0)
        .then(|| display_session_title(session_title, has_messages).map(str::to_string))
        .flatten();

    let brand_group = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(
            Button::new("toggle-sidebar")
                .icon(Icons::sidebar(15.0, tokens.text_secondary))
                .small()
                .ghost()
                .tooltip(t(locale, TextKey::ToggleSidebarTip))
                .accessibility_label(t(locale, TextKey::ToggleSidebarTip))
                .tab_stop(true)
                .on_click(move |_, window, cx| on_toggle_sidebar(window, cx)),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(Icons::brand(14.0, tokens.accent))
                .child(
                    Label::new("Quench")
                        .text_size(tokens.ui_text(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                ),
        );

    // Keep one brand/button subtree and a fixed minimum lane throughout the
    // transition. The toggle stays under the pointer during a rapid second click.
    let show_sidebar_seam = !sidebar_collapsed && sidebar_width >= BRAND_LANE_WIDTH;
    let left_header = div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .w(px(left_reserved))
        .h_full()
        .pl(px(12.0))
        .pr(px(6.0))
        .bg(if show_sidebar_seam {
            tokens.workbench_rail()
        } else {
            tokens.canvas
        })
        .border_r_1()
        .border_color(if show_sidebar_seam {
            tokens.border_subtle
        } else {
            tokens.canvas
        })
        .child(brand_group);

    let center_cluster = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .pl(px(16.0))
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
                        .text_size(tokens.ui_text(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
        }))
        .children(worktree_branch.map(|branch| {
            let label = worktree_pill_label(branch, worktree_diff_counts);
            let hover_bg = tokens.tile_hover;
            let tooltip_label = label.clone();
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
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tooltip_label.clone())
                        .build(window, cx)
                })
                .on_click(move |_, window, cx| on_open_worktree(window, cx))
                .child(Icons::branch(12.0, tokens.text_secondary))
                .child(
                    Label::new(SharedString::from(label))
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_primary),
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
        .gap(px(4.0))
        .pr(px(8.0))
        .child(
            Button::new("open-plans")
                .icon(Icons::files(14.0, tokens.text_secondary))
                .small()
                .ghost()
                .rounded(px(ITEM_RADIUS))
                .tooltip(t(locale, TextKey::PlansTitle))
                .accessibility_label(t(locale, TextKey::PlansTitle))
                .on_click(move |_, window, cx| on_open_plans(window, cx)),
        )
        .child(
            Button::new("open-search")
                .icon(Icons::search(14.0, tokens.text_secondary))
                .small()
                .ghost()
                .rounded(px(ITEM_RADIUS))
                .tooltip(t(locale, TextKey::SearchCommandsTip))
                .accessibility_label(t(locale, TextKey::SearchCommandsTip))
                .on_click(move |_, window, cx| on_open_search(window, cx)),
        )
        .child(
            div()
                .rounded(px(ITEM_RADIUS))
                .bg(if drawer_open {
                    tokens.tile_hover
                } else {
                    tokens.canvas
                })
                .child(
                    Button::new("toggle-work-drawer")
                        .icon(Icons::panel_right(14.0, drawer_icon_color))
                        .small()
                        .ghost()
                        .rounded(px(ITEM_RADIUS))
                        .tooltip(t(locale, TextKey::ToggleDrawerTip))
                        .accessibility_label(t(locale, TextKey::ToggleDrawerTip))
                        .on_click(move |_, window, cx| on_toggle_drawer(window, cx)),
                ),
        );

    TitleBar::new()
        .on_close_window(move |_, window, cx| on_close(window, cx))
        .h(px(TOP_BAR_HEIGHT))
        .pl(px(0.0))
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
        assert_eq!(context_percent_label(0.324), "32%");
        assert_eq!(context_pill(0.0, 0, 128_000), "ctx 0% · 0/128k");
        assert_eq!(context_pill(0.42, 53_800, 128_000), "ctx 42% · 53.8k/128k");
        assert_eq!(context_pill(0.999, 900, 128_000), "ctx 100% · 900/128k");
    }

    #[test]
    fn empty_session_hides_zero_context_pill_and_default_title() {
        let zero = TokenUsage {
            prompt: 0,
            completion: 0,
        };
        assert!(!should_show_context_pill(false, 0.0, zero));
        assert!(!should_show_context_pill(true, 0.0, zero));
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
    fn sidebar_animation_never_shrinks_the_brand_lane_below_its_toggle() {
        for width in [0., 8., 80., BRAND_LANE_WIDTH] {
            assert_eq!(brand_lane_width(width), BRAND_LANE_WIDTH);
        }
        assert_eq!(brand_lane_width(274.), 274.);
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
