//! Black-box tests for session persistence: the JSONL transcript, restart recovery and the
//! isolation of concurrent sessions.
//!
//! Only the LLM contract is mocked; sessions, tools, approvals and diff writes are the real ones.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use quench_core::session::DEFAULT_SESSION_TITLE;
use quench_core::{
    AgentConfig, AgentEvent, AgentRuntime, ApprovalDecision, ApprovalKind, Conversation, CoreError,
    FileSessionStore, LlmError, LlmProvider, LlmRequest, LlmStreamEvent, SessionId, SessionMeta,
    SessionPersistence, SessionRecord, SessionStore, ToolCall, UserCommand, rebuild_conversation,
};
use quench_tools::ToolRegistry;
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
}

impl ScriptedProvider {
    fn new(responses: Vec<Vec<LlmStreamEvent>>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
        }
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
    commands: mpsc::UnboundedSender<UserCommand>,
    events: mpsc::UnboundedReceiver<AgentEvent>,
    runtime: JoinHandle<Result<(), CoreError>>,
}

impl Harness {
    fn start(
        provider: Arc<ScriptedProvider>,
        workspace: &Path,
        persistence: Option<(SessionId, Arc<FileSessionStore>)>,
    ) -> Self {
        Self::build(
            provider,
            workspace,
            Conversation::new("mock system prompt"),
            persistence,
        )
    }

    fn resume(
        provider: Arc<ScriptedProvider>,
        workspace: &Path,
        conversation: Conversation,
        store: Arc<FileSessionStore>,
        id: SessionId,
    ) -> Self {
        Self::build(provider, workspace, conversation, Some((id, store)))
    }

    fn build(
        provider: Arc<ScriptedProvider>,
        workspace: &Path,
        conversation: Conversation,
        persistence: Option<(SessionId, Arc<FileSessionStore>)>,
    ) -> Self {
        let config = AgentConfig::new(workspace)
            .with_api_key("sk-test")
            .with_model("mock-model");
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let persistence = persistence
            .map(|(id, store)| SessionPersistence::new(id, store as Arc<dyn SessionStore>));
        let runtime = AgentRuntime::new_with_session(
            config,
            ToolRegistry::with_builtin(),
            provider,
            cmd_rx,
            event_tx,
            conversation,
            persistence,
        );
        Self {
            commands: cmd_tx,
            events: event_rx,
            runtime: tokio::spawn(runtime.run()),
        }
    }

    fn send(&self, command: UserCommand) {
        self.commands
            .send(command)
            .expect("runtime command channel");
    }

    fn send_message(&self, content: &str) {
        self.send(UserCommand::SendMessage {
            content: content.to_string(),
            images: Vec::new(),
        });
    }

    async fn next_event(&mut self, timeout: Duration) -> AgentEvent {
        let event = tokio::time::timeout(timeout, self.events.recv())
            .await
            .expect("agent event before timeout");
        event.expect("agent event channel")
    }

    /// Drives one message to completion, approving every pending diff/command approval.
    async fn complete_turn_with_approval(&mut self, message: &str) {
        self.send_message(message);
        let mut approved = 0usize;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "turn did not finish before the deadline"
            );
            match self.next_event(remaining).await {
                AgentEvent::ApprovalPending { request } => {
                    assert!(
                        matches!(request.kind, ApprovalKind::Diff { .. }),
                        "write_file should ask for a diff approval"
                    );
                    approved += 1;
                    self.send(UserCommand::RespondApproval {
                        call_id: request.call_id,
                        decision: ApprovalDecision::Approve,
                    });
                }
                AgentEvent::TurnCompleted { .. } => break,
                AgentEvent::Error { message, .. } => panic!("unexpected runtime error: {message}"),
                _ => {}
            }
        }
        assert_eq!(approved, 1, "exactly one approval round expected");
    }

    async fn until_completed(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "turn did not finish before the deadline"
            );
            match self.next_event(remaining).await {
                AgentEvent::TurnCompleted { .. } => return,
                AgentEvent::Error { message, .. } => panic!("unexpected runtime error: {message}"),
                _ => {}
            }
        }
    }

    async fn shutdown(self) {
        let _ = self.commands.send(UserCommand::Shutdown);
        let _ = self.runtime.await;
    }
}

