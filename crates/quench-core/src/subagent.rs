//! Bounded sub-agent execution for the `task` tool.
//!
//! The `task` tool lets the main agent fan a self-contained job out to a nested
//! agent loop. The nested loop is deliberately smaller than the main one:
//!
//! * it delegates at most [`crate::config::DEFAULT_MAX_SUBAGENT_DEPTH`] levels deep by
//!   default, so a runaway model cannot fork itself into an unbounded tree,
//! * it runs a fixed, read-only-plus-write tool set without approvals, which makes it
//!   safe to run without a human in the loop,
//! * it is bounded by a step count and a wall-clock timeout,
//! * and it streams its progress to the caller so a long task is not a black box.
//!
//! This module owns the loop; [`SubagentTool`] adapts it to the
//! [`quench_tools::Tool`] contract so the main runtime picks it up like any other
//! tool.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use quench_tools::{
    Tool, ToolContext, ToolError, ToolOutput, ToolPreparation, ToolRegistry, ToolSpec,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::config::AgentConfig;
use crate::conversation::{Conversation, Message};
use crate::llm::{LlmProvider, LlmRequest, LlmStreamEvent, OpenAiCompatibleProvider};
use crate::session::now_ms;

/// Name the main agent calls the sub-agent with.
pub const TASK_TOOL_NAME: &str = "task";

/// Default number of steps a sub-agent may take.
pub const DEFAULT_SUBAGENT_STEPS: usize = 30;

/// Hard ceiling on the step count a caller may request.
pub const MAX_SUBAGENT_STEPS: usize = 100;

/// Default wall-clock budget for one sub-agent run.
pub const DEFAULT_SUBAGENT_TIMEOUT: Duration = Duration::from_secs(600);

/// Hard ceiling on the wall-clock budget a caller may request.
pub const MAX_SUBAGENT_TIMEOUT: Duration = Duration::from_secs(1_800);

/// Upper bound on the report handed back to the main agent.
pub const MAX_SUBAGENT_REPORT_CHARS: usize = 16 * 1024;

/// Upper bound on the job description accepted by the tool.
pub const MAX_SUBAGENT_TASK_CHARS: usize = 8 * 1024;

/// System prompt every sub-agent runs under.
pub const SUBAGENT_SYSTEM_PROMPT: &str = "\
You are a focused sub-agent working inside a larger coding session. \
You receive one self-contained job and must finish it without asking questions. \
Investigate the workspace with the read-only tools before you change anything. \
Prefer a small, correct change over a broad rewrite. \
When you are done, reply with a short report: what you changed, where, and anything the \
caller still needs to verify. Never claim a command succeeded unless you ran it.";

/// What one sub-agent run produced.
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentReport {
    /// Final assistant text, truncated to [`MAX_SUBAGENT_REPORT_CHARS`].
    pub summary: String,
    /// Tool calls the sub-agent actually executed.
    pub tool_calls: usize,
    /// Steps consumed from the budget.
    pub steps: usize,
    /// Whether the run stopped because it ran out of steps or time instead of finishing.
    pub truncated: bool,
}

/// A progress event streamed while a sub-agent runs.
#[derive(Debug, Clone, PartialEq)]
pub enum SubagentProgress {
    /// The sub-agent started on the given job title.
    Started {
        /// Short job description derived from the prompt.
        job: String,
    },
    /// The sub-agent is about to call a tool.
    ToolCall {
        /// Name of the tool.
        tool: String,
    },
    /// The run hit its wall-clock budget.
    TimedOut,
    /// The run finished (successfully or not).
    Finished {
        /// Short outcome label.
        outcome: String,
    },
}

/// Clamps a requested step budget into the supported range.
pub fn clamp_steps(requested: Option<u64>) -> usize {
    match requested {
        Some(value) => (value as usize).clamp(1, MAX_SUBAGENT_STEPS),
        None => DEFAULT_SUBAGENT_STEPS,
    }
}

/// Clamps a requested timeout in seconds into the supported range.
pub fn clamp_timeout_seconds(requested: Option<u64>) -> Duration {
    match requested {
        Some(value) => Duration::from_secs(value.clamp(1, MAX_SUBAGENT_TIMEOUT.as_secs())),
        None => DEFAULT_SUBAGENT_TIMEOUT,
    }
}

/// First line of `prompt`, trimmed to something that fits in a UI chip.
pub fn subagent_job_title(prompt: &str) -> String {
    let first = prompt
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let mut title: String = first.chars().take(80).collect();
    if first.chars().count() > 80 {
        title.push('…');
    }
    title
}

