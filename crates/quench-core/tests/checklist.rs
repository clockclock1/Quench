//! A real runtime, file-backed transcript, and actual todo/read_file tools; only the model is scripted.
use quench_core::{
    AgentConfig, AgentEvent, AgentRuntime, Conversation, FileSessionStore, LlmError, LlmProvider,
    LlmRequest, LlmStreamEvent, SessionId, SessionMeta, SessionPersistence, SessionRecord,
    SessionStore, TodoStatus, ToolCall, UserCommand,
};
use quench_tools::ToolRegistry;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Case {
    All,
    Partial,
    Invalid,
    ToolInReview,
    Explicit,
    NoEvidence,
    FailedTurn,
    CancelTurn,
    CancelReview,
    ReviewError,
    SecondTurn,
    AlreadyDone,
}

struct Provider {
    case: Case,
    next: AtomicUsize,
    reviews: AtomicUsize,
    in_review: Notify,
}

fn call(name: &str, id: &str, args: serde_json::Value) -> LlmStreamEvent {
    LlmStreamEvent::ToolCall(ToolCall::new(id, name, args.to_string()))
}
fn todo(done: bool) -> LlmStreamEvent {
    let list = ["alpha","beta","gamma"].map(|s| serde_json::json!({"content":format!("Inspect {s} proof"),"status":if done {"completed"}else{"pending"}}));
    call("todo", "plan", serde_json::json!({"items":list}))
}
const FINAL: &str = "Checked the available evidence. Deferred work is not complete.";

#[async_trait::async_trait]
impl LlmProvider for Provider {
    async fn stream(
        &self,
        req: LlmRequest,
        cancel: CancellationToken,
        sink: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        let step = self.next.fetch_add(1, Ordering::SeqCst);
        let event = if req.messages[0]
            .content
            .starts_with("Reconcile only the attached checklist")
        {
            self.reviews.fetch_add(1, Ordering::SeqCst);
            assert!(req.tools.is_empty());
            assert!(req.messages.last().unwrap().content.contains("alpha proof"));
            match self.case {
                Case::CancelReview => {
                    self.in_review.notify_one();
                    cancel.cancelled().await;
                    return Err(LlmError::Cancelled);
                }
                Case::ReviewError => return Err(LlmError::Api("metadata unavailable".into())),
                Case::ToolInReview => call(
                    "write_file",
                    "rogue",
                    serde_json::json!({"path":"should-not-exist","content":"bad"}),
                ),
                _ => {
                    let confirmations: Vec<_>=["alpha proof","beta proof","gamma proof"].into_iter()
                        .take(if self.case==Case::Partial{1}else{3})
                        .enumerate().map(|(i,quote)|serde_json::json!({"item":i,"evidence":0,"quote":if self.case==Case::Invalid&&i==2{"invented proof"}else{quote}})).collect();
                    LlmStreamEvent::TextDelta(
                        serde_json::json!({"completed":confirmations}).to_string(),
                    )
                }
            }
        } else {
            match step {
                0 => todo(self.case == Case::AlreadyDone),
                1 if self.case == Case::NoEvidence => LlmStreamEvent::TextDelta(FINAL.into()),
                1 => call("read_file", "read", serde_json::json!({"path":"facts.txt"})),
                2 if self.case == Case::FailedTurn => {
                    return Err(LlmError::Api("fixture failed".into()));
                }
                2 if self.case == Case::CancelTurn => {
                    cancel.cancelled().await;
                    return Err(LlmError::Cancelled);
                }
                2 if self.case == Case::Explicit => todo(false),
                _ => LlmStreamEvent::TextDelta(FINAL.into()),
            }
        };
        let _ = sink.send(event);
        let _ = sink.send(LlmStreamEvent::Done);
        Ok(())
    }
}

