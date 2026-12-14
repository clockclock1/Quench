//! Lightweight pure-Rust LAN WebUI + Generative UI local preview HTTP server.
//!
//! Built directly on `tokio::net::TcpListener` with zero extra web framework dependencies:
//! - Token-authenticated LAN WebUI (`/`, `/api/sessions`, `/api/sessions/<id>`, `/api/chat`)
//! - Local sandboxed Generative UI & Mermaid preview host (`/preview/<id>`) consumed by the
//!   embedded WebView2 panel.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};

use crate::error::CoreError;
use crate::session::{SessionId, SessionStore};

/// Maximum HTTP request head+body read from one LAN WebUI connection.
const MAX_HTTP_REQUEST_BYTES: usize = 64 * 1024;

/// Prompt submitted from the LAN WebUI mobile/browser client.
#[derive(Debug, Clone)]
pub struct WebUiChatSubmission {
    /// Target session id, or `None` to target the active desktop session.
    pub session_id: Option<String>,
    /// Prompt text.
    pub prompt: String,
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
}

/// Live handle to the background LAN WebUI + local Generative UI preview HTTP server.
pub struct WebUiServer {
    addr: SocketAddr,
    token: String,
    previews: Arc<Mutex<HashMap<String, String>>>,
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
        let token = generate_pairing_token();
        let previews: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
        let (stop_tx, mut stop_rx) = oneshot::channel();

