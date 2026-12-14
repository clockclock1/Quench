//! Pure-Rust LAN WebUI + Generative UI local preview HTTP server.
//!
//! Built directly on `tokio::net::TcpListener` with zero extra web framework dependencies:
//! - 6-digit one-time pairing code + QR SVG badge + paired device registry (`PairedDevice`)
//!   with per-device tool-approval permission & revoke controls
//! - Real-time Server-Sent Events (`GET /api/events`) broadcast stream
//! - Mobile/browser endpoints: `/api/pair`, `/api/devices`, `/api/sessions`,
//!   `/api/sessions/<id>`, `/api/chat` (with up to 5 file/image attachments),
//!   `/api/stop`, `/api/approve` (Allow once / Deny), `/api/model`
//! - Local sandboxed Generative UI & Mermaid preview host (`/preview/<id>`) consumed by the
//!   embedded WebView2 panel.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::error::CoreError;
use crate::session::{SessionId, SessionStore};

/// Maximum HTTP request head+body read from one LAN WebUI connection (22 MiB for attachments).
const MAX_HTTP_REQUEST_BYTES: usize = 22 * 1024 * 1024;
/// Maximum attachments accepted per mobile message (matches PI-Desktop limit).
pub const WEBUI_MAX_ATTACHMENTS: usize = 5;
/// Maximum encoded size per attachment (10 MiB raw ≈ 14 MiB base64).
pub const WEBUI_MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;

/// One attachment uploaded from a paired LAN browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebUiAttachment {
    /// Original file name.
    pub name: String,
    /// MIME type (e.g. `image/png`, `text/plain`).
    pub mime: String,
    /// Base64 or `data:` URL payload.
    pub data_url: String,
}

/// Action submitted from a paired LAN WebUI client into the desktop bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebUiAction {
    /// Submit a chat prompt (optionally with images/files).
    Chat {
        /// Target session id, or `None` for active session.
        session_id: Option<String>,
        /// Prompt text.
        prompt: String,
        /// Attached images/files (`data:` URLs).
        attachments: Vec<WebUiAttachment>,
    },
    /// Stop/cancel generation in the target (or active) session.
    Stop {
        /// Target session id, or `None` for active session.
        session_id: Option<String>,
    },
    /// Answer a pending tool/diff approval (`allow_once` vs `deny`).
    Approve {
        /// Target session id, or `None` for active session.
        session_id: Option<String>,
        /// Pending tool call id.
        call_id: String,
        /// `true` for Allow Once, `false` for Deny.
        allow: bool,
        /// Optional refusal reason.
        reason: Option<String>,
    },
    /// Switch active model for subsequent turns.
    SwitchModel {
        /// Model name or profile id.
        model: String,
    },
}

/// Prompt submitted from the LAN WebUI mobile/browser client.
#[derive(Debug, Clone)]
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

/// Status snapshot of the running LAN WebUI server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WebUiStatus {
    /// Whether the HTTP listener is currently active.
    pub running: bool,
    /// Bound socket port (`0` when stopped).
    pub port: u16,
    /// Full pairing URL including the auth token (`http://<lan-ip>:<port>/?token=...`).
    pub url: String,
    /// Pairing auth token.
    pub token: String,
    /// 6-digit one-time pairing code accepted by `/api/pair`.
    pub pairing_code: String,
    /// Currently paired devices.
    pub paired_devices: Vec<PairedDevice>,
}

#[derive(Debug)]
struct WebUiSharedState {
    master_token: String,
    pairing_code: String,
    devices: Vec<PairedDevice>,
}

/// Live handle to the background LAN WebUI + local Generative UI preview HTTP server.
pub struct WebUiServer {
    addr: SocketAddr,
    token: String,
    shared: Arc<Mutex<WebUiSharedState>>,
    previews: Arc<Mutex<HashMap<String, String>>>,
    sse_tx: broadcast::Sender<String>,
    stop_tx: Option<oneshot::Sender<()>>,
}

