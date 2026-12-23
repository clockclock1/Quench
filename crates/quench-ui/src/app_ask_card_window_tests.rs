//! Mounted tests for the real choice dock; no provider, network or desktop profile.
use super::*;
use gpui_kit::{TestAppContext, component::input::Textarea};
use std::cell::{Cell, RefCell};

struct Host {
    width: f32,
    dock: Entity<AskChoiceDock>,
    composer: Entity<TextareaState>,
}
impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(self.width))
            .flex()
            .flex_col()
            .child(self.dock.clone())
            .child(Textarea::new(&self.composer))
    }
}

#[gpui_kit::test]
fn ask_card_rows_keyboard_and_inline_answers_are_independent(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for (width, mode, reduced) in [
        (365., UiThemeMode::PiDark, true),
        (820., UiThemeMode::PureWhite, false),
        (365., UiThemeMode::PureWhite, false),
        (820., UiThemeMode::PiDark, true),
    ] {
        cx.update(|cx| cx.set_reduce_motion(reduced));
        let payloads = Rc::new(RefCell::new(Vec::<String>::new()));
        let captured = payloads.clone();
        let composer_entity = Rc::new(RefCell::new(None));
        let composer_slot = composer_entity.clone();
        let accepted = Rc::new(Cell::new(false));
        let allow = accepted.clone();
        let (_, v) = cx.add_window_view(move |w, cx| {
            let form = ActiveAskForm {
                call_id: "ask-multiple".into(),
                header: "Design".into(),
                questions: vec![
                    quench_core::AskQuestion {
                        question: "Route?".into(),
                        options: vec!["Current".into(), "Different".into()],
                        multi_select: false,
                    },
                    quench_core::AskQuestion {
                        question: "Features?".into(),
                        options: vec!["Fast".into(), "Small".into()],
                        multi_select: true,
                    },
                ],
            };
            let sid = SessionId::new("test").unwrap();
            let mut state = crate::state::AppState::new("project","model");
            state.submit_user_message("initial");
            state.apply_event(AgentEvent::ToolCallRequested {
                turn_id:1, call_id:form.call_id.clone(),tool_name:"ask".into(),
                arguments:serde_json::json!({"header":form.header,"questions":form.questions.iter().map(|q| serde_json::json!({"question":q.question,"options":q.options,"multi_select":q.multi_select})).collect::<Vec<_>>()})
            });
            state.apply_event(AgentEvent::ToolCallFinished {
                turn_id:1, call_id:form.call_id.clone(),tool_name:"ask".into(),output:"waiting".into(),is_error:false
            });
            state.apply_event(AgentEvent::StateChanged { state: quench_core::AgentState::Idle });
            let mut wb = WorkbenchState::new("project","model");
            wb.active_session_id=Some(sid.clone());
            wb.states.insert(sid.clone(),state);
            wb.sessions.push(quench_core::SessionMeta::new(sid.clone(), "test", "project", "model"));
            wb.save_draft_text(&sid,"leave my unrelated draft".into());
            wb.attach_files(vec!["keep.rs".into()]);
            let wb=RefCell::new(wb);
            let dock = cx.new(|cx| {
                AskChoiceDock::new(
                    form,
                    Rc::new(move |_| (Locale::En, ThemeTokens::for_mode(mode))),
                    Rc::new(move |answer, _| {
                        let mut wb = wb.borrow_mut();
                        let before = wb.active_state().unwrap().items.len();
                        let sent = wb.submit_ask_answer(&sid, "ask-multiple", &answer, |command| {
                            assert!(matches!(command, BridgeCommand::SendAgentCommand {
                                session_id, command: quench_core::UserCommand::SendMessage{ content, images }, ..
                            } if session_id == sid && content == answer && images.is_empty()));
                            captured.borrow_mut().push(answer.clone());
                            allow.get()
                        });
                        if !sent {
                            assert_eq!(wb.active_state().unwrap().items.len(), before);
                            assert!(wb.active_state().unwrap().active_ask_form().is_some());
                        }
                        assert_eq!(wb.draft_text_for(&sid), "leave my unrelated draft");
                        assert_eq!(wb.active_attachments(), ["keep.rs"]);
                        sent
                    }),
                    w,
                    cx,
                )
            });
            let composer = cx.new(|cx| {
                let mut input = TextareaState::new(w, cx);
                input.set_value("leave my unrelated draft", w, cx);
                input
            });
            *composer_slot.borrow_mut() = Some(composer.clone());
            let host = cx.new(|_| Host {
                width,
                dock,
                composer,
            });
            gpui_kit::base::Root::new(host, w, cx)
        });
        macro_rules! draw {
            () => {
                v.update(|w, cx| w.draw(cx).clear(cx))
            };
        }
        macro_rules! click {
            ($key:expr) => {{
                let hit = v.debug_bounds($key).expect($key).center();
                v.simulate_click(hit, Default::default());
                draw!();
            }};
        }
        draw!();
        let rows = ["ask-opt-0-0", "ask-opt-0-1", "ask-opt-1-0", "ask-opt-1-1"];
        let initial = rows.map(|s| v.debug_bounds(s).expect(s));
        let heading = v.debug_bounds("ask-disclosure").unwrap();
        for b in &initial {
            assert!(b.size.height >= px(44.));
            assert!(b.size.width > heading.size.width * 0.80);
        }
        for pair in initial.windows(2) {
            assert!(
                pair[0].origin.y + pair[0].size.height <= pair[1].origin.y,
                "options overlap or share a row at {width}px"
            );
        }
        click!("ask-disclosure");
        assert!(v.debug_bounds("ask-submit").is_none());
        assert!(v.debug_bounds("ask-opt-0-0").is_none());
        assert_eq!(heading, v.debug_bounds("ask-disclosure").unwrap());
        click!("ask-disclosure");
        assert_eq!(initial, rows.map(|s| v.debug_bounds(s).expect(s)));
        assert!(
            v.debug_bounds("ask-submit").unwrap().size.height
                >= px(crate::theme::FORM_CONTROL_HEIGHT)
        );
        click!("ask-submit");
        assert!(payloads.borrow().is_empty());
        for option in ["ask-opt-0-0", "ask-opt-0-1", "ask-opt-0-0"] {
            click!(option);
            assert_eq!(initial, rows.map(|s| v.debug_bounds(s).expect(s)));
        }
        click!("ask-submit");
        assert_eq!(
            payloads.borrow().len(),
            1,
            "an explicit partial answer is supported"
        );
        assert!(payloads.borrow()[0].contains("Current"));
        payloads.borrow_mut().clear();

        click!("ask-custom-0");
        v.simulate_keystrokes("/ b g space a");
        draw!();
        // The real dock caps its body height to protect the composer on short windows.
        // Scroll the body like a user before touching the lower question.
        let position = v.debug_bounds("ask-questions").unwrap().center();
        v.simulate_event(gpui_kit::ScrollEvent {
            position,
            delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-600.))),
            modifiers: Default::default(),
            touch_phase: gpui_kit::TouchPhase::Moved,
            source: gpui_kit::ScrollSource::Pointer,
        });
        draw!();
        click!("ask-opt-1-0");
        click!("ask-opt-1-1");
        // Space toggles the same option despite the intervening dock repaint.
        v.simulate_keystrokes("space");
        draw!();
        click!("ask-custom-1");
        v.simulate_keystrokes("x y z");
        draw!();
        assert!(
            payloads.borrow().is_empty(),
            "typing and selection must not submit"
        );

        click!("ask-submit");
        assert_eq!(payloads.borrow().len(), 1);
        let answer = payloads.borrow()[0].clone();
        assert!(
            answer.contains("/bg a") && answer.contains("Fast") && answer.contains("xyz"),
            "{answer}"
        );
        assert!(
            !answer.contains("Current") && !answer.contains("Small"),
            "{answer}"
        );
        assert!(answer.find("/bg a").unwrap() < answer.find("xyz").unwrap());
        click!("ask-disclosure");
        click!("ask-disclosure");
        // The owner rejected the send: the dock must let us retry with the intact answer.
        accepted.set(true);
        click!("ask-submit");
        assert_eq!(payloads.borrow().as_slice(), [answer.clone(), answer]);
        click!("ask-submit");
        assert_eq!(
            payloads.borrow().len(),
            2,
            "an accepted answer is sent only once"
        );
        v.update(|_, cx| {
            assert_eq!(
                composer_entity
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .value()
                    .as_str(),
                "leave my unrelated draft"
            )
        });
    }
}
