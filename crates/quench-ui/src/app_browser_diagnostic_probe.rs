//! Reproduce duplicate native browser failures in the real chat entry point (synthetic data).
use super::*;
use crate::state::{AppState, TimelineBlock, TimelineItem, ToolCardStatus};
use gpui_kit::{Bounds, WindowBounds, point, size};
use std::cell::RefCell;

const MESSAGE: &str = "Could not load the embedded browser page (WebView2 status 9).";

fn fixture(w: &mut Window, cx: &mut Context<QuenchApp>) -> QuenchApp {
    let mut app = QuenchApp::build::<false>(
        AgentConfig::new("synthetic-workspace"),
        false,
        Default::default(),
        w,
        cx,
    );
    let owner = SessionId("synthetic-browser-diagnostics".into());
    let mut chat = AppState::new("fixture", "fixture");
    chat.submit_user_message("Open fixture").unwrap();
    chat.apply_event(AgentEvent::ReasoningDelta {
        turn_id: 1,
        delta: "Check the page.".into(),
    });
    chat.apply_event(AgentEvent::ToolCallRequested {
        turn_id: 1,
        call_id: "nav1".into(),
        tool_name: "browser_navigate".into(),
        arguments: serde_json::json!({"url":"https://example.invalid/"}),
    });
    app.workbench.states.insert(owner.clone(), chat);
    app.workbench.active_session_id = Some(owner.clone());
    app.initial_sessions_loaded = true;
    let id = app.workbench.launch_new_dock_page().unwrap();
    let send = |app: &mut QuenchApp, event, cx: &mut Context<QuenchApp>| {
        app.apply_bridge_event(
            BridgeEvent::Agent {
                session_id: owner.clone(),
                event,
            },
            cx,
        )
    };
    // Native completion and runtime tool reply may arrive in either order.
    for (i, status) in [9, 0, 9].iter().enumerate() {
        app.apply_bridge_event(
            BridgeEvent::BrowserScoped {
                owner: Some(owner.clone()),
                epoch: app.workbench.browser_epoch,
                event: Box::new(BridgeEvent::BrowserFailed {
                    tab_id: Some(id),
                    message: format!(
                        "Could not load the embedded browser page (WebView2 status {status})."
                    ),
                }),
            },
            cx,
        );
        if i == 1 {
            send(
                &mut app,
                AgentEvent::ToolCallFinished {
                    turn_id: 1,
                    call_id: "nav1".into(),
                    tool_name: "browser_navigate".into(),
                    output: MESSAGE.into(),
                    is_error: true,
                },
                cx,
            );
        }
    }
    app
}

fn verify(app: &Entity<QuenchApp>, window: &mut Window, cx: &mut App) -> Result<(), String> {
    window.refresh();
    for _ in 0..3 {
        window.draw(cx).clear(cx);
    }
    let state = &app.read(cx).workbench;
    let chat = state.active_state().ok_or("no synthetic session")?;
    if state.browser_error.as_deref() != Some(MESSAGE) {
        return Err(format!(
            "tab diagnostic not retained: {:?}, active tab {:?}",
            state.browser_error,
            state.active_browser_tab()
        ));
    }
    // This intentionally bridge-less fixture can also produce "runtime not running".
    // Real actionable runtime notices are independent and must never be filtered by this fix.
    if chat
        .items
        .iter()
        .any(|r| matches!(r, TimelineItem::SystemNotice { text, .. } if text.contains("WebView2")))
    {
        return Err("duplicate top-level WebView2 diagnostic".into());
    }
    let cards = chat.items.iter().filter(|r| matches!(r, TimelineItem::ToolCallCard{turn_id:1, call_id, status:ToolCardStatus::Failed, output,expanded:false,..} if call_id=="nav1" && output==MESSAGE)).count();
    if cards != 1
        || chat.items.blocks().iter().filter(|b| matches!(b,TimelineBlock::AssistantTurn { turn_id:1, indices } if indices.len() >= 2)).count()!=1
    {
        return Err(format!(
            "wrong transcript grouping: {cards} cards, {:?}",
            chat.items.blocks()
        ));
    }
    Ok(())
}

#[gpui_kit::test]
fn repeated_browser_diagnostics_keep_exact_tool_group(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let mount = Rc::new(RefCell::new(None));
    let slot = mount.clone();
    let (_, window) = cx.add_window_view(move |w, cx| {
        let view = cx.new(|cx| fixture(w, cx));
        slot.replace(Some(view.clone()));
        gpui_kit::base::Root::new(view, w, cx)
    });
    let app = mount.take().unwrap();
    window.simulate_resize(size(px(1280.), px(720.)));
    window.update(|w, cx| verify(&app, w, cx)).unwrap();
    assert!(
        window.debug_bounds("browser-tab-diagnostic").is_some(),
        "failed page has a compact status control"
    );
    assert!(
        window.debug_bounds("timeline-detail-nav1").is_none(),
        "tool details start collapsed"
    );
}

