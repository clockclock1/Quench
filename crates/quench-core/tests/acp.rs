//! End-to-end tests for the embedded pure-Rust `billion-context` (`acp-kernel`) engine.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use quench_core::acp::{
    AcpConfig, AcpKernel, AcpStore, AcpTagStreamFilter, CompressionState, CompressionTier,
    CoreContentType, CoreMessage, CoreRole, MessageContentStore, RenderStrategy, StatusScope,
    build_status_report, default_count_tokens, execute_decompress, parse_compress_args, prune,
    search_blocks, strip_echoed_acp_tags,
};
use quench_core::{
    AgentConfig, AgentEvent, AgentRuntime, Conversation, FileSessionStore, LlmError, LlmProvider,
    LlmRequest, LlmStreamEvent, SessionId, SessionMeta, SessionPersistence, SessionStore, ToolCall,
    ToolRegistry, UserCommand,
};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn make_text(id: &str, role: CoreRole, text: &str) -> CoreMessage {
    CoreMessage::text(id, role, text)
}

#[test]
fn tokenizer_counts_cjk_one_to_one_and_preserves_ascii_quarter() {
    assert_eq!(default_count_tokens(""), 0);
    assert_eq!(default_count_tokens("hello world!"), 3); // 12 chars / 4 = 3
    assert_eq!(default_count_tokens("中文测试"), 4); // 4 CJK chars = 4
    // 2 CJK + 8 ASCII -> 2 + ceil(8/4) = 4
    assert_eq!(default_count_tokens("测试abcdefgh"), 4);
}

#[test]
fn parse_compress_args_handles_line_form_json_fences_and_flat_fallback() {
    // 1. Primary advertised line form (multiple ranges in one string)
    let line_input = json!({
        "content": "m00001–m00006 Auth setup\n- Implemented JWT verification in src/auth.rs:42\n- Added unit tests.\n\nm00007–m00012 Build fixes\n- Fixed borrow checker error in runtime.rs:110."
    });
    let parsed = parse_compress_args(&line_input, Some("call-1"));
    assert_eq!(parsed.ranges.len(), 2);
    assert_eq!(parsed.ranges[0].start_ref, "m00001");
    assert_eq!(parsed.ranges[0].end_ref, "m00006");
    assert_eq!(parsed.ranges[0].topic.as_deref(), Some("Auth setup"));
    assert!(parsed.ranges[0].summary.contains("src/auth.rs:42"));
    assert_eq!(parsed.ranges[1].start_ref, "m00007");
    assert_eq!(parsed.ranges[1].end_ref, "m00012");
    assert_eq!(parsed.ranges[1].topic.as_deref(), Some("Build fixes"));

    // 2. Stringified fenced JSON array with trailing comma
    let fenced = json!({
        "content": "```json\n[{\"startId\":\"m00001\",\"endId\":\"m00004\",\"summary\":\"Detailed summary of the first four turns.\",}]\n```"
    });
    let parsed_fenced = parse_compress_args(&fenced, None);
    assert_eq!(parsed_fenced.ranges.len(), 1);
    assert_eq!(parsed_fenced.ranges[0].start_ref, "m00001");
    assert_eq!(parsed_fenced.ranges[0].end_ref, "m00004");

    // 3. Flat single-range fallback
    let flat = json!({
        "startId": "b1",
        "endId": "b3",
        "topic": "Distilled milestone",
        "summary": "Source: b1+b2+b3. Shipped auth and build fixes cleanly."
    });
    let parsed_flat = parse_compress_args(&flat, None);
    assert_eq!(parsed_flat.ranges.len(), 1);
    assert_eq!(parsed_flat.ranges[0].start_ref, "b1");
    assert_eq!(parsed_flat.ranges[0].end_ref, "b3");
}

#[test]
fn strip_echoed_acp_tags_removes_only_valid_acp_metadata() {
    let raw =
        "<acp dir=\"req\" tokens=\"1.2K\" type=\"text\">m00012</acp>\nHello world <div>keep</div>";
    assert_eq!(strip_echoed_acp_tags(raw), "Hello world <div>keep</div>");

    // Also strip short tags without attributes, 4-digit refs, block IDs, ranges, and CRLF.
    let variants = "<acp>m0001</acp>\r\n<acp dir=\"req\" tokens=\"10\" type=\"text\">b1</acp>\n<acp dir=\"req\" tokens=\"50\" type=\"text\">m00001–m00005</acp>\nClean reply <acp-retrieved ref=\"m00003\">kept</acp-retrieved> <acp>not-a-ref</acp>";
    assert_eq!(
        strip_echoed_acp_tags(variants),
        "Clean reply <acp-retrieved ref=\"m00003\">kept</acp-retrieved> <acp>not-a-ref</acp>"
    );
}

