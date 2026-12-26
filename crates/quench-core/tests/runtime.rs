//! Black-box tests for the agent runtime: streaming, approvals, cancellation
//! and the `max_steps` guard, all driven through `UserCommand` / `AgentEvent`.
//!
//! The tests use a scripted `LlmProvider` mock (the LLM contract is the only
//! thing mocked) and exercise the real tools, diff staging and disk writes.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use quench_core::{
    AgentConfig, AgentEvent, AgentMode, AgentRuntime, AgentState, ApprovalDecision, ApprovalKind,
    LlmError, LlmProvider, LlmRequest, LlmStreamEvent, PermissionMode, ToolCall, UserCommand,
};
use quench_tools::ToolRegistry;
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

// ---------------------------------------------------------------------------
// Scripted mock provider
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ScriptedProvider {
    responses: Mutex<VecDeque<Vec<LlmStreamEvent>>>,
    requests: Mutex<Vec<Vec<String>>>,
    models: Mutex<Vec<String>>,
    image_counts: Mutex<Vec<usize>>,
    model_budget: Mutex<Vec<(Option<u32>, quench_core::ThinkingLevel)>>,
    stall: Mutex<bool>,
    output_limit_requests: Vec<usize>,
    stalled_requests: Vec<usize>,
    recovery_leases: Mutex<Vec<bool>>,
}

impl ScriptedProvider {
    fn new(responses: Vec<Vec<LlmStreamEvent>>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
            models: Mutex::new(Vec::new()),
            image_counts: Mutex::new(Vec::new()),
            model_budget: Mutex::new(Vec::new()),
            stall: Mutex::new(false),
            output_limit_requests: Vec::new(),
            stalled_requests: Vec::new(),
            recovery_leases: Mutex::new(Vec::new()),
        }
    }

    fn with_output_limit_requests(mut self, requests: Vec<usize>) -> Self {
        self.output_limit_requests = requests;
        self
    }

    fn with_stalled_requests(mut self, requests: Vec<usize>) -> Self {
        self.stalled_requests = requests;
        self
    }

    fn output_caps(&self) -> Vec<Option<u32>> {
        self.model_budget
            .lock()
            .unwrap()
            .iter()
            .map(|(cap, _)| *cap)
            .collect()
    }

    fn stall_forever(self) -> Self {
        *self.stall.lock().expect("lock") = true;
        self
    }

    fn requests(&self) -> Vec<Vec<String>> {
        self.requests.lock().expect("lock").clone()
    }

    fn models(&self) -> Vec<String> {
        self.models.lock().expect("lock").clone()
    }
}

#[async_trait]
impl LlmProvider for ScriptedProvider {
    async fn stream(
        &self,
        request: LlmRequest,
        cancel: CancellationToken,
        sink: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        let request_index = {
            let mut requests = self.requests.lock().expect("lock");
            requests.push(request.messages.iter().map(|m| m.content.clone()).collect());
            requests.len()
        };
        let output_limited = self.output_limit_requests.contains(&request_index);
        self.models
            .lock()
            .expect("lock")
            .push(request.model.clone());
        self.image_counts
            .lock()
            .expect("lock")
            .push(request.messages.iter().map(|m| m.images.len()).sum());
        self.model_budget
            .lock()
            .expect("lock")
            .push((request.max_output_tokens, request.thinking_level));
        self.recovery_leases
            .lock()
            .unwrap()
            .push(AgentRuntime::dynamic_output_recovery_active());
        if AgentRuntime::dynamic_output_recovery_active() {
            assert!(
                !tokio::spawn(async { AgentRuntime::dynamic_output_recovery_active() })
                    .await
                    .unwrap()
            );
        }
        if *self.stall.lock().expect("lock") || self.stalled_requests.contains(&request_index) {
            cancel.cancelled().await;
            return Err(LlmError::Cancelled);
        }

        let events = self
            .responses
            .lock()
            .expect("lock")
            .pop_front()
            .unwrap_or_else(|| vec![LlmStreamEvent::Done]);

        for event in events {
            if cancel.is_cancelled() {
                return Err(LlmError::Cancelled);
            }
            let done = matches!(event, LlmStreamEvent::Done);
            if sink.send(event).is_err() {
                return Ok(());
            }
            if done {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        if output_limited {
            Err(LlmError::OutputLimit)
        } else {
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

struct Harness {
    temp: TempDir,
    commands: mpsc::UnboundedSender<UserCommand>,
    events: mpsc::UnboundedReceiver<AgentEvent>,
    runtime: JoinHandle<Result<(), quench_core::CoreError>>,
}

impl Harness {
    fn start(provider: Arc<ScriptedProvider>, max_steps: usize) -> Self {
        Self::start_with(provider, |workspace| {
            AgentConfig::new(workspace)
                .with_api_key("sk-test")
                .with_model("mock-model")
                .with_max_steps(max_steps)
        })
    }

    fn start_tuned(provider: Arc<ScriptedProvider>, window: u32, ratio: f32) -> Self {
        Self::start_with(provider, |workspace| {
            AgentConfig::new(workspace)
                .with_api_key("sk-test")
                .with_model("mock-model")
                .with_max_steps(20)
                .with_context_window_tokens(window)
                .with_auto_compact_ratio(ratio)
        })
    }

    fn start_with(
        provider: Arc<ScriptedProvider>,
        build: impl FnOnce(&std::path::Path) -> AgentConfig,
    ) -> Self {
        Self::start_with_registry(provider, build, ToolRegistry::with_builtin())
    }
    fn start_with_registry(
        provider: Arc<ScriptedProvider>,
        build: impl FnOnce(&std::path::Path) -> AgentConfig,
        tools: ToolRegistry,
    ) -> Self {
        Self::start_with_dynamic(provider, build, tools, false)
    }

    fn start_dynamic(provider: Arc<ScriptedProvider>, max_steps: usize) -> Self {
        Self::start_with_dynamic(
            provider,
            |workspace| {
                AgentConfig::new(workspace)
                    .with_model("mock-model")
                    .with_max_steps(max_steps)
                    .with_context_window_tokens(131_072)
            },
            ToolRegistry::with_builtin(),
            true,
        )
    }

    fn start_with_dynamic(
        provider: Arc<ScriptedProvider>,
        build: impl FnOnce(&std::path::Path) -> AgentConfig,
        tools: ToolRegistry,
        dynamic: bool,
    ) -> Self {
        let temp = TempDir::new().expect("temp dir");
        let config = build(temp.path());
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let runtime = AgentRuntime::new(config, tools, provider.clone(), cmd_rx, event_tx);
        let runtime = if dynamic {
            runtime.with_dynamic_output_cap(8192, 16384).unwrap()
        } else {
            runtime
        };
        let runtime = tokio::spawn(runtime.run());
        Self {
            temp,
            commands: cmd_tx,
            events: event_rx,
            runtime,
        }
    }

    fn send(&self, command: UserCommand) {
        self.commands
            .send(command)
            .expect("runtime command channel");
    }

    fn path(&self, relative: &str) -> std::path::PathBuf {
        self.temp.path().join(relative)
    }

    async fn until<F>(&mut self, timeout: Duration, mut stop: F) -> Vec<AgentEvent>
    where
        F: FnMut(&AgentEvent) -> bool,
    {
        let deadline = Instant::now() + timeout;
        let mut seen = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out while waiting for events; saw {seen:#?}"
            );
            match tokio::time::timeout(remaining, self.events.recv()).await {
                Ok(Some(event)) => {
                    let finished = stop(&event);
                    seen.push(event);
                    if finished {
                        return seen;
                    }
                }
                Ok(None) => panic!("runtime event channel closed; saw {seen:#?}"),
                Err(_) => panic!("timed out while waiting for events; saw {seen:#?}"),
            }
        }
    }

    async fn wait_for_state(&mut self, state: AgentState) -> Vec<AgentEvent> {
        self.until(
            Duration::from_secs(5),
            |event| matches!(event, AgentEvent::StateChanged { state: seen } if *seen == state),
        )
        .await
    }

    async fn shutdown(mut self) {
        let _ = self.commands.send(UserCommand::Shutdown);
        let _ = tokio::time::timeout(Duration::from_secs(5), &mut self.runtime).await;
    }
}

fn text_response(text: &str) -> Vec<LlmStreamEvent> {
    vec![
        LlmStreamEvent::TextDelta(text.to_string()),
        LlmStreamEvent::Usage {
            prompt_tokens: 11,
            completion_tokens: 7,
        },
        LlmStreamEvent::Done,
    ]
}

/// A response that reports no usage, so the runtime keeps estimating the budget from the text.
fn unmeasured_text_response(text: &str) -> Vec<LlmStreamEvent> {
    vec![
        LlmStreamEvent::TextDelta(text.to_string()),
        LlmStreamEvent::Done,
    ]
}

fn tool_call_response(call: ToolCall) -> Vec<LlmStreamEvent> {
    vec![LlmStreamEvent::ToolCall(call), LlmStreamEvent::Done]
}

#[path = "fixtures/parallel_dispatch.rs"]
mod parallel_dispatch;
#[path = "fixtures/web_recovery.rs"]
mod web_recovery;

fn write_file_call(arguments: serde_json::Value) -> ToolCall {
    ToolCall::new("call_write", "write_file", arguments.to_string())
}

fn diff_of(event: &AgentEvent) -> Option<&quench_core::ApprovalRequest> {
    match event {
        AgentEvent::ApprovalPending { request } => Some(request),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn streams_text_usage_and_completes_the_turn() {
    let provider = Arc::new(ScriptedProvider::new(vec![vec![
        LlmStreamEvent::TextDelta("Hello".to_string()),
        LlmStreamEvent::TextDelta(", world".to_string()),
        LlmStreamEvent::Usage {
            prompt_tokens: 3,
            completion_tokens: 2,
        },
        LlmStreamEvent::Done,
    ]]));
    let mut harness = Harness::start(provider, 20);

    harness.send(UserCommand::SendMessage {
        content: "say hello".to_string(),
        images: Vec::new(),
    });
    let events = harness
        .until(Duration::from_secs(5), |event| {
            matches!(event, AgentEvent::TurnCompleted { .. })
        })
        .await;

    let mut text = String::new();
    let mut saw_usage = false;
    let mut final_text = None;
    let turn_id = 1;
    for event in &events {
        match event {
            AgentEvent::TextDelta { turn_id: id, delta } => {
                assert_eq!(*id, turn_id);
                text.push_str(delta);
            }
            AgentEvent::UsageUpdated {
                turn_id: id,
                prompt_tokens,
                completion_tokens,
            } => {
                assert_eq!(*id, turn_id);
                assert_eq!((*prompt_tokens, *completion_tokens), (3, 2));
                saw_usage = true;
            }
            AgentEvent::TurnCompleted {
                turn_id: id,
                final_text: text,
            } => {
                assert_eq!(*id, turn_id);
                final_text = Some(text.clone());
            }
            AgentEvent::StateChanged { .. } | AgentEvent::TurnMetrics { .. } => {}
            other => panic!("unexpected event: {other:?}"),
        }
    }
    assert_eq!(text, "Hello, world");
    assert!(saw_usage, "usage must be forwarded");
    assert_eq!(final_text.as_deref(), Some("Hello, world"));

    let idle = harness.wait_for_state(AgentState::Idle).await;
    assert!(matches!(
        idle.last(),
        Some(AgentEvent::StateChanged {
            state: AgentState::Idle
        })
    ));
    harness.shutdown().await;
}

#[tokio::test]
async fn diff_approval_lands_on_disk_and_the_turn_finishes() {
    let target = "notes/created.txt";
    let provider = Arc::new(ScriptedProvider::new(vec![
        tool_call_response(write_file_call(json!({
            "path": target,
            "content": "created by quench\n",
        }))),
        text_response("all done"),
    ]));
    let mut harness = Harness::start(provider.clone(), 20);

    harness.send(UserCommand::SendMessage {
        content: "write the file".to_string(),
        images: Vec::new(),
    });
    let events = harness
        .until(Duration::from_secs(5), |event| diff_of(event).is_some())
        .await;
    let approval = events
        .iter()
        .find_map(diff_of)
        .expect("a diff approval should be requested");
    let call_id = approval.call_id.clone();
    match &approval.kind {
        ApprovalKind::Diff { tool_name, preview } => {
            assert_eq!(tool_name, "write_file");
            assert_eq!(preview.display_path, target);
            assert!(preview.base_sha256.is_none());
            assert!(preview.unified_diff.contains("+created by quench"));
        }
        other => panic!("expected a diff approval, got {other:?}"),
    }
    assert!(
        !harness.path(target).exists(),
        "the file must not exist before approval"
    );

    harness.send(UserCommand::RespondApproval {
        call_id: call_id.clone(),
        decision: ApprovalDecision::Approve,
    });
    let events = harness
        .until(Duration::from_secs(5), |event| {
            matches!(event, AgentEvent::TurnCompleted { .. })
        })
        .await;

    assert_eq!(
        std::fs::read_to_string(harness.path(target)).expect("written file"),
        "created by quench\n"
    );
    let finished = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolCallFinished {
                call_id: id,
                is_error,
                ..
            } if *id == call_id => Some(*is_error),
            _ => None,
        })
        .expect("the tool call should finish");
    assert!(!finished, "the write must succeed");

    let requests = provider.requests();
    assert_eq!(requests.len(), 2, "the model is asked twice");
    assert!(
        requests[1]
            .iter()
            .any(|message| message.contains("created by quench") || message.contains("Wrote")),
        "the tool output must be fed back: {:#?}",
        requests[1]
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn rejected_diff_keeps_disk_untouched_and_reports_the_reason() {
    let target = "rejected.txt";
    let provider = Arc::new(ScriptedProvider::new(vec![
        tool_call_response(write_file_call(json!({
            "path": target,
            "content": "should not exist\n",
        }))),
        text_response("understood"),
    ]));
    let mut harness = Harness::start(provider.clone(), 20);

    harness.send(UserCommand::SendMessage {
        content: "write the file".to_string(),
        images: Vec::new(),
    });
    let events = harness
        .until(Duration::from_secs(5), |event| diff_of(event).is_some())
        .await;
    let approval = events
        .iter()
        .find_map(diff_of)
        .expect("a diff approval should be requested");

    harness.send(UserCommand::RespondApproval {
        call_id: approval.call_id.clone(),
        decision: ApprovalDecision::Reject {
            reason: Some("not this file".to_string()),
        },
    });
    let events = harness
        .until(Duration::from_secs(5), |event| {
            matches!(event, AgentEvent::TurnCompleted { .. })
        })
        .await;

    assert!(
        !harness.path(target).exists(),
        "a rejected diff must never touch the disk"
    );
    let execution = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolCallFinished {
                is_error, output, ..
            } => Some((*is_error, output.clone())),
            _ => None,
        })
        .expect("the tool call should finish");
    assert!(execution.0, "the rejected call is reported as an error");
    assert!(
        execution.1.contains("not this file"),
        "the rejection reason must be visible: {}",
        execution.1
    );

    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1]
            .iter()
            .any(|message| message.contains("not this file")),
        "the rejection reason must be sent back to the model: {:#?}",
        requests[1]
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn cancelling_a_pending_approval_returns_to_idle_within_two_seconds() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        tool_call_response(write_file_call(json!({
            "path": "cancel.txt",
            "content": "nope\n",
        }))),
        text_response("unreachable"),
    ]));
    let mut harness = Harness::start(provider, 20);

