//! `run_command` — sandboxed subprocess execution with streaming output, timeout and kill-tree.

use std::process::Stdio;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Child;
#[cfg(windows)]
use tokio::process::Command;
use tokio::sync::mpsc::UnboundedSender;

use super::{optional_str, optional_u64_or, required_str};
use crate::error::ToolError;
#[cfg(windows)]
use crate::shell_env::hide_console_window;
use crate::shell_env::{HostEnvironment, build_default_one_shot_command, build_one_shot_command};
use crate::tool::{
    CommandOutputChunk, OutputStream, Tool, ToolContext, ToolOutput, ToolPreparation, ToolSpec,
};

/// Default timeout when the model does not supply one.
const DEFAULT_TIMEOUT_MS: u64 = 60_000;
/// Hard upper bound accepted from the model.
const MAX_TIMEOUT_MS: u64 = 600_000;
/// Maximum bytes of combined stdout/stderr returned to the model.
const MAX_OUTPUT_BYTES: usize = 64 * 1024;
/// Time window after which pending output is flushed as a chunk.
const FLUSH_INTERVAL: Duration = Duration::from_millis(50);
/// Byte window after which pending output is flushed as a chunk.
const FLUSH_BYTES: usize = 4 * 1024;
/// Poll interval used while waiting for the child to exit (keeps cancellation responsive).
const POLL_INTERVAL: Duration = Duration::from_millis(20);
/// Runs a shell command inside the workspace and streams its output.
pub struct RunCommandTool;

