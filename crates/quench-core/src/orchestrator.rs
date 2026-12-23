//! Multi-worker Session Orchestrator (`spawn_worker_session`, `list_worker_sessions`,
//! `send_worker_message`, `collect_worker_result`).
//!
//! Unlike one-shot `task` subagents, orchestrated workers are **full persistent Quench
//! sessions** backed by [`AgentRuntime`] and [`SessionStore`]. Each worker carries its
//! own conversation history, persists a JSONL transcript linked to `parent_session_id`
//! (so the desktop sidebar and drawer can inspect or reopen it directly), can execute in
//! parallel with sibling workers, and can receive follow-up messages across multiple turns.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use quench_tools::{
    Tool, ToolContext, ToolError, ToolOutput, ToolPreparation, ToolRegistry, ToolSpec,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex, Notify, mpsc};
use tokio_util::sync::CancellationToken;

use crate::config::AgentConfig;
use crate::conversation::Conversation;
use crate::error::CoreError;
use crate::event::{AgentEvent, ApprovalDecision, UserCommand};
use crate::llm::LlmProvider;
use crate::runtime::{AgentRuntime, SessionPersistence};
use crate::session::{SessionId, SessionMeta, SessionStore};

/// Tool name that spawns a full persistent worker session.
pub const SPAWN_WORKER_TOOL: &str = "spawn_worker_session";
/// Tool name that lists all worker sessions belonging to this parent session.
pub const LIST_WORKERS_TOOL: &str = "list_worker_sessions";
/// Tool name that sends a follow-up prompt to an existing worker session.
pub const SEND_WORKER_TOOL: &str = "send_worker_message";
/// Tool name that waits for and collects a worker session's latest answer.
pub const COLLECT_WORKER_TOOL: &str = "collect_worker_result";

/// Maximum concurrent orchestrated worker sessions per parent session.
pub const MAX_ORCHESTRATED_WORKERS: usize = 8;
/// Default wait timeout in seconds when collecting a worker's turn.
pub const DEFAULT_COLLECT_WAIT_SECS: u64 = 180;
/// Maximum wait timeout in seconds when collecting a worker's turn.
pub const MAX_COLLECT_WAIT_SECS: u64 = 900;

/// Coarse lifecycle state of an orchestrated worker session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerStatus {
    /// Worker is currently running a turn.
    Running,
    /// Worker finished its latest turn and is idle/reusable.
    Idle,
    /// Worker's latest turn ended with an error.
    Failed,
    /// Worker was cancelled or shut down.
    Cancelled,
}

/// Public snapshot of one worker session returned by `list_worker_sessions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerSummary {
    /// Persistent session identifier (openable in the desktop UI).
    pub session_id: SessionId,
    /// Parent session that spawned this worker.
    pub parent_session_id: SessionId,
    /// Role / specialization assigned by the parent agent.
    pub role: String,
    /// Human-readable title stored in `SessionMeta`.
    pub title: String,
    /// Model identifier active on this worker.
    pub model: String,
    /// Live status.
    pub status: WorkerStatus,
    /// Completed turn count.
    pub turns_completed: u32,
    /// Latest assistant response (or error summary).
    pub latest_output: String,
}

/// Lock-free indicator shared by the worker sessions owned by one desktop bridge.
#[derive(Clone, Debug, Default)]
pub struct WorkerActivity(Arc<std::sync::atomic::AtomicUsize>);

impl WorkerActivity {
    /// True while at least one detached worker is running; idle reusable workers do not count.
    pub fn is_running(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Acquire) != 0
    }

    fn acquire(&self) -> WorkerTurnLease {
        self.0.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        WorkerTurnLease(self.clone())
    }
}

struct WorkerTurnLease(WorkerActivity);

