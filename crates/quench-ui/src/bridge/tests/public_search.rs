//! Real desktop creation, session picker, typed approval, provider wire, and native search wire.
//! The model and an explicitly configured SearXNG server share one loopback test endpoint.
use super::*;
use quench_core::{ToolPermission, TurnPermissionCeiling, WebSearchBackend};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const PUBLIC: &str = "Pi agent AI coding agent";
const USER: &str = "上网搜索pi这个agent是什么";
const PRIOR: &str = "12306 MCP";
const FOLLOWUP: &str = "去网上找mcp啊，开源项目的";

/// Optional protocol-repair / mixed-batch behaviour for the scripted model endpoint.
#[derive(Clone, Default)]
struct SearchScript {
    repair: bool,
    mixed: bool,
    followup_edit: bool,
    unknown: bool,
    wire: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
}

fn scripted_endpoint(
    name: &'static str,
    args: Value,
) -> (String, Arc<AtomicUsize>, std::thread::JoinHandle<()>) {
    endpoint(name, args, None)
}

fn endpoint(
    name: &'static str,
    args: Value,
    script: Option<SearchScript>,
) -> (String, Arc<AtomicUsize>, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    listener.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut repair_sent = false;
        loop {
            let (mut socket, _) = match listener.accept() {
                Ok(s) => s,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if script
                        .as_ref()
                        .is_some_and(|s| s.stop.load(Ordering::SeqCst))
                    {
                        return;
                    }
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
                if let Some(s) = &script {
                    s.wire.lock().unwrap().push(head.clone());
                }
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
                let prior = script.is_some()
                    && req["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .rev()
                        .find(|m| m["role"] == "user")
                        .is_some_and(|m| {
                            m["content"].as_str().and_then(|text| text.lines().last())
                                == Some(PRIOR)
                        });
                let choice = if prior {
                    json!({"delta":{"content":"fixture acknowledgment"},"finish_reason":"stop"})
                } else if script.as_ref().is_some_and(|s| s.repair) && !repair_sent {
                    repair_sent = true;
                    json!({"delta":{"tool_calls":[{"index":0,"id":"broken","type":"function","function":{"name":name,"arguments":"{"}}]},"finish_reason":"length"})
                } else if !done && script.as_ref().is_some_and(|s| s.mixed) {
                    let (second, arguments) = if script.as_ref().is_some_and(|s| s.unknown) {
                        ("fixture_unregistered", "{}")
                    } else if script.as_ref().is_some_and(|s| s.followup_edit) {
                        ("write_file", r#"{"path":"second.txt","content":"second"}"#)
                    } else {
                        ("read_file", r#"{"path":"fixture-note.txt"}"#)
                    };
                    json!({"delta":{"tool_calls":[{"index":0,"id":"test-call","type":"function","function":{"name":name,"arguments":args.to_string()}},{"index":1,"id":"second","type":"function","function":{"name":second,"arguments":arguments}}]},"finish_reason":"tool_calls"})
                } else if done {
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

/// Real composer command -> durable session choice -> running agent. A permission
/// upgrade during an approval only applies to the following call in the same batch.
#[test]
fn running_desktop_permission_picker_preserves_pending_approval_and_changes_next_edit() {
    let (base, _, server) = endpoint(
        "write_file",
        json!({"path":"first.txt","content":"first"}),
        Some(SearchScript {
            mixed: true,
            followup_edit: true,
            ..Default::default()
        }),
    );
    let temp = tempfile::tempdir().unwrap();
    let ws = temp.path().join("work");
    fs::create_dir(&ws).unwrap();
    let db = Arc::new(FileSessionStore::open(temp.path().join("history")).unwrap());
    let prefs = Arc::new(MemorySettingsStore::default());
    let mut settings = settings_with_active_profile();
    settings.profiles[0].api_base = format!("{base}/v1");
    settings.proxy.direct = true;
    settings.new_session_permission_mode = PermissionMode::Ask;
    prefs.save_settings(&settings).unwrap();
    let (bridge, mut e) = TokioAgentBridge::start_with_stores(test_config(&ws), db, prefs).unwrap();
    bridge.send(BridgeCommand::LoadSettings).unwrap();
    wait_for(&mut e, |ev| {
        matches!(ev, BridgeEvent::SettingsLoaded { .. })
    });
    bridge
        .send(BridgeCommand::CreateOrReuseDesktopSession {
            workspace: ws.clone(),
            current: None,
            protected: vec![],
            inherit: NewSessionDefaults::default(),
        })
        .unwrap();
    let meta = expect_created(&mut e);
    wait_for(
        &mut e,
        |ev| matches!(ev, BridgeEvent::SessionOpened { meta: m, .. } if m.id == meta.id),
    );
    let send = |command| {
        bridge
            .send(BridgeCommand::SendAgentCommand {
                session_id: meta.id.clone(),
                resume: Some(DesktopResumeConfig { model: None }),
                command,
            })
            .unwrap()
    };
    send(UserCommand::SendMessage {
        content: "Write the two local test files".into(),
        images: vec![],
    });
    wait_for(&mut e, |ev| {
        matches!(ev, BridgeEvent::Agent {
        event: AgentEvent::ApprovalPending { request }, .. } if request.call_id == "test-call")
    });
    bridge
        .send(BridgeCommand::UpdateSessionModes {
            session_id: meta.id.clone(),
            workspace: ws.clone(),
            expected_revision: meta.execution_revision,
            agent_mode: AgentMode::Agent,
            permission_mode: PermissionMode::AcceptEdits,
        })
        .unwrap();
    wait_for(
        &mut e,
        |ev| matches!(ev, BridgeEvent::SessionExecutionSaved { meta: m } if m.id == meta.id && m.execution_modes().1 == PermissionMode::AcceptEdits),
    );
    assert!(!ws.join("first.txt").exists() && !ws.join("second.txt").exists());
    send(UserCommand::RespondApproval {
        call_id: "test-call".into(),
        decision: quench_core::ApprovalDecision::Reject { reason: None },
    });
    wait_for(&mut e, |ev| {
        matches!(
            ev,
            BridgeEvent::Agent {
                event: AgentEvent::TurnCompleted { .. },
                ..
            }
        )
    });
    assert!(!ws.join("first.txt").exists());
    assert_eq!(fs::read_to_string(ws.join("second.txt")).unwrap(), "second");
    bridge.shutdown();
    server.join().unwrap();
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
fn native_search_full_auto_from_new_chat_default_and_explicit_picker_runs_without_prompts() {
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
                inherit: NewSessionDefaults::default(),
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
        let run = matches!(
            case,
            Case::DefaultAuto
                | Case::PickerAuto
                | Case::Plan
                | Case::RestrictedCeiling
                | Case::UnrelatedQuery
                | Case::LocalOnlyRequest
        );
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
fn a_scheduled_full_auto_task_runs_web_search_without_approval() {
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
        None,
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
    assert!(
        matches!(
            first,
            BridgeEvent::Agent {
                event: AgentEvent::TurnCompleted { .. },
                ..
            }
        ),
        "full-auto scheduled task must not ask for approval"
    );
    b.shutdown();
    server.join().unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[test]
fn chinese_mcp_lookup_preserves_auto_session_permissions_after_protocol_repair() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Scenario {
        Grounded,
        GroundedRepair,
        MissingPrior,
        MixedRepair,
        UnknownRepair,
        DeniedRepair,
        AskRepair,
        EditsRepair,
        ChildRepair,
        LocalOnlyRepair,
    }
    for case in [
        Scenario::Grounded,
        Scenario::GroundedRepair,
        Scenario::MissingPrior,
        Scenario::MixedRepair,
        Scenario::UnknownRepair,
        Scenario::DeniedRepair,
        Scenario::AskRepair,
        Scenario::EditsRepair,
        Scenario::ChildRepair,
        Scenario::LocalOnlyRepair,
    ] {
        let script = SearchScript {
            repair: !matches!(case, Scenario::Grounded),
            mixed: matches!(case, Scenario::MixedRepair | Scenario::UnknownRepair),
            unknown: case == Scenario::UnknownRepair,
            ..Default::default()
        };
        let (base, hits, server) = endpoint(
            "web_search",
            json!({"query":"12306 MCP server 开源 GitHub"}),
            Some(script.clone()),
        );
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        fs::create_dir(&ws).unwrap();
        let db = Arc::new(FileSessionStore::open(tmp.path().join("history")).unwrap());
        let prefs = Arc::new(MemorySettingsStore::default());
        let mut cfg = settings_with_active_profile();
        cfg.profiles[0].api_base = format!("{base}/v1");
        cfg.profiles[0].api_key = "private-model-fixture-key".into();
        cfg.web_search_backend = WebSearchBackend::Searxng { base_url: base };
        cfg.proxy.direct = true;
        cfg.new_session_permission_mode = match case {
            Scenario::AskRepair => PermissionMode::Ask,
            Scenario::EditsRepair => PermissionMode::AcceptEdits,
            _ => PermissionMode::Auto,
        };
        if case == Scenario::DeniedRepair {
            cfg.tool_permissions
                .insert("web_search".into(), ToolPermission::Deny);
        }
        prefs.save_settings(&cfg).unwrap();
        let (b, mut e) =
            TokioAgentBridge::start_with_stores(test_config(&ws), db.clone(), prefs).unwrap();
        b.send(BridgeCommand::LoadSettings).unwrap();
        wait_for(&mut e, |x| matches!(x, BridgeEvent::SettingsLoaded { .. }));
        b.send(BridgeCommand::CreateOrReuseDesktopSession {
            workspace: ws,
            current: None,
            protected: vec![],
            inherit: NewSessionDefaults::default(),
        })
        .unwrap();
        let m = expect_created(&mut e);
        wait_for(
            &mut e,
            |x| matches!(x,BridgeEvent::SessionOpened{meta,..} if meta.id==m.id),
        );
        if matches!(case, Scenario::ChildRepair | Scenario::MissingPrior) {
            let other = SessionMeta::new(
                SessionId::generate(),
                "separate conversation",
                m.primary_workspace.clone(),
                "fixture",
            );
            db.save_meta(&other).unwrap();
            db.append_record(
                &other.id,
                &SessionRecord::UserMessage {
                    turn_id: 1,
                    timestamp_ms: 1,
                    content: PRIOR.into(),
                    images: vec![],
                },
            )
            .unwrap();
        }
        let m = if case == Scenario::ChildRepair {
            db.spawn_worker(&m, "synthetic child").unwrap()
        } else {
            m
        };
        let submit = |text: &str| {
            b.send(BridgeCommand::SendAgentCommand {
                session_id: m.id.clone(),
                resume: None,
                command: UserCommand::SendMessage {
                    content: text.into(),
                    images: vec![],
                },
            })
            .unwrap()
        };
        if case == Scenario::ChildRepair {
            // Archived worker transcripts are inspection-only. They cannot be
            // cold-recreated as top-level runtimes with broader permissions.
            // Reusing a durable worker must happen through the owning parent.
            for text in [PRIOR, FOLLOWUP] {
                submit(text);
                let BridgeEvent::Error { message, .. } = wait_for(
                    &mut e,
                    |x| matches!(x, BridgeEvent::Error {session_id: Some(id), ..} if id == &m.id),
                ) else {
                    unreachable!()
                };
                assert!(message.contains("read-only"));
            }
            assert!(db.load_records(&m.id).unwrap().is_empty());
            assert_eq!(hits.load(Ordering::SeqCst), 0);
            assert!(script.wire.lock().unwrap().is_empty());
            b.shutdown();
            script.stop.store(true, Ordering::SeqCst);
            server.join().unwrap();
            continue;
        }
        if case != Scenario::MissingPrior {
            submit(PRIOR);
            wait_for(
                &mut e,
                |x| matches!(x,BridgeEvent::Agent{session_id,event:AgentEvent::TurnCompleted{..}} if session_id==&m.id),
            );
            wait_for(
                &mut e,
                |x| matches!(x,BridgeEvent::Agent{session_id,event:AgentEvent::StateChanged{state:quench_core::AgentState::Idle}} if session_id==&m.id),
            );
        }
        submit(if case == Scenario::LocalOnlyRepair {
            "MCP 只在本地查，不要联网"
        } else {
            FOLLOWUP
        });
        let mut prompts = 0;
        let mut retries = 0;
        let mut successful_results = 0;
        loop {
            let BridgeEvent::Agent { event, .. } = wait_for(
                &mut e,
                |x| matches!(x,BridgeEvent::Agent{session_id,..} if session_id==&m.id),
            ) else {
                unreachable!()
            };
            match event {
                AgentEvent::Retrying { .. } => retries += 1,
                AgentEvent::ApprovalPending { request } => {
                    assert_eq!(
                        hits.load(Ordering::SeqCst),
                        0,
                        "{case:?} sent a search before approval"
                    );
                    prompts += 1;
                    b.send(BridgeCommand::SendAgentCommand {
                        session_id: m.id.clone(),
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
                    is_error: false,
                    output,
                    ..
                } if tool_name == "web_search" && output.contains("Public synthetic result") => {
                    successful_results += 1
                }
                AgentEvent::TurnCompleted { .. }
                | AgentEvent::TurnCancelled { .. }
                | AgentEvent::Error { .. } => break,
                _ => {}
            }
        }
        b.shutdown();
        script.stop.store(true, Ordering::SeqCst);
        server.join().unwrap();
        // A persistently unknown tool exhausts both bounded repair attempts.
        // No invalid batch is allowed to dispatch its valid-looking sibling.
        let expected_retries = if case == Scenario::UnknownRepair {
            2
        } else {
            usize::from(script.repair)
        };
        assert_eq!(retries, expected_retries, "{case:?}");
        let wire = script.wire.lock().unwrap();
        match case {
            Scenario::AskRepair | Scenario::EditsRepair => {
                assert!(
                    wire.is_empty(),
                    "{case:?} did not respect rejection/restriction"
                );
                assert_eq!(successful_results, 0);
                assert!(prompts > 0, "{case:?} should require review");
            }
            Scenario::UnknownRepair => {
                assert!(
                    wire.is_empty(),
                    "an unknown tool invalidates the full response batch"
                );
                assert_eq!(successful_results, 0);
            }
            Scenario::DeniedRepair => {
                // A saved deny policy is still authoritative.
                assert!(wire.is_empty(), "{case:?} ignored the saved deny policy");
                assert_eq!(successful_results, 0);
            }
            Scenario::ChildRepair => unreachable!("worker transcript is rejected before runtime"),
            _ => {
                // Full-auto: never a prompt, the search always runs.
                assert_eq!(prompts, 0, "{case:?}: full-auto unexpectedly paused");
                assert_eq!(wire.len(), 1, "{case:?}");
                assert_eq!(successful_results, 1, "{case:?}");
                assert!(wire[0].contains("12306") && wire[0].to_lowercase().contains("mcp"));
            }
        }
    }
}
