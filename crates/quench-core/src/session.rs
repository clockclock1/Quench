//! Persistent session storage.
//!
//! A session owns an append-only JSONL transcript plus one metadata entry in the store index, so an
//! interpreter can restart, rebuild the conversation from [`SessionRecord`]s and keep working with
//! full context. Nothing here touches the network or the UI: [`FileSessionStore`] is plain filesystem
//! IO guarded by a process-wide mutex, and [`rebuild_conversation`] is a pure replay function.
//!
//! Session IDs share the validation rule of worktree short IDs, so a valid [`SessionId`] can be used
//! directly as the `short_id` of a Quench worktree branch.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::conversation::{Conversation, Message, ToolCall};
use crate::error::CoreError;
use crate::event::{ApprovalDecision, TurnId};
use crate::worktree::WorktreeInfo;

/// Longest accepted session ID (and therefore longest accepted worktree short ID prefix).
const MAX_SESSION_ID_LEN: usize = 48;

/// Title used until the first user message provides a better one.
pub const DEFAULT_SESSION_TITLE: &str = "New Session";

/// Title the desktop shell uses before a session gets its first user message.
const NEW_SESSION_TITLES: [&str; 2] = ["New Session", "新会话"];

/// Legacy JSON index file name (automatically migrated into [`SQLITE_INDEX_FILE`] once).
const INDEX_FILE: &str = "index.json";

/// Backup copy written once when migrating legacy `index.json` into SQLite.
const LEGACY_INDEX_BACKUP: &str = "index.json.migrated.bak";

/// SQLite (WAL) index database holding session metadata, execution policy, and model selections.
const SQLITE_INDEX_FILE: &str = "index.sqlite";

/// Directory holding one `<id>.jsonl` transcript per session.
const SESSIONS_DIR: &str = "sessions";

/// Sequence used to guarantee uniqueness of generated IDs inside one process.
static SESSION_SEQ: AtomicU64 = AtomicU64::new(0);

fn sql_err(err: rusqlite::Error) -> CoreError {
    CoreError::Session(format!("sqlite index error: {err}"))
}

fn init_sqlite_index(root: &Path) -> Result<rusqlite::Connection, CoreError> {
    let db_path = root.join(SQLITE_INDEX_FILE);
    let mut conn = rusqlite::Connection::open(&db_path).map_err(sql_err)?;
    conn.busy_timeout(std::time::Duration::from_millis(5000))
        .map_err(sql_err)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         CREATE TABLE IF NOT EXISTS store_meta (
             key   TEXT PRIMARY KEY NOT NULL,
             value TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS sessions (
             id                      TEXT PRIMARY KEY NOT NULL,
             updated_at_ms           INTEGER NOT NULL,
             created_at_ms           INTEGER NOT NULL,
             last_user_message_at_ms INTEGER NOT NULL,
             primary_workspace       TEXT NOT NULL,
             parent_session_id       TEXT,
             archived                INTEGER NOT NULL DEFAULT 0,
             pinned                  INTEGER NOT NULL DEFAULT 0,
             meta_json               TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_sessions_updated
             ON sessions (updated_at_ms DESC, id ASC);
         CREATE INDEX IF NOT EXISTS idx_sessions_workspace
             ON sessions (primary_workspace, updated_at_ms DESC);
         CREATE INDEX IF NOT EXISTS idx_sessions_parent
             ON sessions (parent_session_id);",
    )
    .map_err(sql_err)?;

    let migrated: Option<String> = conn
        .query_row(
            "SELECT value FROM store_meta WHERE key = 'migrated_from_json'",
            [],
            |row| row.get(0),
        )
        .ok();
    if migrated.as_deref() != Some("1") {
        let legacy_path = root.join(INDEX_FILE);
        let legacy_sessions: Option<Vec<SessionMeta>> = if legacy_path.is_file() {
            let raw = fs::read_to_string(&legacy_path).map_err(io_error)?;
            if raw.trim().is_empty() {
                None
            } else {
                let parsed: Vec<SessionMeta> = serde_json::from_str(&raw).map_err(|error| {
                    CoreError::Session(format!(
                        "could not parse `{}` during SQLite migration: {error}",
                        legacy_path.display()
                    ))
                })?;
                let backup_path = root.join(LEGACY_INDEX_BACKUP);
                if !backup_path.exists() {
                    let _ = fs::copy(&legacy_path, &backup_path);
                }
                Some(parsed)
            }
        } else {
            None
        };

        let tx = conn.transaction().map_err(sql_err)?;
        if let Some(items) = legacy_sessions {
            for meta in &items {
                upsert_meta_tx(&tx, meta)?;
            }
        }
        tx.execute(
            "INSERT INTO store_meta (key, value) VALUES ('migrated_from_json', '1')
             ON CONFLICT(key) DO UPDATE SET value = '1'",
            [],
        )
        .map_err(sql_err)?;
        tx.commit().map_err(sql_err)?;
    }

    Ok(conn)
}

fn upsert_meta_tx(conn: &rusqlite::Connection, meta: &SessionMeta) -> Result<(), CoreError> {
    let json = serde_json::to_string(meta).map_err(|error| {
        CoreError::Session(format!("could not serialize session metadata: {error}"))
    })?;
    conn.execute(
        "INSERT INTO sessions (
             id, updated_at_ms, created_at_ms, last_user_message_at_ms,
             primary_workspace, parent_session_id, archived, pinned, meta_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(id) DO UPDATE SET
             updated_at_ms = excluded.updated_at_ms,
             created_at_ms = excluded.created_at_ms,
             last_user_message_at_ms = excluded.last_user_message_at_ms,
             primary_workspace = excluded.primary_workspace,
             parent_session_id = excluded.parent_session_id,
             archived = excluded.archived,
             pinned = excluded.pinned,
             meta_json = excluded.meta_json",
        rusqlite::params![
            meta.id.as_str(),
            meta.updated_at_ms as i64,
            meta.created_at_ms as i64,
            meta.last_user_message_at_ms as i64,
            meta.primary_workspace.to_string_lossy().as_ref(),
            meta.parent_session_id.as_ref().map(|p| p.as_str()),
            i64::from(meta.archived),
            i64::from(meta.pinned),
            json,
        ],
    )
    .map_err(sql_err)?;
    Ok(())
}

fn get_meta_conn(
    conn: &rusqlite::Connection,
    id: &SessionId,
) -> Result<Option<SessionMeta>, CoreError> {
    let mut stmt = conn
        .prepare_cached("SELECT meta_json FROM sessions WHERE id = ?1")
        .map_err(sql_err)?;
    let mut rows = stmt.query([id.as_str()]).map_err(sql_err)?;
    let Some(row) = rows.next().map_err(sql_err)? else {
        return Ok(None);
    };
    let raw: String = row.get(0).map_err(sql_err)?;
    let meta = serde_json::from_str(&raw).map_err(|error| {
        CoreError::Session(format!("could not parse session `{id}` metadata: {error}"))
    })?;
    Ok(Some(meta))
}

fn all_sessions_conn(conn: &rusqlite::Connection) -> Result<Vec<SessionMeta>, CoreError> {
    let mut stmt = conn
        .prepare_cached("SELECT meta_json FROM sessions ORDER BY updated_at_ms DESC, id ASC")
        .map_err(sql_err)?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(sql_err)?;
    let mut out = Vec::new();
    for row in rows {
        let raw = row.map_err(sql_err)?;
        let meta = serde_json::from_str(&raw).map_err(|error| {
            CoreError::Session(format!("could not parse indexed session metadata: {error}"))
        })?;
        out.push(meta);
    }
    Ok(out)
}

fn delete_meta_conn(conn: &rusqlite::Connection, id: &SessionId) -> Result<(), CoreError> {
    conn.execute("DELETE FROM sessions WHERE id = ?1", [id.as_str()])
        .map_err(sql_err)?;
    Ok(())
}

/// Milliseconds since the Unix epoch, saturating at `u64::MAX`.
pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

fn io_error(error: std::io::Error) -> CoreError {
    CoreError::Session(error.to_string())
}

fn validate_session_id(id: &str) -> Result<(), CoreError> {
    if id.is_empty()
        || id.len() > MAX_SESSION_ID_LEN
        || id.starts_with('-')
        || id.starts_with('.')
        || id.contains("..")
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(CoreError::Session(format!(
            "invalid session id `{id}`: expected 1..={MAX_SESSION_ID_LEN} ASCII [a-zA-Z0-9_-], no leading `-`/`.` and no `..`"
        )));
    }
    Ok(())
}

/// Returns `true` when `title` is still the generated placeholder.
fn is_placeholder_title(title: &str) -> bool {
    let trimmed = title.trim();
    trimmed.is_empty() || NEW_SESSION_TITLES.contains(&trimmed)
}

/// Derives a compact human title from the first user message.
fn derive_title(content: &str) -> String {
    let first_line = content
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let title: String = first_line.chars().take(60).collect();
    if title.trim().is_empty() {
        DEFAULT_SESSION_TITLE.to_string()
    } else {
        title.trim_end().to_string()
    }
}

/// A validated session identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub String);

impl SessionId {
    /// Validates `id` and wraps it.
    ///
    /// The accepted alphabet is the worktree short-ID alphabet, so every [`SessionId`] is usable as a
    /// worktree `short_id`.
    pub fn new(id: impl Into<String>) -> Result<Self, CoreError> {
        let id = id.into();
        validate_session_id(&id)?;
        Ok(Self(id))
    }

    /// Generates a compact, cross-process unique, validated identifier
    /// (`s-<millis base36>-<process nonce>-<seq hex>`).
    pub fn generate() -> Self {
        let millis = now_ms();
        let seq = SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
        let nonce = process_session_nonce();
        Self(format!("s-{}-{nonce}-{seq:x}", base36(millis)))
    }

    /// Borrows the raw identifier.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Formats a stable 6-char base36 nonce unique to this OS process instance.
fn process_session_nonce() -> &'static str {
    static NONCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NONCE
        .get_or_init(|| {
            let pid = u64::from(std::process::id());
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let addr = (&NONCE as *const _ as usize) as u64;
            // FNV-1a 64-bit mix over pid, high-res clock, and ASLR address.
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            for b in pid
                .to_le_bytes()
                .into_iter()
                .chain(nanos.to_le_bytes())
                .chain(addr.to_le_bytes())
            {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
            const MOD: u64 = 36u64.pow(6);
            let full = base36(h % MOD);
            format!("{full:0>6}")
        })
        .as_str()
}

/// Formats `value` as lowercase base36 without padding.
fn base36(mut value: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut buffer = Vec::new();
    loop {
        buffer.push(DIGITS[(value % 36) as usize]);
        value /= 36;
        if value == 0 {
            break;
        }
    }
    buffer.reverse();
    String::from_utf8_lossy(&buffer).into_owned()
}

impl std::fmt::Display for SessionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for SessionId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<String> for SessionId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for SessionId {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

/// Reference to exact user-selected mode content, not its prompt, credentials or approval grants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedModeRef {
    pub id: String,
    pub source: String,
    pub fingerprint: String,
}
impl SavedModeRef {
    pub fn from_mode(mode: &crate::ModeDefinition) -> Self {
        use sha2::{Digest, Sha256};
        // Serialize semantic fields as a tuple rather than rendered Markdown, which is not injective.
        let doc = serde_json::to_vec(&(
            &mode.id,
            &mode.name,
            &mode.description,
            &mode.body,
            mode.read_only,
            mode.max_steps,
            mode.permission,
            &mode.tools,
            mode.source.as_str(),
        ))
        .expect("mode fields are serializable");
        Self {
            id: mode.id.clone(),
            source: mode.source.as_str().into(),
            fingerprint: format!("{:x}", Sha256::digest(doc)),
        }
    }
    pub fn matches(&self, mode: &crate::ModeDefinition) -> bool {
        self.id == mode.id && self.source == mode.source.as_str() && *self == Self::from_mode(mode)
    }
}

/// Explicit preferences attach to one conversation at one physical workspace. No live tool
/// approvals, external path grants, auth headers or custom prompt bodies are serialized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionExecution {
    pub session_id: SessionId,
    pub workspace: PathBuf,
    pub canonical_workspace: PathBuf,
    pub agent_mode: crate::AgentMode,
    pub permission_mode: crate::PermissionMode,
    pub custom_mode: Option<SavedModeRef>,
    /// Revision one seeded by the user's new-chat default; used only for blank-chat reuse.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    creation_default: bool,
}
impl SessionExecution {
    pub fn bind(meta: &SessionMeta) -> Result<Self, CoreError> {
        if meta.parent_session_id.is_some() {
            return Err(CoreError::Session(
                "Worker execution policy is controlled by its parent.".into(),
            ));
        }
        let canonical_workspace = fs::canonicalize(&meta.workspace).map_err(io_error)?;
        Ok(Self {
            session_id: meta.id.clone(),
            workspace: meta.workspace.clone(),
            canonical_workspace,
            agent_mode: crate::AgentMode::Agent,
            permission_mode: crate::PermissionMode::Ask,
            custom_mode: None,
            creation_default: false,
        })
    }
    pub fn workspace_is_current(&self) -> bool {
        fs::canonicalize(&self.workspace).is_ok_and(|p| p == self.canonical_workspace)
    }
}

/// A corrupt/unknown *explicit* provider choice must not erase the session list nor silently
/// fall back to another endpoint. An empty model can never pass SessionModel::available.
fn read_model_selection<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<crate::session_model::SessionModel>, D::Error> {
    let value = Value::deserialize(d)?;
    Ok((!value.is_null()).then(|| {
        serde_json::from_value(value).unwrap_or_else(|_| crate::session_model::SessionModel {
            profile_id: String::new(),
            model: String::new(),
            thinking_level: crate::ThinkingLevel::Off,
        })
    }))
}

fn read_execution_revision<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    Ok(Value::deserialize(d)?.as_u64().unwrap_or(0))
}

fn read_execution<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<SessionExecution>, D::Error> {
    // An unsupported future enum/shape must not hide all other conversations in the index.
    Ok(serde_json::from_value(Value::deserialize(d)?).ok())
}

/// Everything the shell needs to list and reopen a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMeta {
    /// Stable identifier.
    pub id: SessionId,
    /// Last desktop completion/read transition; existing sessions start with no notice.
    #[serde(default, skip_serializing_if = "CompletionReceipt::is_new")]
    pub completion_receipt: CompletionReceipt,
    /// Human readable title.
    pub title: String,
    /// Workspace the agent currently operates on (the worktree when one is active).
    pub workspace: PathBuf,
    /// Main repository the session started from.
    pub primary_workspace: PathBuf,
    /// Quench branch when the session runs inside a worktree.
    pub worktree_branch: Option<String>,
    /// Worktree root when the session runs inside a worktree.
    pub worktree_path: Option<PathBuf>,
    /// Branch the worktree was created from.
    pub worktree_base_branch: Option<String>,
    /// Only the selected profile ID, model and effort; credentials remain in Settings.
    #[serde(
        default,
        deserialize_with = "read_model_selection",
        skip_serializing_if = "Option::is_none"
    )]
    pub model_selection: Option<crate::session_model::SessionModel>,
    /// Orders async metadata snapshots independently of title and transcript timestamps.
    #[serde(default)]
    pub model_selection_revision: u64,
    /// Explicit desktop controls for this exact conversation and workspace (missing = Agent + Ask).
    #[serde(
        default,
        deserialize_with = "read_execution",
        skip_serializing_if = "Option::is_none"
    )]
    pub execution: Option<SessionExecution>,
    #[serde(default, deserialize_with = "read_execution_revision")]
    pub execution_revision: u64,
    /// Model identifier used for the session.
    pub model: String,
    /// Creation time in milliseconds since the Unix epoch.
    pub created_at_ms: u64,
    /// Last activity in milliseconds since the Unix epoch.
    pub updated_at_ms: u64,
    /// Timestamp (ms since Unix epoch) of the latest user-sent message or supplement.
    /// Zero for brand-new empty sessions or legacy entries created before this field existed.
    #[serde(default)]
    pub last_user_message_at_ms: u64,
    /// Accumulated prompt tokens.
    pub prompt_tokens: u64,
    /// Accumulated completion tokens.
    pub completion_tokens: u64,
    /// Whether the session is hidden from the default sidebar list.
    #[serde(default)]
    pub archived: bool,
    /// Whether the session is pinned near the top of its project group in the sidebar.
    #[serde(default)]
    pub pinned: bool,
    /// Parent session when this one was spawned as a worker by a `task` call.
    ///
    /// Workers are ordinary sessions — they persist a transcript and can be
    /// reopened — but they are listed under their parent rather than at the top
    /// level, so a fan-out does not flood the sidebar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<SessionId>,
}

