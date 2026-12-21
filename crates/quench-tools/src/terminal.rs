//! Native interactive terminal session manager (multi-tab persistent shells, zero console popups).
//!
//! Each terminal tab keeps a persistent shell subprocess alive (PowerShell 7 `pwsh`, Windows
//! PowerShell 5.1, `cmd.exe`, Git Bash, `zsh`, `bash`, `fish`, or `sh`) with piped stdin/stdout/
//! stderr, `CREATE_NO_WINDOW` on Windows, `kill_on_drop(true)`, and full process-tree teardown on
//! close or restart.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use crate::error::ToolError;
use crate::sandbox::WorkspaceRoot;
use crate::shell_env::{DetectedShell, HostEnvironment, ShellKind, hide_console_window};

/// Maximum number of concurrent built-in interactive terminal tabs.
pub const MAX_TERMINAL_SESSIONS: usize = 8;
/// Maximum UTF-8 log bytes kept in memory per terminal tab.
pub const MAX_TERMINAL_BUFFER_BYTES: usize = 256 * 1024;

/// Snapshot of one built-in terminal tab for UI rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSessionInfo {
    /// Stable tab identifier (`term-1`, `term-2`, ...).
    pub id: String,
    /// Compact tab title (e.g. `PowerShell 7` or `CMD`).
    pub title: String,
    /// Detected shell id (`pwsh`, `powershell`, `cmd`, `git-bash`, `zsh`, `bash`, `fish`, `sh`).
    pub shell_id: String,
    /// Full shell display name including version (e.g. `PowerShell 7.7.1 (pwsh)`).
    pub shell_name: String,
    /// Workspace root the terminal belongs to.
    pub workspace: PathBuf,
    /// Starting directory inside the workspace.
    pub cwd: PathBuf,
    /// OS process id of the shell subprocess, when known.
    pub pid: Option<u32>,
    /// `true` while the shell subprocess is alive.
    pub running: bool,
    /// Exit code once terminated, if available.
    pub exit_code: Option<i32>,
    /// Epoch timestamp in milliseconds when the tab was created.
    pub created_at_ms: u64,
    /// Combined cleaned stdout/stderr transcript (tail-truncated to [`MAX_TERMINAL_BUFFER_BYTES`]).
    pub output: String,
}

struct TerminalEntry {
    info: TerminalSessionInfo,
    stdin_tx: Option<mpsc::UnboundedSender<String>>,
    stop_tx: Option<oneshot::Sender<()>>,
}

/// Thread-safe manager for built-in persistent interactive terminal sessions.
#[derive(Clone, Default)]
pub struct TerminalManager {
    inner: Arc<Mutex<BTreeMap<String, TerminalEntry>>>,
    next_id: Arc<AtomicU64>,
    on_change: Option<mpsc::UnboundedSender<String>>,
}

impl std::fmt::Debug for TerminalManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.inner.lock().map(|m| m.len()).unwrap_or(0);
        f.debug_struct("TerminalManager")
            .field("sessions", &count)
            .finish()
    }
}

