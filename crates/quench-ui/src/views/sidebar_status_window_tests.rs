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
                    active,
                    worker: false,
                    animate_running: !cx.reduce_motion(),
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
                        active: self.0.workbench.active_session_id.as_ref() == Some(&meta.id),
                        worker: false,
                        animate_running: !cx.reduce_motion(),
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
        (SidebarStatus::AwaitingApproval, "正在运行"),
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
                "sidebar-status-approval-正在运行",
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
