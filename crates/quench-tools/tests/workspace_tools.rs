//! Black-box tests for the workspace sandbox and the builtin tools.
//!
//! These tests only use the public API of `quench-tools`: they build a real
//! temporary workspace on disk, resolve paths through `WorkspaceRoot`, and drive
//! the tools through the exact `prepare` -> approval -> `execute` protocol that
//! the agent runtime uses.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quench_tools::{
    DiffPreview, StagedWrite, Tool, ToolContext, ToolError, ToolOutput, ToolPreparation,
    WorkspaceRoot, builtin_registry,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

fn workspace_of(temp: &TempDir) -> WorkspaceRoot {
    WorkspaceRoot::new(temp.path()).expect("workspace root should be accepted")
}

fn context(workspace: &WorkspaceRoot) -> ToolContext {
    ToolContext {
        call_id: "call_test".to_string(),
        workspace: workspace.clone(),
        cancel: CancellationToken::new(),
        output_tx: None,
    }
}

fn tool(name: &str) -> Arc<dyn Tool> {
    builtin_registry()
        .get(name)
        .unwrap_or_else(|| panic!("builtin tool `{name}` should be registered"))
}

fn diff_preview(preparation: &ToolPreparation) -> &DiffPreview {
    match preparation {
        ToolPreparation::NeedsDiffApproval { preview, .. } => preview,
        other => panic!("expected a diff approval, got {other:?}"),
    }
}

fn staged_write(preparation: &ToolPreparation) -> &StagedWrite {
    match preparation {
        ToolPreparation::NeedsDiffApproval { staged, .. } => staged,
        other => panic!("expected a diff approval, got {other:?}"),
    }
}

fn create_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, link)
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
}

fn sleep_command(seconds: u32) -> String {
    #[cfg(windows)]
    {
        format!("Start-Sleep -Seconds {seconds}")
    }
    #[cfg(not(windows))]
    {
        format!("sleep {seconds}")
    }
}

fn echo_command(text: &str) -> String {
    #[cfg(windows)]
    {
        format!("Write-Output '{text}'")
    }
    #[cfg(not(windows))]
    {
        format!("echo '{text}'")
    }
}

// ---------------------------------------------------------------------------
// Path sandbox
// ---------------------------------------------------------------------------

#[test]
fn sandbox_allows_relative_and_nested_paths() {
    let temp = TempDir::new().expect("temp dir");
    std::fs::create_dir_all(temp.path().join("src/deep")).expect("mkdir");
    std::fs::write(temp.path().join("src/deep/main.rs"), "fn main() {}\n").expect("write");
    let workspace = workspace_of(&temp);

    let existing = workspace
        .resolve_existing(Path::new("src/deep/main.rs"))
        .expect("relative path inside the root must resolve");
    assert!(existing.starts_with(workspace.root()));
    assert_eq!(workspace.display_path(&existing), "src/deep/main.rs");

    let nested_new = workspace
        .resolve_for_write(Path::new("src/deep/brand/new_file.rs"))
        .expect("new nested file must resolve");
    assert!(nested_new.starts_with(workspace.root()));
    assert!(
        !nested_new.exists(),
        "resolve_for_write must not create files"
    );
}

#[test]
fn sandbox_rejects_parent_and_absolute_escapes() {
    let temp = TempDir::new().expect("temp dir");
    let outside_dir = temp.path().parent().expect("parent").to_path_buf();
    let outside_file = outside_dir.join("quench_escape_probe.txt");
    std::fs::write(&outside_file, "outside\n").expect("write outside file");
    let workspace = workspace_of(&temp);

    let traversal = workspace.resolve_existing(Path::new("../quench_escape_probe.txt"));
    assert!(
        matches!(traversal, Err(ToolError::PathEscape { .. })),
        "`../` escapes must be rejected, got {traversal:?}"
    );

    let absolute = workspace.resolve_existing(&outside_file);
    assert!(
        matches!(absolute, Err(ToolError::PathEscape { .. })),
        "absolute paths outside the root must be rejected, got {absolute:?}"
    );

    let new_escape = workspace.resolve_for_write(Path::new("../quench_new_escape.txt"));
    assert!(
        matches!(new_escape, Err(ToolError::PathEscape { .. })),
        "new files outside the root must be rejected, got {new_escape:?}"
    );

    let nested_traversal = workspace.resolve_for_write(Path::new("src/../../quench_nested.txt"));
    assert!(
        matches!(nested_traversal, Err(ToolError::PathEscape { .. })),
        "nested traversal must be rejected, got {nested_traversal:?}"
    );

    let nul = workspace.resolve_existing(Path::new("bad\0name.txt"));
    assert!(
        matches!(nul, Err(ToolError::InvalidInput(_))),
        "paths containing NUL must be rejected, got {nul:?}"
    );
}