/// Versioned so old metadata cannot restore a completion after it was read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletionReceipt {
    /// Incremented when a completion is marked unread or when that notice is cleared.
    pub revision: u64,
    /// True only for a completed turn the user has not viewed.
    pub unread: bool,
}
impl CompletionReceipt {
    fn is_new(&self) -> bool {
        *self == Self::default()
    }
    /// Record a transition, not every row selection or duplicate event.
    pub fn set_unread(&mut self, unread: bool) -> bool {
        if self.unread == unread {
            return false;
        }
        self.unread = unread;
        self.revision = self.revision.saturating_add(1);
        true
    }
}

impl SessionMeta {
    /// Builds fresh metadata with zeroed token counters.
    pub fn new(
        id: SessionId,
        title: impl Into<String>,
        workspace: impl Into<PathBuf>,
        model: impl Into<String>,
    ) -> Self {
        let workspace = workspace.into();
        let timestamp = now_ms();
        Self {
            id,
            title: title.into(),
            primary_workspace: workspace.clone(),
            workspace,
            worktree_branch: None,
            worktree_path: None,
            worktree_base_branch: None,
            model: model.into(),
            model_selection: None,
            model_selection_revision: 0,
            completion_receipt: CompletionReceipt::default(),
            execution: None,
            execution_revision: 0,
            created_at_ms: timestamp,
            updated_at_ms: timestamp,
            last_user_message_at_ms: 0,
            prompt_tokens: 0,
            archived: false,
            pinned: false,
            completion_tokens: 0,
            parent_session_id: None,
        }
    }

    /// Bind an explicitly configured default once to brand-new interactive desktop metadata.
    /// Imported, resumed, forked and worker sessions never call this initializer.
    pub fn initialize_desktop_execution(
        &mut self,
        mode: crate::AgentMode,
        permission: crate::PermissionMode,
    ) -> Result<(), CoreError> {
        if self.execution_revision != 0
            || self.execution.is_some()
            || self.parent_session_id.is_some()
            || mode == crate::AgentMode::Goal
        {
            return Err(CoreError::Session(
                "Cannot initialize these new-chat execution defaults.".into(),
            ));
        }
        if (mode, permission) == (crate::AgentMode::Agent, crate::PermissionMode::Ask) {
            return Ok(());
        }
        let mut choice = SessionExecution::bind(self)?;
        choice.agent_mode = mode;
        choice.permission_mode = permission;
        // Leave the established revision-zero restrictions untouched. Non-Ask is an explicit,
        // scoped choice; mark its provenance solely so empty placeholders remain reusable.
        if permission != crate::PermissionMode::Ask {
            choice.creation_default = true;
            self.execution_revision = 1;
        }
        self.execution = Some(choice);
        Ok(())
    }

    /// Timestamp used for sidebar ordering: latest user-sent message, falling back to
    /// creation time for empty drafts or legacy sessions without a recorded send timestamp.
    pub fn last_sent_at_ms(&self) -> u64 {
        if self.last_user_message_at_ms > 0 {
            self.last_user_message_at_ms
        } else {
            self.created_at_ms
        }
    }

    /// Logical scope for a display snapshot; the store verifies physical scope before returning it.
    pub fn scoped_execution(&self) -> Option<&SessionExecution> {
        self.execution.as_ref().filter(|e| {
            e.session_id == self.id
                && e.workspace == self.workspace
                && self.parent_session_id.is_none()
                && (self.execution_revision > 0
                    || (e.agent_mode != crate::AgentMode::Goal
                        && e.permission_mode == crate::PermissionMode::Ask
                        && e.custom_mode.is_none()))
        })
    }
    pub fn execution_modes(&self) -> (crate::AgentMode, crate::PermissionMode) {
        self.scoped_execution()
            .map_or((crate::AgentMode::Agent, crate::PermissionMode::Ask), |e| {
                (e.agent_mode, e.permission_mode)
            })
    }
    pub fn custom_mode_id(&self) -> Option<&str> {
        self.scoped_execution()?
            .custom_mode
            .as_ref()
            .map(|m| m.id.as_str())
    }
    fn revoke_execution(&mut self) {
        self.execution = None;
        self.execution_revision = self.execution_revision.saturating_add(1);
    }
    /// Keep newer model, execution and read-state revisions when metadata arrives out of order.
    pub fn preserve_newer_model(&mut self, current: &Self) {
        if self.id != current.id {
            return;
        }
        if self.completion_receipt.revision < current.completion_receipt.revision {
            self.completion_receipt = current.completion_receipt;
        }
        if self.workspace != current.workspace {
            self.execution = None;
            self.execution_revision = self.execution_revision.max(current.execution_revision);
        } else if self.execution_revision < current.execution_revision {
            self.execution.clone_from(&current.execution);
            self.execution_revision = current.execution_revision;
        }
        if self.model_selection_revision < current.model_selection_revision
            || (self.model_selection.is_none()
                && current.model_selection.is_some()
                && self.model_selection_revision == current.model_selection_revision)
        {
            self.model.clone_from(&current.model);
            self.model_selection.clone_from(&current.model_selection);
            self.model_selection_revision = current.model_selection_revision;
        }
    }

    /// A default desktop session that has not been renamed, used, archived
    /// or attached to a worker/worktree. Callers also need to rule out
    /// transcript records and any in-memory drafts before reusing it.
    pub fn is_pristine_desktop_placeholder(&self) -> bool {
        self.title == DEFAULT_SESSION_TITLE
            && self.updated_at_ms == self.created_at_ms
            && (self.execution_revision == 0
                || (self.execution_revision == 1
                    && self.scoped_execution().is_some_and(|e| e.creation_default)))
            && self.model_selection_revision == 0
            && self.prompt_tokens == 0
            && self.completion_tokens == 0
            && !self.archived
            && !self.pinned
            && self.parent_session_id.is_none()
            && self.worktree_branch.is_none()
            && self.worktree_path.is_none()
            && self.worktree_base_branch.is_none()
            && self.workspace == self.primary_workspace
    }

    /// Points the session at an isolated worktree while keeping the main repository as primary.
    pub fn with_worktree(&mut self, info: &WorktreeInfo) {
        self.workspace = info.path.clone();
        self.primary_workspace = info.repo_root.clone();
        self.worktree_branch = Some(info.branch.clone());
        self.worktree_path = Some(info.path.clone());
        self.worktree_base_branch = Some(info.base_branch.clone());
    }

    /// Marks this session as a worker of `parent`.
    pub fn with_parent(mut self, parent: &SessionId) -> Self {
        self.parent_session_id = Some(parent.clone());
        self
    }
}

/// Default cap on the number of hits [`SessionStore::search`] returns.
pub const MAX_SEARCH_HITS: usize = 50;

/// Characters of context kept on each side of a transcript match.
pub const SEARCH_SNIPPET_PAD: usize = 40;

/// Longest snippet [`session_search_snippet`] produces.
pub const MAX_SEARCH_SNIPPET_CHARS: usize = 160;

/// Longest job description kept as a worker session title.
pub const MAX_WORKER_TITLE_CHARS: usize = 72;

/// One full-text match inside a session title or transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSearchHit {
    /// Session containing the match.
    pub id: SessionId,
    /// Session title at match time (untranslated).
    pub title: String,
    /// Zero-based index of the matching record, or `None` when the title matched.
    pub record_index: Option<usize>,
    /// Single-line window of text around the match.
    pub snippet: String,
}

/// Flattens one transcript record into the text full-text search scans.
///
/// Bookkeeping records (usage, approvals, dispatch markers) carry no user-facing
/// prose and return `None`.
pub fn record_search_text(record: &SessionRecord) -> Option<&str> {
    match record {
        SessionRecord::UserMessage { content, .. } | SessionRecord::Supplement { content, .. } => {
            Some(content)
        }
        SessionRecord::AssistantMessage { content, .. } => Some(content),
        SessionRecord::ToolCallFinished { output, .. } => Some(output),
        SessionRecord::Compacted { summary, .. } => Some(summary),
        SessionRecord::Error { message, .. } => Some(message),
        SessionRecord::ModelRetry { .. }
        | SessionRecord::ModelInterrupted { .. }
        | SessionRecord::WorkUpdated { .. }
        | SessionRecord::TodosUpdated { .. }
        | SessionRecord::ToolCallRequested { .. }
        | SessionRecord::ApprovalResolved { .. }
        | SessionRecord::TurnMetrics { .. }
        | SessionRecord::UsageUpdated { .. }
        | SessionRecord::TurnCancelled { .. } => None,
    }
}

/// Builds a single-line window of text around the first case-insensitive match.
///
/// Returns `None` when the query is blank or absent. Leading/trailing context that
/// was cut is marked with `…` and control characters are flattened to spaces.
pub fn session_search_snippet(text: &str, query: &str) -> Option<String> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    let byte_index = text.to_lowercase().find(&needle)?;
    let match_len = needle.chars().count();
    // Lowercasing may change byte lengths, so count chars without slicing on a
    // non-boundary index (a slice there would panic).
    let char_index = text
        .char_indices()
        .take_while(|(index, _)| *index < byte_index)
        .count();
    let chars: Vec<char> = text.chars().collect();
    let start = char_index.saturating_sub(SEARCH_SNIPPET_PAD);
    let end = (char_index + match_len + SEARCH_SNIPPET_PAD).min(chars.len());
    let mut snippet: String = chars[start..end]
        .iter()
        .map(|ch| if ch.is_control() { ' ' } else { *ch })
        .collect();
    snippet = snippet.split_whitespace().collect::<Vec<_>>().join(" ");
    if start > 0 {
        snippet.insert(0, '…');
    }
    if end < chars.len() {
        snippet.push('…');
    }
    Some(clamp_chars(snippet, MAX_SEARCH_SNIPPET_CHARS))
}

/// Truncates `text` to at most `max` characters, appending `…` when it was cut.
pub fn clamp_chars(mut text: String, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if text.chars().count() <= max {
        return text;
    }
    let index = text
        .char_indices()
        .nth(max)
        .map(|(index, _)| index)
        .unwrap_or(text.len());
    text.truncate(index);
    text.push('…');
    text
}

/// One append-only entry of a session transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionRecord {
    /// Parent-owned delegated job transition; never replay as conversation content.
    WorkUpdated {
        timestamp_ms: u64,
        turn_id: TurnId,
        job: crate::WorkSnapshot,
    },
    /// A user message that started a turn.
    UserMessage {
        /// Wall clock time of the record.
        timestamp_ms: u64,
        /// Turn the message belongs to.
        turn_id: TurnId,
        /// Raw user text.
        content: String,
        /// Inline images attached to the message, as `data:` URLs.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<String>,
    },
    /// Additional user input consumed in this turn, never a new turn/rewind/fork boundary.
    Supplement {
        timestamp_ms: u64,
        turn_id: TurnId,
        content: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<String>,
    },
    /// A complete assistant message (text and/or tool calls).
    AssistantMessage {
        /// Wall clock time of the record.
        timestamp_ms: u64,
        /// Turn the message belongs to.
        turn_id: TurnId,
        /// Assistant text.
        content: String,
        /// Provider reasoning text, when the provider exposes it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_content: Option<String>,
        /// Tool calls requested by the assistant.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<ToolCall>,
    },
    /// A tool call that was dispatched to the registry.
    ToolCallRequested {
        /// Wall clock time of the record.
        timestamp_ms: u64,
        /// Turn the call belongs to.
        turn_id: TurnId,
        /// Provider-supplied call id.
        call_id: String,
        /// Tool name.
        tool_name: String,
        /// Raw tool arguments.
        arguments: Value,
    },
    /// The user's verdict on an approval request.
    ApprovalResolved {
        /// Wall clock time of the record.
        timestamp_ms: u64,
        /// Turn the approval belongs to.
        turn_id: TurnId,
        /// Provider-supplied call id.
        call_id: String,
        /// Tool name.
        tool_name: String,
        /// What the user decided.
        decision: ApprovalDecision,
    },
    /// Session checklist at a committed write; turn_id identifies the writer.
    TodosUpdated {
        timestamp_ms: u64,
        turn_id: TurnId,
        /// Missing on legacy per-turn snapshots, which replay in journal order.
        #[serde(default)]
        revision: u64,
        items: Vec<crate::TodoItem>,
    },
    /// An automatic retry was scheduled for this model step. No intermediate terminal error.
    ModelRetry {
        timestamp_ms: u64,
        turn_id: TurnId,
        attempt: u32,
        max_attempts: u32,
        delay_ms: u64,
        reason: String,
    },
    /// Safe checkpoint before the matching terminal Error. Only visible text is retained;
    /// no incomplete tool arguments, hidden reasoning, or opaque continuation is replayed.
    ModelInterrupted {
        timestamp_ms: u64,
        turn_id: TurnId,
        partial_text: String,
        had_reasoning: bool,
        #[serde(default)]
        exhausted: bool,
    },
    /// A tool result that was fed back to the model.
    ToolCallFinished {
        /// Wall clock time of the record.
        timestamp_ms: u64,
        /// Turn the call belongs to.
        turn_id: TurnId,
        /// Provider-supplied call id.
        call_id: String,
        /// Tool name.
        tool_name: String,
        /// Tool output text.
        output: String,
        /// Whether the output represents a tool error.
        is_error: bool,
    },
    /// Monotone, replaceable checkpoint, independent of the current context-window gauge.
    TurnMetrics {
        timestamp_ms: u64,
        turn_id: TurnId,
        metrics: crate::metrics::TurnMetrics,
    },
    /// Token usage reported by the provider.
    UsageUpdated {
        /// Wall clock time of the record.
        timestamp_ms: u64,
        /// Turn the usage belongs to.
        turn_id: TurnId,
        /// Prompt tokens for this request.
        prompt_tokens: u32,
        /// Completion tokens for this request.
        completion_tokens: u32,
    },
    /// Older conversation messages were replaced with a structured summary checkpoint.
    Compacted {
        /// Wall clock time of the record.
        timestamp_ms: u64,
        /// Turn that triggered the compaction, when it was automatic.
        turn_id: Option<TurnId>,
        /// Summary of the dropped messages.
        summary: String,
        /// Messages kept verbatim after the summary.
        kept_messages: Vec<Message>,
        /// Number of messages before compaction.
        before_messages: usize,
        /// Number of messages after compaction.
        after_messages: usize,
    },
    /// A turn that the user cancelled.
    TurnCancelled {
        /// Wall clock time of the record.
        timestamp_ms: u64,
        /// Cancelled turn.
        turn_id: TurnId,
    },
    /// A turn that failed (provider error, tool loop exceeded, ...).
    Error {
        /// Wall clock time of the record.
        timestamp_ms: u64,
        /// Failed turn, when the failure belongs to one.
        turn_id: Option<TurnId>,
        /// Human readable failure reason.
        message: String,
    },
}

impl SessionRecord {
    /// Turn identifier carried by this record, if any.
    pub fn turn_id(&self) -> Option<TurnId> {
        match self {
            Self::UserMessage { turn_id, .. }
            | Self::Supplement { turn_id, .. }
            | Self::AssistantMessage { turn_id, .. }
            | Self::ToolCallRequested { turn_id, .. }
            | Self::ApprovalResolved { turn_id, .. }
            | Self::ModelRetry { turn_id, .. }
            | Self::ModelInterrupted { turn_id, .. }
            | Self::WorkUpdated { turn_id, .. }
            | Self::TodosUpdated { turn_id, .. }
            | Self::ToolCallFinished { turn_id, .. }
            | Self::TurnMetrics { turn_id, .. }
            | Self::UsageUpdated { turn_id, .. }
            | Self::TurnCancelled { turn_id, .. } => Some(*turn_id),
            Self::Compacted { turn_id, .. } | Self::Error { turn_id, .. } => *turn_id,
        }
    }