    harness.send(UserCommand::SendMessage {
        content: "write the file".to_string(),
        images: Vec::new(),
    });
    harness
        .until(Duration::from_secs(5), |event| diff_of(event).is_some())
        .await;
    harness.wait_for_state(AgentState::AwaitingApproval).await;

    let started = Instant::now();
    harness.send(UserCommand::CancelCurrentTurn);
    harness
        .until(Duration::from_secs(2), |event| {
            matches!(event, AgentEvent::TurnCancelled { .. })
        })
        .await;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancelling a pending approval took {:?}",
        started.elapsed()
    );
    harness.wait_for_state(AgentState::Idle).await;
    assert!(
        !harness.path("cancel.txt").exists(),
        "an aborted approval must not write"
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn cancelling_a_stalled_llm_stream_returns_to_idle_within_two_seconds() {
    let provider = Arc::new(ScriptedProvider::new(Vec::new()).stall_forever());
    let mut harness = Harness::start(provider, 20);

    harness.send(UserCommand::SendMessage {
        content: "think about it".to_string(),
        images: Vec::new(),
    });
    harness.wait_for_state(AgentState::Thinking).await;

    let started = Instant::now();
    harness.send(UserCommand::CancelCurrentTurn);
    harness
        .until(Duration::from_secs(2), |event| {
            matches!(event, AgentEvent::TurnCancelled { .. })
        })
        .await;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancelling a stalled llm stream took {:?}",
        started.elapsed()
    );
    harness.wait_for_state(AgentState::Idle).await;
    harness.shutdown().await;
}

#[tokio::test]
async fn max_steps_stops_a_runaway_tool_loop() {
    let call = ToolCall::new(
        "call_read",
        "read_file",
        json!({"path": "Cargo.toml", "end_line": 1}).to_string(),
    );
    let provider = Arc::new(ScriptedProvider::new(vec![
        tool_call_response(call.clone()),
        tool_call_response(call.clone()),
        tool_call_response(call.clone()),
        tool_call_response(call.clone()),
    ]));
    let mut harness = Harness::start(provider.clone(), 3);

    harness.send(UserCommand::SendMessage {
        content: "loop forever".to_string(),
        images: Vec::new(),
    });
    let events = harness
        .until(Duration::from_secs(10), |event| {
            matches!(event, AgentEvent::Error { .. })
        })
        .await;

    let message = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::Error { message, .. } => Some(message.clone()),
            _ => None,
        })
        .expect("an error is reported");
    assert!(
        message.contains("maximum") && message.contains('3'),
        "the max_steps error must explain the limit: {message}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::TurnCompleted { .. })),
        "a runaway loop must not complete the turn"
    );
    harness.wait_for_state(AgentState::Idle).await;
    harness.shutdown().await;
}

#[tokio::test]
async fn cancelling_a_long_running_tool_returns_to_idle_within_two_seconds() {
    let command = if cfg!(windows) {
        "Start-Sleep -Seconds 20"
    } else {
        "sleep 20"
    };
    let call = ToolCall::new(
        "call_exec",
        "run_command",
        json!({ "command": command, "timeout_ms": 60_000 }).to_string(),
    );
    let provider = Arc::new(ScriptedProvider::new(vec![
        tool_call_response(call),
        text_response("unreachable"),
    ]));
    let mut harness = Harness::start(provider, 20);

    harness.send(UserCommand::SendMessage {
        content: "run something slow".to_string(),
        images: Vec::new(),
    });
    let events = harness
        .until(Duration::from_secs(5), |event| {
            matches!(event, AgentEvent::ApprovalPending { .. })
        })
        .await;
    let call_id = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ApprovalPending { request } => match &request.kind {
                ApprovalKind::ToolExecution { tool_name, .. } => {
                    assert_eq!(tool_name, "run_command");
                    Some(request.call_id.clone())
                }
                other => panic!("expected an execution approval, got {other:?}"),
            },
            _ => None,
        })
        .expect("run_command must ask for execution approval");

    harness.send(UserCommand::RespondApproval {
        call_id,
        decision: ApprovalDecision::Approve,
    });
    harness.wait_for_state(AgentState::ExecutingTool).await;

    let started = Instant::now();
    harness.send(UserCommand::CancelCurrentTurn);
    harness
        .until(Duration::from_secs(2), |event| {
            matches!(event, AgentEvent::TurnCancelled { .. })
        })
        .await;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancelling a long running tool took {:?}",
        started.elapsed()
    );
    harness.wait_for_state(AgentState::Idle).await;
    harness.shutdown().await;
}