#[test]
fn sandbox_rejects_symlink_escape_when_symlinks_are_available() {
    let temp = TempDir::new().expect("temp dir");
    let outside = TempDir::new().expect("outside dir");
    let secret = outside.path().join("secret.txt");
    std::fs::write(&secret, "top secret\n").expect("write secret");
    let link = temp.path().join("escape_link.txt");

    if create_symlink(&secret, &link).is_err() {
        // Creating symlinks needs privileges on some systems; the traversal and
        // absolute-path tests above still pin the containment rule.
        eprintln!("skipping symlink check: this environment cannot create symlinks");
        return;
    }

    let workspace = workspace_of(&temp);
    let resolved = workspace.resolve_existing(Path::new("escape_link.txt"));
    assert!(
        matches!(resolved, Err(ToolError::PathEscape { .. })),
        "symlinks pointing outside the root must be rejected, got {resolved:?}"
    );
}

// ---------------------------------------------------------------------------
// edit_file
// ---------------------------------------------------------------------------

#[tokio::test]
async fn edit_file_previews_then_writes_and_never_writes_during_prepare() {
    let temp = TempDir::new().expect("temp dir");
    let file = temp.path().join("hello.txt");
    std::fs::write(&file, "alpha\nbeta\ngamma\n").expect("seed");
    let workspace = workspace_of(&temp);
    let ctx = context(&workspace);
    let edit = tool("edit_file");

    let input = json!({
        "path": "hello.txt",
        "old_string": "beta\n",
        "new_string": "BETA\n",
    });
    let preparation = edit.prepare(&input, &ctx).await.expect("prepare");
    let preview = diff_preview(&preparation).clone();
    assert_eq!(preview.display_path, "hello.txt");
    assert_eq!(preview.additions, 1);
    assert_eq!(preview.deletions, 1);
    assert!(
        preview.unified_diff.contains("-beta"),
        "diff: {}",
        preview.unified_diff
    );
    assert!(
        preview.unified_diff.contains("+BETA"),
        "diff: {}",
        preview.unified_diff
    );
    assert!(
        preview.base_sha256.is_some(),
        "editing must record the base hash"
    );
    assert_eq!(
        std::fs::read_to_string(&file).expect("read"),
        "alpha\nbeta\ngamma\n",
        "prepare must never touch the file on disk"
    );

    let output = edit
        .execute(input, preparation, &ctx)
        .await
        .expect("execute");
    assert!(!output.is_error);
    assert_eq!(
        std::fs::read_to_string(&file).expect("read"),
        "alpha\nBETA\ngamma\n"
    );
}

#[tokio::test]
async fn edit_file_matches_lf_input_on_crlf_file_and_preserves_crlf() {
    let temp = TempDir::new().expect("temp dir");
    let file = temp.path().join("crlf.rs");
    let original = "fn main() {\r\n    old();\r\n}\r\n";
    std::fs::write(&file, original).expect("seed crlf file");
    let workspace = workspace_of(&temp);
    let ctx = context(&workspace);
    let edit = tool("edit_file");

    let input = json!({
        "path": "crlf.rs",
        "old_string": "    old();\n",
        "new_string": "    new();\n",
    });
    let preparation = edit
        .prepare(&input, &ctx)
        .await
        .expect("prepare on CRLF file");
    let preview = diff_preview(&preparation);
    assert!(
        preview.unified_diff.contains("+    new();"),
        "diff: {}",
        preview.unified_diff
    );

    edit.execute(input, preparation, &ctx)
        .await
        .expect("execute");
    let updated = std::fs::read_to_string(&file).expect("read");
    assert_eq!(updated, "fn main() {\r\n    new();\r\n}\r\n");
    let without_crlf = updated.replace("\r\n", "");
    assert!(
        !without_crlf.contains('\n'),
        "the rewritten file must keep CRLF line endings: {updated:?}"
    );
}

