//! Draw the production dock bodies without creating a session, shell, browser, or network request.
//! Use the ignored capture for true Windows-rendered PNGs; the ordinary test exercises layout.
use super::*;
use crate::state::{TerminalSubTab, UiThemeMode};
use crate::views::terminal_panel::{TerminalPanelActions, TerminalPanelState};
use gpui_kit::component::{ActiveTheme as _, input::EditorState};
use gpui_kit::{AppContext as _, Context, Render, ScrollHandle};
use quench_core::WorktreeFileStat;

const CASES: &[(WorkDrawerTab, &str)] = &[
    (WorkDrawerTab::Home, "tools"),
    (WorkDrawerTab::Browser, "browser-error"),
    (WorkDrawerTab::Browser, "browser-blank"),
    (WorkDrawerTab::Files, "files"),
    (WorkDrawerTab::Files, "preview"),
    (WorkDrawerTab::Review, "git"),
    (WorkDrawerTab::Review, "diff"),
    (WorkDrawerTab::Review, "snapshots"),
    (WorkDrawerTab::Review, "snapshot-detail"),
    (WorkDrawerTab::Worktree, "branch"),
    (WorkDrawerTab::Worktree, "primary"),
    (WorkDrawerTab::Terminal, "terminal"),
    (WorkDrawerTab::Terminal, "background"),
    (WorkDrawerTab::Terminal, "environment"),
    (WorkDrawerTab::Subagents, "agents"),
];

struct Gallery {
    mode: UiThemeMode,
    case: usize,
    action: Rc<std::cell::Cell<Option<&'static str>>>,
    focus: gpui_kit::FocusHandle,
    input: Entity<InputState>,
    editor: Entity<EditorState>,
    scroll: ScrollHandle,
}
impl Gallery {
    fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            mode: UiThemeMode::PiDark,
            case: 0,
            action: Default::default(),
            focus: cx.focus_handle(),
            input: cx.new(|cx| InputState::new(w, cx)),
            editor: cx.new(|cx| EditorState::new(w, cx)),
            scroll: ScrollHandle::new(),
        }
    }
}
impl Render for Gallery {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (tab, case) = CASES[self.case];
        let ts = ThemeTokens::for_mode(self.mode);
        let width: f32 = w.viewport_size().width.into();
        let action = |label: &'static str| -> Handler {
            let event = self.action.clone();
            Rc::new(move |_, _| event.set(Some(label)))
        };
        let mode_event = self.action.clone();
        let create_event = self.action.clone();
        let actions = Rc::new(WorktreePanelActions {
            browser_reload: Some(action("retry")),
            refresh: Some(action("refresh")),
            create_worktree: Some(action("create branch")),
            set_review_snapshots_mode: Some(Rc::new(move |snap, _, _| {
                mode_event.set(Some(if snap { "snapshots" } else { "git" }))
            })),
            create_workspace_entry: Some(Rc::new(move |dir, _, _| {
                create_event.set(Some(if dir { "dir" } else { "file" }))
            })),
            browser_new_tab: Some(Rc::new(|_, _| {})),
            ..Default::default()
        });
        let tree: Vec<String> = [
            "README.md",
            "src/main.rs",
            "src/api/mod.rs",
            "tests/fixtures/readonly/example-configuration.json",
        ]
        .map(Into::into)
        .into();
        let summary = WorktreeDiffSummary {
            base_branch: "main".into(),
            total_insertions: 8,
            total_deletions: 2,
            files: vec![WorktreeFileStat {
                path: "src/main.rs".into(),
                status: "M".into(),
                insertions: 8,
                deletions: 2,
            }],
        };
        let worktree = (case == "branch").then(|| WorktreePanelView {
            branch: "feature/workbench-navigation".into(),
            base_branch: "main".into(),
            diff: Some(summary.clone()),
            diff_error: None,
            strategy: MergeStrategy::Squash,
            auto_commit: false,
            cleanup_after_merge: false,
            confirm_pending: false,
            feedback: None,
        });
        let preview_path = (case == "preview").then(|| tree[0].clone());
        let content = "# Workspace\n\nPreview build settings before opening a pull request.";
        let preview = preview_path.as_ref().map(|p| {
            PreviewState::Ready(WorkspacePreview::Text {
                path: p.clone(),
                content: content.into(),
                truncated: false,
                bytes: content.len(),
            })
        });
        let tabs = [
            DockTab::Tool(WorkDrawerTab::Files),
            DockTab::Tool(WorkDrawerTab::Review),
            DockTab::Page(1),
        ];
        let active = match tab {
            WorkDrawerTab::Home => None,
            WorkDrawerTab::Browser => Some(DockTab::Page(1)),
            t => Some(DockTab::Tool(t)),
        };
        let mut tabs = tabs.to_vec();
        if let Some(t) = active
            && !tabs.contains(&t)
        {
            tabs.push(t);
        }
        let terminal = TerminalPanelState {
            host_env: None,
            sub_tab: match case {
                "background" => TerminalSubTab::Background,
                "environment" => TerminalSubTab::Environment,
                _ => TerminalSubTab::Console,
            },
            shell_picker_open: false,
            sessions: &[],
            active_id: None,
            selected_shell_id: None,
            terminal_error: None,
            background_tasks: &[],
            expanded_bg_task: None,
            bg_error: None,
            agent_commands: &[],
            command_input: self.input.clone(),
            mono_font: "Consolas".into(),
        };
        let scroll = ScrollHandle::new();
        let unified = "@@ -1 +1 @@\n-old()\n+new()";
        let snaps = [TurnSnapshot {
            turn_id: 1,
            created_at_ms: 0,
            files: vec![quench_core::FileTurnSnapshot {
                path: "src/main.rs".into(),
                before: quench_core::FileSnapshotState::Missing,
                after: quench_core::FileSnapshotState::Text {
                    content: "new()".into(),
                    sha256: "fixture".into(),
                },
                unified_diff: unified.into(),
                insertions: 1,
                deletions: 1,
                rolled_back: false,
            }],
        }];
        let extras = DrawerExtras {
            open_tabs: &tabs,
            active_dock_tab: active,
            dock_tabs_scroll: &self.scroll,
            turn_snapshots: if case == "snapshot-detail" {
                &snaps
            } else {
                &[]
            },
            review_show_snapshots: matches!(case, "snapshots" | "snapshot-detail"),
            selected_snapshot_file: None,
            preview_highlight_line: None,
            preview_tabs: &tree[..1],
            preview_tabs_scroll: &scroll,
            preview_capacity_reached: false,
            file_manager_status: None,
            new_entry_input: self.input.clone(),
            preview_editor: self.editor.clone(),
            preview_markdown_rendered: true,
            gpui_theme: cx.theme(),
            terminal_state: terminal,
            terminal_actions: Rc::new(TerminalPanelActions::default()),
            browser_loading: false,
            browser_title: None,
            browser_error: (case == "browser-error")
                .then_some("The server did not respond. Check the address and try again."),
            browser_zoom: 1.,
            browser_tabs: &[BrowserTabState::blank(1)],
        };
        div().size_full().bg(ts.canvas).child(render(
            if self.mode.is_dark() {
                Locale::ZhCn
            } else {
                Locale::En
            },
            width,
            tab,
            false,
            &self.focus,
            &self.focus,
            true,
            worktree,
            Some(&summary),
            (case == "diff").then_some("src/main.rs"),
            (case == "diff").then_some(unified),
            None,
            &[],
            None,
            &[],
            &tree,
            &HashSet::new(),
            None,
            &[],
            None,
            preview_path,
            preview,
            self.input.clone(),
            self.input.clone(),
            extras,
            actions,
            &ts,
        ))
    }
}

