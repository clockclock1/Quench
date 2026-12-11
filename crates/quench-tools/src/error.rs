//! Error type shared by every built-in tool.

use thiserror::Error;

/// Errors produced while validating, preparing or executing a tool.
#[derive(Debug, Error)]
pub enum ToolError {
    /// The model supplied arguments that do not satisfy the tool schema.
    #[error("invalid tool input: {0}")]
    InvalidInput(String),

    /// The requested path is outside the workspace root (or cannot be proven inside it).
    #[error("path `{path}` is outside workspace root `{root}`")]
    PathEscape { path: String, root: String },

    /// An IO operation failed.
    #[error("io error at `{path}`: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },

    /// The on-disk file changed between `prepare` and `execute` (TOCTOU guard).
    #[error(
        "file `{path}` changed on disk since approval: expected sha256 {expected}, found {actual}"
    )]
    Conflict {
        path: String,
        expected: String,
        actual: String,
    },

    /// `old_string` was not present in the target file.
    #[error("no match found for old_string in `{path}`")]
    NoMatch { path: String },

    /// `old_string` matched more than once while `replace_all` is `false`.
    #[error(
        "old_string matches {count} locations in `{path}`; add more context or set replace_all = true"
    )]
    AmbiguousMatch { path: String, count: usize },

    /// The operation was cancelled through the tool context cancellation token.
    #[error("operation cancelled")]
    Cancelled,

    /// The target path is not inside a Git working tree.
    #[error("path `{path}` is not inside a git repository")]
    NotAGitRepo { path: String },

    /// A worktree short ID or branch name failed validation.
    #[error("invalid worktree identifier: {0}")]
    InvalidWorktreeId(String),

    /// Refused to remove a worktree with uncommitted changes without `force`.
    #[error("worktree `{path}` has uncommitted changes:\n{status}")]
    WorktreeDirty { path: String, status: String },

    /// Refused to merge a worktree into a main repository checkout that has uncommitted changes.
    #[error("main repository `{path}` has uncommitted changes:\n{status}")]
    MainWorktreeDirty { path: String, status: String },

    /// Merging a worktree branch hit conflicts; the merge was aborted cleanly.
    #[error("merge conflict merging `{branch}` into `{base_branch}`: {}", conflicts.join(", "))]
    WorktreeMergeConflict {
        base_branch: String,
        branch: String,
        conflicts: Vec<String>,
    },

    /// A `git` subprocess exited with a non-zero status or could not be spawned.
    #[error("git command `{command}` failed: {stderr}")]
    GitCommandFailed { command: String, stderr: String },

    /// Any other execution failure.
    #[error("tool execution failed: {0}")]
    Execution(String),
}

impl ToolError {
    /// Build an [`ToolError::Io`] with a displayable path.
    pub fn io(path: impl AsRef<std::path::Path>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.as_ref().display().to_string(),
            source,
        }
    }
}
