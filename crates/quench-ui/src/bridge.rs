//! Tokio ↔ GPUI multi-session bridge.
//!
//! The GUI never touches files, git, session storage or editors directly. It only sends
//! [`BridgeCommand`]s and consumes [`BridgeEvent`]s. All of that work happens on a dedicated OS
//! thread named [`RUNTIME_THREAD_NAME`] that owns a Tokio runtime; every session gets its own
//! [`AgentRuntime`] so switching sessions never kills a background turn.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use quench_core::session::DEFAULT_SESSION_TITLE;
use quench_core::{
    AgentConfig, AgentEvent, AgentRuntime, CoreError, FileSessionStore, SessionId, SessionMeta,
    SessionPersistence, SessionRecord, SessionStore, UserCommand, WorktreeDiffSummary,
    rebuild_conversation, worktree,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;
use tokio::task::JoinHandle as TaskHandle;

/// Name of the OS thread that owns the Tokio runtime and every agent session.
pub const RUNTIME_THREAD_NAME: &str = "quench-tokio-runtime";

/// How long we wait for one session runtime to wind down before abandoning its task.
const SESSION_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Commands the GPUI layer sends to the background thread.
#[derive(Debug, Clone)]
pub enum BridgeCommand {
    /// List persisted sessions and probe the primary workspace git status.
    LoadSessions,
    /// Create a fresh session, optionally inside an isolated git worktree.
    CreateSession {
        /// Workspace (repository root) the session operates in.
        workspace: PathBuf,
        /// Optional title; the default title is used when missing.
        title: Option<String>,
        /// Whether the session runs inside a dedicated worktree.
        use_worktree: bool,
    },
    /// Open (and lazily resume) an existing session.
    OpenSession {
        /// Session to open.
        session_id: SessionId,
    },
    /// Forward a [`UserCommand`] to one session without blocking.
    SendAgentCommand {
        /// Target session.
        session_id: SessionId,
        /// Command forwarded to the session runtime.
        command: UserCommand,
    },
    /// Rename a session.
    RenameSession {
        /// Target session.
        session_id: SessionId,
        /// New title.
        title: String,
    },
    /// Delete a session and, when present, its worktree.
    DeleteSession {
        /// Target session.
        session_id: SessionId,
        /// Remove the worktree even when it has uncommitted changes.
        force_worktree: bool,
    },
    /// Probe whether a workspace is a git repository.
    ProbeWorkspaceGit {
        /// Workspace to probe.
        workspace: PathBuf,
    },
    /// Compute the worktree diff summary of one session.
    QueryWorktreeDiff {
        /// Target session.
        session_id: SessionId,
    },
    /// Open a file in the user's editor; never blocks the UI.
    OpenInEditor {
        /// File to open.
        path: PathBuf,
        /// Optional 1-based line to jump to.
        line: Option<u32>,
    },
    /// Stop every session and leave the background thread.
    Shutdown,
}

/// Events the background thread sends to the GPUI layer.
#[derive(Debug, Clone)]
pub enum BridgeEvent {
    /// Result of [`BridgeCommand::LoadSessions`] (newest first).
    SessionsLoaded {
        /// Persisted sessions.
        sessions: Vec<SessionMeta>,
    },
    /// A session was created and saved.
    SessionCreated {
        /// Metadata of the new session.
        meta: SessionMeta,
    },
    /// A session is open; `records` is its persisted transcript.
    SessionOpened {
        /// Metadata of the opened session.
        meta: SessionMeta,
        /// Persisted transcript records, oldest first.
        records: Vec<SessionRecord>,
    },
    /// Metadata changed (tokens, title, timestamps).
    SessionUpdated {
        /// Fresh metadata.
        meta: SessionMeta,
    },
    /// A session was deleted from disk.
    SessionDeleted {
        /// Deleted session id.
        session_id: SessionId,
    },
    /// The worktree is dirty and the user must confirm a forced delete.
    DeleteNeedsForce {
        /// Session whose worktree is dirty.
        session_id: SessionId,
        /// Worktree path.
        worktree_path: PathBuf,
        /// Short `git status` output.
        status: String,
    },
    /// Git status of a workspace.
    WorkspaceGitStatus {
        /// Probed workspace.
        workspace: PathBuf,
        /// `true` when the workspace is inside a git repository.
        is_git_repo: bool,
    },
    /// Diff summary of a session worktree.
    WorktreeDiffLoaded {
        /// Session the summary belongs to.
        session_id: SessionId,
        /// Computed summary.
        summary: WorktreeDiffSummary,
    },
    /// An [`AgentEvent`] of one session.
    Agent {
        /// Session that produced the event.
        session_id: SessionId,
        /// Forwarded event.
        event: AgentEvent,
    },
    /// A background failure that is not tied to an agent turn.
    Error {
        /// Session the error belongs to, when known.
        session_id: Option<SessionId>,
        /// Human readable message.
        message: String,
    },
}

/// Outcome of one background command, controlling the worker loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlFlow {
    Continue,
    Stop,
}

