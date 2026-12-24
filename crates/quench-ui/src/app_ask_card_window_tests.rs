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
                    Rc::new(move |_| {let mut tokens=ThemeTokens::for_mode(mode);tokens.column_width=width;(Locale::En,tokens)}),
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
            assert!(
                b.size.height >= px(36.) && b.size.height <= px(42.),
                "compact single-line option"
            );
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

        assert!(v.debug_bounds("ask-custom-0").is_none());
        click!("ask-custom-toggle-0");
        assert!(v.debug_bounds("ask-custom-0").is_some());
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
        click!("ask-custom-toggle-1");
        assert!(v.debug_bounds("ask-custom-1").is_some());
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

#[gpui_kit::test]
fn confirmation_four_choices_is_compact_and_custom_is_progressive(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for (width, height, mode) in [
        (1338., 730., UiThemeMode::PiDark),
        (390., 640., UiThemeMode::PureWhite),
    ] {
        let (_, v) = cx.add_window_view(move |w, cx| {
            let dock = cx.new(|cx| {
                AskChoiceDock::new(
                    ActiveAskForm {
                        call_id: "compact-four-options".into(),
                        header: "Confirm review".into(),
                        questions: vec![quench_core::AskQuestion {
                            question: "Which option should we use?".into(),
                            options: vec![
                                "Recommended".into(),
                                "Alternate".into(),
                                "Review first".into(),
                                "Skip".into(),
                            ],
                            multi_select: false,
                        }],
                    },
                    Rc::new(move |_| {
                        let mut tokens = ThemeTokens::for_mode(mode);
                        tokens.column_width = width;
                        tokens.reading_width = 1100.;
                        (Locale::En, tokens)
                    }),
                    Rc::new(|_, _| false),
                    w,
                    cx,
                )
            });
            let composer = cx.new(|cx| TextareaState::new(w, cx));
            let host = cx.new(|_| Host {
                width,
                dock,
                composer,
            });
            gpui_kit::base::Root::new(host, w, cx)
        });
        v.simulate_resize(gpui_kit::size(px(width), px(height)));
        v.update(|w, cx| w.draw(cx).clear(cx));
        let card = v.debug_bounds("ask-tool-card").unwrap();
        let area = v.debug_bounds("ask-questions").unwrap();
        assert!(card.size.height <= px(350.), "compact card: {:?}", card);
        assert!(area.size.height <= px(height * 0.38 + 1.));
        assert!(
            v.debug_bounds("ask-custom-0").is_none(),
            "optional field not expanded by default"
        );
        let custom = v.debug_bounds("ask-custom-toggle-0").unwrap();
        assert!(custom.size.height >= px(30.) && custom.size.height <= px(36.));
        for id in ["ask-opt-0-0", "ask-opt-0-1", "ask-opt-0-2", "ask-opt-0-3"] {
            let b = v.debug_bounds(id).unwrap();
            assert!(b.size.height >= px(36.) && b.size.height <= px(42.));
            assert!(b.left() >= card.left() && b.right() <= card.right());
        }
        // Narrow windows intentionally bound the body. Reach the optional affordance
        // by a real wheel gesture if it starts below the scroll clip.
        if custom.bottom() > area.bottom() {
            v.simulate_event(gpui_kit::ScrollEvent {
                position: area.center(),
                delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-500.))),
                modifiers: Default::default(),
                touch_phase: gpui_kit::TouchPhase::Moved,
                source: gpui_kit::ScrollSource::Pointer,
            });
            v.update(|w, cx| w.draw(cx).clear(cx));
        }
        let custom = v.debug_bounds("ask-custom-toggle-0").unwrap();
        assert!(
            custom.top() >= area.top() && custom.bottom() <= area.bottom() + px(1.),
            "{width}: custom disclosure not visible: {custom:?} in {area:?}"
        );
        v.simulate_click(custom.center(), Default::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert!(
            v.debug_bounds("ask-custom-0").is_some(),
            "{width}: click must reveal custom input"
        );
        assert!(v.debug_bounds("ask-custom-toggle-0").is_none());
    }
}

struct ScrollIsolationHost {
    dock: Entity<AskChoiceDock>,
    chat: gpui_kit::ScrollHandle,
    wheel_bubbles: Rc<Cell<usize>>,
}
impl Render for ScrollIsolationHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let bubbles = self.wheel_bubbles.clone();
        div()
            .w(px(600.))
            .flex()
            .flex_col()
            .on_scroll(move |_, _, _| bubbles.set(bubbles.get() + 1))
            .child(
                div()
                    .id("ask-test-transcript")
                    .w_full()
                    .h(px(100.))
                    .overflow_y_scroll()
                    .track_scroll(&self.chat)
                    .child(div().h(px(800.)).child("Synthetic conversation")),
            )
            .child(self.dock.clone())
    }
}

