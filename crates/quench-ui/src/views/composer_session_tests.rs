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
        let slash_view = cx.weak_entity();
        let acts = ComposerActions {
            run_slash_command: Some(Rc::new(move |command, window, cx| {
                let _ = slash_view.update(cx, |f, cx| {
                    f.textarea.update(cx, |ta, cx| {
                        ta.set_value(format!("{command} "), window, cx);
                        ta.focus(window, cx);
                    });
                    f.wb.dismiss_completion();
                    cx.notify();
                });
            })),
            pick_mention: Some(Rc::new(move |candidate, window, cx| {
                let _ = mention_view.update(cx, |f, cx| {
                    let text = crate::state::apply_at_mention(
                        &f.textarea.read(cx).value(),
                        &candidate.path_token(),
                    );
                    f.textarea.update(cx, |t, cx| {
                        t.set_value(text, window, cx);
                        t.focus(window, cx);
                    });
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
            pending_supplements: &[],
            mention_query: self.wb.mention_query.as_deref(),
            mention_candidates: &self.wb.mention_candidates,
            mention_selected: self.wb.mention_selected,
            slash_selected: self.wb.slash_selected,
            show_context_pill: false,
            context_ratio: 0.,
            context_compaction_policy: self.wb.active_context_compaction_policy(),
            retrying: None,
            completion_dismissed: self.wb.completion_dismissed(),
            compact_toolbar: self.preview.is_none(),
            voice_enabled: false,
            voice_recording: false,
            voice_transcribing: false,
            send_epoch: 0,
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

/// Live composer popup overlay mounted over the same virtual transcript
/// scroller the desktop uses. No user data, real commands or external tools.
struct CompletionTranscript {
    scroller: Entity<crate::timeline_scroll::MessageScrollerState>,
    clicks: Rc<std::cell::Cell<usize>>,
}

impl Render for CompletionTranscript {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let clicks = self.clicks.clone();
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(crate::timeline_scroll::render(
                self.scroller.clone(),
                811,
                "Latest",
                move |index, _, _| {
                    let clicks = clicks.clone();
                    div()
                        .id(("synthetic-outer-row", index))
                        .debug_selector(move || format!("synthetic-outer-row-{index}"))
                        .w_full()
                        .h(px(74.))
                        .child(format!("Synthetic conversation row {index}"))
                        .on_click(move |_, _, _| clicks.set(clicks.get() + 1))
                        .into_any_element()
                },
                window,
                cx,
            ))
    }
}

#[gpui_kit::test]
fn completion_popups_own_wheel_clicks_and_keyboard_reveal_without_moving_transcript(
    cx: &mut TestAppContext,
) {
    use crate::timeline_scroll::MessageScrollerState;
    use gpui_kit::{
        Bounds, EntityInputHandler, Pixels, ScrollDelta, ScrollEvent, ScrollSource, point,
    };
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let tmp = tempfile::tempdir().unwrap();
    let disk = FileSessionStore::open(tmp.path()).unwrap();
    let session = SessionMeta::new(
        SessionId::generate(),
        "Popup fixture",
        tmp.path(),
        "fixture-model",
    );
    disk.save_meta(&session).unwrap();
    let keep = Rc::new(std::cell::RefCell::new(None));
    let captured = keep.clone();
    let clicked = Rc::new(std::cell::Cell::new(0));
    let backdrop_clicks = clicked.clone();
    let (_, v) = cx.add_window_view(|w, cx| {
        let scroller = cx.new(|cx| MessageScrollerState::new(40, cx));
        let timeline = cx.new(|_| CompletionTranscript {
            scroller: scroller.clone(),
            clicks: backdrop_clicks,
        });
        let f = cx.new(|cx| {
            let mut wb = Fixture::restore(tmp.path(), &session.id);
            wb.locale = Locale::ZhCn;
            wb.apply_bridge_event(BridgeEvent::SessionOpened {
                meta: session.clone(),
                records: vec![],
            });
            Fixture {
                wb,
                root: tmp.path().into(),
                textarea: cx.new(|cx| TextareaState::new(w, cx)),
                search: cx.new(|cx| InputState::new(w, cx)),
                slider: cx.new(|_| SliderState::new()),
                supplements: vec![],
                preview: Some((UiThemeMode::PiDark, timeline.into())),
            }
        });
        captured.replace(Some((f.clone(), scroller)));
        gpui_kit::base::Root::new(f, w, cx)
    });
    let (f, scroller) = keep.take().unwrap();
    v.simulate_resize(gpui_kit::size(px(921.), px(580.)));
    let weak = f.downgrade();
    let _keys = v.update(|_, cx| {
        cx.intercept_keystrokes(move |event, w, cx| {
            let moved = weak
                .update(cx, |f, cx| {
                    if !f.textarea.read(cx).focus_handle(cx).is_focused(w)
                        || event.keystroke.modifiers.modified()
                        || f.textarea.update(cx, |ta, cx| {
                            EntityInputHandler::marked_text_range(ta, w, cx).is_some()
                        })
                    {
                        return false;
                    }
                    let delta = match event.keystroke.key.as_str() {
                        "up" => -1,
                        "down" => 1,
                        _ => return false,
                    };
                    let draft = f.textarea.read(cx).value().to_string();
                    let busy = f.wb.active_state().is_some_and(|s| s.is_busy());
                    let moved = f.wb.move_composer_completion(&draft, busy, delta);
                    if moved {
                        cx.notify();
                    }
                    moved
                })
                .unwrap_or(false);
            if moved {
                cx.stop_propagation();
            }
        })
    });
    macro_rules! paint {
        () => {
            for _ in 0..3 {
                v.run_until_parked();
                v.update(|w, cx| w.draw(cx).clear(cx));
            }
        };
    }
    let inside = |row: Bounds<Pixels>, pane: Bounds<Pixels>| {
        row.top() >= pane.top() - px(1.) && row.bottom() <= pane.bottom() + px(1.)
    };
    paint!();
    // Verify the transcript actually scrolls and underlying rows are clickable.
    scroller.update(v, |s, cx| {
        s.scroll_to_item(10, cx);
    });
    paint!();
    let first_anchor = scroller.read_with(v, |s, _| s.logical_scroll_top());
    let outside = v
        .debug_bounds("synthetic-outer-row-11")
        .expect("rendered backdrop")
        .center();
    v.simulate_click(outside, Default::default());
    assert_eq!(
        clicked.get(),
        1,
        "the backdrop really receives normal clicks"
    );
    clicked.set(0);
    v.simulate_event(ScrollEvent {
        position: outside,
        delta: ScrollDelta::Pixels(point(px(0.), px(-70.))),
        source: ScrollSource::Pointer,
        ..Default::default()
    });
    paint!();
    assert_ne!(
        scroller.read_with(v, |s, _| s.logical_scroll_top()),
        first_anchor
    );
    let anchor = scroller.read_with(v, |s, _| s.logical_scroll_top());

    for (prefix, kind, row_prefix) in [("@", "mention", "mention-row"), ("/", "slash", "slash-row")]
    {
        v.update(|w, cx| {
            f.update(cx, |f, cx| {
                f.wb.clear_mentions();
                f.wb.rearm_completion();
                f.wb.active_state_mut().unwrap().agent_state = if kind == "mention" {
                    quench_core::AgentState::Thinking
                } else {
                    quench_core::AgentState::Idle
                };
                if kind == "mention" {
                    f.wb.set_mention_query(Some("".into()));
                    f.wb.mention_candidates =
                        (0..12).map(|i| format!("fixture-{i}.rs").into()).collect();
                }
                f.textarea.update(cx, |ta, cx| {
                    ta.set_value(prefix, w, cx);
                    ta.focus(w, cx);
                });
                cx.notify();
            })
        });
        paint!();
        let n = if kind == "mention" {
            12
        } else {
            matching_slash_commands_for_locale(Locale::ZhCn, "/").len()
        };
        let pane_id: &'static str =
            Box::leak(format!("composer-{kind}-scroll-viewport").into_boxed_str());
        let surface_id: &'static str =
            Box::leak(format!("composer-{kind}-popup-surface").into_boxed_str());
        let pane = v.debug_bounds(pane_id).expect("completion viewport");
        let surface = v.debug_bounds(surface_id).expect("opaque popup");
        let first: &'static str = Box::leak(format!("{row_prefix}-0").into_boxed_str());
        let last: &'static str = Box::leak(format!("{row_prefix}-{}", n - 1).into_boxed_str());
        assert!(inside(v.debug_bounds(first).unwrap(), pane));
        assert!(
            !inside(v.debug_bounds(last).unwrap(), pane),
            "{kind} must overflow"
        );

        // Physical mouse wheel, then another wheel at the lower boundary.
        for _ in 0..2 {
            v.simulate_event(ScrollEvent {
                position: surface.center(),
                delta: ScrollDelta::Lines(point(0., -40.)),
                source: ScrollSource::Pointer,
                ..Default::default()
            });
            paint!();
            assert!(
                inside(v.debug_bounds(last).unwrap(), pane),
                "{kind} bottom not visible"
            );
            assert_eq!(scroller.read_with(v, |s, _| s.logical_scroll_top()), anchor);
        }
        // Narrowing a scrolled list resets its viewport, rather than leaving
        // the results outside the clip. Restore the full query afterward.
        v.update(|w, cx| {
            f.update(cx, |f, cx| {
                f.wb.rearm_completion();
                let query = if kind == "mention" {
                    f.wb.set_mention_query(Some("fixture-1".into()));
                    f.wb.mention_candidates = vec!["fixture-1.rs".into(), "fixture-10.rs".into()];
                    "@fixture-1"
                } else {
                    "/set"
                };
                f.textarea.update(cx, |ta, cx| ta.set_value(query, w, cx));
                cx.notify();
            })
        });
        paint!();
        let filtered = v.debug_bounds(pane_id).expect("filtered popup");
        assert!(filtered.size.height < pane.size.height);
        assert!(inside(v.debug_bounds(first).unwrap(), filtered));
        assert_eq!(scroller.read_with(v, |s, _| s.logical_scroll_top()), anchor);
        v.update(|w, cx| {
            f.update(cx, |f, cx| {
                f.wb.rearm_completion();
                if kind == "mention" {
                    f.wb.set_mention_query(Some("".into()));
                    f.wb.mention_candidates =
                        (0..12).map(|i| format!("fixture-{i}.rs").into()).collect();
                }
                f.textarea.update(cx, |ta, cx| ta.set_value(prefix, w, cx));
                cx.notify();
            })
        });
        paint!();
        assert!(inside(v.debug_bounds(first).unwrap(), pane));
        // Pointer scrolling never jumps the keyboard highlight.
        assert_eq!(
            f.read_with(v, |f, _| if kind == "mention" {
                f.wb.mention_selected
            } else {
                f.wb.slash_selected
            }),
            0
        );
        for _ in 0..2 {
            v.simulate_event(ScrollEvent {
                position: surface.center(),
                delta: ScrollDelta::Pixels(point(px(0.), px(4000.))),
                source: ScrollSource::Pointer,
                ..Default::default()
            });
            paint!();
            assert!(inside(v.debug_bounds(first).unwrap(), pane));
            assert_eq!(scroller.read_with(v, |s, _| s.logical_scroll_top()), anchor);
        }

        // A blank header click is contained and must not steal input focus.
        v.simulate_click(
            point(surface.left() + px(5.), surface.top() + px(5.)),
            Default::default(),
        );
        paint!();
        assert!(v.debug_bounds(surface_id).is_some());
        assert_eq!(clicked.get(), 0);
        v.update(|w, cx| {
            f.update(cx, |f, cx| {
                assert!(f.textarea.read(cx).focus_handle(cx).is_focused(w))
            })
        });
        // Keyboard navigation wraps and scrolls the selection into view.
        v.simulate_keystrokes("up");
        paint!();
        assert!(
            inside(v.debug_bounds(last).unwrap(), pane),
            "{kind} Up wrap did not reveal last"
        );
        v.simulate_keystrokes("down");
        paint!();
        assert!(
            inside(v.debug_bounds(first).unwrap(), pane),
            "{kind} Down wrap did not reveal first"
        );
        for _ in 0..8 {
            v.simulate_keystrokes("down");
            paint!();
        }
        assert_eq!(
            f.read_with(v, |f, _| if kind == "mention" {
                f.wb.mention_selected
            } else {
                f.wb.slash_selected
            }),
            8
        );
        let chosen = v
            .debug_bounds(Box::leak(format!("{row_prefix}-8").into_boxed_str()))
            .unwrap();
        assert!(inside(chosen, pane), "{kind} selected row clipped");
        assert_eq!(scroller.read_with(v, |s, _| s.logical_scroll_top()), anchor);
        // Hover another visible row without stealing the keyboard selection,
        // then actually click that row rather than the keyboard-selected one.
        let mouse_row = v
            .debug_bounds(Box::leak(format!("{row_prefix}-7").into_boxed_str()))
            .unwrap();
        assert!(inside(mouse_row, pane));
        v.simulate_mouse_move(mouse_row.center(), None, Default::default());
        paint!();
        assert_eq!(
            f.read_with(v, |f, _| if kind == "mention" {
                f.wb.mention_selected
            } else {
                f.wb.slash_selected
            }),
            8
        );
        v.simulate_click(mouse_row.center(), Default::default());
        paint!();
        assert_eq!(clicked.get(), 0, "completion click leaked behind menu");
        assert!(v.debug_bounds(surface_id).is_none());
        v.update(|w, cx| {
            f.update(cx, |f, cx| {
                assert!(f.textarea.read(cx).focus_handle(cx).is_focused(w));
                let text = f.textarea.read(cx).value().to_string();
                if kind == "mention" {
                    assert!(text.contains("fixture-7.rs"), "{text}");
                } else {
                    let cmd = matching_slash_commands_for_locale(Locale::ZhCn, "/")[7];
                    assert_eq!(text, format!("{} ", cmd.name));
                }
            })
        });
        assert_eq!(scroller.read_with(v, |s, _| s.logical_scroll_top()), anchor);
    }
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
                crate::theme::conversation_content_width(width, crate::theme::CONTENT_MAX_WIDTH);
            // GPUI rounds fractional logical gutter lengths onto the pixel grid.
            assert!((f32::from(shell.size.width) - expected_width).abs() <= 0.6);
            assert!((f32::from(shell.center().x) - width / 2.).abs() <= 1.);
            assert!(
                bar.top() >= field.bottom(),
                "toolbar beside editor at {width}px"
            );
            assert!(
                field.size.width >= shell.size.width - px(4.),
                "editor lost its full width"
            );
            let mut controls: Vec<(&str, gpui_kit::Bounds<gpui_kit::Pixels>)> = Vec::new();
            for id in [
                "composer-attach-trigger",
                "composer-mic-trigger",
                "composer-mode-trigger",
                "composer-permission-trigger",
                "composer-model-trigger",
                "composer-submit-trigger",
            ] {
                let bounds = v.debug_bounds(id).unwrap_or_else(|| panic!("missing {id}"));
                assert!(
                    bounds.left() >= shell.left()
                        && bounds.right() <= shell.right()
                        && bounds.top() >= bar.top()
                        && bounds.bottom() <= bar.bottom(),
                    "{id} is clipped at width {width}: {bounds:?}"
                );
                for (other_id, other) in controls.iter().copied() {
                    assert!(
                        bounds.right() <= other.left()
                            || other.right() <= bounds.left()
                            || bounds.bottom() <= other.top()
                            || other.bottom() <= bounds.top(),
                        "{id} overlaps {other_id} at width {width}"
                    );
                }
                controls.push((id, bounds));
            }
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
fn mounted_composer_preserves_ime_composition_and_accepts_post_modal_typing(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{EntityInputHandler, Focusable as _};
    use quench_core::{AgentEvent, AgentState};
    cx.update(gpui_kit::init);
    let tmp = tempfile::tempdir().unwrap();
    let disk = FileSessionStore::open(tmp.path()).unwrap();
    let session = SessionMeta::new(
        SessionId::generate(),
        "IME fixture",
        tmp.path(),
        "fixture-model",
    );
    disk.save_meta(&session).unwrap();
    let mut wb = Fixture::restore(tmp.path(), &session.id);
    wb.apply_bridge_event(BridgeEvent::SessionOpened {
        meta: session.clone(),
        records: vec![],
    });
    wb.apply_bridge_event(BridgeEvent::Agent {
        session_id: session.id,
        event: AgentEvent::StateChanged {
            state: AgentState::Thinking,
        },
    });
    let keep = Rc::new(std::cell::RefCell::new(None));
    let held = keep.clone();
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
        held.replace(Some(f.clone()));
        gpui_kit::base::Root::new(f, w, cx)
    });
    let f = keep.borrow_mut().take().unwrap();
    v.simulate_resize(gpui_kit::size(px(500.), px(580.)));
    v.update(|w, cx| w.draw(cx).clear(cx));
    for key in [
        "composer-permission-trigger",
        "composer-choose-permission-2",
        "composer-text-field",
    ] {
        let bounds = v
            .debug_bounds(key)
            .unwrap_or_else(|| panic!("missing {key}"));
        v.simulate_click(bounds.center(), Default::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
    }
    v.update(|w, cx| {
        f.update(cx, |f, cx| {
            assert!(f.textarea.read(cx).focus_handle(cx).is_focused(w));
            f.textarea.update(cx, |ta, cx| {
                EntityInputHandler::replace_and_mark_text_in_range(
                    ta,
                    None,
                    "ni hao",
                    Some(6..6),
                    w,
                    cx,
                );
                assert!(EntityInputHandler::marked_text_range(ta, w, cx).is_some());
                assert!(matches!(
                    enter_intent(ta.value().as_ref(), false, true),
                    ComposerIntent::None
                ));
                EntityInputHandler::replace_text_in_range(ta, Some(0..6), "你好", w, cx);
                EntityInputHandler::unmark_text(ta, w, cx);
                assert!(EntityInputHandler::marked_text_range(ta, w, cx).is_none());
            });
        });
    });
    v.simulate_keystrokes("end shift-enter a");
    f.update(v, |f, cx| {
        assert_eq!(f.textarea.read(cx).value().as_str(), "你好\na");
        assert!(f.supplements.is_empty());
        assert!(f.wb.active_queued_prompts().is_empty());
    });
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
