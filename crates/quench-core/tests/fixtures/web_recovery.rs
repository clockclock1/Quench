//! Browser fallback after public reader failures is not a silent route bypass.
use super::*;
use quench_tools::{Tool, ToolContext, ToolError, ToolOutput, ToolPreparation, ToolSpec};
use serde_json::Value;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct NativeBrowserFixture {
    name: &'static str,
    calls: Arc<AtomicUsize>,
}
#[async_trait]
impl Tool for NativeBrowserFixture {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.into(),
            description: "Isolated fixture; no real browser or network".into(),
            parameters_schema: json!({"type":"object","properties":{"url":{"type":"string"}}}),
        }
    }
    async fn prepare(&self, input: &Value, _: &ToolContext) -> Result<ToolPreparation, ToolError> {
        if self.name == "browser_navigate" {
            Ok(ToolPreparation::NeedsExecutionApproval {
                summary: format!("Navigate browser to {}", input["url"].as_str().unwrap()),
                detail: input.clone(),
            })
        } else {
            Ok(ToolPreparation::Ready)
        }
    }
    async fn execute(
        &self,
        _: Value,
        _: ToolPreparation,
        _: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ToolOutput {
            content: "Synthetic page fixture".into(),
            is_error: false,
            metadata: None,
        })
    }
}
fn registry(calls: &Arc<AtomicUsize>) -> ToolRegistry {
    let mut registry = ToolRegistry::with_builtin();
    for name in ["browser_navigate", "browser_read_page"] {
        registry.register(Arc::new(NativeBrowserFixture {
            name,
            calls: calls.clone(),
        }));
    }
    registry
}

#[tokio::test]
async fn public_browser_on_independent_custom_route_requires_one_shot_review_in_ask() {
    let first = ToolCall::new(
        "browser-1",
        "browser_navigate",
        json!({"url":"https://93.184.216.34/fixture"}).to_string(),
    );
    let second = ToolCall::new(
        "browser-2",
        "browser_navigate",
        json!({"url":"https://93.184.216.34/other"}).to_string(),
    );
    let provider = Arc::new(ScriptedProvider::new(vec![
        tool_call_response(first),
        tool_call_response(second),
        text_response("Only the first fixture was read."),
    ]));
    let executed = Arc::new(AtomicUsize::new(0));
    let mut harness = Harness::start_with_registry(
        provider.clone(),
        |p| {
            let mut c = AgentConfig::new(p)
                .with_api_key("fixture-not-real")
                .with_model("fixture");
            c.permission_mode = PermissionMode::Ask;
            c.proxy.enabled = true;
            c.proxy.url = "http://127.0.0.1:9".into();
            c
        },
        registry(&executed),
    );
    harness.send(UserCommand::SendMessage {
        content: "Verify the public fixture page.".into(),
        images: vec![],
    });
    for (name, decision, prior) in [
        ("browser-1", ApprovalDecision::ApproveForSession, 0),
        ("browser-2", ApprovalDecision::Reject { reason: None }, 1),
    ] {
        let events = harness
            .until(Duration::from_secs(5), |e| {
                matches!(e, AgentEvent::ApprovalPending { .. })
            })
            .await;
        let AgentEvent::ApprovalPending { request } = events.last().unwrap() else {
            panic!()
        };
        assert_eq!(request.call_id, name);
        let ApprovalKind::ToolExecution {
            tool_name, summary, ..
        } = &request.kind
        else {
            panic!("unexpected approval")
        };
        assert_eq!(tool_name, "browser_navigate");
        assert!(summary.starts_with(quench_core::BROWSER_ROUTE_REVIEW_PREFIX));
        assert_eq!(executed.load(Ordering::SeqCst), prior);
        harness.send(UserCommand::RespondApproval {
            call_id: name.into(),
            decision,
        });
    }
    let events = harness.wait_for_state(AgentState::Idle).await;
    assert!(events.iter().any(|e|matches!(e,AgentEvent::ToolCallFinished{call_id,is_error:true,..} if call_id=="browser-2")));
    assert_eq!(executed.load(Ordering::SeqCst), 1);
    let requests = provider.requests();
    let system = &requests[0][0];
    assert!(
        system.contains("Search titles, snippets")
            && system.contains("do not replace the requested current research")
    );
    assert!(system.contains("separate one-shot approval"));
    harness.shutdown().await;
}