    /// Wall clock timestamp of the record.
    pub fn timestamp_ms(&self) -> u64 {
        match self {
            Self::UserMessage { timestamp_ms, .. }
            | Self::Supplement { timestamp_ms, .. }
            | Self::AssistantMessage { timestamp_ms, .. }
            | Self::ToolCallRequested { timestamp_ms, .. }
            | Self::ApprovalResolved { timestamp_ms, .. }
            | Self::ModelRetry { timestamp_ms, .. }
            | Self::ModelInterrupted { timestamp_ms, .. }
            | Self::WorkUpdated { timestamp_ms, .. }
            | Self::TodosUpdated { timestamp_ms, .. }
            | Self::ToolCallFinished { timestamp_ms, .. }
            | Self::TurnMetrics { timestamp_ms, .. }
            | Self::UsageUpdated { timestamp_ms, .. }
            | Self::Compacted { timestamp_ms, .. }
            | Self::TurnCancelled { timestamp_ms, .. }
            | Self::Error { timestamp_ms, .. } => *timestamp_ms,
        }
    }
}

/// Replays `records` into a conversation that is valid for the next provider request.
///
/// Cancelled or failed turns are rolled back to the user message that started them, so the
/// transcript never leaves a dangling `user` message followed by unmatched `tool_calls`.
pub fn rebuild_conversation(
    system_prompt: impl Into<String>,
    records: &[SessionRecord],
) -> Conversation {
    let system_prompt = system_prompt.into();
    let mut conversation = Conversation::new(system_prompt.clone());
    let mut turn_base: HashMap<TurnId, usize> = HashMap::new();
    let mut calls_by_id: HashMap<String, ToolCall> = HashMap::new();
    let mut turn_completed: HashSet<TurnId> = HashSet::new();

    for record in records {
        match record {
            SessionRecord::UserMessage {
                turn_id,
                content,
                images,
                ..
            } => {
                turn_completed.remove(turn_id);
                turn_base.insert(*turn_id, conversation.len());
                if images.is_empty() {
                    conversation.push(Message::user(content.clone()));
                } else {
                    conversation.push(Message::user_with_images(content.clone(), images.clone()));
                }
            }
            SessionRecord::Supplement {
                turn_id,
                content,
                images,
                ..
            } => {
                // A preceding no-tools assistant response was interim, not a terminal answer.
                turn_completed.remove(turn_id);
                conversation.push(Message::user_with_images(content.clone(), images.clone()));
            }
            SessionRecord::AssistantMessage {
                turn_id,
                content,
                reasoning_content,
                tool_calls,
                ..
            } => {
                for call in tool_calls {
                    calls_by_id.insert(call.id.clone(), call.clone());
                }
                if tool_calls.is_empty() {
                    turn_completed.insert(*turn_id);
                }
                conversation.push(Message::assistant_with_reasoning(
                    content.clone(),
                    reasoning_content.clone(),
                    tool_calls.clone(),
                ));
            }
            SessionRecord::ToolCallFinished {
                call_id,
                tool_name,
                output,
                ..
            } => {
                let call = calls_by_id
                    .get(call_id)
                    .cloned()
                    .unwrap_or_else(|| ToolCall::new(call_id.clone(), tool_name.clone(), "{}"));
                conversation.push(Message::tool(&call, output.clone()));
            }
            SessionRecord::TurnCancelled { turn_id, .. } => {
                if let Some(&base_len) = turn_base.get(turn_id) {
                    conversation.truncate_to(base_len);
                }
                turn_completed.remove(turn_id);
            }
            SessionRecord::Error {
                turn_id: Some(turn_id),
                ..
            } => {
                if !turn_completed.contains(turn_id)
                    && let Some(&base_len) = turn_base.get(turn_id)
                {
                    conversation.truncate_to(base_len);
                }
            }
            SessionRecord::Compacted {
                summary,
                kept_messages,
                ..
            } => {
                // A compaction checkpoint replaces everything recorded before it: rebuild from the
                // original system prompt plus the summary and the verbatim kept messages.
                conversation = Conversation::new(system_prompt.clone());
                turn_base.clear();
                turn_completed.clear();
                calls_by_id.clear();
                conversation.push(Message::user(format!(
                    "[Conversation Summary]\n\n{summary}"
                )));
                conversation.push(Message::assistant(
                    "Understood. Continuing from the compacted conversation summary.",
                    Vec::new(),
                ));
                for message in kept_messages {
                    for call in &message.tool_calls {
                        calls_by_id.insert(call.id.clone(), call.clone());
                    }
                    conversation.push(message.clone());
                }
            }
            SessionRecord::ModelInterrupted {
                turn_id,
                partial_text,
                ..
            } => {
                // This is a protocol-valid boundary (all earlier tool calls finished).
                // Mark it as retained for the following Error, not as completed work.
                turn_base.remove(turn_id);
                if !partial_text.is_empty() {
                    conversation.push(Message::assistant(partial_text.clone(), vec![]));
                }
            }
            SessionRecord::ModelRetry { .. }
            | SessionRecord::WorkUpdated { .. }
            | SessionRecord::TodosUpdated { .. }
            | SessionRecord::ToolCallRequested { .. }
            | SessionRecord::ApprovalResolved { .. }
            | SessionRecord::TurnMetrics { .. }
            | SessionRecord::UsageUpdated { .. }
            | SessionRecord::Error { turn_id: None, .. } => {}
        }
    }

    conversation
}

fn copy_session_records<S: SessionStore + ?Sized>(
    store: &S,
    id: &SessionId,
    title: &str,
    records: &[SessionRecord],
    inherit_checklist: bool,
) -> Result<SessionMeta, CoreError> {
    let source = store
        .load_meta(id)?
        .ok_or_else(|| CoreError::Session(format!("unknown session `{id}`")))?;
    let trimmed = title.trim();
    let mut forked = SessionMeta::new(
        SessionId::generate(),
        if trimmed.is_empty() {
            source.title.clone()
        } else {
            trimmed.to_string()
        },
        source.workspace.clone(),
        source.model.clone(),
    );
    // A fork reuses a transcript, so keep its explicit network destination and effort, even if
    // currently unavailable. Never copy an approval, agent mode or custom-mode grant.
    forked.model_selection = source.model_selection.clone();
    forked.primary_workspace = source.primary_workspace.clone();
    forked.worktree_branch = source.worktree_branch.clone();
    forked.worktree_path = source.worktree_path.clone();
    forked.worktree_base_branch = source.worktree_base_branch.clone();
    store.save_meta(&forked)?;
    // Rewinding/retrying reuses the surviving prefix. A branch is a new plan owner:
    // leave the historical tool cards visible but end their legacy projection with an explicit clear.
    let barrier = (!inherit_checklist && records.iter().any(|r| matches!(r,SessionRecord::TodosUpdated{..}) ||
        matches!(r,SessionRecord::ToolCallRequested{tool_name,..}|SessionRecord::ToolCallFinished{tool_name,..} if tool_name=="todo")
    )).then(||SessionRecord::TodosUpdated{timestamp_ms:now_ms(),turn_id:records.iter().filter_map(SessionRecord::turn_id).max().unwrap_or_default(),revision:1,items:vec![]});
    for record in records
        .iter()
        .filter(|r| inherit_checklist || !matches!(r, SessionRecord::TodosUpdated { .. }))
        .chain(barrier.iter())
    {
        if let Err(error) = store.append_record(&forked.id, record) {
            let _ = store.delete_session(&forked.id);
            return Err(error);
        }
    }
    Ok(forked)
}

fn apply_execution(
    meta: &mut SessionMeta,
    expected: u64,
    mut choice: SessionExecution,
) -> Result<(), CoreError> {
    if meta.execution_revision != expected
        || meta.id != choice.session_id
        || meta.workspace != choice.workspace
        || meta.parent_session_id.is_some()
        || !choice.workspace_is_current()
    {
        return Err(CoreError::Session(
            "Conversation or workspace changed. Reopen it and select the policy again.".into(),
        ));
    }
    meta.execution_revision = meta
        .execution_revision
        .checked_add(1)
        .ok_or_else(|| CoreError::Session("Invalid execution-settings revision".into()))?;
    choice.creation_default = false;
    meta.execution = Some(choice);
    Ok(())
}

/// Durable storage for session metadata and transcripts.
pub trait SessionStore: Send + Sync {
    /// Lists sessions, most recently updated first.
    fn list_sessions(&self) -> Result<Vec<SessionMeta>, CoreError>;

    /// Loads one session's metadata.
    fn load_meta(&self, id: &SessionId) -> Result<Option<SessionMeta>, CoreError>;

    /// Inserts or replaces one session's metadata.
    fn save_meta(&self, meta: &SessionMeta) -> Result<(), CoreError>;

    /// Persist a single session's newest read marker, without changing its sort order.
    fn set_completion_receipt(
        &self,
        id: &SessionId,
        receipt: CompletionReceipt,
    ) -> Result<(), CoreError> {
        if let Some(mut meta) = self.load_meta(id)?
            && receipt.revision > meta.completion_receipt.revision
        {
            meta.completion_receipt = receipt;
            self.save_meta(&meta)?;
        }
        Ok(())
    }

    /// Atomic compare-and-swap of one session's execution settings. Never transfer authority
    /// across concurrent workspace changes, forks or children.
    fn set_execution(
        &self,
        id: &SessionId,
        expected: u64,
        choice: SessionExecution,
    ) -> Result<SessionMeta, CoreError> {
        let mut meta = self
            .load_meta(id)?
            .ok_or_else(|| CoreError::Session("unknown session".into()))?;
        apply_execution(&mut meta, expected, choice)?;
        self.save_meta(&meta)?;
        Ok(meta)
    }

    /// Patch only model preferences, preserving concurrent transcript/accounting updates.
    fn set_model_selection(
        &self,
        id: &SessionId,
        choice: crate::session_model::SessionModel,
    ) -> Result<SessionMeta, CoreError> {
        let mut meta = self
            .load_meta(id)?
            .ok_or_else(|| CoreError::Session(format!("unknown session {id}")))?;
        meta.model.clone_from(&choice.model);
        meta.model_selection = Some(choice);
        meta.model_selection_revision = meta.model_selection_revision.saturating_add(1);
        self.save_meta(&meta)?;
        Ok(meta)
    }

    /// Appends one transcript record and refreshes the matching metadata entry.
    fn append_record(&self, id: &SessionId, record: &SessionRecord) -> Result<(), CoreError>;

    /// Loads a session's transcript in append order.
    fn load_records(&self, id: &SessionId) -> Result<Vec<SessionRecord>, CoreError>;

    /// Read a bounded, text-only tail for an explicitly referenced conversation.
    fn reference_tail(&self, _id: &SessionId) -> Result<Vec<(String, String)>, CoreError> {
        Err(CoreError::Session(
            "This session store does not support bounded transcript references.".into(),
        ))
    }

    /// Loads a transcript while the caller still wants it; cancellation is not an error.
    /// File-backed storage checks at JSONL record boundaries. Other stores opt into the
    /// cancellation granularity they can provide.
    fn load_records_while(
        &self,
        id: &SessionId,
        keep_going: &dyn Fn() -> bool,
    ) -> Result<Option<Vec<SessionRecord>>, CoreError> {
        if !keep_going() {
            return Ok(None);
        }
        let records = self.load_records(id)?;
        Ok(keep_going().then_some(records))
    }

    /// Whether the transcript is empty; file stores can avoid parsing it.
    fn is_transcript_empty(&self, id: &SessionId) -> Result<bool, CoreError> {
        self.load_records(id).map(|records| records.is_empty())
    }

    /// At desktop startup only, retire duplicate pristine placeholders per
    /// workspace. Stores without an atomic registry update leave them intact.
    fn prune_pristine_placeholders(&self) -> Result<(), CoreError> {
        Ok(())
    }

    /// Preserve the explicitly viewed placeholder, if any, during startup maintenance.
    fn prune_pristine_placeholders_preserving(
        &self,
        preferred: Option<&SessionId>,
    ) -> Result<(), CoreError> {
        if preferred.is_none() {
            self.prune_pristine_placeholders()
        } else {
            Ok(())
        }
    }

    /// Preserve any conversations with independent desktop UI state during placeholder cleanup.
    fn prune_pristine_placeholders_except(&self, protected: &[SessionId]) -> Result<(), CoreError> {
        if protected.len() <= 1 {
            self.prune_pristine_placeholders_preserving(protected.first())
        } else {
            Ok(())
        }
    }

    /// Renames a session and returns the refreshed metadata.
    fn rename_session(&self, id: &SessionId, title: &str) -> Result<SessionMeta, CoreError>;

    /// Deletes a session's metadata and transcript.
    fn delete_session(&self, id: &SessionId) -> Result<(), CoreError>;

    /// Archives (or restores) a session and returns the refreshed metadata.
    ///
    /// Implemented over [`Self::load_meta`] + [`Self::save_meta`], so every store
    /// inherits it without extra code.
    fn set_archived(&self, id: &SessionId, archived: bool) -> Result<SessionMeta, CoreError> {
        let mut meta = self
            .load_meta(id)?
            .ok_or_else(|| CoreError::Session(format!("unknown session `{id}`")))?;
        meta.archived = archived;
        meta.updated_at_ms = meta.updated_at_ms.max(now_ms());
        self.save_meta(&meta)?;
        Ok(meta)
    }

    /// Pins or unpins a session without altering its transcript.
    ///
    /// Implemented over [`Self::load_meta`] + [`Self::save_meta`], so every store
    /// inherits it without extra code.
    fn set_pinned(&self, id: &SessionId, pinned: bool) -> Result<SessionMeta, CoreError> {
        let mut meta = self
            .load_meta(id)?
            .ok_or_else(|| CoreError::Session(format!("unknown session `{id}`")))?;
        meta.pinned = pinned;
        self.save_meta(&meta)?;
        Ok(meta)
    }

    /// Creates a persisted worker session under `parent` and returns its metadata.
    ///
    /// The worker inherits the parent's workspace (including worktree pointers) and
    /// model, so a sub-agent sees exactly the tree its parent does. Its title is the
    /// job description, which is what the sidebar shows once it collapses under the
    /// parent.
    fn spawn_worker(&self, parent: &SessionMeta, title: &str) -> Result<SessionMeta, CoreError> {
        let title = clamp_chars(title.trim().to_string(), MAX_WORKER_TITLE_CHARS);
        let title = if title.is_empty() {
            "Sub-agent".to_string()
        } else {
            title
        };
        let mut worker = SessionMeta::new(
            SessionId::generate(),
            title,
            &parent.workspace,
            &parent.model,
        )
        .with_parent(&parent.id);
        worker.primary_workspace = parent.primary_workspace.clone();
        worker.worktree_branch = parent.worktree_branch.clone();
        worker.worktree_path = parent.worktree_path.clone();
        worker.worktree_base_branch = parent.worktree_base_branch.clone();
        self.save_meta(&worker)?;
        Ok(worker)
    }

    /// Copies a session's transcript into a fresh session with a new id.
    ///
    /// The fork keeps the source workspace (including worktree pointers) and model
    /// but starts with zeroed token counters. Transcript records are copied
    /// verbatim, so `turn_id` ordering stays continuous and the kernel derives the
    /// next turn from the copied maximum.
    fn fork_session(&self, id: &SessionId, title: &str) -> Result<SessionMeta, CoreError> {
        copy_session_records(self, id, title, &self.load_records(id)?, false)
    }

    /// Directory where sibling per-turn file snapshots should live, if backed by disk.
    fn snapshots_dir(&self) -> Option<PathBuf> {
        None
    }

    /// Data root directory where sibling ACP compression sidecars (`acp/<id>.acp.json`) live.
    fn acp_data_root(&self) -> Option<PathBuf> {
        None
    }

