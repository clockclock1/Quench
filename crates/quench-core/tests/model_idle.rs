//! Real loopback HTTP fixtures for the model idle watchdog and the turn retry boundary.
use quench_core::{AgentConfig, AgentEvent, AgentRuntime, OpenAiCompatibleProvider, UserCommand};
use quench_tools::ToolRegistry;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::mpsc,
};

#[derive(Clone, Copy)]
enum Scenario {
    SilentHeaders,
    SilentBody,
    PartialText,
    PartialTool,
    CancelBackoff,
    Unlimited,
}

async fn reply(socket: TcpStream, number: usize, case: Scenario) {
    let mut stream = BufReader::new(socket);
    let mut len = 0;
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        if line == "\r\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            len = v.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; len];
    stream.read_exact(&mut body).await.unwrap();
    let mut socket = stream.into_inner();
    if number == 1 && matches!(case, Scenario::SilentHeaders) {
        std::future::pending::<()>().await;
    }
    socket
        .write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
    if number == 1 {
        let data = match case {
            Scenario::PartialText => {
                Some(r#"{"choices":[{"delta":{"content":"visible prefix"}}]}"#)
            }
            Scenario::PartialTool => Some(
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"read_file","arguments":"{"}}]}}]}"#,
            ),
            _ => None,
        };
        if let Some(data) = data {
            socket
                .write_all(format!("data: {data}\n\n").as_bytes())
                .await
                .unwrap();
        }
        std::future::pending::<()>().await;
    }
    if matches!(case, Scenario::PartialText) {
        socket.write_all(b"data: {\"choices\":[{\"delta\":{\"content\":\"visible prefix recovered\"}}]}\n\ndata: [DONE]\n\n").await.unwrap();
        return;
    }
    socket
        .write_all(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"recovered\"}}]}\n\ndata: [DONE]\n\n",
        )
        .await
        .unwrap();
}

async fn exercise(case: Scenario) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let calls = hits.clone();
    let server = tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            tokio::spawn(reply(socket, n, case));
        }
    });
    let tmp = tempfile::tempdir().unwrap();
    let mut config = AgentConfig::new(tmp.path()).with_model("fixture");
    config.api_base = format!("http://{address}/v1");
    config.proxy.direct = true;
    config.model_idle_timeout_secs = if matches!(case, Scenario::Unlimited) {
        0
    } else {
        1
    };
    let provider = Arc::new(OpenAiCompatibleProvider::from(&config));
    let (commands, input) = mpsc::unbounded_channel();
    let (output, mut events) = mpsc::unbounded_channel();
    let agent = tokio::spawn(
        AgentRuntime::new(
            config,
            ToolRegistry::with_builtin(),
            provider,
            input,
            output,
        )
        .run(),
    );
    commands
        .send(UserCommand::SendMessage {
            content: "hello".into(),
            images: vec![],
        })
        .unwrap();
    if matches!(case, Scenario::Unlimited) {
        while hits.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(1200)).await;
        commands.send(UserCommand::CancelCurrentTurn).unwrap();
    }
    let mut tries = 0;
    let mut text = String::new();
    loop {
        match events.recv().await.unwrap() {
            AgentEvent::Retrying {
                reason, delay_ms, ..
            } => {
                assert!(reason.contains("1s"), "{reason}");
                assert!(delay_ms > 0);
                tries += 1;
                if matches!(case, Scenario::CancelBackoff) {
                    commands.send(UserCommand::CancelCurrentTurn).unwrap();
                }
            }
            AgentEvent::TextDelta { delta, .. } => text.push_str(&delta),
            AgentEvent::TurnCompleted { final_text, .. } => {
                assert!(matches!(
                    case,
                    Scenario::SilentBody
                        | Scenario::SilentHeaders
                        | Scenario::PartialTool
                        | Scenario::PartialText
                ));
                assert_eq!((tries, hits.load(Ordering::SeqCst)), (1, 2));
                assert_eq!(
                    text,
                    if matches!(case, Scenario::PartialText) {
                        "visible prefix recovered"
                    } else {
                        "recovered"
                    }
                );
                assert_eq!(final_text, text);
                break;
            }
            AgentEvent::Error { message, .. } => panic!("unexpected terminal failure: {message}"),
            AgentEvent::TurnCancelled { .. } => {
                assert!(matches!(
                    case,
                    Scenario::CancelBackoff | Scenario::Unlimited
                ));
                assert_eq!(tries, usize::from(matches!(case, Scenario::CancelBackoff)));
                assert_eq!(hits.load(Ordering::SeqCst), 1);
                break;
            }
            _ => {}
        }
    }
    commands.send(UserCommand::Shutdown).unwrap();
    agent.await.unwrap().unwrap();
    server.abort();
}

macro_rules! case {
    ($name:ident, $case:ident) => {
        #[tokio::test]
        async fn $name() {
            tokio::time::timeout(Duration::from_secs(12), exercise(Scenario::$case))
                .await
                .unwrap();
        }
    };
}
#[tokio::test]
async fn every_model_protocol_honors_a_custom_stream_idle_timeout() {
    use quench_core::llm::{gemini::GeminiProvider, openai_responses::OpenAiResponsesProvider};
    use quench_core::{AnthropicProvider, LlmError, LlmProvider, LlmRequest, Message};
    use tokio_util::sync::CancellationToken;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = AgentConfig::new(tmp.path()).with_model("fixture");
    cfg.api_base = format!("http://{addr}");
    cfg.model_idle_timeout_secs = 1;
    cfg.proxy.direct = true;
    let server = tokio::spawn(async move {
        for _ in 0..4 {
            let (socket, _) = listener.accept().await.unwrap();
            tokio::spawn(reply(socket, 1, Scenario::SilentBody));
        }
    });
    let protocols: [Box<dyn LlmProvider>; 4] = [
        Box::new(OpenAiCompatibleProvider::from(&cfg)),
        Box::new(AnthropicProvider::from(&cfg)),
        Box::new(OpenAiResponsesProvider::from(&cfg)),
        Box::new(GeminiProvider::from(&cfg)),
    ];
    let mut calls = tokio::task::JoinSet::new();
    for protocol in protocols {
        calls.spawn(async move {
            let (tx, _rx) = mpsc::unbounded_channel();
            let request = LlmRequest::new("fixture", vec![Message::user("hi")], vec![]);
            let result = tokio::time::timeout(
                Duration::from_secs(6),
                protocol.stream(request, CancellationToken::new(), tx),
            )
            .await
            .unwrap();
            assert!(
                matches!(result, Err(LlmError::Stream(ref reason)) if reason.contains("1s")),
                "{result:?}"
            );
        });
    }
    while let Some(result) = calls.join_next().await {
        result.unwrap();
    }
    server.await.unwrap();
}

case!(silent_before_headers_retries, SilentHeaders);
case!(silent_before_any_stream_output_retries, SilentBody);
case!(
    visible_partial_text_is_extended_without_duplicate_prefix,
    PartialText
);
case!(
    undispatched_partial_tool_arguments_are_discarded_before_retry,
    PartialTool
);
case!(cancel_during_retry_backoff, CancelBackoff);
case!(unlimited_silence_is_still_cancellable, Unlimited);
