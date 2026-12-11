//! The minimal Quench window: a status panel driven entirely by kernel events.
//!
//! This module holds no agent logic. It renders the workspace path, the model name, the live
//! [`AgentState`] and forwards user intents to the kernel through [`TokioAgentBridge::send`].

use gpui_kit::component::badge::Badge;
use gpui_kit::component::button::Button;
use gpui_kit::component::label::Label;
use gpui_kit::{Context, IntoElement, ParentElement, Render, Styled, Window, div, px, rgb};

use quench_core::{AgentConfig, AgentEvent, AgentState, UserCommand};

use crate::bridge::TokioAgentBridge;

/// What the panel shows for the most recent kernel activity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelActivity {
    /// Nothing happened yet.
    Waiting,
    /// Assistant text is streaming; the payload is the accumulated text.
    Text(String),
    /// A tool call was requested.
    Tool(String),
    /// The turn finished with the final assistant message.
    Completed(String),
    /// The turn was cancelled.
    Cancelled,
    /// The kernel reported an error.
    Error(String),
}

impl PanelActivity {
    /// One-line summary rendered under the badge.
    pub fn summary(&self) -> String {
        match self {
            Self::Waiting => "waiting for a command".to_string(),
            Self::Text(text) => format!("assistant: {text}"),
            Self::Tool(name) => format!("tool call: {name}"),
            Self::Completed(text) => format!("completed: {text}"),
            Self::Cancelled => "turn cancelled".to_string(),
            Self::Error(message) => format!("error: {message}"),
        }
    }
}

/// Applies one kernel event to the panel state; returns true when the view must repaint.
///
/// Kept free of GPUI types so it can be unit tested without a window.
pub fn apply_event(
    state: &mut AgentState,
    activity: &mut PanelActivity,
    event: AgentEvent,
) -> bool {
    match event {
        AgentEvent::StateChanged { state: next } => {
            *state = next;
            true
        }
        AgentEvent::TextDelta { delta, .. } => {
            match activity {
                PanelActivity::Text(text) => text.push_str(&delta),
                other => *other = PanelActivity::Text(delta),
            }
            true
        }
        AgentEvent::ToolCallRequested { tool_name, .. } => {
            *activity = PanelActivity::Tool(tool_name);
            true
        }
        AgentEvent::TurnCompleted { final_text, .. } => {
            *activity = PanelActivity::Completed(final_text);
            true
        }
        AgentEvent::TurnCancelled { .. } => {
            *activity = PanelActivity::Cancelled;
            true
        }
        AgentEvent::Error { message, .. } => {
            *activity = PanelActivity::Error(message);
            true
        }
        // Usage, command output, tool results and approvals do not change the probe panel.
        AgentEvent::UsageUpdated { .. }
        | AgentEvent::CommandOutput { .. }
        | AgentEvent::ToolCallFinished { .. }
        | AgentEvent::ApprovalPending { .. } => false,
    }
}

/// Human readable badge text for a runtime state.
pub fn state_label(state: AgentState) -> &'static str {
    match state {
        AgentState::Idle => "Idle",
        AgentState::Thinking => "Thinking",
        AgentState::AwaitingApproval => "Awaiting approval",
        AgentState::ExecutingTool => "Executing tool",
        AgentState::Cancelling => "Cancelling",
    }
}

/// Badge colour for a runtime state.
fn state_color(state: AgentState) -> gpui_kit::Hsla {
    match state {
        AgentState::Idle => rgb(0x22c55e).into(),
        AgentState::Thinking => rgb(0x3b82f6).into(),
        AgentState::AwaitingApproval => rgb(0xf59e0b).into(),
        AgentState::ExecutingTool => rgb(0x8b5cf6).into(),
        AgentState::Cancelling => rgb(0xef4444).into(),
    }
}

/// The single window of Milestone 2 step 1.
pub struct QuenchApp {
    /// Live kernel state badge.
    state: AgentState,
    /// Latest activity summary.
    activity: PanelActivity,
    /// Workspace root shown in the panel.
    workspace: String,
    /// Model identifier shown in the panel.
    model: String,
    /// Kernel bridge; `None` when the kernel could not be started.
    bridge: Option<TokioAgentBridge>,
    /// Visible error when the bridge failed to start.
    startup_error: Option<String>,
}

