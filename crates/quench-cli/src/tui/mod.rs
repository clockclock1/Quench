//! Interactive full-screen TUI runner for `quench-cli`.

pub mod clipboard;
pub mod glyphs;
pub mod i18n;
pub mod markdown;
pub mod state;
pub mod theme;
pub mod ui;

use std::io::{self, Stdout, Write as _};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use crossterm::terminal::{
    Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use crossterm::{execute, queue};
use futures_util::StreamExt;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use quench_core::session::SessionExecution;
use quench_core::session_model::SessionModel;
use quench_core::{
    AgentConfig, AgentEvent, AgentMode, AgentRuntime, ApprovalDecision, Conversation, CoreError,
    DEFAULT_RELEASE_REPO, DownloadedUpdate, FileSessionStore, FileSettingsStore, PermissionMode,
    ProviderProfile, ReleaseInfo, SessionId, SessionMeta, SessionPersistence, SessionStore,
    SettingsStore, SkillSet, ThinkingLevel, UserCommand, rebuild_conversation, updates,
};

use self::state::{
    CompletionPopup, ContextAction, ContextMenuState, ModalState, SidePanel, TranscriptEntry,
    TuiState, UpdateAction, UpdatePhase,
};

/// Options passed from CLI argument parsing into the interactive TUI.
pub struct TuiLaunchOptions {
    pub workspace: PathBuf,
    pub config: AgentConfig,
    pub profiles: Vec<ProviderProfile>,
    pub language: Option<String>,
    pub session_store: Option<Arc<dyn SessionStore>>,
    pub resume_session_id: Option<SessionId>,
    pub continue_latest: bool,
    pub explicit_mode: bool,
    pub explicit_permission: bool,
    pub explicit_model: bool,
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
            Clear(ClearType::All),
            MoveTo(0, 0),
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
            Show,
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

enum TuiUpdateEvent {
    CheckFinished {
        interactive: bool,
        result: Result<(ReleaseInfo, Option<DownloadedUpdate>, u64), String>,
    },
    DownloadProgress {
        asset: String,
        received: u64,
        total: u64,
    },
    DownloadFinished {
        asset: String,
        result: Result<DownloadedUpdate, String>,
    },
}

fn load_saved_proxy() -> Option<quench_core::NetworkProxyConfig> {
    FileSettingsStore::default_location()
        .ok()
        .and_then(|s| s.load_settings().ok().flatten())
        .map(|saved| saved.proxy)
}

const TUI_RELAUNCH_FILE: &str = "tui-relaunch.json";
const TUI_RELAUNCH_MAX_AGE_MS: u64 = 5 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TuiRelaunchContext {
    pub workspace: PathBuf,
    pub session_id: Option<String>,
    pub created_at_ms: u64,
}

fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn save_relaunch_context_in(
    dir: &std::path::Path,
    workspace: &std::path::Path,
    session_id: &SessionId,
    created_at_ms: u64,
) {
    if !workspace.is_dir() {
        return;
    }
    let _ = std::fs::create_dir_all(dir);
    let payload = serde_json::json!({
        "workspace": workspace.to_string_lossy(),
        "session_id": session_id.as_str(),
        "created_at_ms": created_at_ms,
    });
    if let Ok(bytes) = serde_json::to_vec(&payload) {
        let _ = std::fs::write(dir.join(TUI_RELAUNCH_FILE), bytes);
    }
}

fn clear_relaunch_context_in(dir: &std::path::Path) {
    let _ = std::fs::remove_file(dir.join(TUI_RELAUNCH_FILE));
}

fn consume_relaunch_context_in(
    dir: &std::path::Path,
    current_dir: &std::path::Path,
    install_dir: Option<&std::path::Path>,
    now_ms: u64,
) -> Option<TuiRelaunchContext> {
    let path = dir.join(TUI_RELAUNCH_FILE);
    let raw = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let created_at_ms = value.get("created_at_ms")?.as_u64()?;
    if now_ms.saturating_sub(created_at_ms) > TUI_RELAUNCH_MAX_AGE_MS {
        return None;
    }
    let install = install_dir?;
    let install_canon = std::fs::canonicalize(install).ok();
    if !workspace_matches(current_dir, install, install_canon.as_deref()) {
        return None;
    }
    let workspace = PathBuf::from(value.get("workspace")?.as_str()?);
    if !workspace.is_dir() {
        return None;
    }
    let session_id = value
        .get("session_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some(TuiRelaunchContext {
        workspace,
        session_id,
        created_at_ms,
    })
}

/// Consumes any fresh one-shot relaunch state saved right before a TUI in-place update.
pub(crate) fn consume_relaunch_context(
    current_dir: &std::path::Path,
) -> Option<TuiRelaunchContext> {
    let dir = quench_core::paths::data_root().ok()?.join("updates");
    let install_dir = quench_core::paths::install_root().ok();
    consume_relaunch_context_in(&dir, current_dir, install_dir.as_deref(), now_epoch_ms())
}

fn update_cache_dir() -> Result<PathBuf, String> {
    let dir = quench_core::paths::data_root()
        .map_err(|e| e.to_string())?
        .join("updates");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

fn spawn_update_check(bg_tx: mpsc::UnboundedSender<TuiUpdateEvent>, interactive: bool) {
    tokio::spawn(async move {
        let result = async {
            let proxy = load_saved_proxy();
            let release = updates::check_latest_release(
                DEFAULT_RELEASE_REPO,
                env!("CARGO_PKG_VERSION"),
                proxy.as_ref(),
            )
            .await
            .map_err(|e| e.to_string())?;
            let mut cached = None;
            let mut partial = 0u64;
            if release.has_update
                && let Some(asset) =
                    updates::pick_platform_asset(&release.assets, std::env::consts::OS)
                && let Ok(dir) = update_cache_dir()
                && let Ok(status) =
                    updates::inspect_cached_release(asset, &dir, proxy.as_ref()).await
            {
                match status {
                    updates::CachedDownload::Verified { package, .. } => cached = Some(package),
                    updates::CachedDownload::Partial { received } => partial = received,
                    updates::CachedDownload::Missing => {}
                }
            }
            Ok((release, cached, partial))
        }
        .await;
        let _ = bg_tx.send(TuiUpdateEvent::CheckFinished {
            interactive,
            result,
        });
    });
}

fn spawn_update_download(
    bg_tx: mpsc::UnboundedSender<TuiUpdateEvent>,
    asset: quench_core::ReleaseAsset,
    cancel: tokio_util::sync::CancellationToken,
) {
    let asset_name = asset.name.clone();
    tokio::spawn(async move {
        let result = async {
            let proxy = load_saved_proxy();
            let dir = update_cache_dir()?;
            let progress_tx = bg_tx.clone();
            let progress_name = asset_name.clone();
            updates::download_and_verify_release_with_progress(
                &asset,
                &dir,
                proxy.as_ref(),
                &cancel,
                move |received, total| {
                    let _ = progress_tx.send(TuiUpdateEvent::DownloadProgress {
                        asset: progress_name.clone(),
                        received,
                        total,
                    });
                },
            )
            .await
            .map_err(|e| e.to_string())
        }
        .await;
        let _ = bg_tx.send(TuiUpdateEvent::DownloadFinished {
            asset: asset_name,
            result,
        });
    });
}

fn apply_bg_event(ev: TuiUpdateEvent, state: &mut TuiState) {
    let loc = state.locale;
    match ev {
        TuiUpdateEvent::CheckFinished {
            interactive,
            result,
        } => {
            state.update_busy = false;
            match result {
                Ok((release, cached, partial)) => {
                    if release.has_update {
                        state.available_update_tag = Some(release.tag_name.clone());
                    } else {
                        state.available_update_tag = None;
                    }
                    let has_update = release.has_update;
                    let tag = release.tag_name.clone();
                    state.latest_release = Some(release);
                    state.staged_update = cached;
                    state.update_partial_bytes = partial;
                    state.update_error = None;
                    state.update_phase = UpdatePhase::Idle;
                    state.update_selected_action = 0;
                    state.update_notice = (cfg!(windows)
                        && updates::cli_in_registered_install()
                        && updates::sibling_ui_in_use())
                    .then(|| loc.update_desktop_running_warning().to_string());
                    if !interactive {
                        if has_update && state.active_flash().is_none() {
                            state.flash(loc.update_available_flash(&tag));
                        }
                        return;
                    }
                    if !has_update {
                        state.flash(loc.update_up_to_date(env!("CARGO_PKG_VERSION")));
                    }
                }
                Err(err) => {
                    if interactive {
                        state.update_phase = UpdatePhase::Failed;
                        state.update_error = Some(err.clone());
                        state.flash(loc.update_failed(&err));
                    } else {
                        state.update_phase = UpdatePhase::Idle;
                    }
                }
            }
        }
        TuiUpdateEvent::DownloadProgress {
            asset,
            received,
            total,
        } => {
            state.update_progress = Some((received, total));
            let pct = (total > 0).then(|| ((received.saturating_mul(100)) / total).min(100) as u32);
            state.flash(loc.update_downloading(&asset, pct, state.glyphs.ellipsis));
        }
        TuiUpdateEvent::DownloadFinished { asset, result } => {
            state.update_busy = false;
            let was_cancelled = state
                .update_cancel
                .take()
                .is_some_and(|tok| tok.is_cancelled());
            match result {
                Ok(pkg) => {
                    let path = pkg.file_path.display().to_string();
                    state.staged_update = Some(pkg);
                    state.update_partial_bytes = 0;
                    state.update_progress = None;
                    state.update_error = None;
                    state.update_phase = UpdatePhase::Idle;
                    state.update_selected_action = 0;
                    state.update_notice = (cfg!(windows)
                        && updates::cli_in_registered_install()
                        && updates::sibling_ui_in_use())
                    .then(|| loc.update_desktop_running_warning().to_string());
                    state.flash(loc.update_verified_flash(&asset));
                    state.transcript.push(TranscriptEntry::System {
                        text: format!("{} ({path})", loc.update_verified_flash(&asset)),
                    });
                }
                Err(_) if was_cancelled => {
                    state.update_phase = UpdatePhase::Idle;
                    state.update_error = None;
                    if let Some((rec, _)) = state.update_progress.take() {
                        state.update_partial_bytes = state.update_partial_bytes.max(rec);
                    }
                    state.flash(loc.update_cancelled_flash());
                }
                Err(err) => {
                    state.update_phase = UpdatePhase::Failed;
                    state.update_error = Some(err.clone());
                    if let Some((rec, _)) = state.update_progress.take() {
                        state.update_partial_bytes = state.update_partial_bytes.max(rec);
                    }
                    state.flash(loc.update_failed(&err));
                }
            }
        }
    }
}

fn start_update_check(state: &mut TuiState, bg_tx: &mpsc::UnboundedSender<TuiUpdateEvent>) {
    if state.update_busy {
        state.flash(state.locale.update_busy());
        return;
    }
    state.update_busy = true;
    state.update_phase = UpdatePhase::Checking;
    state.update_error = None;
    state.update_selected_action = 0;
    state.flash(state.locale.update_checking(state.glyphs.ellipsis));
    spawn_update_check(bg_tx.clone(), true);
}

fn start_update_download(state: &mut TuiState, bg_tx: &mpsc::UnboundedSender<TuiUpdateEvent>) {
    let loc = state.locale;
    if state.update_busy {
        state.flash(loc.update_busy());
        return;
    }
    let Some(release) = state.latest_release.clone() else {
        start_update_check(state, bg_tx);
        return;
    };
    if !release.has_update {
        state.flash(loc.update_up_to_date(env!("CARGO_PKG_VERSION")));
        return;
    }
    let Some(asset) = updates::pick_platform_asset(&release.assets, std::env::consts::OS).cloned()
    else {
        state.update_phase = UpdatePhase::Failed;
        state.update_error = Some(loc.update_no_asset().to_string());
        state.flash(loc.update_no_asset());
        return;
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    state.update_cancel = Some(cancel.clone());
    state.update_busy = true;
    state.update_phase = UpdatePhase::Downloading;
    state.update_error = None;
    state.update_progress = Some((state.update_partial_bytes, asset.size_bytes));
    state.update_selected_action = 0;
    state.flash(loc.update_downloading(&asset.name, Some(0), state.glyphs.ellipsis));
    spawn_update_download(bg_tx.clone(), asset, cancel);
}

fn apply_staged_update(state: &mut TuiState) {
    let loc = state.locale;
    let Some(pkg) = state.staged_update.clone() else {
        state.flash(loc.update_need_download());
        return;
    };
    #[cfg(windows)]
    if updates::cli_in_registered_install() {
        if updates::sibling_ui_in_use() {
            let msg = loc.update_desktop_running_warning().to_string();
            state.update_notice = Some(msg.clone());
            state.update_error = Some(msg.clone());
            state.flash(msg);
            return;
        }
        let relaunch_dir = update_cache_dir().ok();
        if let Some(dir) = &relaunch_dir {
            save_relaunch_context_in(dir, &state.workspace, &state.session_id, now_epoch_ms());
        }
        match updates::launch_cli_silent_update(&pkg, updates::RelaunchTarget::Cli) {
            Ok(()) => {
                let msg = loc.update_silent_handoff_notice(state.glyphs.ellipsis);
                state
                    .transcript
                    .push(TranscriptEntry::System { text: msg.clone() });
                state.flash(msg);
                state.should_quit = true;
                return;
            }
            Err(err) => {
                if let Some(dir) = &relaunch_dir {
                    clear_relaunch_context_in(dir);
                }
                let msg = err.to_string();
                state.update_phase = UpdatePhase::Failed;
                state.update_error = Some(msg.clone());
                state.flash(loc.update_failed(&msg));
                return;
            }
        }
    }
    let relaunch_dir = update_cache_dir().ok();
    let is_win_exe = cfg!(windows)
        && pkg
            .file_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    if is_win_exe && let Some(dir) = &relaunch_dir {
        save_relaunch_context_in(dir, &state.workspace, &state.session_id, now_epoch_ms());
    }
    match updates::launch_interactive_installer(&pkg) {
        Ok(()) => {
            if is_win_exe {
                state.transcript.push(TranscriptEntry::System {
                    text: loc.update_applying_notice().to_string(),
                });
                state.flash(loc.update_applying_notice());
                state.should_quit = true;
            } else {
                let msg = loc.update_revealed_notice(&pkg.file_path.display().to_string());
                state
                    .transcript
                    .push(TranscriptEntry::System { text: msg.clone() });
                state.flash(msg);
            }
        }
        Err(err) => {
            if is_win_exe && let Some(dir) = &relaunch_dir {
                clear_relaunch_context_in(dir);
            }
            let msg = err.to_string();
            state.update_phase = UpdatePhase::Failed;
            state.update_error = Some(msg.clone());
            state.flash(loc.update_failed(&msg));
        }
    }
}

/// Runs the interactive full-screen Quench TUI.
pub async fn run(opts: TuiLaunchOptions) -> Result<()> {
    let store = opts.session_store.or_else(|| {
        FileSessionStore::default_location()
            .ok()
            .map(|s| Arc::new(s) as Arc<dyn SessionStore>)
    });

    let (session_meta, records, resumed) = load_or_create_session(
        &opts.workspace,
        &opts.config,
        &opts.profiles,
        store.as_ref(),
        opts.resume_session_id,
        opts.continue_latest,
    );
    let session_id = session_meta.id.clone();

    let mut state = TuiState::new(
        opts.workspace.clone(),
        opts.config.clone(),
        opts.profiles,
        session_id.clone(),
        session_meta.title.clone(),
    );
    if resumed {
        restore_session_preferences(
            &session_meta,
            &mut state,
            !opts.explicit_mode,
            !opts.explicit_permission,
            !opts.explicit_model,
        );
    }
    state.locale = i18n::TuiLocale::detect(opts.language.as_deref());
    if let Ok(settings_store) = FileSettingsStore::default_location()
        && let Ok(Some(saved)) = settings_store.load_settings()
    {
        state.apply_app_settings(&saved);
    }
    if !records.is_empty() {
        state.load_from_records(&records);
        state.transcript.push(TranscriptEntry::System {
            text: state
                .locale
                .resumed_session(session_id.as_str(), records.len()),
        });
    }

    let conversation = if records.is_empty() {
        Conversation::new(state.config.system_prompt.clone())
    } else {
        rebuild_conversation(state.config.system_prompt.clone(), &records)
    };

    let mut runtime = RuntimeHandle::spawn(
        state.config.clone(),
        conversation,
        session_id,
        store.clone(),
    )?;

    // Install panic hook that restores the terminal cleanly before printing the panic.
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            Show,
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen
        );
        prev_hook(info);
    }));

    let mut guard = TerminalGuard::enter()?;
    let writer = io::BufWriter::with_capacity(64 * 1024, io::stdout());
    let backend = CrosstermBackend::new(writer);
    let mut terminal: Terminal<CrosstermBackend<io::BufWriter<Stdout>>> = Terminal::new(backend)?;
    terminal.clear()?;

    #[cfg(windows)]
    if updates::cli_in_registered_install()
        && let (Ok(dir), Ok(exe)) = (update_cache_dir(), std::env::current_exe())
    {
        tokio::task::spawn_blocking(move || {
            let _ = updates::confirm_installed_update_after_relaunch(
                &dir,
                env!("CARGO_PKG_VERSION"),
                &exe,
            );
        });
    }

    let (bg_tx, mut bg_rx) = mpsc::unbounded_channel::<TuiUpdateEvent>();
    if std::env::var_os("QUENCH_NO_UPDATE_CHECK").as_deref() != Some(std::ffi::OsStr::new("1")) {
        spawn_update_check(bg_tx.clone(), false);
    }

    let mut term_events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut dirty = true;
    let mut had_flash = state.active_flash().is_some();
    let mut tick_count: u64 = 0;
    let mut ascii_row_hashes: Vec<u64> = Vec::new();

    let result = loop {
        if dirty {
            if let Err(err) = draw_frame_atomic(&mut terminal, &mut state, &mut ascii_row_hashes) {
                break Err(err.into());
            }
            dirty = false;
            had_flash = state.active_flash().is_some();
        }
        if state.should_quit {
            break Ok(());
        }

        tokio::select! {
            biased;
            maybe_agent = runtime.event_rx.recv() => {
                let Some(ev) = maybe_agent else { break Ok(()) };
                state.apply_event(ev);
                dirty = true;
            }
            maybe_bg = bg_rx.recv() => {
                if let Some(ev) = maybe_bg {
                    apply_bg_event(ev, &mut state);
                    dirty = true;
                }
            }
            maybe_term = term_events.next() => {
                let Some(Ok(ev)) = maybe_term else { continue };
                match ev {
                    Event::Key(key) if key.kind != KeyEventKind::Release => {
                        if let Some(next_rt) = handle_key(key, &mut state, &runtime.command_tx, store.as_ref(), &bg_tx).await {
                            runtime.shutdown().await;
                            runtime = next_rt;
                        }
                        dirty = true;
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
                        dirty = true;
                    }
                    Event::Mouse(mouse) => {
                        if handle_mouse(mouse, &mut state) {
                            dirty = true;
                        }
                    }
                    Event::Resize(_, _) => {
                        // Avoid full-screen black flash on modern terminals; only clear on legacy conhost.
                        if state.glyphs.ascii {
                            let _ = terminal.clear();
                            ascii_row_hashes.clear();
                        }
                        dirty = true;
                    }
                    _ => {}
                }
            }
            _ = tick.tick() => {
                tick_count = tick_count.wrapping_add(1);
                let flash_now = state.active_flash().is_some();
                if state.is_busy() || state.update_busy {
                    // Legacy Windows `conhost.exe` has a 4-frame ASCII spinner; stepping at
                    // 200ms (5 Hz) stays calm and avoids frantic status bar repainting.
                    let step_now = !state.glyphs.ascii || tick_count % 2 == 0;
                    if step_now {
                        state.spinner_tick = state.spinner_tick.wrapping_add(1);
                        dirty = true;
                    }
                } else if had_flash && !flash_now {
                    dirty = true;
                }
                had_flash = flash_now;
            }
        }
    };

    runtime.shutdown().await;
    guard.restore();
    result
}

