//! Tokio ↔ GPUI multi-session bridge.
//!
//! The GUI never touches files, git, session storage or editors directly. It only sends
//! [`BridgeCommand`]s and consumes [`BridgeEvent`]s. All of that work happens on a dedicated OS
//! thread named [`RUNTIME_THREAD_NAME`] that owns a Tokio runtime; every session gets its own
//! [`AgentRuntime`] so switching sessions never kills a background turn.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use quench_core::session::{DEFAULT_SESSION_TITLE, SavedModeRef, SessionExecution};
use quench_core::settings::{
    SettingsStore, fetch_provider_model_catalog, test_provider_connection,
};
use quench_core::updates::download_and_verify_release_with_progress;
use quench_core::{
    AgentConfig, AgentEvent, AgentMode, AgentRuntime, AppSettings, BackgroundTaskInfo,
    BackgroundTaskManager, CoreError, DEFAULT_RELEASE_REPO, DiscoveredExternalSession,
    FileSessionStore, FileSettingsStore, GeneratedImage, HostEnvironment, McpServerConfig,
    McpToolSet, ModeDefinition, PermissionMode, ProjectInstructions, ProjectRecord, ProjectStore,
    ProviderProfile, ReleaseAsset, ReleaseInfo, RemoteHost, RemoteProbeResult, RollbackOutcome,
    S3SyncConfig, ScheduledRunRecord, ScheduledStore, ScheduledTask, SessionId, SessionMeta,
    SessionPersistence, SessionRecord, SessionSearchHit, SessionStore, SkillScope, SkillSet,
    SkillSource, SnapshotStore, StorageStats, TerminalManager, TerminalSessionInfo, ThinkingLevel,
    TurnId, TurnSnapshot, UserCommand, WebUiChatSubmission, WebUiServer, WebUiStatus,
    WorkspaceRoot, WorktreeDiffSummary, WorktreeInfo, WorktreeMergeOptions, WorktreeMergeResult,
    WorktreeRecord, build_generative_preview_html, check_latest_release, clone_git_repository,
    delete_workspace_mode, discover_external_sessions, export_session_markdown,
    import_external_tool_configs, load_modes, mask_api_key, now_epoch_ms, probe_remote_host,
    read_project_memory, rebuild_conversation, relocate_data_directory, s3_sync_pull, s3_sync_push,
    save_project_memory, save_workspace_mode, sync_pull_file, sync_push_file, workspace_fs,
    worktree,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle as TaskHandle;
use tokio_util::sync::CancellationToken;

use crate::state::AppState;
use quench_core::session_model::SessionModel;

/// A pasted config may contain credentials. Never include its contents in a command debug log.
#[derive(Clone)]
pub struct McpImportText(pub String);
impl std::fmt::Debug for McpImportText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("McpImportText([redacted])")
    }
}

/// Desktop sign-in state for one MCP server.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum McpOAuthStatus {
    /// Discovery or browser authorization is pending.
    Pending,
    /// A session-only grant was installed.
    SignedIn,
    /// There is no active grant or pending authorization.
    Disconnected,
    /// Sign-in failed with a credential-free explanation.
    Failed(String),
}

type McpOAuthResult = (String, u64, Result<quench_core::McpOAuthGrant, String>);
type McpConnectResult = (u64, McpToolSet, Vec<(String, String)>);

/// Name of the OS thread that owns the Tokio runtime and every agent session.
pub const RUNTIME_THREAD_NAME: &str = "quench-tokio-runtime";

/// How long we wait for one session runtime to wind down before abandoning its task.
const SESSION_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Discovered skill metadata surfaced to the Skills settings tab.
/// Actual discovery origin, not a model role or inferred write permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillOrigin {
    Quench,
    PublicAgent,
    Codex,
    Claude,
    Gemini,
    Cursor,
    OpenCode,
    Unknown,
}
impl SkillOrigin {
    /// Stable human-readable source badge shown within the two catalog groups.
    pub fn label(self) -> &'static str {
        match self {
            Self::Quench => "Quench",
            Self::PublicAgent => ".agents",
            Self::Codex => "Codex",
            Self::Claude => "Claude",
            Self::Gemini => "Gemini",
            Self::Cursor => "Cursor",
            Self::OpenCode => "OpenCode",
            Self::Unknown => "Compatible",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillSummary {
    /// Model-facing skill id (`skill:<slug>`).
    pub id: String,
    /// Human-readable name.
    pub name: String,
    /// One-line description shown in the catalog.
    pub description: String,
    /// This is an editable standalone Markdown package in the selected project.
    pub managed: bool,
    /// Scope in which this skill was found.
    pub source: SkillSource,
    /// Absolute path on disk.
    pub path: PathBuf,
    /// Source badge based on the discovered directory.
    pub origin: SkillOrigin,
    /// Exact root containing this package.
    pub origin_root: PathBuf,
    /// Verified discovery conflict (never infer missing dependencies from Markdown).
    pub diagnostic: Option<String>,
    /// Unique package preference and detail key, distinct from its model-facing ID.
    pub toggle_key: String,
}

/// Operation performed on a completed turn. All three preserve the source transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnAction {
    /// Prepare a revised prompt in a new session.
    Edit,
    /// Replay the original prompt from the preceding history.
    Regenerate,
    /// Keep the selected turn and continue from it.
    Branch,
}

/// Resolve the request on a worker. A fallback is only a suggestion for the picker.
pub(crate) fn resolve_session_workspace(
    workspace: PathBuf,
    fallback: PathBuf,
) -> Result<PathBuf, PathBuf> {
    WorkspaceRoot::new(&workspace)
        .map(|_| workspace)
        .map_err(|_| fallback)
}

/// Exact target of a file manager operation, captured before prompting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRequest {
    pub(crate) owner: SessionId,
    pub(crate) workspace: PathBuf,
    pub(crate) path: String,
    pub(crate) revert: bool,
    pub(crate) revision: u64,
}

/// Immutable snapshot shown to the user. Only the worker can prepare it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub(crate) request: FileRequest,
    pub(crate) status: Option<String>,
    hash: Option<[u8; 32]>,
}

impl FileChange {
    fn prepare(request: FileRequest) -> Result<Self, String> {
        use sha2::{Digest, Sha256};
        let root = WorkspaceRoot::new(&request.workspace).map_err(|e| e.to_string())?;
        let status = if request.revert {
            let files = worktree::workspace_git_status(&request.workspace)
                .map_err(|e| e.to_string())?
                .files;
            Some(
                files
                    .into_iter()
                    .find(|f| f.path == request.path)
                    .ok_or("File is no longer listed as changed")?
                    .status,
            )
        } else {
            None
        };
        let hash = if status.as_deref() == Some("D")
            && !root
                .resolve_for_write(&request.path)
                .map_err(|e| e.to_string())?
                .try_exists()
                .map_err(|e| e.to_string())?
        {
            None
        } else {
            let resolved = root
                .resolve_existing(&request.path)
                .map_err(|e| e.to_string())?;
            if !resolved.is_file() {
                return Err("Select a single file".into());
            }
            let mut file = std::fs::File::open(resolved).map_err(|e| e.to_string())?;
            let mut hash = Sha256::new();
            std::io::copy(&mut file, &mut hash).map_err(|e| e.to_string())?;
            Some(hash.finalize().into())
        };
        Ok(Self {
            request,
            status,
            hash,
        })
    }

    fn execute(&self) -> Result<(), String> {
        if Self::prepare(self.request.clone())? != *self {
            return Err("File changed since confirmation. Refresh and try again.".into());
        }
        let FileRequest {
            workspace,
            path,
            revert,
            ..
        } = &self.request;
        if *revert {
            worktree::revert_workspace_file(workspace, path).map_err(|e| e.to_string())
        } else {
            workspace_fs::delete_entry(workspace, path)
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
    }
}

/// Model, reasoning effort, and execution modes inherited from the page active
/// right before creating a new session. Empty fields fall back to defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewSessionDefaults {
    /// Inherited provider profile, model and reasoning effort.
    pub model_selection: Option<quench_core::session_model::SessionModel>,
    /// Inherited `(AgentMode, PermissionMode)`.
    pub execution_modes: Option<(quench_core::AgentMode, quench_core::PermissionMode)>,
}

/// One queued or held follow-up prompt persisted per session across restarts.
///
/// Transient in-flight `SupplementPending` states are never stored as runnable:
/// if an app exits mid-steer, it is saved with `held = true` so restarting never
/// replays it silently as a new turn.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PersistedQueuedPrompt {
    pub id: u64,
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<String>,
    #[serde(default)]
    pub images: Vec<String>,
    #[serde(default)]
    pub held: bool,
}

fn load_queued_prompts(path: &Path) -> HashMap<SessionId, Vec<PersistedQueuedPrompt>> {
    let Ok(bytes) = std::fs::read(path) else {
        return HashMap::new();
    };
    let Ok(raw) = serde_json::from_slice::<HashMap<String, Vec<PersistedQueuedPrompt>>>(&bytes)
    else {
        return HashMap::new();
    };
    raw.into_iter()
        .filter(|(id, items)| !id.is_empty() && !items.is_empty())
        .filter_map(|(id, items)| {
            let sid = SessionId::new(id).ok()?;
            let clean: Vec<PersistedQueuedPrompt> = items
                .into_iter()
                .filter(|item| {
                    !item.text.trim().is_empty()
                        || !item.attachments.is_empty()
                        || !item.images.is_empty()
                })
                .collect();
            (!clean.is_empty()).then_some((sid, clean))
        })
        .collect()
}

fn save_queued_prompts(path: &Path, queues: &HashMap<SessionId, Vec<PersistedQueuedPrompt>>) {
    let Some(parent) = path.parent() else {
        return;
    };
    if let Err(error) = std::fs::create_dir_all(parent) {
        tracing::warn!(%error, "could not create queued prompts directory");
        return;
    }
    let map: std::collections::BTreeMap<&str, &[PersistedQueuedPrompt]> = queues
        .iter()
        .filter(|(_, items)| !items.is_empty())
        .map(|(id, items)| (id.as_str(), items.as_slice()))
        .collect();
    let Ok(json) = serde_json::to_vec(&map) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if let Err(error) = std::fs::write(&tmp, json) {
        tracing::warn!(%error, "could not write queued prompts temp file");
        return;
    }
    if let Err(error) = std::fs::rename(&tmp, path) {
        tracing::warn!(%error, "could not persist queued prompts file");
        let _ = std::fs::remove_file(&tmp);
    }
}

fn load_composer_drafts(path: &Path) -> HashMap<SessionId, String> {
    let Ok(bytes) = std::fs::read(path) else {
        return HashMap::new();
    };
    let Ok(raw) = serde_json::from_slice::<HashMap<String, String>>(&bytes) else {
        return HashMap::new();
    };
    raw.into_iter()
        .filter(|(id, text)| !id.is_empty() && !text.is_empty())
        .filter_map(|(id, text)| SessionId::new(id).ok().map(|sid| (sid, text)))
        .collect()
}

fn save_composer_drafts(path: &Path, drafts: &HashMap<SessionId, String>) {
    let Some(parent) = path.parent() else {
        return;
    };
    if let Err(error) = std::fs::create_dir_all(parent) {
        tracing::warn!(%error, "could not create composer drafts directory");
        return;
    }
    let map: std::collections::BTreeMap<&str, &str> = drafts
        .iter()
        .filter(|(_, text)| !text.is_empty())
        .map(|(id, text)| (id.as_str(), text.as_str()))
        .collect();
    let Ok(json) = serde_json::to_vec(&map) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if let Err(error) = std::fs::write(&tmp, json) {
        tracing::warn!(%error, "could not write composer drafts temp file");
        return;
    }
    if let Err(error) = std::fs::rename(&tmp, path) {
        tracing::warn!(%error, "could not persist composer drafts file");
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Commands the GPUI layer sends to the background thread.
#[derive(Debug, Clone)]
pub enum BridgeCommand {
    /// Bind the right-hand browser to the foreground chat; an empty chat starts with a fresh tab.
    SwitchBrowserSession {
        owner: Option<SessionId>,
        epoch: u64,
        tabs: Vec<(u64, Option<String>, f64)>,
        active: u64,
    },
    /// Update a current committed page's safe restore metadata; never navigate.
    BrowserRememberTab {
        owner: SessionId,
        epoch: u64,
        tab_id: u64,
        address: Option<String>,
    },
    /// An explicit autocomplete pick; typed or pasted lookalikes do not grant access.
    RegisterConversationReference {
        owner: SessionId,
        source: SessionId,
        token: String,
    },
    /// Create a separate transcript at the selected user turn.
    ForkTurn {
        session_id: SessionId,
        turn: usize,
        action: TurnAction,
    },
    /// Fork at a zero-based user-input index counting both `UserMessage` and `Supplement`.
    ForkUserEntry {
        session_id: SessionId,
        entry: usize,
        action: TurnAction,
    },
    /// Rewind an existing session in-place to right before `turn` (0-based user message index),
    /// optionally rolling back file changes from that turn and all later turns.
    RewindTurn {
        session_id: SessionId,
        /// Present only for an explicit whole-turn rerun, never automatic recovery.
        retry_ticket: Option<u64>,
        /// Authoritative identity of the failed turn, required for manual rerun.
        expected_failure_turn: Option<quench_core::TurnId>,
        /// Zero-based user message index to rewind before.
        turn: usize,
        /// When `true`, restore/delete files captured in snapshots from `turn` onward.
        rollback_files: bool,
        /// When `true`, load the rewound prompt & images into the composer for editing.
        restore_draft: bool,
        /// When `true`, immediately re-submit the rewound prompt & images in-place (Regenerate).
        resend: bool,
        /// When `true`, `turn` counts both `UserMessage` and `Supplement` entries equally.
        user_entry: bool,
    },
    /// Read explicitly selected files on a blocking worker, never on the render thread.
    PrepareAttachments {
        session_id: SessionId,
        workspace: PathBuf,
        paths: Vec<PathBuf>,
        images_only: bool,
    },
    /// Resolves local files or folders dragged, pasted, or picked into the composer.
    /// Accepts every file type, attaching external local paths verbatim while still
    /// inlining decodable supported images.
    PrepareDroppedPaths {
        session_id: SessionId,
        workspace: PathBuf,
        paths: Vec<PathBuf>,
    },
    /// List persisted sessions and probe the primary workspace git status.
    LoadSessions,
    /// Startup list and read-only navigation target. Only the data-directory owner prunes.
    LoadDesktopSessions {
        marker_root: Option<PathBuf>,
        prune: bool,
    },
    /// Keep at most one available blank conversation per workspace without
    /// consuming any UI-owned draft, queued prompt or active turn.
    CreateOrReuseDesktopSession {
        workspace: PathBuf,
        current: Option<SessionId>,
        protected: Vec<SessionId>,
        inherit: NewSessionDefaults,
    },
    /// Create a fresh session, optionally inside an isolated git worktree.
    CreateSession {
        /// Workspace (repository root) the session operates in.
        workspace: PathBuf,
        /// Optional title; the default title is used when missing.
        title: Option<String>,
        /// Whether the session runs inside a dedicated worktree.
        use_worktree: bool,
        /// Model and execution settings inherited from the page active before creation.
        inherit: NewSessionDefaults,
    },
    /// Persist one session's unsent composer draft text across restarts.
    SaveComposerDraft {
        /// Target session identifier.
        session_id: SessionId,
        /// Latest draft text; empty string deletes the persisted entry.
        text: String,
    },
    /// Persist one session's queued/held follow-up prompts across restarts.
    SaveQueuedPrompts {
        /// Target session identifier.
        session_id: SessionId,
        /// Waiting/held prompts; empty list deletes the persisted entry.
        items: Vec<PersistedQueuedPrompt>,
    },
    /// Open (and lazily resume) an existing session.
    OpenSession {
        /// Session to open.
        session_id: SessionId,
    },
    /// Forward a [`UserCommand`] to one session without blocking.
    SendAgentCommand {
        /// Target session.
        session_id: SessionId,
        /// Command forwarded to the session runtime.
        command: UserCommand,
        /// The visible desktop policy and selected model for an unopened runtime.
        resume: Option<DesktopResumeConfig>,
    },
    /// Continue the exact latest failed turn without rewinding or composer-origin privileges.
    ContinueFailedTurn {
        session_id: SessionId,
        turn_id: quench_core::TurnId,
        ticket: u64,
        prompt: String,
    },
    /// Rename a session.
    RenameSession {
        /// Target session.
        session_id: SessionId,
        /// New title.
        title: String,
    },
    /// Delete a session and, when present, its worktree.
    DeleteSession {
        /// Target session.
        session_id: SessionId,
        /// Remove the worktree even when it has uncommitted changes.
        force_worktree: bool,
    },
    /// Delete `session_id` only if it is still empty, idle, unpinned, and has no drafts/children.
    DeleteSessionIfEmpty {
        /// Candidate empty session being switched away from.
        session_id: SessionId,
    },
    /// Updates the session id watched for external (e.g. TUI) transcript updates.
    WatchSession {
        /// Currently visible session, if any.
        session_id: Option<SessionId>,
    },
    /// Delete every session (including subagent and archived sessions) belonging to `workspace`.
    DeleteWorkspaceSessions {
        /// Target workspace path.
        workspace: PathBuf,
        /// Remove worktrees even when they have uncommitted changes.
        force_worktree: bool,
    },
    /// Archive or unarchive a session.
    SetSessionArchived {
        /// Target session.
        session_id: SessionId,
        /// Desired archived flag.
        archived: bool,
    },
    /// Pin or unpin a session in the sidebar.
    SetSessionPinned {
        /// Target session.
        session_id: SessionId,
        /// Desired pinned flag.
        pinned: bool,
    },
    /// Persist a completion or read transition without changing the transcript.
    SetCompletionReceipt {
        session_id: SessionId,
        receipt: quench_core::CompletionReceipt,
    },
    /// Copy a session's transcript into a new session and open it.
    ForkSession {
        /// Source session.
        session_id: SessionId,
        /// Title for the copy; `None` inherits the source title.
        title: Option<String>,
    },
    /// Import an external transcript (Claude Code / Codex / generic JSONL) as a new session.
    ImportTranscript {
        /// Raw transcript text.
        transcript: String,
        /// Workspace the imported session runs in; `None` uses the launch directory.
        workspace: Option<PathBuf>,
    },
    /// Probe whether a workspace is a git repository.
    ProbeWorkspaceGit {
        /// Workspace to probe.
        workspace: PathBuf,
    },
    /// Compute the worktree diff summary of one session.
    QueryWorktreeDiff {
        /// Target session.
        session_id: SessionId,
    },
    /// Load persisted settings, seeding a default profile from the environment once.
    LoadSettings,
    /// Probe one saved MCP server without replacing the active tool registry.
    TestMcpServer {
        name: String,
    },
    /// Starts OAuth for one user-configured HTTP MCP server.
    StartMcpOAuth {
        name: String,
    },
    /// Cancels sign-in or forgets one session-only OAuth grant.
    DisconnectMcpOAuth {
        name: String,
    },
    /// Persist visual preferences without touching runtime or provider configuration.
    SaveLayout {
        reading_width: Option<u16>,
        drawer_width_ratio: Option<f32>,
        session_drawer_layouts: BTreeMap<String, quench_core::SessionDrawerLayout>,
        collapsed_projects: Vec<PathBuf>,
        project_order: Vec<PathBuf>,
        sidebar_sort: Option<String>,
        sidebar_show_archived: Option<bool>,
    },
    /// Change only persisted defaults for sessions created in the future.
    SaveAgentDefaults {
        /// Default mode or no change.
        agent_mode: Option<AgentMode>,
        /// Default permission or no change.
        permission_mode: Option<PermissionMode>,
        /// Automatic archival setting or no change. The inner `None` disables it.
        archive_days: Option<Option<u16>>,
    },
    /// Persist settings and hot-switch every running session.
    SaveSettings {
        /// Settings chosen in the settings panel.
        settings: AppSettings,
    },
    /// Probe one provider profile without blocking the UI.
    TestConnection {
        /// Profile to probe.
        profile: ProviderProfile,
    },
    /// Fetch live model identifiers from `GET <api_base>/models`.
    FetchProviderModels {
        /// Profile to query.
        profile: ProviderProfile,
    },
    /// Save an explicit model choice for just this conversation.
    SetSessionModel {
        session_id: SessionId,
        profile_id: String,
        model: String,
    },
    /// Hot-switch the reasoning effort level for the active session and persist it.
    SetThinkingLevel {
        /// Session to update.
        session_id: SessionId,
        /// Desired reasoning effort.
        level: ThinkingLevel,
    },
    /// Load uncommitted Git changes for any repository (normal or worktree).
    LoadWorkspaceGitStatus {
        /// Workspace root to inspect.
        workspace: PathBuf,
    },
    /// Load the unified diff for one changed file in `workspace`.
    LoadWorkspaceFileDiff {
        /// Workspace root.
        workspace: PathBuf,
        /// Repository-relative file path.
        path: String,
    },
    /// Read an exact version before asking for confirmation.
    PrepareFileChange(FileRequest),
    /// Apply only the file version the user confirmed.
    ApplyFileChange(FileChange),
    /// Walk the workspace directory tree for the right-drawer Files browser.
    ListWorkspaceTree {
        /// Workspace root.
        workspace: PathBuf,
    },
    /// Discover user and workspace skills for Settings -> Skills.
    LoadSkills {
        /// Active workspace root.
        workspace: PathBuf,
        /// Explicit management scope; never inferred from a document ID.
        scope: SkillScope,
    },
    /// Save one exact package (or an entire displayed Global group) in one transaction.
    SetSkillEnabled {
        workspace: PathBuf,
        scope: SkillScope,
        revision: u64,
        /// None = one exact row; Some(true)=Quench, Some(false)=public compatibility group.
        managed_group: Option<bool>,
        keys: Vec<String>,
        enabled: bool,
        expected_disabled: Vec<String>,
    },
    /// Load a complete editable skill document, not the preview.
    LoadWorkspaceSkillEdit {
        /// Active workspace root.
        workspace: PathBuf,
        /// Explicit management scope; never inferred from a document ID.
        scope: SkillScope,
        /// Editor generation, guarding deferred responses after switching documents.
        revision: u64,
        /// Existing app-managed skill ID.
        skill_id: String,
    },
    /// Save a workspace skill Markdown file and reload the catalog.
    SaveWorkspaceSkill {
        /// Active workspace root.
        workspace: PathBuf,
        /// Explicit management scope; never inferred from a document ID.
        scope: SkillScope,
        /// Editor generation, guarding deferred responses after switching documents.
        revision: u64,
        /// When editing, preserve this app-managed skill ID.
        existing_id: Option<String>,
        /// Display name of the skill.
        name: String,
        /// One-line description.
        description: String,
        /// Markdown instruction body.
        body: String,
    },
    /// Delete a workspace-local skill file and reload the catalog.
    DeleteWorkspaceSkill {
        /// Active workspace root.
        workspace: PathBuf,
        /// Explicit management scope; never inferred from a document ID.
        scope: SkillScope,
        /// Skill id (`skill:<slug>`).
        skill_id: String,
    },
    /// Read a file or discover standard external MCP configs for preview only.
    ImportExternalConfigs {
        /// Active workspace root.
        workspace: PathBuf,
        /// Optional file explicitly selected in the picker.
        file: Option<PathBuf>,
    },
    /// Preview a pasted external MCP config without touching the disk or starting a process.
    PreviewMcpText {
        text: McpImportText,
    },
    /// Persist the displayed candidates without activating them or overwriting names.
    ApplyMcpImport {
        preview: quench_core::ExternalConfigImport,
    },
    /// Probe host OS, installed shells (with versions), and CLI tools on the background thread.
    LoadHostEnvironment,
    /// Open a new built-in interactive terminal tab rooted at `workspace` / `rel_cwd`.
    OpenTerminal {
        /// Workspace root.
        workspace: PathBuf,
        /// Optional relative directory inside `workspace`.
        rel_cwd: Option<String>,
        /// Optional detected shell id (`pwsh`, `powershell`, `cmd`, `git-bash`, `zsh`, `bash`).
        shell_id: Option<String>,
    },
    /// Send a command or input line to a running built-in terminal tab.
    SendTerminalInput {
        /// Terminal tab identifier (`term-1`, ...).
        id: String,
        /// Input line (newline appended automatically).
        line: String,
    },
    /// Stop and restart a built-in terminal tab's shell process cleanly.
    RestartTerminal {
        /// Terminal tab identifier (`term-1`, ...).
        id: String,
    },
    /// Clear the accumulated output buffer of one built-in terminal tab.
    ClearTerminal {
        /// Terminal tab identifier (`term-1`, ...).
        id: String,
    },
    /// Close and terminate a built-in terminal tab.
    CloseTerminal {
        /// Terminal tab identifier (`term-1`, ...).
        id: String,
    },
    /// Request the current list of open built-in terminal tabs.
    ListTerminals,
    /// Start a background shell task managed by [`BackgroundTaskManager`].
    StartBackgroundTask {
        /// Workspace directory the command runs in.
        workspace: PathBuf,
        /// Shell command string.
        command: String,
        /// Optional detected shell id (`pwsh`, `powershell`, `cmd`, `git-bash`, `zsh`, `bash`).
        shell_id: Option<String>,
    },
    /// Poll the current list and rolling logs of background shell tasks.
    ListBackgroundTasks,
    /// Terminate a running background task's process tree.
    StopBackgroundTask {
        /// Task identifier (`bg-1`, ...).
        id: String,
    },
    /// Remove a finished background task entry from the dock.
    RemoveBackgroundTask {
        /// Task identifier (`bg-1`, ...).
        id: String,
    },
    /// Full-text search across persisted session titles and transcripts (`Ctrl+K`).
    SearchTranscripts {
        /// Query string.
        query: String,
        /// Monotonic revision so stale hits are ignored.
        revision: u64,
    },
    /// Compute session counts and disk usage for Settings -> Storage & Cleanup.
    LoadStorageStats,
    /// Permanently remove all archived sessions and refresh storage stats.
    ClearArchivedSessions,
    /// Load a worker/subagent session's persisted transcript for drawer inspection.
    LoadWorkerTranscript {
        /// Worker session id.
        session_id: SessionId,
    },
    /// Scan workspace instructions, `.quench/MEMORY.md`, and custom modes.
    LoadProjectContext {
        /// Active workspace root.
        workspace: PathBuf,
    },
    /// Open a known workspace instruction document in the external editor.
    OpenProjectInstruction {
        /// Workspace to validate.
        workspace: PathBuf,
        /// A previously discovered workspace-relative instruction path.
        path: String,
    },
    /// Save persistent project memory within the workspace.
    SaveProjectMemory {
        /// Active workspace root.
        workspace: PathBuf,
        /// Markdown memory body.
        content: String,
    },
    /// Save a custom mode under `<workspace>/.quench/modes/<id>.md`.
    SaveWorkspaceMode {
        /// Active workspace root.
        workspace: PathBuf,
        /// Mode definition to write.
        mode: ModeDefinition,
    },
    /// Delete a workspace custom mode by id.
    DeleteWorkspaceMode {
        /// Active workspace root.
        workspace: PathBuf,
        /// Mode slug identifier.
        id: String,
    },
    /// Hot-switch the active custom mode on a live session (or `None` to return to built-in mode).
    SelectCustomMode {
        /// Target session.
        session_id: SessionId,
        /// Visible effective workspace at the time of the explicit choice.
        workspace: PathBuf,
        expected_revision: u64,
        /// Custom mode definition, or `None`.
        mode: Option<ModeDefinition>,
    },
    /// Export encrypted settings bundle to a sync file path.
    SyncPush {
        /// Settings to encrypt and write.
        settings: AppSettings,
        /// Destination file path.
        path: PathBuf,
        /// User encryption passphrase.
        passphrase: String,
    },
    /// Decrypt and restore settings from an encrypted sync file path.
    SyncPull {
        /// Source encrypted bundle path.
        path: PathBuf,
        /// User decryption passphrase.
        passphrase: String,
    },
    /// Load persisted recurring scheduled tasks.
    LoadScheduledTasks,
    /// Insert or update one recurring scheduled task.
    UpsertScheduledTask {
        /// Task definition to save.
        task: ScheduledTask,
    },
    /// Delete a recurring scheduled task by id.
    DeleteScheduledTask {
        /// Task identifier.
        id: String,
    },
    /// Immediately trigger one scheduled task.
    RunScheduledTaskNow {
        /// Task identifier.
        id: String,
    },
    /// Start the token-authenticated WebUI HTTP server on `port`.
    StartWebUi {
        /// TCP port (e.g. 17890).
        port: u16,
        /// When `true`, bind `0.0.0.0` so LAN devices can connect; otherwise `127.0.0.1` only.
        allow_lan: bool,
    },
    /// Stop the WebUI HTTP server.
    StopWebUi,
    /// Rotate the 6-digit one-time WebUI pairing code.
    RotateWebUiCode,
    /// Enable or disable remote tool approvals for one paired WebUI device.
    SetWebUiDeviceApprove {
        /// Device id returned when pairing.
        device_id: String,
        /// Whether this device may approve tool/diff calls.
        can_approve: bool,
    },
    /// Revoke one paired WebUI device and immediately invalidate its token.
    RevokeWebUiDevice {
        /// Device id returned when pairing.
        device_id: String,
    },
    /// Configure (`Some`) or clear (`None`) the fixed WebUI login password.
    /// Hashed on the worker thread before persisting — never logged or stored in plaintext.
    SetWebUiPassword {
        /// Raw password text (letters, digits, symbols, Unicode), or `None` to clear.
        password: Option<String>,
    },
    /// Probe SSH connectivity to a configured [`RemoteHost`].
    ProbeRemoteHost {
        /// Remote host to test.
        host: RemoteHost,
    },
    /// Generate an AI image into `<workspace>/.quench/generated/` via `/images/generations`.
    GenerateImage {
        session_id: SessionId,
        /// Active workspace root.
        workspace: PathBuf,
        /// Text prompt.
        prompt: String,
        /// Image dimensions (e.g. `1024x1024`).
        size: String,
    },
    /// Transcribe an audio file via `/audio/transcriptions` (Whisper).
    TranscribeAudioFile {
        session_id: SessionId,
        /// Path to a local audio file (`.wav`, `.mp3`, `.m4a`, `.webm`, ...).
        path: PathBuf,
    },
    /// Register a local HTML/SVG/Mermaid snippet on the local preview server for WebView2.
    OpenGenerativePreview {
        /// Session that requested this local preview.
        owner: Option<SessionId>,
        /// Fenced code language (`mermaid`, `html`, `svg`).
        lang: String,
        /// Raw diagram or markup body.
        snippet: String,
    },
    /// Query GitHub Releases for a newer Quench version and release notes.
    CheckForUpdates,
    /// Idle gate requested only *after* an explicit installer confirmation. The actor
    /// holds dispatch while a granted lease exists, so scheduled/remote jobs cannot race exit.
    GuardUpdateExit {
        /// When true, actively closes tasks, terminals, voice and background jobs
        /// instead of waiting for them to become idle.
        force: bool,
        /// The result of the authoritative runtime checks.
        grant: watch::Sender<Option<bool>>,
        /// Dropping the UI sender releases the dispatch hold.
        hold: watch::Receiver<()>,
    },
    /// Probe install compatibility. Only the primary window may acknowledge an installed build.
    InitializeUpdateCache {
        /// Whether this window owns the data directory.
        primary: bool,
    },
    /// Inspect bytes only for the current official asset, never run a cached executable.
    InspectUpdateCache {
        /// Asset obtained from verified release metadata.
        asset: ReleaseAsset,
        /// UI generation invalidated by a newer check or download.
        generation: u64,
    },
    /// Reveal a verified package for manual handling; never execute the package.
    RevealUpdatePackage {
        /// Independently verified local package.
        package: quench_core::DownloadedUpdate,
    },
    /// Download and verify a platform release asset; opening or installing is a separate action.
    DownloadAndInstallUpdate {
        /// Selected release asset for this platform.
        asset: ReleaseAsset,
    },
    /// Load persisted workspace projects from `ProjectStore`.
    LoadProjects,
    /// Save or update a project record in `ProjectStore`.
    UpsertProject {
        /// Project metadata to save.
        record: ProjectRecord,
    },
    /// Register a local folder selected by the user, without creating a session.
    RegisterProjectFolder {
        path: PathBuf,
        /// Identifies a Settings add form; absent for actions from the sidebar.
        request_id: Option<u64>,
    },
    /// Change project archive/pin state without overwriting the rest of the record.
    RenameProject {
        id: String,
        name: String,
    },
    SetProjectFlags {
        id: String,
        archived: Option<bool>,
        pinned: Option<bool>,
    },
    /// Remove a project record from `ProjectStore`.
    DeleteProject {
        /// Project id to remove.
        id: String,
    },
    /// Clone a Git repository into `dest_dir` and register it in `ProjectStore`.
    CloneProjectRepo {
        /// Git remote URL.
        url: String,
        /// Target destination directory.
        dest_dir: PathBuf,
        /// Display name for the registered project.
        name: String,
        /// Identifies the Settings add form that initiated the clone.
        request_id: Option<u64>,
    },
    /// Auto-discover external agent sessions (Claude Code / Codex / OpenCode / PI-Desktop).
    DiscoverExternalSessions,
    /// Export one Quench session transcript to a Markdown file on disk.
    ExportSessionMarkdown {
        /// Session id to export.
        session_id: SessionId,
        /// Destination `.md` path.
        dest_path: PathBuf,
    },
    /// Push encrypted settings bundle to S3/R2-compatible object storage.
    S3SyncPush {
        /// Settings to encrypt and upload.
        settings: AppSettings,
        /// Encryption passphrase.
        passphrase: String,
    },
    /// Pull and decrypt settings bundle from S3/R2-compatible object storage.
    S3SyncPull {
        /// S3 connection configuration.
        config: S3SyncConfig,
        /// Decryption passphrase.
        passphrase: String,
    },
    /// Relocate Quench's local data directory to a new destination folder.
    RelocateDataDir {
        /// Destination data directory path.
        dest_dir: PathBuf,
    },
    /// Send a native OS desktop / system-tray notification on the background thread.
    SendDesktopNotification {
        /// Notification title.
        title: String,
        /// Notification body.
        body: String,
    },
    /// Load message-owned per-turn file snapshots for `session_id`.
    LoadTurnSnapshots {
        /// Session id whose snapshots are loaded.
        session_id: SessionId,
    },
    /// Load live Billion-Context (`acp-kernel`) compression status report for `session_id`.
    LoadAcpStatus {
        /// Session id to inspect.
        session_id: SessionId,
    },
    /// Roll back one file (`file_path = Some`) or an entire turn (`file_path = None`) to its snapshot.
    RollbackTurnSnapshot {
        /// Session owning the snapshot.
        session_id: SessionId,
        /// Workspace root the rollback applies to.
        workspace: PathBuf,
        /// Turn id to roll back.
        turn_id: TurnId,
        /// Optional workspace-relative file path; `None` rolls back every file in the turn.
        file_path: Option<String>,
    },
    /// Create a new empty file or folder inside `workspace` (sandboxed).
    CreateWorkspaceEntry {
        /// Workspace root.
        workspace: PathBuf,
        /// Relative path to create.
        rel_path: String,
        /// `true` to create a directory, `false` to create an empty file.
        is_dir: bool,
    },
    /// Rename or move an existing file or directory inside `workspace` (sandboxed).
    RenameWorkspaceEntry {
        /// Workspace root.
        workspace: PathBuf,
        /// Existing relative path.
        from: String,
        /// New relative path.
        to: String,
    },
    /// Reveal a workspace file or directory in the OS file manager.
    RevealInExplorer {
        /// Workspace root.
        workspace: PathBuf,
        /// Relative path to reveal.
        rel_path: String,
    },
    /// Open a workspace file with the operating system's default application.
    OpenWithDefaultApp {
        /// Workspace root.
        workspace: PathBuf,
        /// Relative path to open.
        rel_path: String,
    },
    /// Open the operating system's "Open With..." application picker for a workspace file.
    OpenWithAppPicker {
        /// Workspace root.
        workspace: PathBuf,
        /// Relative path to open.
        rel_path: String,
    },
    /// Serve a workspace HTML/SVG artifact on the local preview server for the right Browser tab.
    PreviewWorkspaceFileInBrowser {
        /// Session that requested the file preview.
        owner: Option<SessionId>,
        /// Workspace root.
        workspace: PathBuf,
        /// Relative path to preview.
        rel_path: String,
    },
    /// Open an interactive OS terminal rooted at a workspace directory (or a file's parent).
    OpenInTerminal {
        /// Workspace root.
        workspace: PathBuf,
        /// Optional relative path inside `workspace`.
        rel_path: Option<String>,
    },
    MergeWorktree {
        /// Session whose worktree is merged.
        session_id: SessionId,
        /// Merge strategy, commit message and cleanup flags.
        options: WorktreeMergeOptions,
    },
    /// Ask one session runtime to compact its conversation.
    CompactSession {
        /// Target session.
        session_id: SessionId,
    },
    /// Update `agent_mode` and `permission_mode` on a live session without blocking UI.
    UpdateSessionModes {
        /// Target session.
        session_id: SessionId,
        /// Visible effective workspace at the time of the explicit choice.
        workspace: PathBuf,
        expected_revision: u64,
        /// Desired operating mode.
        agent_mode: AgentMode,
        /// Desired permission policy.
        permission_mode: PermissionMode,
    },
    /// Look up palette paths outside the UI thread.
    SearchFiles {
        workspace: PathBuf,
        query: String,
        revision: u64,
    },
    /// List sandboxed workspace files matching `query` for `@` mention autocomplete.
    ListWorkspaceFiles {
        /// Workspace to scan.
        workspace: PathBuf,
        /// Substring query typed after `@`.
        query: String,
    },
    /// Load one workspace file for the read-only work-panel preview.
    PreviewWorkspaceFile {
        /// Session that opened the file, independent of its workspace path.
        owner: Option<SessionId>,
        /// Monotonic request number.
        revision: u64,
        /// Sandbox root the path is validated against.
        workspace: PathBuf,
        /// Workspace-relative path.
        path: String,
    },
    /// Attach a fresh session to a worktree that is still on disk but has no session.
    AdoptOrphanWorktree {
        /// Repository root whose registry holds the record.
        workspace: PathBuf,
        /// Short worktree id recorded in `.quench/worktrees.json`.
        short_id: String,
    },
    /// Remove an orphaned worktree; `force` discards its uncommitted changes.
    CleanOrphanWorktree {
        /// Repository root whose registry holds the record.
        workspace: PathBuf,
        /// Short worktree id recorded in `.quench/worktrees.json`.
        short_id: String,
        /// Discard uncommitted changes instead of reporting a dirty worktree.
        force: bool,
    },
    /// Start capturing live microphone audio for voice input.
    StartVoiceRecording {
        session_id: SessionId,
    },
    /// End microphone capture without transcription or network transmission.
    DiscardVoiceRecording,
    /// Stop live microphone capture and transcribe the captured audio.
    StopVoiceRecording,
    ManageVoiceDeployment {
        remove: bool,
    },
    CancelVoiceDeployment,
    TestVoiceConnection,
    /// Open a file in the user's editor; never blocks the UI.
    OpenInEditor {
        /// File to open.
        path: PathBuf,
        /// Optional 1-based line to jump to.
        line: Option<u32>,
    },
    /// Stop every session and leave the background thread.
    Shutdown,
    /// Start the embedded browser host, or navigate a tab when it is already running.
    BrowserNavigate {
        /// Target browser tab (`None` uses the currently active tab).
        tab_id: Option<u64>,
        /// Absolute `http(s)` or local `file:///` address to load.
        address: String,
        /// Parent window the host becomes a child of, when the panel already knows it.
        parent: Option<isize>,
    },
    /// Open (or reuse) a browser tab with `tab_id` and optionally navigate it immediately.
    BrowserOpenTab {
        /// Monotonic tab identifier allocated by the UI.
        tab_id: u64,
        /// Optional initial address to load inside the tab.
        address: Option<String>,
        /// Whether to switch focus/visibility to the newly opened tab.
        activate: bool,
        /// Parent window handle if known.
        parent: Option<isize>,
    },
    /// Switch the visible embedded WebView to `tab_id`.
    BrowserSelectTab {
        /// Tab identifier to activate.
        tab_id: u64,
        /// Parent window handle if known.
        parent: Option<isize>,
    },
    /// Destroy `tab_id`'s WebView and optionally switch to `fallback_active`.
    BrowserCloseTab {
        /// Tab identifier to close.
        tab_id: u64,
        /// Tab identifier to activate after closing, if any.
        fallback_active: Option<u64>,
    },
    /// Reload whatever the embedded browser currently shows.
    BrowserReload,
    /// Move within the embedded browser's native history.
    BrowserGo {
        /// Negative for back, positive for forward.
        delta: i32,
    },
    /// Show or hide the embedded browser.
    BrowserSetVisible {
        /// `true` to show the page, `false` to leave it hidden behind other UI.
        visible: bool,
    },
    /// Re-parent the embedded browser under a new native window handle.
    BrowserReparent {
        /// Parent window handle, as `isize` so the command stays `Send` on every platform.
        parent: isize,
    },
    /// Move and resize the embedded browser inside its parent client area.
    BrowserSetBounds {
        /// Left edge in parent-client pixels.
        x: i32,
        /// Top edge in parent-client pixels.
        y: i32,
        /// Width in pixels.
        width: i32,
        /// Height in pixels.
        height: i32,
    },
    /// Enable or disable mouse passthrough on the WebView child HWND during pane drags.
    BrowserSetMousePassthrough {
        /// `true` to let mouse events pass through to GPUI splitters.
        enabled: bool,
    },
    /// Open WebView2 DevTools for the embedded browser.
    BrowserOpenDevTools,
    /// Set the embedded browser zoom factor (`0.5..=2.0`).
    BrowserSetZoom {
        /// Scale factor (`1.0` = 100%).
        factor: f64,
    },
    /// Sync the embedded browser's dark/light scheme and backdrop colour with Quench.
    BrowserSetTheme {
        /// Whether Quench is currently in a dark theme.
        dark: bool,
        /// RGBA backdrop colour matching Quench's viewport frame.
        bg: (u8, u8, u8, u8),
    },
    /// Destroy the embedded browser and release its `msedgewebview2.exe` processes.
    BrowserClose,
}

/// Events the background thread sends to the GPUI layer.
#[derive(Debug, Clone)]
pub enum BridgeEvent {
    /// Native receipts retain their immutable session owner even when delivered after a switch.
    BrowserScoped {
        owner: Option<SessionId>,
        epoch: u64,
        event: Box<BridgeEvent>,
    },
    /// Workspace vanished before session creation. Never substitute a different project.
    WorkspaceUnavailable {
        workspace: PathBuf,
        suggestion: PathBuf,
    },
    /// Persisting the settings form failed.
    SettingsSaveFailed {
        message: String,
    },
    /// Ask the foreground to confirm a versioned operation.
    FileChangeReady(FileChange),
    /// The new transcript and runtime are ready for a branch or a revised prompt.
    TurnForked {
        source: SessionId,
        session_id: SessionId,
        action: TurnAction,
        prompt: String,
        images: Vec<String>,
    },
    /// An existing session was rewound in-place before a user turn.
    TurnRewound {
        session_id: SessionId,
        retry_ticket: Option<u64>,
        meta: SessionMeta,
        records: Vec<SessionRecord>,
        prompt: String,
        images: Vec<String>,
        restore_draft: bool,
        resend: bool,
        rollback_outcome: Option<RollbackOutcome>,
        snapshots: Vec<TurnSnapshot>,
    },
    /// The explicitly requested rerun failed; a generic background error cannot release this latch.
    ManualRetryAborted {
        session_id: SessionId,
        ticket: u64,
    },
    /// Receipt for an explicit continuation. A rejected delivery does not add a user message.
    ManualContinuationSettled {
        session_id: SessionId,
        ticket: u64,
        delivered: bool,
    },
    /// Validated paths and image payloads from one picker or file drop.
    AttachmentsReady {
        session_id: SessionId,
        files: Vec<String>,
        images: Vec<String>,
        rejected: bool,
    },
    DesktopSessionsLoaded {
        sessions: Vec<SessionMeta>,
        initial: Option<SessionId>,
    },
    SessionsLoaded {
        /// Persisted sessions.
        sessions: Vec<SessionMeta>,
    },
    /// A session was created and saved.
    /// An existing empty conversation satisfied the new-chat request.
    DesktopSessionReused {
        session_id: SessionId,
    },
    SessionCreated {
        /// Metadata of the new session.
        meta: SessionMeta,
    },
    /// A session is open; `records` is its persisted transcript.
    SessionOpened {
        /// Metadata of the opened session.
        meta: SessionMeta,
        /// Persisted transcript records, oldest first.
        records: Vec<SessionRecord>,
    },
    /// A latest-wins sidebar transcript read, independent of the agent command queue.
    SessionPreview {
        session_id: SessionId,
        request: u64,
        result: Result<Box<PreparedSession>, String>,
    },
    /// A remote/LAN turn started before a desktop reader loaded this session.
    RuntimeHistoryPrepared {
        session_id: SessionId,
        state: Box<AppState>,
    },
    /// Metadata changed (tokens, title, timestamps).
    SessionUpdated {
        /// Fresh metadata.
        meta: SessionMeta,
    },
    /// Positive acknowledgement of an explicit execution-settings edit; never sent on conflicts.
    SessionExecutionSaved {
        meta: SessionMeta,
    },
    /// A session was deleted from disk.
    SessionDeleted {
        /// Deleted session id.
        session_id: SessionId,
    },
    /// The worktree is dirty and the user must confirm a forced delete.
    DeleteNeedsForce {
        /// Session whose worktree is dirty.
        session_id: SessionId,
        /// Worktree path.
        worktree_path: PathBuf,
        /// Short `git status` output.
        status: String,
    },
    /// Worktrees recorded in `.quench/worktrees.json` that no session owns any more.
    OrphanWorktreesListed {
        /// Workspace the listing was computed for, so adoption targets the same registry.
        workspace: PathBuf,
        /// Records still present on disk, newest first.
        orphans: Vec<WorktreeRecord>,
    },
    /// An orphaned worktree has uncommitted changes; cleaning it requires `force`.
    OrphanWorktreeDirty {
        /// Short id recorded in the registry.
        short_id: String,
        /// Worktree path.
        path: PathBuf,
        /// Short `git status` output.
        status: String,
    },
    /// An orphaned worktree was removed and its registry record deleted.
    OrphanWorktreeCleaned {
        /// Short id recorded in the registry.
        short_id: String,
    },
    /// Git status of a workspace.
    WorkspaceGitStatus {
        /// Probed workspace.
        workspace: PathBuf,
        /// `true` when the workspace is inside a git repository.
        is_git_repo: bool,
    },
    /// Diff summary of a session worktree.
    WorktreeDiffLoaded {
        /// Session the summary belongs to.
        session_id: SessionId,
        /// Computed summary.
        summary: WorktreeDiffSummary,
    },
    /// A [`BridgeCommand::QueryWorktreeDiff`] failed; the drawer shows the reason instead of
    /// spinning on `DiffPending` forever.
    WorktreeDiffFailed {
        /// Session the failed query belongs to.
        session_id: SessionId,
        /// Human-readable failure reason.
        message: String,
    },
    /// Result of [`BridgeCommand::LoadSettings`].
    SettingsLoaded {
        /// Persisted (or environment seeded) settings.
        settings: AppSettings,
        /// `true` when the shell should show the onboarding flow.
        needs_onboarding: bool,
    },
    /// Session defaults were saved without changing an already-open session.
    AgentDefaultsSaved {
        /// Complete settings with the merged persisted values.
        settings: AppSettings,
    },
    /// Settings were persisted by [`BridgeCommand::SaveSettings`].
    SettingsSaved {
        /// Settings that are now stored and applied.
        settings: AppSettings,
    },
    /// Result of [`BridgeCommand::TestConnection`].
    ConnectionTestFinished {
        /// Profile that was probed.
        profile_id: String,
        /// `true` when the provider answered.
        ok: bool,
        /// Human readable status message.
        message: String,
        /// Round-trip latency in milliseconds; `0` on failure.
        latency_ms: u64,
    },
    /// Result of [`BridgeCommand::FetchProviderModels`].
    ProviderModelsFetched {
        /// Profile that was queried.
        profile_id: String,
        /// Sorted model identifiers returned by the endpoint.
        models: Vec<String>,
        /// Exact model IDs whose provider disclosed optional metadata.
        metadata: BTreeMap<String, quench_core::ProviderModelMetadata>,
        /// Redacted error message on failure.
        error: Option<String>,
    },
    /// Uncommitted Git changes for the active workspace (works in ordinary repos and worktrees).
    WorkspaceGitStatusLoaded {
        /// Workspace that was inspected.
        workspace: PathBuf,
        /// Diff summary, or `None` when not a Git repository.
        summary: Option<WorktreeDiffSummary>,
    },
    /// Unified diff of one file inside `workspace`.
    WorkspaceFileDiffLoaded {
        /// Workspace root.
        workspace: PathBuf,
        /// Repository-relative path.
        path: String,
        /// Unified diff text.
        diff: String,
        /// Error message when loading failed.
        error: Option<String>,
    },
    /// Outcome of reverting one file in `workspace`.
    WorkspaceFileReverted {
        /// Workspace root.
        workspace: PathBuf,
        /// Reverted relative path.
        path: String,
        /// Error message on failure.
        error: Option<String>,
    },
    /// Workspace file tree for the right drawer's Files tab.
    WorkspaceTreeLoaded {
        /// Workspace root.
        workspace: PathBuf,
        /// Sorted relative paths respecting `.gitignore`.
        files: Vec<String>,
    },
    /// Discovered skills for Settings -> Skills.
    SkillsLoaded {
        /// Workspace that was scanned.
        workspace: PathBuf,
        /// Explicit management scope; never inferred from a document ID.
        scope: SkillScope,
        /// Discovered standalone skills across user and workspace roots.
        skills: Vec<SkillSummary>,
    },
    /// Authoritative durable preference receipt. No package files are modified.
    SkillPreferencesSaved {
        workspace: PathBuf,
        scope: SkillScope,
        revision: u64,
        disabled: Option<Vec<String>>,
        error: Option<String>,
    },
    /// Complete workspace skill body, loaded only on explicit Edit.
    WorkspaceSkillEditLoaded {
        /// Requested workspace.
        workspace: PathBuf,
        /// Explicit management scope; never inferred from a document ID.
        scope: SkillScope,
        /// Editor generation, guarding deferred responses after switching documents.
        revision: u64,
        /// Requested skill ID.
        skill_id: String,
        /// Name, description and Markdown body, or a load failure.
        result: Result<(String, String, String), String>,
    },
    /// Outcome of saving a workspace skill.
    SkillSaved {
        /// Workspace root.
        workspace: PathBuf,
        /// Explicit management scope; never inferred from a document ID.
        scope: SkillScope,
        /// Editor generation, guarding deferred responses after switching documents.
        revision: u64,
        /// Saved skill id on success.
        skill_id: Option<String>,
        /// Error message on failure.
        error: Option<String>,
    },
    /// Outcome of deleting a workspace skill.
    SkillDeleted {
        /// Workspace root.
        workspace: PathBuf,
        /// Explicit management scope; never inferred from a document ID.
        scope: SkillScope,
        /// Deleted skill id.
        skill_id: String,
        /// Error message on failure.
        error: Option<String>,
    },
    /// Result of a read-only scan; no processes or HTTP requests have started.
    McpImportPreview {
        preview: quench_core::ExternalConfigImport,
    },
    /// Import feedback is sent only after the settings write has completed.
    McpImportFinished {
        added: usize,
        issues: Vec<String>,
        success: bool,
    },
    /// Detected host OS, installed shells (with versions), and developer CLI tools.
    HostEnvironmentLoaded {
        /// Probed host environment snapshot.
        env: HostEnvironment,
    },
    /// Snapshot of all open built-in interactive terminal tabs.
    TerminalsUpdated {
        /// Current terminal tabs in creation order.
        sessions: Vec<TerminalSessionInfo>,
        /// Newly opened tab id to focus, if any.
        active_id: Option<String>,
        /// Optional error message from the last terminal action.
        error: Option<String>,
    },
    /// Snapshot of all managed background shell tasks.
    BackgroundTasksUpdated {
        /// Current tasks newest first.
        tasks: Vec<BackgroundTaskInfo>,
        /// Optional error message from the last start/stop action.
        error: Option<String>,
    },
    /// Full-text search hits across persisted session transcripts.
    TranscriptSearchResults {
        /// Matching revision from [`BridgeCommand::SearchTranscripts`].
        revision: u64,
        /// Ranked search hits with context snippets.
        hits: Vec<SessionSearchHit>,
    },
    /// Disk usage summary of the session store.
    StorageStatsLoaded {
        /// Computed statistics.
        stats: StorageStats,
    },
    /// Outcome of clearing archived sessions.
    ArchivedSessionsCleared {
        /// Number of sessions deleted.
        removed: usize,
    },
    /// Loaded transcript of a worker/subagent session for right-drawer inspection.
    WorkerTranscriptLoaded {
        /// Worker metadata.
        meta: SessionMeta,
        /// Worker transcript records.
        records: Vec<SessionRecord>,
    },
    /// Discovered project instructions, memory body, and custom modes for `workspace`.
    ProjectContextLoaded {
        /// Active workspace root.
        workspace: PathBuf,
        /// `(relative_display_path, byte_len)` for each loaded instruction file.
        instructions: Vec<(String, usize)>,
        /// Current `.quench/MEMORY.md` contents.
        memory: String,
        /// Discovered user and workspace modes.
        modes: Vec<ModeDefinition>,
    },
    /// Result of saving `.quench/MEMORY.md`.
    ProjectMemorySaved {
        /// `true` on success.
        ok: bool,
        /// Status or error message.
        message: String,
    },
    /// Result of saving or deleting a workspace custom mode.
    WorkspaceModeSaved {
        /// `true` on success.
        ok: bool,
        /// Status or error message.
        message: String,
    },
    /// Result of an encrypted settings Sync Push or Sync Pull.
    SyncFinished {
        /// `true` on success.
        ok: bool,
        /// Status or error message.
        message: String,
    },
    /// Actual model and capacity accepted for an already-running session.
    SessionModelConfigured {
        session_id: SessionId,
        model: String,
        context_window_tokens: u32,
    },
    /// Full list of persisted scheduled tasks.
    ScheduledTasksLoaded {
        /// Current scheduled tasks.
        tasks: Vec<ScheduledTask>,
        /// Recent execution history, newest first.
        runs: Vec<ScheduledRunRecord>,
        /// Only runs owned by this bridge. Stored history may include another process.
        owned_running_sessions: Vec<String>,
    },
    /// LAN WebUI server started, stopped, or failed to bind.
    WebUiStatusChanged {
        /// Active status when running, or `None` when stopped.
        status: Option<WebUiStatus>,
        /// Error message when starting failed.
        error: Option<String>,
    },
    /// Outcome of probing a remote SSH host.
    RemoteHostProbed {
        /// Probe result.
        result: RemoteProbeResult,
    },
    /// Outcome of AI image generation.
    ImageGenerated {
        session_id: SessionId,
        /// Saved image metadata & data URL on success.
        image: Option<GeneratedImage>,
        /// Error message on failure.
        error: Option<String>,
    },
    /// Live microphone recording state changed.
    VoiceRecordingState {
        /// `true` while microphone capture is active.
        recording: bool,
        /// Optional error if starting/stopping capture failed.
        error: Option<String>,
    },
    VoiceTranscriptionState(bool),
    VoiceConnectionTestFinished(Option<String>),
    VoiceDeploymentProgress(u64),
    VoiceManagedPresence(bool),
    VoiceDeploymentFinished {
        removed: bool,
        error: Option<String>,
    },
    /// Outcome of Whisper audio transcription.
    AudioTranscribed {
        session_id: SessionId,
        /// Transcribed text on success.
        text: Option<String>,
        /// Error message on failure.
        error: Option<String>,
    },
    /// Local loopback URL ready to load inside the embedded WebView2 Browser tab.
    GenerativePreviewReady {
        /// `http://127.0.0.1:<port>/preview/<id>` URL.
        url: String,
    },
    /// Message-owned per-turn snapshots loaded for `session_id`.
    TurnSnapshotsLoaded {
        /// Session id.
        session_id: SessionId,
        /// Ordered list of turn snapshots.
        snapshots: Vec<TurnSnapshot>,
    },
    /// Billion-Context (`acp-kernel`) status report loaded for `/acp` and the Compression drawer tab.
    AcpStatusLoaded {
        /// Session id.
        session_id: SessionId,
        /// Formatted status report text.
        report: String,
        /// Structured snapshot for the Compression sidebar panel (`None` when unavailable).
        overview: Option<quench_core::acp::AcpOverview>,
    },
    /// Result of rolling back a turn snapshot (or one file within it).
    TurnSnapshotRolledBack {
        /// Session id.
        session_id: SessionId,
        /// Rollback summary on success.
        outcome: Option<RollbackOutcome>,
        /// Error message on failure.
        error: Option<String>,
    },
    /// Result of a workspace file-manager mutation (create / rename / delete / reveal).
    WorkspaceFileMutated {
        /// Affected workspace.
        workspace: PathBuf,
        /// `true` on success.
        ok: bool,
        /// Human-readable status or error message.
        message: String,
    },
    /// Result of checking GitHub Releases for updates.
    UpdateCheckFinished {
        /// Latest release metadata on success.
        release: Option<ReleaseInfo>,
        /// Error message on failure.
        error: Option<String>,
    },
    /// Silent in-place installation is available for the currently running installation.
    UpdateInstallCapability {
        /// False for portable, mismatched or unsupported installations.
        supported: bool,
    },
    /// Revalidated disk state for a current release. Does not imply consent to install.
    UpdateCacheInspected {
        /// Exact official release asset inspected.
        asset: ReleaseAsset,
        /// Original request generation.
        generation: u64,
        /// Confirmed on-disk state (None on I/O or verification failure).
        cached: Option<quench_core::updates::CachedDownload>,
    },
    /// Manual package reveal failed. Does not mutate transfer state.
    UpdateRevealFailed {
        /// Local file that could not be shown.
        path: PathBuf,
        /// OS or verification error.
        message: String,
    },
    /// Byte progress for the single active installer transfer (including resumed bytes).
    UpdateDownloadProgress {
        /// Bytes already held locally.
        received: u64,
        /// Expected size of the complete installer, in bytes.
        total: u64,
    },
    /// A verified Windows installer is cached. Nothing may execute until the user confirms exit.
    UpdateInstallerReady {
        /// Original official release asset; a newer check can supersede it.
        asset: ReleaseAsset,
        /// Staged file, expected length and digest; verified again at launch.
        package: quench_core::DownloadedUpdate,
    },
    /// Result of downloading, verifying, and opening a release package.
    UpdateDownloadFinished {
        /// `true` on success.
        ok: bool,
        /// Status or error message.
        message: String,
    },
    /// Persisted project list from `ProjectStore`.
    ProjectsLoaded {
        /// Registered projects.
        projects: Vec<ProjectRecord>,
        /// Optional status feedback (e.g. after clone/save/delete).
        feedback: Option<(bool, String)>,
    },
    /// Exact result of a folder registration or Git clone, distinct from general list updates.
    ProjectAddFinished {
        request_id: Option<u64>,
        projects: Vec<ProjectRecord>,
        feedback: Option<(bool, String)>,
    },
    /// Auto-discovered external agent sessions.
    ExternalSessionsDiscovered {
        /// Discovered session candidates sorted newest first.
        sessions: Vec<DiscoveredExternalSession>,
    },
    /// Result of exporting a session transcript as Markdown.
    SessionMarkdownExported {
        /// `true` on success.
        ok: bool,
        /// Status or error message.
        message: String,
    },
    /// Result of S3/R2 cloud sync push or pull.
    S3SyncFinished {
        /// `true` on success.
        ok: bool,
        /// Status or error message.
        message: String,
        /// Updated settings returned on pull (or updated sha256 on push).
        settings: Option<AppSettings>,
    },
    /// Result of relocating Quench's data directory.
    DataDirRelocated {
        /// `true` on success.
        ok: bool,
        /// Status or error message.
        message: String,
    },
    /// Live status of one requested MCP probe.
    McpServerTested {
        /// Saved server name.
        name: String,
        /// None while probing, or the tool count / redacted failure.
        result: Option<Result<usize, String>>,
    },
    /// OAuth status contains no redirect URL or credentials.
    McpOAuthStatus {
        name: String,
        status: McpOAuthStatus,
    },
    /// Live MCP connection status after connecting or updating servers.
    McpStatusUpdated {
        /// Total connected MCP tools across all healthy servers.
        connected_tools: usize,
        /// Servers that failed to connect, as `(server_name, error)`.
        failures: Vec<(String, String)>,
    },
    /// A worktree was merged back into its base branch.
    WorktreeMerged {
        /// Session whose worktree was merged.
        session_id: SessionId,
        /// Outcome reported by the merge.
        result: WorktreeMergeResult,
    },
    /// The main worktree has uncommitted changes, so the merge did not start.
    WorktreeMergeMainDirty {
        /// Session whose worktree was about to be merged.
        session_id: SessionId,
        /// Main worktree path.
        path: PathBuf,
        /// Short `git status` output.
        status: String,
    },
    /// The worktree being merged has uncommitted changes and auto-commit is off.
    WorktreeMergeSourceDirty {
        /// Session whose worktree was about to be merged.
        session_id: SessionId,
        /// Worktree path.
        path: PathBuf,
        /// Short `git status` output.
        status: String,
    },
    /// The merge aborted because of conflicting files.
    WorktreeMergeConflict {
        /// Session whose worktree was about to be merged.
        session_id: SessionId,
        /// Branch the merge targeted.
        base_branch: String,
        /// Branch that was merged.
        branch: String,
        /// Conflicted files reported by git.
        conflicts: Vec<String>,
    },
    /// An [`AgentEvent`] of one session.
    Agent {
        /// Session that produced the event.
        session_id: SessionId,
        /// Forwarded event.
        event: AgentEvent,
    },
    /// The embedded browser host was created; `hwnd` is its fake-parent window.
    BrowserStarted {
        /// Native handle of the host window, as `isize` for platform neutrality.
        hwnd: isize,
    },
    /// The embedded browser reported a tab's current main-frame URL and native history.
    BrowserState {
        /// Tab identifier that produced this state update.
        tab_id: u64,
        /// Actual main-frame URL (including redirects), when available.
        address: Option<String>,
        /// Whether WebView2 can navigate back.
        can_go_back: bool,
        /// Whether WebView2 can navigate forward.
        can_go_forward: bool,
    },
    /// The embedded browser started or finished loading a document in `tab_id`.
    BrowserLoading {
        /// Tab identifier.
        tab_id: u64,
        /// `true` while navigation/document load is in progress.
        loading: bool,
    },
    /// The embedded browser reported a new document title for `tab_id`.
    BrowserTitle {
        /// Tab identifier.
        tab_id: u64,
        /// Page `<title>` text.
        title: String,
    },
    /// Persisted per-session unsent composer drafts restored at startup.
    ComposerDraftsLoaded {
        /// Mapping from session ID to saved non-empty composer text.
        drafts: HashMap<SessionId, String>,
    },
    /// Persisted per-session queued/held follow-up prompts restored at startup.
    QueuedPromptsLoaded {
        /// Mapping from session ID to saved queued/held prompts.
        queues: HashMap<SessionId, Vec<PersistedQueuedPrompt>>,
    },
    /// A web page requested opening `url` in a new tab (`target="_blank"` / `window.open`).
    BrowserNewTabRequested {
        /// Validated URL to open in a fresh tab.
        url: String,
    },
    /// An approved Agent navigation is using the app-owned browser.
    BrowserReveal,
    /// The embedded browser could not start or rejected the address.
    BrowserFailed {
        /// Tab identifier if the error belongs to a specific tab.
        tab_id: Option<u64>,
        /// Human-readable reason.
        message: String,
    },
    /// Results belong to exactly one palette edit in one workspace.
    SearchResults {
        workspace: PathBuf,
        revision: u64,
        files: Vec<String>,
    },
    /// Result of [`BridgeCommand::ListWorkspaceFiles`].
    WorkspaceFilesListed {
        /// Workspace that was scanned.
        workspace: PathBuf,
        /// Query string sent with the request.
        query: String,
        /// Matching relative paths inside `workspace`.
        files: Vec<String>,
    },
    /// Result of [`BridgeCommand::PreviewWorkspaceFile`].
    WorkspaceFilePreviewed {
        /// Session that opened the file, independent of its workspace path.
        owner: Option<SessionId>,
        /// Originating workspace and request.
        workspace: PathBuf,
        revision: u64,
        /// Workspace-relative path that was requested.
        path: String,
        /// Loaded preview, or `None` when the file could not be read.
        preview: Option<quench_core::WorkspacePreview>,
        /// Human-readable failure when the file could not be read.
        error: Option<String>,
    },
    /// A background failure that is not tied to an agent turn.
    Error {
        /// Session the error belongs to, when known.
        session_id: Option<SessionId>,
        /// Human readable message.
        message: String,
    },
}

/// Outcome of one background command, controlling the worker loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlFlow {
    Continue,
    Stop,
}

/// Configuration captured from the desktop when it submits a prompt to a saved session.
#[derive(Clone, Debug)]
pub struct DesktopResumeConfig {
    pub(crate) model: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SessionPreviewRequest {
    session_id: SessionId,
    request: u64,
}

/// An already reduced transcript, built without touching the UI or starting an agent.
#[derive(Clone, Debug)]
pub struct PreparedSession {
    pub(crate) state: AppState,
    pub(crate) estimated_bytes: usize,
}

/// Handle to the background thread plus its event stream.
/// Dropping it stops every session and joins the thread.
pub struct TokioAgentBridge {
    detached_workers: quench_core::WorkerActivity,
    preview_tx: watch::Sender<Option<SessionPreviewRequest>>,
    cmd_tx: UnboundedSender<BridgeCommand>,
    thread: Option<JoinHandle<()>>,
    done_rx: Option<mpsc::Receiver<()>>,
    stop_tx: Option<oneshot::Sender<()>>,
}

impl TokioAgentBridge {
    /// True for detached child turns even after their parent task has become idle.
    pub(crate) fn has_active_workers(&self) -> bool {
        self.detached_workers.is_running()
    }

    /// Starts a bridge that keeps its sessions and settings in the platform default locations.
    ///
    /// # Errors
    ///
    /// Returns an error when the session store, the settings store or the runtime thread
    /// cannot be created.
    pub fn start(
        base_config: AgentConfig,
    ) -> anyhow::Result<(Self, UnboundedReceiver<BridgeEvent>)> {
        let store = FileSessionStore::default_location()
            .map_err(|error| anyhow::anyhow!("failed to open the session store: {error}"))?;
        let settings_store = FileSettingsStore::default_location()
            .map_err(|error| anyhow::anyhow!("failed to open the settings store: {error}"))?;
        Self::start_with_scheduler(
            base_config,
            Arc::new(store),
            Arc::new(settings_store),
            ScheduledStore::default_location().ok(),
            quench_core::data_root()
                .ok()
                .map(|root| root.join("composer-drafts.json")),
        )
    }

    /// Starts a bridge with an explicit [`SessionStore`] and in-memory settings (used by tests).
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime thread cannot be created.
    pub fn start_with_store(
        base_config: AgentConfig,
        store: Arc<dyn SessionStore>,
    ) -> anyhow::Result<(Self, UnboundedReceiver<BridgeEvent>)> {
        Self::start_with_stores(base_config, store, Arc::new(MemorySettingsStore::default()))
    }

    /// Starts a bridge with explicit session and settings stores.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime thread cannot be created.
    pub fn start_with_stores(
        base_config: AgentConfig,
        store: Arc<dyn SessionStore>,
        settings_store: Arc<dyn SettingsStore>,
    ) -> anyhow::Result<(Self, UnboundedReceiver<BridgeEvent>)> {
        Self::start_with_scheduler(base_config, store, settings_store, None, None)
    }

    fn start_with_scheduler(
        base_config: AgentConfig,
        store: Arc<dyn SessionStore>,
        settings_store: Arc<dyn SettingsStore>,
        scheduled_store: Option<ScheduledStore>,
        drafts_path: Option<PathBuf>,
    ) -> anyhow::Result<(Self, UnboundedReceiver<BridgeEvent>)> {
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (preview_tx, preview_rx) = watch::channel(None);
        let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel();
        let (startup_tx, startup_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        let detached_workers = quench_core::WorkerActivity::default();
        let worker_activity = detached_workers.clone();

        let thread = thread::Builder::new()
            .name(RUNTIME_THREAD_NAME.to_string())
            .spawn(move || {
                run_background_thread(
                    worker_activity,
                    base_config,
                    store,
                    settings_store,
                    scheduled_store,
                    drafts_path,
                    cmd_rx,
                    preview_rx,
                    event_tx,
                    startup_tx,
                    stop_rx,
                );
                let _ = done_tx.send(());
            })
            .map_err(|error| anyhow::anyhow!("failed to spawn `{RUNTIME_THREAD_NAME}`: {error}"))?;

        match startup_rx.recv() {
            Ok(Startup::Ready) => Ok((
                Self {
                    detached_workers,
                    cmd_tx,
                    preview_tx,
                    thread: Some(thread),
                    done_rx: Some(done_rx),
                    stop_tx: Some(stop_tx),
                },
                event_rx,
            )),
            Ok(Startup::Failed(message)) => {
                let _ = thread.join();
                Err(anyhow::anyhow!(
                    "failed to start the agent runtime: {message}"
                ))
            }
            Err(_) => {
                let _ = thread.join();
                Err(anyhow::anyhow!(
                    "the agent runtime thread exited before it became ready"
                ))
            }
        }
    }

    /// Sends a command without blocking the caller.
    ///
    /// # Errors
    ///
    /// Returns the reason when the runtime thread is already gone.
    pub fn send(&self, command: BridgeCommand) -> Result<(), String> {
        self.cmd_tx
            .send(command)
            .map_err(|_| "the agent runtime is no longer running".to_string())
    }

    /// Request an idle barrier in command order; no UI blocking and no post-restart grants.
    #[cfg(any(windows, test))]
    pub(crate) fn request_update_exit_guard(&self) -> Option<UpdateExitCheck> {
        self.request_update_exit_guard_inner(false)
    }

    /// Force-close running tasks, terminals, and background jobs before holding dispatch for update.
    #[cfg(windows)]
    pub(crate) fn request_force_update_exit_guard(&self) -> Option<UpdateExitCheck> {
        self.request_update_exit_guard_inner(true)
    }

    #[cfg(any(windows, test))]
    fn request_update_exit_guard_inner(&self, force: bool) -> Option<UpdateExitCheck> {
        let (tx, grant) = watch::channel(None);
        let (hold, rx) = watch::channel(());
        self.send(BridgeCommand::GuardUpdateExit {
            force,
            grant: tx,
            hold: rx,
        })
        .ok()?;
        Some(UpdateExitCheck { grant, hold })
    }

    /// Replace the pending transcript request, or cancel it when selecting a warm session.
    pub(crate) fn preview_session(&self, request: Option<(SessionId, u64)>) {
        self.preview_tx
            .send_replace(request.map(|(session_id, request)| SessionPreviewRequest {
                session_id,
                request,
            }));
    }

    /// Stops every session and waits (bounded) for the background thread to exit.
    pub fn shutdown(mut self) {
        self.stop_and_join_bounded();
    }

    fn stop_inner(&mut self) {
        self.preview_session(None);
        if let Some(stop_tx) = self.stop_tx.take() {
            let _ = stop_tx.send(());
        }
    }

    fn stop_and_join_bounded(&mut self) {
        self.stop_inner();
        if let Some(thread) = self.thread.take() {
            let finished = self
                .done_rx
                .take()
                .map(|rx| rx.recv_timeout(Duration::from_secs(3)).is_ok())
                .unwrap_or(true);
            if finished {
                let _ = thread.join();
            } else {
                tracing::warn!(
                    "agent runtime thread did not exit within 3s during shutdown; detaching to avoid UI freeze"
                );
            }
        }
    }
}

impl Drop for TokioAgentBridge {
    fn drop(&mut self) {
        self.stop_and_join_bounded();
    }
}

/// In-memory [`SettingsStore`] used by tests and by [`TokioAgentBridge::start_with_store`].
#[derive(Debug, Default)]
struct MemorySettingsStore {
    settings: Mutex<Option<AppSettings>>,
}

impl SettingsStore for MemorySettingsStore {
    fn load_settings(&self) -> Result<Option<AppSettings>, CoreError> {
        let guard = self.settings.lock().map_err(|_| {
            CoreError::Config("the in-memory settings store is poisoned".to_string())
        })?;
        Ok(guard.clone())
    }

    fn save_settings(&self, settings: &AppSettings) -> Result<(), CoreError> {
        let mut guard = self.settings.lock().map_err(|_| {
            CoreError::Config("the in-memory settings store is poisoned".to_string())
        })?;
        *guard = Some(settings.clone());
        Ok(())
    }
}
/// One-shot startup handshake between the runtime thread and [`TokioAgentBridge::start`].
enum Startup {
    Ready,
    Failed(String),
}

/// At most one disk read/replay; the watch slot retains only the newest target.
/// New clicks never queue an unbounded set of full transcript allocations.
async fn read_session_previews(
    store: Arc<dyn SessionStore>,
    mut requests: watch::Receiver<Option<SessionPreviewRequest>>,
    events: UnboundedSender<BridgeEvent>,
) {
    while requests.changed().await.is_ok() {
        let request = requests.borrow_and_update().clone();
        let Some(request) = request else { continue };
        let id = request.session_id.clone();
        let wanted = request.clone();
        let latest = requests.clone();
        let result = store_call(store.clone(), move |store| {
            let is_current =
                || latest.borrow().as_ref() == Some(&wanted) && latest.has_changed().is_ok();
            if !is_current() {
                return Ok(None);
            }
            let meta = store
                .load_meta(&id)?
                .ok_or_else(|| CoreError::Session("session metadata is missing".into()))?;
            let Some(records) = store.load_records_while(&id, &is_current)? else {
                return Ok(None);
            };
            if !is_current() {
                return Ok(None);
            }
            let Some(state) = AppState::from_records_while(&meta, &records, &is_current) else {
                return Ok(None);
            };
            let estimated_bytes = state.cached_transcript_bytes();
            drop(records);
            // Populate the structural indices here, not in the first UI frame.
            state.items.blocks();
            if !is_current() {
                return Ok(None);
            }
            let _ = state.items.turn_positions();
            Ok(Some(Box::new(PreparedSession {
                state,
                estimated_bytes,
            })))
        })
        .await;
        if requests.borrow().as_ref() != Some(&request) {
            continue;
        }
        let result = match result {
            Ok(Some(prepared)) => Ok(prepared),
            Ok(None) => continue,
            Err(error) => Err(error.to_string()),
        };
        if events
            .send(BridgeEvent::SessionPreview {
                session_id: request.session_id,
                request: request.request,
                result,
            })
            .is_err()
        {
            break;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_background_thread(
    detached_workers: quench_core::WorkerActivity,
    base_config: AgentConfig,
    store: Arc<dyn SessionStore>,
    settings_store: Arc<dyn SettingsStore>,
    scheduled_store: Option<ScheduledStore>,
    drafts_path: Option<PathBuf>,
    mut cmd_rx: UnboundedReceiver<BridgeCommand>,
    preview_rx: watch::Receiver<Option<SessionPreviewRequest>>,
    event_tx: UnboundedSender<BridgeEvent>,
    startup_tx: mpsc::Sender<Startup>,
    stop_rx: oneshot::Receiver<()>,
) {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("quench-agent-worker")
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = startup_tx.send(Startup::Failed(error.to_string()));
            return;
        }
    };

    runtime.block_on(async move {
        if startup_tx.send(Startup::Ready).is_err() {
            return;
        }
        tokio::spawn(read_session_previews(
            store.clone(),
            preview_rx,
            event_tx.clone(),
        ));
        let (webui_chat_tx, mut webui_chat_rx) =
            tokio::sync::mpsc::unbounded_channel::<WebUiChatSubmission>();
        let (scheduled_done_tx, mut scheduled_done_rx) =
            tokio::sync::mpsc::unbounded_channel::<ScheduledRunRecord>();
        if let Some(store) = scheduled_store.clone() {
            match tokio::task::spawn_blocking(move || store.interrupt_pending_runs(now_epoch_ms()))
                .await
            {
                Ok(Ok(())) => {}
                other => tracing::warn!(?other, "could not recover scheduled task history"),
            }
        }
        let (mcp_oauth_tx, mut mcp_oauth_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mcp_connect_tx, mut mcp_connect_rx) = tokio::sync::mpsc::unbounded_channel();
        let (browser_cdp_tx, mut browser_cdp_rx) = tokio::sync::mpsc::unbounded_channel();
        let (term_change_tx, mut term_change_rx) = tokio::sync::mpsc::unbounded_channel();
        let (bg_change_tx, mut bg_change_rx) = tokio::sync::mpsc::unbounded_channel();
        let composer_drafts = drafts_path
            .as_deref()
            .map(load_composer_drafts)
            .unwrap_or_default();
        let queues_path = drafts_path
            .as_ref()
            .map(|p| p.with_file_name("queued-prompts.json"));
        let queued_prompts = queues_path
            .as_deref()
            .map(load_queued_prompts)
            .unwrap_or_default();
        let mut worker = Worker {
            detached_workers,
            base: base_config,
            // History or an external prompt can race the initial SettingsLoaded notification.
            model_settings: settings_store
                .load_settings()
                .ok()
                .flatten()
                .unwrap_or_default(),
            store,
            settings_store,
            drafts_path,
            composer_drafts,
            queues_path,
            queued_prompts,
            editor_command: None,
            events: event_tx.clone(),
            sessions: HashMap::new(),
            reference_picks: HashMap::new(),
            continued_failures: HashMap::new(),
            mcp: McpToolSet::default(),
            live_mcp_shared: Arc::new(std::sync::Mutex::new(McpToolSet::default())),
            mcp_access: Default::default(),
            mcp_oauth_tx,
            mcp_oauth_seq: 0,
            mcp_connect_tx,
            mcp_connect_seq: 0,
            mcp_oauth_pending: HashMap::new(),
            mcp_oauth_grants: HashMap::new(),
            mcp_configs: Vec::new(),
            connected_mcp: Vec::new(),
            browser: None,
            #[cfg(test)] fixture_browser_profile:tempfile::tempdir().ok(),
            browser_owner:None,browser_epoch:0,host_epoch:Default::default(), browser_active:1, browser_tabs:vec![(1,None,1.)],browser_materialized:HashSet::new(),browser_tab_alias:None,browser_host_alias:Arc::new(std::sync::atomic::AtomicU64::new(0)),parked_browsers:Default::default(),
            browser_cdp_tx,
            browser_binding:watch::channel((None,0)).0,
            browser_parent: 0,
            bg_tasks: BackgroundTaskManager::with_notifier(bg_change_tx),
            terminals: TerminalManager::with_notifier(term_change_tx),
            scheduled_store,
            scheduled_inflight: HashMap::new(),
            scheduled_done_tx,
            webui: None,
            webui_hub: Default::default(),
            webui_chat_tx,
            preview_server: None,
            preview_seq: 0,
            voice_recorder: None,
            voice_job: None,
            voice_deploy_job: None,
            voice_deploy_cancel: None,
            sync: ExternalSyncState::default(),
        };
        {
            let events = event_tx.clone();
            tokio::task::spawn_blocking(move || {
                let env = HostEnvironment::detect().clone();
                let _ = events.send(BridgeEvent::HostEnvironmentLoaded { env });
            });
        }
        let mut sched_interval = tokio::time::interval(Duration::from_secs(30));
        sched_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut sync_interval = tokio::time::interval(Duration::from_millis(1000));
        sync_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let stop = async move {
            let _ = stop_rx.await;
        };
        tokio::pin!(stop);

        loop {
            tokio::select! {
                command = cmd_rx.recv() => match command {
                    Some(BridgeCommand::Shutdown) | None => break,
                    Some(BridgeCommand::GuardUpdateExit {force,grant,mut hold}) => {
                        let ready = if force {
                            tracing::info!("Force update requested: stopping active sessions, terminals and background jobs");
                            let _ = tokio::time::timeout(Duration::from_secs(4), worker.force_stop_for_update()).await;
                            true
                        } else {
                            tokio::time::timeout(Duration::from_secs(2),worker.can_exit_for_update()).await.unwrap_or_else(|_| {
                                tracing::info!("Update idle check timed out after 2s");
                                false
                            })
                        };
                        if grant.send(Some(ready)).is_ok() && ready {
                            tokio::select! {
                                _ = hold.changed() => {},
                                () = &mut stop => break,
                            }
                        }
                    }
                    Some(command) => {
                        if worker.handle(command).await == ControlFlow::Stop {
                            break;
                        }
                    }
                },
                Some((owner,epoch,request)) = browser_cdp_rx.recv() => {
                    worker.browser_cdp(&owner,epoch,request);
                }
                Some(outcome) = mcp_oauth_rx.recv() => {
                    worker.finish_mcp_oauth(outcome).await;
                }
                Some(outcome) = mcp_connect_rx.recv() => {
                    worker.finish_mcp_connect(outcome);
                }
                Some(sub) = webui_chat_rx.recv() => {
                    worker.handle_webui_chat(sub).await;
                }
                Some(run) = scheduled_done_rx.recv() => {
                    worker.finish_scheduled_run(run).await;
                }
                Some(_) = term_change_rx.recv() => {
                    while term_change_rx.try_recv().is_ok() {}
                    let sessions = worker.terminals.list();
                    worker.emit(BridgeEvent::TerminalsUpdated {
                        sessions,
                        active_id: None,
                        error: None,
                    });
                }
                Some(_) = bg_change_rx.recv() => {
                    while bg_change_rx.try_recv().is_ok() {}
                    let tasks = worker.bg_tasks.list();
                    worker.emit(BridgeEvent::BackgroundTasksUpdated { tasks, error: None });
                }
                _ = sched_interval.tick() => {
                    worker.tick_scheduler().await;
                }
                _ = sync_interval.tick() => {
                    worker.poll_external_sync().await;
                }
                () = &mut stop => break,
            }
        }

        worker.shutdown_all().await;
        while let Ok(run) = scheduled_done_rx.try_recv() {
            worker.finish_scheduled_run(run).await;
        }
        let interrupted = std::mem::take(&mut worker.scheduled_inflight);
        for (_, mut run) in interrupted {
            run.status = "interrupted".into();
            run.duration_ms = now_epoch_ms().saturating_sub(run.started_at_ms);
            run.summary = "App closed before this run finished.".into();
            worker.save_scheduled_run(run).await;
        }
        drop(worker);
        drop(event_tx);
    });
    // Never block indefinitely on stuck `spawn_blocking` tasks during process shutdown.
    runtime.shutdown_timeout(Duration::from_millis(500));
}

/// Dropping a finished or abandoned UI request releases its dispatch barrier.
#[cfg(any(windows, test))]
pub(crate) struct UpdateExitCheck {
    grant: watch::Receiver<Option<bool>>,
    hold: watch::Sender<()>,
}
#[cfg(any(windows, test))]
impl UpdateExitCheck {
    pub(crate) async fn wait(mut self) -> Option<watch::Sender<()>> {
        self.grant.changed().await.ok()?;
        let idle = *self.grant.borrow_and_update() == Some(true);
        idle.then_some(self.hold)
    }
}

/// Last failed turn, only before a newer user turn or another terminal boundary.
fn latest_failed_turn(records: &[SessionRecord]) -> Option<quench_core::TurnId> {
    let latest_user = records.iter().rev().find_map(|record| match record {
        SessionRecord::UserMessage { turn_id, .. } => Some(*turn_id),
        _ => None,
    })?;
    records
        .iter()
        .rev()
        .find_map(|record| match record {
            SessionRecord::Error {
                turn_id: Some(id), ..
            } if *id == latest_user => Some(Some(*id)),
            SessionRecord::UserMessage { .. } | SessionRecord::TurnCancelled { .. } => Some(None),
            SessionRecord::AssistantMessage {
                tool_calls,
                content,
                ..
            } if tool_calls.is_empty() && !content.is_empty() => Some(None),
            _ => None,
        })
        .flatten()
}

/// One live agent session owned by the worker.
struct RunningSession {
    /// Worker and scheduled sessions never infer network consent from prompt text.
    interactive_composer: bool,
    workspace: PathBuf,
    model: String,
    selection: Option<SessionModel>,
    execution: Option<SessionExecution>,
    custom_mode: Option<ModeDefinition>,
    agent_mode: AgentMode,
    permission_mode: PermissionMode,
    cmd_tx: UnboundedSender<UserCommand>,
    runtime_task: TaskHandle<Result<(), CoreError>>,
    relay: TaskHandle<()>,
}

impl RunningSession {
    async fn stop(self) {
        let _ = self.cmd_tx.send(UserCommand::Shutdown);
        drop(self.cmd_tx);
        let mut runtime_task = self.runtime_task;
        if tokio::time::timeout(SESSION_STOP_TIMEOUT, &mut runtime_task)
            .await
            .is_err()
        {
            tracing::warn!("agent runtime did not stop within the timeout; aborting");
            runtime_task.abort();
        }
        self.relay.abort();
        let _ = self.relay.await;
    }
}

/// Driver discovery is not device permission. Only the previous explicit setting
/// registers tools which can inspect or operate the real desktop.
fn register_computer_capabilities(
    tools: &mut quench_core::ToolRegistry,
    interactive: bool,
    controls_enabled: bool,
    driver_available: bool,
) {
    if interactive {
        tools.register(std::sync::Arc::new(quench_core::ComputerDriverStatus {
            controls_enabled,
        }));
        if controls_enabled && driver_available {
            for tool in quench_core::computer_tools() {
                if cfg!(windows) || tool.spec().name != "scroll" {
                    tools.register(tool);
                }
            }
        }
    }
}

fn browser_capability_available(embedded_supported: bool, configured: Option<&str>) -> bool {
    embedded_supported || configured.is_some_and(|value| !value.trim().is_empty())
}

/// State of the background worker: base config, stores plus every live session.
struct Worker {
    detached_workers: quench_core::WorkerActivity,
    base: AgentConfig,
    model_settings: AppSettings,
    store: Arc<dyn SessionStore>,
    settings_store: Arc<dyn SettingsStore>,
    drafts_path: Option<PathBuf>,
    composer_drafts: HashMap<SessionId, String>,
    queues_path: Option<PathBuf>,
    queued_prompts: HashMap<SessionId, Vec<PersistedQueuedPrompt>>,
    editor_command: Option<String>,
    events: UnboundedSender<BridgeEvent>,
    sessions: HashMap<SessionId, RunningSession>,
    reference_picks: HashMap<SessionId, Vec<(String, SessionId)>>,
    continued_failures: HashMap<SessionId, quench_core::TurnId>,

    /// MCP tools connected once for the whole app; shared by every session runtime.
    mcp: McpToolSet,
    live_mcp_shared: Arc<std::sync::Mutex<McpToolSet>>,
    mcp_access: quench_core::mcp::McpSessionAccess,
    mcp_oauth_tx: UnboundedSender<McpOAuthResult>,
    mcp_oauth_seq: u64,
    mcp_connect_tx: UnboundedSender<McpConnectResult>,
    mcp_connect_seq: u64,
    mcp_oauth_pending: HashMap<String, (u64, CancellationToken)>,
    mcp_oauth_grants: HashMap<String, Arc<quench_core::McpOAuthGrant>>,
    /// MCP servers declared in the settings file, kept so a reconnect can re-merge them.
    mcp_configs: Vec<McpServerConfig>,
    /// The exact list currently connected, used to skip redundant reconnects.
    connected_mcp: Vec<McpServerConfig>,
    /// The embedded browser host, started on demand and dropped when the app exits.
    browser: Option<crate::browser_host::BrowserHost>,
    #[cfg(test)]
    fixture_browser_profile: Option<tempfile::TempDir>,
    browser_owner: Option<SessionId>,
    browser_epoch: u64,
    host_epoch: Arc<std::sync::atomic::AtomicU64>,
    browser_active: u64,
    browser_tabs: Vec<(u64, Option<String>, f64)>,
    /// Native slots which have been deliberately opened in this host. Other saved
    /// tabs remain metadata-only until the user selects them.
    browser_materialized: HashSet<u64>,
    /// Maximum number of parked background WebView2 hosts kept alive simultaneously.
    browser_tab_alias: Option<(u64, u64)>,
    browser_host_alias: Arc<std::sync::atomic::AtomicU64>,
    parked_browsers: std::collections::VecDeque<ParkedBrowser>,
    /// Runtime sessions enqueue only their fixed browser operations here.
    browser_cdp_tx: UnboundedSender<(SessionId, u64, quench_core::BrowserCdpRequest)>,
    browser_binding: watch::Sender<(Option<SessionId>, u64)>,
    /// HWND of the GPUI window the browser host is parented to, or `0`.
    browser_parent: isize,
    /// Managed background shell processes displayed in the UI TaskDock / Terminal.
    bg_tasks: BackgroundTaskManager,
    /// Built-in interactive persistent terminal sessions.
    terminals: TerminalManager,
    /// Recurring scheduled tasks store.
    scheduled_store: Option<ScheduledStore>,
    scheduled_inflight: HashMap<String, ScheduledRunRecord>,
    scheduled_done_tx: UnboundedSender<ScheduledRunRecord>,
    /// Running WebUI HTTP server, if started by the user.
    webui: Option<WebUiServer>,
    /// Shared real-time SSE hub updated from active agent relays when WebUI is running.
    webui_hub: Arc<std::sync::Mutex<Option<quench_core::WebUiEventHub>>>,
    /// Channel carrying prompts submitted from the WebUI client.
    webui_chat_tx: UnboundedSender<WebUiChatSubmission>,
    /// Localhost-only preview server for Generative UI / Mermaid widgets when LAN WebUI is off.
    preview_server: Option<WebUiServer>,
    /// Monotonic counter for preview route ids.
    preview_seq: u64,
    /// Active live microphone recorder when voice capture is running.
    voice_recorder: Option<(
        SessionId,
        quench_core::LiveVoiceRecorder,
        ProviderProfile,
        quench_core::voice::VoiceConfig,
        quench_core::config::NetworkProxyConfig,
    )>,
    voice_job: Option<TaskHandle<()>>,
    voice_deploy_job: Option<TaskHandle<()>>,
    voice_deploy_cancel: Option<CancellationToken>,
    sync: ExternalSyncState,
}

#[derive(Default)]
struct ExternalSyncState {
    index_stamp: Option<(u64, u64)>,
    wal_stamp: Option<(u64, u64)>,
    projects_stamp: Option<(u64, u64)>,
    settings_stamp: Option<(u64, u64)>,
    watched_session: Option<SessionId>,
    watched_jsonl_stamp: Option<(u64, u64)>,
    watched_record_sig: Option<(usize, u64)>,
    watched_skill_catalog: Option<(PathBuf, SkillScope)>,
    last_skills_dir_stamp: Option<u64>,
    last_sessions_sig: Option<u64>,
    last_sessions_workspaces: HashSet<String>,
    last_projects_sig: Option<u64>,
    grace_workspaces: HashMap<String, PathBuf>,
    own_activity_ms: Arc<std::sync::Mutex<HashMap<SessionId, u64>>>,
}

fn dir_stamp_walk(
    dir: &Path,
    depth: u8,
    remaining: &mut usize,
    h: &mut std::collections::hash_map::DefaultHasher,
) {
    use std::hash::Hash;
    if depth == 0 || *remaining == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<(std::ffi::OsString, PathBuf, bool)> = Vec::new();
    for entry in rd.flatten() {
        if *remaining == 0 {
            break;
        }
        *remaining -= 1;
        let path = entry.path();
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        entries.push((entry.file_name(), path, is_dir));
    }
    entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    for (name, path, is_dir) in entries {
        name.hash(h);
        if let Some(stamp) = quench_core::projects::file_stamp(&path) {
            stamp.hash(h);
        }
        if is_dir {
            dir_stamp_walk(&path, depth - 1, remaining, h);
        }
    }
}

fn skill_dirs_signature(workspace: Option<&Path>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut remaining = 256usize;
    for root in AgentConfig::skill_root_paths(workspace) {
        root.hash(&mut h);
        dir_stamp_walk(&root, 3, &mut remaining, &mut h);
    }
    h.finish()
}

fn sessions_sync_signature(sessions: &[SessionMeta]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    sessions.len().hash(&mut h);
    for m in sessions {
        m.id.as_str().hash(&mut h);
        m.title.hash(&mut h);
        m.updated_at_ms.hash(&mut h);
        m.archived.hash(&mut h);
        m.pinned.hash(&mut h);
        m.prompt_tokens.hash(&mut h);
        m.completion_tokens.hash(&mut h);
        m.primary_workspace.hash(&mut h);
        m.workspace.hash(&mut h);
        m.model.hash(&mut h);
        m.execution_revision.hash(&mut h);
        m.model_selection_revision.hash(&mut h);
        if let Some(sel) = &m.model_selection {
            sel.profile_id.hash(&mut h);
            sel.model.hash(&mut h);
            std::mem::discriminant(&sel.thinking_level).hash(&mut h);
        }
    }
    h.finish()
}

fn projects_sync_signature(projects: &[ProjectRecord]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    projects.len().hash(&mut h);
    for p in projects {
        p.id.hash(&mut h);
        p.name.hash(&mut h);
        p.path.hash(&mut h);
        p.icon.hash(&mut h);
        p.git_url.hash(&mut h);
        p.archived.hash(&mut h);
        p.pinned.hash(&mut h);
        p.updated_at_ms.hash(&mut h);
    }
    h.finish()
}

fn records_sync_signature(records: &[SessionRecord]) -> (usize, u64) {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if let Some(last) = records.last() {
        format!("{last:?}").hash(&mut h);
    }
    (records.len(), h.finish())
}

#[derive(Default)]
struct ProjectContextSnapshot {
    instructions: Vec<(String, usize)>,
    memory: String,
    modes: Vec<ModeDefinition>,
}

fn discover_project_context(workspace: &Path) -> ProjectContextSnapshot {
    let (instructions, memory) = match WorkspaceRoot::new(workspace) {
        Ok(root) => {
            let loaded = ProjectInstructions::load(&root);
            let list = loaded
                .entries()
                .iter()
                .map(|e| (e.display.clone(), e.text.len()))
                .collect();
            let mem = read_project_memory(&root);
            (list, mem)
        }
        Err(_) => (Vec::new(), String::new()),
    };
    let modes = load_modes(Some(workspace));
    ProjectContextSnapshot {
        instructions,
        memory,
        modes,
    }
}

/// Media may reuse the base connection identity, never another model's parameters.
fn media_connection_from_base(base: &AgentConfig) -> ProviderProfile {
    ProviderProfile {
        id: "active".into(),
        name: "Active".into(),
        kind: base.provider_kind,
        api_base: base.api_base.clone(),
        model: base.model.clone(),
        api_key: base.api_key.clone(),
        available_models: Vec::new(),
    }
}

fn voice_transcription_profile(settings: &AppSettings) -> Result<Option<&ProviderProfile>, String> {
    if settings.voice.use_local_whisper {
        return Ok(settings.active_profile());
    }
    let candidate = match settings.voice.provider_profile_id.as_deref() {
        Some(id) => Some(settings.profiles.iter().find(|profile| profile.id == id)
            .ok_or_else(|| "The selected transcription provider has been removed. Choose a provider in Settings > Voice.".to_string())?),
        None => settings.active_profile(),
    };
    if candidate.is_some_and(|profile| profile.kind != quench_core::ProviderKind::OpenAi) {
        return Err(
            "Choose an OpenAI-compatible transcription provider in Settings > Voice.".to_string(),
        );
    }
    Ok(candidate)
}

fn eligible_for_auto_archive(
    meta: &SessionMeta,
    running: &std::collections::HashSet<SessionId>,
    now_ms: u64,
    days: u16,
) -> bool {
    matches!(days, 7 | 14 | 30 | 90)
        && !meta.archived
        && meta.parent_session_id.is_none()
        && meta.worktree_path.is_none()
        && !running.contains(&meta.id)
        && now_ms.saturating_sub(meta.updated_at_ms) >= u64::from(days) * 86_400_000
}

fn skill_origin(root: &Path, managed: bool) -> SkillOrigin {
    if managed {
        return SkillOrigin::Quench;
    }
    match root
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
    {
        Some(".agents") => SkillOrigin::PublicAgent,
        Some(".codex") => SkillOrigin::Codex,
        Some(".claude") => SkillOrigin::Claude,
        Some(".gemini") => SkillOrigin::Gemini,
        Some(".cursor") => SkillOrigin::Cursor,
        Some(".opencode" | "opencode") => SkillOrigin::OpenCode,
        Some(".quench") => SkillOrigin::Quench,
        _ if std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .is_some_and(|p| p.join("skills") == root) =>
        {
            SkillOrigin::Codex
        }
        _ => SkillOrigin::Unknown,
    }
}

fn discover_skill_summaries(workspace: &Path, scope: &SkillScope) -> Vec<SkillSummary> {
    let Ok(root) = WorkspaceRoot::new(workspace) else {
        return Vec::new();
    };
    let set = SkillSet::for_management(&root, scope);
    let mut out = Vec::new();
    let mut counts = BTreeMap::new();
    for (_, skill) in set.skill_records() {
        *counts.entry(skill.id.as_str()).or_insert(0) += 1;
    }
    for (source, skill) in set.skill_records() {
        let origin_root = skill
            .path
            .parent()
            .and_then(Path::parent)
            .unwrap_or(root.root())
            .to_owned();
        out.push(SkillSummary {
            id: skill.id.clone(),
            name: skill.name.clone(),
            description: skill.description.clone(),
            managed: skill.managed,
            source,
            path: skill.path.clone(),
            origin: skill_origin(&origin_root, skill.managed),
            origin_root,
            diagnostic: (counts[skill.id.as_str()] > 1)
                .then(|| "Duplicate model skill ID; only the first enabled source is used.".into()),
            toggle_key: skill.management_key(),
        });
    }
    out.sort_by(|a, b| {
        a.id.cmp(&b.id)
            .then_with(|| b.managed.cmp(&a.managed))
            .then_with(|| a.path.cmp(&b.path))
    });
    out
}

fn apply_skill_preference_change(
    workspace: &Path,
    scope: &SkillScope,
    catalog: &[SkillSummary],
    managed_group: Option<bool>,
    keys: &[String],
    enabled: bool,
    disabled: &mut Vec<String>,
) -> Result<(), CoreError> {
    let selected: std::collections::BTreeSet<_> = keys.iter().collect();
    let available: std::collections::BTreeSet<_> = catalog
        .iter()
        .filter(|row| managed_group.is_none_or(|managed| row.managed == managed))
        .map(|row| &row.toggle_key)
        .collect();
    let valid = !selected.is_empty()
        && selected.len() == keys.len()
        && match managed_group {
            Some(_) => matches!(scope, SkillScope::Global) && selected == available,
            None => selected.len() == 1 && selected.is_subset(&available),
        };
    if !valid {
        return Err(CoreError::Agent(
            "Skill catalog changed; refresh the selected library and try again.".into(),
        ));
    }
    for key in keys {
        scope.set_enabled_in(workspace, disabled, key, enabled);
    }
    Ok(())
}

/// A queued native slot creation is not proof that the native active tab changed.
/// Bind every devtools operation to the current bridge tab, while rejecting stale
/// explicitly supplied identities instead of silently rewriting them.
fn bind_browser_devtools_params(
    mut params: serde_json::Value,
    active: u64,
) -> Result<serde_json::Value, String> {
    let fields = params
        .as_object_mut()
        .ok_or_else(|| "Browser operation parameters must be an object.".to_owned())?;
    if let Some(expected) = fields.get("quenchExpectedTab") {
        if expected.as_u64() != Some(active) {
            return Err("Browser tab changed; inspect the current tab before acting.".into());
        }
    } else {
        fields.insert("quenchExpectedTab".into(), serde_json::json!(active));
    }
    Ok(params)
}

fn browser_request_is_current(
    active: Option<&SessionId>,
    epoch: u64,
    caller: &SessionId,
    requested_epoch: u64,
) -> bool {
    active == Some(caller) && epoch == requested_epoch
}

const MAX_PARKED_BROWSERS: usize = 6;

struct ParkedBrowser {
    owner: SessionId,
    host: crate::browser_host::BrowserHost,
    life: Arc<std::sync::atomic::AtomicU64>,
    materialized: HashSet<u64>,
    active_tab: u64,
    tabs: Vec<(u64, Option<String>, f64)>,
    /// Optional `(ui_tab_id, native_tab_id)` alias when a background-created tab is adopted by the UI.
    alias: Option<(u64, u64)>,
    /// Shared target ID read by the host's event closure when `alias` is active.
    host_alias: Arc<std::sync::atomic::AtomicU64>,
    /// Set once a background session navigated this host while unviewed.
    bg_navigated: bool,
}

fn map_browser_host_event(
    event: crate::browser_host::BrowserHostEvent,
    native_from: u64,
    ui_to: u64,
) -> BridgeEvent {
    use crate::browser_host::BrowserHostEvent;
    let map = |id: u64| {
        if ui_to != 0 && id == native_from {
            ui_to
        } else {
            id
        }
    };
    match event {
        BrowserHostEvent::State {
            tab_id,
            address,
            can_go_back,
            can_go_forward,
        } => BridgeEvent::BrowserState {
            tab_id: map(tab_id),
            address,
            can_go_back,
            can_go_forward,
        },
        BrowserHostEvent::Loading { tab_id, loading } => BridgeEvent::BrowserLoading {
            tab_id: map(tab_id),
            loading,
        },
        BrowserHostEvent::Title { tab_id, title } => BridgeEvent::BrowserTitle {
            tab_id: map(tab_id),
            title,
        },
        BrowserHostEvent::NewTabRequested { url } => BridgeEvent::BrowserNewTabRequested { url },
        BrowserHostEvent::NavigationFailed { tab_id, message } => BridgeEvent::BrowserFailed {
            tab_id: Some(map(tab_id)),
            message,
        },
    }
}

impl Worker {
    async fn load_skill_catalog(&mut self, workspace: PathBuf, scope: SkillScope) {
        self.sync.watched_skill_catalog = Some((workspace.clone(), scope.clone()));
        let ws_copy = workspace.clone();
        self.sync.last_skills_dir_stamp =
            tokio::task::spawn_blocking(move || skill_dirs_signature(Some(&ws_copy)))
                .await
                .ok();
        let (dir, which) = (workspace.clone(), scope.clone());
        let skills = tokio::task::spawn_blocking(move || discover_skill_summaries(&dir, &which))
            .await
            .unwrap_or_default();
        self.emit(BridgeEvent::SkillsLoaded {
            workspace,
            scope,
            skills,
        });
    }

    // Keep the scope and optimistic concurrency checks explicit at the bridge boundary.
    #[allow(clippy::too_many_arguments)]
    async fn change_skill_preferences(
        &mut self,
        workspace: PathBuf,
        scope: SkillScope,
        revision: u64,
        managed_group: Option<bool>,
        keys: Vec<String>,
        enabled: bool,
        expected_disabled: Vec<String>,
    ) {
        let dir = workspace.clone();
        let which = scope.clone();
        let fallback = self.model_settings.clone();
        let result = settings_call(self.settings_store.clone(), move |store| {
            let catalog = discover_skill_summaries(&dir, &which);
            let mut settings = store.load_settings()?.unwrap_or(fallback);
            if settings.disabled_skills != expected_disabled {
                return Err(CoreError::Agent(
                    "Skill preferences changed; reload before retrying.".into(),
                ));
            }
            apply_skill_preference_change(
                &dir,
                &which,
                &catalog,
                managed_group,
                &keys,
                enabled,
                &mut settings.disabled_skills,
            )?;
            store.save_settings(&settings)?;
            Ok(settings.disabled_skills)
        })
        .await;
        match result {
            Ok(disabled) => {
                self.model_settings.disabled_skills.clone_from(&disabled);
                self.base.disabled_skills.clone_from(&disabled);
                // Reproject current config only for subsequent turns; existing work is unchanged.
                let sessions: Vec<_> = self.sessions.keys().cloned().collect();
                for session_id in sessions {
                    let config = self.base.clone();
                    self.send_agent_command(session_id, UserCommand::UpdateConfig { config })
                        .await;
                }
                self.emit(BridgeEvent::SkillPreferencesSaved {
                    workspace,
                    scope,
                    revision,
                    disabled: Some(disabled),
                    error: None,
                });
            }
            Err(error) => {
                // If another settings writer changed preferences, recover their actual
                // durable value so a retry cannot silently overwrite it or loop on a stale copy.
                let disabled = settings_call(self.settings_store.clone(), |store| {
                    Ok(store.load_settings()?.map(|s| s.disabled_skills))
                })
                .await
                .ok()
                .flatten();
                if let Some(disabled) = &disabled {
                    self.model_settings.disabled_skills.clone_from(disabled);
                    self.base.disabled_skills.clone_from(disabled);
                }
                self.emit(BridgeEvent::SkillPreferencesSaved {
                    workspace: workspace.clone(),
                    scope: scope.clone(),
                    revision,
                    disabled,
                    error: Some(error.to_string()),
                });
                self.load_skill_catalog(workspace, scope).await;
            }
        }
    }

    /// The command loop is paused while checking. This includes pending input ahead
    /// of the idle probe, not only the last state the GUI happened to paint.
    async fn can_exit_for_update(&self) -> bool {
        if self.voice_recorder.is_some()
            || self.voice_job.as_ref().is_some_and(|j| !j.is_finished())
            || self
                .voice_deploy_job
                .as_ref()
                .is_some_and(|j| !j.is_finished())
        {
            tracing::info!("Update idle check blocked by active voice task");
            return false;
        }
        for (id, session) in &self.sessions {
            let (command, mut reply) = quench_core::event::IdleProbe::channel();
            if session.runtime_task.is_finished() {
                continue;
            }
            if session.cmd_tx.send(command).is_err()
                || reply.changed().await.is_err()
                || *reply.borrow() != Some(true)
            {
                tracing::info!(session = %id, "Update idle check blocked by busy session");
                return false;
            }
        }
        if self.detached_workers.is_running() {
            tracing::info!("Update idle check blocked by detached worker");
            return false;
        }
        if !self.scheduled_inflight.is_empty() {
            tracing::info!(
                count = self.scheduled_inflight.len(),
                "Update idle check blocked by inflight scheduled task"
            );
            return false;
        }
        if self.terminals.list().iter().any(|t| t.running) {
            tracing::info!("Update idle check blocked by running terminal session");
            return false;
        }
        if self.bg_tasks.list().iter().any(|t| t.running) {
            tracing::info!("Update idle check blocked by running background task");
            return false;
        }
        true
    }

    async fn force_stop_for_update(&mut self) {
        self.voice_recorder = None;
        if let Some(job) = self.voice_job.take() {
            job.abort();
        }
        if let Some(job) = self.voice_deploy_job.take() {
            job.abort();
        }
        self.shutdown_all().await;
    }
    fn emit(&self, event: BridgeEvent) {
        if self.events.send(event).is_err() {
            tracing::debug!("bridge event stream is closed");
        }
    }

    fn browser_receipt(&self, event: BridgeEvent) {
        self.emit(BridgeEvent::BrowserScoped {
            owner: self.browser_owner.clone(),
            epoch: self.browser_epoch,
            event: Box::new(event),
        });
    }

    fn to_native_tab(&self, ui_tab: u64) -> u64 {
        match self.browser_tab_alias {
            Some((ui, native)) if ui == ui_tab => native,
            _ => ui_tab,
        }
    }

    fn evict_parked_browser(&mut self) {
        while self.parked_browsers.len() > MAX_PARKED_BROWSERS {
            // Prefer evicting the oldest parked host whose session is no longer running.
            let idx = self
                .parked_browsers
                .iter()
                .position(|p| !self.sessions.contains_key(&p.owner))
                .unwrap_or(0);
            if let Some(evicted) = self.parked_browsers.remove(idx) {
                evicted.life.store(0, std::sync::atomic::Ordering::Release);
            }
        }
    }

    fn switch_browser_session(
        &mut self,
        owner: Option<SessionId>,
        epoch: u64,
        tabs: Vec<(u64, Option<String>, f64)>,
        active: u64,
    ) {
        let changed = self.browser_owner != owner;
        if changed {
            if let Some(host) = self.browser.take() {
                self.host_epoch
                    .store(0, std::sync::atomic::Ordering::Release);
                host.park();
                if let Some(previous) = self.browser_owner.take() {
                    self.parked_browsers.push_back(ParkedBrowser {
                        owner: previous,
                        host,
                        life: self.host_epoch.clone(),
                        materialized: std::mem::take(&mut self.browser_materialized),
                        active_tab: self.browser_active,
                        tabs: std::mem::take(&mut self.browser_tabs),
                        alias: self.browser_tab_alias.take(),
                        host_alias: std::mem::replace(
                            &mut self.browser_host_alias,
                            Arc::new(std::sync::atomic::AtomicU64::new(0)),
                        ),
                        bg_navigated: false,
                    });
                    self.evict_parked_browser();
                }
            }
            self.browser_owner = owner;
            self.browser_materialized.clear();
            self.browser_tab_alias = None;
            self.browser_host_alias = Arc::new(std::sync::atomic::AtomicU64::new(0));
        }
        self.browser_epoch = epoch;
        self.browser_binding
            .send_replace((self.browser_owner.clone(), epoch));
        self.browser_tabs = tabs;
        self.browser_active = active;
        if !changed {
            self.host_epoch
                .store(epoch, std::sync::atomic::Ordering::Release);
        }
        if changed
            && let Some(index) = self
                .parked_browsers
                .iter()
                .position(|p| Some(&p.owner) == self.browser_owner.as_ref())
            && let Some(mut parked) = self.parked_browsers.remove(index)
        {
            if parked.host.is_running() {
                self.host_epoch = parked.life;
                self.host_epoch
                    .store(epoch, std::sync::atomic::Ordering::Release);
                self.browser_materialized = parked.materialized;
                self.browser_tab_alias = parked.alias;
                self.browser_host_alias = parked.host_alias;
                // If a background session created and navigated a page before the UI ever
                // opened that session, bind its native tab ID to the UI's active tab ID.
                if parked.bg_navigated
                    && self.browser_tab_alias.is_none()
                    && !self.browser_materialized.contains(&active)
                    && self.browser_materialized.contains(&parked.active_tab)
                    && !self
                        .browser_tabs
                        .iter()
                        .any(|(id, _, _)| *id == parked.active_tab)
                {
                    self.browser_tab_alias = Some((active, parked.active_tab));
                    self.browser_host_alias
                        .store(active, std::sync::atomic::Ordering::Release);
                    self.browser_materialized.remove(&parked.active_tab);
                    self.browser_materialized.insert(active);
                }
                if self.browser_parent != 0 {
                    parked.host.reparent(self.browser_parent);
                }
                if self.browser_materialized.contains(&active) {
                    parked.host.select_tab(self.to_native_tab(active));
                }
                // Replay only already-open native documents. Deferred addresses
                // are not fetched merely because the conversation was selected.
                parked.host.replay_state();
                let hwnd = parked.host.hwnd();
                self.browser = Some(parked.host);
                self.browser_receipt(BridgeEvent::BrowserStarted { hwnd });
            } else {
                parked.life.store(0, std::sync::atomic::Ordering::Release);
                let _ = &mut parked.tabs;
            }
        }
    }

    /// Starts the multi-tab browser shown by the main window, used by the UI and Agent.
    fn ensure_browser(&mut self, initial_tab_id: u64) -> Result<(), String> {
        if self.browser.as_ref().is_some_and(|host| host.is_running()) {
            return Ok(());
        }
        // An Option alone is not liveness. Dispose a stopped same-owner worker
        // and invalidate late events before starting a replacement.
        if self.browser.is_some() {
            self.host_epoch
                .store(0, std::sync::atomic::Ordering::Release);
            self.browser = None;
            self.browser_receipt(BridgeEvent::BrowserStarted { hwnd: 0 });
        }
        self.browser_materialized.clear();
        self.browser_tab_alias = None;
        let events = self.events.clone();
        let owner = self.browser_owner.clone();
        self.host_epoch = Arc::new(std::sync::atomic::AtomicU64::new(self.browser_epoch));
        self.browser_host_alias = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let life = self.host_epoch.clone();
        let host_alias = self.browser_host_alias.clone();
        let host = crate::browser_host::BrowserHost::spawn(
            initial_tab_id,
            "about:blank",
            #[cfg(test)]
            self.fixture_browser_profile
                .as_ref()
                .ok_or_else(|| "Could not allocate a disposable browser test profile".to_owned())?
                .path(),
            move |event| {
                let epoch = life.load(std::sync::atomic::Ordering::Acquire);
                if epoch == 0 {
                    return;
                }
                let mapped = map_browser_host_event(
                    event,
                    initial_tab_id,
                    host_alias.load(std::sync::atomic::Ordering::Acquire),
                );
                let _ = events.send(BridgeEvent::BrowserScoped {
                    owner: owner.clone(),
                    epoch,
                    event: Box::new(mapped),
                });
            },
        )?;
        // Create just the initial blank WebView. Inactive archived tabs do not
        // create WebViews or contact the network until explicitly selected.
        let hwnd = host.hwnd();
        if self.browser_parent != 0 {
            host.reparent(self.browser_parent);
        }
        self.browser = Some(host);
        self.browser_receipt(BridgeEvent::BrowserStarted { hwnd });
        Ok(())
    }

    fn browser_restore_address(&self, tab_id: u64) -> Result<Option<String>, String> {
        let tab = self
            .browser_tabs
            .iter()
            .find(|(id, _, _)| *id == tab_id)
            .ok_or_else(|| "This browser tab was closed.".to_owned())?;
        let Some(raw) = tab.1.as_deref() else {
            return Ok(None);
        };
        let owner = self
            .browser_owner
            .as_ref()
            .ok_or_else(|| "This browser has no active conversation.".to_owned())?;
        let meta = self
            .store
            .load_meta(owner)
            .map_err(|_| "Could not verify this browser's conversation workspace.".to_owned())?
            .ok_or_else(|| "This browser's conversation no longer exists.".to_owned())?;
        quench_core::browser_metadata::restorable_workspace_address(raw, Some(&meta.workspace)).map(Some).ok_or_else(|| "Saved page address is no longer safe or available in this conversation's workspace. Enter the address again.".to_owned())
    }

    fn browser_apply_tab_zoom(&self, tab_id: u64) {
        if let Some((_, _, zoom)) = self.browser_tabs.iter().find(|(id, _, _)| *id == tab_id)
            && let Some(host) = &self.browser
            && zoom.is_finite()
        {
            host.set_zoom(Some(self.to_native_tab(tab_id)), zoom.clamp(0.5, 2.));
        }
    }

    /// Only materializes an explicitly chosen tab (or the active tab of a visible pane).
    fn browser_materialize_selected(&mut self, tab_id: u64) -> Result<(), String> {
        let native_tab = self.to_native_tab(tab_id);
        if self.browser_materialized.contains(&tab_id)
            && self.browser.as_ref().is_some_and(|host| host.is_running())
        {
            if let Some(host) = &self.browser {
                host.select_tab(native_tab);
            }
            return Ok(());
        }
        let address = match self.browser_restore_address(tab_id) {
            Ok(address) => address,
            Err(error) => {
                // The previous native page may still be visible in the same pane.
                // Hide it before reporting a rejected lazy selection, not after a UI frame.
                if let Some(host) = &self.browser {
                    host.set_visible(false);
                }
                return Err(error);
            }
        };
        self.ensure_browser(tab_id)?;
        let native_tab = self.to_native_tab(tab_id);
        if let Some(host) = &self.browser {
            host.open_tab(native_tab, address, true);
            self.browser_materialized.insert(tab_id);
            self.browser_apply_tab_zoom(tab_id);
        }
        Ok(())
    }

    /// Loads the address entered in the Browser pane; host events report what actually loaded.
    fn browser_navigate(&mut self, tab_id: Option<u64>, address: String) {
        let initial_tab = tab_id.unwrap_or(self.browser_active);
        if !self
            .browser_tabs
            .iter()
            .any(|(id, _, _)| *id == initial_tab)
        {
            self.browser_receipt(BridgeEvent::BrowserFailed {
                tab_id,
                message: "This browser tab was closed. Open a new tab to navigate.".into(),
            });
            return;
        }
        // A live host must record even a rejected manual address in its
        // native preflight. Otherwise reload would target the old document.
        if let Some(host) = &self.browser
            && host.is_running()
        {
            let native_tab = self.to_native_tab(initial_tab);
            if initial_tab != self.browser_active
                && !self.browser_materialized.contains(&initial_tab)
            {
                host.open_tab(native_tab, None, false);
            }
            host.navigate(Some(native_tab), address);
            self.browser_materialized.insert(initial_tab);
            self.browser_apply_tab_zoom(initial_tab);
            return;
        }
        let result = quench_core::browser::normalize_browser_address(&address)
            .map_err(|error| error.to_string())
            .and_then(|url| {
                if self.browser.as_ref().is_none_or(|host| !host.is_running())
                    && let Some(tab) = self
                        .browser_tabs
                        .iter_mut()
                        .find(|(id, _, _)| *id == initial_tab)
                {
                    tab.1 = None; // do not reload the old address before an explicit new one
                }
                self.ensure_browser(self.browser_active)?;
                if let Some(host) = &self.browser {
                    if initial_tab != self.browser_active {
                        host.open_tab(initial_tab, None, false);
                    }
                    host.navigate(Some(initial_tab), url);
                    self.browser_materialized.insert(initial_tab);
                    self.browser_apply_tab_zoom(initial_tab);
                }
                Ok(())
            });
        if let Err(message) = result {
            self.browser_receipt(BridgeEvent::BrowserFailed { tab_id, message });
        }
    }

    /// Opens (or activates) a tab in the embedded browser, spawning the host if needed when a URL is supplied.
    fn browser_open_tab(&mut self, tab_id: u64, address: Option<String>, activate: bool) {
        let normalized = match address {
            Some(raw) if !raw.trim().is_empty() => {
                match quench_core::browser::normalize_browser_address(&raw) {
                    Ok(url) => Some(url),
                    Err(error) => {
                        self.browser_receipt(BridgeEvent::BrowserFailed {
                            tab_id: Some(tab_id),
                            message: error.to_string(),
                        });
                        return;
                    }
                }
            }
            _ => None,
        };
        if let Some(tab) = self
            .browser_tabs
            .iter_mut()
            .find(|(id, _, _)| *id == tab_id)
        {
            if normalized.is_some() {
                tab.1 = None; // requested URL is not yet a committed document
            }
        } else {
            self.browser_tabs.push((tab_id, None, 1.));
        }
        if activate {
            self.browser_active = tab_id;
        }
        if self.browser.as_ref().is_none_or(|host| !host.is_running())
            && normalized.is_some()
            && let Err(message) = self.ensure_browser(self.browser_active)
        {
            self.browser_receipt(BridgeEvent::BrowserFailed {
                tab_id: Some(tab_id),
                message,
            });
            return;
        }
        if let Some(host) = &self.browser {
            let native_tab = self.to_native_tab(tab_id);
            host.open_tab(native_tab, normalized, activate);
            self.browser_materialized.insert(tab_id);
            self.browser_apply_tab_zoom(tab_id);
        }
    }

    /// Switches the visible embedded browser tab.
    fn browser_select_tab(&mut self, tab_id: u64) {
        if !self.browser_tabs.iter().any(|(id, _, _)| *id == tab_id) {
            return;
        }
        self.browser_active = tab_id;
        if (self.browser.is_some()
            || self
                .browser_tabs
                .iter()
                .any(|(id, url, _)| *id == tab_id && url.is_some()))
            && let Err(message) = self.browser_materialize_selected(tab_id)
        {
            self.browser_receipt(BridgeEvent::BrowserFailed {
                tab_id: Some(tab_id),
                message,
            });
        }
    }

    /// Closes a tab in the embedded browser and optionally activates `fallback_active`.
    fn browser_close_tab(&mut self, tab_id: u64, fallback_active: Option<u64>) {
        if !self.browser_tabs.iter().any(|(id, _, _)| *id == tab_id) {
            return;
        }
        let last = self.browser_tabs.len() == 1;
        let native_tab = self.to_native_tab(tab_id);
        if self.browser_tab_alias.is_some_and(|(ui, _)| ui == tab_id) {
            self.browser_tab_alias = None;
            self.browser_host_alias
                .store(0, std::sync::atomic::Ordering::Release);
        }
        self.browser_tabs.retain(|(id, _, _)| *id != tab_id);
        self.browser_materialized.remove(&tab_id);
        if let Some(fallback) = fallback_active {
            if !self.browser_tabs.iter().any(|(id, _, _)| *id == fallback) {
                self.browser_tabs.push((fallback, None, 1.));
            }
            self.browser_active = fallback;
        }
        if last {
            // The UI keeps a blank backing ID, not a visible phantom page.
            // Do not keep an empty native host with a destroyed active HWND.
            if self.browser.is_some() {
                self.host_epoch
                    .store(0, std::sync::atomic::Ordering::Release);
                self.browser = None;
            }
            self.browser_tab_alias = None;
            self.browser_receipt(BridgeEvent::BrowserStarted { hwnd: 0 });
        } else if let Some(host) = &self.browser {
            let native_fallback = fallback_active.map(|id| self.to_native_tab(id));
            host.close_tab(native_tab, native_fallback);
        }
    }

    fn ensure_parked_browser(&mut self, owner: &SessionId) -> Result<usize, String> {
        if let Some(index) = self.parked_browsers.iter().position(|p| &p.owner == owner) {
            if self.parked_browsers[index].host.is_running() {
                // Move to the back (most recently used).
                let mut parked = self
                    .parked_browsers
                    .remove(index)
                    .expect("valid parked index");
                parked.bg_navigated = true;
                self.parked_browsers.push_back(parked);
                return Ok(self.parked_browsers.len() - 1);
            }
            if let Some(dead) = self.parked_browsers.remove(index) {
                dead.life.store(0, std::sync::atomic::Ordering::Release);
            }
        }
        let initial_tab_id = 1u64;
        let events = self.events.clone();
        let owner_cloned = owner.clone();
        let life = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let host_alias = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let life_cb = life.clone();
        let alias_cb = host_alias.clone();
        let host = crate::browser_host::BrowserHost::spawn(
            initial_tab_id,
            "about:blank",
            #[cfg(test)]
            self.fixture_browser_profile
                .as_ref()
                .ok_or_else(|| "Could not allocate a disposable browser test profile".to_owned())?
                .path(),
            move |event| {
                let epoch = life_cb.load(std::sync::atomic::Ordering::Acquire);
                if epoch == 0 {
                    return;
                }
                let mapped = map_browser_host_event(
                    event,
                    initial_tab_id,
                    alias_cb.load(std::sync::atomic::Ordering::Acquire),
                );
                let _ = events.send(BridgeEvent::BrowserScoped {
                    owner: Some(owner_cloned.clone()),
                    epoch,
                    event: Box::new(mapped),
                });
            },
        )?;
        // Never reparent under the foreground window and never emit BrowserReveal.
        self.parked_browsers.push_back(ParkedBrowser {
            owner: owner.clone(),
            host,
            life,
            materialized: HashSet::new(),
            active_tab: initial_tab_id,
            tabs: vec![(initial_tab_id, None, 1.0)],
            alias: None,
            host_alias,
            bg_navigated: true,
        });
        self.evict_parked_browser();
        self.parked_browsers
            .iter()
            .position(|p| &p.owner == owner)
            .ok_or_else(|| "Background browser host was evicted immediately.".to_owned())
    }

    fn browser_cdp_background(
        &mut self,
        owner: &SessionId,
        request: quench_core::BrowserCdpRequest,
    ) {
        let quench_core::BrowserCdpRequest {
            method,
            params,
            reply,
        } = request;
        if reply.is_closed() {
            return;
        }
        match method {
            "Page.navigate" => {
                let Some(url) = params.get("url").and_then(serde_json::Value::as_str) else {
                    let _ = reply.send(Err("Browser navigation did not include an address".into()));
                    return;
                };
                let index = match self.ensure_parked_browser(owner) {
                    Ok(idx) => idx,
                    Err(message) => {
                        let _ = reply.send(Err(message));
                        return;
                    }
                };
                if !reply.is_closed() {
                    let parked = &mut self.parked_browsers[index];
                    let ui_tab = parked.active_tab;
                    let native_tab = match parked.alias {
                        Some((ui, native)) if ui == ui_tab => native,
                        _ => ui_tab,
                    };
                    parked
                        .host
                        .navigate_for_agent(Some(native_tab), url.to_owned(), reply);
                    parked.materialized.insert(ui_tab);
                    parked.bg_navigated = true;
                }
            }
            "Runtime.evaluate" | "Page.captureScreenshot" | "Page.getLayoutMetrics" => {
                let Some(index) = self.parked_browsers.iter().position(|p| &p.owner == owner)
                else {
                    let _ = reply.send(Err(
                        "Quench Browser has no open page. Navigate to an http(s) URL first.".into(),
                    ));
                    return;
                };
                let parked = &self.parked_browsers[index];
                if parked.host.is_running() && parked.materialized.contains(&parked.active_tab) {
                    let native_tab = match parked.alias {
                        Some((ui, native)) if ui == parked.active_tab => native,
                        _ => parked.active_tab,
                    };
                    match bind_browser_devtools_params(params, native_tab) {
                        Ok(bound) => parked.host.call_devtools(method.to_owned(), bound, reply),
                        Err(message) => {
                            let _ = reply.send(Err(message));
                        }
                    }
                } else {
                    let _ = reply.send(Err(
                        "Quench Browser has no open page. Navigate to an http(s) URL first.".into(),
                    ));
                }
            }
            _ => {
                let _ = reply.send(Err("Unsupported Quench Browser operation".into()));
            }
        }
    }

    fn browser_cdp(
        &mut self,
        owner: &SessionId,
        epoch: u64,
        request: quench_core::BrowserCdpRequest,
    ) {
        if self.browser_owner.as_ref() != Some(owner) {
            self.browser_cdp_background(owner, request);
            return;
        }
        // If a session switched away and back right as a background request was dispatched,
        // `epoch == 0` targets the current foreground host seamlessly.
        if epoch != 0
            && !browser_request_is_current(
                self.browser_owner.as_ref(),
                self.browser_epoch,
                owner,
                epoch,
            )
        {
            let _ = request
                .reply
                .send(Err("This conversation's browser is not active.".into()));
            return;
        }
        let quench_core::BrowserCdpRequest {
            method,
            params,
            reply,
        } = request;
        if reply.is_closed() {
            return;
        }
        match method {
            "Page.navigate" => {
                let Some(url) = params.get("url").and_then(serde_json::Value::as_str) else {
                    let _ = reply.send(Err("Browser navigation did not include an address".into()));
                    return;
                };
                let tab_id = self.browser_active;
                let Some(tab) = self
                    .browser_tabs
                    .iter_mut()
                    .find(|(id, _, _)| *id == tab_id)
                else {
                    let _ = reply.send(Err("This conversation's browser tab was closed. Open a new tab and navigate again.".into()));
                    return;
                };
                if self.browser.as_ref().is_none_or(|host| !host.is_running()) {
                    tab.1 = None;
                }
                if let Err(message) = self.ensure_browser(tab_id) {
                    self.browser_receipt(BridgeEvent::BrowserFailed {
                        tab_id: None,
                        message: message.clone(),
                    });
                    let _ = reply.send(Err(message));
                    return;
                }
                // The caller may have canceled while WebView2 was starting.
                let native_tab = self.to_native_tab(tab_id);
                if !reply.is_closed()
                    && let Some(host) = &self.browser
                {
                    self.browser_receipt(BridgeEvent::BrowserReveal);
                    host.navigate_for_agent(Some(native_tab), url.to_owned(), reply);
                    self.browser_materialized.insert(tab_id);
                    self.browser_apply_tab_zoom(tab_id);
                }
            }
            "Runtime.evaluate" | "Page.captureScreenshot" | "Page.getLayoutMetrics" => {
                let native_tab = self.to_native_tab(self.browser_active);
                if let Some(host) = &self.browser
                    && self.browser_materialized.contains(&self.browser_active)
                {
                    match bind_browser_devtools_params(params, native_tab) {
                        Ok(bound) => host.call_devtools(method.to_owned(), bound, reply),
                        Err(message) => {
                            let _ = reply.send(Err(message));
                        }
                    }
                } else {
                    let _ = reply.send(Err(
                        "Quench Browser has no open page. Navigate to an http(s) URL first.".into(),
                    ));
                }
            }
            _ => {
                let _ = reply.send(Err("Unsupported Quench Browser operation".into()));
            }
        }
    }

    /// Reloads the page currently shown by the embedded browser.
    fn browser_reload(&mut self) {
        let tab_id = self.browser_active;
        let native_tab = self.to_native_tab(tab_id);
        if self.browser_materialized.contains(&tab_id)
            && self.browser.as_ref().is_some_and(|host| host.is_running())
        {
            if let Some(host) = self.browser.as_ref() {
                host.reload(Some(native_tab));
            }
        } else if self
            .browser_tabs
            .iter()
            .any(|(id, url, _)| *id == tab_id && url.is_some())
            && let Err(message) = self.browser_materialize_selected(tab_id)
        {
            self.browser_receipt(BridgeEvent::BrowserFailed {
                tab_id: Some(tab_id),
                message,
            });
        }
    }

    /// Moves the native embedded browser history.
    fn browser_go(&mut self, delta: i32) {
        let native_tab = self.to_native_tab(self.browser_active);
        if let Some(host) = self.browser.as_ref()
            && self.browser_materialized.contains(&self.browser_active)
        {
            host.go(Some(native_tab), delta);
        }
    }

    /// Shows or hides the embedded browser without destroying it.
    fn browser_set_visible(&mut self, visible: bool) {
        let active = self.browser_active;
        if visible
            && (self.browser.is_some()
                || self
                    .browser_tabs
                    .iter()
                    .any(|(id, url, _)| *id == active && url.is_some()))
            && let Err(message) = self.browser_materialize_selected(active)
        {
            self.browser_receipt(BridgeEvent::BrowserFailed {
                tab_id: Some(self.browser_active),
                message,
            });
            return;
        }
        if let Some(host) = self.browser.as_ref() {
            host.set_visible(visible);
        }
    }

    /// Re-parents the embedded browser under the app window.
    fn browser_reparent(&mut self, parent: isize) {
        if parent != 0 && parent != self.browser_parent {
            self.browser_parent = parent;
            if let Some(host) = self.browser.as_ref() {
                host.reparent(parent);
            }
        }
    }

    /// Moves and resizes the embedded browser inside its parent.
    fn browser_set_bounds(&mut self, x: i32, y: i32, width: i32, height: i32) {
        if let Some(host) = self.browser.as_ref() {
            host.set_bounds(crate::browser_host::HostRect {
                x,
                y,
                width,
                height,
            });
        }
    }

    /// Toggles Win32 mouse passthrough on the embedded browser child HWND.
    fn browser_set_mouse_passthrough(&mut self, enabled: bool) {
        if let Some(host) = self.browser.as_ref() {
            host.set_mouse_passthrough(enabled);
        }
    }

    /// Opens the WebView2 DevTools inspector window.
    fn browser_open_devtools(&mut self) {
        let native_tab = self.to_native_tab(self.browser_active);
        if let Some(host) = self.browser.as_ref()
            && self.browser_materialized.contains(&self.browser_active)
        {
            host.open_devtools(Some(native_tab));
        }
    }

    /// Updates page zoom level on the embedded browser.
    fn browser_set_zoom(&mut self, factor: f64) {
        let native_tab = self.to_native_tab(self.browser_active);
        if let Some(tab) = self
            .browser_tabs
            .iter_mut()
            .find(|(id, _, _)| *id == self.browser_active)
        {
            tab.2 = factor;
        }
        if let Some(host) = self.browser.as_ref()
            && self.browser_materialized.contains(&self.browser_active)
        {
            host.set_zoom(Some(native_tab), factor);
        }
    }

    /// Updates dark/light colour scheme and backdrop fill on the embedded browser.
    fn browser_set_theme(&mut self, dark: bool, bg: (u8, u8, u8, u8)) {
        if let Some(host) = self.browser.as_ref() {
            host.set_theme(dark, bg);
        }
    }

    /// Destroys the embedded browser and its WebView2 processes.
    fn browser_close(&mut self) {
        self.browser_materialized.clear();
        self.browser_tab_alias = None;
        self.host_epoch
            .store(0, std::sync::atomic::Ordering::Release);
        if self.browser.take().is_some() {
            tracing::debug!("embedded browser host released");
        }
    }

    fn report(&self, session_id: Option<SessionId>, message: impl Into<String>) {
        self.emit(BridgeEvent::Error {
            session_id,
            message: message.into(),
        });
    }

    async fn handle(&mut self, command: BridgeCommand) -> ControlFlow {
        match command {
            BridgeCommand::PrepareAttachments {
                session_id,
                workspace,
                paths,
                images_only,
            } => {
                let events = self.events.clone();
                tokio::task::spawn_blocking(move || {
                    let (files, images, rejected) =
                        crate::attachments::prepare(&workspace, paths, images_only);
                    let _ = events.send(BridgeEvent::AttachmentsReady {
                        session_id,
                        files,
                        images,
                        rejected,
                    });
                });
            }
            BridgeCommand::PrepareDroppedPaths {
                session_id,
                workspace,
                paths,
            } => {
                let events = self.events.clone();
                tokio::task::spawn_blocking(move || {
                    let (files, images, rejected) =
                        crate::attachments::prepare_dropped(&workspace, paths);
                    let _ = events.send(BridgeEvent::AttachmentsReady {
                        session_id,
                        files,
                        images,
                        rejected,
                    });
                });
            }
            BridgeCommand::ForkTurn {
                session_id,
                turn,
                action,
            } => {
                let id = session_id.clone();
                let result = store_call(self.store.clone(), move |store| {
                    if store
                        .load_meta(&id)?
                        .is_some_and(|meta| meta.parent_session_id.is_some())
                    {
                        return Err(CoreError::Session(
                            "Worker transcript is read-only; return to its parent conversation."
                                .into(),
                        ));
                    }
                    let title = store
                        .load_meta(&id)?
                        .map(|meta| format!("{} · ↗ {}", meta.title, turn + 1))
                        .unwrap_or_default();
                    store.fork_at_turn(&id, turn, action == TurnAction::Branch, &title)
                })
                .await;
                match result {
                    Ok((
                        meta,
                        SessionRecord::UserMessage {
                            content, images, ..
                        },
                    )) => {
                        let fork = meta.id.clone();
                        self.open_session(fork.clone()).await;
                        if self.sessions.contains_key(&fork) {
                            self.emit(BridgeEvent::SessionUpdated { meta });
                            self.emit(BridgeEvent::TurnForked {
                                source: session_id,
                                session_id: fork,
                                action,
                                prompt: content,
                                images,
                            });
                        } else {
                            let orphan = fork.clone();
                            let _ = store_call(self.store.clone(), move |store| {
                                store.delete_session(&orphan)
                            })
                            .await;
                        }
                    }
                    Ok(_) => self.report(Some(session_id), "missing user prompt"),
                    Err(err) => self.report(Some(session_id), err.to_string()),
                }
            }
            BridgeCommand::ForkUserEntry {
                session_id,
                entry,
                action,
            } => {
                let id = session_id.clone();
                let result = store_call(self.store.clone(), move |store| {
                    if store
                        .load_meta(&id)?
                        .is_some_and(|meta| meta.parent_session_id.is_some())
                    {
                        return Err(CoreError::Session(
                            "Worker transcript is read-only; return to its parent conversation."
                                .into(),
                        ));
                    }
                    let title = store
                        .load_meta(&id)?
                        .map(|meta| format!("{} · ↗ {}", meta.title, entry + 1))
                        .unwrap_or_default();
                    store.fork_at_user_entry(&id, entry, action == TurnAction::Branch, &title)
                })
                .await;
                match result {
                    Ok((
                        meta,
                        SessionRecord::UserMessage {
                            content, images, ..
                        }
                        | SessionRecord::Supplement {
                            content, images, ..
                        },
                    )) => {
                        let fork = meta.id.clone();
                        self.open_session(fork.clone()).await;
                        if self.sessions.contains_key(&fork) {
                            self.emit(BridgeEvent::SessionUpdated { meta });
                            self.emit(BridgeEvent::TurnForked {
                                source: session_id,
                                session_id: fork,
                                action,
                                prompt: content,
                                images,
                            });
                        } else {
                            let orphan = fork.clone();
                            let _ = store_call(self.store.clone(), move |store| {
                                store.delete_session(&orphan)
                            })
                            .await;
                        }
                    }
                    Ok(_) => self.report(Some(session_id), "missing user prompt"),
                    Err(err) => self.report(Some(session_id), err.to_string()),
                }
            }
            BridgeCommand::RewindTurn {
                session_id,
                mut retry_ticket,
                expected_failure_turn,
                turn,
                rollback_files,
                restore_draft,
                resend,
                user_entry,
            } => {
                let cancel_rerun = |worker: &Self, ticket: &mut Option<u64>| {
                    if let Some(ticket) = ticket.take() {
                        worker.emit(BridgeEvent::ManualRetryAborted {
                            session_id: session_id.clone(),
                            ticket,
                        });
                    }
                };
                if retry_ticket.is_some() && user_entry {
                    cancel_rerun(self, &mut retry_ticket);
                    self.report(
                        Some(session_id),
                        "Failure rerun only applies to full user turns.",
                    );
                    return ControlFlow::Continue;
                }
                // A confirmed rerun is destructive to history. Check that the failed
                // user turn is still latest before stopping a runtime or pruning snapshots.
                if retry_ticket.is_some() {
                    if expected_failure_turn.is_none()
                        || !self.runtime_idle_for_recovery(&session_id).await
                    {
                        cancel_rerun(self, &mut retry_ticket);
                        self.report(Some(session_id), "The conversation is not idle or the failed turn is no longer identified. Nothing was rewound.");
                        return ControlFlow::Continue;
                    }
                    let owner = session_id.clone();
                    let checked = store_call(self.store.clone(), move |store| {
                        let meta = store
                            .load_meta(&owner)?
                            .ok_or_else(|| CoreError::Session("Conversation not found".into()))?;
                        let records = store.load_records(&owner)?;
                        let latest_index = records
                            .iter()
                            .filter(|r| matches!(r, SessionRecord::UserMessage { .. }))
                            .count()
                            .checked_sub(1);
                        if meta.parent_session_id.is_some()
                            || latest_failed_turn(&records) != expected_failure_turn
                            || latest_index != Some(turn)
                        {
                            return Err(CoreError::Session(
                                "This failure is no longer the latest rerunnable turn".into(),
                            ));
                        }
                        Ok(meta)
                    })
                    .await
                    .and_then(|meta| {
                        self.validate_live_scope(&meta)?;
                        if meta
                            .model_selection
                            .as_ref()
                            .is_some_and(|s| !s.available(&self.model_settings))
                        {
                            return Err(CoreError::Session(
                                "Select an available model before rerunning the turn".into(),
                            ));
                        }
                        if self
                            .scheduled_inflight
                            .values()
                            .any(|run| run.session_id.as_deref() == Some(session_id.as_str()))
                        {
                            return Err(CoreError::Session("This conversation is busy".into()));
                        }
                        Ok(())
                    });
                    if let Err(error) = checked {
                        cancel_rerun(self, &mut retry_ticket);
                        self.report(Some(session_id), error.to_string());
                        return ControlFlow::Continue;
                    }
                }
                // Pre-validate that the target turn exists before stopping the live runtime.
                let check_id = session_id.clone();
                let precheck = store_call(self.store.clone(), move |store| {
                    let meta = store
                        .load_meta(&check_id)?
                        .ok_or_else(|| CoreError::Session("Conversation not found".into()))?;
                    if meta.parent_session_id.is_some() {
                        return Err(CoreError::Session(
                            "Worker transcript is read-only; return to its parent conversation."
                                .into(),
                        ));
                    }
                    let records = store.load_records(&check_id)?;
                    let count = records
                        .iter()
                        .filter(|r| {
                            matches!(r, SessionRecord::UserMessage { .. })
                                || (user_entry && matches!(r, SessionRecord::Supplement { .. }))
                        })
                        .count();
                    if turn >= count {
                        return Err(CoreError::Session(if user_entry {
                            "user entry not found".into()
                        } else {
                            "turn not found".into()
                        }));
                    }
                    Ok(())
                })
                .await;
                if let Err(err) = precheck {
                    cancel_rerun(self, &mut retry_ticket);
                    self.report(Some(session_id), err.to_string());
                    return ControlFlow::Continue;
                }
                // An explicit rewind can create a new failed turn with the same turn id.
                self.continued_failures.remove(&session_id);
                // Stop the live runtime first so no stale turn appends race with truncation.
                if let Some(session) = self.sessions.remove(&session_id) {
                    session.stop().await;
                }
                let id = session_id.clone();
                let rewound = store_call(self.store.clone(), move |store| {
                    if store
                        .load_meta(&id)?
                        .is_some_and(|meta| meta.parent_session_id.is_some())
                    {
                        return Err(CoreError::Session(
                            "Worker transcript is read-only; return to its parent conversation."
                                .into(),
                        ));
                    }
                    if user_entry {
                        store.rewind_to_user_entry(&id, turn)
                    } else {
                        store.rewind_to_turn(&id, turn)
                    }
                })
                .await;
                match rewound {
                    Ok(quench_core::RewindResult {
                        meta,
                        kept_records,
                        rewound_user_message:
                            SessionRecord::UserMessage {
                                content, images, ..
                            }
                            | SessionRecord::Supplement {
                                content, images, ..
                            },
                        discarded_turn_ids,
                    }) => {
                        let snap_dir = self.store.snapshots_dir();
                        let sid = session_id.clone();
                        let workspace = meta.workspace.clone();
                        let discarded = discarded_turn_ids.clone();
                        let snap_result = tokio::task::spawn_blocking(move || {
                            let snap_store = match snap_dir {
                                Some(dir) => Ok(SnapshotStore::open(dir)),
                                None => SnapshotStore::default_location(),
                            }?;
                            if rollback_files && !discarded.is_empty() {
                                let root = WorkspaceRoot::new(&workspace)?;
                                let (outcome, remaining) =
                                    snap_store.rollback_turns(&root, &sid, &discarded)?;
                                Ok::<_, CoreError>((Some(outcome), remaining))
                            } else {
                                let remaining = snap_store.prune_turns(&sid, &discarded)?;
                                Ok::<_, CoreError>((None, remaining))
                            }
                        })
                        .await;
                        let mut restore_draft = restore_draft;
                        let mut resend = resend;
                        let (rollback_outcome, snapshots) = match snap_result {
                            Ok(Ok(pair)) => pair,
                            Ok(Err(err)) => {
                                if retry_ticket.is_some() {
                                    restore_draft = true;
                                    resend = false;
                                }
                                cancel_rerun(self, &mut retry_ticket);
                                self.report(Some(session_id.clone()), err.to_string());
                                (None, Vec::new())
                            }
                            Err(err) => {
                                if retry_ticket.is_some() {
                                    restore_draft = true;
                                    resend = false;
                                }
                                cancel_rerun(self, &mut retry_ticket);
                                self.report(Some(session_id.clone()), err.to_string());
                                (None, Vec::new())
                            }
                        };

                        if let Err(error) = self.spawn_session(&meta, &kept_records) {
                            if retry_ticket.is_some() || resend {
                                restore_draft = true;
                            }
                            cancel_rerun(self, &mut retry_ticket);
                            self.report(Some(session_id.clone()), error.to_string());
                            // Keep UI in sync with the already-rewound disk transcript and restore the prompt.
                            self.emit(BridgeEvent::SessionUpdated { meta: meta.clone() });
                            self.emit(BridgeEvent::TurnSnapshotsLoaded {
                                session_id: session_id.clone(),
                                snapshots: snapshots.clone(),
                            });
                            self.emit(BridgeEvent::TurnRewound {
                                retry_ticket: None,
                                session_id,
                                meta,
                                records: kept_records,
                                prompt: content,
                                images,
                                restore_draft,
                                resend: false,
                                rollback_outcome,
                                snapshots,
                            });
                            return ControlFlow::Continue;
                        }
                        self.emit(BridgeEvent::SessionUpdated { meta: meta.clone() });
                        self.emit(BridgeEvent::TurnSnapshotsLoaded {
                            session_id: session_id.clone(),
                            snapshots: snapshots.clone(),
                        });
                        let touched_files = rollback_outcome.as_ref().is_some_and(|o| {
                            !o.restored_files.is_empty() || !o.deleted_files.is_empty()
                        });
                        let workspace_for_refresh = meta.workspace.clone();
                        self.emit(BridgeEvent::TurnRewound {
                            retry_ticket,
                            session_id,
                            meta,
                            records: kept_records,
                            prompt: content,
                            images,
                            restore_draft,
                            resend,
                            rollback_outcome,
                            snapshots,
                        });
                        if touched_files {
                            let dir = workspace_for_refresh.clone();
                            let summary = tokio::task::spawn_blocking(move || {
                                worktree::workspace_git_status(&dir).ok()
                            })
                            .await
                            .unwrap_or(None);
                            self.emit(BridgeEvent::WorkspaceGitStatusLoaded {
                                workspace: workspace_for_refresh.clone(),
                                summary,
                            });
                            let dir2 = workspace_for_refresh.clone();
                            let files = tokio::task::spawn_blocking(move || {
                                quench_core::list_workspace_files(&dir2, "", 400)
                            })
                            .await
                            .unwrap_or_default();
                            self.emit(BridgeEvent::WorkspaceTreeLoaded {
                                workspace: workspace_for_refresh,
                                files,
                            });
                        }
                    }
                    Ok(_) => {
                        cancel_rerun(self, &mut retry_ticket);
                        let restore_id = session_id.clone();
                        if let Ok(Some((meta, records))) =
                            store_call(self.store.clone(), move |s| {
                                s.load_meta(&restore_id)?
                                    .map(|m| s.load_records(&restore_id).map(|r| (m, r)))
                                    .transpose()
                            })
                            .await
                        {
                            let _ = self.spawn_session(&meta, &records);
                        }
                        self.report(Some(session_id), "missing user prompt");
                    }
                    Err(err) => {
                        cancel_rerun(self, &mut retry_ticket);
                        let restore_id = session_id.clone();
                        if let Ok(Some((meta, records))) =
                            store_call(self.store.clone(), move |s| {
                                s.load_meta(&restore_id)?
                                    .map(|m| s.load_records(&restore_id).map(|r| (m, r)))
                                    .transpose()
                            })
                            .await
                        {
                            let _ = self.spawn_session(&meta, &records);
                        }
                        self.report(Some(session_id), err.to_string());
                    }
                }
            }
            BridgeCommand::LoadSessions => self.load_sessions().await,
            BridgeCommand::LoadDesktopSessions { marker_root, prune } => {
                let preferred = store_call(self.store.clone(), move |store| {
                    let preferred = marker_root
                        .as_deref()
                        .and_then(crate::window_placement::load_viewed_session);
                    let mut protected = if prune {
                        marker_root
                            .as_deref()
                            .map(crate::browser_workspace::Archive::load)
                            .map(|a| a.protected_ids())
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    if let Some(id) = preferred.as_ref() {
                        protected.push(id.clone());
                    }
                    if prune
                        && let Err(error) = store.prune_pristine_placeholders_except(&protected)
                    {
                        tracing::warn!(%error,"blank conversation cleanup was skipped");
                    }
                    Ok(preferred)
                })
                .await;
                let preferred = match preferred {
                    Ok(id) => id,
                    Err(error) => {
                        self.report(None, error.to_string());
                        return ControlFlow::Continue;
                    }
                };
                self.load_sessions_for(Some(preferred)).await;
            }
            BridgeCommand::CreateOrReuseDesktopSession {
                workspace,
                current,
                protected,
                inherit,
            } => {
                let lookup = workspace.clone();
                let (raw_agent, permission) = inherit
                    .execution_modes
                    .unwrap_or_else(|| self.model_settings.new_desktop_session_modes());
                let modes = (
                    if raw_agent == quench_core::AgentMode::Goal {
                        quench_core::AgentMode::Agent
                    } else {
                        raw_agent
                    },
                    permission,
                );
                let inherited_model = inherit
                    .model_selection
                    .clone()
                    .filter(|m| m.available(&self.model_settings));
                let store = self.store.clone();
                let existing = store_call(store, move |store| {
                    let all = store.list_sessions()?;
                    let parents: std::collections::HashSet<_> = all
                        .iter()
                        .filter_map(|meta| meta.parent_session_id.clone())
                        .collect();
                    let protected: std::collections::HashSet<_> = protected.into_iter().collect();
                    let mut candidates: Vec<_> = all
                        .into_iter()
                        .filter(|meta| {
                            meta.primary_workspace == lookup
                                && meta.execution_modes() == modes
                                && (inherited_model.is_none()
                                    || meta.model_selection == inherited_model)
                                && meta.is_pristine_desktop_placeholder()
                                && !parents.contains(&meta.id)
                                && !protected.contains(&meta.id)
                        })
                        .collect();
                    candidates.sort_unstable_by(|a, b| {
                        (current.as_ref() == Some(&b.id))
                            .cmp(&(current.as_ref() == Some(&a.id)))
                            .then_with(|| b.created_at_ms.cmp(&a.created_at_ms))
                            .then_with(|| a.id.as_str().cmp(b.id.as_str()))
                    });
                    Ok(candidates
                        .into_iter()
                        .find(|meta| store.is_transcript_empty(&meta.id).unwrap_or(false))
                        .map(|meta| meta.id))
                })
                .await;
                match existing {
                    Ok(Some(session_id)) => {
                        self.emit(BridgeEvent::DesktopSessionReused { session_id })
                    }
                    Ok(None) => self.create_session(workspace, None, false, inherit).await,
                    Err(error) => self.report(None, error.to_string()),
                }
            }
            BridgeCommand::CreateSession {
                workspace,
                title,
                use_worktree,
                inherit,
            } => {
                self.create_session(workspace, title, use_worktree, inherit)
                    .await
            }
            BridgeCommand::SaveComposerDraft { session_id, text } => {
                let changed = if text.is_empty() {
                    self.composer_drafts.remove(&session_id).is_some()
                } else {
                    self.composer_drafts.insert(session_id, text.clone()) != Some(text)
                };
                if changed {
                    self.persist_composer_drafts();
                }
            }
            BridgeCommand::SaveQueuedPrompts { session_id, items } => {
                let changed = if items.is_empty() {
                    self.queued_prompts.remove(&session_id).is_some()
                } else {
                    self.queued_prompts.get(&session_id) != Some(&items) && {
                        self.queued_prompts.insert(session_id, items);
                        true
                    }
                };
                if changed {
                    self.persist_queued_prompts();
                }
            }
            BridgeCommand::OpenSession { session_id } => self.open_session(session_id).await,
            BridgeCommand::SendAgentCommand {
                session_id,
                command,
                resume,
            } => {
                self.send_agent_command_with_resume(session_id, command, resume, true)
                    .await;
            }
            BridgeCommand::ContinueFailedTurn {
                session_id,
                turn_id,
                ticket,
                prompt,
            } => {
                let delivered = self
                    .continue_failed_turn(&session_id, turn_id, prompt)
                    .await;
                self.emit(BridgeEvent::ManualContinuationSettled {
                    session_id,
                    ticket,
                    delivered,
                });
            }
            BridgeCommand::RenameSession { session_id, title } => {
                self.rename_session(session_id, title).await;
            }
            BridgeCommand::RegisterConversationReference {
                owner,
                source,
                token,
            } => {
                let picks = self.reference_picks.entry(owner).or_default();
                picks.retain(|(s, _)| s != &token);
                if picks.len() >= 64 {
                    picks.remove(0);
                }
                picks.push((token, source));
            }
            BridgeCommand::DeleteSession {
                session_id,
                force_worktree,
            } => self.delete_session(session_id, force_worktree).await,
            BridgeCommand::DeleteSessionIfEmpty { session_id } => {
                self.delete_session_if_empty(session_id).await
            }
            BridgeCommand::WatchSession { session_id } => {
                self.set_watched_session(session_id).await
            }
            BridgeCommand::DeleteWorkspaceSessions {
                workspace,
                force_worktree,
            } => {
                self.delete_workspace_sessions(workspace, force_worktree)
                    .await
            }
            BridgeCommand::SetSessionArchived {
                session_id,
                archived,
            } => self.set_session_archived(session_id, archived).await,
            BridgeCommand::SetCompletionReceipt {
                session_id,
                receipt,
            } => {
                if let Err(error) = store_call(self.store.clone(), move |store| {
                    store.set_completion_receipt(&session_id, receipt)
                })
                .await
                {
                    self.report(None, format!("Could not save session read status: {error}"));
                }
            }
            BridgeCommand::SetSessionPinned { session_id, pinned } => {
                self.set_session_pinned(session_id, pinned).await;
            }
            BridgeCommand::ForkSession { session_id, title } => {
                self.fork_session(session_id, title).await;
            }
            BridgeCommand::ImportTranscript {
                transcript,
                workspace,
            } => self.import_transcript(transcript, workspace).await,
            BridgeCommand::ProbeWorkspaceGit { workspace } => {
                let events = self.events.clone();
                tokio::task::spawn_blocking(move || {
                    let is_git_repo = worktree::is_git_repo(&workspace);
                    let _ = events.send(BridgeEvent::WorkspaceGitStatus {
                        workspace,
                        is_git_repo,
                    });
                });
            }
            BridgeCommand::QueryWorktreeDiff { session_id } => {
                self.query_worktree_diff(session_id).await;
            }
            BridgeCommand::StartVoiceRecording { session_id } => {
                if self.voice_recorder.is_some()
                    || self.voice_job.as_ref().is_some_and(|j| !j.is_finished())
                    || self
                        .voice_deploy_job
                        .as_ref()
                        .is_some_and(|j| !j.is_finished())
                {
                    return ControlFlow::Continue;
                }
                let settings = match settings_call(self.settings_store.clone(), |s| {
                    Ok(s.load_settings()?.unwrap_or_default())
                })
                .await
                {
                    Ok(s) => s,
                    Err(_) => {
                        self.emit(BridgeEvent::VoiceRecordingState {
                            recording: false,
                            error: Some("Cannot load voice configuration".into()),
                        });
                        return ControlFlow::Continue;
                    }
                };
                if !settings.voice.microphone_enabled {
                    self.emit(BridgeEvent::VoiceRecordingState {
                        recording: false,
                        error: Some("Enable the microphone in Settings > Voice".into()),
                    });
                    return ControlFlow::Continue;
                }
                let profile = match voice_transcription_profile(&settings) {
                    Ok(p) => p
                        .cloned()
                        .unwrap_or_else(|| media_connection_from_base(&self.base)),
                    Err(error) => {
                        self.emit(BridgeEvent::VoiceRecordingState {
                            recording: false,
                            error: Some(error),
                        });
                        return ControlFlow::Continue;
                    }
                };
                if settings.voice.use_local_whisper
                    && !settings.voice.use_managed_whisper
                    && settings.voice.local_model_path.trim().is_empty()
                {
                    self.emit(BridgeEvent::VoiceRecordingState {
                        recording: false,
                        error: Some("Configure a local Whisper model first".into()),
                    });
                    return ControlFlow::Continue;
                }
                match quench_core::LiveVoiceRecorder::start() {
                    Ok(recorder) => {
                        self.voice_recorder = Some((
                            session_id,
                            recorder,
                            profile,
                            settings.voice,
                            settings.proxy,
                        ));
                        self.emit(BridgeEvent::VoiceRecordingState {
                            recording: true,
                            error: None,
                        });
                    }
                    Err(err) => self.emit(BridgeEvent::VoiceRecordingState {
                        recording: false,
                        error: Some(err.to_string()),
                    }),
                }
            }
            BridgeCommand::DiscardVoiceRecording => {
                drop(self.voice_recorder.take());
                if let Some(j) = self.voice_job.take() {
                    j.abort();
                }
                self.emit(BridgeEvent::VoiceRecordingState {
                    recording: false,
                    error: None,
                });
                self.emit(BridgeEvent::VoiceTranscriptionState(false));
                self.emit(BridgeEvent::VoiceConnectionTestFinished(Some(
                    "Voice operation canceled".into(),
                )));
            }
            BridgeCommand::StopVoiceRecording => {
                let Some((session_id, recorder, profile, voice_cfg, proxy)) =
                    self.voice_recorder.take()
                else {
                    return ControlFlow::Continue;
                };
                self.emit(BridgeEvent::VoiceRecordingState {
                    recording: false,
                    error: None,
                });
                self.emit(BridgeEvent::VoiceTranscriptionState(true));
                let events = self.events.clone();
                self.voice_job = Some(tokio::spawn(async move {
                    let result =
                        match tokio::task::spawn_blocking(move || recorder.stop_and_read()).await {
                            Ok(Ok(bytes)) => quench_core::transcribe_audio_with_config(
                                &profile,
                                Some(&proxy),
                                bytes,
                                "voice.wav",
                                &voice_cfg,
                            )
                            .await
                            .map_err(|e| e.to_string()),
                            Ok(Err(err)) => Err(err.to_string()),
                            Err(_) => Err("Unable to finish recording".into()),
                        };
                    let (text, error) = match result {
                        Ok(s) if !s.trim().is_empty() => (Some(s), None),
                        Ok(_) => (None, Some("No speech recognized".into())),
                        Err(e) => (None, Some(e)),
                    };
                    let _ = events.send(BridgeEvent::AudioTranscribed {
                        session_id,
                        text,
                        error,
                    });
                    let _ = events.send(BridgeEvent::VoiceTranscriptionState(false));
                }));
            }
            BridgeCommand::TestVoiceConnection => {
                if self.voice_recorder.is_some()
                    || self.voice_job.as_ref().is_some_and(|j| !j.is_finished())
                    || self
                        .voice_deploy_job
                        .as_ref()
                        .is_some_and(|j| !j.is_finished())
                {
                    self.emit(BridgeEvent::VoiceConnectionTestFinished(Some(
                        "Voice worker is busy".into(),
                    )));
                    return ControlFlow::Continue;
                }
                let settings = match settings_call(self.settings_store.clone(), |s| {
                    Ok(s.load_settings()?.unwrap_or_default())
                })
                .await
                {
                    Ok(s) => s,
                    Err(_) => {
                        self.emit(BridgeEvent::VoiceConnectionTestFinished(Some(
                            "Cannot load voice settings".into(),
                        )));
                        return ControlFlow::Continue;
                    }
                };
                if settings.voice.use_local_whisper {
                    self.emit(BridgeEvent::VoiceConnectionTestFinished(Some(
                        "Select a remote speech provider first".into(),
                    )));
                    return ControlFlow::Continue;
                }
                let profile = match voice_transcription_profile(&settings) {
                    Ok(p) => p
                        .cloned()
                        .unwrap_or_else(|| media_connection_from_base(&self.base)),
                    Err(e) => {
                        self.emit(BridgeEvent::VoiceConnectionTestFinished(Some(e)));
                        return ControlFlow::Continue;
                    }
                };
                let events = self.events.clone();
                self.voice_job = Some(tokio::spawn(async move {
                    let silence = quench_core::voice::encode_pcm16_wav(&[0; 16000], 16000);
                    let result = quench_core::transcribe_audio_with_config(
                        &profile,
                        Some(&settings.proxy),
                        silence,
                        "connection-test.wav",
                        &settings.voice,
                    )
                    .await;
                    let _ = events.send(BridgeEvent::VoiceConnectionTestFinished(
                        result.err().map(|e| e.to_string()),
                    ));
                }));
            }
            BridgeCommand::CancelVoiceDeployment => {
                if let Some(c) = self.voice_deploy_cancel.as_ref() {
                    c.cancel();
                }
            }
            BridgeCommand::ManageVoiceDeployment { remove } => {
                use quench_core::voice::managed;
                if self.voice_recorder.is_some()
                    || self.voice_job.as_ref().is_some_and(|j| !j.is_finished())
                    || self
                        .voice_deploy_job
                        .as_ref()
                        .is_some_and(|j| !j.is_finished())
                {
                    self.emit(BridgeEvent::VoiceDeploymentFinished {
                        removed: false,
                        error: Some("Finish or cancel voice recording/transcription first".into()),
                    });
                    return ControlFlow::Continue;
                }
                let root = if remove {
                    match managed::existing_root()
                        .ok()
                        .flatten()
                        .ok_or_else(|| {
                            quench_core::CoreError::Config(
                                "Managed voice package is not installed".into(),
                            )
                        })
                        .or_else(|_| managed::default_root())
                    {
                        Ok(p) => p,
                        Err(e) => {
                            self.emit(BridgeEvent::VoiceDeploymentFinished {
                                removed: false,
                                error: Some(e.to_string()),
                            });
                            return ControlFlow::Continue;
                        }
                    }
                } else {
                    match managed::default_root() {
                        Ok(p) => p,
                        Err(e) => {
                            self.emit(BridgeEvent::VoiceDeploymentFinished {
                                removed: false,
                                error: Some(e.to_string()),
                            });
                            return ControlFlow::Continue;
                        }
                    }
                };
                let settings = match settings_call(self.settings_store.clone(), |s| {
                    Ok(s.load_settings()?.unwrap_or_default())
                })
                .await
                {
                    Ok(s) => s,
                    Err(e) => {
                        self.emit(BridgeEvent::VoiceDeploymentFinished {
                            removed: false,
                            error: Some(e.to_string()),
                        });
                        return ControlFlow::Continue;
                    }
                };
                let cancel = CancellationToken::new();
                self.voice_deploy_cancel = Some(cancel.clone());
                let events = self.events.clone();
                self.voice_deploy_job = Some(tokio::spawn(async move {
                    let result = if remove {
                        tokio::task::spawn_blocking(move || managed::remove(&root))
                            .await
                            .map_err(|_| "Voice removal worker failed".to_owned())
                            .and_then(|r| r.map_err(|e| e.to_string()))
                    } else {
                        let progress = events.clone();
                        let last = std::sync::atomic::AtomicU64::new(0);
                        managed::deploy(&root, Some(&settings.proxy), cancel, |bytes| {
                            use std::sync::atomic::Ordering;
                            if bytes.saturating_sub(last.load(Ordering::Relaxed)) >= 256 * 1024 {
                                last.store(bytes, Ordering::Relaxed);
                                let _ = progress.send(BridgeEvent::VoiceDeploymentProgress(bytes));
                            }
                        })
                        .await
                        .map_err(|e| e.to_string())
                    };
                    let _ = events.send(BridgeEvent::VoiceDeploymentFinished {
                        removed: remove && result.is_ok(),
                        error: result.err(),
                    });
                }));
            }
            BridgeCommand::OpenInEditor { path, line } => self.open_in_editor(path, line).await,
            BridgeCommand::SwitchBrowserSession {
                owner,
                epoch,
                tabs,
                active,
            } => self.switch_browser_session(owner, epoch, tabs, active),
            BridgeCommand::BrowserRememberTab {
                owner,
                epoch,
                tab_id,
                address,
            } => {
                if browser_request_is_current(
                    self.browser_owner.as_ref(),
                    self.browser_epoch,
                    &owner,
                    epoch,
                ) && let Some(tab) = self
                    .browser_tabs
                    .iter_mut()
                    .find(|(id, _, _)| *id == tab_id)
                {
                    tab.1 = address
                        .as_deref()
                        .and_then(quench_core::browser_metadata::restorable_archive_address);
                }
            }
            BridgeCommand::BrowserNavigate {
                tab_id,
                address,
                parent,
            } => {
                if let Some(parent) = parent {
                    self.browser_reparent(parent);
                }
                self.browser_navigate(tab_id, address);
            }
            BridgeCommand::BrowserOpenTab {
                tab_id,
                address,
                activate,
                parent,
            } => {
                if let Some(parent) = parent {
                    self.browser_reparent(parent);
                }
                self.browser_open_tab(tab_id, address, activate);
            }
            BridgeCommand::BrowserSelectTab { tab_id, parent } => {
                if let Some(parent) = parent {
                    self.browser_reparent(parent);
                }
                self.browser_select_tab(tab_id);
            }
            BridgeCommand::BrowserCloseTab {
                tab_id,
                fallback_active,
            } => self.browser_close_tab(tab_id, fallback_active),
            BridgeCommand::BrowserReload => self.browser_reload(),
            BridgeCommand::BrowserGo { delta } => self.browser_go(delta),
            BridgeCommand::BrowserSetVisible { visible } => self.browser_set_visible(visible),
            BridgeCommand::BrowserReparent { parent } => self.browser_reparent(parent),
            BridgeCommand::BrowserSetBounds {
                x,
                y,
                width,
                height,
            } => self.browser_set_bounds(x, y, width, height),
            BridgeCommand::BrowserSetMousePassthrough { enabled } => {
                self.browser_set_mouse_passthrough(enabled);
            }
            BridgeCommand::BrowserOpenDevTools => self.browser_open_devtools(),
            BridgeCommand::BrowserSetZoom { factor } => self.browser_set_zoom(factor),
            BridgeCommand::BrowserSetTheme { dark, bg } => self.browser_set_theme(dark, bg),
            BridgeCommand::BrowserClose => self.browser_close(),
            BridgeCommand::LoadSettings => self.load_settings().await,
            BridgeCommand::TestMcpServer { name } => self.test_mcp_server(name),
            BridgeCommand::StartMcpOAuth { name } => self.start_mcp_oauth(name),
            BridgeCommand::DisconnectMcpOAuth { name } => self.disconnect_mcp_oauth(name).await,
            BridgeCommand::SaveLayout {
                reading_width,
                drawer_width_ratio,
                session_drawer_layouts,
                collapsed_projects,
                project_order,
                sidebar_sort,
                sidebar_show_archived,
            } => {
                let result = settings_call(self.settings_store.clone(), move |store| {
                    let mut settings = store.load_settings()?.unwrap_or_else(|| {
                        let mut settings = AppSettings::default();
                        settings.apply_fresh_desktop_display_defaults();
                        settings
                    });
                    settings.reading_width = reading_width;
                    settings.drawer_width_ratio = drawer_width_ratio;
                    settings.session_drawer_layouts = session_drawer_layouts;
                    settings.collapsed_projects = collapsed_projects;
                    settings.project_order = project_order;
                    settings.sidebar_sort = sidebar_sort;
                    settings.sidebar_show_archived = sidebar_show_archived;
                    store.save_settings(&settings)
                })
                .await;
                if let Err(error) = result {
                    self.report(None, error.to_string());
                }
            }
            BridgeCommand::SaveSettings { mut settings } => {
                // A delayed appearance/profile form must not reinstate a previous permission default.
                // This field changes via its dedicated picker (or an explicit settings restore).
                settings.new_session_permission_mode =
                    self.model_settings.new_session_permission_mode;
                // Skill toggles are scoped atomic transactions; a delayed general
                // settings form must not restore preferences it never edited.
                settings
                    .disabled_skills
                    .clone_from(&self.model_settings.disabled_skills);
                self.save_settings(settings).await;
                self.sync_webui_catalog();
            }
            BridgeCommand::SaveAgentDefaults {
                agent_mode,
                permission_mode,
                archive_days,
            } => {
                self.save_agent_defaults(agent_mode, permission_mode, archive_days)
                    .await;
            }
            BridgeCommand::TestConnection { profile } => self.test_connection(profile),
            BridgeCommand::FetchProviderModels { profile } => self.fetch_provider_models(profile),
            BridgeCommand::SetThinkingLevel { session_id, level } => {
                self.change_session_model(session_id, None, Some(level))
                    .await;
            }
            BridgeCommand::SetSessionModel {
                session_id,
                profile_id,
                model,
            } => {
                self.change_session_model(session_id, Some((profile_id, model)), None)
                    .await;
            }
            BridgeCommand::LoadWorkspaceGitStatus { workspace } => {
                let dir = workspace.clone();
                let summary = tokio::task::spawn_blocking(move || {
                    if !worktree::is_git_repo(&dir) {
                        return None;
                    }
                    worktree::workspace_git_status(&dir).ok()
                })
                .await
                .unwrap_or(None);
                self.emit(BridgeEvent::WorkspaceGitStatusLoaded { workspace, summary });
            }
            BridgeCommand::LoadWorkspaceFileDiff { workspace, path } => {
                let dir = workspace.clone();
                let rel = path.clone();
                let outcome =
                    tokio::task::spawn_blocking(move || worktree::workspace_file_diff(&dir, &rel))
                        .await;
                let (diff, error) = match outcome {
                    Ok(Ok(diff)) => (diff, None),
                    Ok(Err(err)) => (String::new(), Some(err.to_string())),
                    Err(err) => (String::new(), Some(err.to_string())),
                };
                self.emit(BridgeEvent::WorkspaceFileDiffLoaded {
                    workspace,
                    path,
                    diff,
                    error,
                });
            }
            BridgeCommand::PrepareFileChange(request) => {
                let owner = request.owner.clone();
                match tokio::task::spawn_blocking(move || FileChange::prepare(request)).await {
                    Ok(Ok(change)) => self.emit(BridgeEvent::FileChangeReady(change)),
                    Ok(Err(error)) => self.report(Some(owner), error),
                    Err(error) => self.report(Some(owner), error.to_string()),
                }
            }
            BridgeCommand::ApplyFileChange(change) => {
                let FileRequest {
                    owner,
                    workspace,
                    path,
                    revert,
                    ..
                } = change.request.clone();
                let error = match tokio::task::spawn_blocking(move || change.execute()).await {
                    Ok(result) => result.err(),
                    Err(err) => Some(err.to_string()),
                };
                if let Some(message) = &error {
                    self.report(Some(owner), message.clone());
                }
                if !revert {
                    self.emit(BridgeEvent::WorkspaceFileMutated {
                        workspace: workspace.clone(),
                        ok: error.is_none(),
                        message: error.unwrap_or_else(|| format!("Deleted `{path}`")),
                    });
                    let dir = workspace.clone();
                    let files = tokio::task::spawn_blocking(move || {
                        quench_core::list_workspace_files(&dir, "", 400)
                    })
                    .await
                    .unwrap_or_default();
                    self.emit(BridgeEvent::WorkspaceTreeLoaded { workspace, files });
                    return ControlFlow::Continue;
                }
                self.emit(BridgeEvent::WorkspaceFileReverted {
                    workspace: workspace.clone(),
                    path,
                    error,
                });
                let dir2 = workspace.clone();
                let summary =
                    tokio::task::spawn_blocking(move || worktree::workspace_git_status(&dir2).ok())
                        .await
                        .unwrap_or(None);
                self.emit(BridgeEvent::WorkspaceGitStatusLoaded { workspace, summary });
            }
            BridgeCommand::ListWorkspaceTree { workspace } => {
                let dir = workspace.clone();
                let files = tokio::task::spawn_blocking(move || {
                    quench_core::list_workspace_files(&dir, "", 1200)
                })
                .await
                .unwrap_or_default();
                self.emit(BridgeEvent::WorkspaceTreeLoaded { workspace, files });
            }
            BridgeCommand::LoadSkills { workspace, scope } => {
                self.load_skill_catalog(workspace, scope).await;
            }
            BridgeCommand::SetSkillEnabled {
                workspace,
                scope,
                revision,
                managed_group,
                keys,
                enabled,
                expected_disabled,
            } => {
                self.change_skill_preferences(
                    workspace,
                    scope,
                    revision,
                    managed_group,
                    keys,
                    enabled,
                    expected_disabled,
                )
                .await
            }
            BridgeCommand::LoadWorkspaceSkillEdit {
                workspace,
                scope,
                revision,
                skill_id,
            } => {
                let (dir, which, id) = (workspace.clone(), scope.clone(), skill_id.clone());
                let result = tokio::task::spawn_blocking(move || {
                    let root = WorkspaceRoot::new(&dir).map_err(|e| e.to_string())?;
                    let (skill, body) = quench_core::read_scoped_skill(&root, &which, &id)
                        .map_err(|e| e.to_string())?;
                    Ok::<_, String>((skill.name, skill.description, body))
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
                self.emit(BridgeEvent::WorkspaceSkillEditLoaded {
                    workspace,
                    scope,
                    revision,
                    skill_id,
                    result,
                });
            }
            BridgeCommand::SaveWorkspaceSkill {
                workspace,
                scope,
                revision,
                existing_id,
                name,
                description,
                body,
            } => {
                let (dir, which) = (workspace.clone(), scope.clone());
                let result = tokio::task::spawn_blocking(move || {
                    let root = WorkspaceRoot::new(&dir).map_err(|e| e.to_string())?;
                    quench_core::save_scoped_skill(
                        &root,
                        &which,
                        existing_id.as_deref(),
                        &name,
                        &description,
                        &body,
                    )
                    .map(|skill| {
                        if existing_id
                            .as_deref()
                            .is_some_and(|id| id.contains("|package:"))
                        {
                            skill.management_key()
                        } else {
                            skill.id
                        }
                    })
                    .map_err(|e| e.to_string())
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
                let (skill_id, error) = match result {
                    Ok(id) => (Some(id), None),
                    Err(e) => (None, Some(e)),
                };
                self.emit(BridgeEvent::SkillSaved {
                    workspace: workspace.clone(),
                    scope: scope.clone(),
                    revision,
                    skill_id,
                    error,
                });
                self.load_skill_catalog(workspace, scope).await;
            }
            BridgeCommand::DeleteWorkspaceSkill {
                workspace,
                scope,
                skill_id,
            } => {
                let (dir, which, id) = (workspace.clone(), scope.clone(), skill_id.clone());
                let result = tokio::task::spawn_blocking(move || {
                    let root = WorkspaceRoot::new(&dir).map_err(|e| e.to_string())?;
                    match quench_core::delete_scoped_skill(&root, &which, &id) {
                        Ok(true) => Ok(()),
                        Ok(false) => Err("Skill no longer exists".to_owned()),
                        Err(e) => Err(e.to_string()),
                    }
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
                self.emit(BridgeEvent::SkillDeleted {
                    workspace: workspace.clone(),
                    scope: scope.clone(),
                    skill_id,
                    error: result.err(),
                });
                self.load_skill_catalog(workspace, scope).await;
            }
            BridgeCommand::ImportExternalConfigs { workspace, file } => {
                let events = self.events.clone();
                tokio::spawn(async move {
                    let preview = tokio::task::spawn_blocking(move || match file {
                        Some(path) => quench_core::import_mcp_file(&path),
                        None => import_external_tool_configs(&workspace),
                    })
                    .await
                    .unwrap_or_else(|_| quench_core::ExternalConfigImport {
                        issues: vec!["MCP file reader did not finish".into()],
                        ..Default::default()
                    });
                    tracing::info!(
                        files = preview.sources.len(),
                        valid = preview.mcp_servers.len(),
                        issues = preview.issues.len(),
                        "MCP import preview"
                    );
                    let _ = events.send(BridgeEvent::McpImportPreview { preview });
                });
            }
            BridgeCommand::PreviewMcpText { text } => {
                let events = self.events.clone();
                tokio::task::spawn_blocking(move || {
                    let preview = quench_core::preview_external_mcp_json(&text.0);
                    let _ = events.send(BridgeEvent::McpImportPreview { preview });
                });
            }
            BridgeCommand::ApplyMcpImport { mut preview } => {
                // Recheck duplicates against persisted settings at commit, never load defaults on a read error.
                let saved = settings_call(self.settings_store.clone(), move |store| {
                    let mut settings = store.load_settings()?.unwrap_or_default();
                    preview.retain_new(&settings.mcp_servers);
                    let added = preview.mcp_servers.len();
                    for mut server in preview.mcp_servers {
                        server.disabled = true;
                        settings.mcp_servers.push(server);
                    }
                    if added > 0 {
                        store.save_settings(&settings)?;
                    }
                    Ok((settings, added, preview.issues))
                })
                .await;
                match saved {
                    Ok((settings, added, issues)) => {
                        // All new entries are disabled. Saving an import is not permission to reconnect.
                        self.mcp_configs = settings.mcp_servers.clone();
                        self.emit(BridgeEvent::SettingsSaved { settings });
                        self.emit(BridgeEvent::McpImportFinished {
                            added,
                            issues,
                            success: true,
                        });
                    }
                    Err(_) => self.emit(BridgeEvent::McpImportFinished {
                        added: 0,
                        issues: vec![
                            "Could not read or save settings. Original entries were not replaced."
                                .into(),
                        ],
                        success: false,
                    }),
                }
            }
            BridgeCommand::LoadHostEnvironment => {
                let events = self.events.clone();
                tokio::task::spawn_blocking(move || {
                    let env = HostEnvironment::detect().clone();
                    let _ = events.send(BridgeEvent::HostEnvironmentLoaded { env });
                });
            }
            BridgeCommand::OpenTerminal {
                workspace,
                rel_cwd,
                shell_id,
            } => {
                let (active_id, error) =
                    match self
                        .terminals
                        .open(&workspace, rel_cwd.as_deref(), shell_id.as_deref())
                    {
                        Ok(info) => (Some(info.id), None),
                        Err(err) => (None, Some(err.to_string())),
                    };
                let sessions = self.terminals.list();
                self.emit(BridgeEvent::TerminalsUpdated {
                    sessions,
                    active_id,
                    error,
                });
            }
            BridgeCommand::SendTerminalInput { id, line } => {
                let error = self
                    .terminals
                    .send_input(&id, &line)
                    .err()
                    .map(|err| err.to_string());
                let sessions = self.terminals.list();
                self.emit(BridgeEvent::TerminalsUpdated {
                    sessions,
                    active_id: Some(id),
                    error,
                });
            }
            BridgeCommand::RestartTerminal { id } => {
                let error = self.terminals.restart(&id).err().map(|err| err.to_string());
                let sessions = self.terminals.list();
                self.emit(BridgeEvent::TerminalsUpdated {
                    sessions,
                    active_id: Some(id),
                    error,
                });
            }
            BridgeCommand::ClearTerminal { id } => {
                let _ = self.terminals.clear(&id);
                let sessions = self.terminals.list();
                self.emit(BridgeEvent::TerminalsUpdated {
                    sessions,
                    active_id: Some(id),
                    error: None,
                });
            }
            BridgeCommand::CloseTerminal { id } => {
                let _ = self.terminals.close(&id);
                let sessions = self.terminals.list();
                self.emit(BridgeEvent::TerminalsUpdated {
                    sessions,
                    active_id: None,
                    error: None,
                });
            }
            BridgeCommand::ListTerminals => {
                let sessions = self.terminals.list();
                self.emit(BridgeEvent::TerminalsUpdated {
                    sessions,
                    active_id: None,
                    error: None,
                });
            }
            BridgeCommand::StartBackgroundTask {
                workspace,
                command,
                shell_id,
            } => {
                let error = self
                    .bg_tasks
                    .start_with_shell(&workspace, &command, shell_id.as_deref())
                    .err()
                    .map(|err| err.to_string());
                let tasks = self.bg_tasks.list();
                self.emit(BridgeEvent::BackgroundTasksUpdated { tasks, error });
            }
            BridgeCommand::ListBackgroundTasks => {
                let tasks = self.bg_tasks.list();
                self.emit(BridgeEvent::BackgroundTasksUpdated { tasks, error: None });
            }
            BridgeCommand::StopBackgroundTask { id } => {
                let _ = self.bg_tasks.stop(&id);
                let tasks = self.bg_tasks.list();
                self.emit(BridgeEvent::BackgroundTasksUpdated { tasks, error: None });
            }
            BridgeCommand::RemoveBackgroundTask { id } => {
                let _ = self.bg_tasks.remove(&id);
                let tasks = self.bg_tasks.list();
                self.emit(BridgeEvent::BackgroundTasksUpdated { tasks, error: None });
            }
            BridgeCommand::SearchTranscripts { query, revision } => {
                let events = self.events.clone();
                let store = self.store.clone();
                tokio::task::spawn_blocking(move || {
                    let hits = store.search(&query, 12).unwrap_or_default();
                    let _ = events.send(BridgeEvent::TranscriptSearchResults { revision, hits });
                });
            }
            BridgeCommand::LoadStorageStats => {
                if let Ok(stats) =
                    store_call(self.store.clone(), |store| store.storage_stats()).await
                {
                    self.emit(BridgeEvent::StorageStatsLoaded { stats });
                }
            }
            BridgeCommand::ClearArchivedSessions => {
                match store_call(self.store.clone(), |store| store.clear_archived_sessions()).await
                {
                    Ok(removed) => {
                        self.emit(BridgeEvent::ArchivedSessionsCleared { removed });
                        self.load_sessions().await;
                        if let Ok(stats) =
                            store_call(self.store.clone(), |store| store.storage_stats()).await
                        {
                            self.emit(BridgeEvent::StorageStatsLoaded { stats });
                        }
                    }
                    Err(err) => self.report(None, err.to_string()),
                }
            }
            BridgeCommand::LoadWorkerTranscript { session_id } => {
                let id = session_id.clone();
                let outcome = store_call(self.store.clone(), move |store| {
                    let meta = store.load_meta(&id)?;
                    let records = store.load_records(&id)?;
                    Ok((meta, records))
                })
                .await;
                if let Ok((Some(meta), records)) = outcome {
                    self.emit(BridgeEvent::WorkerTranscriptLoaded { meta, records });
                }
            }
            BridgeCommand::LoadProjectContext { workspace } => {
                let dir = workspace.clone();
                let snap = tokio::task::spawn_blocking(move || discover_project_context(&dir))
                    .await
                    .unwrap_or_default();
                self.emit(BridgeEvent::ProjectContextLoaded {
                    workspace,
                    instructions: snap.instructions,
                    memory: snap.memory,
                    modes: snap.modes,
                });
            }
            BridgeCommand::OpenProjectInstruction { workspace, path } => {
                let target = tokio::task::spawn_blocking(move || {
                    let root = WorkspaceRoot::new(&workspace).ok()?;
                    let loaded = ProjectInstructions::load(&root);
                    loaded
                        .entries()
                        .iter()
                        .find(|entry| entry.display == path)
                        .map(|entry| entry.path.clone())
                })
                .await
                .ok()
                .flatten();
                if let Some(target) = target {
                    self.open_in_editor(target, None).await;
                } else {
                    self.report(None, "The instruction file is no longer in this workspace.");
                }
            }
            BridgeCommand::SaveProjectMemory { workspace, content } => {
                let dir = workspace.clone();
                let outcome = tokio::task::spawn_blocking(move || {
                    let root = WorkspaceRoot::new(&dir)?;
                    save_project_memory(&root, &content)?;
                    Ok::<_, CoreError>(())
                })
                .await;
                let (ok, message) = match outcome {
                    Ok(Ok(())) => (true, ".quench/MEMORY.md".to_string()),
                    Ok(Err(err)) => (false, err.to_string()),
                    Err(err) => (false, err.to_string()),
                };
                self.emit(BridgeEvent::ProjectMemorySaved { ok, message });
                let dir2 = workspace.clone();
                let snap = tokio::task::spawn_blocking(move || discover_project_context(&dir2))
                    .await
                    .unwrap_or_default();
                self.emit(BridgeEvent::ProjectContextLoaded {
                    workspace,
                    instructions: snap.instructions,
                    memory: snap.memory,
                    modes: snap.modes,
                });
            }
            BridgeCommand::SaveWorkspaceMode { workspace, mode } => {
                let dir = workspace.clone();
                let mode_id = mode.id.clone();
                let outcome = tokio::task::spawn_blocking(move || {
                    let root = WorkspaceRoot::new(&dir)?;
                    save_workspace_mode(&root, &mode)?;
                    Ok::<_, CoreError>(())
                })
                .await;
                let (ok, message) = match outcome {
                    Ok(Ok(())) => (true, format!("Saved mode `{mode_id}`")),
                    Ok(Err(err)) => (false, err.to_string()),
                    Err(err) => (false, err.to_string()),
                };
                self.emit(BridgeEvent::WorkspaceModeSaved { ok, message });
                let dir2 = workspace.clone();
                let snap = tokio::task::spawn_blocking(move || discover_project_context(&dir2))
                    .await
                    .unwrap_or_default();
                self.emit(BridgeEvent::ProjectContextLoaded {
                    workspace,
                    instructions: snap.instructions,
                    memory: snap.memory,
                    modes: snap.modes,
                });
            }
            BridgeCommand::DeleteWorkspaceMode { workspace, id } => {
                let dir = workspace.clone();
                let id_copy = id.clone();
                let outcome = tokio::task::spawn_blocking(move || {
                    let root = WorkspaceRoot::new(&dir)?;
                    delete_workspace_mode(&root, &id_copy)?;
                    Ok::<_, CoreError>(())
                })
                .await;
                let (ok, message) = match outcome {
                    Ok(Ok(())) => (true, format!("Deleted mode `{id}`")),
                    Ok(Err(err)) => (false, err.to_string()),
                    Err(err) => (false, err.to_string()),
                };
                self.emit(BridgeEvent::WorkspaceModeSaved { ok, message });
                let dir2 = workspace.clone();
                let snap = tokio::task::spawn_blocking(move || discover_project_context(&dir2))
                    .await
                    .unwrap_or_default();
                self.emit(BridgeEvent::ProjectContextLoaded {
                    workspace,
                    instructions: snap.instructions,
                    memory: snap.memory,
                    modes: snap.modes,
                });
            }
            BridgeCommand::SelectCustomMode {
                session_id,
                workspace,
                expected_revision,
                mode,
            } => {
                self.change_session_execution(
                    session_id,
                    workspace,
                    expected_revision,
                    None,
                    Some(mode),
                )
                .await
            }
            BridgeCommand::SyncPush {
                settings,
                path,
                passphrase,
            } => {
                let target = path.clone();
                let outcome = tokio::task::spawn_blocking(move || {
                    sync_push_file(&settings, &target, &passphrase)
                })
                .await;
                let (ok, message) = match outcome {
                    Ok(Ok(())) => (
                        true,
                        format!("Encrypted sync written to {}", path.display()),
                    ),
                    Ok(Err(err)) => (false, err.to_string()),
                    Err(err) => (false, err.to_string()),
                };
                self.emit(BridgeEvent::SyncFinished { ok, message });
            }
            BridgeCommand::SyncPull { path, passphrase } => {
                let src = path.clone();
                let outcome =
                    tokio::task::spawn_blocking(move || sync_pull_file(&src, &passphrase)).await;
                match outcome {
                    Ok(Ok(restored)) => {
                        self.save_settings(restored).await;
                        self.emit(BridgeEvent::SyncFinished {
                            ok: true,
                            message: format!("Restored settings from {}", path.display()),
                        });
                    }
                    Ok(Err(err)) => self.emit(BridgeEvent::SyncFinished {
                        ok: false,
                        message: err.to_string(),
                    }),
                    Err(err) => self.emit(BridgeEvent::SyncFinished {
                        ok: false,
                        message: err.to_string(),
                    }),
                }
            }
            BridgeCommand::LoadScheduledTasks => self.load_scheduled_tasks().await,
            BridgeCommand::UpsertScheduledTask { task } => {
                if let Some(store) = self.scheduled_store.clone() {
                    match tokio::task::spawn_blocking(move || store.upsert_task(task)).await {
                        Ok(Ok(_)) => self.load_scheduled_tasks().await,
                        Ok(Err(err)) => self.report(None, err.to_string()),
                        Err(err) => self.report(None, err.to_string()),
                    }
                }
            }
            BridgeCommand::DeleteScheduledTask { id } => {
                if let Some(store) = self.scheduled_store.clone() {
                    match tokio::task::spawn_blocking(move || store.delete_task(&id)).await {
                        Ok(Ok(_)) => self.load_scheduled_tasks().await,
                        Ok(Err(err)) => self.report(None, err.to_string()),
                        Err(err) => self.report(None, err.to_string()),
                    }
                }
            }
            BridgeCommand::RunScheduledTaskNow { id } => {
                let task = self
                    .scheduled_store
                    .as_ref()
                    .and_then(|s| s.load_tasks().ok())
                    .and_then(|list| list.into_iter().find(|t| t.id == id));
                if let Some(task) = task {
                    self.trigger_scheduled_task(task).await;
                }
            }
            BridgeCommand::StartWebUi { port, allow_lan } => {
                let prev_devices = self
                    .webui
                    .take()
                    .map(|prev| {
                        let devices = prev.export_devices();
                        prev.stop();
                        devices
                    })
                    .unwrap_or_default();
                if let Ok(mut guard) = self.webui_hub.lock() {
                    *guard = None;
                }
                let p = if port == 0 { 17890 } else { port };
                let host = if allow_lan { "0.0.0.0" } else { "127.0.0.1" };
                let bind = format!("{host}:{p}");
                match WebUiServer::start_with_options(
                    &bind,
                    allow_lan,
                    self.store.clone(),
                    self.webui_chat_tx.clone(),
                )
                .await
                {
                    Ok(server) => {
                        if !prev_devices.is_empty() {
                            server.restore_devices(prev_devices);
                        }
                        server.set_password_hash(self.model_settings.webui_password_hash.clone());
                        if let Ok(mut guard) = self.webui_hub.lock() {
                            *guard = Some(server.event_hub());
                        }
                        let status = server.status();
                        self.webui = Some(server);
                        self.sync_webui_catalog();
                        self.emit(BridgeEvent::WebUiStatusChanged {
                            status: Some(status),
                            error: None,
                        });
                    }
                    Err(err) => {
                        self.emit(BridgeEvent::WebUiStatusChanged {
                            status: None,
                            error: Some(err.to_string()),
                        });
                    }
                }
            }
            BridgeCommand::StopWebUi => {
                if let Ok(mut guard) = self.webui_hub.lock() {
                    *guard = None;
                }
                if let Some(server) = self.webui.take() {
                    server.stop();
                }
                self.emit(BridgeEvent::WebUiStatusChanged {
                    status: None,
                    error: None,
                });
            }
            BridgeCommand::RotateWebUiCode => {
                if let Some(server) = &self.webui {
                    server.rotate_pairing_code();
                    self.emit(BridgeEvent::WebUiStatusChanged {
                        status: Some(server.status()),
                        error: None,
                    });
                }
            }
            BridgeCommand::SetWebUiDeviceApprove {
                device_id,
                can_approve,
            } => {
                if let Some(server) = &self.webui {
                    server.set_device_can_approve(&device_id, can_approve);
                    self.emit(BridgeEvent::WebUiStatusChanged {
                        status: Some(server.status()),
                        error: None,
                    });
                }
            }
            BridgeCommand::RevokeWebUiDevice { device_id } => {
                if let Some(server) = &self.webui {
                    server.revoke_device(&device_id);
                    self.emit(BridgeEvent::WebUiStatusChanged {
                        status: Some(server.status()),
                        error: None,
                    });
                }
            }
            BridgeCommand::SetWebUiPassword { password } => {
                let hash_result = match password {
                    Some(raw) => quench_core::hash_webui_password(&raw).map(Some),
                    None => Ok(None),
                };
                match hash_result {
                    Ok(hash) => {
                        self.model_settings.webui_password_hash = hash.clone();
                        if let Some(server) = &self.webui {
                            server.set_password_hash(hash);
                        }
                        let to_save = self.model_settings.clone();
                        let saved = tokio::task::spawn_blocking(move || {
                            let s = FileSettingsStore::default_location()?;
                            s.save_settings(&to_save)
                        })
                        .await;
                        match saved {
                            Ok(Ok(())) => {
                                self.emit(BridgeEvent::SettingsSaved {
                                    settings: self.model_settings.clone(),
                                });
                            }
                            Ok(Err(err)) => {
                                self.emit(BridgeEvent::WebUiStatusChanged {
                                    status: self.webui.as_ref().map(WebUiServer::status),
                                    error: Some(err.to_string()),
                                });
                                return ControlFlow::Continue;
                            }
                            Err(err) => {
                                self.emit(BridgeEvent::WebUiStatusChanged {
                                    status: self.webui.as_ref().map(WebUiServer::status),
                                    error: Some(err.to_string()),
                                });
                                return ControlFlow::Continue;
                            }
                        }
                        self.emit(BridgeEvent::WebUiStatusChanged {
                            status: self.webui.as_ref().map(WebUiServer::status),
                            error: None,
                        });
                    }
                    Err(err) => {
                        self.emit(BridgeEvent::WebUiStatusChanged {
                            status: self.webui.as_ref().map(WebUiServer::status),
                            error: Some(err.to_string()),
                        });
                    }
                }
            }
            BridgeCommand::ProbeRemoteHost { host } => {
                let events = self.events.clone();
                tokio::spawn(async move {
                    let result = probe_remote_host(&host).await;
                    let _ = events.send(BridgeEvent::RemoteHostProbed { result });
                });
            }
            BridgeCommand::GenerateImage {
                session_id,
                workspace,
                prompt,
                size,
            } => {
                let settings = settings_call(self.settings_store.clone(), |store| {
                    Ok(store.load_settings()?.unwrap_or_default())
                })
                .await
                .unwrap_or_default();
                let profile = settings
                    .image_gen
                    .profile_id
                    .as_deref()
                    .and_then(|pid| settings.profiles.iter().find(|p| p.id == pid))
                    .or_else(|| settings.active_profile())
                    .cloned()
                    .unwrap_or_else(|| media_connection_from_base(&self.base));
                let proxy = settings.proxy.clone();
                let mut img_cfg = settings.image_gen.clone();
                if !size.trim().is_empty() {
                    img_cfg.size = size;
                }
                let events = self.events.clone();
                tokio::spawn(async move {
                    let outcome = match WorkspaceRoot::new(&workspace) {
                        Ok(root) => {
                            quench_core::generate_image_with_config(
                                &profile,
                                Some(&proxy),
                                &root,
                                &prompt,
                                &img_cfg,
                            )
                            .await
                        }
                        Err(err) => Err(CoreError::Config(err.to_string())),
                    };
                    match outcome {
                        Ok(image) => {
                            let _ = events.send(BridgeEvent::ImageGenerated {
                                session_id,
                                image: Some(image),
                                error: None,
                            });
                        }
                        Err(err) => {
                            let _ = events.send(BridgeEvent::ImageGenerated {
                                session_id,
                                image: None,
                                error: Some(err.to_string()),
                            });
                        }
                    }
                });
            }
            BridgeCommand::TranscribeAudioFile { path, session_id } => {
                if self.voice_recorder.is_some()
                    || self.voice_job.as_ref().is_some_and(|j| !j.is_finished())
                    || self
                        .voice_deploy_job
                        .as_ref()
                        .is_some_and(|j| !j.is_finished())
                {
                    self.emit(BridgeEvent::AudioTranscribed {
                        session_id,
                        text: None,
                        error: Some("Voice operation already active".into()),
                    });
                    return ControlFlow::Continue;
                }
                let settings = match settings_call(self.settings_store.clone(), |store| {
                    Ok(store.load_settings()?.unwrap_or_default())
                })
                .await
                {
                    Ok(settings) => settings,
                    Err(_) => {
                        self.emit(BridgeEvent::AudioTranscribed {
                            session_id,
                            text: None,
                            error: Some("Cannot load voice settings".into()),
                        });
                        return ControlFlow::Continue;
                    }
                };
                let profile = match voice_transcription_profile(&settings) {
                    Ok(profile) => profile
                        .cloned()
                        .unwrap_or_else(|| media_connection_from_base(&self.base)),
                    Err(error) => {
                        self.emit(BridgeEvent::AudioTranscribed {
                            session_id,
                            text: None,
                            error: Some(error),
                        });
                        return ControlFlow::Continue;
                    }
                };
                self.emit(BridgeEvent::VoiceTranscriptionState(true));
                let events = self.events.clone();
                self.voice_job = Some(tokio::spawn(async move {
                    use tokio::io::AsyncReadExt as _;
                    let result = async {
                        let ext = path
                            .extension()
                            .and_then(|s| s.to_str())
                            .unwrap_or_default()
                            .to_ascii_lowercase();
                        if !matches!(
                            ext.as_str(),
                            "wav" | "mp3" | "m4a" | "mp4" | "webm" | "ogg" | "flac"
                        ) {
                            return Err("Select a supported audio file".to_owned());
                        }
                        let mut file = tokio::fs::File::open(&path)
                            .await
                            .map_err(|_| "Cannot read selected audio file".to_owned())?
                            .take(25 * 1024 * 1024 + 1);
                        let mut bytes = Vec::new();
                        file.read_to_end(&mut bytes)
                            .await
                            .map_err(|_| "Cannot read selected audio file".to_owned())?;
                        quench_core::transcribe_audio_with_config(
                            &profile,
                            Some(&settings.proxy),
                            bytes,
                            &format!("audio.{ext}"),
                            &settings.voice,
                        )
                        .await
                        .map_err(|e| e.to_string())
                    }
                    .await;
                    let (text, error) = match result {
                        Ok(s) if !s.trim().is_empty() => (Some(s), None),
                        Ok(_) => (None, Some("No speech recognized".into())),
                        Err(e) => (None, Some(e)),
                    };
                    let _ = events.send(BridgeEvent::AudioTranscribed {
                        session_id,
                        text,
                        error,
                    });
                    let _ = events.send(BridgeEvent::VoiceTranscriptionState(false));
                }));
            }
            BridgeCommand::OpenGenerativePreview {
                owner,
                lang,
                snippet,
            } => {
                if self.webui.is_none()
                    && self.preview_server.is_none()
                    && let Ok(srv) = WebUiServer::start(
                        "127.0.0.1:0",
                        self.store.clone(),
                        self.webui_chat_tx.clone(),
                    )
                    .await
                {
                    self.preview_server = Some(srv);
                }
                self.preview_seq = self.preview_seq.wrapping_add(1);
                let id = format!("g{}", self.preview_seq);
                let html = build_generative_preview_html(&lang, &snippet);
                let url = self
                    .webui
                    .as_ref()
                    .or(self.preview_server.as_ref())
                    .map(|srv| srv.register_preview_html(&id, html));
                if let Some(url) = url {
                    self.emit(BridgeEvent::BrowserScoped {
                        owner: owner.clone(),
                        epoch: self.browser_epoch,
                        event: Box::new(BridgeEvent::GenerativePreviewReady { url }),
                    });
                }
            }
            BridgeCommand::GuardUpdateExit { .. } => {
                unreachable!("handled by command-loop barrier")
            }
            BridgeCommand::RevealUpdatePackage { package } => {
                let events = self.events.clone();
                tokio::task::spawn_blocking(move || {
                    if let Err(e) = quench_core::updates::reveal_downloaded_update(&package) {
                        let _ = events.send(BridgeEvent::UpdateRevealFailed {
                            path: package.file_path,
                            message: e.to_string(),
                        });
                    }
                });
            }
            BridgeCommand::InitializeUpdateCache { primary } => {
                let events = self.events.clone();
                tokio::task::spawn_blocking(move || {
                    #[cfg(not(windows))]
                    use quench_core::updates::confirm_installed_update as confirm;
                    #[cfg(windows)]
                    use quench_core::updates::confirm_installed_update_after_relaunch as confirm;
                    if primary && let Ok(exe) = std::env::current_exe() {
                        for dir in quench_core::paths::update_cache_dirs_for_cleanup() {
                            if let Err(error) = confirm(&dir, env!("CARGO_PKG_VERSION"), &exe) {
                                tracing::debug!(
                                    %error,
                                    dir = %dir.display(),
                                    "could not confirm installed update"
                                );
                            }
                        }
                    }
                    let _ = events.send(BridgeEvent::UpdateInstallCapability {
                        supported: quench_core::updates::supports_silent_in_place(),
                    });
                });
            }
            BridgeCommand::InspectUpdateCache { asset, generation } => {
                let store = self.settings_store.clone();
                let events = self.events.clone();
                tokio::spawn(async move {
                    let cached = async {
                        let proxy = load_update_proxy(store).await?;
                        let cache = quench_core::paths::update_cache_dir()?;
                        quench_core::updates::inspect_cached_release(&asset, &cache, Some(&proxy))
                            .await
                    }
                    .await;
                    if let Err(error) = &cached {
                        tracing::debug!(%error,"could not verify cached update");
                    }
                    let _ = events.send(BridgeEvent::UpdateCacheInspected {
                        asset,
                        generation,
                        cached: cached.ok(),
                    });
                });
            }
            BridgeCommand::CheckForUpdates => {
                let store = self.settings_store.clone();
                let events = self.events.clone();
                tokio::spawn(async move {
                    let result = async {
                        let proxy = load_update_proxy(store).await?;
                        check_latest_release(
                            DEFAULT_RELEASE_REPO,
                            env!("CARGO_PKG_VERSION"),
                            Some(&proxy),
                        )
                        .await
                    }
                    .await;
                    match result {
                        Ok(release) => {
                            let _ = events.send(BridgeEvent::UpdateCheckFinished {
                                release: Some(release),
                                error: None,
                            });
                        }
                        Err(err) => {
                            let _ = events.send(BridgeEvent::UpdateCheckFinished {
                                release: None,
                                error: Some(err.to_string()),
                            });
                        }
                    }
                });
            }
            BridgeCommand::SendDesktopNotification { title, body } => {
                tokio::spawn(async move {
                    crate::notify::send_desktop_notification(&title, &body).await;
                });
            }
            BridgeCommand::LoadTurnSnapshots { session_id } => {
                let sid = session_id.clone();
                let snap_dir = self.store.snapshots_dir();
                let snapshots = tokio::task::spawn_blocking(move || {
                    let store = match snap_dir {
                        Some(dir) => Ok(SnapshotStore::open(dir)),
                        None => SnapshotStore::default_location(),
                    };
                    store.and_then(|store| store.load(&sid)).unwrap_or_default()
                })
                .await
                .unwrap_or_default();
                self.emit(BridgeEvent::TurnSnapshotsLoaded {
                    session_id,
                    snapshots,
                });
            }
            BridgeCommand::LoadAcpStatus { session_id } => {
                let sid = session_id.clone();
                let store = self.store.clone();
                let acp_root = self.store.acp_data_root();
                let base = self.base.clone();
                let settings = self.model_settings.clone();
                let (report, overview) = tokio::task::spawn_blocking(move || {
                    let meta = match store.load_meta(&sid) {
                        Ok(Some(meta)) => meta,
                        Ok(None) => {
                            return (
                                "Could not load ACP status: session metadata is missing.".into(),
                                None,
                            );
                        }
                        Err(e) => return (format!("Could not load ACP status: {e}"), None),
                    };
                    if meta
                        .model_selection
                        .as_ref()
                        .is_some_and(|s| !s.available(&settings))
                    {
                        return (
                            "Could not load ACP status: the saved provider or model is unavailable."
                                .into(),
                            None,
                        );
                    }
                    let config = Self::config_for_session(&base, &settings, &meta);
                    let mut acp_cfg = config.acp.clone();
                    acp_cfg.model_context_limit = config.effective_context_window_tokens() as usize;
                    let system_prompt = config.full_system_prompt();
                    let records = match store.load_records(&sid) {
                        Ok(records) => records,
                        Err(e) => return (format!("Could not load ACP status: {e}"), None),
                    };
                    let conversation = quench_core::rebuild_conversation(&system_prompt, &records);
                    let cores = quench_core::acp::quench_messages_to_core(conversation.messages());
                    let acp_store = acp_root
                        .and_then(|root| quench_core::acp::AcpStore::open(root).ok())
                        .or_else(|| {
                            quench_core::data_root()
                                .ok()
                                .and_then(|root| quench_core::acp::AcpStore::open(root).ok())
                        });
                    let mut env = acp_store
                        .and_then(|s| s.load(&sid).ok())
                        .unwrap_or_default();
                    quench_core::acp::assign_refs(
                        &cores,
                        &mut env.state,
                        |m| {
                            quench_core::acp::is_rendered_summary_message(m)
                                || quench_core::acp::is_retrieved_message_id(&m.id)
                        },
                        |_| false,
                    );
                    let pruned = quench_core::acp::prune(&cores, &env.state);
                    let token_count: usize = pruned
                        .iter()
                        .map(quench_core::acp::count_message_tokens)
                        .sum();
                    let report = quench_core::acp::build_status_report(
                        &env.state,
                        &pruned,
                        token_count,
                        &acp_cfg,
                        quench_core::acp::StatusScope::Overview,
                        20,
                    );
                    let overview = quench_core::acp::build_status_overview(
                        &env.state,
                        &pruned,
                        token_count,
                        &acp_cfg,
                    );
                    (report, Some(overview))
                })
                .await
                .unwrap_or_else(|e| (format!("Failed to load ACP status: {e}"), None));
                self.emit(BridgeEvent::AcpStatusLoaded {
                    session_id,
                    report,
                    overview,
                });
            }
            BridgeCommand::RollbackTurnSnapshot {
                session_id,
                workspace,
                turn_id,
                file_path,
            } => {
                let sid = session_id.clone();
                let ws = workspace.clone();
                let snap_dir = self.store.snapshots_dir();
                let result = tokio::task::spawn_blocking(move || {
                    let store = match snap_dir {
                        Some(dir) => SnapshotStore::open(dir),
                        None => SnapshotStore::default_location()?,
                    };
                    let root = WorkspaceRoot::new(&ws)?;
                    let outcome = match file_path {
                        Some(path) => store.rollback_file(&root, &sid, turn_id, &path)?,
                        None => store.rollback_turn(&root, &sid, turn_id)?,
                    };
                    let refreshed = store.load(&sid).unwrap_or_default();
                    Ok::<_, CoreError>((outcome, refreshed))
                })
                .await;
                match result {
                    Ok(Ok((outcome, snapshots))) => {
                        self.emit(BridgeEvent::TurnSnapshotsLoaded {
                            session_id: session_id.clone(),
                            snapshots,
                        });
                        self.emit(BridgeEvent::TurnSnapshotRolledBack {
                            session_id,
                            outcome: Some(outcome),
                            error: None,
                        });
                        // Refresh working-tree status & file list so all tabs stay consistent.
                        let dir = workspace.clone();
                        let summary = tokio::task::spawn_blocking(move || {
                            worktree::workspace_git_status(&dir).ok()
                        })
                        .await
                        .unwrap_or(None);
                        self.emit(BridgeEvent::WorkspaceGitStatusLoaded {
                            workspace: workspace.clone(),
                            summary,
                        });
                        let dir2 = workspace.clone();
                        let files = tokio::task::spawn_blocking(move || {
                            quench_core::list_workspace_files(&dir2, "", 400)
                        })
                        .await
                        .unwrap_or_default();
                        self.emit(BridgeEvent::WorkspaceTreeLoaded { workspace, files });
                    }
                    Ok(Err(err)) => {
                        self.emit(BridgeEvent::TurnSnapshotRolledBack {
                            session_id,
                            outcome: None,
                            error: Some(err.to_string()),
                        });
                    }
                    Err(err) => {
                        self.emit(BridgeEvent::TurnSnapshotRolledBack {
                            session_id,
                            outcome: None,
                            error: Some(err.to_string()),
                        });
                    }
                }
            }
            BridgeCommand::CreateWorkspaceEntry {
                workspace,
                rel_path,
                is_dir,
            } => {
                let dir = workspace.clone();
                let res = tokio::task::spawn_blocking(move || {
                    workspace_fs::create_entry(&dir, &rel_path, is_dir)
                })
                .await;
                let (ok, message) = match res {
                    Ok(Ok(path)) => (
                        true,
                        format!(
                            "Created {} `{path}`",
                            if is_dir { "folder" } else { "file" }
                        ),
                    ),
                    Ok(Err(err)) => (false, err.to_string()),
                    Err(err) => (false, err.to_string()),
                };
                self.emit(BridgeEvent::WorkspaceFileMutated {
                    workspace: workspace.clone(),
                    ok,
                    message,
                });
                if ok {
                    let dir2 = workspace.clone();
                    let files = tokio::task::spawn_blocking(move || {
                        quench_core::list_workspace_files(&dir2, "", 400)
                    })
                    .await
                    .unwrap_or_default();
                    self.emit(BridgeEvent::WorkspaceTreeLoaded { workspace, files });
                }
            }
            BridgeCommand::RenameWorkspaceEntry {
                workspace,
                from,
                to,
            } => {
                let dir = workspace.clone();
                let res = tokio::task::spawn_blocking(move || {
                    workspace_fs::rename_entry(&dir, &from, &to)
                })
                .await;
                let (ok, message) = match res {
                    Ok(Ok(path)) => (true, format!("Renamed to `{path}`")),
                    Ok(Err(err)) => (false, err.to_string()),
                    Err(err) => (false, err.to_string()),
                };
                self.emit(BridgeEvent::WorkspaceFileMutated {
                    workspace: workspace.clone(),
                    ok,
                    message,
                });
                if ok {
                    let dir2 = workspace.clone();
                    let files = tokio::task::spawn_blocking(move || {
                        quench_core::list_workspace_files(&dir2, "", 400)
                    })
                    .await
                    .unwrap_or_default();
                    self.emit(BridgeEvent::WorkspaceTreeLoaded { workspace, files });
                }
            }
            BridgeCommand::RevealInExplorer {
                workspace,
                rel_path,
            } => {
                let dir = workspace.clone();
                let res = tokio::task::spawn_blocking(move || {
                    workspace_fs::reveal_in_file_manager(&dir, &rel_path)
                })
                .await;
                if let Ok(Err(err)) = res {
                    self.emit(BridgeEvent::WorkspaceFileMutated {
                        workspace,
                        ok: false,
                        message: err.to_string(),
                    });
                }
            }
            BridgeCommand::OpenWithDefaultApp {
                workspace,
                rel_path,
            } => {
                let dir = workspace.clone();
                let res = tokio::task::spawn_blocking(move || {
                    workspace_fs::open_with_default_app(&dir, &rel_path)
                })
                .await;
                if let Ok(Err(err)) = res {
                    self.emit(BridgeEvent::WorkspaceFileMutated {
                        workspace,
                        ok: false,
                        message: err.to_string(),
                    });
                }
            }
            BridgeCommand::OpenWithAppPicker {
                workspace,
                rel_path,
            } => {
                let dir = workspace.clone();
                let res = tokio::task::spawn_blocking(move || {
                    workspace_fs::open_with_app_picker(&dir, &rel_path)
                })
                .await;
                if let Ok(Err(err)) = res {
                    self.emit(BridgeEvent::WorkspaceFileMutated {
                        workspace,
                        ok: false,
                        message: err.to_string(),
                    });
                }
            }
            BridgeCommand::PreviewWorkspaceFileInBrowser {
                owner,
                workspace,
                rel_path,
            } => {
                let dir = workspace.clone();
                let rel = rel_path.clone();
                let resolved = tokio::task::spawn_blocking(move || {
                    workspace_fs::resolve_workspace_file_url(&dir, &rel)
                })
                .await;
                match resolved {
                    Ok(Ok(url)) => {
                        // Open workspace HTML/SVG files directly via `file:///` without spinning
                        // up a local HTTP server, preserving relative CSS/JS/image paths on disk.
                        self.emit(BridgeEvent::BrowserScoped {
                            owner: owner.clone(),
                            epoch: self.browser_epoch,
                            event: Box::new(BridgeEvent::GenerativePreviewReady { url }),
                        });
                    }
                    Ok(Err(err)) => {
                        self.emit(BridgeEvent::WorkspaceFileMutated {
                            workspace,
                            ok: false,
                            message: err.to_string(),
                        });
                    }
                    Err(err) => {
                        self.emit(BridgeEvent::WorkspaceFileMutated {
                            workspace,
                            ok: false,
                            message: err.to_string(),
                        });
                    }
                }
            }
            BridgeCommand::OpenInTerminal {
                workspace,
                rel_path,
            } => {
                let dir = workspace.clone();
                let res = tokio::task::spawn_blocking(move || {
                    workspace_fs::open_in_terminal(&dir, rel_path.as_deref())
                })
                .await;
                if let Ok(Err(err)) = res {
                    self.emit(BridgeEvent::WorkspaceFileMutated {
                        workspace,
                        ok: false,
                        message: err.to_string(),
                    });
                }
            }
            BridgeCommand::MergeWorktree {
                session_id,
                options,
            } => self.merge_worktree(session_id, options).await,
            BridgeCommand::DownloadAndInstallUpdate { asset } => {
                let store = self.settings_store.clone();
                let events = self.events.clone();
                tokio::spawn(async move {
                    let cancel = CancellationToken::new();
                    let outcome: Result<BridgeEvent, String> = async {
                        let proxy = load_update_proxy(store).await.map_err(|e| e.to_string())?;
                        let cache_dir = quench_core::paths::update_cache_dir()
                            .map_err(|err| err.to_string())?;
                        let last_progress = Mutex::new(None::<std::time::Instant>);
                        let downloaded = download_and_verify_release_with_progress(
                            &asset,
                            &cache_dir,
                            Some(&proxy),
                            &cancel,
                            |received, total| {
                                // Throttle per-chunk events before they reach the unbounded UI queue.
                                let Ok(mut last) = last_progress.lock() else {
                                    return;
                                };
                                let now = std::time::Instant::now();
                                if (total != 0 && received == total)
                                    || last.is_none_or(|t| {
                                        now.duration_since(t) >= Duration::from_millis(200)
                                    })
                                {
                                    *last = Some(now);
                                    let _ = events.send(BridgeEvent::UpdateDownloadProgress {
                                        received,
                                        total,
                                    });
                                }
                            },
                        )
                        .await
                        .map_err(|err| err.to_string())?;
                        Ok(BridgeEvent::UpdateInstallerReady {
                            asset,
                            package: downloaded,
                        })
                    }
                    .await;
                    let _ = events.send(outcome.unwrap_or_else(|message| {
                        BridgeEvent::UpdateDownloadFinished { ok: false, message }
                    }));
                });
            }
            BridgeCommand::LoadProjects => {
                let pstore = self.project_store();
                let projects = tokio::task::spawn_blocking(move || {
                    pstore
                        .or_else(|| ProjectStore::default_location().ok())
                        .and_then(|s| s.load_all().ok())
                        .unwrap_or_default()
                })
                .await
                .unwrap_or_default();
                self.sync.last_projects_sig = Some(projects_sync_signature(&projects));
                if let Some(ps) = self.project_store() {
                    self.sync.projects_stamp = quench_core::projects::file_stamp(ps.path());
                }
                self.emit(BridgeEvent::ProjectsLoaded {
                    projects,
                    feedback: None,
                });
            }
            BridgeCommand::UpsertProject { record } => {
                let name = record.name.clone();
                let path = record.path.clone();
                let pstore = self.project_store();
                let res = tokio::task::spawn_blocking(move || {
                    let store = match pstore {
                        Some(s) => s,
                        None => ProjectStore::default_location()?,
                    };
                    store.upsert(record)
                })
                .await;
                match res {
                    Ok(Ok(projects)) => {
                        self.add_grace_workspace(&path);
                        self.sync_projects_stamp_and_sig(&projects);
                        self.emit(BridgeEvent::ProjectsLoaded {
                            projects,
                            feedback: Some((true, format!("Saved project `{name}`"))),
                        });
                    }
                    Ok(Err(err)) => self.emit(BridgeEvent::ProjectsLoaded {
                        projects: Vec::new(),
                        feedback: Some((false, err.to_string())),
                    }),
                    Err(err) => self.emit(BridgeEvent::ProjectsLoaded {
                        projects: Vec::new(),
                        feedback: Some((false, err.to_string())),
                    }),
                }
            }
            BridgeCommand::RegisterProjectFolder { path, request_id } => {
                let grace_path = path.clone();
                let pstore = self.project_store();
                let result = tokio::task::spawn_blocking(move || {
                    let store = match pstore {
                        Some(s) => s,
                        None => ProjectStore::default_location()?,
                    };
                    store.register_folder(&path)
                })
                .await;
                let event = match result {
                    Ok(Ok(projects)) => {
                        self.add_grace_workspace(&grace_path);
                        self.sync_projects_stamp_and_sig(&projects);
                        BridgeEvent::ProjectAddFinished {
                            request_id,
                            projects,
                            feedback: Some((true, "Project folder registered".into())),
                        }
                    }
                    failure => BridgeEvent::ProjectAddFinished {
                        request_id,
                        projects: Vec::new(),
                        feedback: Some((false, project_store_error(failure))),
                    },
                };
                self.emit(event);
            }
            BridgeCommand::RenameProject { id, name } => {
                let pstore = self.project_store();
                let result = tokio::task::spawn_blocking(move || {
                    let store = match pstore {
                        Some(s) => s,
                        None => ProjectStore::default_location()?,
                    };
                    store.rename(&id, &name)
                })
                .await;
                let event = match result {
                    Ok(Ok(projects)) => {
                        self.sync_projects_stamp_and_sig(&projects);
                        BridgeEvent::ProjectsLoaded {
                            projects,
                            feedback: Some((true, "Project renamed".into())),
                        }
                    }
                    failure => BridgeEvent::ProjectsLoaded {
                        projects: Vec::new(),
                        feedback: Some((false, project_store_error(failure))),
                    },
                };
                self.emit(event);
            }
            BridgeCommand::SetProjectFlags {
                id,
                archived,
                pinned,
            } => {
                let pstore = self.project_store();
                let result = tokio::task::spawn_blocking(move || {
                    let store = match pstore {
                        Some(s) => s,
                        None => ProjectStore::default_location()?,
                    };
                    store.set_flags(&id, archived, pinned)
                })
                .await;
                let event = match result {
                    Ok(Ok(projects)) => {
                        self.sync_projects_stamp_and_sig(&projects);
                        BridgeEvent::ProjectsLoaded {
                            projects,
                            feedback: Some((true, "Project updated".into())),
                        }
                    }
                    failure => BridgeEvent::ProjectsLoaded {
                        projects: Vec::new(),
                        feedback: Some((false, project_store_error(failure))),
                    },
                };
                self.emit(event);
            }
            BridgeCommand::DeleteProject { id } => {
                let id_copy = id.clone();
                let pstore = self.project_store();
                let res = tokio::task::spawn_blocking(move || {
                    let store = match pstore {
                        Some(s) => s,
                        None => ProjectStore::default_location()?,
                    };
                    store.delete(&id_copy)
                })
                .await;
                match res {
                    Ok(Ok(projects)) => {
                        self.sync_projects_stamp_and_sig(&projects);
                        self.emit(BridgeEvent::ProjectsLoaded {
                            projects,
                            feedback: Some((true, format!("Removed project `{id}`"))),
                        });
                    }
                    Ok(Err(err)) => self.emit(BridgeEvent::ProjectsLoaded {
                        projects: Vec::new(),
                        feedback: Some((false, err.to_string())),
                    }),
                    Err(err) => self.emit(BridgeEvent::ProjectsLoaded {
                        projects: Vec::new(),
                        feedback: Some((false, err.to_string())),
                    }),
                }
            }
            BridgeCommand::CloneProjectRepo {
                url,
                dest_dir,
                name,
                request_id,
            } => {
                let events = self.events.clone();
                let pstore = self.project_store();
                tokio::spawn(async move {
                    let cancel = CancellationToken::new();
                    match clone_git_repository(&url, &dest_dir, &cancel).await {
                        Ok(cloned) => {
                            let label = if name.trim().is_empty() {
                                cloned
                                    .file_name()
                                    .map(|s| s.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| "repo".to_string())
                            } else {
                                name.trim().to_string()
                            };
                            let slug = label
                                .to_ascii_lowercase()
                                .chars()
                                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                                .collect::<String>();
                            let mut rec = ProjectRecord::new(slug, label.clone(), cloned.clone());
                            rec.git_url = Some(url);
                            let saved = tokio::task::spawn_blocking(move || {
                                let store = match pstore {
                                    Some(s) => s,
                                    None => ProjectStore::default_location()?,
                                };
                                store.upsert(rec)
                            })
                            .await;
                            match saved {
                                Ok(Ok(projects)) => {
                                    let _ = events.send(BridgeEvent::ProjectAddFinished {
                                        request_id,
                                        projects,
                                        feedback: Some((
                                            true,
                                            format!("Cloned `{label}` -> {}", cloned.display()),
                                        )),
                                    });
                                }
                                Ok(Err(err)) => {
                                    let _ = events.send(BridgeEvent::ProjectAddFinished {
                                        request_id,
                                        projects: Vec::new(),
                                        feedback: Some((false, err.to_string())),
                                    });
                                }
                                Err(err) => {
                                    let _ = events.send(BridgeEvent::ProjectAddFinished {
                                        request_id,
                                        projects: Vec::new(),
                                        feedback: Some((false, err.to_string())),
                                    });
                                }
                            }
                        }
                        Err(err) => {
                            let _ = events.send(BridgeEvent::ProjectAddFinished {
                                request_id,
                                projects: Vec::new(),
                                feedback: Some((false, err.to_string())),
                            });
                        }
                    }
                });
            }
            BridgeCommand::DiscoverExternalSessions => {
                let sessions = tokio::task::spawn_blocking(|| discover_external_sessions(40))
                    .await
                    .unwrap_or_default();
                self.emit(BridgeEvent::ExternalSessionsDiscovered { sessions });
            }
            BridgeCommand::ExportSessionMarkdown {
                session_id,
                dest_path,
            } => {
                let store = self.store.clone();
                let res = tokio::task::spawn_blocking(move || {
                    let meta = store.load_meta(&session_id)?.ok_or_else(|| {
                        CoreError::Config(format!("session `{}` not found", session_id.as_str()))
                    })?;
                    let records = store.load_records(&session_id)?;
                    let md = export_session_markdown(&meta, &records);
                    std::fs::write(&dest_path, md).map_err(|e| {
                        CoreError::Config(format!(
                            "failed to export `{}`: {e}",
                            dest_path.display()
                        ))
                    })?;
                    Ok::<_, CoreError>(dest_path)
                })
                .await;
                let (ok, message) = match res {
                    Ok(Ok(path)) => (true, format!("Exported Markdown -> {}", path.display())),
                    Ok(Err(err)) => (false, err.to_string()),
                    Err(err) => (false, err.to_string()),
                };
                self.emit(BridgeEvent::SessionMarkdownExported { ok, message });
            }
            BridgeCommand::S3SyncPush {
                mut settings,
                passphrase,
            } => {
                let cfg = settings.s3_sync.clone();
                let proxy = settings.proxy.clone();
                let settings_store = self.settings_store.clone();
                let events = self.events.clone();
                tokio::spawn(async move {
                    match s3_sync_push(&cfg, &settings, &passphrase, Some(&proxy)).await {
                        Ok(digest) => {
                            settings.s3_sync.last_synced_sha256 = Some(digest.clone());
                            let saved = settings.clone();
                            let _ = settings_call(settings_store, move |store| {
                                store.save_settings(&saved)
                            })
                            .await;
                            let _ = events.send(BridgeEvent::S3SyncFinished {
                                ok: true,
                                message: format!(
                                    "S3 sync pushed (sha256 {}...)",
                                    &digest[..digest.len().min(12)]
                                ),
                                settings: Some(settings),
                            });
                        }
                        Err(err) => {
                            let _ = events.send(BridgeEvent::S3SyncFinished {
                                ok: false,
                                message: err.to_string(),
                                settings: None,
                            });
                        }
                    }
                });
            }
            BridgeCommand::S3SyncPull { config, passphrase } => {
                let settings_store = self.settings_store.clone();
                let proxy = settings_call(self.settings_store.clone(), |store| {
                    Ok(store.load_settings()?.unwrap_or_default().proxy)
                })
                .await
                .unwrap_or_default();
                let events = self.events.clone();
                tokio::spawn(async move {
                    match s3_sync_pull(&config, &passphrase, Some(&proxy)).await {
                        Ok((mut pulled, digest, conflict)) => {
                            pulled.s3_sync = config;
                            pulled.s3_sync.last_synced_sha256 = Some(digest.clone());
                            let saved = pulled.clone();
                            let _ = settings_call(settings_store, move |store| {
                                store.save_settings(&saved)
                            })
                            .await;
                            let note = if conflict { " (remote changed)" } else { "" };
                            let _ = events.send(BridgeEvent::S3SyncFinished {
                                ok: true,
                                message: format!(
                                    "S3 sync pulled{note} (sha256 {}...)",
                                    &digest[..digest.len().min(12)]
                                ),
                                settings: Some(pulled),
                            });
                        }
                        Err(err) => {
                            let _ = events.send(BridgeEvent::S3SyncFinished {
                                ok: false,
                                message: err.to_string(),
                                settings: None,
                            });
                        }
                    }
                });
            }
            BridgeCommand::RelocateDataDir { dest_dir } => {
                let res = tokio::task::spawn_blocking(move || {
                    let src = quench_core::paths::data_root()?;
                    relocate_data_directory(&src, &dest_dir)
                })
                .await;
                let (ok, message) = match res {
                    Ok(Ok(report)) => (
                        true,
                        format!(
                            "Copied {} files ({} bytes) -> {}",
                            report.files_copied,
                            report.bytes_copied,
                            report.destination.display()
                        ),
                    ),
                    Ok(Err(err)) => (false, err.to_string()),
                    Err(err) => (false, err.to_string()),
                };
                self.emit(BridgeEvent::DataDirRelocated { ok, message });
            }
            BridgeCommand::CompactSession { session_id } => {
                self.send_agent_command(session_id, UserCommand::CompactConversation)
                    .await;
            }
            BridgeCommand::UpdateSessionModes {
                session_id,
                workspace,
                expected_revision,
                agent_mode,
                permission_mode,
            } => {
                self.change_session_execution(
                    session_id,
                    workspace,
                    expected_revision,
                    Some((agent_mode, permission_mode)),
                    None,
                )
                .await
            }
            BridgeCommand::SearchFiles {
                workspace,
                query,
                revision,
            } => {
                let events = self.events.clone();
                tokio::task::spawn_blocking(move || {
                    let files = quench_core::find_file_paths(
                        &workspace,
                        &query,
                        crate::state::FILE_HIT_LIMIT,
                    )
                    .unwrap_or_default();
                    let _ = events.send(BridgeEvent::SearchResults {
                        workspace,
                        revision,
                        files,
                    });
                });
            }
            BridgeCommand::ListWorkspaceFiles { workspace, query } => {
                let ws = workspace.clone();
                let q = query.clone();
                let files = tokio::task::spawn_blocking(move || {
                    quench_core::list_workspace_files(&ws, &q, 12)
                })
                .await
                .unwrap_or_default();
                self.emit(BridgeEvent::WorkspaceFilesListed {
                    workspace,
                    query,
                    files,
                });
            }
            BridgeCommand::PreviewWorkspaceFile {
                owner,
                workspace,
                path,
                revision,
            } => {
                let ws = workspace.clone();
                let lookup = path.clone();
                let loaded = tokio::task::spawn_blocking(move || {
                    quench_core::read_workspace_preview(&ws, &lookup)
                })
                .await;
                let (preview, error) = match loaded {
                    Ok(Ok(preview)) => (Some(preview), None),
                    Ok(Err(failure)) => (None, Some(failure.to_string())),
                    Err(join) => (None, Some(join.to_string())),
                };
                self.emit(BridgeEvent::WorkspaceFilePreviewed {
                    owner,
                    workspace,
                    revision,
                    path,
                    preview,
                    error,
                });
            }
            BridgeCommand::AdoptOrphanWorktree {
                workspace,
                short_id,
            } => self.adopt_orphan_worktree(workspace, short_id).await,
            BridgeCommand::CleanOrphanWorktree {
                workspace,
                short_id,
                force,
            } => self.clean_orphan_worktree(workspace, short_id, force).await,
            BridgeCommand::Shutdown => return ControlFlow::Stop,
        }
        ControlFlow::Continue
    }

    async fn load_sessions(&mut self) {
        self.load_sessions_for(None).await;
    }

    async fn load_sessions_for(&mut self, startup: Option<Option<SessionId>>) {
        let store = self.store.clone();
        // Reuse the already-loaded settings snapshot instead of re-reading settings.json on startup.
        let days = self.model_settings.session_auto_archive_days;
        let running: std::collections::HashSet<_> = self.sessions.keys().cloned().collect();
        let now = now_epoch_ms();
        match store_call(store, move |store| {
            let mut sessions = store.list_sessions()?;
            if let Some(days) = days {
                for meta in &mut sessions {
                    // Viewing a chat does not advance its last-message timestamp.
                    // Startup maintenance must not archive it out from under restoration.
                    if startup.as_ref().and_then(Option::as_ref) != Some(&meta.id)
                        && eligible_for_auto_archive(meta, &running, now, days)
                    {
                        let mut archived = meta.clone();
                        archived.archived = true;
                        // Do not change the last-activity timestamp by doing maintenance.
                        store.save_meta(&archived)?;
                        *meta = archived;
                    }
                }
            }
            // Read metadata only; don't load every transcript or start a runtime. Keep
            // filesystem checks on the blocking worker, never on the render thread.
            let event = if let Some(preferred) = startup {
                let eligible = |m: &&SessionMeta| {
                    !m.archived && m.workspace.is_dir() && m.primary_workspace.is_dir()
                };
                let initial = preferred
                    .as_ref()
                    .and_then(|id| sessions.iter().find(|m| &m.id == id).filter(eligible))
                    // Restore an explicitly viewed worker transcript, but never choose one
                    // just because a background job was the most recent activity.
                    .or_else(|| {
                        sessions
                            .iter()
                            .filter(|m| crate::state::is_main_conversation(m))
                            .find(eligible)
                    })
                    .map(|m| m.id.clone());
                BridgeEvent::DesktopSessionsLoaded { sessions, initial }
            } else {
                BridgeEvent::SessionsLoaded { sessions }
            };
            Ok(event)
        })
        .await
        {
            Ok(event) => self.emit(event),
            Err(error) => self.report(None, error.to_string()),
        }
        self.probe_git(self.base.workspace.clone()).await;
        self.refresh_orphans(self.base.workspace.clone()).await;
        if !self.composer_drafts.is_empty() {
            self.emit(BridgeEvent::ComposerDraftsLoaded {
                drafts: self.composer_drafts.clone(),
            });
        }
        if !self.queued_prompts.is_empty() {
            self.emit(BridgeEvent::QueuedPromptsLoaded {
                queues: self.queued_prompts.clone(),
            });
        }
    }

    fn persist_composer_drafts(&self) {
        let Some(path) = self.drafts_path.clone() else {
            return;
        };
        let snapshot = self.composer_drafts.clone();
        tokio::task::spawn_blocking(move || save_composer_drafts(&path, &snapshot));
    }

    fn persist_queued_prompts(&self) {
        let Some(path) = self.queues_path.clone() else {
            return;
        };
        let snapshot = self.queued_prompts.clone();
        tokio::task::spawn_blocking(move || save_queued_prompts(&path, &snapshot));
    }

    async fn probe_git(&mut self, workspace: PathBuf) {
        let probe = workspace.clone();
        let is_git_repo = tokio::task::spawn_blocking(move || worktree::is_git_repo(&probe))
            .await
            .unwrap_or(false);
        self.emit(BridgeEvent::WorkspaceGitStatus {
            workspace,
            is_git_repo,
        });
    }

    /// Emits the worktrees recorded for `workspace` that no session owns any more.
    ///
    /// Records whose directory is gone are skipped: git already dropped the checkout, so offering
    /// an action on them could only fail.
    async fn refresh_orphans(&mut self, workspace: PathBuf) {
        let store = self.store.clone();
        let sessions = store_call(store, |store| store.list_sessions())
            .await
            .unwrap_or_default();
        let owned: Vec<PathBuf> = sessions
            .iter()
            .filter_map(|meta| meta.worktree_path.clone())
            .collect();
        let root = workspace.clone();
        let orphans: Vec<WorktreeRecord> = tokio::task::spawn_blocking(move || {
            worktree::list_registered(&root)
                .into_iter()
                .filter(|record| record.path.exists() && !owned.contains(&record.path))
                .collect()
        })
        .await
        .unwrap_or_default();
        self.emit(BridgeEvent::OrphanWorktreesListed { workspace, orphans });
    }

    /// Looks one registry record up by `short_id`, off the UI thread.
    async fn registered_worktree(repo_root: &Path, short_id: &str) -> Option<WorktreeRecord> {
        let root = repo_root.to_path_buf();
        let lookup = short_id.to_string();
        tokio::task::spawn_blocking(move || {
            worktree::list_registered(&root)
                .into_iter()
                .find(|record| record.short_id == lookup)
        })
        .await
        .ok()
        .flatten()
    }

    /// Creates a session that reuses a worktree still on disk under `workspace`.
    async fn adopt_orphan_worktree(&mut self, workspace: PathBuf, short_id: String) {
        let Some(record) = Self::registered_worktree(&workspace, &short_id).await else {
            self.report(None, format!("worktree `{short_id}` is not registered"));
            return;
        };
        if !record.path.exists() {
            self.report(None, format!("worktree `{short_id}` is no longer on disk"));
            self.refresh_orphans(workspace).await;
            return;
        }

        let title = record
            .title
            .clone()
            .unwrap_or_else(|| DEFAULT_SESSION_TITLE.to_string());
        let mut meta = SessionMeta::new(
            SessionId::generate(),
            title,
            workspace.clone(),
            self.base.model.clone(),
        );
        meta.with_worktree(&WorktreeInfo {
            id: record.short_id,
            branch: record.branch,
            path: record.path,
            base_branch: record.base_branch,
            repo_root: workspace,
        });
        self.attach_new_session(meta).await;
    }

    /// Removes the checkout of an orphaned worktree and drops its registry record.
    async fn clean_orphan_worktree(&mut self, workspace: PathBuf, short_id: String, force: bool) {
        let Some(record) = Self::registered_worktree(&workspace, &short_id).await else {
            self.report(None, format!("worktree `{short_id}` is not registered"));
            return;
        };

        let repo = workspace.clone();
        let path = record.path.clone();
        let branch = record.branch.clone();
        let removed =
            worktree_call(move || worktree::remove_worktree(&repo, &path, &branch, force)).await;
        match removed {
            Ok(()) => {
                let registry = workspace.clone();
                let id = short_id.clone();
                let _ = worktree_call(move || worktree::unregister_worktree(&registry, &id)).await;
                self.emit(BridgeEvent::OrphanWorktreeCleaned { short_id });
                self.refresh_orphans(workspace).await;
            }
            Err(CoreError::WorktreeDirty { path, status }) => {
                self.emit(BridgeEvent::OrphanWorktreeDirty {
                    short_id,
                    path: path.into(),
                    status,
                });
            }
            Err(error) => self.report(
                None,
                format!("failed to remove worktree `{short_id}`: {error}"),
            ),
        }
    }

    /// Saves `meta`, spawns its runtime and announces the session to the shell.
    async fn attach_new_session(&mut self, mut meta: SessionMeta) {
        if meta.model_selection.is_none() {
            meta.model_selection = SessionModel::resolve(&self.model_settings, None, &meta.model);
            if let Some(choice) = &meta.model_selection {
                meta.model.clone_from(&choice.model);
            }
        }
        let session_id = meta.id.clone();
        self.remove_grace_workspace(&meta.primary_workspace);
        self.remove_grace_workspace(&meta.workspace);
        let store = self.store.clone();
        let meta_for_store = meta.clone();
        if let Err(error) = store_call(store, move |store| store.save_meta(&meta_for_store)).await {
            self.report(Some(session_id), error.to_string());
            return;
        }

        self.emit(BridgeEvent::SessionCreated { meta: meta.clone() });
        if let Err(error) = self.spawn_session(&meta, &[]) {
            self.report(Some(session_id), error.to_string());
            return;
        }
        self.sync.watched_session = Some(meta.id.clone());
        self.sync.watched_jsonl_stamp = self.store.acp_data_root().and_then(|r| {
            quench_core::projects::file_stamp(
                &r.join("sessions")
                    .join(format!("{}.jsonl", meta.id.as_str())),
            )
        });
        self.sync.watched_record_sig = Some(records_sync_signature(&[]));
        self.emit(BridgeEvent::SessionOpened {
            meta: meta.clone(),
            records: Vec::new(),
        });
        self.probe_git(meta.primary_workspace.clone()).await;
        self.refresh_orphans(meta.primary_workspace.clone()).await;
    }

    async fn create_session(
        &mut self,
        workspace: PathBuf,
        title: Option<String>,
        use_worktree: bool,
        inherit: NewSessionDefaults,
    ) {
        let requested = workspace.clone();
        let fallback = self.base.workspace.clone();
        let validation =
            tokio::task::spawn_blocking(move || resolve_session_workspace(requested, fallback))
                .await;
        match validation {
            Ok(Ok(_)) => {}
            Ok(Err(suggestion)) => {
                self.emit(BridgeEvent::WorkspaceUnavailable {
                    workspace,
                    suggestion,
                });
                return;
            }
            Err(e) => {
                self.report(None, e.to_string());
                return;
            }
        }
        let session_id = SessionId::generate();
        let title = title.unwrap_or_else(|| DEFAULT_SESSION_TITLE.to_string());
        let mut meta = SessionMeta::new(
            session_id.clone(),
            title,
            workspace.clone(),
            self.base.model.clone(),
        );

        if use_worktree {
            let repo = workspace.clone();
            let short_id = session_id.as_str().to_string();
            match worktree_call(move || worktree::create_worktree(&repo, &short_id)).await {
                Ok(info) => {
                    meta.with_worktree(&info);
                    let record = info;
                    let label = meta.title.clone();
                    // The registry is bookkeeping: a failed write must never block the session.
                    let _ = worktree_call(move || {
                        worktree::register_worktree(&record, Some(label.as_str()))
                    })
                    .await;
                }
                Err(error) => {
                    self.report(
                        Some(session_id),
                        format!("failed to create the worktree: {error}"),
                    );
                    return;
                }
            }
        }

        // Inherit the active page's model/execution choices when available;
        // otherwise fall back to the configured desktop defaults.
        // (`initialize_desktop_execution` rejects `AgentMode::Goal` for brand-new chats.)
        let (raw_agent, permission) = inherit
            .execution_modes
            .unwrap_or_else(|| self.model_settings.new_desktop_session_modes());
        let agent = if raw_agent == quench_core::AgentMode::Goal {
            quench_core::AgentMode::Agent
        } else {
            raw_agent
        };
        if let Err(err) = meta.initialize_desktop_execution(agent, permission) {
            self.report(Some(meta.id), err.to_string());
            return;
        }
        if let Some(choice) = inherit
            .model_selection
            .filter(|m| m.available(&self.model_settings))
        {
            meta.model.clone_from(&choice.model);
            meta.model_selection = Some(choice);
        }
        self.attach_new_session(meta).await;
    }

    async fn open_session(&mut self, session_id: SessionId) {
        let store = self.store.clone();
        let id = session_id.clone();
        let meta = match store_call(store, move |store| store.load_meta(&id)).await {
            Ok(Some(meta)) => meta,
            Ok(None) => {
                self.report(Some(session_id), "session metadata is missing");
                return;
            }
            Err(error) => {
                self.report(Some(session_id), error.to_string());
                return;
            }
        };
        let store = self.store.clone();
        let id = session_id.clone();
        let records = match store_call(store, move |store| store.load_records(&id)).await {
            Ok(records) => records,
            Err(error) => {
                self.report(Some(session_id), error.to_string());
                return;
            }
        };

        if !self.sessions.contains_key(&session_id)
            && !meta
                .model_selection
                .as_ref()
                .is_some_and(|s| !s.available(&self.model_settings))
            && let Err(error) = self.spawn_session(&meta, &records)
        {
            // Even when a selected mode was removed, history and the recovery picker remain accessible.
            self.report(Some(session_id.clone()), error.to_string());
        }
        let mut meta = meta;
        // Disk metadata describes the creation model, not a later live model switch.
        if let Some(session) = self.sessions.get(&session_id) {
            meta.model.clone_from(&session.model);
        }
        self.sync.watched_session = Some(meta.id.clone());
        self.sync.watched_jsonl_stamp = self.store.acp_data_root().and_then(|r| {
            quench_core::projects::file_stamp(
                &r.join("sessions")
                    .join(format!("{}.jsonl", meta.id.as_str())),
            )
        });
        self.sync.watched_record_sig = Some(records_sync_signature(&records));
        self.emit(BridgeEvent::SessionOpened {
            meta: meta.clone(),
            records,
        });
        self.probe_git(meta.workspace).await;
    }

    async fn send_agent_command(&mut self, session_id: SessionId, command: UserCommand) {
        self.send_agent_command_with_resume(session_id, command, None, false)
            .await;
    }

    /// FIFO query while the bridge worker is exclusively handling this recovery command.
    /// This includes pending model submissions that the UI has not yet seen.
    async fn runtime_idle_for_recovery(&self, id: &SessionId) -> bool {
        let Some(live) = self.sessions.get(id) else {
            return true;
        };
        let (probe, mut answer) = quench_core::event::IdleProbe::channel();
        live.cmd_tx.send(probe).is_ok()
            && matches!(
                tokio::time::timeout(Duration::from_secs(3), answer.changed()).await,
                Ok(Ok(()))
            )
            && *answer.borrow() == Some(true)
    }

    async fn continue_failed_turn(
        &mut self,
        id: &SessionId,
        turn_id: quench_core::TurnId,
        prompt: String,
    ) -> bool {
        // The UI may be painted from an older transcript. Revalidate against the durable
        // journal before sending anything, and reject a second delivery of the same failure.
        if self.continued_failures.get(id) == Some(&turn_id)
            || self
                .scheduled_inflight
                .values()
                .any(|run| run.session_id.as_deref() == Some(id.as_str()))
            || !self.runtime_idle_for_recovery(id).await
        {
            self.report(
                Some(id.clone()),
                "This failed turn is already being continued or the conversation is busy.",
            );
            return false;
        }
        let owner = id.clone();
        let valid = store_call(self.store.clone(), move |store| {
            let meta = store
                .load_meta(&owner)?
                .ok_or_else(|| CoreError::Session("Conversation not found".into()))?;
            if meta.parent_session_id.is_some() {
                return Ok(false);
            }
            let records = store.load_records(&owner)?;
            // No subsequent user turn, cancellation, or successful completion may follow
            // the error. Records such as usage and checklist receipts are not turn boundaries.
            Ok(latest_failed_turn(&records) == Some(turn_id))
        })
        .await;
        match valid {
            Ok(true) => {}
            Ok(false) => {
                self.report(
                    Some(id.clone()),
                    "This failure is no longer the latest recoverable turn.",
                );
                return false;
            }
            Err(error) => {
                self.report(Some(id.clone()), error.to_string());
                return false;
            }
        }
        let delivered = self
            .send_agent_command_with_resume(
                id.clone(),
                UserCommand::SendMessage {
                    content: prompt,
                    images: Vec::new(),
                },
                Some(DesktopResumeConfig { model: None }),
                false,
            )
            .await;
        if delivered {
            self.continued_failures.insert(id.clone(), turn_id);
        }
        delivered
    }

    async fn send_agent_command_with_resume(
        &mut self,
        session_id: SessionId,
        mut command: UserCommand,
        resume: Option<DesktopResumeConfig>,
        from_composer: bool,
    ) -> bool {
        // Keep all message variants on the normal provider/workspace validation path.
        // Only this bridge decides whether to reattach interactive provenance at delivery.
        if let UserCommand::SendComposerMessage { content, images } = command {
            command = UserCommand::SendMessage { content, images };
        }
        let supplement = match &command {
            UserCommand::Supplement {
                turn_id,
                request_id,
                ..
            } => Some((*turn_id, *request_id)),
            _ => None,
        };
        let reject = |worker: &Self, reason: String| {
            if let Some((turn_id, request_id)) = supplement {
                worker.emit(BridgeEvent::Agent {
                    session_id: session_id.clone(),
                    event: AgentEvent::SupplementRejected {
                        turn_id,
                        request_id,
                        reason,
                    },
                });
            } else {
                worker.report(Some(session_id.clone()), reason);
            }
        };
        // Reap any dead session handle so a previously exited runtime can never wedge future
        // prompts in that conversation forever.
        if self
            .sessions
            .get(&session_id)
            .is_some_and(|session| session.cmd_tx.is_closed())
        {
            tracing::warn!(session = %session_id, "reaping closed agent runtime before dispatch");
            self.sessions.remove(&session_id);
        }
        // Steering is tied to a live turn. Never spawn a replacement or replay an
        // old addendum on a subsequently selected provider.
        if supplement.is_some() && !self.sessions.contains_key(&session_id) {
            reject(self, "This session has no active runtime.".into());
            return false;
        }
        if let UserCommand::WithdrawSupplement {
            turn_id,
            request_id,
        } = &command
            && !self.sessions.contains_key(&session_id)
        {
            self.emit(BridgeEvent::Agent {
                session_id,
                event: AgentEvent::SupplementRejected {
                    turn_id: *turn_id,
                    request_id: *request_id,
                    reason: "withdrawn".into(),
                },
            });
            return false;
        }
        // Never send a private transcript to a fallback provider without an explicit choice.
        let network_request = matches!(
            &command,
            UserCommand::SendMessage { .. }
                | UserCommand::Supplement { .. }
                | UserCommand::CompactConversation
        );
        if network_request && self.sessions.contains_key(&session_id) {
            let id = session_id.clone();
            let stored = store_call(self.store.clone(), move |s| s.load_meta(&id)).await;
            let result = stored
                .and_then(|m| m.ok_or_else(|| CoreError::Session("Conversation not found".into())))
                .and_then(|m| self.validate_live_scope(&m));
            if let Err(e) = result {
                reject(self, e.to_string());
                return false;
            }
        }
        if network_request
            && self
                .sessions
                .get(&session_id)
                .and_then(|s| s.selection.as_ref())
                .is_some_and(|s| !s.available(&self.model_settings))
        {
            reject(self, "This conversation's saved provider or model is unavailable. Select a model before continuing.".into());
            return false;
        }
        let mut used_references = Vec::new();
        if from_composer
            && let Some(picks) = self.reference_picks.get(&session_id)
            && let UserCommand::SendMessage { content, .. }
            | UserCommand::Supplement { content, .. } = &mut command
        {
            let mut ids = Vec::new();
            for (token, id) in picks.iter().filter(|(token, _)| content.contains(token)) {
                used_references.push(token.clone());
                if !ids.contains(id) {
                    ids.push(id.clone());
                }
            }
            if !ids.is_empty() {
                let owner = session_id.clone();
                let excerpt = store_call(self.store.clone(), move |store| {
                    if ids.len() > 3 {
                        return Err(CoreError::Session(
                            "Reference at most three conversations per message.".into(),
                        ));
                    }
                    let mut refs = Vec::new();
                    for id in ids {
                        refs.push(quench_core::session_reference::resolve(store, &owner, &id)?);
                    }
                    serde_json::to_string(&refs).map_err(|e| CoreError::Session(e.to_string()))
                })
                .await;
                match excerpt {
                    Ok(text) => {
                        content.push_str(quench_core::session_reference::REFERENCE_BOUNDARY);
                        content.push_str(&text);
                    }
                    Err(e) => {
                        reject(self, e.to_string());
                        return false;
                    }
                }
            }
        }
        // A running automation keeps the explicit settings captured at dispatch.
        if matches!(&command, UserCommand::UpdateConfig { .. })
            && self
                .scheduled_inflight
                .values()
                .any(|run| run.session_id.as_deref() == Some(session_id.as_str()))
        {
            return false;
        }
        if !self.sessions.contains_key(&session_id) {
            let store = self.store.clone();
            let id = session_id.clone();
            let mut meta = match store_call(store, move |store| store.load_meta(&id)).await {
                Ok(Some(meta)) => meta,
                Ok(None) => {
                    self.report(Some(session_id), "session metadata is missing");
                    return false;
                }
                Err(error) => {
                    self.report(Some(session_id), error.to_string());
                    return false;
                }
            };
            // A delegated child has an owner and a narrower runtime policy. Its
            // saved transcript is not a standalone session with default permissions.
            if meta.parent_session_id.is_some() {
                reject(self,"This worker transcript is read-only. Use the parent conversation's live worker controls to continue, cancel, or release it.".into());
                return false;
            }
            let store = self.store.clone();
            let id = session_id.clone();
            let records = match store_call(store, move |store| store.load_records(&id)).await {
                Ok(records) => records,
                Err(error) => {
                    self.report(Some(session_id), error.to_string());
                    return false;
                }
            };
            if network_request
                && meta
                    .model_selection
                    .as_ref()
                    .is_some_and(|s| !s.available(&self.model_settings))
            {
                self.report(Some(session_id),"This conversation's saved provider or model is unavailable. Select a model before continuing.");
                return false;
            }
            let external_prompt =
                resume.is_none() && matches!(&command, UserCommand::SendMessage { .. });
            if let Some(resume) = resume
                && meta.model_selection.is_none()
                && let Some(model) = resume.model
            {
                meta.model = model;
            }
            if let Err(error) = self.spawn_session(&meta, &records) {
                self.report(Some(session_id), error.to_string());
                return false;
            }
            if external_prompt {
                let state = AppState::from_meta_and_records(&meta, &records);
                state.items.blocks();
                self.emit(BridgeEvent::RuntimeHistoryPrepared {
                    session_id: session_id.clone(),
                    state: Box::new(state),
                });
            }
        }

        if matches!(&command, UserCommand::UpdateConfig { .. })
            && self
                .sessions
                .get(&session_id)
                .and_then(|s| s.selection.as_ref())
                .is_some_and(|s| !s.available(&self.model_settings))
        {
            // Keep an already accepted turn on its captured endpoint. No queued work may
            // be silently moved to a different provider while the picker needs attention.
            return false;
        }
        let mut updated_model = None;
        let delivered = match self.sessions.get_mut(&session_id) {
            Some(session) => {
                if let UserCommand::UpdateConfig { config } = &mut command {
                    if let Some(choice) = SessionModel::resolve(
                        &self.model_settings,
                        session.selection.as_ref(),
                        &session.model,
                    ) {
                        *config = choice
                            .project(&self.model_settings)
                            .to_agent_config(session.workspace.clone())
                            .with_thinking_level(choice.thinking_level);
                    }
                    config.custom_mode = session.custom_mode.clone();
                    config.agent_mode = session.agent_mode;
                    config.permission_mode = session.permission_mode;
                    updated_model = Some((
                        config.model.clone(),
                        config.effective_context_window_tokens(),
                    ));
                }
                // Only genuine local composer input gets the bounded Auto lookup path,
                // never a worker/scheduler or a submission from the remote Web UI.
                if from_composer
                    && session.interactive_composer
                    && let UserCommand::SendMessage { content, images } = command
                {
                    command = UserCommand::SendComposerMessage { content, images };
                }
                let sent = session.cmd_tx.send(command).is_ok();
                if sent && let Some((model, ..)) = &updated_model {
                    session.model.clone_from(model);
                }
                sent
            }
            None => false,
        };
        if delivered && let Some((model, context_window_tokens)) = updated_model {
            self.emit(BridgeEvent::SessionModelConfigured {
                session_id: session_id.clone(),
                model,
                context_window_tokens,
            });
        }
        if delivered
            && !used_references.is_empty()
            && let Some(picks) = self.reference_picks.get_mut(&session_id)
        {
            picks.retain(|(token, _)| !used_references.contains(token));
            if picks.is_empty() {
                self.reference_picks.remove(&session_id);
            }
        }
        if !delivered {
            reject(self, "The agent runtime is no longer running.".into());
        }
        delivered
    }

    async fn rename_session(&mut self, session_id: SessionId, title: String) {
        let store = self.store.clone();
        let id = session_id.clone();
        match store_call(store, move |store| store.rename_session(&id, &title)).await {
            Ok(meta) => self.emit(BridgeEvent::SessionUpdated { meta }),
            Err(error) => self.report(Some(session_id), error.to_string()),
        }
    }

    async fn delete_session(&mut self, session_id: SessionId, force_worktree: bool) {
        self.continued_failures.remove(&session_id);
        let store = self.store.clone();
        let id = session_id.clone();
        let meta = match store_call(store, move |store| store.load_meta(&id)).await {
            Ok(Some(meta)) => meta,
            Ok(None) => {
                self.report(Some(session_id), "session metadata is missing");
                return;
            }
            Err(error) => {
                self.report(Some(session_id), error.to_string());
                return;
            }
        };

        if let (Some(worktree_path), Some(branch)) =
            (meta.worktree_path.clone(), meta.worktree_branch.clone())
        {
            let repo = meta.primary_workspace.clone();
            let path = worktree_path.clone();
            if repo.is_dir() && path.is_dir() {
                match worktree_call(move || {
                    worktree::remove_worktree(&repo, &path, &branch, force_worktree)
                })
                .await
                {
                    Ok(()) => {
                        let repo = meta.primary_workspace.clone();
                        let short_id = session_id.as_str().to_string();
                        let _ =
                            worktree_call(move || worktree::unregister_worktree(&repo, &short_id))
                                .await;
                    }
                    Err(CoreError::WorktreeDirty { path, status }) => {
                        self.emit(BridgeEvent::DeleteNeedsForce {
                            session_id,
                            worktree_path: PathBuf::from(path),
                            status,
                        });
                        return;
                    }
                    Err(error) => {
                        self.report(Some(session_id), error.to_string());
                        return;
                    }
                }
            } else if repo.is_dir() {
                // Worktree folder was removed externally; prune stale registry entry only.
                let short_id = session_id.as_str().to_string();
                let _ =
                    worktree_call(move || worktree::unregister_worktree(&repo, &short_id)).await;
            }
        }

        if let Some(session) = self.sessions.remove(&session_id) {
            session.stop().await;
        }
        let store = self.store.clone();
        let id = session_id.clone();
        if let Some(mut run) = self
            .scheduled_inflight
            .values()
            .find(|run| run.session_id.as_deref() == Some(session_id.as_str()))
            .cloned()
        {
            run.duration_ms = now_epoch_ms().saturating_sub(run.started_at_ms);
            run.status = "interrupted".into();
            run.summary = "Scheduled session was removed.".into();
            self.finish_scheduled_run(run).await;
        }
        match store_call(store, move |store| store.delete_session(&id)).await {
            Ok(()) => {
                if self.composer_drafts.remove(&session_id).is_some() {
                    self.persist_composer_drafts();
                }
                if self.queued_prompts.remove(&session_id).is_some() {
                    self.persist_queued_prompts();
                }
                self.parked_browsers.retain(|p| {
                    if p.owner == session_id {
                        p.life.store(0, std::sync::atomic::Ordering::Release);
                        false
                    } else {
                        true
                    }
                });
                if self.browser_owner.as_ref() == Some(&session_id) {
                    self.browser_close();
                    self.browser_owner = None;
                    self.browser_binding
                        .send_replace((None, self.browser_epoch));
                    self.browser_tabs.clear();
                }
                if self.sync.watched_session.as_ref() == Some(&session_id) {
                    self.sync.watched_session = None;
                    self.sync.watched_jsonl_stamp = None;
                    self.sync.watched_record_sig = None;
                }
                self.remove_grace_workspace(&meta.primary_workspace);
                self.remove_grace_workspace(&meta.workspace);
                self.emit(BridgeEvent::SessionDeleted { session_id });
                self.prune_empty_projects().await;
            }
            Err(error) => self.report(Some(session_id), error.to_string()),
        }
    }

    fn project_store(&self) -> Option<ProjectStore> {
        self.store.acp_data_root().map(ProjectStore::open)
    }

    fn add_grace_workspace(&mut self, path: &Path) {
        for key in quench_core::projects::workspace_keys(path) {
            self.sync.grace_workspaces.insert(key, path.to_path_buf());
        }
    }

    fn remove_grace_workspace(&mut self, path: &Path) {
        for key in quench_core::projects::workspace_keys(path) {
            self.sync.grace_workspaces.remove(&key);
        }
    }

    fn sync_projects_stamp_and_sig(&mut self, projects: &[ProjectRecord]) {
        self.sync.last_projects_sig = Some(projects_sync_signature(projects));
        if let Some(ps) = self.project_store() {
            self.sync.projects_stamp = quench_core::projects::file_stamp(ps.path());
        }
    }

    async fn prune_empty_projects(&mut self) {
        let Some(pstore) = self.project_store() else {
            return;
        };
        let store = self.store.clone();
        let grace: Vec<PathBuf> = self.sync.grace_workspaces.values().cloned().collect();
        let result = store_call(store, move |store| {
            let sessions = store.list_sessions()?;
            let mut active_workspaces: Vec<PathBuf> = grace;
            for meta in &sessions {
                active_workspaces.push(meta.primary_workspace.clone());
                active_workspaces.push(meta.workspace.clone());
            }
            pstore.prune_empty(&active_workspaces)
        })
        .await;
        if let Ok(Some(projects)) = result {
            self.sync_projects_stamp_and_sig(&projects);
            self.emit(BridgeEvent::ProjectsLoaded {
                projects,
                feedback: None,
            });
        }
    }

    async fn set_watched_session(&mut self, session_id: Option<SessionId>) {
        self.sync.watched_session = session_id.clone();
        let Some(id) = session_id else {
            self.sync.watched_jsonl_stamp = None;
            self.sync.watched_record_sig = None;
            return;
        };
        self.sync.watched_jsonl_stamp = self.store.acp_data_root().and_then(|r| {
            quench_core::projects::file_stamp(
                &r.join("sessions").join(format!("{}.jsonl", id.as_str())),
            )
        });
        let store = self.store.clone();
        let id_copy = id.clone();
        self.sync.watched_record_sig = store_call(store, move |store| {
            let records = store.load_records(&id_copy)?;
            Ok(records_sync_signature(&records))
        })
        .await
        .ok();
    }

    async fn delete_session_if_empty(&mut self, session_id: SessionId) {
        if self.sync.watched_session.as_ref() == Some(&session_id) {
            return;
        }
        if self
            .composer_drafts
            .get(&session_id)
            .is_some_and(|d| !d.is_empty())
            || self
                .queued_prompts
                .get(&session_id)
                .is_some_and(|q| !q.is_empty())
        {
            return;
        }
        if !self.runtime_idle_for_recovery(&session_id).await {
            return;
        }
        let store = self.store.clone();
        let id = session_id.clone();
        let is_empty = store_call(store, move |store| {
            let Some(meta) = store.load_meta(&id)? else {
                return Ok(false);
            };
            if meta.prompt_tokens > 0
                || meta.completion_tokens > 0
                || meta.pinned
                || meta.parent_session_id.is_some()
                || meta.worktree_path.is_some()
            {
                return Ok(false);
            }
            if !store.is_transcript_empty(&id)? {
                return Ok(false);
            }
            let has_child = store
                .list_sessions()?
                .iter()
                .any(|m| m.parent_session_id.as_ref() == Some(&id));
            Ok(!has_child)
        })
        .await
        .unwrap_or(false);
        if is_empty {
            self.delete_session(session_id, false).await;
        }
    }

    async fn poll_external_sync(&mut self) {
        let Some(root) = self.store.acp_data_root() else {
            return;
        };
        let index_stamp = quench_core::projects::file_stamp(&root.join("index.sqlite"));
        let wal_stamp = quench_core::projects::file_stamp(&root.join("index.sqlite-wal"));
        let index_changed = self.sync.last_sessions_sig.is_none()
            || index_stamp != self.sync.index_stamp
            || wal_stamp != self.sync.wal_stamp;

        let mut should_prune = false;
        if index_changed {
            self.sync.index_stamp = index_stamp;
            self.sync.wal_stamp = wal_stamp;
            let store = self.store.clone();
            if let Ok(sessions) = store_call(store, |s| s.list_sessions()).await {
                let sig = sessions_sync_signature(&sessions);
                let mut cur_ws_keys = HashSet::new();
                for m in &sessions {
                    cur_ws_keys.extend(quench_core::projects::workspace_keys(&m.primary_workspace));
                    cur_ws_keys.extend(quench_core::projects::workspace_keys(&m.workspace));
                }
                if let Some(prev_sig) = self.sync.last_sessions_sig
                    && sig != prev_sig
                {
                    for vanished in self.sync.last_sessions_workspaces.difference(&cur_ws_keys) {
                        self.sync.grace_workspaces.remove(vanished);
                        should_prune = true;
                    }
                    self.emit(BridgeEvent::SessionsLoaded { sessions });
                }
                self.sync.last_sessions_sig = Some(sig);
                self.sync.last_sessions_workspaces = cur_ws_keys;
            }
        }
        if should_prune {
            self.prune_empty_projects().await;
        }

        if let Some(pstore) = self.project_store() {
            let p_stamp = quench_core::projects::file_stamp(pstore.path());
            if self.sync.last_projects_sig.is_none() || p_stamp != self.sync.projects_stamp {
                self.sync.projects_stamp = p_stamp;
                if let Ok(Ok(projects)) =
                    tokio::task::spawn_blocking(move || pstore.load_all()).await
                {
                    let sig = projects_sync_signature(&projects);
                    if let Some(prev_sig) = self.sync.last_projects_sig
                        && sig != prev_sig
                    {
                        self.emit(BridgeEvent::ProjectsLoaded {
                            projects,
                            feedback: None,
                        });
                    }
                    self.sync.last_projects_sig = Some(sig);
                }
            }
        }

        // Watch `settings.json` so external edits (e.g. adding an MCP server like `clawhunt`
        // or toggling disabled skills while Quench is already open) take effect live.
        let settings_stamp = quench_core::projects::file_stamp(&root.join("settings.json"));
        if settings_stamp.is_some() && settings_stamp != self.sync.settings_stamp {
            self.sync.settings_stamp = settings_stamp;
            let sstore = self.settings_store.clone();
            if let Ok(Some(settings)) = settings_call(sstore, |s| s.load_settings()).await {
                let mcp_changed = settings.mcp_servers != self.mcp_configs;
                let skills_changed =
                    settings.disabled_skills != self.model_settings.disabled_skills;
                let needs_onboarding = self.apply_settings_to_base(&settings);
                if mcp_changed {
                    self.connect_mcp_servers(&settings.mcp_servers);
                }
                if skills_changed {
                    for session in self.sessions.values() {
                        let _ = session.cmd_tx.send(UserCommand::SetDisabledSkills {
                            disabled_skills: settings.disabled_skills.clone(),
                        });
                    }
                    if let Some((ws, scope)) = self.sync.watched_skill_catalog.clone() {
                        self.load_skill_catalog(ws, scope).await;
                    }
                }
                if mcp_changed || skills_changed {
                    self.emit(BridgeEvent::SettingsLoaded {
                        settings,
                        needs_onboarding,
                    });
                }
            }
        }

        // Watch standalone skill directories so newly added/edited/removed `SKILL.md` files
        // refresh the UI skill list live without restarting. (Runtime turns already re-scan
        // skills via `AgentConfig::bind_turn_skills`.)
        if let Some((ws, scope)) = self.sync.watched_skill_catalog.clone() {
            let ws_probe = ws.clone();
            if let Ok(stamp) =
                tokio::task::spawn_blocking(move || skill_dirs_signature(Some(&ws_probe))).await
            {
                if self
                    .sync
                    .last_skills_dir_stamp
                    .is_some_and(|prev| prev != stamp)
                {
                    self.sync.last_skills_dir_stamp = Some(stamp);
                    self.load_skill_catalog(ws, scope).await;
                } else {
                    self.sync.last_skills_dir_stamp = Some(stamp);
                }
            }
        }

        if let Some(id) = self.sync.watched_session.clone() {
            let jsonl_path = root.join("sessions").join(format!("{}.jsonl", id.as_str()));
            let j_stamp = quench_core::projects::file_stamp(&jsonl_path);
            if self.sync.watched_record_sig.is_none() || j_stamp != self.sync.watched_jsonl_stamp {
                self.sync.watched_jsonl_stamp = j_stamp;
                let own_recent = self
                    .sync
                    .own_activity_ms
                    .lock()
                    .ok()
                    .and_then(|map| map.get(&id).copied())
                    .is_some_and(|ts| now_epoch_ms().saturating_sub(ts) < 3_000);
                if own_recent {
                    let store = self.store.clone();
                    let id_copy = id.clone();
                    if let Ok(records) = store_call(store, move |s| s.load_records(&id_copy)).await
                    {
                        self.sync.watched_record_sig = Some(records_sync_signature(&records));
                    }
                } else if self.runtime_idle_for_recovery(&id).await {
                    let store = self.store.clone();
                    let id_copy = id.clone();
                    if let Ok(records) = store_call(store, move |s| s.load_records(&id_copy)).await
                    {
                        let rsig = records_sync_signature(&records);
                        let changed = self
                            .sync
                            .watched_record_sig
                            .is_some_and(|prev| prev != rsig);
                        self.sync.watched_record_sig = Some(rsig);
                        if changed {
                            if let Some(stale) = self.sessions.remove(&id) {
                                stale.stop().await;
                            }
                            self.open_session(id).await;
                        }
                    }
                }
            }
        }
    }

    /// Deletes every session (child subagents first, then top-level) belonging to `workspace`.
    async fn delete_workspace_sessions(&mut self, workspace: PathBuf, force_worktree: bool) {
        let store = self.store.clone();
        let target_ws = workspace.clone();
        let targets = match store_call(store, move |store| {
            let ws_canon = std::fs::canonicalize(&target_ws).ok();
            let same_path = |p: &Path| {
                if p == target_ws {
                    return true;
                }
                if let (Some(pc), Some(tc)) = (std::fs::canonicalize(p).ok(), ws_canon.as_deref()) {
                    if pc == tc {
                        return true;
                    }
                    #[cfg(windows)]
                    {
                        return pc
                            .to_string_lossy()
                            .eq_ignore_ascii_case(&tc.to_string_lossy());
                    }
                }
                #[cfg(windows)]
                {
                    p.to_string_lossy()
                        .eq_ignore_ascii_case(&target_ws.to_string_lossy())
                }
                #[cfg(not(windows))]
                {
                    false
                }
            };
            let mut matched: Vec<SessionMeta> = store
                .list_sessions()?
                .into_iter()
                .filter(|m| same_path(&m.primary_workspace) || same_path(&m.workspace))
                .collect();
            // Delete child subagent transcripts before parent sessions.
            matched.sort_by_key(|m| usize::from(m.parent_session_id.is_none()));
            Ok(matched.into_iter().map(|m| m.id).collect::<Vec<_>>())
        })
        .await
        {
            Ok(ids) => ids,
            Err(error) => {
                self.report(None, error.to_string());
                return;
            }
        };

        for session_id in targets {
            self.delete_session(session_id, force_worktree).await;
        }
        if let Ok(stats) = store_call(self.store.clone(), |store| store.storage_stats()).await {
            self.emit(BridgeEvent::StorageStatsLoaded { stats });
        }
    }

    /// Archives or unarchives a session, leaving the transcript untouched.
    async fn set_session_archived(&mut self, session_id: SessionId, archived: bool) {
        let store = self.store.clone();
        let id = session_id.clone();
        match store_call(store, move |store| store.set_archived(&id, archived)).await {
            Ok(meta) => self.emit(BridgeEvent::SessionUpdated { meta }),
            Err(error) => self.report(Some(session_id), error.to_string()),
        }
    }

    /// Pins or unpins a session, leaving the transcript untouched.
    async fn set_session_pinned(&mut self, session_id: SessionId, pinned: bool) {
        let store = self.store.clone();
        let id = session_id.clone();
        match store_call(store, move |store| store.set_pinned(&id, pinned)).await {
            Ok(meta) => self.emit(BridgeEvent::SessionUpdated { meta }),
            Err(error) => self.report(Some(session_id), error.to_string()),
        }
    }

    /// Copies a transcript into a new session and opens it.
    ///
    /// Forking is a *copy*: the source keeps its own record stream, so the two sessions can
    /// diverge without touching each other's history.
    async fn fork_session(&mut self, session_id: SessionId, title: Option<String>) {
        let store = self.store.clone();
        let id = session_id.clone();
        let requested = title.unwrap_or_default();
        let forked = store_call(store, move |store| store.fork_session(&id, &requested)).await;
        match forked {
            Ok(meta) => {
                self.emit(BridgeEvent::SessionUpdated { meta: meta.clone() });
                self.open_session(meta.id).await;
            }
            Err(error) => self.report(Some(session_id), error.to_string()),
        }
    }

    /// Imports an external transcript as a new session and opens it.
    async fn import_transcript(&mut self, transcript: String, workspace: Option<PathBuf>) {
        let parsed = quench_core::parse_transcript(&transcript);
        if parsed.is_empty() {
            self.report(None, "the transcript contained no readable messages");
            return;
        }
        let store = self.store.clone();
        let target = workspace.unwrap_or_else(|| self.base.workspace.clone());
        let model = self.base.model.clone();
        let imported = tokio::task::spawn_blocking(move || {
            quench_core::import_transcript(&*store, &target, &model, None, &parsed)
        })
        .await;
        match imported {
            Ok(Ok(meta)) => {
                self.emit(BridgeEvent::SessionUpdated { meta: meta.clone() });
                self.open_session(meta.id).await;
            }
            Ok(Err(error)) => self.report(None, error.to_string()),
            Err(error) => self.report(None, format!("import failed: {error}")),
        }
    }

    async fn query_worktree_diff(&mut self, session_id: SessionId) {
        let store = self.store.clone();
        let id = session_id.clone();
        let meta = match store_call(store, move |store| store.load_meta(&id)).await {
            Ok(Some(meta)) => meta,
            Ok(None) => {
                self.fail_worktree_diff(session_id, "session metadata is missing");
                return;
            }
            Err(error) => {
                self.fail_worktree_diff(session_id, error.to_string());
                return;
            }
        };
        let (Some(path), Some(base_branch)) = (meta.worktree_path, meta.worktree_base_branch)
        else {
            self.fail_worktree_diff(session_id, "this session is not isolated in a worktree");
            return;
        };
        match worktree_call(move || worktree::worktree_diff_summary(&path, &base_branch)).await {
            Ok(summary) => self.emit(BridgeEvent::WorktreeDiffLoaded {
                session_id,
                summary,
            }),
            Err(error) => self.fail_worktree_diff(session_id, error.to_string()),
        }
    }

    /// Emits [`BridgeEvent::WorktreeDiffFailed`] so the drawer can stop showing `DiffPending`.
    fn fail_worktree_diff(&self, session_id: SessionId, message: impl Into<String>) {
        self.emit(BridgeEvent::WorktreeDiffFailed {
            session_id,
            message: message.into(),
        });
    }

    async fn open_in_editor(&mut self, path: PathBuf, line: Option<u32>) {
        let command = self.editor_command.clone();
        let target = path.clone();
        match tokio::task::spawn_blocking(move || spawn_editor(&target, line, command.as_deref()))
            .await
        {
            Ok(Ok(())) => tracing::debug!(path = %path.display(), "opened the file in the editor"),
            Ok(Err(message)) => self.report(None, message),
            Err(error) => self.report(None, format!("editor task failed: {error}")),
        }
    }

    /// The status panel and the runner must project the same provider/model and workspace.
    fn config_for_session(
        base: &AgentConfig,
        settings: &AppSettings,
        meta: &SessionMeta,
    ) -> AgentConfig {
        let mut config = if let Some(choice) =
            SessionModel::resolve(settings, meta.model_selection.as_ref(), &meta.model)
        {
            choice
                .project(settings)
                .to_agent_config(meta.workspace.clone())
                .with_thinking_level(choice.thinking_level)
        } else {
            let mut config = base.clone();
            config.workspace.clone_from(&meta.workspace);
            config.model.clone_from(&meta.model);
            config
        };
        (config.agent_mode, config.permission_mode) = meta.execution_modes();
        config.custom_mode = None;
        config
    }

    /// Do not dispatch after a junction is repointed or a mode changes. Another program
    /// instance may also have revoked an approval policy since this runtime started.
    fn validate_live_scope(&self, meta: &SessionMeta) -> Result<(), CoreError> {
        if meta.parent_session_id.is_some() {
            return Err(CoreError::Session("Worker transcript is read-only; use its parent conversation to control the live worker.".into()));
        }
        let Some(live) = self.sessions.get(&meta.id) else {
            return Ok(());
        };
        if live.workspace != meta.workspace || live.execution.as_ref() != meta.scoped_execution() {
            return Err(CoreError::Session("Execution settings or workspace changed. Reselect this conversation’s policy or restart the app before continuing.".into()));
        }
        Self::resolve_custom(meta).map(|_| ())
    }
    fn resolve_custom(meta: &SessionMeta) -> Result<Option<ModeDefinition>, CoreError> {
        let Some(wanted) = meta.scoped_execution().and_then(|e| e.custom_mode.as_ref()) else {
            return Ok(None);
        };
        load_modes(Some(&meta.workspace)).into_iter().find(|m|wanted.matches(m)).map(Some)
            .ok_or_else(||CoreError::Session("This conversation's custom mode changed or is unavailable. Clear it or select it again before continuing.".into()))
    }

    /// The durable metadata, not the last picker or launch defaults, owns resumed execution.
    fn spawn_session(
        &mut self,
        meta: &SessionMeta,
        records: &[SessionRecord],
    ) -> Result<(), CoreError> {
        if !meta.workspace.is_dir() {
            return Err(CoreError::Session(format!(
                "Workspace folder no longer exists: {}. You can still view, export, or delete this session.",
                meta.workspace.display()
            )));
        }
        let mut config = Self::config_for_session(&self.base, &self.model_settings, meta);
        config.custom_mode = Self::resolve_custom(meta)?;
        self.spawn_session_with_config(meta, records, config, None)
    }

    fn spawn_session_with_config(
        &mut self,
        meta: &SessionMeta,
        records: &[SessionRecord],
        config: AgentConfig,
        scheduled: Option<ScheduledRunRecord>,
    ) -> Result<(), CoreError> {
        let conversation = rebuild_conversation(config.system_prompt.clone(), records);
        let persistence = SessionPersistence::new(meta.id.clone(), self.store.clone());
        // Every session gets its own registry (the tool set is per-session state) but the MCP
        // tools inside it are shared `Arc`s, so one server process serves all sessions.
        let mut tools = config.builtin_registry_with_skills();
        self.mcp.extend_registry(&mut tools);
        quench_core::set_computer_backend(config.computer_backend);
        register_computer_capabilities(
            &mut tools,
            meta.parent_session_id.is_none() && scheduled.is_none(),
            config.computer_use,
            quench_core::cua_driver_source() != quench_core::CuaDriverSource::Missing,
        );
        // Auto-register image/video generation tools when a compatible model is detected
        // across configured providers or explicitly pinned in Settings.
        if meta.parent_session_id.is_none() && scheduled.is_none() {
            if let Some((img_profile, img_cfg)) =
                quench_core::resolve_image_gen_target(&self.model_settings)
            {
                tools.register(std::sync::Arc::new(quench_core::GenerateImageTool::new(
                    img_profile,
                    Some(self.model_settings.proxy.clone()),
                    img_cfg,
                )));
            }
            if let Some((vid_profile, vid_cfg)) =
                quench_core::resolve_video_gen_target(&self.model_settings)
            {
                tools.register(std::sync::Arc::new(quench_core::GenerateVideoTool::new(
                    vid_profile,
                    Some(self.model_settings.proxy.clone()),
                    vid_cfg,
                )));
            }
        }
        // A sub-agent gets the same tool set minus `task` itself; nesting past
        // `AgentConfig::max_subagent_depth` re-arms `task` for the child instead.
        let subagent_tools = tools.clone();
        // Each job is recorded as a worker session under this one, so the sub-agent's
        // actual transcript survives the turn instead of vanishing with it.
        let subagent = quench_core::SubagentTool::from_config(&config, subagent_tools)
            .with_live_mcp(self.live_mcp_shared.clone())
            .with_workers(self.store.clone(), meta.clone())
            .with_nesting(0, config.max_subagent_depth);
        tools.register(std::sync::Arc::new(subagent));
        // Top-level sessions also expose the multi-worker Session Orchestrator so the agent
        // can spawn, message, and collect parallel persistent Worker Sessions.
        if meta.parent_session_id.is_none() && scheduled.is_none() {
            let orchestrator = std::sync::Arc::new(
                quench_core::SessionOrchestrator::new(
                    meta.id.clone(),
                    config.clone(),
                    self.store.clone(),
                )
                .with_live_mcp(self.live_mcp_shared.clone())
                .with_activity(self.detached_workers.clone()),
            );
            for tool in quench_core::orchestrator_tools(orchestrator) {
                tools.register(tool);
            }
        }
        // The in-app browser is interactive and shared by the main window. Unattended
        // schedules and worker sessions must not read or control another session's page.
        // On other platforms only an explicitly operator-configured endpoint is supported.
        let configured_cdp = std::env::var(quench_core::ENV_CDP_URL).ok();
        if meta.parent_session_id.is_none()
            && scheduled.is_none()
            && browser_capability_available(
                crate::browser_host::BROWSER_PANEL_SUPPORTED,
                configured_cdp.as_deref(),
            )
        {
            let (bound, mut requests) =
                tokio::sync::mpsc::unbounded_channel::<quench_core::BrowserCdpRequest>();
            let dispatch = self.browser_cdp_tx.clone();
            let owner = meta.id.clone();
            let binding = self.browser_binding.subscribe();
            tokio::spawn(async move {
                while let Some(request) = requests.recv().await {
                    let (active, current_epoch) = binding.borrow().clone();
                    // Allow both foreground and background sessions to drive their own isolated
                    // browser host; background requests pass epoch 0 so the worker routes them
                    // to the session's parked WebView without disturbing the visible pane.
                    let epoch = if active.as_ref() == Some(&owner) {
                        current_epoch
                    } else {
                        0
                    };
                    if dispatch.send((owner.clone(), epoch, request)).is_err() {
                        break;
                    }
                }
            });
            for tool in quench_core::browser_automation_tools(bound) {
                tools.register(tool);
            }
        }
        // If any configured RemoteHost exists, register its remote SSH workspace tools
        // (kept deferred by `LazyToolSelector` until the model explicitly activates them).
        if let Ok(Some(settings)) = self.settings_store.load_settings() {
            if let Some(primary_host) = settings.remote_hosts.first() {
                for tool in quench_core::remote_workspace_tools(primary_host.clone()) {
                    tools.register(tool);
                }
            }
            if let Some(img_profile) = settings
                .image_gen
                .profile_id
                .as_deref()
                .and_then(|pid| settings.profiles.iter().find(|p| p.id == pid))
                .or_else(|| settings.active_profile())
                .cloned()
            {
                tools.register(std::sync::Arc::new(quench_core::GenerateImageTool::new(
                    img_profile,
                    Some(settings.proxy.clone()),
                    settings.image_gen.clone(),
                )));
            }
        }
        let model = config.model.clone();
        let agent_mode = config.agent_mode;
        let permission_mode = config.permission_mode;
        let custom_mode = config.custom_mode.clone();
        let handle = AgentRuntime::spawn_handle_with_session_and_tools(
            config,
            tools,
            conversation,
            Some(persistence),
        )?;
        let (cmd_tx, event_rx, runtime_task) = handle.into_parts();
        let interactive_composer = meta.parent_session_id.is_none() && scheduled.is_none();
        let relay = self.spawn_relay(meta.id.clone(), event_rx, scheduled);
        self.sessions.insert(
            meta.id.clone(),
            RunningSession {
                interactive_composer,
                selection: meta.model_selection.clone(),
                execution: meta.scoped_execution().cloned(),
                custom_mode,
                workspace: meta.workspace.clone(),
                model,
                agent_mode,
                permission_mode,
                cmd_tx,
                runtime_task,
                relay,
            },
        );
        Ok(())
    }

    fn spawn_relay(
        &self,
        session_id: SessionId,
        event_rx: UnboundedReceiver<AgentEvent>,
        mut scheduled: Option<ScheduledRunRecord>,
    ) -> TaskHandle<()> {
        let events = self.events.clone();
        let store = self.store.clone();
        let scheduled_done_tx = self.scheduled_done_tx.clone();
        let own_activity_ms = self.sync.own_activity_ms.clone();
        let webui_hub = self.webui_hub.clone();
        tokio::spawn(async move {
            let mut turn_error = None;
            relay_agent_events(
                event_rx,
                |event| {
                    // Raw local telemetry belongs to the worker monitor; the root
                    // desktop receives only identity-bound WorkUpdated snapshots.
                    if matches!(&event, AgentEvent::GenerationPulse { .. }) {
                        return true;
                    }
                    if let Ok(mut map) = own_activity_ms.lock() {
                        map.insert(session_id.clone(), now_epoch_ms());
                    }
                    if let Some(hub) = webui_hub.lock().ok().and_then(|g| g.clone()) {
                        forward_agent_event_to_webui(&hub, session_id.as_str(), &event);
                    }
                    if scheduled.is_some() {
                        let outcome = match &event {
                            AgentEvent::TurnCompleted { .. } => Some(("completed", String::new())),
                            AgentEvent::TurnCancelled { .. } => Some(("cancelled", String::new())),
                            AgentEvent::Error {
                                turn_id: Some(_),
                                message,
                            } => {
                                turn_error = Some(message.chars().take(400).collect::<String>());
                                None
                            }
                            AgentEvent::StateChanged {
                                state: quench_core::AgentState::Idle,
                            } => turn_error.take().map(|message| ("failed", message)),
                            _ => None,
                        };
                        if let Some((status, summary)) = outcome
                            && let Some(mut run) = scheduled.take()
                        {
                            run.status = status.into();
                            run.summary = summary;
                            run.duration_ms = now_epoch_ms().saturating_sub(run.started_at_ms);
                            let _ = scheduled_done_tx.send(run);
                        }
                    }
                    events
                        .send(BridgeEvent::Agent {
                            session_id: session_id.clone(),
                            event,
                        })
                        .is_ok()
                },
                || {
                    let id = session_id.clone();
                    let store = store.clone();
                    let sender = events.clone();
                    async move {
                        match store_call(store, move |store| store.load_meta(&id)).await {
                            Ok(Some(meta)) => {
                                sender.send(BridgeEvent::SessionUpdated { meta }).is_ok()
                            }
                            _ => true,
                        }
                    }
                },
            )
            .await;
            if let Some(mut run) = scheduled {
                run.status = "interrupted".into();
                run.summary = "Agent session closed before this run finished.".into();
                run.duration_ms = now_epoch_ms().saturating_sub(run.started_at_ms);
                let _ = scheduled_done_tx.send(run);
            }
            // Guarantee the UI returns to Idle if the runtime exited without emitting a terminal
            // StateChanged event, so the session never stays permanently busy/stuck.
            let _ = events.send(BridgeEvent::Agent {
                session_id,
                event: AgentEvent::StateChanged {
                    state: quench_core::AgentState::Idle,
                },
            });
        })
    }

    /// Loads the persisted settings, seeding a default profile from the environment once.
    async fn load_settings(&mut self) {
        let store = self.settings_store.clone();
        let settings = match settings_call(store, |store| store.load_settings()).await {
            Ok(Some(settings)) => settings,
            Ok(None) => self.seed_settings().await,
            Err(error) => {
                self.report(None, error.to_string());
                AppSettings::default()
            }
        };

        let needs_onboarding = self.apply_settings_to_base(&settings);
        self.sync.settings_stamp = self
            .store
            .acp_data_root()
            .and_then(|r| quench_core::projects::file_stamp(&r.join("settings.json")));
        self.emit(BridgeEvent::SettingsLoaded {
            settings: settings.clone(),
            needs_onboarding,
        });
        // Connect MCP servers asynchronously so slow or unreachable servers never block
        // SettingsLoaded, LoadProjects, LoadDesktopSessions, or opening the active chat.
        self.connect_mcp_servers(&settings.mcp_servers);
        let events = self.events.clone();
        tokio::task::spawn_blocking(move || {
            let voice_present = quench_core::voice::managed::existing_root()
                .ok()
                .flatten()
                .is_some();
            let _ = events.send(BridgeEvent::VoiceManagedPresence(voice_present));
        });
    }

    // Errors returned by subprocesses or HTTP peers are untrusted and may echo secrets.
    fn mcp_status_error(raw: &str) -> &'static str {
        let s = raw.to_ascii_lowercase();
        if ["401", "403", "oauth", "auth", "token"]
            .iter()
            .any(|k| s.contains(k))
        {
            "MCP authorization failed"
        } else if s.contains("time") || s.contains("within") {
            "MCP connection timed out"
        } else {
            "MCP connection failed; verify the command or endpoint"
        }
    }

    fn test_mcp_server(&self, name: String) {
        let Some(config) = self
            .mcp_configs
            .iter()
            .find(|item| item.name == name && !item.disabled)
            .cloned()
        else {
            return;
        };
        let grants = self
            .mcp_oauth_grants
            .get(&name)
            .map_or_else(HashMap::new, |grant| {
                HashMap::from([(name.clone(), Arc::clone(grant))])
            });
        self.emit(BridgeEvent::McpServerTested {
            name: name.clone(),
            result: None,
        });
        let events = self.events.clone();
        tokio::spawn(async move {
            let probe = tokio::time::timeout(
                Duration::from_secs(30),
                McpToolSet::connect_authenticated(&[config], &grants),
            )
            .await;
            let outcome = match probe {
                Ok((set, failures)) if failures.is_empty() => Ok(set.len()),
                Ok((_, failures)) => Err(failures
                    .into_iter()
                    .next()
                    .map(|(_, err)| Self::mcp_status_error(&err.to_string()).to_owned())
                    .unwrap_or_else(|| "The MCP server did not report its tools.".to_owned())),
                Err(_) => Err("MCP connection test timed out.".to_owned()),
            };
            let _ = events.send(BridgeEvent::McpServerTested {
                name,
                result: Some(outcome),
            });
        });
    }

    fn start_mcp_oauth(&mut self, name: String) {
        let Some(config) = self
            .mcp_configs
            .iter()
            .find(|item| item.name == name && item.is_http() && !item.disabled)
            .cloned()
        else {
            return;
        };
        if self.mcp_oauth_pending.contains_key(&name) {
            return;
        }
        self.mcp_oauth_seq = self.mcp_oauth_seq.wrapping_add(1);
        let seq = self.mcp_oauth_seq;
        let cancel = CancellationToken::new();
        self.mcp_oauth_pending
            .insert(name.clone(), (seq, cancel.clone()));
        self.emit(BridgeEvent::McpOAuthStatus {
            name: name.clone(),
            status: McpOAuthStatus::Pending,
        });
        let tx = self.mcp_oauth_tx.clone();
        tokio::spawn(async move {
            let flow = async {
                let login = quench_core::McpOAuthLogin::begin(&config)
                    .await
                    .map_err(|err| err.to_string())?;
                open_mcp_oauth_browser(login.authorization_url()).await?;
                login.finish().await.map_err(|err| err.to_string())
            };
            tokio::select! {
                () = cancel.cancelled() => {}
                result = flow => { let _ = tx.send((name, seq, result)); }
            }
        });
    }

    async fn finish_mcp_oauth(&mut self, (name, seq, result): McpOAuthResult) {
        if self
            .mcp_oauth_pending
            .get(&name)
            .map(|(current, _)| *current)
            != Some(seq)
        {
            return;
        }
        self.mcp_oauth_pending.remove(&name);
        let status = match result {
            Ok(grant) => {
                if let Some(previous) = self.mcp_oauth_grants.insert(name.clone(), Arc::new(grant))
                {
                    previous.revoke();
                }
                self.reconnect_mcp_after_oauth().await;
                McpOAuthStatus::SignedIn
            }
            Err(_) => McpOAuthStatus::Failed("MCP authorization failed".into()),
        };
        self.emit(BridgeEvent::McpOAuthStatus { name, status });
    }

    fn forget_mcp_oauth(&mut self, name: &str) -> bool {
        if let Some((_, cancel)) = self.mcp_oauth_pending.remove(name) {
            cancel.cancel();
        }
        let revoked = self
            .mcp_oauth_grants
            .remove(name)
            .map(|grant| grant.revoke())
            .is_some();
        self.emit(BridgeEvent::McpOAuthStatus {
            name: name.to_owned(),
            status: McpOAuthStatus::Disconnected,
        });
        revoked
    }

    async fn disconnect_mcp_oauth(&mut self, name: String) {
        if self.forget_mcp_oauth(&name) {
            self.mcp_access.revoke(&name);
            self.reconnect_mcp_after_oauth().await;
        }
    }

    async fn reconnect_mcp_after_oauth(&mut self) {
        let configs = self.mcp_configs.clone();

        self.connected_mcp.clear();
        self.connect_mcp_servers(&configs);
    }

    /// Connect only directly configured servers in the background so slow/offline servers
    /// never stall the bridge command loop during startup or settings updates.
    /// Revocation and OAuth forgetting still happen synchronously before spawning.
    fn connect_mcp_servers(&mut self, settings: &[McpServerConfig]) {
        let removed: Vec<_> = self
            .mcp_configs
            .iter()
            .filter(|old| {
                !settings.iter().any(|next| {
                    !next.disabled
                        && next.name == old.name
                        && next.url == old.url
                        && next.oauth_client_id == old.oauth_client_id
                        && next.oauth_enabled == old.oauth_enabled
                })
            })
            .map(|config| config.name.clone())
            .collect();
        for name in removed {
            self.forget_mcp_oauth(&name);
        }
        for old in &self.mcp_configs {
            if !settings.iter().any(|next| !next.disabled && next == old) {
                self.mcp_access.revoke(&old.name);
            }
        }
        self.mcp_configs = settings.to_vec();
        let merged = self.mcp_configs.clone();
        if merged == self.connected_mcp {
            return;
        }
        self.mcp_connect_seq = self.mcp_connect_seq.wrapping_add(1);
        let seq = self.mcp_connect_seq;
        self.connected_mcp = merged.clone();
        if merged.is_empty() {
            let previous_names = self.mcp.names();
            self.mcp = McpToolSet::default();
            if let Ok(mut shared) = self.live_mcp_shared.lock() {
                *shared = McpToolSet::default();
            }
            for session in self.sessions.values() {
                let _ = session.cmd_tx.send(UserCommand::SyncMcpTools {
                    removed: previous_names.clone(),
                    tools: self.mcp.clone(),
                });
            }
            self.emit(BridgeEvent::McpStatusUpdated {
                connected_tools: 0,
                failures: Vec::new(),
            });
            return;
        }
        let oauth = self.mcp_oauth_grants.clone();
        let tx = self.mcp_connect_tx.clone();
        tokio::spawn(async move {
            let (set, failures) = McpToolSet::connect_authenticated(&merged, &oauth).await;
            let reported = failures
                .iter()
                .map(|(server, error)| {
                    (
                        server.clone(),
                        Worker::mcp_status_error(&error.to_string()).to_owned(),
                    )
                })
                .collect();
            let _ = tx.send((seq, set, reported));
        });
    }

    fn finish_mcp_connect(&mut self, (seq, set, reported_failures): McpConnectResult) {
        if seq != self.mcp_connect_seq {
            // A newer MCP configuration or disconnect superseded this connection attempt.
            return;
        }
        let previous_names = self.mcp.names();
        if !set.is_empty() {
            tracing::debug!(tools = set.len(), "MCP tools available to sessions");
        }
        let connected_tools = set.len();
        for (server, error) in &reported_failures {
            self.report(None, format!("MCP server `{server}`: {error}"));
        }
        self.mcp_access.track(&set);
        self.mcp = set;
        if let Ok(mut shared) = self.live_mcp_shared.lock() {
            *shared = self.mcp.clone();
        }
        // Hot-swap connected MCP tools into every already-open session immediately so
        // users never need to restart Quench or reopen chats after changing MCP config.
        for session in self.sessions.values() {
            let _ = session.cmd_tx.send(UserCommand::SyncMcpTools {
                removed: previous_names.clone(),
                tools: self.mcp.clone(),
            });
        }
        self.emit(BridgeEvent::McpStatusUpdated {
            connected_tools,
            failures: reported_failures,
        });
    }

    /// Persists an environment seeded default profile when nothing was stored yet.
    async fn seed_settings(&mut self) -> AppSettings {
        let from_env = AppSettings::seed_from_env();
        let has_env_profile = from_env.is_some();
        let mut seeded = from_env.unwrap_or_default();
        seeded.apply_fresh_desktop_display_defaults();
        if !has_env_profile {
            return seeded;
        }
        let store = self.settings_store.clone();
        let to_save = seeded.clone();
        if let Err(error) = settings_call(store, move |store| store.save_settings(&to_save)).await {
            self.report(None, error.to_string());
        }
        seeded
    }

    /// Applies `settings` to the base config and reports whether onboarding is required.
    fn apply_settings_to_base(&mut self, settings: &AppSettings) -> bool {
        self.model_settings.clone_from(settings);
        self.editor_command = settings
            .editor_command
            .as_deref()
            .map(str::trim)
            .filter(|command| !command.is_empty())
            .map(str::to_string);
        if settings.active_profile().is_some() {
            self.base = settings.to_agent_config(self.base.workspace.clone());
        }
        self.base.model_idle_timeout_secs = settings.effective_model_idle_timeout_secs();
        self.base.computer_use = settings.computer_use;
        self.base.computer_backend = settings.computer_backend;
        quench_core::set_computer_backend(settings.computer_backend);
        self.base.agent_mode = settings.agent_mode;
        self.base.permission_mode = settings.permission_mode;
        settings.needs_onboarding()
    }

    async fn save_agent_defaults(
        &mut self,
        agent_mode: Option<AgentMode>,
        permission_mode: Option<PermissionMode>,
        archive_days: Option<Option<u16>>,
    ) {
        let result = settings_call(self.settings_store.clone(), move |store| {
            let mut settings = store.load_settings()?.unwrap_or_else(|| {
                let mut settings = AppSettings::default();
                settings.apply_fresh_desktop_display_defaults();
                settings
            });
            if let Some(agent_mode) = agent_mode {
                settings.agent_mode = agent_mode;
            }
            if let Some(permission_mode) = permission_mode {
                settings.new_session_permission_mode = permission_mode;
            }
            if let Some(archive_days) = archive_days {
                settings.session_auto_archive_days = archive_days;
            }
            store.save_settings(&settings)?;
            Ok(settings)
        })
        .await;
        match result {
            Ok(settings) => {
                if agent_mode.is_some() {
                    self.base.agent_mode = settings.agent_mode;
                    self.model_settings.agent_mode = settings.agent_mode;
                }
                self.model_settings.new_session_permission_mode =
                    settings.new_session_permission_mode;
                self.emit(BridgeEvent::AgentDefaultsSaved { settings });
            }
            Err(error) => self.emit(BridgeEvent::SettingsSaveFailed {
                message: error.to_string(),
            }),
        }
    }

    /// Persists `settings` and hot-switches every running session onto the new profile.
    async fn save_settings(&mut self, mut settings: AppSettings) {
        // Switching a default is not deleting the previous model. Keep manually configured
        // models selectable even when the endpoint doesn't advertise a discovery list.
        for profile in &mut settings.profiles {
            if let Some(old) = self
                .model_settings
                .profiles
                .iter()
                .find(|p| p.id == profile.id)
                && old.api_base == profile.api_base
                && old.kind == profile.kind
                && old.model != profile.model
                && old.available_models == profile.available_models
                && !old.model.is_empty()
                && !profile.available_models.contains(&old.model)
            {
                profile.available_models.push(old.model.clone());
            }
        }
        let store = self.settings_store.clone();
        let mut to_save = settings.clone();
        match settings_call(store, move |store| {
            // Preserve the latest persisted pane layout written by `SaveLayout` so an
            // unrelated settings save never reopens a closed right dock after restart.
            if let Some(current) = store.load_settings()? {
                to_save.session_drawer_layouts = current.session_drawer_layouts;
                to_save.drawer_width_ratio = current.drawer_width_ratio;
            }
            store.save_settings(&to_save)
        })
        .await
        {
            Ok(()) => {
                self.apply_settings_to_base(&settings);
                let sessions: Vec<(SessionId, PathBuf)> = self
                    .sessions
                    .iter()
                    .map(|(id, session)| (id.clone(), session.workspace.clone()))
                    .collect();
                for (session_id, workspace) in sessions {
                    let mut config = self.base.clone();
                    config.workspace = workspace;
                    self.send_agent_command(session_id, UserCommand::UpdateConfig { config })
                        .await;
                }
                // MCP tools are baked into each session's registry at spawn time, so a settings
                // change only reaches sessions created afterwards if the shared tool set is
                // refreshed. The reconnect below is a no-op when the merged set is unchanged.

                self.connect_mcp_servers(&settings.mcp_servers);
                self.sync.settings_stamp = self
                    .store
                    .acp_data_root()
                    .and_then(|r| quench_core::projects::file_stamp(&r.join("settings.json")));
                self.emit(BridgeEvent::SettingsSaved { settings });
            }
            Err(error) => self.emit(BridgeEvent::SettingsSaveFailed {
                message: error.to_string(),
            }),
        }
    }

    /// Fetches available model IDs from `GET <api_base>/models` without blocking the worker loop.
    fn fetch_provider_models(&self, profile: ProviderProfile) {
        let events = self.events.clone();
        let profile_id = profile.id.clone();
        let api_key = profile.api_key.clone();
        tokio::spawn(async move {
            let outcome = fetch_provider_model_catalog(&profile, CancellationToken::new()).await;
            let event = match outcome {
                Ok(catalog) => BridgeEvent::ProviderModelsFetched {
                    profile_id,
                    models: catalog.models,
                    metadata: catalog.metadata,
                    error: None,
                },
                Err(error) => BridgeEvent::ProviderModelsFetched {
                    profile_id,
                    models: Vec::new(),
                    metadata: BTreeMap::new(),
                    error: Some(redact_api_key(&error.to_string(), &api_key)),
                },
            };
            if events.send(event).is_err() {
                tracing::debug!("bridge event stream is closed");
            }
        });
    }

    async fn change_session_execution(
        &mut self,
        session_id: SessionId,
        workspace: PathBuf,
        expected_revision: u64,
        modes: Option<(AgentMode, PermissionMode)>,
        custom: Option<Option<ModeDefinition>>,
    ) {
        let id = session_id.clone();
        let outcome=store_call(self.store.clone(),move|store|{
            let meta=store.load_meta(&id)?.ok_or_else(||CoreError::Session("Unknown conversation".into()))?;
            if meta.workspace!=workspace{return Err(CoreError::Session("The conversation's workspace changed. Reopen it before changing execution settings.".into()))}
            let mut choice=match meta.scoped_execution(){Some(e)=>e.clone(),None=>SessionExecution::bind(&meta)?};
            if let Some((agent,permission))=modes{choice.agent_mode=agent;choice.permission_mode=permission;}
            if let Some(custom)=custom{choice.custom_mode=match custom{
                None=>None, Some(selected)=>{
                    if !load_modes(Some(&workspace)).contains(&selected){return Err(CoreError::Session("The selected custom mode no longer matches its workspace definition.".into()))}
                    Some(SavedModeRef::from_mode(&selected))
                }
            };}
            store.set_execution(&id,expected_revision,choice)
        }).await;
        match outcome {
            Ok(meta) => {
                // Persist first. Only an explicit permission choice for this interactive
                // session may change a running turn. Model/default updates never do so.
                let (agent, permission) = meta.execution_modes();
                if modes.is_some()
                    && let Some(live) = self.sessions.get_mut(&session_id)
                    && live.interactive_composer
                    && live.agent_mode == agent
                    && agent != AgentMode::Goal
                    && live.permission_mode != permission
                {
                    // This FIFO barrier is answered even while a tool awaits approval.
                    // A visible save acknowledgment must mean the runner received the policy,
                    // not just that the command is sitting in its mailbox.
                    let (barrier, mut ack) = quench_core::event::IdleProbe::channel();
                    if live
                        .cmd_tx
                        .send(UserCommand::SetPermissionMode { mode: permission })
                        .is_err()
                        || live.cmd_tx.send(barrier).is_err()
                        || !matches!(
                            tokio::time::timeout(std::time::Duration::from_secs(3), ack.changed())
                                .await,
                            Ok(Ok(()))
                        )
                    {
                        self.emit(BridgeEvent::SessionUpdated { meta });
                        self.report(Some(session_id), "Permission saved, but the running session did not confirm the change. Queued messages have not been sent.");
                        return;
                    }
                    live.permission_mode = permission;
                }
                // Other config fields (including model, agent or custom mode) are next-turn only.
                // A changed/missing restrictive mode must never be replaced with "no
                // restrictions" for already accepted work. Fresh submissions fail preflight.
                if let Ok(custom_mode) = Self::resolve_custom(&meta)
                    && let Some(live) = self.sessions.get_mut(&session_id)
                {
                    let (agent, permission) = meta.execution_modes();
                    live.agent_mode = agent;
                    live.permission_mode = permission;
                    live.execution = meta.scoped_execution().cloned();
                    live.custom_mode = custom_mode;
                    let mut config = self.base.clone();
                    config.workspace = live.workspace.clone();
                    self.send_agent_command(
                        session_id.clone(),
                        UserCommand::UpdateConfig { config },
                    )
                    .await;
                }
                self.emit(BridgeEvent::SessionExecutionSaved { meta });
            }
            Err(err) => {
                let id = session_id.clone();
                if let Ok(Some(meta)) =
                    store_call(self.store.clone(), move |store| store.load_meta(&id)).await
                {
                    self.emit(BridgeEvent::SessionUpdated { meta });
                }
                self.report(Some(session_id), err.to_string());
            }
        }
    }

    /// Persist against the named conversation even when it is only being browsed. Never
    /// start an idle transcript or mutate a profile/default as a side effect of a picker.
    async fn change_session_model(
        &mut self,
        session_id: SessionId,
        target: Option<(String, String)>,
        effort: Option<ThinkingLevel>,
    ) {
        let store = self.store.clone();
        let id = session_id.clone();
        let settings = self.model_settings.clone();
        let result = store_call(store, move |store| {
            let meta = store
                .load_meta(&id)?
                .ok_or_else(|| CoreError::Session(format!("unknown session {id}")))?;
            if target.is_none()
                && meta
                    .model_selection
                    .as_ref()
                    .is_some_and(|s| !s.available(&settings))
            {
                return Err(CoreError::Session(
                    "select a replacement model before choosing a reasoning effort".into(),
                ));
            }
            let old = SessionModel::resolve(&settings, meta.model_selection.as_ref(), &meta.model);
            let (profile, model) = target
                .or_else(|| {
                    old.as_ref()
                        .map(|s| (s.profile_id.clone(), s.model.clone()))
                })
                .ok_or_else(|| CoreError::Session("no model profile is configured".into()))?;
            let choice = SessionModel::pick(
                &settings,
                &profile,
                &model,
                effort.or_else(|| old.as_ref().map(|s| s.thinking_level)),
            )
            .ok_or_else(|| {
                CoreError::Session("the selected provider or model is no longer available".into())
            })?;
            store.set_model_selection(&id, choice)
        })
        .await;
        match result {
            Ok(meta) => {
                if let Some(s) = self.sessions.get_mut(&session_id) {
                    s.selection = meta.model_selection.clone();
                    let mut config = self.base.clone();
                    config.workspace = s.workspace.clone();
                    self.send_agent_command(session_id, UserCommand::UpdateConfig { config })
                        .await;
                }
                self.emit(BridgeEvent::SessionUpdated { meta });
            }
            Err(error) => self.emit(BridgeEvent::SettingsSaveFailed {
                message: error.to_string(),
            }),
        }
    }

    /// Probes one provider profile without blocking the worker loop.
    fn test_connection(&self, profile: ProviderProfile) {
        let events = self.events.clone();
        let profile_id = profile.id.clone();
        let api_key = profile.api_key.clone();
        tokio::spawn(async move {
            let outcome = test_provider_connection(&profile, CancellationToken::new()).await;
            let event = match outcome {
                Ok(result) => BridgeEvent::ConnectionTestFinished {
                    profile_id,
                    ok: true,
                    message: result.message,
                    latency_ms: result.latency_ms,
                },
                Err(error) => BridgeEvent::ConnectionTestFinished {
                    profile_id,
                    ok: false,
                    message: redact_api_key(&error.to_string(), &api_key),
                    latency_ms: 0,
                },
            };
            if events.send(event).is_err() {
                tracing::debug!("bridge event stream is closed");
            }
        });
    }

    /// Merges one session worktree back into its base branch.
    async fn merge_worktree(&mut self, session_id: SessionId, options: WorktreeMergeOptions) {
        let store = self.store.clone();
        let id = session_id.clone();
        let meta = match store_call(store, move |store| store.load_meta(&id)).await {
            Ok(Some(meta)) => meta,
            Ok(None) => {
                self.report(Some(session_id), "session metadata is missing");
                return;
            }
            Err(error) => {
                self.report(Some(session_id), error.to_string());
                return;
            }
        };
        let (Some(worktree_path), Some(branch), Some(base_branch)) = (
            meta.worktree_path.clone(),
            meta.worktree_branch.clone(),
            meta.worktree_base_branch.clone(),
        ) else {
            self.report(
                Some(session_id),
                "this session is not isolated in a worktree",
            );
            return;
        };

        let repo = meta.primary_workspace.clone();
        let path = worktree_path.clone();
        let branch_for_merge = branch.clone();
        let base_for_merge = base_branch.clone();
        let outcome = worktree_call(move || {
            worktree::merge_worktree_to_base(
                &repo,
                &path,
                &branch_for_merge,
                &base_for_merge,
                &options,
            )
        })
        .await;

        match outcome {
            Ok(result) => {
                if result.cleaned_up {
                    if let Some(session) = self.sessions.remove(&session_id) {
                        session.stop().await;
                    }
                    let repo = meta.primary_workspace.clone();
                    let short_id = session_id.as_str().to_string();
                    let _ = worktree_call(move || worktree::unregister_worktree(&repo, &short_id))
                        .await;
                    let mut updated = meta;
                    updated.worktree_branch = None;
                    updated.worktree_path = None;
                    updated.worktree_base_branch = None;
                    updated.workspace = updated.primary_workspace.clone();
                    updated.execution = None;
                    updated.execution_revision = updated.execution_revision.saturating_add(1);
                    let store = self.store.clone();
                    let to_save = updated.clone();
                    if let Err(error) =
                        store_call(store, move |store| store.save_meta(&to_save)).await
                    {
                        self.report(Some(session_id.clone()), error.to_string());
                    }
                    self.emit(BridgeEvent::SessionUpdated { meta: updated });
                }
                self.emit(BridgeEvent::WorktreeMerged { session_id, result });
            }
            Err(CoreError::MainWorktreeDirty { path, status }) => {
                self.emit(BridgeEvent::WorktreeMergeMainDirty {
                    session_id,
                    path: PathBuf::from(path),
                    status,
                });
            }
            Err(CoreError::WorktreeMergeConflict {
                base_branch,
                branch,
                conflicts,
            }) => {
                self.emit(BridgeEvent::WorktreeMergeConflict {
                    session_id,
                    base_branch,
                    branch,
                    conflicts,
                });
            }
            // `WorktreeDirty` means *this* worktree still has uncommitted changes. It gets a
            // dedicated, localized branch instead of falling through to the English `Display` text
            // of the tool error.
            Err(CoreError::WorktreeDirty { path, status }) => {
                self.emit(BridgeEvent::WorktreeMergeSourceDirty {
                    session_id,
                    path: PathBuf::from(path),
                    status,
                });
            }
            Err(error) => self.report(Some(session_id), error.to_string()),
        }
    }
    fn sync_webui_catalog(&self) {
        let Some(hub) = self.webui_hub.lock().ok().and_then(|g| g.clone()) else {
            return;
        };
        let mut models = Vec::new();
        let mut seen_models = HashSet::new();
        for profile in &self.model_settings.profiles {
            let candidates: Vec<&str> = if profile.available_models.is_empty() {
                vec![profile.model.as_str()]
            } else {
                profile
                    .available_models
                    .iter()
                    .map(String::as_str)
                    .collect()
            };
            for model in candidates {
                let trimmed = model.trim();
                if trimmed.is_empty()
                    || !seen_models.insert((profile.id.clone(), trimmed.to_string()))
                {
                    continue;
                }
                models.push(quench_core::WebUiModelOption {
                    profile_id: profile.id.clone(),
                    model: trimmed.to_string(),
                    label: if self.model_settings.profiles.len() > 1 {
                        format!("{} · {trimmed}", profile.name)
                    } else {
                        trimmed.to_string()
                    },
                });
            }
        }
        hub.set_models(models);
        let store = self.store.clone();
        let fallback_ws = self.base.workspace.clone();
        tokio::spawn(async move {
            let workspaces = tokio::task::spawn_blocking(move || {
                let mut seen = std::collections::BTreeSet::new();
                let mut out = Vec::new();
                let push =
                    |p: &Path,
                     seen: &mut std::collections::BTreeSet<String>,
                     out: &mut Vec<quench_core::WebUiWorkspaceOption>| {
                        let s = p.display().to_string();
                        if !s.is_empty() && seen.insert(s.clone()) {
                            let name = p
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| s.clone());
                            out.push(quench_core::WebUiWorkspaceOption { path: s, name });
                        }
                    };
                push(&fallback_ws, &mut seen, &mut out);
                if let Ok(list) = store.list_sessions() {
                    for meta in list {
                        if !meta.archived {
                            push(&meta.workspace, &mut seen, &mut out);
                        }
                    }
                }
                out
            })
            .await
            .unwrap_or_default();
            hub.set_workspaces(workspaces);
        });
    }

    async fn handle_webui_chat(&mut self, sub: WebUiChatSubmission) {
        let target_id = match sub.session_id {
            Some(id) => SessionId::new(id).ok(),
            None => match self.sessions.keys().next().cloned() {
                Some(id) => Some(id),
                None if sub.action.is_none() => {
                    // A freshly opened desktop session is a view until its first turn.
                    // Legacy LAN chat without an explicit target can still continue it.
                    store_call(self.store.clone(), |store| {
                        Ok(store
                            .list_sessions()?
                            .into_iter()
                            .find(|meta| !meta.archived && meta.parent_session_id.is_none())
                            .map(|meta| meta.id))
                    })
                    .await
                    .ok()
                    .flatten()
                }
                None => None,
            },
        };

        match sub.action {
            Some(quench_core::WebUiAction::Upload {
                workspace,
                accepted,
            }) => {
                let queued = if let Some(id) = target_id {
                    self.enqueue_webui_upload(id, &workspace, sub.prompt, sub.images)
                        .await
                } else {
                    false
                };
                let _ = accepted.send(queued);
            }
            Some(quench_core::WebUiAction::PairingChanged) => {
                if let Some(server) = &self.webui {
                    self.emit(BridgeEvent::WebUiStatusChanged {
                        status: Some(server.status()),
                        error: None,
                    });
                }
            }
            Some(quench_core::WebUiAction::Stop { .. }) => {
                if let Some(session_id) = target_id {
                    self.send_agent_command(session_id, UserCommand::CancelCurrentTurn)
                        .await;
                }
            }
            Some(quench_core::WebUiAction::Approve {
                call_id,
                allow,
                allow_session,
                reason,
                ..
            }) => {
                if let Some(session_id) = target_id {
                    let decision = if allow && allow_session {
                        quench_core::ApprovalDecision::ApproveForSession
                    } else if allow {
                        quench_core::ApprovalDecision::Approve
                    } else {
                        quench_core::ApprovalDecision::Reject { reason }
                    };
                    self.send_agent_command(
                        session_id,
                        UserCommand::RespondApproval { call_id, decision },
                    )
                    .await;
                }
            }
            Some(quench_core::WebUiAction::RenameSession {
                session_id,
                title,
                reply,
            }) => {
                let Ok(sid) = SessionId::new(session_id) else {
                    let _ = reply.send(Err("bad session id".into()));
                    return;
                };
                let id_clone = sid.clone();
                let title_clone = title.clone();
                let res = store_call(self.store.clone(), move |store| {
                    let Some(mut meta) = store.load_meta(&id_clone)? else {
                        return Err(CoreError::Session("session not found".into()));
                    };
                    meta.title = title_clone;
                    store.save_meta(&meta)?;
                    Ok(meta)
                })
                .await;
                match res {
                    Ok(meta) => {
                        self.emit(BridgeEvent::SessionUpdated { meta });
                        let _ = reply.send(Ok(()));
                    }
                    Err(err) => {
                        let _ = reply.send(Err(err.to_string()));
                    }
                }
            }
            Some(quench_core::WebUiAction::DeleteSession { session_id, reply }) => {
                let Ok(sid) = SessionId::new(session_id) else {
                    let _ = reply.send(Err("bad session id".into()));
                    return;
                };
                self.delete_session(sid, false).await;
                let _ = reply.send(Ok(()));
            }
            Some(quench_core::WebUiAction::TogglePin {
                session_id,
                pinned,
                reply,
            }) => {
                let Ok(sid) = SessionId::new(session_id) else {
                    let _ = reply.send(Err("bad session id".into()));
                    return;
                };
                let res = store_call(self.store.clone(), move |store| {
                    let Some(mut meta) = store.load_meta(&sid)? else {
                        return Err(CoreError::Session("session not found".into()));
                    };
                    meta.pinned = pinned;
                    store.save_meta(&meta)?;
                    Ok(meta)
                })
                .await;
                match res {
                    Ok(meta) => {
                        self.emit(BridgeEvent::SessionUpdated { meta });
                        let _ = reply.send(Ok(()));
                    }
                    Err(err) => {
                        let _ = reply.send(Err(err.to_string()));
                    }
                }
            }
            Some(quench_core::WebUiAction::SetArchived {
                session_id,
                archived,
                reply,
            }) => {
                let Ok(sid) = SessionId::new(session_id) else {
                    let _ = reply.send(Err("bad session id".into()));
                    return;
                };
                self.set_session_archived(sid, archived).await;
                let _ = reply.send(Ok(()));
            }
            Some(quench_core::WebUiAction::Compact { .. }) => {
                if let Some(session_id) = target_id {
                    self.send_agent_command(session_id, UserCommand::CompactConversation)
                        .await;
                }
            }
            Some(quench_core::WebUiAction::SetModes {
                agent_mode,
                permission_mode,
                thinking_level,
                ..
            }) => {
                if let Some(session_id) = target_id {
                    let next_agent =
                        agent_mode.and_then(|raw| match raw.to_ascii_lowercase().as_str() {
                            "plan" => Some(AgentMode::Plan),
                            "goal" => Some(AgentMode::Goal),
                            "agent" => Some(AgentMode::Agent),
                            _ => None,
                        });
                    let next_perm =
                        permission_mode.and_then(|raw| match raw.to_ascii_lowercase().as_str() {
                            "ask" => Some(PermissionMode::Ask),
                            "accept_edits" | "acceptedits" => Some(PermissionMode::AcceptEdits),
                            "auto" => Some(PermissionMode::Auto),
                            _ => None,
                        });
                    if next_agent.is_some() || next_perm.is_some() {
                        let id = session_id.clone();
                        if let Ok(Some(meta)) =
                            store_call(self.store.clone(), move |store| store.load_meta(&id)).await
                        {
                            let (cur_agent, cur_perm) = meta.execution_modes();
                            let agent = next_agent.unwrap_or(cur_agent);
                            let perm = next_perm.unwrap_or(cur_perm);
                            self.change_session_execution(
                                session_id.clone(),
                                meta.workspace,
                                meta.execution_revision,
                                Some((agent, perm)),
                                None,
                            )
                            .await;
                        }
                    }
                    if let Some(raw) = thinking_level {
                        let level = match raw.to_ascii_lowercase().as_str() {
                            "off" | "none" => Some(ThinkingLevel::Off),
                            "low" => Some(ThinkingLevel::Low),
                            "medium" | "med" => Some(ThinkingLevel::Medium),
                            "high" => Some(ThinkingLevel::High),
                            _ => None,
                        };
                        if let Some(level) = level {
                            self.change_session_model(session_id, None, Some(level))
                                .await;
                        }
                    }
                }
            }
            Some(quench_core::WebUiAction::RewindTurn {
                session_id,
                turn,
                resend,
            }) => {
                let Ok(sid) = SessionId::new(session_id) else {
                    return;
                };
                if let Some(session) = self.sessions.remove(&sid) {
                    session.stop().await;
                }
                let id_copy = sid.clone();
                let rewound = store_call(self.store.clone(), move |store| {
                    store.rewind_to_turn(&id_copy, turn)
                })
                .await;
                if let Ok(quench_core::RewindResult {
                    meta,
                    kept_records,
                    rewound_user_message,
                    ..
                }) = rewound
                {
                    let _ = self.spawn_session(&meta, &kept_records);
                    let (prompt, images) = match rewound_user_message {
                        SessionRecord::UserMessage {
                            content, images, ..
                        }
                        | SessionRecord::Supplement {
                            content, images, ..
                        } => (content, images),
                        _ => (String::new(), Vec::new()),
                    };
                    self.emit(BridgeEvent::SessionUpdated { meta: meta.clone() });
                    self.emit(BridgeEvent::TurnRewound {
                        retry_ticket: None,
                        session_id: sid.clone(),
                        meta,
                        records: kept_records,
                        prompt: prompt.clone(),
                        images: images.clone(),
                        restore_draft: false,
                        resend: false,
                        rollback_outcome: None,
                        snapshots: Vec::new(),
                    });
                    if let Some(hub) = self.webui_hub.lock().ok().and_then(|g| g.clone()) {
                        hub.notify_sessions_changed();
                    }
                    if resend && (!prompt.is_empty() || !images.is_empty()) {
                        self.send_agent_command(
                            sid,
                            UserCommand::SendMessage {
                                content: prompt,
                                images,
                            },
                        )
                        .await;
                    }
                }
            }
            Some(quench_core::WebUiAction::LoadAcp { session_id, reply }) => {
                let Ok(sid) = SessionId::new(session_id) else {
                    let _ = reply.send(None);
                    return;
                };
                let store = self.store.clone();
                let acp_root = self.store.acp_data_root();
                let base = self.base.clone();
                let settings = self.model_settings.clone();
                let overview = tokio::task::spawn_blocking(move || {
                    let meta = store.load_meta(&sid).ok()??;
                    if meta
                        .model_selection
                        .as_ref()
                        .is_some_and(|s| !s.available(&settings))
                    {
                        return None;
                    }
                    let config = Self::config_for_session(&base, &settings, &meta);
                    let mut acp_cfg = config.acp.clone();
                    acp_cfg.model_context_limit = config.effective_context_window_tokens() as usize;
                    let system_prompt = config.full_system_prompt();
                    let records = store.load_records(&sid).ok()?;
                    let conversation = quench_core::rebuild_conversation(&system_prompt, &records);
                    let cores = quench_core::acp::quench_messages_to_core(conversation.messages());
                    let acp_store = acp_root
                        .and_then(|root| quench_core::acp::AcpStore::open(root).ok())
                        .or_else(|| {
                            quench_core::data_root()
                                .ok()
                                .and_then(|root| quench_core::acp::AcpStore::open(root).ok())
                        });
                    let mut env = acp_store
                        .and_then(|s| s.load(&sid).ok())
                        .unwrap_or_default();
                    quench_core::acp::assign_refs(
                        &cores,
                        &mut env.state,
                        |m| {
                            quench_core::acp::is_rendered_summary_message(m)
                                || quench_core::acp::is_retrieved_message_id(&m.id)
                        },
                        |_| false,
                    );
                    let pruned = quench_core::acp::prune(&cores, &env.state);
                    let token_count: usize = pruned
                        .iter()
                        .map(quench_core::acp::count_message_tokens)
                        .sum();
                    Some(quench_core::acp::build_status_overview(
                        &env.state,
                        &pruned,
                        token_count,
                        &acp_cfg,
                    ))
                })
                .await
                .unwrap_or(None);
                let _ = reply.send(overview);
            }
            Some(quench_core::WebUiAction::SwitchModel {
                session_id: explicit_sid,
                model,
            }) => {
                let resolved_id = explicit_sid
                    .and_then(|id| SessionId::new(id).ok())
                    .or(target_id);
                if let Some(session_id) = resolved_id {
                    let profile = self
                        .model_settings
                        .profiles
                        .iter()
                        .find(|p| {
                            p.model == model || p.available_models.iter().any(|m| m == &model)
                        })
                        .map(|p| p.id.clone())
                        .or_else(|| {
                            self.sessions.get(&session_id).and_then(|s| {
                                SessionModel::resolve(
                                    &self.model_settings,
                                    s.selection.as_ref(),
                                    &s.model,
                                )
                                .map(|m| m.profile_id)
                            })
                        })
                        .or_else(|| self.model_settings.active_profile_id.clone());
                    if let Some(profile) = profile {
                        self.change_session_model(session_id, Some((profile, model)), None)
                            .await;
                    }
                }
            }
            Some(quench_core::WebUiAction::NewSession {
                workspace,
                title,
                reply,
            }) => {
                let ws_path = workspace
                    .map(PathBuf::from)
                    .filter(|p| p.is_dir())
                    .unwrap_or_else(|| self.base.workspace.clone());
                let session_id = SessionId::generate();
                let title = title.unwrap_or_else(|| DEFAULT_SESSION_TITLE.to_string());
                let meta =
                    SessionMeta::new(session_id.clone(), title, ws_path, self.base.model.clone());
                let save_meta = meta.clone();
                let saved = store_call(self.store.clone(), move |store| {
                    store.save_meta(&save_meta)?;
                    Ok(())
                })
                .await;
                match saved {
                    Ok(()) => {
                        self.emit(BridgeEvent::SessionCreated { meta });
                        self.sync_webui_catalog();
                        let _ = reply.send(Ok(session_id.as_str().to_string()));
                    }
                    Err(err) => {
                        let _ = reply.send(Err(err.to_string()));
                    }
                }
            }
            _ => {
                if let Some(session_id) = target_id {
                    self.send_agent_command(
                        session_id,
                        UserCommand::SendMessage {
                            content: sub.prompt,
                            images: sub.images,
                        },
                    )
                    .await;
                }
            }
        }
    }

    fn scheduled_snapshot(
        &self,
        tasks: Vec<ScheduledTask>,
        runs: Vec<ScheduledRunRecord>,
    ) -> BridgeEvent {
        BridgeEvent::ScheduledTasksLoaded {
            tasks,
            runs,
            owned_running_sessions: self
                .scheduled_inflight
                .values()
                .filter_map(|run| run.session_id.clone())
                .collect(),
        }
    }

    async fn load_scheduled_tasks(&self) {
        let Some(store) = self.scheduled_store.clone() else {
            return;
        };
        match tokio::task::spawn_blocking(move || {
            Ok::<_, CoreError>((store.load_tasks()?, store.load_runs(None)?))
        })
        .await
        {
            Ok(Ok((tasks, runs))) => self.emit(self.scheduled_snapshot(tasks, runs)),
            Ok(Err(err)) => self.report(None, err.to_string()),
            Err(err) => self.report(None, err.to_string()),
        }
    }

    async fn enqueue_webui_upload(
        &mut self,
        session_id: SessionId,
        workspace: &Path,
        content: String,
        images: Vec<String>,
    ) -> bool {
        let id = session_id.clone();
        let Ok(Some(meta)) =
            store_call(self.store.clone(), move |store| store.load_meta(&id)).await
        else {
            return false;
        };
        if meta.archived
            || meta.workspace.as_path() != workspace
            || meta
                .model_selection
                .as_ref()
                .is_some_and(|s| !s.available(&self.model_settings))
        {
            return false;
        }
        if let Err(error) = self.validate_live_scope(&meta) {
            self.report(Some(session_id), error.to_string());
            return false;
        }
        if !self.sessions.contains_key(&session_id) {
            let id = session_id.clone();
            let Ok(records) =
                store_call(self.store.clone(), move |store| store.load_records(&id)).await
            else {
                return false;
            };
            if let Err(error) = self.spawn_session(&meta, &records) {
                self.report(Some(session_id), error.to_string());
                return false;
            }
        }
        self.sessions.get(&session_id).is_some_and(|session| {
            session.workspace.as_path() == workspace
                && session
                    .cmd_tx
                    .send(UserCommand::SendMessage { content, images })
                    .is_ok()
        })
    }

    async fn tick_scheduler(&mut self) {
        let Some(store) = self.scheduled_store.clone() else {
            return;
        };
        let Ok(Ok(tasks)) = tokio::task::spawn_blocking(move || store.load_tasks()).await else {
            return;
        };
        let now = now_epoch_ms();
        for task in tasks {
            if task.is_due(now) {
                self.trigger_scheduled_task(task).await;
            }
        }
    }

    async fn trigger_scheduled_task(&mut self, task: ScheduledTask) {
        if self.scheduled_inflight.contains_key(&task.id) {
            return;
        }
        let session_id = SessionId::generate();
        let run = ScheduledRunRecord {
            id: format!("run-{}", session_id.as_str()),
            task_id: task.id.clone(),
            task_name: task.name.clone(),
            started_at_ms: now_epoch_ms(),
            duration_ms: 0,
            status: "running".into(),
            session_id: None,
            summary: String::new(),
        };
        // Fail closed: do not launch if the start could not be recorded.
        if !self.save_scheduled_run(run.clone()).await {
            return;
        }
        if let Err(err) = self
            .start_scheduled_session(&task, session_id, run.clone())
            .await
        {
            let mut failed = self.scheduled_inflight.remove(&task.id).unwrap_or(run);
            failed.status = "failed".into();
            failed.duration_ms = now_epoch_ms().saturating_sub(failed.started_at_ms);
            failed.summary = err.to_string().chars().take(400).collect();
            self.save_scheduled_run(failed).await;
        }
    }

    async fn start_scheduled_session(
        &mut self,
        task: &ScheduledTask,
        session_id: SessionId,
        mut run: ScheduledRunRecord,
    ) -> Result<(), CoreError> {
        if task.prompt.trim().is_empty() {
            return Err(CoreError::Config("Scheduled task prompt is empty.".into()));
        }
        let workspace = task.workspace.clone();
        let requested = workspace.clone();
        tokio::task::spawn_blocking(move || WorkspaceRoot::new(&requested))
            .await
            .map_err(|error| CoreError::Config(error.to_string()))?
            .map_err(|error| CoreError::Config(error.to_string()))?;
        let config = task.run_config(&self.base);
        let meta = SessionMeta::new(
            session_id.clone(),
            format!("[Scheduled] {}", task.name),
            workspace,
            config.model.clone(),
        );
        let meta_for_store = meta.clone();
        store_call(self.store.clone(), move |store| {
            store.save_meta(&meta_for_store)
        })
        .await?;
        self.emit(BridgeEvent::SessionUpdated { meta: meta.clone() });
        run.session_id = Some(session_id.as_str().to_owned());
        self.scheduled_inflight.insert(task.id.clone(), run.clone());
        if !self.save_scheduled_run(run.clone()).await {
            return Err(CoreError::Config(
                "Could not record scheduled session.".into(),
            ));
        }
        self.spawn_session_with_config(&meta, &[], config, Some(run))?;
        let session = self
            .sessions
            .get(&session_id)
            .ok_or_else(|| CoreError::Session("Scheduled session did not start.".into()))?;
        session
            .cmd_tx
            .send(UserCommand::SendMessage {
                content: task.prompt.clone(),
                images: Vec::new(),
            })
            .map_err(|_| {
                CoreError::Session("Scheduled session stopped before receiving the prompt.".into())
            })?;
        Ok(())
    }

    async fn finish_scheduled_run(&mut self, run: ScheduledRunRecord) {
        if self
            .scheduled_inflight
            .get(&run.task_id)
            .is_some_and(|active| active.id == run.id)
        {
            self.scheduled_inflight.remove(&run.task_id);
            self.save_scheduled_run(run).await;
        }
    }

    async fn save_scheduled_run(&self, run: ScheduledRunRecord) -> bool {
        let Some(store) = self.scheduled_store.clone() else {
            return false;
        };
        let update = tokio::task::spawn_blocking(move || {
            let tasks = store.save_run_state(run)?;
            let runs = store.load_runs(None)?;
            Ok::<_, CoreError>((tasks, runs))
        })
        .await;
        match update {
            Ok(Ok((tasks, runs))) => {
                self.emit(self.scheduled_snapshot(tasks, runs));
                true
            }
            Ok(Err(err)) => {
                self.report(None, err.to_string());
                false
            }
            Err(err) => {
                self.report(None, err.to_string());
                false
            }
        }
    }

    async fn shutdown_all(&mut self) {
        if let Some(path) = self.drafts_path.as_deref() {
            save_composer_drafts(path, &self.composer_drafts);
        }
        if let Some(path) = self.queues_path.as_deref() {
            save_queued_prompts(path, &self.queued_prompts);
        }
        if let Some(server) = self.webui.take() {
            server.stop();
        }
        if let Some(server) = self.preview_server.take() {
            server.stop();
        }
        self.bg_tasks.stop_all();
        self.terminals.close_all();
        let sessions: Vec<RunningSession> =
            self.sessions.drain().map(|(_, session)| session).collect();
        for session in sessions {
            session.stop().await;
        }
    }
}

fn forward_agent_event_to_webui(
    hub: &quench_core::WebUiEventHub,
    session_id: &str,
    event: &AgentEvent,
) {
    match event {
        AgentEvent::StateChanged { state } => {
            let label = match state {
                quench_core::AgentState::Idle => "idle",
                quench_core::AgentState::Thinking => "thinking",
                quench_core::AgentState::AwaitingApproval => "approval",
                quench_core::AgentState::ExecutingTool => "tool",
                quench_core::AgentState::Cancelling => "cancelling",
            };
            hub.record_state(session_id, label);
        }
        AgentEvent::TextDelta { delta, .. } => {
            hub.publish_delta(session_id, delta);
        }
        AgentEvent::ToolCallRequested {
            call_id, tool_name, ..
        } => {
            hub.publish_tool(session_id, call_id, tool_name, "running");
        }
        AgentEvent::ToolCallFinished {
            call_id,
            tool_name,
            is_error,
            ..
        } => {
            hub.publish_tool(
                session_id,
                call_id,
                tool_name,
                if *is_error { "error" } else { "done" },
            );
        }
        AgentEvent::ApprovalPending { request } => {
            let (kind, title, detail, diff) = match &request.kind {
                quench_core::ApprovalKind::ToolExecution {
                    tool_name,
                    summary,
                    arguments,
                } => (
                    "tool".to_string(),
                    tool_name.clone(),
                    if summary.is_empty() {
                        serde_json::to_string_pretty(arguments).unwrap_or_default()
                    } else {
                        summary.clone()
                    },
                    None,
                ),
                quench_core::ApprovalKind::Diff { tool_name, preview } => (
                    "diff".to_string(),
                    format!("{tool_name}: {}", preview.display_path),
                    format!("+{} -{}", preview.additions, preview.deletions),
                    Some(preview.unified_diff.clone()),
                ),
                quench_core::ApprovalKind::RecoveredToolBatch { proposals } => (
                    "batch".to_string(),
                    "Review recovered tool batch".to_string(),
                    serde_json::to_string_pretty(proposals).unwrap_or_default(),
                    None,
                ),
            };
            hub.record_approval(quench_core::PendingWebUiApproval {
                session_id: session_id.to_string(),
                call_id: request.call_id.clone(),
                kind,
                title,
                detail,
                diff,
                requested_at_ms: now_epoch_ms(),
            });
        }
        AgentEvent::TurnCompleted { .. } => {
            hub.publish_turn(session_id, "completed", None);
        }
        AgentEvent::TurnCancelled { .. } => {
            hub.publish_turn(session_id, "cancelled", None);
        }
        AgentEvent::Error {
            turn_id: Some(_),
            message,
        } => {
            hub.publish_turn(session_id, "failed", Some(message));
        }
        _ => {}
    }
}

/// Stream events are lossless and ordered. Sidebar metadata is a separate, coalesced
/// refresh: slow storage must never hold the next model delta, tool event or cancel.
async fn relay_agent_events<F: std::future::Future<Output = bool>>(
    mut source: UnboundedReceiver<AgentEvent>,
    mut forward: impl FnMut(AgentEvent) -> bool,
    mut reload: impl FnMut() -> F,
) {
    let (dirty, mut pending) = tokio::sync::mpsc::channel(1);
    let events = async move {
        while let Some(event) = source.recv().await {
            let refresh = matches!(
                &event,
                AgentEvent::UsageUpdated { .. }
                    | AgentEvent::StateChanged {
                        state: quench_core::AgentState::Thinking
                    }
                    | AgentEvent::TurnCompleted { .. }
                    | AgentEvent::TurnCancelled { .. }
                    | AgentEvent::Error { .. }
            );
            if !forward(event) {
                break;
            }
            if refresh {
                let _ = dirty.try_send(());
            }
        }
    };
    // Owned by the relay future: cancelling the session drops both branches.
    let metadata = async move {
        while pending.recv().await.is_some() {
            if !reload().await {
                break;
            }
        }
    };
    tokio::join!(events, metadata);
}

/// Runs one store operation on the blocking pool.
async fn store_call<T, F>(store: Arc<dyn SessionStore>, operation: F) -> Result<T, CoreError>
where
    F: FnOnce(&dyn SessionStore) -> Result<T, CoreError> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(move || operation(store.as_ref())).await {
        Ok(result) => result,
        Err(error) => Err(CoreError::Session(format!("blocking task failed: {error}"))),
    }
}

fn project_store_error(
    result: Result<Result<Vec<ProjectRecord>, CoreError>, tokio::task::JoinError>,
) -> String {
    match result {
        Ok(Err(err)) => err.to_string(),
        Err(err) => err.to_string(),
        Ok(Ok(_)) => "unexpected project store result".to_string(),
    }
}

/// Runs one settings store operation on the blocking pool.
async fn settings_call<T, F>(store: Arc<dyn SettingsStore>, operation: F) -> Result<T, CoreError>
where
    F: FnOnce(&dyn SettingsStore) -> Result<T, CoreError> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(move || operation(store.as_ref())).await {
        Ok(result) => result,
        Err(error) => Err(CoreError::Config(format!("blocking task failed: {error}"))),
    }
}

/// Fail closed on unreadable settings rather than silently discarding a configured proxy.
async fn load_update_proxy(
    store: Arc<dyn SettingsStore>,
) -> Result<quench_core::NetworkProxyConfig, CoreError> {
    settings_call(store, |store| {
        Ok(store.load_settings()?.unwrap_or_default().proxy)
    })
    .await
}

/// Removes any plaintext occurrence of `api_key` from a provider message.
fn redact_api_key(message: &str, api_key: &str) -> String {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        return message.to_string();
    }
    message.replace(trimmed, &mask_api_key(trimmed))
}

/// Runs one git worktree operation on the blocking pool.
async fn worktree_call<T, F>(operation: F) -> Result<T, CoreError>
where
    F: FnOnce() -> Result<T, CoreError> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(operation).await {
        Ok(result) => result,
        Err(error) => Err(CoreError::Agent(format!("worktree task failed: {error}"))),
    }
}

/// Builds the `code -g` target, appending the line when there is one.
fn editor_target(path: &Path, line: Option<u32>) -> String {
    match line {
        Some(line) => format!("{}:{line}", path.display()),
        None => path.display().to_string(),
    }
}

/// Splits a configured editor command into a program plus arguments.
///
/// `{path}` and `{line}` placeholders are substituted when present; otherwise the
/// `path[:line]` target is appended as the final argument. Tokens are separated by
/// whitespace, so an executable living under a path with spaces needs a placeholder.
fn custom_editor_invocation(
    command: &str,
    path: &Path,
    line: Option<u32>,
) -> Option<(String, Vec<String>)> {
    let mut parts = command.split_whitespace();
    let program = parts.next()?.to_string();
    let tokens: Vec<String> = parts.map(str::to_string).collect();
    let path_text = path.display().to_string();
    let line_text = line.map(|line| line.to_string()).unwrap_or_default();
    if tokens
        .iter()
        .any(|token| token.contains("{path}") || token.contains("{line}"))
    {
        let args = tokens
            .into_iter()
            .map(|token| {
                token
                    .replace("{path}", &path_text)
                    .replace("{line}", &line_text)
            })
            .collect();
        Some((program, args))
    } else {
        let mut args = tokens;
        args.push(editor_target(path, line));
        Some((program, args))
    }
}

/// Spawns the user's editor without waiting for it; stdin/stdout/stderr are detached.
///
/// A configured `editor_command` is tried first and the platform defaults are used as a
/// fallback when it cannot be launched.
fn spawn_editor(path: &Path, line: Option<u32>, custom: Option<&str>) -> Result<(), String> {
    let mut last_error = String::new();
    for (program, args) in editor_candidates(path, line, custom) {
        let mut command = Command::new(&program);
        command
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match command.spawn() {
            Ok(_child) => return Ok(()),
            Err(error) => last_error = format!("{program}: {error}"),
        }
    }
    Err(format!(
        "could not open `{}` in an editor ({last_error})",
        path.display()
    ))
}

/// Returns every editor launch to attempt, the configured command first.
fn editor_candidates(
    path: &Path,
    line: Option<u32>,
    custom: Option<&str>,
) -> Vec<(String, Vec<String>)> {
    let mut candidates = Vec::new();
    if let Some(command) = custom
        && let Some(invocation) = custom_editor_invocation(command, path, line)
    {
        candidates.push(invocation);
    }
    candidates.extend(default_editor_candidates(path, line));
    candidates
}

#[cfg(windows)]
fn default_editor_candidates(path: &Path, line: Option<u32>) -> Vec<(String, Vec<String>)> {
    let target = editor_target(path, line);
    vec![
        ("code".to_string(), vec!["-g".to_string(), target.clone()]),
        (
            "code.cmd".to_string(),
            vec!["-g".to_string(), target.clone()],
        ),
        (
            "cmd".to_string(),
            vec![
                "/C".to_string(),
                "start".to_string(),
                String::new(),
                path.display().to_string(),
            ],
        ),
    ]
}

#[cfg(not(windows))]
fn default_editor_candidates(path: &Path, line: Option<u32>) -> Vec<(String, Vec<String>)> {
    let target = editor_target(path, line);
    vec![
        ("code".to_string(), vec!["-g".to_string(), target]),
        ("open".to_string(), vec![path.display().to_string()]),
        ("xdg-open".to_string(), vec![path.display().to_string()]),
    ]
}

#[cfg(windows)]
async fn open_mcp_oauth_browser(url: &str) -> Result<(), String> {
    use windows::{
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
        core::{PCWSTR, w},
    };
    let encoded: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    tokio::task::spawn_blocking(move || {
        // Launch only the already-validated HTTP(S) authorization URL, with no shell interpolation.
        let result = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(encoded.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if result.0 as isize > 32 {
            Ok(())
        } else {
            Err("Could not open the system browser for MCP OAuth".to_owned())
        }
    })
    .await
    .map_err(|_| "Could not open the system browser for MCP OAuth".to_owned())?
}

#[cfg(not(windows))]
async fn open_mcp_oauth_browser(url: &str) -> Result<(), String> {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let result = tokio::process::Command::new(program)
        .arg(url)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await;
    if result.is_ok_and(|status| status.success()) {
        Ok(())
    } else {
        Err("Could not open the system browser for MCP OAuth".to_owned())
    }
}

#[cfg(test)]
mod tests {
    mod attachment_wire;
    mod browser_sessions;
    mod controlled_retry;
    mod next_turn_model;
    mod public_search;

    #[test]
    fn default_desktop_driver_discovery_does_not_register_any_screen_or_input_tools() {
        for interactive in [false, true] {
            for enabled in [false, true] {
                for driver in [false, true] {
                    let mut tools = quench_core::ToolRegistry::default();
                    super::register_computer_capabilities(&mut tools, interactive, enabled, driver);
                    assert_eq!(tools.get("computer_driver_status").is_some(), interactive);
                    for tool in quench_core::computer_tools() {
                        let name = tool.spec().name;
                        assert_eq!(
                            tools.get(&name).is_some(),
                            interactive && enabled && driver && (cfg!(windows) || name != "scroll")
                        );
                    }
                }
            }
        }
        assert!(super::browser_capability_available(true, None));
        assert!(!super::browser_capability_available(false, None));
        assert!(!super::browser_capability_available(false, Some(" ")));
        assert!(super::browser_capability_available(
            false,
            Some("http://localhost:9222")
        ));
    }
    #[tokio::test]
    async fn reported_progress_relay_never_waits_for_metadata_or_invents_deltas() {
        use quench_core::{AgentEvent, AgentState};
        use tokio::sync::{mpsc, watch};
        let (source, input) = mpsc::unbounded_channel();
        let (ui, mut output) = mpsc::unbounded_channel();
        let (started, mut started_rx) = mpsc::unbounded_channel();
        let (release, stop) = watch::channel(false);
        let relay = tokio::spawn(super::relay_agent_events(
            input,
            move |e| ui.send(e).is_ok(),
            move || {
                let mut wait = stop.clone();
                let started = started.clone();
                async move {
                    let _ = started.send(());
                    let _ = wait.wait_for(|v| *v).await;
                    true
                }
            },
        ));
        source
            .send(AgentEvent::StateChanged {
                state: AgentState::Thinking,
            })
            .unwrap();
        started_rx.recv().await.unwrap(); // simulate a slow disk lookup already in flight
        assert!(matches!(
            output.recv().await,
            Some(AgentEvent::StateChanged { .. })
        ));
        assert!(output.try_recv().is_err(), "a quiet model is still quiet");
        for i in 0..3000 {
            source
                .send(AgentEvent::ReasoningDelta {
                    turn_id: 1,
                    delta: i.to_string(),
                })
                .unwrap();
            if i == 1499 {
                source
                    .send(AgentEvent::ToolCallRequested {
                        turn_id: 1,
                        call_id: "fixture".into(),
                        tool_name: "mock".into(),
                        arguments: serde_json::json!({}),
                    })
                    .unwrap();
            }
        }
        source
            .send(AgentEvent::TurnCancelled { turn_id: 1 })
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            for i in 0..3000 {
                assert!(matches!(output.recv().await,Some(AgentEvent::ReasoningDelta {turn_id:1,delta}) if delta==i.to_string()));
                if i == 1499 { assert!(matches!(output.recv().await,Some(AgentEvent::ToolCallRequested {..}))); }
            }
            assert!(matches!(output.recv().await,Some(AgentEvent::TurnCancelled {turn_id:1})));
        }).await.expect("UI must receive the entire stream BEFORE the blocked metadata read is released");
        drop(source);
        release.send(true).unwrap();
        relay.await.unwrap();
    }

    use std::fs;
    use std::time::Instant;

    use quench_core::{AgentConfig, SessionId, UserCommand};
    use tokio::sync::mpsc::error::TryRecvError;

    use super::*;

    #[test]
    fn voice_provider_binding_never_silently_falls_back() {
        let mut settings = settings_with_active_profile();
        let mut voice = settings.profiles[0].clone();
        voice.id = "speech".into();
        settings.profiles.push(voice);
        assert_eq!(
            voice_transcription_profile(&settings).unwrap().unwrap().id,
            "local"
        );

        settings.voice.provider_profile_id = Some("speech".into());
        assert_eq!(
            voice_transcription_profile(&settings).unwrap().unwrap().id,
            "speech"
        );

        settings.profiles.pop();
        assert!(voice_transcription_profile(&settings).is_err());
        settings.voice.use_local_whisper = true;
        assert!(voice_transcription_profile(&settings).is_ok());
    }

    #[test]
    fn auto_archive_only_includes_expired_idle_top_level_non_worktree_sessions() {
        let mut meta = SessionMeta::new(SessionId::generate(), "old", ".", "test");
        let day = 86_400_000;
        meta.updated_at_ms = day;
        let now = day * 8;
        let mut running = std::collections::HashSet::new();
        assert!(eligible_for_auto_archive(&meta, &running, now, 7));
        assert!(!eligible_for_auto_archive(&meta, &running, now - 1, 7));
        assert!(!eligible_for_auto_archive(&meta, &running, now, 0));
        assert!(!eligible_for_auto_archive(&meta, &running, now, 14));
        assert!(eligible_for_auto_archive(
            &meta,
            &running,
            now + 7 * 86_400_000,
            14
        ));
        running.insert(meta.id.clone());
        assert!(!eligible_for_auto_archive(&meta, &running, now, 7));
        running.clear();
        meta.parent_session_id = Some(SessionId::generate());
        assert!(!eligible_for_auto_archive(&meta, &running, now, 7));
        meta.parent_session_id = None;
        meta.worktree_path = Some("worktree".into());
        assert!(!eligible_for_auto_archive(&meta, &running, now, 7));
    }

    fn test_config(workspace: &Path) -> AgentConfig {
        AgentConfig::new(workspace)
            .with_model("test-model")
            .with_max_steps(2)
    }

    /// Settings with one active profile, so `LoadSettings` rebuilds the base agent config.
    fn settings_with_active_profile() -> AppSettings {
        AppSettings {
            active_profile_id: Some("local".to_string()),
            profiles: vec![ProviderProfile {
                id: "local".to_string(),
                name: "Local".to_string(),
                kind: Default::default(),
                api_base: "http://127.0.0.1:11434/v1".to_string(),
                model: "qwen2.5-coder:14b".to_string(),
                api_key: "ollama".to_string(),
                available_models: Vec::new(),
            }],
            ..AppSettings::default()
        }
    }

    fn wait_for<F>(events: &mut UnboundedReceiver<BridgeEvent>, matches: F) -> BridgeEvent
    where
        F: Fn(&BridgeEvent) -> bool,
    {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match events.try_recv() {
                Ok(event) => {
                    if matches(&event) {
                        return event;
                    }
                }
                Err(TryRecvError::Empty) => {
                    assert!(
                        Instant::now() < deadline,
                        "timed out waiting for a matching bridge event"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(TryRecvError::Disconnected) => panic!("bridge event stream closed"),
            }
        }
    }

    include!("bridge/skill_catalog_tests.rs");

    #[test]
    fn scoped_skill_group_changes_validate_exact_members_and_persist_only_preferences() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("project");
        let native = ws.join(".quench/skills/same/SKILL.md");
        let external = ws.join(".agents/skills/same/SKILL.md");
        let codex = ws.join(".codex/skills/codex/SKILL.md");
        for path in [&native, &external, &codex] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("---\nname: {}\n---\nfixture", path.display())).unwrap();
        }
        let catalog = discover_skill_summaries(&ws, &SkillScope::Workspace);
        assert_eq!(catalog.len(), 3);
        let managed = catalog.iter().find(|s| s.managed).unwrap();
        let external_row = catalog
            .iter()
            .find(|s| s.origin == SkillOrigin::PublicAgent)
            .unwrap();
        assert_ne!(managed.toggle_key, external_row.toggle_key);
        assert!(managed.diagnostic.is_some() && external_row.diagnostic.is_some());
        assert_eq!(
            external_row.origin_root,
            WorkspaceRoot::new(&ws)
                .unwrap()
                .root()
                .join(".agents/skills")
        );
        let public_keys: Vec<_> = catalog
            .iter()
            .filter(|s| !s.managed)
            .map(|s| s.toggle_key.clone())
            .collect();
        let mut disabled = vec![];
        // Global-group transaction validates exact set before changing any preference.
        assert!(
            apply_skill_preference_change(
                &ws,
                &SkillScope::Global,
                &catalog,
                Some(false),
                &public_keys[..1],
                false,
                &mut disabled
            )
            .is_err()
        );
        assert!(disabled.is_empty());
        assert!(
            apply_skill_preference_change(
                &ws,
                &SkillScope::Workspace,
                &catalog,
                Some(false),
                &public_keys,
                false,
                &mut disabled
            )
            .is_err()
        );
        assert!(disabled.is_empty());
        apply_skill_preference_change(
            &ws,
            &SkillScope::Global,
            &catalog,
            Some(false),
            &public_keys,
            false,
            &mut disabled,
        )
        .unwrap();
        assert!(SkillScope::Global.enabled_in(&ws, &disabled, &managed.toggle_key));
        assert!(
            public_keys
                .iter()
                .all(|k| !SkillScope::Global.enabled_in(&ws, &disabled, k))
        );
        assert!(
            public_keys
                .iter()
                .all(|k| SkillScope::Workspace.enabled_in(&ws, &disabled, k))
        );
        apply_skill_preference_change(
            &ws,
            &SkillScope::Global,
            &catalog,
            Some(false),
            &public_keys,
            true,
            &mut disabled,
        )
        .unwrap();
        assert!(disabled.is_empty());

        // Real command entry point exercises persistence and exact row scope without
        // reading the actual user's global skill home.
        let prefs = Arc::new(MemorySettingsStore::default());
        prefs.save_settings(&AppSettings::default()).unwrap();
        let sessions = Arc::new(FileSessionStore::open(tmp.path().join("sessions")).unwrap());
        let (bridge, mut events) =
            TokioAgentBridge::start_with_stores(test_config(&ws), sessions, prefs.clone()).unwrap();
        let cmd = |expected_disabled| BridgeCommand::SetSkillEnabled {
            workspace: ws.clone(),
            scope: SkillScope::Workspace,
            revision: 1,
            managed_group: None,
            keys: vec![external_row.toggle_key.clone()],
            enabled: false,
            expected_disabled,
        };
        bridge.send(cmd(vec![])).unwrap();
        let event = wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::SkillPreferencesSaved { .. })
        });
        assert!(matches!(
            event,
            BridgeEvent::SkillPreferencesSaved {
                disabled: Some(_),
                error: None,
                ..
            }
        ));
        let saved = prefs.load_settings().unwrap().unwrap();
        assert!(!SkillScope::Workspace.enabled_in(
            &ws,
            &saved.disabled_skills,
            &external_row.toggle_key
        ));
        assert!(SkillScope::Workspace.enabled_in(&ws, &saved.disabled_skills, &managed.toggle_key));
        bridge.send(cmd(vec![])).unwrap();
        let stale = wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::SkillPreferencesSaved { .. })
        });
        assert!(matches!(
            stale,
            BridgeEvent::SkillPreferencesSaved { error: Some(_), .. }
        ));
        assert_eq!(
            prefs.load_settings().unwrap().unwrap().disabled_skills,
            saved.disabled_skills
        );
        assert!(fs::read_to_string(external).unwrap().ends_with("fixture"));
        bridge.shutdown();
    }

    #[test]
    fn retired_manifests_are_ignored_while_standalone_workspace_skills_remain_editable() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        let plugin = ws.join(".quench/plugins/existing-pack");
        let markdown = plugin.join("skills/retain/SKILL.md");
        let manifest = plugin.join("plugin.json");
        let standalone = ws.join(".agents/skills/from-project/SKILL.md");
        for path in [&markdown, &standalone] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        let manifest_body = r#"{"schema_version":1,"name":"existing-pack","version":"1.0.0","skills":["skills/retain/SKILL.md"],"modes":["retired-mode.md"],"mcp_servers":[{"name":"pack-local","command":"disabled-fixture","disabled":true}]}"#;
        fs::write(plugin.join("retired-mode.md"), "Must not be loaded").unwrap();
        let skill_body =
            "---\nname: Preserved\ndescription: Local fixture\n---\n\nUser-modified document\n";
        fs::write(&markdown, skill_body).unwrap();
        fs::write(&manifest, manifest_body).unwrap();
        fs::write(&standalone, "# Local standalone documentation").unwrap();
        let store = Arc::new(FileSessionStore::open(tmp.path().join("sessions")).unwrap());
        let prefs = Arc::new(FileSettingsStore::open(tmp.path().join("profile")));
        let (bridge, mut events) =
            TokioAgentBridge::start_with_stores(test_config(&ws), store, prefs).unwrap();
        bridge
            .send(BridgeCommand::LoadProjectContext {
                workspace: ws.clone(),
            })
            .unwrap();
        let e = wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::ProjectContextLoaded { .. })
        });
        assert!(
            matches!(e,BridgeEvent::ProjectContextLoaded{modes,..} if !modes.iter().any(|m|m.id=="retired-mode"))
        );
        let description = "本".repeat(quench_core::MAX_SKILL_DESCRIPTION_CHARS + 5);
        bridge
            .send(BridgeCommand::SaveWorkspaceSkill {
                scope: SkillScope::Workspace,
                revision: 0,
                workspace: ws.clone(),
                existing_id: None,
                name: "My local skill".into(),
                description: description.clone(),
                body: "Local only.".into(),
            })
            .unwrap();
        let e = wait_for(&mut events, |e| matches!(e, BridgeEvent::SkillSaved { .. }));
        assert!(
            matches!(e,BridgeEvent::SkillSaved{skill_id:Some(id),error:None,..} if id=="skill:my-local-skill")
        );
        let e = wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::SkillsLoaded { .. })
        });
        let BridgeEvent::SkillsLoaded { skills, .. } = e else {
            unreachable!()
        };
        assert!(
            !skills
                .iter()
                .any(|s| s.path == markdown || s.id == "existing-pack/retain")
        );
        for id in ["skill:from-project", "skill:my-local-skill"] {
            assert!(
                skills
                    .iter()
                    .any(|s| s.id == id && s.source == SkillSource::Workspace),
                "{id}"
            );
        }
        bridge
            .send(BridgeCommand::LoadWorkspaceSkillEdit {
                scope: SkillScope::Workspace,
                revision: 0,
                workspace: ws.clone(),
                skill_id: "skill:my-local-skill".into(),
            })
            .unwrap();
        let e = wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::WorkspaceSkillEditLoaded { .. })
        });
        assert!(
            matches!(e, BridgeEvent::WorkspaceSkillEditLoaded { result: Ok((name, desc, body)), .. }
                if name == "My local skill" && desc == description && body == "Local only.")
        );
        // A manifest cannot reserve a direct MCP name. Explicit import still persists disabled.
        let preview = quench_core::preview_external_mcp_json(
            r#"{"mcpServers":{"pack-local":{"command":"never-launched","args":[]}}}"#,
        );
        bridge
            .send(BridgeCommand::ApplyMcpImport { preview })
            .unwrap();
        let saved = wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::SettingsSaved { .. })
        });
        assert!(
            matches!(saved,BridgeEvent::SettingsSaved{settings} if settings.mcp_servers.len()==1 && settings.mcp_servers[0].disabled && settings.mcp_servers[0].name=="pack-local")
        );
        let done = wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::McpImportFinished { .. })
        });
        assert!(matches!(
            done,
            BridgeEvent::McpImportFinished {
                added: 1,
                success: true,
                ..
            }
        ));
        bridge.shutdown();
        assert_eq!(fs::read_to_string(markdown).unwrap(), skill_body);
        assert_eq!(fs::read_to_string(manifest).unwrap(), manifest_body);
        assert_eq!(
            fs::read_to_string(standalone).unwrap(),
            "# Local standalone documentation"
        );
    }

    #[test]
    fn mcp_import_bridge_requires_preview_and_confirm_preserving_the_existing_profile() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let file = workspace.join("config.json");
        fs::write(&file,r#"{"servers":{"Existing":{"command":"must-not-replace"},"added":{"command":"nonexistent-import-test","args":["two words"]},"bad":{"command":false}}}"#).unwrap();
        let store = Arc::new(FileSessionStore::open(temp.path().join("sessions")).unwrap());
        let settings = Arc::new(FileSettingsStore::open(temp.path().join("profile")));
        let mut old = McpServerConfig::new("existing", "original", Vec::<String>::new());
        old.disabled = true;
        let mut initial = settings_with_active_profile();
        initial.mcp_servers = vec![old.clone()];
        settings.save_settings(&initial).unwrap();
        let (bridge, mut events) =
            TokioAgentBridge::start_with_stores(test_config(&workspace), store, settings.clone())
                .unwrap();
        bridge
            .send(BridgeCommand::ImportExternalConfigs {
                workspace: workspace.clone(),
                file: Some(file),
            })
            .unwrap();
        let BridgeEvent::McpImportPreview { preview } = wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::McpImportPreview { .. })
        }) else {
            unreachable!()
        };
        assert_eq!(settings.load_settings().unwrap().unwrap(), initial);
        let mut ui = crate::state::WorkbenchState::new(&workspace, "test-model");
        ui.settings = initial.clone();
        ui.apply_bridge_event(BridgeEvent::McpImportPreview { preview });
        let eligible = ui.mcp_import_preview.take().unwrap();
        assert_eq!(eligible.mcp_servers.len(), 1);
        assert_eq!(eligible.mcp_servers[0].name, "added");
        assert!(eligible.issues.len() >= 2);
        bridge
            .send(BridgeCommand::ApplyMcpImport { preview: eligible })
            .unwrap();
        let e = wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::McpImportFinished { .. })
        });
        assert!(matches!(
            e,
            BridgeEvent::McpImportFinished {
                added: 1,
                success: true,
                ..
            }
        ));
        let saved = settings.load_settings().unwrap().unwrap();
        assert_eq!(saved.profiles, initial.profiles);
        assert_eq!(saved.mcp_servers[0], old);
        assert_eq!(saved.mcp_servers.len(), 2);
        assert!(saved.mcp_servers[1].disabled);
        assert_eq!(saved.mcp_servers[1].args, ["two words"]);
    }

    #[test]
    fn session_preview_latest_wins_without_stalling_bridge_commands() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct ControlledStore {
            slow: SessionId,
            started: mpsc::Sender<()>,
            release: Mutex<mpsc::Receiver<()>>,
            direct_reads: AtomicUsize,
        }
        impl SessionStore for ControlledStore {
            fn list_sessions(&self) -> Result<Vec<SessionMeta>, CoreError> {
                Ok(vec![])
            }
            fn load_meta(&self, id: &SessionId) -> Result<Option<SessionMeta>, CoreError> {
                Ok(Some(SessionMeta::new(
                    id.clone(),
                    "test",
                    ".",
                    "test-model",
                )))
            }
            fn save_meta(&self, _: &SessionMeta) -> Result<(), CoreError> {
                Ok(())
            }
            fn append_record(&self, _: &SessionId, _: &SessionRecord) -> Result<(), CoreError> {
                Ok(())
            }
            fn load_records(&self, _: &SessionId) -> Result<Vec<SessionRecord>, CoreError> {
                self.direct_reads.fetch_add(1, Ordering::SeqCst);
                Ok(vec![])
            }
            fn load_records_while(
                &self,
                id: &SessionId,
                keep_going: &dyn Fn() -> bool,
            ) -> Result<Option<Vec<SessionRecord>>, CoreError> {
                if id == &self.slow {
                    self.started.send(()).unwrap();
                    self.release
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap();
                }
                if !keep_going() {
                    return Ok(None);
                }
                Ok(Some(vec![SessionRecord::UserMessage {
                    timestamp_ms: 1,
                    turn_id: 1,
                    content: id.to_string(),
                    images: vec![],
                }]))
            }
            fn rename_session(&self, id: &SessionId, _: &str) -> Result<SessionMeta, CoreError> {
                Ok(self.load_meta(id)?.unwrap())
            }
            fn delete_session(&self, _: &SessionId) -> Result<(), CoreError> {
                Ok(())
            }
        }
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let slow = SessionId::new("preview-slow").unwrap();
        let latest = SessionId::new("preview-latest").unwrap();
        let store = Arc::new(ControlledStore {
            slow: slow.clone(),
            started: started_tx,
            release: Mutex::new(release_rx),
            direct_reads: AtomicUsize::new(0),
        });
        let temp = tempfile::tempdir().unwrap();
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(temp.path()), store.clone()).unwrap();
        bridge.preview_session(Some((slow, 1)));
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        bridge.send(BridgeCommand::LoadSettings).unwrap();
        // The UI's next action is serviced even while the previous transcript read is parked.
        wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::SettingsLoaded { .. })
        });
        bridge.preview_session(Some((SessionId::new("preview-intermediate").unwrap(), 2)));
        bridge.preview_session(None); // a warm click cancels the pending intermediate read
        bridge.preview_session(Some((latest.clone(), 3)));
        release_tx.send(()).unwrap();
        let preview = wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::SessionPreview { .. })
        });
        match preview {
            BridgeEvent::SessionPreview {
                session_id,
                request: 3,
                result: Ok(prepared),
            } => {
                assert_eq!(session_id, latest);
                assert!(matches!(&prepared.state.items[0],
                    crate::state::TimelineItem::UserMessage { text, .. } if text == latest.as_str()));
            }
            other => panic!("stale or failed preview: {other:?}"),
        }
        assert_eq!(store.direct_reads.load(Ordering::SeqCst), 0);
        bridge.shutdown();
    }

    #[test]
    fn scheduled_task_uses_its_own_session_and_records_runtime_result() {
        use std::io::{BufRead, BufReader, Read, Write};
        let temp = tempfile::tempdir().unwrap();
        let scheduled = ScheduledStore::open(temp.path().join("scheduler"));
        let sessions = Arc::new(FileSessionStore::open(temp.path().join("sessions")).unwrap());
        let existing = SessionMeta::new(
            SessionId::generate(),
            "Keep existing",
            temp.path().to_owned(),
            "other",
        );
        sessions.save_meta(&existing).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut config = test_config(temp.path()).with_api_base(format!("http://{addr}/v1"));
        config.api_key = "test-key".into();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(parsed["model"], "scheduled-model");
            assert!(parsed.to_string().contains("scheduled prompt only"));
            let payload = "data: {\"choices\":[{\"delta\":{\"content\":\"scheduled response\"}}]}\n\ndata: [DONE]\n\n";
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len()).unwrap();
        });
        let task = ScheduledTask {
            id: "one".into(),
            name: "Automation".into(),
            workspace: temp.path().to_owned(),
            prompt: "scheduled prompt only".into(),
            interval_minutes: 60,
            cron: None,
            model_override: Some("scheduled-model".into()),
            agent_mode: Some(quench_core::AgentMode::Agent),
            permission_mode: Some(PermissionMode::Ask),
            enabled: false,
            last_run_ms: None,
            last_status: None,
        };
        scheduled.upsert_task(task).unwrap();
        let (bridge, mut events) = TokioAgentBridge::start_with_scheduler(
            config,
            sessions.clone(),
            Arc::new(MemorySettingsStore::default()),
            Some(scheduled.clone()),
            None,
        )
        .unwrap();
        bridge
            .send(BridgeCommand::RunScheduledTaskNow { id: "one".into() })
            .unwrap();
        let finished = wait_for(&mut events, |event| {
            matches!(
                event,
                BridgeEvent::ScheduledTasksLoaded { runs, .. } if runs.first().is_some_and(|run| run.status == "completed")
            )
        });
        let BridgeEvent::ScheduledTasksLoaded { runs, .. } = finished else {
            unreachable!()
        };
        assert_eq!(runs.len(), 1);
        let run_session = SessionId::new(runs[0].session_id.clone().unwrap()).unwrap();
        assert_ne!(run_session, existing.id);
        assert!(sessions.load_records(&existing.id).unwrap().is_empty());
        assert_eq!(
            sessions.load_meta(&run_session).unwrap().unwrap().model,
            "scheduled-model"
        );
        server.join().unwrap();
        bridge.shutdown();
    }

    fn expect_created(events: &mut UnboundedReceiver<BridgeEvent>) -> SessionMeta {
        match wait_for(events, |event| {
            matches!(event, BridgeEvent::SessionCreated { .. })
        }) {
            BridgeEvent::SessionCreated { meta } => meta,
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn desktop_permission_default_is_an_explicit_future_only_choice_after_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("workspace");
        fs::create_dir(&ws).unwrap();
        let db = Arc::new(FileSessionStore::open(dir.path().join("history")).unwrap());
        let pref_dir = dir.path().join("settings");
        fs::create_dir(&pref_dir).unwrap();
        // A legacy runtime preference was never consent to auto-approve future desktop chats.
        let mut legacy = serde_json::to_value(AppSettings::default()).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("new_session_permission_mode");
        legacy["permission_mode"] = serde_json::json!(PermissionMode::Auto);
        fs::write(
            pref_dir.join("settings.json"),
            serde_json::to_vec(&legacy).unwrap(),
        )
        .unwrap();
        let start = || {
            let (b, mut e) = TokioAgentBridge::start_with_stores(
                test_config(&ws),
                db.clone(),
                Arc::new(FileSettingsStore::open(&pref_dir)),
            )
            .unwrap();
            b.send(BridgeCommand::LoadSettings).unwrap();
            let BridgeEvent::SettingsLoaded { settings, .. } = wait_for(&mut e, |ev| {
                matches!(ev, BridgeEvent::SettingsLoaded { .. })
            }) else {
                unreachable!()
            };
            (b, e, settings)
        };
        let new_chat = |b: &TokioAgentBridge, e: &mut UnboundedReceiver<BridgeEvent>| {
            b.send(BridgeCommand::CreateOrReuseDesktopSession {
                workspace: ws.clone(),
                current: None,
                protected: vec![],
                inherit: NewSessionDefaults::default(),
            })
            .unwrap();
            let meta = expect_created(e);
            wait_for(
                e,
                |ev| matches!(ev,BridgeEvent::SessionOpened{meta:m,..} if m.id==meta.id),
            );
            meta
        };
        let save = |b: &TokioAgentBridge, e: &mut UnboundedReceiver<BridgeEvent>, mode| {
            b.send(BridgeCommand::SaveAgentDefaults {
                agent_mode: None,
                permission_mode: Some(mode),
                archive_days: None,
            })
            .unwrap();
            let BridgeEvent::AgentDefaultsSaved { settings } =
                wait_for(e, |ev| matches!(ev, BridgeEvent::AgentDefaultsSaved { .. }))
            else {
                unreachable!()
            };
            assert_eq!(settings.new_session_permission_mode, mode);
            assert_eq!(
                settings.permission_mode,
                PermissionMode::Auto,
                "legacy preference untouched"
            );
        };
        let (b, mut e, loaded) = start();
        assert_eq!(loaded.new_session_permission_mode, PermissionMode::Ask);
        let old = new_chat(&b, &mut e);
        assert_eq!(old.execution_modes().1, PermissionMode::Ask);
        save(&b, &mut e, PermissionMode::Auto);
        // Changing defaults must neither reuse nor rewrite old empty placeholders with different permissions.
        let fresh = new_chat(&b, &mut e);
        assert_ne!(old.id, fresh.id);
        assert_eq!(fresh.execution_modes().1, PermissionMode::Auto);
        b.send(BridgeCommand::UpdateSessionModes {
            session_id: fresh.id.clone(),
            workspace: ws.clone(),
            expected_revision: fresh.execution_revision,
            agent_mode: AgentMode::Plan,
            permission_mode: PermissionMode::Ask,
        })
        .unwrap();
        wait_for(
            &mut e,
            |ev| matches!(ev,BridgeEvent::SessionExecutionSaved{meta} if meta.id==fresh.id && meta.execution_modes()==(AgentMode::Plan,PermissionMode::Ask)),
        );
        save(&b, &mut e, PermissionMode::AcceptEdits);
        b.shutdown();
        let (b, mut e, loaded) = start();
        assert_eq!(
            loaded.new_session_permission_mode,
            PermissionMode::AcceptEdits
        );
        for (id, expected) in [
            (&old.id, (AgentMode::Agent, PermissionMode::Ask)),
            (&fresh.id, (AgentMode::Plan, PermissionMode::Ask)),
        ] {
            b.send(BridgeCommand::OpenSession {
                session_id: id.clone(),
            })
            .unwrap();
            let BridgeEvent::SessionOpened { meta, .. } = wait_for(
                &mut e,
                |ev| matches!(ev,BridgeEvent::SessionOpened{meta,..} if &meta.id==id),
            ) else {
                unreachable!()
            };
            assert_eq!(meta.execution_modes(), expected);
        }
        let third = new_chat(&b, &mut e);
        assert_eq!(
            third.execution_modes(),
            (AgentMode::Agent, PermissionMode::AcceptEdits)
        );
        let fork = db.fork_session(&third.id, "fork").unwrap();
        assert_eq!(fork.execution_modes().1, PermissionMode::Ask);
        b.shutdown();
    }

    #[test]
    fn rapid_desktop_new_chat_reuses_empty_session_and_keeps_protected_drafts() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let store = Arc::new(FileSessionStore::open(dir.path()).unwrap());
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(&workspace), store.clone()).unwrap();
        let create = |protected| BridgeCommand::CreateOrReuseDesktopSession {
            workspace: workspace.clone(),
            current: None,
            protected,
            inherit: NewSessionDefaults::default(),
        };
        bridge.send(create(Vec::new())).unwrap();
        bridge.send(create(Vec::new())).unwrap();
        let first = expect_created(&mut events);
        let reused = wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::DesktopSessionReused { .. })
        });
        assert!(
            matches!(reused, BridgeEvent::DesktopSessionReused { session_id } if session_id == first.id)
        );
        assert_eq!(store.list_sessions().unwrap().len(), 1);

        bridge.send(create(vec![first.id.clone()])).unwrap();
        bridge.send(create(vec![first.id.clone()])).unwrap();
        let second = expect_created(&mut events);
        let reused = wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::DesktopSessionReused { .. })
        });
        assert!(
            matches!(reused, BridgeEvent::DesktopSessionReused { session_id } if session_id == second.id)
        );
        assert_ne!(first.id, second.id);
        assert_eq!(store.list_sessions().unwrap().len(), 2);
        bridge.shutdown();
    }

    #[test]
    fn desktop_navigation_cold_open_prefers_viewed_chat_and_replays_without_a_turn() {
        use crate::state::{StartupNavigation, TimelineItem, WorkbenchState};
        use crate::window_placement::Tracker;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let a = root.join("project-a");
        let b = root.join("project-b");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let selected = SessionId::new("older-last-viewed").unwrap();
        let recent = SessionId::new("recently-active").unwrap();
        let store = FileSessionStore::open(root).unwrap();
        for (id, workspace, extra) in [(&selected, &a, 0), (&recent, &b, 1000)] {
            let mut meta = SessionMeta::new(id.clone(), "Named", workspace, "model");
            meta.updated_at_ms += extra;
            store.save_meta(&meta).unwrap();
            store
                .append_record(
                    id,
                    &SessionRecord::UserMessage {
                        timestamp_ms: meta.updated_at_ms,
                        turn_id: 1,
                        content: format!("saved in {id}"),
                        images: vec![],
                    },
                )
                .unwrap();
        }
        assert_eq!(store.list_sessions().unwrap()[0].id, recent);
        let writer = Tracker::start(root.into(), true).unwrap();
        writer.viewed_session(Some(recent));
        writer.viewed_session(Some(selected.clone()));
        drop(writer);
        drop(store);

        let store = Arc::new(FileSessionStore::open(root).unwrap());
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(&b), store.clone()).unwrap();
        bridge
            .send(BridgeCommand::LoadDesktopSessions {
                marker_root: Some(root.to_owned()),
                prune: true,
            })
            .unwrap();
        let event = wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::DesktopSessionsLoaded { .. })
        });
        let BridgeEvent::DesktopSessionsLoaded { initial, .. } = &event else {
            unreachable!()
        };
        let initial = initial.clone();
        let mut wb = WorkbenchState::new(&b, "model");
        wb.apply_bridge_event(event);
        let mut handled = false;
        let StartupNavigation::Open(id) =
            wb.resolve_startup_selection(&mut handled, initial.clone())
        else {
            panic!("expected startup target")
        };
        assert_eq!(id, selected);
        wb.select_session(&id).unwrap();
        assert_eq!(wb.active_meta().unwrap().workspace, a);
        assert_eq!(
            wb.resolve_startup_selection(&mut handled, initial),
            StartupNavigation::Keep
        );
        bridge.preview_session(Some((id.clone(), 1)));
        let preview = wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::SessionPreview { .. })
        });
        let BridgeEvent::SessionPreview {
            session_id,
            request: 1,
            result: Ok(prepared),
        } = preview
        else {
            panic!("cold preview failed")
        };
        assert_eq!(session_id, selected);
        assert!(
            matches!(&prepared.state.items[0], TimelineItem::UserMessage {text,..} if text == &format!("saved in {selected}"))
        );
        bridge.shutdown();
        assert_eq!(store.list_sessions().unwrap().len(), 2);
        assert_eq!(store.load_records(&id).unwrap().len(), 1);
    }

    #[test]
    fn desktop_navigation_restores_the_viewed_chat_before_auto_archive() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let store = Arc::new(FileSessionStore::open(root).unwrap());
        let save_old = |id: &str| {
            let mut meta = SessionMeta::new(SessionId::new(id).unwrap(), "Named", root, "model");
            meta.updated_at_ms = 1;
            store.save_meta(&meta).unwrap();
            meta.id
        };
        let viewed = save_old("last-viewed");
        let other = save_old("also-old");
        let writer = crate::window_placement::Tracker::start(root.into(), true).unwrap();
        writer.viewed_session(Some(viewed.clone()));
        drop(writer);
        let prefs = Arc::new(MemorySettingsStore::default());
        prefs
            .save_settings(&AppSettings {
                session_auto_archive_days: Some(7),
                ..Default::default()
            })
            .unwrap();
        let (bridge, mut events) =
            TokioAgentBridge::start_with_stores(test_config(root), store.clone(), prefs).unwrap();
        bridge
            .send(BridgeCommand::LoadDesktopSessions {
                marker_root: Some(root.into()),
                prune: true,
            })
            .unwrap();
        let event = wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::DesktopSessionsLoaded { .. })
        });
        assert!(
            matches!(event, BridgeEvent::DesktopSessionsLoaded { initial: Some(id), .. } if id == viewed)
        );
        assert!(!store.load_meta(&viewed).unwrap().unwrap().archived);
        assert!(store.load_meta(&other).unwrap().unwrap().archived);
        bridge.shutdown();
    }

    #[test]
    fn desktop_navigation_missing_archived_and_unreachable_targets_fall_back_or_stay_empty() {
        use crate::state::{StartupNavigation, WorkbenchState};
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path();
        let store = Arc::new(FileSessionStore::open(workspace).unwrap());
        let saved = |id: &str, path: &Path, archived: bool| {
            let mut m = SessionMeta::new(SessionId::new(id).unwrap(), "saved", path, "model");
            m.archived = archived;
            store.save_meta(&m).unwrap();
            m.id
        };
        let valid = saved("reachable", workspace, false);
        let mut worker = SessionMeta::new(
            SessionId::new("newest-worker").unwrap(),
            "worker",
            workspace,
            "model",
        )
        .with_parent(&valid);
        worker.updated_at_ms += 1000;
        store.save_meta(&worker).unwrap();
        let archived = saved("archived", workspace, true);
        let absent = saved("moved", &workspace.join("missing"), false);
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(workspace), store.clone()).unwrap();
        for (preferred, expected) in [
            (Some(archived), &valid),
            (Some(absent), &valid),
            (Some(SessionId::new("deleted").unwrap()), &valid),
            (None, &valid),
            (Some(worker.id.clone()), &worker.id),
        ] {
            let writer = crate::window_placement::Tracker::start(workspace.into(), true).unwrap();
            writer.viewed_session(preferred);
            drop(writer);
            bridge
                .send(BridgeCommand::LoadDesktopSessions {
                    marker_root: Some(workspace.to_owned()),
                    prune: false,
                })
                .unwrap();
            let event = wait_for(&mut events, |e| {
                matches!(e, BridgeEvent::DesktopSessionsLoaded { .. })
            });
            assert!(
                matches!(event, BridgeEvent::DesktopSessionsLoaded {initial:Some(id),..} if &id == expected)
            );
        }
        store.delete_session(&valid).unwrap();
        let writer = crate::window_placement::Tracker::start(workspace.into(), true).unwrap();
        writer.viewed_session(Some(valid));
        drop(writer);
        bridge
            .send(BridgeCommand::LoadDesktopSessions {
                marker_root: Some(workspace.to_owned()),
                prune: false,
            })
            .unwrap();
        let event = wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::DesktopSessionsLoaded { .. })
        });
        assert!(matches!(
            event,
            BridgeEvent::DesktopSessionsLoaded { initial: None, .. }
        ));
        let mut wb = WorkbenchState::new(workspace, "model");
        wb.apply_bridge_event(event);
        assert_eq!(
            wb.resolve_startup_selection(&mut false, None),
            StartupNavigation::Welcome
        );
        // A pending explicit New/Fork wins even before its SessionCreated arrives.
        assert_eq!(
            wb.resolve_startup_selection(&mut true, None),
            StartupNavigation::Keep
        );
        let fresh = SessionMeta::new(
            SessionId::new("just-created").unwrap(),
            "fresh",
            workspace,
            "model",
        );
        wb.apply_bridge_event(BridgeEvent::SessionCreated {
            meta: fresh.clone(),
        });
        wb.apply_bridge_event(BridgeEvent::DesktopSessionsLoaded {
            sessions: vec![],
            initial: None,
        });
        assert_eq!(wb.active_session_id.as_ref(), Some(&fresh.id));
        assert_eq!(
            wb.resolve_startup_selection(&mut false, None),
            StartupNavigation::Keep
        );
        bridge.shutdown();
    }

    #[test]
    fn turn_actions_open_independent_history_before_replaying_the_request() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let store = Arc::new(FileSessionStore::open(dir.path()).unwrap());
        let source = SessionId::new("s-original").unwrap();
        store
            .save_meta(&SessionMeta::new(
                source.clone(),
                "example",
                &workspace,
                "model",
            ))
            .unwrap();
        for turn_id in 1..=3 {
            store
                .append_record(
                    &source,
                    &SessionRecord::UserMessage {
                        turn_id,
                        timestamp_ms: 1,
                        content: format!("prompt {turn_id}"),
                        images: vec![],
                    },
                )
                .unwrap();
            store
                .append_record(
                    &source,
                    &SessionRecord::AssistantMessage {
                        turn_id,
                        timestamp_ms: 2,
                        content: format!("answer {turn_id}"),
                        reasoning_content: None,
                        tool_calls: vec![],
                    },
                )
                .unwrap();
        }
        let before = store.load_records(&source).unwrap();
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(&workspace), store.clone()).unwrap();
        for action in [TurnAction::Edit, TurnAction::Regenerate, TurnAction::Branch] {
            bridge
                .send(BridgeCommand::ForkTurn {
                    session_id: source.clone(),
                    turn: 1,
                    action,
                })
                .unwrap();
            let opened = wait_for(&mut events, |e| {
                matches!(
                    e,
                    BridgeEvent::SessionOpened { .. }
                        | BridgeEvent::TurnForked { .. }
                        | BridgeEvent::Error { .. }
                )
            });
            let BridgeEvent::SessionOpened { meta, records } = opened else {
                panic!("expected opened session")
            };
            assert_ne!(meta.id, source);
            let len = if action == TurnAction::Branch { 4 } else { 2 };
            assert_eq!(records, before[..len]);
            let fork = wait_for(&mut events, |e| matches!(e, BridgeEvent::TurnForked { .. }));
            assert!(
                matches!(fork,BridgeEvent::TurnForked{source:id, session_id,action:mode, prompt,..}
                if id==source && session_id==meta.id && mode==action && prompt=="prompt 2")
            );
        }
        assert_eq!(store.load_records(&source).unwrap(), before);
        assert_eq!(store.list_sessions().unwrap().len(), 4);
    }

    #[test]
    fn rewind_turn_edits_in_place_and_optionally_rolls_back_files() {
        let store_dir = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let store = Arc::new(FileSessionStore::open(store_dir.path()).unwrap());
        let source = SessionId::generate();
        store
            .save_meta(&SessionMeta::new(
                source.clone(),
                "original",
                workspace.path(),
                "mock",
            ))
            .unwrap();
        for (turn_id, prompt, reply) in [
            (1, "prompt 1", "reply 1"),
            (2, "prompt 2", "reply 2"),
            (3, "prompt 3", "reply 3"),
        ] {
            store
                .append_record(
                    &source,
                    &SessionRecord::UserMessage {
                        timestamp_ms: turn_id * 10,
                        turn_id,
                        content: prompt.into(),
                        images: Vec::new(),
                    },
                )
                .unwrap();
            store
                .append_record(
                    &source,
                    &SessionRecord::AssistantMessage {
                        timestamp_ms: turn_id * 10 + 1,
                        turn_id,
                        content: reply.into(),
                        reasoning_content: None,
                        tool_calls: Vec::new(),
                    },
                )
                .unwrap();
        }
        // Record real file snapshots for turns 2 and 3 inside the store's sibling snapshots dir.
        let ws_root = WorkspaceRoot::new(workspace.path()).unwrap();
        let snap_store = SnapshotStore::open(store.snapshots_dir().unwrap());
        fs::write(workspace.path().join("note.txt"), "v0").unwrap();
        let before2 = quench_core::capture_file_state(&ws_root, "note.txt").unwrap();
        fs::write(workspace.path().join("note.txt"), "v1").unwrap();
        let after2 = quench_core::capture_file_state(&ws_root, "note.txt").unwrap();
        snap_store
            .record_mutation(&source, 2, 25, "note.txt", before2, after2)
            .unwrap();

        let before3 = quench_core::capture_file_state(&ws_root, "added.txt").unwrap();
        fs::write(workspace.path().join("added.txt"), "new file").unwrap();
        let after3 = quench_core::capture_file_state(&ws_root, "added.txt").unwrap();
        snap_store
            .record_mutation(&source, 3, 35, "added.txt", before3, after3)
            .unwrap();

        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(workspace.path()), store.clone())
                .unwrap();

        // A manually rerun turn must really be the latest failed turn, not a successful one.
        store
            .append_record(
                &source,
                &SessionRecord::Error {
                    timestamp_ms: 39,
                    turn_id: Some(3),
                    message: "fixture interruption".into(),
                },
            )
            .unwrap();
        bridge
            .send(BridgeCommand::RewindTurn {
                retry_ticket: Some(40),
                expected_failure_turn: Some(2),
                session_id: source.clone(),
                turn: 2,
                rollback_files: false,
                restore_draft: false,
                resend: false,
                user_entry: false,
            })
            .unwrap();
        let rejected = wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::ManualRetryAborted { ticket: 40, .. })
        });
        assert!(matches!(
            rejected,
            BridgeEvent::ManualRetryAborted { ticket: 40, .. }
        ));
        wait_for(&mut events, |e| matches!(e, BridgeEvent::Error { .. }));
        assert_eq!(store.load_records(&source).unwrap().len(), 7);
        assert!(workspace.path().join("added.txt").exists());

        // First rewind turn 2 (0-based index 2 = prompt 3) WITHOUT file rollback: added.txt stays.
        bridge
            .send(BridgeCommand::RewindTurn {
                retry_ticket: Some(41),
                expected_failure_turn: Some(3),
                session_id: source.clone(),
                turn: 2,
                rollback_files: false,
                restore_draft: false,
                resend: false,
                user_entry: false,
            })
            .unwrap();
        let ev1 = wait_for(&mut events, |e| {
            matches!(
                e,
                BridgeEvent::TurnRewound { .. } | BridgeEvent::Error { .. }
            )
        });
        assert!(matches!(
            ev1,
            BridgeEvent::TurnRewound {
                ref session_id,
                ref records,
                ref prompt,
                retry_ticket: Some(41),
                restore_draft: false,
                rollback_outcome: None,
                ..
            } if *session_id == source && records.len() == 4 && prompt == "prompt 3"
        ));
        assert!(
            workspace.path().join("added.txt").exists(),
            "file changes must stay untouched when rollback_files is false"
        );
        assert_eq!(
            store.list_sessions().unwrap().len(),
            1,
            "in-place rewind must never fork a new session"
        );

        // Next rewind turn 1 (0-based index 1 = prompt 2) WITH file rollback + draft restore.
        bridge
            .send(BridgeCommand::RewindTurn {
                retry_ticket: None,
                expected_failure_turn: None,
                session_id: source.clone(),
                turn: 1,
                rollback_files: true,
                restore_draft: true,
                resend: false,
                user_entry: false,
            })
            .unwrap();
        let ev2 = wait_for(&mut events, |e| {
            matches!(
                e,
                BridgeEvent::TurnRewound { .. } | BridgeEvent::Error { .. }
            )
        });
        let BridgeEvent::TurnRewound {
            session_id,
            records,
            prompt,
            restore_draft,
            rollback_outcome,
            snapshots,
            ..
        } = ev2
        else {
            panic!("expected TurnRewound, got {ev2:?}");
        };
        assert_eq!(session_id, source);
        assert_eq!(records.len(), 2);
        assert_eq!(prompt, "prompt 2");
        assert!(restore_draft);
        assert!(snapshots.is_empty());
        let outcome = rollback_outcome.expect("expected file rollback outcome");
        assert_eq!(outcome.restored_files, vec!["note.txt".to_string()]);
        assert_eq!(
            fs::read_to_string(workspace.path().join("note.txt")).unwrap(),
            "v0"
        );
        assert_eq!(store.load_records(&source).unwrap().len(), 2);
        assert_eq!(store.list_sessions().unwrap().len(), 1);
    }

    #[test]
    fn duplicate_rerun_rewind_requests_only_rewind_once_and_leave_history_intact() {
        let store_dir = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let store = Arc::new(FileSessionStore::open(store_dir.path()).unwrap());
        let source = SessionId::generate();
        store
            .save_meta(&SessionMeta::new(
                source.clone(),
                "rerun guard",
                workspace.path(),
                "mock",
            ))
            .unwrap();
        for record in [
            SessionRecord::UserMessage {
                timestamp_ms: 10,
                turn_id: 1,
                content: "first".into(),
                images: Vec::new(),
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 20,
                turn_id: 1,
                content: "done".into(),
                reasoning_content: None,
                tool_calls: Vec::new(),
            },
            SessionRecord::UserMessage {
                timestamp_ms: 30,
                turn_id: 2,
                content: "deploy guide".into(),
                images: Vec::new(),
            },
            SessionRecord::Error {
                timestamp_ms: 40,
                turn_id: Some(2),
                message: "HTTP 400 request_filtered".into(),
            },
        ] {
            store.append_record(&source, &record).unwrap();
        }
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(workspace.path()), store.clone())
                .unwrap();

        for ticket in [101, 102] {
            bridge
                .send(BridgeCommand::RewindTurn {
                    retry_ticket: Some(ticket),
                    expected_failure_turn: Some(2),
                    session_id: source.clone(),
                    turn: 1,
                    rollback_files: false,
                    restore_draft: false,
                    resend: false,
                    user_entry: false,
                })
                .unwrap();
        }

        let first = wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::TurnRewound { .. })
        });
        assert!(matches!(
            first,
            BridgeEvent::TurnRewound {
                retry_ticket: Some(101),
                ref prompt,
                ref records,
                ..
            } if prompt == "deploy guide" && records.len() == 2
        ));
        let second = wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::ManualRetryAborted { ticket: 102, .. })
        });
        assert!(matches!(
            second,
            BridgeEvent::ManualRetryAborted { ticket: 102, .. }
        ));
        assert_eq!(store.load_records(&source).unwrap().len(), 2);
        assert_eq!(store.list_sessions().unwrap().len(), 1);
    }

    #[test]
    fn rewind_turn_with_resend_stays_in_same_session_and_rejects_out_of_range_turn() {
        let store_dir = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let store = Arc::new(FileSessionStore::open(store_dir.path()).unwrap());
        let source = SessionId::generate();
        store
            .save_meta(&SessionMeta::new(
                source.clone(),
                "old conversation",
                workspace.path(),
                "mock",
            ))
            .unwrap();
        for (turn_id, prompt, reply) in [
            (1, "prompt 1", "reply 1"),
            (2, "prompt 2", "reply 2"),
            (3, "prompt 3", "reply 3"),
        ] {
            store
                .append_record(
                    &source,
                    &SessionRecord::UserMessage {
                        timestamp_ms: turn_id * 10,
                        turn_id,
                        content: prompt.into(),
                        images: Vec::new(),
                    },
                )
                .unwrap();
            store
                .append_record(
                    &source,
                    &SessionRecord::AssistantMessage {
                        timestamp_ms: turn_id * 10 + 5,
                        turn_id,
                        content: reply.into(),
                        reasoning_content: None,
                        tool_calls: Vec::new(),
                    },
                )
                .unwrap();
        }
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(workspace.path()), store.clone())
                .unwrap();
        bridge
            .send(BridgeCommand::OpenSession {
                session_id: source.clone(),
            })
            .unwrap();
        wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::SessionOpened { .. })
        });

        // Out-of-range turn index must fail cleanly without stopping the session or adding duplicates.
        bridge
            .send(BridgeCommand::RewindTurn {
                session_id: source.clone(),
                retry_ticket: None,
                expected_failure_turn: None,
                turn: 99,
                rollback_files: false,
                restore_draft: false,
                resend: true,
                user_entry: false,
            })
            .unwrap();
        wait_for(&mut events, |e| matches!(e, BridgeEvent::Error { .. }));
        assert_eq!(store.load_records(&source).unwrap().len(), 6);
        assert_eq!(store.list_sessions().unwrap().len(), 1);

        // Regenerating from turn 2 (0-based index 1) rewinds in-place with `resend: true`.
        bridge
            .send(BridgeCommand::RewindTurn {
                session_id: source.clone(),
                retry_ticket: None,
                expected_failure_turn: None,
                turn: 1,
                rollback_files: false,
                restore_draft: false,
                resend: true,
                user_entry: false,
            })
            .unwrap();
        let ev = wait_for(&mut events, |e| {
            matches!(
                e,
                BridgeEvent::TurnRewound { .. } | BridgeEvent::Error { .. }
            )
        });
        assert!(matches!(
            ev,
            BridgeEvent::TurnRewound {
                ref session_id,
                ref records,
                ref prompt,
                resend: true,
                restore_draft: false,
                ..
            } if *session_id == source && records.len() == 2 && prompt == "prompt 2"
        ));
        assert_eq!(
            store.list_sessions().unwrap().len(),
            1,
            "regenerating in an old session must never create extra sessions"
        );

        // Rewinding turn 0 clears history, resets title, and still stays a single session.
        bridge
            .send(BridgeCommand::RewindTurn {
                session_id: source.clone(),
                retry_ticket: None,
                expected_failure_turn: None,
                turn: 0,
                rollback_files: false,
                restore_draft: false,
                resend: true,
                user_entry: false,
            })
            .unwrap();
        let ev0 = wait_for(&mut events, |e| {
            matches!(
                e,
                BridgeEvent::TurnRewound { .. } | BridgeEvent::Error { .. }
            )
        });
        assert!(matches!(
            ev0,
            BridgeEvent::TurnRewound {
                ref session_id,
                ref meta,
                ref records,
                ref prompt,
                resend: true,
                ..
            } if *session_id == source
                && records.is_empty()
                && prompt == "prompt 1"
                && meta.title == quench_core::session::DEFAULT_SESSION_TITLE
        ));
        assert_eq!(store.list_sessions().unwrap().len(), 1);
    }

    #[test]
    fn rewind_supplement_in_place_keeps_single_session_and_parent_prefix() {
        let store_dir = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let store = Arc::new(FileSessionStore::open(store_dir.path()).unwrap());
        let source = SessionId::generate();
        store
            .save_meta(&SessionMeta::new(
                source.clone(),
                "with supplement",
                workspace.path(),
                "mock",
            ))
            .unwrap();
        for record in [
            SessionRecord::UserMessage {
                timestamp_ms: 1,
                turn_id: 1,
                content: "turn 1".into(),
                images: vec![],
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 2,
                turn_id: 1,
                content: "step 1".into(),
                reasoning_content: None,
                tool_calls: vec![],
            },
            SessionRecord::Supplement {
                timestamp_ms: 3,
                turn_id: 1,
                content: "follow-up".into(),
                images: vec![],
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 4,
                turn_id: 1,
                content: "step 2".into(),
                reasoning_content: None,
                tool_calls: vec![],
            },
        ] {
            store.append_record(&source, &record).unwrap();
        }
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(workspace.path()), store.clone())
                .unwrap();
        bridge
            .send(BridgeCommand::OpenSession {
                session_id: source.clone(),
            })
            .unwrap();
        wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::SessionOpened { .. })
        });

        // Regenerate the mid-turn supplement (entry index 1) in-place.
        bridge
            .send(BridgeCommand::RewindTurn {
                session_id: source.clone(),
                retry_ticket: None,
                expected_failure_turn: None,
                turn: 1,
                rollback_files: false,
                restore_draft: false,
                resend: true,
                user_entry: true,
            })
            .unwrap();
        let ev = wait_for(&mut events, |e| {
            matches!(
                e,
                BridgeEvent::TurnRewound { .. } | BridgeEvent::Error { .. }
            )
        });
        assert!(matches!(
            ev,
            BridgeEvent::TurnRewound {
                ref session_id,
                ref records,
                ref prompt,
                resend: true,
                ..
            } if *session_id == source && records.len() == 2 && prompt == "follow-up"
        ));
        assert_eq!(store.list_sessions().unwrap().len(), 1);
    }

    #[test]
    fn confirmed_file_changes_recheck_contents_before_applying() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("same.rs");
        fs::write(&file, "before").unwrap();
        let req = FileRequest {
            workspace: tmp.path().to_owned(),
            owner: SessionId::generate(),
            path: "same.rs".into(),
            revision: 1,
            revert: false,
        };
        let change = FileChange::prepare(req.clone()).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "before");
        fs::write(&file, "edited").unwrap();
        assert!(change.execute().is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "edited");
        FileChange::prepare(req).unwrap().execute().unwrap();
        assert!(!file.exists());
    }

    #[test]
    fn missing_workspace_does_not_create_session() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().to_path_buf();
        let store = Arc::new(FileSessionStore::open(tmp.path()).unwrap());
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(&workspace), store.clone()).unwrap();
        bridge
            .send(BridgeCommand::CreateSession {
                workspace: workspace.join("missing"),
                title: None,
                use_worktree: false,
                inherit: NewSessionDefaults::default(),
            })
            .unwrap();
        let result = wait_for(&mut events, |e| {
            matches!(
                e,
                BridgeEvent::WorkspaceUnavailable { .. } | BridgeEvent::SessionCreated { .. }
            )
        });
        assert!(matches!(result, BridgeEvent::WorkspaceUnavailable { .. }));
        assert!(store.list_sessions().unwrap().is_empty());
    }

    #[test]
    fn palette_and_attachments_use_the_requested_workspace_on_the_bridge() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let file = workspace.join("navigator.rs");
        fs::write(&file, "fn main() {}").unwrap();
        let store = Arc::new(FileSessionStore::open(tmp.path()).unwrap());
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(&workspace), store).unwrap();
        for (revision, root) in [workspace.clone(), workspace.join("missing")]
            .into_iter()
            .enumerate()
        {
            bridge
                .send(BridgeCommand::SearchFiles {
                    workspace: root.clone(),
                    query: "navigator".into(),
                    revision: revision as u64,
                })
                .unwrap();
            let event = wait_for(&mut events, |e| {
                matches!(e, BridgeEvent::SearchResults { .. })
            });
            let BridgeEvent::SearchResults {
                workspace: result,
                files,
                revision: returned,
            } = event
            else {
                unreachable!()
            };
            assert_eq!(result, root);
            assert_eq!(returned, revision as u64);
            if revision == 0 {
                assert_eq!(files, ["navigator.rs"])
            } else {
                assert!(files.is_empty())
            }
        }
        let image = tmp.path().join("sample.gif");
        let mut raw = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 1)
            .write_to(&mut raw, image::ImageFormat::Png)
            .unwrap();
        let expected = crate::attachments::encode_image_data_url(raw.get_ref()).unwrap();
        fs::write(&image, raw.into_inner()).unwrap();
        let outside = tmp.path().join("outside.txt");
        fs::write(&outside, "not part of this project").unwrap();
        let oversized = workspace.join("oversized.jpg");
        fs::File::create(&oversized)
            .unwrap()
            .set_len(crate::attachments::MAX_IMAGE_BYTES as u64 + 1)
            .unwrap();
        let session_id = SessionId::new("s-test").unwrap();
        for images_only in [false, true] {
            bridge
                .send(BridgeCommand::PrepareAttachments {
                    session_id: session_id.clone(),
                    workspace: workspace.clone(),
                    paths: vec![
                        file.clone(),
                        image.clone(),
                        outside.clone(),
                        oversized.clone(),
                        workspace.clone(),
                    ],
                    images_only,
                })
                .unwrap();
            let event = wait_for(&mut events, |e| {
                matches!(e, BridgeEvent::AttachmentsReady { .. })
            });
            let BridgeEvent::AttachmentsReady {
                session_id: target,
                files,
                images,
                rejected,
            } = event
            else {
                unreachable!()
            };
            assert_eq!(session_id, target);
            if images_only {
                assert!(files.is_empty())
            } else {
                assert_eq!(files, ["navigator.rs"])
            }
            assert_eq!(images.as_slice(), std::slice::from_ref(&expected));
            assert!(rejected);
        }
    }

    #[test]
    fn supplement_to_dormant_session_gets_a_receipt_and_does_not_start_a_new_turn() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir_all(&workspace).unwrap();
        let store = Arc::new(FileSessionStore::open(root.path().join("sessions")).unwrap());
        let id = SessionId::new("dormant").unwrap();
        store
            .save_meta(&SessionMeta::new(id.clone(), "dormant", &workspace, "mock"))
            .unwrap();
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(&workspace), store.clone()).unwrap();
        bridge
            .send(BridgeCommand::SendAgentCommand {
                session_id: id.clone(),
                resume: None,
                command: UserCommand::Supplement {
                    turn_id: 1,
                    request_id: 9,
                    content: "stale instruction".into(),
                    images: Vec::new(),
                },
            })
            .unwrap();
        wait_for(&mut events, |e| {
            matches!(e,
                BridgeEvent::Agent { session_id, event: AgentEvent::SupplementRejected {
                    turn_id: 1, request_id: 9, ..
                } } if session_id == &id
            )
        });
        assert!(store.load_records(&id).unwrap().is_empty());
    }

    #[test]
    fn create_and_open_sessions_round_trip() {
        let session_dir = tempfile::tempdir().expect("session dir");
        let workspace = session_dir.path().join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");

        let store = Arc::new(FileSessionStore::open(session_dir.path()).expect("store"));
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(&workspace), store).expect("bridge");

        bridge.send(BridgeCommand::LoadSessions).expect("load");
        let loaded = wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::SessionsLoaded { .. })
        });
        match loaded {
            BridgeEvent::SessionsLoaded { sessions } => assert!(sessions.is_empty()),
            other => panic!("unexpected event: {other:?}"),
        }
        wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::WorkspaceGitStatus { .. })
        });

        bridge
            .send(BridgeCommand::CreateSession {
                workspace: workspace.clone(),
                title: Some("first".to_string()),
                use_worktree: false,
                inherit: NewSessionDefaults::default(),
            })
            .expect("create first");
        let first = expect_created(&mut events);
        wait_for(
            &mut events,
            |event| matches!(event, BridgeEvent::SessionOpened { meta, .. } if meta.id == first.id),
        );

        bridge
            .send(BridgeCommand::CreateSession {
                workspace: workspace.clone(),
                title: Some("second".to_string()),
                use_worktree: false,
                inherit: NewSessionDefaults::default(),
            })
            .expect("create second");
        let second = expect_created(&mut events);
        assert_ne!(first.id, second.id);
        assert_eq!(second.primary_workspace, workspace);
        assert!(second.worktree_path.is_none());

        bridge
            .send(BridgeCommand::OpenSession {
                session_id: first.id.clone(),
            })
            .expect("open first");
        let reopened = wait_for(
            &mut events,
            |event| matches!(event, BridgeEvent::SessionOpened { meta, .. } if meta.id == first.id),
        );
        match reopened {
            BridgeEvent::SessionOpened { records, .. } => assert!(records.is_empty()),
            other => panic!("unexpected event: {other:?}"),
        }

        bridge
            .send(BridgeCommand::SendAgentCommand {
                resume: None,
                session_id: first.id.clone(),
                command: UserCommand::SendMessage {
                    content: "hello".to_string(),
                    images: Vec::new(),
                },
            })
            .expect("send message");
        let agent = wait_for(&mut events, |event| {
            matches!(
                event,
                BridgeEvent::Agent { session_id, .. } if *session_id == first.id
            )
        });
        match agent {
            BridgeEvent::Agent { session_id, .. } => assert_eq!(session_id, first.id),
            other => panic!("unexpected event: {other:?}"),
        }

        bridge.send(BridgeCommand::Shutdown).expect("shutdown");
    }

    fn git_available() -> bool {
        Command::new("git")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    fn git(repo: &Path, args: &[&str]) {
        let status = Command::new("git")
            .current_dir(repo)
            .args(args)
            .status()
            .expect("git executable");
        assert!(status.success(), "git {args:?} failed");
    }

    #[test]
    fn discard_distinguishes_untracked_files_and_rechecks_their_git_state() {
        if !git_available() {
            return;
        }
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init"]);
        let file = repo.path().join("new.txt");
        fs::write(&file, "original").unwrap();
        let request = FileRequest {
            workspace: repo.path().to_path_buf(),
            owner: SessionId::generate(),
            path: "new.txt".into(),
            revision: 1,
            revert: true,
        };
        let untracked = FileChange::prepare(request.clone()).unwrap();
        assert_eq!(untracked.status.as_deref(), Some("?"));
        assert!(file.exists());
        git(repo.path(), &["add", "new.txt"]);
        git(
            repo.path(),
            &[
                "-c",
                "user.email=test@example.com",
                "-c",
                "user.name=Test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                "seed",
            ],
        );
        assert!(untracked.execute().is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "original");
        fs::write(&file, "changed").unwrap();
        let tracked = FileChange::prepare(request).unwrap();
        assert_ne!(tracked.status.as_deref(), Some("?"));
        tracked.execute().unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "original");
    }

    #[test]
    fn dirty_worktree_delete_requests_force_then_cleans_up() {
        if !git_available() {
            eprintln!("skipping worktree test: git is not available");
            return;
        }

        let session_dir = tempfile::tempdir().expect("session dir");
        let repo = session_dir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo");
        git(&repo, &["init"]);
        git(&repo, &["config", "user.email", "test@example.com"]);
        git(&repo, &["config", "user.name", "Quench Test"]);
        fs::write(repo.join("lib.rs"), "fn main() {}\n").expect("seed");
        git(&repo, &["add", "."]);
        git(
            &repo,
            &["-c", "commit.gpgsign=false", "commit", "-m", "seed"],
        );

        let store = Arc::new(FileSessionStore::open(session_dir.path()).expect("store"));
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(&repo), store).expect("bridge");

        bridge
            .send(BridgeCommand::CreateSession {
                workspace: repo.clone(),
                title: Some("worktree".to_string()),
                use_worktree: true,
                inherit: NewSessionDefaults::default(),
            })
            .expect("create");
        let meta = expect_created(&mut events);
        let worktree_path = meta.worktree_path.clone().expect("worktree path");
        assert!(meta.worktree_branch.is_some());
        assert!(worktree_path.exists());
        let registry_file = repo.join(".quench").join("worktrees.json");
        let recorded = fs::read_to_string(&registry_file).expect("worktree registry");
        assert!(
            recorded.contains(meta.id.as_str()),
            "creating a worktree registers it: {recorded}"
        );

        fs::write(worktree_path.join("lib.rs"), "fn main() { /* dirty */ }\n").expect("dirty");

        bridge
            .send(BridgeCommand::DeleteSession {
                session_id: meta.id.clone(),
                force_worktree: false,
            })
            .expect("delete");
        match wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::DeleteNeedsForce { .. })
        }) {
            BridgeEvent::DeleteNeedsForce {
                session_id,
                worktree_path: reported,
                status,
            } => {
                assert_eq!(session_id, meta.id);
                assert_eq!(reported, worktree_path);
                assert!(!status.trim().is_empty());
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(worktree_path.exists());

        bridge
            .send(BridgeCommand::DeleteSession {
                session_id: meta.id.clone(),
                force_worktree: true,
            })
            .expect("force delete");
        match wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::SessionDeleted { .. })
        }) {
            BridgeEvent::SessionDeleted { session_id } => assert_eq!(session_id, meta.id),
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(!worktree_path.exists());
        let recorded = fs::read_to_string(&registry_file).expect("worktree registry");
        assert!(
            !recorded.contains(meta.id.as_str()),
            "deleting the session drops its registry entry: {recorded}"
        );
        bridge.send(BridgeCommand::Shutdown).expect("shutdown");
    }

    #[test]
    fn orphaned_worktrees_are_listed_adopted_and_cleaned() {
        if !git_available() {
            eprintln!("skipping orphan worktree test: git is not available");
            return;
        }

        let session_dir = tempfile::tempdir().expect("session dir");
        let repo = session_dir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo");
        git(&repo, &["init"]);
        git(&repo, &["config", "user.email", "test@example.com"]);
        git(&repo, &["config", "user.name", "Quench Test"]);
        fs::write(repo.join("lib.rs"), "fn main() {}").expect("seed");
        git(&repo, &["add", "."]);
        git(
            &repo,
            &["-c", "commit.gpgsign=false", "commit", "-m", "seed"],
        );

        // An earlier run left a checkout behind: the directory is on disk and the registry still
        // records it, but no session references it any more.
        let orphan = worktree::create_worktree(&repo, "s-orphan").expect("orphan checkout");
        worktree::register_worktree(&orphan, Some("leftover")).expect("orphan record");

        // A record whose checkout was deleted by hand must not be offered as recoverable.
        let ghost = WorktreeInfo {
            id: "s-ghost".to_string(),
            branch: "quench/s-ghost".to_string(),
            path: repo.join(".quench-worktrees").join("s-ghost"),
            base_branch: orphan.base_branch.clone(),
            repo_root: repo.clone(),
        };
        worktree::register_worktree(&ghost, None).expect("ghost record");

        let settings_store = Arc::new(FileSettingsStore::open(session_dir.path()));
        settings_store
            .save_settings(&settings_with_active_profile())
            .expect("seed settings");
        let store = Arc::new(FileSessionStore::open(session_dir.path()).expect("store"));
        let (bridge, mut events) =
            TokioAgentBridge::start_with_stores(test_config(&repo), store, settings_store)
                .expect("bridge");

        // A restart loads settings before anything else; that must not reset the workspace.
        bridge
            .send(BridgeCommand::LoadSettings)
            .expect("load settings");
        match wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::SettingsLoaded { .. })
        }) {
            BridgeEvent::SettingsLoaded { settings, .. } => assert!(
                settings.active_profile().is_some(),
                "the seeded profile must be active or the base config is never rebuilt"
            ),
            other => panic!("unexpected event: {other:?}"),
        }

        bridge.send(BridgeCommand::LoadSessions).expect("load");
        wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::SessionsLoaded { .. })
        });
        let (listed_workspace, listed) = match wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::OrphanWorktreesListed { .. })
        }) {
            BridgeEvent::OrphanWorktreesListed { workspace, orphans } => (workspace, orphans),
            other => panic!("unexpected event: {other:?}"),
        };
        assert_eq!(
            listed_workspace, repo,
            "the listing carries the workspace it was computed for, not the process directory"
        );
        assert_eq!(
            listed.len(),
            1,
            "only the recorded checkout that still exists is offered: {listed:?}"
        );
        assert_eq!(listed[0].short_id, "s-orphan");
        assert_eq!(listed[0].path, orphan.path);

        bridge
            .send(BridgeCommand::AdoptOrphanWorktree {
                workspace: repo.clone(),
                short_id: "s-orphan".to_string(),
            })
            .expect("adopt");
        let adopted = expect_created(&mut events);
        assert_eq!(
            adopted.worktree_path.as_deref(),
            Some(orphan.path.as_path())
        );
        assert_eq!(
            adopted.worktree_branch.as_deref(),
            Some(orphan.branch.as_str())
        );
        assert_eq!(adopted.primary_workspace, repo);
        match wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::OrphanWorktreesListed { .. })
        }) {
            BridgeEvent::OrphanWorktreesListed { orphans, .. } => assert!(
                orphans.is_empty(),
                "an adopted worktree is no longer an orphan: {orphans:?}"
            ),
            other => panic!("unexpected event: {other:?}"),
        }

        // A second leftover with uncommitted work: cleanup asks for force before touching it.
        let dirty = worktree::create_worktree(&repo, "s-dirty").expect("dirty checkout");
        worktree::register_worktree(&dirty, None).expect("dirty record");
        fs::write(dirty.path.join("lib.rs"), "fn main() { /* dirty */ }").expect("dirty file");

        bridge
            .send(BridgeCommand::CleanOrphanWorktree {
                workspace: repo.clone(),
                short_id: "s-dirty".to_string(),
                force: false,
            })
            .expect("clean");
        match wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::OrphanWorktreeDirty { .. })
        }) {
            BridgeEvent::OrphanWorktreeDirty {
                short_id,
                path,
                status,
            } => {
                assert_eq!(short_id, "s-dirty");
                assert_eq!(path, dirty.path);
                assert!(!status.trim().is_empty());
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(
            dirty.path.exists(),
            "a dirty checkout survives a plain cleanup"
        );

        bridge
            .send(BridgeCommand::CleanOrphanWorktree {
                workspace: repo.clone(),
                short_id: "s-dirty".to_string(),
                force: true,
            })
            .expect("force clean");
        match wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::OrphanWorktreeCleaned { .. })
        }) {
            BridgeEvent::OrphanWorktreeCleaned { short_id } => assert_eq!(short_id, "s-dirty"),
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(
            !dirty.path.exists(),
            "the forced cleanup removes the checkout"
        );
        let registry = fs::read_to_string(repo.join(".quench").join("worktrees.json"))
            .expect("worktree registry");
        assert!(
            !registry.contains("s-dirty"),
            "a cleaned worktree leaves the registry: {registry}"
        );

        bridge.send(BridgeCommand::Shutdown).expect("shutdown");
    }

    #[tokio::test]
    async fn updater_exit_guard_blocks_dispatch_only_while_the_confirming_window_holds_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(FileSessionStore::open(dir.path()).unwrap());
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(dir.path()), store).unwrap();
        let lease = tokio::time::timeout(
            Duration::from_secs(5),
            bridge.request_update_exit_guard().unwrap().wait(),
        )
        .await
        .unwrap()
        .expect("idle bridge grants exit gate");
        let probe = bridge.request_update_exit_guard().unwrap();
        let mut probe = std::pin::pin!(probe.wait());
        assert!(
            tokio::time::timeout(Duration::from_millis(40), &mut probe)
                .await
                .is_err(),
            "no new job dispatch while confirmed exit is pending"
        );
        drop(lease);
        let grant = tokio::time::timeout(Duration::from_secs(2), probe)
            .await
            .unwrap()
            .unwrap();
        drop(grant);
        bridge.send(BridgeCommand::LoadSessions).unwrap();
        wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::SessionsLoaded { .. })
        });
        // The real confirmed exit keeps the lease through teardown. Stopping the bridge
        // must not wait on release or let a queued command run in a shutdown gap.
        let final_lease = bridge
            .request_update_exit_guard()
            .unwrap()
            .wait()
            .await
            .unwrap();
        tokio::time::timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || bridge.shutdown()),
        )
        .await
        .expect("shutdown must win while the dispatch lease is held")
        .unwrap();
        drop(final_lease);
    }

    #[test]
    fn drop_and_shutdown_stop_all_session_runtimes() {
        let session_dir = tempfile::tempdir().expect("session dir");
        let workspace = session_dir.path().join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        let store = Arc::new(FileSessionStore::open(session_dir.path()).expect("store"));
        let (bridge, mut events) =
            TokioAgentBridge::start_with_store(test_config(&workspace), store).expect("bridge");

        bridge
            .send(BridgeCommand::CreateSession {
                workspace: workspace.clone(),
                title: None,
                use_worktree: false,
                inherit: NewSessionDefaults::default(),
            })
            .expect("create");
        let meta = expect_created(&mut events);
        assert!(meta.title.contains("Session") || !meta.title.is_empty());
        let _session: SessionId = meta.id;

        drop(bridge);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !events.is_closed() {
            assert!(
                Instant::now() < deadline,
                "the bridge event stream did not close after drop"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        let session_dir = tempfile::tempdir().expect("session dir");
        let workspace = session_dir.path().join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        let store = Arc::new(FileSessionStore::open(session_dir.path()).expect("store"));
        let (bridge, events) =
            TokioAgentBridge::start_with_store(test_config(&workspace), store).expect("bridge");
        bridge.send(BridgeCommand::Shutdown).expect("shutdown");
        drop(bridge);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !events.is_closed() {
            assert!(
                Instant::now() < deadline,
                "the bridge event stream did not close after shutdown"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn editor_target_appends_the_line() {
        let path = Path::new("src/lib.rs");
        assert_eq!(editor_target(path, Some(42)), "src/lib.rs:42");
        assert_eq!(editor_target(path, None), "src/lib.rs");
    }

    #[test]
    fn custom_editor_invocation_substitutes_placeholders_and_appends_target() {
        let path = Path::new("src/main.rs");
        assert_eq!(
            custom_editor_invocation("hx {path}:{line}", path, Some(18)),
            Some(("hx".to_string(), vec!["src/main.rs:18".to_string()]))
        );
        assert_eq!(
            custom_editor_invocation("nvim", path, Some(7)),
            Some(("nvim".to_string(), vec!["src/main.rs:7".to_string()]))
        );
    }

    #[test]
    fn saved_custom_mode_is_exact_scoped_and_cannot_bypass_plan_or_changed_files() {
        let temp = tempfile::tempdir().unwrap();
        let ws = temp.path().join("workspace");
        let dir = ws.join(".quench/modes");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fixture.md");
        fs::write(&path, "---\nname: Fixture\n---\nmarker one").unwrap();
        let choice = load_modes(Some(&ws))
            .into_iter()
            .find(|m| m.id == "fixture")
            .unwrap();
        let db = Arc::new(FileSessionStore::open(temp.path().join("sessions")).unwrap());
        let prefs = Arc::new(FileSettingsStore::open(temp.path().join("prefs")));
        let mut defaults = settings_with_active_profile();
        defaults.agent_mode = AgentMode::Plan;
        defaults.permission_mode = PermissionMode::Auto;
        prefs.save_settings(&defaults).unwrap();
        let start = || {
            let (b, mut e) =
                TokioAgentBridge::start_with_stores(test_config(&ws), db.clone(), prefs.clone())
                    .unwrap();
            b.send(BridgeCommand::LoadSettings).unwrap();
            wait_for(&mut e, |e| matches!(e, BridgeEvent::SettingsLoaded { .. }));
            (b, e)
        };
        let (bridge, mut events) = start();
        bridge
            .send(BridgeCommand::CreateSession {
                workspace: ws.clone(),
                title: Some("custom".into()),
                use_worktree: false,
                inherit: NewSessionDefaults::default(),
            })
            .unwrap();
        let meta = expect_created(&mut events);
        assert_eq!(
            meta.execution_modes(),
            (AgentMode::Plan, PermissionMode::Ask)
        );
        assert_eq!(meta.execution_revision, 0);
        wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::SessionOpened{meta:m,..} if m.id==meta.id),
        );
        bridge
            .send(BridgeCommand::SelectCustomMode {
                session_id: meta.id.clone(),
                workspace: ws.clone(),
                expected_revision: 0,
                mode: Some(choice.clone()),
            })
            .unwrap();
        wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::SessionExecutionSaved{meta:m} if m.id==meta.id && m.custom_mode_id()==Some("fixture")),
        );
        // A delayed click from the old display cannot restore automatic approval.
        bridge
            .send(BridgeCommand::UpdateSessionModes {
                session_id: meta.id.clone(),
                workspace: ws.clone(),
                expected_revision: 0,
                agent_mode: AgentMode::Goal,
                permission_mode: PermissionMode::Auto,
            })
            .unwrap();
        wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::Error{session_id:Some(id),..} if id==&meta.id),
        );
        let saved = db.load_meta(&meta.id).unwrap().unwrap();
        assert!(
            !serde_json::to_string(&saved.execution)
                .unwrap()
                .contains("marker one")
        );
        let mut config = Worker::config_for_session(&test_config(&ws), &defaults, &saved);
        config.custom_mode = Worker::resolve_custom(&saved).unwrap();
        assert!(
            config.is_read_only(),
            "a regular template cannot downgrade Plan"
        );
        config.agent_mode = AgentMode::Agent;
        config.custom_mode.as_mut().unwrap().read_only = true;
        assert!(
            config.is_read_only(),
            "a restrictive template is still enforced in Agent"
        );
        bridge.shutdown();
        fs::write(&path, "---\nname: Fixture\n---\nmarker two").unwrap();
        let (bridge, mut events) = start();
        bridge
            .send(BridgeCommand::OpenSession {
                session_id: meta.id.clone(),
            })
            .unwrap();
        wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::Error{session_id:Some(id),message} if id==&meta.id && message.contains("custom mode changed")),
        );
        wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::SessionOpened{meta:m,..} if m.id==meta.id),
        );
        bridge
            .send(BridgeCommand::SendAgentCommand {
                session_id: meta.id.clone(),
                resume: None,
                command: UserCommand::SendMessage {
                    content: "do not send".into(),
                    images: vec![],
                },
            })
            .unwrap();
        wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::Error{session_id:Some(id),message} if id==&meta.id && message.contains("custom mode changed")),
        );
        assert!(db.load_records(&meta.id).unwrap().is_empty());
        bridge
            .send(BridgeCommand::SelectCustomMode {
                session_id: meta.id.clone(),
                workspace: ws.clone(),
                expected_revision: 1,
                mode: None,
            })
            .unwrap();
        wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::SessionExecutionSaved{meta:m} if m.id==meta.id && m.custom_mode_id().is_none() && m.execution_modes()==(AgentMode::Plan,PermissionMode::Ask)),
        );
        bridge.shutdown();
    }

    #[test]
    fn session_reference_picked_excerpt_reaches_model_but_no_unselected_history_is_read() {
        use quench_core::session::SessionRecord;
        use std::io::{BufRead, BufReader, Read, Write};
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("work");
        fs::create_dir(&ws).unwrap();
        let db = Arc::new(FileSessionStore::open(tmp.path().join("history")).unwrap());
        let prefs = Arc::new(FileSettingsStore::open(tmp.path().join("prefs")));
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut settings = settings_with_active_profile();
        settings.profiles[0].api_base = format!("http://{}/v1", server.local_addr().unwrap());
        prefs.save_settings(&settings).unwrap();
        let (b, mut events) =
            TokioAgentBridge::start_with_stores(test_config(&ws), db.clone(), prefs).unwrap();
        b.send(BridgeCommand::LoadSettings).unwrap();
        wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::SettingsLoaded { .. })
        });
        let mut seed = Vec::new();
        for (name, body) in [
            ("Owner", "hello"),
            ("Target", "EXPLICIT-EXCERPT"),
            ("Other", "NEVER-EXPOSE"),
        ] {
            let m = SessionMeta::new(SessionId::generate(), name, &ws, "test-model");
            db.save_meta(&m).unwrap();
            db.append_record(
                &m.id,
                &SessionRecord::UserMessage {
                    timestamp_ms: 1,
                    turn_id: 1,
                    content: body.into(),
                    images: vec![],
                },
            )
            .unwrap();
            seed.push(m.id);
        }
        let token = format!("@\"chat:Target [{}]\"", seed[1].as_str());
        let query = format!("summarize {token}");
        let reader = std::thread::spawn(move || {
            let mut bodies = Vec::new();
            for _ in 0..2 {
                let (mut socket, _) = server.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut r = BufReader::new(&mut socket);
                let mut len = 0;
                loop {
                    let mut l = String::new();
                    assert_ne!(r.read_line(&mut l).unwrap(), 0);
                    if l == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = l.split_once(':')
                        && k.eq_ignore_ascii_case("content-length")
                    {
                        len = v.trim().parse().unwrap();
                    }
                }
                let mut buf = vec![0; len];
                r.read_exact(&mut buf).unwrap();
                drop(r);
                bodies.push(serde_json::from_slice::<serde_json::Value>(&buf).unwrap());
                let payload =
                    "data: {\"choices\":[{\"delta\":{\"content\":\"done\"}}]}\n\ndata: [DONE]\n\n";
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",payload.len()).unwrap();
            }
            bodies
        });
        for picked in [false, true] {
            if picked {
                b.send(BridgeCommand::RegisterConversationReference {
                    owner: seed[0].clone(),
                    source: seed[1].clone(),
                    token: token.clone(),
                })
                .unwrap();
            }
            b.send(BridgeCommand::SendAgentCommand {
                session_id: seed[0].clone(),
                command: UserCommand::SendMessage {
                    content: query.clone(),
                    images: vec![],
                },
                resume: None,
            })
            .unwrap();
            wait_for(&mut events, |e| {
                matches!(
                    e,
                    BridgeEvent::Agent {
                        event: AgentEvent::TurnCompleted { .. },
                        ..
                    }
                )
            });
        }
        let bodies = reader.join().unwrap();
        b.shutdown();
        assert!(
            !bodies[0]["messages"]
                .to_string()
                .contains("EXPLICIT-EXCERPT")
        );
        let msgs = bodies[1]["messages"].as_array().unwrap();
        let last = msgs.iter().rev().find(|m| m["role"] == "user").unwrap()["content"]
            .as_str()
            .unwrap();
        assert!(
            last.contains(quench_core::session_reference::REFERENCE_BOUNDARY)
                && last.contains("EXPLICIT-EXCERPT")
        );
        assert!(!bodies[1]["messages"].to_string().contains("NEVER-EXPOSE"));
    }

    #[test]
    fn reopened_policy_enforces_ask_or_auto_and_running_turn_keeps_its_snapshot() {
        use serde_json::json;
        use std::io::{BufRead, BufReader, Read, Write};
        let temp = tempfile::tempdir().unwrap();
        let ws = temp.path().join("workspace");
        fs::create_dir(&ws).unwrap();
        let db = Arc::new(FileSessionStore::open(temp.path().join("history")).unwrap());
        let prefs = Arc::new(FileSettingsStore::open(temp.path().join("prefs")));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut settings = settings_with_active_profile();
        settings.profiles[0].api_base = format!("http://{}/v1", listener.local_addr().unwrap());
        // Privileged defaults cannot leak into a legacy, newly created or forked desktop chat.
        settings.agent_mode = AgentMode::Goal;
        settings.permission_mode = PermissionMode::Auto;
        prefs.save_settings(&settings).unwrap();
        let start = || {
            let (b, mut e) =
                TokioAgentBridge::start_with_stores(test_config(&ws), db.clone(), prefs.clone())
                    .unwrap();
            b.send(BridgeCommand::LoadSettings).unwrap();
            wait_for(&mut e, |e| matches!(e, BridgeEvent::SettingsLoaded { .. }));
            (b, e)
        };
        let (bridge, mut events) = start();
        bridge
            .send(BridgeCommand::CreateSession {
                workspace: ws.clone(),
                title: Some("A".into()),
                use_worktree: false,
                inherit: NewSessionDefaults::default(),
            })
            .unwrap();
        let a = expect_created(&mut events).id;
        wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::SessionOpened{meta,..} if meta.id==a),
        );
        bridge
            .send(BridgeCommand::UpdateSessionModes {
                session_id: a.clone(),
                workspace: ws.clone(),
                expected_revision: 0,
                agent_mode: AgentMode::Agent,
                permission_mode: PermissionMode::Auto,
            })
            .unwrap();
        wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::SessionExecutionSaved{meta} if meta.id==a),
        );
        // Real fork has its own ID, default Ask and no copied grants.
        let b = db.fork_session(&a, "B").unwrap().id;
        bridge.shutdown();
        let (first_request, observed) = std::sync::mpsc::channel();
        let (release, wait_release) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let mut system = vec![];
            for step in 0..4 {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':')
                        && k.eq_ignore_ascii_case("content-length")
                    {
                        len = v.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; len];
                reader.read_exact(&mut body).unwrap();
                let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
                system.push(request["messages"][0]["content"].to_string());
                if step == 0 {
                    first_request.send(()).unwrap();
                    wait_release.recv_timeout(Duration::from_secs(10)).unwrap();
                }
                let choice = if step % 2 == 0 {
                    let file = if step == 0 {
                        "automatic.txt"
                    } else {
                        "approval.txt"
                    };
                    json!({"delta":{"tool_calls":[{"index":0,"id":"write","type":"function","function":{"name":"write_file","arguments":json!({"path":file,"content":"offline fixture"}).to_string()}}]},"finish_reason":"tool_calls"})
                } else {
                    json!({"delta":{"content":"Done"},"finish_reason":"stop"})
                };
                let payload = format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices":[choice]}));
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",payload.len()).unwrap();
            }
            system
        });
        let (bridge, mut events) = start();
        let send = |id: &SessionId| {
            bridge
                .send(BridgeCommand::SendAgentCommand {
                    session_id: id.clone(),
                    resume: Some(DesktopResumeConfig { model: None }),
                    command: UserCommand::SendMessage {
                        content: "offline fixture".into(),
                        images: vec![],
                    },
                })
                .unwrap();
        };
        send(&a);
        observed.recv_timeout(Duration::from_secs(10)).unwrap();
        bridge
            .send(BridgeCommand::UpdateSessionModes {
                session_id: a.clone(),
                workspace: ws.clone(),
                expected_revision: 1,
                agent_mode: AgentMode::Plan,
                permission_mode: PermissionMode::Ask,
            })
            .unwrap();
        wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::SessionExecutionSaved{meta} if meta.id==a && meta.execution_revision==2),
        );
        release.send(()).unwrap();
        wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::Agent{session_id,event:AgentEvent::TurnCompleted{..}} if session_id==&a),
        );
        assert_eq!(
            fs::read_to_string(ws.join("automatic.txt")).unwrap(),
            "offline fixture"
        );
        send(&b);
        wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::Agent{session_id,event:AgentEvent::ApprovalPending{..}} if session_id==&b),
        );
        assert!(!ws.join("approval.txt").exists());
        bridge
            .send(BridgeCommand::SendAgentCommand {
                session_id: b.clone(),
                resume: None,
                command: UserCommand::RespondApproval {
                    call_id: "write".into(),
                    decision: quench_core::ApprovalDecision::Reject { reason: None },
                },
            })
            .unwrap();
        wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::Agent{session_id,event:AgentEvent::TurnCompleted{..}} if session_id==&b),
        );
        assert!(!ws.join("approval.txt").exists());
        assert_eq!(
            db.load_meta(&a).unwrap().unwrap().execution_modes(),
            (AgentMode::Plan, PermissionMode::Ask)
        );
        assert_eq!(
            db.load_meta(&b).unwrap().unwrap().execution_modes(),
            (AgentMode::Agent, PermissionMode::Ask)
        );
        let prompts = server.join().unwrap();
        assert_eq!(
            prompts[0], prompts[1],
            "changing modes partway through must not replace the active system message"
        );
        assert!(
            !prompts
                .iter()
                .any(|p| p.contains("[Goal Mode") || p.contains("[Plan Mode"))
        );
        bridge.shutdown();
    }

    #[test]
    fn session_picker_persists_before_send_and_restores_provider_and_effort_on_the_wire() {
        use std::io::{BufRead, BufReader, Read, Write};
        let root = tempfile::tempdir().unwrap();
        let db = Arc::new(FileSessionStore::open(root.path().join("sessions")).unwrap());
        let prefs = Arc::new(FileSettingsStore::open(root.path().join("prefs")));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut settings = settings_with_active_profile();
        settings.thinking_level = ThinkingLevel::Low;
        let mut alpha = settings.profiles[0].clone();
        alpha.id = "alpha".into();
        alpha.model = "gpt-5".into();
        alpha.api_base = format!("http://{addr}/alpha/v1");
        let mut beta = alpha.clone();
        beta.id = "beta".into();
        beta.api_base = format!("http://{addr}/beta/v1");
        beta.available_models = vec!["gpt-5.1".into()];
        settings.active_profile_id = Some(alpha.id.clone());
        settings.profiles = vec![alpha, beta];
        // The chosen beta model has a local cap; the other model has no configured cap.
        settings
            .provider_model_overrides
            .entry("beta".into())
            .or_default()
            .insert(
                "gpt-5.1".into(),
                quench_core::ProviderModelOverride {
                    max_output_tokens: Some(3333),
                    context_window_tokens: Some(42000),
                    ..Default::default()
                },
            );
        prefs.save_settings(&settings).unwrap();
        // Start on an old-format file. Removed knobs are neither migrated nor consulted.
        let mut legacy: serde_json::Value =
            serde_json::from_slice(&fs::read(prefs.path()).unwrap()).unwrap();
        for p in legacy["profiles"].as_array_mut().unwrap() {
            p["headers"] = serde_json::json!({"X-Retired-Test":"must-not-send"});
            p["supports_reasoning"] = serde_json::json!(false);
            p["context_window_tokens"] = serde_json::json!(2048);
            p["auto_compact_ratio"] = serde_json::json!(0.12);
        }
        legacy["provider_tuning"] = serde_json::json!({"alpha":{"max_output_tokens":101,"default_thinking":"off"},"beta":{"max_output_tokens":202,"default_thinking":"off"}});
        fs::write(prefs.path(), serde_json::to_vec(&legacy).unwrap()).unwrap();
        let start = || {
            let (bridge, mut events) = TokioAgentBridge::start_with_stores(
                test_config(root.path()),
                db.clone(),
                prefs.clone(),
            )
            .unwrap();
            bridge.send(BridgeCommand::LoadSettings).unwrap();
            wait_for(&mut events, |e| {
                matches!(e, BridgeEvent::SettingsLoaded { .. })
            });
            (bridge, events)
        };
        let (bridge, mut events) = start();
        let mut ids = vec![];
        for title in ["one", "two"] {
            bridge
                .send(BridgeCommand::CreateSession {
                    title: Some(title.into()),
                    workspace: root.path().to_owned(),
                    use_worktree: false,
                    inherit: NewSessionDefaults::default(),
                })
                .unwrap();
            let id = expect_created(&mut events).id;
            wait_for(
                &mut events,
                |e| matches!(e,BridgeEvent::SessionOpened{meta,..} if meta.id==id),
            );
            ids.push(id);
        }
        bridge
            .send(BridgeCommand::SetSessionModel {
                session_id: ids[0].clone(),
                profile_id: "beta".into(),
                model: "gpt-5.1".into(),
            })
            .unwrap();
        wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::SessionUpdated{meta} if meta.id==ids[0] && meta.model=="gpt-5.1"),
        );
        bridge
            .send(BridgeCommand::SetThinkingLevel {
                session_id: ids[0].clone(),
                level: ThinkingLevel::High,
            })
            .unwrap();
        wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::SessionUpdated{meta} if meta.id==ids[0] && meta.model_selection.as_ref().is_some_and(|s|s.thinking_level==ThinkingLevel::High)),
        );
        for (i, agent, permission) in [
            (0, AgentMode::Agent, PermissionMode::Auto),
            (1, AgentMode::Plan, PermissionMode::Ask),
        ] {
            bridge
                .send(BridgeCommand::UpdateSessionModes {
                    session_id: ids[i].clone(),
                    workspace: root.path().to_owned(),
                    expected_revision: 0,
                    agent_mode: agent,
                    permission_mode: permission,
                })
                .unwrap();
            wait_for(
                &mut events,
                |e| matches!(e,BridgeEvent::SessionExecutionSaved{meta} if meta.id==ids[i] && meta.execution_modes()==(agent,permission)),
            );
        }
        assert!(db.load_records(&ids[0]).unwrap().is_empty());
        assert_eq!(prefs.load_settings().unwrap().unwrap(), settings);
        bridge.shutdown();
        let server = std::thread::spawn(move || {
            let mut requests = vec![];
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .unwrap();
                let mut r = BufReader::new(&mut socket);
                let mut request = String::new();
                r.read_line(&mut request).unwrap();
                let mut len = 0;
                let mut leaked_header = false;
                loop {
                    let mut line = String::new();
                    assert_ne!(r.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    leaked_header |= line
                        .split_once(':')
                        .is_some_and(|(name, _)| name.eq_ignore_ascii_case("X-Retired-Test"));
                    if let Some((k, v)) = line.split_once(':')
                        && k.eq_ignore_ascii_case("content-length")
                    {
                        len = v.trim().parse().unwrap();
                    }
                }
                assert!(
                    !leaked_header,
                    "retired provider headers must not reach the network"
                );
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                requests.push((
                    request,
                    serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
                ));
                let payload =
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n";
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",payload.len()).unwrap();
            }
            requests
        });
        let (bridge, mut events) = start();
        bridge
            .send(BridgeCommand::LoadAcpStatus {
                session_id: ids[0].clone(),
            })
            .unwrap();
        let report = wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::AcpStatusLoaded{session_id,..} if session_id==&ids[0]),
        );
        assert!(
            matches!(report,BridgeEvent::AcpStatusLoaded{report,..} if report.contains(" / 42.0K tokens"))
        );
        for id in &ids {
            // A stale desktop draft captured the default; it must not override a saved choice.
            bridge
                .send(BridgeCommand::SendAgentCommand {
                    session_id: id.clone(),
                    command: UserCommand::SendMessage {
                        content: "fixture".into(),
                        images: vec![],
                    },
                    resume: Some(DesktopResumeConfig {
                        model: Some("stale-model".into()),
                    }),
                })
                .unwrap();
            wait_for(
                &mut events,
                |e| matches!(e,BridgeEvent::Agent{session_id,event:AgentEvent::TurnCompleted{..}} if session_id==id),
            );
        }
        // Deleting a provider must never silently send the old conversation to the remaining one.
        let mut removed = settings.clone();
        removed.profiles.retain(|p| p.id != "beta");
        bridge
            .send(BridgeCommand::SaveSettings { settings: removed })
            .unwrap();
        wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::SettingsSaved { .. })
        });
        bridge
            .send(BridgeCommand::SendAgentCommand {
                session_id: ids[0].clone(),
                command: UserCommand::SendMessage {
                    content: "must not leave".into(),
                    images: vec![],
                },
                resume: None,
            })
            .unwrap();
        wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::Error{session_id:Some(id),message} if id==&ids[0] && message.contains("unavailable")),
        );
        bridge
            .send(BridgeCommand::LoadAcpStatus {
                session_id: ids[0].clone(),
            })
            .unwrap();
        let report = wait_for(
            &mut events,
            |e| matches!(e,BridgeEvent::AcpStatusLoaded{session_id,..} if session_id==&ids[0]),
        );
        assert!(
            matches!(report,BridgeEvent::AcpStatusLoaded{report,..} if report.contains("unavailable"))
        );
        bridge.shutdown();
        let requests = server.join().unwrap();
        assert!(
            !requests[0].1["messages"][0]["content"]
                .to_string()
                .contains("[Plan Mode")
        );
        assert!(
            requests[1].1["messages"][0]["content"]
                .to_string()
                .contains("[Plan Mode")
        );
        assert!(requests[0].0.starts_with("POST /beta/v1/chat/completions "));
        assert_eq!(requests[0].1["model"], "gpt-5.1");
        assert_eq!(requests[0].1["reasoning_effort"], "high");
        assert_eq!(
            requests[0]
                .1
                .get("max_tokens")
                .or_else(|| requests[0].1.get("max_completion_tokens"))
                .and_then(|v| v.as_u64()),
            Some(3333)
        );
        assert!(
            requests[1].1.get("max_tokens").is_none()
                && requests[1].1.get("max_completion_tokens").is_none()
        );
        assert!(
            requests[1]
                .0
                .starts_with("POST /alpha/v1/chat/completions ")
        );
        assert_eq!(requests[1].1["model"], "gpt-5");
        assert_eq!(requests[1].1["reasoning_effort"], "low");
    }

    #[test]
    fn settings_load_save_and_hot_switch_preserve_workspace() {
        let dir = tempfile::tempdir().expect("tempdir");
        let workspace = dir.path().join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        let session_store = Arc::new(FileSessionStore::open(dir.path()).expect("session store"));
        let settings_store = Arc::new(FileSettingsStore::open(dir.path()));
        let (bridge, mut events) = TokioAgentBridge::start_with_stores(
            test_config(&workspace),
            session_store,
            settings_store.clone(),
        )
        .expect("bridge");

        bridge.send(BridgeCommand::LoadSettings).expect("load");
        match wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::SettingsLoaded { .. })
        }) {
            BridgeEvent::SettingsLoaded {
                settings,
                needs_onboarding,
            } => {
                assert!(needs_onboarding || settings.active_profile().is_some());
            }
            other => panic!("unexpected event: {other:?}"),
        }

        bridge
            .send(BridgeCommand::CreateSession {
                workspace: workspace.clone(),
                title: Some("hot".to_string()),
                use_worktree: false,
                inherit: NewSessionDefaults::default(),
            })
            .expect("create");
        let created = expect_created(&mut events);
        wait_for(
            &mut events,
            |event| matches!(event, BridgeEvent::SessionOpened { meta, .. } if meta.id == created.id),
        );

        let updated = AppSettings {
            active_profile_id: Some("local".to_string()),
            profiles: vec![ProviderProfile {
                id: "local".to_string(),
                name: "Local".to_string(),
                kind: Default::default(),
                api_base: "http://127.0.0.1:11434/v1".to_string(),
                model: "qwen2.5-coder:14b".to_string(),
                api_key: "ollama".to_string(),
                available_models: Vec::new(),
            }],
            editor_command: Some("hx {path}:{line}".to_string()),
            ..AppSettings::default()
        };
        bridge
            .send(BridgeCommand::SaveSettings {
                settings: updated.clone(),
            })
            .expect("save settings");
        match wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::SettingsSaved { .. })
        }) {
            BridgeEvent::SettingsSaved { settings } => assert_eq!(settings, updated),
            other => panic!("unexpected event: {other:?}"),
        }
        let persisted = settings_store
            .load_settings()
            .expect("read settings")
            .expect("saved");
        assert_eq!(
            persisted.editor_command.as_deref(),
            Some("hx {path}:{line}")
        );
        assert_eq!(
            persisted.active_profile().map(|p| p.model.as_str()),
            Some("qwen2.5-coder:14b")
        );

        bridge
            .send(BridgeCommand::SaveLayout {
                reading_width: Some(631),
                drawer_width_ratio: Some(0.45),
                session_drawer_layouts: BTreeMap::from([(
                    "sess-a".to_string(),
                    quench_core::SessionDrawerLayout {
                        sidebar_collapsed: true,
                        open: true,
                        width_ratio: 0.52,
                    },
                )]),
                collapsed_projects: vec![workspace.clone()],
                project_order: vec![workspace.clone()],
                sidebar_sort: Some("oldest".into()),
                sidebar_show_archived: Some(true),
            })
            .unwrap();
        bridge.send(BridgeCommand::LoadSettings).unwrap();
        wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::SettingsLoaded { .. })
        });
        let saved = settings_store.load_settings().unwrap().unwrap();
        assert_eq!(saved.reading_width, Some(631));
        assert_eq!(saved.drawer_width_ratio, Some(0.45));
        assert_eq!(
            saved.session_drawer_layouts.get("sess-a"),
            Some(&quench_core::SessionDrawerLayout {
                sidebar_collapsed: true,
                open: true,
                width_ratio: 0.52,
            })
        );
        assert_eq!(saved.collapsed_projects, std::slice::from_ref(&workspace));
        assert_eq!(saved.project_order, [workspace]);
        assert_eq!(saved.sidebar_sort.as_deref(), Some("oldest"));
        assert_eq!(saved.sidebar_show_archived, Some(true));
        assert_eq!(saved.profiles, updated.profiles);
        assert_eq!(saved.editor_command, updated.editor_command);
        bridge.send(BridgeCommand::Shutdown).expect("shutdown");
    }

    #[test]
    fn merge_worktree_through_bridge_handles_dirty_conflict_and_success() {
        if !git_available() {
            eprintln!("skipping worktree merge bridge test: git is not available");
            return;
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo");
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["config", "core.autocrlf", "false"]);
        git(&repo, &["config", "user.email", "test@example.com"]);
        git(&repo, &["config", "user.name", "Quench Test"]);
        fs::write(repo.join("lib.rs"), "pub fn v() -> u32 { 1 }\n").expect("seed");
        git(&repo, &["add", "."]);
        git(
            &repo,
            &["-c", "commit.gpgsign=false", "commit", "-m", "seed"],
        );

        let session_store = Arc::new(FileSessionStore::open(dir.path()).expect("session store"));
        let settings_store = Arc::new(FileSettingsStore::open(dir.path()));
        let (bridge, mut events) =
            TokioAgentBridge::start_with_stores(test_config(&repo), session_store, settings_store)
                .expect("bridge");

        bridge
            .send(BridgeCommand::CreateSession {
                workspace: repo.clone(),
                title: Some("wt-merge".to_string()),
                use_worktree: true,
                inherit: NewSessionDefaults::default(),
            })
            .expect("create");
        let meta = expect_created(&mut events);
        let worktree_path = meta.worktree_path.clone().expect("worktree_path");

        // 1. Dirty main worktree rejects merge cleanly.
        fs::write(worktree_path.join("lib.rs"), "pub fn v() -> u32 { 2 }\n").expect("wt edit");
        fs::write(repo.join("dirty.txt"), "dirty\n").expect("dirty main");
        bridge
            .send(BridgeCommand::MergeWorktree {
                session_id: meta.id.clone(),
                options: WorktreeMergeOptions {
                    strategy: quench_core::MergeStrategy::Squash,
                    commit_message: "feat: v2".to_string(),
                    auto_commit_worktree: true,
                    cleanup_after_merge: false,
                },
            })
            .expect("merge dirty main");
        match wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::WorktreeMergeMainDirty { .. })
        }) {
            BridgeEvent::WorktreeMergeMainDirty { session_id, .. } => {
                assert_eq!(session_id, meta.id);
            }
            other => panic!("unexpected event: {other:?}"),
        }
        fs::remove_file(repo.join("dirty.txt")).expect("clean dirty file");

        // 2. Clean merge succeeds and removes worktree when requested.
        bridge
            .send(BridgeCommand::MergeWorktree {
                session_id: meta.id.clone(),
                options: WorktreeMergeOptions {
                    strategy: quench_core::MergeStrategy::Squash,
                    commit_message: "feat: v2".to_string(),
                    auto_commit_worktree: true,
                    cleanup_after_merge: true,
                },
            })
            .expect("merge clean");
        match wait_for(&mut events, |event| {
            matches!(event, BridgeEvent::WorktreeMerged { .. })
        }) {
            BridgeEvent::WorktreeMerged { session_id, result } => {
                assert_eq!(session_id, meta.id);
                assert!(result.cleaned_up);
                assert!(result.changed_files >= 1);
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(!worktree_path.exists());
        let recorded = fs::read_to_string(repo.join(".quench").join("worktrees.json"))
            .expect("worktree registry");
        assert!(
            !recorded.contains(meta.id.as_str()),
            "a cleaned-up merge drops the registry entry: {recorded}"
        );
        assert_eq!(
            fs::read_to_string(repo.join("lib.rs")).expect("merged file"),
            "pub fn v() -> u32 { 2 }\n"
        );

        bridge.send(BridgeCommand::Shutdown).expect("shutdown");
    }

    #[test]
    fn new_session_inherits_previous_model_and_modes_and_falls_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let store = Arc::new(FileSessionStore::open(dir.path()).unwrap());
        let mut settings = AppSettings::default();
        let profile = quench_core::ProviderProfile {
            id: "alt-profile".into(),
            name: "Alt".into(),
            kind: quench_core::ProviderKind::default(),
            api_base: "http://127.0.0.1:9/v1".into(),
            api_key: String::new(),
            model: "alt-model".into(),
            available_models: vec!["alt-model".into()],
        };
        settings.profiles.push(profile);
        let settings_store = Arc::new(MemorySettingsStore {
            settings: Mutex::new(Some(settings)),
        });
        let (bridge, mut events) = TokioAgentBridge::start_with_stores(
            test_config(&workspace),
            store.clone(),
            settings_store,
        )
        .unwrap();

        let inherited_model = quench_core::session_model::SessionModel {
            profile_id: "alt-profile".into(),
            model: "alt-model".into(),
            thinking_level: quench_core::ThinkingLevel::High,
        };
        // Explicit inheritance from active session before creation (including Goal -> Agent clamping).
        bridge
            .send(BridgeCommand::CreateOrReuseDesktopSession {
                workspace: workspace.clone(),
                current: None,
                protected: vec![],
                inherit: NewSessionDefaults {
                    model_selection: Some(inherited_model.clone()),
                    execution_modes: Some((
                        quench_core::AgentMode::Goal,
                        quench_core::PermissionMode::Auto,
                    )),
                },
            })
            .unwrap();
        let inherited = expect_created(&mut events);
        assert_eq!(inherited.model_selection, Some(inherited_model.clone()));
        assert_eq!(
            inherited.execution_modes(),
            (
                quench_core::AgentMode::Agent,
                quench_core::PermissionMode::Auto
            )
        );
        wait_for(
            &mut events,
            |e| matches!(e, BridgeEvent::SessionOpened { meta, .. } if meta.id == inherited.id),
        );

        // Plan mode + AcceptEdits inherits verbatim.
        bridge
            .send(BridgeCommand::CreateOrReuseDesktopSession {
                workspace: workspace.clone(),
                current: None,
                protected: vec![inherited.id.clone()],
                inherit: NewSessionDefaults {
                    model_selection: Some(inherited_model.clone()),
                    execution_modes: Some((
                        quench_core::AgentMode::Plan,
                        quench_core::PermissionMode::AcceptEdits,
                    )),
                },
            })
            .unwrap();
        let planned = expect_created(&mut events);
        assert_eq!(planned.model_selection, Some(inherited_model));
        assert_eq!(
            planned.execution_modes(),
            (
                quench_core::AgentMode::Plan,
                quench_core::PermissionMode::AcceptEdits
            )
        );
        wait_for(
            &mut events,
            |e| matches!(e, BridgeEvent::SessionOpened { meta, .. } if meta.id == planned.id),
        );

        // No active page -> falls back cleanly to configured defaults.
        bridge
            .send(BridgeCommand::CreateOrReuseDesktopSession {
                workspace: workspace.clone(),
                current: None,
                protected: vec![inherited.id.clone(), planned.id.clone()],
                inherit: NewSessionDefaults::default(),
            })
            .unwrap();
        let fallback = expect_created(&mut events);
        assert_eq!(
            fallback.execution_modes(),
            (
                quench_core::AgentMode::Agent,
                quench_core::PermissionMode::Ask
            )
        );
        assert_ne!(
            fallback
                .model_selection
                .as_ref()
                .map(|m| m.profile_id.as_str()),
            Some("alt-profile")
        );

        bridge.send(BridgeCommand::Shutdown).unwrap();
    }

    #[test]
    fn composer_drafts_persist_per_session_and_clear_on_empty_or_delete() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let drafts_path = dir.path().join("composer-drafts.json");
        let store = Arc::new(FileSessionStore::open(dir.path()).unwrap());
        let (bridge, mut events) = TokioAgentBridge::start_with_scheduler(
            test_config(&workspace),
            store.clone(),
            Arc::new(MemorySettingsStore::default()),
            None,
            Some(drafts_path.clone()),
        )
        .unwrap();

        let sid_a = SessionId::new("draft-a").unwrap();
        let sid_b = SessionId::new("draft-b").unwrap();
        bridge
            .send(BridgeCommand::SaveComposerDraft {
                session_id: sid_a.clone(),
                text: "unsent for A".into(),
            })
            .unwrap();
        bridge
            .send(BridgeCommand::SaveComposerDraft {
                session_id: sid_b.clone(),
                text: "unsent for B".into(),
            })
            .unwrap();
        bridge
            .send(BridgeCommand::SaveComposerDraft {
                session_id: sid_b.clone(),
                text: String::new(),
            })
            .unwrap();
        // Barrier so queued SaveComposerDraft commands are processed before stop_rx wins.
        bridge.send(BridgeCommand::LoadSessions).unwrap();
        wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::SessionsLoaded { .. })
        });
        bridge.shutdown();

        let saved = load_composer_drafts(&drafts_path);
        assert_eq!(saved.get(&sid_a).map(String::as_str), Some("unsent for A"));
        assert!(!saved.contains_key(&sid_b));

        // Verify sibling queued-prompts persistence file round-trips atomically.
        let queues_path = dir.path().join("queued-prompts.json");
        let mut map = HashMap::new();
        map.insert(
            sid_a.clone(),
            vec![PersistedQueuedPrompt {
                id: 7,
                text: "follow up".into(),
                attachments: vec!["src/lib.rs".into()],
                images: vec![],
                held: true,
            }],
        );
        save_queued_prompts(&queues_path, &map);
        let reloaded = load_queued_prompts(&queues_path);
        assert_eq!(reloaded, map);

        // Restart bridge and verify persisted drafts are emitted on load.
        let (bridge2, mut events2) = TokioAgentBridge::start_with_scheduler(
            test_config(&workspace),
            store,
            Arc::new(MemorySettingsStore::default()),
            None,
            Some(drafts_path),
        )
        .unwrap();
        bridge2.send(BridgeCommand::LoadSessions).unwrap();
        match wait_for(&mut events2, |e| {
            matches!(e, BridgeEvent::ComposerDraftsLoaded { .. })
        }) {
            BridgeEvent::ComposerDraftsLoaded { drafts } => {
                assert_eq!(drafts.get(&sid_a).map(String::as_str), Some("unsent for A"));
                assert!(!drafts.contains_key(&sid_b));
            }
            other => panic!("unexpected event: {other:?}"),
        }
        bridge2.shutdown();
        let _ = events.try_recv();
    }

    #[test]
    fn delete_workspace_sessions_removes_only_matching_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let ws_a = dir.path().join("ws-a");
        let ws_b = dir.path().join("ws-b");
        fs::create_dir_all(&ws_a).unwrap();
        fs::create_dir_all(&ws_b).unwrap();
        let store = Arc::new(FileSessionStore::open(dir.path()).unwrap());

        let s_a = SessionMeta::new(SessionId::new("s-a1").unwrap(), "A1", &ws_a, "m");
        let mut s_child = SessionMeta::new(SessionId::new("s-a-child").unwrap(), "C", &ws_a, "m");
        s_child.parent_session_id = Some(s_a.id.clone());
        let mut s_arch = SessionMeta::new(SessionId::new("s-a-arch").unwrap(), "Arch", &ws_a, "m");
        s_arch.archived = true;
        let s_b = SessionMeta::new(SessionId::new("s-b1").unwrap(), "B1", &ws_b, "m");

        for m in [&s_a, &s_child, &s_arch, &s_b] {
            store.save_meta(m).unwrap();
        }

        let (bridge, mut events) = TokioAgentBridge::start_with_scheduler(
            test_config(&ws_a),
            store.clone(),
            Arc::new(MemorySettingsStore::default()),
            None,
            None,
        )
        .unwrap();
        bridge
            .send(BridgeCommand::DeleteWorkspaceSessions {
                workspace: ws_a,
                force_worktree: false,
            })
            .unwrap();
        match wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::StorageStatsLoaded { .. })
        }) {
            BridgeEvent::StorageStatsLoaded { stats } => {
                assert_eq!(stats.session_count, 1);
            }
            other => panic!("unexpected event: {other:?}"),
        }
        let remaining = store.list_sessions().unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, s_b.id);
        bridge.shutdown();
    }

    #[test]
    fn deleted_workspace_folder_allows_delete_and_blocks_send_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let gone_repo = dir.path().join("deleted-repo");
        let gone_wt = dir.path().join("deleted-wt");
        let store = Arc::new(FileSessionStore::open(dir.path()).unwrap());

        let mut meta =
            SessionMeta::new(SessionId::new("s-gone").unwrap(), "Orphaned", &gone_wt, "m");
        meta.primary_workspace = gone_repo.clone();
        meta.worktree_path = Some(gone_wt.clone());
        meta.worktree_branch = Some("quench/s-gone".into());
        store.save_meta(&meta).unwrap();

        let (bridge, mut events) = TokioAgentBridge::start_with_scheduler(
            test_config(dir.path()),
            store.clone(),
            Arc::new(MemorySettingsStore::default()),
            None,
            None,
        )
        .unwrap();

        // Sending a message to a session whose workspace folder no longer exists reports a clear error.
        bridge
            .send(BridgeCommand::SendAgentCommand {
                session_id: meta.id.clone(),
                command: UserCommand::SendMessage {
                    content: "hello".into(),
                    images: Vec::new(),
                },
                resume: None,
            })
            .unwrap();
        match wait_for(&mut events, |e| matches!(e, BridgeEvent::Error { .. })) {
            BridgeEvent::Error { message, .. } => {
                assert!(
                    message.contains("no longer exists"),
                    "unexpected error message: {message}"
                );
            }
            other => panic!("unexpected event: {other:?}"),
        }

        // Deleting a session whose worktree and repo folders were already removed must still succeed.
        bridge
            .send(BridgeCommand::DeleteSession {
                session_id: meta.id.clone(),
                force_worktree: false,
            })
            .unwrap();
        match wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::SessionDeleted { .. })
        }) {
            BridgeEvent::SessionDeleted { session_id } => assert_eq!(session_id, meta.id),
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(store.load_meta(&meta.id).unwrap().is_none());
        bridge.shutdown();
    }

    #[test]
    fn delete_session_if_empty_prunes_empty_project_and_preserves_used_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let data_root = dir.path().join("data");
        let empty_ws = dir.path().join("empty-proj");
        let used_ws = dir.path().join("used-proj");
        std::fs::create_dir(&empty_ws).unwrap();
        std::fs::create_dir(&used_ws).unwrap();
        let sentinel = empty_ws.join("keep.txt");
        std::fs::write(&sentinel, "keep disk files").unwrap();

        let store = Arc::new(FileSessionStore::open(&data_root).unwrap());
        let pstore = ProjectStore::open(&data_root);
        pstore.register_folder(&empty_ws).unwrap();
        pstore.register_folder(&used_ws).unwrap();

        let empty_id = SessionId::new("ui-empty").unwrap();
        store
            .save_meta(&SessionMeta::new(
                empty_id.clone(),
                "New session",
                &empty_ws,
                "m",
            ))
            .unwrap();

        let used_id = SessionId::new("ui-used").unwrap();
        store
            .save_meta(&SessionMeta::new(
                used_id.clone(),
                "Used session",
                &used_ws,
                "m",
            ))
            .unwrap();
        store
            .append_record(
                &used_id,
                &SessionRecord::UserMessage {
                    turn_id: 1,
                    content: "hi".into(),
                    images: Vec::new(),
                    timestamp_ms: 0,
                },
            )
            .unwrap();

        let pinned_id = SessionId::new("ui-pinned").unwrap();
        let mut pinned_meta = SessionMeta::new(pinned_id.clone(), "Pinned", &used_ws, "m");
        pinned_meta.pinned = true;
        store.save_meta(&pinned_meta).unwrap();

        let (bridge, mut events) = TokioAgentBridge::start_with_scheduler(
            test_config(&used_ws),
            store.clone(),
            Arc::new(MemorySettingsStore::default()),
            None,
            None,
        )
        .unwrap();

        // Try deleting non-empty and pinned sessions via DeleteSessionIfEmpty; both must survive.
        bridge
            .send(BridgeCommand::DeleteSessionIfEmpty {
                session_id: used_id.clone(),
            })
            .unwrap();
        bridge
            .send(BridgeCommand::DeleteSessionIfEmpty {
                session_id: pinned_id.clone(),
            })
            .unwrap();
        // Now delete the truly empty idle session.
        bridge
            .send(BridgeCommand::DeleteSessionIfEmpty {
                session_id: empty_id.clone(),
            })
            .unwrap();

        match wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::SessionDeleted { .. })
        }) {
            BridgeEvent::SessionDeleted { session_id } => assert_eq!(session_id, empty_id),
            other => panic!("unexpected event: {other:?}"),
        }
        match wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::ProjectsLoaded { .. })
        }) {
            BridgeEvent::ProjectsLoaded { projects, .. } => {
                assert_eq!(projects.len(), 1);
                assert_eq!(projects[0].name, "used-proj");
            }
            other => panic!("unexpected event: {other:?}"),
        }

        assert!(store.load_meta(&empty_id).unwrap().is_none());
        assert!(store.load_meta(&used_id).unwrap().is_some());
        assert!(store.load_meta(&pinned_id).unwrap().is_some());
        assert!(empty_ws.is_dir());
        assert_eq!(
            std::fs::read_to_string(&sentinel).unwrap(),
            "keep disk files"
        );
        bridge.shutdown();
    }

    #[test]
    fn external_sync_detects_new_session_project_and_transcript_updates() {
        let dir = tempfile::tempdir().unwrap();
        let data_root = dir.path().join("data");
        let ws = dir.path().join("shared-ws");
        std::fs::create_dir(&ws).unwrap();

        let store = Arc::new(FileSessionStore::open(&data_root).unwrap());
        let pstore = ProjectStore::open(&data_root);
        let s1 = SessionId::new("shared-s1").unwrap();
        store
            .save_meta(&SessionMeta::new(s1.clone(), "Shared", &ws, "m"))
            .unwrap();

        let (bridge, mut events) = TokioAgentBridge::start_with_scheduler(
            test_config(&ws),
            store.clone(),
            Arc::new(MemorySettingsStore::default()),
            None,
            None,
        )
        .unwrap();

        // Watch `s1` so external transcript updates are observed.
        bridge
            .send(BridgeCommand::WatchSession {
                session_id: Some(s1.clone()),
            })
            .unwrap();
        // Wait for the initial sync baseline tick to run (> 1.1s).
        std::thread::sleep(Duration::from_millis(1200));

        // Simulate an external TUI process opening a second store handle and mutating
        // sessions, projects, and the watched session's JSONL transcript.
        let external_store = FileSessionStore::open(&data_root).unwrap();
        let s2 = SessionId::new("external-s2").unwrap();
        external_store
            .save_meta(&SessionMeta::new(s2.clone(), "From TUI", &ws, "m"))
            .unwrap();
        pstore.register_folder(&ws).unwrap();
        external_store
            .append_record(
                &s1,
                &SessionRecord::UserMessage {
                    turn_id: 1,
                    content: "hello from tui".into(),
                    images: Vec::new(),
                    timestamp_ms: 0,
                },
            )
            .unwrap();

        let mut saw_sessions = false;
        let mut saw_projects = false;
        let mut saw_opened = false;
        let deadline = std::time::Instant::now() + Duration::from_secs(6);
        while !(saw_sessions && saw_projects && saw_opened) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for external sync (sessions={saw_sessions}, projects={saw_projects}, opened={saw_opened})"
            );
            match events.try_recv() {
                Ok(BridgeEvent::SessionsLoaded { sessions })
                    if sessions.iter().any(|m| m.id == s2) =>
                {
                    saw_sessions = true;
                }
                Ok(BridgeEvent::ProjectsLoaded { projects, .. })
                    if projects.iter().any(|p| p.name == "shared-ws") =>
                {
                    saw_projects = true;
                }
                Ok(BridgeEvent::SessionOpened { meta, records })
                    if meta.id == s1
                        && records.iter().any(|r| {
                            matches!(r, SessionRecord::UserMessage { content, .. } if content == "hello from tui")
                        }) =>
                {
                    saw_opened = true;
                }
                Ok(_) => {}
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                    panic!("bridge event channel disconnected");
                }
            }
        }
        bridge.shutdown();
    }

    #[test]
    fn external_settings_and_skill_files_reload_live_without_restart() {
        let dir = tempfile::tempdir().unwrap();
        let data_root = dir.path().join("data");
        let ws = dir.path().join("live-ws");
        std::fs::create_dir_all(&data_root).unwrap();
        std::fs::create_dir_all(&ws).unwrap();

        let store = Arc::new(FileSessionStore::open(&data_root).unwrap());
        let file_settings = Arc::new(quench_core::FileSettingsStore::open(&data_root));
        file_settings
            .save_settings(&AppSettings::default())
            .unwrap();

        let (bridge, mut events) = TokioAgentBridge::start_with_scheduler(
            test_config(&ws),
            store,
            file_settings.clone(),
            None,
            None,
        )
        .unwrap();

        // Prime the skill catalog watcher for `ws`.
        bridge
            .send(BridgeCommand::LoadSkills {
                workspace: ws.clone(),
                scope: SkillScope::Workspace,
            })
            .unwrap();
        wait_for(&mut events, |e| {
            matches!(e, BridgeEvent::SkillsLoaded { .. })
        });

        // Wait for the initial sync baseline tick (> 1.1s).
        std::thread::sleep(Duration::from_millis(1200));

        // 1. Externally mutate `settings.json` to add an MCP server (disabled to stay offline)
        //    and update `disabled_skills`.
        let mut srv = McpServerConfig::http(
            "clawhunt-live-fixture",
            "http://127.0.0.1:1/mcp",
            std::iter::empty::<(&str, &str)>(),
        );
        srv.disabled = true;
        let updated = AppSettings {
            disabled_skills: vec!["old-skill".into()],
            mcp_servers: vec![srv],
            ..AppSettings::default()
        };
        file_settings.save_settings(&updated).unwrap();

        // 2. Externally drop a new SKILL.md into `<ws>/.quench/skills/live-demo/SKILL.md`.
        let skill_dir = ws.join(".quench").join("skills").join("live-demo");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: live-demo\ndescription: Live reloaded skill\n---\nHello live skill.\n",
        )
        .unwrap();

        let mut saw_settings = false;
        let mut saw_mcp = false;
        let mut saw_skill = false;
        let deadline = std::time::Instant::now() + Duration::from_secs(6);
        while !(saw_settings && saw_mcp && saw_skill) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for live reload (settings={saw_settings}, mcp={saw_mcp}, skill={saw_skill})"
            );
            match events.try_recv() {
                Ok(BridgeEvent::SettingsLoaded { settings, .. })
                    if settings
                        .mcp_servers
                        .iter()
                        .any(|m| m.name == "clawhunt-live-fixture")
                        && settings.disabled_skills == vec!["old-skill".to_string()] =>
                {
                    saw_settings = true;
                }
                Ok(BridgeEvent::McpStatusUpdated { .. }) => {
                    saw_mcp = true;
                }
                Ok(BridgeEvent::SkillsLoaded { skills, .. })
                    if skills.iter().any(|s| s.name == "live-demo") =>
                {
                    saw_skill = true;
                }
                Ok(_) => {}
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                    panic!("bridge event channel disconnected");
                }
            }
        }
        bridge.shutdown();
    }

    #[test]
    fn startup_loads_settings_projects_and_sessions_without_waiting_for_slow_mcp() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let slow_server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                std::thread::sleep(Duration::from_secs(3));
                let _ = std::io::Write::write_all(
                    &mut stream,
                    b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let data_root = dir.path().join("data");
        std::fs::create_dir_all(&data_root).unwrap();
        let store = Arc::new(FileSessionStore::open(&data_root).unwrap());
        let file_settings = Arc::new(quench_core::FileSettingsStore::open(&data_root));
        let mut settings = AppSettings::default();
        settings.mcp_servers.push(McpServerConfig::http(
            "slow-startup-fixture",
            format!("http://{addr}/mcp"),
            Vec::<(&str, &str)>::new(),
        ));
        file_settings.save_settings(&settings).unwrap();

        let (bridge, mut events) = TokioAgentBridge::start_with_scheduler(
            test_config(dir.path()),
            store,
            file_settings,
            None,
            None,
        )
        .unwrap();

        let started = std::time::Instant::now();
        bridge.send(BridgeCommand::LoadSettings).unwrap();
        bridge.send(BridgeCommand::LoadProjects).unwrap();
        bridge
            .send(BridgeCommand::LoadDesktopSessions {
                marker_root: None,
                prune: false,
            })
            .unwrap();

        let mut saw_settings = false;
        let mut saw_projects = false;
        let mut saw_sessions = false;
        let deadline = started + Duration::from_secs(1);
        while !(saw_settings && saw_projects && saw_sessions) {
            assert!(
                std::time::Instant::now() < deadline,
                "startup blocked behind slow MCP server (settings={saw_settings}, projects={saw_projects}, sessions={saw_sessions})"
            );
            match events.try_recv() {
                Ok(BridgeEvent::SettingsLoaded { .. }) => saw_settings = true,
                Ok(BridgeEvent::ProjectsLoaded { .. }) => saw_projects = true,
                Ok(BridgeEvent::DesktopSessionsLoaded { .. }) => saw_sessions = true,
                Ok(_) => {}
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                    panic!("bridge event channel disconnected");
                }
            }
        }
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "expected startup events before 3s MCP stall, took {:?}",
            started.elapsed()
        );
        bridge.shutdown();
        let _ = slow_server.join();
    }
}
