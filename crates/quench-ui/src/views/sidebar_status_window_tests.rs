use super::tests::fixture_session;
use super::*;
use crate::state::{AppState, UiThemeMode};
use gpui_kit::{AppContext as _, Context, Render, TestAppContext};
use quench_core::AgentState;

struct Sessions {
    actions: SidebarActions,
    workbench: WorkbenchState,
    mode: UiThemeMode,
    width: f32,
}

impl Render for Sessions {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rows = div().flex().flex_col().w(px(self.width));
        for meta in &self.workbench.sessions {
            let active = self.workbench.active_session_id.as_ref() == Some(&meta.id);
            let status = self.workbench.session_status_for_meta(meta);
            rows = rows.child(session_row(
                Locale::ZhCn,
                meta,
                "fixture",
                RowView {
                    steps: None,
                    row_height: session_row_height(self.width),
                    stack_metadata: stack_metadata(self.width, 1.),
                    active,
                    animate_running: !cx.reduce_motion()
                        && self
                            .workbench
                            .settings
                            .sidebar_running_indicators
                            .unwrap_or(true),
                    show_updated: false,
                    status,
                    renaming: false,
                    menu_open: false,
                    dirty: None,
                },
                self.actions.project_name_input.clone(),
                &self.actions,
                &ThemeTokens::for_mode(self.mode),
            ));
        }
        rows
    }
}

fn fixture_workbench() -> WorkbenchState {
    let mut wb = WorkbenchState::new("repo", "fixture");
    for (id, agent_state) in [
        ("live", AgentState::Thinking),
        ("unread", AgentState::Idle),
        ("idle", AgentState::Idle),
        ("approval", AgentState::AwaitingApproval),
        ("error", AgentState::Idle),
    ] {
        let mut meta = fixture_session(
            id,
            "repo",
            "A long session title that must ellipsize without pushing the actions offscreen",
            42,
            false,
        );
        meta.completion_receipt.set_unread(id == "unread");
        let mut state = AppState::new("repo", "fixture");
        state.agent_state = agent_state;
        state.has_error = id == "error";
        wb.states.insert(meta.id.clone(), state);
        wb.sessions.push(meta);
    }
    wb
}

/// A full production rail with private in-memory callbacks, no folder picker or real settings.
struct RailProbe {
    wb: WorkbenchState,
    actions: SidebarActions,
    rename: Entity<InputState>,
    filter: Entity<InputState>,
    width: f32,
    mode: UiThemeMode,
}
impl Render for RailProbe {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        super::render(
            &self.wb,
            "fixture",
            self.rename.clone(),
            self.filter.clone(),
            self.actions.clone(),
            &ThemeTokens::for_mode(self.mode),
            self.width,
            w,
            cx,
        )
    }
}

