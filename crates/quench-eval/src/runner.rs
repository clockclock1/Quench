//! Headless evaluation runner: one isolated workspace per task, automatic approval
//! of pending requests, transcript metrics and verification.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use quench_core::llm::openai::OpenAiCompatibleProvider;
use quench_core::{
    AgentConfig, AgentEvent, AgentRuntime, AgentState, ApprovalDecision, LlmProvider, UserCommand,
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::controls::EvalControls;
use crate::task::Task;
use crate::verify::{CheckOutcome, VerifyOutcome, verify_task};

/// Default per-task wall-clock budget.
pub const DEFAULT_TASK_TIMEOUT: Duration = Duration::from_secs(180);
/// Default verification command budget.
pub const DEFAULT_VERIFY_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a timed-out turn is given to shut down gracefully.
pub const CANCEL_GRACE: Duration = Duration::from_secs(3);

/// One recorded tool call (request paired with its result when available).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallRecord {
    /// Provider-assigned call id.
    pub call_id: String,
    /// Tool name.
    pub tool_name: String,
    /// Compact JSON arguments.
    pub arguments: String,
    /// `None` while unfinished, otherwise whether the tool reported an error.
    pub is_error: Option<bool>,
    /// Short error message when `is_error` is `true`.
    pub error: Option<String>,
}

/// Options for one evaluation run.
#[derive(Debug, Clone)]
pub struct RunOptions {
    /// Step cap handed to [`AgentConfig::max_steps`].
    pub max_steps: usize,
    /// Wall-clock budget for the agent turn.
    pub timeout: Duration,
    /// Model label recorded in the report.
    pub model: String,
    /// Budget for the verification command.
    pub verify_timeout: Duration,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            max_steps: quench_core::DEFAULT_MAX_STEPS,
            timeout: DEFAULT_TASK_TIMEOUT,
            model: "mock".to_string(),
            verify_timeout: DEFAULT_VERIFY_TIMEOUT,
        }
    }
}

/// Result of one evaluated task.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRunResult {
    /// Task id.
    pub id: String,
    /// Task title.
    pub title: String,
    /// Task category.
    pub category: String,
    /// Declared weight.
    pub weight: u32,
    /// Whether verification passed.
    pub passed: bool,
    /// Points awarded (`weight` when passed).
    pub score: u32,
    /// Wall-clock seconds spent on the task.
    pub duration_secs: f64,
    /// Number of `Thinking` transitions observed.
    pub steps: u32,
    /// Whether the runtime reported the `max_steps` guard.
    pub hit_max_steps: bool,
    /// Requested tool calls.
    pub total_tool_calls: usize,
    /// Requested `edit_file` calls.
    pub edit_file_calls: usize,
    /// `edit_file` calls that reported an error.
    pub edit_file_failures: usize,
    /// Accumulated prompt tokens.
    pub prompt_tokens: u64,
    /// Accumulated completion tokens.
    pub completion_tokens: u64,
    /// Whether the task hit its wall-clock budget.
    pub timed_out: bool,
    /// Whether the turn reached `TurnCompleted`.
    pub turn_completed: bool,
    /// Final assistant text when the turn completed.
    pub final_text: Option<String>,
    /// Short failure root cause.
    pub failure_reason: Option<String>,
    /// Every tool call in request order.
    pub tool_calls: Vec<ToolCallRecord>,
    /// Declarative check outcomes.
    pub checks: Vec<CheckOutcome>,
    /// Captured verification command output.
    pub verify_output: Option<String>,
}

/// Runs one task using the OpenAI-compatible provider derived from the environment.
pub async fn run_task(task: &Task, options: &RunOptions) -> anyhow::Result<TaskRunResult> {
    run_task_with(task, options, |config| {
        Arc::new(OpenAiCompatibleProvider::from(config)) as Arc<dyn LlmProvider>
    })
    .await
}

/// Runs one task with an injected provider (used by offline tests).
pub async fn run_task_with_provider(
    task: &Task,
    provider: Arc<dyn LlmProvider>,
    options: &RunOptions,
) -> anyhow::Result<TaskRunResult> {
    run_task_with(task, options, move |_| provider.clone()).await
}

