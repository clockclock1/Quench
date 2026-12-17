//! Persisted recurring scheduled tasks (`ScheduledStore`) with full 5-field Cron
//! expression evaluation, per-task model/mode/permission overrides, and persisted Run History.
//!
//! Stores tasks in `<data_root>/scheduled_tasks.json` and execution logs in
//! `<data_root>/scheduled_runs.json`. The desktop bridge ticks periodically and launches
//! due tasks without blocking the UI thread.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::{AgentMode, PermissionMode};
use crate::error::CoreError;

const SCHEDULED_FILE: &str = "scheduled_tasks.json";
const SCHEDULED_RUNS_FILE: &str = "scheduled_runs.json";
const MAX_RUN_HISTORY: usize = 200;

/// Parsed standard 5-field UTC Cron schedule (`minute hour day_of_month month day_of_week`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    minutes: [bool; 60],
    hours: [bool; 24],
    days_of_month: [bool; 32], // 1..=31
    months: [bool; 13],        // 1..=12
    days_of_week: [bool; 7],   // 0=Sun..=6=Sat
}

impl CronSchedule {
    /// Parses a 5-field cron expression or standard alias (`@hourly`, `@daily`, `@weekly`).
    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        let normalized = match raw.trim() {
            "@hourly" => "0 * * * *",
            "@daily" | "@midnight" => "0 0 * * *",
            "@weekly" => "0 0 * * 0",
            "@monthly" => "0 0 1 * *",
            other => other,
        };
        let fields: Vec<&str> = normalized.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(CoreError::Config(format!(
                "invalid cron expression `{raw}`: expected 5 fields (min hour dom month dow)"
            )));
        }

        let mut minutes = [false; 60];
        let mut hours = [false; 24];
        let mut days_of_month = [false; 32];
        let mut months = [false; 13];
        let mut days_of_week = [false; 7];

        parse_cron_field(fields[0], 0, 59, &mut minutes)?;
        parse_cron_field(fields[1], 0, 23, &mut hours)?;
        parse_cron_field(fields[2], 1, 31, &mut days_of_month)?;
        parse_cron_field(fields[3], 1, 12, &mut months)?;
        // Accept 7 as Sunday alias alongside 0.
        let mut dow_raw = [false; 8];
        parse_cron_field(fields[4], 0, 7, &mut dow_raw)?;
        days_of_week.copy_from_slice(&dow_raw[..7]);
        if dow_raw[7] {
            days_of_week[0] = true;
        }

        Ok(Self {
            minutes,
            hours,
            days_of_month,
            months,
            days_of_week,
        })
    }

    /// Returns `true` if the UTC minute containing `epoch_ms` matches this schedule.
    pub fn matches_epoch_ms(&self, epoch_ms: u64) -> bool {
        let dt = epoch_ms_to_utc(epoch_ms);
        self.minutes[dt.minute as usize]
            && self.hours[dt.hour as usize]
            && self.days_of_month[dt.day as usize]
            && self.months[dt.month as usize]
            && self.days_of_week[dt.weekday as usize]
    }

    /// Computes the next matching epoch millisecond strictly after `after_ms` (within 366 days).
    pub fn next_run_after_ms(&self, after_ms: u64) -> Option<u64> {
        let start_minute = (after_ms / 60_000).saturating_add(1);
        // Cap search to 366 days of minutes (527,040 iterations max; runs in <2ms).
        for offset in 0..527_040u64 {
            let candidate_ms = start_minute.saturating_add(offset).saturating_mul(60_000);
            if self.matches_epoch_ms(candidate_ms) {
                return Some(candidate_ms);
            }
        }
        None
    }
}

