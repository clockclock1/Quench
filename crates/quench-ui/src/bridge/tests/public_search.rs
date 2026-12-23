//! Real desktop creation, session picker, typed approval, provider wire, and native search wire.
//! The model and an explicitly configured SearXNG server share one loopback test endpoint.
use super::*;
use quench_core::{ToolPermission, TurnPermissionCeiling, WebSearchBackend};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};

const PUBLIC: &str = "Pi agent AI coding agent";
const USER: &str = "上网搜索pi这个agent是什么";

fn scripted_endpoint(
    name: &'static str,
    args: Value,
) -> (String, Arc<AtomicUsize>, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    listener.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let (mut socket, _) = match listener.accept() {
                Ok(s) => s,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        Instant::now() < deadline,
                        "fixture never received the final model request"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(e) => panic!("fixture accept: {e}"),
            };
            // Windows accepts sockets with the listener's nonblocking mode.
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut r = BufReader::new(&mut socket);
            let mut head = String::new();
            r.read_line(&mut head).unwrap();
            let mut headers = String::new();
            let mut len = 0;
            loop {
                let mut l = String::new();
                assert_ne!(r.read_line(&mut l).unwrap(), 0);
                if l == "\r\n" {
                    break;
                }
                if let Some((k, v)) = l.split_once(':')
                    && k.eq_ignore_ascii_case("Content-Length")
                {
                    len = v.trim().parse().unwrap()
                }
                headers.push_str(&l);
            }
            let (body, content_type, done) = if head.starts_with("GET /search?") {
                assert!(!headers.to_lowercase().contains("authorization:"));
                assert!(!head.contains("private-model-fixture-key"));
                assert!(
                    head.to_lowercase().contains("coding"),
                    "wrong query on search wire: {head}"
                );
                count.fetch_add(1, Ordering::SeqCst);
                (json!({"results":[{"title":"Public synthetic result","url":"https://example.com/docs","content":"fixture"}]}).to_string(),"application/json",false)
            } else {
                assert!(head.starts_with("POST /v1/chat/completions "), "{head}");
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let req: Value = serde_json::from_slice(&body).unwrap();
                let done = req["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|m| m["role"] == "tool");
                let choice = if done {
                    json!({"delta":{"content":"Finished fixture"},"finish_reason":"stop"})
                } else {
                    json!({"delta":{"tool_calls":[{"index":0,"id":"test-call","type":"function","function":{"name":name,"arguments":args.to_string()}}]},"finish_reason":"tool_calls"})
                };
                (
                    format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices":[choice]})),
                    "text/event-stream",
                    done,
                )
            };
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            if done {
                break;
            }
        }
    });
    (base, hits, server)
}

#[derive(Debug, Clone, Copy)]
enum Case {
    DefaultAuto,
    PickerAuto,
    Ask,
    Edits,
    Deny,
    Plan,
    RestrictedCeiling,
    UnrelatedQuery,
    LocalOnlyRequest,
    PrivateFetch,
}