#[test]
fn acp_tag_stream_filter_strips_chunked_tags_and_preserves_normal_lt_text() {
    let full = "<acp dir=\"req\" tokens=\"42\" type=\"text\">m00001</acp>\nHello <a href=\"x\">world</a> where a < b and <acp>b2</acp>\r\ndone.";
    // Feed 1 char at a time to stress every partial prefix boundary.
    let mut filter = AcpTagStreamFilter::new();
    let mut streamed = String::new();
    for ch in full.chars() {
        let mut buf = [0u8; 4];
        streamed.push_str(&filter.push(ch.encode_utf8(&mut buf)));
    }
    streamed.push_str(&filter.finish());
    assert_eq!(
        streamed,
        "Hello <a href=\"x\">world</a> where a < b and done."
    );

    // Non-ACP `<acp>prose</acp>` and trailing lone `<` are flushed verbatim.
    let mut filter2 = AcpTagStreamFilter::new();
    let mut out2 = String::new();
    out2.push_str(&filter2.push("Keep <acp>prose</acp> and trailing <"));
    out2.push_str(&filter2.finish());
    assert_eq!(out2, "Keep <acp>prose</acp> and trailing <");
}

#[test]
fn strips_echoed_bracket_acp_tags_while_preserving_stored_placeholders() {
    let raw = "[acp-retain m00050] Let me first locate the search box.\n[acp-retain m00061] Let me test.\n[acp m00012] ok [acp-keep b3] done 📦 [acp-stored #m00042 4.2K tok] [docs](x) [acp-retain not-a-ref]";
    let expected = "Let me first locate the search box.\nLet me test.\nok done 📦 [acp-stored #m00042 4.2K tok] [docs](x) [acp-retain not-a-ref]";
    assert_eq!(strip_echoed_acp_tags(raw), expected);

    // Stream 1 char at a time to catch partial `[acp-` prefix boundaries.
    let mut filter = AcpTagStreamFilter::new();
    let mut streamed = String::new();
    for ch in raw.chars() {
        let mut buf = [0u8; 4];
        streamed.push_str(&filter.push(ch.encode_utf8(&mut buf)));
    }
    streamed.push_str(&filter.finish());
    assert_eq!(streamed, expected);
}

