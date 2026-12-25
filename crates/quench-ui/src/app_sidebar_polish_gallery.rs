//! Hidden native gallery of the actual Quench workbench, with synthetic in-memory data.
//! No bridge, tracker, tray, provider connection, installed application or user data.
use super::*;
use gpui_kit::{Bounds, WindowBounds, point, size};
use std::cell::RefCell;

fn fixture(window: &mut Window, cx: &mut Context<QuenchApp>) -> QuenchApp {
    let mut app = QuenchApp::build::<false>(
        AgentConfig::new("synthetic-workspace"),
        false,
        Default::default(),
        window,
        cx,
    );
    let wb = &mut app.workbench;
    wb.projects = vec![
        quench_core::projects::ProjectRecord::new(
            "quench-fixture",
            "Quench Studio",
            "synthetic-workspace",
        ),
        quench_core::projects::ProjectRecord::new("web-fixture", "Web playground", "synthetic-web"),
        quench_core::projects::ProjectRecord::new(
            "empty-fixture",
            "Archive research",
            "synthetic-empty",
        ),
    ];
    wb.projects[0].pinned = true;
    let active = SessionId("gallery-active".into());
    for (idx, (id, project, title, state, archived, pinned)) in [
        (
            "gallery-active",
            "synthetic-workspace",
            "Improve the workspace UI",
            quench_core::AgentState::Idle,
            false,
            true,
        ),
        (
            "gallery-running",
            "synthetic-workspace",
            "Run cross-platform regressions",
            quench_core::AgentState::Thinking,
            false,
            false,
        ),
        (
            "gallery-approval",
            "synthetic-workspace",
            "Review changes before applying",
            quench_core::AgentState::AwaitingApproval,
            false,
            false,
        ),
        (
            "gallery-long",
            "synthetic-workspace",
            "A deliberately long session name for narrow sidebar clipping",
            quench_core::AgentState::Idle,
            false,
            false,
        ),
        (
            "gallery-web",
            "synthetic-web",
            "Component accessibility review",
            quench_core::AgentState::Idle,
            false,
            false,
        ),
        (
            "gallery-archived",
            "synthetic-web",
            "Earlier design notes",
            quench_core::AgentState::Idle,
            true,
            false,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let meta: quench_core::SessionMeta = serde_json::from_value(serde_json::json!({
            "id":id, "title":title, "workspace":project, "primary_workspace":project,
            "model":"fixture", "created_at_ms":1, "updated_at_ms":1000+idx,
            "prompt_tokens":0, "completion_tokens":0, "archived":archived, "pinned":pinned
        }))
        .unwrap();
        let mut chat = crate::state::AppState::new(project, "fixture-model");
        chat.agent_state = state;
        if id == active.as_str() {
            chat.submit_user_message("Polish the sidebar and settings, retaining every workflow.")
                .unwrap();
            chat.apply_event(AgentEvent::TextDelta {
                turn_id: 1,
                delta: "The audit is complete. We can improve hierarchy, interaction feedback and the compact layout without changing existing permissions or saved preferences.".into()
            });
            chat.apply_event(AgentEvent::TurnCompleted {
                turn_id: 1,
                final_text: "The audit is complete. We can improve hierarchy, interaction feedback and the compact layout without changing existing permissions or saved preferences.".into()
            });
        }
        wb.states.insert(meta.id.clone(), chat);
        wb.sessions.push(meta);
    }
    wb.active_session_id = Some(active);
    wb.sidebar_collapsed = false;
    wb.sidebar_width = 244.;
    wb.workspace_tree_files = [
        "Cargo.toml",
        "README.md",
        "crates/quench-core/src/runtime.rs",
        "crates/quench-ui/src/app.rs",
        "crates/quench-ui/src/views/settings.rs",
        "docs/design.md",
        "src/very_long_file_name_to_verify_elision.rs",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    wb.workspace_git_status = Some(serde_json::from_value(serde_json::json!({
        "base_branch":"main", "total_insertions":67, "total_deletions":14,
        "files":[
            {"path":"crates/quench-ui/src/views/settings.rs","status":"M","insertions":42,"deletions":12},
            {"path":"docs/design.md","status":"A","insertions":25,"deletions":0},
            {"path":"README.md","status":"M","insertions":0,"deletions":2}
        ]
    })).unwrap());
    app.initial_sessions_loaded = true;
    app.sync_scroller(WorkbenchEffect::default(), cx);
    app
}

#[test]
#[ignore = "opt-in hidden Windows GPU capture of production sidebar shells with synthetic data"]
fn capture_native_sidebar_polish_gallery() {
    let dir = PathBuf::from(
        std::env::var_os("QUENCH_SIDEBAR_POLISH_CAPTURE").expect("explicit output directory"),
    );
    std::fs::create_dir_all(&dir).unwrap();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            let slot = Rc::new(RefCell::new(None));
            let mounted = slot.clone();
            let h = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(-10000.), px(-10000.)),
                            size(px(1440.), px(880.)),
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
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                for (width, height, mode, locale, label, left_width, right_width) in [
                    (
                        1440.,
                        880.,
                        UiThemeMode::PiDark,
                        Locale::ZhCn,
                        "dark-wide",
                        248.,
                        430.,
                    ),
                    (
                        1080.,
                        760.,
                        UiThemeMode::PureWhite,
                        Locale::En,
                        "light-compact",
                        200.,
                        315.,
                    ),
                ] {
                    cx.update(|cx| crate::theme::apply_to_gpui(mode, cx));
                    cx.update_window(h.into(), |_, w, cx| {
                        w.resize(size(px(width), px(height)));
                        app.update(cx, |a, cx| {
                            a.workbench.theme_mode = mode;
                            a.workbench.locale = locale;
                            a.workbench.language_setting = LanguageSetting::Fixed(locale);
                            a.pending_placeholder_sync = true;
                            a.workbench.sidebar_width = left_width;
                            a.workbench
                                .set_drawer_width_for_viewport(right_width, width);
                            a.workbench.close_drawer();
                            cx.notify();
                        });
                    })
                    .unwrap();
                    cx.background_executor()
                        .timer(Duration::from_millis(180))
                        .await;
                    for page in [
                        None,
                        Some(WorkDrawerTab::Home),
                        Some(WorkDrawerTab::Files),
                        Some(WorkDrawerTab::Review),
                        Some(WorkDrawerTab::Worktree),
                        Some(WorkDrawerTab::Terminal),
                        Some(WorkDrawerTab::Subagents),
                        Some(WorkDrawerTab::Browser),
                    ] {
                        let stem = page.map(|p| format!("{p:?}")).unwrap_or("LeftRail".into());
                        cx.update_window(h.into(), |_, w, cx| {
                            app.update(cx, |a, cx| {
                                if let Some(p) = page {
                                    a.workbench.open_drawer(p);
                                } else {
                                    a.workbench.close_drawer();
                                }
                                cx.notify();
                            });
                            w.refresh();
                            for _ in 0..3 {
                                w.draw(cx).clear(cx);
                            }
                        })
                        .unwrap();
                        cx.background_executor()
                            .timer(Duration::from_millis(80))
                            .await;
                        let im = cx
                            .update_window(h.into(), |_, w, cx| {
                                w.refresh();
                                for _ in 0..3 {
                                    w.draw(cx).clear(cx);
                                }
                                w.render_to_image().unwrap()
                            })
                            .unwrap();
                        assert!(
                            im.pixels().any(|p| p != im.get_pixel(0, 0)),
                            "blank {stem}/{label}"
                        );
                        im.save(dir.join(format!("{stem}-{label}.png"))).unwrap();
                    }
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}
