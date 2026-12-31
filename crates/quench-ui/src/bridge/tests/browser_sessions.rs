use super::*;
use std::time::{Duration, Instant};

fn switch(bridge: &TokioAgentBridge, id: &SessionId, epoch: u64, tab: u64, url: Option<String>) {
    bridge
        .send(BridgeCommand::SwitchBrowserSession {
            owner: Some(id.clone()),
            epoch,
            tabs: vec![(tab, url, 1.)],
            active: tab,
        })
        .unwrap();
}
fn nav(bridge: &TokioAgentBridge, tab: u64, url: &str) {
    bridge
        .send(BridgeCommand::BrowserNavigate {
            tab_id: Some(tab),
            address: url.to_owned(),
            parent: None,
        })
        .unwrap();
}
fn receipt<F: Fn(&BridgeEvent) -> bool>(
    events: &mut UnboundedReceiver<BridgeEvent>,
    id: &SessionId,
    epoch: u64,
    test: F,
) -> BridgeEvent {
    let deadline = Instant::now() + Duration::from_secs(35);
    while Instant::now() < deadline {
        match events.try_recv() {
            Ok(BridgeEvent::BrowserScoped {
                owner,
                epoch: arrival,
                event,
            }) if owner.as_ref() == Some(id) && arrival == epoch => {
                if test(&event) {
                    return *event;
                }
                if let BridgeEvent::BrowserFailed { message, .. } = *event {
                    panic!("fixture browser failed: {message}");
                }
            }
            Ok(_) => {}
            Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(e) => panic!("fixture browser stopped: {e}"),
        }
    }
    panic!("missing browser receipt for {id} epoch {epoch}");
}
#[test]
fn browser_session_command_gate_rejects_background_and_prior_generation() {
    let a = SessionId::generate();
    let b = SessionId::generate();
    assert!(browser_request_is_current(Some(&a), 3, &a, 3));
    assert!(!browser_request_is_current(Some(&a), 3, &a, 1));
    assert!(!browser_request_is_current(Some(&b), 2, &a, 2));
    assert!(!browser_request_is_current(None, 3, &a, 3));
}
#[test]
fn browser_session_devtools_requires_exact_selected_tab_even_if_native_creation_has_not_settled() {
    // With bridge tab 22 selected, native creation might have failed and left tab 11 active.
    // Every unbound read/layout/screenshot must carry 22 for the native gate, and an
    // explicitly stale identity must be rejected rather than rewritten or sent to tab 11.
    let bound =
        bind_browser_devtools_params(serde_json::json!({"expression":"document.title"}), 22)
            .unwrap();
    assert_eq!(bound["quenchExpectedTab"], 22);
    assert_eq!(bound["expression"], "document.title");
    let layout = bind_browser_devtools_params(serde_json::json!({}), 22).unwrap();
    assert_eq!(layout["quenchExpectedTab"], 22);
    assert!(bind_browser_devtools_params(serde_json::json!({"quenchExpectedTab":11}), 22).is_err());
    assert!(
        bind_browser_devtools_params(serde_json::json!({"quenchExpectedTab":null}), 22).is_err()
    );
    assert!(bind_browser_devtools_params(serde_json::json!([]), 22).is_err());
    let exact = serde_json::json!({"quenchExpectedTab":22,"format":"png"});
    assert_eq!(bind_browser_devtools_params(exact.clone(), 22), Ok(exact));
}

#[test]
fn browser_session_invalid_navigation_receipts_retain_owner_and_epoch() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(FileSessionStore::open(tmp.path()).unwrap());
    let (b, mut ev) = TokioAgentBridge::start_with_store(test_config(tmp.path()), store).unwrap();
    let a = SessionId::generate();
    let other = SessionId::generate();
    for (id, epoch, tab) in [(&a, 1, 11), (&other, 2, 22), (&a, 3, 11)] {
        switch(&b, id, epoch, tab, None);
        nav(&b, tab, "");
    }
    for (id, epoch, tab) in [(&a, 1, 11), (&other, 2, 22), (&a, 3, 11)] {
        receipt(
            &mut ev,
            id,
            epoch,
            |e| matches!(e,BridgeEvent::BrowserFailed{tab_id:Some(t),..} if *t==tab),
        );
    }
    b.shutdown();
}