async fn exercise(case: Case) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("facts.txt"),
        "alpha proof\nbeta proof\ngamma proof\n",
    )
    .unwrap();
    let store = Arc::new(FileSessionStore::open(dir.path().join("sessions")).unwrap());
    let id = SessionId::new("fixture-checklist").unwrap();
    store
        .save_meta(&SessionMeta::new(
            id.clone(),
            "fixture",
            dir.path(),
            "fixture",
        ))
        .unwrap();
    let p = Arc::new(Provider {
        case,
        next: AtomicUsize::new(0),
        reviews: AtomicUsize::new(0),
        in_review: Notify::new(),
    });
    let (tx, rx) = mpsc::unbounded_channel();
    let (etx, mut events) = mpsc::unbounded_channel();
    let runner = AgentRuntime::new_with_session(
        AgentConfig::new(dir.path()).with_model("fixture"),
        ToolRegistry::with_builtin(),
        p.clone(),
        rx,
        etx,
        Conversation::new("fixture"),
        Some(SessionPersistence::new(id.clone(), store.clone())),
    );
    let runtime = tokio::spawn(runner.run());
    let send = || {
        tx.send(UserCommand::SendMessage {
            content: "inspect the three proofs".into(),
            images: vec![],
        })
        .unwrap()
    };
    send();
    if case == Case::CancelReview {
        p.in_review.notified().await;
        tx.send(UserCommand::CancelCurrentTurn).unwrap();
    }
    let mut live = vec![];
    let mut displayed = String::new();
    let mut final_count = 0;
    loop {
        match events.recv().await.unwrap() {
            AgentEvent::TodosUpdated { turn_id, items } => live.push((turn_id, items)),
            AgentEvent::TextDelta { delta, .. } => displayed.push_str(&delta),
            AgentEvent::ToolCallFinished { tool_name, .. }
                if tool_name == "read_file" && case == Case::CancelTurn =>
            {
                tx.send(UserCommand::CancelCurrentTurn).unwrap();
            }
            AgentEvent::TurnCompleted { final_text, .. } => {
                assert_eq!(final_text, FINAL);
                final_count += 1;
                break;
            }
            AgentEvent::Error { message, .. } => {
                assert_eq!(case, Case::FailedTurn, "{message}");
                break;
            }
            AgentEvent::TurnCancelled { .. } => {
                assert_eq!(case, Case::CancelTurn);
                break;
            }
            _ => {}
        }
    }
    if case == Case::SecondTurn {
        send();
        loop {
            match events.recv().await.unwrap() {
                AgentEvent::TodosUpdated { .. } => {
                    panic!("second turn must not update the first checklist")
                }
                AgentEvent::TurnCompleted { .. } => break,
                _ => {}
            }
        }
    }
    tx.send(UserCommand::Shutdown).unwrap();
    runtime.await.unwrap().unwrap();
    let records = store.load_records(&id).unwrap();
    let saved: Vec<_> = records
        .iter()
        .filter_map(|r| match r {
            SessionRecord::TodosUpdated { turn_id, items, .. } => Some((*turn_id, items.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(saved, live);
    assert!(saved.iter().all(|(t, _)| t == &saved[0].0));
    let statuses = &saved.last().unwrap().1;
    assert_eq!(statuses.len(), 3);
    let complete = statuses
        .iter()
        .filter(|i| i.status == TodoStatus::Completed)
        .count();
    assert_eq!(
        complete,
        match case {
            Case::All | Case::SecondTurn | Case::AlreadyDone => 3,
            Case::Partial => 1,
            _ => 0,
        }
    );
    let expected = usize::from(matches!(
        case,
        Case::All
            | Case::Partial
            | Case::Invalid
            | Case::ToolInReview
            | Case::CancelReview
            | Case::ReviewError
            | Case::SecondTurn
    ));
    assert_eq!(p.reviews.load(Ordering::SeqCst), expected);
    assert!(!dir.path().join("should-not-exist").exists());
    assert!(records.iter().all(|r| !matches!(r,SessionRecord::AssistantMessage{content,..} if content.contains("\"completed\":"))));
    if !matches!(case, Case::FailedTurn | Case::CancelTurn) {
        assert_eq!(final_count, 1);
        assert_eq!(displayed, FINAL);
    }
}

macro_rules! scenario {
    ($name:ident,$kind:ident) => {
        #[tokio::test]
        async fn $name() {
            tokio::time::timeout(Duration::from_secs(12), exercise(Case::$kind))
                .await
                .unwrap()
        }
    };
}
scenario!(stale_zero_of_three_reconciles_and_persists, All);
scenario!(only_evidenced_items_complete_others_stay_open, Partial);
scenario!(fabricated_citation_rejects_whole_review, Invalid);
scenario!(
    review_never_executes_or_surfaces_requested_tools,
    ToolInReview
);
scenario!(
    explicit_last_snapshot_is_not_overridden_without_new_evidence,
    Explicit
);
scenario!(final_prose_alone_is_not_proof, NoEvidence);
scenario!(failed_turn_never_completes_tasks, FailedTurn);
scenario!(cancelled_turn_never_completes_tasks, CancelTurn);
scenario!(
    cancelling_metadata_review_keeps_original_final,
    CancelReview
);
scenario!(metadata_failure_keeps_original_final, ReviewError);
scenario!(next_turn_does_not_touch_old_plan, SecondTurn);
scenario!(explicitly_completed_list_costs_no_review, AlreadyDone);
