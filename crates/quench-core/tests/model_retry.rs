//! Real loopback wire adapters and the supervised step budget; no external provider.
use quench_core::{AgentConfig, AgentEvent, AgentRuntime, ProviderKind, UserCommand};
use quench_tools::ToolRegistry;
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::mpsc,
};
fn sse(v: Value) -> String {
    format!("data: {v}\n\n")
}
fn ok(kind: ProviderKind) -> String {
    match kind {
        ProviderKind::OpenAi => {
            sse(json!({"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]}))
        } // genuine finish_reason suffices even without [DONE]
        ProviderKind::Anthropic => {
            sse(
                json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"ok"}}),
            ) + &sse(json!({"type":"message_stop"}))
        }
        ProviderKind::GoogleGemini => {
            sse(json!({"candidates":[{"content":{"parts":[{"text":"ok"}]},"finishReason":"STOP"}]}))
        }
        ProviderKind::OpenAiResponses => sse(
            json!({"type":"response.completed","response":{"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}]}}),
        ),
    }
}
fn error(kind: ProviderKind, permanent: bool) -> String {
    let issue = if permanent {
        json!({"message":"受控账号服务器响应中断","type":"authentication_error"})
    } else {
        json!({"message":"受控账号服务器响应中断"})
    };
    match kind {
        ProviderKind::OpenAi => sse(json!({"error":issue})),
        ProviderKind::Anthropic => sse(json!({"type":"error","error":issue})),
        ProviderKind::GoogleGemini => sse(json!({"error":issue})),
        ProviderKind::OpenAiResponses => {
            sse(json!({"type":"response.failed","response":{"error":issue}}))
        }
    }
}
async fn run(kind: ProviderKind, replies: Vec<(u16, String)>) -> (usize, Vec<AgentEvent>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    let server = tokio::spawn(async move {
        loop {
            let (s, _) = listener.accept().await.unwrap();
            let i = count.fetch_add(1, Ordering::SeqCst);
            let mut r = BufReader::new(s);
            let mut len = 0;
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    len = v.trim().parse().unwrap();
                }
            }
            r.read_exact(&mut vec![0; len]).await.unwrap();
            let (status, s) = replies
                .get(i)
                .cloned()
                .unwrap_or((400, "UNEXPECTED EXTRA ATTEMPT".into()));
            let head = format!(
                "HTTP/1.1 {status} test\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nRetry-After: 0\r\nConnection: close\r\n\r\n",
                s.len()
            );
            r.get_mut().write_all(head.as_bytes()).await.unwrap();
            r.get_mut().write_all(s.as_bytes()).await.unwrap();
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = AgentConfig::new(dir.path()).with_model("fixture");
    cfg.provider_kind = kind;
    cfg.api_base = format!("http://{addr}/v1");
    cfg.proxy.direct = true;
    cfg.api_key = "fixture".into();
    let llm = quench_core::llm::provider_for(&cfg);
    let (cmd, rx) = mpsc::unbounded_channel();
    let (tx, mut ev) = mpsc::unbounded_channel();
    let run = tokio::spawn(AgentRuntime::new(cfg, ToolRegistry::with_builtin(), llm, rx, tx).run());
    cmd.send(UserCommand::SendMessage {
        content: "hello".into(),
        images: vec![],
    })
    .unwrap();
    let events = tokio::time::timeout(Duration::from_secs(10), async {
        let mut v = vec![];
        loop {
            let e = ev.recv().await.unwrap();
            let done = matches!(
                e,
                AgentEvent::TurnCompleted { .. } | AgentEvent::Error { .. }
            );
            v.push(e);
            if done {
                break v;
            }
        }
    })
    .await
    .unwrap();
    cmd.send(UserCommand::Shutdown).unwrap();
    run.await.unwrap().unwrap();
    server.abort();
    (hits.load(Ordering::SeqCst), events)
}
#[tokio::test]
async fn all_four_protocols_preserve_managed_gateway_interruption_and_use_one_combined_http_sse_budget()
 {
    let mut jobs = tokio::task::JoinSet::new();
    for kind in [
        ProviderKind::OpenAi,
        ProviderKind::Anthropic,
        ProviderKind::GoogleGemini,
        ProviderKind::OpenAiResponses,
    ] {
        jobs.spawn(async move{
            for (first_http,recover) in [(true,true),(false,false)]{
                let bad=error(kind,false);let first=if first_http{(503,String::new())}else{(200,bad.clone())};
                let second=if first_http{(200,bad.clone())}else{(503,String::new())};
                let mut replies=vec![first,second];if !recover {replies.extend((0..10).map(|_|(503,String::new())));}replies.push((200,if recover{ok(kind)}else{bad}));let expected=replies.len();let (hits,events)=run(kind,replies).await;
                assert_eq!(hits,expected,"{kind:?}: {events:?}");
                assert_eq!(events.iter().filter_map(|e|if let AgentEvent::Retrying{attempt,max_attempts,..}=e{Some((*attempt,*max_attempts))}else{None}).collect::<Vec<_>>(),(1..expected as u32).map(|n|(n,13)).collect::<Vec<_>>());
                if recover{assert!(events.iter().any(|e|matches!(e,AgentEvent::TurnCompleted{final_text,..} if final_text=="ok")),"{kind:?}: {events:?}");}
                else{assert!(events.iter().any(|e|matches!(e,AgentEvent::ModelInterrupted{exhausted:true,..}))); assert!(events.iter().any(|e|matches!(e,AgentEvent::Error{message,..} if message.contains("受控账号服务器响应中断"))));}
            }
            let (hits,events)=run(kind,vec![(200,error(kind,true))]).await;
            assert_eq!(hits,1);assert!(!events.iter().any(|e|matches!(e,AgentEvent::Retrying{..}|AgentEvent::ModelInterrupted{..})));
        });
    }
    while let Some(r) = jobs.join_next().await {
        r.unwrap();
    }
}
#[tokio::test]
async fn output_limit_without_a_tool_batch_allows_recovery_across_providers() {
    for kind in [
        ProviderKind::OpenAi,
        ProviderKind::Anthropic,
        ProviderKind::GoogleGemini,
        ProviderKind::OpenAiResponses,
    ] {
        let limited = match kind {
            ProviderKind::OpenAi => {
                sse(
                    json!({"choices":[{"delta":{"reasoning_content":"thinking"},"finish_reason":"length"}],"usage":{"prompt_tokens":10,"completion_tokens":8}}),
                ) + "data: [DONE]\n\n"
            }
            ProviderKind::Anthropic => {
                sse(
                    json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":8}}),
                ) + &sse(json!({"type":"message_stop"}))
            }
            ProviderKind::GoogleGemini => sse(
                json!({"candidates":[{"finishReason":"MAX_TOKENS"}],"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":8}}),
            ),
            ProviderKind::OpenAiResponses => sse(
                json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"},"output":[],"usage":{"input_tokens":10,"output_tokens":8}}}),
            ),
        };
        let (hits, events) = run(kind, vec![(200, limited), (200, ok(kind))]).await;
        assert_eq!(hits, 2, "{kind:?}: {events:?}");
        assert!(
            events.iter().any(
                |e| matches!(e, AgentEvent::TurnCompleted { final_text, .. } if final_text == "ok")
            ),
            "{kind:?}: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolCallRequested { .. })),
            "{kind:?}: truncated stream dispatched a tool"
        );
    }
}

#[tokio::test]
async fn explicit_output_limit_with_buffered_tool_fragments_recovers_without_dispatch() {
    for kind in [
        ProviderKind::OpenAi,
        ProviderKind::Anthropic,
        ProviderKind::GoogleGemini,
        ProviderKind::OpenAiResponses,
    ] {
        let limited = match kind {
            ProviderKind::OpenAi => {
                sse(
                    json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","function":{"name":"write_file","arguments":"{"}}]},"finish_reason":"length"}]}),
                ) + "data: [DONE]\n\n"
            }
            ProviderKind::Anthropic => {
                sse(
                    json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call_a","name":"write_file","input":{}}}),
                ) + &sse(
                    json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{"}}),
                ) + &sse(json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"}}))
                    + &sse(json!({"type":"message_stop"}))
            }
            ProviderKind::GoogleGemini => sse(
                json!({"candidates":[{"content":{"parts":[{"functionCall":{"name":"write_file","args":{"path":"should-not-exist","content":"bad"}}}]},"finishReason":"MAX_TOKENS"}]}),
            ),
            ProviderKind::OpenAiResponses => sse(
                json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"},"output":[{"type":"function_call","call_id":"call_a","name":"write_file","arguments":"{","status":"incomplete"}]}}),
            ),
        };
        let (hits, events) = run(kind, vec![(200, limited), (200, ok(kind))]).await;
        assert_eq!(hits, 2, "{kind:?}: {events:?}");
        assert!(
            events.iter().any(
                |e| matches!(e, AgentEvent::TurnCompleted { final_text, .. } if final_text == "ok")
            ),
            "{kind:?}: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolCallRequested { .. })),
            "{kind:?}: cap-limited batch dispatched a tool"
        );
    }
}

#[tokio::test]
async fn cutoff_does_not_complete_or_dispatch_a_buffered_tool_then_allows_safe_retry() {
    let partial = sse(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call-a","function":{"name":"write_file","arguments":"{\"path\":\"bad\",\"content\":\"should not run\"}"}}]}}]}),
    );
    let (hits, events) = run(
        ProviderKind::OpenAi,
        vec![(200, partial), (200, ok(ProviderKind::OpenAi))],
    )
    .await;
    assert_eq!(hits, 2);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolCallRequested { .. }))
    );
    let part = sse(
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"visible one"}}),
    );
    let (hits, events) = run(
        ProviderKind::Anthropic,
        vec![(200, part), (401, String::new())],
    )
    .await;
    assert_eq!(hits, 2);
    assert!(events.iter().any(|e|matches!(e,AgentEvent::ModelInterrupted{partial_text,exhausted:false,..} if partial_text=="visible one")));
}