impl TerminalManager {
    /// Creates an empty terminal manager without change notifications.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a terminal manager that pushes the affected `term-N` id whenever output arrives or
    /// process state changes.
    pub fn with_notifier(on_change: mpsc::UnboundedSender<String>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(BTreeMap::new())),
            next_id: Arc::new(AtomicU64::new(0)),
            on_change: Some(on_change),
        }
    }

    /// Opens a new persistent interactive shell tab rooted inside `workspace` (optionally at
    /// `rel_cwd`), using `shell_id` or the host's recommended interactive shell.
    pub fn open(
        &self,
        workspace: &Path,
        rel_cwd: Option<&str>,
        shell_id: Option<&str>,
    ) -> Result<TerminalSessionInfo, ToolError> {
        let root = WorkspaceRoot::new(workspace)?;
        let target_rel = rel_cwd.filter(|s| !s.trim().is_empty()).unwrap_or(".");
        let resolved = root.resolve_existing(Path::new(target_rel))?;
        let cwd = if resolved.is_file() {
            resolved
                .parent()
                .unwrap_or_else(|| root.root())
                .to_path_buf()
        } else {
            resolved
        };

        {
            let guard = self
                .inner
                .lock()
                .map_err(|_| ToolError::Execution("terminal manager lock poisoned".to_string()))?;
            if guard.len() >= MAX_TERMINAL_SESSIONS {
                return Err(ToolError::Execution(format!(
                    "at most {MAX_TERMINAL_SESSIONS} terminal tabs may be open at once"
                )));
            }
        }

        let env = HostEnvironment::detect();
        let shell = shell_id
            .filter(|s| !s.trim().is_empty())
            .and_then(|id| env.find_shell(id))
            .or_else(|| env.default_interactive_shell())
            .cloned()
            .ok_or_else(|| {
                ToolError::Execution("no usable shell found on this host".to_string())
            })?;

        let seq = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let id = format!("term-{seq}");
        let created_at_ms = now_ms();
        self.spawn_into_slot(
            id,
            root.root().to_path_buf(),
            cwd,
            shell,
            created_at_ms,
            None,
        )
    }

    /// Writes one command/input line to the running terminal's stdin and echoes it into the log.
    pub fn send_input(&self, id: &str, line: &str) -> Result<(), ToolError> {
        let (stdin_tx, prompt_prefix) = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| ToolError::Execution("terminal manager lock poisoned".to_string()))?;
            let entry = guard
                .get_mut(id)
                .ok_or_else(|| ToolError::InvalidInput(format!("terminal `{id}` not found")))?;
            if !entry.info.running {
                return Err(ToolError::Execution(format!(
                    "terminal `{id}` has exited; restart it to run commands"
                )));
            }
            let tx = entry
                .stdin_tx
                .clone()
                .ok_or_else(|| ToolError::Execution(format!("terminal `{id}` stdin closed")))?;
            let prefix = match entry.info.shell_id.as_str() {
                "pwsh" | "powershell" => "PS> ",
                "cmd" => "> ",
                _ => "$ ",
            };
            if !entry.info.output.is_empty() && !entry.info.output.ends_with('\n') {
                entry.info.output.push('\n');
            }
            append_bounded(&mut entry.info.output, &format!("{prefix}{line}\n"));
            (tx, prefix)
        };
        let _ = prompt_prefix;
        stdin_tx.send(line.to_string()).map_err(|_| {
            ToolError::Execution(format!("terminal `{id}` is no longer accepting input"))
        })?;
        self.notify(id);
        Ok(())
    }

    /// Kills the current shell subprocess (like Ctrl+C / reset) and respawns a clean shell in the
    /// same tab and working directory.
    pub fn restart(&self, id: &str) -> Result<TerminalSessionInfo, ToolError> {
        let (workspace, cwd, shell_id, created_at_ms, prev_output) = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| ToolError::Execution("terminal manager lock poisoned".to_string()))?;
            let entry = guard
                .get_mut(id)
                .ok_or_else(|| ToolError::InvalidInput(format!("terminal `{id}` not found")))?;
            if let Some(tx) = entry.stop_tx.take() {
                let _ = tx.send(());
            }
            entry.stdin_tx = None;
            entry.info.running = false;
            (
                entry.info.workspace.clone(),
                entry.info.cwd.clone(),
                entry.info.shell_id.clone(),
                entry.info.created_at_ms,
                entry.info.output.clone(),
            )
        };

        let env = HostEnvironment::detect();
        let shell = env
            .find_shell(&shell_id)
            .or_else(|| env.default_interactive_shell())
            .cloned()
            .ok_or_else(|| {
                ToolError::Execution("no usable shell found on this host".to_string())
            })?;

        let mut notice = prev_output;
        if !notice.is_empty() && !notice.ends_with('\n') {
            notice.push('\n');
        }
        append_bounded(&mut notice, "--- terminal restarted ---\n");

        self.spawn_into_slot(
            id.to_string(),
            workspace,
            cwd,
            shell,
            created_at_ms,
            Some(notice),
        )
    }

    /// Clears the output buffer of one terminal tab.
    pub fn clear(&self, id: &str) -> bool {
        let changed = if let Ok(mut guard) = self.inner.lock() {
            if let Some(entry) = guard.get_mut(id) {
                entry.info.output.clear();
                true
            } else {
                false
            }
        } else {
            false
        };
        if changed {
            self.notify(id);
        }
        changed
    }

    /// Stops and removes a terminal tab.
    pub fn close(&self, id: &str) -> bool {
        let removed = if let Ok(mut guard) = self.inner.lock() {
            if let Some(mut entry) = guard.remove(id) {
                entry.stdin_tx = None;
                if let Some(tx) = entry.stop_tx.take() {
                    let _ = tx.send(());
                }
                true
            } else {
                false
            }
        } else {
            false
        };
        if removed {
            self.notify(id);
        }
        removed
    }

    /// Returns all open terminal tabs ordered by creation time.
    pub fn list(&self) -> Vec<TerminalSessionInfo> {
        let Ok(guard) = self.inner.lock() else {
            return Vec::new();
        };
        let mut items: Vec<TerminalSessionInfo> = guard.values().map(|e| e.info.clone()).collect();
        items.sort_by_key(|t| (t.created_at_ms, t.id.clone()));
        items
    }

    /// Stops every open terminal subprocess (called on bridge shutdown).
    pub fn close_all(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            for entry in guard.values_mut() {
                entry.stdin_tx = None;
                if let Some(tx) = entry.stop_tx.take() {
                    let _ = tx.send(());
                }
                entry.info.running = false;
            }
            guard.clear();
        }
    }

    fn notify(&self, id: &str) {
        if let Some(tx) = &self.on_change {
            let _ = tx.send(id.to_string());
        }
    }

    fn spawn_into_slot(
        &self,
        id: String,
        workspace: PathBuf,
        cwd: PathBuf,
        shell: DetectedShell,
        created_at_ms: u64,
        existing_output: Option<String>,
    ) -> Result<TerminalSessionInfo, ToolError> {
        let mut cmd = build_interactive_shell(&shell, &cwd);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }

        let mut child = cmd.spawn().map_err(|err| {
            ToolError::Execution(format!("failed to start `{}`: {err}", shell.name))
        })?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let banner = format!("[{} · {}]\n", shell.name, cwd.display());
        let mut output = existing_output.unwrap_or_default();
        append_bounded(&mut output, &banner);

        let info = TerminalSessionInfo {
            id: id.clone(),
            title: shell.kind.short_label().to_string(),
            shell_id: shell.id.clone(),
            shell_name: shell.name.clone(),
            workspace,
            cwd,
            pid,
            running: true,
            exit_code: None,
            created_at_ms,
            output,
        };

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();

        {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| ToolError::Execution("terminal manager lock poisoned".to_string()))?;
            guard.insert(
                id.clone(),
                TerminalEntry {
                    info: info.clone(),
                    stdin_tx: Some(stdin_tx),
                    stop_tx: Some(stop_tx),
                },
            );
        }

        // Prime PowerShell sessions with UTF-8 encoding silently before user commands arrive.
        let init_line = interactive_init_line(shell.kind);
        if let Some(mut child_stdin) = stdin {
            tokio::spawn(async move {
                if let Some(init) = init_line {
                    let _ = child_stdin.write_all(init.as_bytes()).await;
                    let _ = child_stdin.write_all(b"\n").await;
                    let _ = child_stdin.flush().await;
                }
                while let Some(line) = stdin_rx.recv().await {
                    if child_stdin.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                    if child_stdin.write_all(b"\n").await.is_err() {
                        break;
                    }
                    if child_stdin.flush().await.is_err() {
                        break;
                    }
                }
            });
        }

        if let Some(out) = stdout {
            spawn_output_reader(self.inner.clone(), self.on_change.clone(), id.clone(), out);
        }
        if let Some(err) = stderr {
            spawn_output_reader(self.inner.clone(), self.on_change.clone(), id.clone(), err);
        }

        let inner = self.inner.clone();
        let on_change = self.on_change.clone();
        let term_id = id.clone();
        tokio::spawn(async move {
            let exit_code = tokio::select! {
                status = child.wait() => status.ok().and_then(|s| s.code()),
                _ = stop_rx => {
                    terminate_process_tree(&mut child).await;
                    None
                }
            };
            if let Ok(mut guard) = inner.lock()
                && let Some(entry) = guard.get_mut(&term_id)
                && entry.info.pid == pid
            {
                entry.info.running = false;
                entry.info.exit_code = exit_code;
                entry.stdin_tx = None;
                entry.stop_tx = None;
                let note = match exit_code {
                    Some(code) => format!("\n[process exited with code {code}]\n"),
                    None => "\n[process stopped]\n".to_string(),
                };
                append_bounded(&mut entry.info.output, &note);
            }
            if let Some(tx) = &on_change {
                let _ = tx.send(term_id);
            }
        });

        self.notify(&id);
        Ok(info)
    }
}

