//! Non-blocking agent runtime.
//!
//! The runtime loop never awaits a turn inline: every turn runs in its own task with a dedicated
//! [`CancellationToken`] and approval channel, so `UserCommand`s (including cancellation) are
//! consumed continuously while the LLM streams, an approval is pending, or a tool is running.

#[path = "runtime_checklist.rs"]
mod checklist;

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use quench_tools::{
    CommandOutputChunk, ToolContext, ToolError, ToolOutput, ToolPreparation, ToolRegistry,
    WorkspaceRoot,
};

use crate::compaction::{
    DEFAULT_KEEP_RECENT_TURNS, compact_with_fallback, estimate_context_budget,
};
use crate::config::{AgentConfig, AgentMode, PermissionMode, ToolPermission};
use crate::conversation::{Conversation, Message, Role, ToolCall};
use crate::error::CoreError;
use crate::event::{
    AgentEvent, AgentState, ApprovalDecision, ApprovalKind, ApprovalRequest, TurnId, UserCommand,
};
use crate::llm::{LlmProvider, LlmRequest, LlmStreamEvent, ProviderUsage};
use crate::metrics::TurnMetrics;
use tokio::time::Instant;

fn elapsed_us(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX)
}

#[derive(Default)]
struct RequestMeasurements {
    first_us: Option<u64>,
    streamed_interval: bool,
    snapshot: Option<ProviderUsage>,
    legacy_usage: Option<ProviderUsage>,
}
impl RequestMeasurements {
    fn output(&mut self, delta: &str, us: u64) {
        if !delta.is_empty() {
            if let Some(first) = self.first_us {
                self.streamed_interval |= us > first;
            } else {
                self.first_us = Some(us);
            }
        }
    }
}
use crate::session::{SessionId, SessionRecord, SessionStore};

/// Maximum number of consecutive empty assistant responses tolerated before a turn gives up.
const MAX_EMPTY_RETRIES: usize = 2;

/// Maximum number of automatic retries when an SSE stream drops or stalls before emitting any
/// visible text, reasoning, or tool calls on a step.
const MAX_PRE_OUTPUT_STREAM_RETRIES: u32 = 2;

/// Optional session persistence wiring for a runtime.
///
/// A runtime without persistence behaves exactly as before. With persistence, every turn record is
/// appended to the store so a later process can rebuild the conversation and continue the session.
#[derive(Clone)]
pub struct SessionPersistence {
    /// Session that receives the records.
    pub session_id: SessionId,
    /// Durable store the records are appended to.
    pub store: Arc<dyn SessionStore>,
    /// Optional per-turn file snapshot store for message-owned diffs & rollback.
    pub snapshots: Option<crate::snapshots::SnapshotStore>,
    /// Optional Billion-Context (`acp-kernel`) sidecar store for compression state & CCR payloads.
    pub acp_store: Option<crate::acp::AcpStore>,
}

impl SessionPersistence {
    /// Wires a session id to a store (with sibling or default snapshot & ACP stores when available).
    pub fn new(session_id: SessionId, store: Arc<dyn SessionStore>) -> Self {
        let snapshots = store
            .snapshots_dir()
            .map(crate::snapshots::SnapshotStore::open)
            .or_else(|| crate::snapshots::SnapshotStore::default_location().ok());
        let acp_store = store
            .acp_data_root()
            .and_then(|root| crate::acp::AcpStore::open(root).ok())
            .or_else(|| {
                crate::paths::data_root()
                    .ok()
                    .and_then(|root| crate::acp::AcpStore::open(root).ok())
            });
        Self {
            session_id,
            store,
            snapshots,
            acp_store,
        }
    }

    /// Overrides the snapshot store directory (primarily for isolated tests).
    pub fn with_snapshots(mut self, snapshots: crate::snapshots::SnapshotStore) -> Self {
        self.snapshots = Some(snapshots);
        self
    }

    /// Overrides the ACP sidecar store (primarily for isolated tests).
    pub fn with_acp_store(mut self, acp_store: crate::acp::AcpStore) -> Self {
        self.acp_store = Some(acp_store);
        self
    }
}

/// Wall clock time in milliseconds since the Unix epoch, saturating at `u64::MAX`.
fn timestamp_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Appends one record, logging (never aborting the turn) when the store rejects it.
fn persist(persistence: &Option<SessionPersistence>, record: SessionRecord) {
    let Some(persistence) = persistence else {
        return;
    };
    match persistence
        .store
        .append_record(&persistence.session_id, &record)
    {
        Ok(()) => {}
        Err(error) => tracing::warn!(
            session = %persistence.session_id,
            %error,
            "could not persist the session record"
        ),
    }
}
fn emit(events: &mpsc::UnboundedSender<AgentEvent>, event: AgentEvent) {
    if events.send(event).is_err() {
        tracing::debug!("agent event receiver already dropped");
    }
}

fn error_output(error: &ToolError) -> ToolOutput {
    ToolOutput {
        content: format!("error: {error}"),
        is_error: true,
        metadata: None,
    }
}

fn rejection_message(tool_name: &str, reason: Option<&str>) -> String {
    match reason.map(str::trim).filter(|reason| !reason.is_empty()) {
        Some(reason) => format!(
            "Error: the user rejected the `{tool_name}` call with reason: {reason}. \
             Nothing was changed on disk. Do not repeat this exact call; adjust your plan or ask the user."
        ),
        None => format!(
            "Error: the user rejected the `{tool_name}` call without giving a reason. \
             Nothing was changed on disk. Do not repeat this exact call."
        ),
    }
}

/// Outcome of a single tool invocation inside a turn.
enum ToolOutcome {
    Output(ToolOutput),
    Cancelled,
}

/// Terminal outcome of one turn.
enum TurnOutcome {
    Completed(String),
    Cancelled,
    Failed(String),
    StepsExceeded,
}

struct TurnRunner {
    turn_id: TurnId,
    metrics: TurnMetrics,
    cancel: CancellationToken,
    config: Arc<AgentConfig>,
    /// System prompt composed once at turn start (built-in mode + custom mode + project files).
    system_prompt: String,
    /// Tool names approved for the whole session via [`ApprovalDecision::ApproveForSession`].
    session_approvals: Arc<StdMutex<HashSet<String>>>,
    tools: Arc<ToolRegistry>,
    llm: Arc<dyn LlmProvider>,
    conversation: Arc<Mutex<Conversation>>,
    events: mpsc::UnboundedSender<AgentEvent>,
    approvals: mpsc::UnboundedReceiver<(String, ApprovalDecision)>,
    base_len: usize,
    persistence: Option<SessionPersistence>,
    last_usage: Arc<Mutex<Option<(u32, usize)>>>,
    acp_envelope: Arc<Mutex<crate::acp::AcpSessionEnvelope>>,
}

impl TurnRunner {
    fn checkpoint_metrics(&mut self) {
        self.metrics.advance();
        emit(
            &self.events,
            AgentEvent::TurnMetrics {
                turn_id: self.turn_id,
                metrics: self.metrics.clone(),
            },
        );
        persist(
            &self.persistence,
            SessionRecord::TurnMetrics {
                timestamp_ms: timestamp_ms(),
                turn_id: self.turn_id,
                metrics: self.metrics.clone(),
            },
        );
    }

    async fn finish_request(&mut self, measurement: RequestMeasurements, us: u64) {
        let usage = measurement
            .snapshot
            .or(measurement.legacy_usage)
            .unwrap_or_default();
        self.metrics.request(
            usage,
            us,
            measurement.first_us,
            measurement.streamed_interval,
        );
        // The context gauge and compatibility usage record describe the most recent request,
        // never the cumulative session total. Emit only once, even for cumulative streams.
        if let Some(prompt_tokens) = usage.prompt_tokens {
            let len = self.conversation.lock().await.len();
            *self.last_usage.lock().await = Some((prompt_tokens, len));
            if let Some(completion_tokens) = usage.completion_tokens {
                emit(
                    &self.events,
                    AgentEvent::UsageUpdated {
                        turn_id: self.turn_id,
                        prompt_tokens,
                        completion_tokens,
                    },
                );
                persist(
                    &self.persistence,
                    SessionRecord::UsageUpdated {
                        timestamp_ms: timestamp_ms(),
                        turn_id: self.turn_id,
                        prompt_tokens,
                        completion_tokens,
                    },
                );
            }
        }
        self.checkpoint_metrics();
    }

