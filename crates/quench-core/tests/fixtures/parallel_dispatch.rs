use super::*;
use quench_tools::{Tool, ToolContext, ToolError, ToolOutput, ToolPreparation, ToolSpec};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

#[derive(Default)]
struct Counts {
    in_flight: AtomicUsize,
    peak: AtomicUsize,
    calls: AtomicUsize,
}
struct Active<'a>(&'a AtomicUsize);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}
struct Probe {
    name: &'static str,
    parallel: bool,
    counts: Arc<Counts>,
}
#[async_trait]
impl Tool for Probe {
    fn parallel_read(&self) -> bool {
        self.parallel
    }
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.into(),
            description: "fixture".into(),
            parameters_schema: json!({"type":"object"}),
        }
    }
    async fn prepare(
        &self,
        input: &serde_json::Value,
        _: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        Ok(if input["approval"] == true {
            ToolPreparation::NeedsExecutionApproval {
                summary: "fixture".into(),
                detail: json!({}),
            }
        } else {
            ToolPreparation::Ready
        })
    }
    async fn execute(
        &self,
        input: serde_json::Value,
        _: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let n = self.counts.in_flight.fetch_add(1, SeqCst) + 1;
        let _active = Active(&self.counts.in_flight);
        self.counts.peak.fetch_max(n, SeqCst);
        self.counts.calls.fetch_add(1, SeqCst);
        if self.name == "barrier" {
            assert_eq!(n, 1, "a read crossed a serial barrier");
        }
        tokio::time::sleep(Duration::from_millis(input["ms"].as_u64().unwrap_or(1))).await;
        Ok(ToolOutput {
            content: format!("result {}", ctx.call_id),
            is_error: false,
            metadata: None,
        })
    }
}
fn calls(batch: &[(&str, &str, u64, bool)]) -> Vec<LlmStreamEvent> {
    let mut r = batch
        .iter()
        .map(|(id, name, ms, approval)| {
            LlmStreamEvent::ToolCall(ToolCall::new(
                *id,
                *name,
                json!({"ms":ms,"approval":approval}).to_string(),
            ))
        })
        .collect::<Vec<_>>();
    r.push(LlmStreamEvent::Done);
    r
}
fn probe_harness(
    batch: &[(&str, &str, u64, bool)],
    parallel: bool,
    deny: bool,
) -> (Harness, Arc<Counts>, Arc<ScriptedProvider>) {
    let counts = Arc::new(Counts::default());
    let provider = Arc::new(ScriptedProvider::new(vec![
        calls(batch),
        text_response("done"),
    ]));
    let mut tools = ToolRegistry::new();
    for (name, can_overlap) in [("probe", parallel), ("barrier", false)] {
        tools.register(Arc::new(Probe {
            name,
            parallel: can_overlap,
            counts: counts.clone(),
        }));
    }
    let h = Harness::start_with_registry(
        provider.clone(),
        |p| {
            let mut c = AgentConfig::new(p);
            if deny {
                c.tool_permissions
                    .insert("probe".into(), quench_core::ToolPermission::Deny);
            }
            c
        },
        tools,
    );
    (h, counts, provider)
}
fn send(h: &Harness) {
    h.send(UserCommand::SendMessage {
        content: "run fixtures".into(),
        images: vec![],
    });
}

#[tokio::test]
async fn independent_read_dispatch_is_bounded_ordered_and_never_crosses_a_write_barrier() {
    let batch = [
        ("r1", "probe", 85, false),
        ("r2", "probe", 60, false),
        ("r3", "probe", 70, false),
        ("r4", "probe", 60, false),
        ("r5", "probe", 15, false),
        ("action", "barrier", 5, false),
        ("r6", "probe", 55, false),
        ("r7", "probe", 25, false),
    ];
    for parallel in [false, true] {
        let (mut h, counts, model) = probe_harness(&batch, parallel, false);
        let start = Instant::now();
        send(&h);
        let events = h.wait_for_state(AgentState::Idle).await;
        let order = events
            .iter()
            .filter_map(|e| {
                if let AgentEvent::ToolCallFinished {
                    call_id, is_error, ..
                } = e
                {
                    assert!(!is_error);
                    Some(call_id.as_str())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(order, batch.map(|c| c.0));
        assert_eq!(
            model
                .requests()
                .last()
                .unwrap()
                .iter()
                .filter(|m| m.starts_with("result "))
                .cloned()
                .collect::<Vec<_>>(),
            batch.map(|c| format!("result {}", c.0))
        );
        assert_eq!(counts.peak.load(SeqCst), if parallel { 4 } else { 1 });
        assert_eq!(counts.calls.load(SeqCst), batch.len());
        eprintln!(
            "read dispatch (parallel={parallel})={:?} max={}",
            start.elapsed(),
            counts.peak.load(SeqCst)
        );
        h.shutdown().await;
    }
}
#[tokio::test]
async fn parallel_read_dispatch_does_not_bypass_deny_approval_or_cancellation() {
    for (deny, requires_approval) in [(true, false), (false, true)] {
        let batch = [
            ("r1", "probe", 10, requires_approval),
            ("r2", "probe", 10, requires_approval),
        ];
        let (mut h, counts, _) = probe_harness(&batch, true, deny);
        send(&h);
        let events = h.wait_for_state(AgentState::Idle).await;
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, AgentEvent::ToolCallFinished { is_error: true, .. }))
                .count(),
            2
        );
        assert_eq!(counts.calls.load(SeqCst), 0);
        h.shutdown().await;
    }
    let batch = [
        ("r1", "probe", 2000, false),
        ("r2", "probe", 2000, false),
        ("mutate", "barrier", 1, false),
    ];
    let (mut h, counts, _) = probe_harness(&batch, true, false);
    send(&h);
    h.until(Duration::from_secs(2), |e| {
        matches!(
            e,
            AgentEvent::StateChanged {
                state: AgentState::ExecutingTool
            }
        )
    })
    .await;
    tokio::time::timeout(Duration::from_secs(1), async {
        while counts.in_flight.load(SeqCst) < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    h.send(UserCommand::CancelCurrentTurn);
    let events = h.wait_for_state(AgentState::Idle).await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::TurnCancelled { .. }))
    );
    assert_eq!(counts.in_flight.load(SeqCst), 0);
    assert_eq!(counts.calls.load(SeqCst), 2);
    h.shutdown().await;
}

