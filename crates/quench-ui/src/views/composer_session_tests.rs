use super::*;
use crate::bridge::{BridgeCommand, BridgeEvent};
use crate::state::{UiThemeMode, WorkbenchState};
use gpui_kit::{AppContext as _, Focusable as _, Render, TestAppContext};
use quench_core::session::{FileSessionStore, SessionExecution, SessionStore};
use quench_core::{SessionId, SessionMeta};
use std::path::{Path, PathBuf};

/// Run the actual composer, with its click handlers bound to a disposable on-disk session
/// store rather than a provider or the user's desktop data.
struct Fixture {
    wb: WorkbenchState,
    root: PathBuf,
    textarea: Entity<TextareaState>,
    search: Entity<InputState>,
    slider: Entity<SliderState>,
    supplements: Vec<BridgeCommand>,
    preview: Option<(UiThemeMode, gpui_kit::AnyView)>,
}
impl Fixture {
    fn restore(root: &Path, id: &SessionId) -> WorkbenchState {
        let disk = FileSessionStore::open(root).unwrap();
        let mut wb = WorkbenchState::new(root, "fixture-model");
        let settings:AppSettings=serde_json::from_value(serde_json::json!({
            "active_profile_id":"p",
            "profiles":[{"id":"p","name":"Test","model":"fixture-model","available_models":["other"],"api_base":"http://localhost/v1","api_key":""}],
            "provider_model_metadata":{"p":{"other":{"supports_reasoning":true,"reasoning_levels":["low","high"]}}}
        })).unwrap();
        wb.apply_bridge_event(BridgeEvent::SettingsLoaded {
            settings,
            needs_onboarding: false,
        });
        wb.apply_bridge_event(BridgeEvent::SessionsLoaded {
            sessions: disk.list_sessions().unwrap(),
        });
        wb.select_session(id).unwrap();
        wb
    }
    fn set_model(&mut self, profile: &str, model: &str, level: Option<ThinkingLevel>) {
        let choice = quench_core::session_model::SessionModel::pick(
            &self.wb.settings,
            profile,
            model,
            level,
        )
        .unwrap();
        let saved = FileSessionStore::open(&self.root)
            .unwrap()
            .set_model_selection(self.wb.active_session_id.as_ref().unwrap(), choice)
            .unwrap();
        self.wb
            .apply_bridge_event(BridgeEvent::SessionUpdated { meta: saved });
    }
    fn apply(&mut self, command: Option<BridgeCommand>) {
        let Some(BridgeCommand::UpdateSessionModes {
            session_id,
            workspace,
            expected_revision,
            agent_mode,
            permission_mode,
        }) = command
        else {
            panic!("picker must issue an explicit save");
        };
        // The capsule must not project an unconfirmed privilege while saving.
        assert!(self.wb.execution_save_pending());
        let disk = FileSessionStore::open(&self.root).unwrap();
        let meta = disk.load_meta(&session_id).unwrap().unwrap();
        assert_eq!(meta.workspace, workspace);
        let mut e = SessionExecution::bind(&meta).unwrap();
        e.agent_mode = agent_mode;
        e.permission_mode = permission_mode;
        let meta = disk
            .set_execution(&session_id, expected_revision, e)
            .unwrap();
        self.wb
            .apply_bridge_event(BridgeEvent::SessionExecutionSaved { meta });
    }
}
impl Render for Fixture {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let v = cx.weak_entity();
        let m = v.clone();
        let p = v.clone();
        let sm = v.clone();
        let toggle = v.clone();
        let model = v.clone();
        let effort = v.clone();
        let direct = v.clone();
        let mention_view = cx.weak_entity();
        let acts = ComposerActions {
            pick_mention: Some(Rc::new(move |candidate, window, cx| {
                let _ = mention_view.update(cx, |f, cx| {
                    let text = crate::state::apply_at_mention(
                        &f.textarea.read(cx).value(),
                        &candidate.path_token(),
                    );
                    f.textarea.update(cx, |t, cx| t.set_value(text, window, cx));
                    f.wb.clear_mentions();
                    cx.notify();
                });
            })),
            send_queued_now: Some(Rc::new(move |id, _, cx| {
                direct
                    .update(cx, |f, cx| {
                        if let Some(cmd) = f.wb.begin_queued_supplement(id) {
                            f.supplements.push(cmd);
                            cx.notify();
                        }
                    })
                    .unwrap();
            })),
            toggle_model_menu: Some(Rc::new(move |_, cx| {
                toggle
                    .update(cx, |f, cx| {
                        f.wb.toggle_model_menu();
                        cx.notify()
                    })
                    .unwrap();
            })),
            select_model: Some(Rc::new(move |choice, _, cx| {
                model
                    .update(cx, |f, cx| {
                        f.set_model(&choice.profile_id, &choice.model, None);
                        cx.notify();
                    })
                    .unwrap();
            })),
            select_thinking_level: Some(Rc::new(move |level, _, cx| {
                effort
                    .update(cx, |f, cx| {
                        let profile = f.wb.composer_settings().active_profile().unwrap().clone();
                        f.set_model(&profile.id, &profile.model, Some(level));
                        cx.notify();
                    })
                    .unwrap();
            })),
            toggle_mode_menu: Some(Rc::new(move |_, cx| {
                m.update(cx, |f, cx| {
                    f.wb.toggle_mode_menu();
                    cx.notify()
                })
                .unwrap();
            })),
            toggle_permission_menu: Some(Rc::new(move |_, cx| {
                p.update(cx, |f, cx| {
                    f.wb.toggle_permission_menu();
                    cx.notify()
                })
                .unwrap();
            })),
            select_agent_mode: Some(Rc::new(move |mode, _, cx| {
                sm.update(cx, |f, cx| {
                    let cmd = f.wb.set_agent_mode(mode);
                    f.apply(cmd);
                    cx.notify()
                })
                .unwrap();
            })),
            select_permission_mode: Some(Rc::new(move |mode, _, cx| {
                v.update(cx, |f, cx| {
                    let cmd = f.wb.set_permission_mode(mode);
                    f.apply(cmd);
                    cx.notify()
                })
                .unwrap();
            })),
            ..Default::default()
        };
        let mode = self
            .preview
            .as_ref()
            .map_or(UiThemeMode::PureWhite, |p| p.0);
        let mut tokens = ThemeTokens::for_mode(mode);
        let width = if self.preview.is_some() {
            881.
        } else {
            f32::from(w.viewport_size().width).clamp(260., 1000.)
        };
        tokens.column_width = width;
        let focus = cx.focus_handle();
        let draft = self.textarea.read(cx).value().to_string();
        let props = ComposerProps {
            locale: Locale::ZhCn,
            textarea: self.textarea.clone(),
            draft_text: &draft,
            busy: self.wb.active_state().is_some_and(|s| s.is_busy()),
            session_preview_pending: false,
            selections_locked: self.wb.active_meta().is_none(),
            permission_selection_locked: self.wb.active_meta().is_none()
                || self.wb.execution_save_pending(),
            model_selection_locked: self.wb.active_meta().is_none()
                || self.wb.execution_save_pending(),
            execution_save_pending: self.wb.execution_save_pending(),
            focused: self.textarea.read(cx).focus_handle(cx).is_focused(w),
            viewport_height: 580.,
            viewport_width: width,
            model_name: if self.preview.is_some() {
                "演示模型"
            } else {
                &self.wb.composer_settings().active_profile().unwrap().model
            },
            needs_model_setup: false,
            settings: self.wb.composer_settings(),
            agent_mode: self.wb.agent_mode,
            permission_mode: self.wb.permission_mode,
            thinking_level: self.wb.thinking_level,
            mode_menu_open: self.wb.mode_menu_open,
            permission_menu_open: self.wb.permission_menu_open,
            model_menu_open: self.wb.model_menu_open,
            model_search_input: self.search.clone(),
            model_query: "",
            model_highlight: None,
            model_scroll: Default::default(),
            reasoning_slider: self.slider.clone(),
            reasoning_preview: 0,
            reasoning_focus: focus.clone(),
            model_source: None,
            model_recents: &[],
            model_save_pending: false,
            refreshing_models: false,
            model_picker_focus: focus.clone(),
            mode_picker_focus: focus.clone(),
            mode_row_focus: std::array::from_fn(|_| cx.focus_handle()),
            permission_picker_focus: focus,
            permission_row_focus: std::array::from_fn(|_| cx.focus_handle()),
            image_bytes: 0,
            image_preview_url: None,
            attachments: self.wb.active_attachments(),
            image_count: 0,
            queued_prompts: self.wb.active_queued_prompts(),
            mention_query: self.wb.mention_query.as_deref(),
            mention_candidates: &self.wb.mention_candidates,
            mention_selected: 0,
            slash_selected: 0,
            show_context_pill: false,
            context_ratio: 0.,
            context_compaction_policy: self.wb.active_context_compaction_policy(),
            retrying: None,
            completion_dismissed: false,
            compact_toolbar: self.preview.is_none(),
            voice_enabled: false,
            voice_recording: false,
        };
        div()
            .when(self.preview.is_some(), |r| {
                r.bg(tokens.canvas).px(px(20.)).pb(px(18.))
            })
            .w(px(if self.preview.is_some() {
                width + 40.
            } else {
                width
            }))
            .h(px(580.))
            .flex()
            .flex_col()
            .justify_end()
            .children(self.preview.as_ref().map(|p| p.1.clone()))
            .child(super::render(props, acts, &tokens, w, cx))
    }
}
/// Captures a real timeline and composer, using only invented messages and a temporary store.
#[cfg(windows)]
#[test]
#[ignore = "manual offscreen Windows PNG capture"]
fn capture_design_review_conversation() {
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, point, size};
    let output =
        PathBuf::from(std::env::var_os("QUENCH_DESIGN_PREVIEW").expect("set a preview directory"));
    std::fs::create_dir_all(&output).unwrap();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            let root = tempfile::tempdir().unwrap();
            let disk = FileSessionStore::open(root.path()).unwrap();
            let m = SessionMeta::new(
                SessionId::generate(),
                "设计评审",
                root.path(),
                "fixture-model",
            );
            disk.save_meta(&m).unwrap();
            let sz = size(px(921.), px(580.));
            let mut windows = Vec::new();
            for (mode, name) in [
                (UiThemeMode::PiLight, "conversation-light"),
                (UiThemeMode::PiDark, "conversation-dark"),
            ] {
                let mut wb = Fixture::restore(root.path(), &m.id);
                let profile = &mut wb.settings.profiles[0];
                profile.name = "本地示例".into();
                profile.model = "演示模型".into();
                profile.available_models =
                    vec!["演示模型".into(), "轻量演示".into(), "深度演示".into()];
                wb.apply_bridge_event(BridgeEvent::SettingsLoaded {
                    settings: wb.settings.clone(),
                    needs_onboarding: false,
                });
                let path = root.path().to_owned();
                let keep = Rc::new(std::cell::RefCell::new(None));
                let captured = keep.clone();
                let h = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.), px(0.)),
                                sz,
                            ))),
                            focus: false,
                            show: false,
                            ..Default::default()
                        },
                        move |w, cx| {
                            let timeline =
                                crate::views::timeline::process_window_test::preview_thread(
                                    mode, cx,
                                );
                            let f = cx.new(|cx| Fixture {
                                wb,
                                root: path,
                                search: cx.new(|cx| {
                                    let mut input = InputState::new(w, cx);
                                    input.set_placeholder("搜索模型", w, cx);
                                    input
                                }),
                                slider: cx.new(|_| SliderState::new().min(0.).max(3.).step(1.)),
                                textarea: cx.new(|cx| {
                                    let mut t = TextareaState::new(w, cx);
                                    t.set_value("补充一下负责人和截止日期。", w, cx);
                                    t
                                }),
                                supplements: vec![],
                                preview: Some((mode, timeline)),
                            });
                            captured.replace(Some(f.clone()));
                            cx.new(|cx| gpui_kit::base::Root::new(f, w, cx))
                        },
                    )
                    .unwrap();
                cx.update_window(h.into(), |_, w, _| w.resize(sz)).unwrap();
                windows.push((mode, name, h, keep.take().unwrap()));
            }
            cx.spawn(async move |cx| {
                for (mode, name, h, form) in windows {
                    cx.update(|cx| crate::theme::apply_to_gpui(mode, cx));
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(160))
                        .await;
                    let image = cx
                        .update_window(h.into(), |_, w, cx| {
                            w.refresh();
                            w.draw(cx).clear(cx);
                            w.draw(cx).clear(cx);
                            w.render_to_image().unwrap()
                        })
                        .unwrap();
                    assert!(image.width() >= 921 && image.height() >= 580);
                    image.save(output.join(format!("{name}.png"))).unwrap();
                    if mode == UiThemeMode::PiLight {
                        image.save(output.join("picker-00.png")).unwrap();
                        cx.update_window(h.into(), |_, _, cx| {
                            cx.set_reduce_motion(false);
                            form.update(cx, |f, cx| {
                                f.wb.model_menu_open = true;
                                cx.notify();
                            });
                        })
                        .unwrap();
                        let mut frames = Vec::new();
                        for i in 1..=8 {
                            let shot = cx
                                .update_window(h.into(), |_, w, cx| {
                                    w.refresh();
                                    w.draw(cx).clear(cx);
                                    w.render_to_image().unwrap()
                                })
                                .unwrap();
                            shot.save(output.join(format!("picker-{i:02}.png")))
                                .unwrap();
                            frames.push(shot);
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(28))
                                .await;
                        }
                        // The opened sheet must both appear and visibly advance after it mounts.
                        assert_ne!(frames[0].as_raw(), frames[7].as_raw());
                        assert_ne!(image.as_raw(), frames[7].as_raw());
                        cx.update(|cx| cx.set_reduce_motion(true));
                    }
                }
                drop(root);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}