    fn publish_todos(&self, items: &[crate::TodoItem]) {
        persist(
            &self.persistence,
            SessionRecord::TodosUpdated {
                timestamp_ms: timestamp_ms(),
                turn_id: self.turn_id,
                items: items.to_vec(),
            },
        );
        emit(
            &self.events,
            AgentEvent::TodosUpdated {
                turn_id: self.turn_id,
                items: items.to_vec(),
            },
        );
    }

    async fn run(mut self) {
        self.checkpoint_metrics();
        let outcome = self.drive().await;

        match outcome {
            TurnOutcome::Completed(final_text) => {
                self.persist_plan_artifact(&final_text);
                emit(
                    &self.events,
                    AgentEvent::TurnCompleted {
                        turn_id: self.turn_id,
                        final_text,
                    },
                );
            }
            TurnOutcome::Cancelled => {
                self.conversation.lock().await.truncate_to(self.base_len);
                persist(
                    &self.persistence,
                    SessionRecord::TurnCancelled {
                        timestamp_ms: timestamp_ms(),
                        turn_id: self.turn_id,
                    },
                );
                emit(
                    &self.events,
                    AgentEvent::TurnCancelled {
                        turn_id: self.turn_id,
                    },
                );
            }
            TurnOutcome::Failed(message) => {
                self.conversation.lock().await.truncate_to(self.base_len);
                persist(
                    &self.persistence,
                    SessionRecord::Error {
                        timestamp_ms: timestamp_ms(),
                        turn_id: Some(self.turn_id),
                        message: message.clone(),
                    },
                );
                emit(
                    &self.events,
                    AgentEvent::Error {
                        turn_id: Some(self.turn_id),
                        message,
                    },
                );
            }
            TurnOutcome::StepsExceeded => {
                let message = format!(
                    "maximum of {} steps reached without a final answer; turn aborted",
                    self.config.effective_max_steps()
                );
                persist(
                    &self.persistence,
                    SessionRecord::Error {
                        timestamp_ms: timestamp_ms(),
                        turn_id: Some(self.turn_id),
                        message: message.clone(),
                    },
                );
                emit(
                    &self.events,
                    AgentEvent::Error {
                        turn_id: Some(self.turn_id),
                        message,
                    },
                );
            }
        }
        emit(
            &self.events,
            AgentEvent::StateChanged {
                state: AgentState::Idle,
            },
        );
    }