/// Renders one frame into a single buffered flush with `Hide -> diff -> MoveTo -> Show`.
///
/// Ratatui's built-in `Terminal::draw()` flushes cell diffs while the cursor is still visible
/// and calls `show_cursor()` before `set_cursor_position()`, which makes the white hardware
/// cursor visibly flash over the bottom status bar during busy spinner updates.
///
/// On legacy Windows `conhost.exe` (`g.ascii`), every row whose contents changed is erased
/// with `Clear(CurrentLine)` (`\x1b[2K`) and rewritten end-to-end from column 0 so stale
/// glyphs from earlier scrolls or wide-CJK desyncs (`ft,`, `left,`, `骑`, `^ 向上上`) can
/// never survive in the console buffer.
fn draw_frame_atomic(
    terminal: &mut Terminal<CrosstermBackend<io::BufWriter<Stdout>>>,
    state: &mut TuiState,
    ascii_row_hashes: &mut Vec<u64>,
) -> io::Result<()> {
    let sync = !state.glyphs.ascii;
    if sync {
        terminal.backend_mut().write_all(b"\x1b[?2026h")?;
    }
    queue!(terminal.backend_mut(), Hide)?;
    terminal.autoresize()?;
    let cursor_pos = {
        let mut frame = terminal.get_frame();
        ui::draw_deferred_cursor(&mut frame, state)
    };
    if state.glyphs.ascii {
        let mut row_bytes = Vec::with_capacity(4096);
        flush_ascii_rows(
            terminal.current_buffer_mut(),
            &mut row_bytes,
            ascii_row_hashes,
        )?;
        if !row_bytes.is_empty() {
            terminal.backend_mut().write_all(&row_bytes)?;
        }
        terminal.swap_buffers();
    } else {
        terminal.flush()?;
        terminal.swap_buffers();
    }
    if let Some((cx, cy)) = cursor_pos {
        queue!(terminal.backend_mut(), MoveTo(cx, cy), Show)?;
    }
    if sync {
        terminal.backend_mut().write_all(b"\x1b[?2026l")?;
    }
    terminal.backend_mut().flush()
}