#[test]
fn three_tier_compression_decompress_bm25_search_and_refold_roundtrip() {
    let mut cfg = AcpConfig::default_for_window(100_000);
    cfg.preserve_recent_messages = 1;
    cfg.preserve_recent_tokens = 5;
    cfg.compress.min_summary_length = 20;

    let messages = vec![
        make_text(
            "u1",
            CoreRole::User,
            "Implement pelican SVG bicycle animation",
        ),
        make_text(
            "a1",
            CoreRole::Assistant,
            "Investigating SVG kinematics and crank radius = 32px.",
        ),
        make_text("u2", CoreRole::User, "Fix knee joint IK math"),
        make_text(
            "a2",
            CoreRole::Assistant,
            "Updated solve(thetaDeg) in ik.js using cosine law.",
        ),
        make_text("u3", CoreRole::User, "Add wheel spoke animation"),
        make_text(
            "a3",
            CoreRole::Assistant,
            "Added rotating spokes and road dashes in pelican-bike.html.",
        ),
        make_text("u4", CoreRole::User, "Final review question kept verbatim"),
    ];

    let mut state = CompressionState::new();
    let mut store = MessageContentStore::new();

    // Turn 1: assign refs and verify byte-stable <acp> tags on user messages, while assistant
    // turns stay untagged so models are not biased to echo `<acp ...>mNNNNN</acp>`.
    let p1 = AcpKernel::process_turn(
        &messages,
        &mut state,
        &mut store,
        &cfg,
        None,
        RenderStrategy::TextPlusToolResult,
    );
    assert!(p1.messages[0].text.starts_with("<acp dir=\"req\""));
    assert!(p1.messages[0].text.contains(">m00001</acp>\n"));
    assert!(
        !p1.messages[1].text.contains("<acp"),
        "assistant messages must stay untagged on the wire: {}",
        p1.messages[1].text
    );
    assert_eq!(
        state.message_refs.by_raw.get("a1").map(String::as_str),
        Some("m00002"),
        "untagged assistant messages still keep their monotonic ref in message_refs"
    );

    // Fold m00001–m00002 -> b1 (T1) and m00003–m00006 -> b2 (T1).
    let parsed = parse_compress_args(
        &json!({
            "content": "m00001–m00002 Pelican SVG setup\n- TASK AS OF THIS BLOCK: Initial pelican SVG bicycle setup, crank radius R=32px.\n\nm00003–m00006 IK math & spokes\n- Fixed knee joint inverse kinematics solve(thetaDeg) in ik.js and added rotating spokes in pelican-bike.html."
        }),
        None,
    );
    let r1 = AcpKernel::apply_compression(&parsed.ranges, &messages, &mut state, &cfg);
    assert_eq!(r1.blocks_created, 2, "errors: {:?}", r1.errors);
    assert_eq!(r1.created_block_ids, vec!["b1", "b2"]);
    assert_eq!(state.block_by_id("b1").unwrap().tier, CompressionTier::T1);
    assert_eq!(state.block_by_id("b2").unwrap().tier, CompressionTier::T1);

    // Prune preserves first user message (first-user-message pin) + summary carriers + tail u4.
    let pruned = prune(&messages, &state);
    assert!(
        pruned.iter().any(|m| m.id == "u1"),
        "first user message must stay pinned verbatim"
    );
    assert!(
        pruned.iter().any(|m| m.id == "acp_summary_b1"),
        "b1 summary must be rendered"
    );
    assert!(
        pruned.iter().any(|m| m.id == "acp_summary_b2"),
        "b2 summary must be rendered"
    );
    assert!(
        !pruned.iter().any(|m| m.id == "a2" || m.id == "a3"),
        "folded raw messages must be pruned"
    );
    assert!(
        pruned.iter().any(|m| m.id == "u4"),
        "unfolded tail message must stay visible"
    );

    // BM25 search finds b2 for "kinematics" or Chinese query via archived originals/summary.
    let hits = search_blocks("kinematics spokes", &state, 5);
    assert!(!hits.is_empty());
    assert_eq!(hits[0].block_id, "b2");

    // Distill b1–b2 -> b3 (T2)!
    let pruned_view = prune(&messages, &state);
    let distill = parse_compress_args(
        &json!({
            "content": "b1–b2 Pelican animation milestone\nSource: b1+b2. Completed pelican SVG animation (R=32px), fixed ik.js solve(thetaDeg), added rotating spokes."
        }),
        None,
    );
    let r2 = AcpKernel::apply_compression(&distill.ranges, &pruned_view, &mut state, &cfg);
    assert_eq!(r2.blocks_created, 1, "errors: {:?}", r2.errors);
    assert_eq!(r2.created_block_ids, vec!["b3"]);
    assert_eq!(state.block_by_id("b3").unwrap().tier, CompressionTier::T2);
    assert!(
        !state.block_by_id("b1").unwrap().active,
        "consumed b1 deactivated"
    );
    assert!(
        !state.block_by_id("b2").unwrap().active,
        "consumed b2 deactivated"
    );

    // Decompress b3: one-tier-up returns b1 & b2 summaries; full=true returns original messages!
    let (ok_tier, text_tier) = execute_decompress(&mut state, &messages, "b3", false);
    assert!(ok_tier);
    assert!(text_tier.contains("b1") && text_tier.contains("b2"));
    assert!(state.block_by_id("b3").unwrap().restored_inline);

    let (ok_full, text_full) = execute_decompress(&mut state, &messages, "b3", true);
    assert!(ok_full);
    assert!(text_full.contains("crank radius = 32px"));
    assert!(text_full.contains("cosine law"));

    // Status report lists b3 [T2].
    let report = build_status_report(&state, &pruned_view, 500, &cfg, StatusScope::Overview, 10);
    assert!(report.contains("b3 [T2]"), "report:\n{report}");
}