#[tokio::test]
async fn edit_file_rejects_missing_and_ambiguous_matches() {
    let temp = TempDir::new().expect("temp dir");
    let file = temp.path().join("dup.txt");
    std::fs::write(&file, "needle\nhay\nneedle\nhay\nneedle\n").expect("seed");
    let workspace = workspace_of(&temp);
    let ctx = context(&workspace);
    let edit = tool("edit_file");

    let missing = edit
        .prepare(
            &json!({"path": "dup.txt", "old_string": "absent", "new_string": "x"}),
            &ctx,
        )
        .await;
    assert!(
        matches!(missing, Err(ToolError::NoMatch { .. })),
        "got {missing:?}"
    );

    let ambiguous = edit
        .prepare(
            &json!({"path": "dup.txt", "old_string": "needle", "new_string": "x"}),
            &ctx,
        )
        .await;
    match ambiguous {
        Err(ToolError::AmbiguousMatch { count, .. }) => assert_eq!(count, 3),
        other => panic!("expected an ambiguous-match error, got {other:?}"),
    }

    let replace_all = edit
        .prepare(
            &json!({
                "path": "dup.txt",
                "old_string": "needle",
                "new_string": "pin",
                "replace_all": true,
            }),
            &ctx,
        )
        .await
        .expect("replace_all should be accepted");
    assert_eq!(diff_preview(&replace_all).additions, 3);
    edit.execute(Value::Null, replace_all, &ctx)
        .await
        .expect("execute replace_all");
    assert_eq!(
        std::fs::read_to_string(&file).expect("read"),
        "pin\nhay\npin\nhay\npin\n"
    );
}

#[tokio::test]
async fn edit_file_refuses_to_overwrite_a_file_changed_after_approval() {
    let temp = TempDir::new().expect("temp dir");
    let file = temp.path().join("race.txt");
    std::fs::write(&file, "one\ntwo\n").expect("seed");
    let workspace = workspace_of(&temp);
    let ctx = context(&workspace);
    let edit = tool("edit_file");

    let input = json!({"path": "race.txt", "old_string": "two", "new_string": "TWO"});
    let preparation = edit.prepare(&input, &ctx).await.expect("prepare");

    // An external editor rewrites the file while the approval is pending.
    std::fs::write(&file, "one\nchanged outside\n").expect("external write");

    let result = edit.execute(input, preparation, &ctx).await;
    assert!(
        matches!(result, Err(ToolError::Conflict { .. })),
        "TOCTOU protection must reject the stale stage, got {result:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&file).expect("read"),
        "one\nchanged outside\n",
        "the external content must survive"
    );
}

// ---------------------------------------------------------------------------
// write_file
// ---------------------------------------------------------------------------

