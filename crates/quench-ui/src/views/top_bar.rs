//! Minimal 46px header bar matching the main canvas surface.
//!
//! Left: sidebar toggle button + truncated active session title + optional clickable `⎇ <branch>`
//! pill (when isolated on a worktree).
//! Right: compact context occupancy capsule (status dot + `32%`, click to compact) + `⚙` settings
//! icon button. Long workspace paths and model/profile pickers live in the floating composer.

use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::{App, Hsla, IntoElement, ParentElement, SharedString, Styled, Window, div, px};
use quench_core::AgentState;

use crate::state::AppState;
use crate::theme::{PILL_RADIUS, TEXT_SMALL_PX, TEXT_UI_PX, TOP_BAR_HEIGHT, ThemeTokens};

/// Human-readable label of a runtime state.
pub fn state_label(state: AgentState) -> &'static str {
    match state {
        AgentState::Idle => "Idle",
        AgentState::Thinking => "Thinking",
        AgentState::AwaitingApproval => "Awaiting approval",
        AgentState::ExecutingTool => "Executing tool",
        AgentState::Cancelling => "Cancelling",
    }
}

/// Low-saturation status colour for `state`.
pub fn state_color(state: AgentState, tokens: &ThemeTokens) -> Hsla {
    tokens.agent_state_color(state)
}

/// Compact token counts used for tooltip diagnostics.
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

/// Renders the minimal 46px header bar.
#[allow(clippy::too_many_arguments)]
pub fn render(
    session_title: &str,
    worktree_branch: Option<&str>,
    state: AgentState,
    busy: bool,
    usage: TokenUsage,
    context_ratio: f32,
    context_tooltip: &str,
    on_toggle_sidebar: impl Fn(&mut Window, &mut App) + 'static,
    on_open_worktree: impl Fn(&mut Window, &mut App) + 'static,
    on_compact: impl Fn(&mut Window, &mut App) + 'static,
    on_open_settings: impl Fn(&mut Window, &mut App) + 'static,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let dot_color = state_color(state, tokens);
    let pct_text = context_percent_label(context_ratio);
    let ctx_tip = format!(
        "{context_tooltip} · {} · {} · Click to compact",
        state_label(state),
        usage.summary()
    );

    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .w_full()
        .h(px(TOP_BAR_HEIGHT))
        .px(px(14.0))
        .bg(tokens.canvas)
        .border_b_1()
        .border_color(tokens.border.opacity(0.45))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    Button::new("toggle-sidebar")
                        .label("☰")
                        .small()
                        .ghost()
                        .tooltip("Toggle sidebar")
                        .on_click(move |_, window, cx| on_toggle_sidebar(window, cx)),
                )
                .child(
                    div()
                        .min_w(px(0.0))
                        .max_w(px(420.0))
                        .overflow_hidden()
                        .child(
                            Label::new(SharedString::from(session_title.to_string()))
                                .text_size(px(TEXT_UI_PX))
                                .text_color(tokens.text_primary),
                        ),
                )
                .children(worktree_branch.map(|branch| {
                    Button::new("open-worktree-panel")
                        .label(SharedString::from(format!("⎇ {branch}")))
                        .small()
                        .outline()
                        .rounded(px(PILL_RADIUS))
                        .tooltip("Review worktree diff & merge back to base branch")
                        .on_click(move |_, window, cx| on_open_worktree(window, cx))
                })),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    Button::new("compact-conversation")
                        .small()
                        .ghost()
                        .rounded(px(PILL_RADIUS))
                        .disabled(busy)
                        .tooltip(SharedString::from(ctx_tip))
                        .on_click(move |_, window, cx| on_compact(window, cx))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .child(div().flex_none().size(px(7.0)).rounded_full().bg(dot_color))
                                .child(
                                    Label::new(SharedString::from(pct_text))
                                        .text_size(px(TEXT_SMALL_PX))
                                        .text_color(tokens.text_secondary),
                                ),
                        ),
                )
                .child(
                    Button::new("open-settings")
                        .label("⚙")
                        .small()
                        .ghost()
                        .tooltip("Settings")
                        .on_click(move |_, window, cx| on_open_settings(window, cx)),
                ),
        )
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
            let label = state_label(state);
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
}