    /// Persists a read-only (plan) turn as a Markdown artifact and announces it.
    ///
    /// A plan is the deliverable of a read-only turn, so it is written into the workspace
    /// instead of living only in the transcript. Without session persistence there is no stable
    /// artifact name, so the write is skipped.
    fn persist_plan_artifact(&self, final_text: &str) {
        if !self.config.is_read_only() || final_text.trim().is_empty() {
            return;
        }
        let Some(persistence) = self.persistence.as_ref() else {
            return;
        };
        let Ok(root) = WorkspaceRoot::new(&self.config.workspace) else {
            return;
        };
        match crate::plans::save_plan(
            &root,
            persistence.session_id.as_str(),
            self.turn_id,
            final_text,
        ) {
            Ok(artifact) => emit(
                &self.events,
                AgentEvent::PlanArtifactSaved {
                    turn_id: self.turn_id,
                    display: artifact.display,
                    truncated: artifact.truncated,
                },
            ),
            Err(error) => tracing::warn!(%error, "failed to persist the plan artifact"),
        }
    }
    async fn drive(&mut self) -> TurnOutcome {
        let workspace = match WorkspaceRoot::new(&self.config.workspace) {
            Ok(workspace) => {
                workspace.with_external_roots(self.config.external_path_grants.clone())
            }
            Err(error) => {
                return TurnOutcome::Failed(format!(
                    "workspace `{}` is unusable: {error}",
                    self.config.workspace.display()
                ));
            }
        };
        let mut all_tool_specs = self.tools.specs();
        // A JSON Schema enum cannot be empty. When the user turned every built-in
        // off and has no custom roles, the one-shot delegation entry is unavailable.
        if crate::delegation::role_ids(Some(&self.config)).is_empty() {
            all_tool_specs.retain(|spec| spec.name != crate::subagent::TASK_TOOL_NAME);
        }
        if self.config.acp.enabled {
            for spec in crate::acp::acp_tool_specs(self.config.acp.ccr.enabled) {
                if !all_tool_specs
                    .iter()
                    .any(|existing| existing.name == spec.name)
                {
                    all_tool_specs.push(spec);
                }
            }
        }
        let mut effective_system_prompt = if self.config.acp.enabled {
            format!(
                "{}\n\n{}",
                self.system_prompt,
                crate::acp::build_compress_system_prompt(self.config.acp.ccr.enabled)
            )
        } else {
            self.system_prompt.clone()
        };
        if all_tool_specs
            .iter()
            .any(|spec| crate::network_tools::is_web(&spec.name))
            || self.conversation.lock().await.messages().iter().any(|m| {
                m.role == Role::Tool && m.name.as_deref().is_some_and(crate::network_tools::is_web)
            })
        {
            effective_system_prompt.push_str("\n\n");
            effective_system_prompt.push_str(crate::network_tools::WEB_DATA_RULE);
        }
        let mut lazy_tools =
            crate::tool_budget::LazyToolSelector::new(self.config.tool_budget.clone());
        // Compact before the first request of the turn, so a single oversized prompt never reaches
        // the provider with a stale budget.
        self.maybe_auto_compact().await;
        if self.cancel.is_cancelled() {
            return TurnOutcome::Cancelled;
        }
        let mut checklist = checklist::Checklist::default();
        let mut empty_retries: usize = 0;
        let step_limit = self.config.effective_step_limit();
        let mut step: usize = 0;
        while step_limit.is_none_or(|limit| step < limit) {
            if self.cancel.is_cancelled() {
                return TurnOutcome::Cancelled;
            }
            emit(
                &self.events,
                AgentEvent::StateChanged {
                    state: AgentState::Thinking,
                },
            );

            let raw_messages = { self.conversation.lock().await.snapshot() };
            let mut messages = if self.config.acp.enabled {
                let mut acp_cfg = self.config.acp.clone();
                acp_cfg.model_context_limit =
                    self.config.effective_context_window_tokens() as usize;
                let cores = crate::acp::quench_messages_to_core(&raw_messages);
                let reported_tokens = (*self.last_usage.lock().await)
                    .and_then(|(tok, len)| (len == raw_messages.len()).then_some(tok as usize));
                let processed = {
                    let mut env_guard = self.acp_envelope.lock().await;
                    let env = &mut *env_guard;
                    let result = crate::acp::AcpKernel::process_turn(
                        &cores,
                        &mut env.state,
                        &mut env.content_store,
                        &acp_cfg,
                        reported_tokens,
                        crate::acp::RenderStrategy::TextPlusToolResult,
                    );
                    if let Some(p) = &self.persistence
                        && let Some(store) = &p.acp_store
                        && let Err(error) = store.save(&p.session_id, env)
                    {
                        tracing::warn!(session = %p.session_id, %error, "failed to persist ACP state");
                    }
                    result
                };
                if let Some(escape) = &processed.terminal_escape {
                    tracing::warn!(turn_id = self.turn_id, message = %escape.message, "ACP terminal escape");
                }
                crate::acp::core_to_quench_messages(
                    effective_system_prompt.clone(),
                    &raw_messages,
                    &processed.messages,
                    processed.nudge.rendered_text.as_deref(),
                )
            } else {
                let mut messages = raw_messages;
                if let Some(first) = messages.first_mut()
                    && first.role == Role::System
                {
                    first.content = effective_system_prompt.clone();
                }
                messages
            };
            if checklist
                .items()
                .iter()
                .any(|i| i.status != crate::TodoStatus::Completed)
                && let Some(system) = messages.first_mut().filter(|m| m.role == Role::System)
            {
                system.content.push_str("\n\nKeep this turn's checklist accurate as you work. Before answering, use the todo tool if any item statuses have changed. Keep blocked or deferred items open; do not resubmit an unchanged list just to end the turn.");
            }
            let active_specs = lazy_tools.active_specs(&all_tool_specs);
            let mut request = LlmRequest::new(self.config.model.clone(), messages, active_specs)
                .with_thinking_level(self.config.effective_thinking_level())
                .with_max_output_tokens(self.config.effective_max_output_tokens());
            if !self.config.allows_model_image_input() {
                request.omit_image_parts();
            }
            self.metrics.step();
            let mut stream_retries: u32 = 0;

            let (text, reasoning, continuation, tool_calls) = loop {
                let mut text = String::new();
                let mut reasoning = String::new();
                let mut continuation = None;
                let mut tool_calls: Vec<ToolCall> = Vec::new();
                let mut saw_output = false;
                let mut acp_text_filter = self
                    .config
                    .acp
                    .enabled
                    .then(crate::acp::AcpTagStreamFilter::new);
                let mut acp_reasoning_filter = self
                    .config
                    .acp
                    .enabled
                    .then(crate::acp::AcpTagStreamFilter::new);

                self.metrics.begin_request();
                self.checkpoint_metrics();
                let (llm_tx, mut llm_rx) = mpsc::unbounded_channel::<LlmStreamEvent>();
                let provider = self.llm.clone();
                let llm_cancel = self.cancel.clone();
                let step_request = request.clone();
                let start = Instant::now();
                let mut measurement = RequestMeasurements::default();
                let llm_task =
                    tokio::spawn(
                        async move { provider.stream(step_request, llm_cancel, llm_tx).await },
                    );

                loop {
                    tokio::select! {
                        biased;
                        _ = self.cancel.cancelled() => {
                            llm_task.abort();
                            // A terminal usage packet can already be queued when cancellation wins.
                            // Never deliver stale text, but retain counters the provider reported.
                            while let Ok(event) = llm_rx.try_recv() {
                                match event {
                                    LlmStreamEvent::UsageSnapshot(snapshot) => measurement.snapshot = Some(snapshot),
                                    LlmStreamEvent::Usage { prompt_tokens, completion_tokens } => measurement.legacy_usage = Some(ProviderUsage {
                                        prompt_tokens: Some(prompt_tokens), completion_tokens: Some(completion_tokens), cache_read_tokens: None,
                                    }),
                                    _ => {}
                                }
                            }
                            self.finish_request(measurement, elapsed_us(start)).await;
                            return TurnOutcome::Cancelled;
                        }
                        event = llm_rx.recv() => match event.inspect(|event| {
                            // Some providers buffer tool arguments until the call is complete.
                            // Once actual output has begun, never replay the request on timeout.
                            saw_output |= match event {
                                LlmStreamEvent::TextDelta(s) | LlmStreamEvent::BufferedText(s)
                                | LlmStreamEvent::ReasoningDelta(s) => !s.is_empty(),
                                LlmStreamEvent::OutputStarted | LlmStreamEvent::ToolCall(_)
                                | LlmStreamEvent::ProviderContinuation(_) => true,
                                _ => false,
                            };
                            match event {
                                LlmStreamEvent::TextDelta(delta) | LlmStreamEvent::ReasoningDelta(delta) =>
                                    measurement.output(delta, elapsed_us(start)),
                                _ => {}
                            }
                        }) {
                            None => break,
                            Some(LlmStreamEvent::TextDelta(delta) | LlmStreamEvent::BufferedText(delta)) => {
                                let clean = match acp_text_filter.as_mut() {
                                    Some(filter) => filter.push(&delta),
                                    None => delta,
                                };
                                if !clean.is_empty() {
                                    text.push_str(&clean);
                                    emit(&self.events, AgentEvent::TextDelta { turn_id: self.turn_id, delta: clean });
                                }
                            }
                            Some(LlmStreamEvent::ReasoningDelta(delta)) => {
                                let clean = match acp_reasoning_filter.as_mut() {
                                    Some(filter) => filter.push(&delta),
                                    None => delta,
                                };
                                if !clean.is_empty() {
                                    reasoning.push_str(&clean);
                                    emit(
                                        &self.events,
                                        AgentEvent::ReasoningDelta {
                                            turn_id: self.turn_id,
                                            delta: clean,
                                        },
                                    );
                                }
                            }
                            Some(LlmStreamEvent::OutputStarted) => { measurement.first_us.get_or_insert_with(|| elapsed_us(start)); }
                            Some(LlmStreamEvent::ToolCall(call)) => tool_calls.push(call),
                            Some(LlmStreamEvent::Usage { prompt_tokens, completion_tokens }) => {
                                measurement.legacy_usage = Some(ProviderUsage {
                                    prompt_tokens: Some(prompt_tokens), completion_tokens: Some(completion_tokens), cache_read_tokens: None,
                                });
                            }
                            Some(LlmStreamEvent::UsageSnapshot(snapshot)) => {
                                measurement.snapshot = Some(snapshot);
                            }
                            Some(LlmStreamEvent::Retrying { attempt, max_attempts, delay_ms, reason }) => {
                                emit(&self.events, AgentEvent::Retrying {
                                    turn_id: self.turn_id,
                                    attempt,
                                    max_attempts,
                                    delay_ms,
                                    reason,
                                });
                            }
                            Some(LlmStreamEvent::ProviderContinuation(value)) => continuation = Some(value),
                            Some(LlmStreamEvent::Done) => break,
                        },
                    }
                }

                let elapsed = elapsed_us(start);
                self.finish_request(measurement, elapsed).await;
                if let Some(filter) = acp_text_filter.as_mut() {
                    let tail = filter.finish();
                    if !tail.is_empty() {
                        text.push_str(&tail);
                        emit(
                            &self.events,
                            AgentEvent::TextDelta {
                                turn_id: self.turn_id,
                                delta: tail,
                            },
                        );
                    }
                }
                if let Some(filter) = acp_reasoning_filter.as_mut() {
                    let tail = filter.finish();
                    if !tail.is_empty() {
                        reasoning.push_str(&tail);
                        emit(
                            &self.events,
                            AgentEvent::ReasoningDelta {
                                turn_id: self.turn_id,
                                delta: tail,
                            },
                        );
                    }
                }

                let llm_result = match llm_task.await {
                    Ok(result) => result,
                    Err(error) => Err(crate::error::LlmError::Stream(format!(
                        "llm task failed: {error}"
                    ))),
                };
                match llm_result {
                    Ok(()) => {
                        if self.config.acp.enabled {
                            text = crate::acp::strip_echoed_acp_tags(&text);
                            reasoning = crate::acp::strip_echoed_acp_tags(&reasoning);
                        }
                        break (text, reasoning, continuation, tool_calls);
                    }
                    Err(error) if error.is_cancelled() => return TurnOutcome::Cancelled,
                    Err(crate::error::LlmError::Stream(reason))
                        if !saw_output
                            && text.is_empty()
                            && reasoning.is_empty()
                            && tool_calls.is_empty()
                            && stream_retries < MAX_PRE_OUTPUT_STREAM_RETRIES =>
                    {
                        stream_retries += 1;
                        let delay_ms = 500u64.saturating_mul(1u64 << (stream_retries - 1));
                        tracing::warn!(
                            turn_id = self.turn_id,
                            attempt = stream_retries,
                            max_attempts = MAX_PRE_OUTPUT_STREAM_RETRIES + 1,
                            delay_ms,
                            %reason,
                            "stream failed before emitting output; retrying step"
                        );
                        emit(
                            &self.events,
                            AgentEvent::Retrying {
                                turn_id: self.turn_id,
                                attempt: stream_retries,
                                max_attempts: MAX_PRE_OUTPUT_STREAM_RETRIES + 1,
                                delay_ms,
                                reason: format!("stream interrupted: {reason}"),
                            },
                        );
                        tokio::select! {
                            biased;
                            _ = self.cancel.cancelled() => return TurnOutcome::Cancelled,
                            _ = tokio::time::sleep(std::time::Duration::from_millis(delay_ms)) => {}
                        }
                    }
                    Err(error) => {
                        return TurnOutcome::Failed(format!("llm request failed: {error}"));
                    }
                }
            };

            if tool_calls.is_empty() && text.trim().is_empty() {
                if empty_retries < MAX_EMPTY_RETRIES
                    && step_limit.is_none_or(|limit| step + 1 < limit)
                {
                    empty_retries += 1;
                    tracing::warn!(
                        turn_id = self.turn_id,
                        attempt = empty_retries,
                        "assistant produced neither text nor tool calls; retrying the step"
                    );
                    continue;
                }
            } else {
                empty_retries = 0;
            }

            let reasoning = (!reasoning.is_empty()).then_some(reasoning);
            self.conversation.lock().await.push(
                Message::assistant_with_reasoning(
                    text.clone(),
                    reasoning.clone(),
                    tool_calls.clone(),
                )
                .with_provider_continuation(continuation),
            );
            persist(
                &self.persistence,
                SessionRecord::AssistantMessage {
                    timestamp_ms: timestamp_ms(),
                    turn_id: self.turn_id,
                    content: text.clone(),
                    reasoning_content: reasoning,
                    tool_calls: tool_calls.clone(),
                },
            );

            if tool_calls.is_empty() {
                if checklist.reconcile(self, &text).await {
                    self.publish_todos(checklist.items());
                }
                return TurnOutcome::Completed(text);
            }

            for call in tool_calls {
                if self.cancel.is_cancelled() {
                    return TurnOutcome::Cancelled;
                }
                emit(
                    &self.events,
                    AgentEvent::ToolCallRequested {
                        turn_id: self.turn_id,
                        call_id: call.id.clone(),
                        tool_name: call.name.clone(),
                        arguments: call.arguments_value(),
                    },
                );
                persist(
                    &self.persistence,
                    SessionRecord::ToolCallRequested {
                        timestamp_ms: timestamp_ms(),
                        turn_id: self.turn_id,
                        call_id: call.id.clone(),
                        tool_name: call.name.clone(),
                        arguments: call.arguments_value(),
                    },
                );
                let internal = call.name == crate::tool_budget::ACTIVATE_TOOLS_NAME
                    || (self.config.acp.enabled && crate::acp::is_acp_tool_name(&call.name));
                let internal_start = Instant::now();
                let outcome = if call.name == crate::tool_budget::ACTIVATE_TOOLS_NAME {
                    let reply =
                        lazy_tools.handle_activate_call(&call.arguments_value(), &all_tool_specs);
                    ToolOutcome::Output(ToolOutput {
                        content: reply,
                        is_error: false,
                        metadata: None,
                    })
                } else if self.config.acp.enabled && crate::acp::is_acp_tool_name(&call.name) {
                    let live_messages = { self.conversation.lock().await.snapshot() };
                    let cores = crate::acp::quench_messages_to_core(&live_messages);
                    let mut acp_cfg = self.config.acp.clone();
                    acp_cfg.model_context_limit =
                        self.config.effective_context_window_tokens() as usize;
                    let est_tokens: usize =
                        cores.iter().map(crate::acp::count_message_tokens).sum();
                    let (is_error, content, compress_outcome) = {
                        let mut env_guard = self.acp_envelope.lock().await;
                        let env = &mut *env_guard;
                        let out = crate::acp::AcpKernel::execute_tool_call(
                            &call.name,
                            &call.id,
                            &call.arguments_value(),
                            &cores,
                            &mut env.state,
                            &mut env.content_store,
                            &acp_cfg,
                            est_tokens,
                        );
                        if let Some(p) = &self.persistence
                            && let Some(store) = &p.acp_store
                            && let Err(error) = store.save(&p.session_id, env)
                        {
                            tracing::warn!(session = %p.session_id, %error, "failed to persist ACP state after tool call");
                        }
                        out
                    };
                    if let Some(comp) = compress_outcome {
                        *self.last_usage.lock().await = None;
                        let visible_after = {
                            let env = self.acp_envelope.lock().await;
                            crate::acp::prune(&cores, &env.state).len()
                        };
                        emit(
                            &self.events,
                            AgentEvent::ContextCompacted {
                                turn_id: Some(self.turn_id),
                                before_messages: cores.len(),
                                after_messages: visible_after,
                                summary_preview: format!(
                                    "Billion-Context folded {} block(s) ({}): ~{} → ~{} tok",
                                    comp.blocks_created,
                                    comp.created_block_ids.join(", "),
                                    crate::acp::format_tokens_k(comp.tokens_compressed),
                                    crate::acp::format_tokens_k(comp.summary_tokens),
                                ),
                            },
                        );
                    }
                    ToolOutcome::Output(ToolOutput {
                        content,
                        is_error,
                        metadata: None,
                    })
                } else {
                    lazy_tools.mark_active(&call.name);
                    self.invoke_tool(&call, &workspace).await
                };
                if internal {
                    self.metrics.tool(elapsed_us(internal_start));
                }
                self.checkpoint_metrics();
                match outcome {
                    ToolOutcome::Cancelled => return TurnOutcome::Cancelled,
                    ToolOutcome::Output(output) => {
                        emit(
                            &self.events,
                            AgentEvent::ToolCallFinished {
                                turn_id: self.turn_id,
                                call_id: call.id.clone(),
                                tool_name: call.name.clone(),
                                output: output.content.clone(),
                                is_error: output.is_error,
                            },
                        );
                        persist(
                            &self.persistence,
                            SessionRecord::ToolCallFinished {
                                timestamp_ms: timestamp_ms(),
                                turn_id: self.turn_id,
                                call_id: call.id.clone(),
                                tool_name: call.name.clone(),
                                output: output.content.clone(),
                                is_error: output.is_error,
                            },
                        );
                        if call.name == "todo" {
                            if !output.is_error
                                && let Some(items) = output
                                    .metadata
                                    .as_ref()
                                    .and_then(|m| m.get("todos"))
                                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                            {
                                checklist.replace(items);
                                self.publish_todos(checklist.items());
                            }
                        } else {
                            checklist.observe(&call, &output);
                        }
                        self.conversation
                            .lock()
                            .await
                            .push(Message::tool(&call, output.content));
                    }
                }
            }
            step = step.saturating_add(1);
        }

        TurnOutcome::StepsExceeded
    }