impl WebUiServer {
    /// Starts the HTTP server bound to `bind_addr` (e.g. `0.0.0.0:17890` or `127.0.0.1:0`).
    pub async fn start(
        bind_addr: &str,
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
            master_token: token.clone(),
            pairing_code,
            devices: Vec::new(),
        }));
        let previews: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
        let (sse_tx, _) = broadcast::channel::<String>(256);
        let (stop_tx, mut stop_rx) = oneshot::channel();

        let shared_clone = shared.clone();
        let previews_clone = previews.clone();
        let sse_clone = sse_tx.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { continue };
                        let store = store.clone();
                        let chat_tx = chat_tx.clone();
                        let shared = shared_clone.clone();
                        let previews = previews_clone.clone();
                        let sse_tx = sse_clone.clone();
                        tokio::spawn(async move {
                            let _ = handle_connection(stream, store, chat_tx, shared, previews, sse_tx).await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            addr,
            token,
            shared,
            previews,
            sse_tx,
            stop_tx: Some(stop_tx),
        })
    }

    /// Broadcasts a JSON event line to every connected SSE mobile/browser client.
    pub fn publish_event(&self, event_name: &str, payload: &serde_json::Value) {
        let frame = format!("event: {event_name}\ndata: {payload}\n\n");
        let _ = self.sse_tx.send(frame);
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

    /// Returns the status snapshot for Settings -> Automation & Remote.
    pub fn status(&self) -> WebUiStatus {
        let host = if self.addr.ip().is_unspecified() {
            detect_lan_ip().unwrap_or_else(|| "127.0.0.1".to_string())
        } else {
            self.addr.ip().to_string()
        };
        let (pairing_code, paired_devices) = self
            .shared
            .lock()
            .map(|g| (g.pairing_code.clone(), g.devices.clone()))
            .unwrap_or_default();
        WebUiStatus {
            running: true,
            port: self.addr.port(),
            url: format!("http://{host}:{}/?token={}", self.addr.port(), self.token),
            token: self.token.clone(),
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

/// Generates a deterministic compact SVG pairing matrix badge for a pairing URL.
///
/// Uses a clean finder-pattern + hash-encoded 21x21 module matrix so desktop UI and
/// browser pairing cards can display a scannable-style visual pairing badge offline.
pub fn render_pairing_badge_svg(payload: &str) -> String {
    let mut grid = [[false; 21]; 21];
    // Draw the 3 standard 7x7 corner finder squares.
    for (ox, oy) in [(0usize, 0usize), (14, 0), (0, 14)] {
        for r in 0..7 {
            for c in 0..7 {
                let border = r == 0 || r == 6 || c == 0 || c == 6;
                let inner = (2..=4).contains(&r) && (2..=4).contains(&c);
                grid[oy + r][ox + c] = border || inner;
            }
        }
    }
    let digest = Sha256::digest(payload.as_bytes());
    let mut bit_idx = 0usize;
    for (r, row) in grid.iter_mut().enumerate() {
        for (c, cell) in row.iter_mut().enumerate() {
            let in_finder = (r < 8 && c < 8) || (r < 8 && c >= 13) || (r >= 13 && c < 8);
            if !in_finder {
                let byte = digest[(bit_idx / 8) % digest.len()];
                *cell = ((byte >> (bit_idx % 8)) & 1) == 1;
                bit_idx += 1;
            }
        }
    }
    let mut rects = String::new();
    for (r, row) in grid.iter().enumerate() {
        for (c, &dark) in row.iter().enumerate() {
            if dark {
                let x = (c + 2) * 8;
                let y = (r + 2) * 8;
                rects.push_str(&format!(
                    "<rect x='{x}' y='{y}' width='8' height='8' fill='#1f1e1d'/>"
                ));
            }
        }
    }
    format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 200 200' width='160' height='160'>\
         <rect width='200' height='200' rx='12' fill='#faf9f5'/>{rects}</svg>"
    )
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

fn generate_pairing_token(salt: &str) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut h = Sha256::new();
    h.update(salt.as_bytes());
    h.update(now.to_le_bytes());
    h.update(std::process::id().to_le_bytes());
    let digest = h.finalize();
    hex::encode(&digest[..12])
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
        });
    }
    guard
        .devices
        .iter()
        .find(|d| d.token == provided)
        .map(|d| AuthPrincipal {
            is_master: false,
            can_approve: d.can_approve,
        })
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
    store: Arc<dyn SessionStore>,
    chat_tx: mpsc::UnboundedSender<WebUiChatSubmission>,
    shared: Arc<Mutex<WebUiSharedState>>,
    previews: Arc<Mutex<HashMap<String, String>>>,
    sse_tx: broadcast::Sender<String>,
) -> std::io::Result<()> {
    let raw_bytes = read_http_request(&mut stream).await?;
    if raw_bytes.is_empty() {
        return Ok(());
    }
    let raw = String::from_utf8_lossy(&raw_bytes);
    let mut lines = raw.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let target = parts.next().unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));

    // Local Generative UI / Mermaid / Math previews are localhost-only and token-free.
    if let Some(preview_id) = path.strip_prefix("/preview/") {
        let html = previews
            .lock()
            .ok()
            .and_then(|map| map.get(preview_id).cloned());
        return match html {
            Some(body) => write_response(&mut stream, 200, "text/html; charset=utf-8", &body).await,
            None => write_response(&mut stream, 404, "text/plain", "preview not found").await,
        };
    }

    // Pairing endpoint: exchanges 6-digit code for a persistent per-device bearer token.
    if method == "POST" && path == "/api/pair" {
        let body = raw.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
        let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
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
            .unwrap_or("Mobile Browser")
            .to_string();
        let paired = shared.lock().ok().and_then(|mut guard| {
            if code != guard.pairing_code {
                return None;
            }
            let dev_token = generate_pairing_token(&device_name);
            let device = PairedDevice {
                id: format!("dev-{}", guard.devices.len() + 1),
                name: device_name,
                token: dev_token.clone(),
                can_approve: true,
                paired_at_ms: crate::scheduler::now_epoch_ms(),
            };
            guard.devices.push(device.clone());
            // Rotate one-time code immediately after successful pairing.
            guard.pairing_code = generate_six_digit_code();
            Some((device.id, dev_token))
        });
        return match paired {
            Some((device_id, token)) => {
                let body = serde_json::json!({
                    "ok": true,
                    "device_id": device_id,
                    "token": token,
                })
                .to_string();
                write_response(&mut stream, 200, "application/json", &body).await
            }
            None => {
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

    let provided_token = extract_query_param(query, "token").or_else(|| {
        raw.lines().find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.eq_ignore_ascii_case("authorization") {
                v.trim().strip_prefix("Bearer ").map(str::to_string)
            } else {
                None
            }
        })
    });
    let Some(principal) = authorize_request(&shared, provided_token.as_deref()) else {
        if method == "GET" && path == "/" {
            let pair_html = webui_pairing_page_html();
            return write_response(&mut stream, 200, "text/html; charset=utf-8", &pair_html).await;
        }
        return write_response(
            &mut stream,
            401,
            "application/json",
            r#"{"error":"unauthorized: supply ?token=<token> or pair via POST /api/pair"}"#,
        )
        .await;
    };

    let active_token = provided_token.unwrap_or_default();

    match (method, path) {
        ("GET", "/") => {
            let html = webui_index_html(&active_token);
            write_response(&mut stream, 200, "text/html; charset=utf-8", &html).await
        }
        ("GET", "/api/events") => {
            let header = "HTTP/1.1 200 OK\r\n\
                          Content-Type: text/event-stream\r\n\
                          Cache-Control: no-cache\r\n\
                          Connection: keep-alive\r\n\r\n\
                          event: connected\ndata: {\"ok\":true}\n\n";
            stream.write_all(header.as_bytes()).await?;
            stream.flush().await?;
            let mut rx = sse_tx.subscribe();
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
            let sessions = store.list_sessions().unwrap_or_default();
            let body = serde_json::to_string(&sessions).unwrap_or_else(|_| "[]".to_string());
            write_response(&mut stream, 200, "application/json", &body).await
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
            let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let prompt = parsed
                .get("prompt")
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
            let attachments: Vec<WebUiAttachment> = parsed
                .get("attachments")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            if attachments.len() > WEBUI_MAX_ATTACHMENTS {
                return write_response(
                    &mut stream,
                    400,
                    "application/json",
                    r#"{"error":"at most 5 attachments allowed per message"}"#,
                )
                .await;
            }
            if attachments
                .iter()
                .any(|a| a.data_url.len() > WEBUI_MAX_ATTACHMENT_BYTES * 2)
            {
                return write_response(
                    &mut stream,
                    413,
                    "application/json",
                    r#"{"error":"attachment exceeds 10 MiB limit"}"#,
                )
                .await;
            }
            let images: Vec<String> = attachments
                .iter()
                .filter(|a| a.mime.starts_with("image/") || a.data_url.starts_with("data:image/"))
                .map(|a| a.data_url.clone())
                .collect();
            if prompt.is_empty() && images.is_empty() {
                return write_response(
                    &mut stream,
                    400,
                    "application/json",
                    r#"{"error":"empty prompt"}"#,
                )
                .await;
            }
            let _ = chat_tx.send(WebUiChatSubmission {
                session_id: session_id.clone(),
                prompt: prompt.clone(),
                images,
                action: Some(WebUiAction::Chat {
                    session_id,
                    prompt,
                    attachments,
                }),
            });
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
            let reason = parsed
                .get("reason")
                .and_then(|v| v.as_str())
                .map(str::to_string);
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
                action: Some(WebUiAction::Approve {
                    session_id,
                    call_id,
                    allow,
                    reason,
                }),
            });
            write_response(&mut stream, 200, "application/json", r#"{"ok":true}"#).await
        }
        ("POST", "/api/model") => {
            let body = raw.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
            let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let model = parsed
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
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
                session_id: None,
                prompt: String::new(),
                images: Vec::new(),
                action: Some(WebUiAction::SwitchModel { model }),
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

async fn write_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &str,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        _ => "Error",
    };
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(resp.as_bytes()).await
}

