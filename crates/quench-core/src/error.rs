//! Core error types: library failures (`CoreError`) and LLM transport failures (`LlmError`).

use thiserror::Error;

/// Failure of the agent runtime or its configuration.
#[derive(Debug, Error)]
pub enum CoreError {
    /// The agent workspace could not be opened.
    #[error("workspace error: {0}")]
    Workspace(#[from] quench_tools::ToolError),

    /// A required setting is missing or invalid.
    #[error("configuration error: {0}")]
    Config(String),

    /// The LLM provider failed.
    #[error("llm error: {0}")]
    Llm(#[from] LlmError),

    /// Persistent session storage failed.
    #[error("session store error: {0}")]
    Session(String),

    /// Worktree is dirty and requires explicit force removal.
    #[error("worktree `{path}` has uncommitted changes:\n{status}")]
    WorktreeDirty { path: String, status: String },

    /// Refused to merge because the main repository checkout has uncommitted changes.
    #[error("main repository `{path}` has uncommitted changes:\n{status}")]
    MainWorktreeDirty { path: String, status: String },

    /// Merging a worktree branch hit conflicts; the merge was aborted cleanly.
    #[error("merge conflict merging `{branch}` into `{base_branch}`: {}", conflicts.join(", "))]
    WorktreeMergeConflict {
        base_branch: String,
        branch: String,
        conflicts: Vec<String>,
    },

    /// An internal invariant was violated.
    #[error("agent error: {0}")]
    Agent(String),
}

/// Failure while talking to an OpenAI-compatible chat completion endpoint.
#[derive(Debug, Error)]
pub enum LlmError {
    /// The request could not be sent or the response could not be read at the transport layer.
    #[error("http error: {0}")]
    Http(String),

    /// The HTTP response body stream failed.
    #[error("stream error: {0}")]
    Stream(String),

    /// The server answered with a non-success status.
    #[error("api error: {0}")]
    Api(String),

    /// The provider is misconfigured (missing key, bad base url, ...).
    #[error("llm configuration error: {0}")]
    Config(String),

    /// The call was cancelled through its [`tokio_util::sync::CancellationToken`].
    #[error("llm call cancelled")]
    Cancelled,
}

impl LlmError {
    /// Returns `true` when the failure was caused by cancellation.
    pub fn is_cancelled(&self) -> bool {
        matches!(self, LlmError::Cancelled)
    }
}