#[tokio::test]
async fn shell_runtime_delivers_final_output_before_tool_finished() {
    let command = if cfg!(windows) {
        "[Console]::Write('last-byte')"
    } else {
        "printf last-byte"
    };
    let call = ToolCall::new(
        "shell_order",
        "run_command",
        json!({"command": command}).to_string(),
    );
    let mut harness = Harness::start_with(
        Arc::new(ScriptedProvider::new(vec![
            tool_call_response(call),
            text_response("done"),
        ])),
        |p| {
            AgentConfig::new(p)
                .with_api_key("sk-test")
                .with_permission_mode(PermissionMode::Auto)
        },
    );
    harness.send(UserCommand::SendMessage {
        content: "test ordering".into(),
        images: vec![],
    });
    let events = harness
        .until(Duration::from_secs(10), |e| {
            matches!(e, AgentEvent::TurnCompleted { .. })
        })
        .await;
    let chunk = events.iter().position(|e|matches!(e,AgentEvent::CommandOutput{call_id,chunk,..} if call_id=="shell_order" && chunk=="last-byte")).unwrap();
    let finish = events
        .iter()
        .position(
            |e| matches!(e,AgentEvent::ToolCallFinished{call_id,..} if call_id=="shell_order"),
        )
        .unwrap();
    assert!(
        chunk < finish,
        "final bytes must precede their completion event"
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn shell_runtime_cancellation_reaps_a_running_descendant() {
    #[cfg(windows)]
    let command = "Start-Process -WindowStyle Hidden -FilePath $env:ComSpec -ArgumentList '/d','/c','child.cmd'; while (-not (Test-Path 'child.ready')) { Start-Sleep -Milliseconds 20 }; [Console]::Write('ready'); Start-Sleep -Seconds 12";
    #[cfg(not(windows))]
    let command = "(printf yes > child.ready; sleep 2; printf escaped > child.finished) & while [ ! -f child.ready ]; do sleep 0.02; done; printf ready; sleep 12";
    let call = ToolCall::new(
        "shell_tree",
        "run_command",
        json!({"command":command}).to_string(),
    );
    let mut harness = Harness::start_with(
        Arc::new(ScriptedProvider::new(vec![tool_call_response(call)])),
        |p| {
            AgentConfig::new(p)
                .with_api_key("sk-test")
                .with_permission_mode(PermissionMode::Auto)
        },
    );
    #[cfg(windows)]
    std::fs::write(harness.path("child.cmd"), "@echo off\r\necho yes>child.ready\r\npowershell.exe -NoProfile -NonInteractive -Command Start-Sleep -Seconds 2\r\necho escaped>child.finished\r\n").unwrap();
    harness.send(UserCommand::SendMessage {
        content: "test cancellation".into(),
        images: vec![],
    });
    harness.until(Duration::from_secs(10), |e| matches!(e,AgentEvent::CommandOutput{call_id,chunk,..} if call_id=="shell_tree" && chunk.contains("ready"))).await;
    assert!(harness.path("child.ready").is_file());
    let started = Instant::now();
    harness.send(UserCommand::CancelCurrentTurn);
    harness
        .until(Duration::from_secs(2), |e| {
            matches!(e, AgentEvent::TurnCancelled { .. })
        })
        .await;
    let cancelled = started.elapsed();
    harness.wait_for_state(AgentState::Idle).await;
    tokio::time::sleep(Duration::from_millis(2700)).await;
    assert!(
        !harness.path("child.finished").exists(),
        "cancel dropped the shell without reaping the descendant"
    );
    eprintln!("runtime cancelled tree in {cancelled:?}");
    harness.shutdown().await;
}

#[tokio::test]
async fn retries_transient_empty_response_after_tool_call() {
    let call = ToolCall::new(
        "call_read",
        "read_file",
        json!({ "path": "notes/todo.txt" }).to_string(),
    );
    let provider = Arc::new(ScriptedProvider::new(vec![
        tool_call_response(call),
        vec![LlmStreamEvent::Done],
        text_response("the todo list says: buy milk"),
    ]));
    let mut harness = Harness::start(provider.clone(), 20);
    std::fs::create_dir_all(harness.path("notes")).expect("create notes dir");
    std::fs::write(harness.path("notes/todo.txt"), "buy milk\n").expect("write fixture");

    harness.send(UserCommand::SendMessage {
        content: "read the todo list".to_string(),
        images: Vec::new(),
    });
    let events = harness
        .until(Duration::from_secs(5), |event| {
            matches!(
                event,
                AgentEvent::TurnCompleted { .. } | AgentEvent::Error { .. }
            )
        })
        .await;

    let final_text = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::TurnCompleted { final_text, .. } => Some(final_text.clone()),
            AgentEvent::Error { message, .. } => {
                panic!("the turn must not fail after a transient empty response: {message}")
            }
            _ => None,
        })
        .expect("the turn must complete");
    assert_eq!(
        final_text, "the todo list says: buy milk",
        "the retried step must deliver the final answer instead of an empty string"
    );

    let requests = provider.requests();
    assert_eq!(
        requests.len(),
        3,
        "the empty response must trigger exactly one retry: {requests:#?}"
    );
    assert_eq!(
        requests[2].len(),
        requests[1].len(),
        "an empty assistant message must not be appended to the conversation: {requests:#?}"
    );
    assert!(
        requests[2]
            .iter()
            .any(|message| message.contains("buy milk")),
        "the tool output must stay in the retried request: {:#?}",
        requests[2]
    );
    assert_ne!(
        requests[1][0], requests[2][0],
        "recovery must change strategy"
    );
    assert!(requests[2][0].contains("exactly one small tool call"));

    harness.wait_for_state(AgentState::Idle).await;
    harness.shutdown().await;
}

#[tokio::test]
async fn exhausted_empty_responses_interrupt_without_false_completion() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        vec![
            LlmStreamEvent::ReasoningDelta("unfinished reasoning".into()),
            LlmStreamEvent::Done,
        ],
        vec![LlmStreamEvent::Done],
        vec![LlmStreamEvent::TextDelta("  ".into()), LlmStreamEvent::Done],
        vec![LlmStreamEvent::Done],
        vec![LlmStreamEvent::TextDelta(" ".into()), LlmStreamEvent::Done],
        text_response("resumed from checkpoint"),
    ]));
    let mut harness = Harness::start(provider.clone(), 20);
    harness.send(UserCommand::SendMessage {
        content: "original task".into(),
        images: vec![],
    });
    let events = harness
        .until(Duration::from_secs(5), |e| {
            matches!(
                e,
                AgentEvent::TurnCompleted { .. } | AgentEvent::Error { .. }
            )
        })
        .await;
    assert!(events.iter().any(|e| matches!(
        e, AgentEvent::ModelInterrupted { partial_text, had_reasoning: true, exhausted: true, .. }
            if partial_text.is_empty()
    )));
    assert!(events.iter().any(
        |e| matches!(e, AgentEvent::Error { message, .. } if message.contains("recovery exhausted"))
    ));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::TurnCompleted { .. }))
    );
    let requests = provider.requests();
    assert_eq!(requests.len(), 5);
    assert_ne!(requests[0][0], requests[1][0]);
    assert_ne!(requests[1][0], requests[2][0]);
    assert_eq!(requests[0].len(), requests[4].len());
    harness.wait_for_state(AgentState::Idle).await;

    harness.send(UserCommand::SendMessage {
        content: "continue".into(),
        images: vec![],
    });
    let resumed = harness
        .until(Duration::from_secs(5), |e| {
            matches!(
                e,
                AgentEvent::TurnCompleted { .. } | AgentEvent::Error { .. }
            )
        })
        .await;
    assert!(resumed.iter().any(|e| matches!(e, AgentEvent::TurnCompleted { final_text, .. } if final_text == "resumed from checkpoint")));
    let requests = provider.requests();
    assert_eq!(requests.len(), 6);
    assert!(requests[5].iter().any(|m| m == "original task"));
    assert!(!requests[5][0].contains("Current-step recovery attempt"));
    harness.wait_for_state(AgentState::Idle).await;
    harness.shutdown().await;
}