fn build_interactive_shell(shell: &DetectedShell, cwd: &Path) -> Command {
    let mut cmd = Command::new(&shell.program);
    match shell.kind {
        ShellKind::WindowsPowerShell | ShellKind::PowerShellCore => {
            cmd.args(["-NoLogo", "-NoProfile", "-NoExit", "-Command", "-"]);
        }
        ShellKind::Cmd => {
            cmd.args(["/Q", "/K", "chcp 65001 >nul"]);
        }
        ShellKind::GitBash | ShellKind::Bash => {
            cmd.args(["--noprofile", "--norc"]);
            cmd.env("LANG", "C.UTF-8");
        }
        ShellKind::Zsh => {
            cmd.arg("-f");
            cmd.env("LANG", "C.UTF-8");
        }
        ShellKind::Fish => {
            cmd.arg("--no-config");
            cmd.env("LANG", "C.UTF-8");
        }
        ShellKind::Sh => {
            cmd.env("LANG", "C.UTF-8");
        }
        ShellKind::Wsl => {
            cmd.args(["--", "sh"]);
        }
    }
    cmd.current_dir(cwd);
    hide_console_window(&mut cmd);
    cmd
}

fn interactive_init_line(kind: ShellKind) -> Option<&'static str> {
    #[cfg(windows)]
    {
        if kind.is_powershell() {
            return Some(
                "[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false); \
                 [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); \
                 $OutputEncoding = [Console]::OutputEncoding",
            );
        }
    }
    #[cfg(not(windows))]
    {
        let _ = kind;
    }
    None
}