/// Handle to the background thread plus the event stream it produces.
///
/// Dropping the handle stops every session (through [`oneshot`]) and joins the thread.
pub struct TokioAgentBridge {
    cmd_tx: UnboundedSender<BridgeCommand>,
    thread: Option<JoinHandle<()>>,
    stop_tx: Option<oneshot::Sender<()>>,
}

impl TokioAgentBridge {
    /// Starts a bridge that keeps its sessions in the platform default location.
    ///
    /// # Errors
    ///
    /// Returns an error when the session store or the runtime thread cannot be created.
    pub fn start(
        base_config: AgentConfig,
    ) -> anyhow::Result<(Self, UnboundedReceiver<BridgeEvent>)> {
        let store = FileSessionStore::default_location()
            .map_err(|error| anyhow::anyhow!("failed to open the session store: {error}"))?;
        Self::start_with_store(base_config, Arc::new(store))
    }

    /// Starts a bridge with an explicit [`SessionStore`] (used by tests).
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime thread cannot be created.
    pub fn start_with_store(
        base_config: AgentConfig,
        store: Arc<dyn SessionStore>,
    ) -> anyhow::Result<(Self, UnboundedReceiver<BridgeEvent>)> {
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel();
        let (startup_tx, startup_rx) = mpsc::channel();
        let (stop_tx, stop_rx) = oneshot::channel();

        let thread = thread::Builder::new()
            .name(RUNTIME_THREAD_NAME.to_string())
            .spawn(move || {
                run_background_thread(base_config, store, cmd_rx, event_tx, startup_tx, stop_rx)
            })
            .map_err(|error| anyhow::anyhow!("failed to spawn `{RUNTIME_THREAD_NAME}`: {error}"))?;

        match startup_rx.recv() {
            Ok(Startup::Ready) => Ok((
                Self {
                    cmd_tx,
                    thread: Some(thread),
                    stop_tx: Some(stop_tx),
                },
                event_rx,
            )),
            Ok(Startup::Failed(message)) => {
                let _ = thread.join();
                Err(anyhow::anyhow!(
                    "failed to start the agent runtime: {message}"
                ))
            }
            Err(_) => {
                let _ = thread.join();
                Err(anyhow::anyhow!(
                    "the agent runtime thread exited before it became ready"
                ))
            }
        }
    }

    /// Sends a command without blocking the caller.
    ///
    /// # Errors
    ///
    /// Returns the reason when the runtime thread is already gone.
    pub fn send(&self, command: BridgeCommand) -> Result<(), String> {
        self.cmd_tx
            .send(command)
            .map_err(|_| "the agent runtime is no longer running".to_string())
    }

