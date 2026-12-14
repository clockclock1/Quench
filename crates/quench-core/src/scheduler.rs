//! Persisted recurring scheduled tasks (`ScheduledStore`).
//!
//! Stores interval-based agent tasks in `<data_root>/scheduled_tasks.json`. The desktop bridge
//! ticks periodically and launches due tasks without blocking the UI thread.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::CoreError;

const SCHEDULED_FILE: &str = "scheduled_tasks.json";

/// One recurring scheduled agent prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledTask {
    /// Stable identifier (`sched-<n>` or user slug).
    pub id: String,
    /// Human-readable task name.
    pub name: String,
    /// Target workspace directory.
    pub workspace: PathBuf,
    /// Prompt dispatched to the agent when due.
    pub prompt: String,
    /// Recurrence interval in minutes (minimum 1).
    pub interval_minutes: u64,
    /// Whether the scheduler should run this task automatically.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Epoch milliseconds of the last completed trigger, if any.
    #[serde(default)]
    pub last_run_ms: Option<u64>,
    /// Short summary of the last trigger (`ok`, error text, etc.).
    #[serde(default)]
    pub last_status: Option<String>,
}

fn default_true() -> bool {
    true
}

impl ScheduledTask {
    /// Returns `true` when this task is enabled and its interval has elapsed at `now_ms`.
    pub fn is_due(&self, now_ms: u64) -> bool {
        if !self.enabled {
            return false;
        }
        let interval_ms = self.interval_minutes.max(1).saturating_mul(60_000);
        match self.last_run_ms {
            None => true,
            Some(prev) => now_ms.saturating_sub(prev) >= interval_ms,
        }
    }
}

/// Current epoch milliseconds.
pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// File-backed store for [`ScheduledTask`] items.
#[derive(Debug, Clone)]
pub struct ScheduledStore {
    path: PathBuf,
}

impl ScheduledStore {
    /// Opens a store rooted at `root` (`<root>/scheduled_tasks.json`).
    pub fn open(root: impl Into<PathBuf>) -> Self {
        Self {
            path: root.into().join(SCHEDULED_FILE),
        }
    }

    /// Opens the store in Quench's platform data directory.
    pub fn default_location() -> Result<Self, CoreError> {
        Ok(Self::open(crate::paths::data_root()?))
    }

    /// Path to the JSON file on disk.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Loads every persisted scheduled task.
    pub fn load_tasks(&self) -> Result<Vec<ScheduledTask>, CoreError> {
        let raw = match std::fs::read_to_string(&self.path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(CoreError::Config(format!(
                    "failed to read scheduled tasks `{}`: {err}",
                    self.path.display()
                )));
            }
        };
        if raw.trim().is_empty() {
            return Ok(Vec::new());
        }
        serde_json::from_str(&raw).map_err(|err| {
            CoreError::Config(format!(
                "failed to parse scheduled tasks `{}`: {err}",
                self.path.display()
            ))
        })
    }

    /// Atomically persists the full list of scheduled tasks.
    pub fn save_tasks(&self, tasks: &[ScheduledTask]) -> Result<(), CoreError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| {
                CoreError::Config(format!("failed to create `{}`: {err}", parent.display()))
            })?;
        }
        let json = serde_json::to_string_pretty(tasks).map_err(|err| {
            CoreError::Config(format!("failed to serialize scheduled tasks: {err}"))
        })?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, format!("{json}\n")).map_err(|err| {
            CoreError::Config(format!("failed to write `{}`: {err}", tmp.display()))
        })?;
        #[cfg(windows)]
        if self.path.exists() {
            let _ = std::fs::remove_file(&self.path);
        }
        std::fs::rename(&tmp, &self.path)
            .or_else(|_| std::fs::write(&self.path, format!("{json}\n")))
            .map_err(|err| {
                CoreError::Config(format!(
                    "failed to replace `{}`: {err}",
                    self.path.display()
                ))
            })
    }

    /// Inserts or replaces one task by `task.id`.
    pub fn upsert_task(&self, mut task: ScheduledTask) -> Result<Vec<ScheduledTask>, CoreError> {
        task.interval_minutes = task.interval_minutes.max(1);
        let mut tasks = self.load_tasks()?;
        if let Some(existing) = tasks.iter_mut().find(|t| t.id == task.id) {
            *existing = task;
        } else {
            tasks.push(task);
        }
        self.save_tasks(&tasks)?;
        Ok(tasks)
    }

    /// Deletes one task by `id`.
    pub fn delete_task(&self, id: &str) -> Result<Vec<ScheduledTask>, CoreError> {
        let mut tasks = self.load_tasks()?;
        tasks.retain(|t| t.id != id);
        self.save_tasks(&tasks)?;
        Ok(tasks)
    }

    /// Marks `id` as triggered at `now_ms` with `status`.
    pub fn mark_run(
        &self,
        id: &str,
        now_ms: u64,
        status: impl Into<String>,
    ) -> Result<Vec<ScheduledTask>, CoreError> {
        let mut tasks = self.load_tasks()?;
        if let Some(task) = tasks.iter_mut().find(|t| t.id == id) {
            task.last_run_ms = Some(now_ms);
            task.last_status = Some(status.into());
        }
        self.save_tasks(&tasks)?;
        Ok(tasks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheduled_store_round_trips_and_evaluates_due_state() {
        let dir = tempfile::tempdir().unwrap();
        let store = ScheduledStore::open(dir.path());
        assert!(store.load_tasks().unwrap().is_empty());

        let task = ScheduledTask {
            id: "nightly-tests".into(),
            name: "Nightly Tests".into(),
            workspace: dir.path().to_path_buf(),
            prompt: "Run cargo test".into(),
            interval_minutes: 60,
            enabled: true,
            last_run_ms: None,
            last_status: None,
        };
        assert!(task.is_due(1_000));
        let tasks = store.upsert_task(task).unwrap();
        assert_eq!(tasks.len(), 1);

        let after_run = store.mark_run("nightly-tests", 10_000, "queued").unwrap();
        assert!(!after_run[0].is_due(10_000 + 30 * 60_000));
        assert!(after_run[0].is_due(10_000 + 60 * 60_000));

        let after_del = store.delete_task("nightly-tests").unwrap();
        assert!(after_del.is_empty());
    }
}
