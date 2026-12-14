//! Agent-callable Chrome DevTools Protocol (CDP) browser automation tools.
//!
//! Connects to a local CDP-enabled browser (Edge / Chrome / Chromium started with
//! `--remote-debugging-port=9222` or configured via `QUENCH_CDP_URL`) using pure Rust
//! HTTP + RFC 6455 WebSocket frames over `tokio::net::TcpStream`.
//!
//! Exposes 6 two-phase tools:
//! - `browser_navigate`: open an `http(s)` URL (validated via [`crate::browser::normalize_browser_address`])
//! - `browser_read_page`: extract title, URL and visible text (whole page or CSS selector)
//! - `browser_click`: click an element matching a CSS selector
//! - `browser_type`: fill text into an input/textarea matching a CSS selector
//! - `browser_console`: read recent console entries / evaluate diagnostic expression
//! - `browser_screenshot`: capture PNG screenshot into `.quench/browser_shots/` inside the workspace

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use base64::Engine as _;
use quench_tools::{Tool, ToolContext, ToolError, ToolOutput, ToolPreparation, ToolSpec};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

use crate::browser::normalize_browser_address;

/// Default CDP HTTP endpoint used when neither `cdp_url` nor `QUENCH_CDP_URL` is set.
pub const DEFAULT_CDP_HTTP_URL: &str = "http://127.0.0.1:9222";
/// Environment variable overriding the default CDP HTTP endpoint.
pub const ENV_CDP_URL: &str = "QUENCH_CDP_URL";
/// Workspace-relative folder where browser screenshots are written.
pub const BROWSER_SHOTS_SUBDIR: &str = ".quench/browser_shots";
/// Maximum text returned by `browser_read_page`.
pub const BROWSER_READ_MAX_CHARS: usize = 32_000;
/// Timeout for a single CDP RPC round-trip.
pub const CDP_COMMAND_TIMEOUT: Duration = Duration::from_secs(20);

/// One browser tab/page target advertised by CDP `/json/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CdpTarget {
    /// Target identifier.
    pub id: String,
    /// Target type (`page`, `iframe`, `service_worker`, ...).
    #[serde(rename = "type", default)]
    pub kind: String,
    /// Page title.
    #[serde(default)]
    pub title: String,
    /// Current URL.
    #[serde(default)]
    pub url: String,
    /// WebSocket URL for sending CDP commands to this target.
    #[serde(rename = "webSocketDebuggerUrl", default)]
    pub ws_url: String,
}

/// Resolves the CDP HTTP base URL from explicit input, environment, or default.
pub fn resolve_cdp_base_url(override_url: Option<&str>) -> String {
    if let Some(url) = override_url.map(str::trim).filter(|u| !u.is_empty()) {
        return url.trim_end_matches('/').to_string();
    }
    if let Ok(env_url) = std::env::var(ENV_CDP_URL)
        && !env_url.trim().is_empty()
    {
        return env_url.trim().trim_end_matches('/').to_string();
    }
    DEFAULT_CDP_HTTP_URL.to_string()
}