    /// Stops every session and waits for the background thread to exit.
    pub fn shutdown(mut self) {
        self.stop_inner();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    fn stop_inner(&mut self) {
        if let Some(stop_tx) = self.stop_tx.take() {
            let _ = stop_tx.send(());
        }
    }
}

impl Drop for TokioAgentBridge {
    fn drop(&mut self) {
        self.stop_inner();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// One-shot startup handshake between the runtime thread and [`TokioAgentBridge::start`].
enum Startup {
    Ready,
    Failed(String),
}

fn run_background_thread(
    base_config: AgentConfig,
    store: Arc<dyn SessionStore>,
    mut cmd_rx: UnboundedReceiver<BridgeCommand>,
    event_tx: UnboundedSender<BridgeEvent>,
    startup_tx: mpsc::Sender<Startup>,
    stop_rx: oneshot::Receiver<()>,
) {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("quench-agent-worker")
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = startup_tx.send(Startup::Failed(error.to_string()));
            return;
        }
    };

    runtime.block_on(async move {
        if startup_tx.send(Startup::Ready).is_err() {
            return;
        }
        let mut worker = Worker {
            base: base_config,
            store,
            events: event_tx.clone(),
            sessions: HashMap::new(),
        };
        let stop = async move {
            let _ = stop_rx.await;
        };
        tokio::pin!(stop);

        loop {
            tokio::select! {
                command = cmd_rx.recv() => match command {
                    Some(BridgeCommand::Shutdown) | None => break,
                    Some(command) => {
                        if worker.handle(command).await == ControlFlow::Stop {
                            break;
                        }
                    }
                },
                () = &mut stop => break,
            }
        }

        worker.shutdown_all().await;
        drop(worker);
        drop(event_tx);
    });
}

/// One live agent session owned by the worker.
struct RunningSession {
    cmd_tx: UnboundedSender<UserCommand>,
    runtime_task: TaskHandle<Result<(), CoreError>>,
    relay: TaskHandle<()>,
}

impl RunningSession {
    async fn stop(self) {
        let _ = self.cmd_tx.send(UserCommand::Shutdown);
        drop(self.cmd_tx);
        let mut runtime_task = self.runtime_task;
        if tokio::time::timeout(SESSION_STOP_TIMEOUT, &mut runtime_task)
            .await
            .is_err()
        {
            tracing::warn!("agent runtime did not stop within the timeout; aborting");
            runtime_task.abort();
        }
        self.relay.abort();
        let _ = self.relay.await;
    }
}

/// State of the background worker: base config plus every live session.
struct Worker {
    base: AgentConfig,
    store: Arc<dyn SessionStore>,
    events: UnboundedSender<BridgeEvent>,
    sessions: HashMap<SessionId, RunningSession>,
}

impl Worker {
    fn emit(&self, event: BridgeEvent) {
        if self.events.send(event).is_err() {
            tracing::debug!("bridge event stream is closed");
        }
    }

    fn report(&self, session_id: Option<SessionId>, message: impl Into<String>) {
        self.emit(BridgeEvent::Error {
            session_id,
            message: message.into(),
        });
    }

    async fn handle(&mut self, command: BridgeCommand) -> ControlFlow {
        match command {
            BridgeCommand::LoadSessions => self.load_sessions().await,
            BridgeCommand::CreateSession {
                workspace,
                title,
                use_worktree,
            } => self.create_session(workspace, title, use_worktree).await,
            BridgeCommand::OpenSession { session_id } => self.open_session(session_id).await,
            BridgeCommand::SendAgentCommand {
                session_id,
                command,
            } => self.send_agent_command(session_id, command).await,
            BridgeCommand::RenameSession { session_id, title } => {
                self.rename_session(session_id, title).await;
            }
            BridgeCommand::DeleteSession {
                session_id,
                force_worktree,
            } => self.delete_session(session_id, force_worktree).await,
            BridgeCommand::ProbeWorkspaceGit { workspace } => self.probe_git(workspace).await,
            BridgeCommand::QueryWorktreeDiff { session_id } => {
                self.query_worktree_diff(session_id).await;
            }
            BridgeCommand::OpenInEditor { path, line } => self.open_in_editor(path, line).await,
            BridgeCommand::Shutdown => return ControlFlow::Stop,
        }
        ControlFlow::Continue
    }