#[gpui_kit::test]
fn rail_destinations_and_footer_remain_actionable_across_widths(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for (width, mode) in [(180., UiThemeMode::PureWhite), (320., UiThemeMode::PiDark)] {
        let calls = Rc::new(std::cell::RefCell::new(Vec::new()));
        let labels = calls.clone();
        let (_, v) = cx.add_window_view(move |w, cx| {
            let view = cx.new(|cx| {
                let mut actions = noop_actions(cx.new(|cx| InputState::new(w, cx)));
                let pressed = labels.clone();
                actions.new_task = Rc::new(move |_, _| pressed.borrow_mut().push("new"));
                let pressed = labels.clone();
                actions.open_scheduled_tasks =
                    Rc::new(move |_, _| pressed.borrow_mut().push("schedule"));
                let pressed = labels.clone();
                actions.updates = Rc::new(move |_, _| pressed.borrow_mut().push("version"));
                RailProbe {
                    wb: fixture_workbench(),
                    actions,
                    width,
                    mode,
                    rename: cx.new(|cx| InputState::new(w, cx)),
                    filter: cx.new(|cx| InputState::new(w, cx)),
                }
            });
            gpui_kit::base::Root::new(view, w, cx)
        });
        v.update(|w, cx| w.draw(cx).clear(cx));
        let search = v.debug_bounds("rail-search-field").unwrap();
        for id in [
            "sidebar-nav-new-task",
            "sidebar-nav-scheduled",
            "rail-version-label",
        ] {
            let hit = v.debug_bounds(id).expect(id);
            assert!(hit.size.width > px(12.) && hit.size.width <= px(width));
            if id == "rail-version-label" {
                assert!(hit.top() >= search.bottom());
            } else {
                assert!(hit.bottom() <= search.top());
            }
            v.simulate_click(hit.center(), Default::default());
            v.update(|w, cx| w.draw(cx).clear(cx));
        }
        assert_eq!(&*calls.borrow(), &["new", "schedule", "version"]);
        // A pointer press on a native GPUI button does not steal text focus.
        // Traverse the real keyboard stops and activate the two destinations.
        calls.borrow_mut().clear();
        for _ in 0..24 {
            v.update(|w, cx| {
                w.focus_next(cx);
                w.draw(cx).clear(cx);
            });
            let key = gpui_kit::Keystroke::parse("enter").unwrap();
            v.simulate_event(gpui_kit::KeyDownEvent {
                keystroke: key.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            v.simulate_event(gpui_kit::KeyUpEvent { keystroke: key });
            let seen = calls.borrow();
            if seen.contains(&"new") && seen.contains(&"schedule") {
                break;
            }
        }
        let seen = calls.borrow();
        assert!(
            seen.contains(&"new") && seen.contains(&"schedule"),
            "keyboard did not reach both destinations: {seen:?}"
        );
    }
}

#[gpui_kit::test]
fn rail_empty_add_and_project_disclosure_work_in_compact_and_roomy_modes(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for (width, mode) in [
        (180., UiThemeMode::PiDark),
        (200., UiThemeMode::PureWhite),
        (248., UiThemeMode::PiDark),
        (320., UiThemeMode::PureWhite),
    ] {
        let (_, v) = cx.add_window_view(move |w, cx| {
            cx.set_reduce_motion(true);
            let view = cx.new(|cx: &mut Context<RailProbe>| {
                let mut actions = noop_actions(cx.new(|cx| InputState::new(w, cx)));
                let owner = cx.weak_entity();
                actions.projects = Rc::new(move |_, cx| {
                    let _ = owner.update(cx, |rail, cx| {
                        let mut project = ProjectRecord::new(
                            "sample-project",
                            "Quench Studio",
                            "very-long-local-project-name",
                        );
                        project.pinned = true;
                        rail.wb.projects.push(project);
                        rail.wb.sessions.push(fixture_session(
                            "sample",
                            "very-long-local-project-name",
                            "多语言示例 Session 名称",
                            1,
                            false,
                        ));
                        cx.notify();
                    });
                });
                let owner = cx.weak_entity();
                actions.project = Rc::new(move |path, cx| {
                    let _ = owner.update(cx, |rail, cx| {
                        if rail.wb.settings.collapsed_projects.contains(&path) {
                            rail.wb.settings.collapsed_projects.retain(|p| p != &path);
                        } else {
                            rail.wb.settings.collapsed_projects.push(path);
                        }
                        cx.notify();
                    });
                });
                RailProbe {
                    wb: WorkbenchState::new("repo", "fixture"),
                    actions,
                    width,
                    mode,
                    rename: cx.new(|cx| InputState::new(w, cx)),
                    filter: cx.new(|cx| InputState::new(w, cx)),
                }
            });
            gpui_kit::base::Root::new(view, w, cx)
        });
        v.update(|w, cx| w.draw(cx).clear(cx));
        let cta = v.debug_bounds("rail-empty-add-cta").unwrap();
        v.simulate_click(cta.center(), Default::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert!(v.debug_bounds("rail-empty-projects").is_none());
        for (before, after) in [(true, false), (false, true)] {
            assert_eq!(
                v.debug_bounds("session-title-preview-sample").is_some(),
                before
            );
            let toggle = v
                .debug_bounds("rail-project-toggle-very-long-local-project-name")
                .unwrap();
            assert!(toggle.size.width > px(48.) && toggle.right() < px(width));
            let title = v
                .debug_bounds("rail-project-name-very-long-local-project-name")
                .unwrap();
            assert!(
                title.size.width >= px(if width >= 248. { 85. } else { 52. }),
                "project name hit area too small at {width}: {:?}",
                title.size.width
            );
            v.simulate_click(toggle.center(), Default::default());
            v.update(|w, cx| w.draw(cx).clear(cx));
            assert_eq!(
                v.debug_bounds("session-title-preview-sample").is_some(),
                after
            );
        }
    }
}

#[gpui_kit::test]
fn rail_timestamps_reflow_and_orphans_preserve_footer_and_session_access(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for (width, mode) in [
        (180., UiThemeMode::PureWhite),
        (260., UiThemeMode::PiDark),
        (320., UiThemeMode::PiDark),
    ] {
        let selected = Rc::new(std::cell::RefCell::new(None));
        let pressed = selected.clone();
        let (_, v) = cx.add_window_view(move |w, cx| {
            cx.set_reduce_motion(true);
            let rail = cx.new(|cx| {
                let mut actions = noop_actions(cx.new(|cx| InputState::new(w, cx)));
                actions.select = Rc::new(move |id, _, _| *pressed.borrow_mut() = Some(id));
                let mut wb = WorkbenchState::new("fixture", "fixture");
                wb.settings.sidebar_session_timestamps = Some(true);
                wb.sessions.push(fixture_session(
                    "long",
                    "group",
                    "非常长的会话名称 long localized title",
                    42,
                    false,
                ));
                for i in 0..12 {
                    wb.orphan_worktrees.push(WorktreeRecord {
                        short_id: format!("old-{i}"),
                        title: None,
                        branch: format!("quench/very-long-abandoned-branch-{i}"),
                        base_branch: "main".into(),
                        path: PathBuf::from("fixture"),
                        created_ms: 0,
                    });
                }
                RailProbe {
                    wb,
                    actions,
                    mode,
                    width,
                    rename: cx.new(|cx| InputState::new(w, cx)),
                    filter: cx.new(|cx| InputState::new(w, cx)),
                }
            });
            gpui_kit::base::Root::new(rail, w, cx)
        });
        v.update(|w, cx| w.draw(cx).clear(cx));
        let title = v.debug_bounds("session-title-preview-long").unwrap();
        let time = v
            .debug_bounds(if width < 280. {
                "rail-time-stacked-long"
            } else {
                "rail-time-inline-long"
            })
            .unwrap();
        let orphan_list = v.debug_bounds("rail-orphan-list").unwrap();
        let version = v.debug_bounds("rail-version-label").unwrap();
        assert!(orphan_list.size.height <= px(176.) && orphan_list.size.height > px(30.));
        assert!(title.bottom() < orphan_list.top() && orphan_list.bottom() <= version.top());
        assert!(title.size.width >= px(50.));
        if width < 280. {
            assert!(time.left() >= title.left() && time.right() <= title.right());
        } else {
            assert!(time.left() >= title.right());
        }
        v.simulate_click(title.center(), Default::default());
        assert_eq!(
            selected.borrow().as_ref().map(|id| id.as_str()),
            Some("long")
        );
    }
}

/// Mount the production project rail, not the isolated row fixture below. A busy,
/// pinned or explicitly inspected worker must not displace a normal row on page one.
#[gpui_kit::test]
fn sidebar_workers_do_not_displace_main_rows_in_the_mounted_rail(cx: &mut TestAppContext) {
    struct Rail {
        wb: WorkbenchState,
        actions: SidebarActions,
        rename: Entity<InputState>,
        filter: Entity<InputState>,
    }
    impl Render for Rail {
        fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            super::render(
                &self.wb,
                "test",
                self.rename.clone(),
                self.filter.clone(),
                self.actions.clone(),
                &ThemeTokens::for_mode(UiThemeMode::PiDark),
                260.,
                w,
                cx,
            )
        }
    }
    cx.update(gpui_kit::init);
    let (_, v) = cx.add_window_view(|w, cx| {
        cx.set_reduce_motion(true);
        let rail = cx.new(|cx| {
            let mut wb = WorkbenchState::new("test22", "test");
            let root = fixture_session("human", "test22", "子任务", 1, false);
            for i in 0..30 {
                let mut child = fixture_session(
                    &format!("child-{i}"),
                    "test22",
                    "Direct reading",
                    10 + i,
                    false,
                )
                .with_parent(&root.id);
                child.pinned = true;
                wb.sessions.push(child);
            }
            wb.active_session_id = Some(wb.sessions[0].id.clone());
            wb.sessions.push(root);
            Rail {
                wb,
                actions: noop_actions(cx.new(|cx| InputState::new(w, cx))),
                rename: cx.new(|cx| InputState::new(w, cx)),
                filter: cx.new(|cx| InputState::new(w, cx)),
            }
        });
        gpui_kit::base::Root::new(rail, w, cx)
    });
    v.update(|w, cx| w.draw(cx).clear(cx));
    assert!(v.debug_bounds("session-title-preview-human").is_some());
    for selector in [
        "session-title-preview-child-0",
        "session-title-preview-child-15",
        "session-title-preview-child-29",
    ] {
        assert!(v.debug_bounds(selector).is_none());
    }
}

#[gpui_kit::test]
fn switching_sessions_restores_saved_pane_geometry_in_a_mounted_window(cx: &mut TestAppContext) {
    // Use the real session rows as a switcher. The production workbench computes dock
    // targets from the restored layout; the mounted lanes make those bounds observable.
    struct Panes(Sessions);
    impl Render for Panes {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let layout = self.0.workbench.target_pane_layout(1280.);
            let lane = |id: &'static str, width| {
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .w(px(width))
                    .h(px(40.))
                    .flex_none()
            };
            let mut controls = div().w(px(260.)).flex().flex_col();
            for meta in self.0.workbench.sessions.iter().take(2) {
                controls = controls.child(session_row(
                    Locale::ZhCn,
                    meta,
                    "fixture",
                    RowView {
                        steps: None,
                        row_height: session_row_height(self.0.width),
                        stack_metadata: stack_metadata(self.0.width, 1.),
                        active: self.0.workbench.active_session_id.as_ref() == Some(&meta.id),
                        animate_running: !cx.reduce_motion()
                            && self
                                .0
                                .workbench
                                .settings
                                .sidebar_running_indicators
                                .unwrap_or(true),
                        show_updated: false,
                        status: SidebarStatus::Idle,
                        renaming: false,
                        menu_open: false,
                        dirty: None,
                    },
                    self.0.actions.project_name_input.clone(),
                    &self.0.actions,
                    &ThemeTokens::for_mode(self.0.mode),
                ));
            }
            div().flex().flex_col().w(px(1280.)).child(controls).child(
                div()
                    .flex()
                    .w_full()
                    .child(lane("saved-left", layout.left))
                    .child(lane("saved-center", layout.column()))
                    .child(lane("saved-right", layout.right)),
            )
        }
    }
    cx.update(gpui_kit::init);
    let (_, v) = cx.add_window_view(|w, cx| {
        let panes = cx.new(|cx: &mut Context<Panes>| {
            let view = cx.weak_entity();
            let mut workbench = fixture_workbench();
            let first = workbench.sessions[0].id.clone();
            let second = workbench.sessions[1].id.clone();
            for (id, left_closed, right) in [(&first, true, true), (&second, false, false)] {
                workbench.active_session_id = Some(id.clone());
                workbench.sidebar_collapsed = left_closed;
                workbench.drawer_open = right;
                workbench.set_drawer_width_for_viewport(384., 1280.);
                workbench.record_active_session_drawer_layout(1280.);
            }
            let mut actions = noop_actions(cx.new(|cx| InputState::new(w, cx)));
            actions.select = Rc::new(move |id, _, cx| {
                let _ = view.update(cx, |this, cx| {
                    assert!(this.0.workbench.select_session(&id).is_some());
                    this.0.workbench.restore_session_drawer_tab(&id);
                    cx.notify();
                });
            });
            Panes(Sessions {
                actions,
                workbench,
                mode: UiThemeMode::PureWhite,
                width: 210.,
            })
        });
        gpui_kit::base::Root::new(panes, w, cx)
    });
    v.update(|w, cx| w.draw(cx).clear(cx));
    let expected_left = v.debug_bounds("saved-left").unwrap().size.width;
    assert!(expected_left > px(100.));
    for (row, left, right) in [
        ("session-title-preview-live", px(0.), px(384.)),
        ("session-title-preview-unread", expected_left, px(0.)),
        ("session-title-preview-live", px(0.), px(384.)),
    ] {
        let hit = v.debug_bounds(row).unwrap().center();
        v.simulate_click(hit, Default::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert_eq!(v.debug_bounds("saved-left").unwrap().size.width, left);
        assert_eq!(v.debug_bounds("saved-right").unwrap().size.width, right);
        assert_eq!(
            v.debug_bounds("saved-center").unwrap().size.width,
            px(1280.) - left - right
        );
    }
}

#[gpui_kit::test]
fn desktop_navigation_mounted_sidebar_click_wins_over_delayed_startup(cx: &mut TestAppContext) {
    use crate::bridge::BridgeEvent;
    use crate::state::StartupNavigation;
    use crate::window_placement::{Tracker, load_viewed_session};
    let dir = tempfile::tempdir().unwrap();
    let tracker = Rc::new(Tracker::start(dir.path().into(), true).unwrap());
    cx.update(gpui_kit::init);
    let (_, v) = cx.add_window_view(|w, cx| {
        let tracker = tracker.clone();
        let rows = cx.new(|cx: &mut Context<Sessions>| {
            let view = cx.weak_entity();
            let mut actions = noop_actions(cx.new(|cx| InputState::new(w, cx)));
            actions.select = Rc::new(move |id, _, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.workbench.select_session(&id).unwrap();
                    tracker.viewed_session(this.workbench.active_session_id.clone());
                    let stale = this.workbench.sessions[0].id.clone();
                    this.workbench
                        .apply_bridge_event(BridgeEvent::DesktopSessionsLoaded {
                            sessions: this.workbench.sessions[..1].to_vec(),
                            initial: Some(stale.clone()),
                        });
                    assert_eq!(
                        this.workbench
                            .resolve_startup_selection(&mut false, Some(stale)),
                        StartupNavigation::Keep
                    );
                    assert_eq!(this.workbench.active_session_id.as_ref(), Some(&id));
                    cx.notify();
                });
            });
            Sessions {
                workbench: fixture_workbench(),
                actions,
                mode: UiThemeMode::PiDark,
                width: 220.,
            }
        });
        gpui_kit::base::Root::new(rows, w, cx)
    });
    v.update(|w, cx| w.draw(cx).clear(cx));
    let p = v
        .debug_bounds("session-title-preview-idle")
        .unwrap()
        .center();
    v.simulate_click(p, Default::default());
    let id = SessionId::new("idle").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while load_viewed_session(dir.path()).as_ref() != Some(&id) {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let fresh = fixture_workbench();
    assert_eq!(
        fresh.resolve_startup_selection(&mut false, load_viewed_session(dir.path())),
        StartupNavigation::Open(id)
    );
}

