//! Pure-Rust LAN/Local WebUI + Generative UI local preview HTTP server.
//!
//! Built directly on `tokio::net::TcpListener` with zero extra web framework dependencies:
//! - Configurable local-only (`127.0.0.1`) or LAN (`0.0.0.0`) binding via `allow_lan`
//! - 6-digit one-time pairing code + QR SVG badge + per-IP brute-force rate limit (HTTP 429)
//! - Paired device registry (`PairedDevice`) with per-device tool-approval permission & revoke controls
//! - `HttpOnly; SameSite=Lax` session cookie on pair (+ Bearer / `?token=` API compatibility)
//! - Real-time Server-Sent Events (`GET /api/events`) via [`WebUiEventHub`]
//! - Endpoints: `/api/pair`, `/api/logout`, `/api/status`, `/api/devices`, `/api/approvals`,
//!   `/api/models`, `/api/workspaces`, `/api/sessions`, `/api/sessions/new`,
//!   `/api/sessions/<id>`, `/api/chat` (with up to 5 file/image attachments),
//!   `/api/stop`, `/api/approve`, `/api/model`
//! - Loopback-only sandboxed Generative UI & Mermaid preview host (`/preview/<id>`).

#[path = "webui_assets.rs"]
mod assets;

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use qrcode::{Color, EcLevel, QrCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::error::CoreError;
use crate::session::{SessionId, SessionStore};

/// Maximum combined raw upload size per LAN message.
pub const WEBUI_MAX_TOTAL_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;
/// Maximum HTTP request head+body, including base64 overhead and JSON metadata.
const MAX_HTTP_REQUEST_BYTES: usize = WEBUI_MAX_TOTAL_ATTACHMENT_BYTES.div_ceil(3) * 4 + 256 * 1024;
/// Maximum attachments accepted per mobile message.
pub const WEBUI_MAX_ATTACHMENTS: usize = 5;
/// Maximum decoded size of each attachment.
pub const WEBUI_MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;

/// One attachment uploaded from a paired LAN browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebUiAttachment {
    /// Original file name.
    pub name: String,
    /// MIME type (e.g. `image/png`, `text/plain`).
    pub mime: String,
    /// Base64-encoded data URL payload.
    pub data_url: String,
}

#[derive(Deserialize)]
struct ChatRequest {
    #[serde(default)]
    prompt: String,
    session_id: Option<String>,
    #[serde(default)]
    attachments: Vec<WebUiAttachment>,
}

struct LanFile {
    name: String,
    bytes: Vec<u8>,
}

struct DecodedAttachments {
    images: Vec<String>,
    files: Vec<LanFile>,
}

impl DecodedAttachments {
    fn parse(attachments: Vec<WebUiAttachment>) -> Result<Self, (u16, &'static str)> {
        let invalid = (
            400,
            "invalid attachment: expected a filename and base64 data URL",
        );
        let too_large = (
            413,
            "attachments must be at most 10 MiB each and 20 MiB combined",
        );
        if attachments.len() > WEBUI_MAX_ATTACHMENTS {
            return Err((400, "at most 5 attachments are allowed per message"));
        }
        let mut images = Vec::new();
        let mut files = Vec::new();
        let mut total = 0;
        for attachment in attachments {
            if attachment.name.trim().is_empty()
                || attachment.name.len() > 1024
                || attachment.name.contains(['/', '\\', ':'])
                || attachment.name.chars().any(char::is_control)
                || matches!(attachment.name.as_str(), "." | "..")
            {
                return Err(invalid);
            }
            let (header, payload) = attachment.data_url.split_once(',').ok_or(invalid)?;
            let mime = header
                .strip_prefix("data:")
                .and_then(|s| s.strip_suffix(";base64"))
                .ok_or(invalid)?;
            if mime.len() > 128
                || !mime.eq_ignore_ascii_case(&attachment.mime)
                || !mime.contains('/')
                || !mime.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'+' | b'-' | b'_')
                })
            {
                return Err(invalid);
            }
            if payload.len() > WEBUI_MAX_ATTACHMENT_BYTES.div_ceil(3) * 4 {
                return Err(too_large);
            }
            let bytes = BASE64.decode(payload).map_err(|_| invalid)?;
            total += bytes.len();
            if bytes.len() > WEBUI_MAX_ATTACHMENT_BYTES || total > WEBUI_MAX_TOTAL_ATTACHMENT_BYTES
            {
                return Err(too_large);
            }
            // Active document formats (including SVG) follow the ordinary-file path.
            if !bytes.is_empty()
                && matches!(
                    mime.to_ascii_lowercase().as_str(),
                    "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp"
                )
            {
                images.push(attachment.data_url);
            } else {
                files.push(LanFile {
                    name: attachment.name,
                    bytes,
                });
            }
        }
        Ok(Self { images, files })
    }
}

/// Stage upload bytes in the selected session's actual workspace, in a fresh directory.
/// The caller retains the directory only after it queues the prompt successfully.
fn stage_lan_files(
    workspace: &Path,
    session_id: &SessionId,
    files: Vec<LanFile>,
) -> Result<(tempfile::TempDir, Vec<String>), CoreError> {
    let root = quench_tools::WorkspaceRoot::new(workspace)?;
    let dir = Path::new(".quench")
        .join("lan-uploads")
        .join(session_id.as_str());
    let storage_error = |err: std::io::Error| CoreError::Session(err.to_string());
    let path = root.resolve_for_write(&dir)?;
    // Refuse aliases, even ones pointing back into the workspace.
    if path != root.root().join(&dir) {
        return Err(CoreError::Session(
            "LAN upload directory is redirected".into(),
        ));
    }
    fs::create_dir_all(&path).map_err(storage_error)?;
    if root.resolve_existing(&dir)? != path {
        return Err(CoreError::Session("LAN upload directory moved".into()));
    }
    let staging = tempfile::Builder::new()
        .prefix("message-")
        .tempdir_in(path)
        .map_err(storage_error)?;
    // A fresh per-message ignore rule keeps uploaded inputs out of Git staging and
    // worktree dirty checks while explicit sandboxed reads still work.
    write_new_lan_file(&root, &staging.path().join(".gitignore"), b"*\n")?;
    let mut refs = Vec::with_capacity(files.len());
    for (index, file) in files.into_iter().enumerate() {
        let name: String = file
            .name
            .chars()
            .take(45)
            .map(|c| {
                if c.is_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let filename = format!("{:02}-{}", index + 1, name.trim_matches('.'));
        let destination = staging.path().join(filename);
        let written = write_new_lan_file(&root, &destination, &file.bytes)?;
        refs.push(root.display_path(&written));
    }
    Ok((staging, refs))
}

fn write_new_lan_file(
    root: &quench_tools::WorkspaceRoot,
    destination: &Path,
    bytes: &[u8],
) -> Result<PathBuf, CoreError> {
    let validated = root.resolve_for_write(destination)?;
    if validated != destination {
        return Err(CoreError::Session("LAN upload destination moved".into()));
    }
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&validated)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|err| CoreError::Session(err.to_string()))?;
    Ok(validated)
}

fn append_lan_file_refs(prompt: &mut String, refs: &[String]) {
    if !prompt.is_empty() {
        prompt.push_str("\n\n");
    }
    prompt.push_str("[Attached files]");
    for path in refs {
        prompt.push_str("\n- ");
        prompt.push_str(path);
    }
}

/// Pending tool/diff approval surfaced to paired WebUI clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingWebUiApproval {
    /// Session owning this approval request.
    pub session_id: String,
    /// Unique tool call identifier.
    pub call_id: String,
    /// Kind label (e.g. `command`, `diff`, `tool`).
    pub kind: String,
    /// Short heading shown on the approval card.
    pub title: String,
    /// Optional command or argument detail.
    pub detail: String,
    /// Optional unified diff preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    /// Epoch milliseconds when the approval was requested.
    pub requested_at_ms: u64,
}

/// One model option selectable from the WebUI top bar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebUiModelOption {
    /// Owning provider profile id.
    pub profile_id: String,
    /// Model identifier.
    pub model: String,
    /// Display label.
    pub label: String,
}

/// One workspace option offered when creating a session from the WebUI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebUiWorkspaceOption {
    /// Absolute workspace path string.
    pub path: String,
    /// Friendly display name.
    pub name: String,
}

#[derive(Debug, Default)]
struct HubInner {
    approvals: Vec<PendingWebUiApproval>,
    session_states: HashMap<String, String>,
    models: Vec<WebUiModelOption>,
    workspaces: Vec<WebUiWorkspaceOption>,
}

/// Cloneable real-time event and snapshot hub shared between the bridge relay and WebUI server.
#[derive(Clone)]
pub struct WebUiEventHub {
    sse_tx: broadcast::Sender<String>,
    inner: Arc<Mutex<HubInner>>,
}

impl WebUiEventHub {
    fn new(sse_tx: broadcast::Sender<String>) -> Self {
        Self {
            sse_tx,
            inner: Arc::new(Mutex::new(HubInner::default())),
        }
    }

    fn emit(&self, event_name: &str, payload: &serde_json::Value) {
        let frame = format!("event: {event_name}\ndata: {payload}\n\n");
        let _ = self.sse_tx.send(frame);
    }