    async fn load_sessions(&mut self) {
        let store = self.store.clone();
        match store_call(store, |store| store.list_sessions()).await {
            Ok(sessions) => self.emit(BridgeEvent::SessionsLoaded { sessions }),
            Err(error) => self.report(None, error.to_string()),
        }
        self.probe_git(self.base.workspace.clone()).await;
    }

    async fn probe_git(&mut self, workspace: PathBuf) {
        let probe = workspace.clone();
        let is_git_repo = tokio::task::spawn_blocking(move || worktree::is_git_repo(&probe))
            .await
            .unwrap_or(false);
        self.emit(BridgeEvent::WorkspaceGitStatus {
            workspace,
            is_git_repo,
        });
    }

    async fn create_session(
        &mut self,
        workspace: PathBuf,
        title: Option<String>,
        use_worktree: bool,
    ) {
        let session_id = SessionId::generate();
        let title = title.unwrap_or_else(|| DEFAULT_SESSION_TITLE.to_string());
        let mut meta = SessionMeta::new(
            session_id.clone(),
            title,
            workspace.clone(),
            self.base.model.clone(),
        );

        if use_worktree {
            let repo = workspace.clone();
            let short_id = session_id.as_str().to_string();
            match worktree_call(move || worktree::create_worktree(&repo, &short_id)).await {
                Ok(info) => meta.with_worktree(&info),
                Err(error) => {
                    self.report(
                        Some(session_id),
                        format!("failed to create the worktree: {error}"),
                    );
                    return;
                }
            }
        }

        let store = self.store.clone();
        let meta_for_store = meta.clone();
        if let Err(error) = store_call(store, move |store| store.save_meta(&meta_for_store)).await {
            self.report(Some(session_id), error.to_string());
            return;
        }

        self.emit(BridgeEvent::SessionCreated { meta: meta.clone() });
        if let Err(error) = self.spawn_session(&meta, &[]) {
            self.report(Some(session_id), error.to_string());
            return;
        }
        self.emit(BridgeEvent::SessionOpened {
            meta: meta.clone(),
            records: Vec::new(),
        });
        self.probe_git(meta.primary_workspace.clone()).await;
    }

    async fn open_session(&mut self, session_id: SessionId) {
        let store = self.store.clone();
        let id = session_id.clone();
        let meta = match store_call(store, move |store| store.load_meta(&id)).await {
            Ok(Some(meta)) => meta,
            Ok(None) => {
                self.report(Some(session_id), "session metadata is missing");
                return;
            }
            Err(error) => {
                self.report(Some(session_id), error.to_string());
                return;
            }
        };
        let store = self.store.clone();
        let id = session_id.clone();
        let records = match store_call(store, move |store| store.load_records(&id)).await {
            Ok(records) => records,
            Err(error) => {
                self.report(Some(session_id), error.to_string());
                return;
            }
        };

        if !self.sessions.contains_key(&session_id) {
            if let Err(error) = self.spawn_session(&meta, &records) {
                self.report(Some(session_id), error.to_string());
                return;
            }
        }
        self.emit(BridgeEvent::SessionOpened {
            meta: meta.clone(),
            records,
        });
        self.probe_git(meta.workspace).await;
    }

    async fn send_agent_command(&mut self, session_id: SessionId, command: UserCommand) {
        if !self.sessions.contains_key(&session_id) {
            let store = self.store.clone();
            let id = session_id.clone();
            let meta = match store_call(store, move |store| store.load_meta(&id)).await {
                Ok(Some(meta)) => meta,
                Ok(None) => {
                    self.report(Some(session_id), "session metadata is missing");
                    return;
                }
                Err(error) => {
                    self.report(Some(session_id), error.to_string());
                    return;
                }
            };
            let store = self.store.clone();
            let id = session_id.clone();
            let records = match store_call(store, move |store| store.load_records(&id)).await {
                Ok(records) => records,
                Err(error) => {
                    self.report(Some(session_id), error.to_string());
                    return;
                }
            };
            if let Err(error) = self.spawn_session(&meta, &records) {
                self.report(Some(session_id), error.to_string());
                return;
            }
        }

        let delivered = match self.sessions.get(&session_id) {
            Some(session) => session.cmd_tx.send(command).is_ok(),
            None => false,
        };
        if !delivered {
            self.report(Some(session_id), "the agent runtime is no longer running");
        }
    }

