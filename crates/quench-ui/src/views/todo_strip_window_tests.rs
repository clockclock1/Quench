//! Synthetic GPUI scene; no live sessions, providers, tools or desktop capture.
use super::*;
use crate::state::{AppState, UiThemeMode};
use crate::views::composer::{self, ComposerProps};
use gpui_kit::base::slider::SliderState;
use gpui_kit::component::input::{InputState, TextareaState};
use gpui_kit::{AppContext as _, Context, Entity, Render, TestAppContext};
use quench_core::{AgentEvent, AppSettings};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone, Copy)]
struct Frame {
    width: f32,
    height: f32,
    left: f32,
    right: f32,
    reading: f32,
    mode: UiThemeMode,
    expanded: bool,
    done: bool,
}
const PANE: Frame = Frame {
    width: 1280.,
    height: 640.,
    left: 180.,
    right: 335.,
    reading: 600.,
    mode: UiThemeMode::PiDark,
    expanded: false,
    done: false,
};
const PLAIN: Frame = Frame {
    width: 1120.,
    left: 0.,
    right: 0.,
    reading: 640.,
    mode: UiThemeMode::PureWhite,
    ..PANE
};
const SMALL: Frame = Frame {
    width: 380.,
    height: 490.,
    left: 0.,
    right: 0.,
    expanded: true,
    mode: UiThemeMode::PureWhite,
    ..PANE
};
const FINISHED: Frame = Frame {
    width: 910.,
    left: 0.,
    right: 315.,
    done: true,
    ..PANE
};
struct Fixture {
    frame: Frame,
    state: AppState,
    settings: AppSettings,
    textarea: Entity<TextareaState>,
    search: Entity<InputState>,
    slider: Entity<SliderState>,
}
fn sample(done: bool) -> Vec<TodoItem> {
    let labels = [
        "整理现有清单",
        "梳理项目文件",
        "核对断点续传后的文件大小与校验值",
        "补充窄窗口测试",
        "复核右侧编辑器的宽度",
        "对齐任务面板与输入框的左右边缘",
        concat!(
            "验证当前任务长描述可以换行，并且即使数据持续更新，右侧工作区也不被遮盖。 ",
            "Long label: abcdefghijklmnopqrstuvwxyz0123456789012345678901234567890"
        ),
        "发布前核对清单",
        "更新用户说明",
        "检查已完成项计数",
        "复查所有条目",
        "结束本次演示",
    ];
    labels
        .into_iter()
        .enumerate()
        .map(|(i, text)| TodoItem {
            content: text.to_owned(),
            status: if done || i < 2 {
                TodoStatus::Completed
            } else if i == 6 {
                TodoStatus::InProgress
            } else {
                TodoStatus::Pending
            },
        })
        .collect()
}
impl Fixture {
    fn new(frame: Frame, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut state = AppState::new("C:/synthetic", "demo-model");
        state.todos = sample(frame.done);
        state.todos_expanded = frame.expanded;
        Self {
            frame,
            state,
            settings: Default::default(),
            textarea: cx.new(|cx| TextareaState::new(w, cx).placeholder("输入消息…")),
            search: cx.new(|cx| InputState::new(w, cx)),
            slider: cx.new(|_| SliderState::new().min(0.).max(3.).step(1.)),
        }
    }
}
impl Render for Fixture {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let f = self.frame;
        let layout = crate::motion::Layout::fit(f.width, f.left, f.right);
        let mut t = ThemeTokens::for_mode(f.mode);
        t.reading_width = f.reading;
        t.column_width = layout.column();
        let view = cx.weak_entity();
        let card = super::render(
            TodoStrip {
                locale: Locale::ZhCn,
                todos: &self.state.todos,
                expanded: self.state.todos_expanded,
                summary_only: self.state.todo_summary_only(),
                context: self.state.checklist_context(),
                turn_id: self.state.todo_turn_id,
                scope: 119,
                height: f.height,
            },
            &t,
            move |_, cx| {
                let _ = view.update(cx, |v, cx| {
                    v.state.toggle_checklist();
                    cx.notify();
                });
            },
            w,
            cx,
        );
        let focus = cx.focus_handle();
        let capsule = composer::render(
            ComposerProps {
                locale: Locale::ZhCn,
                textarea: self.textarea.clone(),
                draft_text: "",
                busy: false,
                session_preview_pending: false,
                selections_locked: false,
                execution_save_pending: false,
                focused: false,
                viewport_height: f.height,
                viewport_width: f.width,
                model_name: "demo-model",
                needs_model_setup: false,
                settings: &self.settings,
                agent_mode: Default::default(),
                permission_mode: Default::default(),
                thinking_level: Default::default(),
                mode_menu_open: false,
                permission_menu_open: false,
                model_menu_open: false,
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
                attachments: &[],
                image_count: 0,
                queued_prompts: &[],
                mention_query: None,
                mention_candidates: &[],
                mention_selected: 0,
                slash_selected: 0,
                show_context_pill: false,
                context_ratio: 0.,
                context_compaction_policy: self
                    .settings
                    .context_compaction_policy_for_window(128000),
                retrying: None,
                completion_dismissed: false,
                compact_toolbar: layout.column() < 700.,
                voice_enabled: false,
                voice_recording: false,
            },
            Default::default(),
            &t,
            w,
            cx,
        );
        let pane = |name: &'static str, caption: &'static str, width: f32| {
            div()
                .debug_selector(move || name.into())
                .flex_none()
                .w(px(width))
                .h_full()
                .bg(t.surface)
                .border_1()
                .border_color(t.border_subtle)
                .p(px(12.))
                .text_size(px(12.))
                .text_color(t.text_secondary)
                .child(caption)
        };
        div()
            .w(px(f.width))
            .h(px(f.height))
            .bg(t.canvas)
            .flex()
            .flex_row()
            .overflow_hidden()
            .when(layout.left > 0. && !layout.overlay, |row| {
                row.child(pane("test-sidebar", "项目", layout.left))
            })
            .child(
                div()
                    .debug_selector(|| "test-chat".into())
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .min_h(px(0.))
                            .px(px(24.))
                            .pt(px(18.))
                            .text_color(t.text_muted)
                            .text_size(px(12.))
                            .child("任务进度 · 合成界面测试"),
                    )
                    .children(card)
                    .child(capsule),
            )
            .when(layout.right > 0. && !layout.overlay, |row| {
                row.child(pane("test-right", "右侧工作区", layout.right))
            })
    }
}
#[gpui_kit::test]
fn checklist_shares_composer_edges_across_resizes_and_live_updates(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let keep = Rc::new(RefCell::new(None));
    let retained = keep.clone();
    let (_, v) = cx.add_window_view(|w, cx| {
        let fixture = cx.new(|cx| Fixture::new(PANE, w, cx));
        retained.replace(Some(fixture.clone()));
        gpui_kit::base::Root::new(fixture, w, cx)
    });
    let fixture = keep.borrow_mut().take().unwrap();
    for (step, frame) in [
        PANE,
        SMALL,
        PLAIN,
        Frame {
            reading: 500.,
            right: 420.,
            ..PANE
        },
    ]
    .into_iter()
    .enumerate()
    {
        fixture.update(v, |f, cx| {
            f.frame = frame;
            cx.notify();
        });
        v.simulate_resize(gpui_kit::size(px(frame.width), px(frame.height)));
        v.run_until_parked();
        v.update(|w, cx| w.draw(cx).clear(cx));
        let card = v.debug_bounds("todo-card").unwrap();
        let composer = v.debug_bounds("chat-composer-capsule").unwrap();
        let lane = v.debug_bounds("test-chat").unwrap();
        assert!(
            (card.left() - composer.left()).abs() <= px(1.)
                && (card.right() - composer.right()).abs() <= px(1.),
            "card {card:?}; composer {composer:?}"
        );
        assert!(
            card.left() > lane.left()
                && card.right() < lane.right()
                && card.size.width <= px(frame.reading + 1.)
        );
        assert!(card.bottom() <= composer.top() && card.top() > px(0.));
        let count = v.debug_bounds("todo-count-2-12").unwrap();
        assert!(count.left() > card.left() && count.right() <= card.right());
        if let Some(right) = v.debug_bounds("test-right") {
            assert!(card.right() < right.left());
        }
        let track = v.debug_bounds("todo-progress-track").unwrap();
        let fill = v.debug_bounds("todo-progress-fill").unwrap();
        assert!((f32::from(fill.size.width) / f32::from(track.size.width) - 2. / 12.).abs() < 0.01);
        let more = if step == 0 {
            v.debug_bounds("todo-more")
                .expect("initial compact preview")
        } else {
            assert!(
                v.debug_bounds("todo-more").is_none(),
                "manual collapse survives a resize"
            );
            v.debug_bounds("todo-disclosure").unwrap()
        };
        v.simulate_click(more.center(), Default::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
        let list = v.debug_bounds("todo-list").unwrap();
        assert!(list.size.height <= px((frame.height * 0.25).clamp(68., 220.) + 1.));
        v.simulate_click(list.center(), Default::default());
        v.simulate_keystrokes("end");
        v.update(|w, cx| w.draw(cx).clear(cx));
        let last = v
            .debug_bounds("todo-row-11")
            .expect("last row reachable by scrolling");
        assert!(
            last.bottom() <= list.bottom() + px(1.) && last.bottom() > list.top(),
            "{last:?} vs {list:?}"
        );
        let header = v.debug_bounds("todo-disclosure").unwrap();
        v.simulate_click(header.center(), Default::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert!(v.debug_bounds("todo-row-11").is_none());
    }
    fixture.update(v, |f, cx| {
        let e = f.state.apply_event(AgentEvent::TodosUpdated {
            revision: 0,
            turn_id: 1,
            items: sample(true),
        });
        assert!(e.repaint && !e.appended);
        cx.notify();
    });
    v.update(|w, cx| w.draw(cx).clear(cx));
    assert!(v.debug_bounds("todo-count-12-12").is_some());
    assert!(v.debug_bounds("todo-list").is_none());
    fixture.update(v, |f, cx| {
        assert!(
            !f.state
                .apply_event(AgentEvent::TodosUpdated {
                    revision: 0,
                    turn_id: 1,
                    items: sample(true)
                })
                .repaint
        );
        f.state.apply_event(AgentEvent::TodosUpdated {
            revision: 0,
            turn_id: 1,
            items: vec![],
        });
        cx.notify();
    });
    v.update(|w, cx| w.draw(cx).clear(cx));
    assert!(v.debug_bounds("todo-card").is_none());
}

#[gpui_kit::test]
fn explicit_cancellations_never_render_zero_over_zero_or_turn_into_success(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let (_, v) = cx.add_window_view(|w, cx| {
        let fixture = cx.new(|cx| {
            let mut f = Fixture::new(PANE, w, cx);
            let cancelled = sample(false)
                .into_iter()
                .map(|mut i| {
                    i.status = TodoStatus::Cancelled;
                    i
                })
                .collect();
            f.state.apply_event(AgentEvent::TodosUpdated {
                turn_id: 3,
                revision: 1,
                items: cancelled,
            });
            f
        });
        gpui_kit::base::Root::new(fixture, w, cx)
    });
    v.update(|w, cx| w.draw(cx).clear(cx));
    assert!(v.debug_bounds("todo-cancelled-all").is_some());
    for id in [
        "todo-count-0-0",
        "todo-phase-done",
        "todo-progress-track",
        "todo-list",
    ] {
        assert!(v.debug_bounds(id).is_none(), "{id}");
    }
    let header = v.debug_bounds("todo-disclosure").unwrap();
    v.simulate_click(header.center(), Default::default());
    v.update(|w, cx| w.draw(cx).clear(cx));
    assert!(v.debug_bounds("todo-item-0-cancelled").is_some());
}

#[gpui_kit::test]
fn todo_strip_folds_once_for_its_owner_and_keeps_authoritative_counts(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let keep = Rc::new(RefCell::new(None));
    let retained = keep.clone();
    let (_, v) = cx.add_window_view(|w, cx| {
        let fixture = cx.new(|cx| Fixture::new(PANE, w, cx));
        retained.replace(Some(fixture.clone()));
        gpui_kit::base::Root::new(fixture, w, cx)
    });
    let fixture = keep.borrow_mut().take().unwrap();
    let partial: Vec<_> = ["First", "Second", "Third"]
        .into_iter()
        .map(|name| TodoItem {
            content: name.into(),
            status: TodoStatus::Pending,
        })
        .collect();
    macro_rules! paint {
        () => {
            v.update(|w, cx| w.draw(cx).clear(cx));
        };
    }
    macro_rules! event {
        ($e:expr) => {{
            fixture.update(v, |f, cx| {
                f.state.apply_event($e);
                cx.notify();
            });
            paint!();
        }};
    }
    macro_rules! toggle {
        () => {{
            let header = v.debug_bounds("todo-disclosure").unwrap();
            v.simulate_click(header.center(), Default::default());
            paint!();
        }};
    }
    event!(AgentEvent::TodosUpdated {
        revision: 0,
        turn_id: 7,
        items: partial.clone()
    });
    event!(AgentEvent::Retrying {
        turn_id: 7,
        attempt: 1,
        max_attempts: 3,
        delay_ms: 100,
        reason: "fixture".into()
    });
    event!(AgentEvent::TextDelta {
        turn_id: 7,
        delta: "Narration before the next step.".into()
    });
    event!(AgentEvent::TurnCompleted {
        turn_id: 6,
        final_text: "A different turn.".into()
    });
    assert!(
        v.debug_bounds("todo-row-2").is_some(),
        "retry, narration and other turns do not fold the plan"
    );
    event!(AgentEvent::TurnCompleted {
        turn_id: 7,
        final_text: "Response finished.".into()
    });
    assert!(
        v.debug_bounds("todo-list").is_none(),
        "no preview leaks from the folded strip"
    );
    assert!(
        v.debug_bounds("todo-count-0-3").is_some(),
        "turn completion does not manufacture checklist progress"
    );
    toggle!();
    event!(AgentEvent::TodosUpdated {
        revision: 0,
        turn_id: 7,
        items: partial.clone()
    });
    event!(AgentEvent::TurnCompleted {
        turn_id: 7,
        final_text: "Duplicate.".into()
    });
    assert!(
        v.debug_bounds("todo-row-2").is_some(),
        "manual reopen survives duplicate terminal events"
    );
    for (id, terminal) in [
        (8, AgentEvent::TurnCancelled { turn_id: 8 }),
        (
            9,
            AgentEvent::Error {
                turn_id: Some(9),
                message: "Fixture failure".into(),
            },
        ),
    ] {
        event!(AgentEvent::TodosUpdated {
            revision: 0,
            turn_id: id,
            items: partial
                .iter()
                .cloned()
                .map(|mut item| {
                    item.content = format!("{id}: {}", item.content);
                    item
                })
                .collect()
        });
        event!(terminal);
        assert!(v.debug_bounds("todo-list").is_none());
        assert!(v.debug_bounds("todo-count-0-3").is_some());
        assert!(fixture.read_with(v, |f, _| f.state.todos_auto_folded()));
    }
    let completed = partial
        .iter()
        .cloned()
        .map(|mut item| {
            item.status = TodoStatus::Completed;
            item
        })
        .collect();
    event!(AgentEvent::TodosUpdated {
        revision: 0,
        turn_id: 9,
        items: completed
    });
    assert!(v.debug_bounds("todo-count-3-3").is_some());
    assert!(
        v.debug_bounds("todo-list").is_none(),
        "an explicit all-complete snapshot folds the plan"
    );
    fixture.update(v, |f, cx| {
        assert!(f.state.submit_user_message("A fresh request").is_some());
        cx.notify();
    });
    paint!();
    event!(AgentEvent::TodosUpdated {
        revision: 0,
        turn_id: 9,
        items: partial
    });
    assert!(
        v.debug_bounds("todo-count-3-3").is_some(),
        "next input retains the committed plan; stale earlier writes do not replace it"
    );
}

#[cfg(target_os = "windows")]
#[test]
#[ignore = "writes synthetic PNGs using an actual hidden Windows GPU window"]
fn capture_native_todo_strip_scenes() {
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, point, size};
    let out = std::path::PathBuf::from(
        std::env::var_os("QUENCH_TODO_CAPTURE").expect("specify screenshot directory"),
    );
    std::fs::create_dir_all(&out).unwrap();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let mut scenes = Vec::new();
            for (name, frame) in [
                ("right-pane-active", PANE),
                ("narrow-expanded", SMALL),
                ("wide-reading-column", PLAIN),
                ("right-pane-completed", FINISHED),
            ] {
                let dimensions = size(px(frame.width), px(frame.height));
                let handle = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds {
                                origin: point(px(-10000.), px(-10000.)),
                                size: dimensions,
                            })),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        |w, cx| {
                            let v = cx.new(|cx| Fixture::new(frame, w, cx));
                            cx.new(|cx| gpui_kit::base::Root::new(v, w, cx))
                        },
                    )
                    .unwrap();
                cx.update_window(handle.into(), |_, w, _| w.resize(dimensions))
                    .unwrap();
                scenes.push((name, frame, handle));
            }
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(650))
                    .await;
                for (name, f, h) in scenes {
                    cx.update(|cx| crate::theme::apply_to_gpui(f.mode, cx));
                    let image = cx
                        .update_window(h.into(), |_, w, cx| {
                            for _ in 0..3 {
                                w.draw(cx).clear(cx);
                            }
                            w.render_to_image().unwrap()
                        })
                        .unwrap();
                    assert!(image.width() >= f.width as u32 && image.height() >= f.height as u32);
                    assert!(image.pixels().any(|p| p != image.get_pixel(0, 0)));
                    image.save(out.join(format!("{name}.png"))).unwrap();
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}