    /// Compacts the transcript when the estimated context usage crosses the configured threshold.
    async fn maybe_auto_compact(&mut self) {
        let messages = { self.conversation.lock().await.snapshot() };
        let last_usage = *self.last_usage.lock().await;
        // When Billion-Context ACP is enabled, evaluate pressure against the pruned visible view
        // and reserve hard compaction as a high-water safety net (>= 92%) so incremental model-
        // driven T1/T2/T3 folding runs first without prematurely wiping the prefix cache.
        let policy = self.config.context_compaction_policy();
        let budget = if self.config.acp.enabled {
            let cores = crate::acp::quench_messages_to_core(&messages);
            let visible_tokens: usize = {
                let env = self.acp_envelope.lock().await;
                crate::acp::prune(&cores, &env.state)
                    .iter()
                    .map(crate::acp::count_message_tokens)
                    .sum()
            };
            let window = self.config.effective_context_window_tokens().max(1);
            let effective_tokens = last_usage
                .and_then(|(tok, len)| (len == messages.len()).then_some(u64::from(tok)))
                .unwrap_or(visible_tokens as u64);
            let ratio = (effective_tokens as f64 / f64::from(window)).min(1.0) as f32;
            crate::compaction::ContextBudget {
                estimated_tokens: effective_tokens,
                context_window_tokens: window,
                ratio,
            }
        } else {
            estimate_context_budget(
                &messages,
                last_usage,
                self.config.effective_context_window_tokens(),
            )
        };
        if budget.ratio < policy.fallback_threshold() {
            return;
        }
        tracing::debug!(
            turn_id = self.turn_id,
            ratio = budget.ratio,
            "context budget exceeded; compacting the conversation"
        );
        let compacted = compact_with_fallback(
            &Conversation::from_messages(messages),
            self.llm.as_ref(),
            &self.config.model,
            self.cancel.clone(),
            DEFAULT_KEEP_RECENT_TURNS,
        )
        .await;
        match compacted {
            Ok(Some(outcome)) => {
                let len = {
                    let mut conversation = self.conversation.lock().await;
                    *conversation = outcome.compacted_conversation.clone();
                    conversation.len()
                };
                // The compacted transcript is the new rollback floor: cancelling later must not
                // throw the summary away.
                self.base_len = len;
                *self.last_usage.lock().await = None;
                // Hard compaction replaced the raw transcript, so reset ACP refs cleanly.
                {
                    let mut env = self.acp_envelope.lock().await;
                    *env = crate::acp::AcpSessionEnvelope::default();
                    if let Some(p) = &self.persistence
                        && let Some(store) = &p.acp_store
                    {
                        let _ = store.delete(&p.session_id);
                    }
                }
                persist(
                    &self.persistence,
                    SessionRecord::Compacted {
                        timestamp_ms: timestamp_ms(),
                        turn_id: Some(self.turn_id),
                        summary: outcome.summary,
                        kept_messages: outcome.kept_messages,
                        before_messages: outcome.before_messages,
                        after_messages: outcome.after_messages,
                    },
                );
                emit(
                    &self.events,
                    AgentEvent::ContextCompacted {
                        turn_id: Some(self.turn_id),
                        before_messages: outcome.before_messages,
                        after_messages: outcome.after_messages,
                        summary_preview: outcome.summary_preview,
                    },
                );
            }
            Ok(None) => tracing::debug!(turn_id = self.turn_id, "nothing to compact yet"),
            Err(error) => tracing::warn!(
                turn_id = self.turn_id,
                %error,
                "automatic context compaction failed; continuing with the full transcript"
            ),
        }
    }

