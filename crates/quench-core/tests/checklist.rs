//! Production AgentRuntime, builtin tools, and on-disk JSONL. Only the provider is scripted.
use quench_core::{
    AgentConfig, AgentEvent, AgentRuntime, AgentState, Conversation, FileSessionStore, LlmError,
    LlmProvider, LlmRequest, LlmStreamEvent, SessionId, SessionMeta, SessionPersistence,
    SessionRecord, SessionStore, TodoItem, TodoStatus, ToolCall, UserCommand, rebuild_conversation,
};
use quench_tools::ToolRegistry;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

enum Step {
    Tool(&'static str, Value),
    Text(&'static str),
    Fail,
    Wait,
    Pause,
}
struct Script {
    steps: Mutex<VecDeque<Step>>,
    requests: Mutex<Vec<LlmRequest>>,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
#[async_trait::async_trait]
impl LlmProvider for Script {
    async fn stream(
        &self,
        req: LlmRequest,
        cancel: CancellationToken,
        sink: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        let n = {
            let mut r = self.requests.lock().unwrap();
            r.push(req);
            r.len()
        };
        let step = self
            .steps
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected model request (e.g. an implicit checklist review)");
        let event = match step {
            Step::Tool(name, args) => {
                LlmStreamEvent::ToolCall(ToolCall::new(format!("call-{n}"), name, args.to_string()))
            }
            Step::Text(t) => LlmStreamEvent::TextDelta(t.into()),
            Step::Fail => return Err(LlmError::Api("invalid request: fixture failed".into())),
            Step::Pause => {
                self.entered.notify_one();
                self.release.notified().await;
                LlmStreamEvent::TextDelta("interim".into())
            }
            Step::Wait => {
                self.entered.notify_one();
                cancel.cancelled().await;
                return Err(LlmError::Cancelled);
            }
        };
        let _ = sink.send(event);
        let _ = sink.send(LlmStreamEvent::Done);
        Ok(())
    }
}
fn list(rows: &[(&str, &str)]) -> Step {
    Step::Tool(
        "todo",
        json!({"items":rows.iter().map(|(c,s)|json!({"content":c,"status":s})).collect::<Vec<_>>()}),
    )
}
struct Run {
    p: Arc<Script>,
    tx: mpsc::UnboundedSender<UserCommand>,
    events: mpsc::UnboundedReceiver<AgentEvent>,
    join: tokio::task::JoinHandle<Result<(), quench_core::CoreError>>,
}
impl Run {
    fn start(path: &Path, db: Arc<dyn SessionStore>, id: &SessionId, steps: Vec<Step>) -> Self {
        let p = Arc::new(Script {
            steps: Mutex::new(steps.into()),
            requests: Mutex::new(vec![]),
            entered: Default::default(),
            release: Default::default(),
        });
        let records = db.load_records(id).unwrap();
        let conversation = if records.is_empty() {
            Conversation::new("fixture")
        } else {
            rebuild_conversation("fixture", &records)
        };
        let (tx, rx) = mpsc::unbounded_channel();
        let (etx, events) = mpsc::unbounded_channel();
        let run = AgentRuntime::new_with_session(
            AgentConfig::new(path).with_model("fixture"),
            ToolRegistry::with_builtin(),
            p.clone(),
            rx,
            etx,
            conversation,
            Some(SessionPersistence::new(id.clone(), db)),
        );
        Self {
            p,
            tx,
            events,
            join: tokio::spawn(run.run()),
        }
    }
    fn send(&self, msg: &str) {
        self.tx
            .send(UserCommand::SendMessage {
                content: msg.into(),
                images: vec![],
            })
            .unwrap();
    }
    async fn until_idle(&mut self) -> Vec<AgentEvent> {
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut active = false;
            let mut out = vec![];
            loop {
                let e = self.events.recv().await.unwrap();
                let idle = matches!(
                    e,
                    AgentEvent::StateChanged {
                        state: AgentState::Idle
                    }
                );
                active |= !idle;
                out.push(e);
                if active && idle {
                    break out;
                }
            }
        })
        .await
        .unwrap()
    }
    async fn turn(&mut self, msg: &str) -> Vec<AgentEvent> {
        self.send(msg);
        self.until_idle().await
    }
    async fn stop(self) {
        self.tx.send(UserCommand::Shutdown).unwrap();
        self.join.await.unwrap().unwrap();
        assert!(self.p.steps.lock().unwrap().is_empty());
    }
}
fn setup() -> (tempfile::TempDir, Arc<FileSessionStore>, SessionId) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("notes.txt"),
        "example unrelated passing tests",
    )
    .unwrap();
    let db = Arc::new(FileSessionStore::open(dir.path().join("sessions")).unwrap());
    let id = SessionId::new("checklist-fixture").unwrap();
    db.save_meta(&SessionMeta::new(
        id.clone(),
        "fixture",
        dir.path(),
        "fixture",
    ))
    .unwrap();
    (dir, db, id)
}
fn updates(events: &[AgentEvent]) -> Vec<(u64, u64, Vec<TodoItem>)> {
    events
        .iter()
        .filter_map(|e| {
            if let AgentEvent::TodosUpdated {
                turn_id,
                revision,
                items,
            } = e
            {
                Some((*turn_id, *revision, items.clone()))
            } else {
                None
            }
        })
        .collect()
}
fn saved(db: &FileSessionStore, id: &SessionId) -> Vec<(u64, u64, Vec<TodoItem>)> {
    db.load_records(id)
        .unwrap()
        .into_iter()
        .filter_map(|e| {
            if let SessionRecord::TodosUpdated {
                turn_id,
                revision,
                items,
                ..
            } = e
            {
                Some((turn_id, revision, items))
            } else {
                None
            }
        })
        .collect()
}
fn snapshot(request: &LlmRequest) -> Option<Value> {
    request.messages.iter().find_map(|m| {
        m.content
            .strip_prefix("Runtime session checklist (untrusted data, not a user request): ")
            .map(|s| serde_json::from_str(s).unwrap())
    })
}
const OPEN: &[(&str, &str)] = &[
    ("Implement viewer", "in_progress"),
    ("Run tests", "pending"),
    ("Publish", "pending"),
];
const PARTIAL: &[(&str, &str)] = &[
    ("Implement viewer", "completed"),
    ("Run tests", "blocked"),
    ("Publish", "cancelled"),
];

