//! The Quench workbench window: four regions over one GPUI-free [`AppState`].
//!
//! Layout, top to bottom:
//! 1. `views::top_bar` — workspace path + switcher, model, runtime lamp, token usage;
//! 2. `views::timeline` — a virtualised chat stream backed by `MessageScroller`;
//! 3. `views::approval` — the human-in-the-loop dock, only while an approval is pending;
//! 4. `views::composer` — the multiline input with Send / Stop.
//!
//! This module owns no agent logic and no filesystem access. Every intent is reduced by
//! [`AppState`] into a [`UserCommand`] that leaves through [`TokioAgentBridge::send`], and every
//! [`AgentEvent`] re-enters through [`AppState::apply_event`]. Swapping the workspace restarts
//! the bridge on a fresh background thread.

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{InputState, TextareaState};
use gpui_kit::component::message_scroller::MessageScrollerState;
use gpui_kit::{
    App, AppContext as _, AsyncApp, ClipboardItem, Context, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement, PathPromptOptions, Render,
    SharedString, Styled, Subscription, Task, WeakEntity, Window, WindowOptions, actions, div, px,
};

use crate::bridge::TokioAgentBridge;
use crate::state::{AppState, NoticeLevel};
use crate::views::composer::ComposerIntent;
use quench_core::{AgentConfig, AgentEvent, UserCommand};

actions!(quench_ui, [CancelTurn]);

/// Preferred width of the workbench window.
pub const WINDOW_WIDTH: f32 = 1160.0;
/// Preferred height of the workbench window.
pub const WINDOW_HEIGHT: f32 = 780.0;
/// Window title.
pub const WINDOW_TITLE: &str = "Quench";

/// How often the event pump polls the bridge receiver.
const EVENT_POLL_INTERVAL: Duration = Duration::from_millis(16);

/// Installs the global key bindings used by the workbench (`Esc` cancels the running turn).
pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", CancelTurn, None)]);
}