    async fn invoke_tool(&mut self, call: &ToolCall, workspace: &WorkspaceRoot) -> ToolOutcome {
        // A custom mode may narrow the tool surface; enforcing it here (and not only in the
        // prompt) keeps a hostile model from calling tools the user explicitly excluded.
        if let Some(allowed) = self.config.effective_tool_allowlist()
            && !allowed.iter().any(|name| name == &call.name)
        {
            return ToolOutcome::Output(ToolOutput {
                content: format!(
                    "error: tool `{}` is not available in custom mode `{}`; allowed tools: {}",
                    call.name,
                    self.config
                        .custom_mode
                        .as_ref()
                        .map(|mode| mode.name.as_str())
                        .unwrap_or("custom"),
                    allowed.join(", ")
                ),
                is_error: true,
                metadata: None,
            });
        }
        let Some(tool) = self.tools.get(&call.name) else {
            return ToolOutcome::Output(ToolOutput {
                content: format!(
                    "error: unknown tool `{}`; available tools: {}",
                    call.name,
                    self.tools.names().join(", ")
                ),
                is_error: true,
                metadata: None,
            });
        };

        let input = call.arguments_value();
        let (output_tx, mut output_rx) = mpsc::unbounded_channel();
        let ctx = ToolContext {
            call_id: call.id.clone(),
            workspace: workspace.clone(),
            cancel: self.cancel.clone(),
            output_tx: Some(output_tx),
        };

        let prepared = tokio::select! {
            biased;
            _ = self.cancel.cancelled() => return ToolOutcome::Cancelled,
            result = tool.prepare(&input, &ctx) => result,
        };
        let preparation = match prepared {
            Ok(preparation) => preparation,
            Err(ToolError::Cancelled) => return ToolOutcome::Cancelled,
            Err(error) => return ToolOutcome::Output(error_output(&error)),
        };
        // A saved per-tool policy overrides the coarse permission ladder; an explicit deny
        // never reaches the approval prompt, so the model learns the refusal immediately.
        match self.config.tool_permission(&call.name) {
            ToolPermission::Deny => {
                return ToolOutcome::Output(ToolOutput {
                    content: format!(
                        "error: tool `{}` is denied by the saved permission policy (Settings -> Tools)",
                        call.name
                    ),
                    is_error: true,
                    metadata: None,
                });
            }
            ToolPermission::Ask | ToolPermission::Allow => {}
        }
        let forced_allow = self.config.tool_permission(&call.name) == ToolPermission::Allow;

        if crate::network_tools::is_web(&call.name)
            && !matches!(&preparation, ToolPreparation::NeedsExecutionApproval { .. })
        {
            return ToolOutcome::Output(ToolOutput {
                content: "Network request missing its approval scope; nothing was sent.".into(),
                is_error: true,
                metadata: None,
            });
        }
        let grant_key =
            crate::network_tools::grant_key(&call.name, &input, &self.config, &preparation);
        let session_granted = self
            .session_approvals
            .lock()
            .is_ok_and(|grants| grants.contains(&grant_key));
        let approval = match &preparation {
            ToolPreparation::NeedsExecutionApproval { summary, detail }
                if crate::network_tools::is_web(&call.name) =>
            {
                // Canonical, read-only HTTP implementations only. Asking or granting a
                // scoped web read in Plan mode does not grant shell or file permissions.
                // Auto/Goal are not consent to send local data to a network destination.
                if forced_allow || session_granted {
                    None
                } else {
                    Some(ApprovalKind::ToolExecution {
                        tool_name: call.name.clone(),
                        summary: summary.clone(),
                        arguments: detail.clone(),
                    })
                }
            }
            ToolPreparation::Ready => None,
            ToolPreparation::NeedsExecutionApproval { summary, .. } => {
                if self.config.is_read_only()
                    || matches!(
                        self.config.turn_permission_ceiling,
                        crate::config::TurnPermissionCeiling::ReadOnly
                            | crate::config::TurnPermissionCeiling::AllowEdits
                    )
                {
                    let msg = if self.config.is_read_only() {
                        "Plan mode is active (read-only): do not modify files or run commands. Inspect with `read_file`/`grep_search` and present a concrete plan."
                    } else {
                        "Turn permission ceiling forbids shell/execution tools in this turn."
                    };
                    return ToolOutcome::Output(ToolOutput {
                        content: msg.to_string(),
                        is_error: true,
                        metadata: None,
                    });
                }
                let auto_exec = (self.config.goal_auto_approve
                    && self.config.agent_mode == AgentMode::Goal)
                    || self.config.permission_mode == PermissionMode::Auto
                    || forced_allow
                    || session_granted;
                if auto_exec {
                    None
                } else {
                    Some(ApprovalKind::ToolExecution {
                        tool_name: call.name.clone(),
                        summary: summary.clone(),
                        arguments: input.clone(),
                    })
                }
            }
            ToolPreparation::NeedsDiffApproval { preview, .. } => {
                if self.config.is_read_only()
                    || matches!(
                        self.config.turn_permission_ceiling,
                        crate::config::TurnPermissionCeiling::ReadOnly
                    )
                {
                    let msg = if self.config.is_read_only() {
                        "Plan mode is active (read-only): do not modify files or run commands. Inspect with `read_file`/`grep_search` and present a concrete plan."
                    } else {
                        "Turn permission ceiling is `read-only`: file modifications are forbidden in this turn."
                    };
                    return ToolOutcome::Output(ToolOutput {
                        content: msg.to_string(),
                        is_error: true,
                        metadata: None,
                    });
                }
                let auto_edit = (self.config.goal_auto_approve
                    && self.config.agent_mode == AgentMode::Goal)
                    || forced_allow
                    || matches!(
                        self.config.permission_mode,
                        PermissionMode::AcceptEdits | PermissionMode::Auto
                    );
                if auto_edit {
                    None
                } else {
                    Some(ApprovalKind::Diff {
                        tool_name: call.name.clone(),
                        preview: preview.clone(),
                    })
                }
            }
        };

        if let Some(kind) = approval {
            tracing::debug!(tool = %call.name, call_id = %call.id, "waiting for approval");
            emit(
                &self.events,
                AgentEvent::ApprovalPending {
                    request: ApprovalRequest {
                        turn_id: self.turn_id,
                        call_id: call.id.clone(),
                        kind,
                    },
                },
            );
            emit(
                &self.events,
                AgentEvent::StateChanged {
                    state: AgentState::AwaitingApproval,
                },
            );
            match self.await_decision(&call.id).await {
                Some(decision) => {
                    persist(
                        &self.persistence,
                        SessionRecord::ApprovalResolved {
                            timestamp_ms: timestamp_ms(),
                            turn_id: self.turn_id,
                            call_id: call.id.clone(),
                            tool_name: call.name.clone(),
                            decision: decision.clone(),
                        },
                    );
                    match &decision {
                        ApprovalDecision::Reject { reason } => {
                            return ToolOutcome::Output(ToolOutput {
                                content: rejection_message(&call.name, reason.as_deref()),
                                is_error: true,
                                metadata: None,
                            });
                        }
                        ApprovalDecision::ApproveForSession => {
                            if let Ok(mut granted) = self.session_approvals.lock() {
                                granted.insert(grant_key);
                            }
                        }
                        ApprovalDecision::Approve => {}
                    }
                }
                None => return ToolOutcome::Cancelled,
            }
        }

        // Capture pre-mutation snapshot for file-writing tools so users can inspect or
        // roll back any turn even in non-Git workspaces.
        let snapshot_target = match &preparation {
            ToolPreparation::NeedsDiffApproval { preview, .. } => {
                let before =
                    crate::snapshots::capture_file_state(workspace, &preview.display_path).ok();
                before.map(|state| (preview.display_path.clone(), state))
            }
            _ => None,
        };

        emit(
            &self.events,
            AgentEvent::StateChanged {
                state: AgentState::ExecutingTool,
            },
        );
        let emit_chunk = |chunk: CommandOutputChunk| {
            emit(
                &self.events,
                AgentEvent::CommandOutput {
                    turn_id: self.turn_id,
                    call_id: chunk.call_id,
                    stream: chunk.stream,
                    chunk: chunk.text,
                },
            );
        };
        // A call owns its output stream. Deliver its queued bytes before sending
        // ToolCallFinished (even for a tool that produces output and returns in one poll).
        // A late/stale sender cannot write into another call or the next turn.
        let started = Instant::now();
        let execute = tool.execute(input, preparation, &ctx);
        tokio::pin!(execute);
        let executed = loop {
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => {
                    if tool.needs_cancel_cleanup() {
                        // Let the running shell kill/reap its tree, without letting a broken
                        // helper hold the turn open indefinitely. Approved side effects never
                        // start after cancellation: run_command checks the token before spawn.
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_millis(1500), &mut execute
                        ).await;
                    }
                    break Err(ToolError::Cancelled);
                }
                result = &mut execute => break result,
                Some(chunk) = output_rx.recv() => emit_chunk(chunk),
            }
        };
        self.metrics.tool(elapsed_us(started));
        output_rx.close();
        while let Ok(chunk) = output_rx.try_recv() {
            emit_chunk(chunk);
        }
        match executed {
            Ok(output) => {
                if !output.is_error
                    && let Some((rel_path, before)) = snapshot_target
                    && let Some(persistence) = &self.persistence
                    && let Some(store) = &persistence.snapshots
                    && let Ok(after) = crate::snapshots::capture_file_state(workspace, &rel_path)
                    && let Ok(turn_snap) = store.record_mutation(
                        &persistence.session_id,
                        self.turn_id,
                        timestamp_ms(),
                        &rel_path,
                        before,
                        after,
                    )
                {
                    emit(
                        &self.events,
                        AgentEvent::TurnSnapshotUpdated {
                            turn_id: self.turn_id,
                            files_changed: turn_snap.files.len(),
                            insertions: turn_snap.total_insertions(),
                            deletions: turn_snap.total_deletions(),
                        },
                    );
                }
                ToolOutcome::Output(output)
            }
            Err(ToolError::Cancelled) => ToolOutcome::Cancelled,
            Err(error) => ToolOutcome::Output(error_output(&error)),
        }
    }

    async fn await_decision(&mut self, call_id: &str) -> Option<ApprovalDecision> {
        loop {
            let next = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return None,
                item = self.approvals.recv() => item,
            };
            match next {
                None => return None,
                Some((id, decision)) => {
                    if id == call_id {
                        return Some(decision);
                    }
                    emit(
                        &self.events,
                        AgentEvent::Error {
                            turn_id: Some(self.turn_id),
                            message: format!("ignoring approval for unknown tool call `{id}`"),
                        },
                    );
                }
            }
        }
    }
}

