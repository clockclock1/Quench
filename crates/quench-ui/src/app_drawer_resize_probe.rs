//! Actual QuenchApp, synthetic conversation, no bridge, tracker, tray, network or user data.
use super::*;
use gpui_kit::{Bounds, ListOffset, MouseDownEvent, PlatformInput, WindowBounds, point, size};
use std::cell::RefCell;

fn paint(window: &mut Window, cx: &mut App) {
    window.refresh();
    for _ in 0..3 {
        window.draw(cx).clear(cx);
    }
}

fn mouse(kind: &str, x: f32, y: f32, window: &mut Window, cx: &mut App) {
    let position = point(px(x), px(y));
    let event = match kind {
        "down" => PlatformInput::MouseDown(MouseDownEvent {
            position,
            button: MouseButton::Left,
            click_count: 1,
            ..Default::default()
        }),
        "up" => PlatformInput::MouseUp(MouseUpEvent {
            position,
            button: MouseButton::Left,
            click_count: 1,
            ..Default::default()
        }),
        "move" => PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: Some(MouseButton::Left),
            modifiers: Default::default(),
        }),
        _ => unreachable!(),
    };
    window.dispatch_event(event, cx);
    paint(window, cx);
}

#[gpui_kit::test]
fn drawer_drag_keeps_chat_reader_and_tail(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let reference = Rc::new(RefCell::new(None));
    let slot = reference.clone();
    let (_, window) = cx.add_window_view(move |w, cx| {
        let view = cx.new(|cx| fixture(w, cx));
        slot.replace(Some(view.clone()));
        gpui_kit::base::Root::new(view, w, cx)
    });
    let app = reference.take().unwrap();
    window.simulate_resize(size(px(1400.), px(800.)));
    window.update(|w, cx| verify(&app, w, cx, false)).unwrap();
}

fn fixture(w: &mut Window, cx: &mut Context<QuenchApp>) -> QuenchApp {
    let mut app = QuenchApp::build::<false>(
        AgentConfig::new("synthetic-workspace"),
        false,
        Default::default(),
        w,
        cx,
    );
    let id = SessionId("resize-fixture".into());
    let mut chat = crate::state::AppState::new("fixture", "Resize fixture");
    for n in 0..96 {
        let user = format!(
            "Prompt {n}: {}",
            "This synthetic row changes its height when the viewport narrows. ".repeat(n % 9 + 3)
        );
        chat.submit_user_message(&user).unwrap();
        let answer = format!(
            "Row {n}: {}",
            "Alpha bravo charlie delta echo foxtrot. ".repeat(n % 7 + 2)
        );
        chat.apply_event(AgentEvent::TextDelta {
            turn_id: n as u64 + 1,
            delta: answer.clone(),
        });
        chat.apply_event(AgentEvent::TurnCompleted {
            turn_id: n as u64 + 1,
            final_text: answer,
        });
    }
    app.workbench.states.insert(id.clone(), chat);
    app.workbench.active_session_id = Some(id);
    app.initial_sessions_loaded = true;
    app.workbench.open_drawer(WorkDrawerTab::Browser);
    app.workbench.set_drawer_width_for_viewport(400., 1400.);
    app.sync_scroller(WorkbenchEffect::default(), cx);
    app
}

