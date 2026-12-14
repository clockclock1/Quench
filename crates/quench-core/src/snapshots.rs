//! Message-owned per-turn file snapshots and arbitrary-turn rollback.
//!
//! Unlike `git diff` / `git checkout`, these snapshots are owned by each session turn
//! and work identically in **both Git and non-Git workspaces**. Before `edit_file` or
//! `write_file` mutates a path during a turn, [`SnapshotStore`] records the original
//! file state; once the write succeeds, it captures the post-edit state and computes a
//! unified diff so users can inspect or roll back any individual file or entire turn.

use std::path::{Path, PathBuf};

use quench_tools::WorkspaceRoot;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use similar::{ChangeTag, TextDiff};

use crate::error::CoreError;
use crate::event::TurnId;
use crate::session::SessionId;

/// Largest text file body stored verbatim inside a snapshot (512 KiB).
pub const MAX_SNAPSHOT_TEXT_BYTES: usize = 512 * 1024;

/// Captured contents of one file before or after a turn mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FileSnapshotState {
    /// The file did not exist on disk.
    Missing,
    /// UTF-8 text contents captured verbatim.
    Text {
        /// Exact file contents.
        content: String,
        /// Lowercase hex SHA-256 of `content`.
        sha256: String,
    },
    /// File was binary or exceeded [`MAX_SNAPSHOT_TEXT_BYTES`]; only metadata captured.
    BinaryOrLarge {
        /// File size in bytes.
        bytes: u64,
        /// Lowercase hex SHA-256 of the raw bytes.
        sha256: String,
    },
}

/// Snapshot record for one file touched during a turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTurnSnapshot {
    /// Workspace-relative forward-slashed path.
    pub path: String,
    /// State before the first mutation of this path in this turn.
    pub before: FileSnapshotState,
    /// State after the latest mutation of this path in this turn.
    pub after: FileSnapshotState,
    /// Unified diff between `before` and `after`.
    pub unified_diff: String,
    /// Added line count.
    pub insertions: usize,
    /// Removed line count.
    pub deletions: usize,
    /// Whether the user has rolled this file back to `before`.
    #[serde(default)]
    pub rolled_back: bool,
}

/// All file mutations owned by one assistant turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnSnapshot {
    /// Turn identifier within the session.
    pub turn_id: TurnId,
    /// Epoch milliseconds when this turn first mutated a file.
    pub created_at_ms: u64,
    /// Distinct files mutated in this turn, in touch order.
    pub files: Vec<FileTurnSnapshot>,
}

impl TurnSnapshot {
    /// Total insertions across all files in this turn.
    pub fn total_insertions(&self) -> usize {
        self.files.iter().map(|f| f.insertions).sum()
    }

    /// Total deletions across all files in this turn.
    pub fn total_deletions(&self) -> usize {
        self.files.iter().map(|f| f.deletions).sum()
    }
}

/// Summary returned after rolling back one file or a full turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RollbackOutcome {
    /// Turn that was rolled back.
    pub turn_id: TurnId,
    /// Workspace-relative paths restored to their pre-turn state.
    pub restored_files: Vec<String>,
    /// Workspace-relative paths deleted because they did not exist before the turn.
    pub deleted_files: Vec<String>,
    /// Files skipped because they were binary/oversized snapshots.
    pub skipped_files: Vec<String>,
}

/// Persists per-session turn snapshots under `<root>/<session_id>.snapshots.json`.
#[derive(Debug, Clone)]
pub struct SnapshotStore {
    root: PathBuf,
}

