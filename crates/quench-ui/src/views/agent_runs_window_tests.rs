//! Production turn driver, task batch, tools, persistence and rendered Agent panel.
//! Only the model is replaced. Four read-only jobs each read a fixture, then wait on
//! an explicit gate so the UI is checked *before* the parent can finish.
use crate::bridge::BridgeEvent;
use crate::i18n::Locale;
use crate::state::{UiThemeMode, WorkbenchState};
use crate::theme::ThemeTokens;
use gpui_kit::{
    AppContext as _, Context, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext,
    Window, div, px,
};
use quench_core::{
    AgentConfig, AgentEvent, AgentRuntime, Conversation, FileSessionStore, LlmError, LlmProvider,
    LlmRequest, LlmStreamEvent, SessionId, SessionMeta, SessionPersistence, SessionRecord,
    SessionStore, SubagentTool, ThinkingLevel, ToolCall, ToolRegistry, UserCommand, WorkPhase,
    WorkTraceKind,
};
use serde_json::json;
use std::{
    cell::RefCell, collections::BTreeMap, future::Future, pin::Pin, rc::Rc, sync::Arc,
    time::Duration,
};
use tokio::sync::{Semaphore, mpsc};
use tokio_util::sync::CancellationToken;

#[gpui_kit::test]
fn agent_attention_and_related_runs_navigate_without_changing_conversations(
    cx: &mut TestAppContext,
) {
    use quench_core::{WorkDetails, WorkSnapshot};
    let sid = |s: &str| SessionId::new(s).unwrap();
    let job =
        |id: &str, phase, parent: Option<&str>, worker: Option<&str>, report: Option<&str>| {
            WorkSnapshot {
                id: sid(id),
                title: "Identical display name".into(),
                phase,
                worker: worker.map(sid),
                details: WorkDetails {
                    parent_job: parent.map(sid),
                    report: report.map(str::to_owned),
                    ..Default::default()
                },
            }
        };
    let mut wb = WorkbenchState::new("project", "fixture");
    let owner = sid("owner");
    wb.active_session_id = Some(owner.clone());
    let mut state = crate::state::AppState::new("project", "fixture");
    state.work_runs.insert(
        1,
        vec![
            job(
                "root",
                WorkPhase::Returned,
                None,
                Some("worker-1"),
                Some("Initial report"),
            ),
            job(
                "child",
                WorkPhase::Blocked,
                Some("root"),
                Some("worker-2"),
                None,
            ),
            job("unrelated", WorkPhase::Unconfirmed, None, None, None),
        ],
    );
    state.work_runs.insert(
        2,
        vec![job(
            "follow",
            WorkPhase::Failed,
            None,
            Some("worker-1"),
            Some("Retry report"),
        )],
    );
    wb.states.insert(owner.clone(), state);
    cx.update(gpui_kit::init);
    let keep = Rc::new(RefCell::new(None));
    let save = keep.clone();
    let (_, v) = cx.add_window_view(move |win, c| {
        let scene = c.new(|_| Scene(wb, UiThemeMode::PiDark));
        save.replace(Some(scene.clone()));
        gpui_kit::base::Root::new(scene, win, c)
    });
    let scene = keep.borrow_mut().take().unwrap();
    for (width, mode) in [(308., UiThemeMode::PureWhite), (500., UiThemeMode::PiDark)] {
        scene.update(v, |view, cx| {
            view.1 = mode;
            cx.notify();
        });
        v.simulate_resize(gpui_kit::size(px(width), px(800.)));
        v.update(|w, c| w.draw(c).clear(c));
        for (id, expected_height) in [("agent-run-follow", 66.), ("agent-run-child", 48.)] {
            let rect = v.debug_bounds(id).expect(id);
            assert_eq!(rect.size.height, px(expected_height));
            assert!(rect.left() >= px(0.) && rect.right() <= px(width));
        }
        let row = v.debug_bounds("agent-run-follow").unwrap();
        for id in [
            "agent-model-follow",
            "agent-preview-follow",
            "agent-phase-follow-Failed",
        ] {
            let field = v.debug_bounds(id).expect(id);
            assert!(
                row.contains(&field.center()),
                "{mode:?}: {field:?} outside {row:?}"
            );
        }
    }
    macro_rules! click {
        ($name:literal) => {{
            let hit = v.debug_bounds($name).expect($name).center();
            v.simulate_click(hit, Default::default());
            v.update(|w, c| w.draw(c).clear(c));
        }};
    }
    assert!(
        v.debug_bounds("agent-group-attention").is_some()
            && v.debug_bounds("agent-group-history").is_some()
    );
    assert!(v.debug_bounds("agent-group-live").is_none());
    assert!(v.debug_bounds("agent-preview-follow").is_some());
    click!("agent-run-child");
    click!("agent-link-parent-root");
    assert!(v.debug_bounds("agent-link-child-child").is_some());
    assert!(
        v.debug_bounds("agent-link-worker-unrelated").is_none(),
        "titles never imply a relationship"
    );
    click!("agent-link-worker-follow");
    assert!(v.debug_bounds("agent-detail-follow").is_some());
    assert!(v.debug_bounds("agent-result").is_some());
    scene.read_with(v, |s, _| {
        assert_eq!(s.0.active_session_id.as_ref(), Some(&owner))
    });
    click!("agent-back");
    assert!(v.debug_bounds("agent-group-attention").is_some());
}

