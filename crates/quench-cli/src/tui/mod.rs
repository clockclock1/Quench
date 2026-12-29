//! Interactive full-screen TUI runner for `quench-cli`.

pub mod glyphs;
pub mod markdown;
pub mod state;
pub mod theme;
pub mod ui;

use std::io::{self, Stdout};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use futures_util::StreamExt;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use quench_core::{
    AgentConfig, AgentEvent, AgentMode, AgentRuntime, ApprovalDecision, Conversation, CoreError,
    FileSessionStore, PermissionMode, ProviderProfile, SessionId, SessionMeta, SessionPersistence,
    SessionStore, SkillSet, ThinkingLevel, UserCommand, rebuild_conversation,
};

use self::state::{
    CompletionPopup, ModalState, SidePanel, TranscriptEntry, TuiState, agent_mode_label,
    permission_mode_label,
};

/// Options passed from CLI argument parsing into the interactive TUI.
pub struct TuiLaunchOptions {
    pub workspace: PathBuf,
    pub config: AgentConfig,
    pub profiles: Vec<ProviderProfile>,
    pub session_store: Option<Arc<dyn SessionStore>>,
    pub resume_session_id: Option<SessionId>,
    pub continue_latest: bool,
}

/// Restores terminal state on normal return, error, or panic.
struct TerminalGuard {
    restored: bool,
}

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(
            stdout,
            EnterAlternateScreen,
            EnableBracketedPaste,
            EnableMouseCapture
        )?;
        Ok(Self { restored: false })
    }

    fn restore(&mut self) {
        if self.restored {
            return;
        }
        self.restored = true;
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen
        );
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

struct RuntimeHandle {
    command_tx: mpsc::UnboundedSender<UserCommand>,
    event_rx: mpsc::UnboundedReceiver<AgentEvent>,
    task: JoinHandle<Result<(), CoreError>>,
}

impl RuntimeHandle {
    fn spawn(
        config: AgentConfig,
        conversation: Conversation,
        session_id: SessionId,
        store: Option<Arc<dyn SessionStore>>,
    ) -> Result<Self> {
        let persistence = store.map(|s| SessionPersistence::new(session_id, s));
        let (command_tx, event_rx, task) =
            AgentRuntime::spawn_with_session(config, conversation, persistence)?;
        Ok(Self {
            command_tx,
            event_rx,
            task,
        })
    }

    async fn shutdown(self) {
        let _ = self.command_tx.send(UserCommand::Shutdown);
        let _ = tokio::time::timeout(Duration::from_secs(2), self.task).await;
    }
}