fn seed_session(store: &FileSessionStore, workspace: &Path, id: &SessionId) -> SessionMeta {
    let meta = SessionMeta::new(id.clone(), DEFAULT_SESSION_TITLE, workspace, "mock-model");
    store.save_meta(&meta).expect("session metadata");
    meta
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn plan_turn_stays_in_transcript_without_creating_or_overwriting_workspace_files() {
    const PLAN: &str = "1. Inspect requirements. 2. Agree on changes.";
    for legacy in [false, true] {
        let workspace = TempDir::new().unwrap();
        let storage = TempDir::new().unwrap();
        let store = Arc::new(FileSessionStore::open(storage.path()).unwrap());
        let id = SessionId::new("plan-transcript").unwrap();
        let archive = workspace.path().join(".quench/plans");
        let old = archive.join("plan-transcript-turn-001.md");
        if legacy {
            std::fs::create_dir_all(&archive).unwrap();
            std::fs::write(&old, b"previously saved plan").unwrap();
        }
        seed_session(&store, workspace.path(), &id);
        let provider = Arc::new(ScriptedProvider::new(vec![vec![
            LlmStreamEvent::TextDelta(PLAN.into()),
            LlmStreamEvent::Done,
        ]]));
        let mut harness = Harness::start(
            provider,
            workspace.path(),
            Some((id.clone(), store.clone())),
        );
        harness.send(UserCommand::UpdateConfig {
            config: AgentConfig::new(workspace.path())
                .with_model("mock-model")
                .with_agent_mode(quench_core::AgentMode::Plan),
        });
        harness.send_message("Plan the change without modifying files");
        harness.until_completed().await;
        harness.shutdown().await;
        let records = store.load_records(&id).unwrap();
        let rebuilt = rebuild_conversation("test prompt", &records);
        assert!(
            rebuilt
                .messages()
                .iter()
                .any(|message| message.content == PLAN)
        );
        if legacy {
            assert_eq!(std::fs::read(old).unwrap(), b"previously saved plan");
            assert_eq!(std::fs::read_dir(archive).unwrap().count(), 1);
        } else {
            assert!(!archive.exists());
        }
    }
}

#[tokio::test]
async fn tool_call_turn_is_recorded_in_the_session_log() {
    let store_dir = TempDir::new().expect("store dir");
    let workspace = TempDir::new().expect("workspace");
    let store = Arc::new(FileSessionStore::open(store_dir.path()).expect("store"));
    let id = SessionId::new("persist-one").expect("session id");
    seed_session(&store, workspace.path(), &id);

    let provider = Arc::new(ScriptedProvider::new(vec![
        vec![
            LlmStreamEvent::ToolCall(ToolCall::new(
                "call-write",
                "write_file",
                r#"{"path":"note.txt","content":"hello"}"#,
            )),
            LlmStreamEvent::Done,
        ],
        vec![
            LlmStreamEvent::TextDelta("written".to_string()),
            LlmStreamEvent::Usage {
                prompt_tokens: 12,
                completion_tokens: 3,
            },
            LlmStreamEvent::Done,
        ],
    ]));

    let mut harness = Harness::start(
        provider,
        workspace.path(),
        Some((id.clone(), store.clone())),
    );
    harness.complete_turn_with_approval("write the note").await;
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("note.txt")).expect("note.txt"),
        "hello"
    );
    harness.shutdown().await;

    let mut records = store.load_records(&id).expect("records");
    let stats = quench_core::metrics::SessionMetrics::from_records(&records).stats();
    assert_eq!((stats.turns, stats.steps), (1, 2));
    assert_eq!(
        (stats.prompt_tokens, stats.completion_tokens),
        (Some(12), Some(3))
    );
    assert!(
        stats.partial,
        "the tool-only request did not report any usage"
    );
    records.retain(|r| !matches!(r, SessionRecord::TurnMetrics { .. }));
    assert!(
        records.len() >= 7,
        "expected the full turn transcript, got {records:?}"
    );
    assert!(matches!(
        records[0],
        SessionRecord::UserMessage { turn_id: 1, .. }
    ));
    match &records[1] {
        SessionRecord::AssistantMessage { tool_calls, .. } => {
            assert_eq!(tool_calls.len(), 1);
            assert_eq!(tool_calls[0].name, "write_file");
        }
        other => panic!("expected the assistant tool call, got {other:?}"),
    }
    assert!(matches!(
        records[2],
        SessionRecord::ToolCallRequested { ref call_id, .. } if call_id == "call-write"
    ));
    assert!(matches!(
        records[3],
        SessionRecord::ApprovalResolved {
            decision: ApprovalDecision::Approve,
            ..
        }
    ));
    match &records[4] {
        SessionRecord::ToolCallFinished {
            call_id,
            is_error,
            output,
            ..
        } => {
            assert_eq!(call_id, "call-write");
            assert!(!is_error);
            assert!(output.contains("note.txt"), "unexpected output: {output}");
        }
        other => panic!("expected the tool result, got {other:?}"),
    }
    assert!(matches!(
        records[5],
        SessionRecord::UsageUpdated {
            prompt_tokens: 12,
            completion_tokens: 3,
            ..
        }
    ));
    match &records[6] {
        SessionRecord::AssistantMessage {
            content,
            tool_calls,
            ..
        } => {
            assert_eq!(content, "written");
            assert!(tool_calls.is_empty());
        }
        other => panic!("expected the final assistant message, got {other:?}"),
    }

    let meta = store.load_meta(&id).expect("meta").expect("session meta");
    assert_eq!(meta.title, "write the note");
    assert_eq!(meta.prompt_tokens, 12);
    assert_eq!(meta.completion_tokens, 3);

    let rebuilt = rebuild_conversation("mock system prompt", &records);
    assert_eq!(
        rebuilt.len(),
        5,
        "system + user + call + tool + final answer"
    );
}