    /// Updates a session's lifecycle state and broadcasts it over SSE.
    pub fn record_state(&self, session_id: &str, state: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            if state == "idle" || state == "completed" || state == "cancelled" {
                guard.session_states.remove(session_id);
            } else {
                guard
                    .session_states
                    .insert(session_id.to_string(), state.to_string());
            }
        }
        self.emit(
            "state",
            &serde_json::json!({ "session_id": session_id, "state": state }),
        );
    }

    /// Streams one assistant text delta over SSE.
    pub fn publish_delta(&self, session_id: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        self.emit(
            "delta",
            &serde_json::json!({ "session_id": session_id, "text": text }),
        );
    }

    /// Broadcasts a tool execution update over SSE.
    pub fn publish_tool(&self, session_id: &str, call_id: &str, name: &str, status: &str) {
        self.emit(
            "tool",
            &serde_json::json!({
                "session_id": session_id,
                "call_id": call_id,
                "name": name,
                "status": status,
            }),
        );
    }

    /// Stores a pending approval and broadcasts it over SSE.
    pub fn record_approval(&self, approval: PendingWebUiApproval) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.approvals.retain(|a| {
                !(a.session_id == approval.session_id && a.call_id == approval.call_id)
            });
            guard.approvals.push(approval.clone());
        }
        if let Ok(payload) = serde_json::to_value(&approval) {
            self.emit("approval", &payload);
        }
    }

    /// Clears a resolved approval and notifies every connected client.
    pub fn resolve_approval(&self, session_id: Option<&str>, call_id: &str) {
        let mut removed = Vec::new();
        if let Ok(mut guard) = self.inner.lock() {
            guard.approvals.retain(|a| {
                let matches =
                    a.call_id == call_id && session_id.is_none_or(|sid| sid == a.session_id);
                if matches {
                    removed.push(a.session_id.clone());
                }
                !matches
            });
        }
        if removed.is_empty() {
            self.emit(
                "approval_resolved",
                &serde_json::json!({ "session_id": session_id, "call_id": call_id }),
            );
        } else {
            for sid in removed {
                self.emit(
                    "approval_resolved",
                    &serde_json::json!({ "session_id": sid, "call_id": call_id }),
                );
            }
        }
    }

    /// Clears all pending approvals for one session (e.g. turn completed/cancelled).
    pub fn clear_session_approvals(&self, session_id: &str) {
        let mut call_ids = Vec::new();
        if let Ok(mut guard) = self.inner.lock() {
            guard.approvals.retain(|a| {
                if a.session_id == session_id {
                    call_ids.push(a.call_id.clone());
                    false
                } else {
                    true
                }
            });
        }
        for call_id in call_ids {
            self.emit(
                "approval_resolved",
                &serde_json::json!({ "session_id": session_id, "call_id": call_id }),
            );
        }
    }

    /// Broadcasts turn completion/cancellation/failure and refreshes state.
    pub fn publish_turn(&self, session_id: &str, status: &str, error: Option<&str>) {
        self.clear_session_approvals(session_id);
        if let Ok(mut guard) = self.inner.lock() {
            guard.session_states.remove(session_id);
        }
        self.emit(
            "turn",
            &serde_json::json!({
                "session_id": session_id,
                "status": status,
                "error": error,
            }),
        );
    }

    /// Notifies connected clients to refresh their session list.
    pub fn notify_sessions_changed(&self) {
        self.emit("sessions", &serde_json::json!({ "ok": true }));
    }

    /// Updates the selectable models exposed to WebUI clients.
    pub fn set_models(&self, models: Vec<WebUiModelOption>) {
        let payload = serde_json::json!({ "models": &models });
        if let Ok(mut guard) = self.inner.lock() {
            guard.models = models;
        }
        self.emit("models", &payload);
    }

    /// Updates the known project workspaces exposed to WebUI clients.
    pub fn set_workspaces(&self, workspaces: Vec<WebUiWorkspaceOption>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.workspaces = workspaces;
        }
    }

    /// Snapshot of currently pending approvals.
    pub fn snapshot_approvals(&self) -> Vec<PendingWebUiApproval> {
        self.inner
            .lock()
            .map(|g| g.approvals.clone())
            .unwrap_or_default()
    }

    /// Snapshot of live non-idle session states.
    pub fn snapshot_states(&self) -> HashMap<String, String> {
        self.inner
            .lock()
            .map(|g| g.session_states.clone())
            .unwrap_or_default()
    }

    /// Snapshot of selectable models.
    pub fn snapshot_models(&self) -> Vec<WebUiModelOption> {
        self.inner
            .lock()
            .map(|g| g.models.clone())
            .unwrap_or_default()
    }

    /// Snapshot of known workspaces.
    pub fn snapshot_workspaces(&self) -> Vec<WebUiWorkspaceOption> {
        self.inner
            .lock()
            .map(|g| g.workspaces.clone())
            .unwrap_or_default()
    }
}

