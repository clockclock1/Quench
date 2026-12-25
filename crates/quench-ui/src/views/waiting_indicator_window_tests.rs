// The turn, the older tool group, and the latest tool group have different lifecycles.
#[gpui_kit::test]
fn waiting_indicator_tracks_turn_and_each_activity_groups_own_status(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for mode in [UiThemeMode::PureWhite, UiThemeMode::PiDark] {
        check_activity_group_lifecycle(cx, mode);
    }
}

fn request_fixture_tool(state: &mut AppState, call: &str) {
    state.apply_event(AgentEvent::ToolCallRequested {
        turn_id: 7,
        call_id: call.into(),
        tool_name: "read_file".into(),
        arguments: serde_json::json!({"path": "fixture.txt"}),
    });
}

fn finish_fixture_tool(state: &mut AppState, call: &str, is_error: bool) {
    state.apply_event(AgentEvent::ToolCallFinished {
        turn_id: 7,
        call_id: call.into(),
        tool_name: "read_file".into(),
        output: if is_error { "fixture error" } else { "ok" }.into(),
        is_error,
    });
}

fn check_activity_group_lifecycle(cx: &mut TestAppContext, mode: UiThemeMode) {
    cx.update(|cx| crate::theme::apply_to_gpui(mode, cx));
    let capture = Rc::new(RefCell::new(None));
    let slot = capture.clone();
    let (_, vcx) = cx.add_window_view(move |w, cx| {
        let view = cx.new(|cx| {
            let mut state = AppState::new("C:/fixture", "fixture");
            for call in ["previous-first", "previous-second"] {
                request_fixture_tool(&mut state, call);
                finish_fixture_tool(&mut state, call, false);
            }
            // Narration separates two activity groups inside the same live turn.
            state.apply_event(AgentEvent::TextDelta {
                turn_id: 7,
                delta: "Continuing the fixture.".into(),
            });
            for call in ["latest-first", "latest-second"] {
                request_fixture_tool(&mut state, call);
                finish_fixture_tool(&mut state, call, false);
            }
            state.apply_event(AgentEvent::StateChanged {
                state: AgentState::Thinking,
            });
            state.set_process_disclosure(ProcessDisclosure::Turn(7), true);
            for id in [1, 4] {
                state.set_process_disclosure(ProcessDisclosure::Activity(id), false);
            }
            let count = state.items.blocks().len();
            TimelineHarness {
                scene: Some((460., 650., mode)),
                display: Default::default(),
                state,
                scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
            }
        });
        slot.replace(Some(view.clone()));
        gpui_kit::base::Root::new(view, w, cx)
    });
    let view = capture.borrow().clone().unwrap();
    const TURN_DOT: &str = "turn-process-7-waiting-indicator";
    macro_rules! draw {
        () => {{
            vcx.run_until_parked();
            vcx.update(|w, cx| w.draw(cx).clear(cx));
        }};
    }
    macro_rules! change {
        ($state:ident, $body:block) => {{
            view.update(vcx, |v, cx| {
                let $state = &mut v.state;
                $body
                let count = v.state.items.blocks().len();
                v.scroller.update(cx, |s, cx| s.update_tail(count, cx));
                cx.notify();
            });
            draw!();
        }};
    }
    // Assert visible status labels, not only the absence of an animation marker.
    macro_rules! headers {
        ($turn:literal, $tail:literal, $waiting:literal) => {{
            assert!(
                vcx.debug_bounds(concat!("turn-process-7-", $turn))
                    .is_some(),
                "turn: {}",
                $turn
            );
            assert!(
                vcx.debug_bounds("activity-group-1-Completed").is_none(),
                "Layer 2 activity group header is removed"
            );
            assert!(
                vcx.debug_bounds(concat!("activity-group-4-", $tail))
                    .is_none(),
                "Layer 2 activity group header is removed"
            );
            assert_eq!(vcx.debug_bounds(TURN_DOT).is_some(), $waiting);
            for dot in [
                "activity-group-1-waiting-indicator",
                "activity-group-4-waiting-indicator",
            ] {
                assert!(
                    vcx.debug_bounds(dot).is_none(),
                    "{dot} is not a model request"
                );
            }
        }};
    }
    draw!();
    headers!("WaitingModel", "Completed", true);
    assert!(
        vcx.debug_bounds("timeline-step-latest-first").is_some(),
        "steps render directly inside the open turn fold"
    );
    assert_eq!(
        vcx.debug_bounds(TURN_DOT).unwrap().size,
        gpui_kit::size(px(6.), px(6.))
    );

    change!(state, {
        state.set_process_disclosure(ProcessDisclosure::Turn(7), false);
    });
    assert!(
        vcx.debug_bounds(TURN_DOT).is_some(),
        "collapsed turn is still waiting"
    );
    change!(state, {
        state.set_process_disclosure(ProcessDisclosure::Turn(7), true);
        state.set_process_disclosure(ProcessDisclosure::Activity(4), true);
        request_fixture_tool(state, "retryable");
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::ExecutingTool,
        });
    });
    headers!("Running", "Running", false);
    assert!(
        vcx.debug_bounds("timeline-step-latest-first").is_some(),
        "expanded activity"
    );

    change!(state, {
        state.apply_event(AgentEvent::ApprovalPending {
            request: quench_core::ApprovalRequest {
                turn_id: 7,
                call_id: "retryable".into(),
                kind: quench_core::ApprovalKind::ToolExecution {
                    tool_name: "read_file".into(),
                    summary: "read fixture".into(),
                    arguments: serde_json::json!({"path":"fixture.txt"}),
                },
            },
        });
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::AwaitingApproval,
        });
    });
    headers!("Approval", "Approval", false);
    change!(state, {
        assert!(state.approve_pending().is_some());
        finish_fixture_tool(state, "retryable", true);
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Thinking,
        });
    });
    headers!("WaitingModel", "Failed", true);

    change!(state, {
        request_fixture_tool(state, "retry-ok");
        finish_fixture_tool(state, "retry-ok", false);
    });
    headers!("WaitingModel", "Completed", true);
    change!(state, {
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 7,
            delta: "An answer.".into(),
        });
    });
    headers!("Running", "Completed", false);
    change!(state, {
        state.apply_event(AgentEvent::TurnCompleted {
            turn_id: 7,
            final_text: "An answer.".into(),
        });
        state.set_process_disclosure(ProcessDisclosure::Turn(7), true);
    });
    headers!("Completed", "Completed", false);

    // A later interrupted turn may stop its open tool; the earlier turn stays completed.
    change!(state, {
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::Idle,
        });
        state.set_process_disclosure(ProcessDisclosure::Turn(7), false);
        state.submit_user_message("Start another turn").unwrap();
        state.apply_event(AgentEvent::StateChanged {
            state: AgentState::ExecutingTool,
        });
        for call in ["next-first", "next-last"] {
            state.apply_event(AgentEvent::ToolCallRequested {
                turn_id: 8,
                call_id: call.into(),
                tool_name: "read_file".into(),
                arguments: serde_json::json!({"path":"fixture.txt"}),
            });
        }
        state.apply_event(AgentEvent::TurnCancelled { turn_id: 8 });
        state.set_process_disclosure(ProcessDisclosure::Turn(8), true);
    });
    assert!(vcx.debug_bounds("turn-process-8-Stopped").is_some());
    assert!(
        vcx.debug_bounds("turn-process-8-waiting-indicator")
            .is_none()
    );
    assert_eq!(
        view.read_with(vcx, |v, _| v.state.tool_card("next-first").unwrap().id()),
        10
    );
    assert!(vcx.debug_bounds("activity-group-10-Stopped").is_none());
    assert!(vcx.debug_bounds("timeline-step-next-first").is_some());
    assert!(vcx.debug_bounds("turn-process-7-Completed").is_some());
}