#[tokio::test]
async fn restart_replays_persisted_transcript_into_the_next_request() {
    let store_dir = TempDir::new().expect("store dir");
    let workspace = TempDir::new().expect("workspace");
    let store = Arc::new(FileSessionStore::open(store_dir.path()).expect("store"));
    let id = SessionId::new("restart-one").expect("session id");
    seed_session(&store, workspace.path(), &id);

    let first = Arc::new(ScriptedProvider::new(vec![vec![
        LlmStreamEvent::TextDelta("first answer".to_string()),
        LlmStreamEvent::Done,
    ]]));
    let mut harness = Harness::start(first, workspace.path(), Some((id.clone(), store.clone())));
    harness.send_message("remember alpha");
    harness.until_completed().await;
    harness.shutdown().await;

    // Reopen the store as a fresh process would, and rebuild the conversation from disk.
    let reopened = Arc::new(FileSessionStore::open(store_dir.path()).expect("reopen"));
    let meta = reopened
        .load_meta(&id)
        .expect("meta")
        .expect("session meta");
    assert_eq!(meta.title, "remember alpha");
    let records = reopened.load_records(&id).expect("records");
    assert_eq!(
        records
            .iter()
            .filter(|r| !matches!(r, SessionRecord::TurnMetrics { .. }))
            .count(),
        2,
        "user message + assistant answer"
    );
    let conversation = rebuild_conversation("mock system prompt", &records);
    assert_eq!(conversation.len(), 3);

    let second = Arc::new(ScriptedProvider::new(vec![vec![
        LlmStreamEvent::TextDelta("second answer".to_string()),
        LlmStreamEvent::Done,
    ]]));
    let mut resumed = Harness::resume(
        second.clone(),
        workspace.path(),
        conversation,
        reopened.clone(),
        id.clone(),
    );
    resumed.send_message("what did I ask?");
    resumed.until_completed().await;
    resumed.shutdown().await;

    let requests = second.requests();
    assert_eq!(requests.len(), 1, "one provider request expected");
    let contents = &requests[0];
    assert!(
        contents.iter().any(|line| line == "remember alpha"),
        "turn 1 user message missing: {contents:?}"
    );
    assert!(
        contents.iter().any(|line| line == "first answer"),
        "turn 1 assistant answer missing: {contents:?}"
    );
    assert!(
        contents
            .iter()
            .any(|line| line == "what did I do?" || line == "what did I ask?"),
        "current user message missing: {contents:?}"
    );

    let mut records = reopened.load_records(&id).expect("records after restart");
    let stats = quench_core::metrics::SessionMetrics::from_records(&records).stats();
    assert_eq!((stats.turns, stats.steps), (2, 2));
    records.retain(|r| !matches!(r, SessionRecord::TurnMetrics { .. }));
    assert_eq!(
        records.len(),
        4,
        "the resumed turn continued the transcript"
    );
    assert!(matches!(
        records[3],
        SessionRecord::AssistantMessage { ref content, .. } if content == "second answer"
    ));
}