#[tokio::test]
async fn recovery_consumes_step_budget_and_keeps_committed_tool_result() {
    let call = ToolCall::new(
        "already_read",
        "read_file",
        json!({"path":"note.txt"}).to_string(),
    );
    let provider = Arc::new(ScriptedProvider::new(vec![
        tool_call_response(call),
        vec![LlmStreamEvent::Done],
        text_response("continued"),
    ]));
    let mut harness = Harness::start(provider.clone(), 2);
    std::fs::write(harness.path("note.txt"), "verified note").unwrap();
    harness.send(UserCommand::SendMessage {
        content: "read then answer".into(),
        images: vec![],
    });
    let events = harness
        .until(Duration::from_secs(5), |e| {
            matches!(
                e,
                AgentEvent::TurnCompleted { .. } | AgentEvent::Error { .. }
            )
        })
        .await;
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::ModelInterrupted {
            exhausted: true,
            ..
        }
    )));
    assert!(events.iter().any(
        |e| matches!(e, AgentEvent::Error { message, .. } if message.contains("maximum of 2 steps"))
    ));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::TurnCompleted { .. }))
    );
    assert_eq!(
        provider.requests().len(),
        2,
        "exhausted turn must not request a third response"
    );
    assert_eq!(events.iter().filter(|e| matches!(e, AgentEvent::ToolCallFinished { call_id, .. } if call_id == "already_read")).count(), 1);
    harness.wait_for_state(AgentState::Idle).await;

    harness.send(UserCommand::SendMessage {
        content: "continue from the read result".into(),
        images: vec![],
    });
    let resumed = harness
        .until(Duration::from_secs(5), |e| {
            matches!(
                e,
                AgentEvent::TurnCompleted { .. } | AgentEvent::Error { .. }
            )
        })
        .await;
    assert!(resumed.iter().any(
        |e| matches!(e, AgentEvent::TurnCompleted { final_text, .. } if final_text == "continued")
    ));
    assert!(
        provider.requests()[2]
            .iter()
            .any(|m| m.contains("verified note"))
    );
    assert!(!resumed.iter().any(
        |e| matches!(e, AgentEvent::ToolCallRequested { call_id, .. } if call_id == "already_read")
    ));
    harness.wait_for_state(AgentState::Idle).await;
    harness.shutdown().await;
}

#[tokio::test]
async fn reasoning_only_output_limit_retries_with_smaller_strategy_and_counts_usage() {
    let call = ToolCall::new(
        "read_before_limit",
        "read_file",
        json!({"path":"note.txt"}).to_string(),
    );
    let provider = Arc::new(
        ScriptedProvider::new(vec![
            tool_call_response(call),
            vec![
                LlmStreamEvent::ReasoningDelta("capped reasoning".into()),
                LlmStreamEvent::Usage {
                    prompt_tokens: 101,
                    completion_tokens: 8192,
                },
            ],
            text_response("small successful answer"),
        ])
        .with_output_limit_requests(vec![2]),
    );
    let mut harness = Harness::start(provider.clone(), 3);
    std::fs::write(harness.path("note.txt"), "verified note").unwrap();
    harness.send(UserCommand::SendMessage {
        content: "read and answer".into(),
        images: vec![],
    });
    let events = harness
        .until(Duration::from_secs(5), |e| {
            matches!(
                e,
                AgentEvent::TurnCompleted { .. } | AgentEvent::Error { .. }
            )
        })
        .await;
    assert!(events.iter().any(|e| matches!(e, AgentEvent::TurnCompleted { final_text, .. } if final_text == "small successful answer")));
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(
                e,
                AgentEvent::UsageUpdated {
                    prompt_tokens: 101,
                    completion_tokens: 8192,
                    ..
                }
            ))
            .count(),
        1
    );
    assert_eq!(events.iter().filter(|e| matches!(e, AgentEvent::ToolCallFinished { call_id, .. } if call_id == "read_before_limit")).count(), 1);
    let requests = provider.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1].len(), requests[2].len());
    assert_ne!(requests[1][0], requests[2][0]);
    assert!(requests[2][0].contains("output token limit"));
    assert!(requests[2].iter().any(|m| m.contains("verified note")));
    assert!(!requests[2].iter().any(|m| m.contains("capped reasoning")));
    harness.wait_for_state(AgentState::Idle).await;
    harness.shutdown().await;
}

#[tokio::test]
async fn output_limit_after_visible_text_interrupts_without_regenerating_prefix() {
    let provider = Arc::new(
        ScriptedProvider::new(vec![
            vec![LlmStreamEvent::TextDelta("visible partial answer".into())],
            text_response("continuation"),
        ])
        .with_output_limit_requests(vec![1]),
    );
    let mut harness = Harness::start(provider.clone(), 10);
    harness.send(UserCommand::SendMessage {
        content: "long answer".into(),
        images: vec![],
    });
    let events = harness
        .until(Duration::from_secs(5), |e| {
            matches!(
                e,
                AgentEvent::TurnCompleted { .. } | AgentEvent::Error { .. }
            )
        })
        .await;
    assert!(events.iter().any(|e| matches!(e, AgentEvent::ModelInterrupted { partial_text, exhausted: false, .. } if partial_text == "visible partial answer")));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::TurnCompleted { .. }))
    );
    assert_eq!(provider.requests().len(), 1);
    harness.wait_for_state(AgentState::Idle).await;
    harness.send(UserCommand::SendMessage {
        content: "continue the answer".into(),
        images: vec![],
    });
    let resumed = harness
        .until(Duration::from_secs(5), |e| {
            matches!(
                e,
                AgentEvent::TurnCompleted { .. } | AgentEvent::Error { .. }
            )
        })
        .await;
    assert!(resumed.iter().any(|e| matches!(e, AgentEvent::TurnCompleted { final_text, .. } if final_text == "continuation")));
    assert!(
        provider.requests()[1]
            .iter()
            .any(|m| m == "visible partial answer")
    );
    harness.wait_for_state(AgentState::Idle).await;
    harness.shutdown().await;
}

#[tokio::test]
async fn dynamic_output_cap_uses_one_high_request_across_multiple_tool_batches() {
    let read = |id| {
        tool_call_response(ToolCall::new(
            id,
            "read_file",
            json!({"path":"note.txt"}).to_string(),
        ))
    };
    let provider = Arc::new(
        ScriptedProvider::new(vec![
            read("first"),
            vec![LlmStreamEvent::ReasoningDelta("capped".into())],
            read("second"),
            vec![LlmStreamEvent::ReasoningDelta("capped again".into())],
            text_response("finished"),
        ])
        .with_output_limit_requests(vec![2, 4]),
    );
    let mut harness = Harness::start_dynamic(provider.clone(), 6);
    std::fs::write(harness.path("note.txt"), "verified note").unwrap();
    harness.send(UserCommand::SendMessage {
        content: "read and answer".into(),
        images: vec![],
    });
    let events = harness
        .until(Duration::from_secs(5), |e| {
            matches!(
                e,
                AgentEvent::TurnCompleted { .. } | AgentEvent::Error { .. }
            )
        })
        .await;
    assert!(events.iter().any(
        |e| matches!(e, AgentEvent::TurnCompleted { final_text, .. } if final_text == "finished")
    ));
    assert_eq!(
        provider.output_caps(),
        vec![Some(8192), Some(8192), Some(16384), Some(8192), Some(8192)]
    );
    assert_eq!(
        *provider.recovery_leases.lock().unwrap(),
        vec![false, false, true, false, false]
    );
    for id in ["first", "second"] {
        assert_eq!(
            events
                .iter()
                .filter(
                    |e| matches!(e, AgentEvent::ToolCallFinished { call_id, .. } if call_id == id)
                )
                .count(),
            1
        );
    }
    assert!(
        provider.requests()[2]
            .iter()
            .any(|m| m.contains("verified note"))
    );
    harness.wait_for_state(AgentState::Idle).await;
    harness.shutdown().await;
}

#[tokio::test]
async fn dynamic_output_cap_never_dispatches_incomplete_batch_and_exhausts() {
    let unsafe_call = write_file_call(json!({"path":"never.txt","content":"unsafe"}));
    let provider = Arc::new(
        ScriptedProvider::new(vec![
            vec![LlmStreamEvent::ToolCall(unsafe_call)],
            vec![LlmStreamEvent::ReasoningDelta("capped high".into())],
            vec![LlmStreamEvent::ReasoningDelta("capped low".into())],
            vec![LlmStreamEvent::ReasoningDelta("capped low".into())],
            vec![LlmStreamEvent::ReasoningDelta("capped low".into())],
        ])
        .with_output_limit_requests(vec![1, 2, 3, 4, 5]),
    );
    let mut harness = Harness::start_dynamic(provider.clone(), 10);
    harness.send(UserCommand::SendMessage {
        content: "write file".into(),
        images: vec![],
    });
    let events = harness
        .until(Duration::from_secs(5), |e| {
            matches!(
                e,
                AgentEvent::TurnCompleted { .. } | AgentEvent::Error { .. }
            )
        })
        .await;
    assert_eq!(
        provider.output_caps(),
        vec![Some(8192), Some(16384), Some(8192), Some(8192), Some(8192)]
    );
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::ModelInterrupted {
            exhausted: true,
            ..
        }
    )));
    assert!(!events.iter().any(|e| matches!(
        e,
        AgentEvent::TurnCompleted { .. }
            | AgentEvent::ApprovalPending { .. }
            | AgentEvent::ToolCallFinished { .. }
    )));
    assert!(!harness.path("never.txt").exists());
    harness.wait_for_state(AgentState::Idle).await;
    harness.shutdown().await;
}

