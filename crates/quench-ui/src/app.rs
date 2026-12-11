//! The Quench workbench window: a session sidebar next to a four-region conversation column.
//!
//! Layout:
//! 1. `views::sidebar` — every session with its status light, create / rename / delete;
//! 2. `views::top_bar` — sidebar toggle, workspace switch, worktree branch, model, runtime lamp;
//! 3. `views::timeline` — a virtualised chat stream backed by `MessageScroller`;
//! 4. `views::approval` — the human-in-the-loop dock, only while an approval is pending;
//! 5. `views::composer` — the multiline input with an IME-safe Enter, Send / Stop.
//!
//! This module owns no agent logic and no filesystem access. Every intent is reduced by
//! [`WorkbenchState`] into a [`BridgeCommand`] that leaves through [`TokioAgentBridge::send`],
//! and every [`BridgeEvent`] re-enters through [`WorkbenchState::apply_bridge_event`]. Sessions
//! stream concurrently: an event for a background session updates its sidebar badge and its own
//! timeline without ever moving the visible one.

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

use crate::bridge::{BridgeCommand, BridgeEvent, TokioAgentBridge};
use crate::state::{NoticeLevel, WorkbenchEffect, WorkbenchState};
use crate::views::composer::ComposerIntent;
use crate::views::sidebar::SidebarActions;
use crate::views::top_bar::TokenUsage;
use quench_core::{AgentConfig, AgentState, SessionId};

actions!(quench_ui, [CancelTurn]);

/// Preferred width of the workbench window.
pub const WINDOW_WIDTH: f32 = 1160.0;
/// Preferred height of the workbench window.
pub const WINDOW_HEIGHT: f32 = 780.0;
/// Window title.
pub const WINDOW_TITLE: &str = "Quench";

/// How often the event pump polls the bridge receiver.
const EVENT_POLL_INTERVAL: Duration = Duration::from_millis(16);

/// A bridge call appended one row to the active timeline.
const APPENDED: WorkbenchEffect = WorkbenchEffect {
    repaint: true,
    active_scroller_reset: false,
    active_appended: true,
    active_updated_last: false,
};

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

/// The call id of a tool card, used by the timeline toggle callback.
fn card_call_id(item: &crate::state::TimelineItem) -> Option<String> {
    match item {
        crate::state::TimelineItem::ToolCallCard { call_id, .. } => Some(call_id.clone()),
        _ => None,
    }
}

/// The root view of the workbench.
pub struct QuenchApp {
    /// GPUI-free multi-session state.
    workbench: WorkbenchState,
    /// Kernel bridge; `None` when the runtime is not running.
    bridge: Option<TokioAgentBridge>,
    /// Bridge event stream drained by the pump task.
    events: Option<tokio::sync::mpsc::UnboundedReceiver<BridgeEvent>>,
    /// Virtual list powering the timeline.
    scroller: Entity<MessageScrollerState>,
    /// Multiline composer input.
    textarea: Entity<TextareaState>,
    /// Optional rejection reason.
    reason_input: Entity<InputState>,
    /// Inline session-title editor.
    rename_input: Entity<InputState>,
    /// Focus target for the root view (receives `Esc`).
    focus_handle: FocusHandle,
    /// Kept alive so the composer keeps forwarding `Enter` presses.
    _composer_subscription: Subscription,
    /// Background event pump.
    pump: Option<Task<()>>,
    /// Number of timeline items the scroller currently knows about.
    rendered_items: usize,
    /// Startup failure rendered above the timeline, if any.
    startup_error: Option<String>,
    /// Whether the initial `SessionsLoaded` was already turned into an open session.
    initial_sessions_loaded: bool,
}