fn parse_cron_field(
    field: &str,
    min: usize,
    max: usize,
    bits: &mut [bool],
) -> Result<(), CoreError> {
    for part in field.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(CoreError::Config(format!(
                "empty cron segment in `{field}`"
            )));
        }
        let (range_part, step) = match part.split_once('/') {
            Some((left, step_str)) => {
                let s: usize = step_str.parse().map_err(|_| {
                    CoreError::Config(format!("invalid cron step `{step_str}` in `{field}`"))
                })?;
                if s == 0 {
                    return Err(CoreError::Config(format!(
                        "cron step must be >= 1 in `{field}`"
                    )));
                }
                (left, s)
            }
            None => (part, 1),
        };
        let (start, end) = if range_part == "*" {
            (min, max)
        } else if let Some((a, b)) = range_part.split_once('-') {
            let lo: usize = a
                .parse()
                .map_err(|_| CoreError::Config(format!("invalid cron number `{a}`")))?;
            let hi: usize = b
                .parse()
                .map_err(|_| CoreError::Config(format!("invalid cron number `{b}`")))?;
            if lo < min || hi > max || lo > hi {
                return Err(CoreError::Config(format!(
                    "cron range `{lo}-{hi}` out of bounds {min}..={max}"
                )));
            }
            (lo, hi)
        } else {
            let val: usize = range_part
                .parse()
                .map_err(|_| CoreError::Config(format!("invalid cron value `{range_part}`")))?;
            if val < min || val > max {
                return Err(CoreError::Config(format!(
                    "cron value `{val}` out of bounds {min}..={max}"
                )));
            }
            (val, if step > 1 { max } else { val })
        };

        let mut cur = start;
        while cur <= end {
            bits[cur] = true;
            cur = cur.saturating_add(step);
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UtcFields {
    month: u8,
    day: u8,
    weekday: u8, // 0=Sun..=6=Sat
    hour: u8,
    minute: u8,
}

/// Howard Hinnant's civil-from-days algorithm: zero-dependency UTC breakdown.
fn epoch_ms_to_utc(epoch_ms: u64) -> UtcFields {
    let total_secs = epoch_ms / 1_000;
    let minute = ((total_secs / 60) % 60) as u8;
    let hour = ((total_secs / 3_600) % 24) as u8;
    let days = (total_secs / 86_400) as i64;
    // 1970-01-01 was Thursday (4).
    let weekday = ((days + 4).rem_euclid(7)) as u8;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]

    UtcFields {
        month: m as u8,
        day: d as u8,
        weekday,
        hour,
        minute,
    }
}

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
    /// Recurrence interval in minutes (minimum 1); used when [`Self::cron`] is `None`.
    pub interval_minutes: u64,
    /// Optional 5-field UTC Cron expression (e.g. `0 9 * * 1-5` or `@daily`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    /// Optional model override for this scheduled run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_override: Option<String>,
    /// Optional operating mode override (`agent` / `plan` / `goal`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_mode: Option<AgentMode>,
    /// Optional permission mode override (`ask` / `accept-edits` / `auto`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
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

/// One persisted execution entry in the automation run history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledRunRecord {
    /// Unique run identifier.
    pub id: String,
    /// Owning [`ScheduledTask::id`].
    pub task_id: String,
    /// Task name snapshot at execution time.
    pub task_name: String,
    /// Epoch milliseconds when execution started.
    pub started_at_ms: u64,
    /// Elapsed wall time in milliseconds.
    #[serde(default)]
    pub duration_ms: u64,
    /// Outcome status (`queued`, `completed`, `failed`, ...).
    pub status: String,
    /// Linked session id where the agent executed this run, if created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Short summary or error line.
    #[serde(default)]
    pub summary: String,
}

fn default_true() -> bool {
    true
}

impl ScheduledTask {
    /// Uses the scheduled workspace and overrides without escalating approval in Goal mode.
    pub fn run_config(&self, base: &crate::AgentConfig) -> crate::AgentConfig {
        let mut config = base.clone();
        config.workspace = self.workspace.clone();
        config.goal_auto_approve = false;
        if let Some(model) = self
            .model_override
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty())
        {
            config.model = model.to_owned();
        }
        if let Some(mode) = self.agent_mode {
            config.agent_mode = mode;
            config.custom_mode = None;
        }
        if let Some(permission) = self.permission_mode {
            config.permission_mode = permission;
        }
        config
    }

    /// Returns `true` when this task is enabled and due to fire at `now_ms`.
    ///
    /// When [`Self::cron`] is configured, evaluates the cron schedule so the task triggers
    /// at most once per matching UTC minute. Otherwise falls back to [`Self::interval_minutes`].
    pub fn is_due(&self, now_ms: u64) -> bool {
        if !self.enabled {
            return false;
        }
        if let Some(expr) = self
            .cron
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && let Ok(schedule) = CronSchedule::parse(expr)
        {
            if !schedule.matches_epoch_ms(now_ms) {
                return false;
            }
            let current_minute = now_ms / 60_000;
            return self
                .last_run_ms
                .map(|prev| prev / 60_000 < current_minute)
                .unwrap_or(true);
        }
        let interval_ms = self.interval_minutes.max(1).saturating_mul(60_000);
        match self.last_run_ms {
            None => true,
            Some(prev) => now_ms.saturating_sub(prev) >= interval_ms,
        }
    }

    /// Computes the next scheduled epoch millisecond after `now_ms`, if enabled.
    pub fn next_run_ms(&self, now_ms: u64) -> Option<u64> {
        if !self.enabled {
            return None;
        }
        if let Some(expr) = self
            .cron
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && let Ok(schedule) = CronSchedule::parse(expr)
        {
            return schedule.next_run_after_ms(now_ms);
        }
        let interval_ms = self.interval_minutes.max(1).saturating_mul(60_000);
        Some(match self.last_run_ms {
            None => now_ms,
            Some(prev) => prev.saturating_add(interval_ms).max(now_ms),
        })
    }
}