#[test]
fn status_icons_expose_localized_noninteractive_image_names() {
    use gpui_kit::{Element as _, Role, accesskit};
    let id = SessionId::new("probe").unwrap();
    let tokens = ThemeTokens::for_mode(UiThemeMode::PureWhite);
    for hidden in [SidebarStatus::Idle, SidebarStatus::Error] {
        assert!(session_status_badge(Locale::ZhCn, &id, hidden, false, &tokens).is_none());
    }
    for (status, label) in [
        (SidebarStatus::Running, "正在运行"),
        (SidebarStatus::Completed, "已完成"),
        (SidebarStatus::AwaitingApproval, "等待审批"),
    ] {
        let el = session_status_badge(Locale::ZhCn, &id, status, false, &tokens)
            .expect("visible badge")
            .into_element();
        let role = el
            .a11y_role()
            .expect("the icon must have an accessible role");
        let mut node = accesskit::Node::new(role);
        el.write_a11y_info(&mut node);
        assert_eq!(role, Role::Image);
        assert_eq!(node.label(), Some(label));
        assert!(!node.supports_action(accesskit::Action::Click));
    }
}

fn noop_actions(input: Entity<InputState>) -> SidebarActions {
    SidebarActions {
        project_name_input: input,
        load_more: Rc::new(|_, _| {}),
        toggle_archived: Rc::new(|_| {}),
        new_task: Rc::new(|_, _| {}),
        open_scheduled_tasks: Rc::new(|_, _| {}),
        projects: Rc::new(|_, _| {}),
        manage_projects: Rc::new(|_, _| {}),
        project_menu: Rc::new(|_, _, _| {}),
        dismiss_project_menu: Rc::new(|_, _, _| {}),
        rename_project: Rc::new(|_, _| {}),
        project_flags: Rc::new(|_, _, _, _| {}),
        remove_project: Rc::new(|_, _| {}),
        delete_workspace_sessions: Rc::new(|_, _, _| {}),
        register_project: Rc::new(|_, _| {}),
        updates: Rc::new(|_, _| {}),
        new_project_session: Rc::new(|_, _| {}),
        new_project_worktree_session: Rc::new(|_, _| {}),
        open_folder: Rc::new(|_, _| {}),
        open_in_editor: Rc::new(|_, _| {}),
        open_in_terminal: Rc::new(|_, _| {}),
        project: Rc::new(|_, _| {}),
        select: Rc::new(|_, _, _| {}),
        hover: Rc::new(|_, _, _, _| {}),
        toggle_menu: Rc::new(|_, _, _, _| {}),
        toggle_pin: Rc::new(|_, _, _| {}),
        export_markdown: Rc::new(|_, _, _| {}),
        start_rename: Rc::new(|_, _, _| {}),
        commit_rename: Rc::new(|_, _, _| {}),
        cancel_rename: Rc::new(|_, _| {}),
        delete: Rc::new(|_, _, _| {}),
        force_delete: Rc::new(|_, _, _| {}),
        cancel_delete: Rc::new(|_, _| {}),
        toggle_archive: Rc::new(|_, _, _| {}),
        fork: Rc::new(|_, _, _| {}),
        open_settings: Rc::new(|_, _| {}),
        adopt_orphan: Rc::new(|_, _, _| {}),
        clean_orphan: Rc::new(|_, _, _, _| {}),
    }
}