#[gpui_kit::test]
fn session_reference_mention_picker_selects_other_same_project_chat_without_switching(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let tmp = tempfile::tempdir().unwrap();
    let disk = FileSessionStore::open(tmp.path()).unwrap();
    let mut ids = Vec::new();
    for (name, scope, archived, child) in [
        ("Owner", tmp.path(), false, false),
        ("Archive", tmp.path(), true, false),
        ("Worker", tmp.path(), false, true),
        ("Other", Path::new("elsewhere"), false, false),
        ("Design", tmp.path(), false, false),
    ] {
        let mut m = SessionMeta::new(SessionId::generate(), name, scope, "fixture-model");
        m.archived = archived;
        if child {
            m.parent_session_id = ids.first().cloned();
        }
        disk.save_meta(&m).unwrap();
        ids.push(m.id);
    }
    let holder = Rc::new(std::cell::RefCell::new(None));
    let capture = holder.clone();
    let (_, v) = cx.add_window_view(|w, cx| {
        let f = cx.new(|cx| {
            let mut wb = Fixture::restore(tmp.path(), &ids[0]);
            wb.set_mention_query(Some("chat:".into()));
            assert_eq!(wb.mention_candidates.len(), 1);
            Fixture {
                wb,
                root: tmp.path().into(),
                textarea: cx.new(|cx| {
                    let mut t = TextareaState::new(w, cx);
                    t.set_value("问 @chat:", w, cx);
                    t
                }),
                search: cx.new(|cx| InputState::new(w, cx)),
                slider: cx.new(|_| SliderState::new()),
                supplements: Vec::new(),
                preview: None,
            }
        });
        capture.replace(Some(f.clone()));
        gpui_kit::base::Root::new(f, w, cx)
    });
    v.simulate_resize(gpui_kit::size(px(420.), px(580.)));
    v.run_until_parked();
    v.update(|w, cx| w.draw(cx).clear(cx));
    let row = v.debug_bounds("mention-row-0").expect("session result");
    v.simulate_click(row.center(), Default::default());
    v.run_until_parked();
    holder.borrow().as_ref().unwrap().update(v, |f, cx| {
        assert_eq!(f.wb.active_session_id.as_ref(), Some(&ids[0]));
        assert_eq!(
            f.textarea.read(cx).value().as_str(),
            format!("问 @\"chat:Design [{}]\" ", ids[4])
        );
        assert!(f.wb.mention_query.is_none());
    });
}

