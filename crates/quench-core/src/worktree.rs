//! Pure-core facade over [`quench_tools::worktree`].
//!
//! UI bridges and future shells must not depend on `quench-tools`, so the worktree helpers are
//! re-exported here with [`CoreError`] as their error type. `ToolError::WorktreeDirty` is mapped to
//! the dedicated [`CoreError::WorktreeDirty`] variant so callers can pattern-match a dirty worktree
//! without seeing anything from the tools crate.

use std::path::{Path, PathBuf};

use quench_tools::ToolError;

use crate::error::CoreError;

pub use quench_tools::worktree::{
    MergeStrategy, REGISTRY_FILE, REGISTRY_SCHEMA_VERSION, REGISTRY_SUBDIR, WorktreeDiffSummary,
    WorktreeFileStat, WorktreeInfo, WorktreeMergeOptions, WorktreeMergeResult, WorktreeRecord,
    WorktreeRecordStatus, WorktreeRegistry, list_registered, load_registry, record_status,
    registry_path,
};

/// Maps a tool error into the matching [`CoreError`] variant.
fn map_error(error: ToolError) -> CoreError {
    match error {
        ToolError::WorktreeDirty { path, status } => CoreError::WorktreeDirty { path, status },
        ToolError::MainWorktreeDirty { path, status } => {
            CoreError::MainWorktreeDirty { path, status }
        }
        ToolError::WorktreeMergeConflict {
            base_branch,
            branch,
            conflicts,
        } => CoreError::WorktreeMergeConflict {
            base_branch,
            branch,
            conflicts,
        },
        other => CoreError::Workspace(other),
    }
}

/// Returns `true` when `path` is inside a Git working tree.
pub fn is_git_repo(path: &Path) -> bool {
    quench_tools::worktree::is_git_repo(path)
}

/// Resolves the canonical root of the working tree containing `path`.
pub fn repo_root(path: &Path) -> Result<PathBuf, CoreError> {
    Ok(quench_tools::worktree::repo_root(path)?)
}

/// Returns the branch currently checked out at `repo_root`.
pub fn current_branch(repo_root: &Path) -> Result<String, CoreError> {
    Ok(quench_tools::worktree::current_branch(repo_root)?)
}

/// Creates an isolated worktree next to the repository root.
pub fn create_worktree(repo_path: &Path, short_id: &str) -> Result<WorktreeInfo, CoreError> {
    Ok(quench_tools::worktree::create_worktree(
        repo_path, short_id,
    )?)
}

/// Creates an isolated worktree inside an explicit parent directory.
pub fn create_worktree_in(
    repo_path: &Path,
    parent: &Path,
    short_id: &str,
) -> Result<WorktreeInfo, CoreError> {
    Ok(quench_tools::worktree::create_worktree_in(
        repo_path, parent, short_id,
    )?)
}

/// Records a freshly created worktree in its own repository's `.quench/worktrees.json`.
///
/// The repository root, base branch and timestamp all come from `info`, so callers only supply the
/// optional session title. Re-registering a known `short_id` updates that entry in place and keeps
/// its original creation timestamp. The error is returned rather than logged because the record is
/// bookkeeping: callers must be able to decide that a failed write does not block a session.
pub fn register_worktree(
    info: &WorktreeInfo,
    title: Option<&str>,
) -> Result<WorktreeRecord, CoreError> {
    let record = quench_tools::worktree::register_worktree(
        &info.repo_root,
        info,
        &info.base_branch,
        title,
        crate::session::now_ms(),
    )?;
    Ok(record)
}

/// Drops the registry entry `short_id` from `repo_root`'s registry.
///
/// Returns `true` when an entry was actually removed, so callers can tell a real deletion from a
/// session that was never registered.
pub fn unregister_worktree(repo_root: &Path, short_id: &str) -> Result<bool, CoreError> {
    Ok(quench_tools::worktree::unregister_worktree(
        repo_root, short_id,
    )?)
}

/// Summarises a worktree's changes against its base branch.
pub fn worktree_diff_summary(
    worktree_path: &Path,
    base_branch: &str,
) -> Result<WorktreeDiffSummary, CoreError> {
    Ok(quench_tools::worktree::worktree_diff_summary(
        worktree_path,
        base_branch,
    )?)
}

/// Returns the worktree's uncommitted changes, or `None` when it is clean or missing.
pub fn has_uncommitted_changes(worktree_path: &Path) -> Result<Option<String>, CoreError> {
    Ok(quench_tools::worktree::has_uncommitted_changes(
        worktree_path,
    )?)
}

/// Removes a Quench-managed worktree and its temporary branch.
pub fn remove_worktree(
    repo_path: &Path,
    worktree_path: &Path,
    branch: &str,
    force: bool,
) -> Result<(), CoreError> {
    quench_tools::worktree::remove_worktree(repo_path, worktree_path, branch, force)
        .map_err(map_error)
}

/// Validates a worktree short ID (also the validation rule for [`crate::session::SessionId`]).
pub fn validate_short_id(short_id: &str) -> Result<(), CoreError> {
    Ok(quench_tools::worktree::validate_short_id(short_id)?)
}

/// Merges a Quench-managed worktree branch into the main checkout.
pub fn merge_worktree_to_base(
    repo_path: &Path,
    worktree_path: &Path,
    branch: &str,
    base_branch: &str,
    options: &WorktreeMergeOptions,
) -> Result<WorktreeMergeResult, CoreError> {
    quench_tools::worktree::merge_worktree_to_base(
        repo_path,
        worktree_path,
        branch,
        base_branch,
        options,
    )
    .map_err(map_error)
}

/// Returns the manual Git command a user can run to reproduce a merge.
pub fn manual_merge_command(base_branch: &str, branch: &str, strategy: MergeStrategy) -> String {
    quench_tools::worktree::manual_merge_command(base_branch, branch, strategy)
}

/// Summarises uncommitted changes in any Git workspace (ordinary repo or worktree).
pub fn workspace_git_status(workspace: &Path) -> Result<WorktreeDiffSummary, CoreError> {
    Ok(quench_tools::worktree::workspace_git_status(workspace)?)
}

/// Returns the unified diff of one workspace file against `HEAD` (or synthetic diff for untracked).
pub fn workspace_file_diff(workspace: &Path, relative_path: &str) -> Result<String, CoreError> {
    Ok(quench_tools::worktree::workspace_file_diff(
        workspace,
        relative_path,
    )?)
}

/// Discards uncommitted modifications to one sandboxed file in `workspace`.
pub fn revert_workspace_file(workspace: &Path, relative_path: &str) -> Result<(), CoreError> {
    Ok(quench_tools::worktree::revert_workspace_file(
        workspace,
        relative_path,
    )?)
}