#[test]
fn ccr_offloads_large_tool_result_once_and_retrieves_verbatim() {
    let mut cfg = AcpConfig::default_for_window(100_000);
    cfg.ccr.enabled = true;
    cfg.ccr.min_tool_tokens = 200;
    cfg.ccr.retrieve_inline_tokens = 2_000;

    let big_output = "cargo test output line: PASS auth_token_validation\n".repeat(120);
    let messages = vec![
        make_text("u1", CoreRole::User, "Run cargo test"),
        CoreMessage {
            id: "a1#c1".into(),
            role: CoreRole::Assistant,
            content_type: CoreContentType::ToolCall,
            text: r#"{"command":"cargo test"}"#.into(),
            tool_name: Some("run_command".into()),
            tool_call_id: Some("c1".into()),
            thinking_tokens: None,
            source_index: None,
        },
        CoreMessage {
            id: "t1".into(),
            role: CoreRole::Tool,
            content_type: CoreContentType::ToolResult,
            text: big_output.clone(),
            tool_name: Some("run_command".into()),
            tool_call_id: Some("c1".into()),
            thinking_tokens: None,
            source_index: None,
        },
    ];

    let mut state = CompressionState::new();
    let mut store = MessageContentStore::new();

    let p1 = AcpKernel::process_turn(
        &messages,
        &mut state,
        &mut store,
        &cfg,
        None,
        RenderStrategy::TextPlusToolResult,
    );
    assert!(
        p1.messages[2].text.contains("📦 [acp-stored #m00003"),
        "large tool result must be replaced by deterministic CCR placeholder: {}",
        p1.messages[2].text
    );
    assert_eq!(state.stats.stored_count, 1);

    // Resending raw original replays byte-identical placeholder (prefix-cache stability).
    let p2 = AcpKernel::process_turn(
        &messages,
        &mut state,
        &mut store,
        &cfg,
        None,
        RenderStrategy::TextPlusToolResult,
    );
    assert_eq!(p1.messages[2].text, p2.messages[2].text);

    // Model retrieves verbatim original via acp_retrieve.
    let (is_err, retrieved, _) = AcpKernel::execute_tool_call(
        "acp_retrieve",
        "call-ret",
        &json!({ "ref": "m00003" }),
        &messages,
        &mut state,
        &mut store,
        &cfg,
        1_000,
    );
    assert!(!is_err);
    assert!(retrieved.contains("<acp-retrieved ref=\"m00003\">"));
    assert!(retrieved.contains("PASS auth_token_validation"));
    assert_eq!(state.stats.retrieval_count, 1);
}

#[test]
fn nudge_fires_on_pressure_and_emergency_truncate_latches_bytes() {
    let mut cfg = AcpConfig::default_for_window(10_000);
    cfg.preserve_recent_messages = 1;
    cfg.preserve_recent_tokens = 50;
    cfg.compress.min_compress_range = 500;

    let big_tool = "line of verbose compiler output\n".repeat(400);
    let messages = vec![
        make_text("u1", CoreRole::User, "Build the project"),
        CoreMessage {
            id: "a0#c1".into(),
            role: CoreRole::Assistant,
            content_type: CoreContentType::ToolCall,
            text: r#"{"command":"cargo build"}"#.into(),
            tool_name: Some("run_command".into()),
            tool_call_id: Some("c1".into()),
            thinking_tokens: None,
            source_index: None,
        },
        CoreMessage {
            id: "t1".into(),
            role: CoreRole::Tool,
            content_type: CoreContentType::ToolResult,
            text: big_tool,
            tool_name: Some("run_command".into()),
            tool_call_id: Some("c1".into()),
            thinking_tokens: None,
            source_index: None,
        },
        make_text(
            "a1",
            CoreRole::Assistant,
            "Saw compiler output and diagnosed the missing trait import across three workspace modules.",
        ),
        make_text(
            "u2",
            CoreRole::User,
            "Please apply the trait import fix and verify all remaining crates compile cleanly.",
        ),
        make_text(
            "u3",
            CoreRole::User,
            "Now run the final verification suite and summarize the remaining warnings in detail.",
        ),
    ];

    let mut state = CompressionState::new();
    let mut store = MessageContentStore::new();

    let res = AcpKernel::process_turn(
        &messages,
        &mut state,
        &mut store,
        &cfg,
        Some(9_600), // 96% -> above emergency & truncate threshold (95%)
        RenderStrategy::TextPlusToolResult,
    );
    assert!(res.nudge.should_inject, "emergency nudge must fire at 96%");
    assert!(res.nudge.is_emergency);
    assert!(
        res.nudge
            .rendered_text
            .as_deref()
            .unwrap_or("")
            .contains("Context limit reached")
    );
    assert_eq!(
        res.truncated_count, 1,
        "oversized tool output must be clipped"
    );
    assert_eq!(
        state.emergency_truncate_latch.len(),
        1,
        "clipped text must be latched for prefix-cache stability"
    );

    // Next turn at lower token count still replays the latched clip until a fold clears it.
    let res2 = AcpKernel::process_turn(
        &messages,
        &mut state,
        &mut store,
        &cfg,
        Some(4_000),
        RenderStrategy::TextPlusToolResult,
    );
    assert_eq!(res.messages[2].text, res2.messages[2].text);
}

struct RecordingProvider {
    responses: Mutex<Vec<Vec<LlmStreamEvent>>>,
    requests: Mutex<Vec<LlmRequest>>,
}

