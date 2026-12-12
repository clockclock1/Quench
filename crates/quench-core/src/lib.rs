//! Quench core: the agent state machine, conversation context and the streaming LLM client.
//!
//! This crate is GUI-free by design (see `AGENTS.md`): the desktop shell lives in `quench-ui`.

pub mod compaction;
pub mod config;
pub mod conversation;
pub mod error;
pub mod event;
pub mod llm;
pub mod runtime;
pub mod session;
pub mod settings;
pub mod worktree;

pub use compaction::{
    CompactionOutcome, ContextBudget, DEFAULT_KEEP_RECENT_TURNS, compact_conversation,
    estimate_context_budget, estimate_message_tokens, find_safe_compaction_split,
};
pub use config::{
    AgentConfig, AgentMode, DEFAULT_API_BASE, DEFAULT_AUTO_COMPACT_RATIO,
    DEFAULT_CONTEXT_WINDOW_TOKENS, DEFAULT_MAX_STEPS, DEFAULT_MODEL, DEFAULT_SYSTEM_PROMPT,
    ENV_API_BASE, ENV_API_KEY, ENV_MODEL, PermissionMode,
};
pub use conversation::{Conversation, Message, Role, ToolCall};
pub use error::{CoreError, LlmError};
pub use event::{
    AgentEvent, AgentState, ApprovalDecision, ApprovalKind, ApprovalRequest, TurnId, UserCommand,
};
pub use llm::{
    LlmProvider, LlmRequest, LlmStreamEvent, OpenAiCompatibleProvider, OpenAiStreamParser,
    RetryPolicy, is_local_endpoint,
};
pub use quench_tools::{DiffPreview, OutputStream};
pub use runtime::{AgentHandle, AgentRuntime, SessionPersistence};
pub use session::{
    FileSessionStore, SessionId, SessionMeta, SessionRecord, SessionStore, rebuild_conversation,
};
pub use settings::{
    AppSettings, ConnectionTestResult, FileSettingsStore, ProviderProfile, SettingsStore,
    mask_api_key, test_provider_connection,
};
pub use worktree::{
    MergeStrategy, WorktreeDiffSummary, WorktreeFileStat, WorktreeInfo, WorktreeMergeOptions,
    WorktreeMergeResult,
};

/// Lists workspace-relative paths inside `workspace`, respecting `.gitignore` and skipping `.git`.
///
/// Invalid or inaccessible directories return an empty list.
pub fn list_workspace_files(workspace: &std::path::Path, query: &str, limit: usize) -> Vec<String> {
    let Ok(root) = quench_tools::WorkspaceRoot::new(workspace) else {
        return Vec::new();
    };
    quench_tools::list_workspace_files(&root, query, limit)
}