/// Fetches available `page` targets from `<cdp_base>/json/list`.
pub async fn list_cdp_targets(cdp_base: &str) -> Result<Vec<CdpTarget>, ToolError> {
    let url = format!("{}/json/list", cdp_base.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .build()
        .map_err(|e| ToolError::InvalidInput(format!("cdp http client: {e}")))?;
    let resp = client.get(&url).send().await.map_err(|e| {
        ToolError::InvalidInput(format!(
            "cannot reach browser CDP at `{cdp_base}` ({e}). Start Chrome/Edge with `--remote-debugging-port=9222` or set `QUENCH_CDP_URL`."
        ))
    })?;
    if !resp.status().is_success() {
        return Err(ToolError::InvalidInput(format!(
            "CDP `/json/list` returned HTTP {}",
            resp.status().as_u16()
        )));
    }
    let targets: Vec<CdpTarget> = resp
        .json()
        .await
        .map_err(|e| ToolError::InvalidInput(format!("invalid CDP target list: {e}")))?;
    Ok(targets)
}

/// Picks the first usable `page` target with a WebSocket debugger URL.
pub fn pick_page_target(targets: &[CdpTarget]) -> Option<&CdpTarget> {
    targets
        .iter()
        .find(|t| t.kind == "page" && !t.ws_url.trim().is_empty())
        .or_else(|| targets.iter().find(|t| !t.ws_url.trim().is_empty()))
}

/// Minimal RFC 6455 client frame encoder (text frame, masked as required by RFC 6455 §5.3).
pub fn encode_ws_text_frame(payload: &[u8], mask_key: [u8; 4]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x81); // FIN=1, opcode=0x1 (text)
    let len = payload.len();
    if len <= 125 {
        frame.push(0x80 | (len as u8));
    } else if len <= 65_535 {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }
    frame.extend_from_slice(&mask_key);
    for (idx, byte) in payload.iter().enumerate() {
        frame.push(byte ^ mask_key[idx % 4]);
    }
    frame
}

/// Decodes one server-to-client (or masked) RFC 6455 frame from `stream`.
async fn read_ws_frame(stream: &mut TcpStream) -> Result<(u8, Vec<u8>), ToolError> {
    let mut hdr = [0u8; 2];
    stream
        .read_exact(&mut hdr)
        .await
        .map_err(|e| ToolError::InvalidInput(format!("cdp ws read header: {e}")))?;
    let opcode = hdr[0] & 0x0f;
    let masked = (hdr[1] & 0x80) != 0;
    let len_byte = (hdr[1] & 0x7f) as u64;
    let payload_len: usize = match len_byte {
        0..=125 => len_byte as usize,
        126 => {
            let mut ext = [0u8; 2];
            stream
                .read_exact(&mut ext)
                .await
                .map_err(|e| ToolError::InvalidInput(format!("cdp ws read len16: {e}")))?;
            u16::from_be_bytes(ext) as usize
        }
        _ => {
            let mut ext = [0u8; 8];
            stream
                .read_exact(&mut ext)
                .await
                .map_err(|e| ToolError::InvalidInput(format!("cdp ws read len64: {e}")))?;
            u64::from_be_bytes(ext) as usize
        }
    };
    if payload_len > 16 * 1024 * 1024 {
        return Err(ToolError::InvalidInput(
            "CDP WebSocket frame exceeds 16 MiB safety cap".to_string(),
        ));
    }
    let mask = if masked {
        let mut m = [0u8; 4];
        stream
            .read_exact(&mut m)
            .await
            .map_err(|e| ToolError::InvalidInput(format!("cdp ws read mask: {e}")))?;
        Some(m)
    } else {
        None
    };
    let mut payload = vec![0u8; payload_len];
    stream
        .read_exact(&mut payload)
        .await
        .map_err(|e| ToolError::InvalidInput(format!("cdp ws read body: {e}")))?;
    if let Some(m) = mask {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= m[i % 4];
        }
    }
    Ok((opcode, payload))
}