/// Runs the interactive full-screen Quench TUI.
pub async fn run(opts: TuiLaunchOptions) -> Result<()> {
    let store = opts.session_store.or_else(|| {
        FileSessionStore::default_location()
            .ok()
            .map(|s| Arc::new(s) as Arc<dyn SessionStore>)
    });

    let (session_id, session_title, records) = load_or_create_session(
        &opts.workspace,
        &opts.config,
        store.as_ref(),
        opts.resume_session_id,
        opts.continue_latest,
    );

    let mut state = TuiState::new(
        opts.workspace.clone(),
        opts.config.clone(),
        opts.profiles,
        session_id.clone(),
        session_title,
    );
    if !records.is_empty() {
        state.load_from_records(&records);
        state.transcript.push(TranscriptEntry::System {
            text: format!(
                "Resumed session {} ({} records)",
                session_id.as_str(),
                records.len()
            ),
        });
    }

    let conversation = if records.is_empty() {
        Conversation::new(opts.config.system_prompt.clone())
    } else {
        rebuild_conversation(opts.config.system_prompt.clone(), &records)
    };

    let mut runtime = RuntimeHandle::spawn(opts.config, conversation, session_id, store.clone())?;

    // Install panic hook that restores the terminal cleanly before printing the panic.
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen
        );
        prev_hook(info);
    }));

    let mut guard = TerminalGuard::enter()?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal: Terminal<CrosstermBackend<Stdout>> = Terminal::new(backend)?;
    terminal.clear()?;

    let mut term_events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let result = loop {
        if let Err(err) = terminal.draw(|f| ui::draw(f, &mut state)) {
            break Err(err.into());
        }
        if state.should_quit {
            break Ok(());
        }

        tokio::select! {
            biased;
            maybe_agent = runtime.event_rx.recv() => {
                let Some(ev) = maybe_agent else { break Ok(()) };
                state.apply_event(ev);
            }
            maybe_term = term_events.next() => {
                let Some(Ok(ev)) = maybe_term else { continue };
                match ev {
                    Event::Key(key) if key.kind != KeyEventKind::Release => {
                        if let Some(next_rt) = handle_key(key, &mut state, &runtime.command_tx, store.as_ref()).await {
                            runtime.shutdown().await;
                            runtime = next_rt;
                        }
                    }
                    Event::Paste(text) => {
                        if let Some(approval) = &mut state.approval {
                            if approval.typing_reason {
                                approval.reason.push_str(&text.replace('\n', " "));
                            }
                        } else if let Some(modal) = &mut state.modal {
                            match modal {
                                ModalState::ModelPicker { filter, selected, .. }
                                | ModalState::SessionPicker { filter, selected, .. } => {
                                    filter.push_str(&text.replace('\n', " "));
                                    *selected = 0;
                                }
                                _ => {}
                            }
                        } else {
                            state.composer.insert_str(&text);
                            state.refresh_popup();
                        }
                    }
                    Event::Mouse(mouse) => handle_mouse(mouse, &mut state),
                    Event::Resize(_, _) => {
                        let _ = terminal.clear();
                    }
                    _ => {}
                }
            }
            _ = tick.tick() => {
                state.spinner_tick = state.spinner_tick.wrapping_add(1);
            }
        }
    };

    runtime.shutdown().await;
    guard.restore();
    result
}

fn load_or_create_session(
    workspace: &std::path::Path,
    config: &AgentConfig,
    store: Option<&Arc<dyn SessionStore>>,
    explicit_id: Option<SessionId>,
    continue_latest: bool,
) -> (SessionId, String, Vec<quench_core::SessionRecord>) {
    if let Some(s) = store {
        if let Some(id) = explicit_id
            && let Ok(Some(meta)) = s.load_meta(&id)
        {
            let records = s.load_records(&id).unwrap_or_default();
            return (meta.id, meta.title, records);
        }
        if continue_latest && let Ok(sessions) = s.list_sessions() {
            let ws_canon = std::fs::canonicalize(workspace).ok();
            if let Some(meta) = sessions.into_iter().find(|m| {
                m.workspace == workspace
                    || ws_canon.as_ref().is_some_and(|c| {
                        std::fs::canonicalize(&m.workspace).ok().as_ref() == Some(c)
                    })
            }) {
                let records = s.load_records(&meta.id).unwrap_or_default();
                return (meta.id, meta.title, records);
            }
        }
        let id = SessionId::generate();
        let meta = SessionMeta::new(id.clone(), "New session", workspace, config.model.clone());
        let _ = s.save_meta(&meta);
        return (id, meta.title, Vec::new());
    }
    (SessionId::generate(), "New session".to_string(), Vec::new())
}

fn handle_mouse(mouse: MouseEvent, state: &mut TuiState) {
    match mouse.kind {
        MouseEventKind::ScrollUp => {
            if let Some(approval) = &mut state.approval {
                approval.diff_scroll = approval.diff_scroll.saturating_sub(3);
            } else {
                state.scroll_up(3);
            }
        }
        MouseEventKind::ScrollDown => {
            if let Some(approval) = &mut state.approval {
                approval.diff_scroll = approval.diff_scroll.saturating_add(3);
            } else {
                state.scroll_down(3);
            }
        }
        _ => {}
    }
}

