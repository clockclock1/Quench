//! Change providers while a real composer turn is between two requests.
use super::*;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::mpsc;

#[test]
fn busy_model_picker_preserves_tool_continuation_and_switches_next_send_on_wire() {
    let root = tempfile::tempdir().unwrap();
    let db = Arc::new(FileSessionStore::open(root.path().join("sessions")).unwrap());
    let prefs = Arc::new(FileSettingsStore::open(root.path().join("prefs")));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut settings = settings_with_active_profile();
    settings.thinking_level = ThinkingLevel::Low;
    let mut alpha = settings.profiles[0].clone();
    alpha.id = "alpha".into();
    alpha.model = "gpt-5".into();
    alpha.available_models = vec!["gpt-5".into()];
    alpha.api_base = format!("http://{addr}/alpha/v1");
    let mut beta = alpha.clone();
    beta.id = "beta".into();
    beta.model = "gpt-5.1".into();
    beta.available_models = vec!["gpt-5.1".into()];
    beta.api_base = format!("http://{addr}/beta/v1");
    settings.active_profile_id = Some(alpha.id.clone());
    settings.profiles = vec![alpha, beta];
    prefs.save_settings(&settings).unwrap();

    let (seen, first) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let mut requests = vec![];
        for i in 0..3 {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
            let mut r = BufReader::new(&mut s);
            let mut path = String::new();
            r.read_line(&mut path).unwrap();
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert_ne!(r.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    length = v.trim().parse().unwrap();
                }
            }
            let mut buf = vec![0; length];
            r.read_exact(&mut buf).unwrap();
            let body: Value = serde_json::from_slice(&buf).unwrap();
            requests.push((path, body));
            let choice = if i == 0 {
                seen.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(8)).unwrap();
                json!({"delta":{"tool_calls":[{"index":0,"id":"read","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"fixture.txt\"}"}}]},"finish_reason":"tool_calls"})
            } else {
                json!({"delta":{"content":"OK"},"finish_reason":"stop"})
            };
            let data = format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices":[choice]}));
            write!(s,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",data.len()).unwrap();
        }
        requests
    });
    fs::write(root.path().join("fixture.txt"), "isolated").unwrap();
    let (b, mut events) =
        TokioAgentBridge::start_with_stores(test_config(root.path()), db, prefs).unwrap();
    b.send(BridgeCommand::LoadSettings).unwrap();
    wait_for(&mut events, |e| {
        matches!(e, BridgeEvent::SettingsLoaded { .. })
    });
    b.send(BridgeCommand::CreateSession {
        workspace: root.path().to_owned(),
        title: None,
        use_worktree: false,
        inherit: NewSessionDefaults::default(),
    })
    .unwrap();
    let id = expect_created(&mut events).id;
    wait_for(
        &mut events,
        |e| matches!(e, BridgeEvent::SessionOpened { meta, .. } if meta.id == id),
    );
    let send = |content: &str| {
        b.send(BridgeCommand::SendAgentCommand {
            session_id: id.clone(),
            command: UserCommand::SendComposerMessage {
                content: content.into(),
                images: vec![],
            },
            resume: Some(DesktopResumeConfig {
                model: Some("stale-draft".into()),
            }),
        })
        .unwrap();
    };
    send("first");
    first.recv_timeout(Duration::from_secs(8)).unwrap();
    b.send(BridgeCommand::SetSessionModel {
        session_id: id.clone(),
        profile_id: "beta".into(),
        model: "gpt-5.1".into(),
    })
    .unwrap();
    wait_for(
        &mut events,
        |e| matches!(e, BridgeEvent::SessionUpdated { meta } if meta.id == id && meta.model == "gpt-5.1"),
    );
    b.send(BridgeCommand::SetThinkingLevel {
        session_id: id.clone(),
        level: ThinkingLevel::High,
    })
    .unwrap();
    wait_for(
        &mut events,
        |e| matches!(e, BridgeEvent::SessionUpdated { meta } if meta.id == id && meta.model_selection.as_ref().is_some_and(|s| s.thinking_level == ThinkingLevel::High)),
    );
    send("next");
    release.send(()).unwrap();
    for _ in 0..2 {
        wait_for(
            &mut events,
            |e| matches!(e, BridgeEvent::Agent { session_id, event: AgentEvent::TurnCompleted { .. } } if session_id == &id),
        );
    }
    b.shutdown();
    let requests = server.join().unwrap();
    for (i, (path, body)) in requests.into_iter().enumerate() {
        let (provider, model, effort) = if i < 2 {
            ("alpha", "gpt-5", "low")
        } else {
            ("beta", "gpt-5.1", "high")
        };
        assert!(
            path.starts_with(&format!("POST /{provider}/v1/chat/completions ")),
            "{path}"
        );
        assert_eq!(body["model"], model);
        assert_eq!(body["reasoning_effort"], effort);
        if i == 1 {
            assert!(
                body["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|m| m["role"] == "tool")
            );
        }
    }
}
