//! `quench-tools` — workspace sandbox, the two-phase [`Tool`] trait and the built-in tool set.
//!
//! This crate must stay free of GUI dependencies and must never depend on `quench-core`
//! (see `AGENTS.md`).

pub mod background;
pub mod builtin;
pub mod computer;
pub mod computer_backend;
pub mod computer_cua;
pub mod computer_cursor;
pub mod computer_freefall;
pub mod computer_png;
pub mod computer_uia;
pub mod error;
pub mod mcp;
pub mod mcp_oauth;
pub mod registry;
pub mod render;
pub mod sandbox;
pub mod shell_env;
pub mod skills;
pub mod terminal;
pub mod tool;
pub mod worktree;

pub use worktree::{
    MAX_WORKSPACE_DIFF_BYTES, MergeStrategy, REGISTRY_FILE, REGISTRY_SCHEMA_VERSION,
    REGISTRY_SUBDIR, WorktreeDiffSummary, WorktreeFileStat, WorktreeInfo, WorktreeMergeOptions,
    WorktreeMergeResult, WorktreeRecord, WorktreeRecordStatus, WorktreeRegistry, list_registered,
    load_registry, prune_missing, record_status, register_worktree, registry_path,
    revert_workspace_file, save_registry, unregister_worktree, workspace_file_diff,
    workspace_git_status,
};

pub use background::{
    BackgroundTaskInfo, BackgroundTaskManager, MAX_BG_LOG_BYTES, MAX_CONCURRENT_BG_TASKS,
};
pub use builtin::{
    AskQuestion, AskTool, GlobTool, MAX_ASK_LABEL_CHARS, MAX_ASK_OPTIONS, MAX_ASK_QUESTIONS,
    MAX_TODO_ITEMS, TodoItem, TodoStatus, TodoTool, WEB_FETCH_DEFAULT_CHARS, WEB_FETCH_MAX_BYTES,
    WEB_FETCH_MAX_CHARS, WEB_FETCH_MAX_REDIRECTS, WEB_FETCH_TIMEOUT, WEB_SEARCH_DEFAULT_RESULTS,
    WEB_SEARCH_MAX_QUERY_CHARS, WEB_SEARCH_MAX_RESULTS, WEB_SEARCH_TIMEOUT, WebFetchTool,
    WebSearchBackend, WebSearchHit, WebSearchTool, ask_summary, build_effective_query,
    builtin_tools, clamp_text, decode_duckduckgo_redirect, format_search_hits,
    is_textual_content_type, normalize_whitespace, parse_ask_questions, parse_brave_json,
    parse_duckduckgo_html, parse_searxng_json, parse_tavily_json, parse_todo_items,
    render_todo_list, validate_url,
};
pub use computer::{
    CLICK_TOOL_NAME, ClickTool, ComputerDriverStatus, ComputerUsePolicy, CuaDriverSource,
    FOCUS_WINDOW_TOOL_NAME, FocusWindowTool, KeyChord, LIST_WINDOWS_TOOL_NAME, ListWindowsTool,
    MAX_CLICKS, MAX_TYPE_TEXT_CHARS, PRESS_KEY_TOOL_NAME, PressKeyTool, SCREENSHOT_SUBDIR,
    SCREENSHOT_TOOL_NAME, SCREENSHOT_TOOL_TIMEOUT, ScreenshotRegion, ScreenshotTool,
    TYPE_TEXT_TOOL_NAME, TypeTextTool, active_computer_backend, computer_tools,
    computer_tools_for_backend, cua_driver_source, parse_key_chord, screenshot_path,
    set_computer_backend,
};
pub use computer_backend::ComputerBackendKind;
pub use error::ToolError;
pub use mcp::{
    MAX_SERVER_NAME_LEN, MCP_HANDSHAKE_TIMEOUT, MCP_MAX_RESULT_CHARS, MCP_PROTOCOL_VERSION,
    MCP_REQUEST_TIMEOUT, McpCallResult, McpConnection, McpHttpServer, McpOAuthMetadata, McpServer,
    McpServerConfig, McpTool, McpToolInfo, PkcePair, build_mcp_oauth_authorize_url, connect_all,
    derive_pkce_s256, discover_mcp_oauth_metadata, is_valid_server_name, mcp_tool_name,
};

pub use skills::{
    LocalSkill, MAX_SKILL_BYTES, MAX_SKILL_CATALOG_BYTES, MAX_SKILL_DESCRIPTION_CHARS,
    SKILL_TOOL_NAME, SKILLS_HEADER, SkillScope, SkillSet, SkillSource, SkillTool,
    delete_scoped_skill, delete_workspace_skill, edit_workspace_skill, load_workspace_skill,
    load_workspace_skill_for_edit, read_scoped_skill, read_skill_document, save_scoped_skill,
    save_workspace_skill,
};

pub use registry::ToolRegistry;
pub use render::{
    PLACEHOLDER_LINE, PLACEHOLDER_PATH, RENDERABLE_EXTENSIONS, ThemeRenderCommand, expand_template,
    is_renderable, renderer_for, spawn_renderer,
};
pub use sandbox::{
    WORKSPACE_PREVIEW_MAX_BYTES, WORKSPACE_PREVIEW_MAX_IMAGE_BYTES, WorkspacePreview,
    WorkspaceRoot, create_workspace_entry, delete_workspace_entry, list_workspace_files,
    preview_image_mime, read_workspace_preview, rename_workspace_entry,
};
pub use shell_env::{
    DetectedShell, DetectedTool, HostEnvironment, HostOs, ShellKind,
    build_default_one_shot_command, build_one_shot_command, find_in_path, hide_console_window,
    hide_std_console_window, parse_powershell_major,
};
pub use terminal::{
    MAX_TERMINAL_BUFFER_BYTES, MAX_TERMINAL_SESSIONS, TerminalManager, TerminalSessionInfo,
    strip_ansi_and_cr,
};
pub use tool::{
    CommandOutputChunk, DiffPreview, OutputStream, StagedWrite, Tool, ToolContext, ToolOutput,
    ToolPreparation, ToolSpec,
};

/// Convenience: a registry pre-populated with every built-in tool.
pub fn builtin_registry() -> ToolRegistry {
    ToolRegistry::with_builtin()
}

/// Names of every built-in tool, in registration order, for permission editors and docs.
pub fn builtin_tool_names() -> Vec<String> {
    builtin_registry().names()
}

#[cfg(test)]
mod builtin_names_tests {
    use super::builtin_tool_names;

    #[test]
    fn the_builtin_name_list_matches_the_registry() {
        let names = builtin_tool_names();
        assert!(names.contains(&"read_file".to_string()));
        assert!(names.contains(&"run_command".to_string()));
        assert!(
            !names.contains(&"computer_use".to_string()),
            "desktop control is opt-in and must not be listed by default"
        );
    }
}