#[gpui_kit::test]
fn all_dock_bodies_mount_at_two_widths(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let handle = Rc::new(std::cell::RefCell::new(None));
    let out = handle.clone();
    let (_, v) = cx.add_window_view(|w, cx| {
        let fixture = cx.new(|cx| Gallery::new(w, cx));
        out.replace(Some(fixture.clone()));
        gpui_kit::base::Root::new(fixture, w, cx)
    });
    let fixture = handle.take().unwrap();
    for (mode, width) in [(UiThemeMode::PiDark, 360.), (UiThemeMode::PiLight, 640.)] {
        v.simulate_resize(gpui_kit::size(px(width), px(550.)));
        for (n, (_tab, name)) in CASES.iter().enumerate() {
            v.update(|_, cx| {
                crate::theme::apply_to_gpui(mode, cx);
                fixture.update(cx, |f, cx| {
                    f.case = n;
                    f.mode = mode;
                    cx.notify();
                });
            });
            v.run_until_parked();
            v.update(|w, cx| w.draw(cx).clear(cx));
            let shell = v.debug_bounds("workspace-dock-body").unwrap();
            assert_eq!(shell.size.width, px(width), "{name}");
            assert!(shell.size.height >= px(540.), "{name}");
            let key = match *name {
                "tools" => "dock-tools",
                "browser-error" => "browser-navigation-error",
                "browser-blank" => "dock-blank-browser",
                "files" if width < 480. => "dock-files-tree-only",
                "files" | "preview" => "dock-files-split",
                "git" => "dock-git",
                "diff" => "dock-diff",
                "snapshots" | "snapshot-detail" => "dock-snapshots",
                "branch" => "dock-branch",
                "primary" => "dock-primary",
                "agents" => "agent-runs-empty",
                "environment" => "terminal-env-pending",
                _ => "terminal-view-switcher",
            };
            let body = v
                .debug_bounds(key)
                .unwrap_or_else(|| panic!("missing body for {name}"));
            assert!(
                body.size.width > px(28.) && body.size.height > px(10.),
                "{name}: {body:?}"
            );
            if *name == "preview" {
                let title = v.debug_bounds("dock-preview-name").unwrap();
                let bar = v.debug_bounds("dock-preview-actions").unwrap();
                assert!(
                    title.size.width >= px(45.) && title.right() <= bar.left(),
                    "title/toolbar collide in {width}px dock: {title:?} / {bar:?}"
                );
            }
            if *name == "files" && width < 480. {
                assert!(
                    body.size.width >= px(width - 20.),
                    "folder names should not compete with a nonexistent preview"
                );
            }
            if matches!(*name, "browser-error" | "browser-blank") {
                let chrome = v.debug_bounds("dock-address-bar").unwrap();
                let viewport = v.debug_bounds("dock-webview-slot").unwrap();
                assert_eq!(
                    chrome.bottom(),
                    viewport.top(),
                    "status must not displace native bounds"
                );
                let opposite = if *name == "browser-error" {
                    "dock-blank-browser"
                } else {
                    "browser-navigation-error"
                };
                assert!(v.debug_bounds(opposite).is_none());
            }
            let click = match *name {
                "files" => Some(("ws-fm-new-file", "file")),
                "git" => Some(("review-mode-snapshots", "snapshots")),
                "snapshots" => Some(("review-mode-git", "git")),
                "branch" => Some(("worktree-refresh", "refresh")),
                "primary" => Some(("drawer-create-worktree", "create branch")),
                "browser-error" => Some(("drawer-browser-retry-error", "retry")),
                _ => None,
            };
            if let Some((selector, expected)) = click {
                let rect = v.debug_bounds(selector).unwrap();
                assert!(
                    rect.left() >= shell.left() && rect.right() <= shell.right(),
                    "{name}: inaccessible control {rect:?} in {shell:?}"
                );
                v.simulate_click(rect.center(), Default::default());
                v.run_until_parked();
                v.update(|_, cx| {
                    assert_eq!(
                        fixture.read(cx).action.take(),
                        Some(expected),
                        "click {selector}"
                    )
                });
            }
        }
    }
}

