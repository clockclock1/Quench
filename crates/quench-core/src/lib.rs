//! Quench core: the agent state machine, conversation context and the streaming LLM client.
//!
//! This crate is GUI-free by design (see `AGENTS.md`): the desktop shell lives in `quench-ui`.
pub mod acp;
pub mod agent_guide;
pub mod browser;
pub mod browser_cdp;
pub mod browser_metadata;
pub mod compaction;
pub mod config;
pub mod config_sync;
pub mod conversation;
pub mod delegation;
pub mod diagnostics;
pub mod error;
pub mod event;
pub mod filesearch;
pub mod import;
pub mod instructions;
pub mod keychain;
pub mod llm;
pub mod mcp;
pub mod media;
pub mod metrics;
pub mod model_catalog;
pub mod models;
pub mod modes;
mod network_tools;
pub mod orchestrator;
pub mod paths;
mod progress;
pub mod projects;
pub mod remote;
pub mod runtime;
pub use progress::{
    GENERATION_STALE_AFTER, GenerationPulse, GenerationState, WorkDetails, WorkPhase, WorkSnapshot,
    WorkTrace, WorkTraceKind,
};
pub mod scheduler;
pub mod session;
pub mod session_model;
pub mod session_reference;
pub mod settings;
pub mod snapshots;
pub mod subagent;
pub mod tool_budget;
pub mod updates;
pub mod vault;
pub mod voice;
pub mod webui;
pub mod workspace_fs;
pub mod worktree;