    /// Replaces a session's transcript atomically and recalculates its metadata counters.
    fn replace_records(
        &self,
        _id: &SessionId,
        _records: &[SessionRecord],
    ) -> Result<SessionMeta, CoreError> {
        Err(CoreError::Session(
            "this session store does not support replacing transcript records".to_string(),
        ))
    }

    /// Rewinds a session in-place to right before the zero-based `turn`-th user message.
    ///
    /// Discards that user turn and every subsequent record from the session transcript,
    /// recalculates token counters, and returns the rewound user message plus all discarded
    /// turn IDs in descending order (newest first) so callers can optionally roll back file
    /// snapshots cleanly. Never splits a tool-call pair because `start` is strictly a
    /// [`SessionRecord::UserMessage`] boundary.
    fn rewind_to_turn(&self, id: &SessionId, turn: usize) -> Result<RewindResult, CoreError> {
        let records = self.load_records(id)?;
        let start = records
            .iter()
            .enumerate()
            .filter_map(|(i, r)| matches!(r, SessionRecord::UserMessage { .. }).then_some(i))
            .nth(turn)
            .ok_or_else(|| CoreError::Session("turn not found".into()))?;
        let rewound_user_message = records[start].clone();
        let kept_records = records[..start].to_vec();
        let mut discarded_turn_ids = Vec::new();
        let mut seen = HashSet::new();
        for record in &records[start..] {
            if let Some(turn_id) = record.turn_id()
                && seen.insert(turn_id)
            {
                discarded_turn_ids.push(turn_id);
            }
        }
        discarded_turn_ids.sort_unstable_by(|a, b| b.cmp(a));
        let meta = self.replace_records(id, &kept_records)?;
        Ok(RewindResult {
            meta,
            kept_records,
            rewound_user_message,
            discarded_turn_ids,
        })
    }

    /// Rewinds a session in-place to right before the zero-based `entry_index`-th user input,
    /// counting both [`SessionRecord::UserMessage`] and mid-turn [`SessionRecord::Supplement`]
    /// equally.
    ///
    /// Refuses to split an unanswered tool-call batch. When rewinding a mid-turn supplement,
    /// its `turn_id` still exists in `kept_records` and is excluded from `discarded_turn_ids`
    /// so earlier completed file edits from the same turn are not rolled back by default.
    fn rewind_to_user_entry(
        &self,
        id: &SessionId,
        entry_index: usize,
    ) -> Result<RewindResult, CoreError> {
        let records = self.load_records(id)?;
        let start = records
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                matches!(
                    r,
                    SessionRecord::UserMessage { .. } | SessionRecord::Supplement { .. }
                )
                .then_some(i)
            })
            .nth(entry_index)
            .ok_or_else(|| CoreError::Session("user entry not found".into()))?;
        let mut pending_calls = std::collections::HashSet::<&str>::new();
        for record in &records[..start] {
            match record {
                SessionRecord::ToolCallRequested { call_id, .. } => {
                    pending_calls.insert(call_id.as_str());
                }
                SessionRecord::ToolCallFinished { call_id, .. } => {
                    pending_calls.remove(call_id.as_str());
                }
                _ => {}
            }
        }
        if !pending_calls.is_empty() {
            return Err(CoreError::Session(
                "cannot rewind across an incomplete tool call batch".into(),
            ));
        }
        let rewound_user_message = records[start].clone();
        let kept_records = records[..start].to_vec();
        let kept_turns: HashSet<_> = kept_records.iter().filter_map(|r| r.turn_id()).collect();
        let mut discarded_turn_ids = Vec::new();
        let mut seen = HashSet::new();
        for record in &records[start..] {
            if let Some(turn_id) = record.turn_id()
                && !kept_turns.contains(&turn_id)
                && seen.insert(turn_id)
            {
                discarded_turn_ids.push(turn_id);
            }
        }
        discarded_turn_ids.sort_unstable_by(|a, b| b.cmp(a));
        let meta = self.replace_records(id, &kept_records)?;
        Ok(RewindResult {
            meta,
            kept_records,
            rewound_user_message,
            discarded_turn_ids,
        })
    }

    /// Fork at a zero-based user-message boundary. With `include_turn`, copy through
    /// the end of that turn. Otherwise return its prompt for editing or retrying.
    /// Never truncate the original session or split tool calls from their results.
    fn fork_at_turn(
        &self,
        id: &SessionId,
        turn: usize,
        include_turn: bool,
        title: &str,
    ) -> Result<(SessionMeta, SessionRecord), CoreError> {
        let records = self.load_records(id)?;
        let mut starts = records
            .iter()
            .enumerate()
            .filter_map(|(i, r)| matches!(r, SessionRecord::UserMessage { .. }).then_some(i));
        let start = starts
            .nth(turn)
            .ok_or_else(|| CoreError::Session("turn not found".into()))?;
        let end = if include_turn {
            starts.next().unwrap_or(records.len())
        } else {
            start
        };
        let meta = copy_session_records(self, id, title, &records[..end], !include_turn)?;
        Ok((meta, records[start].clone()))
    }

    /// Fork at a zero-based user-input boundary counting both [`SessionRecord::UserMessage`]
    /// and mid-turn [`SessionRecord::Supplement`] equally.
    ///
    /// With `include_entry`, copies through the end of the response segment before the next
    /// user message or supplement; otherwise stops strictly before this entry (refusing if
    /// doing so would separate an unanswered tool call from its result) and returns the entry
    /// itself so the caller can load it into the composer for editing.
    fn fork_at_user_entry(
        &self,
        id: &SessionId,
        entry_index: usize,
        include_entry: bool,
        title: &str,
    ) -> Result<(SessionMeta, SessionRecord), CoreError> {
        let records = self.load_records(id)?;
        let mut starts = records.iter().enumerate().filter_map(|(i, r)| {
            matches!(
                r,
                SessionRecord::UserMessage { .. } | SessionRecord::Supplement { .. }
            )
            .then_some(i)
        });
        let start = starts
            .nth(entry_index)
            .ok_or_else(|| CoreError::Session("user entry not found".into()))?;
        let end = if include_entry {
            starts.next().unwrap_or(records.len())
        } else {
            start
        };
        // Never fork across an open tool-call batch.
        let mut pending_calls = std::collections::HashSet::<&str>::new();
        for record in &records[..end] {
            match record {
                SessionRecord::ToolCallRequested { call_id, .. } => {
                    pending_calls.insert(call_id.as_str());
                }
                SessionRecord::ToolCallFinished { call_id, .. } => {
                    pending_calls.remove(call_id.as_str());
                }
                _ => {}
            }
        }
        if !pending_calls.is_empty() {
            return Err(CoreError::Session(
                "cannot fork across an incomplete tool call batch".into(),
            ));
        }
        let meta = copy_session_records(self, id, title, &records[..end], !include_entry)?;
        Ok((meta, records[start].clone()))
    }

    /// Reads a foreign transcript into normalised Quench records.
    ///
    /// This is the safe entry point for [`crate::import::parse_transcript`] output:
    /// it always creates a *new* session, so an import can never overwrite an
    /// existing transcript, and it replays the stored records once to prove the
    /// result is loadable before handing the metadata back.
    fn import_transcript(
        &self,
        workspace: &std::path::Path,
        model: &str,
        title: Option<&str>,
        transcript: &crate::import::ImportedTranscript,
    ) -> Result<SessionMeta, CoreError>
    where
        Self: Sized,
    {
        crate::import::import_transcript(self, workspace, model, title, transcript)
    }

    /// Case-insensitive full-text search over session titles and transcripts.
    ///
    /// Results are ordered newest session first, then transcript order. `limit` is
    /// clamped to `1..=`[`MAX_SEARCH_HITS`].
    fn search(&self, query: &str, limit: usize) -> Result<Vec<SessionSearchHit>, CoreError> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, MAX_SEARCH_HITS);
        let mut hits = Vec::new();
        for meta in self.list_sessions()? {
            if meta.title.to_lowercase().contains(&needle) {
                hits.push(SessionSearchHit {
                    id: meta.id.clone(),
                    title: meta.title.clone(),
                    record_index: None,
                    snippet: meta.title.clone(),
                });
                if hits.len() >= limit {
                    break;
                }
            }
            let records = match self.load_records(&meta.id) {
                Ok(records) => records,
                Err(error) => {
                    tracing::warn!(
                        session_id = %meta.id.as_str(),
                        error = %error,
                        "skipping unreadable session during search"
                    );
                    continue;
                }
            };
            for (index, record) in records.iter().enumerate() {
                let Some(text) = record_search_text(record) else {
                    continue;
                };
                let Some(snippet) = session_search_snippet(text, &needle) else {
                    continue;
                };
                hits.push(SessionSearchHit {
                    id: meta.id.clone(),
                    title: meta.title.clone(),
                    record_index: Some(index),
                    snippet,
                });
                if hits.len() >= limit {
                    break;
                }
            }
            if hits.len() >= limit {
                break;
            }
        }
        Ok(hits)
    }

    /// Computes total session counts and on-disk storage usage when backed by a directory.
    fn storage_stats(&self) -> Result<StorageStats, CoreError> {
        let sessions = self.list_sessions()?;
        let archived_count = sessions.iter().filter(|m| m.archived).count();
        Ok(StorageStats {
            session_count: sessions.len(),
            archived_count,
            total_bytes: 0,
            data_dir: PathBuf::new(),
        })
    }

    /// Permanently deletes every archived session, returning how many were removed.
    fn clear_archived_sessions(&self) -> Result<usize, CoreError> {
        let archived: Vec<SessionId> = self
            .list_sessions()?
            .into_iter()
            .filter(|m| m.archived)
            .map(|m| m.id)
            .collect();
        let count = archived.len();
        for id in archived {
            self.delete_session(&id)?;
        }
        Ok(count)
    }
}

/// Result of rewinding a session in-place before a user turn.
#[derive(Debug, Clone, PartialEq)]
pub struct RewindResult {
    /// Updated session metadata with recalculated token counts and timestamp.
    pub meta: SessionMeta,
    /// Transcript records kept before the rewound user turn.
    pub kept_records: Vec<SessionRecord>,
    /// The `SessionRecord::UserMessage` that was rewound.
    pub rewound_user_message: SessionRecord,
    /// Distinct turn IDs removed by the rewind, ordered newest-first for file rollback.
    pub discarded_turn_ids: Vec<TurnId>,
}

/// Disk usage summary of a [`FileSessionStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageStats {
    /// Total number of persisted sessions in the index (active + archived).
    pub session_count: usize,
    /// Number of archived sessions eligible for bulk cleanup.
    pub archived_count: usize,
    /// Total size in bytes of `index.json` and all `.jsonl` session transcripts.
    pub total_bytes: u64,
    /// Root directory of the session store.
    pub data_dir: PathBuf,
}

/// Hybrid store: `<root>/index.sqlite` (WAL ACID index) plus `<root>/sessions/<id>.jsonl`.
///
/// Legacy `<root>/index.json` files are automatically migrated once on [`Self::open`] inside a
/// single SQLite transaction, preserving `<root>/index.json.migrated.bak`.
#[derive(Debug)]
pub struct FileSessionStore {
    root: PathBuf,
    db: Mutex<rusqlite::Connection>,
}

impl FileSessionStore {
    /// Opens (and creates or migrates when needed) a store rooted at `root`.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, CoreError> {
        let root = root.into();
        fs::create_dir_all(root.join(SESSIONS_DIR)).map_err(io_error)?;
        let conn = init_sqlite_index(&root)?;
        Ok(Self {
            root,
            db: Mutex::new(conn),
        })
    }

    /// Opens Quench's data directory (see [`crate::paths::data_root`]).
    pub fn default_location() -> Result<Self, CoreError> {
        Self::open(crate::paths::data_root()?)
    }

    /// Store root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Path of one session's transcript.
    fn records_path(&self, id: &SessionId) -> PathBuf {
        self.root
            .join(SESSIONS_DIR)
            .join(format!("{}.jsonl", id.as_str()))
    }

    fn guard(&self) -> Result<MutexGuard<'_, rusqlite::Connection>, CoreError> {
        self.db
            .lock()
            .map_err(|_| CoreError::Session("session store lock was poisoned".to_string()))
    }

    /// Scans `sessions/*.jsonl` and restores index rows for any valid transcript files
    /// missing from `index.sqlite`. Existing rows are never modified, and recovered entries
    /// leave `execution` unset (`None`, safely defaulting to `Agent + Ask`).
    pub fn recover_missing_index_entries(
        &self,
        default_workspace: &Path,
    ) -> Result<usize, CoreError> {
        let mut conn = self.guard()?;
        let known: HashSet<String> = {
            let mut stmt = conn
                .prepare_cached("SELECT id FROM sessions")
                .map_err(sql_err)?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(sql_err)?;
            let mut set = HashSet::new();
            for row in rows {
                set.insert(row.map_err(sql_err)?);
            }
            set
        };
        let sessions_dir = self.root.join(SESSIONS_DIR);
        if !sessions_dir.exists() {
            return Ok(0);
        }
        let mut to_insert = Vec::new();
        let mut entries: Vec<_> = fs::read_dir(&sessions_dir)
            .map_err(io_error)?
            .filter_map(Result::ok)
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if known.contains(stem) || validate_session_id(stem).is_err() {
                continue;
            }
            let id = SessionId(stem.to_string());
            let records = self.read_records(&id).unwrap_or_default();
            if records.is_empty() {
                continue;
            }
            let mut created_at = u64::MAX;
            let mut updated_at = 0u64;
            let mut last_user_at = 0u64;
            let mut title = DEFAULT_SESSION_TITLE.to_string();
            let mut prompt_tokens = 0u64;
            let mut completion_tokens = 0u64;
            for rec in &records {
                let ts = rec.timestamp_ms();
                if ts > 0 && ts < created_at {
                    created_at = ts;
                }
                if ts > updated_at {
                    updated_at = ts;
                }
                match rec {
                    SessionRecord::UserMessage { content, .. } => {
                        if ts > last_user_at {
                            last_user_at = ts;
                        }
                        if is_placeholder_title(&title) {
                            title = derive_title(content);
                        }
                    }
                    SessionRecord::Supplement { .. } if ts > last_user_at => {
                        last_user_at = ts;
                    }
                    SessionRecord::UsageUpdated {
                        prompt_tokens: pt,
                        completion_tokens: ct,
                        ..
                    } => {
                        prompt_tokens += u64::from(*pt);
                        completion_tokens += u64::from(*ct);
                    }
                    _ => {}
                }
            }
            if created_at == u64::MAX {
                created_at = updated_at;
            }
            let mut meta = SessionMeta::new(id, title, default_workspace, "");
            meta.created_at_ms = created_at;
            meta.updated_at_ms = updated_at;
            meta.last_user_message_at_ms = last_user_at;
            meta.prompt_tokens = prompt_tokens;
            meta.completion_tokens = completion_tokens;
            to_insert.push(meta);
        }
        let count = to_insert.len();
        if count > 0 {
            let tx = conn.transaction().map_err(sql_err)?;
            for meta in &to_insert {
                upsert_meta_tx(&tx, meta)?;
            }
            tx.commit().map_err(sql_err)?;
        }
        Ok(count)
    }

    fn read_records(&self, id: &SessionId) -> Result<Vec<SessionRecord>, CoreError> {
        Ok(
            Self::read_record_snapshot(self.open_record_snapshot(id)?, &|| true)?
                .unwrap_or_default(),
        )
    }

    /// Open the append-only file and capture its committed length while the store is locked.
    fn open_record_snapshot(
        &self,
        id: &SessionId,
    ) -> Result<Option<(PathBuf, fs::File, u64)>, CoreError> {
        let path = self.records_path(id);
        let file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(error)),
        };
        let committed_len = file.metadata().map_err(io_error)?.len();
        Ok(Some((path, file, committed_len)))
    }

    fn read_record_snapshot(
        snapshot: Option<(PathBuf, fs::File, u64)>,
        keep_going: &dyn Fn() -> bool,
    ) -> Result<Option<Vec<SessionRecord>>, CoreError> {
        use std::io::{BufRead, Read};
        let Some((path, file, committed_len)) = snapshot else {
            return Ok(keep_going().then_some(Vec::new()));
        };
        let mut reader = std::io::BufReader::new(file.take(committed_len));
        let mut records = Vec::new();
        let mut line = String::new();
        let mut line_number = 0usize;
        while keep_going() {
            line.clear();
            if reader.read_line(&mut line).map_err(io_error)? == 0 {
                return Ok(keep_going().then_some(records));
            }
            line_number += 1;
            if line.trim().is_empty() {
                continue;
            }
            let record = match serde_json::from_str::<SessionRecord>(&line) {
                Ok(record) => record,
                Err(error) if !line.ends_with('\n') => {
                    tracing::warn!(
                        path = %path.display(),
                        line = line_number,
                        error = %error,
                        "skipping truncated trailing session record"
                    );
                    continue;
                }
                Err(error) => {
                    return Err(CoreError::Session(format!(
                        "could not parse `{}` line {}: {error}",
                        path.display(),
                        line_number
                    )));
                }
            };
            records.push(record);
        }
        Ok(None)
    }
}

