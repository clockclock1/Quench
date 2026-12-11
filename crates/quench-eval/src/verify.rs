//! Workspace copying, hidden-test injection, command execution and declarative checks.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use crate::task::{Check, Task, VerifySpec, safe_relative_path};

/// Outcome of one declarative [`Check`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckOutcome {
    /// The rule that was evaluated.
    pub check: Check,
    /// Whether the rule held.
    pub ok: bool,
    /// Explanation when the rule failed.
    pub detail: Option<String>,
}

/// Outcome of the verification command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutcome {
    /// Exit code when the process exited normally.
    pub exit_code: Option<i32>,
    /// `true` when the process exited with status 0.
    pub success: bool,
    /// Combined stdout/stderr, lossy-decoded.
    pub output: String,
    /// `true` when the timeout killed the process.
    pub timed_out: bool,
}

/// Aggregated verification result for one task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyOutcome {
    /// `true` only when the command succeeded and every check passed.
    pub passed: bool,
    /// Command exit status.
    pub command_ok: bool,
    /// Captured command output.
    pub command_output: String,
    /// Declarative check results.
    pub checks: Vec<CheckOutcome>,
    /// Short root cause when the task failed.
    pub failure_reason: Option<String>,
    /// `true` when the verification command exceeded its timeout.
    pub timed_out: bool,
}

/// Recursively copies `src` into `dst`, preserving file bytes exactly.
pub fn copy_dir_all(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else if ty.is_file() {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Copies `task/hidden_tests/*` over `workspace`, returning how many files were copied.
///
/// Returns `Ok(0)` when the task has no hidden tests.
pub fn inject_hidden_tests(task_root: &Path, workspace: &Path) -> io::Result<usize> {
    let hidden = task_root.join("hidden_tests");
    if !hidden.is_dir() {
        return Ok(0);
    }
    copy_counted(&hidden, workspace)
}

fn copy_counted(src: &Path, dst: &Path) -> io::Result<usize> {
    fs::create_dir_all(dst)?;
    let mut copied = 0;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copied += copy_counted(&entry.path(), &target)?;
        } else if ty.is_file() {
            fs::copy(entry.path(), &target)?;
            copied += 1;
        }
    }
    Ok(copied)
}

/// Verifies that `path` uses CRLF line endings exclusively.
///
/// Returns an error when the file has no `\r\n` at all, or when any `\n` is not
/// preceded by `\r`.
pub fn crlf_check(path: &Path) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|err| format!("cannot read {}: {err}", path.display()))?;
    if bytes.is_empty() {
        return Err(format!("{} is empty", path.display()));
    }
    if !bytes.windows(2).any(|pair| pair == b"\r\n") {
        return Err(format!("{} contains no CRLF line ending", path.display()));
    }
    let mut bare = 0usize;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' && (index == 0 || bytes[index - 1] != b'\r') {
            bare += 1;
        }
    }
    if bare > 0 {
        return Err(format!(
            "{} contains {bare} bare LF line ending(s); pure CRLF is required",
            path.display()
        ));
    }
    Ok(())
}

/// Runs every declarative check against `workspace`.
pub fn run_checks(workspace: &Path, checks: &[Check]) -> Vec<CheckOutcome> {
    checks
        .iter()
        .map(|check| {
            let relative = match safe_relative_path(check.path()) {
                Ok(path) => path,
                Err(err) => {
                    return CheckOutcome {
                        check: check.clone(),
                        ok: false,
                        detail: Some(err.to_string()),
                    };
                }
            };
            let full = workspace.join(&relative);
            match check {
                Check::FileExists { .. } => {
                    let ok = full.is_file();
                    CheckOutcome {
                        check: check.clone(),
                        ok,
                        detail: (!ok).then(|| format!("{} does not exist", full.display())),
                    }
                }
                Check::CrlfOnly { .. } => match crlf_check(&full) {
                    Ok(()) => CheckOutcome {
                        check: check.clone(),
                        ok: true,
                        detail: None,
                    },
                    Err(detail) => CheckOutcome {
                        check: check.clone(),
                        ok: false,
                        detail: Some(detail),
                    },
                },
            }
        })
        .collect()
}

fn shell_command(command: &str) -> Command {
    #[cfg(windows)]
    {
        let prefix = "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); \
                      $OutputEncoding = [Console]::OutputEncoding;";
        let mut cmd = Command::new("powershell.exe");
        cmd.arg("-NoProfile")
            .arg("-NonInteractive")
            .arg("-Command")
            .arg(format!("{prefix} {command}"));
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(command);
        cmd
    }
}