impl RecordingProvider {
    fn new(responses: Vec<Vec<LlmStreamEvent>>) -> Self {
        Self {
            responses: Mutex::new(responses),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<LlmRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl LlmProvider for RecordingProvider {
    async fn stream(
        &self,
        request: LlmRequest,
        _cancel: CancellationToken,
        tx: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        self.requests.lock().unwrap().push(request);
        let events = {
            let mut guard = self.responses.lock().unwrap();
            if guard.is_empty() {
                vec![LlmStreamEvent::TextDelta("ok".into()), LlmStreamEvent::Done]
            } else {
                guard.remove(0)
            }
        };
        for ev in events {
            let _ = tx.send(ev);
        }
        Ok(())
    }
}

#[tokio::test]
async fn first_request_keeps_workspace_and_acp_tools_with_compact_standing_prompt() {
    use quench_core::ToolPermission;
    use quench_core::acp::build_compress_system_prompt;
    use std::collections::BTreeMap;

    for (enabled, ccr, deny_glob) in [
        (true, false, false),
        (true, true, true),
        (false, false, false),
    ] {
        let dir = TempDir::new().expect("tempdir");
        let provider = Arc::new(RecordingProvider::new(vec![vec![
            LlmStreamEvent::TextDelta("ok".into()),
            LlmStreamEvent::Done,
        ]]));
        let mut acp = AcpConfig::default_for_window(100_000);
        acp.enabled = enabled;
        acp.ccr.enabled = ccr;
        let mut permissions = BTreeMap::new();
        if deny_glob {
            permissions.insert("glob".into(), ToolPermission::Deny);
        }
        let config = AgentConfig::new(dir.path())
            .with_system_prompt("Project rule: preserve contracts")
            .with_tool_permissions(permissions)
            .with_acp(acp);
        let builtins = quench_tools::builtin_registry();
        let mut registry = ToolRegistry::new();
        for name in ["read_file", "grep_search", "glob", "run_command"] {
            registry.register(builtins.get(name).unwrap());
        }
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let runtime = AgentRuntime::new_with_session(
            config,
            registry,
            provider.clone(),
            cmd_rx,
            ev_tx,
            Conversation::new("Project rule: preserve contracts"),
            None,
        );
        let task = tokio::spawn(runtime.run());
        cmd_tx
            .send(UserCommand::SendMessage {
                content: "Inspect workspace structure and report.".into(),
                images: Vec::new(),
            })
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let ev = tokio::time::timeout_at(deadline, ev_rx.recv())
                .await
                .expect("event timeout")
                .expect("channel open");
            if matches!(ev, AgentEvent::TurnCompleted { .. }) {
                break;
            }
        }
        let _ = cmd_tx.send(UserCommand::Shutdown);
        task.await.unwrap().unwrap();
        let requests = provider.requests();
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        let system = &request.messages[0].content;
        assert!(system.contains("Project rule: preserve contracts"));
        assert!(system.contains("batch a few independent read/search calls"));
        assert!(system.contains("Reinspect after changes or uncertainty"));
        assert_eq!(system.contains(&build_compress_system_prompt(ccr)), enabled);
        assert_eq!(system.contains("[acp-stored #mNNNNN"), enabled && ccr);

        for name in ["read_file", "grep_search", "glob", "run_command"] {
            let actual = request.tools.iter().find(|s| s.name == name);
            if deny_glob && name == "glob" {
                assert!(actual.is_none());
                continue;
            }
            let expected = builtins.get(name).unwrap().spec();
            assert_eq!(
                actual.unwrap().parameters_schema,
                expected.parameters_schema
            );
        }
        for name in [
            "compress",
            "decompress",
            "search_context",
            "acp_status",
            "acp_retrieve",
        ] {
            assert_eq!(
                request.tools.iter().any(|tool| tool.name == name),
                enabled && (name != "acp_retrieve" || ccr)
            );
        }
        // Same provider-facing tools representation; only descriptions and prompt text changed.
        let tools: Vec<_> = request
            .tools
            .iter()
            .map(|spec| {
                json!({
                    "type": "function",
                    "function": {
                        "name": spec.name, "description": spec.description,
                        "parameters": spec.parameters_schema,
                    },
                })
            })
            .collect();
        let tools_bytes = serde_json::to_vec(&tools).unwrap().len();
        let standing_bytes = if enabled {
            build_compress_system_prompt(ccr).len()
        } else {
            0
        };
        println!(
            "first_request_fixture enabled={enabled} ccr={ccr} deny_glob={deny_glob}: system_bytes={} tool_json_bytes={tools_bytes} tool_count={} standing_bytes={standing_bytes}",
            system.len(),
            request.tools.len()
        );
        assert!(standing_bytes < 4800);
    }
}

#[tokio::test]
async fn runtime_t1_nudge_deduplicates_only_when_full_standing_section_is_on_wire() {
    use quench_core::acp::{
        COMPRESS_PHILOSOPHY, HOW_TO_COMPRESS_RULES, ONE_CALL_HINT, build_compress_system_prompt,
    };
    use quench_core::{Message, Role};

    let dir = TempDir::new().expect("tempdir");
    let provider = Arc::new(RecordingProvider::new(vec![vec![
        LlmStreamEvent::TextDelta("ok".into()),
        LlmStreamEvent::Done,
    ]]));
    let mut acp_cfg = AcpConfig::default_for_window(20_000);
    acp_cfg.preserve_recent_messages = 1;
    acp_cfg.preserve_recent_tokens = 10;
    acp_cfg.compress.min_compress_range = 500;
    // Deterministic pressure with old consumed output, far below fallback compaction.
    // This test asserts nudge wording on a single estimate-only request (guard tested separately).
    acp_cfg.nudge.min_context_limit_pct = 0.05;
    acp_cfg.nudge.max_context_limit_pct = 0.10;
    acp_cfg.nudge.require_usage_sample_for_pressure = false;
    acp_cfg.ccr.enabled = false;
    let config = AgentConfig::new(dir.path())
        .with_context_window_tokens(20_000)
        .with_system_prompt("Project rule: preserve interfaces")
        .with_acp(acp_cfg);
    let mut history = Conversation::new("Project rule: preserve interfaces");
    let prior_call = ToolCall::new("old", "run_command", r#"{"command":"cargo test"}"#);
    history.push(Message::user("Read the consumed compiler log."));
    history.push(Message::assistant("", vec![prior_call.clone()]));
    history.push(Message::tool(
        &prior_call,
        "consumed output from compiler\n".repeat(500),
    ));
    history.push(Message::assistant(
        "The error was diagnosed; continue to the fix.",
        Vec::new(),
    ));
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let runtime = AgentRuntime::new_with_session(
        config,
        ToolRegistry::new(),
        provider.clone(),
        cmd_rx,
        ev_tx,
        history,
        None,
    );
    let task = tokio::spawn(runtime.run());
    let prompt = "Fix the error, keep the public API stable, and avoid unrelated changes.";
    cmd_tx
        .send(UserCommand::SendMessage {
            content: prompt.into(),
            images: Vec::new(),
        })
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let ev = tokio::time::timeout_at(deadline, ev_rx.recv())
            .await
            .expect("event timeout")
            .expect("channel open");
        if matches!(ev, AgentEvent::TurnCompleted { .. }) {
            break;
        }
    }
    let _ = cmd_tx.send(UserCommand::Shutdown);
    let _ = task.await;
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.messages[0].role, Role::System);
    let system = &request.messages[0].content;
    assert!(system.contains("Project rule: preserve interfaces"));
    assert!(system.contains(&build_compress_system_prompt(false)));
    let nudge = &request.messages.last().expect("nudge").content;
    assert!(
        nudge.starts_with("[ACP Context Nudge]"),
        "nudge should fire: {nudge}"
    );
    assert!(nudge.contains("Context limit reached"));
    assert!(nudge.contains(ONE_CALL_HINT));
    assert!(
        nudge.contains(
            "Follow the standing Compression Philosophy and HOW TO COMPRESS rules above."
        )
    );
    assert!(!nudge.contains(COMPRESS_PHILOSOPHY));
    assert!(!nudge.contains(HOW_TO_COMPRESS_RULES));
    assert!(
        request
            .messages
            .iter()
            .any(|m| m.role == Role::User && m.content.ends_with(prompt))
    );
    // Tool pairing and actual schemas are not altered by shortening the advisory.
    assert!(
        request
            .messages
            .iter()
            .any(|m| m.tool_calls.contains(&prior_call))
    );
    assert!(
        request
            .messages
            .iter()
            .any(|m| m.role == Role::Tool && m.tool_call_id.as_deref() == Some("old"))
    );
    for tool in ["compress", "decompress", "search_context", "acp_status"] {
        assert!(request.tools.iter().any(|spec| spec.name == tool));
    }
}

#[tokio::test]
async fn agent_runtime_natively_executes_acp_compress_search_decompress_and_persists() {
    let dir = TempDir::new().expect("tempdir");
    let store_dir = TempDir::new().expect("store dir");
    let session_store = Arc::new(FileSessionStore::open(store_dir.path()).expect("session store"));
    let session_id = SessionId::new("acp-live-test").expect("id");
    let meta = SessionMeta::new(session_id.clone(), "ACP Test", dir.path(), "mock-model");
    session_store.save_meta(&meta).expect("save meta");

    let provider = Arc::new(RecordingProvider::new(vec![
        // Turn 1: simple reply
        vec![
            LlmStreamEvent::TextDelta(
                "Analyzed database schema: users(id, email) and tokens(hash).".into(),
            ),
            LlmStreamEvent::Done,
        ],
        // Turn 2: simple reply
        vec![
            LlmStreamEvent::TextDelta(
                "Added migration 002_sessions.sql for refresh tokens.".into(),
            ),
            LlmStreamEvent::Done,
        ],
        // Turn 3 step 1: model calls `compress` to fold m00001–m00004!
        vec![
            LlmStreamEvent::ToolCall(ToolCall::new(
                "call-acp-1",
                "compress",
                r#"{"content":"m00001–m00004 Schema & migrations\n- Inspected users(id, email) and tokens(hash) schema.\n- Created 002_sessions.sql for refresh tokens."}"#,
            )),
            LlmStreamEvent::Done,
        ],
        // Turn 3 step 2: model calls `search_context`
        vec![
            LlmStreamEvent::ToolCall(ToolCall::new(
                "call-acp-2",
                "search_context",
                r#"{"query":"refresh tokens"}"#,
            )),
            LlmStreamEvent::Done,
        ],
        // Turn 3 step 3: model calls `decompress`
        vec![
            LlmStreamEvent::ToolCall(ToolCall::new(
                "call-acp-3",
                "decompress",
                r#"{"blockId":"b1","full":true}"#,
            )),
            LlmStreamEvent::Done,
        ],
        // Turn 3 step 4: model calls `acp_status`
        vec![
            LlmStreamEvent::ToolCall(ToolCall::new("call-acp-4", "acp_status", "{}")),
            LlmStreamEvent::Done,
        ],
        // Turn 3 step 5: final answer
        vec![
            LlmStreamEvent::TextDelta("All ACP operations verified.".into()),
            LlmStreamEvent::Done,
        ],
    ]));

    let mut acp_cfg = AcpConfig::default_for_window(64_000);
    acp_cfg.enabled = true;
    acp_cfg.preserve_recent_messages = 1;
    acp_cfg.preserve_recent_tokens = 10;
    acp_cfg.compress.min_summary_length = 20;

    let config = AgentConfig::new(dir.path()).with_acp(acp_cfg);
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let persistence = SessionPersistence::new(session_id.clone(), session_store.clone());
    let runtime = AgentRuntime::new_with_session(
        config,
        ToolRegistry::new(),
        provider.clone(),
        cmd_rx,
        ev_tx,
        Conversation::new("system prompt"),
        Some(persistence),
    );
    let task = tokio::spawn(runtime.run());

    for prompt in [
        "Inspect the database schema",
        "Create the refresh-token migration",
        "Compress earlier turns and verify search/decompress/status",
    ] {
        cmd_tx
            .send(UserCommand::SendMessage {
                content: prompt.into(),
                images: Vec::new(),
            })
            .unwrap();
        let mut compacted = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let ev = tokio::time::timeout_at(deadline, ev_rx.recv())
                .await
                .expect("event timeout")
                .expect("channel open");
            if matches!(ev, AgentEvent::ContextCompacted { .. }) {
                compacted = true;
            }
            if matches!(ev, AgentEvent::TurnCompleted { .. }) {
                break;
            }
        }
        if prompt.starts_with("Compress") {
            assert!(
                compacted,
                "compress tool call must emit AgentEvent::ContextCompacted"
            );
        }
    }

