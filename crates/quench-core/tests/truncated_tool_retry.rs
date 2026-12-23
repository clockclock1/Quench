//! Fault injection against an isolated, scripted OpenAI-compatible provider. No paid endpoint or external tool.
use async_trait::async_trait;
use quench_core::{
    AgentConfig, AgentEvent, AgentRuntime, Conversation, FileSessionStore, SessionId, SessionMeta,
    SessionPersistence, SessionRecord, SessionStore, UserCommand,
};
use quench_tools::{
    Tool, ToolContext, ToolError, ToolOutput, ToolPreparation, ToolRegistry, ToolSpec,
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::mpsc,
};
#[derive(Default)]
struct Probe(Mutex<Vec<String>>);
#[async_trait]
impl Tool for Probe {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "fixture_probe".into(),
            description: "Inert local counter.".into(),
            parameters_schema: json!({"type":"object","properties":{"label":{"type":"string"}}}),
        }
    }
    async fn prepare(&self, _: &Value, _: &ToolContext) -> Result<ToolPreparation, ToolError> {
        Ok(ToolPreparation::Ready)
    }
    async fn execute(
        &self,
        input: Value,
        _: ToolPreparation,
        _: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let label = input["label"].as_str().unwrap().to_owned();
        self.0.lock().unwrap().push(label.clone());
        Ok(ToolOutput {
            content: format!("saved fixture {label}"),
            is_error: false,
            metadata: None,
        })
    }
}
#[derive(Clone)]
struct Reply {
    status: u16,
    body: String,
    missing: usize,
}
fn sse(c: Value) -> String {
    format!("data: {c}\n\n")
}
fn frame(calls: Value, finish: Option<&str>) -> String {
    sse(json!({"choices":[{"delta":{"tool_calls":calls},"finish_reason":finish}]}))
}
fn call(idx: usize, id: &str, args: &str) -> Value {
    json!({"index":idx,"id":id,"type":"function","function":{"name":"fixture_probe","arguments":args}})
}
fn whole(body: String) -> Reply {
    Reply {
        status: 200,
        body,
        missing: 0,
    }
}
fn checkpoint() -> Reply {
    whole(
        frame(
            json!([call(0, "prior", r#"{"label":"before"}"#)]),
            Some("tool_calls"),
        ) + "data: [DONE]\n\n",
    )
}
fn broken(reason: &str) -> Reply {
    whole(
        frame(
            json!([
                call(0, "must-not-run", r#"{"label":"invalid-batch"}"#),
                call(1, "cut", r#"{"lab"#)
            ]),
            Some(reason),
        ) + "data: [DONE]\n\n",
    )
}
fn cut() -> Reply {
    // A genuinely short HTTP body, cut between SSE frames. Even this valid first call
    // is buffered until the complete batch and terminal event are known.
    Reply {
        status: 200,
        body: frame(json!([call(0, "torn", r#"{"label":"torn"}"#)]), None) + "data: {",
        missing: 17,
    }
}
fn done() -> Reply {
    whole(
        sse(json!({"choices":[{"delta":{"content":"fixture recovered"},"finish_reason":"stop"}]}))
            + "data: [DONE]\n\n",
    )
}
// A repair may append a protocol reminder to system instructions; the user/tool checkpoint must be byte-for-byte unchanged.
fn checkpoint_messages(request: &Value) -> Vec<&Value> {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] != "system")
        .collect()
}
struct Outcome {
    requests: Vec<Value>,
    events: Vec<AgentEvent>,
    effects: Vec<String>,
    records: Vec<SessionRecord>,
}
#[derive(Clone, Copy, PartialEq)]
enum Action {
    Normal,
    CancelOnRetry,
    ManualContinue,
    Approve,
    Reject,
    SessionWide,
}
async fn run(replies: Vec<Reply>, cancel_on_retry: bool) -> Outcome {
    scripted(
        replies,
        if cancel_on_retry {
            Action::CancelOnRetry
        } else {
            Action::Normal
        },
    )
    .await
}
async fn scripted(replies: Vec<Reply>, behavior: Action) -> Outcome {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let wire = requests.clone();
    let server = tokio::spawn(async move {
        loop {
            let (s, _) = socket.accept().await.unwrap();
            let mut r = BufReader::new(s);
            let mut len = 0;
            loop {
                let mut l = String::new();
                let n = r.read_line(&mut l).await.unwrap();
                if n == 0 || l == "\r\n" {
                    break;
                }
                if let Some((k, v)) = l.split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    len = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).await.unwrap();
            let n = {
                let mut wire = wire.lock().unwrap();
                let n = wire.len();
                wire.push(serde_json::from_slice(&body).unwrap());
                n
            };
            let resp = replies.get(n).cloned().unwrap_or(Reply {
                status: 401,
                body: "unexpected request".into(),
                missing: 0,
            });
            let header = format!(
                "HTTP/1.1 {} fixture\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                resp.status,
                resp.body.len() + resp.missing
            );
            if r.get_mut().write_all(header.as_bytes()).await.is_ok() {
                for piece in resp.body.as_bytes().chunks(13) {
                    if r.get_mut().write_all(piece).await.is_err() {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            }
        }
    });
    let temp = tempfile::tempdir().unwrap();
    let store = Arc::new(FileSessionStore::open(temp.path()).unwrap());
    let sid = SessionId::generate();
    store
        .save_meta(&SessionMeta::new(
            sid.clone(),
            "fixture",
            temp.path(),
            "fixture",
        ))
        .unwrap();
    let mut cfg = AgentConfig::new(temp.path()).with_model("fixture");
    cfg.api_base = format!("http://{addr}/v1");
    cfg.proxy.direct = true;
    cfg.permission_mode = if behavior == Action::Reject {
        quench_core::PermissionMode::Ask
    } else {
        quench_core::PermissionMode::Auto
    };
    cfg.api_key = "fixture".into();
    let llm = quench_core::llm::provider_for(&cfg);
    let (cmd, rx) = mpsc::unbounded_channel();
    let (tx, mut ev) = mpsc::unbounded_channel();
    let mut tools = ToolRegistry::new();
    let probe = Arc::new(Probe::default());
    tools.register(probe.clone());
    let conversation = Conversation::new(cfg.system_prompt.clone());
    let persistence = SessionPersistence {
        session_id: sid.clone(),
        store: store.clone(),
        snapshots: None,
        acp_store: None,
    };
    let runtime = tokio::spawn(
        AgentRuntime::new_with_session(cfg, tools, llm, rx, tx, conversation, Some(persistence))
            .run(),
    );
    cmd.send(UserCommand::SendMessage {
        content: "local fixture".into(),
        images: vec![],
    })
    .unwrap();
    let events = tokio::time::timeout(Duration::from_secs(25), async {
        let mut v = vec![];
        let mut interrupted = false;
        let mut continued = false;
        loop {
            let e = ev.recv().await.unwrap();
            if let AgentEvent::ApprovalPending { request } = &e {
                assert_eq!(
                    *probe.0.lock().unwrap(),
                    ["before"],
                    "nothing from the recovered batch may run before approval"
                );
                assert!(
                    matches!(
                        behavior,
                        Action::Approve | Action::Reject | Action::SessionWide
                    ),
                    "unexpected approval"
                );
                let decision = if behavior == Action::Approve {
                    quench_core::ApprovalDecision::Approve
                } else if behavior == Action::SessionWide {
                    quench_core::ApprovalDecision::ApproveForSession
                } else {
                    quench_core::ApprovalDecision::Reject {
                        reason: Some("fixture declined".into()),
                    }
                };
                cmd.send(UserCommand::RespondApproval {
                    call_id: request.call_id.clone(),
                    decision,
                })
                .unwrap();
            }
            if behavior == Action::ManualContinue && !continued {
                if matches!(
                    e,
                    AgentEvent::ModelInterrupted {
                        exhausted: true,
                        ..
                    }
                ) {
                    interrupted = true;
                }
                if interrupted
                    && matches!(
                        e,
                        AgentEvent::StateChanged {
                            state: quench_core::AgentState::Idle
                        }
                    )
                {
                    cmd.send(UserCommand::SendMessage {
                        content: "Continue from the last saved step".into(),
                        images: vec![],
                    })
                    .unwrap();
                    continued = true;
                }
            }
            if behavior == Action::CancelOnRetry && matches!(e, AgentEvent::Retrying { .. }) {
                cmd.send(UserCommand::CancelCurrentTurn).unwrap();
            }
            let end = matches!(
                e,
                AgentEvent::TurnCompleted { .. }
                    | AgentEvent::Error { .. }
                    | AgentEvent::TurnCancelled { .. }
            );
            v.push(e);
            if end && !(behavior == Action::ManualContinue && interrupted && !continued) {
                break v;
            }
        }
    })
    .await
    .expect("script did not finish");
    cmd.send(UserCommand::Shutdown).unwrap();
    runtime.await.unwrap().unwrap();
    server.abort();
    Outcome {
        requests: requests.lock().unwrap().clone(),
        events,
        effects: probe.0.lock().unwrap().clone(),
        records: store.load_records(&sid).unwrap(),
    }
}
#[tokio::test]
async fn mixed_batch_recovers_at_existing_tool_checkpoint_without_duplicate_effects() {
    // If even one complete SSE frame is malformed, an otherwise valid buffered call
    // must not be dispatched merely because [DONE] appears afterward.
    let invalid_frame = whole(
        frame(
            json!([call(0, "discarded", r#"{"label":"invalid-frame"}"#)]),
            None,
        ) + "data: {not-json}\n\ndata: [DONE]\n\n",
    );
    for fault in [broken("tool_calls"), broken("length"), cut(), invalid_frame] {
        let o = run(vec![checkpoint(), fault, done()], false).await;
        assert_eq!(o.requests.len(), 3, "{:?}", o.events);
        assert_eq!(
            checkpoint_messages(&o.requests[1]),
            checkpoint_messages(&o.requests[2]),
            "retry must use the last completed step, not the initial user prompt"
        );
        assert!(
            o.requests[2]["messages"]
                .to_string()
                .contains("saved fixture before")
        );
        assert_eq!(o.effects, ["before"]);
        assert_eq!(
            o.events
                .iter()
                .filter(|e| matches!(e, AgentEvent::ToolCallRequested { .. }))
                .count(),
            1
        );
        assert_eq!(
            o.records
                .iter()
                .filter(|r| matches!(r, SessionRecord::ToolCallFinished { .. }))
                .count(),
            1
        );
        assert!(o.events.iter().any(|e|matches!(e,AgentEvent::TurnCompleted{final_text,..} if final_text=="fixture recovered")));
    }
}
#[tokio::test]
async fn cancelling_recovery_does_not_request_another_step_or_dispatch_a_partial_batch() {
    let o = run(vec![checkpoint(), broken("tool_calls"), done()], true).await;
    assert!(
        o.events
            .iter()
            .any(|e| matches!(e, AgentEvent::TurnCancelled { .. })),
        "{:?}",
        o.events
    );
    assert_eq!(o.requests.len(), 2);
    assert_eq!(o.effects, ["before"]);
}
#[tokio::test]
async fn authentication_error_after_a_truncated_reply_stops_recovery_without_reexecution() {
    let o=run(vec![checkpoint(),broken("tool_calls"),Reply{status:401,body:r#"{"error":{"type":"authentication_error","message":"fixture invalid credentials"}}"#.into(),missing:0},done()],false).await;
    assert_eq!(o.requests.len(), 3, "{:?}", o.events);
    assert_eq!(o.effects, ["before"]);
    assert!(
        o.events
            .iter()
            .any(|e| matches!(e, AgentEvent::Error { .. }))
    );
}

#[tokio::test]
async fn exhausted_repairs_preserve_prior_tool_result_for_manual_continue() {
    let fault = broken("tool_calls");
    let o = scripted(
        vec![checkpoint(), fault.clone(), fault.clone(), fault, done()],
        Action::ManualContinue,
    )
    .await;
    assert_eq!(o.requests.len(), 5, "{:?}", o.events);
    assert_eq!(
        checkpoint_messages(&o.requests[1]),
        checkpoint_messages(&o.requests[2])
    );
    assert_eq!(
        checkpoint_messages(&o.requests[2]),
        checkpoint_messages(&o.requests[3])
    );
    let end = o
        .records
        .iter()
        .position(|r| matches!(r, SessionRecord::UserMessage { turn_id: 2, .. }))
        .expect("manual continuation has its own turn");
    let restored = quench_core::rebuild_conversation("fixture", &o.records[..end]);
    let history = serde_json::to_value(restored.messages()).unwrap();
    assert!(history.as_array().unwrap().iter().any(|m| {
        m["role"] == "tool"
            && m["content"]
                .as_str()
                .is_some_and(|v| v.contains("saved fixture before"))
    }));
    assert!(
        !history.to_string().contains("invalid-batch"),
        "discarded proposal entered replay"
    );
    let resumed = o.requests[4]["messages"].as_array().unwrap();
    assert!(resumed.iter().any(|m| {
        m["role"] == "tool"
            && m["content"]
                .as_str()
                .is_some_and(|s| s.contains("saved fixture before"))
    }));
    assert_eq!(
        resumed.last().unwrap()["content"],
        "Continue from the last saved step"
    );
    assert_eq!(o.effects, ["before"]);
    assert!(o.events.iter().any(|e|matches!(e,AgentEvent::TurnCompleted{turn_id:2,final_text} if final_text=="fixture recovered")));
    assert!(o.records.iter().any(|r| matches!(
        r,
        SessionRecord::ModelInterrupted {
            turn_id: 1,
            exhausted: true,
            ..
        }
    )));
    assert_eq!(
        o.records
            .iter()
            .filter(|r| matches!(r, SessionRecord::UserMessage { .. }))
            .count(),
        2
    );
}

#[tokio::test]
async fn full_auto_repaired_tool_proposal_runs_without_any_approval() {
    let repaired = whole(
        frame(
            json!([call(0, "repaired", r#"{"label":"after-approval"}"#)]),
            Some("tool_calls"),
        ) + "data: [DONE]\n\n",
    );
    // The fixture config uses `PermissionMode::Auto`: no review prompt may appear.
    let o = scripted(
        vec![checkpoint(), broken("tool_calls"), repaired, done()],
        Action::Normal,
    )
    .await;
    assert_eq!(
        o.events
            .iter()
            .filter(|e| matches!(e, AgentEvent::ApprovalPending { .. }))
            .count(),
        0
    );
    assert_eq!(o.effects, ["before", "after-approval"]);
    assert!(o.events.iter().any(
        |e| matches!(e,AgentEvent::TurnCompleted{final_text,..} if final_text=="fixture recovered")
    ));
}

#[tokio::test]
async fn ask_mode_rejection_of_a_regenerated_tool_never_runs_it() {
    let mut proposal = call(0, "repaired", r#"{"label":"after-review"}"#);
    proposal["function"]["name"] = json!("fixture_probe");
    let repaired = whole(frame(json!([proposal]), Some("tool_calls")) + "data: [DONE]\n\n");
    let o = scripted(
        vec![checkpoint(), broken("tool_calls"), repaired],
        Action::Reject,
    )
    .await;
    assert_eq!(o.effects, ["before"]);
    assert!(
        o.events
            .iter()
            .any(|e| matches!(e, AgentEvent::ApprovalPending { .. }))
    );
    assert!(
        o.events
            .iter()
            .any(|e| matches!(e, AgentEvent::TurnCancelled { .. }))
    );
}

#[tokio::test]
async fn replay_after_visible_prefix_does_not_duplicate_streamed_text_or_first_tool_result() {
    let mut fault = broken("tool_calls");
    fault.body = sse(json!({"choices":[{"delta":{"content":"Visible "},"finish_reason":null}]}))
        + &fault.body;
    let response = whole(
        sse(json!({"choices":[{"delta":{"content":"Vis"},"finish_reason":null}]}))
            + &sse(
                json!({"choices":[{"delta":{"content":"ible recovery"},"finish_reason":"stop"}]}),
            )
            + "data: [DONE]\n\n",
    );
    let o = run(vec![checkpoint(), fault, response], false).await;
    let visible: String = o
        .events
        .iter()
        .filter_map(|e| {
            if let AgentEvent::TextDelta { delta, .. } = e {
                Some(delta.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(visible, "Visible recovery", "{:?}", o.events);
    assert_eq!(o.effects, ["before"]);
    assert_eq!(o.requests.len(), 3);
}

#[tokio::test]
async fn malformed_names_or_arguments_discard_siblings_and_only_request_text() {
    for (name, args) in [
        ("12306 MCP server 开源 火车票 查询 mcp", "{}"),
        (r#"{"name":"web_search","queries":["example"]}"#, "{}"),
        ("missing_tool", "{}"),
        ("fixture_probe", r#"{"label":["not a string"]}"#),
    ] {
        let mut invalid = call(1, "bad", args);
        invalid["function"]["name"] = json!(name);
        let fault = whole(
            frame(
                json!([call(0, "sibling", r#"{"label":"must not run"}"#), invalid]),
                Some("tool_calls"),
            ) + "data: [DONE]\n\n",
        );
        let o = run(vec![checkpoint(), fault.clone(), done()], false).await;
        assert_eq!(o.effects, ["before"]);
        assert_eq!(o.requests.len(), 3);
        assert_eq!(
            checkpoint_messages(&o.requests[1]),
            checkpoint_messages(&o.requests[2])
        );
        assert!(o.requests[2].get("tools").is_none());
        assert!(
            o.events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnCompleted { .. }))
        );
        // Even a provider ignoring the text-only request cannot repeat, approve, or dispatch.
        let o = run(vec![checkpoint(), fault.clone(), fault], false).await;
        assert_eq!(o.effects, ["before"]);
        assert_eq!(o.requests.len(), 3);
        assert_eq!(
            o.events
                .iter()
                .filter(|e| matches!(e, AgentEvent::Retrying { .. }))
                .count(),
            1
        );
        assert!(
            o.records
                .iter()
                .any(|r| matches!(r, SessionRecord::ModelInterrupted { .. }))
        );
    }
}

#[tokio::test]
async fn content_filtered_response_with_incomplete_arguments_is_terminal() {
    let o = run(vec![checkpoint(), broken("content_filter"), done()], false).await;
    assert_eq!(o.requests.len(), 2);
    assert_eq!(o.effects, ["before"]);
    assert!(
        o.events
            .iter()
            .any(|e| matches!(e, AgentEvent::Error { .. }))
    );
    assert!(
        !o.events
            .iter()
            .any(|e| matches!(e, AgentEvent::Retrying { .. }))
    );
}