/// Action submitted from a paired LAN WebUI client into the desktop bridge.
#[derive(Debug)]
pub enum WebUiAction {
    /// Acknowledge that an upload was queued in the workspace it was staged for.
    Upload {
        /// Snapshot of the session workspace used for staging.
        workspace: PathBuf,
        /// True only when the desktop Agent accepted the message into its channel.
        accepted: oneshot::Sender<bool>,
    },
    /// Pairing succeeded and the desktop should refresh the displayed code and devices.
    PairingChanged,
    /// Stop/cancel generation in the target (or active) session.
    Stop {
        /// Target session id, or `None` for active session.
        session_id: Option<String>,
    },
    /// Answer a pending tool/diff approval (`allow_once`, `allow_session`, or `deny`).
    Approve {
        /// Target session id, or `None` for active session.
        session_id: Option<String>,
        /// Pending tool call id.
        call_id: String,
        /// `true` to approve, `false` to deny.
        allow: bool,
        /// When `true` and `allow` is `true`, approve for the rest of this session.
        allow_session: bool,
        /// Optional refusal reason.
        reason: Option<String>,
    },
    /// Switch active model for subsequent turns.
    SwitchModel {
        /// Target session id, or `None` for active session.
        session_id: Option<String>,
        /// Model name or profile id.
        model: String,
    },
    /// Create a new session from the WebUI.
    NewSession {
        /// Optional workspace path; falls back to desktop default workspace when omitted.
        workspace: Option<String>,
        /// Optional initial title.
        title: Option<String>,
        /// Sends back the created session id or an error message.
        reply: oneshot::Sender<Result<String, String>>,
    },
    /// Rename an existing session from the WebUI.
    RenameSession {
        /// Target session id.
        session_id: String,
        /// New display title.
        title: String,
        /// Sends back `Ok(())` or an error message.
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Delete a session from the WebUI (privileged devices only).
    DeleteSession {
        /// Target session id.
        session_id: String,
        /// Sends back `Ok(())` or an error message.
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Pin or unpin a session.
    TogglePin {
        /// Target session id.
        session_id: String,
        /// Desired pinned flag.
        pinned: bool,
        /// Sends back `Ok(())` or an error message.
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Archive or unarchive a session.
    SetArchived {
        /// Target session id.
        session_id: String,
        /// Desired archived flag.
        archived: bool,
        /// Sends back `Ok(())` or an error message.
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Trigger manual context compaction in the target session.
    Compact {
        /// Target session id, or `None` for active session.
        session_id: Option<String>,
    },
    /// Update agent mode, permission mode, or thinking level for the target session.
    SetModes {
        /// Target session id, or `None` for active session.
        session_id: Option<String>,
        /// Optional `"agent"` / `"plan"` / `"goal"`.
        agent_mode: Option<String>,
        /// Optional `"ask"` / `"accept_edits"` / `"auto"`.
        permission_mode: Option<String>,
        /// Optional `"off"` / `"low"` / `"medium"` / `"high"`.
        thinking_level: Option<String>,
    },
    /// Rewind a session to `turn` (optionally re-sending the prompt).
    RewindTurn {
        /// Target session id.
        session_id: String,
        /// Zero-based user turn index.
        turn: usize,
        /// Whether to resend the rewound user prompt immediately.
        resend: bool,
    },
    /// Load structured ACP compression overview for `session_id`.
    LoadAcp {
        /// Target session id.
        session_id: String,
        /// Sends back the computed overview or `None` if unavailable.
        reply: oneshot::Sender<Option<crate::acp::AcpOverview>>,
    },
}

/// Prompt submitted from the LAN WebUI mobile/browser client.
#[derive(Debug)]
pub struct WebUiChatSubmission {
    /// Target session id, or `None` to target the active desktop session.
    pub session_id: Option<String>,
    /// Prompt text.
    pub prompt: String,
    /// Optional image `data:` URLs attached from the mobile client.
    pub images: Vec<String>,
    /// Optional structured control action (Stop / Approve / SwitchModel).
    pub action: Option<WebUiAction>,
}

/// One paired phone/tablet/browser device authorized to use the LAN WebUI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDevice {
    /// Stable device id.
    pub id: String,
    /// Friendly label (e.g. `iPhone Safari`).
    pub name: String,
    /// Bearer token issued to this device (masked in status UI).
    #[serde(skip_serializing)]
    pub token: String,
    /// Whether this device may approve Bash/Write/Edit calls.
    pub can_approve: bool,
    /// Epoch milliseconds when the device paired.
    pub paired_at_ms: u64,
}

/// Status snapshot of the running WebUI server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WebUiStatus {
    /// Whether the HTTP listener is currently active.
    pub running: bool,
    /// Bound socket port (`0` when stopped).
    pub port: u16,
    /// Public landing page for the code exchange. Never includes a bearer token.
    pub url: String,
    /// Whether LAN clients (`0.0.0.0`) are allowed to connect.
    pub allow_lan: bool,
    /// Whether a fixed password is configured for WebUI login.
    pub password_enabled: bool,
    /// 6-digit one-time pairing code accepted by `/api/pair`.
    pub pairing_code: String,
    /// Currently paired devices.
    pub paired_devices: Vec<PairedDevice>,
}

/// Maximum accepted length of a fixed WebUI password (in Unicode scalar values).
pub const WEBUI_PASSWORD_MAX_CHARS: usize = 256;
const WEBUI_PASSWORD_ROUNDS: usize = 4_096;

/// Hashes a user-chosen fixed WebUI password (letters, digits, symbols, Unicode, spaces)
/// into a salted iterated SHA-256 string (`s256$<salt_hex>$<hash_hex>`).
///
/// Rejects empty passwords or passwords longer than [`WEBUI_PASSWORD_MAX_CHARS`] characters.
pub fn hash_webui_password(password: &str) -> Result<String, CoreError> {
    if password.is_empty() {
        return Err(CoreError::Config("WebUI password cannot be empty".into()));
    }
    if password.chars().count() > WEBUI_PASSWORD_MAX_CHARS {
        return Err(CoreError::Config(format!(
            "WebUI password cannot exceed {WEBUI_PASSWORD_MAX_CHARS} characters"
        )));
    }
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|err| CoreError::Config(format!("RNG failed: {err}")))?;
    let digest = derive_webui_password_hash(&salt, password.as_bytes());
    Ok(format!(
        "s256${}${}",
        hex::encode(salt),
        hex::encode(digest)
    ))
}

/// Verifies `password` against a hash produced by [`hash_webui_password`] using constant-time compare.
pub fn verify_webui_password(password: &str, stored_hash: &str) -> bool {
    let mut parts = stored_hash.split('$');
    if parts.next() != Some("s256") {
        return false;
    }
    let (Some(salt_hex), Some(expected_hex), None) = (parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let (Ok(salt), Ok(expected)) = (hex::decode(salt_hex), hex::decode(expected_hex)) else {
        return false;
    };
    if salt.len() != 16 || expected.len() != 32 {
        return false;
    }
    let actual = derive_webui_password_hash(&salt, password.as_bytes());
    let mut diff = 0u8;
    for (a, b) in actual.iter().zip(expected.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn derive_webui_password_hash(salt: &[u8], password: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(salt);
    hasher.update(password);
    let mut digest: [u8; 32] = hasher.finalize().into();
    for round in 0..WEBUI_PASSWORD_ROUNDS {
        let mut h = Sha256::new();
        h.update(digest);
        h.update(salt);
        h.update((round as u32).to_le_bytes());
        digest = h.finalize().into();
    }
    digest
}

const PAIR_MAX_FAILURES: u32 = 5;
const PAIR_COOLDOWN: Duration = Duration::from_secs(30);

#[derive(Debug, Default)]
struct PairAttemptState {
    failures: u32,
    locked_until: Option<Instant>,
}

#[derive(Debug)]
struct WebUiSharedState {
    allow_lan: bool,
    password_hash: Option<String>,
    master_token: String,
    pairing_code: String,
    devices: Vec<PairedDevice>,
    next_device_seq: u64,
    pair_attempts: HashMap<IpAddr, PairAttemptState>,
}

/// Live handle to the background LAN/Local WebUI + local Generative UI preview HTTP server.
pub struct WebUiServer {
    addr: SocketAddr,
    allow_lan: bool,
    token: String,
    shared: Arc<Mutex<WebUiSharedState>>,
    previews: Arc<Mutex<HashMap<String, String>>>,
    hub: WebUiEventHub,
    stop_tx: Option<oneshot::Sender<()>>,
}

impl WebUiServer {
    /// Starts the HTTP server bound to `bind_addr` (e.g. `0.0.0.0:17890` or `127.0.0.1:0`).
    pub async fn start(
        bind_addr: &str,
        store: Arc<dyn SessionStore>,
        chat_tx: mpsc::UnboundedSender<WebUiChatSubmission>,
    ) -> Result<Self, CoreError> {
        let inferred_lan = bind_addr
            .parse::<SocketAddr>()
            .map(|a| !a.ip().is_loopback())
            .unwrap_or_else(|_| !bind_addr.starts_with("127.") && !bind_addr.starts_with("[::1]"));
        Self::start_with_options(bind_addr, inferred_lan, store, chat_tx).await
    }

    /// Starts the HTTP server with explicit LAN exposure flag (`allow_lan`).
    pub async fn start_with_options(
        bind_addr: &str,
        allow_lan: bool,
        store: Arc<dyn SessionStore>,
        chat_tx: mpsc::UnboundedSender<WebUiChatSubmission>,
    ) -> Result<Self, CoreError> {
        let listener = TcpListener::bind(bind_addr).await.map_err(|err| {
            CoreError::Config(format!("failed to bind WebUI server `{bind_addr}`: {err}"))
        })?;
        let addr = listener.local_addr().map_err(|err| {
            CoreError::Config(format!("failed to inspect WebUI socket address: {err}"))
        })?;
        let token = generate_pairing_token("master");
        let pairing_code = generate_six_digit_code();
        let shared = Arc::new(Mutex::new(WebUiSharedState {
            allow_lan,
            password_hash: None,
            master_token: token.clone(),
            pairing_code,
            devices: Vec::new(),
            next_device_seq: 1,
            pair_attempts: HashMap::new(),
        }));
        let previews: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
        let (sse_tx, _) = broadcast::channel::<String>(256);
        let hub = WebUiEventHub::new(sse_tx);
        let (stop_tx, mut stop_rx) = oneshot::channel();

        let shared_clone = shared.clone();
        let previews_clone = previews.clone();
        let hub_clone = hub.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    accepted = listener.accept() => {
                        let Ok((stream, peer)) = accepted else { continue };
                        let store = store.clone();
                        let chat_tx = chat_tx.clone();
                        let shared = shared_clone.clone();
                        let previews = previews_clone.clone();
                        let hub = hub_clone.clone();
                        tokio::spawn(async move {
                            let _ = handle_connection(stream, peer, store, chat_tx, shared, previews, hub).await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            addr,
            allow_lan,
            token,
            shared,
            previews,
            hub,
            stop_tx: Some(stop_tx),
        })
    }

    /// Returns the cloneable SSE & real-time state hub for this server.
    pub fn event_hub(&self) -> WebUiEventHub {
        self.hub.clone()
    }

    /// Broadcasts a JSON event line to every connected SSE mobile/browser client.
    pub fn publish_event(&self, event_name: &str, payload: &serde_json::Value) {
        self.hub.emit(event_name, payload);
    }

    /// Exports paired devices so they survive LAN-mode or port restarts.
    pub fn export_devices(&self) -> Vec<PairedDevice> {
        self.shared
            .lock()
            .map(|g| g.devices.clone())
            .unwrap_or_default()
    }

    /// Restores paired devices after restarting the listener on a new bind address.
    pub fn restore_devices(&self, devices: Vec<PairedDevice>) {
        if let Ok(mut guard) = self.shared.lock() {
            let max_id = devices
                .iter()
                .filter_map(|d| d.id.strip_prefix("dev-")?.parse::<u64>().ok())
                .max()
                .unwrap_or(0);
            guard.next_device_seq = guard.next_device_seq.max(max_id.saturating_add(1));
            guard.devices = devices;
        }
    }

    /// Returns whether the server is exposed to LAN clients.
    pub fn allow_lan(&self) -> bool {
        self.allow_lan
    }

    /// Installs or clears the salted fixed-password hash used by `/api/pair`.
    pub fn set_password_hash(&self, password_hash: Option<String>) {
        if let Ok(mut guard) = self.shared.lock() {
            guard.password_hash = password_hash;
        }
    }

    /// Returns whether a fixed password is currently configured.
    pub fn password_enabled(&self) -> bool {
        self.shared.lock().is_ok_and(|g| g.password_hash.is_some())
    }

    /// Rotates the 6-digit pairing code and returns the new code.
    pub fn rotate_pairing_code(&self) -> String {
        let code = generate_six_digit_code();
        if let Ok(mut guard) = self.shared.lock() {
            guard.pairing_code = code.clone();
        }
        code
    }

    /// Revokes one paired device by `device_id`.
    pub fn revoke_device(&self, device_id: &str) -> bool {
        if let Ok(mut guard) = self.shared.lock() {
            let before = guard.devices.len();
            guard.devices.retain(|d| d.id != device_id);
            return guard.devices.len() < before;
        }
        false
    }

    /// Enables or disables remote tool approvals for one paired device.
    pub fn set_device_can_approve(&self, device_id: &str, can_approve: bool) -> bool {
        if let Ok(mut guard) = self.shared.lock()
            && let Some(dev) = guard.devices.iter_mut().find(|d| d.id == device_id)
        {
            dev.can_approve = can_approve;
            return true;
        }
        false
    }

    /// Registers an HTML document for local Generative UI / Mermaid preview and returns its URL.
    pub fn register_preview_html(&self, id: &str, html: String) -> String {
        if let Ok(mut guard) = self.previews.lock() {
            if guard.len() > 32 {
                guard.clear();
            }
            guard.insert(id.to_string(), html);
        }
        format!("http://127.0.0.1:{}/preview/{id}", self.addr.port())
    }

    /// Returns the status snapshot for Settings -> Network.
    pub fn status(&self) -> WebUiStatus {
        let host = if self.allow_lan && self.addr.ip().is_unspecified() {
            detect_lan_ip().unwrap_or_else(|| "127.0.0.1".to_string())
        } else if self.addr.ip().is_unspecified() {
            "127.0.0.1".to_string()
        } else {
            self.addr.ip().to_string()
        };
        let (pairing_code, paired_devices, password_enabled) = self
            .shared
            .lock()
            .map(|g| {
                (
                    g.pairing_code.clone(),
                    g.devices.clone(),
                    g.password_hash.is_some(),
                )
            })
            .unwrap_or_default();
        WebUiStatus {
            running: true,
            port: self.addr.port(),
            url: format!(
                "http://{}/",
                SocketAddr::new(host.parse().unwrap_or(self.addr.ip()), self.addr.port())
            ),
            allow_lan: self.allow_lan,
            password_enabled,
            pairing_code,
            paired_devices,
        }
    }

    /// Bound socket address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Master pairing token.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Current 6-digit pairing code.
    pub fn pairing_code(&self) -> String {
        self.shared
            .lock()
            .map(|g| g.pairing_code.clone())
            .unwrap_or_default()
    }

    /// Stops the server listener cleanly.
    pub fn stop(mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for WebUiServer {
    fn drop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
    }
}

/// Render a standards-compliant, locally generated QR with a four-module quiet zone.
pub fn render_pairing_badge_svg(payload: &str) -> Option<String> {
    let code = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::M).ok()?;
    const QUIET_ZONE: usize = 4;
    let size = code.width() + 2 * QUIET_ZONE;
    let mut svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 {size} {size}' width='160' height='160' shape-rendering='crispEdges'><rect width='{size}' height='{size}' fill='white'/>"
    );
    for y in 0..code.width() {
        for x in 0..code.width() {
            if code[(x, y)] == Color::Dark {
                use std::fmt::Write as _;
                let _ = write!(
                    svg,
                    "<rect x='{}' y='{}' width='1' height='1'/>",
                    x + QUIET_ZONE,
                    y + QUIET_ZONE
                );
            }
        }
    }
    svg.push_str("</svg>");
    Some(svg)
}

/// Wraps a Mermaid diagram, LaTeX math block, or raw HTML snippet in a clean self-contained HTML page.
pub fn build_generative_preview_html(lang: &str, snippet: &str) -> String {
    if lang.eq_ignore_ascii_case("mermaid") {
        let escaped = html_escape(snippet);
        return format!(
            "<!doctype html><html><head><meta charset='utf-8'>\
             <style>body{{margin:0;padding:16px;background:#1b1b19;color:#ecebe4;font-family:system-ui,sans-serif;}}\
             .toolbar{{display:flex;gap:8px;margin-bottom:10px;}}\
             button{{background:#30302e;color:#ecebe4;border:1px solid #3d3d3a;border-radius:6px;padding:4px 10px;cursor:pointer;font-size:12px;}}\
             .card{{background:#262624;border:1px solid #3a3935;border-radius:10px;padding:14px;overflow:auto;}}\
             pre.mermaid{{margin:0;white-space:pre-wrap;transform-origin:top left;}}</style>\
             <script type='module'>import mermaid from 'https://cdn.jsdelivr.net/npm/mermaid@11/dist/mermaid.esm.min.mjs';\
             mermaid.initialize({{startOnLoad:true,theme:'dark'}});\
             let z=1;window.zoom=d=>{{z=Math.max(0.4,Math.min(3,z+d));const el=document.querySelector('.mermaid');if(el)el.style.transform=`scale(${{z}})`;}};\
             window.exportSvg=()=>{{const svg=document.querySelector('.mermaid svg');if(!svg)return;const b=new Blob([svg.outerHTML],{{type:'image/svg+xml'}});const a=document.createElement('a');a.href=URL.createObjectURL(b);a.download='diagram.svg';a.click();}};</script></head>\
             <body><div class='toolbar'><button onclick='zoom(0.2)'>Zoom +</button><button onclick='zoom(-0.2)'>Zoom -</button><button onclick='exportSvg()'>Export SVG</button></div>\
             <div class='card'><pre class='mermaid'>{escaped}</pre></div></body></html>"
        );
    }
    if lang.eq_ignore_ascii_case("latex") || lang.eq_ignore_ascii_case("math") {
        let escaped = html_escape(snippet);
        return format!(
            "<!doctype html><html><head><meta charset='utf-8'>\
             <link rel='stylesheet' href='https://cdn.jsdelivr.net/npm/katex@0.16.11/dist/katex.min.css'>\
             <script defer src='https://cdn.jsdelivr.net/npm/katex@0.16.11/dist/katex.min.js'></script>\
             <style>body{{margin:0;padding:24px;background:#1b1b19;color:#ecebe4;font-family:system-ui,sans-serif;}}\
             .card{{background:#262624;border:1px solid #3a3935;border-radius:12px;padding:20px;font-size:18px;overflow:auto;}}</style>\
             </head><body><div class='card' id='math'>{escaped}</div>\
             <script>window.addEventListener('load',()=>{{if(window.katex){{katex.render(document.getElementById('math').textContent,document.getElementById('math'),{{displayMode:true,throwOnError:false}});}}}});</script></body></html>"
        );
    }
    if snippet.to_ascii_lowercase().contains("<html") {
        return snippet.to_string();
    }
    format!(
        "<!doctype html><html><head><meta charset='utf-8'>\
         <style>body{{margin:0;padding:16px;background:#1b1b19;color:#ecebe4;font-family:system-ui,sans-serif;}}</style>\
         </head><body>{snippet}</body></html>"
    )
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn next_entropy_seq() -> u64 {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn generate_pairing_token(salt: &str) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut h = Sha256::new();
    h.update(salt.as_bytes());
    h.update(now.to_le_bytes());
    h.update(std::process::id().to_le_bytes());
    h.update(next_entropy_seq().to_le_bytes());
    let digest = h.finalize();
    hex::encode(&digest[..16])
}

fn generate_six_digit_code() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut h = Sha256::new();
    h.update(b"quench-pair-code");
    h.update(now.to_le_bytes());
    h.update(std::process::id().to_le_bytes());
    h.update(next_entropy_seq().to_le_bytes());
    let digest = h.finalize();
    let num = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000;
    format!("{num:06}")
}

/// Best-effort LAN IPv4 address discovery without external dependencies.
pub fn detect_lan_ip() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if !v4.is_loopback() => Some(v4.to_string()),
        _ => None,
    }
}

#[derive(Debug, Clone)]
struct AuthPrincipal {
    is_master: bool,
    can_approve: bool,
    device_name: String,
}

fn authorize_request(
    shared: &Arc<Mutex<WebUiSharedState>>,
    token: Option<&str>,
) -> Option<AuthPrincipal> {
    let provided = token?.trim();
    if provided.is_empty() {
        return None;
    }
    let guard = shared.lock().ok()?;
    if provided == guard.master_token {
        return Some(AuthPrincipal {
            is_master: true,
            can_approve: true,
            device_name: "Desktop".to_string(),
        });
    }
    guard
        .devices
        .iter()
        .find(|d| d.token == provided)
        .map(|d| AuthPrincipal {
            is_master: false,
            can_approve: d.can_approve,
            device_name: d.name.clone(),
        })
}

fn extract_cookie_token(raw_headers: &str) -> Option<String> {
    for line in raw_headers.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        if !k.eq_ignore_ascii_case("cookie") {
            continue;
        }
        for pair in v.split(';') {
            if let Some((ck, cv)) = pair.trim().split_once('=')
                && ck.trim() == "quench_token"
            {
                let tok = cv.trim();
                if !tok.is_empty() {
                    return Some(tok.to_string());
                }
            }
        }
    }
    None
}

async fn read_http_request(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut data = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut expected_total: Option<usize> = None;

    loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
        if data.len() > MAX_HTTP_REQUEST_BYTES {
            break;
        }
        if header_end.is_none()
            && let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n")
        {
            let h_end = pos + 4;
            header_end = Some(h_end);
            let head = String::from_utf8_lossy(&data[..h_end]);
            let content_len = head
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    if k.eq_ignore_ascii_case("content-length") {
                        v.trim().parse::<usize>().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            expected_total = Some(h_end.saturating_add(content_len));
        }
        if let Some(total) = expected_total
            && data.len() >= total
        {
            break;
        }
    }
    Ok(data)
}

async fn handle_connection(
    mut stream: TcpStream,
    peer: SocketAddr,
    store: Arc<dyn SessionStore>,
    chat_tx: mpsc::UnboundedSender<WebUiChatSubmission>,
    shared: Arc<Mutex<WebUiSharedState>>,
    previews: Arc<Mutex<HashMap<String, String>>>,
    hub: WebUiEventHub,
) -> std::io::Result<()> {
    let raw_bytes = read_http_request(&mut stream).await?;
    if raw_bytes.is_empty() {
        return Ok(());
    }
    if raw_bytes.len() > MAX_HTTP_REQUEST_BYTES {
        return write_response(
            &mut stream,
            413,
            "application/json",
            r#"{"error":"request exceeds the LAN upload limit"}"#,
        )
        .await;
    }
    let raw = String::from_utf8_lossy(&raw_bytes);
    let head = raw.split_once("\r\n\r\n").map(|(h, _)| h).unwrap_or(&raw);
    let body = raw.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let target = parts.next().unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));

    // Local Generative UI / Mermaid / Math previews are strictly loopback-only.
    if let Some(preview_id) = path.strip_prefix("/preview/") {
        if !peer.ip().is_loopback() {
            return write_response(
                &mut stream,
                403,
                "text/plain",
                "preview is restricted to localhost",
            )
            .await;
        }
        let html = previews
            .lock()
            .ok()
            .and_then(|map| map.get(preview_id).cloned());
        return match html {
            Some(body) => write_response(&mut stream, 200, "text/html; charset=utf-8", &body).await,
            None => write_response(&mut stream, 404, "text/plain", "preview not found").await,
        };
    }

    // Pairing/login endpoint: exchanges either the fixed password (any letters/digits/symbols)
    // or the 6-digit one-time pairing code for a per-device token + HttpOnly cookie.
    if method == "POST" && path == "/api/pair" {
        let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
        let password_opt = parsed.get("password").and_then(|v| v.as_str());
        let code = parsed
            .get("code")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let device_name = parsed
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(64).collect::<String>())
            .unwrap_or_else(|| "Mobile Browser".to_string());
        enum PairOutcome {
            Ok(String, String),
            Locked,
            BadCreds(bool),
        }
        let outcome = shared
            .lock()
            .map(|mut guard| {
                let now = Instant::now();
                let entry = guard.pair_attempts.entry(peer.ip()).or_default();
                if let Some(until) = entry.locked_until {
                    if now < until {
                        return PairOutcome::Locked;
                    }
                    entry.locked_until = None;
                    entry.failures = 0;
                }
                let using_password = password_opt.is_some();
                let matches = if let Some(pwd) = password_opt {
                    guard
                        .password_hash
                        .as_deref()
                        .is_some_and(|hash| !pwd.is_empty() && verify_webui_password(pwd, hash))
                } else {
                    !code.is_empty() && code == guard.pairing_code
                };
                if !matches {
                    let entry = guard.pair_attempts.entry(peer.ip()).or_default();
                    entry.failures = entry.failures.saturating_add(1);
                    if entry.failures >= PAIR_MAX_FAILURES {
                        entry.locked_until = Some(now + PAIR_COOLDOWN);
                    }
                    return PairOutcome::BadCreds(using_password);
                }
                guard.pair_attempts.remove(&peer.ip());
                let seq = guard.next_device_seq;
                guard.next_device_seq = guard.next_device_seq.saturating_add(1);
                let dev_token = generate_pairing_token(&device_name);
                let device = PairedDevice {
                    id: format!("dev-{seq}"),
                    name: device_name,
                    token: dev_token.clone(),
                    can_approve: true,
                    paired_at_ms: crate::scheduler::now_epoch_ms(),
                };
                guard.devices.push(device.clone());
                // Rotate one-time code immediately when paired with code.
                if !using_password {
                    guard.pairing_code = generate_six_digit_code();
                }
                PairOutcome::Ok(device.id, dev_token)
            })
            .unwrap_or(PairOutcome::BadCreds(false));
        return match outcome {
            PairOutcome::Ok(device_id, token) => {
                let _ = chat_tx.send(WebUiChatSubmission {
                    session_id: None,
                    prompt: String::new(),
                    images: Vec::new(),
                    action: Some(WebUiAction::PairingChanged),
                });
                let resp_body = serde_json::json!({
                    "ok": true,
                    "device_id": device_id,
                    "token": token,
                })
                .to_string();
                let cookie = format!("quench_token={token}; Path=/; HttpOnly; SameSite=Lax");
                write_response_with_headers(
                    &mut stream,
                    200,
                    "application/json",
                    &[("Set-Cookie", &cookie)],
                    &resp_body,
                )
                .await
            }
            PairOutcome::Locked => {
                write_response(
                    &mut stream,
                    429,
                    "application/json",
                    r#"{"error":"too many failed pairing attempts; wait 30 seconds"}"#,
                )
                .await
            }
            PairOutcome::BadCreds(true) => {
                write_response(
                    &mut stream,
                    403,
                    "application/json",
                    r#"{"error":"invalid password"}"#,
                )
                .await
            }
            PairOutcome::BadCreds(false) => {
                write_response(
                    &mut stream,
                    403,
                    "application/json",
                    r#"{"error":"invalid pairing code"}"#,
                )
                .await
            }
        };
    }

    if method == "POST" && path == "/api/logout" {
        return write_response_with_headers(
            &mut stream,
            200,
            "application/json",
            &[(
                "Set-Cookie",
                "quench_token=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0",
            )],
            r#"{"ok":true}"#,
        )
        .await;
    }

    let provided_token = extract_query_param(query, "token")
        .or_else(|| {
            head.lines().find_map(|line| {
                let (k, v) = line.split_once(':')?;
                if k.eq_ignore_ascii_case("authorization") {
                    v.trim().strip_prefix("Bearer ").map(str::to_string)
                } else {
                    None
                }
            })
        })
        .or_else(|| extract_cookie_token(head));
    let Some(principal) = authorize_request(&shared, provided_token.as_deref()) else {
        if method == "GET" && path == "/" {
            let (allow_lan, password_enabled) = shared
                .lock()
                .map(|g| (g.allow_lan, g.password_hash.is_some()))
                .unwrap_or((false, false));
            let pair_html = assets::pairing_page_html(allow_lan, password_enabled);
            return write_response(&mut stream, 200, "text/html; charset=utf-8", &pair_html).await;
        }
        return write_response(
            &mut stream,
            401,
            "application/json",
            r#"{"error":"unauthorized: supply ?token=<token>, Bearer header, or pair via POST /api/pair"}"#,
        )
        .await;
    };

    match (method, path) {
        ("GET", "/") => {
            let html = assets::index_html();
            write_response(&mut stream, 200, "text/html; charset=utf-8", &html).await
        }
        ("GET", "/api/status") => {
            let (allow_lan, password_enabled) = shared
                .lock()
                .map(|g| (g.allow_lan, g.password_hash.is_some()))
                .unwrap_or((false, false));
            let body = serde_json::json!({
                "ok": true,
                "running": true,
                "allow_lan": allow_lan,
                "password_enabled": password_enabled,
                "device_name": principal.device_name,
                "can_approve": principal.can_approve || principal.is_master,
                "pending_approvals": hub.snapshot_approvals(),
                "session_states": hub.snapshot_states(),
                "models": hub.snapshot_models(),
                "workspaces": hub.snapshot_workspaces(),
            })
            .to_string();
            write_response(&mut stream, 200, "application/json", &body).await
        }
        ("GET", "/api/approvals") => {
            let body = serde_json::to_string(&hub.snapshot_approvals())
                .unwrap_or_else(|_| "[]".to_string());
            write_response(&mut stream, 200, "application/json", &body).await
        }
        ("GET", "/api/models") => {
            let body =
                serde_json::to_string(&hub.snapshot_models()).unwrap_or_else(|_| "[]".to_string());
            write_response(&mut stream, 200, "application/json", &body).await
        }
        ("GET", "/api/workspaces") => {
            let body = serde_json::to_string(&hub.snapshot_workspaces())
                .unwrap_or_else(|_| "[]".to_string());
            write_response(&mut stream, 200, "application/json", &body).await
        }
        ("GET", "/api/events") => {
            let header = "HTTP/1.1 200 OK\r\n\
                          Content-Type: text/event-stream\r\n\
                          Cache-Control: no-cache\r\n\
                          Connection: keep-alive\r\n\r\n\
                          event: connected\ndata: {\"ok\":true}\n\n";
            stream.write_all(header.as_bytes()).await?;
            stream.flush().await?;
            let mut rx = hub.sse_tx.subscribe();
            loop {
                match tokio::time::timeout(std::time::Duration::from_secs(15), rx.recv()).await {
                    Ok(Ok(msg)) => {
                        if stream.write_all(msg.as_bytes()).await.is_err() {
                            break;
                        }
                        let _ = stream.flush().await;
                    }
                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                    Ok(Err(broadcast::error::RecvError::Closed)) => break,
                    Err(_) => {
                        if stream.write_all(b": keepalive\n\n").await.is_err() {
                            break;
                        }
                    }
                }
            }
            Ok(())
        }
        ("GET", "/api/devices") => {
            let devices = shared.lock().map(|g| g.devices.clone()).unwrap_or_default();
            let body = serde_json::to_string(&devices).unwrap_or_else(|_| "[]".to_string());
            write_response(&mut stream, 200, "application/json", &body).await
        }
        ("GET", "/api/sessions") => {
            let include_archived = extract_query_param(query, "include_archived")
                .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            let sessions = store.list_sessions().unwrap_or_default();
            let states = hub.snapshot_states();
            let approvals = hub.snapshot_approvals();
            let enriched: Vec<serde_json::Value> = sessions
                .into_iter()
                .filter(|s| include_archived || !s.archived)
                .map(|s| {
                    let mut val = serde_json::to_value(&s).unwrap_or_default();
                    if let Some(obj) = val.as_object_mut() {
                        let st = states
                            .get(s.id.as_str())
                            .cloned()
                            .unwrap_or_else(|| "idle".to_string());
                        let pending = approvals.iter().any(|a| a.session_id == s.id.as_str());
                        let running = st != "idle" || pending;
                        obj.insert("state".into(), serde_json::Value::String(st));
                        obj.insert("running".into(), serde_json::Value::Bool(running));
                        obj.insert("pending_approval".into(), serde_json::Value::Bool(pending));
                    }
                    val
                })
                .collect();
            let body = serde_json::to_string(&enriched).unwrap_or_else(|_| "[]".to_string());
            write_response(&mut stream, 200, "application/json", &body).await
        }
        ("GET", "/api/files") => {
            let ws_param = extract_query_param(query, "workspace")
                .map(|v| percent_decode_query_value(&v))
                .unwrap_or_default();
            let q = extract_query_param(query, "q")
                .map(|v| percent_decode_query_value(&v))
                .unwrap_or_default();
            let allowed = hub.snapshot_workspaces();
            let matched = allowed
                .iter()
                .find(|w| w.path == ws_param)
                .map(|w| PathBuf::from(&w.path));
            let Some(ws_path) = matched else {
                return chat_error(&mut stream, 403, "workspace is not registered in Quench").await;
            };
            let files =
                tokio::task::spawn_blocking(move || crate::list_workspace_files(&ws_path, &q, 60))
                    .await
                    .unwrap_or_default();
            let body = serde_json::to_string(&files).unwrap_or_else(|_| "[]".to_string());
            write_response(&mut stream, 200, "application/json", &body).await
        }
        ("POST", "/api/sessions/rename") => {
            let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let session_id = parsed
                .get("session_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let title = parsed
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .chars()
                .take(120)
                .collect::<String>();
            if session_id.is_empty() || title.is_empty() {
                return chat_error(&mut stream, 400, "missing session_id or title").await;
            }
            let (reply_tx, reply_rx) = oneshot::channel();
            if chat_tx
                .send(WebUiChatSubmission {
                    session_id: Some(session_id.clone()),
                    prompt: String::new(),
                    images: Vec::new(),
                    action: Some(WebUiAction::RenameSession {
                        session_id,
                        title,
                        reply: reply_tx,
                    }),
                })
                .is_err()
            {
                return chat_error(&mut stream, 503, "the desktop agent is unavailable").await;
            }
            match tokio::time::timeout(Duration::from_secs(10), reply_rx).await {
                Ok(Ok(Ok(()))) => {
                    hub.notify_sessions_changed();
                    write_response(&mut stream, 200, "application/json", r#"{"ok":true}"#).await
                }
                Ok(Ok(Err(err))) => chat_error(&mut stream, 400, &err).await,
                _ => chat_error(&mut stream, 503, "could not rename session").await,
            }
        }
        ("POST", "/api/sessions/delete") => {
            if !principal.can_approve && !principal.is_master {
                return chat_error(&mut stream, 403, "this paired device is read-only").await;
            }
            let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let session_id = parsed
                .get("session_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if session_id.is_empty() {
                return chat_error(&mut stream, 400, "missing session_id").await;
            }
            let (reply_tx, reply_rx) = oneshot::channel();
            if chat_tx
                .send(WebUiChatSubmission {
                    session_id: Some(session_id.clone()),
                    prompt: String::new(),
                    images: Vec::new(),
                    action: Some(WebUiAction::DeleteSession {
                        session_id,
                        reply: reply_tx,
                    }),
                })
                .is_err()
            {
                return chat_error(&mut stream, 503, "the desktop agent is unavailable").await;
            }
            match tokio::time::timeout(Duration::from_secs(10), reply_rx).await {
                Ok(Ok(Ok(()))) => {
                    hub.notify_sessions_changed();
                    write_response(&mut stream, 200, "application/json", r#"{"ok":true}"#).await
                }
                Ok(Ok(Err(err))) => chat_error(&mut stream, 400, &err).await,
                _ => chat_error(&mut stream, 503, "could not delete session").await,
            }
        }
        ("POST", "/api/sessions/pin") => {
            let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let session_id = parsed
                .get("session_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let pinned = parsed
                .get("pinned")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if session_id.is_empty() {
                return chat_error(&mut stream, 400, "missing session_id").await;
            }
            let (reply_tx, reply_rx) = oneshot::channel();
            if chat_tx
                .send(WebUiChatSubmission {
                    session_id: Some(session_id.clone()),
                    prompt: String::new(),
                    images: Vec::new(),
                    action: Some(WebUiAction::TogglePin {
                        session_id,
                        pinned,
                        reply: reply_tx,
                    }),
                })
                .is_err()
            {
                return chat_error(&mut stream, 503, "the desktop agent is unavailable").await;
            }
            match tokio::time::timeout(Duration::from_secs(10), reply_rx).await {
                Ok(Ok(Ok(()))) => {
                    hub.notify_sessions_changed();
                    write_response(&mut stream, 200, "application/json", r#"{"ok":true}"#).await
                }
                Ok(Ok(Err(err))) => chat_error(&mut stream, 400, &err).await,
                _ => chat_error(&mut stream, 503, "could not update pin state").await,
            }
        }
        ("POST", "/api/sessions/archive") => {
            let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let session_id = parsed
                .get("session_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let archived = parsed
                .get("archived")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if session_id.is_empty() {
                return chat_error(&mut stream, 400, "missing session_id").await;
            }
            let (reply_tx, reply_rx) = oneshot::channel();
            if chat_tx
                .send(WebUiChatSubmission {
                    session_id: Some(session_id.clone()),
                    prompt: String::new(),
                    images: Vec::new(),
                    action: Some(WebUiAction::SetArchived {
                        session_id,
                        archived,
                        reply: reply_tx,
                    }),
                })
                .is_err()
            {
                return chat_error(&mut stream, 503, "the desktop agent is unavailable").await;
            }
            match tokio::time::timeout(Duration::from_secs(10), reply_rx).await {
                Ok(Ok(Ok(()))) => {
                    hub.notify_sessions_changed();
                    write_response(&mut stream, 200, "application/json", r#"{"ok":true}"#).await
                }
                Ok(Ok(Err(err))) => chat_error(&mut stream, 400, &err).await,
                _ => chat_error(&mut stream, 503, "could not update archive state").await,
            }
        }
        ("POST", "/api/sessions/new") => {
            let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let workspace = parsed
                .get("workspace")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let title = parsed
                .get("title")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let (reply_tx, reply_rx) = oneshot::channel();
            if chat_tx
                .send(WebUiChatSubmission {
                    session_id: None,
                    prompt: String::new(),
                    images: Vec::new(),
                    action: Some(WebUiAction::NewSession {
                        workspace,
                        title,
                        reply: reply_tx,
                    }),
                })
                .is_err()
            {
                return chat_error(&mut stream, 503, "the desktop agent is unavailable").await;
            }
            match tokio::time::timeout(Duration::from_secs(10), reply_rx).await {
                Ok(Ok(Ok(id))) => {
                    hub.notify_sessions_changed();
                    let resp = serde_json::json!({ "ok": true, "id": id }).to_string();
                    write_response(&mut stream, 200, "application/json", &resp).await
                }
                Ok(Ok(Err(err))) => chat_error(&mut stream, 400, &err).await,
                _ => chat_error(&mut stream, 503, "could not create session").await,
            }
        }
        ("GET", p) if p.starts_with("/api/sessions/") && p.ends_with("/export") => {
            let id_raw = p
                .trim_start_matches("/api/sessions/")
                .trim_end_matches("/export");
            match SessionId::new(id_raw) {
                Ok(sid) => {
                    let Ok(Some(meta)) = store.load_meta(&sid) else {
                        return chat_error(&mut stream, 404, "session not found").await;
                    };
                    let records = store.load_records(&sid).unwrap_or_default();
                    let md = crate::export_session_markdown(&meta, &records);
                    let disposition = format!("attachment; filename=\"{}.md\"", sid.as_str());
                    write_response_with_headers(
                        &mut stream,
                        200,
                        "text/markdown; charset=utf-8",
                        &[("Content-Disposition", &disposition)],
                        &md,
                    )
                    .await
                }
                Err(_) => chat_error(&mut stream, 400, "bad id").await,
            }
        }
        ("GET", p) if p.starts_with("/api/sessions/") && p.ends_with("/acp") => {
            let id_raw = p
                .trim_start_matches("/api/sessions/")
                .trim_end_matches("/acp");
            if SessionId::new(id_raw).is_err() {
                return chat_error(&mut stream, 400, "bad id").await;
            }
            let (reply_tx, reply_rx) = oneshot::channel();
            if chat_tx
                .send(WebUiChatSubmission {
                    session_id: Some(id_raw.to_string()),
                    prompt: String::new(),
                    images: Vec::new(),
                    action: Some(WebUiAction::LoadAcp {
                        session_id: id_raw.to_string(),
                        reply: reply_tx,
                    }),
                })
                .is_err()
            {
                return chat_error(&mut stream, 503, "the desktop agent is unavailable").await;
            }
            match tokio::time::timeout(Duration::from_secs(10), reply_rx).await {
                Ok(Ok(Some(overview))) => {
                    let body =
                        serde_json::to_string(&overview).unwrap_or_else(|_| "null".to_string());
                    write_response(&mut stream, 200, "application/json", &body).await
                }
                Ok(Ok(None)) => write_response(&mut stream, 200, "application/json", "null").await,
                _ => chat_error(&mut stream, 503, "could not load ACP overview").await,
            }
        }
        ("GET", p) if p.starts_with("/api/sessions/") => {
            let id_raw = p.trim_start_matches("/api/sessions/");
            match SessionId::new(id_raw) {
                Ok(sid) => {
                    let records = store.load_records(&sid).unwrap_or_default();
                    let body = serde_json::to_string(&records).unwrap_or_else(|_| "[]".to_string());
                    write_response(&mut stream, 200, "application/json", &body).await
                }
                Err(_) => {
                    write_response(
                        &mut stream,
                        400,
                        "application/json",
                        r#"{"error":"bad id"}"#,
                    )
                    .await
                }
            }
        }
        ("POST", "/api/chat") => {
            let body = raw.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
            let request: ChatRequest = match serde_json::from_str(body) {
                Ok(request) => request,
                Err(_) => return chat_error(&mut stream, 400, "invalid chat request").await,
            };
            let mut prompt = request.prompt.trim().to_owned();
            let session_id = match request
                .session_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(SessionId::new)
                .transpose()
            {
                Ok(id) => id,
                Err(_) => return chat_error(&mut stream, 400, "invalid session id").await,
            };
            let submitted_files = !request.attachments.is_empty();
            let DecodedAttachments { images, files } =
                match DecodedAttachments::parse(request.attachments) {
                    Ok(decoded) => decoded,
                    Err((status, error)) => return chat_error(&mut stream, status, error).await,
                };
            if prompt.is_empty() && images.is_empty() && files.is_empty() {
                return chat_error(&mut stream, 400, "empty prompt").await;
            }
            // An uploaded file must always be routed to the session that owns its workspace.
            // Never fall back to an arbitrary open session when the explicit target disappeared.
            let staged = if submitted_files {
                let Some(id) = session_id.clone() else {
                    return chat_error(&mut stream, 400, "choose a session before attaching files")
                        .await;
                };
                let result = tokio::task::spawn_blocking(move || {
                    let Some(meta) = store.load_meta(&id)? else {
                        return Ok::<_, CoreError>(None);
                    };
                    if meta.archived {
                        return Ok(None);
                    }
                    let stage = (!files.is_empty())
                        .then(|| stage_lan_files(&meta.workspace, &id, files))
                        .transpose()?;
                    Ok(Some((meta.workspace, stage)))
                })
                .await;
                match result {
                    Ok(Ok(Some((workspace, Some((dir, refs)))))) => {
                        append_lan_file_refs(&mut prompt, &refs);
                        Some((workspace, Some(dir)))
                    }
                    Ok(Ok(Some((workspace, None)))) => Some((workspace, None)),
                    Ok(Ok(None)) => {
                        return chat_error(&mut stream, 404, "session is unavailable").await;
                    }
                    _ => {
                        return chat_error(
                            &mut stream,
                            500,
                            "could not save attachments for this session",
                        )
                        .await;
                    }
                }
            } else {
                None
            };
            let (action, receipt) = if let Some((workspace, staged)) = staged {
                let (accepted, response) = oneshot::channel();
                (
                    Some(WebUiAction::Upload {
                        workspace,
                        accepted,
                    }),
                    Some((response, staged)),
                )
            } else {
                (None, None)
            };
            if chat_tx
                .send(WebUiChatSubmission {
                    session_id: session_id.map(|id| id.as_str().to_owned()),
                    prompt,
                    images,
                    action,
                })
                .is_err()
            {
                return chat_error(&mut stream, 503, "the desktop agent is unavailable").await;
            }
            if let Some((response, staged)) = receipt {
                if !matches!(response.await, Ok(true)) {
                    return chat_error(
                        &mut stream,
                        409,
                        "the session changed or is unavailable; please retry",
                    )
                    .await;
                }
                if let Some(dir) = staged {
                    let _ = dir.keep();
                }
            }
            write_response(&mut stream, 200, "application/json", r#"{"ok":true}"#).await
        }
        ("POST", "/api/stop") => {
            let body = raw.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
            let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let session_id = parsed
                .get("session_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let _ = chat_tx.send(WebUiChatSubmission {
                session_id: session_id.clone(),
                prompt: String::new(),
                images: Vec::new(),
                action: Some(WebUiAction::Stop { session_id }),
            });
            write_response(&mut stream, 200, "application/json", r#"{"ok":true}"#).await
        }
        ("POST", "/api/compact") => {
            let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let session_id = parsed
                .get("session_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let _ = chat_tx.send(WebUiChatSubmission {
                session_id: session_id.clone(),
                prompt: String::new(),
                images: Vec::new(),
                action: Some(WebUiAction::Compact { session_id }),
            });
            write_response(&mut stream, 200, "application/json", r#"{"ok":true}"#).await
        }
        ("POST", "/api/modes") => {
            let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let session_id = parsed
                .get("session_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let agent_mode = parsed
                .get("agent_mode")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let permission_mode = parsed
                .get("permission_mode")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let thinking_level = parsed
                .get("thinking_level")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            if permission_mode.is_some() && !principal.can_approve && !principal.is_master {
                return chat_error(
                    &mut stream,
                    403,
                    "read-only device cannot change permissions",
                )
                .await;
            }
            let _ = chat_tx.send(WebUiChatSubmission {
                session_id: session_id.clone(),
                prompt: String::new(),
                images: Vec::new(),
                action: Some(WebUiAction::SetModes {
                    session_id,
                    agent_mode,
                    permission_mode,
                    thinking_level,
                }),
            });
            write_response(&mut stream, 200, "application/json", r#"{"ok":true}"#).await
        }
        ("POST", "/api/rewind") => {
            if !principal.can_approve && !principal.is_master {
                return chat_error(&mut stream, 403, "this paired device is read-only").await;
            }
            let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let session_id = parsed
                .get("session_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let Some(turn) = parsed.get("turn").and_then(|v| v.as_u64()) else {
                return chat_error(&mut stream, 400, "missing turn").await;
            };
            let resend = parsed
                .get("resend")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if session_id.is_empty() {
                return chat_error(&mut stream, 400, "missing session_id").await;
            }
            let _ = chat_tx.send(WebUiChatSubmission {
                session_id: Some(session_id.clone()),
                prompt: String::new(),
                images: Vec::new(),
                action: Some(WebUiAction::RewindTurn {
                    session_id,
                    turn: turn as usize,
                    resend,
                }),
            });
            write_response(&mut stream, 200, "application/json", r#"{"ok":true}"#).await
        }
        ("POST", "/api/approve") => {
            if !principal.can_approve && !principal.is_master {
                return write_response(
                    &mut stream,
                    403,
                    "application/json",
                    r#"{"error":"this paired device is not permitted to approve tools"}"#,
                )
                .await;
            }
            let body = raw.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
            let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let call_id = parsed
                .get("call_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if call_id.is_empty() {
                return write_response(
                    &mut stream,
                    400,
                    "application/json",
                    r#"{"error":"missing call_id"}"#,
                )
                .await;
            }
            let allow = parsed
                .get("allow")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let allow_session = allow
                && parsed
                    .get("allow_session")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
            let reason = parsed
                .get("reason")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let session_id = parsed
                .get("session_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            hub.resolve_approval(session_id.as_deref(), &call_id);
            let _ = chat_tx.send(WebUiChatSubmission {
                session_id: session_id.clone(),
                prompt: String::new(),
                images: Vec::new(),
                action: Some(WebUiAction::Approve {
                    session_id,
                    call_id,
                    allow,
                    allow_session,
                    reason,
                }),
            });
            write_response(&mut stream, 200, "application/json", r#"{"ok":true}"#).await
        }
        ("POST", "/api/model") => {
            let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let model = parsed
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let session_id = parsed
                .get("session_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if model.is_empty() {
                return write_response(
                    &mut stream,
                    400,
                    "application/json",
                    r#"{"error":"missing model"}"#,
                )
                .await;
            }
            let _ = chat_tx.send(WebUiChatSubmission {
                session_id: session_id.clone(),
                prompt: String::new(),
                images: Vec::new(),
                action: Some(WebUiAction::SwitchModel { session_id, model }),
            });
            write_response(&mut stream, 200, "application/json", r#"{"ok":true}"#).await
        }
        _ => {
            write_response(
                &mut stream,
                404,
                "application/json",
                r#"{"error":"not found"}"#,
            )
            .await
        }
    }
}

async fn chat_error(stream: &mut TcpStream, status: u16, error: &str) -> std::io::Result<()> {
    let body = serde_json::json!({"error": error}).to_string();
    write_response(stream, status, "application/json", &body).await
}

fn extract_query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == key
        {
            return Some(v.to_string());
        }
    }
    None
}

fn percent_decode_query_value(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

async fn write_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &str,
) -> std::io::Result<()> {
    write_response_with_headers(stream, status, content_type, &[], body).await
}

async fn write_response_with_headers(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    extra_headers: &[(&str, &str)],
    body: &str,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let mut resp = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        resp.push_str(k);
        resp.push_str(": ");
        resp.push_str(v);
        resp.push_str("\r\n");
    }
    resp.push_str("\r\n");
    resp.push_str(body);
    stream.write_all(resp.as_bytes()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{FileSessionStore, SessionMeta};

    #[tokio::test]
    async fn webui_serves_authenticated_sessions_and_rejects_unauthenticated() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(FileSessionStore::open(dir.path()).unwrap());
        let meta = SessionMeta::new(SessionId::generate(), "Mobile Test", dir.path(), "gpt-4o");
        store.save_meta(&meta).unwrap();

        let (tx, mut rx) = mpsc::unbounded_channel();
        let server = WebUiServer::start("127.0.0.1:0", store, tx).await.unwrap();
        let client = reqwest::Client::new();

        // Unauthenticated API request must fail with 401.
        let unauth = client
            .get(format!("http://{}/api/sessions", server.addr()))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), 401);

        // Pair using the 6-digit one-time pairing code.
        let code = server.pairing_code();
        assert_eq!(code.len(), 6);
        let status = server.status();
        assert_eq!(status.url, format!("http://{}/", server.addr()));
        let landing = client
            .get(&status.url)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(landing.contains("Quench LAN Pairing"));
        assert!(!landing.contains(server.token()));
        let payload = format!("{}#code={code}", status.url);
        let svg = render_pairing_badge_svg(&payload).expect("QR");
        let modules = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::M)
            .unwrap()
            .width()
            + 8;
        assert!(svg.contains(&format!("viewBox='0 0 {modules} {modules}'")));
        assert!(svg.contains("<rect x='4' y='4'"));
        assert!(!svg.contains(server.token()));
        let pair_resp = client
            .post(format!("http://{}/api/pair", server.addr()))
            .json(&serde_json::json!({ "code": code, "name": "Test Phone" }))
            .send()
            .await
            .unwrap();
        assert_eq!(pair_resp.status(), 200);
        let pair_json: serde_json::Value = pair_resp.json().await.unwrap();
        let device_token = pair_json["token"].as_str().unwrap().to_string();
        let device_id = pair_json["device_id"].as_str().unwrap().to_string();
        assert!(matches!(
            rx.recv().await.unwrap().action,
            Some(WebUiAction::PairingChanged)
        ));

        // Device token can list sessions and submit chat/stop/approve actions.
        let authed = client
            .get(format!(
                "http://{}/api/sessions?token={}",
                server.addr(),
                device_token
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(authed.status(), 200);
        assert!(authed.text().await.unwrap().contains("Mobile Test"));

        let chat = client
            .post(format!(
                "http://{}/api/chat?token={}",
                server.addr(),
                device_token
            ))
            .json(&serde_json::json!({ "prompt": "hi from phone" }))
            .send()
            .await
            .unwrap();
        assert_eq!(chat.status(), 200);
        let submitted = rx.recv().await.unwrap();
        assert_eq!(submitted.prompt, "hi from phone");

        // File-only submissions survive the HTTP-to-agent bridge with real workspace bytes,
        // while images retain their existing inline representation.
        let chat_url = format!("{}api/chat", status.url);
        let slide = "data:image/png;base64,iVBORw0KGgo=";
        let ordinary = serde_json::json!({
            "name": "notes.txt",
            "mime": "text/plain",
            "data_url": "data:text/plain;base64,bGFuIG5vdGVzCg=="
        });
        let pending = client
            .post(&chat_url)
            .bearer_auth(&device_token)
            .json(&serde_json::json!({
                "session_id": meta.id,
                "attachments": [
                    ordinary,
                    {"name":"slide.png", "mime":"image/png", "data_url":slide}
                ]
            }));
        let response = tokio::spawn(async move { pending.send().await.unwrap() });
        let chat = rx.recv().await.unwrap();
        let Some(WebUiAction::Upload {
            workspace,
            accepted,
        }) = chat.action
        else {
            panic!("missing bridge admission");
        };
        assert_eq!(workspace, meta.workspace);
        accepted.send(true).unwrap();
        assert_eq!(response.await.unwrap().status(), 200);
        assert_eq!(chat.session_id.as_deref(), Some(meta.id.as_str()));
        assert_eq!(chat.images, [slide]);
        let path = chat.prompt.strip_prefix("[Attached files]\n- ").unwrap();
        assert!(path.starts_with(&format!(
            ".quench/lan-uploads/{}/message-",
            meta.id.as_str()
        )));
        assert!(path.ends_with("/01-notes.txt"));
        assert_eq!(
            std::fs::read(dir.path().join(path)).unwrap(),
            b"lan notes\n"
        );

        // Invalid file requests fail visibly and never reach the Agent.
        for (request, status) in [
            (
                serde_json::json!({"session_id": "missing", "attachments": [ordinary]}),
                404,
            ),
            (
                serde_json::json!({"session_id": "wrong/format", "attachments": [ordinary]}),
                400,
            ),
            (serde_json::json!({"attachments": [ordinary]}), 400),
            (
                serde_json::json!({"session_id": meta.id, "attachments": [
                    {"name":"nested/notes.txt", "mime":"text/plain", "data_url":"data:text/plain;base64,AQ=="}
                ]}),
                400,
            ),
            (
                serde_json::json!({"session_id": meta.id, "attachments": [
                    {"name":"notes.txt", "mime":"text/plain", "data_url":"data:text/plain;base64,invalid!"}
                ]}),
                400,
            ),
            (
                serde_json::json!({"session_id": meta.id, "attachments": vec![ordinary; 6]}),
                400,
            ),
        ] {
            let rejected = client
                .post(&chat_url)
                .bearer_auth(&device_token)
                .json(&request)
                .send()
                .await
                .unwrap();
            assert_eq!(rejected.status(), status);
            assert!(rx.try_recv().is_err());
        }

        // Disabling approval permission for the device rejects `/api/approve` with 403.
        assert!(server.set_device_can_approve(&device_id, false));
        let denied_approve = client
            .post(format!(
                "http://{}/api/approve?token={}",
                server.addr(),
                device_token
            ))
            .json(&serde_json::json!({ "call_id": "c1", "allow": true }))
            .send()
            .await
            .unwrap();
        assert_eq!(denied_approve.status(), 403);

        // Revoking the device immediately invalidates its token.
        assert!(server.revoke_device(&device_id));
        let revoked = client
            .get(format!(
                "http://{}/api/sessions?token={}",
                server.addr(),
                device_token
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(revoked.status(), 401);

        // Local generative preview still works.
        let preview_url = server.register_preview_html(
            "demo",
            build_generative_preview_html("mermaid", "graph TD; A-->B;"),
        );
        let preview = client.get(&preview_url).send().await.unwrap();
        assert_eq!(preview.status(), 200);
        assert!(preview.text().await.unwrap().contains("mermaid"));

        server.stop();
    }

    #[tokio::test]
    async fn webui_supports_local_vs_lan_mode_cookie_auth_rate_limit_and_event_hub() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(FileSessionStore::open(dir.path()).unwrap());
        let meta = SessionMeta::new(SessionId::generate(), "Hub Session", dir.path(), "m1");
        store.save_meta(&meta).unwrap();

        let (tx, mut rx) = mpsc::unbounded_channel();
        let server =
            WebUiServer::start_with_options("127.0.0.1:0", false, store.clone(), tx.clone())
                .await
                .unwrap();
        let status = server.status();
        assert!(!status.allow_lan);
        assert!(status.url.starts_with("http://127.0.0.1:"));

        let hub = server.event_hub();
        hub.set_models(vec![WebUiModelOption {
            profile_id: "p1".into(),
            model: "m1".into(),
            label: "Model One".into(),
        }]);
        hub.set_workspaces(vec![WebUiWorkspaceOption {
            path: dir.path().display().to_string(),
            name: "demo".into(),
        }]);
        hub.record_state(meta.id.as_str(), "thinking");
        hub.record_approval(PendingWebUiApproval {
            session_id: meta.id.as_str().into(),
            call_id: "call-1".into(),
            kind: "command".into(),
            title: "Run cargo test".into(),
            detail: "cargo test".into(),
            diff: Some("--- a\n+++ b\n+ok".into()),
            requested_at_ms: 1,
        });

        let client = reqwest::Client::new();
        // Repeated wrong pairing codes trigger HTTP 429 cooldown.
        for _ in 0..PAIR_MAX_FAILURES {
            let bad = client
                .post(format!("{}api/pair", status.url))
                .json(&serde_json::json!({ "code": "000000", "name": "Probe" }))
                .send()
                .await
                .unwrap();
            assert_eq!(bad.status(), 403);
        }
        let locked = client
            .post(format!("{}api/pair", status.url))
            .json(&serde_json::json!({ "code": server.pairing_code(), "name": "Probe" }))
            .send()
            .await
            .unwrap();
        assert_eq!(locked.status(), 429);

        // Master token can inspect /api/status, enriched /api/sessions, /api/models, /api/workspaces, /api/approvals.
        let status_json: serde_json::Value = client
            .get(format!("{}api/status", status.url))
            .bearer_auth(server.token())
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(status_json["allow_lan"], false);
        assert_eq!(status_json["models"][0]["model"], "m1");
        assert_eq!(status_json["workspaces"][0]["name"], "demo");
        assert_eq!(status_json["pending_approvals"][0]["call_id"], "call-1");

        let sessions_json: serde_json::Value = client
            .get(format!("{}api/sessions", status.url))
            .bearer_auth(server.token())
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(sessions_json[0]["running"], true);
        assert_eq!(sessions_json[0]["pending_approval"], true);

        // Approving removes the pending approval from the hub.
        let appr_resp = client
            .post(format!("{}api/approve", status.url))
            .bearer_auth(server.token())
            .json(&serde_json::json!({
                "session_id": meta.id.as_str(),
                "call_id": "call-1",
                "allow": true
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(appr_resp.status(), 200);
        assert!(hub.snapshot_approvals().is_empty());
        assert!(matches!(
            rx.recv().await.unwrap().action,
            Some(WebUiAction::Approve {
                call_id,
                allow: true,
                ..
            }) if call_id == "call-1"
        ));

        // Creating a new session routes through WebUiAction::NewSession.
        let new_url = format!("{}api/sessions/new", status.url);
        let tok = server.token().to_string();
        let req_client = client.clone();
        let handle = tokio::spawn(async move {
            req_client
                .post(new_url)
                .bearer_auth(tok)
                .json(&serde_json::json!({ "title": "Phone chat" }))
                .send()
                .await
                .unwrap()
        });
        let sub = rx.recv().await.unwrap();
        let Some(WebUiAction::NewSession { title, reply, .. }) = sub.action else {
            panic!("expected NewSession action");
        };
        assert_eq!(title.as_deref(), Some("Phone chat"));
        reply.send(Ok("s-new-123".into())).unwrap();
        let new_json: serde_json::Value = handle.await.unwrap().json().await.unwrap();
        assert_eq!(new_json["ok"], true);
        assert_eq!(new_json["id"], "s-new-123");

        // Cookie auth works on GET / and logout clears it.
        let cookie_page = client
            .get(&status.url)
            .header("Cookie", format!("quench_token={}", server.token()))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(cookie_page.contains("Quench WebUI"));
        let logout = client
            .post(format!("{}api/logout", status.url))
            .send()
            .await
            .unwrap();
        assert_eq!(logout.status(), 200);
        assert!(
            logout
                .headers()
                .get("set-cookie")
                .unwrap()
                .to_str()
                .unwrap()
                .contains("Max-Age=0")
        );

        // Device export/restore preserves paired devices across restarts.
        let exported = vec![PairedDevice {
            id: "dev-9".into(),
            name: "Saved Phone".into(),
            token: "tok-saved-9".into(),
            can_approve: false,
            paired_at_ms: 42,
        }];
        server.stop();

        let lan_server = WebUiServer::start_with_options("127.0.0.1:0", true, store, tx)
            .await
            .unwrap();
        lan_server.restore_devices(exported);
        assert!(lan_server.status().allow_lan);
        let restored = client
            .get(format!("{}api/status", lan_server.status().url))
            .bearer_auth("tok-saved-9")
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        assert_eq!(restored["device_name"], "Saved Phone");
        assert_eq!(restored["can_approve"], false);
        assert_eq!(restored["allow_lan"], true);
        lan_server.stop();
    }

    #[test]
    fn webui_password_hash_supports_letters_digits_symbols_unicode_and_spaces() {
        let samples = [
            "Abc123!@#$%^&*()_+-=[]{}|;':\",./<>?",
            "密码123!@# 中文",
            "  space pass  ",
            "!",
            &"a!1中".repeat(WEBUI_PASSWORD_MAX_CHARS / 4),
        ];
        for pw in samples {
            let h1 = hash_webui_password(pw).expect("hash password");
            let h2 = hash_webui_password(pw).expect("hash password twice");
            assert!(h1.starts_with("s256$"));
            assert_ne!(h1, h2, "salt must vary per hash");
            assert!(!h1.contains(pw) || pw.len() <= 2);
            assert!(verify_webui_password(pw, &h1));
            assert!(verify_webui_password(pw, &h2));
            assert!(!verify_webui_password(&format!("{pw}x"), &h1));
            assert!(!verify_webui_password("", &h1));
        }
        assert!(hash_webui_password("").is_err());
        let too_long = "a".repeat(WEBUI_PASSWORD_MAX_CHARS + 1);
        assert!(hash_webui_password(&too_long).is_err());

        let valid = hash_webui_password("Qu3nch!@#").unwrap();
        assert!(!verify_webui_password("Qu3nch!@#", "plain$Qu3nch!@#"));
        assert!(!verify_webui_password("Qu3nch!@#", "s256$deadbeef$bad"));
        let mut tampered = valid.clone();
        let last = tampered.pop().unwrap();
        tampered.push(if last == '0' { '1' } else { '0' });
        assert!(!verify_webui_password("Qu3nch!@#", &tampered));
    }

    #[test]
    fn percent_decode_query_value_handles_windows_paths_utf8_and_bad_escapes() {
        assert_eq!(
            percent_decode_query_value("D%3A%5Ccode%5CQuench"),
            r"D:\code\Quench"
        );
        assert_eq!(
            percent_decode_query_value("%E4%B8%AD%E6%96%87+file.rs"),
            "中文 file.rs"
        );
        assert_eq!(percent_decode_query_value("%中"), "%中");
        assert_eq!(percent_decode_query_value("a%ZZb%2"), "a%ZZb%2");
    }

    #[tokio::test]
    async fn webui_password_login_and_management_endpoints_enforce_permissions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("README.md"), "# hello\n").unwrap();
        let store = Arc::new(FileSessionStore::open(dir.path()).unwrap());
        let mut active =
            SessionMeta::new(SessionId::generate(), "Active Session", dir.path(), "m1");
        active.pinned = true;
        store.save_meta(&active).unwrap();
        let mut archived =
            SessionMeta::new(SessionId::generate(), "Old Archived", dir.path(), "m1");
        archived.archived = true;
        store.save_meta(&archived).unwrap();

        let (tx, mut rx) = mpsc::unbounded_channel();
        let server = WebUiServer::start_with_options("127.0.0.1:0", false, store, tx)
            .await
            .unwrap();
        let pw = "Qu3nch!@# 中文 pass";
        let pw_hash = hash_webui_password(pw).unwrap();
        server.set_password_hash(Some(pw_hash.clone()));
        assert!(server.password_enabled());
        assert!(server.status().password_enabled);

        // AppSettings Debug must never reveal the password hash or plaintext.
        let settings = crate::settings::AppSettings {
            webui_password_hash: Some(pw_hash),
            ..Default::default()
        };
        let debug_str = format!("{settings:?}");
        assert!(debug_str.contains("[set]"));
        assert!(!debug_str.contains("s256$"));

        let hub = server.event_hub();
        let ws_str = dir.path().display().to_string();
        hub.set_workspaces(vec![WebUiWorkspaceOption {
            path: ws_str.clone(),
            name: "demo".into(),
        }]);

        let url = server.status().url;
        let client = reqwest::Client::new();

        // Unauthenticated landing page presents password login mode.
        let landing = client.get(&url).send().await.unwrap().text().await.unwrap();
        assert!(landing.contains("Password") || landing.contains("密码"));

        // Password login issues a device token without rotating the 6-digit pairing code.
        let orig_code = server.pairing_code();
        let login = client
            .post(format!("{url}api/pair"))
            .json(&serde_json::json!({ "password": pw, "name": "Fixed Pass Browser" }))
            .send()
            .await
            .unwrap();
        assert_eq!(login.status(), 200);
        let set_cookie = login
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(set_cookie.contains("quench_token="));
        let login_json: serde_json::Value = login.json().await.unwrap();
        let dev_token = login_json["token"].as_str().unwrap().to_string();
        let dev_id = login_json["device_id"].as_str().unwrap().to_string();
        assert_eq!(server.pairing_code(), orig_code);
        assert!(matches!(
            rx.recv().await.unwrap().action,
            Some(WebUiAction::PairingChanged)
        ));

        // 6-digit pairing code fallback still works when password is enabled.
        let code_login = client
            .post(format!("{url}api/pair"))
            .json(&serde_json::json!({ "code": orig_code, "name": "Code Phone" }))
            .send()
            .await
            .unwrap();
        assert_eq!(code_login.status(), 200);
        assert!(matches!(
            rx.recv().await.unwrap().action,
            Some(WebUiAction::PairingChanged)
        ));

        // /api/status reports password_enabled.
        let st: serde_json::Value = client
            .get(format!("{url}api/status"))
            .bearer_auth(&dev_token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(st["password_enabled"], true);

        // /api/sessions hides archived sessions by default and includes them with ?include_archived=1.
        let default_list: serde_json::Value = client
            .get(format!("{url}api/sessions"))
            .bearer_auth(&dev_token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(default_list.as_array().unwrap().len(), 1);
        assert_eq!(default_list[0]["pinned"], true);

        let full_list: serde_json::Value = client
            .get(format!("{url}api/sessions?include_archived=1"))
            .bearer_auth(&dev_token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(full_list.as_array().unwrap().len(), 2);

        // /api/files URL-decodes workspace & query and rejects unregistered workspaces.
        let encoded_ws = ws_str
            .replace('%', "%25")
            .replace('\\', "%5C")
            .replace(':', "%3A")
            .replace(' ', "%20");
        let files: serde_json::Value = client
            .get(format!("{url}api/files?workspace={encoded_ws}&q=README"))
            .bearer_auth(&dev_token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            files
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == Some("README.md"))
        );
        let bad_ws = client
            .get(format!("{url}api/files?workspace=%2Fnot-registered&q=a"))
            .bearer_auth(&dev_token)
            .send()
            .await
            .unwrap();
        assert_eq!(bad_ws.status(), 403);

        // Export session returns Markdown attachment.
        let export = client
            .get(format!("{url}api/sessions/{}/export", active.id.as_str()))
            .bearer_auth(&dev_token)
            .send()
            .await
            .unwrap();
        assert_eq!(export.status(), 200);
        assert!(
            export
                .headers()
                .get("content-type")
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("text/markdown")
        );
        assert!(export.text().await.unwrap().contains("Active Session"));

        // Rename, pin, archive, compact, and ACP routes dispatch expected actions.
        let rename_url = format!("{url}api/sessions/rename");
        let tok = dev_token.clone();
        let rc = client.clone();
        let sid = active.id.as_str().to_string();
        let rename_task = tokio::spawn(async move {
            rc.post(rename_url)
                .bearer_auth(tok)
                .json(&serde_json::json!({ "session_id": sid, "title": "Renamed" }))
                .send()
                .await
                .unwrap()
        });
        let Some(WebUiAction::RenameSession { title, reply, .. }) = rx.recv().await.unwrap().action
        else {
            panic!("expected RenameSession");
        };
        assert_eq!(title, "Renamed");
        reply.send(Ok(())).unwrap();
        assert_eq!(rename_task.await.unwrap().status(), 200);

        let pin_url = format!("{url}api/sessions/pin");
        let tok = dev_token.clone();
        let rc = client.clone();
        let sid = active.id.as_str().to_string();
        let pin_task = tokio::spawn(async move {
            rc.post(pin_url)
                .bearer_auth(tok)
                .json(&serde_json::json!({ "session_id": sid, "pinned": false }))
                .send()
                .await
                .unwrap()
        });
        let Some(WebUiAction::TogglePin { pinned, reply, .. }) = rx.recv().await.unwrap().action
        else {
            panic!("expected TogglePin");
        };
        assert!(!pinned);
        reply.send(Ok(())).unwrap();
        assert_eq!(pin_task.await.unwrap().status(), 200);

        let arch_url = format!("{url}api/sessions/archive");
        let tok = dev_token.clone();
        let rc = client.clone();
        let sid = active.id.as_str().to_string();
        let arch_task = tokio::spawn(async move {
            rc.post(arch_url)
                .bearer_auth(tok)
                .json(&serde_json::json!({ "session_id": sid, "archived": true }))
                .send()
                .await
                .unwrap()
        });
        let Some(WebUiAction::SetArchived {
            archived, reply, ..
        }) = rx.recv().await.unwrap().action
        else {
            panic!("expected SetArchived");
        };
        assert!(archived);
        reply.send(Ok(())).unwrap();
        assert_eq!(arch_task.await.unwrap().status(), 200);

        let acp_url = format!("{url}api/sessions/{}/acp", active.id.as_str());
        let tok = dev_token.clone();
        let rc = client.clone();
        let acp_task =
            tokio::spawn(async move { rc.get(acp_url).bearer_auth(tok).send().await.unwrap() });
        let Some(WebUiAction::LoadAcp { reply, .. }) = rx.recv().await.unwrap().action else {
            panic!("expected LoadAcp");
        };
        reply.send(None).unwrap();
        assert_eq!(acp_task.await.unwrap().status(), 200);

        let compact = client
            .post(format!("{url}api/compact"))
            .bearer_auth(&dev_token)
            .json(&serde_json::json!({ "session_id": active.id.as_str() }))
            .send()
            .await
            .unwrap();
        assert_eq!(compact.status(), 200);
        assert!(matches!(
            rx.recv().await.unwrap().action,
            Some(WebUiAction::Compact { .. })
        ));

        // Privileged approval forwards allow_session and trimmed reason.
        let approve = client
            .post(format!("{url}api/approve"))
            .bearer_auth(&dev_token)
            .json(&serde_json::json!({
                "session_id": active.id.as_str(),
                "call_id": "call-s1",
                "allow": true,
                "allow_session": true,
                "reason": "  ok  "
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(approve.status(), 200);
        assert!(matches!(
            rx.recv().await.unwrap().action,
            Some(WebUiAction::Approve {
                allow: true,
                allow_session: true,
                reason: Some(ref r),
                ..
            }) if r == "ok"
        ));

        // Read-only devices are blocked from destructive/permission routes.
        assert!(server.set_device_can_approve(&dev_id, false));
        for (path, payload) in [
            (
                "api/sessions/delete",
                serde_json::json!({ "session_id": active.id.as_str() }),
            ),
            (
                "api/rewind",
                serde_json::json!({ "session_id": active.id.as_str(), "turn": 1, "resend": true }),
            ),
            (
                "api/modes",
                serde_json::json!({ "session_id": active.id.as_str(), "permission_mode": "auto" }),
            ),
            (
                "api/approve",
                serde_json::json!({ "call_id": "c1", "allow": true }),
            ),
        ] {
            let denied = client
                .post(format!("{url}{path}"))
                .bearer_auth(&dev_token)
                .json(&payload)
                .send()
                .await
                .unwrap();
            assert_eq!(denied.status(), 403, "expected 403 for {path}");
        }

        // Wrong passwords share the rate limiter and lock out with 429.
        for _ in 0..PAIR_MAX_FAILURES {
            let bad = client
                .post(format!("{url}api/pair"))
                .json(&serde_json::json!({ "password": "wrong!", "name": "Probe" }))
                .send()
                .await
                .unwrap();
            assert_eq!(bad.status(), 403);
        }
        let locked = client
            .post(format!("{url}api/pair"))
            .json(&serde_json::json!({ "password": pw, "name": "Probe" }))
            .send()
            .await
            .unwrap();
        assert_eq!(locked.status(), 429);

        server.stop();
    }
}