#[tokio::test]
async fn full_auto_web_search_never_prompts_even_when_unrelated_to_the_request() {
    let (endpoint, rx) = search_fixture().await;
    let mut events = vec![];
    for (id, q) in [("unrelated", "unrelated itinerary")] {
        events.push(LlmStreamEvent::ToolCall(ToolCall::new(
            id,
            "web_search",
            json!({"query":q}).to_string(),
        )));
    }
    events.push(LlmStreamEvent::Done);
    let provider = Arc::new(ScriptedProvider::new(vec![events, text_response("done")]));
    let mut h = Harness::start_with(provider, |p| {
        let mut c = AgentConfig::new(p)
            .with_permission_mode(PermissionMode::Auto)
            .with_web_search_backend(quench_core::WebSearchBackend::Searxng { base_url: endpoint });
        c.proxy.direct = true;
        c
    });
    h.send(UserCommand::SendComposerMessage {
        content: "上网搜索pi这个agent是什么".into(),
        images: vec![],
    });
    let ev = h.wait_for_state(AgentState::Idle).await;
    assert!(
        !ev.iter()
            .any(|e| matches!(e, AgentEvent::ApprovalPending { .. })),
        "full-auto must never prompt: {ev:?}"
    );
    assert!(ev.iter().any(|e|matches!(e,AgentEvent::ToolCallFinished{call_id,is_error:false,..} if call_id=="unrelated")));
    let req = rx.await.unwrap();
    assert!(req.contains("itinerary"));
    h.shutdown().await;
}

#[tokio::test]
async fn local_file_pipeline_returns_every_real_file_or_error_in_provider_order() {
    const N: usize = 96;
    let mut step = (0..N)
        .map(|i| {
            LlmStreamEvent::ToolCall(ToolCall::new(
                format!("r{i}"),
                "read_file",
                json!({"path":format!("f{i}.txt")}).to_string(),
            ))
        })
        .collect::<Vec<_>>();
    step.push(LlmStreamEvent::Done);
    let provider = Arc::new(ScriptedProvider::new(vec![step, text_response("done")]));
    let mut h = Harness::start(provider, 3);
    for i in 0..N {
        if i != 33 {
            std::fs::write(
                h.temp.path().join(format!("f{i}.txt")),
                format!("record {i}"),
            )
            .unwrap();
        }
    }
    send(&h);
    let events = h.wait_for_state(AgentState::Idle).await;
    let mut count = 0;
    for e in events {
        if let AgentEvent::ToolCallFinished {
            call_id,
            output,
            is_error,
            ..
        } = e
        {
            assert_eq!(call_id, format!("r{count}"));
            assert_eq!(is_error, count == 33);
            if !is_error {
                assert_eq!(output, format!("record {count}"));
            }
            count += 1;
        }
    }
    assert_eq!(count, N);
    h.shutdown().await;
}

#[tokio::test]
async fn local_file_pipeline_keeps_an_approved_write_between_two_read_groups() {
    let mut stream = Vec::new();
    for i in 0..18 {
        if i == 9 {
            stream.push(LlmStreamEvent::ToolCall(ToolCall::new(
                "write",
                "write_file",
                json!({"path":"mark.txt","content":"after"}).to_string(),
            )));
        }
        stream.push(LlmStreamEvent::ToolCall(ToolCall::new(
            format!("read-{i}"),
            "read_file",
            json!({"path":"mark.txt"}).to_string(),
        )));
    }
    stream.push(LlmStreamEvent::Done);
    let model = Arc::new(ScriptedProvider::new(vec![stream, text_response("done")]));
    let mut h = Harness::start(model, 3);
    std::fs::write(h.temp.path().join("mark.txt"), b"before").unwrap();
    send(&h);
    let first = h
        .until(Duration::from_secs(20), |e| {
            matches!(e, AgentEvent::ApprovalPending { .. })
        })
        .await;
    let mut count = 0;
    for e in first {
        if let AgentEvent::ToolCallFinished {
            call_id,
            output,
            is_error,
            ..
        } = e
        {
            assert!(!is_error);
            assert_eq!(call_id, format!("read-{count}"));
            assert_eq!(output, "before");
            count += 1;
        }
    }
    assert_eq!(count, 9);
    assert_eq!(
        std::fs::read(h.temp.path().join("mark.txt")).unwrap(),
        b"before"
    );
    h.send(UserCommand::RespondApproval {
        call_id: "write".into(),
        decision: ApprovalDecision::Approve,
    });
    let next = h.wait_for_state(AgentState::Idle).await;
    let mut results = next.into_iter().filter_map(|e| {
        if let AgentEvent::ToolCallFinished {
            call_id,
            output,
            is_error,
            ..
        } = e
        {
            assert!(!is_error);
            Some((call_id, output))
        } else {
            None
        }
    });
    assert_eq!(results.next().unwrap().0, "write");
    for i in 9..18 {
        assert_eq!(
            results.next().unwrap(),
            (format!("read-{i}"), "after".into())
        );
    }
    assert!(results.next().is_none());
    h.shutdown().await;
}
