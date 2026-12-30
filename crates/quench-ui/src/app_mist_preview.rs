//! Hidden native captures and frame-cost measurement of the complete Mist workbench.
//! Synthetic in-memory data only: no bridge, provider, tray, store or user files.
use super::*;
use crate::state::{AppState, TimelineItem, ToolCardStatus, UiStyle};
use gpui_kit::{Bounds, WindowBounds, point, size};
use quench_core::{AgentState, TodoItem, TodoStatus};
use std::cell::RefCell;

const PROJECT: &str = "C:/work/quench";
const OTHER: &str = "C:/work/调系统";

fn todo(content: &str, status: TodoStatus) -> TodoItem {
    TodoItem {
        content: content.into(),
        status,
    }
}

fn tool(id: u64, name: &str, summary: &str, status: ToolCardStatus) -> TimelineItem {
    TimelineItem::ToolCallCard {
        id,
        turn_id: 1,
        call_id: format!("call-{id}"),
        tool_name: name.into(),
        summary: summary.into(),
        file_path: Some(summary.into()),
        line: None,
        arguments_pretty: "{}".into(),
        status,
        expanded: false,
        duration_ms: (status != ToolCardStatus::Running).then_some(6_000),
        output: String::new(),
        command_output: String::new(),
        command_output_truncated: false,
        started_at: None,
    }
}

fn answer(id: u64, text: &str) -> TimelineItem {
    TimelineItem::AssistantMessage {
        id,
        turn_id: 1,
        text: text.into(),
        reasoning: String::new(),
        reasoning_expanded: false,
        streaming: false,
        elapsed_ms: None,
        turn_tokens: None,
    }
}

fn running_chat() -> AppState {
    let mut chat = AppState::new(PROJECT, "deepseek");
    chat.submit_user_message("登录续期失败以后，用户的会话直接没了。查一下原因，给个最小修复。")
        .unwrap();
    chat.items.push(tool(
        11,
        "grep_search",
        "refresh(",
        ToolCardStatus::Succeeded,
    ));
    chat.items.push(tool(
        12,
        "read_file",
        "src/session.rs",
        ToolCardStatus::Succeeded,
    ));
    chat.items.push(tool(
        13,
        "read_file",
        "src/client.rs",
        ToolCardStatus::Succeeded,
    ));
    chat.items.push(tool(
        16,
        "read_file",
        "tests/session_test.rs",
        ToolCardStatus::Succeeded,
    ));
    chat.items.push(answer(
        14,
        "原因在 `refresh()` 的执行顺序：它先清空了当前会话，再去请求新令牌。只要请求失败，函数就提前返回，旧会话已经没有了。\n\n把两步对调就能解决：先拿到新令牌，成功后再替换。失败时原会话保持不变，用户可以重试。",
    ));
    chat.items.push(tool(
        15,
        "edit_file",
        "src/session.rs",
        ToolCardStatus::Running,
    ));
    chat.agent_state = AgentState::ExecutingTool;
    chat.todo_turn_id = Some(1);
    chat.todos = vec![
        todo("找到会话丢失的位置", TodoStatus::Completed),
        todo("确认触发条件", TodoStatus::Completed),
        todo("修改续期逻辑", TodoStatus::InProgress),
        todo("补一个续期失败的测试", TodoStatus::Pending),
        todo("运行全部测试", TodoStatus::Pending),
    ];
    chat
}

fn meta(id: &str, project: &str, title: &str, hours: u64) -> quench_core::SessionMeta {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let at = now - hours * 3_600_000;
    let mut meta = quench_core::SessionMeta::new(SessionId(id.into()), title, project, "deepseek");
    meta.created_at_ms = at;
    meta.updated_at_ms = at;
    meta.last_user_message_at_ms = at;
    meta
}