#[tokio::test]
async fn write_file_stages_a_nested_new_file_then_creates_it() {
    let temp = TempDir::new().expect("temp dir");
    let workspace = workspace_of(&temp);
    let ctx = context(&workspace);
    let writer = tool("write_file");
    let target = temp.path().join("deep/nested/brand_new.txt");

    let input = json!({"path": "deep/nested/brand_new.txt", "content": "hello\nworld\n"});
    let preparation = writer.prepare(&input, &ctx).await.expect("prepare");
    let preview = diff_preview(&preparation);
    assert!(preview.base_sha256.is_none(), "new files have no base hash");
    assert!(preview.additions >= 2);
    assert!(preview.unified_diff.contains("+hello"));
    assert!(!target.exists(), "prepare must not create the file");
    assert!(
        !temp.path().join("deep").exists(),
        "prepare must not create parent directories"
    );

    let staged = staged_write(&preparation);
    assert!(staged.create_parents, "new files must create their parents");
    assert!(
        staged
            .target_path
            .ends_with(Path::new("deep/nested/brand_new.txt")),
        "staged path: {}",
        staged.target_path.display()
    );

    let output = writer
        .execute(input, preparation, &ctx)
        .await
        .expect("execute");
    assert!(!output.is_error);
    assert_eq!(
        std::fs::read_to_string(&target).expect("read"),
        "hello\nworld\n"
    );
}

#[tokio::test]
async fn write_file_rejects_paths_outside_the_workspace() {
    let temp = TempDir::new().expect("temp dir");
    let workspace = workspace_of(&temp);
    let ctx = context(&workspace);
    let writer = tool("write_file");

    let traversal = writer
        .prepare(&json!({"path": "../escape.txt", "content": "nope"}), &ctx)
        .await;
    assert!(
        matches!(traversal, Err(ToolError::PathEscape { .. })),
        "got {traversal:?}"
    );

    let outside: PathBuf = temp
        .path()
        .parent()
        .expect("parent")
        .join("absolute_escape.txt");
    let absolute = writer
        .prepare(
            &json!({"path": outside.to_string_lossy(), "content": "nope"}),
            &ctx,
        )
        .await;
    assert!(
        matches!(absolute, Err(ToolError::PathEscape { .. })),
        "got {absolute:?}"
    );
    assert!(!outside.exists());
}

// ---------------------------------------------------------------------------
// grep_search
// ---------------------------------------------------------------------------

#[tokio::test]
async fn grep_search_honors_gitignore_and_reports_truncation() {
    let temp = TempDir::new().expect("temp dir");
    std::fs::write(
        temp.path().join(".gitignore"),
        "ignored.txt\nignored_dir/\n",
    )
    .expect("gitignore");
    std::fs::write(temp.path().join("kept.txt"), "first needle here\n").expect("kept");
    std::fs::write(temp.path().join("ignored.txt"), "second needle here\n").expect("ignored");
    std::fs::create_dir_all(temp.path().join("ignored_dir")).expect("dir");
    std::fs::write(
        temp.path().join("ignored_dir/nested.txt"),
        "third needle here\n",
    )
    .expect("nested");
    let workspace = workspace_of(&temp);
    let ctx = context(&workspace);
    let grep = tool("grep_search");

    let preparation = grep
        .prepare(&json!({"pattern": "needle"}), &ctx)
        .await
        .expect("prepare");
    assert!(
        matches!(preparation, ToolPreparation::Ready),
        "grep needs no approval"
    );

    let output = grep
        .execute(json!({"pattern": "needle"}), preparation, &ctx)
        .await
        .expect("execute");
    assert!(!output.is_error);
    assert!(
        output.content.contains("kept.txt"),
        "hit list should include kept.txt: {}",
        output.content
    );
    assert!(
        !output.content.contains("ignored.txt"),
        ".gitignore'd files must be skipped: {}",
        output.content
    );
    assert!(
        !output.content.contains("ignored_dir"),
        ".gitignore'd directories must be skipped: {}",
        output.content
    );

    let many: String = (1..=250).map(|i| format!("needle {i}\n")).collect();
    std::fs::write(temp.path().join("many.txt"), many).expect("many");
    let preparation = grep
        .prepare(&json!({"pattern": "needle"}), &ctx)
        .await
        .expect("prepare");
    let output = grep
        .execute(json!({"pattern": "needle"}), preparation, &ctx)
        .await
        .expect("execute");
    assert!(
        output.content.contains("[truncated"),
        "the hit cap must be announced: {}",
        output.content
    );
}

// ---------------------------------------------------------------------------
// read_file
// ---------------------------------------------------------------------------

