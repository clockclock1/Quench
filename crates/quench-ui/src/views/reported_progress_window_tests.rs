// Exercises the real virtualized transcript with only synthetic, provider-visible progress.
#[gpui_kit::test]
fn reported_progress_panel_keeps_wheel_and_streaming_anchor_inside_real_timeline(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let capture = Rc::new(RefCell::new(None));
    let slot = capture.clone();
    let (_, vcx) = cx.add_window_view(move |w, cx| {
        let view = cx.new(|cx| {
            let mut state = AppState::new("C:/synthetic-progress-scroll", "fixture");
            for i in 0..20 {
                state
                    .submit_user_message(&format!("Earlier message {i}"))
                    .unwrap();
            }
            state.submit_user_message("Show reported progress").unwrap();
            state.apply_event(AgentEvent::StateChanged {
                state: AgentState::Thinking,
            });
            state.apply_event(AgentEvent::ReasoningDelta {
                turn_id: 7,
                delta: format!(
                    "START-MARKER\n\n{}\nFirst ending.",
                    "Synthetic status.\n\n".repeat(180)
                ),
            });
            let id = state.items.last().unwrap().id();
            state.set_process_disclosure(ProcessDisclosure::Turn(7), true);
            state.set_process_disclosure(ProcessDisclosure::Thinking(id), true);
            let count = state.items.blocks().len();
            TimelineHarness {
                scene: Some((460., 600., UiThemeMode::PureWhite)),
                state,
                display: Default::default(),
                scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
            }
        });
        slot.replace(Some(view.clone()));
        gpui_kit::base::Root::new(view, w, cx)
    });
    let view = capture.borrow().clone().unwrap();
    let id = view.read_with(vcx, |v, _| v.state.items.last().unwrap().id());
    assert_eq!(id, 22);
    let viewport = "timeline-thinking-viewport-22";
    let content = "timeline-thinking-content-22";
    macro_rules! paint {
        () => {
            for _ in 0..4 {
                vcx.run_until_parked();
                vcx.update(|w, cx| w.draw(cx).clear(cx));
            }
        };
    }
    paint!();
    let pane = vcx
        .debug_bounds(viewport)
        .expect("expanded progress viewport");
    let before = vcx.debug_bounds(content).expect("rendered content");
    assert!(
        before.size.height > pane.size.height + px(200.),
        "long body must not shrink to viewport"
    );
    // Focus and End exercise the same focus/scroll path as a real reader. The
    // independent progress-document test covers automatic initial tail follow.
    vcx.simulate_click(pane.center(), Default::default());
    vcx.simulate_keystrokes("end");
    paint!();
    let pane = vcx.debug_bounds(viewport).unwrap();
    let before = vcx.debug_bounds(content).unwrap();
    let before_offset = before.top() - pane.top();
    assert!(
        before_offset < px(-120.),
        "End should reach the live tail: content={before:?}, pane={pane:?}"
    );
    vcx.simulate_event(gpui_kit::ScrollEvent {
        position: pane.center(),
        delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0., 3.)),
        source: gpui_kit::ScrollSource::Pointer,
        ..Default::default()
    });
    paint!();
    let pane_after = vcx
        .debug_bounds(viewport)
        .expect("outer transcript stayed in place");
    let after_offset = vcx.debug_bounds(content).unwrap().top() - pane_after.top();
    assert!(
        after_offset > before_offset + px(2.),
        "wheel over the text must scroll to earlier progress"
    );
    assert!(
        (pane_after.top() - pane.top()).abs() < px(2.),
        "inner wheel must not move the outer transcript"
    );

    view.update(vcx, |v, cx| {
        v.state.apply_event(AgentEvent::ReasoningDelta {
            turn_id: 7,
            delta: "\n\nLATEST-MARKER\n\nAnother synthetic status.".into(),
        });
        let count = v.state.items.blocks().len();
        v.scroller.update(cx, |s, cx| s.update_tail(count, cx));
        cx.notify();
    });
    paint!();
    let pane_after = vcx.debug_bounds(viewport).unwrap();
    let anchored_offset = vcx.debug_bounds(content).unwrap().top() - pane_after.top();
    assert!(
        (anchored_offset - after_offset).abs() < px(2.),
        "new deltas must not steal the reading position"
    );
    vcx.simulate_click(pane_after.center(), Default::default());
    vcx.simulate_keystrokes("home");
    paint!();
    let pane = vcx.debug_bounds(viewport).unwrap();
    let at_start = vcx.debug_bounds(content).unwrap();
    assert!(
        (at_start.top() - pane.top()).abs() < px(2.),
        "first reported line must remain reachable"
    );
    vcx.simulate_keystrokes("end");
    paint!();
    let pane = vcx.debug_bounds(viewport).unwrap();
    let at_end = vcx.debug_bounds(content).unwrap();
    assert!(
        (at_end.bottom() - pane.bottom()).abs() < px(2.),
        "last reported line must remain reachable"
    );

    // Even a one-pixel movement away from End is reader intent, not layout noise.
    vcx.simulate_event(gpui_kit::ScrollEvent {
        position: pane.center(),
        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(1.))),
        source: gpui_kit::ScrollSource::Pointer,
        ..Default::default()
    });
    paint!();
    let near_pane = vcx.debug_bounds(viewport).unwrap();
    let near = vcx.debug_bounds(content).unwrap();
    let near_offset = near.top() - near_pane.top();
    let previous_offset = at_end.top() - pane.top();
    assert!(
        (near_offset - previous_offset - px(1.)).abs() < px(0.5),
        "one-pixel precision scroll must move the content: {near_offset:?} vs {previous_offset:?}"
    );
    macro_rules! append_status {
        ($delta:expr) => {
            view.update(vcx, |v, cx| {
                v.state.apply_event(AgentEvent::ReasoningDelta {
                    turn_id: 7,
                    delta: $delta.into(),
                });
                let count = v.state.items.blocks().len();
                v.scroller.update(cx, |s, cx| s.update_tail(count, cx));
                cx.notify();
            });
            vcx.executor()
                .advance_clock(std::time::Duration::from_millis(70));
            paint!();
        };
    }
    append_status!("\n\nSynthetic status after a one-pixel reader scroll.");
    let pane = vcx.debug_bounds(viewport).unwrap();
    let content_after = vcx.debug_bounds(content).unwrap();
    assert!(
        (content_after.top() - pane.top() - near_offset).abs() < px(0.5),
        "near-tail reader must remain anchored when streaming extends the text"
    );
    assert!(
        content_after.bottom() > pane.bottom() + px(5.),
        "fixture must have grown below the anchor"
    );
    vcx.simulate_keystrokes("end");
    paint!();
    append_status!("\n\nSynthetic status after returning to the live tail.");
    let pane = vcx.debug_bounds(viewport).unwrap();
    let newest = vcx.debug_bounds(content).unwrap();
    assert!(
        (newest.bottom() - pane.bottom()).abs() < px(2.),
        "explicit End must re-enable tail following"
    );

    // Reading a page back detaches, even though the panel retains keyboard focus.
    vcx.simulate_keystrokes("pageup");
    paint!();
    let page_back = vcx.debug_bounds(content).unwrap().top() - pane.top();
    assert!(
        (page_back - (newest.top() - pane.top()) - pane.size.height).abs() < px(2.),
        "PageUp must move one viewport within reported progress"
    );
    append_status!("\n\nSynthetic status while reading a page back.");
    let pane = vcx.debug_bounds(viewport).unwrap();
    let anchored = vcx.debug_bounds(content).unwrap();
    assert!((anchored.top() - pane.top() - page_back).abs() < px(2.));

    // PageDown returns one page, leaving the new text below. Scrolling the
    // final distance with the wheel (not End) should also resume live updates.
    vcx.simulate_keystrokes("pagedown");
    paint!();
    let pane = vcx.debug_bounds(viewport).unwrap();
    let paged = vcx.debug_bounds(content).unwrap();
    assert!((page_back - (paged.top() - pane.top()) - pane.size.height).abs() < px(2.));
    let remaining = paged.bottom() - pane.bottom();
    assert!(remaining > px(2.), "newly appended progress is still below");
    vcx.simulate_event(gpui_kit::ScrollEvent {
        position: pane.center(),
        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), -remaining - px(1.))),
        source: gpui_kit::ScrollSource::Pointer,
        ..Default::default()
    });
    paint!();
    append_status!("\n\nSynthetic status after wheeling back to the live tail.");
    let pane = vcx.debug_bounds(viewport).unwrap();
    let latest = vcx.debug_bounds(content).unwrap();
    assert!(
        (latest.bottom() - pane.bottom()).abs() < px(2.),
        "returning to the bottom by wheel must also re-enable tail following"
    );
}
