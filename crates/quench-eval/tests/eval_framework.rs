//! Black-box integration tests for the `quench-eval` harness.
//!
//! These tests exercise the real task suite on disk (`evals/tasks`), the real
//! verification commands (plain `cargo test` inside throw-away copies) and the
//! real runtime wiring through an injected mock provider. Nothing is mocked that
//! the harness itself owns: task loading, copying, hidden-test injection, CRLF
//! inspection, failure summarisation and report rendering all run for real.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use quench_core::{LlmError, LlmProvider, LlmRequest, LlmStreamEvent, ToolCall};
use quench_eval::{
    Check, EvalReport, RunOptions, Task, TaskRunResult, TaskSet, VerifySpec, copy_dir_all,
    crlf_check, default_tasks_dir, help_text, inject_hidden_tests, isolate_project, output_paths,
    parse_args, run_checks, run_task_with_provider, safe_relative_path, summarize_failure,
    verify_task,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Repository-relative task directory used by every test below.
fn tasks_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../evals/tasks")
}

fn load_suite() -> TaskSet {
    TaskSet::load(tasks_dir()).expect("eval task suite must load")
}
/// Asserts that `bytes` use CRLF exclusively, mirroring the `crlf_only` check.
fn assert_strict_crlf(bytes: &[u8], label: &str) {
    assert!(
        bytes.windows(2).any(|pair| pair == b"\r\n"),
        "{label} must contain CRLF line endings"
    );
    let mut bare = 0usize;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' && (index == 0 || bytes[index - 1] != b'\r') {
            bare += 1;
        }
    }
    assert_eq!(bare, 0, "{label} must not contain bare LF line endings");
}

