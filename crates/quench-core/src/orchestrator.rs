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

use crate::config::{AgentConfig, PermissionMode};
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

struct ManagedWorker {
    summary: WorkerSummary,
    cmd_tx: mpsc::UnboundedSender<UserCommand>,
    notify: Arc<Notify>,
}

/// Optional factory hook allowing tests to inject a mock [`LlmProvider`] for workers.
pub type WorkerProviderFactory = Arc<dyn Fn(&AgentConfig) -> Arc<dyn LlmProvider> + Send + Sync>;

/// Coordinates full persistent child worker sessions for one parent session.
pub struct SessionOrchestrator {
    parent_session_id: SessionId,
    base_config: AgentConfig,
    store: Arc<dyn SessionStore>,
    provider_factory: Option<WorkerProviderFactory>,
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
            workers: Arc::new(Mutex::new(HashMap::new())),
        }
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
        {
            let guard = self.workers.lock().await;
            if guard.len() >= MAX_ORCHESTRATED_WORKERS {
                return Err(CoreError::Agent(format!(
                    "worker limit reached ({MAX_ORCHESTRATED_WORKERS}); collect or reuse an existing worker"
                )));
            }
        }

        let session_id = SessionId::generate();
        let mut config = self.base_config.clone();
        if let Some(model) = model_override.filter(|m| !m.trim().is_empty()) {
            config.model = model;
        }
        // Orchestrated workers inherit workspace safety but run non-interactively within
        // the parent's granted ceiling (auto-approving diffs/tools so parallel workers do
        // not deadlock waiting for a hidden prompt).
        if config.permission_mode == PermissionMode::Ask {
            config.permission_mode = PermissionMode::Auto;
        }
        config.system_prompt = format!(
            "You are a dedicated Worker Session (role: {role}) coordinated by parent session `{}`.\n\
             Complete your assigned slice thoroughly inside the workspace, verify your work, and \
             return a concise factual report.\n\n{}",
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
        let tools = ToolRegistry::with_builtin();

        let (cmd_tx, mut event_rx) = if let Some(factory) = &self.provider_factory {
            let provider = factory(&config);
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
            let mut guard = self.workers.lock().await;
            guard.insert(
                session_id.clone(),
                ManagedWorker {
                    summary: summary.clone(),
                    cmd_tx: cmd_tx.clone(),
                    notify: notify.clone(),
                },
            );
        }

        // Background monitor drains worker events, auto-approves within policy, and wakes collectors.
        let workers_ref = self.workers.clone();
        let monitor_sid = session_id.clone();
        let monitor_cmd = cmd_tx.clone();
        let monitor_notify = notify.clone();
        tokio::spawn(async move {
            while let Some(event) = event_rx.recv().await {
                match event {
                    AgentEvent::ApprovalPending { request } => {
                        let _ = monitor_cmd.send(UserCommand::RespondApproval {
                            call_id: request.call_id,
                            decision: ApprovalDecision::Approve,
                        });
                    }
                    AgentEvent::TurnCompleted { final_text, .. } => {
                        let mut guard = workers_ref.lock().await;
                        if let Some(worker) = guard.get_mut(&monitor_sid) {
                            worker.summary.status = WorkerStatus::Idle;
                            worker.summary.turns_completed =
                                worker.summary.turns_completed.saturating_add(1);
                            worker.summary.latest_output = final_text;
                        }
                        monitor_notify.notify_waiters();
                    }
                    AgentEvent::TurnCancelled { .. } => {
                        let mut guard = workers_ref.lock().await;
                        if let Some(worker) = guard.get_mut(&monitor_sid) {
                            worker.summary.status = WorkerStatus::Cancelled;
                        }
                        monitor_notify.notify_waiters();
                    }
                    AgentEvent::Error { message, .. } => {
                        let mut guard = workers_ref.lock().await;
                        if let Some(worker) = guard.get_mut(&monitor_sid) {
                            worker.summary.status = WorkerStatus::Failed;
                            worker.summary.latest_output = format!("Error: {message}");
                        }
                        monitor_notify.notify_waiters();
                    }
                    _ => {}
                }
            }
        });

        let _ = cmd_tx.send(UserCommand::SendMessage {
            content: prompt,
            images: Vec::new(),
        });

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
        let mut guard = self.workers.lock().await;
        let worker = guard.get_mut(worker_id).ok_or_else(|| {
            CoreError::Agent(format!("unknown worker session `{}`", worker_id.as_str()))
        })?;
        worker.summary.status = WorkerStatus::Running;
        worker
            .cmd_tx
            .send(UserCommand::SendMessage {
                content: message,
                images: Vec::new(),
            })
            .map_err(|_| CoreError::Agent("worker runtime channel closed".to_string()))?;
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
        ToolSpec {
            name: SPAWN_WORKER_TOOL.to_string(),
            description: "Spawn a full persistent Worker Session running in parallel with its own \
                          context window and persisted transcript. Returns its `session_id` \
                          immediately; use `collect_worker_result` to gather its output."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "role": { "type": "string", "description": "Short worker role (e.g. `frontend`, `tests`, `reviewer`)." },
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
        _ctx: &ToolContext,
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
            .spawn_worker(role, prompt, title, model)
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
        _ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let wid = SessionId::from(input["worker_session_id"].as_str().unwrap_or("").trim());
        let msg = input["message"].as_str().unwrap_or("").trim().to_string();
        let summary = self
            .orchestrator
            .send_message(&wid, msg)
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

    #[tokio::test]
    async fn orchestrator_spawns_parallel_workers_continues_and_persists_transcripts() {
        let ws = tempfile::tempdir().unwrap();
        let store_dir = tempfile::tempdir().unwrap();
        let store: Arc<dyn SessionStore> =
            Arc::new(FileSessionStore::open(store_dir.path()).unwrap());
        let parent_id = SessionId::new("parent_orch").unwrap();
        let parent_meta = SessionMeta::new(parent_id.clone(), "Parent", ws.path(), "mock-model");
        store.save_meta(&parent_meta).unwrap();

        let orch = Arc::new(
            SessionOrchestrator::new(
                parent_id.clone(),
                AgentConfig::new(ws.path()),
                store.clone(),
            )
            .with_provider_factory(Arc::new(|_| Arc::new(EchoMockProvider))),
        );

        let w1 = orch
            .spawn_worker("frontend".into(), "Build sidebar".into(), None, None)
            .await
            .unwrap();
        let w2 = orch
            .spawn_worker("backend".into(), "Build API".into(), None, None)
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
        orch.send_message(&w1.session_id, "Now add tests".into())
            .await
            .unwrap();
        let r1_turn2 = orch
            .collect_result(&w1.session_id, Duration::from_secs(5), &cancel)
            .await
            .unwrap();
        assert_eq!(r1_turn2.turns_completed, 2);
        assert_eq!(r1_turn2.latest_output, "worker-ack: Now add tests");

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