/// Returns `Some(new_runtime)` when a command replaces the active session/runtime.
async fn handle_key(
    key: KeyEvent,
    state: &mut TuiState,
    command_tx: &mpsc::UnboundedSender<UserCommand>,
    store: Option<&Arc<dyn SessionStore>>,
) -> Option<RuntimeHandle> {
    // 1. Approval modal has highest priority.
    if state.approval.is_some() {
        handle_approval_key(key, state, command_tx);
        return None;
    }

    // 2. Global Ctrl+C handling: cancel active turn, or double-press to quit.
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        if state.modal.is_some() {
            state.modal = None;
            return None;
        }
        if state.is_busy() {
            let _ = command_tx.send(UserCommand::CancelCurrentTurn);
            state.flash(format!("Cancelling current turn{}", state.glyphs.ellipsis));
            state.last_ctrl_c = None;
            return None;
        }
        if state
            .last_ctrl_c
            .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
        {
            state.should_quit = true;
        } else {
            state.last_ctrl_c = Some(Instant::now());
            state.flash("Press Ctrl+C again to exit");
        }
        return None;
    }

    // 3. Active overlay modal (Help / ModelPicker / SessionPicker / Info).
    if state.modal.is_some() {
        return handle_modal_key(key, state, command_tx, store);
    }

    // 4. Global TUI toggles.
    if key.code == KeyCode::BackTab {
        let next = state.cycle_permission_mode();
        let _ = command_tx.send(UserCommand::SetPermissionMode { mode: next });
        state.flash(format!(
            "Permission mode {} {}",
            state.glyphs.arrow,
            permission_mode_label(next)
        ));
        return None;
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('o') => {
                state.expand_tool_output = !state.expand_tool_output;
                state.flash(if state.expand_tool_output {
                    "Tool outputs: expanded"
                } else {
                    "Tool outputs: compact"
                });
                return None;
            }
            KeyCode::Char('t') => {
                state.expand_reasoning = !state.expand_reasoning;
                state.flash(if state.expand_reasoning {
                    "Thinking blocks: expanded"
                } else {
                    "Thinking blocks: collapsed"
                });
                return None;
            }
            KeyCode::Char('g') => {
                state.side_panel = match state.side_panel {
                    SidePanel::None => SidePanel::Todos,
                    SidePanel::Todos => SidePanel::Agents,
                    SidePanel::Agents => SidePanel::None,
                };
                return None;
            }
            KeyCode::Char('d') if state.composer.text.is_empty() && !state.is_busy() => {
                state.should_quit = true;
                return None;
            }
            KeyCode::Char('w') => {
                state.composer.delete_word_back();
                state.refresh_popup();
                return None;
            }
            KeyCode::Char('u') => {
                state.composer.kill_to_start();
                state.refresh_popup();
                return None;
            }
            KeyCode::Char('k') => {
                state.composer.kill_to_end();
                state.refresh_popup();
                return None;
            }
            KeyCode::Char('a') => {
                state.composer.move_home();
                return None;
            }
            KeyCode::Char('e') => {
                state.composer.move_end();
                return None;
            }
            KeyCode::Left => {
                state.composer.move_word_left();
                return None;
            }
            KeyCode::Right => {
                state.composer.move_word_right();
                return None;
            }
            _ => {}
        }
    }

    // 5. Scroll keys.
    match key.code {
        KeyCode::PageUp => {
            state.scroll_up(state.last_viewport_height.saturating_sub(2).max(5));
            return None;
        }
        KeyCode::PageDown => {
            state.scroll_down(state.last_viewport_height.saturating_sub(2).max(5));
            return None;
        }
        _ => {}
    }

    // 6. Active completion popover navigation.
    if let Some(popup) = &mut state.popup {
        match key.code {
            KeyCode::Esc => {
                state.popup = None;
                return None;
            }
            KeyCode::Up => {
                match popup {
                    CompletionPopup::Slash {
                        matches, selected, ..
                    } => {
                        if !matches.is_empty() {
                            *selected = (*selected + matches.len() - 1) % matches.len();
                        }
                    }
                    CompletionPopup::Mention {
                        matches, selected, ..
                    } => {
                        if !matches.is_empty() {
                            *selected = (*selected + matches.len() - 1) % matches.len();
                        }
                    }
                }
                return None;
            }
            KeyCode::Down => {
                match popup {
                    CompletionPopup::Slash {
                        matches, selected, ..
                    } => {
                        if !matches.is_empty() {
                            *selected = (*selected + 1) % matches.len();
                        }
                    }
                    CompletionPopup::Mention {
                        matches, selected, ..
                    } => {
                        if !matches.is_empty() {
                            *selected = (*selected + 1) % matches.len();
                        }
                    }
                }
                return None;
            }
            KeyCode::Tab => {
                state.accept_popup();
                return None;
            }
            KeyCode::Enter
                if !key.modifiers.contains(KeyModifiers::SHIFT)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                let is_exact_slash = match popup {
                    CompletionPopup::Slash {
                        matches, selected, ..
                    } => matches.get(*selected).is_some_and(|&i| {
                        state.composer.text.trim() == state::SLASH_COMMANDS[i].name
                    }),
                    CompletionPopup::Mention { .. } => false,
                };
                if !is_exact_slash {
                    state.accept_popup();
                    return None;
                }
                state.popup = None;
            }
            _ => {}
        }
    }

    // 7. Composer editing & submission.
    match key.code {
        KeyCode::Enter
            if key.modifiers.contains(KeyModifiers::SHIFT)
                || key.modifiers.contains(KeyModifiers::ALT) =>
        {
            state.composer.insert_char('\n');
            state.refresh_popup();
        }
        KeyCode::Enter => {
            let text = state.composer.text.trim().to_string();
            if text.is_empty() {
                return None;
            }
            state.composer.push_history(&text);
            state.composer.clear();
            state.popup = None;
            state.scroll_to_bottom();
            if let Some(rest) = text.strip_prefix('/') {
                return execute_slash_command(rest, state, command_tx, store);
            }
            if state.session_title == "New session" {
                let title: String = text
                    .lines()
                    .next()
                    .unwrap_or(&text)
                    .chars()
                    .take(48)
                    .collect();
                state.session_title = title.clone();
                if let Some(s) = store
                    && let Ok(Some(mut meta)) = s.load_meta(&state.session_id)
                {
                    meta.title = title;
                    let _ = s.save_meta(&meta);
                }
            }
            state
                .transcript
                .push(TranscriptEntry::User { text: text.clone() });
            let _ = command_tx.send(UserCommand::SendMessage {
                content: text,
                images: Vec::new(),
            });
        }
        KeyCode::Backspace => {
            state.composer.backspace();
            state.refresh_popup();
        }
        KeyCode::Delete => {
            state.composer.delete();
            state.refresh_popup();
        }
        KeyCode::Left => {
            state.composer.move_left();
            state.refresh_popup();
        }
        KeyCode::Right => {
            state.composer.move_right();
            state.refresh_popup();
        }
        KeyCode::Up => {
            if !state.composer.move_up_line() {
                state.composer.history_prev();
                state.refresh_popup();
            }
        }
        KeyCode::Down => {
            if !state.composer.move_down_line() {
                state.composer.history_next();
                state.refresh_popup();
            }
        }
        KeyCode::Home => {
            if state.composer.text.is_empty() {
                state.scroll_to_top();
            } else {
                state.composer.move_home();
            }
        }
        KeyCode::End => {
            if state.composer.text.is_empty() {
                state.scroll_to_bottom();
            } else {
                state.composer.move_end();
            }
        }
        KeyCode::Esc => {
            if state.is_busy() {
                let _ = command_tx.send(UserCommand::CancelCurrentTurn);
                state.flash(format!("Cancelling current turn{}", state.glyphs.ellipsis));
            }
        }
        KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            state.composer.insert_char(ch);
            state.refresh_popup();
        }
        _ => {}
    }
    None
}