#[tokio::test]
async fn read_file_supports_ranges_and_announces_truncation() {
    let temp = TempDir::new().expect("temp dir");
    let lines: String = (1..=600).map(|i| format!("line {i}\n")).collect();
    std::fs::write(temp.path().join("big.txt"), lines).expect("seed");
    let workspace = workspace_of(&temp);
    let ctx = context(&workspace);
    let reader = tool("read_file");

    let preparation = reader
        .prepare(
            &json!({"path": "big.txt", "start_line": 2, "end_line": 4}),
            &ctx,
        )
        .await
        .expect("prepare");
    let output = reader
        .execute(
            json!({"path": "big.txt", "start_line": 2, "end_line": 4}),
            preparation,
            &ctx,
        )
        .await
        .expect("execute");
    assert_eq!(
        output.content.lines().collect::<Vec<_>>(),
        vec!["line 2", "line 3", "line 4"],
        "only the requested 1-based range must be returned"
    );
    let metadata = output.metadata.expect("metadata");
    assert_eq!(metadata["total_lines"], 600);

    let preparation = reader
        .prepare(&json!({"path": "big.txt"}), &ctx)
        .await
        .expect("prepare");
    let output = reader
        .execute(json!({"path": "big.txt"}), preparation, &ctx)
        .await
        .expect("execute");
    assert!(
        output.content.contains("[truncated"),
        "content cap note missing"
    );
}

#[tokio::test]
async fn read_file_byte_cap_reports_actual_partial_line_and_late_range() {
    let temp = TempDir::new().expect("temp dir");
    // A giant multibyte line spans both the raw read chunks and the byte cap.
    let fixture = format!(
        "header\r\n{}\r\nlast-diagnostic\r\n\r\n",
        "界".repeat(30_000)
    );
    std::fs::write(temp.path().join("wide.txt"), fixture).unwrap();
    let ctx = context(&workspace_of(&temp));
    let reader = tool("read_file");
    let input = json!({"path":"wide.txt","start_line":2,"end_line":4});
    let prep = reader.prepare(&input, &ctx).await.unwrap();
    let output = reader.execute(input, prep, &ctx).await.unwrap();
    assert!(!output.is_error);
    let metadata = output.metadata.as_ref().unwrap();
    assert_eq!(metadata["start_line"], 2);
    assert_eq!(metadata["end_line"], 2);
    assert_eq!(metadata["total_lines"], 4);
    assert_eq!(metadata["truncated"], true);
    assert_eq!(metadata["byte_truncated"], true);
    assert_eq!(metadata["last_line_partial"], true);
    assert!(metadata["next_start_line"].is_null());
    assert!(!output.content.contains("last-diagnostic"));
    let (payload, note) = output.content.split_once("\n[truncated:").unwrap();
    assert!(payload.len() <= 64 * 1024);
    assert!(payload.chars().all(|c| c == '界'));
    assert!(note.contains("lines 2-2") && note.contains("partial"));

    let input = json!({"path":"wide.txt","start_line":3,"end_line":4});
    let prep = reader.prepare(&input, &ctx).await.unwrap();
    let late = reader.execute(input, prep, &ctx).await.unwrap();
    assert_eq!(late.content, "last-diagnostic\n");
    let metadata = late.metadata.as_ref().unwrap();
    assert_eq!(metadata["start_line"], 3);
    assert_eq!(metadata["end_line"], 4);
    assert_eq!(metadata["truncated"], false);
}

#[tokio::test]
async fn read_file_exact_byte_boundary_does_not_claim_an_omitted_line() {
    let temp = TempDir::new().expect("temp dir");
    std::fs::write(
        temp.path().join("edge.txt"),
        format!("{}\nnext-line\n", "x".repeat(64 * 1024)),
    )
    .unwrap();
    let ctx = context(&workspace_of(&temp));
    let reader = tool("read_file");
    let input = json!({"path":"edge.txt"});
    let prep = reader.prepare(&input, &ctx).await.unwrap();
    let output = reader.execute(input, prep, &ctx).await.unwrap();
    let metadata = output.metadata.as_ref().unwrap();
    assert_eq!(metadata["start_line"], 1);
    assert_eq!(metadata["end_line"], 1);
    assert_eq!(metadata["last_line_partial"], false);
    assert_eq!(metadata["next_start_line"], 2);
    assert_eq!(metadata["byte_truncated"], true);
    assert!(!output.content.contains("next-line"));
}