#[gpui_kit::test]
fn delegated_jobs_restore_truthful_states_and_expand_without_a_model_checklist(
    cx: &mut TestAppContext,
) {
    use quench_core::{SessionId, SessionMeta, SessionRecord, WorkPhase as P, WorkSnapshot};
    struct Scene(AppState);
    impl Render for Scene {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let jobs = self.0.visible_work();
            let view = cx.weak_entity();
            let open = self
                .0
                .work_expanded
                .unwrap_or_else(|| jobs.iter().any(|(_, j)| !j.phase.settled()));
            let panel = work_panel(
                Locale::ZhCn,
                &jobs,
                open,
                &ThemeTokens::for_mode(UiThemeMode::PiDark),
                move |_, cx| {
                    let _ = view.update(cx, |s, cx| {
                        s.0.work_expanded = Some(!open);
                        cx.notify();
                    });
                },
            );
            div().size_full().children(panel)
        }
    }
    let meta = SessionMeta::new(SessionId::generate(), "parent", "C:/synthetic", "test");
    let make = |id: &str, phase| WorkSnapshot {
        id: SessionId::new(id).unwrap(),
        worker: None,
        title: id.into(),
        details: Default::default(),
        phase,
    };
    let records: Vec<_> = [
        ("returned", P::Returned),
        ("limited", P::Limited),
        ("failed", P::Failed),
        ("cancelled", P::Cancelled),
        ("pending", P::Running),
    ]
    .into_iter()
    .map(|(id, phase)| SessionRecord::WorkUpdated {
        timestamp_ms: 3,
        turn_id: 2,
        job: make(id, phase),
    })
    .collect();
    let state = AppState::from_meta_and_records(&meta, &records);
    assert!(state.todos.is_empty());
    let jobs = state.visible_work();
    assert_eq!(jobs.iter().filter(|(_, j)| j.phase.settled()).count(), 4);
    assert_eq!(jobs.last().unwrap().1.phase, P::Unconfirmed);
    cx.update(gpui_kit::init);
    let keep = Rc::new(RefCell::new(None));
    let retained = keep.clone();
    let (_, v) = cx.add_window_view(|w, cx| {
        let scene = cx.new(|_| Scene(state));
        retained.replace(Some(scene.clone()));
        gpui_kit::base::Root::new(scene, w, cx)
    });
    let scene = keep.borrow_mut().take().unwrap();
    v.simulate_resize(gpui_kit::size(px(800.), px(580.)));
    macro_rules! paint {
        () => {{
            v.run_until_parked();
            v.update(|w, cx| w.draw(cx).clear(cx));
        }};
    }
    paint!();
    assert!(v.debug_bounds("work-row-pending").is_some());
    for phase in [P::Blocked, P::Cancelled, P::Running] {
        scene.update(v, |s, cx| {
            s.0.apply_event(AgentEvent::WorkUpdated {
                turn_id: 2,
                job: make("pending", phase),
            });
            cx.notify();
        });
        paint!();
        assert_eq!(
            v.debug_bounds("work-row-pending").is_some(),
            phase == P::Blocked
        );
    }
    let center = v.debug_bounds("delegated-work-toggle").unwrap().center();
    v.simulate_click(center, Default::default());
    paint!();
    assert!(v.debug_bounds("work-row-failed").is_some());
}
