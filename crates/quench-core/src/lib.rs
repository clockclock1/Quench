//! Quench core: the agent state machine, conversation context and the streaming LLM client.
//!
//! This crate is GUI-free by design (see `AGENTS.md`): the desktop shell lives in `quench-ui`.

pub mod config;
pub mod conversation;
pub mod error;
pub mod event;
pub mod llm;
pub mod runtime;
pub mod session;
pub mod worktree;

pub use config::{
    AgentConfig, DEFAULT_API_BASE, DEFAULT_MAX_STEPS, DEFAULT_MODEL, DEFAULT_SYSTEM_PROMPT,
    ENV_API_BASE, ENV_API_KEY, ENV_MODEL,
};
pub use conversation::{Conversation, Message, Role, ToolCall};
pub use error::{CoreError, LlmError};
pub use event::{
    AgentEvent, AgentState, ApprovalDecision, ApprovalKind, ApprovalRequest, TurnId, UserCommand,
};
pub use llm::{
    LlmProvider, LlmRequest, LlmStreamEvent, OpenAiCompatibleProvider, OpenAiStreamParser,
};
pub use quench_tools::{DiffPreview, OutputStream};
pub use runtime::{AgentHandle, AgentRuntime, SessionPersistence};
pub use session::{
    FileSessionStore, SessionId, SessionMeta, SessionRecord, SessionStore, rebuild_conversation,
};
pub use worktree::{WorktreeDiffSummary, WorktreeFileStat, WorktreeInfo};