/// Current epoch milliseconds.
pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// File-backed store for [`ScheduledTask`] items and [`ScheduledRunRecord`] history.
#[derive(Debug, Clone)]
pub struct ScheduledStore {
    path: PathBuf,
    runs_path: PathBuf,
}

impl ScheduledStore {
    /// Opens a store rooted at `root` (`<root>/scheduled_tasks.json`).
    pub fn open(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            path: root.join(SCHEDULED_FILE),
            runs_path: root.join(SCHEDULED_RUNS_FILE),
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

    /// Path to the run history JSON file on disk.
    pub fn runs_path(&self) -> &Path {
        &self.runs_path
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
        atomic_write_json(&self.path, tasks, "scheduled tasks")
    }

    /// Inserts or replaces one task by `task.id` (validating any cron expression first).
    pub fn upsert_task(&self, mut task: ScheduledTask) -> Result<Vec<ScheduledTask>, CoreError> {
        if let Some(expr) = task
            .cron
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let _ = CronSchedule::parse(expr)?;
        }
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
        let status_str = status.into();
        let mut tasks = self.load_tasks()?;
        let mut task_name = id.to_string();
        if let Some(task) = tasks.iter_mut().find(|t| t.id == id) {
            task.last_run_ms = Some(now_ms);
            task.last_status = Some(status_str.clone());
            task_name = task.name.clone();
        }
        self.save_tasks(&tasks)?;
        let _ = self.record_run(ScheduledRunRecord {
            id: format!("run-{now_ms}"),
            task_id: id.to_string(),
            task_name,
            started_at_ms: now_ms,
            duration_ms: 0,
            status: status_str,
            session_id: None,
            summary: String::new(),
        });
        Ok(tasks)
    }

    /// Persists a run transition and updates its task's latest outcome.
    ///
    /// Callers serialize these updates with task edits and other run transitions.
    pub fn save_run_state(
        &self,
        record: ScheduledRunRecord,
    ) -> Result<Vec<ScheduledTask>, CoreError> {
        let mut tasks = self.load_tasks()?;
        if let Some(task) = tasks.iter_mut().find(|task| task.id == record.task_id)
            && task
                .last_run_ms
                .is_none_or(|latest| latest <= record.started_at_ms)
        {
            task.last_run_ms = Some(record.started_at_ms);
            task.last_status = Some(record.status.clone());
        }
        self.record_run(record)?;
        self.save_tasks(&tasks)?;
        Ok(tasks)
    }

    /// Finalizes runs left open after an unexpected app exit. They are never replayed.
    pub fn interrupt_pending_runs(&self, now_ms: u64) -> Result<(), CoreError> {
        for mut record in self.load_runs(None)? {
            if record.status == "running" {
                record.status = "interrupted".into();
                record.duration_ms = now_ms.saturating_sub(record.started_at_ms);
                record.summary = "App closed before this run finished.".into();
                self.save_run_state(record)?;
            }
        }
        Ok(())
    }

    /// Loads persisted execution history (newest first), optionally filtered to one `task_id`.
    pub fn load_runs(&self, task_id: Option<&str>) -> Result<Vec<ScheduledRunRecord>, CoreError> {
        let raw = match std::fs::read_to_string(&self.runs_path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(CoreError::Config(format!(
                    "failed to read scheduled runs `{}`: {err}",
                    self.runs_path.display()
                )));
            }
        };
        if raw.trim().is_empty() {
            return Ok(Vec::new());
        }
        let mut runs: Vec<ScheduledRunRecord> = serde_json::from_str(&raw).map_err(|err| {
            CoreError::Config(format!(
                "failed to parse scheduled runs `{}`: {err}",
                self.runs_path.display()
            ))
        })?;
        if let Some(filter) = task_id {
            runs.retain(|r| r.task_id == filter);
        }
        runs.sort_by_key(|b| std::cmp::Reverse(b.started_at_ms));
        Ok(runs)
    }

    /// Inserts or updates a run by ID, retaining at most [`MAX_RUN_HISTORY`] entries.
    pub fn record_run(
        &self,
        record: ScheduledRunRecord,
    ) -> Result<Vec<ScheduledRunRecord>, CoreError> {
        let mut runs = self.load_runs(None)?;
        runs.retain(|run| run.id != record.id);
        runs.insert(0, record);
        runs.sort_by_key(|run| std::cmp::Reverse(run.started_at_ms));
        runs.truncate(MAX_RUN_HISTORY);
        atomic_write_json(&self.runs_path, &runs, "scheduled runs")?;
        Ok(runs)
    }
}