fn handle_approval_key(
    key: KeyEvent,
    state: &mut TuiState,
    command_tx: &mpsc::UnboundedSender<UserCommand>,
) {
    let Some(mut approval) = state.approval.take() else {
        return;
    };

    if approval.typing_reason {
        match key.code {
            KeyCode::Esc => {
                approval.typing_reason = false;
                state.approval = Some(approval);
            }
            KeyCode::Enter => {
                let reason = (!approval.reason.trim().is_empty())
                    .then(|| approval.reason.trim().to_string());
                let call_id = approval.request.call_id.clone();
                state.record_approval_outcome(&approval.request, false, reason.clone());
                let _ = command_tx.send(UserCommand::RespondApproval {
                    call_id,
                    decision: ApprovalDecision::Reject { reason },
                });
            }
            KeyCode::Backspace => {
                approval.reason.pop();
                state.approval = Some(approval);
            }
            KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                approval.reason.push(ch);
                state.approval = Some(approval);
            }
            _ => state.approval = Some(approval),
        }
        return;
    }

    match key.code {
        KeyCode::Up => {
            approval.selected = (approval.selected + 3) % 4;
            state.approval = Some(approval);
        }
        KeyCode::Down => {
            approval.selected = (approval.selected + 1) % 4;
            state.approval = Some(approval);
        }
        KeyCode::PageUp => {
            approval.diff_scroll = approval.diff_scroll.saturating_sub(6);
            state.approval = Some(approval);
        }
        KeyCode::PageDown => {
            approval.diff_scroll = approval.diff_scroll.saturating_add(6);
            state.approval = Some(approval);
        }
        KeyCode::Char('y') | KeyCode::Char('Y') => {
            state.record_approval_outcome(&approval.request, true, None);
            let _ = command_tx.send(UserCommand::RespondApproval {
                call_id: approval.request.call_id,
                decision: ApprovalDecision::Approve,
            });
        }
        KeyCode::Char('s') | KeyCode::Char('S') => {
            state.record_approval_outcome(&approval.request, true, None);
            let _ = command_tx.send(UserCommand::RespondApproval {
                call_id: approval.request.call_id,
                decision: ApprovalDecision::ApproveForSession,
            });
        }
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
            state.record_approval_outcome(&approval.request, false, None);
            let _ = command_tx.send(UserCommand::RespondApproval {
                call_id: approval.request.call_id,
                decision: ApprovalDecision::Reject { reason: None },
            });
        }
        KeyCode::Char('r') | KeyCode::Char('R') => {
            approval.typing_reason = true;
            state.approval = Some(approval);
        }
        KeyCode::Enter => match approval.selected {
            0 => {
                state.record_approval_outcome(&approval.request, true, None);
                let _ = command_tx.send(UserCommand::RespondApproval {
                    call_id: approval.request.call_id,
                    decision: ApprovalDecision::Approve,
                });
            }
            1 => {
                state.record_approval_outcome(&approval.request, true, None);
                let _ = command_tx.send(UserCommand::RespondApproval {
                    call_id: approval.request.call_id,
                    decision: ApprovalDecision::ApproveForSession,
                });
            }
            2 => {
                state.record_approval_outcome(&approval.request, false, None);
                let _ = command_tx.send(UserCommand::RespondApproval {
                    call_id: approval.request.call_id,
                    decision: ApprovalDecision::Reject { reason: None },
                });
            }
            _ => {
                approval.typing_reason = true;
                state.approval = Some(approval);
            }
        },
        _ => state.approval = Some(approval),
    }
}