#[tokio::test]
async fn explicit_length_or_bad_json_cannot_dispatch_a_truncated_call_even_with_done_sentinel() {
    for (reason, args) in [("length", "{}"), ("tool_calls", "{")] {
        let body = sse(
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"x","function":{"name":"read_file","arguments":args}}]},"finish_reason":reason}]}),
        ) + "data: [DONE]\n\n";
        let (hits, events) = run(
            ProviderKind::OpenAi,
            vec![(200, body), (200, ok(ProviderKind::OpenAi))],
        )
        .await;
        assert_eq!(hits, 2);
        assert!(events.iter().any(
            |e| matches!(e, AgentEvent::TurnCompleted { final_text, .. } if final_text == "ok")
        ));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolCallRequested { .. }))
        );
    }
}

#[tokio::test(start_paused = true)]
async fn guarded_replays_emit_only_matching_suffixes_and_never_execute_divergent_calls() {
    use quench_core::{LlmError, LlmProvider, LlmRequest, LlmStreamEvent, ToolCall};
    use tokio_util::sync::CancellationToken;
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Case {
        Match,
        Divergent,
        Unclassified,
        TooLarge,
    }
    struct Fixture(Case, AtomicUsize);
    #[async_trait::async_trait]
    impl LlmProvider for Fixture {
        async fn stream(
            &self,
            _: LlmRequest,
            _: CancellationToken,
            tx: mpsc::UnboundedSender<LlmStreamEvent>,
        ) -> Result<(), LlmError> {
            let n = self.1.fetch_add(1, Ordering::SeqCst);
            if self.0 == Case::Unclassified {
                return Err(LlmError::Api("undocumented gateway failure".into()));
            }
            if n == 0 {
                tx.send(LlmStreamEvent::ReasoningDelta("thought".into()))
                    .unwrap();
                tx.send(LlmStreamEvent::TextDelta("visible".into()))
                    .unwrap();
                return Err(LlmError::Api("受控账号服务器响应中断".into()));
            }
            if self.0 == Case::Match && n == 2 {
                for s in ["tho", "ught extended"] {
                    tx.send(LlmStreamEvent::ReasoningDelta(s.into())).unwrap();
                }
                for s in ["vis", "ible suffix"] {
                    tx.send(LlmStreamEvent::TextDelta(s.into())).unwrap();
                }
            } else if self.0 == Case::TooLarge {
                tx.send(LlmStreamEvent::TextDelta("z".repeat(600 * 1024)))
                    .unwrap();
            } else {
                // The text matches, but reasoning diverges; neither channel nor tools may escape.
                tx.send(LlmStreamEvent::TextDelta("visible LEAK".into()))
                    .unwrap();
                tx.send(LlmStreamEvent::ReasoningDelta("unrelated thoughts".into()))
                    .unwrap();
                tx.send(LlmStreamEvent::ToolCall(ToolCall::new(
                    "unsafe",
                    "write_file",
                    r#"{"path":"unexpected","content":"no"}"#,
                )))
                .unwrap();
            }
            let _ = tx.send(LlmStreamEvent::Done);
            Ok(())
        }
    }
    for case in [
        Case::Match,
        Case::Divergent,
        Case::Unclassified,
        Case::TooLarge,
    ] {
        let d = tempfile::tempdir().unwrap();
        let f = Arc::new(Fixture(case, 0.into()));
        let (cmd, rx) = mpsc::unbounded_channel();
        let (tx, mut ev) = mpsc::unbounded_channel();
        let handle = tokio::spawn(
            AgentRuntime::new(
                AgentConfig::new(d.path()),
                ToolRegistry::with_builtin(),
                f.clone(),
                rx,
                tx,
            )
            .run(),
        );
        cmd.send(UserCommand::SendMessage {
            content: "work".into(),
            images: vec![],
        })
        .unwrap();
        let mut answer = String::new();
        let mut thoughts = String::new();
        let mut delays = vec![];
        let mut stopped = None;
        loop {
            match ev.recv().await.unwrap() {
                AgentEvent::Retrying {
                    attempt,
                    max_attempts,
                    delay_ms,
                    ..
                } => {
                    assert_eq!(attempt as usize, delays.len() + 1);
                    assert_eq!(max_attempts, 13);
                    delays.push(delay_ms);
                }
                AgentEvent::TextDelta { delta, .. } => answer.push_str(&delta),
                AgentEvent::ReasoningDelta { delta, .. } => thoughts.push_str(&delta),
                AgentEvent::ModelInterrupted {
                    partial_text,
                    exhausted,
                    ..
                } => {
                    assert_eq!(partial_text, answer);
                    stopped = Some(exhausted);
                }
                AgentEvent::ToolCallRequested { .. } => panic!("tool from discarded replay"),
                AgentEvent::TurnCompleted { .. } | AgentEvent::Error { .. } => break,
                _ => {}
            }
        }
        assert!(!d.path().join("unexpected").exists());
        assert_eq!(f.1.load(Ordering::SeqCst), delays.len() + 1);
        match case {
            Case::Match => {
                assert_eq!(delays, [500, 1000]);
                assert_eq!(
                    (answer.as_str(), thoughts.as_str(), stopped),
                    ("visible suffix", "thought extended", None)
                );
            }
            Case::Divergent | Case::Unclassified => {
                assert_eq!(
                    delays,
                    [
                        500, 1000, 2000, 4000, 5000, 5000, 5000, 5000, 5000, 5000, 5000, 5000
                    ]
                );
                assert_eq!(stopped, Some(true));
                assert_eq!(
                    answer,
                    if case == Case::Divergent {
                        "visible"
                    } else {
                        ""
                    }
                );
            }
            Case::TooLarge => {
                assert_eq!(delays, [500]);
                assert_eq!(answer, "visible");
                assert_eq!(stopped, Some(false));
            }
        }
        cmd.send(UserCommand::Shutdown).unwrap();
        handle.await.unwrap().unwrap();
    }
}