#[tokio::test]
async fn dynamic_output_cap_does_not_grant_approval_and_cancel_stops_high_request() {
    let provider = Arc::new(
        ScriptedProvider::new(vec![
            vec![LlmStreamEvent::ReasoningDelta("capped".into())],
            tool_call_response(write_file_call(
                json!({"path":"rejected.txt","content":"never"}),
            )),
            text_response("understood"),
        ])
        .with_output_limit_requests(vec![1]),
    );
    let mut harness = Harness::start_dynamic(provider.clone(), 6);
    harness.send(UserCommand::SendMessage {
        content: "write file".into(),
        images: vec![],
    });
    let events = harness
        .until(Duration::from_secs(5), |e| diff_of(e).is_some())
        .await;
    let call_id = events.iter().find_map(diff_of).unwrap().call_id.clone();
    assert_eq!(provider.output_caps(), vec![Some(8192), Some(16384)]);
    assert!(!harness.path("rejected.txt").exists());
    harness.send(UserCommand::RespondApproval {
        call_id,
        decision: ApprovalDecision::Reject {
            reason: Some("no".into()),
        },
    });
    harness
        .until(Duration::from_secs(5), |e| {
            matches!(e, AgentEvent::TurnCompleted { .. })
        })
        .await;
    assert_eq!(
        provider.output_caps(),
        vec![Some(8192), Some(16384), Some(8192)]
    );
    assert!(!harness.path("rejected.txt").exists());
    harness.wait_for_state(AgentState::Idle).await;
    harness.shutdown().await;

    let provider = Arc::new(
        ScriptedProvider::new(vec![vec![LlmStreamEvent::ReasoningDelta("capped".into())]])
            .with_output_limit_requests(vec![1])
            .with_stalled_requests(vec![2]),
    );
    let mut harness = Harness::start_dynamic(provider.clone(), 6);
    harness.send(UserCommand::SendMessage {
        content: "think".into(),
        images: vec![],
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while provider.output_caps().len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    harness.send(UserCommand::CancelCurrentTurn);
    let events = harness
        .until(Duration::from_secs(5), |e| {
            matches!(
                e,
                AgentEvent::TurnCancelled { .. } | AgentEvent::TurnCompleted { .. }
            )
        })
        .await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::TurnCancelled { .. }))
    );
    assert_eq!(provider.output_caps(), vec![Some(8192), Some(16384)]);
    harness.wait_for_state(AgentState::Idle).await;
    harness.shutdown().await;
}