    async fn rename_session(&mut self, session_id: SessionId, title: String) {
        let store = self.store.clone();
        let id = session_id.clone();
        match store_call(store, move |store| store.rename_session(&id, &title)).await {
            Ok(meta) => self.emit(BridgeEvent::SessionUpdated { meta }),
            Err(error) => self.report(Some(session_id), error.to_string()),
        }
    }

    async fn delete_session(&mut self, session_id: SessionId, force_worktree: bool) {
        let store = self.store.clone();
        let id = session_id.clone();
        let meta = match store_call(store, move |store| store.load_meta(&id)).await {
            Ok(Some(meta)) => meta,
            Ok(None) => {
                self.report(Some(session_id), "session metadata is missing");
                return;
            }
            Err(error) => {
                self.report(Some(session_id), error.to_string());
                return;
            }
        };

        if let (Some(worktree_path), Some(branch)) =
            (meta.worktree_path.clone(), meta.worktree_branch.clone())
        {
            let repo = meta.primary_workspace.clone();
            let path = worktree_path.clone();
            match worktree_call(move || {
                worktree::remove_worktree(&repo, &path, &branch, force_worktree)
            })
            .await
            {
                Ok(()) => {}
                Err(CoreError::WorktreeDirty { path, status }) => {
                    self.emit(BridgeEvent::DeleteNeedsForce {
                        session_id,
                        worktree_path: PathBuf::from(path),
                        status,
                    });
                    return;
                }
                Err(error) => {
                    self.report(Some(session_id), error.to_string());
                    return;
                }
            }
        }

        if let Some(session) = self.sessions.remove(&session_id) {
            session.stop().await;
        }
        let store = self.store.clone();
        let id = session_id.clone();
        match store_call(store, move |store| store.delete_session(&id)).await {
            Ok(()) => self.emit(BridgeEvent::SessionDeleted { session_id }),
            Err(error) => self.report(Some(session_id), error.to_string()),
        }
    }

    async fn query_worktree_diff(&mut self, session_id: SessionId) {
        let store = self.store.clone();
        let id = session_id.clone();
        let meta = match store_call(store, move |store| store.load_meta(&id)).await {
            Ok(Some(meta)) => meta,
            Ok(None) => {
                self.report(Some(session_id), "session metadata is missing");
                return;
            }
            Err(error) => {
                self.report(Some(session_id), error.to_string());
                return;
            }
        };
        let (Some(path), Some(base_branch)) = (meta.worktree_path, meta.worktree_base_branch)
        else {
            self.report(
                Some(session_id),
                "this session is not isolated in a worktree",
            );
            return;
        };
        match worktree_call(move || worktree::worktree_diff_summary(&path, &base_branch)).await {
            Ok(summary) => self.emit(BridgeEvent::WorktreeDiffLoaded {
                session_id,
                summary,
            }),
            Err(error) => self.report(Some(session_id), error.to_string()),
        }
    }

    async fn open_in_editor(&mut self, path: PathBuf, line: Option<u32>) {
        let target = path.clone();
        match tokio::task::spawn_blocking(move || spawn_editor(&target, line)).await {
            Ok(Ok(())) => tracing::debug!(path = %path.display(), "opened the file in the editor"),
            Ok(Err(message)) => self.report(None, message),
            Err(error) => self.report(None, format!("editor task failed: {error}")),
        }
    }