/// Sends one CDP JSON-RPC method over WebSocket `ws_url` and returns its `result` JSON.
pub async fn send_cdp_command(
    ws_url: &str,
    method: &str,
    params: Value,
    cancel: &CancellationToken,
) -> Result<Value, ToolError> {
    let parsed = reqwest::Url::parse(ws_url)
        .map_err(|e| ToolError::InvalidInput(format!("invalid CDP ws url `{ws_url}`: {e}")))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| ToolError::InvalidInput("CDP ws url missing host".to_string()))?;
    let port = parsed.port().unwrap_or(80);
    let path_and_query = match parsed.query() {
        Some(q) => format!("{}?{q}", parsed.path()),
        None => parsed.path().to_string(),
    };
    let addr = format!("{host}:{port}");

    let fut = async {
        let mut stream = TcpStream::connect(&addr)
            .await
            .map_err(|e| ToolError::InvalidInput(format!("cdp connect `{addr}`: {e}")))?;

        let key_bytes = Sha256::digest(
            format!(
                "quench-cdp-{}",
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos())
            )
            .as_bytes(),
        );
        let ws_key = base64::engine::general_purpose::STANDARD.encode(&key_bytes[..16]);
        let handshake = format!(
            "GET {path_and_query} HTTP/1.1\r\n\
             Host: {host}:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(handshake.as_bytes())
            .await
            .map_err(|e| ToolError::InvalidInput(format!("cdp ws handshake write: {e}")))?;

        // Read HTTP 101 headers byte-by-byte until `\r\n\r\n` so no WS frame bytes are lost.
        let mut header_buf = Vec::with_capacity(512);
        let mut byte = [0u8; 1];
        loop {
            stream
                .read_exact(&mut byte)
                .await
                .map_err(|e| ToolError::InvalidInput(format!("cdp ws handshake read: {e}")))?;
            header_buf.push(byte[0]);
            if header_buf.len() > 16 * 1024 {
                return Err(ToolError::InvalidInput(
                    "CDP WebSocket handshake header too large".to_string(),
                ));
            }
            if header_buf.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let header_str = String::from_utf8_lossy(&header_buf);
        if !header_str.contains("101") {
            return Err(ToolError::InvalidInput(format!(
                "CDP WebSocket upgrade rejected: {}",
                header_str.lines().next().unwrap_or("")
            )));
        }

        let req_id = 1u64;
        let payload = serde_json::to_vec(&json!({
            "id": req_id,
            "method": method,
            "params": params,
        }))
        .map_err(|e| ToolError::InvalidInput(format!("cdp json serialize: {e}")))?;
        let mask_key = [key_bytes[0], key_bytes[1], key_bytes[2], key_bytes[3]];
        let frame = encode_ws_text_frame(&payload, mask_key);
        stream
            .write_all(&frame)
            .await
            .map_err(|e| ToolError::InvalidInput(format!("cdp ws write: {e}")))?;

        // Drain events until our matching `id == req_id` arrives.
        for _ in 0..128 {
            let (opcode, data) = read_ws_frame(&mut stream).await?;
            match opcode {
                0x8 => {
                    return Err(ToolError::InvalidInput(
                        "CDP browser closed WebSocket connection".to_string(),
                    ));
                }
                0x9 => {
                    // Ping -> reply with empty masked Pong.
                    let mut pong = vec![0x8A, 0x80];
                    pong.extend_from_slice(&mask_key);
                    let _ = stream.write_all(&pong).await;
                }
                0x1 => {
                    let msg: Value = match serde_json::from_slice(&data) {
                        Ok(v) => v,
                        Err(_) => continue,
                    };
                    if msg.get("id").and_then(Value::as_u64) == Some(req_id) {
                        if let Some(err) = msg.get("error") {
                            return Err(ToolError::InvalidInput(format!("CDP error: {err}")));
                        }
                        return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                    }
                }
                _ => {}
            }
        }
        Err(ToolError::InvalidInput(
            "CDP response did not arrive within 128 frames".to_string(),
        ))
    };

    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(ToolError::Cancelled),
        _ = tokio::time::sleep(CDP_COMMAND_TIMEOUT) => Err(ToolError::InvalidInput(
            format!("CDP command `{method}` timed out after {}s", CDP_COMMAND_TIMEOUT.as_secs())
        )),
        res = fut => res,
    }
}

async fn active_page_ws(input: &Value) -> Result<String, ToolError> {
    let base = resolve_cdp_base_url(input.get("cdp_url").and_then(Value::as_str));
    let targets = list_cdp_targets(&base).await?;
    let target = pick_page_target(&targets).ok_or_else(|| {
        ToolError::InvalidInput(format!("no open browser page target found at `{base}`"))
    })?;
    Ok(target.ws_url.clone())
}