#[test]
fn native_search_auto_from_new_chat_default_and_explicit_picker_only_runs_scoped_reads() {
    for case in [
        Case::DefaultAuto,
        Case::PickerAuto,
        Case::Ask,
        Case::Edits,
        Case::Deny,
        Case::Plan,
        Case::RestrictedCeiling,
        Case::UnrelatedQuery,
        Case::LocalOnlyRequest,
        Case::PrivateFetch,
    ] {
        let (name, args) = match case {
            Case::UnrelatedQuery => ("web_search", json!({"query":"unpublished project memo"})),
            Case::PrivateFetch => ("web_fetch", json!({"url":"https://127.0.0.1/private"})),
            _ => ("web_search", json!({"query":PUBLIC})),
        };
        let (base, hits, server) = scripted_endpoint(name, args);
        let temp = tempfile::tempdir().unwrap();
        let ws = temp.path().join("work");
        fs::create_dir(&ws).unwrap();
        let db = Arc::new(FileSessionStore::open(temp.path().join("history")).unwrap());
        let prefs = Arc::new(MemorySettingsStore::default());
        let mut settings = settings_with_active_profile();
        settings.profiles[0].api_base = format!("{base}/v1");
        settings.profiles[0].api_key = "private-model-fixture-key".into();
        settings.web_search_backend = WebSearchBackend::Searxng { base_url: base };
        settings.proxy.direct = true;
        settings.new_session_permission_mode = match case {
            Case::Ask | Case::PickerAuto => PermissionMode::Ask,
            Case::Edits => PermissionMode::AcceptEdits,
            _ => PermissionMode::Auto,
        };
        if matches!(case, Case::Plan) {
            settings.agent_mode = AgentMode::Plan;
        }
        if matches!(case, Case::Deny) {
            settings
                .tool_permissions
                .insert(name.into(), ToolPermission::Deny);
        }
        if matches!(case, Case::RestrictedCeiling) {
            settings.turn_permission_ceiling = TurnPermissionCeiling::ReadOnly;
        }
        prefs.save_settings(&settings).unwrap();
        let (bridge, mut e) =
            TokioAgentBridge::start_with_stores(test_config(&ws), db.clone(), prefs).unwrap();
        bridge.send(BridgeCommand::LoadSettings).unwrap();
        wait_for(&mut e, |ev| {
            matches!(ev, BridgeEvent::SettingsLoaded { .. })
        });
        bridge
            .send(BridgeCommand::CreateOrReuseDesktopSession {
                workspace: ws.clone(),
                current: None,
                protected: vec![],
            })
            .unwrap();
        let meta = expect_created(&mut e);
        wait_for(
            &mut e,
            |ev| matches!(ev,BridgeEvent::SessionOpened{meta:m,..} if m.id==meta.id),
        );
        assert_eq!(
            meta.execution_modes().1,
            settings.new_session_permission_mode
        );
        if matches!(case, Case::PickerAuto) {
            bridge
                .send(BridgeCommand::UpdateSessionModes {
                    session_id: meta.id.clone(),
                    workspace: ws,
                    expected_revision: meta.execution_revision,
                    agent_mode: AgentMode::Agent,
                    permission_mode: PermissionMode::Auto,
                })
                .unwrap();
            wait_for(
                &mut e,
                |ev| matches!(ev,BridgeEvent::SessionExecutionSaved{meta:m} if m.id==meta.id && m.execution_modes().1==PermissionMode::Auto),
            );
        }
        bridge
            .send(BridgeCommand::SendAgentCommand {
                session_id: meta.id.clone(),
                resume: Some(DesktopResumeConfig { model: None }),
                command: UserCommand::SendMessage {
                    content: if matches!(case, Case::LocalOnlyRequest) {
                        "Rename the Pi agent label in the sidebar".into()
                    } else if matches!(case, Case::PrivateFetch) {
                        "Read https://127.0.0.1/private".into()
                    } else {
                        USER.into()
                    },
                    images: vec![],
                },
            })
            .unwrap();
        let mut prompts = 0;
        let mut tool_results = vec![];
        loop {
            let BridgeEvent::Agent { event, .. } = wait_for(
                &mut e,
                |ev| matches!(ev,BridgeEvent::Agent{session_id,..} if session_id==&meta.id),
            ) else {
                unreachable!()
            };
            match event {
                AgentEvent::ApprovalPending { request } => {
                    assert_eq!(
                        hits.load(Ordering::SeqCst),
                        0,
                        "{case:?} sent data before approval"
                    );
                    prompts += 1;
                    bridge
                        .send(BridgeCommand::SendAgentCommand {
                            session_id: meta.id.clone(),
                            resume: None,
                            command: UserCommand::RespondApproval {
                                call_id: request.call_id,
                                decision: quench_core::ApprovalDecision::Reject { reason: None },
                            },
                        })
                        .unwrap();
                }
                AgentEvent::ToolCallFinished {
                    tool_name,
                    output,
                    is_error,
                    ..
                } if tool_name == name => tool_results.push((output, is_error)),
                AgentEvent::TurnCompleted { .. } => break,
                _ => {}
            }
        }
        bridge.shutdown();
        server.join().unwrap();
        assert_eq!(
            tool_results.len(),
            1,
            "missing or duplicate native tool result: {case:?}"
        );
        if matches!(case, Case::PrivateFetch) {
            assert!(
                tool_results[0].1 && tool_results[0].0.contains("only public Internet"),
                "private URL must be blocked before DNS: {tool_results:?}"
            );
        }
        if matches!(case, Case::Deny) {
            assert!(tool_results[0].1, "denied tool unexpectedly succeeded");
        }
        let run = matches!(case, Case::DefaultAuto | Case::PickerAuto);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            usize::from(run),
            "unexpected search wire access: {case:?}"
        );
        assert_eq!(
            prompts,
            usize::from(!run && !matches!(case, Case::Deny | Case::PrivateFetch)),
            "unexpected approval: {case:?}"
        );
        assert!(
            tool_results
                .iter()
                .any(|(out, err)| !*err && out.contains("Public synthetic result"))
                == run,
            "{case:?}: {tool_results:?}"
        );
    }
}

#[test]
fn a_scheduled_auto_prompt_is_not_a_live_user_web_grant() {
    let (base, hits, server) = scripted_endpoint("web_search", json!({"query":PUBLIC}));
    let tmp = tempfile::tempdir().unwrap();
    let mut config = test_config(tmp.path())
        .with_api_base(format!("{base}/v1"))
        .with_api_key("fixture");
    config.web_search_backend = WebSearchBackend::Searxng { base_url: base };
    config.proxy.direct = true;
    let store = ScheduledStore::open(tmp.path().join("scheduler"));
    store
        .upsert_task(ScheduledTask {
            id: "lookup".into(),
            name: "Background lookup".into(),
            workspace: tmp.path().to_owned(),
            prompt: USER.into(),
            interval_minutes: 60,
            cron: None,
            model_override: None,
            agent_mode: Some(AgentMode::Agent),
            permission_mode: Some(PermissionMode::Auto),
            enabled: false,
            last_run_ms: None,
            last_status: None,
        })
        .unwrap();
    let sessions = Arc::new(FileSessionStore::open(tmp.path().join("sessions")).unwrap());
    let (b, mut e) = TokioAgentBridge::start_with_scheduler(
        config,
        sessions,
        Arc::new(MemorySettingsStore::default()),
        Some(store),
    )
    .unwrap();
    b.send(BridgeCommand::RunScheduledTaskNow {
        id: "lookup".into(),
    })
    .unwrap();
    let first = wait_for(&mut e, |ev| {
        matches!(
            ev,
            BridgeEvent::Agent {
                event: AgentEvent::ApprovalPending { .. } | AgentEvent::TurnCompleted { .. },
                ..
            }
        )
    });
    let BridgeEvent::Agent {
        session_id,
        event: AgentEvent::ApprovalPending { request },
    } = first
    else {
        panic!("scheduler inherited interactive network authorization")
    };
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    b.send(BridgeCommand::SendAgentCommand {
        session_id,
        resume: None,
        command: UserCommand::RespondApproval {
            call_id: request.call_id,
            decision: quench_core::ApprovalDecision::Reject { reason: None },
        },
    })
    .unwrap();
    wait_for(&mut e, |ev| {
        matches!(
            ev,
            BridgeEvent::Agent {
                event: AgentEvent::TurnCompleted { .. },
                ..
            }
        )
    });
    b.shutdown();
    server.join().unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}