#[test]
#[ignore = "hidden Windows GPU, real workbench drag on synthetic conversation"]
fn native_drawer_drag_keeps_chat_reader_and_tail() {
    let outcome = Rc::new(RefCell::new(None));
    let report = outcome.clone();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            let mounted = Rc::new(RefCell::new(None));
            let slot = mounted.clone();
            let sz = size(px(1400.), px(800.));
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            sz,
                        ))),
                        show: false,
                        focus: false,
                        ..window_options()
                    },
                    move |w, cx| {
                        let view = cx.new(|cx| fixture(w, cx));
                        slot.replace(Some(view.clone()));
                        cx.new(|cx| gpui_kit::base::Root::new(view, w, cx))
                    },
                )
                .unwrap();
            let app = mounted.take().unwrap();
            cx.spawn(async move |cx| {
                cx.update_window(window.into(), |_, w, _| w.resize(sz))
                    .unwrap();
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                let result = cx
                    .update_window(window.into(), |_, w, cx| verify(&app, w, cx, true))
                    .unwrap();
                report.replace(Some(result));
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    outcome.take().expect("hidden probe completed").unwrap();
}

fn verify(app: &Entity<QuenchApp>, w: &mut Window, cx: &mut App, gpu: bool) -> Result<(), String> {
    paint(w, cx);
    let grip = |cx: &App| {
        let lay = app.read(cx).layout;
        lay.width - lay.right
    };
    let drag = |cx: &App| matches!(app.read(cx).dragging_pane, Some(ResizePane::Drawer));
    let scroller = app.read(cx).scroller.clone();
    let bounds = w.viewport_size();
    let seam = grip(cx);
    if scroller.read(cx).item_count() < 95 || seam < 600. || seam > 1150. {
        return Err(format!(
            "invalid initial fixture: {bounds:?}, seam={seam}, rows={}",
            scroller.read(cx).item_count()
        ));
    }
    // The original overlapping handle captures this point in chat's scrollbar lane.
    mouse("down", seam - 2., 310., w, cx);
    if drag(cx) {
        return Err(format!(
            "chat side of seam captured by drawer at {}",
            seam - 2.
        ));
    }
    mouse("up", seam - 2., 310., w, cx);
    let active_page = app.read(cx).workbench.active_browser_tab_id;
    for tail in [false, true] {
        scroller.update(cx, |s, cx| {
            if tail {
                s.scroll_to_end(cx);
            } else {
                assert!(s.scroll_to_offset(
                    ListOffset {
                        item_ix: 44,
                        offset_in_item: px(8.)
                    },
                    cx
                ));
            }
        });
        paint(w, cx);
        let start = scroller.read(cx).logical_scroll_top();
        let start_seam = grip(cx);
        let start_thumb = scroller.read(cx).painted_thumb();
        mouse("down", start_seam + 2., 310., w, cx);
        if !drag(cx) {
            return Err(format!(
                "workspace edge did not take drag at {}",
                start_seam + 2.
            ));
        }
        for (kind, x, y) in [
            ("move", start_seam - 80., 361.),
            ("move", start_seam - 155., 257.),
            ("move", start_seam + 32., 390.),
            ("up", start_seam + 32., 390.),
        ] {
            mouse(kind, x, y, w, cx);
            let s = scroller.read(cx);
            let now = s.logical_scroll_top();
            let thumb = s.painted_thumb();
            if kind == "move" && (!thumb.2 || (thumb.0, thumb.1) != (start_thumb.0, start_thumb.1))
            {
                return Err(format!(
                    "thumb moved during resize: before={start_thumb:?}, after={thumb:?}"
                ));
            }
            if kind == "up" && thumb.2 {
                return Err("live scrollbar was not restored".into());
            }
            if tail != s.is_following_tail()
                || (!tail
                    && (now.item_ix != start.item_ix
                        || (now.offset_in_item - start.offset_in_item).abs() > px(1.)))
            {
                return Err(format!(
                    "reader moved: {kind} x={x}, tail={tail}, before={start:?} now={now:?}, follow={}",
                    s.is_following_tail()
                ));
            }
            if (x - grip(cx)).abs() > 10. {
                return Err(format!(
                    "splitter failed to track drag: requested {x}, actual {}, goal {:?}, drag {:?}, inset {}",
                    grip(cx),
                    app.read(cx)
                        .workbench
                        .target_pane_layout(f32::from(w.viewport_size().width)),
                    app.read(cx).dragging_pane,
                    app.read(cx).drawer_grab_inset
                ));
            }
            if app.read(cx).workbench.drawer_tab != WorkDrawerTab::Browser
                || app.read(cx).workbench.active_browser_tab_id != active_page
            {
                return Err("browser page changed".into());
            }
        }
        if drag(cx) {
            return Err("mouse-up left resize active".into());
        }
        eprintln!(
            "tail={tail}: initial anchor={start:?}, final={:?}, divider {start_seam} -> {}",
            scroller.read(cx).logical_scroll_top(),
            grip(cx)
        );
    }
    let before_wheel = scroller.read(cx).logical_scroll_top();
    w.dispatch_event(
        PlatformInput::Scroll(gpui_kit::ScrollEvent {
            position: point(px(grip(cx) - 100.), px(310.)),
            delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(320.))),
            ..Default::default()
        }),
        cx,
    );
    paint(w, cx);
    let after_wheel = scroller.read(cx).logical_scroll_top();
    if scroller.read(cx).is_following_tail()
        || (before_wheel.item_ix == after_wheel.item_ix
            && before_wheel.offset_in_item == after_wheel.offset_in_item)
    {
        return Err(format!(
            "normal scrolling failed to resume: {before_wheel:?} -> {after_wheel:?}"
        ));
    }
    // A button-up delivered outside the window is sometimes observed only as a
    // subsequent mouse-move with no buttons. Do not leave an invisible capture.
    let seam = grip(cx);
    mouse("down", seam + 4., 320., w, cx);
    w.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(seam - 60.), px(335.)),
            pressed_button: None,
            modifiers: Default::default(),
        }),
        cx,
    );
    paint(w, cx);
    if drag(cx) || scroller.read(cx).painted_thumb().2 || (grip(cx) - seam).abs() > 1. {
        return Err("buttonless re-entry left the divider or thumb captured".into());
    }
    if gpu {
        let image = w.render_to_image().map_err(|e| e.to_string())?;
        if !image.pixels().any(|p| p != image.get_pixel(0, 0)) {
            return Err("blank frame".into());
        }
        eprintln!(
            "GPU readback {}x{}, synthetic browser page {active_page}",
            image.width(),
            image.height()
        );
    }
    Ok(())
}