impl QuenchApp {
    /// Builds the workbench, starting the agent bridge for `config` and loading the sessions.
    pub fn new(config: AgentConfig, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let workbench = WorkbenchState::new(config.workspace.clone(), config.model.clone());
        let (bridge, events, startup_error) = match TokioAgentBridge::start(config.clone()) {
            Ok((bridge, events)) => {
                if let Err(error) = bridge.send(BridgeCommand::LoadSessions) {
                    tracing::warn!(%error, "failed to request the session list");
                }
                (Some(bridge), Some(events), None)
            }
            Err(error) => {
                let message = format!("failed to start the agent runtime: {error}");
                (None, None, Some(message))
            }
        };

        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        let textarea = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx);
            state.set_submit_on_enter(true, cx);
            state
        });
        let reason_input = cx.new(|cx| InputState::new(window, cx));
        let rename_input = cx.new(|cx| InputState::new(window, cx));
        let focus_handle = cx.focus_handle();
        let composer_subscription =
            crate::views::composer::subscribe(&textarea, window, cx, |this, intent, cx| {
                this.handle_composer_intent(intent, cx);
            });

        let mut app = Self {
            workbench,
            bridge,
            events,
            scroller,
            textarea,
            reason_input,
            rename_input,
            focus_handle,
            _composer_subscription: composer_subscription,
            pump: None,
            rendered_items: 0,
            startup_error,
            initial_sessions_loaded: false,
        };
        if let Some(message) = app.startup_error.clone()
            && let Some(state) = app.workbench.active_state_mut()
        {
            state.push_notice(NoticeLevel::Error, message);
        }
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
            self.apply_bridge_event(event, cx);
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
        if self.startup_error.is_none()
            && let Some(state) = self.workbench.active_state_mut()
        {
            state.push_notice(NoticeLevel::Warning, "agent runtime disconnected");
        }
        self.sync_scroller(APPENDED, cx);
        cx.notify();
    }

    /// Reduces one bridge event into the workbench and keeps the scroller in step.
    pub fn apply_bridge_event(&mut self, event: BridgeEvent, cx: &mut Context<Self>) {
        let loaded = matches!(&event, BridgeEvent::SessionsLoaded { .. });
        let created = matches!(&event, BridgeEvent::SessionCreated { .. });
        let effect = self.workbench.apply_bridge_event(event);
        if loaded {
            self.open_initial_session(cx);
        }
        if created && let Some(session_id) = self.workbench.active_session_id.clone() {
            self.dispatch(BridgeCommand::OpenSession { session_id }, cx);
        }
        self.sync_scroller(effect, cx);
        if effect.repaint {
            cx.notify();
        }
    }

    /// Turns the first `SessionsLoaded` into an open session: the newest one, or a fresh one.
    fn open_initial_session(&mut self, cx: &mut Context<Self>) {
        if self.initial_sessions_loaded {
            return;
        }
        self.initial_sessions_loaded = true;
        match self.workbench.sessions.first().map(|meta| meta.id.clone()) {
            Some(id) => {
                if let Some(command) = self.workbench.select_session(&id) {
                    self.dispatch(command, cx);
                }
                self.sync_scroller(WorkbenchEffect::RESET, cx);
            }
            None => {
                let workspace = self.workbench.primary_workspace.clone();
                self.create_session(workspace, false, cx);
            }
        }
    }

    /// Keeps [`MessageScrollerState`] in step with the active [`crate::state::AppState`].
    ///
    /// Streaming only remeasures the last row, so the virtual list keeps its smart sticky-bottom
    /// behaviour instead of yanking a reader who scrolled up back to the tail.
    fn sync_scroller(&mut self, effect: WorkbenchEffect, cx: &mut Context<Self>) {
        let wanted = self
            .workbench
            .active_state()
            .map(|state| state.items.len())
            .unwrap_or(0);
        if effect.active_scroller_reset {
            self.rendered_items = wanted;
            self.scroller
                .update(cx, |scroller, cx| scroller.reset(wanted, cx));
            return;
        }
        if wanted == self.rendered_items {
            if effect.active_updated_last && wanted > 0 {
                self.scroller.update(cx, |scroller, cx| {
                    scroller.remeasure_items(wanted - 1..wanted, cx);
                });
            }
            return;
        }
        if wanted > self.rendered_items && effect.active_appended {
            let delta = wanted - self.rendered_items;
            let appended = self
                .scroller
                .update(cx, |scroller, cx| scroller.append(delta, cx));
            self.rendered_items = wanted;
            if !appended {
                self.scroller
                    .update(cx, |scroller, cx| scroller.reset(wanted, cx));
            }
            return;
        }
        self.rendered_items = wanted;
        self.scroller
            .update(cx, |scroller, cx| scroller.reset(wanted, cx));
    }

    /// Sends one bridge command, surfacing bridge failures as a timeline notice.
    fn dispatch(&mut self, command: BridgeCommand, _cx: &mut Context<Self>) {
        let Some(bridge) = self.bridge.as_ref() else {
            if let Some(state) = self.workbench.active_state_mut() {
                state.push_notice(NoticeLevel::Error, "agent runtime is not running");
            }
            return;
        };
        if let Err(error) = bridge.send(command)
            && let Some(state) = self.workbench.active_state_mut()
        {
            state.push_notice(NoticeLevel::Error, error);
        }
    }

    /// Creates a session in `workspace`, optionally isolated on a git worktree.
    fn create_session(&mut self, workspace: PathBuf, use_worktree: bool, cx: &mut Context<Self>) {
        self.dispatch(
            BridgeCommand::CreateSession {
                workspace,
                title: None,
                use_worktree,
            },
            cx,
        );
        cx.notify();
    }

    fn handle_composer_intent(&mut self, intent: ComposerIntent, cx: &mut Context<Self>) {
        match intent {
            ComposerIntent::Send(text) => {
                if let Some(command) = self.workbench.submit_user_message(&text) {
                    self.dispatch(command, cx);
                    self.sync_scroller(APPENDED, cx);
                }
                cx.notify();
            }
            ComposerIntent::Stop => self.request_cancel(cx),
            ComposerIntent::None => {}
        }
    }

    /// Cancels the running turn of the active session, if any.
    pub fn request_cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(command) = self.workbench.cancel_current_turn() {
            self.dispatch(command, cx);
            self.sync_scroller(APPENDED, cx);
        }
        cx.notify();
    }

    /// The composer's primary button: Send while idle, Stop while a turn runs.
    fn primary_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let busy = self
            .workbench
            .active_state()
            .is_some_and(|state| state.is_busy());
        if busy {
            self.request_cancel(cx);
            return;
        }
        let text = self.textarea.read(cx).value().to_string();
        if let ComposerIntent::Send(text) =
            crate::views::composer::enter_intent(&text, false, false)
        {
            self.textarea.update(cx, |state, cx| {
                state.set_value("", window, cx);
            });
            if let Some(command) = self.workbench.submit_user_message(&text) {
                self.dispatch(command, cx);
                self.sync_scroller(APPENDED, cx);
            }
        }
        cx.notify();
    }

    /// Approves the active session's pending request.
    fn approve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(command) = self.workbench.approve_pending() {
            self.dispatch(command, cx);
            self.sync_scroller(APPENDED, cx);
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
        self.workbench.toggle_sidebar();
        cx.notify();
    }

    /// Switches the visible session and resumes its runtime.
    fn select_session(&mut self, session_id: SessionId, cx: &mut Context<Self>) {
        if let Some(command) = self.workbench.select_session(&session_id) {
            self.dispatch(command, cx);
        }
        self.sync_scroller(WorkbenchEffect::RESET, cx);
        cx.notify();
    }

    /// Opens the inline title editor for `session_id`.
    fn start_rename(&mut self, session_id: SessionId, window: &mut Window, cx: &mut Context<Self>) {
        let title = self
            .workbench
            .session_meta(&session_id)
            .map(|meta| meta.title.clone())
            .unwrap_or_default();
        self.workbench.renaming_session = Some(session_id);
        self.rename_input.update(cx, |state, cx| {
            state.set_value(title, window, cx);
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

    /// Asks the bridge to open a file in the configured editor.
    fn open_in_editor(&mut self, raw_path: &str, line: Option<u32>, cx: &mut Context<Self>) {
        let path = self.workbench.resolve_editor_path(raw_path);
        self.dispatch(BridgeCommand::OpenInEditor { path, line }, cx);
    }

    fn toggle_card(&mut self, call_id: &str, cx: &mut Context<Self>) {
        if let Some(state) = self.workbench.active_state_mut()
            && state.tool_card(call_id).is_some()
        {
            state.toggle_tool_card(call_id);
            cx.notify();
        }
    }

    /// Opens the native directory picker; on success a session starts in the chosen workspace.
    fn switch_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                let _ = this.update_in(cx, |app, _window, cx| {
                    app.on_workspace_picked(path, cx);
                });
            }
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

        SidebarActions {
            create_normal: plain(weak.clone(), |app, _window, cx| {
                let workspace = app.workbench.primary_workspace.clone();
                app.create_session(workspace, false, cx);
            }),
            create_worktree: plain(weak.clone(), |app, _window, cx| {
                let workspace = app.workbench.primary_workspace.clone();
                app.create_session(workspace, true, cx);
            }),
            collapse: plain(weak.clone(), |app, _window, cx| app.toggle_sidebar(cx)),
            select: with(weak.clone(), |app, id, _window, cx| {
                app.select_session(id, cx);
            }),
            start_rename: with(weak.clone(), |app, id, window, cx| {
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
                app.delete_session(id, cx);
            }),
            force_delete: with(weak.clone(), |app, id, _window, cx| {
                app.force_delete_session(id, cx);
            }),
            cancel_delete: plain(weak, |app, _window, cx| app.cancel_delete(cx)),
        }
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

        let active_state = self.workbench.active_state();
        let workspace_display = active_state
            .map(|state| state.workspace.display().to_string())
            .or_else(|| {
                self.workbench
                    .active_meta()
                    .map(|meta| meta.workspace.display().to_string())
            })
            .unwrap_or_else(|| self.workbench.primary_workspace.display().to_string());
        let model = active_state
            .map(|state| state.model.clone())
            .unwrap_or_else(|| self.workbench.default_model.clone());
        let agent_state = active_state
            .map(|state| state.agent_state)
            .unwrap_or(AgentState::Idle);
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
        let pending = active_state.and_then(|state| state.pending_approval.clone());
        let sidebar_visible = !self.workbench.sidebar_collapsed;

        let toggle_handle = weak.clone();
        let top_bar = crate::views::top_bar::render(
            &workspace_display,
            branch.as_deref(),
            &model,
            agent_state,
            usage,
            move |_window: &mut Window, cx: &mut App| {
                let _ = toggle_handle.update(cx, |app, cx| app.toggle_sidebar(cx));
            },
            {
                let switch_handle = weak.clone();
                move |window: &mut Window, cx: &mut App| {
                    let _ = switch_handle.update(cx, |app, cx| app.switch_workspace(window, cx));
                }
            },
            &theme,
        );

        let toggle_card_handle = weak.clone();
        let open_timeline_handle = weak.clone();
        let timeline = crate::views::timeline::render(
            &items,
            self.scroller.clone(),
            move |index: usize, _window: &mut Window, cx: &mut App| {
                let _ = toggle_card_handle.update(cx, |app, cx| {
                    let call_id = app
                        .workbench
                        .active_state()
                        .and_then(|state| state.items.get(index))
                        .and_then(card_call_id);
                    if let Some(call_id) = call_id {
                        app.toggle_card(&call_id, cx);
                    }
                });
            },
            move |text: String, cx: &mut App| {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            },
            move |path: String, line: Option<u32>, _window: &mut Window, cx: &mut App| {
                let _ = open_timeline_handle.update(cx, |app, cx| {
                    app.open_in_editor(&path, line, cx);
                });
            },
            &theme,
        );

        let primary_handle = weak.clone();
        let composer = crate::views::composer::render(
            self.textarea.clone(),
            busy,
            move |window: &mut Window, cx: &mut App| {
                let _ = primary_handle.update(cx, |app, cx| app.primary_action(window, cx));
            },
            &theme,
        );

        let approval = pending.as_ref().map(|request| {
            let approve_handle = weak.clone();
            let reject_handle = weak.clone();
            let cancel_handle = weak.clone();
            let open_handle = weak.clone();
            crate::views::approval::render(
                request,
                self.reason_input.clone(),
                move |window: &mut Window, cx: &mut App| {
                    let _ = approve_handle.update(cx, |app, cx| app.approve(window, cx));
                },
                move |window: &mut Window, cx: &mut App| {
                    let _ = reject_handle.update(cx, |app, cx| app.reject(window, cx));
                },
                move |_window: &mut Window, cx: &mut App| {
                    let _ = cancel_handle.update(cx, |app, cx| app.request_cancel(cx));
                },
                move |path: String, line: Option<u32>, _window: &mut Window, cx: &mut App| {
                    let _ = open_handle.update(cx, |app, cx| app.open_in_editor(&path, line, cx));
                },
                &theme,
            )
        });

        let sidebar = sidebar_visible.then(|| {
            let actions = self.sidebar_actions(weak.clone());
            crate::views::sidebar::render(
                &self.workbench,
                self.rename_input.clone(),
                actions,
                &theme,
            )
        });

        let app_handle = cx.weak_entity();
        let column = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .child(top_bar)
            .child(div().flex_1().min_h(px(0.0)).w_full().child(timeline))
            .children(approval)
            .child(composer);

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
            .flex_row()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .children(sidebar)
            .child(column)
    }
}