fn handle_modal_key(
    key: KeyEvent,
    state: &mut TuiState,
    command_tx: &mpsc::UnboundedSender<UserCommand>,
    store: Option<&Arc<dyn SessionStore>>,
) -> Option<RuntimeHandle> {
    let mut modal = state.modal.take()?;
    match &mut modal {
        ModalState::Help | ModalState::Info { .. } => {
            if matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')) {
                return None;
            }
            state.modal = Some(modal);
        }
        ModalState::ModelPicker {
            items,
            filter,
            selected,
        } => {
            let q = filter.to_lowercase();
            let filtered_indices: Vec<usize> = items
                .iter()
                .enumerate()
                .filter(|(_, m)| {
                    q.is_empty()
                        || m.model.to_lowercase().contains(&q)
                        || m.profile_name.to_lowercase().contains(&q)
                })
                .map(|(i, _)| i)
                .collect();
            match key.code {
                KeyCode::Esc => return None,
                KeyCode::Up => {
                    if !filtered_indices.is_empty() {
                        *selected =
                            (*selected + filtered_indices.len() - 1) % filtered_indices.len();
                    }
                    state.modal = Some(modal);
                }
                KeyCode::Down => {
                    if !filtered_indices.is_empty() {
                        *selected = (*selected + 1) % filtered_indices.len();
                    }
                    state.modal = Some(modal);
                }
                KeyCode::Backspace => {
                    filter.pop();
                    *selected = 0;
                    state.modal = Some(modal);
                }
                KeyCode::Enter => {
                    if let Some(&idx) = filtered_indices.get(*selected) {
                        let choice = &items[idx];
                        apply_model_choice(choice, state, command_tx);
                    }
                    return None;
                }
                KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    filter.push(ch);
                    *selected = 0;
                    state.modal = Some(modal);
                }
                _ => state.modal = Some(modal),
            }
        }
        ModalState::SessionPicker {
            items,
            filter,
            selected,
        } => {
            let q = filter.to_lowercase();
            let filtered_indices: Vec<usize> = items
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    q.is_empty()
                        || s.title.to_lowercase().contains(&q)
                        || s.id.as_str().to_lowercase().contains(&q)
                })
                .map(|(i, _)| i)
                .collect();
            match key.code {
                KeyCode::Esc => return None,
                KeyCode::Up => {
                    if !filtered_indices.is_empty() {
                        *selected =
                            (*selected + filtered_indices.len() - 1) % filtered_indices.len();
                    }
                    state.modal = Some(modal);
                }
                KeyCode::Down => {
                    if !filtered_indices.is_empty() {
                        *selected = (*selected + 1) % filtered_indices.len();
                    }
                    state.modal = Some(modal);
                }
                KeyCode::Backspace => {
                    filter.pop();
                    *selected = 0;
                    state.modal = Some(modal);
                }
                KeyCode::Enter => {
                    if let Some(&idx) = filtered_indices.get(*selected) {
                        let target = items[idx].clone();
                        return switch_session(target, state, store);
                    }
                    return None;
                }
                KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    filter.push(ch);
                    *selected = 0;
                    state.modal = Some(modal);
                }
                _ => state.modal = Some(modal),
            }
        }
    }
    None
}

