//! `quench-tools` — workspace sandbox, the two-phase [`Tool`] trait and the built-in tool set.
//!
//! This crate must stay free of GUI dependencies and must never depend on `quench-core`
//! (see `AGENTS.md`).

pub mod builtin;
pub mod error;
pub mod mcp;
pub mod registry;
pub mod sandbox;
pub mod tool;
pub mod worktree;

pub use worktree::{
    MergeStrategy, WorktreeDiffSummary, WorktreeFileStat, WorktreeInfo, WorktreeMergeOptions,
    WorktreeMergeResult,
};

pub use builtin::{
    GlobTool, MAX_TODO_ITEMS, TodoItem, TodoStatus, TodoTool, builtin_tools, parse_todo_items,
    render_todo_list,
};
pub use error::ToolError;
pub use mcp::{
    MAX_SERVER_NAME_LEN, MCP_HANDSHAKE_TIMEOUT, MCP_MAX_RESULT_CHARS, MCP_PROTOCOL_VERSION,
    MCP_REQUEST_TIMEOUT, McpCallResult, McpServer, McpServerConfig, McpTool, McpToolInfo,
    connect_all, is_valid_server_name, mcp_tool_name,
};
pub use registry::ToolRegistry;
pub use sandbox::{WorkspaceRoot, list_workspace_files};
pub use tool::{
    CommandOutputChunk, DiffPreview, OutputStream, StagedWrite, Tool, ToolContext, ToolOutput,
    ToolPreparation, ToolSpec,
};

/// Convenience: a registry pre-populated with every built-in tool.
pub fn builtin_registry() -> ToolRegistry {
    ToolRegistry::with_builtin()
}
