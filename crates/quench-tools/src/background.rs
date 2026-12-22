//! Long-running background shell task manager (`TaskDock` backend).
//!
//! Unlike `run_command` (which blocks one tool step until exit or timeout), background tasks let
//! dev servers, file watchers and long builds stay alive alongside the conversation. Every child
//! process is spawned with `kill_on_drop(true)` and terminated via process-tree kill on stop
//! (`taskkill /T /F` on Windows, `killpg` / `kill` on Unix) so no orphan processes leak.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
#[cfg(windows)]
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use crate::error::ToolError;
use crate::sandbox::WorkspaceRoot;
#[cfg(windows)]
use crate::shell_env::hide_console_window;
use crate::shell_env::{HostEnvironment, build_default_one_shot_command, build_one_shot_command};

/// Maximum log bytes retained in memory per background task.
pub const MAX_BG_LOG_BYTES: usize = 64 * 1024;
/// Maximum number of concurrent background tasks allowed at once.
pub const MAX_CONCURRENT_BG_TASKS: usize = 8;

/// Snapshot of one background task suitable for UI rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundTaskInfo {
    /// Stable task identifier (`bg-1`, `bg-2`, ...).
    pub id: String,
    /// Original shell command string.
    pub command: String,
    /// Human-readable shell label (e.g. `PowerShell 7.7.1 (pwsh)` or `Windows PowerShell 5.1`).
    #[serde(default)]
    pub shell_name: String,
    /// Workspace directory the command runs in.
    pub workspace: PathBuf,
    /// OS process id, if known.
    pub pid: Option<u32>,
    /// `true` while the process is still running.
    pub running: bool,
    /// Process exit code once finished, if available.
    pub exit_code: Option<i32>,
    /// Epoch timestamp in milliseconds when the task started.
    pub started_at_ms: u64,
    /// Recent combined stdout/stderr log output (tail-truncated to [`MAX_BG_LOG_BYTES`]).
    pub logs: String,
}

struct TaskEntry {
    info: BackgroundTaskInfo,
    stop_tx: Option<oneshot::Sender<()>>,
}

/// Thread-safe registry of long-running background shell tasks.
#[derive(Clone, Default)]
pub struct BackgroundTaskManager {
    inner: Arc<Mutex<BTreeMap<String, TaskEntry>>>,
    next_id: Arc<AtomicU64>,
    on_change: Option<mpsc::UnboundedSender<String>>,
}

impl std::fmt::Debug for BackgroundTaskManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.inner.lock().map(|m| m.len()).unwrap_or(0);
        f.debug_struct("BackgroundTaskManager")
            .field("tasks", &count)
            .finish()
    }
}