#[async_trait]
impl Tool for RunCommandTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "run_command".to_string(),
            description: "Run a command inside Quench's built-in hidden terminal engine (PowerShell \
                          on Windows, `sh -c` elsewhere, or an explicit detected `shell` such as \
                          `pwsh`, `powershell`, `cmd`, `git-bash`, `zsh`, `bash`). Returns combined \
                          stdout/stderr, truncated at 64 KiB. Default timeout is 60s; the run is \
                          killed when it times out or the turn is cancelled."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Command line to execute" },
                    "cwd": { "type": "string", "description": "Workspace-relative working directory (default workspace root)" },
                    "timeout_ms": { "type": "integer", "description": "Timeout in milliseconds (default 60000, max 600000)" },
                    "shell": { "type": "string", "description": "Optional detected shell id (e.g. `powershell`, `pwsh`, `cmd`, `git-bash`, `zsh`, `bash`, `sh`)" }
                },
                "required": ["command"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let command = required_str(input, "command")?;
        if command.trim().is_empty() {
            return Err(ToolError::InvalidInput(
                "`command` must not be empty".to_string(),
            ));
        }
        let cwd = optional_str(input, "cwd")?.unwrap_or(".");
        let resolved = ctx.workspace.resolve_existing(cwd)?;
        if !resolved.is_dir() {
            return Err(ToolError::InvalidInput(format!(
                "`{}` is not a directory",
                ctx.workspace.display_path(&resolved)
            )));
        }
        let timeout_ms =
            optional_u64_or(input, "timeout_ms", DEFAULT_TIMEOUT_MS)?.min(MAX_TIMEOUT_MS);
        let shell_req = optional_str(input, "shell")?;
        let env = HostEnvironment::detect();
        let resolved_shell = match shell_req {
            Some(name) if !name.trim().is_empty() => {
                Some(env.find_shell(name).ok_or_else(|| {
                    let avail: Vec<&str> = env.shells.iter().map(|s| s.id.as_str()).collect();
                    ToolError::InvalidInput(format!(
                        "unknown or unavailable shell `{name}`; available: {}",
                        avail.join(", ")
                    ))
                })?)
            }
            _ => env.default_tool_shell(),
        };
        let shell_label = resolved_shell
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "default".to_string());

        Ok(ToolPreparation::NeedsExecutionApproval {
            summary: format!(
                "Run `{command}` in {}",
                ctx.workspace.display_path(&resolved)
            ),
            detail: json!({
                "command": command,
                "cwd": ctx.workspace.display_path(&resolved),
                "timeout_ms": timeout_ms,
                "shell": shell_label,
            }),
        })
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let command = required_str(&input, "command")?;
        let cwd_rel = optional_str(&input, "cwd")?.unwrap_or(".");
        let timeout_ms =
            optional_u64_or(&input, "timeout_ms", DEFAULT_TIMEOUT_MS)?.min(MAX_TIMEOUT_MS);
        let shell_req = optional_str(&input, "shell")?;
        let cwd = ctx.workspace.resolve_existing(cwd_rel)?;

        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }

        let env = HostEnvironment::detect();
        let selected_shell = match shell_req {
            Some(name) if !name.trim().is_empty() => {
                Some(env.find_shell(name).ok_or_else(|| {
                    ToolError::InvalidInput(format!("unknown or unavailable shell `{name}`"))
                })?)
            }
            _ => env.default_tool_shell(),
        };
        let shell_label = selected_shell
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "default".to_string());

        let mut cmd = match selected_shell {
            Some(shell) => build_one_shot_command(shell, &cwd, command),
            None => build_default_one_shot_command(&cwd, command),
        };
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| ToolError::Execution(format!("failed to spawn `{command}`: {e}")))?;
        let pid = child.id();

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ToolError::Execution("child stdout pipe unavailable".to_string()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| ToolError::Execution("child stderr pipe unavailable".to_string()))?;

        let call_id = ctx.call_id.clone();
        let out_task = tokio::spawn(pump(
            stdout,
            OutputStream::Stdout,
            call_id.clone(),
            ctx.output_tx.clone(),
        ));
        let err_task = tokio::spawn(pump(
            stderr,
            OutputStream::Stderr,
            call_id.clone(),
            ctx.output_tx.clone(),
        ));

        let deadline = Duration::from_millis(timeout_ms);
        let started = Instant::now();
        let status = loop {
            if ctx.cancel.is_cancelled() {
                terminate(&mut child, pid).await;
                let _ = tokio::time::timeout(Duration::from_secs(2), async {
                    let _ = out_task.await;
                    let _ = err_task.await;
                })
                .await;
                return Err(ToolError::Cancelled);
            }
            if started.elapsed() >= deadline {
                terminate(&mut child, pid).await;
                let (so, _) = tokio::time::timeout(Duration::from_secs(2), out_task)
                    .await
                    .ok()
                    .and_then(|r| r.ok())
                    .unwrap_or_default();
                let (se, _) = tokio::time::timeout(Duration::from_secs(2), err_task)
                    .await
                    .ok()
                    .and_then(|r| r.ok())
                    .unwrap_or_default();
                return Err(ToolError::Execution(format!(
                    "command timed out after {timeout_ms}ms and was killed (stdout {} bytes, stderr {} bytes captured)",
                    so.len(),
                    se.len()
                )));
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(e) => {
                    return Err(ToolError::Execution(format!(
                        "failed to poll `{command}`: {e}"
                    )));
                }
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        };

        let (stdout_text, stdout_cut) = out_task
            .await
            .map_err(|e| ToolError::Execution(format!("stdout reader failed: {e}")))?;
        let (stderr_text, stderr_cut) = err_task
            .await
            .map_err(|e| ToolError::Execution(format!("stderr reader failed: {e}")))?;

        let truncated = stdout_cut || stderr_cut;
        let mut content = String::new();
        if !stdout_text.is_empty() {
            content.push_str(&stdout_text);
        }
        if !stderr_text.is_empty() {
            if !content.is_empty() && !content.ends_with('\n') {
                content.push('\n');
            }
            content.push_str("--- stderr ---\n");
            content.push_str(&stderr_text);
        }
        if content.trim().is_empty() {
            content.push_str("(no output)");
        }
        if truncated {
            content.push_str(&format!(
                "\n[truncated: output exceeded {MAX_OUTPUT_BYTES} bytes]"
            ));
        }

        let code = status.code();
        let success = status.success();
        content.push_str(&format!(
            "\n[exit status: {}]",
            code.map(|c| c.to_string())
                .unwrap_or_else(|| "terminated by signal".to_string())
        ));

        tracing::debug!(command = %command, ?code, "run_command finished");

        Ok(ToolOutput {
            content,
            is_error: !success,
            metadata: Some(json!({
                "command": command,
                "cwd": ctx.workspace.display_path(&cwd),
                "shell": shell_label,
                "exit_code": code,
                "success": success,
                "truncated": truncated,
            })),
        })
    }
}