/// Runs one task, building the provider from the final workspace configuration.
pub async fn run_task_with<F>(
    task: &Task,
    options: &RunOptions,
    factory: F,
) -> anyhow::Result<TaskRunResult>
where
    F: Fn(&AgentConfig) -> Arc<dyn LlmProvider>,
{
    // Reject invalid experiment controls before creating a provider or starting work.
    let controls = EvalControls::from_env()?;
    let started = Instant::now();
    let tempdir = tempfile::Builder::new()
        .prefix("quench-eval-")
        .tempdir()
        .context("creating task tempdir")?;
    crate::verify::copy_dir_all(&task.project_dir(), tempdir.path())
        .with_context(|| format!("copying project for {}", task.spec.id))?;

    let mut config = AgentConfig::from_env_in(tempdir.path());
    config.apply_env();
    if options.max_steps == quench_core::UNLIMITED_MAX_STEPS {
        config = config.with_unlimited_steps(true);
    } else {
        config = config.with_max_steps(options.max_steps);
    }
    if !options.model.trim().is_empty() {
        config.model = options.model.clone();
    }
    let config = controls.apply_config(config)?;
    let provider = controls.wrap_provider(factory(&config), &config, &task.prompt);

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<UserCommand>();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel::<AgentEvent>();
    // This unattended harness auto-approves local fixture operations. It has no
    // operator to authorize public searches or pages from an evaluation prompt.
    let mut tools = quench_tools::builtin_registry();
    tools.remove("web_search");
    tools.remove("web_fetch");
    let runtime =
        controls.configure_runtime(AgentRuntime::new(config, tools, provider, cmd_rx, event_tx))?;
    let runtime_task: JoinHandle<_> = tokio::spawn(runtime.run());

    let mut tracker = TurnTracker::default();
    let deadline = tokio::time::Instant::now() + options.timeout;
    let send_error = cmd_tx.send(UserCommand::SendMessage {
        content: task.prompt.clone(),
        images: Vec::new(),
    });
    if send_error.is_err() {
        bail!("runtime command channel closed before the prompt was sent");
    }

    let mut timed_out = false;
    let mut terminal = false;
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                timed_out = true;
                break;
            }
            received = event_rx.recv() => {
                let Some(event) = received else {
                    terminal = true;
                    break;
                };
                match event {
                    AgentEvent::ApprovalPending { request, .. } => {
                        tracker.approvals += 1;
                        let decision=if matches!(request.kind, quench_core::ApprovalKind::RecoveredToolBatch{..}) {ApprovalDecision::Reject {reason:Some("Regenerated tools require a human reviewer".into())}}else{ApprovalDecision::Approve};
                        let _ = cmd_tx.send(UserCommand::RespondApproval {
                            call_id: request.call_id,
                            decision,
                        });
                    }
                    AgentEvent::StateChanged { state } => {
                        if state == AgentState::Thinking {
                            tracker.steps += 1;
                        }
                    }
                    AgentEvent::ToolCallRequested { call_id, tool_name, arguments, .. } => {
                        tracker.on_requested(call_id, tool_name, arguments);
                    }
                    AgentEvent::ToolCallFinished { call_id, tool_name, output, is_error, .. } => {
                        tracker.on_finished(&call_id, &tool_name, &output, is_error);
                    }
                    AgentEvent::UsageUpdated { prompt_tokens, completion_tokens, .. } => {
                        tracker.prompt_tokens += u64::from(prompt_tokens);
                        tracker.completion_tokens += u64::from(completion_tokens);
                    }
                    AgentEvent::TurnCompleted { final_text, .. } => {
                        tracker.turn_completed = true;
                        tracker.final_text = Some(final_text);
                        terminal = true;
                        break;
                    }
                    AgentEvent::TurnCancelled { .. } => {
                        tracker.turn_cancelled = true;
                        terminal = true;
                        break;
                    }
                    AgentEvent::Error { message, .. } => {
                        tracker.on_error(message);
                        terminal = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    if timed_out {
        let _ = cmd_tx.send(UserCommand::CancelCurrentTurn);
        let grace = tokio::time::sleep(CANCEL_GRACE);
        tokio::pin!(grace);
        loop {
            tokio::select! {
                _ = &mut grace => break,
                received = event_rx.recv() => {
                    match received {
                        Some(AgentEvent::TurnCancelled { .. }) => {
                            tracker.turn_cancelled = true;
                            break;
                        }
                        Some(AgentEvent::Error { message, .. }) => {
                            tracker.on_error(message);
                            break;
                        }
                        Some(_) => {}
                        None => break,
                    }
                }
            }
        }
    }

    let _ = cmd_tx.send(UserCommand::Shutdown);
    match tokio::time::timeout(Duration::from_secs(2), runtime_task).await {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(err))) => tracing::warn!(task = %task.spec.id, "runtime exited: {err}"),
        Ok(Err(err)) => tracing::warn!(task = %task.spec.id, "runtime join failed: {err}"),
        Err(_) => tracing::warn!(task = %task.spec.id, "runtime did not stop in 2s"),
    }

    let duration_secs = started.elapsed().as_secs_f64();
    let mut outcome = TaskRunResult {
        id: task.spec.id.clone(),
        title: task.spec.title.clone(),
        category: task.spec.category.clone(),
        weight: task.spec.weight,
        passed: false,
        score: 0,
        duration_secs,
        steps: tracker.steps,
        hit_max_steps: tracker.hit_max_steps,
        total_tool_calls: tracker.total_tool_calls,
        edit_file_calls: tracker.edit_file_calls,
        edit_file_failures: tracker.edit_file_failures,
        prompt_tokens: tracker.prompt_tokens,
        completion_tokens: tracker.completion_tokens,
        timed_out,
        turn_completed: tracker.turn_completed,
        final_text: tracker.final_text.clone(),
        failure_reason: None,
        tool_calls: tracker.calls,
        checks: Vec::new(),
        verify_output: None,
    };

    if timed_out {
        outcome.failure_reason = Some(format!(
            "task timed out after {:.0}s without a completed turn",
            options.timeout.as_secs_f64()
        ));
        return Ok(outcome);
    }
    if !terminal {
        outcome.failure_reason = Some("event stream closed before the turn completed".to_string());
        return Ok(outcome);
    }
    if !tracker.turn_completed {
        outcome.failure_reason = Some(if tracker.turn_cancelled {
            "agent turn was cancelled before completion".to_string()
        } else {
            tracker
                .agent_error
                .clone()
                .unwrap_or_else(|| "agent turn ended without completion".to_string())
        });
        return Ok(outcome);
    }

    let verification = verify_task(task, tempdir.path(), options.verify_timeout).await;
    outcome.passed = verification.passed;
    outcome.score = if verification.passed {
        task.spec.weight
    } else {
        0
    };
    outcome.failure_reason = verification.failure_reason.clone();
    outcome.checks = verification.checks.clone();
    outcome.verify_output = Some(verification.command_output.clone());
    Ok(outcome)
}