impl SnapshotStore {
    /// Opens a snapshot store rooted at `root`.
    pub fn open(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Opens the default per-user snapshot directory alongside session logs.
    pub fn default_location() -> Result<Self, CoreError> {
        let dir = crate::paths::data_root()?.join("snapshots");
        Ok(Self::open(dir))
    }

    /// Path to one session's snapshot file.
    pub fn file_path(&self, session_id: &SessionId) -> PathBuf {
        self.root
            .join(format!("{}.snapshots.json", session_id.as_str()))
    }

    /// Loads all turn snapshots for `session_id` (empty vector if none exist yet).
    pub fn load(&self, session_id: &SessionId) -> Result<Vec<TurnSnapshot>, CoreError> {
        let path = self.file_path(session_id);
        if !path.exists() {
            return Ok(Vec::new());
        }
        let raw = std::fs::read_to_string(&path)
            .map_err(|e| CoreError::Session(format!("failed to read {}: {e}", path.display())))?;
        serde_json::from_str(&raw)
            .map_err(|e| CoreError::Session(format!("failed to parse {}: {e}", path.display())))
    }

    /// Persists the full snapshot list atomically.
    pub fn save(
        &self,
        session_id: &SessionId,
        snapshots: &[TurnSnapshot],
    ) -> Result<(), CoreError> {
        std::fs::create_dir_all(&self.root).map_err(|e| {
            CoreError::Session(format!("failed to create {}: {e}", self.root.display()))
        })?;
        let path = self.file_path(session_id);
        let tmp = self
            .root
            .join(format!("{}.snapshots.json.tmp", session_id.as_str()));
        let json = serde_json::to_string_pretty(snapshots)
            .map_err(|e| CoreError::Session(format!("failed to serialize snapshots: {e}")))?;
        std::fs::write(&tmp, json)
            .map_err(|e| CoreError::Session(format!("failed to write {}: {e}", tmp.display())))?;
        std::fs::rename(&tmp, &path).map_err(|e| {
            CoreError::Session(format!("failed to replace {}: {e}", path.display()))
        })?;
        Ok(())
    }

    /// Records one completed file mutation inside `turn_id`.
    ///
    /// If `rel_path` was already mutated earlier in the same turn, the original `before`
    /// snapshot is preserved so rolling back the turn always restores the true pre-turn state.
    pub fn record_mutation(
        &self,
        session_id: &SessionId,
        turn_id: TurnId,
        timestamp_ms: u64,
        rel_path: &str,
        before: FileSnapshotState,
        after: FileSnapshotState,
    ) -> Result<TurnSnapshot, CoreError> {
        let mut all = self.load(session_id)?;
        let turn_idx = match all.iter().position(|t| t.turn_id == turn_id) {
            Some(idx) => idx,
            None => {
                all.push(TurnSnapshot {
                    turn_id,
                    created_at_ms: timestamp_ms,
                    files: Vec::new(),
                });
                all.len() - 1
            }
        };

        let turn = &mut all[turn_idx];
        if let Some(existing) = turn.files.iter_mut().find(|f| f.path == rel_path) {
            let (diff, insertions, deletions) =
                build_snapshot_diff(rel_path, &existing.before, &after);
            existing.after = after;
            existing.unified_diff = diff;
            existing.insertions = insertions;
            existing.deletions = deletions;
            existing.rolled_back = false;
        } else {
            let (diff, insertions, deletions) = build_snapshot_diff(rel_path, &before, &after);
            turn.files.push(FileTurnSnapshot {
                path: rel_path.to_string(),
                before,
                after,
                unified_diff: diff,
                insertions,
                deletions,
                rolled_back: false,
            });
        }

        let updated = turn.clone();
        self.save(session_id, &all)?;
        Ok(updated)
    }

    /// Rolls back a single file from `turn_id` to its recorded `before` state.
    pub fn rollback_file(
        &self,
        workspace: &WorkspaceRoot,
        session_id: &SessionId,
        turn_id: TurnId,
        rel_path: &str,
    ) -> Result<RollbackOutcome, CoreError> {
        let mut all = self.load(session_id)?;
        let turn = all
            .iter_mut()
            .find(|t| t.turn_id == turn_id)
            .ok_or_else(|| {
                CoreError::Session(format!("no snapshot recorded for turn {turn_id}"))
            })?;
        let file = turn
            .files
            .iter_mut()
            .find(|f| f.path == rel_path)
            .ok_or_else(|| {
                CoreError::Session(format!(
                    "no snapshot recorded for `{rel_path}` in turn {turn_id}"
                ))
            })?;

        let mut outcome = RollbackOutcome {
            turn_id,
            restored_files: Vec::new(),
            deleted_files: Vec::new(),
            skipped_files: Vec::new(),
        };
        apply_single_rollback(workspace, file, &mut outcome)?;
        self.save(session_id, &all)?;
        Ok(outcome)
    }

    /// Rolls back every file mutated in `turn_id` to its pre-turn state.
    pub fn rollback_turn(
        &self,
        workspace: &WorkspaceRoot,
        session_id: &SessionId,
        turn_id: TurnId,
    ) -> Result<RollbackOutcome, CoreError> {
        let mut all = self.load(session_id)?;
        let turn = all
            .iter_mut()
            .find(|t| t.turn_id == turn_id)
            .ok_or_else(|| {
                CoreError::Session(format!("no snapshot recorded for turn {turn_id}"))
            })?;

        let mut outcome = RollbackOutcome {
            turn_id,
            restored_files: Vec::new(),
            deleted_files: Vec::new(),
            skipped_files: Vec::new(),
        };
        for file in &mut turn.files {
            apply_single_rollback(workspace, file, &mut outcome)?;
        }
        self.save(session_id, &all)?;
        Ok(outcome)
    }
}

fn apply_single_rollback(
    workspace: &WorkspaceRoot,
    file: &mut FileTurnSnapshot,
    outcome: &mut RollbackOutcome,
) -> Result<(), CoreError> {
    match &file.before {
        FileSnapshotState::Missing => {
            if let Ok(resolved) = workspace.resolve_existing(Path::new(&file.path))
                && resolved.is_file()
            {
                std::fs::remove_file(&resolved).map_err(|e| {
                    CoreError::Session(format!("failed to remove `{}`: {e}", file.path))
                })?;
            }
            file.rolled_back = true;
            outcome.deleted_files.push(file.path.clone());
        }
        FileSnapshotState::Text { content, .. } => {
            let target = workspace.resolve_for_write(Path::new(&file.path))?;
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    CoreError::Session(format!(
                        "failed to recreate parent for `{}`: {e}",
                        file.path
                    ))
                })?;
            }
            std::fs::write(&target, content.as_bytes()).map_err(|e| {
                CoreError::Session(format!("failed to restore `{}`: {e}", file.path))
            })?;
            file.rolled_back = true;
            outcome.restored_files.push(file.path.clone());
        }
        FileSnapshotState::BinaryOrLarge { .. } => {
            outcome.skipped_files.push(file.path.clone());
        }
    }
    Ok(())
}