fn atomic_write_json<T: Serialize + ?Sized>(
    path: &Path,
    value: &T,
    label: &str,
) -> Result<(), CoreError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            CoreError::Config(format!("failed to create `{}`: {err}", parent.display()))
        })?;
    }
    let json = serde_json::to_string_pretty(value)
        .map_err(|err| CoreError::Config(format!("failed to serialize {label}: {err}")))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, format!("{json}\n"))
        .map_err(|err| CoreError::Config(format!("failed to write `{}`: {err}", tmp.display())))?;
    #[cfg(windows)]
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    std::fs::rename(&tmp, path)
        .or_else(|_| std::fs::write(path, format!("{json}\n")))
        .map_err(|err| CoreError::Config(format!("failed to replace `{}`: {err}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cron_parser_handles_steps_ranges_weekdays_and_aliases() {
        let sched = CronSchedule::parse("*/15 9-17 * * 1-5").unwrap();
        // 2026-01-05 is Monday; 09:30 UTC -> epoch ms:
        // Days from 1970-01-01 to 2026-01-05 = 20458 days.
        let mon_0930 = (20_458u64 * 86_400 + 9 * 3_600 + 30 * 60) * 1_000;
        assert!(sched.matches_epoch_ms(mon_0930));
        let mon_0931 = mon_0930 + 60_000;
        assert!(!sched.matches_epoch_ms(mon_0931));
        assert_eq!(
            sched.next_run_after_ms(mon_0930),
            Some(mon_0930 + 15 * 60_000)
        );

        // Sunday 2026-01-04 09:30 UTC should not match weekday 1-5.
        let sun_0930 = (20_457u64 * 86_400 + 9 * 3_600 + 30 * 60) * 1_000;
        assert!(!sched.matches_epoch_ms(sun_0930));

        assert!(CronSchedule::parse("@daily").is_ok());
        assert!(CronSchedule::parse("bad cron").is_err());
    }

    #[test]
    fn scheduled_store_round_trips_cron_and_run_history() {
        let dir = tempfile::tempdir().unwrap();
        let store = ScheduledStore::open(dir.path());
        assert!(store.load_tasks().unwrap().is_empty());

        let task = ScheduledTask {
            id: "nightly-tests".into(),
            name: "Nightly Tests".into(),
            workspace: dir.path().to_path_buf(),
            prompt: "Run cargo test".into(),
            interval_minutes: 60,
            cron: None,
            model_override: Some("deepseek-chat".into()),
            agent_mode: Some(AgentMode::Goal),
            permission_mode: Some(PermissionMode::Auto),
            enabled: true,
            last_run_ms: None,
            last_status: None,
        };
        assert!(task.is_due(1_000));
        let base = crate::AgentConfig::new("other-workspace");
        let config = task.run_config(&base);
        assert_eq!(config.workspace, dir.path());
        assert_eq!(config.model, "deepseek-chat");
        assert_eq!(config.agent_mode, AgentMode::Goal);
        assert_eq!(config.permission_mode, PermissionMode::Auto);
        assert!(!config.goal_auto_approve);
        assert!(base.goal_auto_approve);
        let tasks = store.upsert_task(task).unwrap();
        assert_eq!(tasks.len(), 1);

        let after_run = store.mark_run("nightly-tests", 10_000, "queued").unwrap();
        assert!(!after_run[0].is_due(10_000 + 30 * 60_000));
        assert!(after_run[0].is_due(10_000 + 60 * 60_000));

        let runs = store.load_runs(Some("nightly-tests")).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, "queued");

        let mut run = ScheduledRunRecord {
            id: "automated-run".into(),
            task_id: "nightly-tests".into(),
            task_name: "Nightly Tests".into(),
            started_at_ms: 20_000,
            duration_ms: 0,
            status: "running".into(),
            session_id: Some("session-for-automation".into()),
            summary: String::new(),
        };
        store.save_run_state(run.clone()).unwrap();
        run.status = "completed".into();
        run.duration_ms = 3_000;
        store.save_run_state(run.clone()).unwrap();
        let runs = store.load_runs(Some("nightly-tests")).unwrap();
        assert_eq!(runs.len(), 2, "completion replaces only the matching run");
        assert_eq!(runs[0], run);
        assert_eq!(
            store.load_tasks().unwrap()[0].last_status.as_deref(),
            Some("completed")
        );

        run.id = "interrupted-run".into();
        run.started_at_ms = 50_000;
        run.status = "running".into();
        store.save_run_state(run).unwrap();
        store.interrupt_pending_runs(51_000).unwrap();
        let runs = store.load_runs(None).unwrap();
        assert_eq!(runs[0].status, "interrupted");
        assert_eq!(runs[0].duration_ms, 1_000);
        assert_eq!(runs[1].status, "completed");

        let after_del = store.delete_task("nightly-tests").unwrap();
        assert!(after_del.is_empty());
    }
}