#[tokio::test]
async fn read_file_rejects_reversed_ranges_even_for_empty_files() {
    let temp = TempDir::new().expect("temp dir");
    std::fs::write(temp.path().join("empty.txt"), b"").unwrap();
    let ctx = context(&workspace_of(&temp));
    let reader = tool("read_file");
    let input = json!({"path":"empty.txt","start_line":3,"end_line":2});
    let prep = reader.prepare(&input, &ctx).await.unwrap();
    assert!(matches!(
        reader.execute(input, prep, &ctx).await,
        Err(ToolError::InvalidInput(_))
    ));
}

// ---------------------------------------------------------------------------
// run_command
// ---------------------------------------------------------------------------

async fn run_command(ctx: &ToolContext, input: Value) -> Result<ToolOutput, ToolError> {
    let runner = tool("run_command");
    let preparation = runner.prepare(&input, ctx).await?;
    match &preparation {
        ToolPreparation::NeedsExecutionApproval { summary, .. } => {
            assert!(
                !summary.is_empty(),
                "execution summary must describe the command"
            );
        }
        other => panic!("run_command must ask for execution approval, got {other:?}"),
    }
    runner.execute(input, preparation, ctx).await
}

#[tokio::test]
async fn run_command_captures_output_including_non_ascii_text() {
    let temp = TempDir::new().expect("temp dir");
    let workspace = workspace_of(&temp);
    let ctx = context(&workspace);

    let output = run_command(&ctx, json!({"command": echo_command("hello from quench")}))
        .await
        .expect("execute");
    assert!(!output.is_error, "output: {}", output.content);
    assert!(
        output.content.contains("hello from quench"),
        "output: {}",
        output.content
    );

    let output = run_command(&ctx, json!({"command": echo_command("中文输出测试 ✓")}))
        .await
        .expect("execute");
    assert!(
        output.content.contains("中文输出测试"),
        "non-ASCII output must survive decoding: {}",
        output.content
    );
}

#[cfg(windows)]
#[tokio::test]
async fn run_command_tolerates_invalid_utf8_bytes() {
    let temp = TempDir::new().expect("temp dir");
    let workspace = workspace_of(&temp);
    let ctx = context(&workspace);

    // Writes raw bytes 0xFF 0xFE 'A' to stdout, which is not valid UTF-8.
    let script = "[Console]::Out.Flush(); \
                  $out = [Console]::OpenStandardOutput(); \
                  $bytes = [byte[]](0xFF, 0xFE, 0x41); \
                  $out.Write($bytes, 0, 3); $out.Flush();";
    let output = run_command(&ctx, json!({"command": script}))
        .await
        .expect("invalid UTF-8 must not abort the command");
    assert!(
        output.content.contains('A'),
        "valid bytes must survive lossy decoding: {}",
        output.content
    );
}

#[cfg(not(windows))]
#[tokio::test]
async fn run_command_tolerates_invalid_utf8_bytes() {
    let temp = TempDir::new().expect("temp dir");
    let workspace = workspace_of(&temp);
    let ctx = context(&workspace);

    let output = run_command(&ctx, json!({"command": "printf '\\377\\376A'"}))
        .await
        .expect("invalid UTF-8 must not abort the command");
    assert!(
        output.content.contains('A'),
        "valid bytes must survive lossy decoding: {}",
        output.content
    );
}