fn apply_model_choice(
    choice: &state::ModelChoice,
    state: &mut TuiState,
    command_tx: &mpsc::UnboundedSender<UserCommand>,
) {
    if let Some(pid) = &choice.profile_id
        && let Some(profile) = state.profiles.iter().find(|p| &p.id == pid)
    {
        let mut next = profile.to_agent_config(&state.workspace);
        next.model = choice.model.clone();
        next.agent_mode = state.config.agent_mode;
        next.permission_mode = state.config.permission_mode;
        next.thinking_level = state.config.thinking_level;
        next.web_search_backend = state.config.web_search_backend.clone();
        if let Ok(settings_store) = quench_core::FileSettingsStore::default_location() {
            let _ = settings_store.apply_cli_web_preferences(&mut next);
        }
        for (k, v) in &state.config.tool_permissions {
            next.tool_permissions.entry(k.clone()).or_insert(*v);
        }
        next.context_window_tokens = next.effective_context_window_tokens();
        state.config = next.clone();
        let _ = command_tx.send(UserCommand::UpdateConfig { config: next });
    } else {
        state.config = state.config.clone().with_model(choice.model.clone());
        let _ = command_tx.send(UserCommand::UpdateConfig {
            config: state.config.clone(),
        });
    }
    state.flash(format!(
        "Model {} {}",
        state.glyphs.arrow, state.config.model
    ));
}

