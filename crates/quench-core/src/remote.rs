//! Remote SSH host definitions, connectivity probes, remote file/command operations,
//! and Agent tools for working directly inside remote SSH workspaces.
//!
//! Uses the system `ssh` binary in non-interactive `BatchMode=yes` with `kill_on_drop(true)`
//! and strict timeouts / `CancellationToken` support so unreachable hosts never hang the runtime.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use quench_tools::{Tool, ToolContext, ToolError, ToolOutput, ToolPreparation, ToolSpec};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::error::CoreError;

/// Maximum bytes read from a remote file over SSH (512 KiB).
pub const REMOTE_READ_MAX_BYTES: usize = 512 * 1024;
/// Default remote command timeout.
pub const REMOTE_CMD_TIMEOUT: Duration = Duration::from_secs(60);

/// One configured SSH remote development host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHost {
    /// Stable slug identifier.
    pub id: String,
    /// Display name shown in Settings -> Automation & Remote.
    pub name: String,
    /// Hostname or IP address.
    pub host: String,
    /// SSH port (default 22).
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    /// SSH username.
    #[serde(default)]
    pub user: String,
    /// Default remote workspace directory.
    #[serde(default)]
    pub remote_path: String,
}

fn default_ssh_port() -> u16 {
    22
}

impl RemoteHost {
    /// Formats `user@host` (or `host` when `user` is blank).
    pub fn destination(&self) -> String {
        let user = self.user.trim();
        let host = self.host.trim();
        if user.is_empty() {
            host.to_string()
        } else {
            format!("{user}@{host}")
        }
    }

    /// Validates a saved SSH destination before contacting it.
    pub fn validate_destination(&self) -> Result<(), CoreError> {
        let host = self.host.trim();
        let user = self.user.trim();
        let ip = host.trim_start_matches('[').trim_end_matches(']');
        let valid = !host.is_empty()
            && !host.starts_with('-')
            && (ip.parse::<std::net::IpAddr>().is_ok()
                || host
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte)))
            && !user.starts_with('-')
            && user
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte));
        if !valid || self.port == 0 {
            return Err(CoreError::Config(
                "invalid SSH hostname, username, or port".into(),
            ));
        }
        Ok(())
    }

    /// Effective workspace directory on the remote host (defaults to `.`).
    pub fn workspace_root(&self) -> &str {
        let trimmed = self.remote_path.trim();
        if trimmed.is_empty() { "." } else { trimmed }
    }
}

/// One entry returned by [`list_remote_dir`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteDirEntry {
    /// Basename of the entry.
    pub name: String,
    /// `true` when the entry is a directory.
    pub is_dir: bool,
}

/// Output of one remote SSH command execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteCommandOutput {
    /// Exit status code (`-1` if terminated by signal).
    pub exit_code: i32,
    /// UTF-8 lossy decoded stdout.
    pub stdout: String,
    /// UTF-8 lossy decoded stderr.
    pub stderr: String,
}

/// Result of probing one [`RemoteHost`] over SSH.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteProbeResult {
    /// Host identifier that was tested.
    pub host_id: String,
    /// `true` when SSH connected and echoed the probe sentinel.
    pub ok: bool,
    /// Short status or error message.
    pub message: String,
}

/// Single-quotes a string safely for POSIX `/bin/sh` execution over SSH.
pub fn ssh_shell_quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('\'');
    for ch in raw.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Resolves a relative path safely inside `base_dir`, rejecting NUL bytes, absolute
/// paths, and `..` traversal components.
pub fn resolve_remote_rel_path(base_dir: &str, rel_path: &str) -> Result<String, ToolError> {
    if rel_path.contains('\0') || base_dir.contains('\0') {
        return Err(ToolError::InvalidInput(
            "remote path contains a NUL byte".to_string(),
        ));
    }
    let trimmed = rel_path.trim();
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(ToolError::InvalidInput(format!(
            "remote path `{trimmed}` must be relative to the remote workspace"
        )));
    }
    let mut segments = Vec::new();
    let normalized = trimmed.replace('\\', "/");
    for seg in normalized.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                return Err(ToolError::InvalidInput(format!(
                    "remote path `{trimmed}` cannot traverse parent directories (`..`)"
                )));
            }
            part => segments.push(part),
        }
    }
    let root = base_dir.trim().trim_end_matches('/');
    let root = if root.is_empty() { "." } else { root };
    if segments.is_empty() {
        Ok(root.to_string())
    } else {
        Ok(format!("{root}/{}", segments.join("/")))
    }
}