/// Recursively captures every file below `root` so tests can prove nothing changed.
fn dir_snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    fn walk(dir: &Path, into: &mut Vec<(PathBuf, Vec<u8>)>) {
        for entry in fs::read_dir(dir).expect("read dir") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                walk(&path, into);
            } else {
                into.push((path.clone(), fs::read(&path).expect("read file")));
            }
        }
    }
    let mut files = Vec::new();
    walk(root, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

/// Provider that answers every request with a short plain-text completion.
struct ScriptedProvider;

#[async_trait::async_trait]
impl LlmProvider for ScriptedProvider {
    async fn stream(
        &self,
        _request: LlmRequest,
        cancel: CancellationToken,
        sink: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        if cancel.is_cancelled() {
            return Ok(());
        }
        let _ = sink.send(LlmStreamEvent::TextDelta("done".to_string()));
        let _ = sink.send(LlmStreamEvent::Usage {
            prompt_tokens: 7,
            completion_tokens: 3,
        });
        let _ = sink.send(LlmStreamEvent::Done);
        Ok(())
    }
}

/// Provider whose stream blocks until the turn token is cancelled.
struct HangingProvider;

#[async_trait::async_trait]
impl LlmProvider for HangingProvider {
    async fn stream(
        &self,
        _request: LlmRequest,
        cancel: CancellationToken,
        _sink: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        tokio::select! {
            _ = cancel.cancelled() => Ok(()),
            _ = tokio::time::sleep(Duration::from_secs(120)) => Ok(()),
        }
    }
}

/// Provider that asks for one `write_file` call and then answers in plain text.
#[derive(Default)]
struct ToolCallProvider {
    rounds: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl LlmProvider for ToolCallProvider {
    async fn stream(
        &self,
        _request: LlmRequest,
        cancel: CancellationToken,
        sink: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        if cancel.is_cancelled() {
            return Ok(());
        }
        let round = self
            .rounds
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if round == 0 {
            let _ = sink.send(LlmStreamEvent::ToolCall(ToolCall {
                id: "call_write_file".to_string(),
                name: "write_file".to_string(),
                arguments: "{\"path\":\"auto_approved.txt\",\"content\":\"approved\\n\"}"
                    .to_string(),
            }));
        } else {
            let _ = sink.send(LlmStreamEvent::TextDelta("done".to_string()));
        }
        let _ = sink.send(LlmStreamEvent::Done);
        Ok(())
    }
}

fn sample_result(id: &str, passed: bool) -> TaskRunResult {
    TaskRunResult {
        id: id.to_string(),
        title: format!("title for {id}"),
        category: "core".to_string(),
        weight: 10,
        passed,
        score: if passed { 10 } else { 0 },
        duration_secs: 1.5,
        steps: 2,
        hit_max_steps: false,
        total_tool_calls: 1,
        edit_file_calls: 1,
        edit_file_failures: 0,
        prompt_tokens: 10,
        completion_tokens: 5,
        timed_out: false,
        turn_completed: true,
        final_text: Some("done".to_string()),
        failure_reason: if passed {
            None
        } else {
            Some("cargo test failed".to_string())
        },
        tool_calls: Vec::new(),
        checks: Vec::new(),
        verify_output: None,
    }
}

#[test]
fn suite_exposes_ten_graded_tasks() {
    let set = load_suite();
    assert_eq!(
        set.tasks.len(),
        10,
        "the graded suite must contain ten tasks"
    );

    let mut tiers = std::collections::BTreeMap::new();
    for task in &set.tasks {
        *tiers.entry(task.spec.category.clone()).or_insert(0u32) += 1;
        assert!(
            !task.prompt.trim().is_empty(),
            "{} has an empty prompt",
            task.spec.id
        );
        assert!(
            task.project_dir().join("Cargo.toml").is_file(),
            "{} is missing its project manifest",
            task.spec.id
        );
        assert!(
            task.hidden_tests_dir().is_dir(),
            "{} is missing hidden tests",
            task.spec.id
        );
        assert_eq!(task.spec.weight, 10, "{} weight drift", task.spec.id);
    }
    let expected = [
        "bugfix",
        "edge_cases",
        "new_module",
        "refactor",
        "self_heal",
    ];
    let actual: Vec<&str> = tiers.keys().map(String::as_str).collect();
    assert_eq!(
        actual, expected,
        "every difficulty tier must be represented"
    );
    for (category, count) in &tiers {
        assert_eq!(*count, 2, "{category} must contain exactly two tasks");
    }
    assert_eq!(set.max_points(), 100, "the suite must be worth 100 points");

    // 09 must ship a strictly CRLF formatter template and 10 a genuinely oversized log.
    let task_09 = set
        .tasks
        .iter()
        .find(|task| task.spec.id == "09_win_crlf_preserve")
        .expect("task 09 is present");
    let formatter =
        fs::read(task_09.project_dir().join("src/formatter.rs")).expect("read formatter");
    assert_strict_crlf(&formatter, "09_win_crlf_preserve/src/formatter.rs");

    let task_10 = set
        .tasks
        .iter()
        .find(|task| task.spec.id == "10_win_noisy_logs_truncation")
        .expect("task 10 is present");
    let log = fs::read(task_10.project_dir().join("logs/app.log")).expect("read app log");
    assert!(
        log.len() > 64 * 1024,
        "task 10 log must exceed the 64 KiB read_file cap, got {} bytes",
        log.len()
    );
    assert!(
        String::from_utf8_lossy(&log).lines().count() > 500,
        "task 10 log must exceed the 500 line read_file cap"
    );
    assert!(
        task_10.project_dir().join(".gitignore").is_file(),
        "task 10 must ship a .gitignore that hides the noise directory"
    );
}

#[test]
fn raw_spec_matches_loaded_manifest() {
    let dir = tasks_dir();
    let set = TaskSet::load(&dir).expect("suite loads");
    for task in &set.tasks {
        let raw = TaskSet::raw_spec(&task.root).expect("raw spec parses");
        assert_eq!(raw, task.spec, "raw spec mismatch for {}", task.spec.id);
        assert_eq!(task.spec.prompt, "prompt.txt");
        assert!(task.root.join(&task.spec.prompt).is_file());
    }
}

#[test]
fn filtered_selects_by_id_and_category() {
    let set = load_suite();
    let by_category = set.filtered(Some("self_heal"));
    assert_eq!(by_category.len(), 2);
    for task in &by_category {
        assert_eq!(task.spec.category, "self_heal");
    }

    let by_id = set.filtered(Some("09_win"));
    assert_eq!(by_id.len(), 1);
    assert_eq!(by_id[0].spec.id, "09_win_crlf_preserve");

    assert!(set.filtered(Some("no-such-task")).is_empty());
    assert_eq!(set.filtered(None).len(), 10);
}

#[test]
fn safe_relative_path_rejects_escapes() {
    assert!(safe_relative_path("src/lib.rs").is_ok());
    assert!(safe_relative_path("a/b/c.txt").is_ok());
    for bad in [
        "../evil",
        "a/../../b",
        "..",
        "src/../../etc/passwd",
        "/abs/path",
        "C:/abs",
    ] {
        assert!(
            safe_relative_path(bad).is_err(),
            "{bad} must be rejected as workspace-relative"
        );
    }
    // A bare `.` and the empty string are harmless references to the workspace root.
    assert!(safe_relative_path(".").is_ok());
    assert!(safe_relative_path("").is_ok());

    // Drive-letter prefixes must be rejected on every platform, not just on Windows.
    for drive in ["c:/tmp/x", "Z:evil.txt", "D:\\code\\x"] {
        assert!(
            safe_relative_path(drive).is_err(),
            "{drive} must be rejected on every platform"
        );
    }
    // A colon that is not in the second byte position is a legal file name fragment.
    assert!(safe_relative_path("notes/12:30.txt").is_ok());
}

#[test]
fn check_variants_roundtrip_json() {
    let spec: VerifySpec = serde_json::from_str(
        r#"{
            "command": "cargo test --quiet",
            "timeout_secs": 240,
            "checks": [
                { "type": "file_exists", "path": "src/lib.rs" },
                { "type": "crlf_only", "path": "src/formatter.rs" }
            ]
        }"#,
    )
    .expect("verify spec parses");
    assert_eq!(spec.command.as_deref(), Some("cargo test --quiet"));
    assert_eq!(spec.timeout_secs, Some(240));
    assert_eq!(spec.checks.len(), 2);
    assert_eq!(spec.checks[0].path(), "src/lib.rs");
    assert!(matches!(spec.checks[0], Check::FileExists { .. }));
    assert!(matches!(spec.checks[1], Check::CrlfOnly { .. }));

    let encoded = serde_json::to_string(&spec).expect("verify spec serialises");
    let decoded: VerifySpec = serde_json::from_str(&encoded).expect("roundtrip parses");
    assert_eq!(decoded, spec);
}

#[test]
fn copy_dir_all_preserves_exact_bytes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("src");
    let dst = temp.path().join("dst");
    fs::create_dir_all(src.join("nested")).expect("mkdir");
    let crlf = b"alpha\r\nbeta\r\n";
    let binary = [0xFFu8, 0xFE, 0x00, 0x41];
    fs::write(src.join("crlf.txt"), crlf).expect("write crlf");
    fs::write(src.join("nested").join("binary.bin"), binary).expect("write binary");

    copy_dir_all(&src, &dst).expect("copy succeeds");

    assert_eq!(fs::read(dst.join("crlf.txt")).expect("read crlf"), crlf);
    assert_eq!(
        fs::read(dst.join("nested").join("binary.bin")).expect("read binary"),
        binary
    );
}