    /// Spawns the agent runtime of one session and starts relaying its events.
    fn spawn_session(
        &mut self,
        meta: &SessionMeta,
        records: &[SessionRecord],
    ) -> Result<(), CoreError> {
        let mut config = self.base.clone();
        config.workspace = meta.workspace.clone();
        config.model = meta.model.clone();

        let conversation = rebuild_conversation(self.base.system_prompt.clone(), records);
        let persistence = SessionPersistence::new(meta.id.clone(), self.store.clone());
        let handle =
            AgentRuntime::spawn_handle_with_session(config, conversation, Some(persistence))?;
        let (cmd_tx, event_rx, runtime_task) = handle.into_parts();
        let relay = self.spawn_relay(meta.id.clone(), event_rx);
        self.sessions.insert(
            meta.id.clone(),
            RunningSession {
                cmd_tx,
                runtime_task,
                relay,
            },
        );
        Ok(())
    }

    fn spawn_relay(
        &self,
        session_id: SessionId,
        mut event_rx: UnboundedReceiver<AgentEvent>,
    ) -> TaskHandle<()> {
        let events = self.events.clone();
        let store = self.store.clone();
        tokio::spawn(async move {
            while let Some(event) = event_rx.recv().await {
                let refresh = matches!(
                    &event,
                    AgentEvent::UsageUpdated { .. }
                        | AgentEvent::TurnCompleted { .. }
                        | AgentEvent::TurnCancelled { .. }
                        | AgentEvent::Error { .. }
                );
                if events
                    .send(BridgeEvent::Agent {
                        session_id: session_id.clone(),
                        event,
                    })
                    .is_err()
                {
                    break;
                }
                if !refresh {
                    continue;
                }
                let id = session_id.clone();
                if let Ok(Some(meta)) =
                    store_call(store.clone(), move |store| store.load_meta(&id)).await
                    && events.send(BridgeEvent::SessionUpdated { meta }).is_err()
                {
                    break;
                }
            }
        })
    }

    async fn shutdown_all(&mut self) {
        let sessions: Vec<RunningSession> =
            self.sessions.drain().map(|(_, session)| session).collect();
        for session in sessions {
            session.stop().await;
        }
    }
}

/// Runs one store operation on the blocking pool.
async fn store_call<T, F>(store: Arc<dyn SessionStore>, operation: F) -> Result<T, CoreError>
where
    F: FnOnce(&dyn SessionStore) -> Result<T, CoreError> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(move || operation(store.as_ref())).await {
        Ok(result) => result,
        Err(error) => Err(CoreError::Session(format!("blocking task failed: {error}"))),
    }
}

/// Runs one git worktree operation on the blocking pool.
async fn worktree_call<T, F>(operation: F) -> Result<T, CoreError>
where
    F: FnOnce() -> Result<T, CoreError> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(operation).await {
        Ok(result) => result,
        Err(error) => Err(CoreError::Agent(format!("worktree task failed: {error}"))),
    }
}

/// Builds the `code -g` target, appending the line when there is one.
fn editor_target(path: &Path, line: Option<u32>) -> String {
    match line {
        Some(line) => format!("{}:{line}", path.display()),
        None => path.display().to_string(),
    }
}

/// Spawns the user's editor without waiting for it; stdin/stdout/stderr are detached.
fn spawn_editor(path: &Path, line: Option<u32>) -> Result<(), String> {
    let mut last_error = String::new();
    for (program, args) in editor_candidates(path, line) {
        let mut command = Command::new(&program);
        command
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match command.spawn() {
            Ok(_child) => return Ok(()),
            Err(error) => last_error = format!("{program}: {error}"),
        }
    }
    Err(format!(
        "could not open `{}` in an editor ({last_error})",
        path.display()
    ))
}

#[cfg(windows)]
fn editor_candidates(path: &Path, line: Option<u32>) -> Vec<(String, Vec<String>)> {
    let target = editor_target(path, line);
    vec![
        ("code".to_string(), vec!["-g".to_string(), target.clone()]),
        (
            "code.cmd".to_string(),
            vec!["-g".to_string(), target.clone()],
        ),
        (
            "cmd".to_string(),
            vec![
                "/C".to_string(),
                "start".to_string(),
                String::new(),
                path.display().to_string(),
            ],
        ),
    ]
}