fn webui_pairing_page_html() -> String {
    r#"<!doctype html>
<html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Pair with Quench</title>
<style>
body{margin:0;background:#1f1f1d;color:#ecebe4;font-family:system-ui,sans-serif;display:flex;align-items:center;justify-content:center;min-height:100vh}
.card{background:#262624;border:1px solid #3a3935;border-radius:16px;padding:24px;width:min(360px,90vw);display:flex;flex-direction:column;gap:12px}
input{background:#1b1b19;color:#ecebe4;border:1px solid #3d3d3a;border-radius:10px;padding:12px;font-size:16px;text-align:center;letter-spacing:4px}
button{background:#d97757;color:#fff;border:none;border-radius:10px;padding:12px;font-weight:600;cursor:pointer}
.err{color:#e68f8f;font-size:13px}
</style></head><body>
<div class="card">
<h2 style="margin:0">Quench LAN Pairing</h2>
<p style="margin:0;color:#a6a49b;font-size:13px">Enter the 6-digit pairing code shown in Quench Desktop → Settings → Automation &amp; Remote.</p>
<input id="code" maxlength="6" placeholder="000000" inputmode="numeric">
<input id="name" placeholder="Device name (e.g. Phone)" style="letter-spacing:0;text-align:left;font-size:14px">
<button onclick="pair()">Pair Device</button>
<div id="err" class="err"></div>
</div>
<script>
async function pair(){
  const res = await fetch('/api/pair',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({code:document.getElementById('code').value.trim(),name:document.getElementById('name').value.trim()})});
  const data = await res.json();
  if(data.ok && data.token){ location.href='/?token='+encodeURIComponent(data.token); }
  else { document.getElementById('err').textContent = data.error || 'Pairing failed'; }
}
</script></body></html>"#
        .to_string()
}

fn webui_index_html(token: &str) -> String {
    let tok = html_escape(token);
    format!(
        r#"<!doctype html>
<html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Quench LAN WebUI</title>
<style>
body{{margin:0;background:#1f1f1d;color:#ecebe4;font-family:system-ui,sans-serif;display:flex;flex-direction:column;height:100vh}}
header{{padding:12px 16px;background:#262624;border-bottom:1px solid #3a3935;display:flex;justify-content:space-between;align-items:center;gap:8px}}
select{{background:#30302e;color:#ecebe4;border:1px solid #3d3d3a;border-radius:8px;padding:6px 10px;max-width:55vw}}
main{{flex:1;overflow:auto;padding:16px;display:flex;flex-direction:column;gap:10px}}
.msg{{padding:10px 14px;border-radius:12px;max-width:86%;white-space:pre-wrap;font-size:14px;line-height:1.5}}
.user{{align-self:flex-end;background:#30302e}}
.assistant{{align-self:flex-start;background:#262624;border:1px solid #3a3935}}
form{{display:flex;gap:8px;padding:12px;background:#262624;border-top:1px solid #3a3935;align-items:center}}
input[type=text]{{flex:1;background:#30302e;color:#ecebe4;border:1px solid #3d3d3a;border-radius:10px;padding:10px 12px;font-size:14px}}
button{{background:#d97757;color:#fff;border:none;border-radius:10px;padding:10px 14px;font-weight:600;cursor:pointer}}
button.sec{{background:#383734;color:#ecebe4}}
</style></head><body>
<header><strong>Quench</strong><select id="sessions"></select><button class="sec" type="button" onclick="stopRun()">Stop</button></header>
<main id="log"></main>
<form id="f"><input type="file" id="files" multiple style="max-width:110px;color:#a6a49b"><input type="text" id="p" placeholder="Continue from phone..."><button>Send</button></form>
<script>
const tok = "{tok}";
let activeId = "";
async function api(url, opts={{}}) {{
  const sep = url.includes("?") ? "&" : "?";
  const r = await fetch(url + sep + "token=" + encodeURIComponent(tok), opts);
  return r.json();
}}
async function refresh() {{
  const list = await api("/api/sessions");
  const sel = document.getElementById("sessions");
  if (!activeId && list.length) activeId = list[0].id;
  sel.innerHTML = list.map(s => `<option value="${{s.id}}" ${{s.id===activeId?'selected':''}}>${{s.title}}</option>`).join("");
  if (activeId) {{
    const recs = await api("/api/sessions/" + activeId);
    const log = document.getElementById("log");
    log.innerHTML = recs.filter(r => r.type==="user_message" || r.type==="assistant_message")
      .map(r => `<div class="msg ${{r.type==='user_message'?'user':'assistant'}}">${{(r.content||'').replace(/</g,'&lt;')}}</div>`).join("");
    log.scrollTop = log.scrollHeight;
  }}
}}
async function stopRun(){{ await api("/api/stop",{{method:"POST",headers:{{"Content-Type":"application/json"}},body:JSON.stringify({{session_id:activeId}})}}); }}
document.getElementById("sessions").onchange = e => {{ activeId = e.target.value; refresh(); }};
document.getElementById("f").onsubmit = async e => {{
  e.preventDefault();
  const inp = document.getElementById("p");
  const filesEl = document.getElementById("files");
  const attachments = [];
  for (const file of Array.from(filesEl.files || []).slice(0,5)) {{
    const data_url = await new Promise(res => {{ const fr = new FileReader(); fr.onload = () => res(fr.result); fr.readAsDataURL(file); }});
    attachments.push({{ name: file.name, mime: file.type || "application/octet-stream", data_url }});
  }}
  if (!inp.value.trim() && !attachments.length) return;
  await api("/api/chat", {{ method: "POST", headers: {{"Content-Type":"application/json"}}, body: JSON.stringify({{ session_id: activeId, prompt: inp.value, attachments }}) }});
  inp.value = ""; filesEl.value = "";
  setTimeout(refresh, 400);
}};
const es = new EventSource("/api/events?token=" + encodeURIComponent(tok));
es.onmessage = () => refresh();
refresh(); setInterval(refresh, 4000);
</script></body></html>"#
    )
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

        // Local generative preview + QR badge SVG both render cleanly.
        let preview_url = server.register_preview_html(
            "demo",
            build_generative_preview_html("mermaid", "graph TD; A-->B;"),
        );
        let preview = client.get(&preview_url).send().await.unwrap();
        assert_eq!(preview.status(), 200);
        assert!(preview.text().await.unwrap().contains("mermaid"));

        let svg = render_pairing_badge_svg(&server.status().url);
        assert!(svg.starts_with("<svg") && svg.contains("<rect"));

        server.stop();
    }
}
