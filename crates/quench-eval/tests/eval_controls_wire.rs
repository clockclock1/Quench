//! CLI-level wire regression tests. All requests go to synthetic SSE on loopback;
//! no account credentials, external service, or real inference is used.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const CONTROL_NAMES: [&str; 5] = [
    "QUENCH_EVAL_ACP",
    "QUENCH_EVAL_THINKING_LEVEL",
    "QUENCH_EVAL_MAX_OUTPUT_TOKENS",
    "QUENCH_EVAL_ACTION_NUDGE",
    "QUENCH_EVAL_DYNAMIC_OUTPUT_CAP",
];

fn fixture(root: &Path) {
    let task = root.join("tasks/smoke");
    fs::create_dir_all(task.join("project")).unwrap();
    fs::write(task.join("project/marker.txt"), "unchanged\n").unwrap();
    fs::write(
        task.join("prompt.txt"),
        "Reply exactly OK. Do not modify files.\n",
    )
    .unwrap();
    fs::write(
        task.join("task.json"),
        serde_json::to_vec(&json!({
            "id":"smoke", "category":"smoke", "title":"offline smoke",
            "verify":{"checks":[{"type":"file_exists","path":"marker.txt"}]}
        }))
        .unwrap(),
    )
    .unwrap();
}

fn command(root: &Path, listener: &TcpListener, explicit: &[(&str, &str)]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quench-eval"));
    command
        .current_dir(root)
        .arg("--tasks-dir")
        .arg(root.join("tasks"))
        .args(["--max-steps", "3", "--timeout", "5", "--out", "report.json"])
        .env(
            "QUENCH_API_BASE",
            format!("http://{}/v1", listener.local_addr().unwrap()),
        )
        .env("QUENCH_API_KEY", "offline-fixture-key")
        .env("QUENCH_MODEL", "deepseek-flash")
        .env("NO_PROXY", "127.0.0.1,localhost");
    for key in CONTROL_NAMES.into_iter().chain([
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ]) {
        command.env_remove(key);
    }
    command.envs(explicit.iter().copied());
    command
}

fn accept_local(listener: &TcpListener) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(10))
            }
            Err(error) => panic!("local fake server accept failed: {error}"),
        }
    }
}

const FINAL_RESPONSE: &[u8] = b"data: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":111,\"completion_tokens\":1}}\n\ndata: [DONE]\n\n";

fn serve_once(listener: TcpListener) -> Value {
    respond(accept_local(&listener), FINAL_RESPONSE)
}

fn respond(stream: TcpStream, response: &[u8]) -> Value {
    respond_status(stream, "200 OK", response)
}

fn respond_status(mut stream: TcpStream, status: &str, response: &[u8]) -> Value {
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert!(line.starts_with("POST /v1/chat/completions "));
    let mut content_length = None;
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case("content-length") {
                content_length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
    }
    let length = content_length.unwrap();
    assert!((1..=1_048_576).contains(&length));
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes).unwrap();
    let request: Value = serde_json::from_slice(&bytes).unwrap();
    write!(stream, "HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", response.len()).unwrap();
    stream.write_all(response).unwrap();
    request
}

fn successful_run(root: &Path, explicit: &[(&str, &str)]) -> Value {
    fs::create_dir(root).unwrap();
    fixture(root);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut command = command(root, &listener, explicit);
    let service = thread::spawn(move || serve_once(listener));
    let output = command.output().unwrap();
    assert_success(&output);
    let request = service.join().unwrap();
    let report: Value =
        serde_json::from_slice(&fs::read(root.join("report.json")).unwrap()).unwrap();
    assert!(
        report["outcomes"][0]["turn_completed"]
            .as_bool()
            .unwrap_or(false),
        "{report}"
    );
    request
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn has_acp(request: &Value) -> bool {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| {
            message["role"] == "system"
                && message["content"].as_str().is_some_and(|text| {
                    text.contains(quench_core::acp::COMPRESS_PHILOSOPHY)
                        && text.contains("HOW TO COMPRESS")
                })
        })
}

