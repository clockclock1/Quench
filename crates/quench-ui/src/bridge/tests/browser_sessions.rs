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