fn spawn_output_reader<R>(
    inner: Arc<Mutex<BTreeMap<String, TerminalEntry>>>,
    on_change: Option<mpsc::UnboundedSender<String>>,
    id: String,
    mut reader: R,
) where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let raw = String::from_utf8_lossy(&buf[..n]);
                    let cleaned = strip_ansi_and_cr(&raw);
                    if cleaned.is_empty() {
                        continue;
                    }
                    if let Ok(mut guard) = inner.lock()
                        && let Some(entry) = guard.get_mut(&id)
                    {
                        append_bounded(&mut entry.info.output, &cleaned);
                    }
                    if let Some(tx) = &on_change {
                        let _ = tx.send(id.clone());
                    }
                }
            }
        }
    });
}

fn append_bounded(buf: &mut String, chunk: &str) {
    buf.push_str(chunk);
    if buf.len() > MAX_TERMINAL_BUFFER_BYTES {
        let mut start = buf.len() - MAX_TERMINAL_BUFFER_BYTES;
        while start < buf.len() && !buf.is_char_boundary(start) {
            start += 1;
        }
        buf.drain(..start);
    }
}

/// Strips ANSI CSI/OSC escape sequences and normalizes CRLF to LF for clean plain-text rendering.
pub fn strip_ansi_and_cr(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1B {
            i += 1;
            if i < bytes.len() && bytes[i] == b'[' {
                // CSI sequence: ESC [ ... final byte 0x40..=0x7E
                i += 1;
                while i < bytes.len() && !(0x40..=0x7E).contains(&bytes[i]) {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
                continue;
            }
            if i < bytes.len() && bytes[i] == b']' {
                // OSC sequence terminated by BEL or ST (ESC \)
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == 0x07 {
                        i += 1;
                        break;
                    }
                    if bytes[i] == 0x1B && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
                continue;
            }
            continue;
        }
        if bytes[i] == b'\r' {
            i += 1;
            continue;
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

async fn terminate_process_tree(child: &mut tokio::process::Child) {
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        let mut kill = Command::new("taskkill");
        kill.args(["/T", "/F", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_console_window(&mut kill);
        let _ = kill.status().await;
    }
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        unsafe {
            libc::killpg(pid as i32, libc::SIGKILL);
        }
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_ansi_removes_color_and_osc_codes() {
        let raw = "\x1b[32mhello\x1b[0m \x1b]0;title\x07world\r\n";
        assert_eq!(strip_ansi_and_cr(raw), "hello world\n");
    }

    #[tokio::test]
    async fn terminal_session_persists_state_captures_output_and_closes_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = TerminalManager::with_notifier(tx);

        let opened = mgr.open(dir.path(), None, None).expect("open terminal");
        assert!(opened.running);
        assert!(opened.id.starts_with("term-"));

        let cmd = if cfg!(windows) {
            "cd sub; Write-Output 'QUENCH_TERM_OK'"
        } else {
            "cd sub && echo QUENCH_TERM_OK"
        };
        mgr.send_input(&opened.id, cmd).expect("send input");

        let mut saw_marker = false;
        for _ in 0..50 {
            let _ = tokio::time::timeout(std::time::Duration::from_millis(100), rx.recv()).await;
            if let Some(s) = mgr.list().into_iter().find(|t| t.id == opened.id)
                && s.output.contains("QUENCH_TERM_OK")
            {
                saw_marker = true;
                break;
            }
        }
        assert!(saw_marker, "terminal output should contain command marker");

        assert!(mgr.close(&opened.id));
        assert!(mgr.list().is_empty());
    }
}
