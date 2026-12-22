//! The task strip must tell the same story after reopening a real JSONL session as it did live.
use quench_core::{
    AgentEvent, AgentState, FileSessionStore, SessionId, SessionMeta, SessionRecord, SessionStore,
    TodoItem, TodoStatus,
};
use quench_ui::AppState;

fn tasks(statuses: [TodoStatus; 3]) -> Vec<TodoItem> {
    ["inspect", "update", "verify"]
        .into_iter()
        .zip(statuses)
        .map(|(content, status)| TodoItem {
            content: content.into(),
            status,
        })
        .collect()
}

#[test]
fn persisted_checklist_matches_live_counts_and_disclosure_across_terminal_outcomes() {
    use TodoStatus::{Completed, InProgress, Pending};
    let dir = tempfile::tempdir().unwrap();
    let store = FileSessionStore::open(dir.path()).unwrap();
    let initial = tasks([InProgress, Pending, Pending]);
    let partial = tasks([Completed, InProgress, Pending]);
    let all_done = tasks([Completed; 3]);
    // Each case is an independent session; one turn ID must not leak state across them.
    for outcome in ["confirmed", "blocked", "cancelled", "failed"] {
        let meta = SessionMeta::new(SessionId::generate(), outcome, dir.path(), "fixture");
        store.save_meta(&meta).unwrap();
        let put = |r| store.append_record(&meta.id, &r).unwrap();
        let mut live = AppState::new(dir.path(), "fixture");
        live.submit_user_message("Inspect, update and verify.")
            .unwrap();
        live.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
        put(SessionRecord::UserMessage {
            timestamp_ms: 1,
            turn_id: 7,
            content: "Inspect, update and verify.".into(),
            images: vec![],
        });
        for (t, items) in [(2, &initial), (3, &partial)] {
            if outcome == "confirmed" && t == 3 {
                // Reproduce a final answer following the initial 0/3 with no interim updates.
                continue;
            }
            live.apply_event(AgentEvent::TodosUpdated {
                turn_id: 7,
                items: items.clone(),
            });
            put(SessionRecord::TodosUpdated {
                timestamp_ms: t,
                turn_id: 7,
                items: items.clone(),
            });
        }
        match outcome {
            "confirmed" | "blocked" => {
                // The runtime checkpoints the reply *before* an optional last checklist repair.
                let answer = if outcome == "confirmed" {
                    "All three checks are complete."
                } else {
                    "Waiting for an input; verification remains outstanding."
                };
                put(SessionRecord::AssistantMessage {
                    timestamp_ms: 4,
                    turn_id: 7,
                    content: answer.into(),
                    reasoning_content: None,
                    tool_calls: vec![],
                });
                if outcome == "confirmed" {
                    put(SessionRecord::TodosUpdated {
                        timestamp_ms: 5,
                        turn_id: 7,
                        items: all_done.clone(),
                    });
                    live.apply_event(AgentEvent::TodosUpdated {
                        turn_id: 7,
                        items: all_done.clone(),
                    });
                }
                live.apply_event(AgentEvent::TurnCompleted {
                    turn_id: 7,
                    final_text: answer.into(),
                });
            }
            "cancelled" => {
                put(SessionRecord::TurnCancelled {
                    timestamp_ms: 4,
                    turn_id: 7,
                });
                live.apply_event(AgentEvent::TurnCancelled { turn_id: 7 });
            }
            "failed" => {
                put(SessionRecord::Error {
                    timestamp_ms: 4,
                    turn_id: Some(7),
                    message: "fixture error".into(),
                });
                live.apply_event(AgentEvent::Error {
                    turn_id: Some(7),
                    message: "fixture error".into(),
                });
            }
            _ => unreachable!(),
        }
        live.apply_event(AgentEvent::StateChanged {
            state: AgentState::Idle,
        });
        let disk = FileSessionStore::open(dir.path()).unwrap();
        let restored = AppState::from_meta_and_records(
            &disk.load_meta(&meta.id).unwrap().unwrap(),
            &disk.load_records(&meta.id).unwrap(),
        );
        let expected = if outcome == "confirmed" {
            &all_done
        } else {
            &partial
        };
        assert_eq!(&live.todos, expected, "live {outcome}");
        assert_eq!(&restored.todos, expected, "reopened {outcome}");
        assert_eq!(
            restored.todos_auto_folded(),
            live.todos_auto_folded(),
            "reopened {outcome}"
        );
        assert_eq!(
            live.todos_auto_folded(),
            matches!(outcome, "confirmed" | "blocked"),
            "{outcome}"
        );
        if outcome == "confirmed" {
            live.submit_user_message("A new request without a task list.")
                .unwrap();
            put(SessionRecord::UserMessage {
                timestamp_ms: 6,
                turn_id: 8,
                content: "A new request without a task list.".into(),
                images: vec![],
            });
            // A late update from the prior turn cannot give the new request an old plan.
            live.apply_event(AgentEvent::TodosUpdated {
                turn_id: 7,
                items: all_done.clone(),
            });
            put(SessionRecord::TodosUpdated {
                timestamp_ms: 7,
                turn_id: 7,
                items: all_done.clone(),
            });
            assert!(
                live.todos.is_empty(),
                "new request inherited the old live plan"
            );
            let restored =
                AppState::from_meta_and_records(&meta, &disk.load_records(&meta.id).unwrap());
            assert!(
                restored.todos.is_empty(),
                "new request inherited the old saved plan"
            );
        }
    }
}
