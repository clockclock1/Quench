//! `run_command` — sandboxed subprocess execution with streaming output, timeout and kill-tree.

use std::collections::VecDeque;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Child;
#[cfg(windows)]
use tokio::process::Command;
use tokio::sync::mpsc::UnboundedSender;

use super::{optional_str, optional_u64_or, required_str, truncate_bytes};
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
const MAX_OUTPUT_BYTES: usize = 24 * 1024;
/// Maximum live streaming bytes emitted per pipe to protect slow UI consumers.
const MAX_LIVE_OUTPUT_BYTES: usize = 512 * 1024;
/// Time window after which pending output is flushed as a chunk.
const FLUSH_INTERVAL: Duration = Duration::from_millis(50);
/// Byte window after which pending output is flushed as a chunk.
const FLUSH_BYTES: usize = 4 * 1024;
/// Descendants can inherit the pipes and outlive a shell which has already exited.
const POST_EXIT_DRAIN: Duration = Duration::from_millis(250);
#[cfg(windows)]
const KILL_HELPER_TIMEOUT: Duration = Duration::from_millis(800);
/// Runs a shell command inside the workspace and streams its output.
pub struct RunCommandTool;

fn shell_choice<'a>(
    env: &'a HostEnvironment,
    requested: Option<&str>,
) -> Result<Option<&'a crate::shell_env::DetectedShell>, ToolError> {
    match requested.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(env.default_tool_shell()),
        Some(id) if id.eq_ignore_ascii_case("auto") || id.eq_ignore_ascii_case("default") => Ok(env.default_tool_shell()),
        Some(id) => env.find_shell(id).map(Some).ok_or_else(|| {
            ToolError::InvalidInput(format!("unknown or unavailable shell; omit shell for the default ({}) or pass a detected id: [{}]", env.command_dialect(env.default_tool_shell()), env.shell_ids()))
        }),
    }
}

fn spec_for_host(env: &HostEnvironment) -> ToolSpec {
    ToolSpec {
        name: "run_command".into(),
        description: format!(
            "Run one command in a fresh workspace shell, independent of terminal tabs. Default if shell omitted: {}. Use that shell's syntax. Returns combined stdout/stderr (24 KiB, keeps start/end if truncated) and actual shell exit status. Preserve failing status in pipelines/compound commands. Default timeout 60s.",
            env.command_dialect(env.default_tool_shell())
        ),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "Command line to execute" },
                "cwd": { "type": "string", "description": "Workspace-relative working directory (default workspace root)" },
                "timeout_ms": { "type": "integer", "description": "Timeout in milliseconds (default 60000, max 600000)" },
                "shell": { "type": "string", "description": format!("Optional shell ID. Omit for the tool default. Detected IDs on this host: [{}].",env.shell_ids()) }
            },
            "required": ["command"],
            "additionalProperties": false
        }),
    }
}

#[async_trait]
impl Tool for RunCommandTool {
    fn spec(&self) -> ToolSpec {
        spec_for_host(HostEnvironment::detect())
    }