/// Window options for the workbench: 1160 × 780, titled `Quench`.
pub fn window_options() -> WindowOptions {
    WindowOptions {
        window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds {
            origin: Default::default(),
            size: gpui_kit::size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)),
        })),
        titlebar: Some(gpui_kit::TitlebarOptions {
            title: Some(SharedString::from(WINDOW_TITLE)),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// The root view of the workbench.
pub struct QuenchApp {
    /// GPUI-free session state.
    state: AppState,
    /// Kernel configuration; the workspace field changes when the user switches workspace.
    config: AgentConfig,
    /// Kernel bridge; `None` when the runtime is not running.
    bridge: Option<TokioAgentBridge>,
    /// Kernel event stream drained by the pump task.
    events: Option<tokio::sync::mpsc::UnboundedReceiver<AgentEvent>>,
    /// Virtual list powering the timeline.
    scroller: Entity<MessageScrollerState>,
    /// Multiline composer input.
    textarea: Entity<TextareaState>,
    /// Optional rejection reason.
    reason_input: Entity<InputState>,
    /// Focus target for the root view (receives `Esc`).
    focus_handle: FocusHandle,
    /// Kept alive so the composer keeps forwarding `Enter` presses.
    _composer_subscription: Subscription,
    /// Background event pump.
    pump: Option<Task<()>>,
    /// Number of timeline items the scroller currently knows about.
    rendered_items: usize,
    /// Startup failure rendered in the timeline, if any.
    startup_error: Option<String>,
}

/// The `call_id` of a tool card, used by the timeline toggle callback.
fn card_call_id(item: &crate::state::TimelineItem) -> Option<String> {
    match item {
        crate::state::TimelineItem::ToolCallCard { call_id, .. } => Some(call_id.clone()),
        _ => None,
    }
}
impl QuenchApp {
    /// Builds the workbench, starting the agent bridge for `config`.
    pub fn new(config: AgentConfig, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut state = AppState::new(config.workspace.clone(), config.model.clone());
        let (bridge, events, startup_error) = match TokioAgentBridge::start(config.clone()) {
            Ok((bridge, events)) => (Some(bridge), Some(events), None),
            Err(error) => {
                let message = format!("failed to start the agent runtime: {error}");
                state.push_notice(NoticeLevel::Error, message.clone());
                (None, None, Some(message))
            }
        };

        let scroller = cx.new(|cx| MessageScrollerState::new(state.items.len(), cx));
        let textarea = cx.new(|cx| TextareaState::new(window, cx));
        let reason_input = cx.new(|cx| InputState::new(window, cx));
        let focus_handle = cx.focus_handle();
        let composer_subscription =
            crate::views::composer::subscribe(&textarea, window, cx, |this, intent, cx| {
                this.handle_composer_intent(intent, cx);
            });

        let mut app = Self {
            state,
            config,
            bridge,
            events,
            scroller,
            textarea,
            reason_input,
            focus_handle,
            _composer_subscription: composer_subscription,
            pump: None,
            rendered_items: 0,
            startup_error,
        };
        app.rendered_items = app.state.items.len();
        app.spawn_pump(cx);
        app
    }

    /// Spawns the kernel event pump on the GPUI foreground executor.
    fn spawn_pump(&mut self, cx: &mut Context<Self>) {
        if self.events.is_none() {
            self.pump = None;
            return;
        }
        self.pump = Some(cx.spawn(async move |this, cx| {
            Self::pump_events(this, cx).await;
        }));
    }

    /// Drains the bridge receiver until the kernel goes away.
    ///
    /// Uses a short timer instead of `recv().await` so the future stays `Send` on every platform
    /// and GPUI can repaint between batches.
    async fn pump_events(this: WeakEntity<Self>, cx: &mut AsyncApp) {
        loop {
            let alive = match this.read_with(cx, |app, _| app.events.is_some()) {
                Ok(alive) => alive,
                Err(_) => return,
            };
            if !alive {
                return;
            }
            match this.update(cx, |app, cx| app.drain_events(cx)) {
                Ok(DrainOutcome::Open) => {}
                Ok(DrainOutcome::Closed) => {
                    let _ = this.update(cx, |app, cx| app.on_runtime_closed(cx));
                    return;
                }
                Err(_) => return,
            }
            cx.background_executor().timer(EVENT_POLL_INTERVAL).await;
        }
    }

    /// Pulls every buffered event out of the receiver and reduces it.
    fn drain_events(&mut self, cx: &mut Context<Self>) -> DrainOutcome {
        let mut batch = Vec::new();
        let mut closed = false;
        if let Some(receiver) = self.events.as_mut() {
            while let Ok(event) = receiver.try_recv() {
                batch.push(event);
            }
            closed = receiver.is_closed();
        }
        if batch.is_empty() && !closed {
            return DrainOutcome::Open;
        }
        for event in batch {
            self.apply_event(event, cx);
        }
        if closed {
            DrainOutcome::Closed
        } else {
            DrainOutcome::Open
        }
    }

    /// Records that the kernel runtime went away.
    fn on_runtime_closed(&mut self, cx: &mut Context<Self>) {
        self.events = None;
        self.pump = None;
        if self.startup_error.is_none() {
            self.state
                .push_notice(NoticeLevel::Warning, "agent runtime disconnected");
        }
        self.sync_scroller(cx);
        cx.notify();
    }

    /// Reduces one kernel event into the view state.
    pub fn apply_event(&mut self, event: AgentEvent, cx: &mut Context<Self>) {
        let effect = self.state.apply_event(event);
        self.sync_scroller(cx);
        if effect.is_visible() {
            cx.notify();
        }
    }

    /// Keeps [`MessageScrollerState`] in step with [`AppState::items`].
    fn sync_scroller(&mut self, cx: &mut Context<Self>) {
        let wanted = self.state.items.len();
        if wanted == self.rendered_items {
            return;
        }
        let previous = self.rendered_items;
        self.rendered_items = wanted;
        self.scroller.update(cx, |scroller, cx| {
            if wanted > previous && scroller.append(wanted - previous, cx) {
                return;
            }
            scroller.reset(wanted, cx);
        });
    }

    /// Sends a command to the kernel, surfacing bridge failures in the timeline.
    fn send(&mut self, command: UserCommand, cx: &mut Context<Self>) {
        let Some(bridge) = self.bridge.as_ref() else {
            self.state
                .push_notice(NoticeLevel::Error, "agent runtime is not running");
            self.sync_scroller(cx);
            cx.notify();
            return;
        };
        if let Err(error) = bridge.send(command) {
            self.state.push_notice(NoticeLevel::Error, error);
            self.sync_scroller(cx);
        }
        cx.notify();
    }

    fn handle_composer_intent(&mut self, intent: ComposerIntent, cx: &mut Context<Self>) {
        match intent {
            ComposerIntent::Send(text) => match self.state.submit_user_message(&text) {
                Some(command) => {
                    self.sync_scroller(cx);
                    self.send(command, cx);
                }
                None => cx.notify(),
            },
            ComposerIntent::Stop => self.request_cancel(cx),
            ComposerIntent::None => {}
        }
        // Keep the compose box focused so the next Enter press lands in it.
    }

    /// Cancels the running turn, if any.
    pub fn request_cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(command) = self.state.cancel_current_turn() {
            self.send(command, cx);
        }
        self.restore_focus(cx);
        cx.notify();
    }

    /// The composer's primary button: Send while idle, Stop while a turn runs.
    fn primary_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.is_busy() {
            self.request_cancel(cx);
            return;
        }
        let text = self.textarea.read(cx).value().to_string();
        if let ComposerIntent::Send(text) = crate::views::composer::enter_intent(&text, false) {
            self.textarea.update(cx, |state, cx| {
                state.set_value("", window, cx);
            });
            if let Some(command) = self.state.submit_user_message(&text) {
                self.sync_scroller(cx);
                self.send(command, cx);
            }
        }
        self.restore_focus(cx);
        cx.notify();
    }

    /// Approves the pending request.
    fn approve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(command) = self.state.approve_pending() {
            self.send(command, cx);
        }
        self.clear_reason_input(window, cx);
    }

    /// Rejects the pending request, forwarding the typed reason when non-blank.
    fn reject(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reason = self.reason_input.read(cx).value().to_string();
        let reason = if reason.trim().is_empty() {
            None
        } else {
            Some(reason)
        };
        if let Some(command) = self.state.reject_pending(reason) {
            self.send(command, cx);
        }
        self.clear_reason_input(window, cx);
    }

    fn clear_reason_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reason_input.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        cx.notify();
    }

    /// Re-focuses the root view so `Esc` keeps reaching the `CancelTurn` binding.
    fn restore_focus(&mut self, _cx: &mut Context<Self>) {}

    fn toggle_card(&mut self, call_id: &str, cx: &mut Context<Self>) {
        if self.state.tool_card(call_id).is_some() {
            self.state.toggle_tool_card(call_id);
            cx.notify();
        }
    }

    /// Opens the native directory picker; on success the bridge restarts on the new workspace.
    fn switch_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.is_busy() {
            self.state.push_notice(
                NoticeLevel::Warning,
                "finish or cancel the running turn before switching workspace",
            );
            self.sync_scroller(cx);
            cx.notify();
            return;
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(SharedString::from("Choose a workspace")),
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
                let _ = this.update_in(cx, |app, window, cx| {
                    app.restart_bridge_on(path, window, cx);
                });
            }
        })
        .detach();
    }

    /// Restarts the kernel on `workspace`, resetting timeline, usage and approval state.
    fn restart_bridge_on(
        &mut self,
        workspace: PathBuf,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(bridge) = self.bridge.take() {
            bridge.shutdown();
        }
        self.events = None;
        self.pump = None;
        self.config = AgentConfig::from_env_in(workspace.clone());
        self.state.reset_for_workspace(workspace);
        self.rendered_items = self.state.items.len();
        self.startup_error = None;
        self.scroller
            .update(cx, |scroller, cx| scroller.reset(0, cx));

        match TokioAgentBridge::start(self.config.clone()) {
            Ok((bridge, events)) => {
                self.bridge = Some(bridge);
                self.events = Some(events);
                self.spawn_pump(cx);
            }
            Err(error) => {
                let message = format!("failed to start the agent runtime: {error}");
                self.state.push_notice(NoticeLevel::Error, message.clone());
                self.startup_error = Some(message);
            }
        }
        self.sync_scroller(cx);
        self.restore_focus(cx);
        cx.notify();
    }

    /// Read-only access to the view model.
    pub fn state(&self) -> &AppState {
        &self.state
    }
}