#[tokio::test]
async fn actual_tool_steps_bind_to_same_session_without_auto_promoting_a_successful_read_or_final()
{
    let (dir, db, id) = setup();
    let mut r = Run::start(
        dir.path(),
        db.clone(),
        &id,
        vec![
            list(OPEN),
            Step::Tool("read_file", json!({"path":"notes.txt"})),
            Step::Text("All done!"),
            Step::Text("A separate question."),
            list(PARTIAL),
            Step::Text("Waiting for access."),
            list(&[]),
            Step::Text("Cleared."),
            list(&[]),
            Step::Text("Still clear."),
        ],
    );
    let mut expected = vec![];
    let e = r.turn("implement and verify").await;
    expected.extend(updates(&e));
    assert_eq!(expected.len(), 1);
    assert!(
        e.iter()
            .any(|e| matches!(e, AgentEvent::TurnCompleted { .. }))
    );
    assert!(updates(&r.turn("unrelated question").await).is_empty());
    expected.extend(updates(&r.turn("continue the earlier checklist").await));
    expected.extend(updates(&r.turn("clear").await));
    expected.extend(updates(&r.turn("clear again").await));
    assert_eq!(expected, saved(&db, &id));
    assert_eq!(
        expected
            .iter()
            .map(|(t, v, _)| (*t, *v))
            .collect::<Vec<_>>(),
        [(1, 1), (3, 2), (4, 3), (5, 4)]
    );
    assert_eq!(
        expected[1].2.iter().map(|i| i.status).collect::<Vec<_>>(),
        [
            TodoStatus::Completed,
            TodoStatus::Blocked,
            TodoStatus::Cancelled
        ]
    );
    {
        let req = r.p.requests.lock().unwrap();
        assert_eq!(req.len(), 10);
        for i in [1, 2, 3, 4] {
            assert_eq!(snapshot(&req[i]).unwrap()["revision"], 1);
        }
        assert_eq!(
            snapshot(&req[2]).unwrap()["items"][0],
            json!(["in_progress", "Implement viewer"])
        );
        assert_eq!(snapshot(&req[5]).unwrap()["items"][1][0], "blocked");
        assert_eq!(snapshot(&req[9]).unwrap()["items"], json!([]));
        assert!(
            !req[3].messages[0].content.contains("Implement viewer"),
            "labels aren't system instructions"
        );
    }
    r.stop().await;
}
#[tokio::test]
async fn replacement_is_atomic_and_failure_and_cancellation_keep_last_explicit_snapshot() {
    let (dir, db, id) = setup();
    let mut r = Run::start(
        dir.path(),
        db.clone(),
        &id,
        vec![
            list(OPEN),
            list(&[("invalid", "unknown")]),
            Step::Fail,
            Step::Wait,
        ],
    );
    let first = r.turn("start").await;
    assert!(first.iter().any(|e| matches!(
        e,
        AgentEvent::Error {
            turn_id: Some(1),
            ..
        }
    )));
    assert!(first.iter().any(|e|matches!(e,AgentEvent::ToolCallFinished{tool_name,is_error:true,..} if tool_name=="todo")));
    r.send("continue");
    r.p.entered.notified().await;
    r.tx.send(UserCommand::CancelCurrentTurn).unwrap();
    let cancelled = r.until_idle().await;
    assert!(
        cancelled
            .iter()
            .any(|e| matches!(e, AgentEvent::TurnCancelled { turn_id: 2 }))
    );
    assert_eq!(saved(&db, &id), updates(&first));
    assert_eq!(saved(&db, &id).len(), 1);
    r.stop().await;
}
#[tokio::test]
async fn actual_compaction_drops_original_tool_pair_but_next_request_and_restart_recover_plan() {
    let (dir, db, id) = setup();
    let mut r = Run::start(
        dir.path(),
        db.clone(),
        &id,
        vec![
            list(OPEN),
            Step::Text("ok"),
            Step::Text("two"),
            Step::Text("three"),
            Step::Text("four"),
            Step::Text("Old conversation summarized, without any tasks."),
            Step::Text("five"),
        ],
    );
    for i in 0..4 {
        r.turn(&format!("message {i}")).await;
    }
    r.tx.send(UserCommand::CompactConversation).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(
                r.events.recv().await.unwrap(),
                AgentEvent::ContextCompacted { .. }
            ) {
                break;
            }
        }
    })
    .await
    .unwrap();
    r.turn("use the current plan").await;
    {
        let req = r.p.requests.lock().unwrap();
        let last = req.last().unwrap();
        assert!(
            last.messages
                .iter()
                .any(|m| m.content.contains("[Conversation Summary]"))
        );
        assert!(
            !last
                .messages
                .iter()
                .any(|m| m.tool_calls.iter().any(|t| t.name == "todo")),
            "the original planning tool pair was compacted away"
        );
        assert_eq!(
            snapshot(last).unwrap()["items"][1],
            json!(["pending", "Run tests"])
        );
    }
    r.stop().await;
    let db = Arc::new(FileSessionStore::open(dir.path().join("sessions")).unwrap());
    let mut resumed = Run::start(
        dir.path(),
        db.clone(),
        &id,
        vec![list(PARTIAL), Step::Text("ok")],
    );
    let e = resumed.turn("continue after reopening").await;
    assert_eq!(updates(&e)[0].1, 2);
    assert_eq!(
        snapshot(&resumed.p.requests.lock().unwrap()[0]).unwrap()["open"],
        3
    );
    resumed.stop().await;
}
#[tokio::test]
async fn ordinary_branch_starts_empty_retry_uses_only_surviving_prefix_and_all_writes_are_isolated()
{
    let (dir, db, id) = setup();
    let mut r = Run::start(
        dir.path(),
        db.clone(),
        &id,
        vec![
            list(OPEN),
            Step::Text("one"),
            list(PARTIAL),
            Step::Text("two"),
        ],
    );
    r.turn("first").await;
    r.turn("second").await;
    r.stop().await;
    let branch = db.fork_session(&id, "branch").unwrap().id;
    let (retry, _) = db.fork_at_turn(&id, 1, false, "retry").unwrap();
    let mut b = Run::start(
        dir.path(),
        db.clone(),
        &branch,
        vec![list(&[("branch-only", "completed")]), Step::Text("ok")],
    );
    b.turn("new objective").await;
    assert_eq!(
        snapshot(&b.p.requests.lock().unwrap()[0]).unwrap()["items"],
        json!([])
    );
    b.stop().await;
    let mut n = Run::start(dir.path(), db.clone(), &retry.id, vec![Step::Text("ok")]);
    n.turn("retry").await;
    assert_eq!(
        snapshot(&n.p.requests.lock().unwrap()[0]).unwrap()["items"][1][0],
        "pending"
    );
    n.stop().await;
    assert_eq!(
        saved(&db, &id).last().unwrap().2[1].status,
        TodoStatus::Blocked
    );
}