const ROOT: &str = "run four independent fixture jobs";
const MODEL: &str = "fixture-effective-model";
const ROLES: [&str; 4] = [
    "builtin:explorer",
    "builtin:reviewer",
    "builtin:planner",
    "builtin:researcher",
];
const PRIVATE_FILE: &str = "private-file-marker-not-for-agent-panel";
const PRIVATE_REASONING: &str = "private-reasoning-marker-not-for-agent-panel";

struct Provider(Arc<Semaphore>);
type StreamResult<'a> = Pin<Box<dyn Future<Output = Result<(), LlmError>> + Send + 'a>>;
impl LlmProvider for Provider {
    fn stream<'s, 'f>(
        &'s self,
        r: LlmRequest,
        cancel: CancellationToken,
        s: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> StreamResult<'f>
    where
        's: 'f,
        Self: 'f,
    {
        Box::pin(async move {
            let last = &r.messages.last().unwrap().content;
            let evt = if last == ROOT {
                LlmStreamEvent::ToolCall(ToolCall::new("parent-dispatch","task",json!({"jobs":ROLES.into_iter().map(|role|json!({"description":role,"role":role,"prompt":format!("inspect fixture {role}")})).collect::<Vec<_>>()}).to_string()))
            } else if r.messages.iter().any(|m| m.content == ROOT) {
                LlmStreamEvent::TextDelta("four reports received".into())
            } else if last.contains(PRIVATE_FILE) {
                tokio::select! {_ = cancel.cancelled()=>return Err(LlmError::Cancelled),p=self.0.acquire()=>p.unwrap().forget()}
                LlmStreamEvent::TextDelta("verified fixture present".into())
            } else {
                assert!(
                    last.starts_with("inspect fixture"),
                    "unexpected child request"
                );
                s.send(LlmStreamEvent::ReasoningDelta(PRIVATE_REASONING.into()))
                    .unwrap();
                LlmStreamEvent::ToolCall(ToolCall::new(
                    "child-read",
                    "read_file",
                    json!({"path":"fixture.txt"}).to_string(),
                ))
            };
            s.send(evt).unwrap();
            s.send(LlmStreamEvent::Done).unwrap();
            Ok(())
        })
    }
}

struct Scene(WorkbenchState, UiThemeMode);
impl Render for Scene {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        let owner = self.0.active_session_id.clone();
        let actions = super::AgentRunActions {
            select: Some(Rc::new(move |id, _, cx| {
                let _ = view.update(cx, |scene, cx| {
                    if scene.0.active_session_id == owner
                        && let Some(state) = scene.0.active_state_mut()
                    {
                        state.selected_work_run = id;
                        cx.notify();
                    }
                });
            })),
            ..Default::default()
        };
        div()
            .w_full()
            .max_w(px(440.))
            .h(px(640.))
            .child(super::render(
                Locale::ZhCn,
                self.0.active_state(),
                actions,
                &ThemeTokens::for_mode(self.1),
            ))
    }
}