#[gpui_kit::test]
fn idle_rows_reclaim_badge_space_and_opening_an_unread_session_removes_its_mark(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    for (mode, reduce_motion, width) in [
        (UiThemeMode::PureWhite, true, 180.),
        (UiThemeMode::PiDark, false, 210.),
        (UiThemeMode::PiDark, true, 300.),
        (UiThemeMode::PureWhite, false, 300.),
    ] {
        let (_, vcx) = cx.add_window_view(move |w, cx| {
            cx.set_reduce_motion(reduce_motion);
            let sessions = cx.new(|cx: &mut Context<Sessions>| {
                let view = cx.weak_entity();
                let mut actions = noop_actions(cx.new(|cx| InputState::new(w, cx)));
                actions.select = Rc::new(move |id, _, cx| {
                    let _ = view.update(cx, |this, cx| {
                        assert!(this.workbench.select_session(&id).is_some());
                        cx.notify();
                    });
                });
                Sessions {
                    actions,
                    workbench: fixture_workbench(),
                    mode,
                    width,
                }
            });
            gpui_kit::base::Root::new(sessions, w, cx)
        });
        vcx.update(|w, cx| w.draw(cx).clear(cx));
        let line = vcx.debug_bounds("rail-session-line-idle").unwrap();
        assert_eq!(line.size.height, px(if width < 240. { 34. } else { 38. }));
        let idle_title = vcx.debug_bounds("session-title-preview-idle").unwrap();
        let live_title = vcx.debug_bounds("session-title-preview-live").unwrap();
        let completed_title = vcx.debug_bounds("session-title-preview-unread").unwrap();
        // The title reclaims the entire badge and the gap; trailing actions do not move.
        assert_eq!(live_title.origin.x, completed_title.origin.x);
        assert_eq!(
            idle_title.left() + px(SESSION_STATUS_SIZE + 8.),
            live_title.left()
        );
        assert_eq!(
            idle_title.size.width,
            live_title.size.width + px(SESSION_STATUS_SIZE + 8.)
        );
        assert_eq!(idle_title.right(), completed_title.right());
        assert!(vcx.debug_bounds("sidebar-status-idle-未运行").is_none());
        assert!(vcx.debug_bounds("sidebar-status-error-未运行").is_none());
        for (icon, title) in [
            ("sidebar-status-live-正在运行", "session-title-preview-live"),
            (
                "sidebar-status-unread-已完成",
                "session-title-preview-unread",
            ),
            (
                "sidebar-status-approval-等待审批",
                "session-title-preview-approval",
            ),
        ] {
            let badge = vcx.debug_bounds(icon).expect("visible status");
            assert_eq!(badge.size, gpui_kit::size(px(16.), px(16.)));
            assert!(badge.right() <= vcx.debug_bounds(title).unwrap().left());
        }
        for (icon, title) in [
            (
                "sidebar-diagnostic-error-错误",
                "session-title-preview-error",
            ),
            (
                "sidebar-diagnostic-approval-等待审批",
                "session-title-preview-approval",
            ),
        ] {
            assert!(
                vcx.debug_bounds(title).unwrap().right()
                    <= vcx.debug_bounds(icon).expect("diagnostic retained").left()
            );
        }
        let target = vcx.debug_bounds("sidebar-status-unread-已完成").unwrap();
        vcx.simulate_mouse_move(target.center(), None, Default::default());
        vcx.run_until_parked();
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        vcx.run_until_parked();
        vcx.update(|w, cx| w.draw(cx).clear(cx));
        assert!(vcx.debug_bounds("sidebar-status-tip-已完成").is_some());
        vcx.simulate_click(target.center(), Default::default());
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(vcx.debug_bounds("sidebar-status-unread-已完成").is_none());
        assert!(vcx.debug_bounds("sidebar-status-unread-未运行").is_none());
        assert!(vcx.debug_bounds("sidebar-status-live-正在运行").is_some());
        let read_title = vcx.debug_bounds("session-title-preview-unread").unwrap();
        assert_eq!(idle_title.left(), read_title.left());
        assert_eq!(idle_title.size.width, read_title.size.width);
        vcx.simulate_mouse_move(read_title.center(), None, Default::default());
        vcx.run_until_parked();
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(vcx.debug_bounds("sidebar-status-tip-未运行").is_none());
    }
}