#[tokio::test]
async fn run_command_combined_budget_preserves_both_stream_ends_and_exit_status() {
    let temp = TempDir::new().expect("temp dir");
    let ctx = context(&workspace_of(&temp));
    #[cfg(windows)]
    let command = "[Console]::Write('OUT-BEGIN'); [Console]::Write(('x' * 40000)); [Console]::Write('OUT-END'); [Console]::Error.Write('ERR-BEGIN'); [Console]::Error.Write(('y' * 40000)); [Console]::Error.Write('ERR-END'); exit 7";
    #[cfg(not(windows))]
    let command = "printf OUT-BEGIN; printf '%040000d' 0; printf OUT-END; printf ERR-BEGIN >&2; printf '%040000d' 0 >&2; printf ERR-END >&2; exit 7";
    let output = run_command(&ctx, json!({"command":command})).await.unwrap();
    let meta = output.metadata.as_ref().unwrap();
    assert!(output.is_error);
    assert_eq!(meta["exit_code"], 7);
    assert_eq!(meta["success"], false);
    assert_eq!(meta["truncated"], true);
    assert_eq!(meta["stdout_truncated"], true);
    assert_eq!(meta["stderr_truncated"], true);
    assert!(meta["stdout_bytes"].as_u64().unwrap() > 40_000);
    assert!(meta["stderr_bytes"].as_u64().unwrap() > 40_000);
    for marker in [
        "OUT-BEGIN",
        "OUT-END",
        "ERR-BEGIN",
        "ERR-END",
        "[exit status: 7]",
    ] {
        assert!(output.content.contains(marker), "missing {marker}");
    }
    let payload = output.content.split_once("\n[truncated:").unwrap().0;
    assert!(payload.len() <= 64 * 1024, "combined output is too large");
}

#[tokio::test]
async fn run_command_retains_late_diagnostic_from_large_stderr() {
    let temp = TempDir::new().expect("temp dir");
    let ctx = context(&workspace_of(&temp));
    #[cfg(windows)]
    let command = "[Console]::Write('short-stdout'); [Console]::Error.Write('log-start'); [Console]::Error.Write(('y' * 160000)); [Console]::Error.Write('critical-final-diagnostic'); exit 3";
    #[cfg(not(windows))]
    let command = "printf short-stdout; printf log-start >&2; printf '%0160000d' 0 >&2; printf critical-final-diagnostic >&2; exit 3";
    let output = run_command(&ctx, json!({"command":command})).await.unwrap();
    let meta = output.metadata.as_ref().unwrap();
    assert_eq!(meta["exit_code"], 3);
    assert_eq!(meta["stdout_truncated"], false);
    assert_eq!(meta["stderr_truncated"], true);
    assert!(meta["stderr_bytes"].as_u64().unwrap() > 160_000);
    assert!(output.content.contains("short-stdout"));
    assert!(output.content.contains("log-start"));
    assert!(output.content.contains("critical-final-diagnostic"));
    assert!(output.content.contains("[exit status: 3]"));
    assert!(output.content.split_once("\n[truncated:").unwrap().0.len() <= 64 * 1024);
}

#[tokio::test]
async fn run_command_kills_the_process_when_the_timeout_elapses() {
    let temp = TempDir::new().expect("temp dir");
    let workspace = workspace_of(&temp);
    let ctx = context(&workspace);

    let started = Instant::now();
    let result = run_command(
        &ctx,
        json!({"command": sleep_command(5), "timeout_ms": 400}),
    )
    .await;
    match result {
        Err(ToolError::Execution(message)) => {
            assert!(message.contains("timed out"), "message: {message}");
        }
        other => panic!("expected a timeout error, got {other:?}"),
    }
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "the timeout must fire promptly, took {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn run_command_does_not_wait_for_a_descendant_to_close_inherited_pipes() {
    let temp = TempDir::new().expect("temp dir");
    let ctx = context(&workspace_of(&temp));
    let runner = tool("run_command");
    // The foreground shell writes both streams and exits; the short-lived synthetic
    // descendant inherits its output pipes but does not own the command's lifetime.
    #[cfg(windows)]
    let input = {
        std::fs::write(temp.path().join("launch.cmd"),
            "@echo off\r\necho first\r\necho second 1>&2\r\nstart \"\" /b powershell.exe -NoProfile -NonInteractive -Command Start-Sleep -Seconds 6\r\nexit /b 0\r\n").unwrap();
        json!({"shell":"cmd", "command":"launch.cmd", "timeout_ms":6_000})
    };
    #[cfg(not(windows))]
    let input = json!({"shell":"sh", "command":"printf first; printf second >&2; sleep 6 &"});
    let prepared = runner.prepare(&input, &ctx).await.expect("prepare");
    let started = Instant::now();
    let output = runner
        .execute(input, prepared, &ctx)
        .await
        .expect("shell succeeded");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(3),
        "waited for descendant: {elapsed:?}"
    );
    assert!(!output.is_error, "{}", output.content);
    assert!(output.content.contains("first"), "lost stdout");
    assert!(output.content.contains("second"), "lost stderr");
    assert_eq!(output.metadata.as_ref().unwrap()["output_incomplete"], true);
    eprintln!("inherited pipes: completed in {elapsed:?}");
}