#[test]
fn inject_hidden_tests_copies_tree() {
    let temp = tempfile::tempdir().expect("tempdir");
    let task_root = temp.path().join("task");
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(task_root.join("hidden_tests").join("tests")).expect("mkdir hidden");
    fs::write(
        task_root.join("hidden_tests").join("tests").join("a.rs"),
        "// a\n",
    )
    .expect("write a");
    fs::write(
        task_root.join("hidden_tests").join("tests").join("b.rs"),
        "// b\n",
    )
    .expect("write b");
    fs::create_dir_all(&workspace).expect("mkdir workspace");
    fs::write(workspace.join("keep.txt"), "keep").expect("write keep");

    let copied = inject_hidden_tests(&task_root, &workspace).expect("injection succeeds");

    assert_eq!(copied, 2, "both hidden test files must be copied");
    assert!(workspace.join("tests").join("a.rs").is_file());
    assert!(workspace.join("tests").join("b.rs").is_file());
    assert!(
        workspace.join("keep.txt").is_file(),
        "existing files survive"
    );

    let no_hidden = temp.path().join("bare");
    fs::create_dir_all(&no_hidden).expect("mkdir bare");
    assert_eq!(
        inject_hidden_tests(&no_hidden, &workspace).expect("missing hidden dir is fine"),
        0
    );
}

#[test]
fn crlf_check_accepts_task_09_source_and_rejects_lf() {
    let set = load_suite();
    let task = set
        .tasks
        .iter()
        .find(|task| task.spec.id == "09_win_crlf_preserve")
        .expect("task 09 is present");
    crlf_check(&task.project_dir().join("src").join("formatter.rs"))
        .expect("task 09 source is stored as pure CRLF");

    let temp = tempfile::tempdir().expect("tempdir");
    let lf = temp.path().join("lf.rs");
    fs::write(&lf, "fn main() {\n    println!(\"lf\");\n}\n").expect("write lf");
    let err = crlf_check(&lf).expect_err("bare LF must be rejected");
    assert!(
        err.contains("no CRLF") || err.contains("bare LF"),
        "unexpected: {err}"
    );

    let mixed = temp.path().join("mixed.rs");
    fs::write(&mixed, b"one\r\ntwo\nthree\r\n").expect("write mixed");
    let err = crlf_check(&mixed).expect_err("mixed endings must be rejected");
    assert!(err.contains("bare LF"), "unexpected: {err}");
}