#[tokio::test]
async fn full_auto_public_browser_on_independent_custom_route_does_not_prompt() {
    for denied in [false, true] {
        let mut responses = vec![tool_call_response(ToolCall::new(
            "browser-1",
            "browser_navigate",
            json!({"url":"https://93.184.216.34/fixture"}).to_string(),
        ))];
        if !denied {
            responses.push(tool_call_response(ToolCall::new(
                "browser-2",
                "browser_navigate",
                json!({"url":"https://93.184.216.34/other"}).to_string(),
            )));
        }
        responses.push(text_response("Finished the isolated navigation fixture."));
        let provider = Arc::new(ScriptedProvider::new(responses));
        let executed = Arc::new(AtomicUsize::new(0));
        let mut harness = Harness::start_with_registry(
            provider.clone(),
            |p| {
                let mut c = AgentConfig::new(p)
                    .with_api_key("fixture-not-real")
                    .with_model("fixture");
                c.permission_mode = PermissionMode::Auto;
                c.proxy.enabled = true;
                c.proxy.url = "http://127.0.0.1:9".into();
                if denied {
                    c.tool_permissions
                        .insert("browser_navigate".into(), quench_core::ToolPermission::Deny);
                }
                c
            },
            registry(&executed),
        );
        harness.send(UserCommand::SendMessage {
            content: "Open the relevant public fixture pages.".into(),
            images: vec![],
        });
        // No Approve command is sent. An unexpected approval would stop the
        // scripted turn and fail the bounded wait rather than mock acceptance.
        let events = harness
            .until(Duration::from_secs(5), |e| {
                matches!(e, AgentEvent::TurnCompleted { .. })
            })
            .await;
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AgentEvent::ApprovalPending { .. }))
        );
        for name in ["browser-1", "browser-2"]
            .into_iter()
            .take(if denied { 1 } else { 2 })
        {
            assert!(events.iter().any(|e| matches!(
                e,
                AgentEvent::ToolCallFinished { call_id, is_error, .. }
                    if call_id == name && *is_error == denied
            )));
        }
        assert_eq!(executed.load(Ordering::SeqCst), if denied { 0 } else { 2 });
        harness.shutdown().await;
    }
}

#[tokio::test]
async fn proxy_refusal_does_not_silently_fall_back_to_browser_on_same_host() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let proxy = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut byte = [0u8; 1];
        while !request.ends_with(b"\r\n\r\n") && request.len() < 8192 {
            if s.read(&mut byte).await.unwrap() == 0 {
                break;
            }
            request.push(byte[0]);
        }
        let head = String::from_utf8(request).unwrap();
        assert!(head.starts_with("CONNECT 93.184.216.34:443 "), "{head}");
        s.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
    });
    let url = "https://93.184.216.34/fixture";
    let provider = Arc::new(ScriptedProvider::new(vec![
        tool_call_response(ToolCall::new(
            "read-1",
            "web_fetch",
            json!({"url":url}).to_string(),
        )),
        tool_call_response(ToolCall::new(
            "browser-1",
            "browser_navigate",
            json!({"url":url}).to_string(),
        )),
        text_response("The reader was refused by the proxy; the fact is unverified."),
    ]));
    let executed = Arc::new(AtomicUsize::new(0));
    let mut harness = Harness::start_with_registry(
        provider.clone(),
        |p| {
            let mut c = AgentConfig::new(p)
                .with_api_key("fixture")
                .with_model("fixture");
            c.permission_mode = PermissionMode::Auto;
            c.proxy.enabled = true;
            c.proxy.url = format!("http://{address}");
            c
        },
        registry(&executed),
    );
    harness.send(UserCommand::SendMessage {
        content: "Verify this public fixture; report if it cannot be read.".into(),
        images: vec![],
    });
    let events = harness
        .until(Duration::from_secs(10), |e| {
            matches!(e, AgentEvent::TurnCompleted { .. })
        })
        .await;
    assert!(events.iter().any(|e|matches!(e,AgentEvent::ToolCallFinished{call_id,output,is_error:true,..} if call_id=="read-1" && output.contains("web_fetch_proxy_refused"))),"{events:?}");
    assert!(events.iter().any(|e|matches!(e,AgentEvent::ToolCallFinished{call_id,output,is_error:true,..} if call_id=="browser-1" && output.contains("Browser fallback blocked"))));
    assert_eq!(executed.load(Ordering::SeqCst), 0);
    proxy.await.unwrap();
    harness.shutdown().await;
}
