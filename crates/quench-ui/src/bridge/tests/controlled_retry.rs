//! Desktop bridge → real OpenAI chat SSE parser → runtime/tool receipts → UI reducer.
//! The only network traffic this fixture can issue goes to its own loopback listener.
use super::*;
use crate::state::AppState;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
const INTERRUPTION: &str = "受控账号服务器响应中断";
const PARTIAL: &str = "The edit is present; next";
const CONTINUE: &str = "Resume from the existing changes without replaying writes.";
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    Recovered,
    Exhausted,
    Cancelled,
    Permanent,
    PartialText,
    MatchedText,
    PartialArgs,
    PartialReason,
}
fn frame(data: Value) -> String {
    format!("data: {data}\n\n")
}
fn choice(delta: Value, finish: Option<&str>) -> String {
    frame(json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]}))
}
fn tool(index: usize, id: String, name: &str, args: Value) -> Value {
    json!({"index":index,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}})
}
struct Wire {
    base: String,
    attempts: Arc<Mutex<Vec<(std::time::Instant, Value)>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Drop for Wire {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
impl Wire {
    fn start(case: Case) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let attempts = Arc::new(Mutex::new(Vec::new()));
        let log = attempts.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let ended = stop.clone();
        let th = std::thread::spawn(move || {
            while !ended.load(Ordering::Acquire) {
                let (mut s, _) = match listener.accept() {
                    Ok(p) => p,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(e) => panic!("{e}"),
                };
                s.set_nonblocking(false).unwrap();
                s.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
                let mut read = BufReader::new(s.try_clone().unwrap());
                let mut head = String::new();
                read.read_line(&mut head).unwrap();
                assert!(head.starts_with("POST /v1/chat/completions "), "{head}");
                let mut len = 0;
                loop {
                    let mut l = String::new();
                    assert_ne!(read.read_line(&mut l).unwrap(), 0);
                    if l == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = l.split_once(':')
                        && k.eq_ignore_ascii_case("Content-Length")
                    {
                        len = v.trim().parse().unwrap();
                    }
                }
                let mut buf = vec![0; len];
                read.read_exact(&mut buf).unwrap();
                let req: Value = serde_json::from_slice(&buf).unwrap();
                let msgs = req["messages"].as_array().unwrap();
                let n = msgs.iter().filter(|m| m["role"] == "tool").count();
                let continuing = msgs
                    .iter()
                    .any(|m| m["role"] == "user" && m["content"].to_string().contains(CONTINUE));
                let mut status = "200 OK";
                let mut ct = "text/event-stream";
                let done = || {
                    format!(
                        "{}data: [DONE]\n\n",
                        choice(json!({"content":"verified final"}), Some("stop"))
                    )
                };
                let body = if continuing {
                    assert_eq!(
                        n, 2,
                        "manual follow-up must retain both completed tool receipts"
                    );
                    assert_eq!(
                        msgs.iter()
                            .filter(|m| m["role"] == "assistant"
                                && m["content"].to_string().contains(PARTIAL))
                            .count(),
                        1,
                        "continuation must see exactly one interrupted answer fragment"
                    );
                    done()
                } else if n < 2 {
                    let i = n + 1;
                    let calls = vec![tool(
                        0,
                        format!("write-{i}"),
                        "write_file",
                        json!({"path":format!("{i}.txt"),"content":format!("change {i}")}),
                    )];
                    // Earlier steps produce answer text and side effects; neither is output from the next step.
                    format!(
                        "{}{}data: [DONE]\n\n",
                        choice(json!({"content":format!("Preparing number {i}.")}), None),
                        choice(json!({"tool_calls":calls}), Some("tool_calls"))
                    )
                } else if case == Case::Recovered && n == 2 {
                    let calls = (0..45)
                        .map(|i| {
                            tool(
                                i,
                                format!("read-{i}"),
                                "read_file",
                                json!({"path":if i<7{"missing.txt"}else{"1.txt"}}),
                            )
                        })
                        .collect::<Vec<_>>();
                    format!(
                        "{}data: [DONE]\n\n",
                        choice(json!({"tool_calls":calls}), Some("tool_calls"))
                    )
                } else {
                    let round = {
                        let mut l = log.lock().unwrap();
                        l.push((std::time::Instant::now(), req.clone()));
                        l.len()
                    };
                    assert_eq!(n, if case == Case::Recovered { 47 } else { 2 });
                    if case == Case::Permanent
                        || (matches!(case, Case::PartialText | Case::PartialReason) && round == 3)
                    {
                        status = "401 Unauthorized";
                        ct = "application/json";
                        json!({"error":{"code":"invalid_api_key","message":INTERRUPTION}})
                            .to_string()
                    } else if case == Case::MatchedText && round == 2 {
                        format!(
                            "{}{}data: [DONE]\n\n",
                            choice(json!({"content":"The edit "}), None),
                            choice(
                                json!({"content":"is present; next check passed."}),
                                Some("stop")
                            )
                        )
                    } else if case == Case::Exhausted && (2..=10).contains(&round) {
                        // A real Retry-After: 0 keeps this 11-request mixed HTTP/SSE test fast.
                        status = "503 Service Unavailable";
                        ct = "application/json";
                        json!({"error":{"code":"server_error","message":"fixture service unavailable"}}).to_string()
                    } else if matches!(case, Case::PartialText | Case::PartialReason) && round == 2
                    {
                        // A divergent regeneration must NOT replace the visible fragment or dispatch its tool.
                        format!(
                            "{}{}data: [DONE]\n\n",
                            choice(
                                json!({"content":"DIVERGENT FIXTURE","reasoning_content":"unrelated"}),
                                None
                            ),
                            choice(
                                json!({"tool_calls":[tool(0,"discard-after-divergence".into(),"write_file",json!({"path":"divergent.txt","content":"must never run"}))]}),
                                Some("tool_calls")
                            )
                        )
                    } else if (case == Case::Recovered && round == 4)
                        || (case == Case::PartialArgs && round == 2)
                    {
                        done()
                    } else {
                        let pre = match case {
                            Case::PartialText | Case::MatchedText => {
                                choice(json!({"content":PARTIAL}), None)
                            }
                            Case::PartialReason => {
                                choice(json!({"reasoning_content":"fixture reasoning"}), None)
                            }
                            Case::PartialArgs => choice(
                                json!({"tool_calls":[{"index":0,"id":"uncommitted","type":"function","function":{"name":"write_file","arguments":"{"}}]}),
                                None,
                            ),
                            _ => String::new(),
                        };
                        format!("{pre}{}", frame(json!({"error":{"message":INTERRUPTION}})))
                    }
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nRetry-After: 0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Self {
            base,
            attempts,
            stop,
            thread: Some(th),
        }
    }
}

#[test]
fn exact_controlled_disconnect_retries_the_current_step_without_replaying_completed_tools() {
    for case in [
        Case::Recovered,
        Case::Exhausted,
        Case::Cancelled,
        Case::Permanent,
        Case::PartialText,
        Case::MatchedText,
        Case::PartialArgs,
        Case::PartialReason,
    ] {
        let wire = Wire::start(case);
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("work");
        fs::create_dir(&ws).unwrap();
        let db = Arc::new(FileSessionStore::open(tmp.path().join("db")).unwrap());
        let prefs = Arc::new(MemorySettingsStore::default());
        let mut settings = settings_with_active_profile();
        settings.profiles[0].api_base = format!("{}/v1", wire.base);
        settings.profiles[0].api_key = "local-fixture".into();
        settings.proxy.direct = true;
        settings.new_session_permission_mode = PermissionMode::AcceptEdits;
        prefs.save_settings(&settings).unwrap();
        let (bridge, mut e) =
            TokioAgentBridge::start_with_stores(test_config(&ws), db.clone(), prefs).unwrap();
        bridge.send(BridgeCommand::LoadSettings).unwrap();
        wait_for(&mut e, |v| matches!(v, BridgeEvent::SettingsLoaded { .. }));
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
            |v| matches!(v,BridgeEvent::SessionOpened{meta:m,..} if m.id==meta.id),
        );
        let submit = |msg: &str| {
            bridge
                .send(BridgeCommand::SendAgentCommand {
                    session_id: meta.id.clone(),
                    resume: Some(DesktopResumeConfig { model: None }),
                    command: UserCommand::SendMessage {
                        content: msg.into(),
                        images: vec![],
                    },
                })
                .unwrap()
        };
        submit("Exercise the two changes in this isolated fixture.");
        let mut state = AppState::new(&ws, "fixture");
        let mut deltas = String::new();
        let mut notices = vec![];
        let mut interrupts = vec![];
        let mut finished = vec![];
        let mut error = None;
        let (turn, success) = loop {
            let BridgeEvent::Agent { event, .. } = wait_for(
                &mut e,
                |ev| matches!(ev,BridgeEvent::Agent{session_id,..} if session_id==&meta.id),
            ) else {
                unreachable!()
            };
            state.apply_event(event.clone());
            match event {
                AgentEvent::TextDelta { ref delta, .. } => {
                    deltas.push_str(delta);
                    assert!(
                        !deltas.contains("DIVERGENT"),
                        "a replay fork was shown to the user"
                    );
                }
                AgentEvent::ToolCallFinished {
                    call_id,
                    tool_name,
                    is_error,
                    ..
                } => finished.push((call_id, tool_name, is_error)),
                AgentEvent::Retrying {
                    turn_id,
                    attempt,
                    max_attempts,
                    delay_ms,
                    ..
                } => {
                    assert!(
                        !state.has_error,
                        "a retry must not already mark the turn red"
                    );
                    assert!(state.retry_status.is_some());
                    notices.push((turn_id, attempt, max_attempts, delay_ms));
                    if case == Case::Cancelled {
                        bridge
                            .send(BridgeCommand::SendAgentCommand {
                                session_id: meta.id.clone(),
                                resume: None,
                                command: UserCommand::CancelCurrentTurn,
                            })
                            .unwrap();
                    }
                }
                AgentEvent::ModelInterrupted {
                    turn_id,
                    partial_text,
                    had_reasoning,
                    exhausted,
                } => {
                    assert_eq!(exhausted, case == Case::Exhausted, "{case:?}");
                    interrupts.push((turn_id, partial_text, had_reasoning));
                }
                AgentEvent::TurnCompleted { turn_id, .. } => break (turn_id, true),
                AgentEvent::TurnCancelled { turn_id } => break (turn_id, false),
                AgentEvent::Error {
                    turn_id: Some(t),
                    message,
                } => {
                    error = Some(message);
                    break (t, false);
                }
                _ => {}
            }
        };
        assert_eq!(
            success,
            matches!(
                case,
                Case::Recovered | Case::PartialArgs | Case::MatchedText
            ),
            "{case:?} error: {error:?}"
        );
        if case == Case::MatchedText {
            assert_eq!(deltas.matches(PARTIAL).count(), 1);
            assert!(deltas.ends_with(&format!("{PARTIAL} check passed.")));
        }
        let count = if case == Case::Recovered { 47 } else { 2 };
        assert_eq!(
            finished.len(),
            count,
            "{case:?} existing tool calls must not be repeated"
        );
        assert_eq!(
            finished
                .iter()
                .filter(|(_, name, _)| name == "write_file")
                .count(),
            2
        );
        assert_eq!(
            finished.iter().filter(|(_, _, bad)| *bad).count(),
            if case == Case::Recovered { 7 } else { 0 }
        );
        for i in 1..=2 {
            assert_eq!(
                fs::read_to_string(ws.join(format!("{i}.txt"))).unwrap(),
                format!("change {i}")
            );
        }
        assert!(
            !finished
                .iter()
                .any(|(id, _, _)| id == "uncommitted" || id == "discard-after-divergence")
        );
        assert!(!ws.join("divergent.txt").exists());
        let retries = match case {
            Case::Recovered => 3,
            Case::PartialArgs | Case::MatchedText | Case::Cancelled => 1,
            Case::PartialText | Case::PartialReason => 2,
            Case::Exhausted => 10,
            _ => 0,
        };
        assert_eq!(notices.len(), retries, "{case:?} error: {error:?}");
        for (i, (t, attempt, budget, delay)) in notices.iter().enumerate() {
            assert_eq!(
                (*t, *attempt, *budget, *delay),
                (
                    turn,
                    (i + 1) as u32,
                    if case == Case::PartialArgs { 3 } else { 11 },
                    if case == Case::Exhausted && i > 0 {
                        0
                    } else {
                        500 << i
                    }
                ),
                "{case:?}"
            );
        }
        let records = db.load_records(&meta.id).unwrap();
        assert_eq!(
            records
                .iter()
                .filter(|r| matches!(r,SessionRecord::ModelRetry{turn_id,..} if *turn_id==turn))
                .count(),
            retries
        );
        assert_eq!(
            records
                .iter()
                .filter(|r| matches!(r, SessionRecord::ToolCallFinished { .. }))
                .count(),
            count
        );
        assert_eq!(
            records
                .iter()
                .filter(|r| matches!(r, SessionRecord::UserMessage { .. }))
                .count(),
            1
        );
        let is_interrupted = matches!(
            case,
            Case::Exhausted | Case::PartialText | Case::PartialReason | Case::Permanent
        );
        assert_eq!(interrupts.len(), usize::from(is_interrupted), "{case:?}");
        assert_eq!(
            records
                .iter()
                .filter(|r| matches!(r, SessionRecord::ModelInterrupted { .. }))
                .count(),
            interrupts.len()
        );
        if let Some((id, txt, reason)) = interrupts.first() {
            assert_eq!(*id, turn);
            assert_eq!(
                txt,
                if case == Case::PartialText {
                    PARTIAL
                } else {
                    ""
                }
            );
            assert_eq!(*reason, case == Case::PartialReason);
        }
        if case == Case::PartialText {
            wait_for(
                &mut e,
                |ev| matches!(ev, BridgeEvent::Agent { session_id, event: AgentEvent::StateChanged { state: quench_core::AgentState::Idle } } if session_id == &meta.id),
            );
            submit(CONTINUE);
            loop {
                let r = wait_for(
                    &mut e,
                    |ev| matches!(ev,BridgeEvent::Agent{session_id,..} if session_id==&meta.id),
                );
                match r {
                    BridgeEvent::Agent {
                        event: AgentEvent::TurnCompleted { turn_id, .. },
                        ..
                    } => {
                        assert_ne!(turn_id, turn);
                        break;
                    }
                    BridgeEvent::Agent {
                        event: AgentEvent::Error { message, .. },
                        ..
                    } => panic!(
                        "manual continue: {message}; original turn={turn}; retry requests seen={}",
                        wire.attempts.lock().unwrap().len()
                    ),
                    _ => {}
                }
            }
        }
        bridge.shutdown();
        let logs = wire.attempts.lock().unwrap();
        let expected = match case {
            Case::Recovered => 4,
            Case::PartialArgs | Case::MatchedText => 2,
            Case::PartialText | Case::PartialReason => 3,
            Case::Exhausted => 11,
            _ => 1,
        };
        assert_eq!(logs.len(), expected, "{case:?}");
        for i in 1..logs.len() {
            let mut expected_messages = logs[0].1["messages"].clone();
            if case == Case::PartialArgs {
                // The correction hint is request-local; no existing tool or user history changes.
                let system = expected_messages[0]["content"].as_str().unwrap();
                expected_messages[0]["content"] = json!(format!(
                    "{system}\nProvider format correction: return one complete, small tool call with bounded arguments, or a useful concise text answer. Do not repeat completed operations or send a large tool batch. Any new action outside the user's current public search requires review."
                ));
            }
            assert_eq!(
                logs[i].1["messages"], expected_messages,
                "retry duplicated/rewrote completed tools"
            );
            // HTTP Retry-After can explicitly request no delay. SSE retries wait their real backoff.
            if !(case == Case::Exhausted && i > 1) {
                assert!(
                    logs[i].0.duration_since(logs[i - 1].0)
                        >= Duration::from_millis((500 << (i - 1)) - 60)
                );
            }
        }
    }
}