#[test]
fn declarative_checks_run_against_workspace() {
    let temp = tempfile::tempdir().expect("tempdir");
    fs::write(temp.path().join("present.txt"), b"a\r\nb\r\n").expect("write");
    let checks = vec![
        Check::FileExists {
            path: "present.txt".to_string(),
        },
        Check::FileExists {
            path: "missing.txt".to_string(),
        },
        Check::CrlfOnly {
            path: "present.txt".to_string(),
        },
        Check::CrlfOnly {
            path: "../escape.txt".to_string(),
        },
    ];

    let outcomes = run_checks(temp.path(), &checks);

    assert_eq!(outcomes.len(), 4);
    assert!(outcomes[0].ok);
    assert!(!outcomes[1].ok);
    assert!(outcomes[1].detail.is_some());
    assert!(outcomes[2].ok);
    assert!(!outcomes[3].ok, "escaping paths must never pass a check");
}

#[test]
fn summarize_failure_extracts_root_cause() {
    let compile = "   Compiling eval_task_07 v0.1.0\nerror[E0004]: non-exhaustive patterns: `2_u8..=u8::MAX` not covered\n  --> src/lib.rs:3:11\n";
    let summary = summarize_failure(compile);
    assert!(summary.contains("E0004"), "got {summary}");
    assert!(summary.len() <= 300);

    let panics = "running 3 tests\ntest format::bytes ... FAILED\nthread 'bytes_respect_unit_boundaries' panicked at tests/format.rs:15:5:\nassertion `left == right` failed\n";
    let summary = summarize_failure(panics);
    assert!(
        summary.contains("panicked at") || summary.contains("FAILED"),
        "got {summary}"
    );
    assert_eq!(summarize_failure(""), "no diagnostic output");
}

#[test]
fn baseline_verification_fails_for_unsolved_task() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let set = load_suite();
    let task = set
        .tasks
        .iter()
        .find(|task| task.spec.id == "07_selfheal_compile_errors")
        .expect("task 07 is present")
        .clone();

    runtime.block_on(async {
        let isolated = isolate_project(&task.project_dir()).expect("project isolation");
        // The pristine copy must not pass verification: the task is unsolved.
        assert!(
            !isolated
                .path()
                .join("tests")
                .join("eval_hidden.rs")
                .exists(),
            "the visible project must not ship the hidden tests"
        );
        let outcome = verify_task(&task, isolated.path(), Duration::from_secs(180)).await;
        assert!(!outcome.passed, "unsolved baseline must fail verification");
        assert!(!outcome.command_ok, "compile errors must fail the command");
        assert!(outcome.failure_reason.is_some());
        assert!(
            outcome
                .failure_reason
                .as_deref()
                .unwrap_or_default()
                .contains("error"),
            "failure reason should quote the compiler: {:?}",
            outcome.failure_reason
        );
        // Hidden tests were injected into the throw-away copy only.
        assert!(
            isolated
                .path()
                .join("tests")
                .join("eval_hidden.rs")
                .is_file()
        );
        assert!(
            !task
                .project_dir()
                .join("tests")
                .join("eval_hidden.rs")
                .exists()
        );
    });
}

#[test]
fn cli_parses_flags_and_rejects_unknown() {
    let args = parse_args([
        "--filter".to_string(),
        "self_heal".to_string(),
        "--max-steps=5".to_string(),
        "--out".to_string(),
        "report.json".to_string(),
        "--timeout".to_string(),
        "42".to_string(),
        "--tasks-dir".to_string(),
        "evals/tasks".to_string(),
        "--list".to_string(),
    ])
    .expect("valid flags parse");

    assert_eq!(args.filter.as_deref(), Some("self_heal"));
    assert_eq!(args.max_steps, 5);
    assert_eq!(args.out.as_deref(), Some(Path::new("report.json")));
    assert_eq!(args.timeout, Duration::from_secs(42));
    assert_eq!(args.tasks_dir.as_deref(), Some(Path::new("evals/tasks")));
    assert!(args.list);
    assert!(!args.help);

    assert_eq!(
        parse_args(Vec::<String>::new())
            .expect("empty args")
            .max_steps,
        20
    );
    assert!(parse_args(["--bogus".to_string()]).is_err());
    assert!(parse_args(["--timeout".to_string(), "zero".to_string()]).is_err());
    assert!(parse_args(["--filter".to_string()]).is_err());
    assert!(help_text().contains("--tasks-dir"));
    assert!(help_text().contains("--list"));
}