impl SessionStore for FileSessionStore {
    fn set_completion_receipt(
        &self,
        id: &SessionId,
        receipt: CompletionReceipt,
    ) -> Result<(), CoreError> {
        validate_session_id(id.as_str())?;
        let conn = self.guard()?;
        if let Some(mut meta) = get_meta_conn(&conn, id)?
            && receipt.revision > meta.completion_receipt.revision
        {
            meta.completion_receipt = receipt;
            upsert_meta_tx(&conn, &meta)?;
        }
        Ok(())
    }

    fn list_sessions(&self) -> Result<Vec<SessionMeta>, CoreError> {
        let mut conn = self.guard()?;
        let mut sessions = all_sessions_conn(&conn)?;
        // An index can contain thousands of sessions sharing the same project. Validate each
        // distinct path once per listing, never cache permissions across requests.
        let mut dirty_indices = Vec::new();
        let mut physical = HashMap::new();
        for (idx, meta) in sessions.iter_mut().enumerate() {
            let mut changed = false;
            if meta.last_user_message_at_ms == 0 && meta.updated_at_ms > meta.created_at_ms {
                let path = self.records_path(&meta.id);
                if let Ok(text) = fs::read_to_string(&path) {
                    let mut latest = 0u64;
                    for line in text.lines() {
                        if !line.contains("\"user_message\"") && !line.contains("\"supplement\"") {
                            continue;
                        }
                        if let Ok(record) = serde_json::from_str::<SessionRecord>(line)
                            && matches!(
                                record,
                                SessionRecord::UserMessage { .. }
                                    | SessionRecord::Supplement { .. }
                            )
                        {
                            latest = latest.max(record.timestamp_ms());
                        }
                    }
                    if latest > 0 {
                        meta.last_user_message_at_ms = latest;
                        changed = true;
                    }
                }
            }
            if meta.execution.is_some()
                && !meta.scoped_execution().is_some_and(|e| {
                    physical
                        .entry(e.workspace.clone())
                        .or_insert_with(|| fs::canonicalize(&e.workspace).ok())
                        .as_ref()
                        == Some(&e.canonical_workspace)
                })
            {
                meta.revoke_execution();
                changed = true;
            }
            if changed {
                dirty_indices.push(idx);
            }
        }
        if !dirty_indices.is_empty() {
            let tx = conn.transaction().map_err(sql_err)?;
            for idx in dirty_indices {
                upsert_meta_tx(&tx, &sessions[idx])?;
            }
            tx.commit().map_err(sql_err)?;
        }
        Ok(sessions)
    }

    fn load_meta(&self, id: &SessionId) -> Result<Option<SessionMeta>, CoreError> {
        validate_session_id(id.as_str())?;
        let conn = self.guard()?;
        let Some(mut meta) = get_meta_conn(&conn, id)? else {
            return Ok(None);
        };
        if meta.execution.is_some()
            && !meta
                .scoped_execution()
                .is_some_and(|e| e.workspace_is_current())
        {
            // Revoke once and bump the revision: a click from before a moved/missing junction
            // cannot reauthorize the new physical directory under the same display path.
            meta.revoke_execution();
            upsert_meta_tx(&conn, &meta)?;
            return Ok(Some(meta));
        }
        Ok(Some(meta))
    }

    fn save_meta(&self, meta: &SessionMeta) -> Result<(), CoreError> {
        validate_session_id(meta.id.as_str())?;
        let conn = self.guard()?;
        let patched = match get_meta_conn(&conn, &meta.id)? {
            Some(existing) => {
                let mut patched = meta.clone();
                patched.preserve_newer_model(&existing);
                patched
            }
            None => meta.clone(),
        };
        upsert_meta_tx(&conn, &patched)
    }

    fn set_execution(
        &self,
        id: &SessionId,
        expected: u64,
        choice: SessionExecution,
    ) -> Result<SessionMeta, CoreError> {
        validate_session_id(id.as_str())?;
        let conn = self.guard()?;
        let mut meta = get_meta_conn(&conn, id)?
            .ok_or_else(|| CoreError::Session("unknown session".into()))?;
        apply_execution(&mut meta, expected, choice)?;
        upsert_meta_tx(&conn, &meta)?;
        Ok(meta)
    }

    fn set_model_selection(
        &self,
        id: &SessionId,
        choice: crate::session_model::SessionModel,
    ) -> Result<SessionMeta, CoreError> {
        validate_session_id(id.as_str())?;
        let conn = self.guard()?;
        let mut meta = get_meta_conn(&conn, id)?
            .ok_or_else(|| CoreError::Session(format!("unknown session {id}")))?;
        meta.model.clone_from(&choice.model);
        meta.model_selection = Some(choice);
        meta.model_selection_revision = meta.model_selection_revision.saturating_add(1);
        upsert_meta_tx(&conn, &meta)?;
        Ok(meta)
    }

    fn append_record(&self, id: &SessionId, record: &SessionRecord) -> Result<(), CoreError> {
        validate_session_id(id.as_str())?;
        let mut conn = self.guard()?;
        let mut line = serde_json::to_string(record).map_err(|error| {
            CoreError::Session(format!("could not serialize session record: {error}"))
        })?;
        line.push('\n');
        let path = self.records_path(id);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(io_error)?;
        }
        // Acquire a cross-process SQLite write lock (`BEGIN IMMEDIATE`) before appending so
        // concurrent store instances never interleave JSONL lines or lose token increments.
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(sql_err)?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(io_error)?;
        file.write_all(line.as_bytes()).map_err(io_error)?;
        file.flush().map_err(io_error)?;
        // Checkpoints carry no index fields. Avoid rewriting the global session list on every tool.
        if matches!(
            record,
            SessionRecord::TurnMetrics { .. } | SessionRecord::TodosUpdated { .. }
        ) || matches!(record, SessionRecord::WorkUpdated {job,..}
                if !job.phase.settled() && !job.details.trace.is_empty())
        {
            tx.commit().map_err(sql_err)?;
            return Ok(());
        }