fn fixture(window: &mut Window, cx: &mut Context<QuenchApp>) -> QuenchApp {
    let mut app = QuenchApp::build::<false>(
        AgentConfig::new(PROJECT),
        false,
        Default::default(),
        window,
        cx,
    );
    let wb = &mut app.workbench;
    wb.locale = Locale::ZhCn;
    wb.settings_onboarding = false;
    wb.sessions = vec![
        meta("main", PROJECT, "修复续期失败后会话丢失", 0),
        meta("search", PROJECT, "给设置页加搜索", 1),
        meta("ci", PROJECT, "整理 CI 的缓存配置", 26),
        meta("coaster", OTHER, "过山车物理参数调整", 3),
        meta("park", OTHER, "模拟真实游乐场", 72),
    ];
    wb.states.insert(SessionId("main".into()), running_chat());
    let mut search = AppState::new(PROJECT, "deepseek");
    search.agent_state = AgentState::Thinking;
    search.todos = vec![
        todo("a", TodoStatus::Completed),
        todo("b", TodoStatus::Completed),
        todo("c", TodoStatus::Completed),
        todo("d", TodoStatus::InProgress),
    ];
    wb.states.insert(SessionId("search".into()), search);
    let mut coaster = AppState::new(OTHER, "deepseek");
    coaster.agent_state = AgentState::AwaitingApproval;
    coaster.todos = vec![
        todo("a", TodoStatus::Completed),
        todo("b", TodoStatus::InProgress),
    ];
    wb.states.insert(SessionId("coaster".into()), coaster);
    wb.active_session_id = Some(SessionId("main".into()));
    wb.sidebar_collapsed = false;
    wb.sidebar_width = 264.;
    wb.ui_style = UiStyle::Mist;
    wb.theme_mode = UiThemeMode::MistLight;
    // These folders are invented; keep the off-thread check from reporting them as deleted.
    app.workspace_presence.in_flight = true;
    app.pending_placeholder_sync = true;
    app.initial_sessions_loaded = true;
    app.sync_scroller(WorkbenchEffect::RESET, cx);
    app
}

fn review_request() -> quench_core::ApprovalRequest {
    quench_core::ApprovalRequest {
        turn_id: 1,
        call_id: "call-15".into(),
        kind: quench_core::ApprovalKind::Diff {
            tool_name: "edit_file".into(),
            preview: quench_core::DiffPreview {
                display_path: "src/session.rs".into(),
                unified_diff: "--- a/src/session.rs\n+++ b/src/session.rs\n@@ -86,6 +86,7 @@\n pub async fn refresh(&mut self) -> Result<()> {\n-    self.session = None;\n-    let token = self.client.renew().await?;\n+    let token = self.client.renew().await?;\n+    // 续期成功后再替换，失败时保留原会话\n+    self.session.replace(Session::new(token));\n     self.store.save(&self.session).await\n }\n".into(),
                additions: 3,
                deletions: 2,
                base_sha256: None,
            },
        },
    }
}

fn mount(cx: &mut App, bounds: (f32, f32)) -> (gpui_kit::AnyWindowHandle, Entity<QuenchApp>) {
    let slot = Rc::new(RefCell::new(None));
    let mounted = slot.clone();
    let handle = cx
        .open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(-10000.), px(-10000.)),
                    size(px(bounds.0), px(bounds.1)),
                ))),
                show: false,
                focus: false,
                ..window_options()
            },
            move |w, cx| {
                let app = cx.new(|cx| fixture(w, cx));
                mounted.replace(Some(app.clone()));
                cx.new(|cx| gpui_kit::base::Root::new(app, w, cx))
            },
        )
        .unwrap();
    let app = slot.take().unwrap();
    (handle.into(), app)
}

type Setup = fn(&mut QuenchApp, &mut Context<QuenchApp>);