impl QuenchApp {
    /// Builds the panel and starts the kernel bridge, draining events on the GPUI executor.
    pub fn new(config: AgentConfig, cx: &mut Context<Self>) -> Self {
        let workspace = config.workspace.display().to_string();
        let model = config.model.clone();

        match TokioAgentBridge::start(config) {
            Ok((bridge, mut event_rx)) => {
                cx.spawn(async move |this, cx| {
                    while let Some(event) = event_rx.recv().await {
                        let updated = this.update(cx, |app, cx| {
                            if apply_event(&mut app.state, &mut app.activity, event) {
                                cx.notify();
                            }
                        });
                        if updated.is_err() {
                            break;
                        }
                    }
                })
                .detach();
                Self {
                    state: AgentState::Idle,
                    activity: PanelActivity::Waiting,
                    workspace,
                    model,
                    bridge: Some(bridge),
                    startup_error: None,
                }
            }
            Err(error) => Self {
                state: AgentState::Idle,
                activity: PanelActivity::Error(format!("kernel failed to start: {error}")),
                workspace,
                model,
                bridge: None,
                startup_error: Some(error.to_string()),
            },
        }
    }

    /// Renders the kernel startup failure, if any.
    pub fn startup_error(&self) -> Option<&str> {
        self.startup_error.as_deref()
    }

    /// Sends a probe command (`CancelCurrentTurn`) to prove the bridge is wired both ways.
    fn probe(&mut self, cx: &mut Context<Self>) {
        let result = match &self.bridge {
            Some(bridge) => bridge.send(UserCommand::CancelCurrentTurn),
            None => Err("kernel is not running".to_string()),
        };
        match result {
            Ok(()) => self.activity = PanelActivity::Tool("probe: CancelCurrentTurn".to_string()),
            Err(error) => self.activity = PanelActivity::Error(error),
        }
        cx.notify();
    }
}

impl Render for QuenchApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .size_full()
            .p(px(20.0))
            .child(Label::new("Quench").text_xl())
            .child(Label::new("workspace").secondary(self.workspace.clone()))
            .child(Label::new("model").secondary(self.model.clone()))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(Badge::new().count(1).color(state_color(self.state)))
                    .child(Label::new(state_label(self.state))),
            )
            .child(Label::new(self.activity.summary()))
            .child(
                Button::new("probe")
                    .label("Probe kernel (cancel current turn)")
                    .outline()
                    .on_click(cx.listener(|this, _, _window, cx| this.probe(cx))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_event_tracks_state_and_activity() {
        let mut state = AgentState::Idle;
        let mut activity = PanelActivity::Waiting;

        assert!(apply_event(
            &mut state,
            &mut activity,
            AgentEvent::StateChanged {
                state: AgentState::Thinking
            }
        ));
        assert_eq!(state, AgentState::Thinking);

        apply_event(
            &mut state,
            &mut activity,
            AgentEvent::TextDelta {
                turn_id: 1,
                delta: "hello ".to_string(),
            },
        );
        apply_event(
            &mut state,
            &mut activity,
            AgentEvent::TextDelta {
                turn_id: 1,
                delta: "world".to_string(),
            },
        );
        assert_eq!(activity, PanelActivity::Text("hello world".to_string()));

        let repaint = apply_event(
            &mut state,
            &mut activity,
            AgentEvent::UsageUpdated {
                turn_id: 1,
                prompt_tokens: 3,
                completion_tokens: 4,
            },
        );
        assert!(!repaint, "usage updates must not force a repaint");
    }

    #[test]
    fn state_labels_cover_every_variant() {
        for state in [
            AgentState::Idle,
            AgentState::Thinking,
            AgentState::AwaitingApproval,
            AgentState::ExecutingTool,
            AgentState::Cancelling,
        ] {
            assert!(!state_label(state).is_empty());
        }
    }
}