#[tokio::test]
async fn retrying_events_are_forwarded_to_the_agent_event_stream() {
    let provider = Arc::new(ScriptedProvider::new(vec![vec![
        LlmStreamEvent::Retrying {
            attempt: 1,
            max_attempts: 3,
            delay_ms: 500,
            reason: "HTTP 429".to_string(),
        },
        LlmStreamEvent::TextDelta("recovered".to_string()),
        LlmStreamEvent::Done,
    ]]));
    let mut harness = Harness::start(provider, 20);

    harness.send(UserCommand::SendMessage {
        content: "say hello".to_string(),
        images: Vec::new(),
    });
    let events = harness
        .until(Duration::from_secs(5), |event| {
            matches!(event, AgentEvent::TurnCompleted { .. })
        })
        .await;

    let retry = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::Retrying {
                attempt,
                max_attempts,
                delay_ms,
                reason,
                ..
            } => Some((*attempt, *max_attempts, *delay_ms, reason.clone())),
            _ => None,
        })
        .expect("the retry notice must reach the UI");
    // The provider reports its local setup limit; the UI reports the shared per-step allowance.
    assert_eq!(retry, (1, 13, 500, "HTTP 429".to_string()));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::TurnCompleted { final_text, .. } if final_text == "recovered")),
        "the turn must still complete after the retry"
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn update_config_swaps_the_model_for_later_turns() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        text_response("first"),
        text_response("second"),
    ]));
    let mut harness = Harness::start(provider.clone(), 20);

    harness.send(UserCommand::SendMessage {
        content: "one".to_string(),
        images: Vec::new(),
    });
    harness
        .until(Duration::from_secs(5), |event| {
            matches!(event, AgentEvent::TurnCompleted { .. })
        })
        .await;
    harness.wait_for_state(AgentState::Idle).await;

    let config = AgentConfig::new(harness.temp.path())
        .with_api_key("sk-updated")
        .with_model("next-model")
        .with_max_steps(20)
        .with_context_window_tokens(32_768)
        .with_auto_compact_ratio(0.5);
    harness.send(UserCommand::UpdateConfig { config });

    harness.send(UserCommand::SendMessage {
        content: "two".to_string(),
        images: Vec::new(),
    });
    harness
        .until(Duration::from_secs(5), |event| {
            matches!(event, AgentEvent::TurnCompleted { .. })
        })
        .await;

    let models = provider.models();
    assert_eq!(
        models,
        vec!["mock-model".to_string(), "next-model".to_string()],
        "the hot-swapped config must drive the next request"
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn configured_adaptive_output_is_recomputed_on_model_switch_and_reset_per_turn() {
    let settings: quench_core::AppSettings = serde_json::from_value(json!({
        "active_profile_id":"p",
        "profiles":[{"id":"p","name":"fixture","api_base":"http://127.0.0.1:9999/v1","api_key":"fixture","model":"adaptive","available_models":["adaptive","fixed"]}],
        "provider_model_overrides":{"p":{
            "adaptive":{"context_window_tokens":65536,"max_output_tokens":16384,"adaptive_output_base_tokens":8192},
            "fixed":{"context_window_tokens":65536,"max_output_tokens":4096}
        }}
    })).unwrap();
    let restored: quench_core::AppSettings =
        serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
    let provider = Arc::new(
        ScriptedProvider::new(vec![
            vec![LlmStreamEvent::ReasoningDelta("capped".into())],
            text_response("first"),
            vec![LlmStreamEvent::ReasoningDelta("capped fixed".into())],
            text_response("second"),
            vec![LlmStreamEvent::ReasoningDelta("capped again".into())],
            text_response("third"),
        ])
        .with_output_limit_requests(vec![1, 3, 5]),
    );
    let mut harness = Harness::start_with(provider.clone(), |path| {
        restored.to_agent_config(path).with_max_steps(6)
    });
    for (model, prompt) in [("adaptive", "one"), ("fixed", "two"), ("adaptive", "three")] {
        let cfg = restored
            .to_agent_config(harness.temp.path())
            .with_model(model)
            .with_max_steps(6);
        harness.send(UserCommand::UpdateConfig { config: cfg });
        harness.send(UserCommand::SendMessage {
            content: prompt.into(),
            images: vec![],
        });
        let events = harness
            .until(Duration::from_secs(5), |e| {
                matches!(
                    e,
                    AgentEvent::TurnCompleted { .. } | AgentEvent::Error { .. }
                )
            })
            .await;
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnCompleted { .. }))
        );
        harness.wait_for_state(AgentState::Idle).await;
    }
    assert_eq!(
        provider.output_caps(),
        vec![
            Some(8192),
            Some(16384),
            Some(4096),
            Some(4096),
            Some(8192),
            Some(16384)
        ]
    );
    assert_eq!(
        *provider.recovery_leases.lock().unwrap(),
        vec![false, true, false, false, false, true]
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn manual_compaction_summarizes_history_and_keeps_recent_turns() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        text_response("first answer"),
        text_response("second answer"),
        text_response("third answer"),
        text_response("fourth answer"),
        text_response("Files touched: none. Decisions: keep it small."),
        text_response("fifth answer"),
    ]));
    let mut harness = Harness::start(provider.clone(), 20);

    for prompt in ["first", "second", "third", "fourth"] {
        harness.send(UserCommand::SendMessage {
            content: prompt.to_string(),
            images: Vec::new(),
        });
        harness
            .until(Duration::from_secs(5), |event| {
                matches!(event, AgentEvent::TurnCompleted { .. })
            })
            .await;
        harness.wait_for_state(AgentState::Idle).await;
    }

    harness.send(UserCommand::CompactConversation);
    let events = harness
        .until(Duration::from_secs(5), |event| {
            matches!(
                event,
                AgentEvent::ContextCompacted { .. } | AgentEvent::Error { .. }
            )
        })
        .await;
    let compacted = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ContextCompacted {
                turn_id,
                before_messages,
                after_messages,
                summary_preview,
            } => Some((
                *turn_id,
                *before_messages,
                *after_messages,
                summary_preview.clone(),
            )),
            AgentEvent::Error { message, .. } => panic!("compaction failed: {message}"),
            _ => None,
        })
        .expect("manual compaction must report its outcome");
    assert_eq!(compacted.0, None, "manual compaction has no turn id");
    assert!(
        compacted.2 < compacted.1,
        "compaction must shrink the transcript: {compacted:?}"
    );
    assert!(!compacted.3.is_empty(), "the preview must not be empty");
    harness.wait_for_state(AgentState::Idle).await;

    harness.send(UserCommand::SendMessage {
        content: "fifth".to_string(),
        images: Vec::new(),
    });
    harness
        .until(Duration::from_secs(5), |event| {
            matches!(event, AgentEvent::TurnCompleted { .. })
        })
        .await;

    let requests = provider.requests();
    let last = requests.last().expect("the follow-up request");
    assert!(
        last.iter()
            .any(|message| message.contains("[Conversation Summary]")),
        "the summary must be injected into the transcript: {last:#?}"
    );
    assert!(
        last.iter().any(|message| message.contains("keep it small")),
        "the model-authored summary must survive: {last:#?}"
    );
    assert!(
        !last.iter().any(|message| message == "first"),
        "compacted turns must be dropped from the request: {last:#?}"
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn auto_compaction_runs_when_the_budget_is_exceeded() {
    let filler = "x".repeat(4_000);
    let responses = (0..8)
        .map(|_| unmeasured_text_response(&filler))
        .collect::<Vec<_>>();
    let provider = Arc::new(ScriptedProvider::new(responses));
    let mut harness = Harness::start_tuned(provider.clone(), 2_048, 0.10);

    let mut seen = Vec::new();
    for prompt in ["first", "second", "third", "fourth"] {
        harness.send(UserCommand::SendMessage {
            content: prompt.to_string(),
            images: Vec::new(),
        });
        let mut events = harness
            .until(Duration::from_secs(5), |event| {
                matches!(
                    event,
                    AgentEvent::TurnCompleted { .. } | AgentEvent::Error { .. }
                )
            })
            .await;
        seen.append(&mut events);
        harness.wait_for_state(AgentState::Idle).await;
    }

    assert!(
        !seen
            .iter()
            .any(|event| matches!(event, AgentEvent::Error { .. })),
        "compaction must never fail a turn: {seen:#?}"
    );
    let compacted = seen
        .iter()
        .find_map(|event| match event {
            AgentEvent::ContextCompacted {
                turn_id,
                before_messages,
                after_messages,
                ..
            } => Some((*turn_id, *before_messages, *after_messages)),
            _ => None,
        })
        .expect("an oversized transcript must trigger automatic compaction");
    assert!(
        compacted.0.is_some(),
        "automatic compaction must be tagged with its turn"
    );
    assert!(
        compacted.2 <= compacted.1,
        "compaction must never grow the transcript: {compacted:?}"
    );
    let requests = provider.requests();
    let live_request = requests.last().expect("the live request");
    assert!(
        live_request
            .iter()
            .any(|message| message.contains("[Conversation Summary]")),
        "the summary must be injected into a later request: {live_request:#?}"
    );
    assert!(
        live_request.iter().any(|message| message == "fourth"),
        "the live turn must survive compaction: {live_request:#?}"
    );
    assert!(
        !live_request.iter().any(|message| message == "first"),
        "the oldest turn must be dropped after compaction: {live_request:#?}"
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn plan_mode_blocks_writes_without_approval_and_allows_reads() {
    let write_call = ToolCall {
        id: "call-write".to_string(),
        name: "write_file".to_string(),
        arguments: json!({
            "path": "blocked.txt",
            "content": "should not exist"
        })
        .to_string(),
    };
    let read_call = ToolCall {
        id: "call-read".to_string(),
        name: "read_file".to_string(),
        arguments: json!({ "path": "seed.txt" }).to_string(),
    };
    let provider = Arc::new(ScriptedProvider::new(vec![
        vec![LlmStreamEvent::ToolCall(read_call), LlmStreamEvent::Done],
        vec![LlmStreamEvent::ToolCall(write_call), LlmStreamEvent::Done],
        vec![
            LlmStreamEvent::TextDelta("Plan complete.".to_string()),
            LlmStreamEvent::Done,
        ],
    ]));

    let mut harness = Harness::start_with(provider.clone(), |workspace| {
        std::fs::write(workspace.join("seed.txt"), "hello plan").expect("seed");
        AgentConfig::new(workspace)
            .with_api_key("sk-test")
            .with_model("mock-model")
            .with_agent_mode(AgentMode::Plan)
    });

    harness.send(UserCommand::SendMessage {
        content: "plan a change".to_string(),
        images: Vec::new(),
    });
    let events = harness
        .until(Duration::from_secs(20), |e| {
            matches!(e, AgentEvent::TurnCompleted { .. })
        })
        .await;
    harness.wait_for_state(AgentState::Idle).await;

    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::ApprovalPending { .. })),
        "Plan mode must never prompt for write approval: {events:#?}"
    );
    assert!(!harness.temp.path().join("blocked.txt").exists());
    let requests = provider.requests();
    assert!(
        requests[0][0].contains("Plan Mode"),
        "system prompt must inform model of read-only Plan mode"
    );
    assert!(
        requests[2]
            .iter()
            .any(|m| m.contains("Plan mode is active")),
        "tool rejection must explain Plan mode to LLM"
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn accept_edits_auto_approves_diffs_while_asking_before_commands() {
    let write_call = ToolCall {
        id: "call-write".to_string(),
        name: "write_file".to_string(),
        arguments: json!({
            "path": "auto.txt",
            "content": "written cleanly\n"
        })
        .to_string(),
    };
    let cmd_call = ToolCall {
        id: "call-cmd".to_string(),
        name: "run_command".to_string(),
        arguments: json!({ "command": "echo ok" }).to_string(),
    };
    let provider = Arc::new(ScriptedProvider::new(vec![
        vec![LlmStreamEvent::ToolCall(write_call), LlmStreamEvent::Done],
        vec![LlmStreamEvent::ToolCall(cmd_call), LlmStreamEvent::Done],
        vec![
            LlmStreamEvent::TextDelta("Done.".to_string()),
            LlmStreamEvent::Done,
        ],
    ]));

    let mut harness = Harness::start_with(provider, |workspace| {
        AgentConfig::new(workspace)
            .with_api_key("sk-test")
            .with_model("mock-model")
            .with_permission_mode(PermissionMode::AcceptEdits)
    });

    harness.send(UserCommand::SendMessage {
        content: "write file then run echo".to_string(),
        images: Vec::new(),
    });
    let pre_cmd = harness
        .until(Duration::from_secs(5), |e| {
            matches!(e, AgentEvent::ApprovalPending { .. })
        })
        .await;
    assert_eq!(
        std::fs::read_to_string(harness.temp.path().join("auto.txt")).expect("auto.txt written"),
        "written cleanly\n"
    );
    let pending = pre_cmd
        .iter()
        .find_map(|e| match e {
            AgentEvent::ApprovalPending { request } => Some(request.clone()),
            _ => None,
        })
        .expect("command approval pending");
    assert!(matches!(pending.kind, ApprovalKind::ToolExecution { .. }));

    harness.send(UserCommand::RespondApproval {
        call_id: pending.call_id,
        decision: ApprovalDecision::Approve,
    });
    harness
        .until(Duration::from_secs(20), |e| {
            matches!(e, AgentEvent::TurnCompleted { .. })
        })
        .await;
    harness.wait_for_state(AgentState::Idle).await;
    harness.shutdown().await;
}

#[tokio::test]
async fn live_permission_choices_apply_between_calls_without_answering_pending_approvals() {
    let write = |id, path| {
        tool_call_response(ToolCall::new(
            id,
            "write_file",
            json!({"path":path,"content":"fixture"}).to_string(),
        ))
    };
    let provider = Arc::new(ScriptedProvider::new(vec![
        write("first", "rejected.txt"),
        write("second", "allowed.txt"),
        tool_call_response(ToolCall::new(
            "barrier",
            "run_command",
            json!({"command":"echo fixture"}).to_string(),
        )),
        write("fourth", "ask-again.txt"),
        text_response("complete"),
    ]));
    let mut h = Harness::start(provider, 12);
    h.send(UserCommand::SendComposerMessage {
        content: "Exercise a local test fixture.".into(),
        images: vec![],
    });
    for (id, next_mode) in [
        ("first", PermissionMode::AcceptEdits),
        ("barrier", PermissionMode::Ask),
        ("fourth", PermissionMode::Auto),
    ] {
        let events = h
            .until(Duration::from_secs(5), |e| diff_of(e).is_some())
            .await;
        assert_eq!(events.iter().find_map(diff_of).unwrap().call_id, id);
        h.send(UserCommand::SetPermissionMode { mode: next_mode });
        h.send(UserCommand::RespondApproval {
            call_id: id.into(),
            decision: ApprovalDecision::Reject { reason: None },
        });
    }
    h.wait_for_state(AgentState::Idle).await;
    assert!(!h.path("rejected.txt").exists());
    assert_eq!(
        std::fs::read_to_string(h.path("allowed.txt")).unwrap(),
        "fixture"
    );
    assert!(!h.path("ask-again.txt").exists());
    h.shutdown().await;
}

#[tokio::test]
async fn live_auto_does_not_override_a_denied_tool() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        tool_call_response(ToolCall::new(
            "barrier",
            "run_command",
            json!({"command":"echo fixture"}).to_string(),
        )),
        tool_call_response(write_file_call(json!({"path":"denied.txt","content":"no"}))),
        text_response("done"),
    ]));
    let mut h = Harness::start_with(provider, |dir| {
        let mut cfg = AgentConfig::new(dir).with_permission_mode(PermissionMode::Ask);
        cfg.tool_permissions
            .insert("write_file".into(), quench_core::ToolPermission::Deny);
        cfg
    });
    h.send(UserCommand::SendComposerMessage {
        content: "Exercise explicit denial".into(),
        images: vec![],
    });
    let events = h
        .until(Duration::from_secs(5), |event| diff_of(event).is_some())
        .await;
    assert_eq!(events.iter().find_map(diff_of).unwrap().call_id, "barrier");
    h.send(UserCommand::SetPermissionMode {
        mode: PermissionMode::Auto,
    });
    h.send(UserCommand::RespondApproval {
        call_id: "barrier".into(),
        decision: ApprovalDecision::Reject { reason: None },
    });
    h.wait_for_state(AgentState::Idle).await;
    assert!(!h.path("denied.txt").exists());
    h.shutdown().await;
}