fn has_tool(request: &Value, name: &str) -> bool {
    request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == name)
}

#[test]
fn cli_controls_change_only_requested_generic_wire_fields_and_acp() {
    let root = tempfile::tempdir().unwrap();
    let default = successful_run(&root.path().join("default"), &[]);
    let on = successful_run(&root.path().join("on"), &[(CONTROL_NAMES[0], "on")]);
    let explicit = successful_run(
        &root.path().join("explicit"),
        &[
            (CONTROL_NAMES[0], "off"),
            (CONTROL_NAMES[1], "low"),
            (CONTROL_NAMES[2], "8192"),
        ],
    );
    let off = successful_run(&root.path().join("off"), &[(CONTROL_NAMES[1], "off")]);
    for request in [&default, &on, &off] {
        assert!(has_acp(request));
        assert!(has_tool(request, "compress"));
        assert!(request.get("reasoning_effort").is_none());
        // Logical Off on generic gateway is omission, not a vendor-specific disable.
        assert!(request.get("thinking").is_none());
        assert!(request.get("max_tokens").is_none());
        assert!(request.get("max_completion_tokens").is_none());
    }
    assert_eq!(explicit["model"], "deepseek-flash");
    assert_eq!(explicit["reasoning_effort"], "low");
    assert_eq!(explicit["max_tokens"], 8192);
    assert!(explicit.get("max_completion_tokens").is_none());
    assert!(explicit.get("thinking").is_none());
    assert!(!has_acp(&explicit));
    for tool in ["compress", "decompress", "search_context", "acp_status"] {
        assert!(!has_tool(&explicit, tool));
    }
    for tool in ["read_file", "edit_file", "write_file", "run_command"] {
        assert!(has_tool(&explicit, tool));
    }
    for request in [&default, &on, &off, &explicit] {
        assert_eq!(request["tool_choice"], "auto");
        assert_eq!(request["stream_options"]["include_usage"], true);
    }
}

#[test]
fn invalid_controls_fail_before_connecting_to_provider() {
    let root = tempfile::tempdir().unwrap();
    fixture(root.path());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    for (key, value) in [
        (CONTROL_NAMES[0], "maybe"),
        (CONTROL_NAMES[1], "extreme"),
        (CONTROL_NAMES[2], "0"),
        (CONTROL_NAMES[3], "true"),
        (CONTROL_NAMES[4], "16384"),
    ] {
        let output = command(root.path(), &listener, &[(key, value)])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(key));
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

fn fake_tool_batch(start: usize, count: usize) -> Vec<u8> {
    let calls: Vec<_> = (0..count)
        .map(|index| {
            let n = start + index;
            json!({"index":index,"id":format!("c{n}"),"type":"function","function":{
                "name":"read_file","arguments":json!({"path":format!("file{n}.txt")}).to_string()
            }})
        })
        .collect();
    format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices":[{"delta":{"tool_calls":calls},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":111,"completion_tokens":1}})).into_bytes()
}