#[tokio::test]
async fn concurrent_sessions_stay_isolated() {
    let store_dir_a = TempDir::new().expect("store dir a");
    let store_dir_b = TempDir::new().expect("store dir b");
    let workspace_a = TempDir::new().expect("workspace a");
    let workspace_b = TempDir::new().expect("workspace b");
    let store_a = Arc::new(FileSessionStore::open(store_dir_a.path()).expect("store a"));
    let store_b = Arc::new(FileSessionStore::open(store_dir_b.path()).expect("store b"));
    let id_a = SessionId::new("parallel-a").expect("session a");
    let id_b = SessionId::new("parallel-b").expect("session b");
    seed_session(&store_a, workspace_a.path(), &id_a);
    seed_session(&store_b, workspace_b.path(), &id_b);

    let provider_a = Arc::new(ScriptedProvider::new(vec![
        vec![
            LlmStreamEvent::ToolCall(ToolCall::new(
                "call-a",
                "write_file",
                r#"{"path":"alpha.txt","content":"alpha-content"}"#,
            )),
            LlmStreamEvent::Done,
        ],
        vec![
            LlmStreamEvent::TextDelta("alpha done".to_string()),
            LlmStreamEvent::Usage {
                prompt_tokens: 5,
                completion_tokens: 1,
            },
            LlmStreamEvent::Done,
        ],
    ]));
    let provider_b = Arc::new(ScriptedProvider::new(vec![
        vec![
            LlmStreamEvent::ToolCall(ToolCall::new(
                "call-b",
                "write_file",
                r#"{"path":"beta.txt","content":"beta-content"}"#,
            )),
            LlmStreamEvent::Done,
        ],
        vec![
            LlmStreamEvent::TextDelta("beta done".to_string()),
            LlmStreamEvent::Usage {
                prompt_tokens: 7,
                completion_tokens: 2,
            },
            LlmStreamEvent::Done,
        ],
    ]));

    let mut harness_a = Harness::start(
        provider_a,
        workspace_a.path(),
        Some((id_a.clone(), store_a.clone())),
    );
    let mut harness_b = Harness::start(
        provider_b,
        workspace_b.path(),
        Some((id_b.clone(), store_b.clone())),
    );

    tokio::join!(
        harness_a.complete_turn_with_approval("write alpha"),
        harness_b.complete_turn_with_approval("write beta")
    );
    harness_a.shutdown().await;
    harness_b.shutdown().await;

    assert_eq!(
        std::fs::read_to_string(workspace_a.path().join("alpha.txt")).expect("alpha file"),
        "alpha-content"
    );
    assert_eq!(
        std::fs::read_to_string(workspace_b.path().join("beta.txt")).expect("beta file"),
        "beta-content"
    );
    assert!(!workspace_a.path().join("beta.txt").exists());
    assert!(!workspace_b.path().join("alpha.txt").exists());

    let records_a = store_a.load_records(&id_a).expect("records a");
    let records_b = store_b.load_records(&id_b).expect("records b");
    let json_a = format!("{records_a:?}");
    let json_b = format!("{records_b:?}");
    assert!(json_a.contains("alpha-content"));
    assert!(
        !json_a.contains("beta-content"),
        "session a leaked session b"
    );
    assert!(json_b.contains("beta-content"));
    assert!(
        !json_b.contains("alpha-content"),
        "session b leaked session a"
    );

    let meta_a = store_a.load_meta(&id_a).expect("meta a").expect("meta a");
    let meta_b = store_b.load_meta(&id_b).expect("meta b").expect("meta b");
    assert_eq!(meta_a.prompt_tokens, 5);
    assert_eq!(meta_b.prompt_tokens, 7);
    assert_eq!(meta_a.title, "write alpha");
    assert_eq!(meta_b.title, "write beta");

    assert_eq!(store_a.list_sessions().expect("list a").len(), 1);
    assert_eq!(store_b.list_sessions().expect("list b").len(), 1);
}

#[test]
fn set_pinned_persists_across_reloads_and_protects_placeholder() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FileSessionStore::open(dir.path()).expect("store");
    let id = SessionId::new("sess-pin").expect("id");
    let meta = SessionMeta::new(
        id.clone(),
        quench_core::session::DEFAULT_SESSION_TITLE,
        dir.path(),
        "m",
    );
    assert!(meta.is_pristine_desktop_placeholder());
    store.save_meta(&meta).expect("save");

    let pinned = store.set_pinned(&id, true).expect("pin");
    assert!(pinned.pinned);
    assert!(!pinned.is_pristine_desktop_placeholder());

    let reloaded = store.load_meta(&id).expect("load").expect("meta");
    assert!(reloaded.pinned);

    let unpinned = store.set_pinned(&id, false).expect("unpin");
    assert!(!unpinned.pinned);
}