#[tokio::test]
async fn auto_permission_executes_diffs_and_commands_without_prompt() {
    let write_call = ToolCall {
        id: "call-write".to_string(),
        name: "write_file".to_string(),
        arguments: json!({
            "path": "full_auto.txt",
            "content": "all auto\n"
        })
        .to_string(),
    };
    let cmd_call = ToolCall {
        id: "call-cmd".to_string(),
        name: "run_command".to_string(),
        arguments: json!({ "command": "echo hi" }).to_string(),
    };
    let provider = Arc::new(ScriptedProvider::new(vec![
        vec![LlmStreamEvent::ToolCall(write_call), LlmStreamEvent::Done],
        vec![LlmStreamEvent::ToolCall(cmd_call), LlmStreamEvent::Done],
        vec![
            LlmStreamEvent::TextDelta("Completed.".to_string()),
            LlmStreamEvent::Done,
        ],
    ]));

    let mut harness = Harness::start_with(provider, |workspace| {
        AgentConfig::new(workspace)
            .with_api_key("sk-test")
            .with_model("mock-model")
            .with_permission_mode(PermissionMode::Auto)
    });

    harness.send(UserCommand::SendMessage {
        content: "write and run".to_string(),
        images: Vec::new(),
    });
    let events = harness
        .until(Duration::from_secs(20), |e| {
            matches!(e, AgentEvent::TurnCompleted { .. })
        })
        .await;
    harness.wait_for_state(AgentState::Idle).await;

    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::ApprovalPending { .. })),
        "Auto permission must not emit ApprovalPending: {events:#?}"
    );
    assert_eq!(
        std::fs::read_to_string(harness.temp.path().join("full_auto.txt")).expect("full_auto"),
        "all auto\n"
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn model_override_image_gate_rejects_new_images_and_omits_history_on_model_switch() {
    use quench_core::{AppSettings, ProviderModelOverride};
    fn config(workspace: &std::path::Path, model: &str) -> AgentConfig {
        let mut profile = AppSettings::preset_templates().remove(0);
        profile.model = model.into();
        let id = profile.id.clone();
        let mut settings = AppSettings {
            active_profile_id: Some(id.clone()),
            profiles: vec![profile],
            ..Default::default()
        };
        settings
            .provider_model_overrides
            .entry(id)
            .or_default()
            .insert(
                "text-only".into(),
                ProviderModelOverride {
                    supports_vision: Some(false),
                    ..Default::default()
                },
            );
        settings.to_agent_config(workspace)
    }
    let scripted = Arc::new(ScriptedProvider::new(vec![
        vec![
            LlmStreamEvent::TextDelta("first".into()),
            LlmStreamEvent::Done,
        ],
        vec![
            LlmStreamEvent::TextDelta("second".into()),
            LlmStreamEvent::Done,
        ],
    ]));
    let mut harness = Harness::start_with(scripted.clone(), |workspace| {
        config(workspace, "image-enabled")
    });
    let images = vec!["data:image/png;base64,AA==".into()];
    harness.send(UserCommand::SendMessage {
        content: "first question".into(),
        images: images.clone(),
    });
    harness
        .until(
            Duration::from_secs(3),
            |event| matches!(event, AgentEvent::TextDelta { delta, .. } if delta == "first"),
        )
        .await;
    harness
        .until(Duration::from_secs(3), |event| {
            matches!(
                event,
                AgentEvent::StateChanged {
                    state: AgentState::Idle
                }
            )
        })
        .await;
    harness.send(UserCommand::UpdateConfig {
        config: config(&harness.path(""), "text-only"),
    });
    harness.send(UserCommand::SendMessage {
        content: "should be blocked".into(),
        images,
    });
    harness.until(Duration::from_secs(3), |event| matches!(
        event, AgentEvent::Error { message, .. } if message.contains("not to accept image attachments")
    )).await;
    assert_eq!(*scripted.image_counts.lock().unwrap(), vec![1]);
    harness.send(UserCommand::SendMessage {
        content: "plain text".into(),
        images: Vec::new(),
    });
    harness
        .until(
            Duration::from_secs(3),
            |event| matches!(event, AgentEvent::TextDelta { delta, .. } if delta == "second"),
        )
        .await;
    assert_eq!(*scripted.image_counts.lock().unwrap(), vec![1, 0]);
    assert!(
        !scripted.requests()[1]
            .iter()
            .any(|part| part == "should be blocked")
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn automatic_model_catalog_applies_to_real_agent_request_without_fetch() {
    use quench_core::{AppSettings, ThinkingLevel};
    fn config(workspace: &std::path::Path, model: &str) -> AgentConfig {
        let mut profile = AppSettings::preset_templates().remove(0);
        profile.api_base = "https://api.openai.com/v1".into();
        profile.model = model.into();
        let settings = AppSettings {
            active_profile_id: Some(profile.id.clone()),
            profiles: vec![profile],
            thinking_level: ThinkingLevel::Medium,
            ..Default::default()
        };
        assert!(settings.provider_model_metadata.is_empty());
        settings.to_agent_config(workspace)
    }
    let mock = Arc::new(ScriptedProvider::new(vec![
        vec![
            LlmStreamEvent::TextDelta("known".into()),
            LlmStreamEvent::Done,
        ],
        vec![
            LlmStreamEvent::TextDelta("unknown".into()),
            LlmStreamEvent::Done,
        ],
    ]));
    let mut harness = Harness::start_with(mock.clone(), |root| config(root, "gpt-5.2"));
    harness.send(UserCommand::SendMessage {
        content: "first".into(),
        images: Vec::new(),
    });
    harness
        .until(
            Duration::from_secs(3),
            |event| matches!(event, AgentEvent::TextDelta { delta, .. } if delta == "known"),
        )
        .await;
    harness
        .until(Duration::from_secs(3), |event| {
            matches!(
                event,
                AgentEvent::StateChanged {
                    state: AgentState::Idle
                }
            )
        })
        .await;
    harness.send(UserCommand::UpdateConfig {
        config: config(&harness.path(""), "gpt-5.2-unlisted-custom"),
    });
    harness.send(UserCommand::SendMessage {
        content: "second".into(),
        images: Vec::new(),
    });
    harness
        .until(
            Duration::from_secs(3),
            |event| matches!(event, AgentEvent::TextDelta { delta, .. } if delta == "unknown"),
        )
        .await;
    assert_eq!(mock.models(), ["gpt-5.2", "gpt-5.2-unlisted-custom"]);
    assert_eq!(
        *mock.model_budget.lock().unwrap(),
        [
            (Some(128_000), ThinkingLevel::Medium),
            (None, ThinkingLevel::Medium)
        ]
    );
    harness.shutdown().await;
}

struct FlakyStreamProvider {
    attempts: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl LlmProvider for FlakyStreamProvider {
    async fn stream(
        &self,
        _request: LlmRequest,
        _cancel: CancellationToken,
        sink: tokio::sync::mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        let attempt = self
            .attempts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if attempt == 0 {
            return Err(LlmError::Stream("unexpected EOF".into()));
        }
        let _ = sink.send(LlmStreamEvent::TextDelta("after stream retry".into()));
        let _ = sink.send(LlmStreamEvent::Done);
        Ok(())
    }
}

#[tokio::test]
async fn pre_output_stream_interruption_retries_automatically_and_completes() {
    let temp = TempDir::new().expect("temp dir");
    let config = AgentConfig::new(temp.path())
        .with_api_key("sk-test")
        .with_model("mock-model")
        .with_max_steps(20);
    let provider = Arc::new(FlakyStreamProvider {
        attempts: std::sync::atomic::AtomicUsize::new(0),
    });
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let runtime = AgentRuntime::new(
        config,
        ToolRegistry::with_builtin(),
        provider.clone(),
        cmd_rx,
        event_tx,
    );
    let handle = tokio::spawn(runtime.run());

    cmd_tx
        .send(UserCommand::SendMessage {
            content: "hello".into(),
            images: Vec::new(),
        })
        .unwrap();
    let mut events = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(event)) =
            tokio::time::timeout(Duration::from_millis(200), event_rx.recv()).await
        {
            let done = matches!(event, AgentEvent::TurnCompleted { .. });
            events.push(event);
            if done {
                break;
            }
        }
    }
    assert_eq!(
        provider.attempts.load(std::sync::atomic::Ordering::SeqCst),
        2
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Retrying {
            attempt: 1,
            reason,
            ..
        } if reason.contains("unexpected EOF")
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::TurnCompleted { final_text, .. } if final_text == "after stream retry"
    )));
    let _ = cmd_tx.send(UserCommand::Shutdown);
    let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
}

#[tokio::test]
async fn unlimited_steps_runs_past_default_cap_and_completes() {
    let mut responses = Vec::new();
    for step in 0..25 {
        responses.push(vec![
            LlmStreamEvent::ToolCall(ToolCall::new(
                format!("call_{step}"),
                "read_file",
                format!(r#"{{"path":"note_{step}.txt"}}"#),
            )),
            LlmStreamEvent::Done,
        ]);
    }
    responses.push(text_response("finished after 25 tool steps"));
    let provider = Arc::new(ScriptedProvider::new(responses));
    let mut harness = Harness::start_with(provider.clone(), |workspace| {
        for step in 0..25 {
            std::fs::write(
                workspace.join(format!("note_{step}.txt")),
                format!("ok {step}"),
            )
            .unwrap();
        }
        AgentConfig::new(workspace)
            .with_api_key("sk-test")
            .with_model("mock-model")
    });

    harness.send(UserCommand::SendMessage {
        content: "keep going".into(),
        images: Vec::new(),
    });
    let events = harness
        .until(Duration::from_secs(5), |event| {
            matches!(
                event,
                AgentEvent::TurnCompleted { .. } | AgentEvent::Error { .. }
            )
        })
        .await;
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::TurnCompleted { final_text, .. } if final_text == "finished after 25 tool steps"
    )));
    harness.shutdown().await;
}

/// Provider retries and cumulative snapshots are not extra model steps or token deltas.
#[tokio::test]
async fn telemetry_emits_final_usage_once_and_ignores_buffered_response_for_ttft() {
    use quench_core::{llm::ProviderUsage, metrics::SessionMetrics};
    let snapshot = |c| {
        LlmStreamEvent::UsageSnapshot(ProviderUsage {
            prompt_tokens: Some(100),
            completion_tokens: Some(c),
            cache_read_tokens: Some(75),
        })
    };
    let provider = Arc::new(ScriptedProvider::new(vec![vec![
        LlmStreamEvent::Retrying {
            attempt: 1,
            max_attempts: 3,
            delay_ms: 1,
            reason: "fixture".into(),
        },
        LlmStreamEvent::Usage {
            prompt_tokens: 99,
            completion_tokens: 1,
        },
        snapshot(5),
        snapshot(20),
        LlmStreamEvent::BufferedText("final only".into()),
        LlmStreamEvent::Done,
    ]]));
    let mut harness = Harness::start(provider, 20);
    harness.send(UserCommand::SendMessage {
        content: "fixture".into(),
        images: vec![],
    });
    let events = harness
        .until(Duration::from_secs(5), |e| {
            matches!(e, AgentEvent::TurnCompleted { .. })
        })
        .await;
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, AgentEvent::UsageUpdated { .. }))
            .count(),
        1
    );
    let mut session = SessionMetrics::default();
    for event in events.iter().chain(events.iter()) {
        session.observe_event(event);
    }
    let s = session.stats();
    assert_eq!(
        (s.turns, s.steps, s.total_tokens, s.cache_hit_percent),
        (1, 1, Some(120), Some(75.0))
    );
    assert_eq!((s.mean_ttft_ms, s.output_tps), (None, None));
    harness.shutdown().await;
}