#[tokio::test]
async fn run_command_streams_short_progress_without_a_newline_or_second_write() {
    let temp = TempDir::new().expect("temp dir");
    let mut ctx = context(&workspace_of(&temp));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    ctx.output_tx = Some(tx);
    #[cfg(windows)]
    let command = "[Console]::Write('ready'); while (-not (Test-Path 'release.test')) { Start-Sleep -Milliseconds 30 }; [Console]::Write('done')";
    #[cfg(not(windows))]
    let command = "printf ready; while [ ! -f release.test ]; do sleep 0.03; done; printf done";
    let input = json!({"command":command, "timeout_ms":10_000});
    let runner = tool("run_command");
    let prepared = runner.prepare(&input, &ctx).await.expect("prepare");
    let started = Instant::now();
    let handle = tokio::spawn(async move { runner.execute(input, prepared, &ctx).await });
    let first = tokio::time::timeout(Duration::from_secs(4), rx.recv()).await;
    let visible = started.elapsed();
    std::fs::write(temp.path().join("release.test"), b"go").unwrap();
    let output = handle.await.unwrap().unwrap();
    assert_eq!(
        first
            .expect("progress must be visible without another write")
            .unwrap()
            .text,
        "ready"
    );
    assert_eq!(rx.recv().await.unwrap().text, "done");
    assert!(output.content.starts_with("readydone"));
    eprintln!("no-newline progress before release: {visible:?} (includes shell startup)");
}

#[cfg(windows)]
#[tokio::test]
async fn run_command_cmd_preserves_quoted_spaces_and_compound_commands() {
    let temp = TempDir::new().unwrap();
    let ctx = context(&workspace_of(&temp));
    let output = run_command(&ctx, json!({"shell":"cmd", "command":"set \"QUENCH_QUOTING_FIXTURE=left right\" && set QUENCH_QUOTING_FIXTURE"})).await.unwrap();
    assert!(!output.is_error, "{}", output.content);
    assert!(
        output.content.contains("QUENCH_QUOTING_FIXTURE=left right"),
        "{}",
        output.content
    );
}

#[tokio::test]
async fn run_command_stops_immediately_when_the_turn_is_cancelled() {
    let temp = TempDir::new().expect("temp dir");
    let workspace = workspace_of(&temp);
    let cancel = CancellationToken::new();
    let ctx = ToolContext {
        call_id: "call_cancel".to_string(),
        workspace: workspace.clone(),
        cancel: cancel.clone(),
        output_tx: None,
    };

    let runner = tool("run_command");
    let input = json!({"command": sleep_command(10), "timeout_ms": 30_000});
    let preparation = runner.prepare(&input, &ctx).await.expect("prepare");
    let handle = tokio::spawn(async move { runner.execute(input, preparation, &ctx).await });

    tokio::time::sleep(Duration::from_millis(300)).await;
    let started = Instant::now();
    cancel.cancel();

    let result = handle.await.expect("join");
    assert!(
        matches!(result, Err(ToolError::Cancelled)),
        "cancellation must abort the command, got {result:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancel must be honoured within 2s, took {:?}",
        started.elapsed()
    );
}