impl Drop for WorkerTurnLease {
    fn drop(&mut self) {
        let WorkerActivity(count) = &self.0;
        count.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

struct ManagedWorker {
    // Detached turns cannot silently keep an old provider or a broader policy after
    // the parent switches configuration. Start a fresh worker in that case.
    parent_config: Arc<AgentConfig>,
    thinking: crate::ThinkingLevel,
    cancel_link: Option<CancelLink>,
    active_turn: Option<WorkerTurnLease>,
    progress: Option<crate::progress::WorkLease>,
    summary: WorkerSummary,
    cmd_tx: mpsc::UnboundedSender<UserCommand>,
    notify: Arc<Notify>,
}

/// Stops forwarding cancellation immediately when this worker turn finishes.
struct CancelLink(CancellationToken);
impl Drop for CancelLink {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
fn link_cancel(
    owner: Option<CancellationToken>,
    cmd: &mpsc::UnboundedSender<UserCommand>,
) -> Option<CancelLink> {
    let owner = owner?;
    let done = CancellationToken::new();
    let watch_done = done.clone();
    let cmd = cmd.clone();
    tokio::spawn(async move {
        tokio::select! {
            biased;
            _ = watch_done.cancelled() => {},
            _ = owner.cancelled() => { let _ = cmd.send(UserCommand::CancelCurrentTurn); }
        }
    });
    Some(CancelLink(done))
}

/// Optional factory hook allowing tests to inject a mock [`LlmProvider`] for workers.
pub type WorkerProviderFactory = Arc<dyn Fn(&AgentConfig) -> Arc<dyn LlmProvider> + Send + Sync>;

/// Coordinates full persistent child worker sessions for one parent session.
pub struct SessionOrchestrator {
    parent_session_id: SessionId,
    base_config: AgentConfig,
    store: Arc<dyn SessionStore>,
    provider_factory: Option<WorkerProviderFactory>,
    activity: WorkerActivity,
    workers: Arc<Mutex<HashMap<SessionId, ManagedWorker>>>,
}

impl SessionOrchestrator {
    /// Creates an orchestrator bound to `parent_session_id`, inheriting `base_config`
    /// and persisting worker transcripts into `store`.
    pub fn new(
        parent_session_id: SessionId,
        base_config: AgentConfig,
        store: Arc<dyn SessionStore>,
    ) -> Self {
        Self {
            parent_session_id,
            base_config,
            store,
            provider_factory: None,
            activity: WorkerActivity::default(),
            workers: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Shares the owning bridge's activity indicator with this orchestrator.
    pub fn with_activity(mut self, activity: WorkerActivity) -> Self {
        self.activity = activity;
        self
    }

    /// Injects a custom LLM provider factory (primarily for deterministic tests).
    pub fn with_provider_factory(mut self, factory: WorkerProviderFactory) -> Self {
        self.provider_factory = Some(factory);
        self
    }

    /// Spawns a new persistent worker session and starts its initial `prompt` asynchronously.
    pub async fn spawn_worker(
        &self,
        role: String,
        prompt: String,
        title: Option<String>,
        model_override: Option<String>,
    ) -> Result<WorkerSummary, CoreError> {
        self.spawn_cancellable(role, prompt, title, model_override, None)
            .await
    }

    async fn spawn_cancellable(
        &self,
        role: String,
        prompt: String,
        title: Option<String>,
        model_override: Option<String>,
        owner: Option<CancellationToken>,
    ) -> Result<WorkerSummary, CoreError> {
        let mut slots = self.workers.lock().await;
        if owner.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(CoreError::Agent("worker launch cancelled".into()));
        }
        let session_id = SessionId::generate();
        let turn = crate::delegation::active_turn();
        let parent_config = turn
            .as_ref()
            .map(|(c, _)| c.clone())
            .unwrap_or_else(|| Arc::new(self.base_config.clone()));
        // Atomically reserve capacity through registration. Retire stale idle handles
        // (their transcripts stay on disk) when switching profiles at the slot limit.
        if slots.len() >= MAX_ORCHESTRATED_WORKERS {
            let stale = slots.iter().find_map(|(id, w)| {
                (w.active_turn.is_none() && *w.parent_config != *parent_config).then(|| id.clone())
            });
            if let Some(id) = stale
                && let Some(worker) = slots.remove(&id)
            {
                let _ = worker.cmd_tx.send(UserCommand::Shutdown);
            }
        }
        if slots.len() >= MAX_ORCHESTRATED_WORKERS {
            return Err(CoreError::Agent(format!(
                "worker limit reached ({MAX_ORCHESTRATED_WORKERS}); reuse an existing worker"
            )));
        }
        let persona = crate::delegation::role(&role, Some(&parent_config));
        if role.starts_with("builtin:") && persona.is_none() {
            return Err(CoreError::Agent(format!(
                "unknown or disabled built-in worker role: {role}"
            )));
        }
        let mut config = (*parent_config).clone();
        config.goal_auto_approve = false; // Interactive Goal shortcuts are not worker consent.
        if let Some(model) = model_override
            .filter(|m| !m.trim().is_empty())
            .or_else(|| persona.as_ref().and_then(|r| r.model.map(str::to_owned)))
        {
            config.model = model;
        }
        let instructions = persona.as_ref().map_or("", |r| r.instructions);
        let access = persona
            .as_ref()
            .map_or(crate::delegation::RoleAccess::General, |r| r.access);
        config.system_prompt = format!(
            "You are a Quench Worker Session (role: {role}) coordinated by parent session {}.\n{instructions}\nComplete only your assigned work within the parent's permissions. Report steps requiring human approval back to the parent.\n\n{}",
            self.parent_session_id.as_str(),
            config.system_prompt
        );

        let clean_title = title
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| format!("[{role}] {}", first_line_preview(&prompt, 48)));

        let mut meta = SessionMeta::new(
            session_id.clone(),
            clean_title.clone(),
            config.workspace.clone(),
            config.model.clone(),
        );
        meta.parent_session_id = Some(self.parent_session_id.clone());
        self.store.save_meta(&meta)?;

        let persistence = SessionPersistence::new(session_id.clone(), self.store.clone());
        let conversation = Conversation::new(config.full_system_prompt());
        let mut tools = ToolRegistry::new();
        for tool in quench_tools::builtin_tools()
            .into_iter()
            .filter_map(|t| access.wrap(t))
        {
            tools.register(tool);
        }
        // Workers have no human approval UI; only explicit per-tool grants may send network data.
        let tools = crate::network_tools::bind(&tools, &config, true);

        let provider = self
            .provider_factory
            .as_ref()
            .map(|factory| factory(&config))
            .or_else(|| turn.as_ref().map(|(_, p)| p.clone()));
        let (cmd_tx, mut event_rx) = if let Some(provider) = provider {
            let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
            let (evt_tx, evt_rx) = mpsc::unbounded_channel();
            let runtime = AgentRuntime::new_with_session(
                config.clone(),
                tools,
                provider,
                cmd_rx,
                evt_tx,
                conversation,
                Some(persistence),
            );
            tokio::spawn(async move {
                let _ = runtime.run().await;
            });
            (cmd_tx, evt_rx)
        } else {
            let (cmd_tx, evt_rx, _handle) = AgentRuntime::spawn_with_session_and_tools(
                config.clone(),
                tools,
                conversation,
                Some(persistence),
            )?;
            (cmd_tx, evt_rx)
        };

        let notify = Arc::new(Notify::new());
        let summary = WorkerSummary {
            session_id: session_id.clone(),
            parent_session_id: self.parent_session_id.clone(),
            role,
            title: clean_title,
            model: config.model.clone(),
            status: WorkerStatus::Running,
            turns_completed: 0,
            latest_output: String::new(),
        };

        {
            slots.insert(
                session_id.clone(),
                ManagedWorker {
                    parent_config,
                    thinking: config.effective_thinking_level(),
                    cancel_link: None,
                    active_turn: Some(self.activity.acquire()),
                    progress: crate::progress::WorkLease::configured(
                        &summary.title,
                        crate::WorkPhase::Running,
                        Some(session_id.clone()),
                        Some(&summary.role),
                        Some(&summary.model),
                        Some(config.effective_thinking_level()),
                    ),
                    summary: summary.clone(),
                    cmd_tx: cmd_tx.clone(),
                    notify: notify.clone(),
                },
            );
        }

        // Workers have no interactive approval UI. Never silently grant an approval.
        let workers_ref = self.workers.clone();
        let monitor_sid = session_id.clone();
        let monitor_cmd = cmd_tx.clone();
        let monitor_notify = notify.clone();
        let monitor_activity = self.activity.clone();
        tokio::spawn(async move {
            let mut reported_active = false;
            while let Some(event) = event_rx.recv().await {
                match event {
                    AgentEvent::TurnMetrics { metrics, .. } => {
                        if let Some(context) = metrics.context
                            && let Some(worker) = workers_ref.lock().await.get_mut(&monitor_sid)
                            && let Some(progress) = worker.progress.as_mut()
                        {
                            progress.request_if_new(
                                context.request,
                                &worker.summary.model,
                                worker.thinking,
                            );
                        }
                    }
                    AgentEvent::TextDelta { delta, .. } if !delta.is_empty() => {
                        if let Some(l) = workers_ref
                            .lock()
                            .await
                            .get_mut(&monitor_sid)
                            .and_then(|w| w.progress.as_mut())
                        {
                            l.trace(crate::WorkTraceKind::Responding, None);
                        }
                    }
                    AgentEvent::ToolCallRequested {
                        call_id, tool_name, ..
                    } => {
                        if let Some(l) = workers_ref
                            .lock()
                            .await
                            .get_mut(&monitor_sid)
                            .and_then(|w| w.progress.as_mut())
                        {
                            l.tool_edge(
                                crate::WorkTraceKind::ToolStarted,
                                &call_id,
                                Some(&tool_name),
                            );
                        }
                    }
                    AgentEvent::ToolCallFinished {
                        call_id,
                        tool_name,
                        is_error,
                        ..
                    } => {
                        if let Some(l) = workers_ref
                            .lock()
                            .await
                            .get_mut(&monitor_sid)
                            .and_then(|w| w.progress.as_mut())
                        {
                            l.tool_edge(
                                if is_error {
                                    crate::WorkTraceKind::ToolError
                                } else {
                                    crate::WorkTraceKind::ToolFinished
                                },
                                &call_id,
                                Some(&tool_name),
                            );
                        }
                    }
                    AgentEvent::Retrying { .. } => {
                        if let Some(l) = workers_ref
                            .lock()
                            .await
                            .get_mut(&monitor_sid)
                            .and_then(|w| w.progress.as_mut())
                        {
                            l.trace(crate::WorkTraceKind::Retrying, None);
                        }
                    }
                    AgentEvent::StateChanged { state } => {
                        // Approval changes within a busy turn do not change the lease count.
                        if state != crate::AgentState::Idle
                            && let Some(lease) = workers_ref
                                .lock()
                                .await
                                .get_mut(&monitor_sid)
                                .and_then(|w| w.progress.as_mut())
                        {
                            lease.update(if state == crate::AgentState::AwaitingApproval {
                                crate::WorkPhase::Blocked
                            } else {
                                crate::WorkPhase::Running
                            });
                        }
                        let busy = state != crate::AgentState::Idle;
                        if busy != reported_active {
                            let mut guard = workers_ref.lock().await;
                            if let Some(worker) = guard.get_mut(&monitor_sid) {
                                if busy {
                                    worker
                                        .active_turn
                                        .get_or_insert_with(|| monitor_activity.acquire());
                                } else {
                                    if let Some(mut lease) = worker.progress.take() {
                                        lease.update(crate::WorkPhase::Failed);
                                    }
                                    if worker.summary.status == WorkerStatus::Running {
                                        worker.summary.status = WorkerStatus::Failed;
                                    }
                                    monitor_notify.notify_waiters();
                                    worker.active_turn = None;
                                    worker.cancel_link = None;
                                }
                            }
                        }
                        reported_active = busy;
                    }
                    AgentEvent::ApprovalPending { request } => {
                        if let Some(l) = workers_ref
                            .lock()
                            .await
                            .get_mut(&monitor_sid)
                            .and_then(|w| w.progress.as_mut())
                        {
                            l.tool_edge(crate::WorkTraceKind::Blocked, &request.call_id, None);
                            l.update(crate::WorkPhase::Blocked);
                        }
                        let _ = monitor_cmd.send(UserCommand::RespondApproval {
                            call_id: request.call_id,
                            decision: ApprovalDecision::Reject {
                                reason: Some("Worker has no approval UI. Ask the parent to perform this action.".into())
                            },
                        });
                    }
                    AgentEvent::TurnCompleted { final_text, .. } => {
                        reported_active = false;
                        let mut guard = workers_ref.lock().await;
                        if let Some(worker) = guard.get_mut(&monitor_sid) {
                            worker.active_turn = None;
                            worker.cancel_link = None;
                            if let Some(mut lease) = worker.progress.take() {
                                lease.finish(crate::WorkPhase::Returned, Some(&final_text));
                            }
                            worker.summary.status = WorkerStatus::Idle;
                            worker.summary.turns_completed =
                                worker.summary.turns_completed.saturating_add(1);
                            worker.summary.latest_output = final_text;
                        }
                        monitor_notify.notify_waiters();
                    }
                    AgentEvent::TurnCancelled { .. } => {
                        reported_active = false;
                        let mut guard = workers_ref.lock().await;
                        if let Some(worker) = guard.get_mut(&monitor_sid) {
                            worker.active_turn = None;
                            worker.cancel_link = None;
                            if let Some(mut lease) = worker.progress.take() {
                                lease.update(crate::WorkPhase::Cancelled);
                            }
                            worker.summary.status = WorkerStatus::Cancelled;
                        }
                        monitor_notify.notify_waiters();
                    }
                    AgentEvent::Error { message, .. } => {
                        let mut guard = workers_ref.lock().await;
                        if let Some(worker) = guard.get_mut(&monitor_sid) {
                            // A rejected command or approval can emit Error during a live turn.
                            // Its subsequent Idle event, not this diagnostic, ends the activity.
                            if !reported_active {
                                worker.active_turn = None;
                                worker.cancel_link = None;
                                if let Some(mut lease) = worker.progress.take() {
                                    lease.update(crate::WorkPhase::Failed);
                                }
                                worker.summary.status = WorkerStatus::Failed;
                            }
                            worker.summary.latest_output = format!("Error: {message}");
                        }
                        monitor_notify.notify_waiters();
                    }
                    _ => {}
                }
            }
            let mut guard = workers_ref.lock().await;
            if let Some(worker) = guard.get_mut(&monitor_sid)
                && worker.active_turn.take().is_some()
            {
                worker.progress.take();
                worker.summary.status = WorkerStatus::Cancelled;
            }
            monitor_notify.notify_waiters();
        });

        if cmd_tx
            .send(UserCommand::SendMessage {
                content: prompt,
                images: Vec::new(),
            })
            .is_err()
        {
            slots.remove(&session_id);
            return Err(CoreError::Agent("worker runtime channel closed".into()));
        }

        if let Some(worker) = slots.get_mut(&session_id)
            && worker.summary.status == WorkerStatus::Running
        {
            worker.cancel_link = link_cancel(owner, &worker.cmd_tx);
        }
        Ok(summary)
    }

    /// Lists all active and completed worker sessions managed by this orchestrator.
    pub async fn list_workers(&self) -> Vec<WorkerSummary> {
        let guard = self.workers.lock().await;
        let mut items: Vec<WorkerSummary> = guard.values().map(|w| w.summary.clone()).collect();
        items.sort_by(|a, b| a.session_id.as_str().cmp(b.session_id.as_str()));
        items
    }

    /// Sends a follow-up prompt to an existing worker session.
    pub async fn send_message(
        &self,
        worker_id: &SessionId,
        message: String,
    ) -> Result<WorkerSummary, CoreError> {
        self.send_cancellable(worker_id, message, None).await
    }

    async fn send_cancellable(
        &self,
        worker_id: &SessionId,
        message: String,
        owner: Option<CancellationToken>,
    ) -> Result<WorkerSummary, CoreError> {
        if owner.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(CoreError::Agent("worker follow-up cancelled".into()));
        }
        let mut guard = self.workers.lock().await;
        let worker = guard.get_mut(worker_id).ok_or_else(|| {
            CoreError::Agent(format!("unknown worker session `{}`", worker_id.as_str()))
        })?;
        if crate::delegation::active_turn()
            .is_some_and(|(parent, _)| *parent != *worker.parent_config)
        {
            return Err(CoreError::Agent("Parent configuration changed. Start a new worker to use the current model and permissions.".into()));
        }
        if worker.active_turn.is_some() {
            return Err(CoreError::Agent(
                "Worker is busy. Collect its current turn before sending a follow-up.".into(),
            ));
        }
        let lease = crate::progress::WorkLease::configured(
            &message,
            crate::WorkPhase::Running,
            Some(worker_id.clone()),
            Some(&worker.summary.role),
            Some(&worker.summary.model),
            Some(worker.thinking),
        );
        worker
            .cmd_tx
            .send(UserCommand::SendMessage {
                content: message,
                images: Vec::new(),
            })
            .map_err(|_| CoreError::Agent("worker runtime channel closed".to_string()))?;
        worker
            .active_turn
            .get_or_insert_with(|| self.activity.acquire());
        worker.cancel_link = link_cancel(owner, &worker.cmd_tx);
        worker.progress = lease;
        worker.summary.status = WorkerStatus::Running;
        Ok(worker.summary.clone())
    }

    /// Waits (up to `timeout`, cancellable via `cancel`) until `worker_id` finishes its active turn.
    pub async fn collect_result(
        &self,
        worker_id: &SessionId,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<WorkerSummary, CoreError> {
        let notify = {
            let guard = self.workers.lock().await;
            let worker = guard.get(worker_id).ok_or_else(|| {
                CoreError::Agent(format!("unknown worker session `{}`", worker_id.as_str()))
            })?;
            if worker.summary.status != WorkerStatus::Running {
                return Ok(worker.summary.clone());
            }
            worker.notify.clone()
        };

        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = notify.notified();
            {
                let guard = self.workers.lock().await;
                if let Some(worker) = guard.get(worker_id)
                    && worker.summary.status != WorkerStatus::Running
                {
                    return Ok(worker.summary.clone());
                }
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    return Err(CoreError::Agent("cancelled while waiting for worker".to_string()));
                }
                _ = tokio::time::sleep_until(deadline) => {
                    let guard = self.workers.lock().await;
                    if let Some(worker) = guard.get(worker_id) {
                        return Ok(worker.summary.clone());
                    }
                    return Err(CoreError::Agent("worker disappeared before completion".to_string()));
                }
                _ = notified => {}
            }
        }
    }

    /// Shuts down every orchestrated worker runtime cleanly.
    pub async fn shutdown_all(&self) {
        let guard = self.workers.lock().await;
        for worker in guard.values() {
            let _ = worker.cmd_tx.send(UserCommand::Shutdown);
        }
    }
}

fn first_line_preview(text: &str, max_chars: usize) -> String {
    let first = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("Worker");
    let count = first.chars().count();
    if count <= max_chars {
        first.to_string()
    } else {
        let mut s: String = first.chars().take(max_chars).collect();
        s.push('…');
        s
    }
}

/// Returns the 4 Session Orchestrator tools backed by `orchestrator`.
pub fn orchestrator_tools(orchestrator: Arc<SessionOrchestrator>) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(SpawnWorkerTool {
            orchestrator: orchestrator.clone(),
        }),
        Arc::new(ListWorkersTool {
            orchestrator: orchestrator.clone(),
        }),
        Arc::new(SendWorkerMessageTool {
            orchestrator: orchestrator.clone(),
        }),
        Arc::new(CollectWorkerResultTool { orchestrator }),
    ]
}