#[cfg(windows)]
#[test]
#[ignore = "requires installed Windows WebView2 runtime"]
fn browser_session_hidden_native_hosts_keep_separate_pages_and_history() {
    // All hosts in a bridge test share the fixture's *temporary* browser profile.
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(FileSessionStore::open(tmp.path().join("sessions")).unwrap());
    let (b, mut ev) = TokioAgentBridge::start_with_store(test_config(tmp.path()), store).unwrap();
    let a = SessionId::generate();
    let other = SessionId::generate();
    let page = |name: &str| {
        fs::write(
            tmp.path().join(name),
            format!("<!doctype html><title>{name}</title><p>fixture</p>"),
        )
        .unwrap();
        workspace_fs::resolve_workspace_file_url(tmp.path(), name).unwrap()
    };
    let first = page("first.html");
    let second = page("second.html");
    let separate = page("separate.html");
    switch(&b, &a, 1, 11, None);
    nav(&b, 11, &first);
    let BridgeEvent::BrowserStarted { hwnd: first_host } = receipt(&mut ev, &a, 1, |e| {
        matches!(e, BridgeEvent::BrowserStarted { .. })
    }) else {
        unreachable!()
    };
    receipt(
        &mut ev,
        &a,
        1,
        |e| matches!(e,BridgeEvent::BrowserState{tab_id:11,address:Some(u),..} if u==&first),
    );
    nav(&b, 11, &second);
    receipt(
        &mut ev,
        &a,
        1,
        |e| matches!(e,BridgeEvent::BrowserState{tab_id:11,address:Some(u),can_go_back:true,..} if u==&second),
    );
    switch(&b, &other, 2, 22, None);
    nav(&b, 22, &separate);
    let BridgeEvent::BrowserStarted { hwnd: other_host } = receipt(&mut ev, &other, 2, |e| {
        matches!(e, BridgeEvent::BrowserStarted { .. })
    }) else {
        unreachable!()
    };
    assert_ne!(first_host, other_host);
    receipt(
        &mut ev,
        &other,
        2,
        |e| matches!(e,BridgeEvent::BrowserState{tab_id:22,address:Some(u),..} if u==&separate),
    );
    switch(&b, &a, 3, 11, Some(second.clone()));
    let BridgeEvent::BrowserStarted { hwnd: restored } = receipt(&mut ev, &a, 3, |e| {
        matches!(e, BridgeEvent::BrowserStarted { .. })
    }) else {
        unreachable!()
    };
    assert_eq!(restored, first_host);
    b.send(BridgeCommand::BrowserGo { delta: -1 }).unwrap();
    receipt(
        &mut ev,
        &a,
        3,
        |e| matches!(e,BridgeEvent::BrowserState{tab_id:11,address:Some(u),can_go_forward:true,..} if u==&first),
    );
    b.shutdown();
}