#[test]
fn mock_provider_run_records_task_outcome() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let set = load_suite();
    let task = set
        .tasks
        .iter()
        .find(|task| task.spec.id == "01_bugfix_range_merge")
        .expect("task 01 is present")
        .clone();

    let options = RunOptions {
        max_steps: 3,
        timeout: Duration::from_secs(180),
        model: "mock".to_string(),
        verify_timeout: Duration::from_secs(180),
    };

    let result = runtime
        .block_on(async {
            run_task_with_provider(&task, Arc::new(ScriptedProvider), &options).await
        })
        .expect("mock run completes");

    assert_eq!(result.id, task.spec.id);
    assert_eq!(result.weight, task.spec.weight);
    assert!(result.turn_completed, "mock provider must finish its turn");
    assert!(
        result.steps >= 1,
        "a completed turn reports at least one step"
    );
    assert_eq!(
        result.total_tool_calls, 0,
        "the scripted provider calls no tools"
    );
    assert_eq!(result.prompt_tokens, 7);
    assert_eq!(result.completion_tokens, 3);
    assert!(!result.timed_out);
    assert!(
        result.verify_output.is_some(),
        "verification always records command output"
    );
    // A text-only agent cannot solve the bug, so verification must fail honestly.
    assert!(!result.passed);
    assert!(result.failure_reason.is_some());
    assert_eq!(result.score, 0);
}

#[test]
fn report_scores_and_writes_outputs() {
    let report = EvalReport::from_results(
        "mock-model",
        20,
        vec![sample_result("f1", true), sample_result("f2", false)],
    );

    assert_eq!(report.passed, 1);
    assert_eq!(report.total, 2);
    assert!((report.total_score - 50.0).abs() < f64::EPSILON);
    assert!((report.pass_rate - 50.0).abs() < f64::EPSILON);
    assert_eq!(report.average_steps(), 2.0);
    assert_eq!(report.token_totals(), (20, 10, 30));
    assert_eq!(report.edit_success_rate(), Some(1.0));

    let failures = report.failure_summaries();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].0, "f2");
    assert!(failures[0].1.contains("cargo test failed"));

    let terminal = report.render_terminal();
    assert!(terminal.contains("Quench Eval"));
    assert!(terminal.contains("50.00"));
    let markdown = report.render_markdown();
    assert!(markdown.contains("# Quench Eval Report"));
    assert!(markdown.contains("| f1 |"));

    let temp = tempfile::tempdir().expect("tempdir");
    let target = temp.path().join("report.json");
    let (json_path, md_path) = output_paths(&target);
    assert_eq!(md_path, temp.path().join("report.md"));
    let (written_json, written_md) = report.write_outputs(&target).expect("outputs written");
    assert_eq!(written_json, json_path);
    assert_eq!(written_md, md_path);
    assert!(written_json.is_file());
    assert!(written_md.is_file());
    let json = fs::read_to_string(&written_json).expect("read json");
    assert!(json.contains("\"total_score\""));
    assert!(json.contains("\"outcomes\""));
}

#[test]
fn isolate_project_keeps_source_untouched() {
    let set = load_suite();
    let task: &Task = set
        .tasks
        .iter()
        .find(|task| task.spec.id == "03_refactor_multi_file_sig")
        .expect("task 03 is present");
    let source_manifest = fs::read_to_string(task.project_dir().join("Cargo.toml")).expect("read");

    {
        let isolated = isolate_project(&task.project_dir()).expect("isolation");
        let copied = isolated.path().join("Cargo.toml");
        assert!(copied.is_file());
        fs::write(&copied, "tampered").expect("tamper copy");
        assert_eq!(fs::read_to_string(&copied).expect("read copy"), "tampered");
        assert_ne!(copied, task.project_dir().join("Cargo.toml"));
    }

    assert_eq!(
        fs::read_to_string(task.project_dir().join("Cargo.toml")).expect("read again"),
        source_manifest,
        "the task project must stay pristine"
    );
    assert!(default_tasks_dir().join("01_bugfix_range_merge").is_dir());
}

