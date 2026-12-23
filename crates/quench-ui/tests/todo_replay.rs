//! Reopen a real desktop JSONL session: ordinary new messages aren't implicit plan clears.
use quench_core::{
    AgentEvent, FileSessionStore, SessionId, SessionMeta, SessionRecord, SessionStore, TodoItem,
    TodoStatus,
};
use quench_ui::AppState;

fn plan(states: [TodoStatus; 3]) -> Vec<TodoItem> {
    ["inspect", "fix", "verify"]
        .into_iter()
        .zip(states)
        .map(|(text, status)| TodoItem {
            content: text.into(),
            status,
        })
        .collect()
}

#[test]
fn committed_plan_and_revisions_survive_normal_messages_clear_stale_events_and_legacy_rows() {
    use TodoStatus::*;
    let temp = tempfile::tempdir().unwrap();
    let store = FileSessionStore::open(temp.path()).unwrap();
    let parent = SessionMeta::new(SessionId::generate(), "task", temp.path(), "test");
    store.save_meta(&parent).unwrap();
    let records = |r| store.append_record(&parent.id, &r).unwrap();
    let mut live = AppState::new(temp.path(), "test");
    let legacy = plan([Pending, Pending, Pending]);
    let later = plan([Completed, Blocked, Cancelled]);
    for (turn, revision, items) in [(1, 0, legacy.clone()), (1, 1, later.clone())] {
        records(SessionRecord::TodosUpdated {
            timestamp_ms: turn,
            turn_id: turn,
            revision,
            items: items.clone(),
        });
        live.apply_event(AgentEvent::TodosUpdated {
            turn_id: turn,
            revision,
            items,
        });
    }
    live.apply_event(AgentEvent::TurnCompleted {
        turn_id: 1,
        final_text: "paused for an input".into(),
    });
    records(SessionRecord::UserMessage {
        timestamp_ms: 4,
        turn_id: 2,
        content: "what next?".into(),
        images: vec![],
    });
    live.submit_user_message("what next?").unwrap();
    assert_eq!(live.todos, later);
    assert_eq!(
        AppState::from_meta_and_records(&parent, &store.load_records(&parent.id).unwrap()).todos,
        later
    );
    // UI has moved to the next turn; an already-committed update from the old
    // owner may arrive later. Session revision, not current input, resolves that race.
    let delayed = plan([Completed, Completed, Cancelled]);
    live.apply_event(AgentEvent::TodosUpdated {
        turn_id: 1,
        revision: 2,
        items: delayed.clone(),
    });
    records(SessionRecord::TodosUpdated {
        timestamp_ms: 4,
        turn_id: 1,
        revision: 2,
        items: delayed.clone(),
    });
    assert_eq!(live.todos, delayed);
    assert_eq!(
        AppState::from_meta_and_records(&parent, &store.load_records(&parent.id).unwrap()).todos,
        delayed
    );
    let snapshot = |revision, items| SessionRecord::TodosUpdated {
        timestamp_ms: 5,
        turn_id: 2,
        revision,
        items,
    };
    // A committed clear has a revision even though there are no rows.
    for (revision, items) in [(3, vec![]), (2, delayed), (1, later), (0, legacy)] {
        live.apply_event(AgentEvent::TodosUpdated {
            turn_id: 2,
            revision,
            items: items.clone(),
        });
        records(snapshot(revision, items));
    }
    assert!(live.todos.is_empty());
    let reopened = FileSessionStore::open(temp.path()).unwrap();
    assert!(
        AppState::from_meta_and_records(&parent, &reopened.load_records(&parent.id).unwrap())
            .todos
            .is_empty()
    );
}