async fn terminate(child: &mut Child, pid: Option<u32>) {
    #[cfg(windows)]
    {
        if let Some(pid) = pid {
            let mut kill = Command::new("taskkill");
            kill.args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            hide_console_window(&mut kill);
            let _ = kill.status().await;
        }
    }
    #[cfg(unix)]
    {
        if let Some(pid) = pid {
            // The child was spawned in its own process group, so a negative pid kills the tree.
            unsafe {
                libc::killpg(pid as i32, libc::SIGKILL);
            }
        }
    }
    let _ = child.start_kill();
    let _ = child.wait().await;
}

async fn pump<R>(
    mut reader: R,
    stream: OutputStream,
    call_id: String,
    tx: Option<UnboundedSender<CommandOutputChunk>>,
) -> (String, bool)
where
    R: AsyncRead + Unpin,
{
    let mut content = String::new();
    let mut pending = String::new();
    let mut last_flush = Instant::now();
    let mut truncated = false;
    let mut scratch = vec![0u8; 4096];

    loop {
        let read = match reader.read(&mut scratch).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        let text = String::from_utf8_lossy(&scratch[..read]).into_owned();
        if !truncated {
            let remaining = MAX_OUTPUT_BYTES.saturating_sub(content.len());
            if text.len() <= remaining {
                content.push_str(&text);
            } else {
                let cut = floor_char_boundary(&text, remaining);
                content.push_str(&text[..cut]);
                truncated = true;
            }
        }
        pending.push_str(&text);

        let due = pending.len() >= FLUSH_BYTES
            || pending.contains('\n')
            || last_flush.elapsed() >= FLUSH_INTERVAL;
        if due && !pending.is_empty() {
            if let Some(tx) = &tx {
                let _ = tx.send(CommandOutputChunk {
                    call_id: call_id.clone(),
                    stream,
                    text: std::mem::take(&mut pending),
                });
            } else {
                pending.clear();
            }
            last_flush = Instant::now();
        }
    }

    if !pending.is_empty() {
        if let Some(tx) = &tx {
            let _ = tx.send(CommandOutputChunk {
                call_id: call_id.clone(),
                stream,
                text: pending,
            });
        }
    }
    let _ = stream;
    (content, truncated)
}

fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

#[cfg(all(test, windows))]
mod tests {
    use crate::shell_env::{PS_EXIT_CODE_EPILOGUE, build_default_one_shot_command};

    /// Runs `command` through the exact wrapper the tool uses and returns its exit code.
    async fn run(command: &str) -> i32 {
        let cwd = std::env::current_dir().expect("cwd");
        let output = build_default_one_shot_command(&cwd, command)
            .output()
            .await
            .expect("the wrapper shell should start");
        output
            .status
            .code()
            .expect("the wrapper shell should report an exit code")
    }

    #[test]
    fn epilogue_reports_the_native_exit_code() {
        assert!(PS_EXIT_CODE_EPILOGUE.contains("$LASTEXITCODE"));
    }

    #[tokio::test]
    async fn a_passing_command_that_writes_stderr_is_not_a_failure() {
        // Regression: PowerShell turns a native program's stderr into an `ErrorRecord`, and a
        // non-empty error stream made the whole shell exit 1 even though the command succeeded.
        let dir = tempfile::tempdir().expect("temp dir");
        let script = dir.path().join("warn.cmd");
        std::fs::write(
            &script,
            "@echo off\r\necho warn-message 1>&2\r\nexit /b 0\r\n",
        )
        .expect("write script");
        let command = format!("& '{}' 2>&1", script.display());

        assert_eq!(
            run(&command).await,
            0,
            "a passing command that logs to stderr must not be reported as a failure"
        );
    }

    #[tokio::test]
    async fn a_failing_command_still_reports_its_own_exit_code() {
        assert_eq!(run("cmd /c exit 3").await, 3);
    }
}