pub use browser::{
    BrowserAddressError, BrowserHistory, BrowserHostRect, DEFAULT_BROWSER_SCHEME,
    MAX_BROWSER_ADDRESS_CHARS, MIN_BROWSER_HOST_EDGE_PX, browser_host_rect,
    normalize_browser_address,
};
pub use browser_cdp::{
    BROWSER_READ_MAX_CHARS, BROWSER_SHOTS_SUBDIR, BrowserCdpRequest, CDP_COMMAND_TIMEOUT,
    CdpTarget, ENV_CDP_URL, browser_automation_tools, encode_ws_text_frame, list_cdp_targets,
    pick_page_target, send_cdp_command,
};
pub use compaction::{
    CompactionOutcome, ContextBudget, DEFAULT_KEEP_RECENT_STEPS, DEFAULT_KEEP_RECENT_TURNS,
    DEFAULT_OUTPUT_RESERVE_TOKENS, IMAGE_ESTIMATE_TOKENS, MAX_ROLLING_SUMMARY_CHARS,
    OverrunAttribution, PREFLIGHT_COMPACT_TRIGGER_RATIO, REQUEST_OVERHEAD_FIXED_TOKENS,
    REQUEST_OVERHEAD_MARGIN_PCT, RequestBudgetAssessment, TOOL_OUTPUT_TRIM_MARKER,
    UsageBudgetCheck, carry_summary_forward, check_usage_budget, compact_conversation,
    estimate_context_budget, estimate_message_tokens, estimate_message_tokens_cjk,
    estimate_request_budget, estimate_tool_schemas_tokens, find_safe_compaction_split,
    find_step_boundary_split, find_turn_boundary_split, hard_trim_within_turn,
    split_at_turn_boundary, trim_oversized_tool_results_view,
};
pub use config::{
    AgentConfig, AgentMode, DEFAULT_API_BASE, DEFAULT_AUTO_COMPACT_RATIO,
    DEFAULT_CONTEXT_WINDOW_TOKENS, DEFAULT_MAX_STEPS, DEFAULT_MODEL, DEFAULT_SYSTEM_PROMPT,
    ENV_API_BASE, ENV_API_KEY, ENV_MODEL, PermissionMode, UNLIMITED_MAX_STEPS,
};
pub use config::{
    DEFAULT_MAX_ACTIVE_SUBAGENTS, DEFAULT_MAX_SUBAGENT_DEPTH, NetworkProxyConfig, ProviderKind,
    ThinkingLevel, ToolPermission, TurnPermissionCeiling,
};
pub use config_sync::{
    RelocationReport, S3SyncConfig, SignedS3Headers, SyncDomain, hmac_sha256,
    relocate_data_directory, s3_sync_pull, s3_sync_push, sign_s3_request,
};
pub use conversation::{Conversation, Message, Role, ToolCall};
pub use diagnostics::{
    BudgetTraceEvent, ToolTraceEvent, extract_path_hash, normalize_output_for_fingerprint,
    short_sha256,
};
pub use error::{CoreError, LlmError};
pub use event::{
    AgentEvent, AgentState, ApprovalDecision, ApprovalKind, ApprovalRequest,
    BROWSER_ROUTE_REVIEW_PREFIX, TurnId, UserCommand,
};
pub use filesearch::{
    FILE_SEARCH_MAX_DEPTH, FILE_SEARCH_MAX_HITS, FILE_SEARCH_MAX_NODES, FILE_SEARCH_SKIP_DIRS,
    FileHit, find_file_paths, find_files,
};
pub use import::{
    DiscoveredExternalSession, ExternalConfigImport, ImportedTranscript, MAX_IMPORTED_TITLE_CHARS,
    TranscriptFormat, discover_external_sessions, discover_external_sessions_in,
    import_external_tool_configs, import_mcp_file, import_transcript, parse_external_mcp_json,
    parse_mcp_editor_args, parse_timestamp_ms, parse_transcript, preview_external_mcp_json,
    transcript_title,
};
pub use instructions::{
    INSTRUCTION_DIR, INSTRUCTION_FILES, INSTRUCTIONS_HEADER, MAX_INSTRUCTION_BYTES,
    MAX_TOTAL_INSTRUCTION_BYTES, PROJECT_MEMORY_REL_PATH, ProjectInstruction, ProjectInstructions,
    read_project_memory, save_project_memory,
};
pub use keychain::{
    CrashReportInfo, CrashSentinel, KEYCHAIN_TARGET_PREFIX, export_session_markdown,
    keychain_delete_secret, keychain_load_secret, keychain_store_secret, keychain_target_name,
};
pub use llm::{
    AnthropicEvent, AnthropicProvider, AnthropicStreamParser, LlmProvider, LlmRequest,
    LlmStreamEvent, OpenAiCompatibleProvider, OpenAiStreamParser, RetryPolicy, build_http_client,
    is_local_endpoint, provider_for,
};
pub use mcp::{
    McpOAuthGrant, McpOAuthLogin, McpToolSet, parse_server_configs, register_mcp_tools,
    registry_with_mcp, render_server_configs,
};
pub use media::{
    DEFAULT_IMAGE_GEN_MODEL, DEFAULT_IMAGE_GEN_SIZE, DEFAULT_VIDEO_GEN_SIZE, DetectedMediaModel,
    GenerateImageTool, GenerateVideoTool, GeneratedImage, GeneratedVideo, ImageGenConfig,
    VideoGenConfig, detect_image_gen_models, detect_video_gen_models, generate_image,
    generate_image_with_config, generate_video_with_config, is_image_gen_model, is_video_gen_model,
    resolve_image_gen_target, resolve_video_gen_target, transcribe_audio_bytes,
    transcribe_audio_with_config,
};
pub use models::{
    CATALOG, DEFAULT_CAPABILITIES, ModelCapabilities, ModelPricing, PRICING_CATALOG,
    context_window_or, estimate_cost_usd, format_cost_usd, lookup, pricing, resolve,
    supports_reasoning, supports_vision,
};
pub use modes::{
    DEFAULT_MODES, ModeDefinition, ModeSource, default_modes_dir, delete_workspace_mode,
    load_modes, load_modes_in, parse_mode, render_mode_markdown, save_workspace_mode,
    workspace_modes_dir,
};
pub use orchestrator::{
    CANCEL_WORKER_TOOL, COLLECT_WORKER_TOOL, DEFAULT_COLLECT_WAIT_SECS, LIST_WORKERS_TOOL,
    MAX_COLLECT_WAIT_SECS, MAX_ORCHESTRATED_WORKERS, RELEASE_WORKER_TOOL, SEND_WORKER_TOOL,
    SPAWN_WORKER_TOOL, SessionOrchestrator, WorkerActivity, WorkerProviderFactory, WorkerStatus,
    WorkerSummary, orchestrator_tools,
};
pub use paths::{
    PORTABLE_DATA_DIR, PORTABLE_MARKER, UPDATE_CACHE_SUBDIR, data_root, install_root,
    platform_data_root, portable_data_root, update_cache_dir, update_cache_dirs_for_cleanup,
};
pub use projects::{ProjectRecord, ProjectStore, clone_git_repository, validate_git_clone_url};
pub use quench_tools::{
    AskQuestion, BackgroundTaskInfo, BackgroundTaskManager, ComputerBackendKind,
    ComputerDriverStatus, CuaDriverSource, DetectedShell, DetectedTool, DiffPreview,
    HostEnvironment, HostOs, LocalSkill, MAX_BG_LOG_BYTES, MAX_CONCURRENT_BG_TASKS,
    MAX_SKILL_CATALOG_BYTES, MAX_SKILL_DESCRIPTION_CHARS, MAX_TERMINAL_BUFFER_BYTES,
    MAX_TERMINAL_SESSIONS, McpOAuthMetadata, McpServerConfig, OutputStream, PkcePair,
    SKILL_TOOL_NAME, ShellKind, SkillScope, SkillSet, SkillSource, SkillTool, TerminalManager,
    TerminalSessionInfo, TodoItem, TodoStatus, ToolRegistry, WebSearchBackend, WorkspacePreview,
    WorkspaceRoot, active_computer_backend, build_mcp_oauth_authorize_url, builtin_registry,
    builtin_tool_names, computer_tools, computer_tools_for_backend, cua_driver_source,
    delete_scoped_skill, delete_workspace_skill, derive_pkce_s256, discover_mcp_oauth_metadata,
    edit_workspace_skill, load_workspace_skill, load_workspace_skill_for_edit, parse_ask_questions,
    parse_todo_items, read_scoped_skill, read_skill_document, render_todo_list, save_scoped_skill,
    save_workspace_skill, set_computer_backend,
};
pub use remote::{
    REMOTE_CMD_TIMEOUT, REMOTE_READ_MAX_BYTES, RemoteCommandOutput, RemoteDirEntry, RemoteHost,
    RemoteProbeResult, list_remote_dir, parse_ls_entries, probe_remote_host, read_remote_file,
    remote_workspace_tools, resolve_remote_rel_path, run_remote_command, ssh_shell_quote,
    write_remote_file,
};
pub use runtime::{AgentHandle, AgentRuntime, SessionPersistence};
pub use scheduler::{
    CronSchedule, ScheduledRunRecord, ScheduledStore, ScheduledTask, now_epoch_ms,
};
pub use session::{
    CompletionReceipt, FileSessionStore, RewindResult, SessionId, SessionMeta, SessionRecord,
    SessionSearchHit, SessionStore, StorageStats, rebuild_conversation,
};
pub use settings::{
    AppSettings, ConnectionTestResult, CustomSubagent, FileSettingsStore, MAX_FETCHED_MODELS,
    ProviderModelCatalog, ProviderModelMetadata, ProviderModelOverride, ProviderProfile,
    SessionDrawerLayout, SettingsStore, fetch_provider_model_catalog, fetch_provider_models,
    mask_api_key, parse_model_list, parse_provider_model_catalog, test_provider_connection,
};
pub use snapshots::{
    FileSnapshotState, FileTurnSnapshot, MAX_SNAPSHOT_TEXT_BYTES, RollbackOutcome, SnapshotStore,
    TurnSnapshot, build_snapshot_diff, capture_file_state,
};
pub use subagent::{
    DEFAULT_SUBAGENT_STEPS, DEFAULT_SUBAGENT_TIMEOUT, MAX_SUBAGENT_REPORT_CHARS,
    MAX_SUBAGENT_STEPS, MAX_SUBAGENT_TASK_CHARS, MAX_SUBAGENT_TIMEOUT, SubagentProgress,
    SubagentReport, SubagentTool, TASK_TOOL_NAME, clamp_report, clamp_steps, clamp_timeout_seconds,
    run_subagent, subagent_job_title,
};
pub use tool_budget::{
    ACTIVATE_TOOLS_NAME, ALWAYS_ACTIVE_TOOLS, DEFAULT_MAX_DIRECT_TOOLS, LazyToolSelector,
    ToolBudgetPolicy,
};
pub use updates::{
    DEFAULT_RELEASE_REPO, DownloadedUpdate, MAX_UPDATE_ASSET_BYTES, ReleaseAsset, ReleaseInfo,
    check_latest_release, download_and_verify_release, is_newer_version, launch_downloaded_update,
    pick_platform_asset, pick_platform_asset_for_arch,
};
pub use vault::{
    CredentialVault, VAULT_FORMAT_VERSION, VAULT_SECRET_PREFIX, decrypt_payload, encrypt_payload,
    export_encrypted_settings, import_encrypted_settings, sync_pull_file, sync_push_file,
};
pub use voice::{
    DEFAULT_STT_MODEL, LiveVoiceRecorder, LocalVoiceModel, VOICE_MODELS_SUBDIR, VoiceConfig,
    encode_pcm16_wav, list_local_voice_models, pcm16_rms_level, transcribe_with_local_whisper,
};
pub use webui::{
    PairedDevice, PendingWebUiApproval, WEBUI_MAX_ATTACHMENT_BYTES, WEBUI_MAX_ATTACHMENTS,
    WEBUI_PASSWORD_MAX_CHARS, WebUiAction, WebUiAttachment, WebUiChatSubmission, WebUiEventHub,
    WebUiModelOption, WebUiServer, WebUiStatus, WebUiWorkspaceOption,
    build_generative_preview_html, detect_lan_ip, hash_webui_password, render_pairing_badge_svg,
    verify_webui_password,
};
pub use worktree::{
    MergeStrategy, REGISTRY_FILE, REGISTRY_SCHEMA_VERSION, REGISTRY_SUBDIR, WorktreeDiffSummary,
    WorktreeFileStat, WorktreeInfo, WorktreeMergeOptions, WorktreeMergeResult, WorktreeRecord,
    WorktreeRecordStatus, WorktreeRegistry, list_registered, load_registry, record_status,
    register_worktree, registry_path, revert_workspace_file, unregister_worktree,
    workspace_file_diff, workspace_git_status,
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

/// Reads one sandboxed workspace file for the read-only preview panel.
///
/// The path is validated against `workspace`; escaping paths surface as [`CoreError`].
pub fn read_workspace_preview(
    workspace: &std::path::Path,
    path: &str,
) -> Result<quench_tools::WorkspacePreview, CoreError> {
    let root = quench_tools::WorkspaceRoot::new(workspace)?;
    Ok(quench_tools::read_workspace_preview(&root, path)?)
}