#[test]
fn both_baseline_witnesses_fail_verification_on_pristine_projects() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let set = load_suite();

    for task_id in ["01_bugfix_range_merge", "07_selfheal_compile_errors"] {
        let task = set
            .tasks
            .iter()
            .find(|task| task.spec.id == task_id)
            .unwrap_or_else(|| panic!("{task_id} is present"))
            .clone();
        let before = dir_snapshot(&task.project_dir());
        let isolated = isolate_project(&task.project_dir()).expect("project isolation");
        let outcome = runtime.block_on(verify_task(
            &task,
            isolated.path(),
            Duration::from_secs(180),
        ));
        assert!(
            !outcome.passed,
            "{task_id} must fail before any edit is made"
        );
        assert!(!outcome.command_ok, "{task_id} baseline command must fail");
        assert!(outcome.failure_reason.is_some());
        let after = dir_snapshot(&task.project_dir());
        assert_eq!(
            before, after,
            "{task_id} template bytes must stay untouched by verification"
        );
    }
}

#[test]
fn task_timeout_cancels_the_turn_without_hanging() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let set = load_suite();
    let task = set
        .tasks
        .iter()
        .find(|task| task.spec.id == "01_bugfix_range_merge")
        .expect("task 01 is present")
        .clone();
    let options = RunOptions {
        max_steps: 3,
        timeout: Duration::from_secs(1),
        model: "mock".to_string(),
        verify_timeout: Duration::from_secs(180),
    };

    let started = std::time::Instant::now();
    let result = runtime
        .block_on(run_task_with_provider(
            &task,
            Arc::new(HangingProvider),
            &options,
        ))
        .expect("the runner must return after a timeout");
    let elapsed = started.elapsed();

    assert!(result.timed_out, "the runner must report a timeout");
    assert!(!result.turn_completed);
    assert!(!result.passed);
    assert!(
        result
            .failure_reason
            .as_deref()
            .unwrap_or_default()
            .contains("timed out"),
        "got {:?}",
        result.failure_reason
    );
    assert!(
        elapsed < Duration::from_secs(20),
        "timeout handling took {elapsed:?}"
    );
}

#[test]
fn approvals_are_auto_granted_inside_the_isolated_copy() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let set = load_suite();
    let task = set
        .tasks
        .iter()
        .find(|task| task.spec.id == "01_bugfix_range_merge")
        .expect("task 01 is present")
        .clone();
    let options = RunOptions {
        max_steps: 3,
        timeout: Duration::from_secs(180),
        model: "mock".to_string(),
        verify_timeout: Duration::from_secs(180),
    };

    let result = runtime
        .block_on(run_task_with_provider(
            &task,
            Arc::new(ToolCallProvider::default()),
            &options,
        ))
        .expect("mock run completes");

    assert_eq!(
        result.total_tool_calls, 1,
        "the provider requests exactly one tool call"
    );
    let call = result
        .tool_calls
        .first()
        .expect("one tool call is recorded");
    assert_eq!(call.tool_name, "write_file");
    assert_eq!(
        call.is_error,
        Some(false),
        "auto-approval must let the write succeed: {call:?}"
    );
    assert!(
        result.turn_completed,
        "the runtime must finish the second round"
    );
    assert!(
        !task.project_dir().join("auto_approved.txt").exists(),
        "the approved write must land in the temp copy only"
    );
}

#[test]
fn report_aggregates_edit_stats_and_reports_unknown_rates() {
    let mut messy = sample_result("e1", false);
    messy.edit_file_calls = 3;
    messy.edit_file_failures = 1;
    let mut clean = sample_result("e2", true);
    clean.edit_file_calls = 1;
    clean.edit_file_failures = 0;

    let report = EvalReport::from_results("mock", 20, vec![messy, clean]);
    assert_eq!(report.edit_success_rate(), Some(0.75));
    assert_eq!(report.token_totals(), (20, 10, 30));
    assert_eq!(report.average_steps(), 2.0);
    assert_eq!(report.failure_summaries().len(), 1);

    let empty = EvalReport::from_results("mock", 20, Vec::new());
    assert_eq!(empty.edit_success_rate(), None);
    assert_eq!(empty.total_score, 0.0);
    assert_eq!(empty.pass_rate, 0.0);
    assert_eq!(empty.average_steps(), 0.0);
    assert!(empty.failure_summaries().is_empty());
}