struct SpawnWorkerTool {
    orchestrator: Arc<SessionOrchestrator>,
}

#[async_trait]
impl Tool for SpawnWorkerTool {
    fn spec(&self) -> ToolSpec {
        let turn = crate::delegation::active_turn();
        let config = turn
            .as_ref()
            .map_or(&self.orchestrator.base_config, |(c, _)| c.as_ref());
        ToolSpec {
            name: SPAWN_WORKER_TOOL.to_string(),
            description: "Spawn a full persistent Worker Session running in parallel with its own \
                          context window and persisted transcript. Returns its `session_id` \
                          immediately; use `collect_worker_result` to gather its output."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "role": { "type": "string", "description": format!("Quench role ID ({}), or a short ad-hoc role. Built-ins inherit the current provider/model.", crate::delegation::role_ids(Some(config)).join(", ")) },
                    "prompt": { "type": "string", "description": "Self-contained task instructions for the worker." },
                    "title": { "type": "string", "description": "Optional display title for the worker session." },
                    "model": { "type": "string", "description": "Optional model override for this worker." }
                },
                "required": ["role", "prompt"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let role = input
            .get("role")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let prompt = input
            .get("prompt")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if role.is_empty() || prompt.is_empty() {
            return Err(ToolError::InvalidInput(
                "`role` and `prompt` must be non-empty strings".to_string(),
            ));
        }
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let role = input["role"]
            .as_str()
            .unwrap_or("worker")
            .trim()
            .to_string();
        let prompt = input["prompt"].as_str().unwrap_or("").trim().to_string();
        let title = input.get("title").and_then(Value::as_str).map(String::from);
        let model = input.get("model").and_then(Value::as_str).map(String::from);
        let summary = self
            .orchestrator
            .spawn_cancellable(role, prompt, title, model, Some(ctx.cancel.clone()))
            .await
            .map_err(|e| ToolError::InvalidInput(e.to_string()))?;
        Ok(ToolOutput {
            content: format!(
                "Spawned worker session `{}` (role: {}, title: `{}`). Status: running.",
                summary.session_id.as_str(),
                summary.role,
                summary.title
            ),
            is_error: false,
            metadata: serde_json::to_value(&summary).ok(),
        })
    }
}

struct ListWorkersTool {
    orchestrator: Arc<SessionOrchestrator>,
}

#[async_trait]
impl Tool for ListWorkersTool {
    fn parallel_read(&self) -> bool {
        true
    }
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: LIST_WORKERS_TOOL.to_string(),
            description: "List all Worker Sessions spawned by this session with their live status \
                          and completed turn counts."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        _input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        _input: Value,
        _preparation: ToolPreparation,
        _ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let workers = self.orchestrator.list_workers().await;
        if workers.is_empty() {
            return Ok(ToolOutput {
                content: "No worker sessions spawned yet.".to_string(),
                is_error: false,
                metadata: Some(json!({"workers": []})),
            });
        }
        let mut lines = Vec::new();
        for w in &workers {
            lines.push(format!(
                "- `{}` [{}] role={} turns={} title={}",
                w.session_id.as_str(),
                match w.status {
                    WorkerStatus::Running => "running",
                    WorkerStatus::Idle => "idle",
                    WorkerStatus::Failed => "failed",
                    WorkerStatus::Cancelled => "cancelled",
                },
                w.role,
                w.turns_completed,
                w.title
            ));
        }
        Ok(ToolOutput {
            content: lines.join("\n"),
            is_error: false,
            metadata: Some(json!({"workers": workers})),
        })
    }
}