#[cfg(windows)]
#[test]
#[ignore = "requires installed Windows WebView2 runtime"]
fn browser_session_cold_archive_lazily_materializes_only_selected_workspace_page() {
    use crate::{
        browser_workspace::Archive,
        state::{WorkDrawerTab, WorkbenchState},
        window_placement::Tracker,
    };
    // Real WebView2, held inside fixture-only hidden hosts. No real external URL is loaded.
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let work = root.join("project");
    fs::create_dir(&work).unwrap();
    let store = Arc::new(FileSessionStore::open(root.join("sessions")).unwrap());
    let id = SessionId::generate();
    let meta = SessionMeta::new(id.clone(), "fixture", &work, "fixture");
    store.save_meta(&meta).unwrap();
    let first_path = work.join("one.html");
    let second_path = work.join("two.html");
    fs::write(&first_path, "<title>one fixture</title><p>one</p>").unwrap();
    fs::write(&second_path, "<title>two fixture</title><p>two</p>").unwrap();
    let first = quench_core::browser::path_to_file_url(&first_path).unwrap();
    let second = quench_core::browser::path_to_file_url(&second_path).unwrap();
    let mut w = WorkbenchState::new(&work, "fixture");
    w.sessions = vec![meta.clone()];
    w.select_session(&id);
    w.open_drawer(WorkDrawerTab::Browser);
    let a = w.active_browser_tab_id;
    let b = w.open_browser_tab(true).unwrap();
    let epoch = w.browser_epoch;
    let (bridge, mut ev) =
        TokioAgentBridge::start_with_store(test_config(&work), store.clone()).unwrap();
    bridge
        .send(BridgeCommand::SwitchBrowserSession {
            owner: Some(id.clone()),
            epoch,
            tabs: vec![(a, None, 1.), (b, None, 1.)],
            active: b,
        })
        .unwrap();
    for (tab, url) in [(a, &first), (b, &second)] {
        bridge
            .send(BridgeCommand::BrowserSelectTab {
                tab_id: tab,
                parent: None,
            })
            .unwrap();
        nav(&bridge, tab, url);
        let state = receipt(
            &mut ev,
            &id,
            epoch,
            |e| matches!(e,BridgeEvent::BrowserState{tab_id,address:Some(address),..} if *tab_id==tab && quench_core::browser::browser_addresses_match(address,url)),
        );
        w.apply_bridge_event(state);
    }
    w.select_browser_tab(a);
    w.set_active_browser_zoom(1.3);
    let writer = Tracker::start(root.into(), true).unwrap();
    writer.browser_scoped(id.clone(), Some(w.browser_snapshot()), Some(work.clone()));
    writer.viewed_session(Some(id.clone()));
    drop(writer);
    bridge.shutdown();
    // New app state and new native bridge, as at a cold program launch.
    let mut cold = WorkbenchState::new(&work, "fixture");
    cold.sessions = vec![meta];
    cold.browser_archive = Archive::load(root);
    cold.select_session(&id);
    assert!(cold.drawer_open);
    assert_eq!(cold.browser_zoom, 1.3);
    let a = cold.browser_tabs[0].id;
    let b = cold.browser_tabs[1].id;
    assert_eq!(cold.active_browser_tab_id, a);
    let epoch = cold.browser_epoch;
    let (bridge, mut ev) =
        TokioAgentBridge::start_with_store(test_config(&work), store.clone()).unwrap();
    bridge
        .send(BridgeCommand::SwitchBrowserSession {
            owner: Some(id.clone()),
            epoch,
            tabs: cold
                .browser_tabs
                .iter()
                .map(|t| (t.id, t.url.clone(), t.zoom))
                .collect(),
            active: a,
        })
        .unwrap();
    let quiet_until = Instant::now() + Duration::from_millis(250);
    while Instant::now() < quiet_until {
        if let Ok(event) = ev.try_recv() {
            assert!(
                !matches!(event,BridgeEvent::BrowserScoped{event,..} if matches!(*event,BridgeEvent::BrowserStarted{..}|BridgeEvent::BrowserState{address:Some(_),..}))
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // Neither a previous generation nor another conversation may overwrite a saved URL.
    bridge
        .send(BridgeCommand::BrowserRememberTab {
            owner: id.clone(),
            epoch: epoch.wrapping_sub(1),
            tab_id: a,
            address: Some(second.clone()),
        })
        .unwrap();
    bridge
        .send(BridgeCommand::BrowserRememberTab {
            owner: SessionId::generate(),
            epoch,
            tab_id: a,
            address: Some(second.clone()),
        })
        .unwrap();
    // Explicit selection uses the same lazy materializer as revealing the pane, but does
    // not request native visibility (safe on the user's desktop).
    bridge
        .send(BridgeCommand::BrowserSelectTab {
            tab_id: a,
            parent: None,
        })
        .unwrap();
    let one = receipt(
        &mut ev,
        &id,
        epoch,
        |e| matches!(e,BridgeEvent::BrowserState{tab_id,address:Some(address),..} if *tab_id==a && quench_core::browser::browser_addresses_match(address,&first)),
    );
    cold.apply_bridge_event(one);
    assert!(!cold.browser_tabs[0].restore_pending && cold.browser_tabs[1].restore_pending);
    let quiet_until = Instant::now() + Duration::from_millis(400);
    while Instant::now() < quiet_until {
        if let Ok(event) = ev.try_recv() {
            assert!(
                !matches!(event,BridgeEvent::BrowserScoped{event,..} if matches!(&*event,BridgeEvent::BrowserState{tab_id,address:Some(address),..} if *tab_id==b && quench_core::browser::browser_addresses_match(address,&second)))
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    bridge
        .send(BridgeCommand::BrowserSelectTab {
            tab_id: b,
            parent: None,
        })
        .unwrap();
    let two = receipt(
        &mut ev,
        &id,
        epoch,
        |e| matches!(e,BridgeEvent::BrowserState{tab_id,address:Some(address),..} if *tab_id==b && quench_core::browser::browser_addresses_match(address,&second)),
    );
    cold.select_browser_tab(b);
    cold.apply_bridge_event(two);
    assert!(!cold.browser_tabs[1].restore_pending);
    bridge.shutdown();
}

#[test]
fn browser_session_cold_restore_rejects_local_file_from_another_workspace_before_native_creation() {
    let temp = tempfile::tempdir().unwrap();
    let work = temp.path().join("owner");
    let other = temp.path().join("other");
    fs::create_dir(&work).unwrap();
    fs::create_dir(&other).unwrap();
    let outside = other.join("outside.html");
    fs::write(&outside, "<title>outside</title>").unwrap();
    let outside = quench_core::browser::path_to_file_url(&outside).unwrap();
    let store = Arc::new(FileSessionStore::open(temp.path().join("sessions")).unwrap());
    let id = SessionId::generate();
    store
        .save_meta(&SessionMeta::new(id.clone(), "owner", &work, "fixture"))
        .unwrap();
    let (bridge, mut events) =
        TokioAgentBridge::start_with_store(test_config(&work), store).unwrap();
    switch(&bridge, &id, 1, 11, Some(outside));
    bridge
        .send(BridgeCommand::BrowserSelectTab {
            tab_id: 11,
            parent: None,
        })
        .unwrap();
    let event = receipt(&mut events, &id, 1, |event| {
        assert!(
            !matches!(
                event,
                BridgeEvent::BrowserStarted { .. }
                    | BridgeEvent::BrowserState {
                        address: Some(_),
                        ..
                    }
            ),
            "unsafe cold address must not create or navigate a native host"
        );
        matches!(
            event,
            BridgeEvent::BrowserFailed {
                tab_id: Some(11),
                ..
            }
        )
    });
    assert!(
        matches!(event,BridgeEvent::BrowserFailed {message,..} if message.contains("workspace"))
    );
    bridge.shutdown();
}

#[cfg(windows)]
#[test]
#[ignore = "requires installed Windows WebView2 runtime"]
fn browser_session_rejected_manual_address_retries_validation_not_prior_document() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(FileSessionStore::open(tmp.path().join("sessions")).unwrap());
    let (b, mut ev) = TokioAgentBridge::start_with_store(test_config(tmp.path()), store).unwrap();
    let owner = SessionId::generate();
    fs::write(tmp.path().join("first.html"), "<title>old fixture</title>").unwrap();
    let first = workspace_fs::resolve_workspace_file_url(tmp.path(), "first.html").unwrap();
    switch(&b, &owner, 1, 11, None);
    nav(&b, 11, &first);
    receipt(
        &mut ev,
        &owner,
        1,
        |e| matches!(e, BridgeEvent::BrowserState { tab_id:11, address:Some(url), .. } if url==&first),
    );
    nav(&b, 11, "javascript:void(0)");
    let failure = receipt(&mut ev, &owner, 1, |e| {
        matches!(
            e,
            BridgeEvent::BrowserFailed {
                tab_id: Some(11),
                ..
            }
        )
    });
    let BridgeEvent::BrowserFailed { message, .. } = failure else {
        unreachable!()
    };
    assert!(message.contains("scheme cannot be loaded"));
    b.send(BridgeCommand::BrowserReload).unwrap();
    receipt(&mut ev, &owner, 1, |e| {
        assert!(
            !matches!(e, BridgeEvent::BrowserState { tab_id:11, address:Some(url), .. } if url==&first),
            "Retry reloaded the prior document"
        );
        matches!(e, BridgeEvent::BrowserFailed { tab_id:Some(11), message: next } if next==&message)
    });
    nav(&b, 11, &first);
    receipt(
        &mut ev,
        &owner,
        1,
        |e| matches!(e, BridgeEvent::BrowserState { tab_id:11, address:Some(url), .. } if url==&first),
    );
    b.shutdown();
}

#[cfg(windows)]
#[test]
#[ignore = "requires installed Windows WebView2 runtime"]
fn browser_session_last_page_close_resets_host_and_manual_backing_tab_recovers() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(FileSessionStore::open(tmp.path().join("sessions")).unwrap());
    let (b, mut ev) = TokioAgentBridge::start_with_store(test_config(tmp.path()), store).unwrap();
    let owner = SessionId::generate();
    let first = tmp.path().join("中文 首页.html");
    let next = tmp.path().join("中文 100% #2.html");
    fs::write(&first, "<title>first fixture</title>").unwrap();
    fs::write(&next, "<title>second fixture</title>").unwrap();
    let first = quench_core::browser::path_to_file_url(&first).unwrap();
    let next = quench_core::browser::path_to_file_url(&next).unwrap();
    switch(&b, &owner, 1, 11, None);
    nav(&b, 11, &first);
    receipt(
        &mut ev,
        &owner,
        1,
        |e| matches!(e,BridgeEvent::BrowserState{tab_id:11,address:Some(url),..} if quench_core::browser::browser_addresses_match(url,&first)),
    );
    b.send(BridgeCommand::BrowserCloseTab {
        tab_id: 11,
        fallback_active: Some(12),
    })
    .unwrap();
    receipt(&mut ev, &owner, 1, |e| {
        matches!(e, BridgeEvent::BrowserStarted { hwnd: 0 })
    });
    // No SwitchBrowserSession round-trip is necessary: bridge owns the same
    // hidden fallback ID immediately, and a user-entered URL revives it.
    nav(&b, 12, &next);
    receipt(
        &mut ev,
        &owner,
        1,
        |e| matches!(e,BridgeEvent::BrowserState{tab_id:12,address:Some(url),..} if quench_core::browser::browser_addresses_match(url,&next)),
    );
    b.shutdown();
}

#[test]
fn map_browser_host_event_rewrites_adopted_background_tab_id() {
    use crate::browser_host::BrowserHostEvent;
    let state = map_browser_host_event(
        BrowserHostEvent::State {
            tab_id: 1,
            address: Some("https://example.test/".into()),
            can_go_back: true,
            can_go_forward: false,
        },
        1,
        5,
    );
    assert!(matches!(
        state,
        BridgeEvent::BrowserState {
            tab_id: 5,
            address: Some(ref url),
            can_go_back: true,
            can_go_forward: false,
        } if url == "https://example.test/"
    ));
    let other = map_browser_host_event(
        BrowserHostEvent::Title {
            tab_id: 2,
            title: "Other".into(),
        },
        1,
        5,
    );
    assert!(matches!(
        other,
        BridgeEvent::BrowserTitle {
            tab_id: 2,
            title: ref t,
        } if t == "Other"
    ));
}

fn test_worker(tmp: &tempfile::TempDir) -> (Worker, UnboundedReceiver<BridgeEvent>) {
    let store = Arc::new(FileSessionStore::open(tmp.path()).unwrap());
    let settings_store = Arc::new(FileSettingsStore::open(tmp.path().join("settings.json")));
    let (events, rx) = tokio::sync::mpsc::unbounded_channel();
    let (browser_cdp_tx, _cdp_rx) = tokio::sync::mpsc::unbounded_channel();
    let (bg_change_tx, _bg_rx) = tokio::sync::mpsc::unbounded_channel();
    let (term_change_tx, _term_rx) = tokio::sync::mpsc::unbounded_channel();
    let (scheduled_done_tx, _sched_rx) = tokio::sync::mpsc::unbounded_channel();
    let (webui_chat_tx, _webui_rx) = tokio::sync::mpsc::unbounded_channel();
    let (mcp_oauth_tx, _oauth_rx) = tokio::sync::mpsc::unbounded_channel();
    let (mcp_connect_tx, _connect_rx) = tokio::sync::mpsc::unbounded_channel();
    let worker = Worker {
        detached_workers: Default::default(),
        base: test_config(tmp.path()),
        model_settings: AppSettings::default(),
        store,
        settings_store,
        drafts_path: None,
        composer_drafts: HashMap::new(),
        queues_path: None,
        queued_prompts: HashMap::new(),
        editor_command: None,
        events,
        sessions: HashMap::new(),
        reference_picks: HashMap::new(),
        continued_failures: HashMap::new(),
        mcp: McpToolSet::default(),
        live_mcp_shared: Arc::new(std::sync::Mutex::new(McpToolSet::default())),
        mcp_access: Default::default(),
        mcp_oauth_tx,
        mcp_oauth_seq: 0,
        mcp_connect_tx,
        mcp_connect_seq: 0,
        mcp_oauth_pending: HashMap::new(),
        mcp_oauth_grants: HashMap::new(),
        mcp_configs: Vec::new(),
        connected_mcp: Vec::new(),
        browser: None,
        fixture_browser_profile: tempfile::tempdir().ok(),
        browser_owner: Some(SessionId::generate()),
        browser_epoch: 7,
        host_epoch: Default::default(),
        browser_active: 1,
        browser_tabs: vec![(1, None, 1.)],
        browser_materialized: HashSet::new(),
        browser_tab_alias: None,
        browser_host_alias: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        parked_browsers: Default::default(),
        browser_cdp_tx,
        browser_binding: watch::channel((None, 0)).0,
        browser_parent: 0,
        bg_tasks: BackgroundTaskManager::with_notifier(bg_change_tx),
        terminals: TerminalManager::with_notifier(term_change_tx),
        scheduled_store: None,
        scheduled_inflight: HashMap::new(),
        scheduled_done_tx,
        webui: None,
        webui_hub: Default::default(),
        webui_chat_tx,
        preview_server: None,
        preview_seq: 0,
        voice_recorder: None,
        voice_job: None,
        voice_deploy_job: None,
        voice_deploy_cancel: None,
        sync: ExternalSyncState::default(),
    };
    (worker, rx)
}

#[test]
fn browser_cdp_routes_background_owner_without_inactive_rejection() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut worker, _rx) = test_worker(&tmp);
    let bg = SessionId::generate();
    // Background evaluate before navigating returns the same "no open page" message as foreground,
    // never "This conversation's browser is not active."
    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
    worker.browser_cdp(
        &bg,
        0,
        quench_core::BrowserCdpRequest {
            method: "Runtime.evaluate",
            params: serde_json::json!({ "expression": "1+1" }),
            reply: reply_tx,
        },
    );
    let err = reply_rx.blocking_recv().unwrap().unwrap_err();
    assert!(
        err.contains("no open page"),
        "expected background no-page error, got: {err}"
    );
    // Missing URL on Page.navigate returns the standard validation error in the background too.
    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
    worker.browser_cdp(
        &bg,
        0,
        quench_core::BrowserCdpRequest {
            method: "Page.navigate",
            params: serde_json::json!({}),
            reply: reply_tx,
        },
    );
    let err = reply_rx.blocking_recv().unwrap().unwrap_err();
    assert!(
        err.contains("did not include an address"),
        "expected background validation error, got: {err}"
    );
}

#[cfg(windows)]
#[test]
#[ignore = "requires installed Windows WebView2 runtime"]
fn unparking_background_browser_reparents_webview_to_app_window() {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetParent, WINDOW_EX_STYLE, WS_POPUP,
    };
    use windows::core::w;

    let tmp = tempfile::tempdir().unwrap();
    let html = tmp.path().join("pelican.html");
    fs::write(&html, "<!doctype html><title>Pelican</title><p>ok</p>").unwrap();
    let url = workspace_fs::resolve_workspace_file_url(tmp.path(), "pelican.html").unwrap();

    let parent = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("Static"),
            w!("QuenchParentTest"),
            WS_POPUP,
            0,
            0,
            800,
            600,
            None,
            None,
            None,
            None,
        )
    }
    .expect("create hidden test parent window");

    let (mut worker, _rx) = test_worker(&tmp);
    worker.browser_reparent(parent.0 as isize);

    let bg = SessionId::generate();
    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
    worker.browser_cdp(
        &bg,
        0,
        quench_core::BrowserCdpRequest {
            method: "Page.navigate",
            params: serde_json::json!({ "url": url }),
            reply: reply_tx,
        },
    );
    reply_rx
        .blocking_recv()
        .expect("reply sender")
        .expect("background navigate");

    let bg_hwnd = worker.parked_browsers.back().unwrap().host.hwnd();
    assert_ne!(bg_hwnd, 0);
    // While parked in the background, it must stay detached from the foreground window.
    let parked_parent = unsafe { GetParent(HWND(bg_hwnd as *mut _)) }.unwrap_or_default();
    assert_ne!(parked_parent.0 as isize, parent.0 as isize);

    // Selecting the background session must reparent its WebView2 HWND to the app window.
    worker.switch_browser_session(Some(bg), 1, vec![(1, None, 1.)], 1);
    worker.browser_set_visible(true);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut actual_parent = 0isize;
    while Instant::now() < deadline {
        actual_parent = unsafe { GetParent(HWND(bg_hwnd as *mut _)) }
            .unwrap_or_default()
            .0 as isize;
        if actual_parent == parent.0 as isize {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        actual_parent, parent.0 as isize,
        "unparked background WebView2 remained parented to 0x{actual_parent:X} instead of 0x{:X}",
        parent.0 as isize
    );

    worker.browser.take();
    unsafe {
        let _ = DestroyWindow(parent);
    }
}