#[test]
#[ignore = "opt-in hidden Windows GPU capture of the complete Mist shell with synthetic data"]
fn capture_mist_workbench() {
    let dir =
        PathBuf::from(std::env::var_os("QUENCH_MIST_PREVIEW").expect("explicit output directory"));
    std::fs::create_dir_all(&dir).unwrap();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            crate::theme::apply_to_gpui(UiThemeMode::MistLight, cx);
            let (h, app) = mount(cx, (1440., 900.));
            cx.spawn(async move |cx| {
                let scenes: [(&str, UiThemeMode, Setup); 9] = [
                    ("run", UiThemeMode::MistLight, |_, _| {}),
                    ("steps", UiThemeMode::MistLight, |app, _| {
                        app.workbench.active_state_mut().unwrap().todos_expanded = true;
                    }),
                    ("panel", UiThemeMode::MistLight, |app, _| {
                        app.workbench.active_state_mut().unwrap().todos_expanded = false;
                        app.workbench.drawer_width = 330.;
                        app.workbench.open_drawer(WorkDrawerTab::Home);
                    }),
                    ("collapsed", UiThemeMode::MistLight, |app, _| {
                        app.workbench.sidebar_collapsed = true;
                        app.workbench.drawer_width = 480.;
                        app.workbench.open_drawer(WorkDrawerTab::Files);
                    }),
                    ("review", UiThemeMode::MistLight, |app, _| {
                        app.workbench.sidebar_collapsed = false;
                        app.workbench.close_drawer();
                        let state = app.workbench.active_state_mut().unwrap();
                        state.agent_state = AgentState::AwaitingApproval;
                        state.pending_approval = Some(review_request());
                    }),
                    ("review-dark", UiThemeMode::MistDark, |_, _| {}),
                    ("run-dark", UiThemeMode::MistDark, |app, _| {
                        let state = app.workbench.active_state_mut().unwrap();
                        state.agent_state = AgentState::ExecutingTool;
                        state.pending_approval = None;
                    }),
                    ("home", UiThemeMode::MistLight, |app, cx| {
                        let wb = &mut app.workbench;
                        wb.sidebar_width = 252.;
                        let main = wb.states.get_mut(&SessionId("main".into())).unwrap();
                        main.agent_state = AgentState::AwaitingApproval;
                        main.pending_approval = Some(review_request());
                        let mut search = AppState::new(PROJECT, "deepseek");
                        for (i, file) in ["a.rs", "b.rs", "c.rs", "d.rs"].into_iter().enumerate() {
                            search.items.push(tool(
                                70 + i as u64,
                                "edit_file",
                                file,
                                ToolCardStatus::Succeeded,
                            ));
                        }
                        wb.states.insert(SessionId("search".into()), search);
                        wb.states.remove(&SessionId("coaster".into()));
                        wb.sessions[3] = meta("coaster", OTHER, "过山车物理参数调整", 25);
                        wb.latest_release = None;
                        let id = SessionId("fresh".into());
                        app.workbench.sessions.insert(
                            0,
                            quench_core::SessionMeta::new(
                                id.clone(),
                                quench_core::session::DEFAULT_SESSION_TITLE,
                                PROJECT,
                                "deepseek",
                            ),
                        );
                        app.workbench
                            .states
                            .insert(id.clone(), AppState::new(PROJECT, "deepseek"));
                        app.workbench.active_session_id = Some(id);
                        app.sync_scroller(WorkbenchEffect::RESET, cx);
                    }),
                    ("settings", UiThemeMode::MistLight, |app, _| {
                        app.workbench.settings_tab = SettingsTab::Appearance;
                        app.workbench.settings_open = true;
                    }),
                ];
                for (name, mode, setup) in scenes {
                    cx.update(|cx| crate::theme::apply_to_gpui(mode, cx));
                    cx.update_window(h, |_, w, cx| {
                        w.resize(size(px(1440.), px(900.)));
                        app.update(cx, |app, cx| {
                            app.workbench.theme_mode = mode;
                            setup(app, cx);
                            cx.notify();
                        });
                        for _ in 0..3 {
                            w.refresh();
                            w.draw(cx).clear(cx);
                        }
                    })
                    .unwrap();
                    cx.background_executor()
                        .timer(Duration::from_millis(450))
                        .await;
                    let image = cx
                        .update_window(h, |_, w, cx| {
                            for _ in 0..3 {
                                w.refresh();
                                w.draw(cx).clear(cx);
                            }
                            w.render_to_image().unwrap()
                        })
                        .unwrap();
                    image.save(dir.join(format!("{name}.png"))).unwrap();
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}

fn add_sessions(app: &mut QuenchApp, count: u64, live: u64) {
    let wb = &mut app.workbench;
    for i in 0..count {
        wb.sessions.push(meta(
            &format!("old-{i}"),
            &format!("C:/work/project-{}", i % 30),
            &format!("历史任务 {i}"),
            80 + i,
        ));
    }
    for i in 0..live {
        wb.states
            .insert(SessionId(format!("old-{i}")), running_chat());
    }
}

/// A long conversation the way it really grows: many short turns, not one endless turn.
fn add_turns(app: &mut QuenchApp, turns: u64) {
    let state = app.workbench.active_state_mut().unwrap();
    state.items = Default::default();
    for turn in 0..turns {
        state.items.push(TimelineItem::UserMessage {
            id: 10_000 + turn * 4,
            text: format!("第 {turn} 个问题"),
            images: vec![],
        });
        let TimelineItem::ToolCallCard { .. } =
            tool(0, "read_file", "src/a.rs", ToolCardStatus::Succeeded)
        else {
            unreachable!()
        };
        for (offset, mut item) in [
            tool(0, "read_file", "src/a.rs", ToolCardStatus::Succeeded),
            answer(
                0,
                "长对话中的一段回答，用来检查虚拟列表是否只处理可见内容。",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            match &mut item {
                TimelineItem::ToolCallCard { id, turn_id, .. }
                | TimelineItem::AssistantMessage { id, turn_id, .. } => {
                    *id = 10_001 + turn * 4 + offset as u64;
                    *turn_id = 100 + turn;
                }
                _ => {}
            }
            state.items.push(item);
        }
    }
}

#[test]
#[ignore = "opt-in CPU cost of full workbench frames with long histories; prints timings only"]
fn mist_frame_cost_against_the_steel_shell() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            let (h, app) = mount(cx, (1440., 900.));
            cx.spawn(async move |cx| {
                let stages: [(&str, Setup); 4] = [
                    ("small", |_, _| {}),
                    ("+3000 sessions", |app, _| add_sessions(app, 3_000, 0)),
                    ("+8 live", |app, _| {
                        for i in 0..8 {
                            app.workbench
                                .states
                                .insert(SessionId(format!("old-{i}")), running_chat());
                        }
                    }),
                    ("+2000 turns", |app, cx| {
                        add_turns(app, 2_000);
                        app.sync_scroller(WorkbenchEffect::RESET, cx);
                    }),
                ];
                for (stage, setup) in stages {
                    cx.update_window(h, |_, _, cx| {
                        app.update(cx, |app, cx| setup(app, cx));
                    })
                    .unwrap();
                    for (style, mode) in [
                        (UiStyle::TemperedSteel, UiThemeMode::TemperedSteelLight),
                        (UiStyle::Mist, UiThemeMode::MistLight),
                    ] {
                        cx.update(|cx| crate::theme::apply_to_gpui(mode, cx));
                        let mut costs = Vec::new();
                        for frame in 0..80 {
                            let cost = cx
                                .update_window(h, |_, w, cx| {
                                    app.update(cx, |app, cx| {
                                        app.workbench.ui_style = style;
                                        app.workbench.theme_mode = mode;
                                        cx.notify();
                                    });
                                    let begin = std::time::Instant::now();
                                    w.draw(cx).clear(cx);
                                    begin.elapsed()
                                })
                                .unwrap();
                            if frame >= 20 {
                                costs.push(cost);
                            }
                        }
                        costs.sort_unstable();
                        eprintln!(
                            "FRAME {stage} {style:?}: median={:?} p95={:?}",
                            costs[costs.len() / 2],
                            costs[costs.len() * 95 / 100]
                        );
                    }
                }
                // Scroll the long session list with real wheel input, one event per frame.
                let mut costs = Vec::new();
                for _ in 0..90 {
                    let cost = cx
                        .update_window(h, |_, w, cx| {
                            let begin = std::time::Instant::now();
                            w.dispatch_event(
                                gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                                    position: point(px(190.), px(500.)),
                                    delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(-60.))),
                                    ..Default::default()
                                }),
                                cx,
                            );
                            w.refresh();
                            w.draw(cx).clear(cx);
                            begin.elapsed()
                        })
                        .unwrap();
                    costs.push(cost);
                }
                costs.sort_unstable();
                eprintln!(
                    "FRAME wheel-scrolling 3000 sessions Mist: median={:?} p95={:?}",
                    costs[costs.len() / 2],
                    costs[costs.len() * 95 / 100]
                );
                if let Some(dir) = std::env::var_os("QUENCH_MIST_PREVIEW") {
                    let image = cx
                        .update_window(h, |_, w, cx| {
                            w.refresh();
                            w.draw(cx).clear(cx);
                            w.render_to_image().unwrap()
                        })
                        .unwrap();
                    image.save(PathBuf::from(dir).join("scrolled.png")).unwrap();
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}