struct SendWorkerMessageTool {
    orchestrator: Arc<SessionOrchestrator>,
}

#[async_trait]
impl Tool for SendWorkerMessageTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SEND_WORKER_TOOL.to_string(),
            description: "Send a follow-up message to an existing Worker Session so it continues \
                          working in its existing context."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "worker_session_id": { "type": "string", "description": "Target worker session id." },
                    "message": { "type": "string", "description": "Follow-up prompt for the worker." }
                },
                "required": ["worker_session_id", "message"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let id = input
            .get("worker_session_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let msg = input
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if id.is_empty() || msg.is_empty() {
            return Err(ToolError::InvalidInput(
                "`worker_session_id` and `message` must be non-empty".to_string(),
            ));
        }
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let wid = SessionId::from(input["worker_session_id"].as_str().unwrap_or("").trim());
        let msg = input["message"].as_str().unwrap_or("").trim().to_string();
        let summary = self
            .orchestrator
            .send_cancellable(&wid, msg, Some(ctx.cancel.clone()))
            .await
            .map_err(|e| ToolError::InvalidInput(e.to_string()))?;
        Ok(ToolOutput {
            content: format!(
                "Dispatched follow-up message to worker `{}` (role: {}).",
                summary.session_id.as_str(),
                summary.role
            ),
            is_error: false,
            metadata: serde_json::to_value(&summary).ok(),
        })
    }
}