// The GPUI inspection API accepts static selectors. This only interns a few per-test generated IDs.
fn selector(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

#[gpui_kit::test]
fn four_live_builtin_jobs_render_and_drill_down_before_completion_then_replay_in_their_owner(
    cx: &mut TestAppContext,
) {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("fixture.txt"), PRIVATE_FILE).unwrap();
    let store = Arc::new(FileSessionStore::open(tmp.path().join("sessions")).unwrap());
    let parent = SessionMeta::new(SessionId::generate(), "parent", &workspace, MODEL);
    store.save_meta(&parent).unwrap();
    let other = SessionMeta::new(SessionId::generate(), "another chat", &workspace, MODEL);
    store.save_meta(&other).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let cfg = AgentConfig::new(&workspace)
        .with_model(MODEL)
        .with_thinking_level(ThinkingLevel::High);
    let gates = Arc::new(Semaphore::new(0));
    let provider = Arc::new(Provider(gates.clone()));
    let mut tools = ToolRegistry::with_builtin();
    let task = SubagentTool::new(provider.clone(), MODEL, tools.clone())
        .with_workers(store.clone(), parent.clone());
    tools.register(Arc::new(task));
    let (cmd, inbox) = mpsc::unbounded_channel();
    let (events, mut out) = mpsc::unbounded_channel();
    let runtime = AgentRuntime::new_with_session(
        cfg.clone(),
        tools,
        provider,
        inbox,
        events,
        Conversation::new(cfg.system_prompt),
        Some(SessionPersistence::new(parent.id.clone(), store.clone())),
    );
    let handle = rt.spawn(runtime.run());
    cmd.send(UserCommand::SendMessage {
        content: ROOT.into(),
        images: vec![],
    })
    .unwrap();
    let (events, jobs, turn) = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(12), async {
            let mut log = Vec::new();
            let mut jobs = BTreeMap::new();
            loop {
                let event = out.recv().await.unwrap();
                let mut ready = None;
                if let AgentEvent::WorkUpdated { turn_id, job } = &event {
                    jobs.insert(job.id.as_str().to_owned(), job.clone());
                    if jobs.len() == 4
                        && jobs.values().all(|j| {
                            j.phase == WorkPhase::Running
                                && j.details
                                    .trace
                                    .iter()
                                    .any(|t| t.kind == WorkTraceKind::ToolFinished)
                        })
                    {
                        ready = Some(*turn_id);
                    }
                }
                log.push(event);
                if let Some(turn) = ready {
                    break (log, jobs, turn);
                }
            }
        })
        .await
        .expect("four simultaneously active jobs with genuine read receipts")
    });
    let first = jobs.values().next().unwrap();
    let id = first.id.clone();
    for j in jobs.values() {
        assert_eq!(j.details.model.as_deref(), Some(MODEL));
        assert!(ROLES.contains(&j.details.role.as_deref().unwrap()));
        assert!(j.worker.is_some());
        assert_eq!(j.details.thinking, Some(ThinkingLevel::High));
        assert!(j.details.started_at_ms.is_some());
        assert!(j.details.ended_at_ms.is_none());
    }
    let mut w = WorkbenchState::new(&workspace, MODEL);
    for m in [&other, &parent] {
        w.apply_bridge_event(BridgeEvent::SessionCreated { meta: m.clone() });
        w.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: m.clone(),
            records: vec![],
        });
    }
    for e in events {
        w.apply_bridge_event(BridgeEvent::Agent {
            session_id: parent.id.clone(),
            event: e,
        });
    }
    assert_eq!(w.active_session_id.as_ref(), Some(&parent.id));
    assert!(w.active_state().unwrap().todos.is_empty());
    cx.update(gpui_kit::init);
    let keep = Rc::new(RefCell::new(None));
    let save = keep.clone();
    let (_, v) = cx.add_window_view(|win, c| {
        let scene = c.new(|_| Scene(w, UiThemeMode::PiDark));
        save.replace(Some(scene.clone()));
        gpui_kit::base::Root::new(scene, win, c)
    });
    let scene = keep.borrow_mut().take().unwrap();
    v.simulate_resize(gpui_kit::size(px(500.), px(800.)));
    macro_rules! paint {
        () => {{
            v.update(|w, cx| w.draw(cx).clear(cx));
        }};
    }
    paint!();
    assert!(v.debug_bounds("agent-group-live").is_some());
    assert!(v.debug_bounds("agent-runs-empty").is_none());
    for job in jobs.values() {
        assert!(
            v.debug_bounds(selector(format!("agent-run-{}", job.id.as_str())))
                .is_some()
        );
        assert!(
            v.debug_bounds(selector(format!("agent-model-{}", job.id.as_str())))
                .is_some()
        );
    }
    let row = selector(format!("agent-run-{}", id.as_str()));
    let detail = selector(format!("agent-detail-{}", id.as_str()));
    let trace = selector(format!("agent-trace-{}-0", id.as_str()));
    let center = v.debug_bounds(row).unwrap().center();
    v.simulate_click(center, Default::default());
    paint!();
    assert!(v.debug_bounds(detail).is_some());
    assert!(v.debug_bounds(trace).is_some());
    scene.update(v, |s, cx| {
        s.0.select_session(&other.id);
        cx.notify();
    });
    paint!();
    assert!(v.debug_bounds("agent-runs-empty").is_some());
    assert!(v.debug_bounds(detail).is_none());
    gates.add_permits(4);
    let events = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(12), async {
            let mut result = vec![];
            loop {
                let e = out.recv().await.unwrap();
                let end = matches!(e, AgentEvent::TurnCompleted { .. });
                result.push(e);
                if end {
                    break result;
                }
            }
        })
        .await
        .unwrap()
    });
    scene.update(v, |s, cx| {
        for e in events {
            s.0.apply_bridge_event(BridgeEvent::Agent {
                session_id: parent.id.clone(),
                event: e,
            });
        }
        cx.notify();
    });
    paint!();
    assert!(
        v.debug_bounds("agent-runs-empty").is_some(),
        "background receipts must not enter the selected chat"
    );
    scene.update(v, |s, cx| {
        s.0.select_session(&parent.id);
        cx.notify();
    });
    paint!();
    assert!(v.debug_bounds(detail).is_some());
    assert!(v.debug_bounds("agent-result").is_some());
    let records = store.load_records(&parent.id).unwrap();
    let recovered = crate::state::AppState::from_meta_and_records(&parent, &records);
    let saved = &recovered.work_runs[&turn];
    assert_eq!(saved.len(), 4);
    for job in saved {
        assert_eq!(job.phase, WorkPhase::Returned);
        assert!(job.details.ended_at_ms >= job.details.started_at_ms);
        assert_eq!(
            job.details.report.as_deref(),
            Some("verified fixture present")
        );
        let starts = job
            .details
            .trace
            .iter()
            .find(|s| s.kind == WorkTraceKind::ToolStarted)
            .unwrap();
        let finishes = job
            .details
            .trace
            .iter()
            .find(|s| s.kind == WorkTraceKind::ToolFinished)
            .unwrap();
        assert_eq!(starts.label.as_deref(), Some("read_file"));
        assert!(starts.call.is_some());
        assert_eq!(starts.call, finishes.call);
        assert_eq!(job.details.steps, 2);
        assert_eq!(job.details.tool_calls, 1);
        let safe = serde_json::to_string(&job.details).unwrap();
        assert!(!safe.contains(PRIVATE_FILE));
        assert!(!safe.contains(PRIVATE_REASONING));
    }
    let (fork, _) = store
        .fork_at_turn(&parent.id, 0, false, "before delegation")
        .unwrap();
    assert!(
        store
            .load_records(&fork.id)
            .unwrap()
            .iter()
            .all(|r| !matches!(r, SessionRecord::WorkUpdated { .. }))
    );
    let (full, _) = store
        .fork_at_turn(&parent.id, 0, true, "with delegation")
        .unwrap();
    assert_eq!(
        crate::state::AppState::from_meta_and_records(
            &full,
            &store.load_records(&full.id).unwrap()
        )
        .work_runs[&turn],
        *saved
    );
    scene.update(v, |s, cx| {
        let mut fresh = WorkbenchState::new(&workspace, MODEL);
        fresh.apply_bridge_event(BridgeEvent::SessionOpened {
            meta: parent.clone(),
            records,
        });
        // A stale busy event cannot revive an already-settled row in the same parent.
        fresh.apply_bridge_event(BridgeEvent::Agent {
            session_id: parent.id.clone(),
            event: AgentEvent::WorkUpdated {
                turn_id: turn,
                job: first.clone(),
            },
        });
        s.0 = fresh;
        cx.notify();
    });
    paint!();
    assert!(v.debug_bounds("agent-group-history").is_some());
    assert!(v.debug_bounds("agent-group-live").is_none());
    let center = v.debug_bounds(row).unwrap().center();
    v.simulate_click(center, Default::default());
    paint!();
    assert!(v.debug_bounds("agent-result").is_some());
    // Start a different real parent turn and cancel it while all four children
    // are blocked inside the fake model. Never turn a cancellation into a report.
    cmd.send(UserCommand::SendMessage {
        content: ROOT.into(),
        images: vec![],
    })
    .unwrap();
    let cancelled_turn = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(12), async {
            let mut active = std::collections::HashSet::new();
            loop {
                if let AgentEvent::WorkUpdated { turn_id, job } = out.recv().await.unwrap()
                    && turn_id != turn
                    && job.phase == WorkPhase::Running
                    && job.details.tool_calls > 0
                {
                    active.insert(job.id);
                    if active.len() == 4 {
                        break turn_id;
                    }
                }
            }
        })
        .await
        .expect("all four children started in second turn")
    });
    cmd.send(UserCommand::CancelCurrentTurn).unwrap();
    rt.block_on(async{tokio::time::timeout(Duration::from_secs(12),async{
        loop {if matches!(out.recv().await.unwrap(),AgentEvent::TurnCancelled{turn_id} if turn_id==cancelled_turn){break;}}
    }).await.expect("parent cancellation completed")});
    let ended = crate::state::AppState::from_meta_and_records(
        &parent,
        &store.load_records(&parent.id).unwrap(),
    );
    let cancelled = &ended.work_runs[&cancelled_turn];
    assert_eq!(cancelled.len(), 4);
    assert!(cancelled.iter().all(|j| j.phase == WorkPhase::Cancelled
        && j.details.report.is_none()
        && j.details.ended_at_ms.is_some()));
    assert!(
        ended.work_runs[&turn]
            .iter()
            .all(|j| j.phase == WorkPhase::Returned)
    );
    cmd.send(UserCommand::Shutdown).unwrap();
    rt.block_on(handle).unwrap().unwrap();
}