#[gpui_kit::test]
fn long_confirmation_contains_wheel_and_keyboard_reveals_options_and_free_text(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let bubbles = Rc::new(Cell::new(0));
    let captured_bubbles = bubbles.clone();
    let chat = gpui_kit::ScrollHandle::new();
    let captured_chat = chat.clone();
    let retained = Rc::new(RefCell::new(None));
    let slot = retained.clone();
    let (_, v) = cx.add_window_view(move |w, cx| {
        let dock = cx.new(|cx| {
            AskChoiceDock::new(
                ActiveAskForm {
                    call_id: "long-confirm".into(),
                    header: "Synthetic confirmation".into(),
                    questions: vec![
                        quench_core::AskQuestion {
                            question: "Select any options".into(),
                            options: (0..18).map(|i| format!("Option {i:02}")).collect(),
                            multi_select: true,
                        },
                        quench_core::AskQuestion {
                            question: "Your own response".into(),
                            options: vec![],
                            multi_select: false,
                        },
                    ],
                },
                Rc::new(|_| {
                    let mut tokens = ThemeTokens::for_mode(UiThemeMode::PiDark);
                    tokens.column_width = 600.;
                    (Locale::En, tokens)
                }),
                Rc::new(|_, _| false),
                w,
                cx,
            )
        });
        *slot.borrow_mut() = Some(dock.clone());
        let host = cx.new(|_| ScrollIsolationHost {
            dock,
            chat: captured_chat,
            wheel_bubbles: captured_bubbles,
        });
        gpui_kit::base::Root::new(host, w, cx)
    });
    let dock = retained.borrow_mut().take().unwrap();
    v.simulate_resize(gpui_kit::size(px(600.), px(620.)));
    v.update(|w, cx| w.draw(cx).clear(cx));
    let area = v.debug_bounds("ask-questions").unwrap();
    assert!(area.size.height <= px(620. * 0.38 + 1.));
    let wheel = |delta| gpui_kit::ScrollEvent {
        position: area.center(),
        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(delta))),
        modifiers: Default::default(),
        touch_phase: gpui_kit::TouchPhase::Moved,
        source: gpui_kit::ScrollSource::Pointer,
    };
    let chat_before = chat.offset();
    for _ in 0..3 {
        v.simulate_event(wheel(-1500.));
        v.update(|w, cx| w.draw(cx).clear(cx));
    }
    let last = v.debug_bounds("ask-custom-1").unwrap();
    assert!(
        last.top() >= area.top() && last.bottom() <= area.bottom() + px(1.),
        "free-text-only question is reachable by wheel"
    );
    assert_eq!(chat.offset(), chat_before);
    assert_eq!(
        bubbles.get(),
        0,
        "wheel at body boundary must not reach chat ancestor"
    );
    for _ in 0..2 {
        v.simulate_event(wheel(1500.));
        v.update(|w, cx| w.draw(cx).clear(cx));
    }
    assert_eq!(chat.offset(), chat_before);
    assert_eq!(bubbles.get(), 0);
    let first = v.debug_bounds("ask-opt-0-0").unwrap();
    assert!(
        first.top() >= area.top() && first.bottom() <= area.bottom(),
        "first row visible after reverse wheel"
    );
    v.simulate_click(first.center(), Default::default());
    v.update(|w, cx| {
        w.draw(cx).clear(cx);
        assert!(
            dock.read(cx).option_focus[0][0].is_focused(w),
            "pointer focuses first real row"
        )
    });
    for i in 1..=17 {
        v.simulate_keystrokes("tab");
        v.update(|w, cx| {
            w.draw(cx).clear(cx);
            let d = dock.read(cx);
            eprintln!("Tab {i}: focus={:?}, reveal={:?}, offset={:?}, max={:?}, child={:?}, viewport={:?}, children={}",d.option_focus[0].iter().position(|f|f.is_focused(w)),d.last_focus_reveal,d.scroll.offset(),d.scroll.max_offset(),d.scroll.bounds_for_item(i+1),d.scroll.bounds(),d.scroll.children_count());
            assert!(
                d.option_focus[0][i].is_focused(w),
                "Tab step {i}, focused option {:?}, offset {:?}",
                d.option_focus[0].iter().position(|f| f.is_focused(w)),
                d.scroll.offset()
            );
        });
    }
    v.update(|w, cx| w.draw(cx).clear(cx));
    let last_option = v.debug_bounds("ask-opt-0-17").unwrap();
    let current_area = v.debug_bounds("ask-questions").unwrap();
    v.update(|w, cx| {
        assert!(
            dock.read(cx).option_focus[0][17].is_focused(w),
            "Tab reaches an offscreen option"
        );
    });
    assert!(
        last_option.top() >= current_area.top() - px(1.)
            && last_option.bottom() <= current_area.bottom() + px(1.),
        "keyboard reveals current focused option: {last_option:?} in {current_area:?}"
    );
    v.simulate_keystrokes("space");
    v.update(|_, cx| assert!(dock.read(cx).choices[0].contains(&"Option 17".to_owned())));
    v.simulate_keystrokes("tab tab");
    v.update(|w, cx| w.draw(cx).clear(cx));
    v.simulate_keystrokes("n o t e");
    v.update(|_, cx| assert_eq!(dock.read(cx).fields[1].read(cx).value().as_str(), "note"));
}