#[test]
fn rewind_to_turn_truncates_transcript_recalculates_tokens_and_lists_discarded_turns() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FileSessionStore::open(dir.path()).expect("store");
    let id = SessionId::new("sess-rewind").expect("id");
    seed_session(&store, dir.path(), &id);

    let records = vec![
        SessionRecord::UserMessage {
            timestamp_ms: 100,
            turn_id: 1,
            content: "first prompt".into(),
            images: Vec::new(),
        },
        SessionRecord::AssistantMessage {
            timestamp_ms: 110,
            turn_id: 1,
            content: "first reply".into(),
            reasoning_content: None,
            tool_calls: Vec::new(),
        },
        SessionRecord::UsageUpdated {
            timestamp_ms: 111,
            turn_id: 1,
            prompt_tokens: 10,
            completion_tokens: 5,
        },
        SessionRecord::UserMessage {
            timestamp_ms: 200,
            turn_id: 2,
            content: "second prompt".into(),
            images: vec!["data:image/png;base64,AA==".into()],
        },
        SessionRecord::AssistantMessage {
            timestamp_ms: 210,
            turn_id: 2,
            content: "second reply".into(),
            reasoning_content: None,
            tool_calls: Vec::new(),
        },
        SessionRecord::UsageUpdated {
            timestamp_ms: 211,
            turn_id: 2,
            prompt_tokens: 25,
            completion_tokens: 15,
        },
        SessionRecord::UserMessage {
            timestamp_ms: 300,
            turn_id: 3,
            content: "third prompt".into(),
            images: Vec::new(),
        },
        SessionRecord::AssistantMessage {
            timestamp_ms: 310,
            turn_id: 3,
            content: "third reply".into(),
            reasoning_content: None,
            tool_calls: Vec::new(),
        },
    ];
    for record in &records {
        store.append_record(&id, record).expect("append");
    }

    let rewound = store.rewind_to_turn(&id, 1).expect("rewind before turn 2");
    assert_eq!(rewound.kept_records.len(), 3);
    assert_eq!(rewound.discarded_turn_ids, vec![3, 2]);
    assert_eq!(rewound.meta.prompt_tokens, 10);
    assert_eq!(rewound.meta.completion_tokens, 5);
    assert!(matches!(
        rewound.rewound_user_message,
        SessionRecord::UserMessage {
            turn_id: 2,
            ref content,
            ref images,
            ..
        } if content == "second prompt" && images.len() == 1
    ));

    let reloaded = store.load_records(&id).expect("reload");
    assert_eq!(reloaded, rewound.kept_records);
    let conv = rebuild_conversation("sys", &reloaded);
    assert_eq!(conv.len(), 3, "system + turn 1 user + turn 1 assistant");
}

#[test]
fn long_prompt_edit_restores_full_verbatim_text_and_attachments() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSessionStore::open(dir.path()).unwrap();
    let id = SessionId::new("long-prompt-edit-fixture").unwrap();
    seed_session(&store, dir.path(), &id);
    let original = format!(
        "  \r\n{}\r\n~~~rust\r\n    let x = 42;\r\n~~~\r\nend  ",
        "\u{4e2d}\u{6587}abcdefgh".repeat(900)
    );
    let images = vec!["data:image/png;base64,fixture".to_owned()];
    store
        .append_record(
            &id,
            &SessionRecord::UserMessage {
                timestamp_ms: 1,
                turn_id: 1,
                content: original.clone(),
                images: images.clone(),
            },
        )
        .unwrap();
    let result = store.rewind_to_turn(&id, 0).unwrap();
    assert!(
        matches!(result.rewound_user_message,SessionRecord::UserMessage{content,images:attachments,..} if content==original && attachments==images)
    );
}

#[test]
fn rewind_to_turn_zero_resets_session_title_to_default() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FileSessionStore::open(dir.path()).expect("store");
    let id = SessionId::new("sess-rewind-zero").expect("id");
    seed_session(&store, dir.path(), &id);

    store
        .append_record(
            &id,
            &SessionRecord::UserMessage {
                timestamp_ms: 100,
                turn_id: 1,
                content: "build a pelican svg".into(),
                images: Vec::new(),
            },
        )
        .expect("append user");
    store
        .append_record(
            &id,
            &SessionRecord::AssistantMessage {
                timestamp_ms: 120,
                turn_id: 1,
                content: "done".into(),
                reasoning_content: None,
                tool_calls: Vec::new(),
            },
        )
        .expect("append assistant");
    assert_eq!(
        store.load_meta(&id).expect("meta").expect("exists").title,
        "build a pelican svg"
    );

    let rewound = store.rewind_to_turn(&id, 0).expect("rewind to turn 0");
    assert!(rewound.kept_records.is_empty());
    assert_eq!(rewound.discarded_turn_ids, vec![1]);
    assert_eq!(
        rewound.meta.title,
        quench_core::session::DEFAULT_SESSION_TITLE
    );
    let reloaded_meta = store.load_meta(&id).expect("reload").expect("exists");
    assert_eq!(
        reloaded_meta.title,
        quench_core::session::DEFAULT_SESSION_TITLE
    );
}