fn fake_frontier_run(root: &Path, flag: Option<&str>, prompt: &str) -> Vec<Value> {
    fs::create_dir(root).unwrap();
    fixture(root);
    let task = root.join("tasks/smoke");
    fs::write(task.join("prompt.txt"), prompt).unwrap();
    for n in 0..9 {
        fs::write(
            task.join(format!("project/file{n}.txt")),
            format!("fixture observation {n}\n"),
        )
        .unwrap();
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let explicit = flag
        .map(|value| vec![(CONTROL_NAMES[3], value)])
        .unwrap_or_default();
    let mut command = command(root, &listener, &explicit);
    command.args(["--max-steps", "8", "--timeout", "15"]);
    let service = thread::spawn(move || {
        let length = b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"short synthetic thought\"},\"finish_reason\":\"length\"}],\"usage\":{\"prompt_tokens\":111,\"completion_tokens\":8}}\n\ndata: [DONE]\n\n";
        [
            fake_tool_batch(0, 4),
            fake_tool_batch(4, 4),
            length.to_vec(),
            fake_tool_batch(8, 1),
            FINAL_RESPONSE.to_vec(),
        ]
        .iter()
        .map(|response| respond(accept_local(&listener), response))
        .collect::<Vec<_>>()
    });
    let output = command.output().unwrap();
    assert_success(&output);
    let requests = service.join().unwrap();
    let report: Value =
        serde_json::from_slice(&fs::read(root.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["outcomes"][0]["turn_completed"], true);
    assert_eq!(report["outcomes"][0]["total_tool_calls"], 9);
    assert_eq!(report["outcomes"][0]["edit_file_calls"], 0);
    requests
}

fn has_action_hint(request: &Value) -> bool {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| {
            message["role"] == "system"
                && message["content"]
                    .as_str()
                    .is_some_and(|text| text.starts_with("[Evaluation action check]"))
        })
}

// The subprocesses probe PowerShell separately. A slow version probe can change
// only the dialect note (known PowerShell 7 vs conservatively unknown version).
// Normalize precisely these two notes, retaining every other field and schema.
fn comparable_advisory_tools(request: &Value) -> Value {
    let mut tools = request["tools"].clone();
    for tool in tools.as_array_mut().unwrap() {
        let function = &mut tool["function"];
        if function["name"] == "run_command" {
            let description = function["description"].as_str().unwrap();
            function["description"] = json!(description
                .replace(
                    "PowerShell: Get-Location; use $env:NAME, not %NAME% or shell export.",
                    "[PowerShell dialect note]"
                )
                .replace(
                    "PowerShell: Get-Location; use $env:NAME. Do not assume &&/||; use if ($?) for conditional chaining.",
                    "[PowerShell dialect note]"
                ));
        }
    }
    tools
}

#[test]
fn action_advisory_wire_is_off_by_default_and_stable_only_at_first_read_frontier() {
    let root = tempfile::tempdir().unwrap();
    let prompt = "Implement a small fix and verify it. Do not edit unrelated files.\n";
    let control = fake_frontier_run(&root.path().join("control-frontier"), None, prompt);
    let explicit_off = fake_frontier_run(&root.path().join("off-frontier"), Some("off"), prompt);
    let on = fake_frontier_run(&root.path().join("on-frontier"), Some("on"), prompt);
    let read_only = fake_frontier_run(
        &root.path().join("read-only-frontier"),
        Some("on"),
        "Inspect the files and report. Do not modify files.\n",
    );
    for traces in [&control, &explicit_off, &read_only] {
        assert_eq!(traces.len(), 5);
        assert!(traces.iter().all(|request| !has_action_hint(request)));
    }
    assert_eq!(
        on.iter().map(has_action_hint).collect::<Vec<_>>(),
        vec![false, false, true, true, false]
    );
    assert!(on[3]["messages"].as_array().unwrap().iter().any(|message| {
        message["role"] == "system"
            && message["content"]
                .as_str()
                .is_some_and(|text| text.contains("Current-step recovery attempt"))
    }));
    for (left, right) in control.iter().zip(&on) {
        assert_eq!(
            comparable_advisory_tools(left),
            comparable_advisory_tools(right)
        );
        assert_eq!(right["tool_choice"], "auto");
        assert!(right.get("reasoning_effort").is_none());
        assert!(right.get("max_tokens").is_none());
        assert!(has_acp(right));
        assert!(right["messages"].as_array().unwrap().iter().any(|message| {
            message["role"] == "user"
                && message["content"]
                    .as_str()
                    .is_some_and(|text| text.ends_with(prompt))
        }));
    }
}

#[test]
fn repair_fixture_opening_shapes_trigger_only_on_first_eligible_frontier() {
    let root = tempfile::tempdir().unwrap();
    let frontend = "A search results panel regressed after paginated API and detail previews were added. Repair the multi-file application without new dependencies; keep export mount(root, api) from app.mjs and HTML IDs/types.";
    let backend = r#"Repair a stdlib-only threaded HTTP reservation service. Preserve app.make_server(db_path,host="127.0.0.1",port=0) -> ThreadingHTTPServer (caller starts serve_forever), storage.Store methods, protocol.parse_reservation."#;
    for (label, prompt) in [("fe", frontend), ("be", backend)] {
        let on = fake_frontier_run(&root.path().join(label), Some("on"), prompt);
        // Same production serializer and real tool results; only the first
        // eligible frontier and its same-frontier recovery get the advisory.
        assert_eq!(
            on.iter().map(has_action_hint).collect::<Vec<_>>(),
            vec![false, false, true, true, false]
        );
        for request in &on {
            assert_eq!(request["tool_choice"], "auto");
            assert!(request.get("reasoning_effort").is_none());
            assert!(
                request["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|message| message["role"] == "user"
                        && message["content"]
                            .as_str()
                            .is_some_and(|text| text.ends_with(prompt)))
            );
        }
    }
}

const REASONING_LENGTH: &[u8] = b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"synthetic capped thought\"},\"finish_reason\":\"length\"}],\"usage\":{\"prompt_tokens\":111,\"completion_tokens\":8192}}\n\ndata: [DONE]\n\n";
const TEXT_LENGTH: &[u8] = b"data: {\"choices\":[{\"delta\":{\"content\":\"visible partial answer\"},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n";
const EMPTY_STOP: &[u8] =
    b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
const PARTIAL_TOOL_LENGTH: &[u8] = b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"incomplete\",\"type\":\"function\",\"function\":{\"name\":\"write_file\",\"arguments\":\"{\"}}]},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n";

fn dynamic_run(
    root: &Path,
    explicit: &[(&str, &str)],
    responses: Vec<(&'static str, Vec<u8>)>,
) -> (Vec<Value>, Value) {
    fs::create_dir(root).unwrap();
    fixture(root);
    fs::write(
        root.join("tasks/smoke/project/file0.txt"),
        "verified observation",
    )
    .unwrap();
    fs::write(
        root.join("tasks/smoke/project/file1.txt"),
        "second observation",
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut command = command(root, &listener, explicit);
    command.args(["--max-steps", "8", "--timeout", "10"]);
    let service = thread::spawn(move || {
        let requests = responses
            .iter()
            .map(|(status, response)| respond_status(accept_local(&listener), status, response))
            .collect::<Vec<_>>();
        // Keep the listener alive until the eval subprocess has exited. Otherwise
        // a forbidden extra high-cap setup attempt could be hidden by connection refusal.
        (requests, listener)
    });
    let output = command.output().unwrap();
    assert_success(&output);
    let (requests, listener) = service.join().unwrap();
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let report: Value =
        serde_json::from_slice(&fs::read(root.join("report.json")).unwrap()).unwrap();
    (requests, report["outcomes"][0].clone())
}
fn wire_caps(requests: &[Value]) -> Vec<u64> {
    requests
        .iter()
        .map(|request| request["max_tokens"].as_u64().unwrap())
        .collect()
}
fn ok_responses(responses: Vec<Vec<u8>>) -> Vec<(&'static str, Vec<u8>)> {
    responses
        .into_iter()
        .map(|response| ("200 OK", response))
        .collect()
}
#[test]
fn dynamic_cap_cli_uses_exactly_one_higher_request_and_keeps_fixed_arms() {
    let root = tempfile::tempdir().unwrap();
    for (label, explicit, expected) in [
        (
            "dynamic",
            vec![(CONTROL_NAMES[2], "8192"), (CONTROL_NAMES[4], "16384")],
            vec![8192, 16384, 8192, 8192, 8192],
        ),
        ("fixed-low", vec![(CONTROL_NAMES[2], "8192")], vec![8192; 5]),
        (
            "fixed-high",
            vec![(CONTROL_NAMES[2], "16384")],
            vec![16384; 5],
        ),
    ] {
        let (requests, outcome) = dynamic_run(
            &root.path().join(label),
            &explicit,
            ok_responses(vec![
                REASONING_LENGTH.to_vec(),
                fake_tool_batch(0, 1),
                REASONING_LENGTH.to_vec(),
                fake_tool_batch(1, 1),
                FINAL_RESPONSE.to_vec(),
            ]),
        );
        assert_eq!(wire_caps(&requests), expected);
        assert_eq!(outcome["turn_completed"], true);
        assert_eq!(outcome["total_tool_calls"], 2);
        for request in &requests {
            assert_eq!(request["tool_choice"], "auto");
        }
        assert!(requests[2]["messages"].as_array().unwrap().iter().any(|m| {
            m["role"] == "tool"
                && m["content"]
                    .as_str()
                    .is_some_and(|t| t.contains("verified observation"))
        }));
    }
}
#[test]
fn dynamic_cap_cli_interrupts_on_repeated_caps_and_visible_text_and_ignores_empty_stop() {
    let root = tempfile::tempdir().unwrap();
    let explicit = [(CONTROL_NAMES[2], "8192"), (CONTROL_NAMES[4], "16384")];
    let (requests, outcome) = dynamic_run(
        &root.path().join("ordinary"),
        &explicit,
        ok_responses(vec![FINAL_RESPONSE.to_vec()]),
    );
    assert_eq!(wire_caps(&requests), vec![8192]);
    assert_eq!(outcome["turn_completed"], true);
    let (requests, outcome) = dynamic_run(
        &root.path().join("exhausted"),
        &explicit,
        ok_responses(vec![REASONING_LENGTH.to_vec(); 5]),
    );
    assert_eq!(wire_caps(&requests), vec![8192, 16384, 8192, 8192, 8192]);
    assert_eq!(outcome["turn_completed"], false);
    assert_eq!(outcome["total_tool_calls"], 0);
    let (requests, outcome) = dynamic_run(
        &root.path().join("partial-text"),
        &explicit,
        ok_responses(vec![TEXT_LENGTH.to_vec()]),
    );
    assert_eq!(wire_caps(&requests), vec![8192]);
    assert_eq!(outcome["turn_completed"], false);
    let (requests, outcome) = dynamic_run(
        &root.path().join("empty-stop"),
        &explicit,
        ok_responses(vec![EMPTY_STOP.to_vec(), FINAL_RESPONSE.to_vec()]),
    );
    assert_eq!(wire_caps(&requests), vec![8192, 8192]);
    assert_eq!(outcome["turn_completed"], true);
    let (requests, outcome) = dynamic_run(
        &root.path().join("partial-tool"),
        &explicit,
        ok_responses(vec![
            PARTIAL_TOOL_LENGTH.to_vec(),
            fake_tool_batch(0, 1),
            FINAL_RESPONSE.to_vec(),
        ]),
    );
    assert_eq!(wire_caps(&requests), vec![8192, 16384, 8192]);
    assert_eq!(outcome["turn_completed"], true);
    assert_eq!(outcome["total_tool_calls"], 1);
    assert_eq!(outcome["edit_file_calls"], 0);
}
#[test]
fn dynamic_cap_cli_does_not_retry_high_transport_failure() {
    let root = tempfile::tempdir().unwrap();
    let explicit = [(CONTROL_NAMES[2], "8192"), (CONTROL_NAMES[4], "16384")];
    let (requests, outcome) = dynamic_run(
        &root.path().join("failed-high"),
        &explicit,
        vec![
            ("200 OK", REASONING_LENGTH.to_vec()),
            ("502 Bad Gateway", b"synthetic upstream failure".to_vec()),
        ],
    );
    assert_eq!(wire_caps(&requests), vec![8192, 16384]);
    assert_eq!(outcome["turn_completed"], false);
    assert_eq!(outcome["total_tool_calls"], 0);
}
