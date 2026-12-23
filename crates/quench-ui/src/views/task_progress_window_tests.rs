//! Real checklist tool → turn driver → JSONL → Workbench → real mounted composer dock.
//! Only the LLM is scripted. The UI tree is inspected while the parent is held live.
use super::{TodoStrip, render};
use crate::bridge::BridgeEvent;
use crate::i18n::Locale;
use crate::state::{AppState, UiThemeMode, WorkbenchState};
use crate::theme::ThemeTokens;
use gpui_kit::{
    AppContext as _, Context, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext,
    Window, div, px,
};
use quench_core::{
    AgentConfig, AgentEvent, AgentRuntime, Conversation, FileSessionStore, LlmError, LlmProvider,
    LlmRequest, LlmStreamEvent, SessionId, SessionMeta, SessionPersistence, SessionRecord,
    SessionStore, TodoStatus, ToolCall, ToolRegistry, UserCommand,
};
use serde_json::json;
use std::{
    cell::RefCell,
    future::Future,
    pin::Pin,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Semaphore, mpsc};
use tokio_util::sync::CancellationToken;
struct Model {
    next: AtomicUsize,
    gate: Semaphore,
}
fn action(name: &str, input: serde_json::Value) -> LlmStreamEvent {
    LlmStreamEvent::ToolCall(ToolCall::new(
        format!("fixture-{name}"),
        name,
        input.to_string(),
    ))
}
fn plan(statuses: [&str; 3]) -> LlmStreamEvent {
    action(
        "todo",
        json!({"items":(["Read fixture","Apply change","Verify result"].into_iter().zip(statuses).map(|(content,status)|json!({"content":content,"status":status})).collect::<Vec<_>>())}),
    )
}
type Stream<'a> = Pin<Box<dyn Future<Output = Result<(), LlmError>> + Send + 'a>>;
impl LlmProvider for Model {
    fn stream<'a, 'f>(
        &'a self,
        req: LlmRequest,
        cancel: CancellationToken,
        sink: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Stream<'f>
    where
        'a: 'f,
        Self: 'f,
    {
        Box::pin(async move {
            assert!(
                !req.messages.iter().any(|m| m
                    .content
                    .starts_with("Reconcile only the attached checklist")),
                "no hidden model adjudication"
            );
            if req
                .messages
                .last()
                .is_some_and(|m| m.content == "Return a standalone child report.")
            {
                sink.send(LlmStreamEvent::TextDelta("All my work is done.".into()))
                    .unwrap();
                sink.send(LlmStreamEvent::Done).unwrap();
                return Ok(());
            }
            let event = match self.next.fetch_add(1, Ordering::SeqCst) {
                0 | 10 => plan(["in_progress", "pending", "pending"]),
                1 => {
                    self.gate.acquire().await.unwrap().forget();
                    sink.send(action("read_file", json!({"path":"facts.txt"})))
                        .unwrap();
                    action(
                        "task",
                        json!({"description":"Independent review","role":"builtin:explorer","prompt":"Return a standalone child report."}),
                    )
                }
                2 => LlmStreamEvent::TextDelta(
                    "I read the fixture. The change and verification have not been done.".into(),
                ),
                3 => LlmStreamEvent::TextDelta("Still waiting for access.".into()),
                4 => plan(["completed", "blocked", "cancelled"]),
                5 => {
                    LlmStreamEvent::TextDelta("Change blocked; verification was cancelled.".into())
                }
                6 => plan(["completed", "completed", "cancelled"]),
                7 => LlmStreamEvent::TextDelta("Both remaining items complete.".into()),
                8 => action("todo", json!({"items":[]})),
                9 => LlmStreamEvent::TextDelta("Cleared.".into()),
                11 => {
                    cancel.cancelled().await;
                    return Err(LlmError::Cancelled);
                }
                other => panic!("unexpected model request {other}"),
            };
            sink.send(event).unwrap();
            sink.send(LlmStreamEvent::Done).unwrap();
            Ok(())
        })
    }
}
struct Scene(WorkbenchState);
impl Render for Scene {
    fn render(&mut self, w: &mut Window, c: &mut Context<Self>) -> impl IntoElement {
        let view = c.weak_entity();
        let dock = self.0.active_state().and_then(|s| {
            render(
                TodoStrip {
                    locale: Locale::ZhCn,
                    todos: &s.todos,
                    expanded: s.todos_expanded,
                    context: s.checklist_context(),
                    summary_only: s.todo_summary_only(),
                    turn_id: s.todo_turn_id,
                    scope: 27,
                    height: 600.,
                },
                &ThemeTokens::for_mode(UiThemeMode::PiDark),
                move |_, cx| {
                    let _ = view.update(cx, |scene, cx| {
                        if let Some(s) = scene.0.active_state_mut() {
                            s.toggle_checklist();
                        }
                        cx.notify();
                    });
                },
                w,
                c,
            )
        });
        div().w(px(800.)).h(px(600.)).children(dock)
    }
}
#[gpui_kit::test]
fn task_dock_shows_durable_session_plan_not_a_guess_about_finished_work(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("work");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("facts.txt"), "fixture evidence").unwrap();
    let store = Arc::new(FileSessionStore::open(dir.path().join("db")).unwrap());
    let parent = SessionMeta::new(SessionId::generate(), "parent", &ws, "fixture");
    store.save_meta(&parent).unwrap();
    let cfg = AgentConfig::new(&ws).with_model("fixture");
    let provider = Arc::new(Model {
        next: AtomicUsize::new(0),
        gate: Semaphore::new(0),
    });
    let (tx, input) = mpsc::unbounded_channel();
    let (events, mut rx) = mpsc::unbounded_channel();
    let mut tools = ToolRegistry::with_builtin();
    tools.register(Arc::new(
        quench_core::SubagentTool::new(provider.clone(), "fixture", tools.clone())
            .with_workers(store.clone(), parent.clone()),
    ));
    let runner = AgentRuntime::new_with_session(
        cfg,
        tools,
        provider.clone(),
        input,
        events,
        Conversation::new("fixture"),
        Some(SessionPersistence::new(parent.id.clone(), store.clone())),
    );
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let handle = rt.spawn(runner.run());
    let mut wb = WorkbenchState::new(&ws, "fixture");
    wb.apply_bridge_event(BridgeEvent::SessionOpened {
        meta: parent.clone(),
        records: vec![],
    });
    cx.update(gpui_kit::init);
    let keep = Rc::new(RefCell::new(None));
    let save = keep.clone();
    let (_, v) = cx.add_window_view(|w, c| {
        let s = c.new(|_| Scene(wb));
        save.replace(Some(s.clone()));
        gpui_kit::base::Root::new(s, w, c)
    });
    let scene = keep.borrow_mut().take().unwrap();
    v.simulate_resize(gpui_kit::size(px(800.), px(600.)));
    let mut until = |test: fn(&AgentEvent) -> bool| {
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(12), async {
                let mut list = vec![];
                loop {
                    let e = rx.recv().await.unwrap();
                    let end = test(&e);
                    list.push(e);
                    if end {
                        break list;
                    }
                }
            })
            .await
            .unwrap()
        })
    };
    let terminal = |e: &AgentEvent| matches!(e, AgentEvent::TurnCompleted { .. });
    let updated = |e: &AgentEvent| matches!(e, AgentEvent::TodosUpdated { .. });
    macro_rules! paint {
        () => {{
            v.update(|w, cx| w.draw(cx).clear(cx));
        }};
    }
    macro_rules! ingest {
        ($test:expr) => {{
            let log = until($test);
            scene.update(v, |s, cx| {
                for event in log {
                    s.0.apply_bridge_event(BridgeEvent::Agent {
                        session_id: parent.id.clone(),
                        event,
                    });
                }
                cx.notify();
            });
            paint!();
        }};
    }
    macro_rules! send {
        ($text:expr) => {{
            scene.update(v, |s, cx| {
                s.0.active_state_mut()
                    .unwrap()
                    .submit_user_message($text)
                    .unwrap();
                cx.notify();
            });
            tx.send(UserCommand::SendMessage {
                content: $text.into(),
                images: vec![],
            })
            .unwrap();
            paint!();
        }};
    }
    macro_rules! count {
        ($name:literal) => {
            assert!(v.debug_bounds($name).is_some(), "expected {}", $name);
        };
    }
    send!("Work through three tasks.");
    ingest!(updated);
    count!("todo-count-0-3");
    provider.gate.add_permits(1);
    ingest!(terminal);
    ingest!(|e| matches!(
        e,
        AgentEvent::StateChanged {
            state: quench_core::AgentState::Idle
        }
    ));
    count!("todo-count-0-3");
    count!("todo-phase-partial-finished");
    let replay = |records: &[SessionRecord]| AppState::from_meta_and_records(&parent, records);
    let first = store.load_records(&parent.id).unwrap();
    assert!(first.iter().any(|r|matches!(r,SessionRecord::WorkUpdated{job,..} if job.phase==quench_core::WorkPhase::Returned)),"a real finished child must not finish the parent checklist");
    assert_eq!(
        replay(&first)
            .todos
            .iter()
            .filter(|i| i.status == TodoStatus::Completed)
            .count(),
        0
    );
    assert_eq!(
        provider.next.load(Ordering::SeqCst),
        3,
        "three parent requests, including genuine workspace read and delegation; no hidden model review"
    );
    send!("What are we waiting for?");
    count!("todo-count-0-3");
    ingest!(terminal);
    ingest!(|e| matches!(
        e,
        AgentEvent::StateChanged {
            state: quench_core::AgentState::Idle
        }
    ));
    count!("todo-count-0-3");
    send!("Record the review result.");
    ingest!(terminal);
    ingest!(|e| matches!(
        e,
        AgentEvent::StateChanged {
            state: quench_core::AgentState::Idle
        }
    ));
    count!("todo-count-1-2");
    let partial = store.load_records(&parent.id).unwrap();
    assert_eq!(
        replay(&partial)
            .todos
            .iter()
            .map(|i| i.status)
            .collect::<Vec<_>>(),
        [
            TodoStatus::Completed,
            TodoStatus::Blocked,
            TodoStatus::Cancelled
        ]
    );
    send!("Finish the unblocked change.");
    ingest!(terminal);
    ingest!(|e| matches!(
        e,
        AgentEvent::StateChanged {
            state: quench_core::AgentState::Idle
        }
    ));
    count!("todo-count-2-2");
    count!("todo-phase-done");
    assert!(replay(&store.load_records(&parent.id).unwrap()).todos_auto_folded());
    let fork = store
        .fork_at_turn(&parent.id, 3, true, "new branch")
        .unwrap()
        .0;
    assert!(
        AppState::from_meta_and_records(&fork, &store.load_records(&fork.id).unwrap())
            .todos
            .is_empty()
    );
    let retry = store
        .fork_at_turn(&parent.id, 3, false, "retry fourth request")
        .unwrap()
        .0;
    assert_eq!(
        AppState::from_meta_and_records(&retry, &store.load_records(&retry.id).unwrap()).todos,
        replay(&partial).todos
    );
    send!("Clear the checklist.");
    ingest!(terminal);
    ingest!(|e| matches!(
        e,
        AgentEvent::StateChanged {
            state: quench_core::AgentState::Idle
        }
    ));
    assert!(v.debug_bounds("todo-card").is_none());
    send!("New work.");
    ingest!(updated);
    count!("todo-count-0-3");
    tx.send(UserCommand::CancelCurrentTurn).unwrap();
    ingest!(|e| matches!(e, AgentEvent::TurnCancelled { .. }));
    count!("todo-count-0-3");
    count!("todo-phase-partial-stopped");
    let final_records = store.load_records(&parent.id).unwrap();
    let revisions: Vec<_> = final_records
        .iter()
        .filter_map(|r| {
            if let SessionRecord::TodosUpdated { revision, .. } = r {
                Some(*revision)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(revisions, [1, 2, 3, 4, 5]);
    assert_eq!(replay(&final_records).todos.len(), 3);
    tx.send(UserCommand::Shutdown).unwrap();
    rt.block_on(handle).unwrap().unwrap();
}