fn hash_buffer_row(buf: &ratatui::buffer::Buffer, y: u16) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for x in buf.area.x..buf.area.right() {
        let cell = &buf[(x, y)];
        cell.symbol().hash(&mut hasher);
        cell.fg.hash(&mut hasher);
        cell.bg.hash(&mut hasher);
        cell.modifier.hash(&mut hasher);
    }
    hasher.finish()
}

fn flush_ascii_rows<W: io::Write>(
    buf: &ratatui::buffer::Buffer,
    writer: &mut W,
    prev_hashes: &mut Vec<u64>,
) -> io::Result<()> {
    use crossterm::style::{
        Attribute as CAttr, Color as CColor, Print, SetAttribute, SetBackgroundColor,
        SetForegroundColor,
    };
    use ratatui::style::{Color, Modifier};

    fn map_color(c: Color) -> CColor {
        match c {
            Color::Reset => CColor::Reset,
            Color::Black => CColor::Black,
            Color::Red => CColor::DarkRed,
            Color::Green => CColor::DarkGreen,
            Color::Yellow => CColor::DarkYellow,
            Color::Blue => CColor::DarkBlue,
            Color::Magenta => CColor::DarkMagenta,
            Color::Cyan => CColor::DarkCyan,
            Color::Gray => CColor::Grey,
            Color::DarkGray => CColor::DarkGrey,
            Color::LightRed => CColor::Red,
            Color::LightGreen => CColor::Green,
            Color::LightYellow => CColor::Yellow,
            Color::LightBlue => CColor::Blue,
            Color::LightMagenta => CColor::Magenta,
            Color::LightCyan => CColor::Cyan,
            Color::White => CColor::White,
            Color::Rgb(r, g, b) => CColor::Rgb { r, g, b },
            Color::Indexed(i) => CColor::AnsiValue(i),
        }
    }

    let h = buf.area.height as usize;
    if prev_hashes.len() != h {
        prev_hashes.clear();
        prev_hashes.resize(h, u64::MAX);
    }

    let mut cur_fg = Color::Reset;
    let mut cur_bg = Color::Reset;
    let mut cur_bold = false;
    let mut wrote_any = false;

    for (row_idx, prev_hash) in prev_hashes.iter_mut().enumerate().take(h) {
        let y = buf.area.y + row_idx as u16;
        let hash = hash_buffer_row(buf, y);
        if *prev_hash == hash {
            continue;
        }
        *prev_hash = hash;
        wrote_any = true;

        queue!(
            writer,
            MoveTo(buf.area.x, y),
            SetForegroundColor(CColor::Reset),
            SetBackgroundColor(CColor::Reset),
            SetAttribute(CAttr::Reset),
            Clear(ClearType::CurrentLine)
        )?;
        cur_fg = Color::Reset;
        cur_bg = Color::Reset;
        cur_bold = false;

        let mut x = buf.area.x;
        let right = buf.area.right();
        while x < right {
            let cell = &buf[(x, y)];
            let sym = cell.symbol();
            let bold = cell.modifier.contains(Modifier::BOLD);
            if bold != cur_bold {
                queue!(
                    writer,
                    SetAttribute(if bold {
                        CAttr::Bold
                    } else {
                        CAttr::NormalIntensity
                    })
                )?;
                cur_bold = bold;
            }
            if cell.fg != cur_fg {
                queue!(writer, SetForegroundColor(map_color(cell.fg)))?;
                cur_fg = cell.fg;
            }
            if cell.bg != cur_bg {
                queue!(writer, SetBackgroundColor(map_color(cell.bg)))?;
                cur_bg = cell.bg;
            }
            let step = markdown::display_width(sym).max(1) as u16;
            if x.saturating_add(step) > right {
                break;
            }
            queue!(writer, Print(sym))?;
            x = x.saturating_add(step);
        }
    }

    if wrote_any && (cur_fg != Color::Reset || cur_bg != Color::Reset || cur_bold) {
        queue!(
            writer,
            SetForegroundColor(CColor::Reset),
            SetBackgroundColor(CColor::Reset),
            SetAttribute(CAttr::Reset)
        )?;
    }
    Ok(())
}

fn matching_profile_id(config: &AgentConfig, profiles: &[ProviderProfile]) -> Option<String> {
    profiles
        .iter()
        .find(|p| {
            p.api_base.trim_end_matches('/') == config.api_base.trim_end_matches('/')
                && (p.model == config.model
                    || p.available_models.iter().any(|m| m == &config.model))
        })
        .or_else(|| {
            profiles
                .iter()
                .find(|p| p.api_base.trim_end_matches('/') == config.api_base.trim_end_matches('/'))
        })
        .map(|p| p.id.clone())
}

fn persist_session_execution(store: Option<&Arc<dyn SessionStore>>, state: &TuiState) {
    let Some(s) = store else {
        return;
    };
    let Ok(Some(meta)) = s.load_meta(&state.session_id) else {
        return;
    };
    let mut choice = match meta.scoped_execution() {
        Some(existing) => existing.clone(),
        None => match SessionExecution::bind(&meta) {
            Ok(bound) => bound,
            Err(err) => {
                tracing::warn!(session = %meta.id, error = %err, "cannot bind session execution");
                return;
            }
        },
    };
    choice.agent_mode = state.config.agent_mode;
    choice.permission_mode = state.config.permission_mode;
    if let Err(err) = s.set_execution(&meta.id, meta.execution_revision, choice) {
        tracing::warn!(session = %meta.id, error = %err, "failed to persist session execution");
    }
}

fn persist_session_model(
    store: Option<&Arc<dyn SessionStore>>,
    state: &TuiState,
    explicit_profile_id: Option<&str>,
) {
    let Some(s) = store else {
        return;
    };
    let profile_id = explicit_profile_id
        .map(str::to_string)
        .or_else(|| matching_profile_id(&state.config, &state.profiles));
    if let Some(pid) = profile_id {
        let choice = SessionModel {
            profile_id: pid,
            model: state.config.model.clone(),
            thinking_level: state.config.thinking_level,
        };
        if let Err(err) = s.set_model_selection(&state.session_id, choice) {
            tracing::warn!(session = %state.session_id, error = %err, "failed to persist session model selection");
        }
    } else if let Ok(Some(mut meta)) = s.load_meta(&state.session_id) {
        meta.model = state.config.model.clone();
        let _ = s.save_meta(&meta);
    }
}

fn restore_session_preferences(
    meta: &SessionMeta,
    state: &mut TuiState,
    apply_mode: bool,
    apply_perm: bool,
    apply_model: bool,
) {
    let (saved_mode, saved_perm) = meta.execution_modes();
    if apply_mode {
        state.config.agent_mode = saved_mode;
    }
    if apply_perm {
        state.config.permission_mode = saved_perm;
    }
    if apply_model
        && let Ok(settings_store) = FileSettingsStore::default_location()
        && let Ok(Some(settings)) = settings_store.load_settings()
        && let Some(choice) =
            SessionModel::resolve(&settings, meta.model_selection.as_ref(), &meta.model)
    {
        let prev_mode = state.config.agent_mode;
        let prev_perm = state.config.permission_mode;
        let mut next = choice
            .project(&settings)
            .to_agent_config(state.workspace.clone())
            .with_thinking_level(choice.thinking_level);
        next.agent_mode = prev_mode;
        next.permission_mode = prev_perm;
        next.web_search_backend = state.config.web_search_backend.clone();
        let _ = settings_store.apply_cli_web_preferences(&mut next);
        for (k, v) in &state.config.tool_permissions {
            next.tool_permissions.entry(k.clone()).or_insert(*v);
        }
        next.context_window_tokens = next.effective_context_window_tokens();
        state.config = next;
    } else if apply_model && !meta.model.trim().is_empty() {
        state.config = state.config.clone().with_model(meta.model.clone());
    }
}

fn seed_new_session_meta(
    store: &Arc<dyn SessionStore>,
    meta: &SessionMeta,
    config: &AgentConfig,
    profiles: &[ProviderProfile],
) {
    let _ = store.save_meta(meta);
    if let Ok(mut exec) = SessionExecution::bind(meta) {
        exec.agent_mode = config.agent_mode;
        exec.permission_mode = config.permission_mode;
        let _ = store.set_execution(&meta.id, meta.execution_revision, exec);
    }
    if let Some(profile_id) = matching_profile_id(config, profiles) {
        let _ = store.set_model_selection(
            &meta.id,
            SessionModel {
                profile_id,
                model: config.model.clone(),
                thinking_level: config.thinking_level,
            },
        );
    }
}