struct ActiveTurn {
    turn_id: TurnId,
    cancel: CancellationToken,
    approvals: mpsc::UnboundedSender<(String, ApprovalDecision)>,
    done: mpsc::UnboundedReceiver<()>,
    task: JoinHandle<()>,
}

/// The agent runtime: owns the conversation, consumes [`UserCommand`]s and emits [`AgentEvent`]s.
pub struct AgentRuntime {
    config: AgentConfig,
    tools: Arc<ToolRegistry>,
    llm: Arc<dyn LlmProvider>,
    /// Whether `llm` was injected by the caller (tests, custom providers) instead of being built
    /// from `config`. An injected provider is never replaced by a configuration hot-swap.
    custom_llm: bool,
    conversation: Arc<Mutex<Conversation>>,
    commands: mpsc::UnboundedReceiver<UserCommand>,
    events: mpsc::UnboundedSender<AgentEvent>,
    active: Option<ActiveTurn>,
    pending_messages: VecDeque<(String, Vec<String>)>,
    /// Defer shared transcript changes until the active runner has finished.
    pending_system_prompt: Option<String>,
    next_turn_id: TurnId,
    persistence: Option<SessionPersistence>,
    /// Latest provider-reported `(prompt_tokens, conversation length)` pair, used by the context
    /// budget estimator instead of re-tokenizing the whole transcript.
    last_usage: Arc<Mutex<Option<(u32, usize)>>>,
    /// Tool names the user approved for the rest of this session.
    session_approvals: Arc<StdMutex<HashSet<String>>>,
    /// Per-session Billion-Context (`acp-kernel`) compression state and CCR store.
    acp_envelope: Arc<Mutex<crate::acp::AcpSessionEnvelope>>,
}

// `Command` carries the full `UserCommand`; this wake-up value crosses a select!
// branch at most once per event, so the box is not worth the indirection.
#[allow(clippy::large_enum_variant)]
enum Wake {
    Command(UserCommand),
    TurnDone,
    Closed,
}

impl AgentRuntime {
    /// Creates a runtime from its parts with a fresh conversation and no session persistence.
    pub fn new(
        config: AgentConfig,
        tools: ToolRegistry,
        llm: Arc<dyn LlmProvider>,
        commands: mpsc::UnboundedReceiver<UserCommand>,
        events: mpsc::UnboundedSender<AgentEvent>,
    ) -> Self {
        let conversation = Conversation::new(config.system_prompt.clone());
        Self::new_with_session(config, tools, llm, commands, events, conversation, None)
    }

    /// Creates a runtime resuming `conversation` and optionally persisting the session.
    pub fn new_with_session(
        config: AgentConfig,
        tools: ToolRegistry,
        llm: Arc<dyn LlmProvider>,
        commands: mpsc::UnboundedReceiver<UserCommand>,
        events: mpsc::UnboundedSender<AgentEvent>,
        conversation: Conversation,
        persistence: Option<SessionPersistence>,
    ) -> Self {
        Self::assemble(
            config,
            tools,
            llm,
            commands,
            events,
            conversation,
            persistence,
            true,
        )
    }

    /// Assembles a runtime, recording whether the provider was injected or derived from `config`.
    #[allow(clippy::too_many_arguments)]
    fn assemble(
        config: AgentConfig,
        tools: ToolRegistry,
        llm: Arc<dyn LlmProvider>,
        commands: mpsc::UnboundedReceiver<UserCommand>,
        events: mpsc::UnboundedSender<AgentEvent>,
        conversation: Conversation,
        persistence: Option<SessionPersistence>,
        custom_llm: bool,
    ) -> Self {
        let next_turn_id = persistence
            .as_ref()
            .and_then(|p| p.store.load_records(&p.session_id).ok())
            .and_then(|records| records.iter().filter_map(SessionRecord::turn_id).max())
            .unwrap_or(0);
        let acp_envelope = persistence
            .as_ref()
            .and_then(|p| {
                p.acp_store
                    .as_ref()
                    .and_then(|s| s.load(&p.session_id).ok())
            })
            .unwrap_or_default();
        Self {
            config,
            tools: Arc::new(tools),
            llm,
            custom_llm,
            conversation: Arc::new(Mutex::new(conversation)),
            commands,
            events,
            active: None,
            pending_messages: VecDeque::new(),
            pending_system_prompt: None,
            next_turn_id,
            persistence,
            last_usage: Arc::new(Mutex::new(None)),
            session_approvals: Arc::new(StdMutex::new(HashSet::new())),
            acp_envelope: Arc::new(Mutex::new(acp_envelope)),
        }
    }

    /// Starts a runtime with the builtin tools and an OpenAI-compatible provider derived from `config`.
    ///
    /// Returns the command sender, the event receiver and the runtime task handle.
    #[allow(clippy::type_complexity)]
    pub fn spawn(
        config: AgentConfig,
    ) -> Result<
        (
            mpsc::UnboundedSender<UserCommand>,
            mpsc::UnboundedReceiver<AgentEvent>,
            JoinHandle<Result<(), CoreError>>,
        ),
        CoreError,
    > {
        let conversation = Conversation::new(config.system_prompt.clone());
        let provider = crate::llm::provider_for(&config);
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let tools = config.builtin_registry_with_skills();
        let runtime = Self::assemble(
            config,
            tools,
            provider,
            command_rx,
            event_tx,
            conversation,
            None,
            false,
        );
        let task = tokio::spawn(runtime.run());
        Ok((command_tx, event_rx, task))
    }

