//! Region 1 — the top work bar.
//!
//! Shows the workspace the kernel is bound to (with the switch button), the model, the runtime
//! state light and the live token usage. It renders a plain snapshot handed in by
//! [`crate::QuenchApp`] and reports clicks back through closures; it never touches the kernel.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::theme::Theme;
use gpui_kit::{App, Hsla, IntoElement, ParentElement, SharedString, Styled, Window, div, px, rgb};

use crate::state::AppState;
use quench_core::AgentState;

/// Human readable label of a runtime state.
pub fn state_label(state: AgentState) -> &'static str {
    match state {
        AgentState::Idle => "Idle",
        AgentState::Thinking => "Thinking",
        AgentState::AwaitingApproval => "Awaiting approval",
        AgentState::ExecutingTool => "Executing tool",
        AgentState::Cancelling => "Cancelling",
    }
}

/// Colour of the runtime state light.
///
/// green (idle) / blue (thinking) / amber (awaiting approval) / violet (running a tool) /
/// red (cancelling).
pub fn state_color(state: AgentState) -> Hsla {
    match state {
        AgentState::Idle => rgb(0x22c55e).into(),
        AgentState::Thinking => rgb(0x3b82f6).into(),
        AgentState::AwaitingApproval => rgb(0xf59e0b).into(),
        AgentState::ExecutingTool => rgb(0x8b5cf6).into(),
        AgentState::Cancelling => rgb(0xef4444).into(),
    }
}

/// Compact token counts rendered on the right of the bar.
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

/// A small filled circle used as a status light.
fn status_light(color: Hsla) -> impl IntoElement {
    div().flex_none().size(px(8.0)).rounded_full().bg(color)
}

///
/// `workspace` is the full path, `worktree_branch` the branch of the active session's isolated
/// worktree (if any) and `usage` the live counters. `on_toggle_sidebar` flips the session list;
/// `on_switch` asks the app to open the directory picker and start a session there. The app is
/// the only place that talks to the kernel.
#[allow(clippy::too_many_arguments)]
pub fn render(
    workspace: &str,
    worktree_branch: Option<&str>,
    model: &str,
    state: AgentState,
    usage: TokenUsage,
    on_toggle_sidebar: impl Fn(&mut Window, &mut App) + 'static,
    on_switch: impl Fn(&mut Window, &mut App) + 'static,
    theme: &Theme,
) -> impl IntoElement {
    let muted = theme.muted_foreground;
    let border = theme.border;

    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .w_full()
        .px(px(16.0))
        .py(px(10.0))
        .border_b_1()
        .border_color(border)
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
                        .tooltip("Show or hide the session list")
                        .on_click(move |_, window, cx| on_toggle_sidebar(window, cx)),
                )
                .child(
                    Button::new("switch-workspace")
                        .label("切换工作区")
                        .small()
                        .outline()
                        .tooltip("Choose another workspace directory")
                        .on_click(move |_, window, cx| on_switch(window, cx)),
                )
                .child(
                    Label::new(workspace.to_string())
                        .secondary(format!("workspace: {workspace}"))
                        .text_sm(),
                )
                .children(worktree_branch.map(|branch| {
                    Label::new(SharedString::from(format!("⎇ {branch}")))
                        .text_sm()
                        .text_color(muted)
                })),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(status_light(state_color(state)))
                        .child(Label::new(state_label(state)).text_sm()),
                )
                .child(div().h(px(14.0)).w(px(1.0)).bg(border))
                .child(Label::new(model.to_string()).text_sm())
                .child(Label::new(usage.summary()).text_sm().text_color(muted)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn every_runtime_state_has_a_distinct_label_and_colour() {
        let states = [
            AgentState::Idle,
            AgentState::Thinking,
            AgentState::AwaitingApproval,
            AgentState::ExecutingTool,
            AgentState::Cancelling,
        ];
        let mut labels = Vec::new();
        let mut colors = Vec::new();
        for state in states {
            let label = state_label(state);
            assert!(!label.is_empty());
            labels.push(label);
            colors.push(format!("{:?}", state_color(state)));
        }
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), states.len(), "labels must be distinct");
        colors.sort();
        colors.dedup();
        assert_eq!(colors.len(), states.len(), "colours must be distinct");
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
}