    fn needs_cancel_cleanup(&self) -> bool {
        true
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
        let resolved_shell = shell_choice(env, shell_req)?;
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
        let selected_shell = shell_choice(env, shell_req)?;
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

        let mut child = cmd.spawn().map_err(|e| {
            ToolError::Execution(format!(
                "failed to start selected shell {}: {e}",
                env.command_dialect(selected_shell)
            ))
        })?;
        let pid = child.id();

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ToolError::Execution("child stdout pipe unavailable".to_string()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| ToolError::Execution("child stderr pipe unavailable".to_string()))?;

        let mut out = PipeCapture::new(OutputStream::Stdout, ctx);
        let mut err = PipeCapture::new(OutputStream::Stderr, ctx);

        // No detached reader tasks: the deadline and cancellation cover the entire
        // operation, including final pipe draining after the foreground shell exits.
        let outcome = {
            let readers = async {
                tokio::join!(out.pump(stdout), err.pump(stderr));
            };
            tokio::pin!(readers);
            let collect = async {
                let wait = child.wait();
                tokio::pin!(wait);
                tokio::select! {
                    status = &mut wait => {
                        let status = status?;
                        let incomplete = tokio::time::timeout(POST_EXIT_DRAIN, &mut readers).await.is_err();
                        Ok((status, incomplete))
                    }
                    _ = &mut readers => wait.await.map(|status| (status, false)),
                }
            };
            tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
                result = tokio::time::timeout(Duration::from_millis(timeout_ms), collect) => match result {
                    Ok(status) => status.map_err(|e| ToolError::Execution(format!("failed to wait for command: {e}"))),
                    Err(_) => Err(ToolError::Execution(format!("command timed out after {timeout_ms}ms"))),
                }
            }
        };
        let stdout_output = out.finish();
        let stderr_output = err.finish();
        let (status, output_incomplete) = match outcome {
            Ok(exit) => exit,
            Err(e) => {
                terminate(&mut child, pid).await;
                return Err(e);
            }
        };

        let stdout_bytes = stdout_output.bytes_seen;
        let stderr_bytes = stderr_output.bytes_seen;
        // Count the separator too, so the combined model-visible command output
        // really fits the advertised cap. Control/status notes are appended below.
        let budget = MAX_OUTPUT_BYTES.saturating_sub(if stderr_bytes != 0 {
            "--- stderr ---\n".len() + 1
        } else {
            0
        });
        let (stdout_budget, stderr_budget) = split_output_budget(
            stdout_output.desired_len(),
            stderr_output.desired_len(),
            budget,
        );
        let (stdout_text, stdout_cut) = stdout_output.render(stdout_budget);
        let (stderr_text, stderr_cut) = stderr_output.render(stderr_budget);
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
                "\n[truncated: combined output limited to {MAX_OUTPUT_BYTES} bytes; \
                 captured stdout {stdout_bytes} bytes, stderr {stderr_bytes} bytes]"
            ));
        }

        if output_incomplete {
            content.push_str(
                "\n[output capture ended: a descendant kept a pipe open after the shell exited]",
            );
        }
        let code = status.code();
        let success = status.success();
        content.push_str(&format!(
            "\n[exit status: {}]",
            code.map(|c| c.to_string())
                .unwrap_or_else(|| "terminated by signal".to_string())
        ));

        if !success {
            content.push_str(&format!("\n[Interpreter used: {}. Inspect stderr before retrying; no automatic shell switch.]", env.command_dialect(selected_shell)));
        }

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
                "stdout_truncated": stdout_cut,
                "stderr_truncated": stderr_cut,
                "stdout_bytes": stdout_bytes,
                "stderr_bytes": stderr_bytes,
                "output_incomplete": output_incomplete,
            })),
        })
    }
}