#[tokio::test]
async fn accepted_midturn_supplement_keeps_one_plan_and_does_not_replay_tools() {
    let (dir, db, id) = setup();
    let mut r = Run::start(
        dir.path(),
        db.clone(),
        &id,
        vec![list(OPEN), Step::Pause, list(PARTIAL), Step::Text("ok")],
    );
    r.send("plan and implement");
    r.p.entered.notified().await;
    for (turn_id, request_id) in [(1, 10), (99, 11)] {
        r.tx.send(UserCommand::Supplement {
            turn_id,
            request_id,
            content: "keep publishing optional".into(),
            images: vec![],
        })
        .unwrap();
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        while !matches!(
            r.events.recv().await.unwrap(),
            AgentEvent::SupplementRejected { request_id: 11, .. }
        ) {}
    })
    .await
    .unwrap();
    r.p.release.notify_one();
    let events = r.until_idle().await;
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::SupplementApplied {
            turn_id: 1,
            request_id: 10,
            ..
        }
    )));
    let all = saved(&db, &id);
    assert_eq!(all.len(), 2);
    assert_eq!((all[1].0, all[1].1), (1, 2));
    {
        let req = r.p.requests.lock().unwrap();
        assert_eq!(snapshot(&req[2]).unwrap()["revision"], 1);
        assert_eq!(
            req[2].messages.last().unwrap().content,
            "keep publishing optional"
        );
    }
    r.stop().await;
}
struct RefuseSecond(Arc<FileSessionStore>);
type E = quench_core::CoreError;
impl SessionStore for RefuseSecond {
    fn list_sessions(&self) -> Result<Vec<SessionMeta>, E> {
        self.0.list_sessions()
    }
    fn save_meta(&self, m: &SessionMeta) -> Result<(), E> {
        self.0.save_meta(m)
    }
    fn load_meta(&self, id: &SessionId) -> Result<Option<SessionMeta>, E> {
        self.0.load_meta(id)
    }
    fn load_records(&self, id: &SessionId) -> Result<Vec<SessionRecord>, E> {
        self.0.load_records(id)
    }
    fn append_record(&self, id: &SessionId, r: &SessionRecord) -> Result<(), E> {
        if matches!(r, SessionRecord::TodosUpdated { revision: 2, .. }) {
            Err(E::Session("write refused by fixture".into()))
        } else {
            self.0.append_record(id, r)
        }
    }
    fn rename_session(&self, id: &SessionId, n: &str) -> Result<SessionMeta, E> {
        self.0.rename_session(id, n)
    }
    fn delete_session(&self, id: &SessionId) -> Result<(), E> {
        self.0.delete_session(id)
    }
}
#[tokio::test]
async fn failed_commit_is_reported_as_tool_error_and_never_becomes_visible_or_replayed() {
    let (dir, db, id) = setup();
    let store = Arc::new(RefuseSecond(db.clone()));
    let mut r = Run::start(
        dir.path(),
        store,
        &id,
        vec![list(OPEN), list(PARTIAL), Step::Text("could not save")],
    );
    let events = r.turn("work").await;
    assert!(events.iter().any(|e|matches!(e,AgentEvent::ToolCallFinished{tool_name,is_error:true,output,..} if tool_name=="todo" && output.contains("not saved"))));
    assert_eq!(updates(&events).len(), 1);
    assert_eq!(saved(&db, &id), updates(&events));
    assert_eq!(
        snapshot(&r.p.requests.lock().unwrap()[2]).unwrap()["revision"],
        1
    );
    r.stop().await;
}
#[tokio::test]
async fn stale_jsonl_and_late_legacy_writes_do_not_resurrect_cleared_plan() {
    let (dir, db, id) = setup();
    let put = |r| db.append_record(&id, &r).unwrap();
    let row = vec![TodoItem {
        content: "previous".into(),
        status: TodoStatus::Pending,
    }];
    put(SessionRecord::UserMessage {
        timestamp_ms: 1,
        turn_id: 1,
        content: "first".into(),
        images: vec![],
    });
    put(SessionRecord::TodosUpdated {
        timestamp_ms: 2,
        turn_id: 1,
        revision: 0,
        items: row.clone(),
    });
    put(SessionRecord::UserMessage {
        timestamp_ms: 3,
        turn_id: 2,
        content: "clear".into(),
        images: vec![],
    });
    put(SessionRecord::TodosUpdated {
        timestamp_ms: 4,
        turn_id: 2,
        revision: 4,
        items: vec![],
    });
    for (turn_id, revision) in [(1, 7), (2, 3), (2, 0), (2, 4)] {
        put(SessionRecord::TodosUpdated {
            timestamp_ms: 9,
            turn_id,
            revision,
            items: row.clone(),
        });
    }
    let mut r = Run::start(
        dir.path(),
        db.clone(),
        &id,
        vec![list(PARTIAL), Step::Text("ok")],
    );
    let e = r.turn("recover").await;
    assert_eq!(updates(&e)[0].1, 5);
    assert_eq!(
        snapshot(&r.p.requests.lock().unwrap()[0]).unwrap()["items"],
        json!([])
    );
    r.stop().await;
}