#[test]
#[ignore = "hidden Windows GPU, real chat and drawer; no real session, profile, or network"]
fn native_repeated_browser_diagnostics_keep_exact_tool_group() {
    let result = Rc::new(RefCell::new(None));
    let out = result.clone();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            let mount = Rc::new(RefCell::new(None));
            let slot = mount.clone();
            let sz = size(px(1280.), px(720.));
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
            let app = mount.take().unwrap();
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                out.replace(Some(
                    cx.update_window(window.into(), |_, w, cx| verify(&app, w, cx))
                        .unwrap(),
                ));
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    result.take().expect("native probe completed").unwrap()
}

/// Mount production QuenchApp and drive the same native receipts it handles in
/// production. A synthetic HWND exercises visibility/bounds caching without
/// interacting with any real user's browser or desktop window.
#[gpui_kit::test]
fn reused_native_browser_yields_to_blank_tab_hint_until_navigation(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let mounted = Rc::new(RefCell::new(None));
    let capture = mounted.clone();
    let (_, mut v) = cx.add_window_view(move |w, cx| {
        let view = cx.new(|cx| {
            let mut app = QuenchApp::build::<false>(
                AgentConfig::new("synthetic-workspace"),
                false,
                Default::default(),
                w,
                cx,
            );
            let session = SessionId("blank-native-fixture".into());
            app.workbench
                .states
                .insert(session.clone(), AppState::new("fixture", "fixture"));
            app.workbench.active_session_id = Some(session);
            app.initial_sessions_loaded = true;
            app.workbench.open_drawer(WorkDrawerTab::Browser);
            app.workbench.set_drawer_width_for_viewport(420., 1400.);
            app.workbench
                .apply_bridge_event(BridgeEvent::BrowserStarted { hwnd: 1 });
            let id = app.workbench.active_browser_tab_id;
            app.workbench.apply_bridge_event(BridgeEvent::BrowserState {
                tab_id: id,
                address: Some("https://example.invalid/first".into()),
                can_go_back: false,
                can_go_forward: false,
            });
            app
        });
        capture.replace(Some(view.clone()));
        gpui_kit::base::Root::new(view, w, cx)
    });
    let view = mounted.take().unwrap();
    v.simulate_resize(size(px(1400.), px(800.)));
    let check = |v: &mut gpui_kit::VisualTestContext, visible, blank, error| {
        v.run_until_parked();
        v.update(|w, cx| {
            w.refresh();
            w.draw(cx).clear(cx);
            w.draw(cx).clear(cx);
            assert_eq!(view.read(cx).browser_host_visible, Some((1, visible)));
        });
        assert_eq!(v.debug_bounds("dock-blank-browser").is_some(), blank);
        assert_eq!(v.debug_bounds("browser-navigation-error").is_some(), error);
    };
    check(&mut v, true, false, false);
    let id = v.update(|_, cx| {
        view.update(cx, |app, cx| {
            let id = app.workbench.launch_new_dock_page().unwrap();
            cx.notify();
            id
        })
    });
    check(&mut v, false, true, false);
    // Typing is not navigation: the placeholder should not disappear yet.
    v.update(|w, cx| {
        view.update(cx, |app, cx| {
            app.browser_address_input.update(cx, |input, cx| {
                input.set_value("https://example.invalid/second", w, cx)
            });
            cx.notify();
        })
    });
    check(&mut v, false, true, false);
    let receipt = |v: &mut gpui_kit::VisualTestContext, event| {
        v.update(|_, cx| {
            view.update(cx, |app, cx| {
                app.workbench.apply_bridge_event(event);
                cx.notify();
            })
        })
    };
    receipt(
        &mut v,
        BridgeEvent::BrowserLoading {
            tab_id: id,
            loading: true,
        },
    );
    check(&mut v, true, false, false);
    receipt(
        &mut v,
        BridgeEvent::BrowserState {
            tab_id: id,
            address: Some("https://example.invalid/second".into()),
            can_go_back: false,
            can_go_forward: false,
        },
    );
    receipt(
        &mut v,
        BridgeEvent::BrowserLoading {
            tab_id: id,
            loading: false,
        },
    );
    check(&mut v, true, false, false);
    receipt(
        &mut v,
        BridgeEvent::BrowserFailed {
            tab_id: Some(id),
            message: "Synthetic navigation failure".into(),
        },
    );
    check(&mut v, false, false, true);
    receipt(
        &mut v,
        BridgeEvent::BrowserLoading {
            tab_id: id,
            loading: true,
        },
    );
    check(&mut v, true, false, false);
}