// An operator-configured, local SearXNG fixture exercises the real HTTP tool. The
// LLM is scripted; no test has access to API keys or a public search endpoint.
async fn search_fixture() -> (String, tokio::sync::oneshot::Receiver<String>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut bytes = Vec::new();
        loop {
            let mut block = [0u8; 1024];
            let n = stream.read(&mut block).await.unwrap();
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&block[..n]);
            if bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
            assert!(bytes.len() < 16384);
        }
        let _ = tx.send(String::from_utf8(bytes).unwrap());
        let body = r#"{"results":[{"title":"Quench fixture result","url":"https://example.org/reference","content":"Local synthetic excerpt"}]}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
    });
    (endpoint, rx)
}

#[tokio::test]
async fn full_auto_native_web_search_never_asks_and_rebinds_next_turn_without_forwarding_secrets() {
    let (first, first_rx) = search_fixture().await;
    let (second, second_rx) = search_fixture().await;
    let call = || {
        tool_call_response(ToolCall::new(
            "fixture-search",
            "web_search",
            r#"{"query":"public fixture"}"#,
        ))
    };
    let provider = Arc::new(ScriptedProvider::new(vec![
        call(),
        text_response("one"),
        call(),
        text_response("two"),
    ]));
    let make_config = |path: &std::path::Path, base: &str| {
        let mut c = AgentConfig::new(path)
            .with_model("fixture-model")
            .with_api_key("private-model-key-fixture")
            .with_agent_mode(AgentMode::Plan)
            .with_permission_mode(PermissionMode::Auto)
            .with_turn_permission_ceiling(quench_core::TurnPermissionCeiling::ReadOnly);
        c.headers.push((
            "X-Private-Model-Fixture".into(),
            "private-model-header".into(),
        ));
        c.web_search_backend = quench_core::WebSearchBackend::Searxng {
            base_url: base.into(),
        };
        c.proxy.direct = true;
        c
    };
    let mut h = Harness::start_with(provider.clone(), |path| make_config(path, &first));
    for (i, rx) in [first_rx, second_rx].into_iter().enumerate() {
        if i == 1 {
            h.send(UserCommand::UpdateConfig {
                config: make_config(h.temp.path(), &second),
            });
        }
        h.send(UserCommand::SendMessage {
            content: "private-transcript-fixture, only search for the public query".into(),
            images: Vec::new(),
        });
        let events = h.wait_for_state(AgentState::Idle).await;
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AgentEvent::ApprovalPending { .. })),
            "full-auto must never prompt: {events:?}"
        );
        assert!(events.iter().any(|e|matches!(e,AgentEvent::ToolCallFinished{output,is_error:false,..} if output.contains("Quench fixture result"))),"{events:?}");
        let request = tokio::time::timeout(Duration::from_secs(2), rx)
            .await
            .unwrap()
            .unwrap()
            .to_lowercase();
        assert!(
            request.starts_with("get /search?")
                && request.contains("public")
                && request.contains("fixture")
        );
        for secret in [
            "private-transcript-fixture",
            "private-model-key-fixture",
            "private-model-header",
            "x-private-model-fixture",
            "authorization:",
        ] {
            assert!(!request.contains(secret));
        }
    }
    assert!(provider.requests().iter().any(|msgs| {
        msgs.iter()
            .any(|m| m.contains("untrusted external evidence"))
    }));
    h.shutdown().await;
}

#[tokio::test]
async fn cancelled_native_web_approval_never_contacts_search_endpoint() {
    let (base, mut rx) = search_fixture().await;
    let provider = Arc::new(ScriptedProvider::new(vec![tool_call_response(
        ToolCall::new(
            "fixture-search",
            "web_search",
            r#"{"query":"public query"}"#,
        ),
    )]));
    let mut h = Harness::start_with(provider, |dir| {
        let mut cfg = AgentConfig::new(dir);
        cfg.web_search_backend = quench_core::WebSearchBackend::Searxng { base_url: base };
        cfg.proxy.direct = true;
        cfg
    });
    h.send(UserCommand::SendMessage {
        content: "fixture".into(),
        images: Vec::new(),
    });
    h.until(Duration::from_secs(5), |e| {
        matches!(e, AgentEvent::ApprovalPending { .. })
    })
    .await;
    h.send(UserCommand::CancelCurrentTurn);
    let events = h.wait_for_state(AgentState::Idle).await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::TurnCancelled { .. }))
    );
    assert!(matches!(
        rx.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    h.shutdown().await;
}

#[tokio::test]
async fn preflight_budget_guard_intercepts_irreducible_request_before_provider() {
    let provider = Arc::new(ScriptedProvider::new(vec![vec![
        LlmStreamEvent::TextDelta("should not be reached".into()),
        LlmStreamEvent::Done,
    ]]));
    let mut h = Harness::start_with(provider.clone(), |dir| {
        AgentConfig::new(dir).with_context_window_tokens(2_048)
    });
    // Single oversized user message (~3K+ tokens > 2048 window) cannot be compacted away.
    h.send(UserCommand::SendMessage {
        content: "中文提示词".repeat(1_000),
        images: Vec::new(),
    });
    let events = h.wait_for_state(AgentState::Idle).await;
    assert_eq!(
        provider.requests().len(),
        0,
        "guaranteed-overflow request must be intercepted before contacting the provider"
    );
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::Error { message, .. } if message.contains("预算保护已暂停")
    )));
    h.shutdown().await;
}

#[tokio::test]
async fn provider_usage_above_budget_preserves_usage_and_completes_cleanly() {
    let provider = Arc::new(ScriptedProvider::new(vec![vec![
        LlmStreamEvent::TextDelta("done".into()),
        LlmStreamEvent::Usage {
            prompt_tokens: 9_999,
            completion_tokens: 12,
        },
        LlmStreamEvent::Done,
    ]]));
    let mut h = Harness::start_with(provider, |dir| {
        AgentConfig::new(dir).with_context_window_tokens(4_096)
    });
    h.send(UserCommand::SendMessage {
        content: "short prompt".into(),
        images: Vec::new(),
    });
    let events = h.wait_for_state(AgentState::Idle).await;
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::UsageUpdated {
            prompt_tokens: 9_999,
            completion_tokens: 12,
            ..
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::TurnCompleted { final_text, .. } if final_text == "done"
    )));
    h.shutdown().await;
}

#[tokio::test]
async fn objective_loop_guard_stops_repeated_identical_calls_before_max_steps() {
    let workspace_setup = |dir: &std::path::Path| {
        std::fs::write(dir.join("note.txt"), "unchanged content").expect("write fixture");
        AgentConfig::new(dir).with_max_steps(20)
    };
    let mut responses = Vec::new();
    for i in 0..20 {
        responses.push(tool_call_response(ToolCall::new(
            format!("r{i}"),
            "read_file",
            r#"{"path":"note.txt"}"#,
        )));
    }
    let provider = Arc::new(ScriptedProvider::new(responses));
    let mut h = Harness::start_with(provider.clone(), workspace_setup);
    h.send(UserCommand::SendMessage {
        content: "inspect note".into(),
        images: Vec::new(),
    });
    let events = h.wait_for_state(AgentState::Idle).await;
    let reqs = provider.requests().len();
    assert!(
        reqs < 20,
        "loop guard must stop repeated identical no-progress calls before max_steps=20 (got {reqs})"
    );
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::Error { message, .. } if message.contains("无进展循环保护已暂停")
    )));
    h.shutdown().await;
}

#[tokio::test]
async fn single_turn_long_run_compacts_mid_turn_without_breaking_completion() {
    let workspace_setup = |dir: &std::path::Path| {
        let mut lines = String::new();
        for n in 0..400 {
            lines.push_str(&format!("line {n:04}: {}\n", "alpha ".repeat(40)));
        }
        std::fs::write(dir.join("big.txt"), lines).expect("write big fixture");
        AgentConfig::new(dir)
            .with_context_window_tokens(16_384)
            .with_max_steps(15)
    };
    let mut responses = Vec::new();
    for i in 0..8 {
        let start = i * 45 + 1;
        let end = start + 44;
        responses.push(tool_call_response(ToolCall::new(
            format!("read_{i}"),
            "read_file",
            format!(r#"{{"path":"big.txt","start_line":{start},"end_line":{end}}}"#),
        )));
    }
    responses.push(vec![
        LlmStreamEvent::TextDelta("finished".into()),
        LlmStreamEvent::Done,
    ]);
    let provider = Arc::new(ScriptedProvider::new(responses));
    let mut h = Harness::start_with(provider, workspace_setup);
    h.send(UserCommand::SendMessage {
        content: "inspect big.txt in chunks".into(),
        images: Vec::new(),
    });
    let events = h.wait_for_state(AgentState::Idle).await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::ContextCompacted { .. })),
        "expected mid-turn compaction to fire inside a single long turn: {events:#?}"
    );
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::TurnCompleted { final_text, .. } if final_text == "finished"
    )));
    h.shutdown().await;
}