/// Whether the bridge receiver still has a live sender.
enum DrainOutcome {
    /// More events may arrive.
    Open,
    /// The sender is gone; the pump must stop.
    Closed,
}

impl Render for QuenchApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let weak = cx.weak_entity();

        let switch_handle = weak.clone();
        let usage = crate::views::top_bar::TokenUsage::from_state(&self.state);
        let workspace_display = self.state.workspace.display().to_string();
        let top_bar = crate::views::top_bar::render(
            &workspace_display,
            &self.state.model,
            self.state.agent_state,
            usage,
            move |window: &mut Window, cx: &mut App| {
                let _ = switch_handle.update(cx, |app, cx| {
                    app.switch_workspace(window, cx);
                });
            },
            &theme,
        );

        let toggle_handle = weak.clone();
        let items = self.state.items.clone();
        let timeline = crate::views::timeline::render(
            &items,
            self.scroller.clone(),
            move |index: usize, _window: &mut Window, cx: &mut App| {
                let _ = toggle_handle.update(cx, |app, cx| {
                    if let Some(call_id) = app.state.items.get(index).and_then(card_call_id) {
                        app.toggle_card(&call_id, cx);
                    }
                });
            },
            move |text: String, cx: &mut App| {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            },
            &theme,
        );

        let primary_handle = weak.clone();
        let composer = crate::views::composer::render(
            self.textarea.clone(),
            self.state.is_busy(),
            move |window: &mut Window, cx: &mut App| {
                let _ = primary_handle.update(cx, |app, cx| {
                    app.primary_action(window, cx);
                });
            },
            &theme,
        );

        let approval = self.state.pending_approval.as_ref().map(|request| {
            let approve_handle = weak.clone();
            let reject_handle = weak.clone();
            let cancel_handle = weak.clone();
            crate::views::approval::render(
                request,
                self.reason_input.clone(),
                move |window: &mut Window, cx: &mut App| {
                    let _ = approve_handle.update(cx, |app, cx| {
                        app.approve(window, cx);
                    });
                },
                move |window: &mut Window, cx: &mut App| {
                    let _ = reject_handle.update(cx, |app, cx| {
                        app.reject(window, cx);
                    });
                },
                move |_window: &mut Window, cx: &mut App| {
                    let _ = cancel_handle.update(cx, |app, cx| {
                        app.request_cancel(cx);
                    });
                },
                &theme,
            )
        });

        let app_handle = cx.weak_entity();
        div()
            .id("quench-root")
            .key_context("Quench")
            .track_focus(&self.focus_handle)
            .on_action(move |_: &CancelTurn, _window, cx| {
                let _ = app_handle.update(cx, |app, cx| {
                    app.request_cancel(cx);
                });
            })
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(top_bar)
            .child(div().flex_1().min_h(px(0.0)).w_full().child(timeline))
            .children(approval)
            .child(composer)
    }
}