struct CollectWorkerResultTool {
    orchestrator: Arc<SessionOrchestrator>,
}

#[async_trait]
impl Tool for CollectWorkerResultTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: COLLECT_WORKER_TOOL.to_string(),
            description: "Wait for a Worker Session to finish its current turn and return its \
                          latest output."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "worker_session_id": { "type": "string", "description": "Target worker session id." },
                    "wait_seconds": { "type": "integer", "minimum": 1, "maximum": MAX_COLLECT_WAIT_SECS }
                },
                "required": ["worker_session_id"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let id = input
            .get("worker_session_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if id.is_empty() {
            return Err(ToolError::InvalidInput(
                "`worker_session_id` must be non-empty".to_string(),
            ));
        }
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let wid = SessionId::from(input["worker_session_id"].as_str().unwrap_or("").trim());
        let wait_secs = input
            .get("wait_seconds")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_COLLECT_WAIT_SECS)
            .clamp(1, MAX_COLLECT_WAIT_SECS);
        let summary = self
            .orchestrator
            .collect_result(&wid, Duration::from_secs(wait_secs), &ctx.cancel)
            .await
            .map_err(|e| ToolError::InvalidInput(e.to_string()))?;
        Ok(ToolOutput {
            content: format!(
                "Worker `{}` (role: {}, status: {:?}, turns: {}):\n\n{}",
                summary.session_id.as_str(),
                summary.role,
                summary.status,
                summary.turns_completed,
                summary.latest_output
            ),
            is_error: summary.status == WorkerStatus::Failed,
            metadata: serde_json::to_value(&summary).ok(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::LlmError;
    use crate::llm::{LlmRequest, LlmStreamEvent};
    use crate::session::FileSessionStore;

    struct EchoMockProvider;

    struct PausedMockProvider(Arc<Notify>);

    #[async_trait]
    impl LlmProvider for PausedMockProvider {
        async fn stream(
            &self,
            req: LlmRequest,
            cancel: CancellationToken,
            tx: mpsc::UnboundedSender<LlmStreamEvent>,
        ) -> Result<(), LlmError> {
            self.0.notified().await;
            EchoMockProvider.stream(req, cancel, tx).await
        }
    }

    #[async_trait]
    impl LlmProvider for EchoMockProvider {
        async fn stream(
            &self,
            request: LlmRequest,
            _cancel: CancellationToken,
            tx: mpsc::UnboundedSender<LlmStreamEvent>,
        ) -> Result<(), LlmError> {
            let last_user = request
                .messages
                .iter()
                .rev()
                .find(|m| m.role == crate::conversation::Role::User)
                .map(|m| m.content.clone())
                .unwrap_or_default();
            let _ = tx.send(LlmStreamEvent::TextDelta(format!(
                "worker-ack: {last_user}"
            )));
            let _ = tx.send(LlmStreamEvent::Done);
            Ok(())
        }
    }

    struct AttemptWrite;
    #[async_trait]
    impl LlmProvider for AttemptWrite {
        async fn stream(
            &self,
            req: LlmRequest,
            _: CancellationToken,
            tx: mpsc::UnboundedSender<LlmStreamEvent>,
        ) -> Result<(), LlmError> {
            let last = req.messages.last().unwrap();
            let event = if last.role == crate::conversation::Role::Tool {
                LlmStreamEvent::TextDelta(last.content.clone())
            } else {
                LlmStreamEvent::ToolCall(crate::ToolCall {
                    id: "fixture-write".into(),
                    name: "write_file".into(),
                    arguments: json!({"path":"attempt.txt","content":"fixture"}).to_string(),
                })
            };
            tx.send(event).unwrap();
            tx.send(LlmStreamEvent::Done).unwrap();
            Ok(())
        }
    }

    #[tokio::test]
    async fn registered_worker_tools_inherit_role_model_and_never_grant_hidden_approval() {
        let ws = tempfile::tempdir().unwrap();
        let database = tempfile::tempdir().unwrap();
        let store = Arc::new(FileSessionStore::open(database.path()).unwrap());
        let base = AgentConfig::new(ws.path()).with_model("stale-registration-model");
        let orch = Arc::new(SessionOrchestrator::new(
            SessionId::generate(),
            base.clone(),
            store,
        ));
        let mut registry = ToolRegistry::new();
        for tool in orchestrator_tools(orch.clone()) {
            registry.register(tool);
        }
        let spawn = registry.get(SPAWN_WORKER_TOOL).unwrap();
        let mut parent = base.with_model("current-turn-model");
        for (mode, perm, role, expected) in [
            (
                crate::AgentMode::Agent,
                crate::PermissionMode::Ask,
                "builtin:worker",
                "Worker has no approval UI",
            ),
            (
                crate::AgentMode::Plan,
                crate::PermissionMode::Auto,
                "builtin:worker",
                "Plan mode",
            ),
            (
                crate::AgentMode::Agent,
                crate::PermissionMode::Auto,
                "builtin:reviewer",
                "unknown tool",
            ),
            (
                crate::AgentMode::Agent,
                crate::PermissionMode::Auto,
                "builtin:planner",
                "unknown tool",
            ),
            (
                crate::AgentMode::Agent,
                crate::PermissionMode::Auto,
                "builtin:tester",
                "outside the role's edit scope",
            ),
            (
                crate::AgentMode::Agent,
                crate::PermissionMode::Auto,
                "builtin:documenter",
                "outside the role's edit scope",
            ),
        ] {
            parent.agent_mode = mode;
            parent.permission_mode = perm;
            let turn: crate::delegation::ParentTurn =
                (Arc::new(parent.clone()), Arc::new(AttemptWrite));
            let ctx = ToolContext {
                call_id: "fixture".into(),
                workspace: crate::WorkspaceRoot::new(ws.path()).unwrap(),
                cancel: CancellationToken::new(),
                output_tx: None,
            };
            let args = json!({"role":role, "prompt":"exercise role permissions"});
            let prep = spawn.prepare(&args, &ctx).await.unwrap();
            let (events, mut work) = tokio::sync::mpsc::unbounded_channel();
            let result = crate::progress::TARGET
                .scope(
                    crate::progress::ProgressTarget {
                        turn_id: 9,
                        events,
                        persistence: None,
                    },
                    crate::delegation::PARENT_TURN.scope(turn, spawn.execute(args, prep, &ctx)),
                )
                .await
                .unwrap();
            let w: WorkerSummary = serde_json::from_value(result.metadata.unwrap()).unwrap();
            assert_eq!(w.model, "current-turn-model");
            assert_eq!(w.role, role);
            let report = orch
                .collect_result(&w.session_id, Duration::from_secs(5), &ctx.cancel)
                .await
                .unwrap();
            assert!(
                report.latest_output.contains(expected),
                "{}",
                report.latest_output
            );
            assert!(!ws.path().join("attempt.txt").exists());
            let mut phases = Vec::new();
            while let Ok(AgentEvent::WorkUpdated { turn_id, job }) = work.try_recv() {
                assert_eq!(turn_id, 9);
                assert_eq!(job.worker.as_ref(), Some(&w.session_id));
                phases.push(job.phase);
            }
            // Rejected tool ≠ failed worker: the child can return an honest report.
            assert_eq!(phases.last(), Some(&crate::WorkPhase::Returned));
            if expected == "Worker has no approval UI" {
                assert!(phases.contains(&crate::WorkPhase::Blocked));
            }
        }
        orch.shutdown_all().await;
    }

    #[tokio::test]
    async fn worker_cancellation_follows_parent_without_affecting_siblings() {
        let ws = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        let gate = Arc::new(Notify::new());
        let provider = Arc::new(PausedMockProvider(gate.clone()));
        let orch = SessionOrchestrator::new(
            SessionId::generate(),
            AgentConfig::new(ws.path()),
            Arc::new(FileSessionStore::open(db.path()).unwrap()),
        )
        .with_provider_factory(Arc::new(move |_| provider.clone()));
        let cancel = CancellationToken::new();
        let owned = orch
            .spawn_cancellable(
                "builtin:worker".into(),
                "one".into(),
                None,
                None,
                Some(cancel.clone()),
            )
            .await
            .unwrap();
        let independent = orch
            .spawn_worker("other".into(), "two".into(), None, None)
            .await
            .unwrap();
        cancel.cancel();
        let tick = CancellationToken::new();
        let report = orch
            .collect_result(&owned.session_id, Duration::from_secs(5), &tick)
            .await
            .unwrap();
        assert_eq!(report.status, WorkerStatus::Cancelled);
        gate.notify_one();
        assert_eq!(
            orch.collect_result(&independent.session_id, Duration::from_secs(5), &tick)
                .await
                .unwrap()
                .status,
            WorkerStatus::Idle
        );
        orch.shutdown_all().await;
    }

    #[test]
    fn detached_worker_activity_counts_independent_runs_and_releases_on_drop() {
        let activity = WorkerActivity::default();
        let a = activity.acquire();
        let b = activity.clone().acquire();
        assert!(activity.is_running());
        drop(a);
        assert!(activity.is_running());
        drop(b);
        assert!(!activity.is_running());
    }

    #[tokio::test]
    async fn detached_worker_stays_visible_to_exit_guard_until_its_real_turn_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(FileSessionStore::open(dir.path()).unwrap());
        let permit = Arc::new(Notify::new());
        let provider = Arc::new(PausedMockProvider(permit.clone()));
        let activity = WorkerActivity::default();
        let orch =
            SessionOrchestrator::new(SessionId::generate(), AgentConfig::new(dir.path()), store)
                .with_activity(activity.clone())
                .with_provider_factory(Arc::new(move |_| provider.clone()));
        let worker = orch
            .spawn_worker("fixture".into(), "first".into(), None, None)
            .await
            .unwrap();
        for turn in 1..=2 {
            if turn == 2 {
                orch.send_message(&worker.session_id, "follow-up".into())
                    .await
                    .unwrap();
            }
            assert!(activity.is_running());
            permit.notify_one();
            let completed = orch
                .collect_result(
                    &worker.session_id,
                    Duration::from_secs(5),
                    &CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(completed.turns_completed, turn);
            assert!(!activity.is_running());
        }
        orch.shutdown_all().await;
    }

    #[tokio::test]
    async fn orchestrator_spawns_parallel_workers_continues_and_persists_transcripts() {
        let ws = tempfile::tempdir().unwrap();
        let store_dir = tempfile::tempdir().unwrap();
        let store: Arc<dyn SessionStore> =
            Arc::new(FileSessionStore::open(store_dir.path()).unwrap());
        let parent_id = SessionId::new("parent_orch").unwrap();
        let parent_meta = SessionMeta::new(parent_id.clone(), "Parent", ws.path(), "mock-model");
        store.save_meta(&parent_meta).unwrap();

        let activity = WorkerActivity::default();
        let orch = Arc::new(
            SessionOrchestrator::new(
                parent_id.clone(),
                AgentConfig::new(ws.path()),
                store.clone(),
            )
            .with_activity(activity.clone())
            .with_provider_factory(Arc::new(|_| Arc::new(EchoMockProvider))),
        );

        let (tx, _rx) = mpsc::unbounded_channel();
        let target = |n| crate::progress::ProgressTarget {
            turn_id: n,
            events: tx.clone(),
            persistence: Some(crate::SessionPersistence::new(
                parent_id.clone(),
                store.clone(),
            )),
        };
        let w1 = crate::progress::TARGET
            .scope(
                target(7),
                orch.spawn_worker("frontend".into(), "Build sidebar".into(), None, None),
            )
            .await
            .unwrap();
        let w2 = crate::progress::TARGET
            .scope(
                target(7),
                orch.spawn_worker("backend".into(), "Build API".into(), None, None),
            )
            .await
            .unwrap();

        let cancel = CancellationToken::new();
        let r1 = orch
            .collect_result(&w1.session_id, Duration::from_secs(5), &cancel)
            .await
            .unwrap();
        let r2 = orch
            .collect_result(&w2.session_id, Duration::from_secs(5), &cancel)
            .await
            .unwrap();
        assert_eq!(r1.status, WorkerStatus::Idle);
        assert_eq!(r1.latest_output, "worker-ack: Build sidebar");
        assert_eq!(r2.latest_output, "worker-ack: Build API");

        // Continue worker 1 with a follow-up turn.
        crate::progress::TARGET
            .scope(
                target(8),
                orch.send_message(&w1.session_id, "Now add tests".into()),
            )
            .await
            .unwrap();
        let r1_turn2 = orch
            .collect_result(&w1.session_id, Duration::from_secs(5), &cancel)
            .await
            .unwrap();
        assert_eq!(r1_turn2.turns_completed, 2);
        assert_eq!(r1_turn2.latest_output, "worker-ack: Now add tests");
        assert!(
            !activity.is_running(),
            "idle reusable workers must not block exit"
        );

        let terminal: Vec<_> = store
            .load_records(&parent_id)
            .unwrap()
            .into_iter()
            .filter_map(|r| {
                if let crate::SessionRecord::WorkUpdated { turn_id, job, .. } = r
                    && job.phase.settled()
                {
                    Some((turn_id, job))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(terminal.len(), 3);
        assert!(
            terminal
                .iter()
                .all(|(_, j)| j.phase == crate::WorkPhase::Returned)
        );
        assert_eq!(terminal.iter().filter(|(t, _)| *t == 7).count(), 2);
        assert_eq!(terminal[2].0, 8);
        assert_ne!(terminal[0].1.id, terminal[2].1.id);
        let d = &terminal[2].1.details;
        assert_eq!(d.role.as_deref(), Some("frontend"));
        assert_eq!(d.model.as_deref(), Some(w1.model.as_str()));
        assert_eq!(d.report.as_deref(), Some("worker-ack: Now add tests"));
        assert_eq!(d.steps, 1);
        assert!(
            d.trace
                .iter()
                .any(|e| e.kind == crate::WorkTraceKind::Responding)
        );
        assert!(d.ended_at_ms.is_some());
        assert_eq!(terminal[2].1.worker.as_ref(), Some(&w1.session_id));
        // Verify persisted worker sessions are linked to `parent_id`.
        let all = store.list_sessions().unwrap();
        let children: Vec<_> = all
            .into_iter()
            .filter(|m| m.parent_session_id.as_ref() == Some(&parent_id))
            .collect();
        assert_eq!(children.len(), 2);

        orch.shutdown_all().await;
    }
}