impl BackgroundTaskManager {
    /// Creates an empty manager.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a manager that pushes the affected `bg-N` task id whenever logs arrive or task
    /// state changes.
    pub fn with_notifier(on_change: mpsc::UnboundedSender<String>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(BTreeMap::new())),
            next_id: Arc::new(AtomicU64::new(0)),
            on_change: Some(on_change),
        }
    }

    /// Spawns `command` inside `workspace` using the default shell and tracks its live output
    /// until exit or [`Self::stop`].
    pub fn start(&self, workspace: &Path, command: &str) -> Result<BackgroundTaskInfo, ToolError> {
        self.start_with_shell(workspace, command, None)
    }

    /// Spawns `command` inside `workspace` using an optional detected shell id (e.g. `pwsh`,
    /// `powershell`, `cmd`, `git-bash`, `zsh`, `bash`) with `CREATE_NO_WINDOW` on Windows.
    pub fn start_with_shell(
        &self,
        workspace: &Path,
        command: &str,
        shell_id: Option<&str>,
    ) -> Result<BackgroundTaskInfo, ToolError> {
        let trimmed = command.trim();
        if trimmed.is_empty() {
            return Err(ToolError::InvalidInput(
                "background command must not be empty".to_string(),
            ));
        }
        let root = WorkspaceRoot::new(workspace)?;
        let cwd = root.root().to_path_buf();

        {
            let guard = self
                .inner
                .lock()
                .map_err(|_| ToolError::Execution("task manager lock poisoned".to_string()))?;
            let running = guard.values().filter(|e| e.info.running).count();
            if running >= MAX_CONCURRENT_BG_TASKS {
                return Err(ToolError::Execution(format!(
                    "at most {MAX_CONCURRENT_BG_TASKS} concurrent background tasks may run at once"
                )));
            }
        }

        let env = HostEnvironment::detect();
        let selected_shell = shell_id
            .and_then(|id| env.find_shell(id))
            .or_else(|| env.default_tool_shell());
        let shell_name = selected_shell
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "Shell".to_string());

        let mut cmd = match selected_shell {
            Some(shell) => build_one_shot_command(shell, &cwd, trimmed),
            None => build_default_one_shot_command(&cwd, trimmed),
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
            .map_err(|err| ToolError::Execution(format!("failed to spawn `{trimmed}`: {err}")))?;
        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let seq = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let id = format!("bg-{seq}");
        let info = BackgroundTaskInfo {
            id: id.clone(),
            command: trimmed.to_string(),
            shell_name,
            workspace: cwd,
            pid,
            running: true,
            exit_code: None,
            started_at_ms: now_ms(),
            logs: String::new(),
        };

        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| ToolError::Execution("task manager lock poisoned".to_string()))?;
            guard.insert(
                id.clone(),
                TaskEntry {
                    info: info.clone(),
                    stop_tx: Some(stop_tx),
                },
            );
        }

        if let Some(out) = stdout {
            spawn_log_reader(self.inner.clone(), self.on_change.clone(), id.clone(), out);
        }
        if let Some(err) = stderr {
            spawn_log_reader(self.inner.clone(), self.on_change.clone(), id.clone(), err);
        }

        let inner = self.inner.clone();
        let on_change = self.on_change.clone();
        let task_id = id.clone();
        tokio::spawn(async move {
            let exit_code = tokio::select! {
                status = child.wait() => status.ok().and_then(|s| s.code()),
                _ = stop_rx => {
                    terminate_process_tree(&mut child).await;
                    None
                }
            };
            if let Ok(mut guard) = inner.lock()
                && let Some(entry) = guard.get_mut(&task_id)
            {
                entry.info.running = false;
                entry.info.exit_code = exit_code;
                entry.stop_tx = None;
            }
            if let Some(tx) = &on_change {
                let _ = tx.send(task_id);
            }
        });

        if let Some(tx) = &self.on_change {
            let _ = tx.send(id.clone());
        }
        Ok(info)
    }

    /// Returns snapshots of all tracked tasks, newest first.
    pub fn list(&self) -> Vec<BackgroundTaskInfo> {
        let Ok(guard) = self.inner.lock() else {
            return Vec::new();
        };
        let mut items: Vec<BackgroundTaskInfo> =
            guard.values().map(|entry| entry.info.clone()).collect();
        items.sort_by_key(|b| std::cmp::Reverse(b.started_at_ms));
        items
    }

    /// Stops one running task by id, returning `true` if a stop signal was sent.
    pub fn stop(&self, id: &str) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        if let Some(entry) = guard.get_mut(id)
            && let Some(tx) = entry.stop_tx.take()
        {
            let _ = tx.send(());
            entry.info.running = false;
            return true;
        }
        false
    }

    /// Removes a finished task from the list; stops it first if still running.
    pub fn remove(&self, id: &str) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        if let Some(mut entry) = guard.remove(id) {
            if let Some(tx) = entry.stop_tx.take() {
                let _ = tx.send(());
            }
            return true;
        }
        false
    }

    /// Terminates every running task (called when the bridge shuts down).
    pub fn stop_all(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            for entry in guard.values_mut() {
                if let Some(tx) = entry.stop_tx.take() {
                    let _ = tx.send(());
                }
                entry.info.running = false;
            }
        }
    }
}

fn spawn_log_reader<R>(
    inner: Arc<Mutex<BTreeMap<String, TaskEntry>>>,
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
                    let chunk = String::from_utf8_lossy(&buf[..n]);
                    let clean = crate::terminal::strip_ansi_and_cr(&chunk);
                    if let Ok(mut guard) = inner.lock()
                        && let Some(entry) = guard.get_mut(&id)
                    {
                        entry.info.logs.push_str(&clean);
                        if entry.info.logs.len() > MAX_BG_LOG_BYTES {
                            let trim_at = entry.info.logs.len() - MAX_BG_LOG_BYTES;
                            let mut start = trim_at;
                            while start < entry.info.logs.len()
                                && !entry.info.logs.is_char_boundary(start)
                            {
                                start += 1;
                            }
                            entry.info.logs.drain(..start);
                        }
                    }
                    if let Some(tx) = &on_change {
                        let _ = tx.send(id.clone());
                    }
                }
            }
        }
    });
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

    #[tokio::test]
    async fn background_task_runs_captures_logs_and_stops_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mgr = BackgroundTaskManager::new();
        let cmd = if cfg!(windows) {
            "Write-Output 'hello-bg'; Start-Sleep -Seconds 30"
        } else {
            "echo hello-bg; sleep 30"
        };
        let started = mgr.start(dir.path(), cmd).expect("start bg");
        assert!(started.running);
        assert!(started.id.starts_with("bg-"));

        // Wait briefly for initial stdout capture.
        let mut saw_output = false;
        for _ in 0..30 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            if let Some(task) = mgr.list().into_iter().find(|t| t.id == started.id)
                && task.logs.contains("hello-bg")
            {
                saw_output = true;
                break;
            }
        }
        assert!(saw_output, "expected hello-bg in background task logs");
        assert!(mgr.stop(&started.id));
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let stopped = mgr
            .list()
            .into_iter()
            .find(|t| t.id == started.id)
            .expect("task entry");
        assert!(!stopped.running);
    }
}