    /// Starts a runtime that resumes `conversation` and records the session when one is supplied.
    ///
    /// Returns the command sender, the event receiver and the runtime task handle.
    #[allow(clippy::type_complexity)]
    pub fn spawn_with_session(
        config: AgentConfig,
        conversation: Conversation,
        persistence: Option<SessionPersistence>,
    ) -> Result<
        (
            mpsc::UnboundedSender<UserCommand>,
            mpsc::UnboundedReceiver<AgentEvent>,
            JoinHandle<Result<(), CoreError>>,
        ),
        CoreError,
    > {
        let provider = crate::llm::provider_for(&config);
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let tools = config.builtin_registry_with_skills();
        let runtime = Self::assemble(
            config,
            tools,
            provider,
            command_rx,
            event_tx,
            conversation,
            persistence,
            false,
        );
        let task = tokio::spawn(runtime.run());
        Ok((command_tx, event_rx, task))
    }

    /// Starts a runtime that resumes `conversation`, records the session and uses `tools`
    /// instead of the built-in registry.
    ///
    /// Returns the command sender, the event receiver and the runtime task handle.
    #[allow(clippy::type_complexity)]
    pub fn spawn_with_session_and_tools(
        config: AgentConfig,
        tools: ToolRegistry,
        conversation: Conversation,
        persistence: Option<SessionPersistence>,
    ) -> Result<
        (
            mpsc::UnboundedSender<UserCommand>,
            mpsc::UnboundedReceiver<AgentEvent>,
            JoinHandle<Result<(), CoreError>>,
        ),
        CoreError,
    > {
        let provider = crate::llm::provider_for(&config);
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let runtime = Self::assemble(
            config,
            tools,
            provider,
            command_rx,
            event_tx,
            conversation,
            persistence,
            false,
        );
        let task = tokio::spawn(runtime.run());
        Ok((command_tx, event_rx, task))
    }

    /// Starts the runtime and wraps the resulting channels in an [`AgentHandle`].
    ///
    /// This is the only entry point desktop shells should use: it keeps the command sender, the
    /// event receiver and the join handle together so a UI can move the receiver to its own thread.
    pub fn spawn_handle(config: AgentConfig) -> Result<AgentHandle, CoreError> {
        let (cmd_tx, event_rx, runtime_task) = Self::spawn(config)?;
        Ok(AgentHandle {
            cmd_tx,
            event_rx,
            runtime_task,
        })
    }

    /// Starts a runtime that resumes `conversation` and records the session when one is supplied.
    pub fn spawn_handle_with_session(
        config: AgentConfig,
        conversation: Conversation,
        persistence: Option<SessionPersistence>,
    ) -> Result<AgentHandle, CoreError> {
        let (cmd_tx, event_rx, runtime_task) =
            Self::spawn_with_session(config, conversation, persistence)?;
        Ok(AgentHandle {
            cmd_tx,
            event_rx,
            runtime_task,
        })
    }

    /// Starts a runtime that resumes `conversation`, records the session and uses `tools`.
    ///
    /// The desktop shell uses this entry point instead of [`Self::spawn_handle_with_session`]
    /// when the registry must also carry MCP tools: connecting a server is asynchronous and
    /// therefore cannot happen inside [`AgentConfig`](crate::AgentConfig).
    pub fn spawn_handle_with_session_and_tools(
        config: AgentConfig,
        tools: ToolRegistry,
        conversation: Conversation,
        persistence: Option<SessionPersistence>,
    ) -> Result<AgentHandle, CoreError> {
        let (cmd_tx, event_rx, runtime_task) =
            Self::spawn_with_session_and_tools(config, tools, conversation, persistence)?;
        Ok(AgentHandle {
            cmd_tx,
            event_rx,
            runtime_task,
        })
    }

    /// Shared conversation handle (for transcripts and tests).
    pub fn conversation(&self) -> Arc<Mutex<Conversation>> {
        self.conversation.clone()
    }

    /// Consumes commands until `Shutdown` or until the command channel closes.
    pub async fn run(mut self) -> Result<(), CoreError> {
        loop {
            let wake = match self.active.as_mut() {
                Some(active) => {
                    tokio::select! {
                        biased;
                        command = self.commands.recv() => match command {
                            Some(command) => Wake::Command(command),
                            None => Wake::Closed,
                        },
                        _ = active.done.recv() => Wake::TurnDone,
                    }
                }
                None => match self.commands.recv().await {
                    Some(command) => Wake::Command(command),
                    None => Wake::Closed,
                },
            };

            match wake {
                Wake::Command(UserCommand::Shutdown) => {
                    self.cancel_active();
                    break;
                }
                Wake::Command(command) => self.handle_command(command).await,
                Wake::TurnDone => self.finish_turn().await,
                Wake::Closed => {
                    self.cancel_active();
                    break;
                }
            }
        }
        Ok(())
    }

    async fn handle_command(&mut self, command: UserCommand) {
        match command {
            UserCommand::SendMessage { content, images } => {
                if content.trim().is_empty() && images.is_empty() {
                    emit(
                        &self.events,
                        AgentEvent::Error {
                            turn_id: None,
                            message: "ignoring empty message".to_string(),
                        },
                    );
                    return;
                }
                if self.reject_unsupported_image_turn(&images) {
                    return;
                }
                if self.active.is_some() {
                    tracing::debug!("queueing message behind the running turn");
                    self.pending_messages.push_back((content, images));
                } else {
                    self.start_turn(content, images).await;
                }
            }
            UserCommand::RespondApproval { call_id, decision } => match &self.active {
                Some(active) => {
                    if active.approvals.send((call_id.clone(), decision)).is_err() {
                        emit(
                            &self.events,
                            AgentEvent::Error {
                                turn_id: Some(active.turn_id),
                                message: format!(
                                    "approval for `{call_id}` could not be delivered: the turn already ended"
                                ),
                            },
                        );
                    }
                }
                None => emit(
                    &self.events,
                    AgentEvent::Error {
                        turn_id: None,
                        message: format!("no turn is waiting for approval `{call_id}`"),
                    },
                ),
            },
            UserCommand::CancelCurrentTurn => {
                if let Some(active) = &self.active {
                    tracing::debug!(turn_id = active.turn_id, "cancelling turn");
                    emit(
                        &self.events,
                        AgentEvent::StateChanged {
                            state: AgentState::Cancelling,
                        },
                    );
                    active.cancel.cancel();
                }
            }
            UserCommand::CompactConversation => self.compact_now().await,
            UserCommand::ClearSessionApprovals => {
                let cleared = self
                    .session_approvals
                    .lock()
                    .map(|mut granted| {
                        let count = granted.len();
                        granted.clear();
                        count
                    })
                    .unwrap_or(0);
                tracing::debug!(cleared, "cleared session-wide tool approvals");
            }
            UserCommand::SetToolPermission {
                tool_name,
                permission,
            } => {
                if permission == crate::config::ToolPermission::Ask {
                    self.config.tool_permissions.remove(&tool_name);
                } else {
                    self.config.tool_permissions.insert(tool_name, permission);
                }
            }
            UserCommand::SetTurnPermissionCeiling { ceiling } => {
                self.config.turn_permission_ceiling = ceiling;
            }
            UserCommand::GrantExternalPath { path } => {
                if !self.config.external_path_grants.contains(&path) {
                    self.config.external_path_grants.push(path);
                }
            }
            UserCommand::UpdateConfig { config } => self.apply_config(config).await,
            UserCommand::Shutdown => self.cancel_active(),
        }
    }

    /// Applies a hot-swapped configuration for subsequent turns.
    async fn apply_config(&mut self, config: AgentConfig) {
        let workspace = config.workspace.clone();
        let rebuild_provider = !self.custom_llm;
        self.config = config;
        if rebuild_provider {
            self.llm = crate::llm::provider_for(&self.config);
        }
        // The current turn shares transcript storage across tool steps. Do not replace its
        // system message while a captured model is still using the old operating mode.
        self.pending_system_prompt = Some(self.config.full_system_prompt());
        if self.active.is_none() {
            self.apply_pending_system_prompt().await;
        }
        tracing::debug!(
            workspace = %workspace.display(),
            model = %self.config.model,
            "runtime configuration updated"
        );
    }

    async fn apply_pending_system_prompt(&mut self) {
        if let Some(prompt) = self.pending_system_prompt.take() {
            self.conversation.lock().await.set_system_prompt(prompt);
        }
    }