/// Truncates `text` to [`MAX_SUBAGENT_REPORT_CHARS`], appending a note when cut.
pub fn clamp_report(text: &str) -> String {
    if text.chars().count() <= MAX_SUBAGENT_REPORT_CHARS {
        return text.to_string();
    }
    let mut out: String = text.chars().take(MAX_SUBAGENT_REPORT_CHARS).collect();
    out.push_str("\n\n[report truncated]");
    out
}

/// Reads the assistant text out of a conversation, keeping only the final turn.
fn collect_text(conversation: &Conversation) -> String {
    conversation
        .messages()
        .iter()
        .rev()
        .find(|message| {
            message.role == crate::conversation::Role::Assistant
                && !message.content.trim().is_empty()
        })
        .map(|message| message.content.trim().to_string())
        .unwrap_or_default()
}

/// Runs one tool call inside the sub-agent loop.
///
/// A sub-agent has no user to approve anything, so a call that would need approval
/// is reported back to the model instead of being executed. File writes still stage
/// their diff and only land after the base hash is re-verified.
async fn run_subagent_tool(
    tool: &dyn Tool,
    call: &crate::conversation::ToolCall,
    context: &ToolContext,
    cancel: &CancellationToken,
) -> ToolOutput {
    let arguments = call.arguments_value();
    let prepared = tokio::select! {
        biased;
        _ = cancel.cancelled() => return ToolOutput {
            content: "sub-agent cancelled".to_string(),
            is_error: true,
            metadata: None,
        },
        result = tool.prepare(&arguments, context) => result,
    };
    let preparation = match prepared {
        Ok(preparation) => preparation,
        Err(error) => {
            return ToolOutput {
                content: format!("tool rejected the call: {error}"),
                is_error: true,
                metadata: None,
            };
        }
    };
    if let ToolPreparation::NeedsExecutionApproval { summary, .. } = &preparation {
        return ToolOutput {
            content: format!(
                "`{}` needs user approval ({summary}) and a sub-agent has no user; \
                 do that step yourself or work around it.",
                call.name
            ),
            is_error: true,
            metadata: None,
        };
    }
    let executed = tokio::select! {
        biased;
        _ = cancel.cancelled() => return ToolOutput {
            content: "sub-agent cancelled".to_string(),
            is_error: true,
            metadata: None,
        },
        result = tool.execute(arguments, preparation, context) => result,
    };
    match executed {
        Ok(output) => output,
        Err(error) => ToolOutput {
            content: format!("tool failed: {error}"),
            is_error: true,
            metadata: None,
        },
    }
}