    let _ = cmd_tx.send(UserCommand::Shutdown);
    let _ = task.await;

    let requests = provider.requests();
    assert_eq!(requests.len(), 7);
    // System prompt includes Billion-Context standing rules.
    assert!(requests[0].messages[0].content.contains("HOW TO COMPRESS"));
    // Built-in ACP tools are exposed automatically without manual registration.
    let tool_names: Vec<&str> = requests[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert!(tool_names.contains(&"compress"));
    assert!(tool_names.contains(&"decompress"));
    assert!(tool_names.contains(&"search_context"));
    assert!(tool_names.contains(&"acp_status"));
    // First message carries byte-stable `<acp ...>m00001</acp>` tag.
    assert!(requests[0].messages[1].content.contains(">m00001</acp>\n"));

    // After `compress` (request 3), request 4 must have folded raw turn-2 messages pruned!
    let post_fold_bodies: Vec<&str> = requests[3]
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect();
    assert!(
        !post_fold_bodies
            .iter()
            .any(|b| b.contains("002_sessions.sql") && !b.contains("Schema & migrations")),
        "folded raw assistant reply should be pruned from subsequent LLM requests: {post_fold_bodies:#?}"
    );

    // Verify search_context, decompress, and acp_status tool results fed back cleanly.
    let after_search = requests[4]
        .messages
        .iter()
        .find(|m| m.name.as_deref() == Some("search_context"))
        .expect("search_context tool result");
    assert!(after_search.content.contains("b1"));

    let after_decompress = requests[5]
        .messages
        .iter()
        .find(|m| m.name.as_deref() == Some("decompress"))
        .expect("decompress tool result");
    assert!(after_decompress.content.contains("002_sessions.sql"));

    let after_status = requests[6]
        .messages
        .iter()
        .find(|m| m.name.as_deref() == Some("acp_status"))
        .expect("acp_status tool result");
    assert!(after_status.content.contains("b1 [T1]"));

    // Verify ACP sidecar persisted cleanly to disk.
    let acp_store = AcpStore::open(store_dir.path()).expect("open acp store");
    let persisted = acp_store.load(&session_id).expect("load persisted acp");
    assert_eq!(persisted.state.blocks.len(), 1);
    assert_eq!(persisted.state.blocks[0].block_id, "b1");
    assert!(persisted.state.blocks[0].active);
}

#[tokio::test]
async fn agent_runtime_strips_echoed_acp_tags_in_stream_and_keeps_assistant_history_untagged() {
    let dir = TempDir::new().expect("tempdir");
    let store_dir = TempDir::new().expect("store dir");
    let session_store = Arc::new(FileSessionStore::open(store_dir.path()).expect("session store"));
    let session_id = SessionId::new("acp-strip-echo-test").expect("id");
    let meta = SessionMeta::new(session_id.clone(), "ACP Strip", dir.path(), "mock-model");
    session_store.save_meta(&meta).expect("save meta");

    let provider = Arc::new(RecordingProvider::new(vec![
        // Turn 1: model erroneously echoes an `<acp ...>m00001</acp>` tag across multiple chunks.
        vec![
            LlmStreamEvent::TextDelta("<ac".into()),
            LlmStreamEvent::TextDelta("p dir=\"req\" tokens=\"12\" type=\"text\">m00001".into()),
            LlmStreamEvent::TextDelta("</acp>".into()),
            LlmStreamEvent::TextDelta("\nI am Quench.".into()),
            LlmStreamEvent::Done,
        ],
        // Turn 2: clean follow-up reply.
        vec![
            LlmStreamEvent::TextDelta("Ready to help.".into()),
            LlmStreamEvent::Done,
        ],
    ]));

    let mut acp_cfg = AcpConfig::default_for_window(64_000);
    acp_cfg.enabled = true;
    let config = AgentConfig::new(dir.path()).with_acp(acp_cfg);
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let persistence = SessionPersistence::new(session_id.clone(), session_store.clone());
    let runtime = AgentRuntime::new_with_session(
        config,
        ToolRegistry::new(),
        provider.clone(),
        cmd_rx,
        ev_tx,
        Conversation::new("system prompt"),
        Some(persistence),
    );
    let task = tokio::spawn(runtime.run());

    // Turn 1
    cmd_tx
        .send(UserCommand::SendMessage {
            content: "Who are you?".into(),
            images: Vec::new(),
        })
        .unwrap();
    let mut streamed = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let completed_text = loop {
        let ev = tokio::time::timeout_at(deadline, ev_rx.recv())
            .await
            .expect("event timeout")
            .expect("channel open");
        match ev {
            AgentEvent::TextDelta { delta, .. } => {
                assert!(
                    !delta.contains("<acp") && !delta.contains("m00001"),
                    "streamed delta leaked ACP tag: {delta:?}"
                );
                streamed.push_str(&delta);
            }
            AgentEvent::TurnCompleted { final_text, .. } => break final_text,
            _ => {}
        }
    };
    assert_eq!(streamed, "I am Quench.");
    assert_eq!(completed_text, "I am Quench.");

    // Turn 2
    cmd_tx
        .send(UserCommand::SendMessage {
            content: "Continue".into(),
            images: Vec::new(),
        })
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let ev = tokio::time::timeout_at(deadline, ev_rx.recv())
            .await
            .expect("event timeout")
            .expect("channel open");
        if matches!(ev, AgentEvent::TurnCompleted { .. }) {
            break;
        }
    }

    let _ = cmd_tx.send(UserCommand::Shutdown);
    let _ = task.await;

    // Request 2 must carry the clean, untagged assistant reply in history.
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0].messages[0]
            .content
            .contains("STRICT VISIBILITY RULES")
    );
    let assistant_in_req2 = requests[1]
        .messages
        .iter()
        .find(|m| m.role == quench_core::Role::Assistant)
        .expect("assistant message in turn 2 request");
    assert_eq!(assistant_in_req2.content, "I am Quench.");

    // Persisted session record must also contain zero `<acp>` tags.
    let records = session_store.load_records(&session_id).expect("records");
    let saved_assistant: Vec<&str> = records
        .iter()
        .filter_map(|r| match r {
            quench_core::SessionRecord::AssistantMessage { content, .. } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(saved_assistant, vec!["I am Quench.", "Ready to help."]);
}
