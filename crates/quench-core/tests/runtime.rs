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
    AgentConfig, AgentEvent, AgentRuntime, AgentState, ApprovalDecision, ApprovalKind, LlmError,
    LlmProvider, LlmRequest, LlmStreamEvent, ToolCall, UserCommand,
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
    stall: Mutex<bool>,
}

impl ScriptedProvider {
    fn new(responses: Vec<Vec<LlmStreamEvent>>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
            stall: Mutex::new(false),
        }
    }

    fn stall_forever(self) -> Self {
        *self.stall.lock().expect("lock") = true;
        self
    }

    fn requests(&self) -> Vec<Vec<String>> {
        self.requests.lock().expect("lock").clone()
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
        self.requests
            .lock()
            .expect("lock")
            .push(request.messages.iter().map(|m| m.content.clone()).collect());

        if *self.stall.lock().expect("lock") {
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
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(())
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
        let temp = TempDir::new().expect("temp dir");
        let config = AgentConfig::new(temp.path())
            .with_api_key("sk-test")
            .with_model("mock-model")
            .with_max_steps(max_steps);
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let runtime = AgentRuntime::new(
            config,
            ToolRegistry::with_builtin(),
            provider.clone(),
            cmd_rx,
            event_tx,
        );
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

fn tool_call_response(call: ToolCall) -> Vec<LlmStreamEvent> {
    vec![LlmStreamEvent::ToolCall(call), LlmStreamEvent::Done]
}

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
            AgentEvent::StateChanged { .. } => {}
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

    harness.wait_for_state(AgentState::Idle).await;
    harness.shutdown().await;
}
