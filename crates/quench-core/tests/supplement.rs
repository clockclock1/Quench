//! Drive real command, event, tool and JSONL boundaries with a gated, deterministic provider.
use quench_core::{
    AgentConfig, AgentEvent, AgentRuntime, ApprovalDecision, Conversation, FileSessionStore,
    LlmError, LlmProvider, LlmRequest, LlmStreamEvent, Message, Role, SessionId, SessionMeta,
    SessionPersistence, SessionRecord, SessionStore, ToolCall, UserCommand, rebuild_conversation,
};
use quench_tools::ToolRegistry;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn updater_idle_probe_respects_queued_commands_and_never_interrupts_a_turn() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let (events, mut ev) = mpsc::unbounded_channel();
    let gated = Arc::new(Provider {
        kind: Boundary::Cancel,
        release: Notify::new(),
        requests: Mutex::new(vec![]),
    });
    let run = tokio::spawn(
        AgentRuntime::new_with_session(
            AgentConfig::new(dir.path()).with_model("mock"),
            ToolRegistry::with_builtin(),
            gated,
            rx,
            events,
            Conversation::new("idle barrier fixture"),
            None,
        )
        .run(),
    );
    let probe = || async {
        let (cmd, mut reply) = quench_core::event::IdleProbe::channel();
        tx.send(cmd).unwrap();
        tokio::time::timeout(Duration::from_secs(3), reply.changed())
            .await
            .unwrap()
            .unwrap();
        (*reply.borrow()).unwrap()
    };
    assert!(probe().await);
    tx.send(UserCommand::SendMessage {
        content: "running".into(),
        images: vec![],
    })
    .unwrap();
    assert!(
        !probe().await,
        "FIFO probe must see work before the UI paints"
    );
    assert!(!probe().await, "inquiry must not cancel the stream");
    tx.send(UserCommand::CancelCurrentTurn).unwrap();
    while !matches!(ev.recv().await, Some(AgentEvent::TurnCancelled { .. })) {}
    tokio::time::timeout(Duration::from_secs(3), async {
        while !probe().await {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    tx.send(UserCommand::Shutdown).unwrap();
    run.await.unwrap().unwrap();
}

const START: &str = "original instruction";
const A: &str = "also include a summary";
const B: &str = "include a suggested next step";
const QUEUED: &str = "independent next turn";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Boundary {
    Model,
    Tool,
    Cancel,
}

struct Provider {
    kind: Boundary,
    release: Notify,
    requests: Mutex<Vec<Vec<Message>>>,
}
#[async_trait::async_trait]
impl LlmProvider for Provider {
    async fn stream(
        &self,
        req: LlmRequest,
        cancel: CancellationToken,
        sink: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        let number = {
            let mut reqs = self.requests.lock().unwrap();
            reqs.push(req.messages);
            reqs.len()
        };
        match (number, self.kind) {
            (1, Boundary::Tool) => {
                let _ = sink.send(LlmStreamEvent::ToolCall(ToolCall::new(
                    "create",
                    "write_file",
                    r#"{"path":"result.txt","content":"approved once"}"#,
                )));
            }
            (1, _) => {
                let _ = sink.send(LlmStreamEvent::TextDelta("initial output".into()));
                tokio::select! {
                    _ = self.release.notified() => {},
                    _ = cancel.cancelled() => return Err(LlmError::Cancelled),
                }
            }
            (2, _) => {
                let _ = sink.send(LlmStreamEvent::TextDelta("revised output".into()));
            }
            (3, _) => {
                let _ = sink.send(LlmStreamEvent::TextDelta("ordinary queued output".into()));
            }
            _ => panic!("unexpected provider request {number}"),
        }
        let _ = sink.send(LlmStreamEvent::Done);
        Ok(())
    }
}

async fn exercise(kind: Boundary) {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(FileSessionStore::open(dir.path().join("sessions")).unwrap());
    let id = SessionId::new("supplement-check").unwrap();
    store
        .save_meta(&SessionMeta::new(id.clone(), "fixture", dir.path(), "mock"))
        .unwrap();
    let provider = Arc::new(Provider {
        kind,
        release: Notify::new(),
        requests: Mutex::new(vec![]),
    });
    let (tx, rx) = mpsc::unbounded_channel();
    let (etx, mut ev) = mpsc::unbounded_channel();
    let task = tokio::spawn(
        AgentRuntime::new_with_session(
            AgentConfig::new(dir.path()).with_model("mock"),
            ToolRegistry::with_builtin(),
            provider.clone(),
            rx,
            etx,
            Conversation::new("fixture"),
            Some(SessionPersistence::new(id.clone(), store.clone())),
        )
        .run(),
    );
    let send = |s: &str| {
        tx.send(UserCommand::SendMessage {
            content: s.into(),
            images: vec![],
        })
        .unwrap()
    };
    let supplement = |turn_id, request_id, content: &str| {
        tx.send(UserCommand::Supplement {
            turn_id,
            request_id,
            content: content.into(),
            images: vec![],
        })
        .unwrap()
    };
    send(START);
    let owner = loop {
        match ev.recv().await.unwrap() {
            AgentEvent::TextDelta { turn_id, .. } if kind != Boundary::Tool => break turn_id,
            AgentEvent::ApprovalPending { request } if kind == Boundary::Tool => {
                break request.turn_id;
            }
            AgentEvent::TurnCompleted { .. }
            | AgentEvent::TurnCancelled { .. }
            | AgentEvent::Error { .. } => panic!("turn ended prematurely"),
            _ => {}
        }
    };
    supplement(owner, 1, A);
    supplement(owner, 1, A); // Duplicate activation of one row must not duplicate its payload.
    supplement(owner, 2, B);
    // FIFO barrier: when the stale-owner request is rejected, the two real messages have
    // reached the agent while the stream/tool approval is definitely still in progress.
    supplement(owner + 123, 3, "must not land on any turn");
    loop {
        match ev.recv().await.unwrap() {
            AgentEvent::SupplementRejected { request_id: 3, .. } => break,
            e @ (AgentEvent::TurnCompleted { .. }
            | AgentEvent::TurnCancelled { .. }
            | AgentEvent::Error { .. }) => panic!("unexpected {e:?}"),
            _ => {}
        }
    }
    assert_eq!(provider.requests.lock().unwrap().len(), 1);
    if kind == Boundary::Cancel {
        tx.send(UserCommand::CancelCurrentTurn).unwrap();
        let mut rejected = Vec::new();
        let mut cancelled = false;
        while !cancelled || rejected.len() < 2 {
            match ev.recv().await.unwrap() {
                AgentEvent::TurnCancelled { turn_id } => {
                    assert_eq!(turn_id, owner);
                    cancelled = true;
                }
                AgentEvent::SupplementRejected {
                    turn_id,
                    request_id,
                    ..
                } => {
                    assert_eq!(turn_id, owner);
                    rejected.push(request_id);
                }
                AgentEvent::SupplementApplied { .. } | AgentEvent::TurnCompleted { .. } => {
                    panic!("cancelled supplement applied")
                }
                _ => {}
            }
        }
        rejected.sort_unstable();
        assert_eq!(rejected, [1, 2]);
        assert_eq!(provider.requests.lock().unwrap().len(), 1);
        assert!(
            !store
                .load_records(&id)
                .unwrap()
                .iter()
                .any(|r| matches!(r, SessionRecord::Supplement { .. }))
        );
    } else {
        send(QUEUED);
        if kind == Boundary::Tool {
            assert!(
                !dir.path().join("result.txt").exists(),
                "supplement must not approve a pending write"
            );
            tx.send(UserCommand::RespondApproval {
                call_id: "create".into(),
                decision: ApprovalDecision::Approve,
            })
            .unwrap();
        } else {
            provider.release.notify_one();
        }
        let mut applied = Vec::new();
        let mut completed = Vec::new();
        let mut tool_outputs = 0;
        while completed.len() < 2 {
            match ev.recv().await.unwrap() {
                AgentEvent::SupplementApplied {
                    turn_id,
                    request_id,
                    content,
                    ..
                } => {
                    assert_eq!(turn_id, owner);
                    applied.push((request_id, content));
                }
                AgentEvent::TurnCompleted {
                    turn_id,
                    final_text,
                } => completed.push((turn_id, final_text)),
                AgentEvent::ToolCallFinished { is_error, .. } => {
                    assert!(!is_error);
                    tool_outputs += 1;
                }
                e @ (AgentEvent::SupplementRejected { .. }
                | AgentEvent::TurnCancelled { .. }
                | AgentEvent::Error { .. }) => panic!("unexpected {e:?}"),
                _ => {}
            }
        }
        assert_eq!(applied, [(1, A.into()), (2, B.into())]);
        assert_eq!(
            completed,
            [
                (owner, "revised output".into()),
                (owner + 1, "ordinary queued output".into())
            ]
        );
        let reqs = provider.requests.lock().unwrap();
        assert_eq!(reqs.len(), 3);
        let msgs = &reqs[1];
        let users = msgs
            .iter()
            .filter(|m| m.role == Role::User)
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>();
        assert_eq!(users, [START, A, B]);
        if kind == Boundary::Tool {
            let i = msgs.iter().position(|m| m.role == Role::Tool).unwrap();
            assert_eq!(msgs[i].tool_call_id.as_deref(), Some("create"));
            assert_eq!(msgs[i - 1].tool_calls[0].id, "create");
            assert_eq!(msgs[i + 1].content, A);
            assert_eq!(
                std::fs::read_to_string(dir.path().join("result.txt")).unwrap(),
                "approved once"
            );
            assert_eq!(tool_outputs, 1);
        } else {
            let i = msgs.iter().position(|m| m.content == A).unwrap();
            assert_eq!(msgs[i - 1].content, "initial output");
        }
        let disk = store.load_records(&id).unwrap();
        assert_eq!(
            disk.iter()
                .filter(|r| matches!(r, SessionRecord::UserMessage { .. }))
                .count(),
            2
        );
        let supplements: Vec<_> = disk
            .iter()
            .filter_map(|r| {
                if let SessionRecord::Supplement {
                    turn_id, content, ..
                } = r
                {
                    Some((*turn_id, content.as_str()))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(supplements, [(owner, A), (owner, B)]);
        let (fork, prompt) = store
            .fork_at_turn(&id, 0, true, "first complete turn")
            .unwrap();
        assert!(matches!(prompt,SessionRecord::UserMessage{ref content,..} if content==START));
        let fork_replay =
            rebuild_conversation("fixture", &store.load_records(&fork.id).unwrap()).snapshot();
        let texts: Vec<_> = fork_replay
            .iter()
            .filter(|m| m.role == Role::User)
            .map(|m| m.content.as_str())
            .collect();
        assert_eq!(texts, [START, A, B]);
        assert_eq!(fork_replay.last().unwrap().content, "revised output");
        assert!(
            matches!(store.fork_at_turn(&id,1,false,"second turn").unwrap().1,SessionRecord::UserMessage{content,..} if content==QUEUED)
        );
    }
    // Delayed submission against even the most recently completed owner gets a receipt,
    // rather than silently starting an unrelated turn or losing the pending draft.
    let ended = if kind == Boundary::Cancel {
        owner
    } else {
        owner + 1
    };
    supplement(ended, 44, "late note");
    loop {
        match ev.recv().await.unwrap() {
            AgentEvent::SupplementRejected {
                turn_id,
                request_id: 44,
                ..
            } => {
                assert_eq!(turn_id, ended);
                break;
            }
            AgentEvent::SupplementApplied { .. } | AgentEvent::TurnCompleted { .. } => {
                panic!("late submission restarted a finished turn")
            }
            _ => {}
        }
    }
    tx.send(UserCommand::Shutdown).unwrap();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn active_stream_accepts_supplements_before_final_without_new_turn() {
    tokio::time::timeout(Duration::from_secs(10), exercise(Boundary::Model))
        .await
        .unwrap();
}
#[tokio::test]
async fn steering_does_not_bypass_tool_approval_or_split_tool_call_and_reply() {
    tokio::time::timeout(Duration::from_secs(10), exercise(Boundary::Tool))
        .await
        .unwrap();
}
#[tokio::test]
async fn explicit_cancel_rejects_unapplied_supplements_without_replaying() {
    tokio::time::timeout(Duration::from_secs(10), exercise(Boundary::Cancel))
        .await
        .unwrap();
}

#[tokio::test]
async fn withdraw_supplement_cancels_unconsumed_entry_atomically() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(FileSessionStore::open(dir.path()).unwrap());
        let id = SessionId::generate();
        store
            .save_meta(&SessionMeta::new(
                id.clone(),
                "withdraw",
                dir.path(),
                "mock",
            ))
            .unwrap();
        let provider = Arc::new(Provider {
            kind: Boundary::Model,
            release: Notify::new(),
            requests: Mutex::new(Vec::new()),
        });
        let (tx, rx) = mpsc::unbounded_channel();
        let (etx, mut ev) = mpsc::unbounded_channel();
        let rt = AgentRuntime::new_with_session(
            AgentConfig::new(dir.path()).with_model("mock"),
            ToolRegistry::with_builtin(),
            provider.clone(),
            rx,
            etx,
            quench_core::Conversation::new("sys"),
            Some(SessionPersistence::new(id.clone(), store.clone())),
        );
        let task = tokio::spawn(rt.run());
        tx.send(UserCommand::SendMessage {
            content: START.into(),
            images: vec![],
        })
        .unwrap();
        let owner = loop {
            if let AgentEvent::TextDelta { turn_id, .. } = ev.recv().await.unwrap() {
                break turn_id;
            }
        };
        tx.send(UserCommand::Supplement {
            turn_id: owner,
            request_id: 41,
            content: "cancel me".into(),
            images: vec![],
        })
        .unwrap();
        tx.send(UserCommand::WithdrawSupplement {
            turn_id: owner,
            request_id: 41,
        })
        .unwrap();
        let mut withdrawn = false;
        while !withdrawn {
            match ev.recv().await.unwrap() {
                AgentEvent::SupplementRejected {
                    turn_id,
                    request_id: 41,
                    reason,
                } => {
                    assert_eq!(turn_id, owner);
                    assert_eq!(reason, "withdrawn");
                    withdrawn = true;
                }
                AgentEvent::SupplementApplied { request_id: 41, .. } => {
                    panic!("withdrawn supplement must not apply")
                }
                _ => {}
            }
        }
        provider.release.notify_one();
        while !matches!(ev.recv().await.unwrap(), AgentEvent::TurnCompleted { .. }) {}
        assert!(
            !store
                .load_records(&id)
                .unwrap()
                .iter()
                .any(|r| matches!(r, SessionRecord::Supplement { .. }))
        );
        tx.send(UserCommand::Shutdown).unwrap();
        task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[test]
fn fork_at_user_entry_edits_and_branches_a_mid_turn_supplement() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSessionStore::open(dir.path()).unwrap();
    let sid = SessionId::generate();
    store
        .save_meta(&SessionMeta::new(sid.clone(), "orig", dir.path(), "mock"))
        .unwrap();
    for rec in [
        SessionRecord::UserMessage {
            timestamp_ms: 1,
            turn_id: 1,
            content: "initial task".into(),
            images: vec![],
        },
        SessionRecord::AssistantMessage {
            timestamp_ms: 2,
            turn_id: 1,
            content: "thinking".into(),
            reasoning_content: None,
            tool_calls: vec![],
        },
        SessionRecord::Supplement {
            timestamp_ms: 3,
            turn_id: 1,
            content: "actually use rust".into(),
            images: vec![],
        },
        SessionRecord::AssistantMessage {
            timestamp_ms: 4,
            turn_id: 1,
            content: "switched to rust".into(),
            reasoning_content: None,
            tool_calls: vec![],
        },
        SessionRecord::UserMessage {
            timestamp_ms: 5,
            turn_id: 2,
            content: "next turn".into(),
            images: vec![],
        },
    ] {
        store.append_record(&sid, &rec).unwrap();
    }

    // Edit entry 1 (the Supplement): stops strictly before Supplement and returns it verbatim.
    let (edit_meta, edit_rec) = store.fork_at_user_entry(&sid, 1, false, "edit").unwrap();
    assert!(matches!(
        edit_rec,
        SessionRecord::Supplement { content, .. } if content == "actually use rust"
    ));
    assert_eq!(store.load_records(&edit_meta.id).unwrap().len(), 2);

    // Branch entry 1 (the Supplement): copies through its response before turn 2.
    let (branch_meta, branch_rec) = store.fork_at_user_entry(&sid, 1, true, "branch").unwrap();
    assert!(matches!(
        branch_rec,
        SessionRecord::Supplement { content, .. } if content == "actually use rust"
    ));
    assert_eq!(store.load_records(&branch_meta.id).unwrap().len(), 4);
}