/// Runs one sub-agent job to completion.
///
/// Returns an error only for transport-level failures; a sub-agent that exhausts its
/// budget still returns a [`SubagentReport`] with `truncated` set so the caller can
/// decide what to do with the partial work.
#[allow(clippy::too_many_arguments)]
pub async fn run_subagent(
    provider: &dyn LlmProvider,
    model: &str,
    tools: ToolRegistry,
    workspace: quench_tools::WorkspaceRoot,
    prompt: &str,
    steps: usize,
    timeout: Duration,
    cancel: CancellationToken,
    progress: Option<mpsc::UnboundedSender<SubagentProgress>>,
) -> Result<SubagentReport, String> {
    let context = ToolContext {
        call_id: "subagent".to_string(),
        workspace,
        cancel: cancel.clone(),
        output_tx: None,
    };
    let mut conversation = Conversation::new(SUBAGENT_SYSTEM_PROMPT);
    conversation.push(Message::user(prompt));
    let specs = tools.specs();

    if let Some(tx) = &progress {
        let _ = tx.send(SubagentProgress::Started {
            job: subagent_job_title(prompt),
        });
    }

    let deadline = Instant::now() + timeout;
    let mut tool_calls = 0usize;
    let mut used_steps = 0usize;
    let mut truncated = false;

    for step in 0..steps {
        if Instant::now() >= deadline {
            truncated = true;
            break;
        }
        if cancel.is_cancelled() {
            return Err("sub-agent cancelled".to_string());
        }
        used_steps = step + 1;

        let request = LlmRequest::new(model, conversation.messages().to_vec(), specs.clone());
        let (sink, mut events) = mpsc::unbounded_channel();
        let stream_cancel = cancel.clone();
        let stream = provider.stream(request, stream_cancel, sink);
        let remaining = deadline.saturating_duration_since(Instant::now());

        let mut text = String::new();
        let mut reasoning = String::new();
        let mut continuation = None;
        let mut calls = Vec::new();
        if remaining.is_zero() {
            truncated = true;
            break;
        }
        tokio::pin!(stream);
        // Drive the stream to completion under the wall-clock budget, then drain the
        // queue: once the provider has returned, every event it emitted is buffered and
        // the sender is dropped, so `recv` cannot hang.
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err("sub-agent cancelled".to_string()),
            _ = tokio::time::sleep(remaining) => {
                if let Some(tx) = &progress {
                    let _ = tx.send(SubagentProgress::TimedOut);
                }
                truncated = true;
                break;
            }
            result = &mut stream => {
                result.map_err(|error| error.to_string())?;
            }
        }
        while let Some(event) = events.recv().await {
            match event {
                LlmStreamEvent::TextDelta(delta) => text.push_str(&delta),
                LlmStreamEvent::ReasoningDelta(delta) => reasoning.push_str(&delta),
                LlmStreamEvent::ToolCall(call) => calls.push(call),
                LlmStreamEvent::ProviderContinuation(value) => continuation = Some(value),
                LlmStreamEvent::Usage { .. }
                | LlmStreamEvent::Retrying { .. }
                | LlmStreamEvent::Done => {}
            }
        }
        let reasoning = (!reasoning.is_empty()).then_some(reasoning);
        conversation.push(
            Message::assistant_with_reasoning(text.clone(), reasoning, calls.clone())
                .with_provider_continuation(continuation),
        );

        if calls.is_empty() {
            let summary = if text.trim().is_empty() {
                collect_text(&conversation)
            } else {
                text
            };
            let report = SubagentReport {
                summary: clamp_report(&summary),
                tool_calls,
                steps: used_steps,
                truncated: false,
            };
            if let Some(tx) = &progress {
                let _ = tx.send(SubagentProgress::Finished {
                    outcome: format!("{} steps, {tool_calls} tool calls", report.steps),
                });
            }
            return Ok(report);
        }

        for call in calls {
            tool_calls += 1;
            if let Some(tx) = &progress {
                let _ = tx.send(SubagentProgress::ToolCall {
                    tool: call.name.clone(),
                });
            }
            let output = match tools.get(&call.name) {
                Some(tool) => run_subagent_tool(tool.as_ref(), &call, &context, &cancel).await,
                None => ToolOutput {
                    content: format!("unknown tool `{}`", call.name),
                    is_error: true,
                    metadata: None,
                },
            };
            conversation.push(Message::tool(&call, output.content));
        }

        if step + 1 == steps {
            truncated = true;
        }
    }

    let summary = collect_text(&conversation);
    let report = SubagentReport {
        summary: clamp_report(&summary),
        tool_calls,
        steps: used_steps,
        truncated,
    };
    if let Some(tx) = &progress {
        let _ = tx.send(SubagentProgress::Finished {
            outcome: if truncated {
                "budget exhausted".to_string()
            } else {
                format!("{} steps, {tool_calls} tool calls", report.steps)
            },
        });
    }
    Ok(report)
}

/// `task` tool: runs a bounded nested agent loop with the given tool set.
pub struct SubagentTool {
    provider: Arc<dyn LlmProvider>,
    model: String,
    tools: ToolRegistry,
    /// Nesting level of this tool: the main agent's `task` tool is depth 0.
    depth: usize,
    /// Hard cap on nesting; a `task` at `depth + 1 == max_depth` can no longer delegate.
    max_depth: usize,
    system_prompt_cache: std::sync::Mutex<Option<String>>,
    workers: Option<WorkerSink>,
}

/// Where a `task` call records its worker sessions.
struct WorkerSink {
    store: Arc<dyn crate::session::SessionStore>,
    parent: crate::session::SessionMeta,
}

impl fmt::Debug for SubagentTool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubagentTool")
            .field("model", &self.model)
            .field("tools", &self.tools.names())
            .field("depth", &self.depth)
            .field("max_depth", &self.max_depth)
            .finish()
    }
}

impl SubagentTool {
    /// Builds the tool from a provider and the tool set the sub-agent may use.
    pub fn new(
        provider: Arc<dyn LlmProvider>,
        model: impl Into<String>,
        tools: ToolRegistry,
    ) -> Self {
        Self {
            provider,
            model: model.into(),
            tools,
            system_prompt_cache: std::sync::Mutex::new(None),
            workers: None,
            depth: 0,
            max_depth: 1,
        }
    }

    /// Records every job as a persisted worker session under `parent`.
    ///
    /// Without this the sub-agent is a black box that vanishes with the turn; with
    /// it each job keeps its own transcript, so "what did the worker actually do?"
    /// survives a restart and the work can be reopened in the sidebar.
    pub fn with_workers(
        mut self,
        store: Arc<dyn crate::session::SessionStore>,
        parent: crate::session::SessionMeta,
    ) -> Self {
        self.workers = Some(WorkerSink { store, parent });
        self
    }