/// Captures the current on-disk state of a workspace-relative path via [`WorkspaceRoot`].
pub fn capture_file_state(
    workspace: &WorkspaceRoot,
    rel_path: &str,
) -> Result<FileSnapshotState, CoreError> {
    let target = match workspace.resolve_existing(Path::new(rel_path)) {
        Ok(path) if path.is_file() => path,
        Ok(_) => return Ok(FileSnapshotState::Missing),
        Err(quench_tools::ToolError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            return Ok(FileSnapshotState::Missing);
        }
        Err(err) => return Err(CoreError::Workspace(err)),
    };

    let bytes = std::fs::read(&target).map_err(|e| {
        CoreError::Session(format!("failed to read `{rel_path}` for snapshot: {e}"))
    })?;
    let sha256 = sha256_hex(&bytes);
    if bytes.len() > MAX_SNAPSHOT_TEXT_BYTES || bytes.contains(&0) {
        return Ok(FileSnapshotState::BinaryOrLarge {
            bytes: bytes.len() as u64,
            sha256,
        });
    }
    match String::from_utf8(bytes) {
        Ok(content) => Ok(FileSnapshotState::Text { content, sha256 }),
        Err(err) => Ok(FileSnapshotState::BinaryOrLarge {
            bytes: err.into_bytes().len() as u64,
            sha256,
        }),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Builds a unified diff + `(insertions, deletions)` between two snapshot states.
pub fn build_snapshot_diff(
    rel_path: &str,
    before: &FileSnapshotState,
    after: &FileSnapshotState,
) -> (String, usize, usize) {
    let old_text = match before {
        FileSnapshotState::Missing => "",
        FileSnapshotState::Text { content, .. } => content.as_str(),
        FileSnapshotState::BinaryOrLarge { .. } => {
            return (format!("Binary or large file changed: {rel_path}"), 0, 0);
        }
    };
    let new_text = match after {
        FileSnapshotState::Missing => "",
        FileSnapshotState::Text { content, .. } => content.as_str(),
        FileSnapshotState::BinaryOrLarge { .. } => {
            return (format!("Binary or large file changed: {rel_path}"), 0, 0);
        }
    };

    let diff = TextDiff::from_lines(old_text, new_text);
    let mut insertions = 0usize;
    let mut deletions = 0usize;
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => insertions += 1,
            ChangeTag::Delete => deletions += 1,
            ChangeTag::Equal => {}
        }
    }
    let unified = diff
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{rel_path}"), &format!("b/{rel_path}"))
        .to_string();
    (unified, insertions, deletions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_track_multiple_edits_and_roll_back_in_non_git_workspace() {
        let ws_dir = tempfile::tempdir().unwrap();
        let store_dir = tempfile::tempdir().unwrap();
        let ws = WorkspaceRoot::new(ws_dir.path()).unwrap();
        let store = SnapshotStore::open(store_dir.path());
        let sid = SessionId::new("snap_test_session").unwrap();

        // Existing file edited twice in the same turn, plus a brand-new file created.
        std::fs::write(
            ws_dir.path().join("app.rs"),
            "fn main() { println!(\"v0\"); }\n",
        )
        .unwrap();
        let before_app = capture_file_state(&ws, "app.rs").unwrap();
        std::fs::write(
            ws_dir.path().join("app.rs"),
            "fn main() { println!(\"v1\"); }\n",
        )
        .unwrap();
        let mid_app = capture_file_state(&ws, "app.rs").unwrap();
        store
            .record_mutation(&sid, 1, 100, "app.rs", before_app, mid_app.clone())
            .unwrap();

        std::fs::write(
            ws_dir.path().join("app.rs"),
            "fn main() { println!(\"v2\"); }\n",
        )
        .unwrap();
        let after_app = capture_file_state(&ws, "app.rs").unwrap();
        let turn = store
            .record_mutation(&sid, 1, 101, "app.rs", mid_app, after_app)
            .unwrap();
        assert_eq!(turn.files.len(), 1);
        assert!(turn.files[0].unified_diff.contains("v0"));
        assert!(turn.files[0].unified_diff.contains("v2"));

        let before_new = capture_file_state(&ws, "new_mod.rs").unwrap();
        assert_eq!(before_new, FileSnapshotState::Missing);
        std::fs::write(ws_dir.path().join("new_mod.rs"), "pub fn extra() {}\n").unwrap();
        let after_new = capture_file_state(&ws, "new_mod.rs").unwrap();
        store
            .record_mutation(&sid, 1, 102, "new_mod.rs", before_new, after_new)
            .unwrap();

        // Roll back the whole turn: `app.rs` returns to v0 and `new_mod.rs` is deleted.
        let outcome = store.rollback_turn(&ws, &sid, 1).unwrap();
        assert_eq!(outcome.restored_files, vec!["app.rs".to_string()]);
        assert_eq!(outcome.deleted_files, vec!["new_mod.rs".to_string()]);
        assert_eq!(
            std::fs::read_to_string(ws_dir.path().join("app.rs")).unwrap(),
            "fn main() { println!(\"v0\"); }\n"
        );
        assert!(!ws_dir.path().join("new_mod.rs").exists());

        let reloaded = store.load(&sid).unwrap();
        assert!(reloaded[0].files.iter().all(|f| f.rolled_back));
    }
}