async fn terminate(child: &mut Child, pid: Option<u32>) {
    // On a cancellation during the post-exit drain the PID may have been
    // recycled. A successfully exited foreground shell is no longer ours to kill.
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    #[cfg(windows)]
    {
        if let Some(pid) = pid {
            let mut kill = Command::new("taskkill");
            kill.args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            hide_console_window(&mut kill);
            kill.kill_on_drop(true);
            // A stalled OS helper must not hang the cancellation path itself.
            let _ = tokio::time::timeout(KILL_HELPER_TIMEOUT, kill.status()).await;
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
    let _ = tokio::time::timeout(Duration::from_millis(600), child.wait()).await;
}

#[cfg(windows)]
trait CommandPipe: AsyncRead + Unpin + std::os::windows::io::AsRawHandle {}
#[cfg(windows)]
impl<T: AsyncRead + Unpin + std::os::windows::io::AsRawHandle> CommandPipe for T {}
#[cfg(not(windows))]
trait CommandPipe: AsyncRead + Unpin {}
#[cfg(not(windows))]
impl<T: AsyncRead + Unpin> CommandPipe for T {}

async fn read_pipe<R: CommandPipe>(reader: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    #[cfg(windows)]
    {
        use std::ptr::null_mut;
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;
        // Tokio reads Windows anonymous child pipes on its blocking pool. Dropping
        // a pending empty read would strand that thread until the *last descendant*
        // closed its handle, even after our own future was cancelled. We are the
        // sole reader: only issue reads for bytes already available.
        loop {
            let mut available = 0u32;
            // SAFETY: the child pipe is live throughout the call; only the byte count is requested.
            let ok = unsafe {
                PeekNamedPipe(
                    reader.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut available,
                    null_mut(),
                )
            };
            if ok == 0 {
                return Err(std::io::Error::last_os_error());
            }
            if available > 0 {
                let n = buf.len().min(available as usize);
                return reader.read(&mut buf[..n]).await;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }
    #[cfg(not(windows))]
    reader.read(buf).await
}

/// Bound retained bytes even for very large subprocess output while retaining
/// diagnostics at the end. The UI streaming path is independent of this buffer.
#[derive(Default)]
struct CaptureBuffer {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    bytes_seen: usize,
}

impl CaptureBuffer {
    fn push(&mut self, bytes: &[u8]) {
        let head_cap = MAX_OUTPUT_BYTES / 2;
        let tail_cap = MAX_OUTPUT_BYTES - head_cap;
        self.bytes_seen = self.bytes_seen.saturating_add(bytes.len());
        let keep = bytes.len().min(head_cap.saturating_sub(self.head.len()));
        self.head.extend_from_slice(&bytes[..keep]);
        let rest = &bytes[keep..];
        if rest.len() >= tail_cap {
            self.tail.clear();
            self.tail.extend(&rest[rest.len() - tail_cap..]);
        } else {
            let discard = (self.tail.len() + rest.len()).saturating_sub(tail_cap);
            drop(self.tail.drain(..discard));
            self.tail.extend(rest);
        }
    }

    fn finish(mut self) -> CapturedOutput {
        let tail = self.tail.make_contiguous();
        let text = if self.bytes_seen <= MAX_OUTPUT_BYTES {
            // Decode complete output once, including UTF-8 sequences crossing the
            // internal head/tail storage boundary.
            self.head.extend_from_slice(tail);
            CapturedText::Full(String::from_utf8_lossy(&self.head).into_owned())
        } else {
            CapturedText::Ends {
                head: String::from_utf8_lossy(&self.head).into_owned(),
                tail: String::from_utf8_lossy(tail).into_owned(),
            }
        };
        CapturedOutput {
            text,
            bytes_seen: self.bytes_seen,
        }
    }
}

enum CapturedText {
    Full(String),
    Ends { head: String, tail: String },
}

struct CapturedOutput {
    text: CapturedText,
    bytes_seen: usize,
}

/// Reserve half the shared budget for each nonempty stream and give unused
/// capacity to the other. Neither a noisy stdout nor stderr can starve the other.
fn split_output_budget(stdout: usize, stderr: usize, budget: usize) -> (usize, usize) {
    let mut out = stdout.min(budget / 2);
    let mut err = stderr.min(budget - budget / 2);
    let mut spare = budget - out - err;
    let extra_out = spare.min(stdout - out);
    out += extra_out;
    spare -= extra_out;
    err += spare.min(stderr - err);
    (out, err)
}

fn suffix_bytes(text: &str, budget: usize) -> &str {
    let mut start = text.len().saturating_sub(budget);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

impl CapturedOutput {
    fn desired_len(&self) -> usize {
        match &self.text {
            CapturedText::Full(text) => text.len(),
            CapturedText::Ends { .. } => MAX_OUTPUT_BYTES + 1,
        }
    }

    fn render(&self, budget: usize) -> (String, bool) {
        let (head, tail) = match &self.text {
            CapturedText::Full(text) if text.len() <= budget => return (text.clone(), false),
            CapturedText::Full(text) => (text.as_str(), text.as_str()),
            CapturedText::Ends { head, tail } => (head.as_str(), tail.as_str()),
        };
        const GAP: &str = "\n[... middle omitted; showing beginning and end ...]\n";
        // UTF-8 replacement bytes can expand the rendered text, so enforce the
        // budget after lossy decoding too, on valid character boundaries.
        if budget <= GAP.len() {
            return (suffix_bytes(tail, budget).to_string(), true);
        }
        let remaining = budget - GAP.len();
        let (prefix, _) = truncate_bytes(head, remaining / 2);
        let suffix = suffix_bytes(tail, remaining - prefix.len());
        let mut text = prefix;
        text.push_str(GAP);
        text.push_str(suffix);
        (text, true)
    }
}

struct PipeCapture<'a> {
    stream: OutputStream,
    call_id: &'a str,
    tx: Option<&'a UnboundedSender<CommandOutputChunk>>,
    capture: CaptureBuffer,
    pending: Vec<u8>,
    streamed_bytes: usize,
    stream_truncated: bool,
}

impl<'a> PipeCapture<'a> {
    fn new(stream: OutputStream, ctx: &'a ToolContext) -> Self {
        Self {
            stream,
            call_id: &ctx.call_id,
            tx: ctx.output_tx.as_ref(),
            capture: CaptureBuffer::default(),
            pending: Vec::new(),
            streamed_bytes: 0,
            stream_truncated: false,
        }
    }

    fn emit_live_truncation_marker(&mut self) {
        if self.stream_truncated {
            return;
        }
        self.stream_truncated = true;
        if let Some(tx) = self.tx {
            let _ = tx.send(CommandOutputChunk {
                call_id: self.call_id.to_owned(),
                stream: self.stream,
                text: format!(
                    "\n[live output truncated at {} KiB; final summary keeps start/end]\n",
                    MAX_LIVE_OUTPUT_BYTES / 1024
                ),
            });
        }
    }

    fn push_live(&mut self, bytes: &[u8]) -> bool {
        if self.tx.is_none() || self.stream_truncated || bytes.is_empty() {
            return false;
        }
        let remaining = MAX_LIVE_OUTPUT_BYTES.saturating_sub(self.streamed_bytes);
        if remaining == 0 {
            self.flush(true);
            self.emit_live_truncation_marker();
            return false;
        }
        let take = bytes.len().min(remaining);
        self.pending.extend_from_slice(&bytes[..take]);
        self.streamed_bytes += take;
        if take < bytes.len() {
            self.flush(true);
            self.emit_live_truncation_marker();
            return false;
        }
        true
    }

    async fn pump<R: CommandPipe>(&mut self, mut reader: R) {
        let mut scratch = [0u8; FLUSH_BYTES];
        let mut flush_at = None;
        loop {
            // Persist the deadline across reads: even a short write with no newline
            // is visible while the command is silent or still running.
            let result = {
                let read = read_pipe(&mut reader, &mut scratch);
                tokio::pin!(read);
                if let Some(at) = flush_at {
                    tokio::select! {
                        biased;
                        _ = tokio::time::sleep_until(at) => {
                            self.flush(false);
                            flush_at = None;
                            // Keep this read alive: Windows may already have moved
                            // the bytes into Tokio's blocking adapter after our peek.
                            read.await
                        }
                        result = &mut read => result,
                    }
                } else {
                    read.await
                }
            };
            let n = match result {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            self.capture.push(&scratch[..n]);
            if self.push_live(&scratch[..n]) {
                if self.pending.len() >= FLUSH_BYTES {
                    self.flush(false);
                    flush_at = None;
                } else if flush_at.is_none() {
                    flush_at = Some(tokio::time::Instant::now() + FLUSH_INTERVAL);
                }
            } else if self.stream_truncated {
                flush_at = None;
            }
        }
        self.flush(true);
    }

    fn flush(&mut self, final_chunk: bool) {
        let Some(tx) = self.tx else {
            return;
        };
        let mut n = self.pending.len();
        if !final_chunk {
            // Keep an unfinished UTF-8 scalar for the next chunk. Invalid bytes
            // elsewhere are still lossily decoded, exactly as in the final result.
            let start = n.saturating_sub(3);
            for i in start..n {
                let width = match self.pending[i] {
                    0xc2..=0xdf => 2,
                    0xe0..=0xef => 3,
                    0xf0..=0xf4 => 4,
                    _ => continue,
                };
                if n - i < width
                    && self.pending[i + 1..]
                        .iter()
                        .all(|b| (0x80..=0xbf).contains(b))
                {
                    n = i;
                    break;
                }
            }
        }
        if n > 0 {
            let text = String::from_utf8_lossy(&self.pending[..n]).into_owned();
            let _ = tx.send(CommandOutputChunk {
                call_id: self.call_id.to_owned(),
                stream: self.stream,
                text,
            });
            self.pending.drain(..n);
        }
    }

    fn finish(mut self) -> CapturedOutput {
        self.flush(true);
        self.capture.finish()
    }
}

#[cfg(test)]
mod bounded_capture_tests {
    use super::*;

    #[test]
    fn full_capture_decodes_utf8_once_across_storage_boundary() {
        let mut data = vec![b'a'; MAX_OUTPUT_BYTES / 2 - 1];
        data.extend_from_slice("界\nlast".as_bytes());
        let mut capture = CaptureBuffer::default();
        for chunk in data.chunks(7) {
            capture.push(chunk);
        }
        let output = capture.finish();
        assert_eq!(output.bytes_seen, data.len());
        let (text, truncated) = output.render(MAX_OUTPUT_BYTES);
        assert!(!truncated);
        assert_eq!(text.as_bytes(), data);
    }

    #[test]
    fn lossy_capture_is_bounded_and_keeps_the_last_diagnostic() {
        let mut capture = CaptureBuffer::default();
        capture.push(b"first\n");
        for _ in 0..40 {
            capture.push(&[0xff; 4096]);
        }
        capture.push("\n错误 warning-at-end".as_bytes());
        let output = capture.finish();
        assert!(output.bytes_seen > MAX_OUTPUT_BYTES);
        let (text, truncated) = output.render(MAX_OUTPUT_BYTES);
        assert!(truncated);
        assert!(text.len() <= MAX_OUTPUT_BYTES);
        assert!(text.starts_with("first\n"));
        assert!(text.ends_with("错误 warning-at-end"));
        assert!(text.contains("middle omitted"));
    }

    #[test]
    fn shared_budget_preserves_both_streams_and_reallocates_unused_capacity() {
        assert_eq!(
            split_output_budget(40_000, 40_000, 65_536),
            (32_768, 32_768)
        );
        assert_eq!(split_output_budget(200, 100_000, 65_536), (200, 65_336));
        assert_eq!(split_output_budget(100_000, 200, 65_536), (65_336, 200));
        assert_eq!(split_output_budget(3, 5, 65_536), (3, 5));
    }

    #[test]
    fn live_stream_is_bounded_and_emits_single_truncation_marker() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut capture = PipeCapture {
            stream: OutputStream::Stdout,
            call_id: "c1",
            tx: Some(&tx),
            capture: CaptureBuffer::default(),
            pending: Vec::new(),
            streamed_bytes: 0,
            stream_truncated: false,
        };
        let chunk = vec![b'x'; FLUSH_BYTES];
        // Feed 2 MiB of live output; the channel must stay bounded near MAX_LIVE_OUTPUT_BYTES.
        for _ in 0..512 {
            capture.capture.push(&chunk);
            if capture.push_live(&chunk) && capture.pending.len() >= FLUSH_BYTES {
                capture.flush(false);
            }
        }
        let finished = capture.finish();
        assert_eq!(finished.bytes_seen, 512 * FLUSH_BYTES);
        let mut total = 0usize;
        let mut markers = 0usize;
        while let Ok(item) = rx.try_recv() {
            if item.text.contains("live output truncated") {
                markers += 1;
            } else {
                total += item.text.len();
            }
        }
        assert_eq!(total, MAX_LIVE_OUTPUT_BYTES);
        assert_eq!(markers, 1);
    }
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

#[cfg(test)]
mod model_shell_contract {
    use super::*;
    use crate::shell_env::{DetectedShell, HostOs, ShellKind};
    use std::path::PathBuf;

    fn fixture(os: HostOs, choices: &[(ShellKind, &str)]) -> HostEnvironment {
        HostEnvironment {
            os,
            os_label: os.display_name().into(),
            arch: "fixture".into(),
            tools: Vec::new(),
            shells: choices
                .iter()
                .enumerate()
                .map(|(i, (kind, exe))| DetectedShell {
                    id: kind.id().into(),
                    name: kind.short_label().into(),
                    kind: *kind,
                    program: PathBuf::from("private-install-location").join(exe),
                    version: None,
                    supports_logical_chaining: false,
                    syntax_notes: String::new(),
                    is_default_for_tools: i == 0,
                    is_recommended_interactive: i != 0,
                })
                .collect(),
        }
    }
    #[test]
    fn windows_shell_schema_prompt_and_builder_agree_without_rewriting_commands() {
        let env = fixture(
            HostOs::Windows,
            &[
                (ShellKind::WindowsPowerShell, "powershell.exe"),
                (ShellKind::Cmd, "cmd.exe"),
                (ShellKind::Wsl, "wsl.exe"),
            ],
        );
        let spec = spec_for_host(&env);
        let prompt = env.render_system_prompt_block();
        let ids = spec.parameters_schema["properties"]["shell"]["description"]
            .as_str()
            .unwrap();
        assert!(
            spec.description.contains("powershell.exe") && spec.description.contains("if ($?)")
        );
        assert!(ids.contains("[powershell, cmd, wsl]") && !ids.contains("zsh"));
        assert!(prompt.contains("wsl -- sh -c") && prompt.contains("%NAME%"));
        assert!(prompt.contains("interactive terminal tab is separate"));
        assert!(!prompt.contains("private-install-location"));
        let default = shell_choice(&env, None).unwrap().unwrap();
        assert_eq!(default.kind, ShellKind::WindowsPowerShell);
        let cmd = shell_choice(&env, Some("cmd.exe")).unwrap().unwrap();
        assert_eq!(cmd.kind, ShellKind::Cmd);
        let line = build_one_shot_command(cmd, std::path::Path::new("."), "echo %OS%");
        assert_eq!(line.as_std().get_program(), cmd.program.as_os_str());
        let err = shell_choice(&env, Some("not-a-shell"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("powershell, cmd, wsl"));
    }
    #[test]
    fn declared_shell_is_not_guessed_from_unix_or_missing_detection() {
        let fish = fixture(
            HostOs::Linux,
            &[(ShellKind::Fish, "fish"), (ShellKind::Bash, "bash")],
        );
        assert!(spec_for_host(&fish).description.contains("fish -c"));
        assert!(!spec_for_host(&fish).description.contains("sh -c elsewhere"));
        assert_eq!(
            shell_choice(&fish, Some("bash")).unwrap().unwrap().kind,
            ShellKind::Bash
        );
        for (os, bin) in [(HostOs::Linux, "sh"), (HostOs::Windows, "powershell.exe")] {
            let empty = fixture(os, &[]);
            assert!(shell_choice(&empty, Some("auto")).unwrap().is_none());
            assert!(shell_choice(&empty, Some("not-installed")).is_err());
            assert!(
                empty
                    .render_system_prompt_block()
                    .contains("Availability is unconfirmed")
            );
            assert!(spec_for_host(&empty).description.contains(bin));
        }
    }
}