    /// Enables bounded nesting: a `task` at `depth` may delegate while `depth + 1 < max_depth`.
    ///
    /// The defaults (`0`, `1`) keep the historical single-level behaviour, so existing
    /// callers are unaffected until they opt in through [`AgentConfig::max_subagent_depth`].
    pub fn with_nesting(mut self, depth: usize, max_depth: usize) -> Self {
        self.depth = depth;
        self.max_depth = max_depth.max(1);
        self
    }

    /// Tool set handed to a child sub-agent.
    ///
    /// When the depth budget allows another level the child gets its own `task` tool, so it
    /// can delegate in turn; otherwise it is the historical leaf agent. Nested workers do not
    /// mint their own worker sessions — the whole tree is reported under the top-level job.
    fn child_tools(&self) -> ToolRegistry {
        let mut tools = self.tools.clone();
        if self.depth + 1 < self.max_depth {
            tools.register(Arc::new(Self {
                provider: self.provider.clone(),
                model: self.model.clone(),
                tools: self.tools.clone(),
                system_prompt_cache: std::sync::Mutex::new(None),
                workers: None,
                depth: self.depth + 1,
                max_depth: self.max_depth,
            }));
        }
        tools
    }

    /// Persists `prompt` as the worker's opening record and returns its id.
    fn open_worker(&self, job: &SubagentJob) -> Option<crate::session::SessionId> {
        let sink = self.workers.as_ref()?;
        let worker = match sink.store.spawn_worker(&sink.parent, &job.description) {
            Ok(worker) => worker,
            Err(error) => {
                tracing::warn!(%error, "could not create a worker session");
                return None;
            }
        };
        let record = crate::session::SessionRecord::UserMessage {
            timestamp_ms: now_ms(),
            turn_id: 1,
            content: job.prompt.clone(),
            images: Vec::new(),
        };
        if let Err(error) = sink.store.append_record(&worker.id, &record) {
            tracing::warn!(%error, "could not record the worker prompt");
        }
        Some(worker.id)
    }

    /// Writes the worker's ending record: its report, or the failure reason.
    fn close_worker(
        &self,
        worker: &crate::session::SessionId,
        outcome: &Result<SubagentReport, String>,
    ) {
        let Some(sink) = self.workers.as_ref() else {
            return;
        };
        let record = match outcome {
            Ok(report) => crate::session::SessionRecord::AssistantMessage {
                timestamp_ms: now_ms(),
                turn_id: 1,
                content: report.summary.clone(),
                reasoning_content: None,
                tool_calls: Vec::new(),
            },
            Err(error) => crate::session::SessionRecord::Error {
                timestamp_ms: now_ms(),
                turn_id: Some(1),
                message: error.clone(),
            },
        };
        if let Err(error) = sink.store.append_record(worker, &record) {
            tracing::warn!(%error, "could not record the worker result");
        }
    }

    /// Builds a sub-agent tool from an already-resolved [`AgentConfig`].
    ///
    /// The provider is reconstructed from the config, so extra profile headers are
    /// reused unchanged.
    pub fn from_config(config: &AgentConfig, tools: ToolRegistry) -> Self {
        let provider = OpenAiCompatibleProvider::from(config);
        Self::new(Arc::new(provider), config.model.clone(), tools)
    }

    /// The provider in use, exposed for tests.
    pub fn provider(&self) -> &Arc<dyn LlmProvider> {
        &self.provider
    }

    /// Records the system prompt seen by the main loop, so a sub-agent report says
    /// which session produced it. Purely informational.
    pub fn note_system_prompt(&self, prompt: &str) {
        if let Ok(mut cache) = self.system_prompt_cache.lock() {
            *cache = Some(prompt.to_string());
        }
    }
}