        if let Some(mut meta) = get_meta_conn(&tx, id)? {
            let timestamp = record.timestamp_ms();
            if timestamp > meta.updated_at_ms {
                meta.updated_at_ms = timestamp;
            }
            if let SessionRecord::UsageUpdated {
                prompt_tokens,
                completion_tokens,
                ..
            } = record
            {
                meta.prompt_tokens += u64::from(*prompt_tokens);
                meta.completion_tokens += u64::from(*completion_tokens);
            }
            if let SessionRecord::UserMessage { content, .. } = record {
                if timestamp > meta.last_user_message_at_ms {
                    meta.last_user_message_at_ms = timestamp;
                }
                if is_placeholder_title(&meta.title) {
                    meta.title = derive_title(content);
                }
            }
            if matches!(record, SessionRecord::Supplement { .. })
                && timestamp > meta.last_user_message_at_ms
            {
                meta.last_user_message_at_ms = timestamp;
            }
            upsert_meta_tx(&tx, &meta)?;
        }
        tx.commit().map_err(sql_err)?;
        Ok(())
    }

    fn snapshots_dir(&self) -> Option<PathBuf> {
        Some(self.root.join("snapshots"))
    }

    fn acp_data_root(&self) -> Option<PathBuf> {
        Some(self.root.clone())
    }

    fn replace_records(
        &self,
        id: &SessionId,
        records: &[SessionRecord],
    ) -> Result<SessionMeta, CoreError> {
        validate_session_id(id.as_str())?;
        let conn = self.guard()?;
        let path = self.records_path(id);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(io_error)?;
        }
        let mut buf = String::new();
        for record in records {
            let line = serde_json::to_string(record).map_err(|error| {
                CoreError::Session(format!("could not serialize session record: {error}"))
            })?;
            buf.push_str(&line);
            buf.push('\n');
        }
        let sessions_dir = self.root.join(SESSIONS_DIR);
        let mut temp = tempfile::NamedTempFile::new_in(&sessions_dir).map_err(io_error)?;
        {
            use std::io::Write as _;
            temp.write_all(buf.as_bytes()).map_err(io_error)?;
            temp.as_file().sync_all().map_err(io_error)?;
        }
        temp.persist(&path).map_err(|err| io_error(err.error))?;

        // Rewriting a transcript invalidates positional message refs in the ACP sidecar.
        if let Ok(acp_store) = crate::acp::AcpStore::open(&self.root) {
            let _ = acp_store.delete(id);
        }

        let mut meta = get_meta_conn(&conn, id)?
            .ok_or_else(|| CoreError::Session(format!("unknown session `{id}`")))?;
        let mut prompt_tokens = 0u64;
        let mut completion_tokens = 0u64;
        let mut last_user_message_at_ms = 0u64;
        for record in records {
            if let SessionRecord::UsageUpdated {
                prompt_tokens: p,
                completion_tokens: c,
                ..
            } = record
            {
                prompt_tokens += u64::from(*p);
                completion_tokens += u64::from(*c);
            }
            if matches!(
                record,
                SessionRecord::UserMessage { .. } | SessionRecord::Supplement { .. }
            ) {
                last_user_message_at_ms = last_user_message_at_ms.max(record.timestamp_ms());
            }
        }
        meta.prompt_tokens = prompt_tokens;
        meta.completion_tokens = completion_tokens;
        meta.last_user_message_at_ms = last_user_message_at_ms;
        if !records
            .iter()
            .any(|record| matches!(record, SessionRecord::UserMessage { .. }))
        {
            meta.title = DEFAULT_SESSION_TITLE.to_string();
        }
        meta.updated_at_ms = meta.updated_at_ms.max(now_ms());
        upsert_meta_tx(&conn, &meta)?;
        Ok(meta)
    }

    fn reference_tail(&self, id: &SessionId) -> Result<Vec<(String, String)>, CoreError> {
        validate_session_id(id.as_str())?;
        let snapshot = {
            let _guard = self.guard()?;
            match fs::symlink_metadata(self.records_path(id)) {
                Ok(m) if !m.file_type().is_file() => {
                    return Err(CoreError::Session(
                        "Reference history is not a regular file.".into(),
                    ));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(e) => return Err(io_error(e)),
                _ => {}
            }
            self.open_record_snapshot(id)?
        };
        match snapshot {
            Some((_, file, size)) => crate::session_reference::tail(file, size),
            None => Ok(Vec::new()),
        }
    }

    fn load_records(&self, id: &SessionId) -> Result<Vec<SessionRecord>, CoreError> {
        validate_session_id(id.as_str())?;
        let _guard = self.guard()?;
        self.read_records(id)
    }

    fn load_records_while(
        &self,
        id: &SessionId,
        keep_going: &dyn Fn() -> bool,
    ) -> Result<Option<Vec<SessionRecord>>, CoreError> {
        validate_session_id(id.as_str())?;
        if !keep_going() {
            return Ok(None);
        }
        let snapshot = {
            let _guard = self.guard()?;
            self.open_record_snapshot(id)?
        };
        // Reading a huge history no longer holds the lock used by other agent turns,
        // appends or metadata updates. Ignore records appended after this snapshot.
        Self::read_record_snapshot(snapshot, keep_going)
    }

    fn is_transcript_empty(&self, id: &SessionId) -> Result<bool, CoreError> {
        validate_session_id(id.as_str())?;
        match fs::symlink_metadata(self.records_path(id)) {
            Ok(meta) => Ok(meta.file_type().is_file() && meta.len() == 0),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(err) => Err(io_error(err)),
        }
    }

    fn prune_pristine_placeholders(&self) -> Result<(), CoreError> {
        self.prune_pristine_placeholders_preserving(None)
    }

    fn prune_pristine_placeholders_preserving(
        &self,
        preferred: Option<&SessionId>,
    ) -> Result<(), CoreError> {
        self.prune_pristine_placeholders_except(
            preferred.map(std::slice::from_ref).unwrap_or_default(),
        )
    }
    fn prune_pristine_placeholders_except(&self, protected: &[SessionId]) -> Result<(), CoreError> {
        let protected: HashSet<_> = protected.iter().collect();
        let mut conn = self.guard()?;
        let sessions = all_sessions_conn(&conn)?;
        let parents: HashSet<_> = sessions
            .iter()
            .filter_map(|meta| meta.parent_session_id.clone())
            .collect();
        let mut order: Vec<_> = sessions.iter().collect();
        order.sort_unstable_by(|a, b| {
            // A deliberately selected, still-empty chat owns its workspace's spare slot.
            protected
                .contains(&b.id)
                .cmp(&protected.contains(&a.id))
                .then_with(|| b.created_at_ms.cmp(&a.created_at_ms))
                .then_with(|| a.id.as_str().cmp(b.id.as_str()))
        });
        let mut workspace_seen = HashSet::new();
        let mut redundant = Vec::new();
        for meta in order {
            if !meta.is_pristine_desktop_placeholder()
                || parents.contains(&meta.id)
                || !self.is_transcript_empty(&meta.id).unwrap_or(false)
            {
                continue;
            }
            if !workspace_seen.insert(meta.primary_workspace.clone())
                && !protected.contains(&meta.id)
            {
                redundant.push(meta.id.clone());
            }
        }
        if redundant.is_empty() {
            return Ok(());
        }
        // Remove only index rows under the append/index lock. Never unlink
        // journals, attachments or worktree files during automatic cleanup.
        let tx = conn.transaction().map_err(sql_err)?;
        for id in &redundant {
            delete_meta_conn(&tx, id)?;
        }
        tx.commit().map_err(sql_err)
    }

    fn rename_session(&self, id: &SessionId, title: &str) -> Result<SessionMeta, CoreError> {
        validate_session_id(id.as_str())?;
        let conn = self.guard()?;
        let mut meta = get_meta_conn(&conn, id)?
            .ok_or_else(|| CoreError::Session(format!("unknown session `{id}`")))?;
        let trimmed = title.trim();
        meta.title = if trimmed.is_empty() {
            DEFAULT_SESSION_TITLE.to_string()
        } else {
            trimmed.to_string()
        };
        meta.updated_at_ms = meta.updated_at_ms.max(now_ms());
        upsert_meta_tx(&conn, &meta)?;
        Ok(meta)
    }

    fn delete_session(&self, id: &SessionId) -> Result<(), CoreError> {
        validate_session_id(id.as_str())?;
        let conn = self.guard()?;
        delete_meta_conn(&conn, id)?;
        let path = self.records_path(id);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_error(error)),
        }
    }

    fn storage_stats(&self) -> Result<StorageStats, CoreError> {
        let conn = self.guard()?;
        let (session_count, archived_count): (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(archived), 0) FROM sessions",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(sql_err)?;
        let mut total_bytes = [
            SQLITE_INDEX_FILE.to_string(),
            format!("{SQLITE_INDEX_FILE}-wal"),
            format!("{SQLITE_INDEX_FILE}-shm"),
        ]
        .iter()
        .map(|name| {
            fs::metadata(self.root.join(name))
                .map(|m| m.len())
                .unwrap_or(0)
        })
        .sum::<u64>();
        if let Ok(entries) = fs::read_dir(self.root.join(SESSIONS_DIR)) {
            for entry in entries.flatten() {
                if let Ok(meta) = entry.metadata()
                    && meta.is_file()
                {
                    total_bytes = total_bytes.saturating_add(meta.len());
                }
            }
        }
        Ok(StorageStats {
            session_count: session_count.max(0) as usize,
            archived_count: archived_count.max(0) as usize,
            total_bytes,
            data_dir: self.root.clone(),
        })
    }

    fn clear_archived_sessions(&self) -> Result<usize, CoreError> {
        let mut conn = self.guard()?;
        let removed_ids: Vec<SessionId> = {
            let mut stmt = conn
                .prepare_cached("SELECT id FROM sessions WHERE archived = 1")
                .map_err(sql_err)?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(sql_err)?;
            let mut ids = Vec::new();
            for row in rows {
                ids.push(SessionId(row.map_err(sql_err)?));
            }
            ids
        };
        if removed_ids.is_empty() {
            return Ok(0);
        }
        let tx = conn.transaction().map_err(sql_err)?;
        for id in &removed_ids {
            delete_meta_conn(&tx, id)?;
        }
        tx.commit().map_err(sql_err)?;
        for id in &removed_ids {
            let path = self.records_path(id);
            let _ = fs::remove_file(&path);
        }
        Ok(removed_ids.len())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn completion_receipt_is_session_local_and_rejects_stale_writes() {
        let dir = tempfile::tempdir().unwrap();
        let db = FileSessionStore::open(dir.path()).unwrap();
        let a = SessionMeta::new(SessionId::generate(), "A", dir.path(), "model");
        let b = SessionMeta::new(SessionId::generate(), "B", dir.path(), "model");
        db.save_meta(&a).unwrap();
        db.save_meta(&b).unwrap();
        let mut notice = CompletionReceipt::default();
        assert!(notice.set_unread(true));
        db.set_completion_receipt(&a.id, notice).unwrap();
        assert!(
            db.load_meta(&a.id)
                .unwrap()
                .unwrap()
                .completion_receipt
                .unread
        );
        assert_eq!(
            db.load_meta(&b.id).unwrap().unwrap().completion_receipt,
            CompletionReceipt::default()
        );
        let inherited = db.fork_session(&a.id, "fork").unwrap();
        assert!(!inherited.completion_receipt.unread);
        let mut read = notice;
        assert!(read.set_unread(false));
        assert!(!read.set_unread(false));
        db.set_completion_receipt(&a.id, read).unwrap();
        db.set_completion_receipt(&a.id, notice).unwrap();
        db.save_meta(&a).unwrap();
        drop(db);
        let stored = FileSessionStore::open(dir.path())
            .unwrap()
            .load_meta(&a.id)
            .unwrap()
            .unwrap();
        assert_eq!(stored.completion_receipt, read);
        assert_eq!(stored.updated_at_ms, a.updated_at_ms);
        let old = serde_json::to_value(&a).unwrap();
        assert!(old.get("completion_receipt").is_none());
        assert_eq!(
            serde_json::from_value::<SessionMeta>(old)
                .unwrap()
                .completion_receipt,
            CompletionReceipt::default()
        );
    }

    #[test]
    fn new_desktop_session_default_is_scoped_and_preserves_blank_reuse() {
        use crate::{AgentMode, PermissionMode};
        let (root, db) = temp_store();
        let fresh = || {
            SessionMeta::new(
                SessionId::generate(),
                DEFAULT_SESSION_TITLE,
                root.path(),
                "test",
            )
        };
        let mut a = fresh();
        a.initialize_desktop_execution(AgentMode::Agent, PermissionMode::Auto)
            .unwrap();
        assert_eq!(
            a.execution_modes(),
            (AgentMode::Agent, PermissionMode::Auto)
        );
        assert_eq!(a.execution_revision, 1);
        assert!(a.is_pristine_desktop_placeholder());
        assert!(
            a.initialize_desktop_execution(AgentMode::Agent, PermissionMode::Ask)
                .is_err()
        );
        db.save_meta(&a).unwrap();
        let stored = db.load_meta(&a.id).unwrap().unwrap();
        assert_eq!(stored, a);
        let mut changed = stored.scoped_execution().unwrap().clone();
        changed.permission_mode = PermissionMode::AcceptEdits;
        let changed = db.set_execution(&a.id, 1, changed).unwrap();
        assert!(!changed.is_pristine_desktop_placeholder());
        assert_eq!(
            db.fork_session(&a.id, "fork").unwrap().execution_modes(),
            (AgentMode::Agent, PermissionMode::Ask)
        );
        assert!(
            fresh()
                .with_parent(&a.id)
                .initialize_desktop_execution(AgentMode::Agent, PermissionMode::Auto)
                .is_err()
        );
        assert!(
            fresh()
                .initialize_desktop_execution(AgentMode::Goal, PermissionMode::Auto)
                .is_err()
        );
        let mut spoof = a;
        spoof.execution_revision = 0;
        assert_eq!(
            spoof.execution_modes(),
            (AgentMode::Agent, PermissionMode::Ask)
        );
    }

    #[test]
    fn session_execution_scope_is_local_durable_and_safe_on_stale_or_invalid_metadata() {
        use crate::{AgentMode, PermissionMode};
        let root = tempfile::tempdir().unwrap();
        let ws = root.path().join("project");
        fs::create_dir(&ws).unwrap();
        let db = FileSessionStore::open(root.path()).unwrap();
        let mut a = SessionMeta::new(
            SessionId::generate(),
            DEFAULT_SESSION_TITLE,
            ws.clone(),
            "same",
        );
        let b = SessionMeta::new(SessionId::generate(), "other", ws.clone(), "same");
        db.save_meta(&a).unwrap();
        db.save_meta(&b).unwrap();
        let old = a.clone();
        let mut e = SessionExecution::bind(&a).unwrap();
        e.agent_mode = AgentMode::Goal;
        e.permission_mode = PermissionMode::Auto;
        a = db.set_execution(&a.id, 0, e.clone()).unwrap();
        assert!(!a.is_pristine_desktop_placeholder());
        assert!(db.set_execution(&a.id, 0, e.clone()).is_err());
        assert!(db.set_execution(&b.id, 0, e.clone()).is_err());
        db.save_meta(&old).unwrap(); // old title/usage snapshot cannot revert this choice
        assert_eq!(
            db.load_meta(&a.id).unwrap().unwrap().execution_modes(),
            (AgentMode::Goal, PermissionMode::Auto)
        );
        let fork = db.fork_session(&a.id, "fork").unwrap();
        assert_eq!(
            fork.execution_modes(),
            (AgentMode::Agent, PermissionMode::Ask)
        );
        let worker = a.clone().with_parent(&b.id);
        assert_eq!(
            worker.execution_modes(),
            (AgentMode::Agent, PermissionMode::Ask)
        );
        assert!(SessionExecution::bind(&worker).is_err());
        let mut bad_model = serde_json::to_value(&a).unwrap();
        bad_model["model_selection"] =
            serde_json::json!({"profile_id":"old","model":"old","thinking_level":"future"});
        let parsed: SessionMeta = serde_json::from_value(bad_model).unwrap();
        assert!(
            !parsed
                .model_selection
                .unwrap()
                .available(&crate::AppSettings::default())
        );
        let mut bad_revision = serde_json::to_value(&a).unwrap();
        bad_revision["execution_revision"] = "future".into();
        assert_eq!(
            serde_json::from_value::<SessionMeta>(bad_revision)
                .unwrap()
                .execution_modes(),
            (AgentMode::Agent, PermissionMode::Ask)
        );
        let mut corrupted = serde_json::to_value(&a).unwrap();
        corrupted["execution"]["agent_mode"] = "future".into();
        let legacy_dir = tempfile::tempdir().unwrap();
        let legacy = serde_json::json!([corrupted, serde_json::to_value(&b).unwrap()]);
        fs::write(
            legacy_dir.path().join(INDEX_FILE),
            serde_json::to_vec(&legacy).unwrap(),
        )
        .unwrap();
        let reopened = FileSessionStore::open(legacy_dir.path()).unwrap();
        assert_eq!(reopened.list_sessions().unwrap().len(), 2);
        assert_eq!(
            reopened
                .load_meta(&a.id)
                .unwrap()
                .unwrap()
                .execution_modes(),
            (AgentMode::Agent, PermissionMode::Ask)
        );
        // Replace with otherwise valid controls bound to a different physical directory.
        let mut wrong = a.clone();
        wrong.execution.as_mut().unwrap().canonical_workspace = legacy_dir.path().to_owned();
        {
            let conn =
                rusqlite::Connection::open(legacy_dir.path().join(SQLITE_INDEX_FILE)).unwrap();
            upsert_meta_tx(&conn, &wrong).unwrap();
        }
        assert_eq!(
            reopened
                .load_meta(&a.id)
                .unwrap()
                .unwrap()
                .execution_modes(),
            (AgentMode::Agent, PermissionMode::Ask)
        );
        let mut moved = a.clone();
        moved.workspace = root.path().to_owned();
        assert_eq!(
            moved.execution_modes(),
            (AgentMode::Agent, PermissionMode::Ask)
        );
    }

    use super::*;

    fn temp_store() -> (tempfile::TempDir, FileSessionStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = FileSessionStore::open(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn desktop_navigation_prune_preserves_the_selected_blank_session() {
        let (_dir, store) = temp_store();
        let selected = SessionId::new("older-selected").unwrap();
        for (id, time) in [
            (selected.clone(), 5),
            (SessionId::new("newer-empty").unwrap(), 10),
        ] {
            let mut meta = SessionMeta::new(id, DEFAULT_SESSION_TITLE, "workspace", "m");
            meta.created_at_ms = time;
            meta.updated_at_ms = time;
            store.save_meta(&meta).unwrap();
        }
        store
            .prune_pristine_placeholders_preserving(Some(&selected))
            .unwrap();
        assert_eq!(
            store
                .list_sessions()
                .unwrap()
                .iter()
                .map(|m| &m.id)
                .collect::<Vec<_>>(),
            vec![&selected]
        );
    }

    #[test]
    fn browser_workspace_multiple_blank_conversations_are_protected_from_cleanup() {
        let (_dir, store) = temp_store();
        let a = SessionId::new("browser-a").unwrap();
        let b = SessionId::new("browser-b").unwrap();
        for id in [&a, &b, &SessionId::new("unused").unwrap()] {
            store
                .save_meta(&SessionMeta::new(
                    id.clone(),
                    DEFAULT_SESSION_TITLE,
                    "project",
                    "model",
                ))
                .unwrap();
        }
        store
            .prune_pristine_placeholders_except(&[a.clone(), b.clone()])
            .unwrap();
        assert!(store.load_meta(&a).unwrap().is_some() && store.load_meta(&b).unwrap().is_some());
        assert_eq!(store.list_sessions().unwrap().len(), 2);
    }

    #[test]
    fn startup_prunes_only_redundant_pristine_empty_sessions_per_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileSessionStore::open(dir.path()).unwrap();
        let specs = [
            ("older-empty", "a", DEFAULT_SESSION_TITLE, false, 5),
            ("newer-empty", "a", DEFAULT_SESSION_TITLE, false, 10),
            ("other-project", "b", DEFAULT_SESSION_TITLE, false, 9),
            ("renamed", "a", "Keep / title", false, 1),
            ("archived", "a", DEFAULT_SESSION_TITLE, true, 2),
            ("has-record", "a", DEFAULT_SESSION_TITLE, false, 4),
            ("worker-parent", "a", DEFAULT_SESSION_TITLE, false, 3),
            ("worker-child", "a", DEFAULT_SESSION_TITLE, false, 8),
        ];
        for (id, path, title, archived, time) in specs {
            let mut meta = SessionMeta::new(SessionId::new(id).unwrap(), title, path, "m");
            meta.created_at_ms = time;
            meta.updated_at_ms = time;
            meta.archived = archived;
            if id == "worker-child" {
                meta = meta.with_parent(&SessionId::new("worker-parent").unwrap());
            }
            store.save_meta(&meta).unwrap();
            if id == "has-record" {
                let path = store.records_path(&meta.id);
                // Conservatively preserve even an unreadable non-empty transcript.
                fs::write(path, b"nonempty").unwrap();
            }
        }
        store.prune_pristine_placeholders().unwrap();
        store.prune_pristine_placeholders().unwrap();
        let remaining = store.list_sessions().unwrap();
        assert_eq!(remaining.len(), 7);
        assert!(
            !remaining
                .iter()
                .any(|meta| meta.id.as_str() == "older-empty")
        );
        assert!(
            remaining
                .iter()
                .any(|meta| meta.id.as_str() == "has-record")
        );
    }

    #[test]
    fn transcript_read_can_cancel_before_a_later_bad_line() {
        let (_dir, store) = temp_store();
        let id = SessionId::new("session-cancel").unwrap();
        let valid = serde_json::to_string(&SessionRecord::UserMessage {
            timestamp_ms: 1,
            turn_id: 1,
            content: "first".into(),
            images: vec![],
        })
        .unwrap();
        fs::write(
            store.records_path(&id),
            format!("{valid}\n\ninvalid JSON\n"),
        )
        .unwrap();
        let checks = std::cell::Cell::new(0);
        let cancelled = store
            .load_records_while(&id, &|| {
                checks.set(checks.get() + 1);
                checks.get() <= 2
            })
            .unwrap();
        assert!(cancelled.is_none());
        assert_eq!(checks.get(), 3);
        assert!(
            store
                .load_records(&id)
                .unwrap_err()
                .to_string()
                .contains("line 3")
        );
        fs::write(store.records_path(&id), format!("{valid}\r\n\r\n{valid}")).unwrap();
        assert_eq!(store.load_records(&id).unwrap().len(), 2);
    }

    #[test]
    fn generated_session_ids_include_process_nonce_and_stay_valid() {
        let a = SessionId::generate();
        let b = SessionId::generate();
        assert_ne!(a, b);
        validate_session_id(a.as_str()).unwrap();
        validate_session_id(b.as_str()).unwrap();
        let parts: Vec<&str> = a.as_str().split('-').collect();
        assert_eq!(parts.len(), 4, "expected s-<ts>-<nonce>-<seq>, got {a:?}");
        assert_eq!(parts[0], "s");
        assert_eq!(parts[2].len(), 6);
        assert!(b.as_str().contains(&format!("-{}-", parts[2])));
    }

    #[test]
    fn concurrent_independent_stores_append_without_corruption_or_lost_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let init_store = FileSessionStore::open(&root).unwrap();
        let id = SessionId::generate();
        let meta = SessionMeta::new(id.clone(), "Concurrent", &root, "test");
        init_store.save_meta(&meta).unwrap();
        drop(init_store);

        let mut handles = Vec::new();
        for worker in 0..8u64 {
            let root = root.clone();
            let id = id.clone();
            handles.push(std::thread::spawn(move || {
                let store = FileSessionStore::open(&root).unwrap();
                for i in 0..100u64 {
                    store
                        .append_record(
                            &id,
                            &SessionRecord::UsageUpdated {
                                timestamp_ms: worker * 1000 + i,
                                turn_id: worker * 1000 + i,
                                prompt_tokens: 1,
                                completion_tokens: 2,
                            },
                        )
                        .unwrap();
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let verify = FileSessionStore::open(&root).unwrap();
        let records = verify.load_records(&id).unwrap();
        assert_eq!(records.len(), 800);
        let meta = verify.load_meta(&id).unwrap().unwrap();
        assert_eq!(meta.prompt_tokens, 800);
        assert_eq!(meta.completion_tokens, 1600);
    }

    #[test]
    fn truncated_trailing_record_is_recovered_and_search_skips_corrupt_sessions() {
        let (_dir, store) = temp_store();
        let tail_id = SessionId::new("session-tail").unwrap();
        let tail_meta = SessionMeta::new(tail_id.clone(), "Tail", _dir.path(), "m");
        store.save_meta(&tail_meta).unwrap();
        let valid = serde_json::to_string(&SessionRecord::UserMessage {
            timestamp_ms: 1,
            turn_id: 1,
            content: "needle-tail-ok".into(),
            images: vec![],
        })
        .unwrap();
        let mut raw = String::new();
        for _ in 0..20 {
            raw.push_str(&valid);
            raw.push('\n');
        }
        raw.push_str("{\"type\":\"assistant_message\",\"content\":\"half");
        fs::write(store.records_path(&tail_id), &raw).unwrap();
        let recovered = store.load_records(&tail_id).unwrap();
        assert_eq!(recovered.len(), 20);
        // Original file is preserved untouched on disk.
        assert_eq!(
            fs::read_to_string(store.records_path(&tail_id)).unwrap(),
            raw
        );

        // A mid-file corrupt session must not block search across healthy sessions.
        let bad_id = SessionId::new("session-bad").unwrap();
        store
            .save_meta(&SessionMeta::new(bad_id.clone(), "Bad", _dir.path(), "m"))
            .unwrap();
        fs::write(store.records_path(&bad_id), format!("{valid}\nnot-json\n")).unwrap();
        let hits = store.search("needle-tail-ok", 10).unwrap();
        assert!(hits.iter().any(|h| h.id == tail_id));
    }

    #[test]
    fn transcript_preview_does_not_block_a_concurrent_append_or_include_it() {
        let (_dir, store) = temp_store();
        let id = SessionId::new("session-snapshot").unwrap();
        let record = SessionRecord::UserMessage {
            timestamp_ms: 1,
            turn_id: 1,
            content: "one".into(),
            images: vec![],
        };
        store
            .save_meta(&SessionMeta::new(id.clone(), "test", ".", "m"))
            .unwrap();
        store.append_record(&id, &record).unwrap();
        let checks = std::cell::Cell::new(0);
        // Enter the reader's first record pass after its snapshot has been opened.
        let original = store
            .load_records_while(&id, &|| {
                checks.set(checks.get() + 1);
                if checks.get() == 2 {
                    store.append_record(&id, &record).unwrap();
                }
                true
            })
            .unwrap()
            .unwrap();
        assert_eq!(original.len(), 1);
        assert_eq!(store.load_records(&id).unwrap().len(), 2);
    }

    #[test]
    fn session_ids_are_validated_and_generated_ids_stay_valid() {
        assert!(SessionId::new("session-a_1").is_ok());
        for bad in [
            "",
            "../bad",
            "a/b",
            "-flag",
            ".hidden",
            "a b",
            &"x".repeat(49),
        ] {
            match SessionId::new(bad) {
                Err(CoreError::Session(message)) => assert!(message.contains("invalid session id")),
                other => panic!("expected a session error for `{bad}`, got {other:?}"),
            }
        }

        let generated = SessionId::generate();
        validate_session_id(generated.as_str()).unwrap();
        super::super::worktree::validate_short_id(generated.as_str()).unwrap();
        assert!(generated.as_str().len() <= MAX_SESSION_ID_LEN);
        assert_ne!(generated, SessionId::generate());
    }

    #[test]
    fn store_persists_metadata_transcript_and_tokens_across_reopen() {
        let (dir, store) = temp_store();
        let id = SessionId::new("session-one").unwrap();
        let mut meta = SessionMeta::new(
            id.clone(),
            DEFAULT_SESSION_TITLE,
            PathBuf::from("C:/work/example"),
            "mock-model",
        );
        meta.title = DEFAULT_SESSION_TITLE.to_string();
        assert_eq!(meta.primary_workspace, meta.workspace);
        store.save_meta(&meta).unwrap();

        store
            .append_record(
                &id,
                &SessionRecord::UserMessage {
                    timestamp_ms: 10,
                    turn_id: 1,
                    content: "Fix the failing build\nand keep it small".to_string(),
                    images: Vec::new(),
                },
            )
            .unwrap();
        store
            .append_record(
                &id,
                &SessionRecord::UsageUpdated {
                    timestamp_ms: 11,
                    turn_id: 1,
                    prompt_tokens: 10,
                    completion_tokens: 4,
                },
            )
            .unwrap();
        store
            .append_record(
                &id,
                &SessionRecord::UsageUpdated {
                    timestamp_ms: 12,
                    turn_id: 1,
                    prompt_tokens: 7,
                    completion_tokens: 3,
                },
            )
            .unwrap();
        store
            .append_record(
                &id,
                &SessionRecord::AssistantMessage {
                    timestamp_ms: 13,
                    turn_id: 1,
                    content: "done".to_string(),
                    reasoning_content: Some("thought".to_string()),
                    tool_calls: Vec::new(),
                },
            )
            .unwrap();

        let reopened = FileSessionStore::open(dir.path()).unwrap();
        let sessions = reopened.list_sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        let loaded = &sessions[0];
        assert_eq!(loaded.id, id);
        assert_eq!(loaded.title, "Fix the failing build");
        assert_eq!(loaded.prompt_tokens, 17);
        assert_eq!(loaded.completion_tokens, 7);
        assert!(loaded.updated_at_ms >= 13);
        assert_eq!(reopened.load_meta(&id).unwrap().unwrap(), loaded.clone());

        let records = reopened.load_records(&id).unwrap();
        assert_eq!(records.len(), 4);
        assert_eq!(records[0].timestamp_ms(), 10);
        assert_eq!(
            records[3],
            SessionRecord::AssistantMessage {
                timestamp_ms: 13,
                turn_id: 1,
                content: "done".to_string(),
                reasoning_content: Some("thought".to_string()),
                tool_calls: Vec::new(),
            }
        );

        let renamed = reopened.rename_session(&id, "Renamed session").unwrap();
        assert_eq!(renamed.title, "Renamed session");
        assert!(reopened.load_meta(&id).unwrap().unwrap().updated_at_ms >= 13);

        reopened.delete_session(&id).unwrap();
        assert!(reopened.list_sessions().unwrap().is_empty());
        assert!(reopened.load_records(&id).unwrap().is_empty());
        assert!(
            !reopened
                .root()
                .join(SESSIONS_DIR)
                .join("session-one.jsonl")
                .exists()
        );
    }

    #[test]
    fn store_rejects_invalid_ids() {
        let (_dir, store) = temp_store();
        let bad = SessionId("../bad".to_string());
        let error = store.load_records(&bad).unwrap_err();
        assert!(
            matches!(error, CoreError::Session(_)),
            "unexpected {error:?}"
        );
        assert!(store.delete_session(&bad).is_err());
        assert!(store.rename_session(&bad, "x").is_err());
        assert!(
            store
                .append_record(
                    &bad,
                    &SessionRecord::TurnCancelled {
                        timestamp_ms: 1,
                        turn_id: 1
                    }
                )
                .is_err()
        );
    }

    #[test]
    fn rebuild_replays_turns_and_rolls_back_aborted_ones() {
        let call = ToolCall::new("call-1", "read_file", r#"{"path":"a.txt"}"#);
        let records = vec![
            SessionRecord::UserMessage {
                timestamp_ms: 1,
                turn_id: 1,
                content: "look".into(),
                images: Vec::new(),
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 2,
                turn_id: 1,
                content: String::new(),
                reasoning_content: Some("thinking".into()),
                tool_calls: vec![call.clone()],
            },
            SessionRecord::ToolCallFinished {
                timestamp_ms: 3,
                turn_id: 1,
                call_id: "call-1".into(),
                tool_name: "read_file".into(),
                output: "hello".into(),
                is_error: false,
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 4,
                turn_id: 1,
                content: "read it".into(),
                reasoning_content: None,
                tool_calls: Vec::new(),
            },
            SessionRecord::UserMessage {
                timestamp_ms: 5,
                turn_id: 2,
                content: "second".into(),
                images: Vec::new(),
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 6,
                turn_id: 2,
                content: "ok".into(),
                reasoning_content: None,
                tool_calls: Vec::new(),
            },
            SessionRecord::UserMessage {
                timestamp_ms: 7,
                turn_id: 3,
                content: "aborted".into(),
                images: Vec::new(),
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 8,
                turn_id: 3,
                content: String::new(),
                reasoning_content: None,
                tool_calls: vec![ToolCall::new("call-2", "grep_search", "{}")],
            },
            SessionRecord::TurnCancelled {
                timestamp_ms: 9,
                turn_id: 3,
            },
            SessionRecord::UserMessage {
                timestamp_ms: 10,
                turn_id: 4,
                content: "failed".into(),
                images: Vec::new(),
            },
            SessionRecord::Error {
                timestamp_ms: 11,
                turn_id: Some(4),
                message: "boom".into(),
            },
        ];

        let conv = rebuild_conversation("system", &records);
        let messages = conv.messages();
        assert_eq!(messages.len(), 7, "system + turn1 (4) + turn2 (2)");
        assert_eq!(messages[1].role, crate::conversation::Role::User);
        assert_eq!(messages[2].tool_calls[0].id, "call-1");
        assert_eq!(messages[2].reasoning_content.as_deref(), Some("thinking"));
        assert_eq!(messages[3].role, crate::conversation::Role::Tool);
        assert_eq!(messages[3].content, "hello");
        assert_eq!(messages[6].content, "ok");
        assert_eq!(conv.to_openai().len(), 7);
    }

    #[test]
    fn rebuild_applies_a_compaction_checkpoint() {
        let kept = vec![
            Message::user("third question"),
            Message::assistant("third answer", Vec::new()),
        ];
        let records = vec![
            SessionRecord::UserMessage {
                timestamp_ms: 1,
                turn_id: 1,
                content: "first question".into(),
                images: Vec::new(),
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 2,
                turn_id: 1,
                content: "first answer".into(),
                reasoning_content: None,
                tool_calls: Vec::new(),
            },
            SessionRecord::UserMessage {
                timestamp_ms: 3,
                turn_id: 2,
                content: "second question".into(),
                images: Vec::new(),
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 4,
                turn_id: 2,
                content: "second answer".into(),
                reasoning_content: None,
                tool_calls: Vec::new(),
            },
            SessionRecord::Compacted {
                timestamp_ms: 5,
                turn_id: None,
                summary: "the user asked two questions".into(),
                kept_messages: kept.clone(),
                before_messages: 5,
                after_messages: 5,
            },
            SessionRecord::UserMessage {
                timestamp_ms: 6,
                turn_id: 3,
                content: "fourth question".into(),
                images: Vec::new(),
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 7,
                turn_id: 3,
                content: "fourth answer".into(),
                reasoning_content: None,
                tool_calls: Vec::new(),
            },
        ];

        let conv = rebuild_conversation("system", &records);
        let messages = conv.messages();
        assert_eq!(
            messages.len(),
            7,
            "system + summary + ack + kept (2) + the turn after compaction"
        );
        assert_eq!(messages[0].role, crate::conversation::Role::System);
        assert_eq!(messages[1].role, crate::conversation::Role::User);
        assert!(messages[1].content.contains("[Conversation Summary]"));
        assert!(messages[1].content.contains("the user asked two questions"));
        assert_eq!(messages[2].role, crate::conversation::Role::Assistant);
        assert_eq!(messages[3].content, kept[0].content);
        assert_eq!(messages[4].content, kept[1].content);
        assert_eq!(messages[5].content, "fourth question");
        assert_eq!(messages[6].content, "fourth answer");
        assert!(
            messages
                .iter()
                .all(|message| message.content != "first question"),
            "messages dropped by compaction must not come back"
        );
        assert_eq!(conv.to_openai().len(), 7);
    }

    #[test]
    fn milestone_three_session_files_without_compaction_still_load() {
        let (dir, store) = temp_store();
        let id = SessionId::new("legacy-session").unwrap();
        let dir_path = dir.path().join(SESSIONS_DIR);
        std::fs::create_dir_all(&dir_path).unwrap();
        // A transcript written by Milestone 3: no `compacted` records at all.
        let legacy = concat!(
            "{\"kind\":\"user_message\",\"timestamp_ms\":1,\"turn_id\":1,\"content\":\"hi\"}\n",
            "{\"kind\":\"assistant_message\",\"timestamp_ms\":2,\"turn_id\":1,\"content\":\"hello\",\"reasoning_content\":null,\"tool_calls\":[]}\n",
            "{\"kind\":\"usage_updated\",\"timestamp_ms\":3,\"turn_id\":1,\"prompt_tokens\":5,\"completion_tokens\":2}\n",
        );
        std::fs::write(dir_path.join("legacy-session.jsonl"), legacy).unwrap();

        let records = store.load_records(&id).expect("legacy records must parse");
        assert_eq!(records.len(), 3);
        assert_eq!(records[0].turn_id(), Some(1));
        assert_eq!(records[2].timestamp_ms(), 3);
        let conv = rebuild_conversation("system", &records);
        let messages = conv.messages();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1].content, "hi");
        assert_eq!(messages[2].content, "hello");
    }

    fn seed_session(
        store: &FileSessionStore,
        title: &str,
        messages: &[(TurnId, &str)],
    ) -> SessionMeta {
        let meta = SessionMeta::new(SessionId::generate(), title, "C:\\work", "model");
        store.save_meta(&meta).unwrap();
        for (turn_id, content) in messages {
            store
                .append_record(
                    &meta.id,
                    &SessionRecord::UserMessage {
                        timestamp_ms: 1,
                        turn_id: *turn_id,
                        content: (*content).to_string(),
                        images: Vec::new(),
                    },
                )
                .unwrap();
        }
        meta
    }

    #[test]
    fn archived_flag_round_trips_and_survives_a_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileSessionStore::open(dir.path()).unwrap();
        let meta = seed_session(&store, "archivable", &[]);

        let archived = store.set_archived(&meta.id, true).unwrap();
        assert!(archived.archived);

        let reopened = FileSessionStore::open(dir.path()).unwrap();
        let reloaded = reopened.load_meta(&meta.id).unwrap().expect("meta");
        assert!(reloaded.archived, "the index must persist the flag");

        assert!(!reopened.set_archived(&meta.id, false).unwrap().archived);
    }

    #[test]
    fn a_worker_session_inherits_its_parent_and_records_the_link() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileSessionStore::open(dir.path()).unwrap();
        let parent = seed_session(&store, "parent", &[]);

        let worker = store.spawn_worker(&parent, "run the tests").unwrap();
        assert_eq!(worker.parent_session_id.as_ref(), Some(&parent.id));
        assert_eq!(worker.workspace, parent.workspace);
        assert_eq!(worker.model, parent.model);
        assert_eq!(worker.title, "run the tests");

        let reopened = FileSessionStore::open(dir.path()).unwrap();
        let reloaded = reopened
            .load_meta(&worker.id)
            .unwrap()
            .expect("worker meta");
        assert_eq!(reloaded.parent_session_id.as_ref(), Some(&parent.id));
    }

    #[test]
    fn a_worker_title_is_clamped_and_never_blank() {
        let (_dir, store) = temp_store();
        let parent = seed_session(&store, "p", &[]);
        let long = "x".repeat(MAX_WORKER_TITLE_CHARS + 40);
        let worker = store.spawn_worker(&parent, &long).unwrap();
        // `clamp_chars` keeps `max` characters and appends one ellipsis.
        assert_eq!(worker.title.chars().count(), MAX_WORKER_TITLE_CHARS + 1);
        assert!(worker.title.ends_with('…'));

        let blank = store.spawn_worker(&parent, "   ").unwrap();
        assert_eq!(blank.title, "Sub-agent");
    }

    #[test]
    fn archiving_an_unknown_session_is_an_error() {
        let (_dir, store) = temp_store();
        assert!(store.set_archived(&SessionId::generate(), true).is_err());
    }

    #[test]
    fn turn_forks_keep_the_source_and_the_full_selected_turn() {
        let (_dir, store) = temp_store();
        let source = seed_session(&store, "source", &[(3, "first")]);
        let second = SessionRecord::UserMessage {
            turn_id: 8,
            timestamp_ms: 2,
            content: "edit me".into(),
            images: vec!["data:image/png;base64,AQ==".into()],
        };
        store.append_record(&source.id, &second).unwrap();
        store
            .append_record(
                &source.id,
                &SessionRecord::AssistantMessage {
                    turn_id: 8,
                    timestamp_ms: 3,
                    content: "answer".into(),
                    reasoning_content: None,
                    tool_calls: vec![],
                },
            )
            .unwrap();
        store
            .append_record(
                &source.id,
                &SessionRecord::UserMessage {
                    turn_id: 10,
                    timestamp_ms: 4,
                    content: "later".into(),
                    images: vec![],
                },
            )
            .unwrap();
        // A detached child may settle after a new user turn. A historical fork is a
        // snapshot at its chosen boundary, not a live subscription to the source.
        let record = SessionRecord::WorkUpdated {
            turn_id: 8,
            timestamp_ms: 5,
            job: crate::WorkSnapshot {
                id: SessionId::generate(),
                worker: Some(SessionId::generate()),
                title: "detached".into(),
                phase: crate::WorkPhase::Returned,
                details: Default::default(),
            },
        };
        store.append_record(&source.id, &record).unwrap();
        let all = store.load_records(&source.id).unwrap();
        assert_eq!(all.last(), Some(&record));
        for (include, len) in [(false, 1), (true, 3)] {
            let (meta, prompt) = store.fork_at_turn(&source.id, 1, include, "fork").unwrap();
            assert_eq!(prompt, second);
            assert_eq!(store.load_records(&meta.id).unwrap(), all[..len]);
            assert_eq!(store.load_records(&source.id).unwrap(), all);
        }
        let (first, _) = store.fork_at_turn(&source.id, 0, false, "first").unwrap();
        assert!(store.load_records(&first.id).unwrap().is_empty());
        assert!(store.fork_at_turn(&source.id, 3, false, "bad").is_err());
        assert_eq!(store.list_sessions().unwrap().len(), 4);
    }

    #[test]
    fn fork_copies_the_transcript_and_keeps_the_workspace() {
        let (_dir, store) = temp_store();
        let source = seed_session(&store, "source", &[(1, "first"), (2, "second")]);

        let forked = store
            .fork_session(&source.id, "  fork of source  ")
            .unwrap();
        assert_ne!(forked.id, source.id);
        assert_eq!(forked.title, "fork of source");
        assert_eq!(forked.workspace, source.workspace);
        assert_eq!(forked.prompt_tokens, 0);
        assert!(!forked.archived);

        let copied = store.load_records(&forked.id).unwrap();
        assert_eq!(copied.len(), 2);
        assert_eq!(copied[0].turn_id(), Some(1));
        assert_eq!(copied[1].turn_id(), Some(2));
        assert_eq!(store.load_records(&source.id).unwrap().len(), 2);
    }

    #[test]
    fn fork_without_a_title_inherits_the_source_title() {
        let (_dir, store) = temp_store();
        let source = seed_session(&store, "keep me", &[]);
        assert_eq!(
            store.fork_session(&source.id, "   ").unwrap().title,
            "keep me"
        );
        assert!(store.fork_session(&SessionId::generate(), "x").is_err());
    }

    #[test]
    fn search_matches_titles_and_transcripts_case_insensitively() {
        let (_dir, store) = temp_store();
        let alpha = seed_session(&store, "Alpha notes", &[(1, "nothing here")]);
        let beta = seed_session(&store, "beta", &[(1, "let us refactor the Parser")]);

        let hits = store.search("alpha", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, alpha.id);
        assert_eq!(hits[0].record_index, None);

        let hits = store.search("parser", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, beta.id);
        assert_eq!(hits[0].record_index, Some(0));
        assert!(hits[0].snippet.contains("Parser"));
    }

    #[test]
    fn storage_stats_and_clear_archived_sessions_work() {
        let (_dir, store) = temp_store();
        let active = seed_session(&store, "Active", &[(1, "keep me")]);
        let archived = seed_session(&store, "Old", &[(1, "archive me")]);
        store.set_archived(&archived.id, true).unwrap();

        let stats = store.storage_stats().unwrap();
        assert_eq!(stats.session_count, 2);
        assert_eq!(stats.archived_count, 1);
        assert!(stats.total_bytes > 0);

        let cleared = store.clear_archived_sessions().unwrap();
        assert_eq!(cleared, 1);
        let after = store.storage_stats().unwrap();
        assert_eq!(after.session_count, 1);
        assert_eq!(after.archived_count, 0);
        assert!(store.load_meta(&active.id).unwrap().is_some());
        assert!(store.load_meta(&archived.id).unwrap().is_none());
    }

    #[test]
    fn search_ignores_blank_queries_and_honours_the_limit() {
        let (_dir, store) = temp_store();
        seed_session(&store, "one", &[(1, "shared token")]);
        seed_session(&store, "two", &[(1, "shared token")]);

        assert!(store.search("   ", 10).unwrap().is_empty());
        assert!(store.search("missing", 10).unwrap().is_empty());
        assert_eq!(store.search("shared", 1).unwrap().len(), 1);
        assert_eq!(
            store.search("shared", 0).unwrap().len(),
            1,
            "limit clamps to 1"
        );
    }

    #[test]
    fn snippets_are_single_line_bounded_and_marked() {
        assert_eq!(
            session_search_snippet("hello world", "WORLD").as_deref(),
            Some("hello world")
        );
        assert!(session_search_snippet("hello world", "   ").is_none());
        assert!(session_search_snippet("hello", "absent").is_none());

        let long = format!("{}needle{}", "a".repeat(200), "b".repeat(200));
        let snippet = session_search_snippet(&long, "needle").unwrap();
        assert!(snippet.starts_with('…') && snippet.ends_with('…'));
        assert!(snippet.chars().count() <= MAX_SEARCH_SNIPPET_CHARS + 1);

        assert_eq!(
            session_search_snippet("line one\nneedle\nline three", "needle").as_deref(),
            Some("line one needle line three")
        );
    }

    #[test]
    fn record_search_text_only_scans_prose() {
        let message = SessionRecord::UserMessage {
            timestamp_ms: 1,
            turn_id: 1,
            content: "prose".to_string(),
            images: Vec::new(),
        };
        assert_eq!(record_search_text(&message), Some("prose"));
        let usage = SessionRecord::UsageUpdated {
            timestamp_ms: 1,
            turn_id: 1,
            prompt_tokens: 1,
            completion_tokens: 1,
        };
        assert_eq!(record_search_text(&usage), None);
    }

    #[test]
    fn clamp_chars_never_splits_a_character() {
        assert_eq!(clamp_chars(String::new(), 5), "");
        assert_eq!(clamp_chars("abc".to_string(), 5), "abc");
        assert_eq!(clamp_chars("abcdef".to_string(), 3), "abc…");
        assert_eq!(clamp_chars("轮次轮次".to_string(), 2), "轮次…");
        assert_eq!(clamp_chars("abc".to_string(), 0), "");
    }

    #[test]
    fn last_user_message_timestamp_tracks_sends_not_agent_activity() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileSessionStore::open(dir.path()).unwrap();
        let id = SessionId::new("s-sort-1").unwrap();
        let meta = SessionMeta::new(id.clone(), "New chat", dir.path(), "model");
        store.save_meta(&meta).unwrap();
        assert_eq!(
            store
                .load_meta(&id)
                .unwrap()
                .unwrap()
                .last_user_message_at_ms,
            0
        );

        store
            .append_record(
                &id,
                &SessionRecord::UserMessage {
                    timestamp_ms: 1000,
                    turn_id: 1,
                    content: "hello".into(),
                    images: Vec::new(),
                },
            )
            .unwrap();
        assert_eq!(
            store
                .load_meta(&id)
                .unwrap()
                .unwrap()
                .last_user_message_at_ms,
            1000
        );

        // Agent completion and usage updates advance updated_at_ms but NOT last_user_message_at_ms.
        store
            .append_record(
                &id,
                &SessionRecord::AssistantMessage {
                    timestamp_ms: 5000,
                    turn_id: 1,
                    content: "done".into(),
                    reasoning_content: None,
                    tool_calls: Vec::new(),
                },
            )
            .unwrap();
        store
            .append_record(
                &id,
                &SessionRecord::UsageUpdated {
                    timestamp_ms: 6000,
                    turn_id: 1,
                    prompt_tokens: 10,
                    completion_tokens: 20,
                },
            )
            .unwrap();
        let after_run = store.load_meta(&id).unwrap().unwrap();
        assert!(after_run.updated_at_ms >= 6000);
        assert_eq!(after_run.last_user_message_at_ms, 1000);
        assert_eq!(after_run.last_sent_at_ms(), 1000);

        // A follow-up supplement counts as a user send.
        store
            .append_record(
                &id,
                &SessionRecord::Supplement {
                    timestamp_ms: 7000,
                    turn_id: 1,
                    content: "one more thing".into(),
                    images: Vec::new(),
                },
            )
            .unwrap();
        assert_eq!(
            store.load_meta(&id).unwrap().unwrap().last_sent_at_ms(),
            7000
        );
    }

    #[test]
    fn list_sessions_backfills_legacy_last_user_message_timestamp() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileSessionStore::open(dir.path()).unwrap();
        let id = SessionId::new("s-legacy-1").unwrap();
        let mut meta = SessionMeta::new(id.clone(), "Legacy", dir.path(), "model");
        meta.created_at_ms = 100;
        meta.updated_at_ms = 9000;
        meta.last_user_message_at_ms = 0;
        store.save_meta(&meta).unwrap();
        let path = store.records_path(&id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let user_line = serde_json::to_string(&SessionRecord::UserMessage {
            timestamp_ms: 2500,
            turn_id: 1,
            content: "legacy prompt".into(),
            images: Vec::new(),
        })
        .unwrap();
        let bot_line = serde_json::to_string(&SessionRecord::AssistantMessage {
            timestamp_ms: 9000,
            turn_id: 1,
            content: "legacy reply".into(),
            reasoning_content: None,
            tool_calls: Vec::new(),
        })
        .unwrap();
        std::fs::write(&path, format!("{user_line}\n{bot_line}\n")).unwrap();

        let listed = store.list_sessions().unwrap();
        let found = listed.iter().find(|m| m.id == id).unwrap();
        assert_eq!(found.last_user_message_at_ms, 2500);
        assert_eq!(found.last_sent_at_ms(), 2500);
    }

    #[test]
    fn last_user_message_timestamp_recomputes_on_replace_records() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileSessionStore::open(dir.path()).unwrap();
        let id = SessionId::new("s-rewind-1").unwrap();
        store
            .save_meta(&SessionMeta::new(id.clone(), "Rewind", dir.path(), "model"))
            .unwrap();
        let first = SessionRecord::UserMessage {
            timestamp_ms: 1111,
            turn_id: 1,
            content: "first".into(),
            images: Vec::new(),
        };
        let second = SessionRecord::UserMessage {
            timestamp_ms: 9999,
            turn_id: 2,
            content: "second".into(),
            images: Vec::new(),
        };
        store.append_record(&id, &first).unwrap();
        store.append_record(&id, &second).unwrap();
        assert_eq!(
            store.load_meta(&id).unwrap().unwrap().last_sent_at_ms(),
            9999
        );

        let rewound = store.replace_records(&id, &[first]).unwrap();
        assert_eq!(rewound.last_user_message_at_ms, 1111);
        assert_eq!(rewound.last_sent_at_ms(), 1111);
    }

    #[test]
    fn atomic_index_write_and_recover_missing_entries() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileSessionStore::open(dir.path()).unwrap();
        let kept_id = SessionId::new("s-kept").unwrap();
        store
            .save_meta(&SessionMeta::new(
                kept_id.clone(),
                "Kept",
                dir.path(),
                "model-a",
            ))
            .unwrap();

        // Simulate concurrent writers updating separate sessions through separate store handles.
        let root = dir.path().to_path_buf();
        let handles: Vec<_> = (0..6)
            .map(|i| {
                let root = root.clone();
                std::thread::spawn(move || {
                    let s = FileSessionStore::open(&root).unwrap();
                    let id = SessionId::new(format!("s-thr-{i}")).unwrap();
                    s.save_meta(&SessionMeta::new(id, format!("T{i}"), &root, "m"))
                        .unwrap();
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(store.list_sessions().unwrap().len(), 7);
        // No stale temp files left behind.
        let leftovers = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);

        // Verify automatic one-time migration from legacy `index.json` creates `index.sqlite`
        // and preserves `index.json.migrated.bak`.
        let mig_dir = tempfile::tempdir().unwrap();
        let legacy_meta = SessionMeta::new(
            SessionId::new("s-legacy-mig").unwrap(),
            "Legacy Session",
            mig_dir.path(),
            "legacy-model",
        );
        fs::write(
            mig_dir.path().join(INDEX_FILE),
            serde_json::to_vec(&vec![legacy_meta.clone()]).unwrap(),
        )
        .unwrap();
        let migrated_store = FileSessionStore::open(mig_dir.path()).unwrap();
        assert_eq!(
            migrated_store
                .load_meta(&legacy_meta.id)
                .unwrap()
                .unwrap()
                .title,
            "Legacy Session"
        );
        assert!(mig_dir.path().join(SQLITE_INDEX_FILE).is_file());
        assert!(mig_dir.path().join(LEGACY_INDEX_BACKUP).is_file());
        // Deleting all rows after migration must NOT re-import legacy `index.json` on reopen.
        migrated_store.delete_session(&legacy_meta.id).unwrap();
        drop(migrated_store);
        let reopened_after_del = FileSessionStore::open(mig_dir.path()).unwrap();
        assert!(reopened_after_del.list_sessions().unwrap().is_empty());

        // Write an orphaned transcript directly into sessions/ and verify recovery restores it
        // with safe default execution (`None` -> `Agent + Ask`).
        let orphan_id = SessionId::new("s-orphan-1").unwrap();
        store
            .append_record(
                &orphan_id,
                &SessionRecord::UserMessage {
                    timestamp_ms: 4242,
                    turn_id: 1,
                    content: "Recovered conversation title".into(),
                    images: Vec::new(),
                },
            )
            .unwrap();
        assert!(store.load_meta(&orphan_id).unwrap().is_none());

        let recovered = store.recover_missing_index_entries(dir.path()).unwrap();
        assert_eq!(recovered, 1);
        let meta = store.load_meta(&orphan_id).unwrap().unwrap();
        assert_eq!(meta.title, "Recovered conversation title");
        assert_eq!(meta.last_user_message_at_ms, 4242);
        assert!(meta.execution.is_none());
        assert_eq!(
            meta.execution_modes(),
            (crate::AgentMode::Agent, crate::PermissionMode::Ask)
        );
        // Existing entries remain untouched.
        assert_eq!(store.load_meta(&kept_id).unwrap().unwrap().title, "Kept");
    }

    #[test]
    fn rewind_to_user_entry_preserves_parent_turn_and_excludes_surviving_turn_id() {
        let (_dir, store) = temp_store();
        let source = SessionId::generate();
        store
            .save_meta(&SessionMeta::new(
                source.clone(),
                "multi",
                Path::new("."),
                "mock",
            ))
            .unwrap();
        for record in [
            SessionRecord::UserMessage {
                timestamp_ms: 1,
                turn_id: 1,
                content: "first".into(),
                images: vec![],
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 2,
                turn_id: 1,
                content: "interim".into(),
                reasoning_content: None,
                tool_calls: vec![],
            },
            SessionRecord::Supplement {
                timestamp_ms: 3,
                turn_id: 1,
                content: "appended".into(),
                images: vec![],
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 4,
                turn_id: 1,
                content: "after append".into(),
                reasoning_content: None,
                tool_calls: vec![],
            },
            SessionRecord::UserMessage {
                timestamp_ms: 5,
                turn_id: 2,
                content: "second".into(),
                images: vec![],
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 6,
                turn_id: 2,
                content: "reply 2".into(),
                reasoning_content: None,
                tool_calls: vec![],
            },
        ] {
            store.append_record(&source, &record).unwrap();
        }

        // Entry index 1 is the mid-turn `Supplement` inside turn 1.
        let rewound = store.rewind_to_user_entry(&source, 1).unwrap();
        assert_eq!(rewound.kept_records.len(), 2);
        assert!(matches!(
            rewound.rewound_user_message,
            SessionRecord::Supplement { ref content, .. } if content == "appended"
        ));
        // Turn 1 still survives in `kept_records`, so only turn 2 may be rolled back.
        assert_eq!(rewound.discarded_turn_ids, vec![2]);
        assert_eq!(store.load_records(&source).unwrap().len(), 2);
    }
}