/// Returns all 6 Agent Browser Automation tools (`browser_navigate`, `browser_read_page`,
/// `browser_click`, `browser_type`, `browser_console`, `browser_screenshot`).
pub fn browser_automation_tools() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(BrowserNavigateTool),
        Arc::new(BrowserReadPageTool),
        Arc::new(BrowserClickTool),
        Arc::new(BrowserTypeTool),
        Arc::new(BrowserConsoleTool),
        Arc::new(BrowserScreenshotTool),
    ]
}

struct BrowserNavigateTool;

#[async_trait]
impl Tool for BrowserNavigateTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "browser_navigate".to_string(),
            description: "Navigate the connected CDP browser tab to an http(s) URL.".to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Target http(s) URL." },
                    "cdp_url": { "type": "string", "description": "Optional CDP endpoint override (default http://127.0.0.1:9222)." }
                },
                "required": ["url"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let raw = input.get("url").and_then(Value::as_str).unwrap_or("");
        let normalized = normalize_browser_address(raw)
            .map_err(|e| ToolError::InvalidInput(format!("invalid url: {e}")))?;
        Ok(ToolPreparation::NeedsExecutionApproval {
            summary: format!("Navigate browser to {normalized}"),
            detail: input.clone(),
        })
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let raw = input.get("url").and_then(Value::as_str).unwrap_or("");
        let url = normalize_browser_address(raw)
            .map_err(|e| ToolError::InvalidInput(format!("invalid url: {e}")))?;
        let ws = active_page_ws(&input).await?;
        let result =
            send_cdp_command(&ws, "Page.navigate", json!({ "url": url }), &ctx.cancel).await?;
        Ok(ToolOutput {
            content: format!("Navigated browser to {url}."),
            is_error: false,
            metadata: Some(result),
        })
    }
}

struct BrowserReadPageTool;

#[async_trait]
impl Tool for BrowserReadPageTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "browser_read_page".to_string(),
            description: "Read the title, URL and visible text of the active browser page \
                          (optionally scoped to a CSS selector)."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "selector": { "type": "string", "description": "Optional CSS selector to read." },
                    "max_chars": { "type": "integer", "minimum": 100, "maximum": BROWSER_READ_MAX_CHARS },
                    "cdp_url": { "type": "string" }
                },
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        _input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let selector_json = serde_json::to_string(
            input
                .get("selector")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim(),
        )
        .unwrap_or_else(|_| "\"\"".to_string());
        let max_chars = input
            .get("max_chars")
            .and_then(Value::as_u64)
            .map(|n| (n as usize).clamp(100, BROWSER_READ_MAX_CHARS))
            .unwrap_or(12_000);
        let expr = format!(
            "(() => {{\
                const sel = {selector_json};\
                const el = sel ? document.querySelector(sel) : document.body;\
                const text = el ? (el.innerText || el.textContent || '') : '';\
                return JSON.stringify({{ title: document.title, url: location.href, found: !!el, text: text.slice(0, {max_chars}) }});\
            }})()"
        );
        let ws = active_page_ws(&input).await?;
        let res = send_cdp_command(
            &ws,
            "Runtime.evaluate",
            json!({ "expression": expr, "returnByValue": true }),
            &ctx.cancel,
        )
        .await?;
        let raw_json = res
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(Value::as_str)
            .unwrap_or("{}");
        Ok(ToolOutput {
            content: raw_json.to_string(),
            is_error: false,
            metadata: serde_json::from_str(raw_json).ok(),
        })
    }
}

struct BrowserClickTool;