#[async_trait]
impl Tool for SubagentTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: TASK_TOOL_NAME.to_string(),
            description: "Delegate self-contained jobs to sub-agents that work on their own \
                          until done, then report back. Pass `prompt` for one job, or `jobs` to \
                          run several in sequence. Use it for work you can describe completely \
                          up front and do not need to watch step by step."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "description": {
                        "type": "string",
                        "description": "Short job title for the progress display."
                    },
                    "prompt": {
                        "type": "string",
                        "description": "Complete instructions for a single sub-agent. It cannot ask questions."
                    },
                    "max_steps": {
                        "type": "integer",
                        "description": "Optional step budget, 1-100. Defaults to 30."
                    },
                    "timeout_seconds": {
                        "type": "integer",
                        "description": "Optional wall-clock budget in seconds, 1-1800. Defaults to 600."
                    },
                    "jobs": {
                        "type": "array",
                        "description": "Fan out to several sub-agents, one after another. At most 8.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "description": { "type": "string" },
                                "prompt": { "type": "string" },
                                "max_steps": { "type": "integer" },
                                "timeout_seconds": { "type": "integer" }
                            },
                            "required": ["prompt"]
                        }
                    }
                },
                "anyOf": [
                    { "required": ["prompt"] },
                    { "required": ["jobs"] }
                ]
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        parse_subagent_jobs(input).map_err(ToolError::InvalidInput)?;
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let jobs = parse_subagent_jobs(&input).map_err(ToolError::InvalidInput)?;
        let mut reports = Vec::with_capacity(jobs.len());
        let mut failures = 0usize;
        for job in jobs {
            let worker = self.open_worker(&job);
            let outcome = run_subagent(
                self.provider.as_ref(),
                &self.model,
                self.child_tools(),
                ctx.workspace.clone(),
                &job.prompt,
                clamp_steps(job.max_steps),
                clamp_timeout_seconds(job.timeout_seconds),
                ctx.cancel.clone(),
                None,
            )
            .await;
            if let Some(worker) = &worker {
                self.close_worker(worker, &outcome);
            }
            if outcome.is_err() || outcome.as_ref().is_ok_and(|report| report.truncated) {
                failures += 1;
            }
            reports.push(SubagentJobReport {
                description: job.description,
                outcome,
                worker_session: worker,
            });
        }

        let mut content = String::new();
        for report in &reports {
            content.push_str(&render_job_report(report));
            content.push('\n');
        }
        let metadata = json!({
            "jobs": reports
                .iter()
                .map(|job| match &job.outcome {
                    Ok(report) => json!({
                        "description": job.description,
                        "steps": report.steps,
                        "tool_calls": report.tool_calls,
                        "truncated": report.truncated,
                        "worker_session": job.worker_session.as_ref().map(|id| id.as_str()),
                    }),
                    Err(error) => json!({
                        "description": job.description,
                        "error": error,
                        "truncated": true,
                        "worker_session": job.worker_session.as_ref().map(|id| id.as_str()),
                    }),
                })
                .collect::<Vec<_>>(),
        });
        Ok(ToolOutput {
            content,
            is_error: failures > 0 && reports.len() == 1,
            metadata: Some(metadata),
        })
    }
}

/// Upper bound on how many sub-agents one `task` call may run at once.
pub const MAX_PARALLEL_TASKS: usize = 8;

/// One job in a parallel `task` call.
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentJob {
    /// Short label shown in progress events and in the report header.
    pub description: String,
    /// Complete instructions for the sub-agent.
    pub prompt: String,
    /// Raw step budget as requested by the model; clamped by [`clamp_steps`].
    pub max_steps: Option<u64>,
    /// Raw wall-clock budget as requested by the model; clamped by [`clamp_timeout_seconds`].
    pub timeout_seconds: Option<u64>,
}

/// What one parallel job produced, keyed by its position in the request.
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentJobReport {
    /// Short label of the job.
    pub description: String,
    /// The report, or the transport error that killed the run.
    pub outcome: Result<SubagentReport, String>,
    /// The persisted worker session holding this job's transcript, when one was recorded.
    pub worker_session: Option<crate::session::SessionId>,
}

/// Parses the `jobs` array of a `task` call, or synthesises a single job from
/// `prompt` when the model used the one-shot form.
///
/// Returns an error string suitable for handing back to the model.
pub fn parse_subagent_jobs(input: &Value) -> Result<Vec<SubagentJob>, String> {
    if let Some(jobs) = input.get("jobs") {
        let jobs = jobs
            .as_array()
            .ok_or_else(|| "`jobs` must be an array".to_string())?;
        if jobs.is_empty() {
            return Err("`jobs` must contain at least one job".to_string());
        }
        if jobs.len() > MAX_PARALLEL_TASKS {
            return Err(format!(
                "`jobs` carries {} entries but at most {MAX_PARALLEL_TASKS} sub-agents run at once",
                jobs.len()
            ));
        }
        let mut parsed = Vec::with_capacity(jobs.len());
        for (index, job) in jobs.iter().enumerate() {
            parsed.push(parse_one_job(job).map_err(|error| format!("jobs[{index}]: {error}"))?);
        }
        return Ok(parsed);
    }
    Ok(vec![parse_one_job(input)?])
}

fn parse_one_job(value: &Value) -> Result<SubagentJob, String> {
    let prompt = value
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|prompt| !prompt.is_empty())
        .ok_or_else(|| "`prompt` must be a non-empty string".to_string())?
        .to_string();
    if prompt.chars().count() > MAX_SUBAGENT_TASK_CHARS {
        return Err(format!(
            "`prompt` exceeds {MAX_SUBAGENT_TASK_CHARS} characters"
        ));
    }
    let description = value
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|description| !description.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| subagent_job_title(&prompt));
    Ok(SubagentJob {
        description,
        prompt,
        max_steps: value.get("max_steps").and_then(Value::as_u64),
        timeout_seconds: value.get("timeout_seconds").and_then(Value::as_u64),
    })
}