#[gpui_kit::test]
fn compact_entry_grows_only_with_content_and_reclaims_the_space(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let tmp = tempfile::tempdir().unwrap();
    let disk = FileSessionStore::open(tmp.path()).unwrap();
    let session = SessionMeta::new(
        SessionId::generate(),
        "draft geometry",
        tmp.path(),
        "fixture-model",
    );
    disk.save_meta(&session).unwrap();
    for width in [921., 800., 460., 320.] {
        let hold = Rc::new(std::cell::RefCell::new(None));
        let stash = hold.clone();
        let (_, v) = cx.add_window_view(|w, cx| {
            let f = cx.new(|cx| Fixture {
                wb: Fixture::restore(tmp.path(), &session.id),
                root: tmp.path().into(),
                textarea: cx.new(|cx| TextareaState::new(w, cx)),
                search: cx.new(|cx| InputState::new(w, cx)),
                slider: cx.new(|_| SliderState::new()),
                supplements: vec![],
                preview: None,
            });
            stash.replace(Some(f.clone()));
            gpui_kit::base::Root::new(f, w, cx)
        });
        v.simulate_resize(gpui_kit::size(px(width), px(580.)));
        let f = hold.take().unwrap();
        let mut measure = |value: &str| {
            v.update(|w, cx| {
                f.update(cx, |f, cx| {
                    f.textarea
                        .update(cx, |ta, cx| ta.set_value(value.to_owned(), w, cx));
                    cx.notify();
                })
            });
            v.run_until_parked();
            v.update(|w, cx| w.draw(cx).clear(cx));
            v.update(|w, cx| w.draw(cx).clear(cx));
            let shell = v.debug_bounds("chat-composer-capsule").unwrap();
            let field = v.debug_bounds("composer-text-field").unwrap();
            let bar = v.debug_bounds("composer-command-toolbar").unwrap();
            let expected_width =
                (width - 2. * crate::theme::CONTENT_PX).min(crate::theme::COMPOSER_MAX_WIDTH);
            assert_eq!(shell.size.width, px(expected_width));
            assert!((f32::from(shell.center().x) - width / 2.).abs() <= 1.);
            assert!(
                bar.top() >= field.bottom(),
                "toolbar beside editor at {width}px"
            );
            assert!(
                field.size.width >= shell.size.width - px(4.),
                "editor lost its full width"
            );
            (f32::from(shell.size.height), f32::from(field.size.height))
        };
        let blank = measure("");
        let one = measure("简短草稿");
        let multi = measure("甲\n乙\n丙");
        let wrap = measure(&"界面布局与焦点反馈".repeat(25));
        let reset = measure("");
        eprintln!(
            "width={width} shell/field: blank={blank:?} single={one:?} three={multi:?} wrapped={wrap:?}"
        );
        assert_eq!(blank, one);
        assert_eq!(blank, reset);
        assert!((41. ..=43.).contains(&blank.1));
        let shell_range = if width >= 460. {
            97. ..=99.
        } else {
            133. ..=135.
        };
        assert!(
            shell_range.contains(&blank.0),
            "width={width}: shell={blank:?}"
        );
        assert!(multi.1 >= blank.1 + 36. && wrap.1 > blank.1);
        assert!(wrap.1 <= 180.);
        f.update(v, |f, cx| {
            f.wb.attach_files(vec!["synthetic-readme.md".into()]);
            cx.notify();
        });
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert!(f32::from(v.debug_bounds("chat-composer-capsule").unwrap().size.height) > blank.0);
    }
}