#[cfg(windows)]
#[test]
#[ignore = "offscreen native Windows GPU capture, isolated fixture"]
fn capture_dock_gallery() {
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, point, size};
    let output = std::path::PathBuf::from(
        std::env::var_os("QUENCH_DOCK_CAPTURE").expect("set an output directory"),
    );
    std::fs::create_dir_all(&output).unwrap();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            let holder = Rc::new(std::cell::RefCell::new(None));
            let copy = holder.clone();
            let h = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(px(640.), px(540.)),
                        ))),
                        focus: false,
                        show: false,
                        ..Default::default()
                    },
                    move |w, cx| {
                        let pane = cx.new(|cx| Gallery::new(w, cx));
                        copy.replace(Some(pane.clone()));
                        cx.new(|cx| gpui_kit::base::Root::new(pane, w, cx))
                    },
                )
                .unwrap();
            let pane = holder.take().unwrap();
            cx.spawn(async move |cx| {
                for (mode, label, width) in [
                    (UiThemeMode::PiDark, "dark", 360.),
                    (UiThemeMode::PiLight, "light", 640.),
                ] {
                    cx.update(|cx| crate::theme::apply_to_gpui(mode, cx));
                    cx.update_window(h.into(), |_, w, _| w.resize(size(px(width), px(540.))))
                        .unwrap();
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(130))
                        .await;
                    for (n, (_, name)) in CASES.iter().enumerate() {
                        cx.update_window(h.into(), |_, w, cx| {
                            pane.update(cx, |f, cx| {
                                f.case = n;
                                f.mode = mode;
                                cx.notify();
                            });
                            w.refresh();
                            w.draw(cx).clear(cx);
                            w.draw(cx).clear(cx);
                            let image = w.render_to_image().expect("native GPU capture");
                            assert!(image.width() >= width as u32 && image.height() >= 500);
                            image
                                .save(output.join(format!("dock-{label}-{name}.png")))
                                .unwrap();
                        })
                        .unwrap();
                    }
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}