        let token_clone = token.clone();
        let previews_clone = previews.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { continue };
                        let store = store.clone();
                        let chat_tx = chat_tx.clone();
                        let token = token_clone.clone();
                        let previews = previews_clone.clone();
                        tokio::spawn(async move {
                            let _ = handle_connection(stream, store, chat_tx, &token, previews).await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            addr,
            token,
            previews,
            stop_tx: Some(stop_tx),
        })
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
        WebUiStatus {
            running: true,
            port: self.addr.port(),
            url: format!("http://{host}:{}/?token={}", self.addr.port(), self.token),
            token: self.token.clone(),
        }
    }

    /// Bound socket address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Pairing token.
    pub fn token(&self) -> &str {
        &self.token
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

/// Wraps a Mermaid diagram or raw HTML snippet in a clean self-contained HTML page for WebView2.
pub fn build_generative_preview_html(lang: &str, snippet: &str) -> String {
    if lang.eq_ignore_ascii_case("mermaid") {
        let escaped = html_escape(snippet);
        return format!(
            "<!doctype html><html><head><meta charset='utf-8'>\
             <style>body{{margin:0;padding:16px;background:#1b1b19;color:#ecebe4;font-family:system-ui,sans-serif;}}\
             .card{{background:#262624;border:1px solid #3a3935;border-radius:10px;padding:14px;overflow:auto;}}\
             pre.mermaid{{margin:0;white-space:pre-wrap;}}</style>\
             <script type='module'>import mermaid from 'https://cdn.jsdelivr.net/npm/mermaid@11/dist/mermaid.esm.min.mjs';\
             mermaid.initialize({{startOnLoad:true,theme:'dark'}});</script></head>\
             <body><div class='card'><pre class='mermaid'>{escaped}</pre></div></body></html>"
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

fn generate_pairing_token() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut h = Sha256::new();
    h.update(now.to_le_bytes());
    h.update(std::process::id().to_le_bytes());
    let digest = h.finalize();
    hex::encode(&digest[..12])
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

async fn handle_connection(
    mut stream: TcpStream,
    store: Arc<dyn SessionStore>,
    chat_tx: mpsc::UnboundedSender<WebUiChatSubmission>,
    expected_token: &str,
    previews: Arc<Mutex<HashMap<String, String>>>,
) -> std::io::Result<()> {
    let mut buf = vec![0u8; MAX_HTTP_REQUEST_BYTES];
    let n = stream.read(&mut buf).await?;
    if n == 0 {
        return Ok(());
    }
    let raw = String::from_utf8_lossy(&buf[..n]);
    let mut lines = raw.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let target = parts.next().unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));

    // Local Generative UI / Mermaid previews are localhost-only and token-free.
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
    if provided_token.as_deref() != Some(expected_token) {
        return write_response(
            &mut stream,
            401,
            "application/json",
            r#"{"error":"unauthorized: supply ?token=<pairing-token>"}"#,
        )
        .await;
    }

    match (method, path) {
        ("GET", "/") => {
            let html = webui_index_html(expected_token);
            write_response(&mut stream, 200, "text/html; charset=utf-8", &html).await
        }
        ("GET", "/api/sessions") => {
            let sessions = store.list_sessions().unwrap_or_default();
            let json = serde_json::to_string(&sessions).unwrap_or_else(|_| "[]".to_string());
            write_response(&mut stream, 200, "application/json", &json).await
        }
        ("GET", p) if p.starts_with("/api/sessions/") => {
            let id_str = p.trim_start_matches("/api/sessions/");
            let Ok(id) = SessionId::new(id_str) else {
                return write_response(
                    &mut stream,
                    400,
                    "application/json",
                    r#"{"error":"invalid session id"}"#,
                )
                .await;
            };
            let records = store.load_records(&id).unwrap_or_default();
            let json = serde_json::to_string(&records).unwrap_or_else(|_| "[]".to_string());
            write_response(&mut stream, 200, "application/json", &json).await
        }
        ("POST", "/api/chat") => {
            let body = raw
                .split_once("\r\n\r\n")
                .or_else(|| raw.split_once("\n\n"))
                .map(|(_, b)| b.trim())
                .unwrap_or_default();
            let parsed = serde_json::from_str::<serde_json::Value>(body).ok();
            let prompt = parsed
                .as_ref()
                .and_then(|v| v.get("prompt"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .trim()
                .to_string();
            let session_id = parsed
                .as_ref()
                .and_then(|v| v.get("session_id"))
                .and_then(|v| v.as_str())
                .map(str::to_string);
            if prompt.is_empty() {
                return write_response(
                    &mut stream,
                    400,
                    "application/json",
                    r#"{"error":"empty prompt"}"#,
                )
                .await;
            }
            let _ = chat_tx.send(WebUiChatSubmission { session_id, prompt });
            write_response(&mut stream, 202, "application/json", r#"{"ok":true}"#).await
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
        let (k, v) = pair.split_once('=')?;
        if k == key {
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
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        _ => "Error",
    };
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(resp.as_bytes()).await?;
    stream.flush().await
}

fn webui_index_html(token: &str) -> String {
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Quench LAN WebUI</title>
<style>
body{{margin:0;background:#181818;color:#ecebe4;font-family:system-ui,sans-serif;display:flex;flex-direction:column;height:100vh}}
header{{padding:12px 16px;border-bottom:1px solid #333;display:flex;justify-content:space-between;align-items:center}}
main{{flex:1;display:flex;overflow:hidden}}
aside{{width:240px;border-right:1px solid #333;overflow:auto;padding:8px}}
section{{flex:1;display:flex;flex-direction:column;padding:12px;gap:10px;overflow:hidden}}
#log{{flex:1;overflow:auto;display:flex;flex-direction:column;gap:8px}}
.item{{padding:8px 10px;border-radius:8px;background:#242422;cursor:pointer;margin-bottom:4px;font-size:13px}}
.msg{{padding:10px 12px;border-radius:10px;background:#262624;white-space:pre-wrap;font-size:14px}}
form{{display:flex;gap:8px}}
input{{flex:1;padding:10px;border-radius:8px;border:1px solid #444;background:#222;color:#fff}}
button{{padding:10px 16px;border-radius:8px;border:none;background:#d97757;color:#fff;cursor:pointer}}
</style></head><body>
<header><strong>Quench LAN WebUI</strong><span style="opacity:.6;font-size:12px">Paired</span></header>
<main><aside id="sessions"></aside><section><div id="log">Select a session or send a message below.</div>
<form id="f"><input id="p" placeholder="Send prompt to desktop Quench..." autocomplete="off"><button>Send</button></form></section></main>
<script>
const T={token:?};let active=null;
async function load(){{
  const r=await fetch('/api/sessions?token='+T);const list=await r.json();
  const el=document.getElementById('sessions');el.innerHTML='';
  for(const s of list){{const d=document.createElement('div');d.className='item';d.textContent=s.title;
  d.onclick=()=>openSess(s.id);el.appendChild(d);}}
  if(!active&&list.length)openSess(list[0].id);
}}
async function openSess(id){{
  active=id;const r=await fetch('/api/sessions/'+id+'?token='+T);const recs=await r.json();
  const log=document.getElementById('log');log.innerHTML='';
  for(const x of recs){{if(x.type==='user_message'||x.type==='assistant_message'){{
    const d=document.createElement('div');d.className='msg';d.textContent=(x.type==='user_message'?'You: ':'Quench: ')+(x.content||'');
    log.appendChild(d);}}}}
}}
document.getElementById('f').onsubmit=async e=>{{e.preventDefault();const p=document.getElementById('p');
  if(!p.value.trim())return;await fetch('/api/chat?token='+T,{{method:'POST',headers:{{'Content-Type':'application/json'}},body:JSON.stringify({{session_id:active,prompt:p.value}})}});
  p.value='';setTimeout(()=>active&&openSess(active),1000);}};
load();setInterval(()=>active&&openSess(active),4000);
</script></body></html>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::FileSessionStore;

    #[tokio::test]
    async fn webui_serves_authenticated_sessions_and_rejects_unauthenticated() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(FileSessionStore::open(dir.path()).unwrap());
        let (tx, _rx) = mpsc::unbounded_channel();
        let server = WebUiServer::start("127.0.0.1:0", store, tx).await.unwrap();
        let port = server.addr().port();
        let token = server.token().to_string();

        let client = reqwest::Client::new();
        let unauth = client
            .get(format!("http://127.0.0.1:{port}/api/sessions"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), 401);

        let authed = client
            .get(format!(
                "http://127.0.0.1:{port}/api/sessions?token={token}"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(authed.status(), 200);
        assert_eq!(authed.text().await.unwrap(), "[]");

        let preview_url = server.register_preview_html(
            "demo",
            build_generative_preview_html("html", "<h1>Hello</h1>"),
        );
        let preview = client.get(preview_url).send().await.unwrap();
        assert_eq!(preview.status(), 200);
        assert!(preview.text().await.unwrap().contains("<h1>Hello</h1>"));

        server.stop();
    }
}