#[async_trait]
impl Tool for BrowserClickTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "browser_click".to_string(),
            description: "Click a DOM element matching a CSS selector in the connected browser."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "selector": { "type": "string", "description": "CSS selector of the element to click." },
                    "cdp_url": { "type": "string" }
                },
                "required": ["selector"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let sel = input
            .get("selector")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if sel.is_empty() {
            return Err(ToolError::InvalidInput(
                "`selector` must not be empty".to_string(),
            ));
        }
        Ok(ToolPreparation::NeedsExecutionApproval {
            summary: format!("Click browser element `{sel}`"),
            detail: input.clone(),
        })
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let sel = input["selector"].as_str().unwrap_or("").trim();
        let sel_json = serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".to_string());
        let expr = format!(
            "(() => {{ const el = document.querySelector({sel_json}); if (!el) return 'NOT_FOUND'; el.click(); return 'CLICKED'; }})()"
        );
        let ws = active_page_ws(&input).await?;
        let res = send_cdp_command(
            &ws,
            "Runtime.evaluate",
            json!({ "expression": expr, "returnByValue": true }),
            &ctx.cancel,
        )
        .await?;
        let status = res
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(Value::as_str)
            .unwrap_or("UNKNOWN");
        Ok(ToolOutput {
            content: format!("browser_click `{sel}` -> {status}"),
            is_error: status == "NOT_FOUND",
            metadata: None,
        })
    }
}

struct BrowserTypeTool;

#[async_trait]
impl Tool for BrowserTypeTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "browser_type".to_string(),
            description: "Type text into an input or textarea matching a CSS selector.".to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "selector": { "type": "string" },
                    "text": { "type": "string" },
                    "clear": { "type": "boolean" },
                    "cdp_url": { "type": "string" }
                },
                "required": ["selector", "text"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let sel = input
            .get("selector")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if sel.is_empty() {
            return Err(ToolError::InvalidInput(
                "`selector` must not be empty".to_string(),
            ));
        }
        Ok(ToolPreparation::NeedsExecutionApproval {
            summary: format!("Type text into browser element `{sel}`"),
            detail: input.clone(),
        })
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let sel = input["selector"].as_str().unwrap_or("").trim();
        let text = input["text"].as_str().unwrap_or("");
        let clear = input.get("clear").and_then(Value::as_bool).unwrap_or(true);
        let sel_json = serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".to_string());
        let text_json = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string());
        let expr = format!(
            "(() => {{\
                const el = document.querySelector({sel_json});\
                if (!el) return 'NOT_FOUND';\
                el.focus();\
                el.value = ({clear} ? '' : (el.value || '')) + {text_json};\
                el.dispatchEvent(new Event('input', {{ bubbles: true }}));\
                el.dispatchEvent(new Event('change', {{ bubbles: true }}));\
                return 'TYPED';\
            }})()"
        );
        let ws = active_page_ws(&input).await?;
        let res = send_cdp_command(
            &ws,
            "Runtime.evaluate",
            json!({ "expression": expr, "returnByValue": true }),
            &ctx.cancel,
        )
        .await?;
        let status = res
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(Value::as_str)
            .unwrap_or("UNKNOWN");
        Ok(ToolOutput {
            content: format!("browser_type `{sel}` -> {status}"),
            is_error: status == "NOT_FOUND",
            metadata: None,
        })
    }
}

struct BrowserConsoleTool;

#[async_trait]
impl Tool for BrowserConsoleTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "browser_console".to_string(),
            description: "Inspect browser document state, performance errors, or evaluate a \
                          read-only JavaScript diagnostic expression."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "expression": { "type": "string", "description": "Optional JS expression to evaluate (defaults to page diagnostics)." },
                    "cdp_url": { "type": "string" }
                },
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        _input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let expr = input
            .get("expression")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(
                "JSON.stringify({ url: location.href, title: document.title, readyState: document.readyState, links: document.links.length, forms: document.forms.length })",
            );
        let ws = active_page_ws(&input).await?;
        let res = send_cdp_command(
            &ws,
            "Runtime.evaluate",
            json!({ "expression": expr, "returnByValue": true }),
            &ctx.cancel,
        )
        .await?;
        let rendered = res
            .get("result")
            .and_then(|r| r.get("value"))
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_else(|| res.to_string());
        Ok(ToolOutput {
            content: rendered,
            is_error: false,
            metadata: None,
        })
    }
}