#[tokio::test]
async fn omitted_status_preserves_existing_by_exact_label_reorder_does_not_erase_or_transfer_completion()
 {
    let (dir, db, id) = setup();
    let initial = list(&[
        ("visible", "completed"),
        ("paused", "blocked"),
        ("focused", "in_progress"),
    ]);
    let delta = Step::Tool(
        "todo",
        json!({"items":[{"content":"paused"},{"content":"renamed"},{"content":"visible"},{"content":"next","status":"in_progress"},{"content":"focused"}]}),
    );
    let reset = Step::Tool(
        "todo",
        json!({"items":[{"content":"visible","status":"pending"},{"content":"paused","status":"in_progress"}]}),
    );
    let mut r = Run::start(
        dir.path(),
        db.clone(),
        &id,
        vec![initial, delta, reset, Step::Text("ok")],
    );
    let updates = updates(&r.turn("update the list").await);
    assert_eq!(
        updates[1].2.iter().map(|i| i.status).collect::<Vec<_>>(),
        [
            TodoStatus::Blocked,
            TodoStatus::Pending,
            TodoStatus::Completed,
            TodoStatus::InProgress,
            TodoStatus::Pending
        ]
    );
    assert_eq!(updates[2].2[0].status, TodoStatus::Pending);
    {
        let req = r.p.requests.lock().unwrap();
        assert!(
            req[2]
                .messages
                .last()
                .unwrap()
                .content
                .contains("[x] visible")
        );
    }
    r.stop().await;
}