/// Renders one job entry into the text the main agent reads back.
pub fn render_job_report(report: &SubagentJobReport) -> String {
    let mut out = format!("### {}\n", report.description);
    match &report.outcome {
        Ok(report) => {
            if report.summary.trim().is_empty() {
                out.push_str("(the sub-agent produced no final answer)");
            } else {
                out.push_str(&report.summary);
            }
            out.push_str(&format!(
                "\n\n[{} steps, {} tool calls]\n",
                report.steps, report.tool_calls
            ));
            if report.truncated {
                out.push_str("[this sub-agent hit its budget before finishing]\n");
            }
        }
        Err(error) => {
            out.push_str(&format!("[the sub-agent failed: {error}]\n"));
        }
    }
    if let Some(worker) = &report.worker_session {
        out.push_str(&format!("[worker session {worker}]\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Provider that replays a fixed script of stream events per call.
    struct ScriptedProvider {
        script: std::sync::Mutex<std::collections::VecDeque<Vec<LlmStreamEvent>>>,
        prompts: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait]
    impl LlmProvider for ScriptedProvider {
        async fn stream(
            &self,
            request: LlmRequest,
            _cancel: CancellationToken,
            sink: mpsc::UnboundedSender<LlmStreamEvent>,
        ) -> Result<(), crate::error::LlmError> {
            if let Some(last) = request.messages.last() {
                self.prompts
                    .lock()
                    .expect("prompts")
                    .push(last.content.clone());
            }
            let events = self
                .script
                .lock()
                .expect("script")
                .pop_front()
                .unwrap_or_default();
            for event in events {
                let _ = sink.send(event);
            }
            Ok(())
        }
    }

    /// Minimal builtin set for the sub-agent loop: reading files proves that results
    /// are fed back without needing a write approval.
    fn test_registry() -> ToolRegistry {
        let mut registry = ToolRegistry::new();
        let mut builtins = quench_tools::builtin_tools();
        for tool in builtins.drain(..) {
            if tool.spec().name == "read_file" {
                registry.register(tool);
            }
        }
        registry
    }

    #[tokio::test]
    async fn a_sub_agent_runs_tools_and_reports_its_final_answer() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("note.txt"), "hello from the fixture").expect("fixture");
        let workspace = quench_tools::WorkspaceRoot::new(dir.path()).expect("workspace root");

        let call = crate::conversation::ToolCall {
            id: "call-1".to_string(),
            name: "read_file".to_string(),
            arguments: json!({ "path": "note.txt" }).to_string(),
        };
        let provider = Arc::new(ScriptedProvider {
            script: std::sync::Mutex::new(
                vec![
                    vec![
                        LlmStreamEvent::ToolCall(call),
                        LlmStreamEvent::Usage {
                            prompt_tokens: 10,
                            completion_tokens: 2,
                        },
                        LlmStreamEvent::Done,
                    ],
                    vec![
                        LlmStreamEvent::TextDelta(
                            "The note says: hello from the fixture".to_string(),
                        ),
                        LlmStreamEvent::Done,
                    ],
                ]
                .into(),
            ),
            prompts: std::sync::Mutex::new(Vec::new()),
        });

        let report = run_subagent(
            provider.as_ref(),
            "test-model",
            test_registry(),
            workspace,
            "Read note.txt and report its contents.",
            4,
            Duration::from_secs(30),
            CancellationToken::new(),
            None,
        )
        .await
        .expect("sub-agent run");

        assert_eq!(report.steps, 2);
        assert_eq!(report.tool_calls, 1);
        assert!(!report.truncated);
        assert_eq!(report.summary, "The note says: hello from the fixture");
        // The tool result must have been fed back to the model on the second call.
        let prompts = provider.prompts.lock().expect("prompts");
        assert_eq!(prompts.len(), 2);
        assert!(
            prompts[1].contains("hello from the fixture"),
            "tool output missing from follow-up prompt: {:?}",
            prompts[1]
        );
    }

    #[tokio::test]
    async fn a_sub_agent_that_never_stops_is_cut_off_at_its_step_budget() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("note.txt"), "loop fixture").expect("fixture");
        let workspace = quench_tools::WorkspaceRoot::new(dir.path()).expect("workspace root");
        let call = crate::conversation::ToolCall {
            id: "call-loop".to_string(),
            name: "read_file".to_string(),
            arguments: json!({ "path": "note.txt" }).to_string(),
        };
        let script: Vec<Vec<LlmStreamEvent>> = (0..8)
            .map(|_| vec![LlmStreamEvent::ToolCall(call.clone())])
            .collect();
        let provider = Arc::new(ScriptedProvider {
            script: std::sync::Mutex::new(script.into()),
            prompts: std::sync::Mutex::new(Vec::new()),
        });

        let report = run_subagent(
            provider.as_ref(),
            "test-model",
            test_registry(),
            workspace,
            "loop forever",
            2,
            Duration::from_secs(30),
            CancellationToken::new(),
            None,
        )
        .await
        .expect("sub-agent run");

        assert_eq!(report.tool_calls, 2, "one tool call per exhausted step");
        assert!(report.truncated, "budget exhaustion must be reported");
        assert_eq!(
            provider.prompts.lock().expect("prompts").len(),
            2,
            "the loop must stop calling the model once the budget is spent"
        );
    }

    #[test]
    fn steps_are_clamped_into_the_supported_range() {
        assert_eq!(clamp_steps(None), DEFAULT_SUBAGENT_STEPS);
        assert_eq!(clamp_steps(Some(0)), 1);
        assert_eq!(clamp_steps(Some(5)), 5);
        assert_eq!(clamp_steps(Some(9_999)), MAX_SUBAGENT_STEPS);
    }

    #[test]
    fn timeouts_are_clamped_into_the_supported_range() {
        assert_eq!(clamp_timeout_seconds(None), DEFAULT_SUBAGENT_TIMEOUT);
        assert_eq!(clamp_timeout_seconds(Some(0)), Duration::from_secs(1));
        assert_eq!(clamp_timeout_seconds(Some(60)), Duration::from_secs(60));
        assert_eq!(clamp_timeout_seconds(Some(u64::MAX)), MAX_SUBAGENT_TIMEOUT);
    }

    #[test]
    fn job_titles_come_from_the_first_non_empty_line() {
        assert_eq!(
            subagent_job_title("\n\nFix the parser\nmore"),
            "Fix the parser"
        );
        assert_eq!(subagent_job_title(""), "");
        let long = "x".repeat(200);
        let title = subagent_job_title(&long);
        assert_eq!(title.chars().count(), 81);
        assert!(title.ends_with('…'));
    }

    #[test]
    fn reports_are_truncated_with_an_explicit_note() {
        let short = clamp_report("done");
        assert_eq!(short, "done");
        let long = "y".repeat(MAX_SUBAGENT_REPORT_CHARS + 50);
        let cut = clamp_report(&long);
        assert!(cut.ends_with("[report truncated]"));
        assert!(cut.chars().count() < long.chars().count());
    }

    #[test]
    fn the_spec_advertises_the_bounded_budgets() {
        let tool = SubagentTool::new(
            Arc::new(
                crate::llm::OpenAiCompatibleProvider::new("http://127.0.0.1:1/v1", "k")
                    .expect("provider"),
            ),
            "test-model",
            ToolRegistry::new(),
        );
        let spec = tool.spec();
        assert_eq!(spec.name, TASK_TOOL_NAME);
        let properties = &spec.parameters_schema["properties"];
        assert!(properties.get("prompt").is_some());
        assert!(properties.get("max_steps").is_some());
        assert!(properties.get("timeout_seconds").is_some());
        // Fan-out: either a single `prompt` or a `jobs` array satisfies the schema.
        let jobs = properties.get("jobs").expect("jobs property");
        assert_eq!(jobs["items"]["required"], json!(["prompt"]));
        assert_eq!(
            spec.parameters_schema["anyOf"],
            json!([{ "required": ["prompt"] }, { "required": ["jobs"] }])
        );
    }

    #[tokio::test]
    async fn an_empty_prompt_is_rejected_before_any_work() {
        let tool = SubagentTool::new(
            Arc::new(
                crate::llm::OpenAiCompatibleProvider::new("http://127.0.0.1:1/v1", "k")
                    .expect("provider"),
            ),
            "test-model",
            ToolRegistry::new(),
        );
        let workspace =
            quench_tools::WorkspaceRoot::new(std::env::temp_dir()).expect("workspace root");
        let ctx = ToolContext {
            call_id: "call-1".to_string(),
            workspace,
            cancel: CancellationToken::new(),
            output_tx: None,
        };
        let error = tool.prepare(&json!({"prompt": "   "}), &ctx).await;
        assert!(error.is_err());
    }

    #[test]
    fn a_single_prompt_is_one_job() {
        let jobs = parse_subagent_jobs(&json!({"prompt": "fix the build"})).expect("jobs");
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].prompt, "fix the build");
        assert_eq!(jobs[0].description, "fix the build");
    }

    #[test]
    fn a_jobs_array_fans_out_in_order() {
        let jobs = parse_subagent_jobs(&json!({
            "jobs": [
                {"description": "lint", "prompt": "run clippy"},
                {"prompt": "run tests", "max_steps": 5}
            ]
        }))
        .expect("jobs");
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].description, "lint");
        assert_eq!(jobs[1].description, "run tests");
        assert_eq!(jobs[1].max_steps, Some(5));
    }

    #[test]
    fn an_empty_or_oversized_jobs_array_is_rejected() {
        let empty = parse_subagent_jobs(&json!({"jobs": []}));
        assert!(empty.is_err());
        let too_many = json!({
            "jobs": (0..=MAX_PARALLEL_TASKS)
                .map(|index| json!({"prompt": format!("job {index}")}))
                .collect::<Vec<_>>()
        });
        let error = parse_subagent_jobs(&too_many).expect_err("too many jobs");
        assert!(error.contains("at most"));
    }

    #[test]
    fn a_bad_job_reports_its_index() {
        let error = parse_subagent_jobs(&json!({
            "jobs": [{"prompt": "fine"}, {"prompt": ""}]
        }))
        .expect_err("bad job");
        assert!(error.starts_with("jobs[1]:"), "{error}");
    }

    #[test]
    fn a_job_report_names_the_job_and_its_budget() {
        let rendered = render_job_report(&SubagentJobReport {
            description: "lint".to_string(),
            outcome: Ok(SubagentReport {
                summary: "clippy is clean".to_string(),
                tool_calls: 2,
                steps: 3,
                truncated: false,
            }),
            worker_session: Some(crate::session::SessionId::new("s-worker-lint").expect("id")),
        });
        assert!(rendered.starts_with("### lint\n"));
        assert!(rendered.contains("clippy is clean"));
        assert!(rendered.contains("[3 steps, 2 tool calls]"));
    }

    #[test]
    fn a_failed_job_says_so_instead_of_looking_empty() {
        let rendered = render_job_report(&SubagentJobReport {
            description: "tests".to_string(),
            outcome: Err("connection reset".to_string()),
            worker_session: None,
        });
        assert!(rendered.contains("[the sub-agent failed: connection reset]"));
    }

    #[tokio::test]
    async fn a_task_call_leaves_a_readable_worker_session_behind() {
        use crate::session::{FileSessionStore, SessionStore};

        let dir = tempfile::tempdir().expect("temp dir");
        let store = Arc::new(FileSessionStore::open(dir.path().join("sessions")).expect("store"));
        let parent = crate::session::SessionMeta::new(
            crate::session::SessionId::generate(),
            "parent",
            dir.path(),
            "test-model",
        );
        store.save_meta(&parent).expect("parent meta");

        let workspace = quench_tools::WorkspaceRoot::new(dir.path()).expect("workspace root");
        let provider = Arc::new(ScriptedProvider {
            script: std::sync::Mutex::new(
                vec![vec![
                    LlmStreamEvent::TextDelta("all green".to_string()),
                    LlmStreamEvent::Done,
                ]]
                .into(),
            ),
            prompts: std::sync::Mutex::new(Vec::new()),
        });
        let tool = SubagentTool::new(provider, "test-model", test_registry())
            .with_workers(store.clone(), parent.clone());
        let ctx = ToolContext {
            call_id: "call-worker".to_string(),
            workspace,
            cancel: CancellationToken::new(),
            output_tx: None,
        };

        let preparation = tool
            .prepare(
                &json!({"description": "check the tests", "prompt": "say hi"}),
                &ctx,
            )
            .await
            .expect("prepare");
        let output = tool
            .execute(
                json!({"description": "check the tests", "prompt": "say hi"}),
                preparation,
                &ctx,
            )
            .await
            .expect("execute");
        assert!(
            output.content.contains("[worker session s-"),
            "{}",
            output.content
        );

        // The worker is a real session: it appears in the index with a parent link and
        // keeps both the prompt it was handed and the answer it produced.
        let workers: Vec<_> = store
            .list_sessions()
            .expect("index")
            .into_iter()
            .filter(|meta| meta.parent_session_id.as_ref() == Some(&parent.id))
            .collect();
        assert_eq!(workers.len(), 1, "one job must leave one worker session");
        let worker = &workers[0];
        assert_eq!(worker.title, "check the tests");

        let records = store.load_records(&worker.id).expect("records");
        assert!(
            format!("{records:?}").contains("say hi"),
            "prompt not recorded"
        );
        assert!(
            format!("{records:?}").contains("all green"),
            "answer not recorded"
        );
    }
}