fn switch_session(
    target: SessionMeta,
    state: &mut TuiState,
    store: Option<&Arc<dyn SessionStore>>,
) -> Option<RuntimeHandle> {
    let records = store
        .and_then(|s| s.load_records(&target.id).ok())
        .unwrap_or_default();
    let conversation = rebuild_conversation(state.config.system_prompt.clone(), &records);
    let rt = RuntimeHandle::spawn(
        state.config.clone(),
        conversation,
        target.id.clone(),
        store.cloned(),
    )
    .ok()?;
    state.session_id = target.id.clone();
    state.session_title = target.title;
    state.load_from_records(&records);
    state.transcript.push(TranscriptEntry::System {
        text: format!(
            "Switched to session {} ({} records)",
            target.id.as_str(),
            records.len()
        ),
    });
    Some(rt)
}

fn execute_slash_command(
    raw: &str,
    state: &mut TuiState,
    command_tx: &mpsc::UnboundedSender<UserCommand>,
    store: Option<&Arc<dyn SessionStore>>,
) -> Option<RuntimeHandle> {
    let mut parts = raw.split_whitespace();
    let cmd = parts.next().unwrap_or("").to_lowercase();
    let arg = parts.collect::<Vec<_>>().join(" ");

    match cmd.as_str() {
        "quit" | "exit" | "q" => {
            state.should_quit = true;
        }
        "help" | "?" => {
            state.modal = Some(ModalState::Help);
        }
        "clear" => {
            state.transcript.clear();
            state.tool_index_by_call.clear();
            state.scroll_to_bottom();
            state.flash("Viewport cleared (session history preserved)");
        }
        "compact" => {
            let _ = command_tx.send(UserCommand::CompactConversation);
            state.transcript.push(TranscriptEntry::System {
                text: format!("Compacting conversation history{}", state.glyphs.ellipsis),
            });
        }
        "model" => {
            if arg.is_empty() {
                state.open_model_picker();
            } else {
                state.config = state.config.clone().with_model(arg.clone());
                let _ = command_tx.send(UserCommand::UpdateConfig {
                    config: state.config.clone(),
                });
                state.flash(format!("Model {} {arg}", state.glyphs.arrow));
            }
        }
        "mode" => {
            let next = match arg.to_lowercase().as_str() {
                "" => state.cycle_agent_mode(),
                "agent" => AgentMode::Agent,
                "plan" => AgentMode::Plan,
                "goal" => AgentMode::Goal,
                other => {
                    state.flash(format!("Unknown mode `{other}` (use agent|plan|goal)"));
                    return None;
                }
            };
            state.config.agent_mode = next;
            let _ = command_tx.send(UserCommand::UpdateConfig {
                config: state.config.clone(),
            });
            state.flash(format!(
                "Mode {} {}",
                state.glyphs.arrow,
                agent_mode_label(next)
            ));
        }
        "permission" | "perm" => {
            let next = match arg.to_lowercase().as_str() {
                "" => state.cycle_permission_mode(),
                "ask" => PermissionMode::Ask,
                "accept-edits" | "edits" => PermissionMode::AcceptEdits,
                "auto" => PermissionMode::Auto,
                other => {
                    state.flash(format!(
                        "Unknown permission `{other}` (use ask|accept-edits|auto)"
                    ));
                    return None;
                }
            };
            state.config.permission_mode = next;
            let _ = command_tx.send(UserCommand::SetPermissionMode { mode: next });
            state.flash(format!(
                "Permission {} {}",
                state.glyphs.arrow,
                permission_mode_label(next)
            ));
        }
        "thinking" | "think" => {
            let next = match arg.to_lowercase().as_str() {
                "" => {
                    state.flash(format!(
                        "Current thinking: {}",
                        state.config.effective_thinking_level().as_str()
                    ));
                    return None;
                }
                other => match ThinkingLevel::parse_id(other) {
                    Some(level) => level,
                    None => {
                        state.flash(format!(
                            "Unknown thinking level `{other}` (off|minimal|low|medium|high|xhigh|max)"
                        ));
                        return None;
                    }
                },
            };
            state.config = state.config.clone().with_thinking_level(next);
            let _ = command_tx.send(UserCommand::UpdateConfig {
                config: state.config.clone(),
            });
            state.flash(format!("Thinking {} {}", state.glyphs.arrow, next.as_str()));
        }
        "todos" => {
            state.side_panel = if state.side_panel == SidePanel::Todos {
                SidePanel::None
            } else {
                SidePanel::Todos
            };
        }
        "agents" => {
            state.side_panel = if state.side_panel == SidePanel::Agents {
                SidePanel::None
            } else {
                SidePanel::Agents
            };
        }
        "skills" => {
            let ws_root = quench_tools::WorkspaceRoot::new(&state.workspace).ok();
            let set = SkillSet::load(ws_root.as_ref());
            let mut rows: Vec<String> = set
                .skill_records()
                .map(|(src, s)| {
                    format!(
                        "{}{} ({}) {} {}",
                        state.glyphs.bullet,
                        s.id,
                        src.as_str(),
                        state.glyphs.dash,
                        s.name
                    )
                })
                .collect();
            rows.sort();
            if rows.is_empty() {
                rows.push("No skills discovered in this workspace or user home.".to_string());
            }
            state.modal = Some(ModalState::Info {
                title: "Skills".to_string(),
                lines: rows,
            });
        }
        "cost" => {
            let window = state.config.effective_context_window_tokens();
            let pct = (state.context_ratio() * 100.0).round() as u32;
            let cost = state
                .estimated_cost()
                .unwrap_or_else(|| "unknown pricing".to_string());
            state.modal = Some(ModalState::Info {
                title: "Session Usage & Cost".to_string(),
                lines: vec![
                    format!("Model: {}", state.config.model),
                    format!("Prompt tokens: {}", state.total_prompt_tokens),
                    format!("Completion tokens: {}", state.total_completion_tokens),
                    format!(
                        "Last context: {} / {} ({pct}%)",
                        state.last_context_prompt_tokens, window
                    ),
                    format!("Estimated cost: {cost}"),
                ],
            });
        }
        "new" => {
            let id = SessionId::generate();
            if let Some(s) = store {
                let meta = SessionMeta::new(
                    id.clone(),
                    "New session",
                    &state.workspace,
                    state.config.model.clone(),
                );
                let _ = s.save_meta(&meta);
            }
            let rt = RuntimeHandle::spawn(
                state.config.clone(),
                Conversation::new(state.config.system_prompt.clone()),
                id.clone(),
                store.cloned(),
            );
            if let Ok(rt) = rt {
                state.session_id = id;
                state.session_title = "New session".to_string();
                state.transcript.clear();
                state.tool_index_by_call.clear();
                state.todos.clear();
                state.work_runs.clear();
                state.total_prompt_tokens = 0;
                state.total_completion_tokens = 0;
                state.last_context_prompt_tokens = 0;
                state.scroll_to_bottom();
                state.flash("Started new session");
                return Some(rt);
            }
            state.flash("Failed to start new session");
        }
        "resume" => {
            let Some(s) = store else {
                state.flash("Session store unavailable");
                return None;
            };
            let sessions = s.list_sessions().unwrap_or_default();
            if !arg.is_empty()
                && let Some(meta) = sessions
                    .iter()
                    .find(|m| m.id.as_str() == arg || m.id.as_str().starts_with(&arg))
                    .cloned()
            {
                return switch_session(meta, state, store);
            }
            state.modal = Some(ModalState::SessionPicker {
                items: sessions,
                filter: arg,
                selected: 0,
            });
        }
        other => {
            state.flash(format!(
                "Unknown command `/{other}` {} try /help",
                state.glyphs.dash
            ));
        }
    }
    None
}