/// Parses `ls -1Ap` output into sorted [`RemoteDirEntry`] items (directories first).
pub fn parse_ls_entries(stdout: &str) -> Vec<RemoteDirEntry> {
    let mut entries = Vec::new();
    for raw in stdout.lines() {
        let line = raw.trim();
        if line.is_empty() || line == "." || line == ".." {
            continue;
        }
        if let Some(dir_name) = line.strip_suffix('/') {
            if !dir_name.is_empty() {
                entries.push(RemoteDirEntry {
                    name: dir_name.to_string(),
                    is_dir: true,
                });
            }
        } else {
            entries.push(RemoteDirEntry {
                name: line.to_string(),
                is_dir: false,
            });
        }
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
    entries
}

fn build_ssh_cmd(host: &RemoteHost) -> Command {
    let mut cmd = Command::new("ssh");
    cmd.kill_on_drop(true)
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg("ConnectTimeout=8")
        .arg("-p")
        .arg(host.port.max(1).to_string())
        .arg("--")
        .arg(host.destination());
    cmd
}

/// Tests non-interactive SSH connectivity to `host` with a 6-second hard timeout.
pub async fn probe_remote_host(host: &RemoteHost) -> RemoteProbeResult {
    if let Err(error) = host.validate_destination() {
        return RemoteProbeResult {
            host_id: host.id.clone(),
            ok: false,
            message: error.to_string(),
        };
    }
    let dest = host.destination();
    let mut cmd = Command::new("ssh");
    cmd.kill_on_drop(true)
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg("ConnectTimeout=5")
        .arg("-p")
        .arg(host.port.max(1).to_string())
        .arg("--")
        .arg(&dest)
        .arg("echo quench-ssh-ok && pwd");

    let run = tokio::time::timeout(Duration::from_secs(7), cmd.output()).await;
    match run {
        Ok(Ok(output)) => {
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            if output.status.success() && stdout.contains("quench-ssh-ok") {
                RemoteProbeResult {
                    host_id: host.id.clone(),
                    ok: true,
                    message: format!("Connected ({dest})"),
                }
            } else {
                let err = if !stderr.is_empty() { stderr } else { stdout };
                RemoteProbeResult {
                    host_id: host.id.clone(),
                    ok: false,
                    message: if err.is_empty() {
                        format!("SSH exited with status {:?}", output.status.code())
                    } else {
                        err.lines().next().unwrap_or("SSH failed").to_string()
                    },
                }
            }
        }
        Ok(Err(err)) => RemoteProbeResult {
            host_id: host.id.clone(),
            ok: false,
            message: format!("failed to launch ssh: {err}"),
        },
        Err(_) => RemoteProbeResult {
            host_id: host.id.clone(),
            ok: false,
            message: "SSH probe timed out after 7s".to_string(),
        },
    }
}

/// Lists a directory inside `host.workspace_root()` over SSH.
pub async fn list_remote_dir(
    host: &RemoteHost,
    rel_path: &str,
    cancel: &CancellationToken,
) -> Result<Vec<RemoteDirEntry>, ToolError> {
    let full = resolve_remote_rel_path(host.workspace_root(), rel_path)?;
    let remote_cmd = format!("ls -1Ap -- {}", ssh_shell_quote(&full));
    let out = run_remote_raw(host, &remote_cmd, None, REMOTE_CMD_TIMEOUT, cancel).await?;
    if out.exit_code != 0 {
        return Err(ToolError::Execution(format!(
            "remote ls failed (exit {}): {}",
            out.exit_code,
            out.stderr.trim()
        )));
    }
    Ok(parse_ls_entries(&out.stdout))
}

/// Reads a UTF-8 text file inside `host.workspace_root()` over SSH (bounded to 512 KiB).
pub async fn read_remote_file(
    host: &RemoteHost,
    rel_path: &str,
    cancel: &CancellationToken,
) -> Result<String, ToolError> {
    let full = resolve_remote_rel_path(host.workspace_root(), rel_path)?;
    let remote_cmd = format!(
        "head -c {REMOTE_READ_MAX_BYTES} -- {}",
        ssh_shell_quote(&full)
    );
    let out = run_remote_raw(host, &remote_cmd, None, REMOTE_CMD_TIMEOUT, cancel).await?;
    if out.exit_code != 0 {
        return Err(ToolError::Execution(format!(
            "remote read failed (exit {}): {}",
            out.exit_code,
            out.stderr.trim()
        )));
    }
    Ok(out.stdout)
}

/// Writes UTF-8 `content` into a file inside `host.workspace_root()` over SSH via stdin.
pub async fn write_remote_file(
    host: &RemoteHost,
    rel_path: &str,
    content: &str,
    cancel: &CancellationToken,
) -> Result<(), ToolError> {
    let full = resolve_remote_rel_path(host.workspace_root(), rel_path)?;
    let quoted = ssh_shell_quote(&full);
    let remote_cmd = format!("mkdir -p -- \"$(dirname -- {quoted})\" && cat > {quoted}");
    let out = run_remote_raw(
        host,
        &remote_cmd,
        Some(content.as_bytes()),
        REMOTE_CMD_TIMEOUT,
        cancel,
    )
    .await?;
    if out.exit_code != 0 {
        return Err(ToolError::Execution(format!(
            "remote write failed (exit {}): {}",
            out.exit_code,
            out.stderr.trim()
        )));
    }
    Ok(())
}

/// Executes a shell command inside `host.workspace_root()` over SSH with cancellation.
pub async fn run_remote_command(
    host: &RemoteHost,
    command: &str,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<RemoteCommandOutput, ToolError> {
    let ws_quoted = ssh_shell_quote(host.workspace_root());
    let remote_cmd = format!("cd {ws_quoted} && {command}");
    run_remote_raw(host, &remote_cmd, None, timeout, cancel).await
}

async fn run_remote_raw(
    host: &RemoteHost,
    remote_cmd: &str,
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<RemoteCommandOutput, ToolError> {
    if host.destination().is_empty() {
        return Err(ToolError::InvalidInput(
            "remote host address is empty".to_string(),
        ));
    }
    let mut cmd = build_ssh_cmd(host);
    cmd.arg(remote_cmd)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if stdin_bytes.is_some() {
        cmd.stdin(std::process::Stdio::piped());
    } else {
        cmd.stdin(std::process::Stdio::null());
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| ToolError::Execution(format!("failed to spawn ssh: {e}")))?;

    if let Some(bytes) = stdin_bytes
        && let Some(mut stdin) = child.stdin.take()
    {
        stdin
            .write_all(bytes)
            .await
            .map_err(|e| ToolError::Execution(format!("ssh stdin write failed: {e}")))?;
        let _ = stdin.shutdown().await;
    }

    let fut = child.wait_with_output();
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(ToolError::Cancelled),
        _ = tokio::time::sleep(timeout) => Err(ToolError::Execution(format!(
            "remote SSH command timed out after {}s",
            timeout.as_secs()
        ))),
        res = fut => {
            let output = res.map_err(|e| ToolError::Execution(format!("ssh wait failed: {e}")))?;
            Ok(RemoteCommandOutput {
                exit_code: output.status.code().unwrap_or(-1),
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            })
        }
    }
}

/// Returns the 4 Agent tools scoped to a configured [`RemoteHost`] workspace:
/// `remote_list_dir`, `remote_read_file`, `remote_write_file`, `remote_run_command`.
pub fn remote_workspace_tools(host: RemoteHost) -> Vec<Arc<dyn Tool>> {
    let host = Arc::new(host);
    vec![
        Arc::new(RemoteListDirTool { host: host.clone() }),
        Arc::new(RemoteReadFileTool { host: host.clone() }),
        Arc::new(RemoteWriteFileTool { host: host.clone() }),
        Arc::new(RemoteRunCommandTool { host }),
    ]
}

struct RemoteListDirTool {
    host: Arc<RemoteHost>,
}

#[async_trait]
impl Tool for RemoteListDirTool {
    fn parallel_read(&self) -> bool {
        true
    }
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "remote_list_dir".to_string(),
            description: format!(
                "List files and directories inside remote SSH workspace `{}:{}`.",
                self.host.destination(),
                self.host.workspace_root()
            ),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative directory path (default `.`)." }
                },
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let rel = input.get("path").and_then(Value::as_str).unwrap_or(".");
        let _ = resolve_remote_rel_path(self.host.workspace_root(), rel)?;
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let rel = input.get("path").and_then(Value::as_str).unwrap_or(".");
        let entries = list_remote_dir(&self.host, rel, &ctx.cancel).await?;
        let text = entries
            .iter()
            .map(|e| {
                if e.is_dir {
                    format!("{}/", e.name)
                } else {
                    e.name.clone()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        Ok(ToolOutput {
            content: if text.is_empty() {
                "(empty directory)".to_string()
            } else {
                text
            },
            is_error: false,
            metadata: serde_json::to_value(&entries).ok(),
        })
    }
}

struct RemoteReadFileTool {
    host: Arc<RemoteHost>,
}

#[async_trait]
impl Tool for RemoteReadFileTool {
    fn parallel_read(&self) -> bool {
        true
    }
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "remote_read_file".to_string(),
            description: format!(
                "Read a file inside remote SSH workspace `{}:{}`.",
                self.host.destination(),
                self.host.workspace_root()
            ),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative file path on the remote host." }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let rel = input.get("path").and_then(Value::as_str).unwrap_or("");
        if rel.trim().is_empty() {
            return Err(ToolError::InvalidInput(
                "`path` must not be empty".to_string(),
            ));
        }
        let _ = resolve_remote_rel_path(self.host.workspace_root(), rel)?;
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let rel = input["path"].as_str().unwrap_or("");
        let body = read_remote_file(&self.host, rel, &ctx.cancel).await?;
        Ok(ToolOutput {
            content: body,
            is_error: false,
            metadata: None,
        })
    }
}

struct RemoteWriteFileTool {
    host: Arc<RemoteHost>,
}

#[async_trait]
impl Tool for RemoteWriteFileTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "remote_write_file".to_string(),
            description: format!(
                "Write UTF-8 content to a file inside remote SSH workspace `{}:{}`.",
                self.host.destination(),
                self.host.workspace_root()
            ),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["path", "content"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let rel = input.get("path").and_then(Value::as_str).unwrap_or("");
        if rel.trim().is_empty() {
            return Err(ToolError::InvalidInput(
                "`path` must not be empty".to_string(),
            ));
        }
        let full = resolve_remote_rel_path(self.host.workspace_root(), rel)?;
        Ok(ToolPreparation::NeedsExecutionApproval {
            summary: format!("Write remote file `{}:{full}`", self.host.destination()),
            detail: input.clone(),
        })
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let rel = input["path"].as_str().unwrap_or("");
        let content = input["content"].as_str().unwrap_or("");
        write_remote_file(&self.host, rel, content, &ctx.cancel).await?;
        Ok(ToolOutput {
            content: format!(
                "Wrote {} bytes to `{}:{rel}`.",
                content.len(),
                self.host.destination()
            ),
            is_error: false,
            metadata: None,
        })
    }
}

struct RemoteRunCommandTool {
    host: Arc<RemoteHost>,
}

#[async_trait]
impl Tool for RemoteRunCommandTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "remote_run_command".to_string(),
            description: format!(
                "Run a shell command inside remote SSH workspace `{}:{}`.",
                self.host.destination(),
                self.host.workspace_root()
            ),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "timeout_seconds": { "type": "integer", "minimum": 1, "maximum": 600 }
                },
                "required": ["command"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let command = input
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if command.is_empty() {
            return Err(ToolError::InvalidInput(
                "`command` must not be empty".to_string(),
            ));
        }
        Ok(ToolPreparation::NeedsExecutionApproval {
            summary: format!("SSH `{}`: {command}", self.host.destination()),
            detail: input.clone(),
        })
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let command = input["command"].as_str().unwrap_or("").trim();
        let secs = input
            .get("timeout_seconds")
            .and_then(Value::as_u64)
            .unwrap_or(60)
            .clamp(1, 600);
        let out =
            run_remote_command(&self.host, command, Duration::from_secs(secs), &ctx.cancel).await?;
        let mut combined = String::new();
        if !out.stdout.is_empty() {
            combined.push_str(&out.stdout);
        }
        if !out.stderr.is_empty() {
            if !combined.is_empty() && !combined.ends_with('\n') {
                combined.push('\n');
            }
            combined.push_str("[stderr]\n");
            combined.push_str(&out.stderr);
        }
        if combined.is_empty() {
            combined = format!("(exit code {})", out.exit_code);
        }
        Ok(ToolOutput {
            content: combined,
            is_error: out.exit_code != 0,
            metadata: Some(json!({ "exit_code": out.exit_code })),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_host_destination_formats_with_and_without_user() {
        let with_user = RemoteHost {
            id: "prod".into(),
            name: "Prod".into(),
            host: "10.0.0.8".into(),
            port: 2222,
            user: "ubuntu".into(),
            remote_path: "/srv/app".into(),
        };
        assert_eq!(with_user.destination(), "ubuntu@10.0.0.8");

        let bare = RemoteHost {
            user: String::new(),
            ..with_user
        };
        assert_eq!(bare.destination(), "10.0.0.8");
    }

    #[test]
    fn remote_path_and_quoting_reject_traversal_and_escape_quotes() {
        assert_eq!(
            resolve_remote_rel_path("/srv/app", "src/main.rs").unwrap(),
            "/srv/app/src/main.rs"
        );
        assert!(resolve_remote_rel_path("/srv/app", "../etc/passwd").is_err());
        assert!(resolve_remote_rel_path("/srv/app", "/etc/passwd").is_err());
        assert_eq!(ssh_shell_quote("a'b"), "'a'\\''b'");
    }

    #[test]
    fn parses_ls_entries_directories_first() {
        let entries = parse_ls_entries("Cargo.toml\nsrc/\nREADME.md\ntests/\n");
        assert_eq!(entries.len(), 4);
        assert!(entries[0].is_dir && entries[0].name == "src");
        assert!(entries[1].is_dir && entries[1].name == "tests");
        assert!(!entries[2].is_dir && entries[2].name == "Cargo.toml");
    }
}