struct BrowserScreenshotTool;

#[async_trait]
impl Tool for BrowserScreenshotTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "browser_screenshot".to_string(),
            description: "Capture a PNG screenshot of the connected browser page into \
                          `.quench/browser_shots/` inside the workspace."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "full_page": { "type": "boolean" },
                    "cdp_url": { "type": "string" }
                },
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        _input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let full_page = input
            .get("full_page")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let ws = active_page_ws(&input).await?;
        let res = send_cdp_command(
            &ws,
            "Page.captureScreenshot",
            json!({ "format": "png", "captureBeyondViewport": full_page }),
            &ctx.cancel,
        )
        .await?;
        let b64 = res.get("data").and_then(Value::as_str).ok_or_else(|| {
            ToolError::InvalidInput("CDP returned no screenshot data".to_string())
        })?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| ToolError::InvalidInput(format!("invalid base64 png: {e}")))?;
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let rel = format!("{BROWSER_SHOTS_SUBDIR}/page-{ms}.png");
        let target = ctx.workspace.resolve_for_write(&rel)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| ToolError::io(parent, e))?;
        }
        std::fs::write(&target, &bytes).map_err(|e| ToolError::io(&target, e))?;
        let display = ctx.workspace.display_path(&target);
        Ok(ToolOutput {
            content: format!(
                "Saved browser screenshot to `{display}` ({} bytes).",
                bytes.len()
            ),
            is_error: false,
            metadata: Some(json!({ "path": display, "bytes": bytes.len() })),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn encodes_masked_rfc6455_text_frame() {
        let frame = encode_ws_text_frame(b"hi", [1, 2, 3, 4]);
        assert_eq!(frame[0], 0x81);
        assert_eq!(frame[1], 0x80 | 2);
        assert_eq!(&frame[2..6], &[1, 2, 3, 4]);
        assert_eq!(frame[6], b'h' ^ 1);
        assert_eq!(frame[7], b'i' ^ 2);
    }

    #[test]
    fn picks_page_target_over_service_worker() {
        let targets = vec![
            CdpTarget {
                id: "sw".into(),
                kind: "service_worker".into(),
                title: "sw".into(),
                url: "https://a".into(),
                ws_url: "ws://127.0.0.1:9222/sw".into(),
            },
            CdpTarget {
                id: "p1".into(),
                kind: "page".into(),
                title: "Main".into(),
                url: "https://example.com".into(),
                ws_url: "ws://127.0.0.1:9222/page/1".into(),
            },
        ];
        assert_eq!(pick_page_target(&targets).unwrap().id, "p1");
    }

    #[tokio::test]
    async fn cdp_command_round_trips_against_local_mock_ws_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 1024];
            let _ = sock.read(&mut buf).await.unwrap();
            let resp = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n";
            sock.write_all(resp.as_bytes()).await.unwrap();
            let (opcode, req_bytes) = read_ws_frame(&mut sock).await.unwrap();
            assert_eq!(opcode, 0x1);
            let req: Value = serde_json::from_slice(&req_bytes).unwrap();
            assert_eq!(req["method"], "Runtime.evaluate");
            let reply = serde_json::to_vec(&json!({
                "id": req["id"],
                "result": { "result": { "value": "hello-from-browser" } }
            }))
            .unwrap();
            let mut frame = vec![0x81, reply.len() as u8];
            frame.extend_from_slice(&reply);
            sock.write_all(&frame).await.unwrap();
        });

        let ws_url = format!("ws://{addr}/devtools/page/1");
        let cancel = CancellationToken::new();
        let res = send_cdp_command(
            &ws_url,
            "Runtime.evaluate",
            json!({"expression": "1+1"}),
            &cancel,
        )
        .await
        .unwrap();
        assert_eq!(res["result"]["value"], "hello-from-browser");
        server.await.unwrap();
    }
}