#[cfg(windows)]
#[test]
#[ignore = "requires native Windows graphics and the bundled icon assets"]
fn sidebar_spinner_native_frames_without_state_changes() {
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, point, size};
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        time::Duration,
    };
    struct Badge {
        state: SidebarStatus,
        enabled: bool,
    }
    impl Render for Badge {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui_kit::white())
                .children(session_status_badge(
                    Locale::En,
                    &quench_core::SessionId::new("fixture").unwrap(),
                    self.state,
                    self.enabled && !cx.reduce_motion(),
                    &ThemeTokens::for_mode(UiThemeMode::PureWhite),
                ))
        }
    }
    let succeeded = Rc::new(Cell::new(false));
    let observed = succeeded.clone();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(false);
            let keep = Rc::new(RefCell::new(None));
            let holder = keep.clone();
            let h = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(px(180.), px(120.)),
                        ))),
                        focus: false,
                        show: false,
                        ..Default::default()
                    },
                    move |w, cx| {
                        let v = cx.new(|_| Badge {
                            state: SidebarStatus::Running,
                            enabled: true,
                        });
                        holder.replace(Some(v.clone()));
                        cx.new(|cx| gpui_kit::base::Root::new(v, w, cx))
                    },
                )
                .unwrap();
            cx.update_window(h.into(), |_, w, _| w.resize(size(px(180.),px(120.)))).unwrap();
            let badge = keep.take().unwrap();
            cx.spawn(async move |cx| {
                let mut valid = true;
                for (reduce, enabled, state, moving) in [
                    (false, true, SidebarStatus::Running, true),
                    (true, true, SidebarStatus::Running, false),
                    (false, false, SidebarStatus::Running, false),
                    (false, true, SidebarStatus::AwaitingApproval, false),
                    (false, true, SidebarStatus::Idle, false),
                ] {
                    cx.update_window(h.into(), |_, w, cx| {
                        cx.set_reduce_motion(reduce);
                        badge.update(cx, |b, cx| {
                            b.state = state;
                            b.enabled = enabled;
                            cx.notify();
                        });
                        w.draw(cx).clear(cx);
                    })
                    .unwrap();
                    let sample = |w: &Window| {
                        let bmp = w.render_to_image().unwrap();
                        bmp.pixels().map(|p|p.0).collect::<Vec<_>>()
                    };
                    let first = cx.update_window(h.into(), |_, w, _| sample(w)).unwrap();
                    let mut changed = false;let mut ticks=0;
                    for _ in 0..4 {
                        cx.background_executor()
                            .timer(Duration::from_millis(120))
                            .await;
                        // No native VSYNC for an invisible test window. Consume only frames the
                        // mounted view requested, never manufacture an unconditional redraw.
                        let callbacks = cx.update_window(h.into(), |_, w, cx| w.simulate_next_frame(cx)).unwrap();
                        if callbacks > 0 {
                            ticks += 1;
                            cx.update_window(h.into(), |_, w, cx| w.draw(cx).clear(cx)).unwrap();
                        }
                        // Read the compositor output; no redraw, mouse input or view state event here.
                        let pixels = cx.update_window(h.into(), |_, w, _| sample(w)).unwrap();
                        changed |= pixels != first;
                    }
                    eprintln!("native badge {state:?} motion={moving} changed={changed} scheduled_frames={ticks} pixels={} ink={}",first.len(),first.iter().filter(|p|p[..3]!=[255,255,255]).count());
                    valid &= changed == moving && (!moving || ticks>=2);
                    if state != SidebarStatus::Idle {
                        valid &= first.iter().any(|p| p[..3] != [255, 255, 255]);
                    }
                }
                observed.set(valid);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(
        succeeded.get(),
        "unexpected native badge pixels across presentation frames"
    );
}

#[gpui_kit::test]
fn rail_version_badge_highlights_verified_update_and_opens_updates(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let make_release = |verified_metadata: bool, has_update: bool| quench_core::ReleaseInfo {
        tag_name: "v99.0.0".into(),
        name: "Quench v99.0.0".into(),
        body: "notes".into(),
        html_url: "https://example.com/releases/v99.0.0".into(),
        published_at: String::new(),
        assets: Vec::new(),
        has_update,
        verified_metadata,
    };

    let clicked = Rc::new(std::cell::Cell::new(false));
    let clicked_cb = clicked.clone();
    let probe_slot: Rc<std::cell::RefCell<Option<Entity<RailProbe>>>> = Default::default();
    let probe_out = probe_slot.clone();
    let (_, v) = cx.add_window_view(move |w, cx| {
        let view = cx.new(|cx| {
            let mut actions = noop_actions(cx.new(|cx| InputState::new(w, cx)));
            let flag = clicked_cb.clone();
            actions.updates = Rc::new(move |_, _| flag.set(true));
            RailProbe {
                wb: fixture_workbench(),
                actions,
                width: 220.,
                mode: UiThemeMode::PiDark,
                rename: cx.new(|cx| InputState::new(w, cx)),
                filter: cx.new(|cx| InputState::new(w, cx)),
            }
        });
        *probe_out.borrow_mut() = Some(view.clone());
        gpui_kit::base::Root::new(view, w, cx)
    });
    let probe = probe_slot.borrow().clone().unwrap();

    // No update -> plain version badge without update dot.
    v.update(|w, cx| w.draw(cx).clear(cx));
    assert!(v.debug_bounds("rail-version-label").is_some());
    assert!(v.debug_bounds("rail-update-dot").is_none());

    // Unverified mirror hint -> still no update dot.
    v.update(|w, cx| {
        probe.update(cx, |p, cx| {
            p.wb.latest_release = Some(make_release(false, true));
            cx.notify();
        });
        w.draw(cx).clear(cx);
    });
    assert!(v.debug_bounds("rail-update-dot").is_none());

    // Verified available update -> pulsing dot appears inside the 220px rail footer
    // and clicking the badge invokes `actions.updates`.
    v.update(|w, cx| {
        probe.update(cx, |p, cx| {
            p.wb.latest_release = Some(make_release(true, true));
            cx.notify();
        });
        w.draw(cx).clear(cx);
    });
    let label = v.debug_bounds("rail-version-label").unwrap();
    let dot = v.debug_bounds("rail-update-dot").unwrap();
    assert!(label.right() <= px(220.));
    assert!(dot.left() >= label.left() && dot.right() <= label.right());
    assert!(dot.top() >= label.top() && dot.bottom() <= label.bottom());
    v.simulate_click(label.center(), Default::default());
    assert!(clicked.get());
}