async fn read_stream<R: AsyncRead + Unpin>(mut stream: R) -> Vec<u8> {
    let mut buffer = Vec::new();
    let _ = stream.read_to_end(&mut buffer).await;
    buffer
}

/// Runs `command` in `root`, killing the process on timeout.
pub async fn run_shell(root: &Path, command: &str, timeout: Duration) -> CommandOutcome {
    let mut cmd = shell_command(command);
    cmd.current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            return CommandOutcome {
                exit_code: None,
                success: false,
                output: format!("failed to spawn `{command}`: {err}"),
                timed_out: false,
            };
        }
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_task = tokio::spawn(async move {
        match stdout {
            Some(stream) => read_stream(stream).await,
            None => Vec::new(),
        }
    });
    let err_task = tokio::spawn(async move {
        match stderr {
            Some(stream) => read_stream(stream).await,
            None => Vec::new(),
        }
    });

    let waited = tokio::time::timeout(timeout, child.wait()).await;
    let (status, timed_out) = match waited {
        Ok(Ok(status)) => (Some(status), false),
        Ok(Err(err)) => {
            return CommandOutcome {
                exit_code: None,
                success: false,
                output: format!("failed to wait for `{command}`: {err}"),
                timed_out: false,
            };
        }
        Err(_) => {
            let _ = child.start_kill();
            let status = child.wait().await.ok();
            (status, true)
        }
    };

    let mut output = String::from_utf8_lossy(&out_task.await.unwrap_or_default()).into_owned();
    let stderr_text = String::from_utf8_lossy(&err_task.await.unwrap_or_default()).into_owned();
    if !stderr_text.trim().is_empty() {
        output.push_str("\n--- stderr ---\n");
        output.push_str(&stderr_text);
    }
    let exit_code = status.and_then(|value| value.code());
    CommandOutcome {
        exit_code,
        success: status.is_some_and(|value| value.success()) && !timed_out,
        output,
        timed_out,
    }
}

/// Extracts a short root cause from verbose command output.
pub fn summarize_failure(output: &str) -> String {
    let keywords = [
        "error[E",
        "error:",
        "test result: FAILED",
        "panicked at",
        "assertion `left",
        "assertion failed",
        "FAILED",
        "mismatched types",
    ];
    let mut picked: Vec<String> = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if keywords.iter().any(|keyword| trimmed.contains(keyword)) {
            picked.push(trimmed.to_string());
            if picked.len() == 3 {
                break;
            }
        }
    }
    if picked.is_empty() {
        for line in output
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
        {
            picked.push(line.to_string());
            if picked.len() == 3 {
                break;
            }
        }
    }
    let joined = picked.join(" | ");
    let mut summary: String = joined.chars().take(300).collect();
    if summary.is_empty() {
        summary = "no diagnostic output".to_string();
    }
    summary
}

/// Injects hidden tests, runs the declared command and applies the checks.
pub async fn verify_task(
    task: &Task,
    workspace: &Path,
    default_command_timeout: Duration,
) -> VerifyOutcome {
    let _ = inject_hidden_tests(&task.root, workspace);
    let spec: &VerifySpec = &task.spec.verify;
    let timeout = spec
        .timeout_secs
        .map(Duration::from_secs)
        .unwrap_or(default_command_timeout);

    let (command_ok, command_output, timed_out) = match &spec.command {
        Some(command) => {
            let outcome = run_shell(workspace, command, timeout).await;
            (outcome.success, outcome.output, outcome.timed_out)
        }
        None => (true, String::new(), false),
    };
    let checks = run_checks(workspace, &spec.checks);
    let checks_ok = checks.iter().all(|check| check.ok);
    let passed = command_ok && checks_ok && !timed_out;

    let failure_reason = if passed {
        None
    } else if timed_out {
        Some(format!("verification command timed out after {timeout:?}"))
    } else if !command_ok {
        Some(summarize_failure(&command_output))
    } else {
        Some(
            checks
                .iter()
                .find(|check| !check.ok)
                .and_then(|check| check.detail.clone())
                .unwrap_or_else(|| "declarative check failed".to_string()),
        )
    };

    VerifyOutcome {
        passed,
        command_ok,
        command_output,
        checks,
        failure_reason,
        timed_out,
    }
}

/// Resolves `evals/tasks/<id>` inside a base directory (used by tests).
pub fn task_root(tasks_dir: &Path, id: &str) -> PathBuf {
    tasks_dir.join(id)
}