/// Runs verification without an agent turn (used to prove baseline failures).
pub async fn verify_baseline(
    task: &Task,
    verify_timeout: Duration,
) -> anyhow::Result<VerifyOutcome> {
    let tempdir = tempfile::Builder::new()
        .prefix("quench-eval-baseline-")
        .tempdir()
        .context("creating baseline tempdir")?;
    crate::verify::copy_dir_all(&task.project_dir(), tempdir.path())
        .with_context(|| format!("copying project for {}", task.spec.id))?;
    Ok(verify_task(task, tempdir.path(), verify_timeout).await)
}

#[derive(Default)]
struct TurnTracker {
    steps: u32,
    hit_max_steps: bool,
    total_tool_calls: usize,
    edit_file_calls: usize,
    edit_file_failures: usize,
    prompt_tokens: u64,
    completion_tokens: u64,
    turn_completed: bool,
    turn_cancelled: bool,
    final_text: Option<String>,
    agent_error: Option<String>,
    approvals: usize,
    calls: Vec<ToolCallRecord>,
    index: HashMap<String, usize>,
}

impl TurnTracker {
    fn on_requested(&mut self, call_id: String, tool_name: String, arguments: serde_json::Value) {
        self.total_tool_calls += 1;
        if tool_name == "edit_file" {
            self.edit_file_calls += 1;
        }
        let index = self.calls.len();
        self.index.insert(call_id.clone(), index);
        self.calls.push(ToolCallRecord {
            call_id,
            tool_name,
            arguments: arguments.to_string(),
            is_error: None,
            error: None,
        });
    }

    fn on_finished(&mut self, call_id: &str, tool_name: &str, output: &str, is_error: bool) {
        if let Some(index) = self.index.get(call_id).copied() {
            let record = &mut self.calls[index];
            record.is_error = Some(is_error);
            if is_error {
                record.error = Some(shorten(output, 200));
            }
        } else {
            // Result without a recorded request: keep the trace lossless.
            let index = self.calls.len();
            self.index.insert(call_id.to_string(), index);
            self.calls.push(ToolCallRecord {
                call_id: call_id.to_string(),
                tool_name: tool_name.to_string(),
                arguments: String::new(),
                is_error: Some(is_error),
                error: is_error.then(|| shorten(output, 200)),
            });
        }
        if tool_name == "edit_file" && is_error {
            self.edit_file_failures += 1;
        }
    }

    fn on_error(&mut self, message: String) {
        if message.contains("maximum of") && message.contains("steps reached") {
            self.hit_max_steps = true;
        }
        self.agent_error = Some(shorten(&message, 300));
    }
}

fn shorten(text: &str, limit: usize) -> String {
    let mut out: String = text.chars().take(limit).collect();
    if text.chars().count() > limit {
        out.push_str("...");
    }
    out
}

/// Copy of a project directory into a fresh tempdir (exposed for tests).
pub fn isolate_project(project: &Path) -> anyhow::Result<tempfile::TempDir> {
    let tempdir = tempfile::Builder::new()
        .prefix("quench-eval-")
        .tempdir()
        .context("creating tempdir")?;
    crate::verify::copy_dir_all(project, tempdir.path())?;
    Ok(tempdir)
}