fn workspace_matches(
    a: &std::path::Path,
    b: &std::path::Path,
    b_canon: Option<&std::path::Path>,
) -> bool {
    if a == b {
        return true;
    }
    if let (Some(ac), Some(bc)) = (std::fs::canonicalize(a).ok(), b_canon) {
        if ac == bc {
            return true;
        }
        #[cfg(windows)]
        {
            return ac
                .to_string_lossy()
                .eq_ignore_ascii_case(&bc.to_string_lossy());
        }
    }
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn sessions_for_workspace(
    store: &Arc<dyn SessionStore>,
    workspace: &std::path::Path,
) -> Vec<SessionMeta> {
    let ws_canon = std::fs::canonicalize(workspace).ok();
    store
        .list_sessions()
        .unwrap_or_default()
        .into_iter()
        .filter(|m| {
            m.parent_session_id.is_none()
                && !m.archived
                && (workspace_matches(&m.workspace, workspace, ws_canon.as_deref())
                    || workspace_matches(&m.primary_workspace, workspace, ws_canon.as_deref()))
        })
        .collect()
}

fn load_or_create_session(
    workspace: &std::path::Path,
    config: &AgentConfig,
    profiles: &[ProviderProfile],
    store: Option<&Arc<dyn SessionStore>>,
    explicit_id: Option<SessionId>,
    continue_latest: bool,
) -> (SessionMeta, Vec<quench_core::SessionRecord>, bool) {
    if let Some(s) = store {
        if let Some(id) = explicit_id
            && let Ok(Some(meta)) = s.load_meta(&id)
        {
            let records = s.load_records(&id).unwrap_or_default();
            return (meta, records, true);
        }
        if continue_latest
            && let Some(meta) = sessions_for_workspace(s, workspace).into_iter().next()
        {
            let records = s.load_records(&meta.id).unwrap_or_default();
            return (meta, records, true);
        }
        let id = SessionId::generate();
        let meta = SessionMeta::new(id, "New session", workspace, config.model.clone());
        seed_new_session_meta(s, &meta, config, profiles);
        return (meta, Vec::new(), false);
    }
    let meta = SessionMeta::new(
        SessionId::generate(),
        "New session",
        workspace,
        config.model.clone(),
    );
    (meta, Vec::new(), false)
}

fn build_context_menu(state: &TuiState, col: u16, row: u16) -> ContextMenuState {
    let has_sel = state.composer.selected_text().is_some();
    let has_text = !state.composer.text.is_empty();
    let has_reply = state.last_assistant_text().is_some();
    let mut items = vec![
        (ContextAction::Copy, has_sel || has_reply),
        (ContextAction::Cut, has_sel),
        (ContextAction::Paste, true),
        (ContextAction::SelectAll, has_text),
    ];
    if has_sel && has_reply {
        items.push((ContextAction::CopyLastReply, true));
    }
    let selected = items.iter().position(|&(_, en)| en).unwrap_or(0);
    ContextMenuState {
        col,
        row,
        selected,
        items,
    }
}

fn copy_text_with_feedback(text: &str, state: &mut TuiState, is_cut: bool) {
    match clipboard::write_text(text) {
        Ok(()) => {
            if is_cut {
                state.flash(state.locale.flash_cut());
            } else {
                state.flash(state.locale.flash_copied());
            }
        }
        Err(err) => {
            state.flash(state.locale.flash_clipboard_error(&err));
        }
    }
}

fn paste_from_clipboard(state: &mut TuiState) {
    let Some(text) = clipboard::read_text() else {
        state.flash(state.locale.flash_clipboard_empty());
        return;
    };
    if let Some(approval) = &mut state.approval {
        if approval.typing_reason {
            approval.reason.push_str(&text.replace('\n', " "));
        }
    } else if let Some(modal) = &mut state.modal {
        match modal {
            ModalState::ModelPicker {
                filter, selected, ..
            }
            | ModalState::SessionPicker {
                filter, selected, ..
            } => {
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

fn execute_context_action(action: ContextAction, state: &mut TuiState) {
    match action {
        ContextAction::Copy => {
            if let Some(sel) = state.composer.selected_text().map(str::to_owned) {
                copy_text_with_feedback(&sel, state, false);
            } else if let Some(reply) = state.last_assistant_text().map(str::to_owned) {
                copy_text_with_feedback(&reply, state, false);
            }
        }
        ContextAction::Cut => {
            if let Some(sel) = state.composer.selected_text().map(str::to_owned) {
                state.composer.delete_selection();
                state.refresh_popup();
                copy_text_with_feedback(&sel, state, true);
            }
        }
        ContextAction::Paste => paste_from_clipboard(state),
        ContextAction::SelectAll => {
            state.composer.select_all();
            if state.composer.selected_text().is_some() {
                state.flash(state.locale.flash_selected_all());
            }
        }
        ContextAction::CopyLastReply => {
            if let Some(reply) = state.last_assistant_text().map(str::to_owned) {
                copy_text_with_feedback(&reply, state, false);
            }
        }
    }
}

fn composer_byte_at_mouse(state: &TuiState, col: u16, row: u16) -> Option<usize> {
    let area = state.last_composer_area?;
    if col < area.x || col >= area.x + area.width || row < area.y || row >= area.y + area.height {
        return None;
    }
    let inner_w = ui::composer_inner_width(area.width + 2);
    let prompt_w = markdown::display_width(state.glyphs.prompt);
    let rel_row = (row - area.y) as usize;
    let rel_col = (col - area.x).saturating_sub((1 + prompt_w) as u16) as usize;
    Some(ui::composer_offset_from_visual(
        &state.composer.text,
        inner_w,
        state.last_composer_start_line,
        rel_row,
        rel_col,
    ))
}

fn handle_mouse(mouse: MouseEvent, state: &mut TuiState) -> bool {
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Right) => {
            state.dragging_composer_selection = false;
            state.context_menu = Some(build_context_menu(state, mouse.column, mouse.row));
            true
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some(menu) = state.context_menu.take() {
                if let Some(rect) = state.last_context_menu_area
                    && mouse.column > rect.x
                    && mouse.column + 1 < rect.x + rect.width
                    && mouse.row > rect.y
                    && mouse.row + 1 < rect.y + rect.height
                {
                    let idx = (mouse.row - rect.y - 1) as usize;
                    if let Some(&(action, true)) = menu.items.get(idx) {
                        execute_context_action(action, state);
                    }
                }
                return true;
            }
            if state.modal.is_none()
                && state.approval.is_none()
                && let Some(pos) = composer_byte_at_mouse(state, mouse.column, mouse.row)
            {
                state.composer.cursor = pos;
                state.composer.selection_anchor = Some(pos);
                state.dragging_composer_selection = true;
                return true;
            }
            false
        }
        MouseEventKind::Drag(MouseButton::Left) => {
            if state.dragging_composer_selection
                && let Some(pos) = composer_byte_at_mouse(state, mouse.column, mouse.row)
                && state.composer.cursor != pos
            {
                state.composer.cursor = pos;
                return true;
            }
            false
        }
        MouseEventKind::Up(MouseButton::Left) => {
            if state.dragging_composer_selection {
                state.dragging_composer_selection = false;
                if state.composer.selection_range().is_none() {
                    state.composer.clear_selection();
                }
                return true;
            }
            false
        }
        MouseEventKind::ScrollUp => {
            state.context_menu = None;
            if let Some(approval) = &mut state.approval {
                approval.diff_scroll = approval.diff_scroll.saturating_sub(3);
            } else if let Some(modal) = &mut state.modal {
                match modal {
                    ModalState::Help | ModalState::Info { .. } | ModalState::Update => {
                        state.modal_scroll = state.modal_scroll.saturating_sub(3);
                    }
                    ModalState::ModelPicker {
                        items,
                        filter,
                        selected,
                    } => {
                        let len = filtered_model_count(items, filter);
                        if len > 0 {
                            *selected = selected.saturating_sub(1);
                        }
                    }
                    ModalState::SessionPicker {
                        items,
                        filter,
                        selected,
                    } => {
                        let len = filtered_session_count(items, filter);
                        if len > 0 {
                            *selected = selected.saturating_sub(1);
                        }
                    }
                }
            } else if let Some(popup) = &mut state.popup {
                scroll_popup_viewport(popup, &mut state.popup_scroll, state.last_popup_page, -1);
            } else {
                state.scroll_up(3);
            }
            true
        }
        MouseEventKind::ScrollDown => {
            state.context_menu = None;
            if let Some(approval) = &mut state.approval {
                let next = approval.diff_scroll.saturating_add(3);
                approval.diff_scroll = next.min(state.last_approval_max_scroll);
            } else if let Some(modal) = &mut state.modal {
                match modal {
                    ModalState::Help | ModalState::Info { .. } | ModalState::Update => {
                        let next = state.modal_scroll.saturating_add(3);
                        state.modal_scroll = next.min(state.last_modal_max_scroll);
                    }
                    ModalState::ModelPicker {
                        items,
                        filter,
                        selected,
                    } => {
                        let len = filtered_model_count(items, filter);
                        if len > 0 {
                            *selected = (*selected + 1).min(len - 1);
                        }
                    }
                    ModalState::SessionPicker {
                        items,
                        filter,
                        selected,
                    } => {
                        let len = filtered_session_count(items, filter);
                        if len > 0 {
                            *selected = (*selected + 1).min(len - 1);
                        }
                    }
                }
            } else if let Some(popup) = &mut state.popup {
                scroll_popup_viewport(popup, &mut state.popup_scroll, state.last_popup_page, 1);
            } else {
                state.scroll_down(3);
            }
            true
        }
        _ => false,
    }
}

fn move_popup_selection(
    popup: &mut CompletionPopup,
    popup_scroll: &mut usize,
    visible: usize,
    delta: isize,
    wrap: bool,
) {
    let (len, selected) = match popup {
        CompletionPopup::Slash {
            matches, selected, ..
        } => (matches.len(), selected),
        CompletionPopup::Mention {
            matches, selected, ..
        } => (matches.len(), selected),
    };
    if len == 0 {
        *selected = 0;
        *popup_scroll = 0;
        return;
    }
    if wrap {
        let len_i = len as isize;
        *selected = ((*selected as isize + delta).rem_euclid(len_i)) as usize;
    } else if delta < 0 {
        *selected = selected.saturating_sub(delta.unsigned_abs());
    } else {
        *selected = (*selected + delta as usize).min(len - 1);
    }
    *popup_scroll = state::clamp_scroll_to_selection(*selected, *popup_scroll, visible.max(1), len);
}

fn scroll_popup_viewport(
    popup: &mut CompletionPopup,
    popup_scroll: &mut usize,
    visible: usize,
    delta: isize,
) {
    let (len, selected) = match popup {
        CompletionPopup::Slash {
            matches, selected, ..
        } => (matches.len(), selected),
        CompletionPopup::Mention {
            matches, selected, ..
        } => (matches.len(), selected),
    };
    if len == 0 || visible == 0 {
        *popup_scroll = 0;
        *selected = 0;
        return;
    }
    let max_offset = len.saturating_sub(visible);
    if delta < 0 {
        *popup_scroll = popup_scroll.saturating_sub(delta.unsigned_abs());
    } else {
        *popup_scroll = (*popup_scroll + delta as usize).min(max_offset);
    }
    // Keep selection inside the visible window as the wheel scrolls (Codex / OpenCode style).
    if *selected < *popup_scroll {
        *selected = *popup_scroll;
    } else if *selected >= *popup_scroll + visible {
        *selected = (*popup_scroll + visible - 1).min(len - 1);
    }
}

fn filtered_model_count(items: &[state::ModelChoice], filter: &str) -> usize {
    let q = filter.to_lowercase();
    items
        .iter()
        .filter(|m| {
            q.is_empty()
                || m.model.to_lowercase().contains(&q)
                || m.profile_name.to_lowercase().contains(&q)
        })
        .count()
}

fn filtered_session_count(items: &[SessionMeta], filter: &str) -> usize {
    let q = filter.to_lowercase();
    items
        .iter()
        .filter(|s| {
            q.is_empty()
                || s.title.to_lowercase().contains(&q)
                || s.id.as_str().to_lowercase().contains(&q)
        })
        .count()
}

/// Returns `Some(new_runtime)` when a command replaces the active session/runtime.
async fn handle_key(
    key: KeyEvent,
    state: &mut TuiState,
    command_tx: &mpsc::UnboundedSender<UserCommand>,
    store: Option<&Arc<dyn SessionStore>>,
    bg_tx: &mpsc::UnboundedSender<TuiUpdateEvent>,
) -> Option<RuntimeHandle> {
    // 0. Floating right-click context menu navigation.
    if let Some(mut menu) = state.context_menu.take() {
        let len = menu.items.len();
        match key.code {
            KeyCode::Esc => return None,
            KeyCode::Up => {
                if len > 0 {
                    for _ in 0..len {
                        menu.selected = (menu.selected + len - 1) % len;
                        if menu.items[menu.selected].1 {
                            break;
                        }
                    }
                }
                state.context_menu = Some(menu);
                return None;
            }
            KeyCode::Down => {
                if len > 0 {
                    for _ in 0..len {
                        menu.selected = (menu.selected + 1) % len;
                        if menu.items[menu.selected].1 {
                            break;
                        }
                    }
                }
                state.context_menu = Some(menu);
                return None;
            }
            KeyCode::Enter => {
                if let Some(&(action, true)) = menu.items.get(menu.selected) {
                    execute_context_action(action, state);
                }
                return None;
            }
            _ => {
                // Any other keypress dismisses the context menu and continues normally.
            }
        }
    }

    // 1. Approval modal has highest priority.
    if state.approval.is_some() {
        if (key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('v' | 'V')))
            || (key.modifiers.contains(KeyModifiers::SHIFT) && key.code == KeyCode::Insert)
        {
            paste_from_clipboard(state);
            return None;
        }
        handle_approval_key(key, state, command_tx);
        return None;
    }

    // 1b. Universal clipboard shortcuts (Ctrl+V / Shift+Insert, Ctrl+Shift+C / Ctrl+Insert, Ctrl+X).
    if (key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('v' | 'V')))
        || (key.modifiers.contains(KeyModifiers::SHIFT) && key.code == KeyCode::Insert)
    {
        paste_from_clipboard(state);
        return None;
    }
    if (key
        .modifiers
        .contains(KeyModifiers::CONTROL | KeyModifiers::SHIFT)
        && matches!(key.code, KeyCode::Char('c' | 'C')))
        || (key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Insert)
    {
        if let Some(sel) = state.composer.selected_text().map(str::to_owned) {
            copy_text_with_feedback(&sel, state, false);
        } else if let Some(reply) = state.last_assistant_text().map(str::to_owned) {
            copy_text_with_feedback(&reply, state, false);
        }
        return None;
    }
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('x' | 'X'))
        && state.modal.is_none()
        && let Some(sel) = state.composer.selected_text().map(str::to_owned)
    {
        state.composer.delete_selection();
        state.refresh_popup();
        copy_text_with_feedback(&sel, state, true);
        return None;
    }

    // 2. Global Ctrl+C handling: copy selected composer text first; otherwise cancel active turn or double-press to quit.
    if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c' | 'C'))
    {
        if state.modal.is_some() {
            state.modal = None;
            return None;
        }
        if let Some(sel) = state.composer.selected_text().map(str::to_owned) {
            copy_text_with_feedback(&sel, state, false);
            state.last_ctrl_c = None;
            return None;
        }
        if state.is_busy() {
            let _ = command_tx.send(UserCommand::CancelCurrentTurn);
            state.flash(state.locale.esc_cancelling(state.glyphs.ellipsis));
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
            state.flash(state.locale.ctrl_c_exit());
        }
        return None;
    }

    // 3. Active overlay modal (Help / ModelPicker / SessionPicker / Info).
    if state.modal.is_some() {
        return handle_modal_key(key, state, command_tx, store, bg_tx);
    }

    // 4. Global TUI toggles.
    if key.code == KeyCode::BackTab {
        let next = state.cycle_permission_mode();
        let _ = command_tx.send(UserCommand::SetPermissionMode { mode: next });
        persist_session_execution(store, state);
        state.flash(format!(
            "{} {} {}",
            state.locale.pick("Permission mode", "权限模式", "權限模式"),
            state.glyphs.arrow,
            state.locale.permission_mode(next)
        ));
        return None;
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('o') => {
                state.expand_tool_output = !state.expand_tool_output;
                state.flash(state.locale.tool_output_toggle(state.expand_tool_output));
                return None;
            }
            KeyCode::Char('t') => {
                state.expand_reasoning = !state.expand_reasoning;
                state.flash(state.locale.thinking_toggle(state.expand_reasoning));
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
            KeyCode::Char('a' | 'A') => {
                state.composer.select_all();
                if state.composer.selected_text().is_some() {
                    state.flash(state.locale.flash_selected_all());
                }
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

    // 5. Active completion popover navigation (before transcript scrolling so PgUp/PgDn page the list).
    if let Some(popup) = &mut state.popup {
        let visible = state.last_popup_page.max(1);
        match key.code {
            KeyCode::Esc => {
                state.popup = None;
                state.popup_scroll = 0;
                return None;
            }
            KeyCode::Up => {
                move_popup_selection(popup, &mut state.popup_scroll, visible, -1, true);
                return None;
            }
            KeyCode::Down => {
                move_popup_selection(popup, &mut state.popup_scroll, visible, 1, true);
                return None;
            }
            KeyCode::PageUp => {
                let (len, selected) = match popup {
                    CompletionPopup::Slash {
                        matches, selected, ..
                    } => (matches.len(), selected),
                    CompletionPopup::Mention {
                        matches, selected, ..
                    } => (matches.len(), selected),
                };
                let (next_sel, next_scroll) =
                    state::page_list_state(*selected, state.popup_scroll, visible, len, false);
                *selected = next_sel;
                state.popup_scroll = next_scroll;
                return None;
            }
            KeyCode::PageDown => {
                let (len, selected) = match popup {
                    CompletionPopup::Slash {
                        matches, selected, ..
                    } => (matches.len(), selected),
                    CompletionPopup::Mention {
                        matches, selected, ..
                    } => (matches.len(), selected),
                };
                let (next_sel, next_scroll) =
                    state::page_list_state(*selected, state.popup_scroll, visible, len, true);
                *selected = next_sel;
                state.popup_scroll = next_scroll;
                return None;
            }
            KeyCode::Home => {
                move_popup_selection(
                    popup,
                    &mut state.popup_scroll,
                    visible,
                    isize::MIN / 4,
                    false,
                );
                return None;
            }
            KeyCode::End => {
                move_popup_selection(
                    popup,
                    &mut state.popup_scroll,
                    visible,
                    isize::MAX / 4,
                    false,
                );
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

    // 6. Transcript scroll keys.
    match key.code {
        KeyCode::PageUp => {
            state.scroll_up(state.last_viewport_height.saturating_sub(2).max(5));
            return None;
        }
        KeyCode::PageDown => {
            state.scroll_down(state.last_viewport_height.saturating_sub(2).max(5));
            return None;
        }
        KeyCode::Home if key.modifiers.contains(KeyModifiers::CONTROL) => {
            state.scroll_to_top();
            return None;
        }
        KeyCode::End
            if key.modifiers.contains(KeyModifiers::CONTROL)
                || (state.composer.text.is_empty() && state.scroll_from_bottom > 0) =>
        {
            state.scroll_to_bottom();
            return None;
        }
        _ => {}
    }

    // 7. Composer editing & submission.
    match key.code {
        KeyCode::Enter => {
            let has_send_mod = key.modifiers.contains(KeyModifiers::ALT)
                || key.modifiers.contains(KeyModifiers::CONTROL);
            let is_newline_mod = key.modifiers.contains(KeyModifiers::SHIFT)
                || key.modifiers.contains(KeyModifiers::ALT);
            let should_send = if state.enter_to_send {
                !is_newline_mod
            } else {
                has_send_mod
            };
            if !should_send {
                state.composer.insert_char('\n');
                state.refresh_popup();
                return None;
            }
            let text = state.composer.text.trim().to_string();
            if text.is_empty() {
                return None;
            }
            state.composer.push_history(&text);
            state.composer.clear();
            state.popup = None;
            state.scroll_to_bottom();
            if let Some(rest) = text.strip_prefix('/') {
                return execute_slash_command(rest, state, command_tx, store, bg_tx);
            }
            if state::is_default_session_title(&state.session_title) {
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
        KeyCode::Left if key.modifiers.contains(KeyModifiers::SHIFT) => {
            if state.composer.selection_anchor.is_none() {
                state.composer.selection_anchor = Some(state.composer.cursor);
            }
            state.composer.move_left();
            state.refresh_popup();
        }
        KeyCode::Right if key.modifiers.contains(KeyModifiers::SHIFT) => {
            if state.composer.selection_anchor.is_none() {
                state.composer.selection_anchor = Some(state.composer.cursor);
            }
            state.composer.move_right();
            state.refresh_popup();
        }
        KeyCode::Home if key.modifiers.contains(KeyModifiers::SHIFT) => {
            if state.composer.selection_anchor.is_none() {
                state.composer.selection_anchor = Some(state.composer.cursor);
            }
            state.composer.move_home();
        }
        KeyCode::End if key.modifiers.contains(KeyModifiers::SHIFT) => {
            if state.composer.selection_anchor.is_none() {
                state.composer.selection_anchor = Some(state.composer.cursor);
            }
            state.composer.move_end();
        }
        KeyCode::Left => {
            if let Some((start, _)) = state.composer.selection_range() {
                state.composer.cursor = start;
                state.composer.clear_selection();
            } else {
                state.composer.move_left();
            }
            state.refresh_popup();
        }
        KeyCode::Right => {
            if let Some((_, end)) = state.composer.selection_range() {
                state.composer.cursor = end;
                state.composer.clear_selection();
            } else {
                state.composer.move_right();
            }
            state.refresh_popup();
        }
        KeyCode::Up => {
            state.composer.clear_selection();
            if !state.composer.move_up_line() {
                state.composer.history_prev();
                state.refresh_popup();
            }
        }
        KeyCode::Down => {
            state.composer.clear_selection();
            if !state.composer.move_down_line() {
                state.composer.history_next();
                state.refresh_popup();
            }
        }
        KeyCode::Home => {
            state.composer.clear_selection();
            if state.composer.text.is_empty() {
                state.scroll_to_top();
            } else {
                state.composer.move_home();
            }
        }
        KeyCode::End => {
            state.composer.clear_selection();
            if state.composer.text.is_empty() {
                state.scroll_to_bottom();
            } else {
                state.composer.move_end();
            }
        }
        KeyCode::Esc => {
            if state.is_busy() {
                let _ = command_tx.send(UserCommand::CancelCurrentTurn);
                state.flash(state.locale.esc_cancelling(state.glyphs.ellipsis));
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
            let page = state.last_approval_page.max(4);
            approval.diff_scroll = approval.diff_scroll.saturating_sub(page);
            state.approval = Some(approval);
        }
        KeyCode::PageDown => {
            let page = state.last_approval_page.max(4);
            approval.diff_scroll = approval
                .diff_scroll
                .saturating_add(page)
                .min(state.last_approval_max_scroll);
            state.approval = Some(approval);
        }
        KeyCode::Home => {
            approval.diff_scroll = 0;
            state.approval = Some(approval);
        }
        KeyCode::End => {
            approval.diff_scroll = state.last_approval_max_scroll;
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
    bg_tx: &mpsc::UnboundedSender<TuiUpdateEvent>,
) -> Option<RuntimeHandle> {
    let mut modal = state.modal.take()?;
    match &mut modal {
        ModalState::Update => {
            let page = state.last_modal_page.max(3);
            let actions = state.update_actions();
            let count = actions.len();
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {
                    state.modal_scroll = 0;
                    return None;
                }
                KeyCode::Left | KeyCode::BackTab => {
                    if count > 0 {
                        state.update_selected_action =
                            (state.update_selected_action + count - 1) % count;
                    }
                    state.modal = Some(modal);
                }
                KeyCode::Right | KeyCode::Tab => {
                    if count > 0 {
                        state.update_selected_action = (state.update_selected_action + 1) % count;
                    }
                    state.modal = Some(modal);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    state.modal_scroll = state.modal_scroll.saturating_sub(1);
                    state.modal = Some(modal);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    state.modal_scroll = state
                        .modal_scroll
                        .saturating_add(1)
                        .min(state.last_modal_max_scroll);
                    state.modal = Some(modal);
                }
                KeyCode::PageUp => {
                    state.modal_scroll = state.modal_scroll.saturating_sub(page);
                    state.modal = Some(modal);
                }
                KeyCode::PageDown => {
                    state.modal_scroll = state
                        .modal_scroll
                        .saturating_add(page)
                        .min(state.last_modal_max_scroll);
                    state.modal = Some(modal);
                }
                KeyCode::Home => {
                    state.modal_scroll = 0;
                    state.modal = Some(modal);
                }
                KeyCode::End => {
                    state.modal_scroll = state.last_modal_max_scroll;
                    state.modal = Some(modal);
                }
                KeyCode::Enter => {
                    let action = actions
                        .get(state.update_selected_action)
                        .copied()
                        .unwrap_or(UpdateAction::Close);
                    match action {
                        UpdateAction::Close => {
                            state.modal_scroll = 0;
                            return None;
                        }
                        UpdateAction::Check => {
                            state.modal = Some(modal);
                            start_update_check(state, bg_tx);
                        }
                        UpdateAction::Download => {
                            state.modal = Some(modal);
                            start_update_download(state, bg_tx);
                        }
                        UpdateAction::CancelDownload => {
                            if let Some(tok) = &state.update_cancel {
                                tok.cancel();
                            }
                            state.modal = Some(modal);
                        }
                        UpdateAction::Apply => {
                            state.modal = Some(modal);
                            apply_staged_update(state);
                        }
                    }
                }
                _ => state.modal = Some(modal),
            }
        }
        ModalState::Help | ModalState::Info { .. } => {
            let page = state.last_modal_page.max(4);
            match key.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => {
                    state.modal_scroll = 0;
                    return None;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    state.modal_scroll = state.modal_scroll.saturating_sub(1);
                    state.modal = Some(modal);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    state.modal_scroll = state
                        .modal_scroll
                        .saturating_add(1)
                        .min(state.last_modal_max_scroll);
                    state.modal = Some(modal);
                }
                KeyCode::PageUp => {
                    state.modal_scroll = state.modal_scroll.saturating_sub(page);
                    state.modal = Some(modal);
                }
                KeyCode::PageDown => {
                    state.modal_scroll = state
                        .modal_scroll
                        .saturating_add(page)
                        .min(state.last_modal_max_scroll);
                    state.modal = Some(modal);
                }
                KeyCode::Home => {
                    state.modal_scroll = 0;
                    state.modal = Some(modal);
                }
                KeyCode::End => {
                    state.modal_scroll = state.last_modal_max_scroll;
                    state.modal = Some(modal);
                }
                _ => state.modal = Some(modal),
            }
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
            let page = state.last_modal_page.max(1);
            let total = filtered_indices.len();
            match key.code {
                KeyCode::Esc => {
                    state.modal_scroll = 0;
                    state.picker_scroll = 0;
                    return None;
                }
                KeyCode::Up => {
                    if total > 0 {
                        *selected = (*selected + total - 1) % total;
                        state.picker_scroll = state::clamp_scroll_to_selection(
                            *selected,
                            state.picker_scroll,
                            page,
                            total,
                        );
                    }
                    state.modal = Some(modal);
                }
                KeyCode::Down => {
                    if total > 0 {
                        *selected = (*selected + 1) % total;
                        state.picker_scroll = state::clamp_scroll_to_selection(
                            *selected,
                            state.picker_scroll,
                            page,
                            total,
                        );
                    }
                    state.modal = Some(modal);
                }
                KeyCode::PageUp => {
                    let (next_sel, next_scroll) =
                        state::page_list_state(*selected, state.picker_scroll, page, total, false);
                    *selected = next_sel;
                    state.picker_scroll = next_scroll;
                    state.modal = Some(modal);
                }
                KeyCode::PageDown => {
                    let (next_sel, next_scroll) =
                        state::page_list_state(*selected, state.picker_scroll, page, total, true);
                    *selected = next_sel;
                    state.picker_scroll = next_scroll;
                    state.modal = Some(modal);
                }
                KeyCode::Home => {
                    *selected = 0;
                    state.picker_scroll = 0;
                    state.modal = Some(modal);
                }
                KeyCode::End => {
                    if total > 0 {
                        *selected = total - 1;
                        state.picker_scroll = total.saturating_sub(page);
                    }
                    state.modal = Some(modal);
                }
                KeyCode::Backspace => {
                    filter.pop();
                    *selected = 0;
                    state.picker_scroll = 0;
                    state.modal = Some(modal);
                }
                KeyCode::Enter => {
                    if let Some(&idx) = filtered_indices.get(*selected) {
                        let choice = &items[idx];
                        apply_model_choice(choice, state, command_tx, store);
                    }
                    state.modal_scroll = 0;
                    state.picker_scroll = 0;
                    return None;
                }
                KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    filter.push(ch);
                    *selected = 0;
                    state.picker_scroll = 0;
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
            let page = state.last_modal_page.max(1);
            let total = filtered_indices.len();
            match key.code {
                KeyCode::Esc => {
                    state.modal_scroll = 0;
                    state.picker_scroll = 0;
                    return None;
                }
                KeyCode::Up => {
                    if total > 0 {
                        *selected = (*selected + total - 1) % total;
                        state.picker_scroll = state::clamp_scroll_to_selection(
                            *selected,
                            state.picker_scroll,
                            page,
                            total,
                        );
                    }
                    state.modal = Some(modal);
                }
                KeyCode::Down => {
                    if total > 0 {
                        *selected = (*selected + 1) % total;
                        state.picker_scroll = state::clamp_scroll_to_selection(
                            *selected,
                            state.picker_scroll,
                            page,
                            total,
                        );
                    }
                    state.modal = Some(modal);
                }
                KeyCode::PageUp => {
                    let (next_sel, next_scroll) =
                        state::page_list_state(*selected, state.picker_scroll, page, total, false);
                    *selected = next_sel;
                    state.picker_scroll = next_scroll;
                    state.modal = Some(modal);
                }
                KeyCode::PageDown => {
                    let (next_sel, next_scroll) =
                        state::page_list_state(*selected, state.picker_scroll, page, total, true);
                    *selected = next_sel;
                    state.picker_scroll = next_scroll;
                    state.modal = Some(modal);
                }
                KeyCode::Home => {
                    *selected = 0;
                    state.picker_scroll = 0;
                    state.modal = Some(modal);
                }
                KeyCode::End => {
                    if total > 0 {
                        *selected = total - 1;
                        state.picker_scroll = total.saturating_sub(page);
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
                        state.modal_scroll = 0;
                        return switch_session(target, state, store);
                    }
                    state.modal_scroll = 0;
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
    store: Option<&Arc<dyn SessionStore>>,
) {
    let settings_store = FileSettingsStore::default_location().ok();
    let saved_settings = settings_store
        .as_ref()
        .and_then(|s| s.load_settings().ok().flatten());
    if let Some(pid) = &choice.profile_id
        && let Some(settings) = saved_settings.as_ref()
        && settings.profiles.iter().any(|p| &p.id == pid)
    {
        let picked = SessionModel::pick(
            settings,
            pid,
            &choice.model,
            Some(state.config.thinking_level),
        )
        .unwrap_or_else(|| SessionModel {
            profile_id: pid.clone(),
            model: choice.model.clone(),
            thinking_level: state.config.thinking_level,
        });
        let mut next = picked
            .project(settings)
            .to_agent_config(state.workspace.clone())
            .with_thinking_level(picked.thinking_level);
        next.agent_mode = state.config.agent_mode;
        next.permission_mode = state.config.permission_mode;
        next.web_search_backend = state.config.web_search_backend.clone();
        if let Some(ss) = settings_store.as_ref() {
            let _ = ss.apply_cli_web_preferences(&mut next);
        }
        for (k, v) in &state.config.tool_permissions {
            next.tool_permissions.entry(k.clone()).or_insert(*v);
        }
        next.context_window_tokens = next.effective_context_window_tokens();
        state.config = next.clone();
        let _ = command_tx.send(UserCommand::UpdateConfig { config: next });
    } else if let Some(pid) = &choice.profile_id
        && let Some(profile) = state.profiles.iter().find(|p| &p.id == pid)
    {
        let mut next = profile.to_agent_config(&state.workspace);
        next.model = choice.model.clone();
        next.agent_mode = state.config.agent_mode;
        next.permission_mode = state.config.permission_mode;
        next.thinking_level = state.config.thinking_level;
        next.web_search_backend = state.config.web_search_backend.clone();
        for (k, v) in &state.config.tool_permissions {
            next.tool_permissions.entry(k.clone()).or_insert(*v);
        }
        next.context_window_tokens = next.effective_context_window_tokens();
        state.config = next.clone();
        let _ = command_tx.send(UserCommand::UpdateConfig { config: next });
    } else {
        let mut next = state.config.clone().with_model(choice.model.clone());
        next.context_window_tokens = next.effective_context_window_tokens();
        state.config = next.clone();
        let _ = command_tx.send(UserCommand::UpdateConfig { config: next });
    }
    persist_session_model(store, state, choice.profile_id.as_deref());
    let win_label =
        state::format_short_tokens(u64::from(state.config.effective_context_window_tokens()));
    state.flash(format!(
        "{} {} {} [{win_label}]",
        state.locale.pick("Model", "模型", "模型"),
        state.glyphs.arrow,
        state.config.model
    ));
}

fn format_busy_ms(ms: u64) -> String {
    let secs = ms / 1000;
    if secs >= 3600 {
        format!(
            "{}h {:02}m {:02}s",
            secs / 3600,
            (secs % 3600) / 60,
            secs % 60
        )
    } else if secs >= 60 {
        format!("{:02}:{:02}", secs / 60, secs % 60)
    } else if secs > 0 {
        format!("{secs}s")
    } else {
        format!("{ms}ms")
    }
}

fn switch_session(
    target: SessionMeta,
    state: &mut TuiState,
    store: Option<&Arc<dyn SessionStore>>,
) -> Option<RuntimeHandle> {
    let records = store
        .and_then(|s| s.load_records(&target.id).ok())
        .unwrap_or_default();
    restore_session_preferences(&target, state, true, true, true);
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
        text: state
            .locale
            .switched_session(target.id.as_str(), records.len()),
    });
    Some(rt)
}

fn execute_slash_command(
    raw: &str,
    state: &mut TuiState,
    command_tx: &mpsc::UnboundedSender<UserCommand>,
    store: Option<&Arc<dyn SessionStore>>,
    bg_tx: &mpsc::UnboundedSender<TuiUpdateEvent>,
) -> Option<RuntimeHandle> {
    let mut parts = raw.split_whitespace();
    let cmd = parts.next().unwrap_or("").to_lowercase();
    let arg = parts.collect::<Vec<_>>().join(" ");

    match cmd.as_str() {
        "quit" | "exit" | "q" => {
            state.should_quit = true;
        }
        "help" | "?" => {
            state.modal_scroll = 0;
            state.modal = Some(ModalState::Help);
        }
        "clear" => {
            state.transcript.clear();
            state.tool_index_by_call.clear();
            state.scroll_to_bottom();
            state.flash(state.locale.viewport_cleared());
        }
        "compact" => {
            let _ = command_tx.send(UserCommand::CompactConversation);
            state.transcript.push(TranscriptEntry::System {
                text: state.locale.compacting_notice(state.glyphs.ellipsis),
            });
        }
        "model" => {
            if arg.is_empty() {
                state.open_model_picker();
            } else {
                let profile_id = matching_profile_id(&state.config, &state.profiles);
                let choice = state::ModelChoice {
                    profile_id,
                    profile_name: String::new(),
                    model: arg,
                    is_current: true,
                    context_window: state.config.effective_context_window_tokens(),
                };
                apply_model_choice(&choice, state, command_tx, store);
            }
        }
        "mode" => {
            let next = match arg.to_lowercase().as_str() {
                "" => state.cycle_agent_mode(),
                "agent" => AgentMode::Agent,
                "plan" => AgentMode::Plan,
                "goal" => AgentMode::Goal,
                other => {
                    state.flash(state.locale.unknown_mode(other));
                    return None;
                }
            };
            state.config.agent_mode = next;
            let _ = command_tx.send(UserCommand::UpdateConfig {
                config: state.config.clone(),
            });
            persist_session_execution(store, state);
            state.flash(format!(
                "{} {} {}",
                state.locale.pick("Mode", "模式", "模式"),
                state.glyphs.arrow,
                state.locale.agent_mode(next)
            ));
        }
        "permission" | "perm" => {
            let next = match arg.to_lowercase().as_str() {
                "" => state.cycle_permission_mode(),
                "ask" => PermissionMode::Ask,
                "accept-edits" | "edits" => PermissionMode::AcceptEdits,
                "auto" => PermissionMode::Auto,
                other => {
                    state.flash(state.locale.unknown_permission(other));
                    return None;
                }
            };
            state.config.permission_mode = next;
            let _ = command_tx.send(UserCommand::SetPermissionMode { mode: next });
            persist_session_execution(store, state);
            state.flash(format!(
                "{} {} {}",
                state.locale.pick("Permission", "权限", "權限"),
                state.glyphs.arrow,
                state.locale.permission_mode(next)
            ));
        }
        "thinking" | "think" => {
            let next = match arg.to_lowercase().as_str() {
                "" => {
                    state.flash(
                        state.locale.current_thinking(
                            state
                                .locale
                                .thinking_level(state.config.effective_thinking_level()),
                        ),
                    );
                    return None;
                }
                other => match ThinkingLevel::parse_id(other) {
                    Some(level) => level,
                    None => {
                        state.flash(state.locale.unknown_thinking(other));
                        return None;
                    }
                },
            };
            state.config = state.config.clone().with_thinking_level(next);
            let _ = command_tx.send(UserCommand::UpdateConfig {
                config: state.config.clone(),
            });
            persist_session_model(store, state, None);
            state.flash(format!(
                "{} {} {}",
                state.locale.pick("Thinking", "思考", "思考"),
                state.glyphs.arrow,
                state.locale.thinking_level(next)
            ));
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
                rows.push(state.locale.no_skills().to_string());
            }
            state.modal_scroll = 0;
            state.modal = Some(ModalState::Info {
                title: state.locale.skills_title().to_string(),
                lines: rows,
            });
        }
        "settings" => {
            let loc = state.locale;
            let sub = arg.trim().to_ascii_lowercase();
            let settings_store = FileSettingsStore::default_location().ok();
            let Some(saved) = settings_store
                .as_ref()
                .and_then(|s| s.load_settings().ok().flatten())
            else {
                state.flash(loc.settings_unavailable());
                return None;
            };
            if sub == "reload" {
                state.profiles = saved.profiles.clone();
                state.apply_app_settings(&saved);
                let prev_mode = state.config.agent_mode;
                let prev_perm = state.config.permission_mode;
                let prev_model = state.config.model.clone();
                let prev_thinking = state.config.thinking_level;
                let mut next = if let Some(pid) =
                    matching_profile_id(&state.config, &saved.profiles)
                    && let Some(picked) =
                        SessionModel::pick(&saved, &pid, &prev_model, Some(prev_thinking))
                {
                    picked
                        .project(&saved)
                        .to_agent_config(state.workspace.clone())
                        .with_thinking_level(picked.thinking_level)
                } else {
                    saved.to_agent_config(state.workspace.clone())
                };
                next.agent_mode = prev_mode;
                next.permission_mode = prev_perm;
                next.context_window_tokens = next.effective_context_window_tokens();
                state.config = next.clone();
                let _ = command_tx.send(UserCommand::UpdateConfig { config: next });
                state.flash(loc.settings_reloaded());
            }
            let win_label = state::format_short_tokens(u64::from(
                state.config.effective_context_window_tokens(),
            ));
            let yes_no = |v: bool| {
                loc.pick(
                    if v { "on" } else { "off" },
                    if v { "开" } else { "关" },
                    if v { "開" } else { "關" },
                )
            };
            let steps = match state.config.effective_step_limit() {
                Some(n) => n.to_string(),
                None => loc.pick("unlimited", "无限", "無限").to_string(),
            };
            let proxy_label = if saved.proxy.enabled && !saved.proxy.url.trim().is_empty() {
                saved.proxy.url.trim().to_string()
            } else {
                yes_no(false).to_string()
            };
            let mcp_enabled = saved.mcp_servers.iter().filter(|m| !m.disabled).count();
            let lines = vec![
                format!(
                    "{}: {} ({win_label})",
                    loc.pick("Model / window", "模型 / 窗口", "模型 / 視窗"),
                    state.config.model
                ),
                format!(
                    "{}: {} / {} / {}",
                    loc.pick(
                        "Mode / perm / think",
                        "模式 / 权限 / 思考",
                        "模式 / 權限 / 思考"
                    ),
                    loc.agent_mode(state.config.agent_mode),
                    loc.permission_mode(state.config.permission_mode),
                    loc.thinking_level(state.config.effective_thinking_level())
                ),
                format!(
                    "{}: {}s | {}: {steps}",
                    loc.pick("Idle timeout", "空闲超时", "閒置逾時"),
                    state.config.model_idle_timeout_secs,
                    loc.pick("Max steps", "最大步数", "最大步數")
                ),
                String::new(),
                format!(
                    "-- {} --",
                    loc.pick("Display & Input", "显示与输入", "顯示與輸入")
                ),
                format!(
                    "  show_thinking: {} | auto_collapse: {}",
                    yes_no(state.show_thinking),
                    yes_no(!state.expand_reasoning)
                ),
                format!(
                    "  show_context: {} | remaining: {} | enter_to_send: {}",
                    yes_no(state.show_context_usage),
                    yes_no(state.context_usage_remaining),
                    yes_no(state.enter_to_send)
                ),
                format!(
                    "  tool_durations: {} | changed_files: {} | turn_stats: {}",
                    yes_no(state.dialogue_display.tool_durations),
                    yes_no(state.dialogue_display.changed_files),
                    yes_no(state.dialogue_display.turn_stats)
                ),
                format!(
                    "  expand_running: {} | follow_live: {} | cmd_first: {}",
                    yes_no(state.dialogue_display.expand_running),
                    yes_no(state.dialogue_display.follow_live_items),
                    yes_no(state.transcript_command_first)
                ),
                String::new(),
                format!(
                    "-- {} --",
                    loc.pick("Runtime & Tools", "运行时与工具", "執行階段與工具")
                ),
                format!(
                    "  proxy: {proxy_label} | computer_use: {}",
                    yes_no(state.config.computer_use)
                ),
                format!(
                    "  acp: {} | ccr: {} | ceiling: {:?}",
                    yes_no(state.config.acp.enabled),
                    yes_no(state.config.acp.ccr.enabled),
                    state.config.turn_permission_ceiling
                ),
                format!(
                    "  disabled_skills: {} | custom_subagents: {} | mcp: {mcp_enabled}",
                    saved.disabled_skills.len(),
                    saved.custom_subagents.len()
                ),
                format!(
                    "  global_instructions: {} bytes | tool_permissions: {}",
                    saved.global_instructions.trim().len(),
                    saved.tool_permissions.len()
                ),
            ];
            state.modal_scroll = 0;
            state.modal = Some(ModalState::Info {
                title: loc.settings_title().to_string(),
                lines,
            });
        }
        "copy" => {
            if let Some(reply) = state.last_assistant_text().map(str::to_owned) {
                match clipboard::write_text(&reply) {
                    Ok(()) => state.flash(state.locale.copied_last_reply()),
                    Err(err) => state.flash(state.locale.flash_clipboard_error(&err)),
                }
            } else {
                state.flash(state.locale.no_reply_to_copy());
            }
        }
        "cost" | "context" => {
            let window = state.config.effective_context_window_tokens();
            let used = state.context_tokens_used();
            let remaining = u64::from(window).saturating_sub(used);
            let ratio = state.context_ratio();
            let pct_str = state::format_context_percent(ratio);
            let cost = state
                .estimated_cost()
                .unwrap_or_else(|| state.locale.unknown_pricing().to_string());
            let stats = state.session_metrics.stats();
            let loc = state.locale;
            let mut lines = vec![
                format!(
                    "{}: {}",
                    loc.pick("Model", "模型", "模型"),
                    state.config.model
                ),
                format!(
                    "{}: {} / {} ({pct_str})",
                    loc.pick("Context used", "当前上下文占用", "目前上下文佔用"),
                    state::format_short_tokens(used),
                    state::format_short_tokens(u64::from(window))
                ),
                format!(
                    "{}: {} / {} tok",
                    loc.pick("Exact tokens", "精确上下文", "精確上下文"),
                    used,
                    window
                ),
                format!(
                    "{}: {} tok",
                    loc.pick("Remaining", "剩余可用", "剩餘可用"),
                    remaining
                ),
            ];
            if let Some(ctx) = state.request_context {
                lines.push(String::new());
                lines.push(format!(
                    "-- {} --",
                    loc.pick(
                        "Latest Request Breakdown (est.)",
                        "最近请求组成（估算）",
                        "最近請求組成（估算）"
                    )
                ));
                lines.push(format!(
                    "  system {}  conv {}  tools {}",
                    state::format_short_tokens(ctx.system),
                    state::format_short_tokens(ctx.conversation),
                    state::format_short_tokens(ctx.tool_schemas)
                ));
                lines.push(format!(
                    "  calls {}  results {}  reasoning {}",
                    state::format_short_tokens(ctx.tool_calls),
                    state::format_short_tokens(ctx.tool_results),
                    state::format_short_tokens(ctx.reasoning)
                ));
            }
            lines.push(String::new());
            lines.push(format!(
                "-- {} --",
                loc.pick("Session Totals", "会话累计", "會話累計")
            ));
            let prompt_total = stats.prompt_tokens.unwrap_or(state.total_prompt_tokens);
            let output_total = stats
                .completion_tokens
                .unwrap_or(state.total_completion_tokens);
            lines.push(format!(
                "  {}: {} | {}: {}",
                loc.pick("Prompt", "输入", "輸入"),
                prompt_total,
                loc.pick("Output", "输出", "輸出"),
                output_total
            ));
            if let (Some(uncached), Some(cached)) =
                (stats.uncached_input_tokens, stats.cache_read_tokens)
            {
                let hit = stats
                    .cache_hit_percent
                    .map(|p| format!("{p:.1}%"))
                    .unwrap_or_else(|| "-".to_string());
                lines.push(format!(
                    "  {}: {} | {}: {} | {}: {hit}",
                    loc.pick("Uncached", "未缓存", "未快取"),
                    uncached,
                    loc.pick("Cache read", "缓存命中", "快取命中"),
                    cached,
                    loc.pick("Hit rate", "命中率", "命中率")
                ));
            }
            lines.push(format!(
                "  {}: {cost}",
                loc.pick("Estimated cost", "预估费用", "預估費用")
            ));
            if stats.output_tps.is_some()
                || stats.mean_ttft_ms.is_some()
                || stats.model_ms.is_some()
                || stats.tool_ms.is_some()
            {
                lines.push(String::new());
                lines.push(format!(
                    "-- {} --",
                    loc.pick("Performance", "性能与耗时", "效能與耗時")
                ));
                let tps = stats
                    .output_tps
                    .map(|v| format!("{v:.1} tok/s"))
                    .unwrap_or_else(|| "-".to_string());
                let ttft = stats
                    .mean_ttft_ms
                    .map(|ms| format!("{:.2}s", ms / 1000.0))
                    .unwrap_or_else(|| "-".to_string());
                let model_t = stats
                    .model_ms
                    .map(format_busy_ms)
                    .unwrap_or_else(|| "-".to_string());
                let tool_t = stats
                    .tool_ms
                    .map(format_busy_ms)
                    .unwrap_or_else(|| "-".to_string());
                lines.push(format!("  TPS: {tps} | TTFT: {ttft}"));
                lines.push(format!(
                    "  {}: {model_t} | {}: {tool_t}",
                    loc.pick("Model time", "模型耗时", "模型耗時"),
                    loc.pick("Tool time", "工具耗时", "工具耗時")
                ));
            }
            state.modal_scroll = 0;
            state.modal = Some(ModalState::Info {
                title: loc.cost_title().to_string(),
                lines,
            });
        }
        "update" => {
            let sub = arg.trim().to_ascii_lowercase();
            let loc = state.locale;
            state.modal_scroll = 0;
            state.update_selected_action = 0;
            state.update_notice = (cfg!(windows)
                && updates::cli_in_registered_install()
                && updates::sibling_ui_in_use())
            .then(|| loc.update_desktop_running_warning().to_string());
            match sub.as_str() {
                "" => {
                    state.modal = Some(ModalState::Update);
                    if state.latest_release.is_none() && !state.update_busy {
                        start_update_check(state, bg_tx);
                    }
                }
                "check" => {
                    state.modal = Some(ModalState::Update);
                    start_update_check(state, bg_tx);
                }
                "download" => {
                    state.modal = Some(ModalState::Update);
                    start_update_download(state, bg_tx);
                }
                "apply" | "install" => {
                    state.modal = Some(ModalState::Update);
                    apply_staged_update(state);
                }
                _ => {
                    state.flash(loc.update_usage());
                }
            }
        }
        "new" => {
            let id = SessionId::generate();
            let new_title = state.locale.new_session_title().to_string();
            if let Some(s) = store {
                let meta = SessionMeta::new(
                    id.clone(),
                    &new_title,
                    &state.workspace,
                    state.config.model.clone(),
                );
                seed_new_session_meta(s, &meta, &state.config, &state.profiles);
            }
            let rt = RuntimeHandle::spawn(
                state.config.clone(),
                Conversation::new(state.config.system_prompt.clone()),
                id.clone(),
                store.cloned(),
            );
            if let Ok(rt) = rt {
                state.session_id = id;
                state.session_title = new_title;
                state.transcript.clear();
                state.tool_index_by_call.clear();
                state.todos.clear();
                state.work_runs.clear();
                state.reset_session_counters();
                state.scroll_to_bottom();
                state.flash(state.locale.started_new_session());
                return Some(rt);
            }
            state.flash(state.locale.failed_new_session());
        }
        "resume" => {
            let Some(s) = store else {
                state.flash(state.locale.session_store_unavailable());
                return None;
            };
            let sessions = sessions_for_workspace(s, &state.workspace);
            if !arg.is_empty()
                && let Some(meta) = sessions
                    .iter()
                    .find(|m| m.id.as_str() == arg || m.id.as_str().starts_with(&arg))
                    .cloned()
                    .or_else(|| {
                        s.list_sessions()
                            .unwrap_or_default()
                            .into_iter()
                            .find(|m| m.id.as_str() == arg)
                    })
            {
                return switch_session(meta, state, store);
            }
            state.modal_scroll = 0;
            state.picker_scroll = 0;
            state.modal = Some(ModalState::SessionPicker {
                items: sessions,
                filter: arg,
                selected: 0,
            });
        }
        other => {
            state.flash(state.locale.unknown_command(other, state.glyphs.dash));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tui_persists_and_restores_per_session_execution_and_model() {
        let dir = tempfile::tempdir().unwrap();
        let store: Arc<dyn SessionStore> = Arc::new(FileSessionStore::open(dir.path()).unwrap());
        let profile = ProviderProfile {
            id: "p1".into(),
            name: "Test".into(),
            kind: quench_core::ProviderKind::default(),
            api_base: "https://example.invalid/v1".into(),
            api_key: "k".into(),
            model: "m1".into(),
            available_models: vec!["m1".into(), "m2".into()],
        };
        let mut cfg = profile.to_agent_config(dir.path());
        cfg.agent_mode = AgentMode::Agent;
        cfg.permission_mode = PermissionMode::Auto;
        cfg.thinking_level = ThinkingLevel::High;

        let (meta_a, _, resumed_a) = load_or_create_session(
            dir.path(),
            &cfg,
            std::slice::from_ref(&profile),
            Some(&store),
            None,
            false,
        );
        assert!(!resumed_a);
        let saved_a = store.load_meta(&meta_a.id).unwrap().unwrap();
        assert_eq!(
            saved_a.execution_modes(),
            (AgentMode::Agent, PermissionMode::Auto)
        );
        assert_eq!(
            saved_a.model_selection.as_ref().map(|m| (
                m.profile_id.as_str(),
                m.model.as_str(),
                m.thinking_level
            )),
            Some(("p1", "m1", ThinkingLevel::High))
        );

        let mut state = TuiState::new(
            dir.path().to_path_buf(),
            cfg.clone(),
            vec![profile],
            meta_a.id.clone(),
            meta_a.title.clone(),
        );
        state.config.agent_mode = AgentMode::Plan;
        state.config.permission_mode = PermissionMode::AcceptEdits;
        state.config.model = "m2".into();
        state.config.thinking_level = ThinkingLevel::Low;
        persist_session_execution(Some(&store), &state);
        persist_session_model(Some(&store), &state, None);

        let reloaded = store.load_meta(&meta_a.id).unwrap().unwrap();
        assert_eq!(
            reloaded.execution_modes(),
            (AgentMode::Plan, PermissionMode::AcceptEdits)
        );
        assert_eq!(
            reloaded.model_selection.as_ref().map(|m| (
                m.profile_id.as_str(),
                m.model.as_str(),
                m.thinking_level
            )),
            Some(("p1", "m2", ThinkingLevel::Low))
        );

        // Restoring into a state with different defaults applies the saved session execution.
        let mut fresh_state = TuiState::new(
            dir.path().to_path_buf(),
            cfg,
            Vec::new(),
            meta_a.id,
            meta_a.title,
        );
        restore_session_preferences(&reloaded, &mut fresh_state, true, true, false);
        assert_eq!(fresh_state.config.agent_mode, AgentMode::Plan);
        assert_eq!(
            fresh_state.config.permission_mode,
            PermissionMode::AcceptEdits
        );
    }

    #[test]
    fn resume_filters_sessions_to_current_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let ws_a = dir.path().join("project-a");
        let ws_b = dir.path().join("project-b");
        std::fs::create_dir_all(&ws_a).unwrap();
        std::fs::create_dir_all(&ws_b).unwrap();
        let store: Arc<dyn SessionStore> = Arc::new(FileSessionStore::open(dir.path()).unwrap());

        let s_a = SessionMeta::new(SessionId::new("s-a1").unwrap(), "A chat", &ws_a, "m");
        let s_b = SessionMeta::new(SessionId::new("s-b1").unwrap(), "B chat", &ws_b, "m");
        let mut s_child = SessionMeta::new(SessionId::new("s-child").unwrap(), "Child", &ws_a, "m");
        s_child.parent_session_id = Some(s_a.id.clone());
        let mut s_arch = SessionMeta::new(SessionId::new("s-arch").unwrap(), "Arch", &ws_a, "m");
        s_arch.archived = true;

        for m in [&s_a, &s_b, &s_child, &s_arch] {
            store.save_meta(m).unwrap();
        }

        let listed = sessions_for_workspace(&store, &ws_a);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, s_a.id);
    }

    #[test]
    fn tui_relaunch_context_restores_workspace_only_from_install_dir_and_expires() {
        let dir = tempfile::tempdir().unwrap();
        let updates_dir = dir.path().join("updates");
        let install_dir = dir.path().join("install");
        let project_dir = dir.path().join("my-project");
        let other_dir = dir.path().join("other");
        for d in [&updates_dir, &install_dir, &project_dir, &other_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        let sid = SessionId::new("s-relaunch-1").unwrap();

        // Happy path: relaunched from install dir within TTL restores both workspace and session.
        save_relaunch_context_in(&updates_dir, &project_dir, &sid, 1_000);
        let restored =
            consume_relaunch_context_in(&updates_dir, &install_dir, Some(&install_dir), 5_000)
                .expect("should restore relaunch context");
        assert_eq!(restored.workspace, project_dir);
        assert_eq!(restored.session_id.as_deref(), Some("s-relaunch-1"));
        // One-shot: file is deleted after consumption.
        assert!(!updates_dir.join(TUI_RELAUNCH_FILE).exists());

        // Starting manually inside a different project folder must NOT be hijacked.
        save_relaunch_context_in(&updates_dir, &project_dir, &sid, 1_000);
        assert!(
            consume_relaunch_context_in(&updates_dir, &other_dir, Some(&install_dir), 5_000)
                .is_none()
        );
        assert!(!updates_dir.join(TUI_RELAUNCH_FILE).exists());

        // Expired relaunch context is discarded.
        save_relaunch_context_in(&updates_dir, &project_dir, &sid, 1_000);
        assert!(
            consume_relaunch_context_in(
                &updates_dir,
                &install_dir,
                Some(&install_dir),
                1_000 + TUI_RELAUNCH_MAX_AGE_MS + 1,
            )
            .is_none()
        );
    }

    #[test]
    fn flush_ascii_rows_erases_changed_rows_and_skips_unchanged_rows() {
        use ratatui::buffer::Buffer;
        use ratatui::layout::Rect;
        use ratatui::style::Style;

        let mut buf = Buffer::empty(Rect::new(0, 0, 12, 3));
        buf.set_string(0, 0, "header", Style::default());
        buf.set_string(0, 1, "测试骑车", Style::default());
        buf.set_string(0, 2, "ready", Style::default());
        let mut hashes = Vec::new();
        let mut out = Vec::new();
        flush_ascii_rows(&buf, &mut out, &mut hashes).unwrap();
        let first = String::from_utf8(out).unwrap();
        assert_eq!(first.matches("\x1b[2K").count(), 3);
        assert!(first.contains("测试骑车"));

        // Re-flushing an identical frame emits zero bytes.
        let mut out_idle = Vec::new();
        flush_ascii_rows(&buf, &mut out_idle, &mut hashes).unwrap();
        assert!(out_idle.is_empty());

        // Shortening row 1 (dropping '骑车') clears ONLY row 1 with ESC[2K.
        let mut buf2 = buf.clone();
        buf2.set_string(0, 1, "测试        ", Style::default());
        let mut out_row1 = Vec::new();
        flush_ascii_rows(&buf2, &mut out_row1, &mut hashes).unwrap();
        let second = String::from_utf8(out_row1).unwrap();
        assert_eq!(second.matches("\x1b[2K").count(), 1);
        assert!(!second.contains("骑"));
        assert!(!second.contains("header"));
        assert!(!second.contains("ready"));
    }
}