    /// Compacts the conversation on user request while no turn is running.
    async fn compact_now(&mut self) {
        if self.active.is_some() {
            emit(
                &self.events,
                AgentEvent::Error {
                    turn_id: None,
                    message: "cannot compact while a turn is running".to_string(),
                },
            );
            return;
        }
        emit(
            &self.events,
            AgentEvent::StateChanged {
                state: AgentState::Thinking,
            },
        );

        self.apply_pending_system_prompt().await;
        let messages = { self.conversation.lock().await.snapshot() };
        let cancel = CancellationToken::new();
        let (done_tx, mut done_rx) = mpsc::unbounded_channel();
        let conversation = Conversation::from_messages(messages);
        let model = self.config.model.clone();
        let llm = self.llm.clone();
        let task_cancel = cancel.clone();
        let task = tokio::spawn(async move {
            let outcome = compact_with_fallback(
                &conversation,
                llm.as_ref(),
                &model,
                task_cancel,
                DEFAULT_KEEP_RECENT_TURNS,
            )
            .await;
            let _ = done_tx.send(outcome);
        });

        let result = loop {
            tokio::select! {
                biased;
                command = self.commands.recv() => match command {
                    Some(UserCommand::CancelCurrentTurn) => {
                        cancel.cancel();
                    }
                    Some(UserCommand::Shutdown) => {
                        cancel.cancel();
                        task.abort();
                        self.cancel_active();
                        return;
                    }
                    // Commands that arrive during a compaction are handled inline; the boxed call
                    // breaks the async recursion between `compact_now` and `handle_command`.
                    Some(other) => Box::pin(self.handle_command(other)).await,
                    None => {
                        cancel.cancel();
                        task.abort();
                        return;
                    }
                },
                outcome = done_rx.recv() => break outcome,
            }
        };
        let _ = task.await;

        match result {
            Some(Ok(Some(outcome))) => {
                let len = {
                    let mut conversation = self.conversation.lock().await;
                    *conversation = outcome.compacted_conversation.clone();
                    conversation.len()
                };
                *self.last_usage.lock().await = None;
                {
                    let mut env = self.acp_envelope.lock().await;
                    *env = crate::acp::AcpSessionEnvelope::default();
                    if let Some(p) = &self.persistence
                        && let Some(store) = &p.acp_store
                    {
                        let _ = store.delete(&p.session_id);
                    }
                }
                persist(
                    &self.persistence,
                    SessionRecord::Compacted {
                        timestamp_ms: timestamp_ms(),
                        turn_id: None,
                        summary: outcome.summary,
                        kept_messages: outcome.kept_messages,
                        before_messages: outcome.before_messages,
                        after_messages: outcome.after_messages,
                    },
                );
                emit(
                    &self.events,
                    AgentEvent::ContextCompacted {
                        turn_id: None,
                        before_messages: outcome.before_messages,
                        after_messages: outcome.after_messages,
                        summary_preview: outcome.summary_preview,
                    },
                );
                tracing::debug!(len, "manual compaction finished");
            }
            Some(Ok(None)) => emit(
                &self.events,
                AgentEvent::Error {
                    turn_id: None,
                    message: "nothing to compact: the conversation has no older turns".to_string(),
                },
            ),
            Some(Err(error)) if error.is_cancelled() => {
                tracing::debug!("manual compaction cancelled");
            }
            Some(Err(error)) => emit(
                &self.events,
                AgentEvent::Error {
                    turn_id: None,
                    message: format!("compaction failed: {error}"),
                },
            ),
            None => {}
        }

        emit(
            &self.events,
            AgentEvent::StateChanged {
                state: AgentState::Idle,
            },
        );
    }

    fn reject_unsupported_image_turn(&self, images: &[String]) -> bool {
        if images.is_empty() || self.config.allows_model_image_input() {
            return false;
        }
        emit(
            &self.events,
            AgentEvent::Error {
                turn_id: None,
                message: "The selected model is configured not to accept image attachments. Switch models or remove the images before sending.".into(),
            },
        );
        true
    }

    async fn start_turn(&mut self, content: String, images: Vec<String>) {
        self.next_turn_id += 1;
        let turn_id = self.next_turn_id;
        persist(
            &self.persistence,
            SessionRecord::UserMessage {
                timestamp_ms: timestamp_ms(),
                turn_id,
                content: content.clone(),
                images: images.clone(),
            },
        );
        let base_len = {
            let mut conversation = self.conversation.lock().await;
            if let Some(prompt) = self.pending_system_prompt.take() {
                conversation.set_system_prompt(prompt);
            }
            if images.is_empty() {
                conversation.push(Message::user(content));
            } else {
                conversation.push(Message::user_with_images(content, images));
            }
            conversation.len()
        };

        let cancel = CancellationToken::new();
        let (approval_tx, approval_rx) = mpsc::unbounded_channel();
        let (done_tx, done_rx) = mpsc::unbounded_channel();

        let runner = TurnRunner {
            turn_id,
            metrics: Default::default(),
            cancel: cancel.clone(),
            config: Arc::new(self.config.clone()),
            tools: Arc::new(crate::network_tools::bind(&self.tools, &self.config, false)),
            llm: self.llm.clone(),
            conversation: self.conversation.clone(),
            events: self.events.clone(),
            approvals: approval_rx,
            base_len,
            persistence: self.persistence.clone(),
            last_usage: self.last_usage.clone(),
            system_prompt: self.config.full_system_prompt(),
            session_approvals: Arc::clone(&self.session_approvals),
            acp_envelope: Arc::clone(&self.acp_envelope),
        };
        let task = tokio::spawn(async move {
            let parent = (runner.config.clone(), runner.llm.clone());
            crate::delegation::PARENT_TURN
                .scope(parent, runner.run())
                .await;
            let _ = done_tx.send(());
        });
        self.active = Some(ActiveTurn {
            turn_id,
            cancel,
            approvals: approval_tx,
            done: done_rx,
            task,
        });
    }

    async fn finish_turn(&mut self) {
        if let Some(active) = self.active.take() {
            if let Err(error) = active.task.await {
                emit(
                    &self.events,
                    AgentEvent::Error {
                        turn_id: Some(active.turn_id),
                        message: format!("turn task failed: {error}"),
                    },
                );
                emit(
                    &self.events,
                    AgentEvent::StateChanged {
                        state: AgentState::Idle,
                    },
                );
            }
        }
        self.apply_pending_system_prompt().await;
        while let Some((next, next_images)) = self.pending_messages.pop_front() {
            // A queued turn may have been composed before a model change.
            if !self.reject_unsupported_image_turn(&next_images) {
                self.start_turn(next, next_images).await;
                break;
            }
        }
    }

    fn cancel_active(&mut self) {
        if let Some(active) = self.active.take() {
            active.cancel.cancel();
            active.task.abort();
        }
    }
}

/// Handle to a running [`AgentRuntime`]: the command sender, the event receiver and the join handle.
///
/// Desktop shells move `event_rx` onto the GPUI main thread and keep `cmd_tx` for user commands;
/// nothing here touches files, shell or the network directly.
pub struct AgentHandle {
    /// Sender for [`UserCommand`]s consumed by the runtime loop.
    pub cmd_tx: mpsc::UnboundedSender<UserCommand>,
    /// Receiver for [`AgentEvent`]s produced by the runtime loop.
    pub event_rx: mpsc::UnboundedReceiver<AgentEvent>,
    /// Task that drives the runtime loop until `Shutdown` or channel closure.
    runtime_task: JoinHandle<Result<(), CoreError>>,
}

impl AgentHandle {
    /// Sends a command without blocking; returns `false` once the runtime loop is gone.
    pub fn send(&self, cmd: UserCommand) -> bool {
        self.cmd_tx.send(cmd).is_ok()
    }

    /// Decomposes the handle into its raw parts for callers that need to drive them manually.
    #[allow(clippy::type_complexity)]
    pub fn into_parts(
        self,
    ) -> (
        mpsc::UnboundedSender<UserCommand>,
        mpsc::UnboundedReceiver<AgentEvent>,
        JoinHandle<Result<(), CoreError>>,
    ) {
        (self.cmd_tx, self.event_rx, self.runtime_task)
    }

    /// Asks the runtime to stop and waits for the loop task to finish.
    pub async fn shutdown(self) {
        let _ = self.cmd_tx.send(UserCommand::Shutdown);
        drop(self.cmd_tx);
        drop(self.event_rx);
        if let Err(error) = self.runtime_task.await
            && !error.is_cancelled()
        {
            tracing::warn!(%error, "agent runtime task ended with an error");
        }
    }
}