#[gpui_kit::test]
fn submit_feedback_animates_the_ink_not_the_target(cx: &mut TestAppContext) {
    use gpui_kit::MouseButton;
    use std::time::Duration;
    cx.update(gpui_kit::init);
    let tmp = tempfile::tempdir().unwrap();
    let disk = FileSessionStore::open(tmp.path()).unwrap();
    let m = SessionMeta::new(
        SessionId::generate(),
        "synthetic",
        tmp.path(),
        "fixture-model",
    );
    disk.save_meta(&m).unwrap();
    for reduce in [false, true] {
        let (_, v) = cx.add_window_view(|w, cx| {
            cx.set_reduce_motion(reduce);
            let f = cx.new(|cx| Fixture {
                root: tmp.path().into(),
                wb: Fixture::restore(tmp.path(), &m.id),
                textarea: cx.new(|cx| {
                    let mut t = TextareaState::new(w, cx);
                    t.set_value("draft", w, cx);
                    t
                }),
                search: cx.new(|cx| InputState::new(w, cx)),
                slider: cx.new(|_| SliderState::new()),
                supplements: vec![],
                preview: None,
            });
            gpui_kit::base::Root::new(f, w, cx)
        });
        v.simulate_resize(gpui_kit::size(px(420.), px(580.)));
        v.run_until_parked();
        v.update(|w, cx| w.draw(cx).clear(cx));
        let hit = v.debug_bounds("composer-submit-hit").unwrap();
        let orig = v.debug_bounds("composer-submit-ink").unwrap();
        assert!(hit.size.height >= px(32.));
        v.simulate_mouse_move(hit.center(), None, Default::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
        v.executor().advance_clock(Duration::from_millis(150));
        v.update(|w, cx| w.draw(cx).clear(cx));
        let hover = v.debug_bounds("composer-submit-ink").unwrap();
        // Crossing the icon, label and padding inside the same control must not
        // restart the transition or change its bounds.
        for x in [hit.left() + px(3.), hit.right() - px(3.), hit.center().x] {
            v.simulate_mouse_move(gpui_kit::point(x, hit.center().y), None, Default::default());
            v.update(|w, cx| w.draw(cx).clear(cx));
            v.executor().advance_clock(Duration::from_millis(150));
            v.update(|w, cx| w.draw(cx).clear(cx));
            assert_eq!(hit, v.debug_bounds("composer-submit-hit").unwrap());
            assert_eq!(
                hover.origin,
                v.debug_bounds("composer-submit-ink").unwrap().origin
            );
        }
        v.simulate_mouse_down(hit.center(), MouseButton::Left, Default::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
        v.executor().advance_clock(Duration::from_millis(150));
        v.update(|w, cx| w.draw(cx).clear(cx));
        let press = v.debug_bounds("composer-submit-ink").unwrap();
        assert_eq!(hit, v.debug_bounds("composer-submit-hit").unwrap());
        if reduce {
            assert_eq!(orig.origin, hover.origin);
            assert_eq!(orig.origin, press.origin);
        } else {
            assert!(hover.top() < orig.top(), "{orig:?} {hover:?}");
            assert!(press.top() > hover.top(), "{hover:?} {press:?}");
        }
        let outside = gpui_kit::point(px(1.), px(1.));
        v.simulate_mouse_up(outside, MouseButton::Left, Default::default());
    }
}

#[gpui_kit::test]
fn narrow_composer_clicks_persist_without_sending_and_restore_after_reopen(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let root = tempfile::tempdir().unwrap();
    let disk = FileSessionStore::open(root.path()).unwrap();
    let a = SessionMeta::new(SessionId::generate(), "A", root.path(), "fixture-model");
    let b = SessionMeta::new(SessionId::generate(), "B", root.path(), "fixture-model");
    disk.save_meta(&a).unwrap();
    disk.save_meta(&b).unwrap();
    let keep = Rc::new(std::cell::RefCell::new(None));
    let keep_view = keep.clone();
    let (_, v) = cx.add_window_view(|w, cx| {
        let f = cx.new(|cx| Fixture {
            wb: Fixture::restore(root.path(), &a.id),
            root: root.path().into(),
            textarea: cx.new(|cx| TextareaState::new(w, cx)),
            search: cx.new(|cx| InputState::new(w, cx)),
            slider: cx.new(|_| SliderState::new().min(0.).max(3.).step(1.)),
            supplements: Vec::new(),
            preview: None,
        });
        keep_view.replace(Some(f.clone()));
        gpui_kit::base::Root::new(f, w, cx)
    });
    let f = keep.borrow_mut().take().unwrap();
    v.simulate_resize(gpui_kit::size(px(420.), px(580.)));
    v.run_until_parked();
    v.update(|w, cx| w.draw(cx).clear(cx));
    for id in [
        "composer-mode-trigger",
        "composer-choose-mode-1",
        "composer-permission-trigger",
        "composer-choose-permission-2",
        "composer-model-trigger",
        "composer-choose-model-1",
        "composer-choose-effort-2",
    ] {
        if id == "composer-permission-trigger" {
            f.update(v, |f, cx| {
                f.wb.apply_bridge_event(BridgeEvent::Agent {
                    session_id: a.id.clone(),
                    event: quench_core::AgentEvent::StateChanged {
                        state: quench_core::AgentState::Thinking,
                    },
                });
                cx.notify();
            });
            v.update(|w, cx| w.draw(cx).clear(cx));
        }
        let bounds = v.debug_bounds(id).unwrap_or_else(|| panic!("missing {id}"));
        assert!(
            bounds.left() >= px(0.) && bounds.right() <= px(420.),
            "{id}: {bounds:?}"
        );
        v.simulate_click(bounds.center(), Default::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
    }
    f.update(v, |f, _| {
        assert_eq!(f.wb.active_state().unwrap().model, "fixture-model");
        assert_eq!(
            f.wb.composer_settings().active_profile().unwrap().model,
            "other"
        );
        f.wb.apply_bridge_event(BridgeEvent::Agent {
            session_id: a.id.clone(),
            event: quench_core::AgentEvent::StateChanged {
                state: quench_core::AgentState::Idle,
            },
        });
        assert_eq!(f.wb.active_state().unwrap().model, "other");
    });
    for (id, want) in [
        (&b.id, (AgentMode::Agent, PermissionMode::Ask)),
        (&a.id, (AgentMode::Plan, PermissionMode::Auto)),
    ] {
        f.update(v, |f, cx| {
            f.wb = Fixture::restore(root.path(), id);
            assert_eq!((f.wb.agent_mode, f.wb.permission_mode), want);
            let (saved_model, saved_effort) = if *id == a.id {
                ("other", ThinkingLevel::High)
            } else {
                ("fixture-model", ThinkingLevel::Off)
            };
            assert_eq!(
                f.wb.composer_settings().active_profile().unwrap().model,
                saved_model
            );
            assert_eq!(f.wb.thinking_level, saved_effort);
            cx.notify()
        });
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert!(v.debug_bounds("composer-permission-trigger").is_some());
    }
    assert_eq!(disk.load_records(&a.id).unwrap().len(), 0);
}

#[gpui_kit::test]
fn focused_ctrl_enter_and_queued_send_button_target_the_running_turn(cx: &mut TestAppContext) {
    use gpui_kit::Focusable as _;
    use quench_core::{AgentEvent, AgentState, UserCommand};

    cx.update(gpui_kit::init);
    let tmp = tempfile::tempdir().unwrap();
    let session = SessionMeta::new(SessionId::generate(), "test", tmp.path(), "fixture-model");
    let disk = FileSessionStore::open(tmp.path()).unwrap();
    disk.save_meta(&session).unwrap();
    let mut wb = Fixture::restore(tmp.path(), &session.id);
    wb.apply_bridge_event(BridgeEvent::SessionOpened {
        meta: session.clone(),
        records: vec![],
    });
    let state = wb.active_state_mut().unwrap();
    state.submit_user_message("original").unwrap();
    state.apply_event(AgentEvent::TurnMetrics {
        turn_id: 9,
        metrics: Default::default(),
    });
    state.apply_event(AgentEvent::StateChanged {
        state: AgentState::Thinking,
    });
    let id = wb.enqueue_prompt("from queue".into(), vec![]).unwrap();
    let held = Rc::new(std::cell::RefCell::new(None));
    let keep = held.clone();
    let (_, v) = cx.add_window_view(|w, cx| {
        let f = cx.new(|cx| Fixture {
            wb,
            root: tmp.path().into(),
            textarea: cx.new(|cx| TextareaState::new(w, cx)),
            search: cx.new(|cx| InputState::new(w, cx)),
            slider: cx.new(|_| SliderState::new().min(0.).max(3.).step(1.)),
            supplements: vec![],
            preview: None,
        });
        keep.replace(Some(f.clone()));
        gpui_kit::base::Root::new(f, w, cx)
    });
    let f = held.borrow_mut().take().unwrap();
    v.simulate_resize(gpui_kit::size(px(420.), px(580.)));
    v.run_until_parked();
    let weak = f.downgrade();
    let _interceptor = v.update(|_, cx| {
        cx.intercept_keystrokes(move |event, w, cx| {
            if !is_supplement_chord(&event.keystroke) {
                return;
            }
            let intercepted = weak
                .update(cx, |f, cx| {
                    if !f.textarea.read(cx).focus_handle(cx).is_focused(w) {
                        return false;
                    }
                    let txt = f.textarea.read(cx).value().to_string();
                    if let Some(cmd) = f.wb.begin_draft_supplement(&txt, &[]) {
                        f.supplements.push(cmd);
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if intercepted {
                cx.stop_propagation();
            }
        })
    });
    // Exercise the textarea's native newline insertion, not just command classification.
    let sends = Rc::new(std::cell::Cell::new(0));
    let seen = sends.clone();
    let _press = f.update(v, |f, cx| {
        cx.subscribe(&f.textarea, move |f, _, event: &InputEvent, _| {
            if let InputEvent::PressEnter { secondary, shift } = event
                && enter_sends(
                    f.wb.settings.enter_to_send.unwrap_or(true),
                    *secondary,
                    *shift,
                )
            {
                seen.set(seen.get() + 1);
            }
        })
    });
    for busy in [false, true] {
        for submit_on_enter in [true, false] {
            v.update(|w, cx| {
                f.update(cx, |f, cx| {
                    f.wb.active_state_mut().unwrap().agent_state = if busy {
                        AgentState::Thinking
                    } else {
                        AgentState::Idle
                    };
                    f.wb.settings.enter_to_send = Some(submit_on_enter);
                    f.textarea.update(cx, |ta, cx| {
                        ta.set_submit_on_enter(submit_on_enter, cx);
                        ta.set_value("first line", w, cx);
                        ta.focus(w, cx);
                    });
                })
            });
            v.simulate_keystrokes("end shift-enter");
            f.update(v, |f, cx| {
                assert_eq!(f.textarea.read(cx).value().as_str(), "first line\n",
                    "Shift+Enter must insert one newline (busy={busy}, Enter sends={submit_on_enter})");
                assert!(f.supplements.is_empty());
                assert_eq!(f.wb.active_queued_prompts().len(), 1);
                assert_eq!(sends.get(), 0, "Shift+Enter must not submit or queue the draft");
            });
        }
    }
    for submit_on_enter in [true, false] {
        v.update(|w, cx| {
            f.update(cx, |f, cx| {
                f.textarea.update(cx, |ta, cx| {
                    ta.set_submit_on_enter(submit_on_enter, cx);
                    ta.set_value("direct draft", w, cx);
                    ta.focus(w, cx);
                })
            })
        });
        v.simulate_keystrokes("ctrl-enter");
    }
    v.update(|w, cx| w.draw(cx).clear(cx));
    let bounds = v
        .debug_bounds("queued-send-1")
        .expect("queue row's send button");
    v.simulate_click(bounds.center(), Default::default());
    f.update(v, |f, _| {
        // Receiving the same click again before the bridge acknowledges must not submit twice.
        assert!(f.wb.begin_queued_supplement(id).is_none());
        assert_eq!(f.supplements.len(), 3);
        assert_eq!(
            f.wb.active_queued_prompts().len(),
            1,
            "draft supplements never enter the ordinary FIFO"
        );
        let mut items = Vec::new();
        for (cmd, expected) in
            f.supplements
                .iter()
                .zip(["direct draft", "direct draft", "from queue"])
        {
            match cmd {
                BridgeCommand::SendAgentCommand {
                    session_id,
                    command:
                        UserCommand::Supplement {
                            turn_id,
                            request_id,
                            content,
                            ..
                        },
                    ..
                } => {
                    assert_eq!(session_id, &session.id);
                    assert_eq!(*turn_id, 9);
                    assert_eq!(content, expected);
                    items.push(*request_id);
                }
                other => panic!("expected an in-turn supplement, not {other:?}"),
            }
        }
        for r in items {
            f.wb.settle_supplement(&session.id, 9, r, true);
        }
        assert!(f.wb.active_queued_prompts().is_empty());
    });
}