#[cfg(not(windows))]
fn editor_candidates(path: &Path, line: Option<u32>) -> Vec<(String, Vec<String>)> {
    let target = editor_target(path, line);
    vec![
        ("code".to_string(), vec!["-g".to_string(), target]),
        ("open".to_string(), vec![path.display().to_string()]),
        ("xdg-open".to_string(), vec![path.display().to_string()]),
    ]
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Instant;

    use quench_core::{AgentConfig, SessionId, UserCommand};
    use tokio::sync::mpsc::error::TryRecvError;

    use super::*;

    fn test_config(workspace: &Path) -> AgentConfig {
        AgentConfig::new(workspace)
            .with_model("test-model")
            .with_max_steps(2)
    }

    fn wait_for<F>(events: &mut UnboundedReceiver<BridgeEvent>, matches: F) -> BridgeEvent
    where
        F: Fn(&BridgeEvent) -> bool,
    {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match events.try_recv() {
                Ok(event) => {
                    if matches(&event) {
                        return event;
                    }
                }
                Err(TryRecvError::Empty) => {
                    assert!(
                        Instant::now() < deadline,
                        "timed out waiting for a matching bridge event"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(TryRecvError::Disconnected) => panic!("bridge event stream closed"),
            }
        }
    }

    fn expect_created(events: &mut UnboundedReceiver<BridgeEvent>) -> SessionMeta {
        match wait_for(events, |event| {
            matches!(event, BridgeEvent::SessionCreated { .. })
        }) {
            BridgeEvent::SessionCreated { meta } => meta,
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn create_and_open_sessions_round_trip() {
        let session_dir = tempfile::tempdir().expect("session dir");
        let workspace = session_dir.path().join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");

        let store = Arc::new(FileSessionStore::open(session_dir.path()).expect("store"));
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(&workspace), store).expect("bridge");

        bridge.send(BridgeCommand::LoadSessions).expect("load");
        let loaded = wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::SessionsLoaded { .. })
        });
        match loaded {
            BridgeEvent::SessionsLoaded { sessions } => assert!(sessions.is_empty()),
            other => panic!("unexpected event: {other:?}"),
        }
        wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::WorkspaceGitStatus { .. })
        });

        bridge
            .send(BridgeCommand::CreateSession {
                workspace: workspace.clone(),
                title: Some("first".to_string()),
                use_worktree: false,
            })
            .expect("create first");
        let first = expect_created(&mut events);
        wait_for(
            &mut events,
            |event| matches!(event, BridgeEvent::SessionOpened { meta, .. } if meta.id == first.id),
        );

        bridge
            .send(BridgeCommand::CreateSession {
                workspace: workspace.clone(),
                title: Some("second".to_string()),
                use_worktree: false,
            })
            .expect("create second");
        let second = expect_created(&mut events);
        assert_ne!(first.id, second.id);
        assert_eq!(second.primary_workspace, workspace);
        assert!(second.worktree_path.is_none());

        bridge
            .send(BridgeCommand::OpenSession {
                session_id: first.id.clone(),
            })
            .expect("open first");
        let reopened = wait_for(
            &mut events,
            |event| matches!(event, BridgeEvent::SessionOpened { meta, .. } if meta.id == first.id),
        );
        match reopened {
            BridgeEvent::SessionOpened { records, .. } => assert!(records.is_empty()),
            other => panic!("unexpected event: {other:?}"),
        }

        bridge
            .send(BridgeCommand::SendAgentCommand {
                session_id: first.id.clone(),
                command: UserCommand::SendMessage {
                    content: "hello".to_string(),
                },
            })
            .expect("send message");
        let agent = wait_for(&mut events, |event| {
            matches!(
                event,
                BridgeEvent::Agent { session_id, .. } if *session_id == first.id
            )
        });
        match agent {
            BridgeEvent::Agent { session_id, .. } => assert_eq!(session_id, first.id),
            other => panic!("unexpected event: {other:?}"),
        }

        bridge.send(BridgeCommand::Shutdown).expect("shutdown");
    }

    fn git_available() -> bool {
        Command::new("git")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    fn git(repo: &Path, args: &[&str]) {
        let status = Command::new("git")
            .current_dir(repo)
            .args(args)
            .status()
            .expect("git executable");
        assert!(status.success(), "git {args:?} failed");
    }

    #[test]
    fn dirty_worktree_delete_requests_force_then_cleans_up() {
        if !git_available() {
            eprintln!("skipping worktree test: git is not available");
            return;
        }

        let session_dir = tempfile::tempdir().expect("session dir");
        let repo = session_dir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo");
        git(&repo, &["init"]);
        git(&repo, &["config", "user.email", "test@example.com"]);
        git(&repo, &["config", "user.name", "Quench Test"]);
        fs::write(repo.join("lib.rs"), "fn main() {}\n").expect("seed");
        git(&repo, &["add", "."]);
        git(
            &repo,
            &["-c", "commit.gpgsign=false", "commit", "-m", "seed"],
        );

        let store = Arc::new(FileSessionStore::open(session_dir.path()).expect("store"));
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(&repo), store).expect("bridge");

        bridge
            .send(BridgeCommand::CreateSession {
                workspace: repo.clone(),
                title: Some("worktree".to_string()),
                use_worktree: true,
            })
            .expect("create");
        let meta = expect_created(&mut events);
        let worktree_path = meta.worktree_path.clone().expect("worktree path");
        assert!(meta.worktree_branch.is_some());
        assert!(worktree_path.exists());

        fs::write(worktree_path.join("lib.rs"), "fn main() { /* dirty */ }\n").expect("dirty");

        bridge
            .send(BridgeCommand::DeleteSession {
                session_id: meta.id.clone(),
                force_worktree: false,
            })
            .expect("delete");
        match wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::DeleteNeedsForce { .. })
        }) {
            BridgeEvent::DeleteNeedsForce {
                session_id,
                worktree_path: reported,
                status,
            } => {
                assert_eq!(session_id, meta.id);
                assert_eq!(reported, worktree_path);
                assert!(!status.trim().is_empty());
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(worktree_path.exists());

        bridge
            .send(BridgeCommand::DeleteSession {
                session_id: meta.id.clone(),
                force_worktree: true,
            })
            .expect("force delete");
        match wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::SessionDeleted { .. })
        }) {
            BridgeEvent::SessionDeleted { session_id } => assert_eq!(session_id, meta.id),
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(!worktree_path.exists());
        bridge.send(BridgeCommand::Shutdown).expect("shutdown");
    }

    #[test]
    fn drop_and_shutdown_stop_all_session_runtimes() {
        let session_dir = tempfile::tempdir().expect("session dir");
        let workspace = session_dir.path().join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        let store = Arc::new(FileSessionStore::open(session_dir.path()).expect("store"));
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(&workspace), store).expect("bridge");

        bridge
            .send(BridgeCommand::CreateSession {
                workspace: workspace.clone(),
                title: None,
                use_worktree: false,
            })
            .expect("create");
        let meta = expect_created(&mut events);
        assert!(meta.title.contains("Session") || !meta.title.is_empty());
        let _session: SessionId = meta.id;

        drop(bridge);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !events.is_closed() {
            assert!(
                Instant::now() < deadline,
                "the bridge event stream did not close after drop"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        let session_dir = tempfile::tempdir().expect("session dir");
        let workspace = session_dir.path().join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        let store = Arc::new(FileSessionStore::open(session_dir.path()).expect("store"));
        let (bridge, events) =
            TokioAgentBridge::start_with_store(test_config(&workspace), store).expect("bridge");
        bridge.send(BridgeCommand::Shutdown).expect("shutdown");
        drop(bridge);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !events.is_closed() {
            assert!(
                Instant::now() < deadline,
                "the bridge event stream did not close after shutdown"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn editor_target_appends_the_line() {
        let path = Path::new("src/lib.rs");
        assert_eq!(editor_target(path, Some(42)), "src/lib.rs:42");
        assert_eq!(editor_target(path, None), "src/lib.rs");
    }
}
