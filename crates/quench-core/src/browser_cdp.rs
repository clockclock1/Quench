//! Agent-callable Chrome DevTools Protocol (CDP) browser automation tools.
//!
//! Desktop Agent tools use the app-owned WebView2 through an in-process request channel.
//! An operator can instead opt in to one local, dedicated external CDP page with
//! `QUENCH_CDP_URL`. Tool arguments cannot select an endpoint or execute arbitrary JavaScript.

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
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::browser::normalize_browser_address;

/// Explicit operator opt-in to a dedicated loopback CDP endpoint.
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

/// Request for the app-owned browser, not exposed to instrumented pages or to tool callers.
pub struct BrowserCdpRequest {
    /// Fixed CDP method selected by the tool implementation.
    pub method: &'static str,
    /// Parameters constructed by the tool implementation.
    pub params: Value,
    /// Native host response, or a user-readable failure.
    pub reply: oneshot::Sender<Result<Value, String>>,
}

#[derive(Clone)]
enum BrowserBackend {
    Embedded(mpsc::UnboundedSender<BrowserCdpRequest>),
    External(String),
}

impl BrowserBackend {
    async fn command(
        &self,
        method: &'static str,
        params: Value,
        cancel: &CancellationToken,
    ) -> Result<Value, ToolError> {
        match self {
            Self::Embedded(requests) => {
                if cancel.is_cancelled() {
                    return Err(ToolError::Cancelled);
                }
                let (reply, response) = oneshot::channel();
                requests
                    .send(BrowserCdpRequest {
                        method,
                        params,
                        reply,
                    })
                    .map_err(|_| ToolError::InvalidInput("Quench Browser is unavailable".into()))?;
                // Native navigation includes browser startup and the main document load.
                let timeout = if method == "Page.navigate" {
                    Duration::from_secs(60)
                } else {
                    CDP_COMMAND_TIMEOUT
                };
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err(ToolError::Cancelled),
                    _ = tokio::time::sleep(timeout) => Err(ToolError::InvalidInput(
                        format!("Quench Browser `{method}` timed out after {}s", timeout.as_secs()),
                    )),
                    result = response => result
                        .map_err(|_| ToolError::InvalidInput("Quench Browser closed before replying".into()))?
                        .map_err(ToolError::InvalidInput),
                }
            }
            Self::External(configured) => {
                let ws = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(ToolError::Cancelled),
                    result = active_page_ws(configured) => result?,
                };
                send_cdp_command(&ws, method, params, cancel).await
            }
        }
    }

    async fn evaluate(
        &self,
        expression: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, ToolError> {
        self.evaluate_inner(expression, None, None, false, cancel)
            .await
    }

    async fn evaluate_inner(
        &self,
        expression: &str,
        link: Option<(&str, &str)>,
        expected_tab: Option<u64>,
        await_promise: bool,
        cancel: &CancellationToken,
    ) -> Result<Value, ToolError> {
        let mut params =
            json!({"expression": expression, "returnByValue": true, "awaitPromise": await_promise});
        // This private hint is interpreted only by the embedded host. The
        // model cannot choose a protocol method or provide either history URL.
        if let (Self::Embedded(_), Some((from, to))) = (self, link) {
            params["linkHistory"] = json!({"from": from, "to": to});
        }
        if let (Self::Embedded(_), Some(tab)) = (self, expected_tab) {
            params["quenchExpectedTab"] = json!(tab);
        }
        let reply = self.command("Runtime.evaluate", params, cancel).await?;
        if reply.get("exceptionDetails").is_some() {
            return Err(ToolError::InvalidInput(
                "Browser operation failed, possibly because the selector is invalid or the page changed"
                    .into(),
            ));
        }
        reply
            .get("result")
            .and_then(|result| result.get("value"))
            .cloned()
            .ok_or_else(|| ToolError::InvalidInput("Browser returned no value".into()))
    }
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::InvalidInput(message.into())
}

fn loopback_host(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

fn external_cdp_url(configured: &str) -> Result<reqwest::Url, ToolError> {
    let parsed = reqwest::Url::parse(configured)
        .map_err(|_| invalid("QUENCH_CDP_URL must be an http:// loopback host and port"))?;
    if parsed.scheme() != "http"
        || !loopback_host(&parsed)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(invalid(
            "QUENCH_CDP_URL must be an http:// loopback host and port",
        ));
    }
    Ok(parsed)
}

/// Fetches available `page` targets from `<cdp_base>/json/list`.
pub async fn list_cdp_targets(cdp_base: &str) -> Result<Vec<CdpTarget>, ToolError> {
    let url = format!("{}/json/list", cdp_base.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| ToolError::InvalidInput(format!("cdp http client: {e}")))?;
    let resp = client.get(&url).send().await.map_err(|e| {
        ToolError::InvalidInput(format!(
            "cannot reach browser CDP at `{cdp_base}` ({e}). Check the explicitly configured dedicated CDP browser."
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

/// Returns a usable CDP page only when exactly one page is available.
pub fn pick_page_target(targets: &[CdpTarget]) -> Option<&CdpTarget> {
    let mut pages = targets
        .iter()
        .filter(|target| target.kind == "page" && !target.ws_url.trim().is_empty());
    let page = pages.next()?;
    pages.next().is_none().then_some(page)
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
    let socket_host = host.trim_matches(['[', ']']);

    let fut = async {
        let mut stream = TcpStream::connect((socket_host, port))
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

async fn active_page_ws(configured: &str) -> Result<String, ToolError> {
    let base = external_cdp_url(configured)?;
    let targets = list_cdp_targets(base.as_str()).await?;
    let target = pick_page_target(&targets).ok_or_else(|| {
        invalid("The explicit external CDP browser must have exactly one debuggable page")
    })?;
    let ws = reqwest::Url::parse(&target.ws_url)
        .map_err(|_| invalid("External CDP returned an invalid WebSocket URL"))?;
    if ws.scheme() != "ws"
        || ws.host_str() != base.host_str()
        || ws.port_or_known_default() != base.port_or_known_default()
        || !ws.username().is_empty()
        || ws.password().is_some()
        || ws.fragment().is_some()
    {
        return Err(invalid(
            "External CDP advertised a WebSocket outside the configured endpoint",
        ));
    }
    Ok(ws.to_string())
}

/// Creates the six native browser tools. The app-owned browser is the default;
/// only the desktop process operator can opt in to the alternate endpoint.
pub fn browser_automation_tools(
    requests: mpsc::UnboundedSender<BrowserCdpRequest>,
) -> Vec<Arc<dyn Tool>> {
    let configured = std::env::var(ENV_CDP_URL).ok();
    tools_for(configured_browser_backend(requests, configured.as_deref()))
}

fn configured_browser_backend(
    requests: mpsc::UnboundedSender<BrowserCdpRequest>,
    configured: Option<&str>,
) -> BrowserBackend {
    configured
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map_or(BrowserBackend::Embedded(requests), |url| {
            BrowserBackend::External(url.to_owned())
        })
}

fn tools_for(backend: BrowserBackend) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(BrowserNavigateTool(backend.clone())),
        Arc::new(BrowserReadPageTool(backend.clone())),
        Arc::new(BrowserClickTool(backend.clone())),
        Arc::new(BrowserTypeTool(backend.clone())),
        Arc::new(BrowserConsoleTool(backend.clone())),
        Arc::new(BrowserScreenshotTool(backend)),
    ]
}

fn validate_browser_input(input: &Value) -> Result<(), ToolError> {
    if input.get("cdp_url").is_some() {
        return Err(invalid(
            "Browser endpoint selection is an operator setting, not a tool argument",
        ));
    }
    if input.get("expression").is_some() {
        return Err(invalid(
            "Browser diagnostics do not accept JavaScript expressions",
        ));
    }
    Ok(())
}

fn navigation_url(
    input: &Value,
    workspace: &quench_tools::WorkspaceRoot,
) -> Result<String, ToolError> {
    validate_browser_input(input)?;
    let raw = input.get("url").and_then(Value::as_str).unwrap_or("");
    let normalized = normalize_browser_address(raw)
        .map_err(|error| invalid(format!("Invalid browser URL: {error}")))?;
    let parsed = reqwest::Url::parse(&normalized).map_err(|_| invalid("Invalid browser URL"))?;
    match parsed.scheme() {
        "http" | "https" => {
            if !parsed.has_host() || !parsed.username().is_empty() || parsed.password().is_some() {
                return Err(invalid(
                    "Use an http(s) browser URL without embedded credentials",
                ));
            }
            Ok(parsed.to_string())
        }
        "file" => {
            if !crate::browser::is_safe_local_file_url(parsed.as_str()) {
                return Err(invalid("Use a local file:/// URL inside the workspace"));
            }
            let file_path = parsed
                .to_file_path()
                .map_err(|()| invalid("Invalid local file:/// URL"))?;
            let resolved = workspace.resolve_existing(&file_path)?;
            if !resolved.is_file() {
                return Err(invalid("Local file:/// target must be an existing file"));
            }
            let url = crate::browser::path_to_file_url(&resolved)
                .ok_or_else(|| invalid("Could not format local file:/// URL"))?;
            let mut url = reqwest::Url::parse(&url)
                .map_err(|_| invalid("Could not format local file:/// URL"))?;
            url.set_query(parsed.query());
            url.set_fragment(parsed.fragment());
            Ok(url.into())
        }
        _ => Err(invalid(
            "Use an http(s) URL or a local workspace file:/// URL",
        )),
    }
}

struct BrowserNavigateTool(BrowserBackend);

#[async_trait]
impl Tool for BrowserNavigateTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "browser_navigate".to_string(),
            description: "Open a public official page needing rendering, an http(s) dev-server URL or a workspace file:/// HTML/SVG file in Quench Browser (operator-configured CDP only when explicitly set). Then call browser_read_page or browser_console to inspect the result.".to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Target http(s) URL or local workspace file:/// URL (e.g. file:///C:/project/index.html)." }
                },
                "required": ["url"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let normalized = navigation_url(input, &ctx.workspace)?;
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
        let url = navigation_url(&input, &ctx.workspace)?;
        let result = self
            .0
            .command("Page.navigate", json!({ "url": url }), &ctx.cancel)
            .await?;
        if let Some(error) = result.get("errorText").and_then(Value::as_str) {
            return Err(invalid(format!("Browser navigation failed: {error}")));
        }
        if result.get("isDownload").and_then(Value::as_bool) == Some(true) {
            return Err(invalid(
                "Browser navigation triggered a download instead of opening a page",
            ));
        }
        let destination = result.get("url").and_then(Value::as_str).unwrap_or(&url);
        Ok(ToolOutput {
            content: format!("Navigated browser to {destination}."),
            is_error: false,
            metadata: Some(result),
        })
    }
}

const PAGE_GATE: &str = include_str!("browser_page_gate.js");
const PAGE_READ: &str = include_str!("browser_page_read.js");

struct BrowserReadPageTool(BrowserBackend);

#[async_trait]
impl Tool for BrowserReadPageTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "browser_read_page".to_string(),
            description: "Read visible rendered text in the current browser document. For a dynamic page, supply an evidenced selector or expected_text to wait briefly for that content without shell sleeps or reloading. Stop on verification, authentication or rate limits; after a user handoff read this tab again."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "selector": { "type": "string", "description": "Optional CSS selector to read." },
                    "expected_text": { "type": "string", "maxLength": 256, "description": "Optional visible substring to wait for (e.g. an evidenced plan name)." },
                    "wait_ms": { "type": "integer", "minimum": 0, "maximum": 5000, "description": "Maximum time to wait for rendered text; defaults to 2500ms." },
                    "max_chars": { "type": "integer", "minimum": 100, "maximum": BROWSER_READ_MAX_CHARS }
                },
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        validate_browser_input(input)?;
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        validate_browser_input(&input)?;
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
        let needle = input
            .get("expected_text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if needle.chars().count() > 256 || selector_json.len() > 4098 {
            return Err(invalid("Page selector or expected text is too long"));
        }
        let wait = input
            .get("wait_ms")
            .and_then(Value::as_u64)
            .unwrap_or(2500)
            .min(5000);
        let needle = json!(needle);
        let expr =
            format!("({PAGE_READ})(({PAGE_GATE}),{selector_json},{needle},{max_chars},{wait})");
        let value = self
            .0
            .evaluate_inner(&expr, None, None, true, &ctx.cancel)
            .await?;
        let raw_json = value
            .as_str()
            .ok_or_else(|| invalid("Browser page content was not text"))?;
        let metadata: Value = serde_json::from_str(raw_json)
            .map_err(|_| invalid("Browser page response was not valid JSON"))?;
        Ok(ToolOutput {
            content: raw_json.to_string(),
            is_error: metadata.get("found").and_then(Value::as_bool) != Some(true),
            metadata: Some(metadata),
        })
    }
}

const PAGE_IDENTITY: &str = "(() => ['http:', 'https:'].includes(location.protocol) ? ({page: location.origin + location.pathname, document: performance.timeOrigin}) : null)()";

async fn approve_page_action(
    backend: &BrowserBackend,
    input: &Value,
    ctx: &ToolContext,
    action: &str,
) -> Result<ToolPreparation, ToolError> {
    validate_browser_input(input)?;
    let selector = input
        .get("selector")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if selector.is_empty() || selector.len() > 4_096 {
        return Err(invalid("selector must contain between 1 and 4096 bytes"));
    }
    let response = backend
        .command(
            "Runtime.evaluate",
            json!({"expression":PAGE_IDENTITY,"returnByValue":true}),
            &ctx.cancel,
        )
        .await?;
    let identity = &response["result"]["value"];
    let document = identity["document"]
        .as_f64()
        .ok_or_else(|| invalid("No active browser document"))?;
    let tab = match backend {
        BrowserBackend::Embedded(_) => Some(
            response["quenchTabId"]
                .as_u64()
                .ok_or_else(|| invalid("Cannot confirm the owned browser tab"))?,
        ),
        BrowserBackend::External(_) => None,
    };
    let page = identity["page"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| invalid("Open an http(s) page in Browser before interacting with it"))?;
    Ok(ToolPreparation::NeedsExecutionApproval {
        summary: format!("{action} browser element `{selector}` on {page}"),
        detail: json!({ "page": page, "document": document, "tab": tab, "arguments": input }),
    })
}

fn approved_page(preparation: ToolPreparation) -> Result<(String, f64, Option<u64>), ToolError> {
    let ToolPreparation::NeedsExecutionApproval { detail, .. } = preparation else {
        return Err(invalid("Browser interaction is missing its prepared page"));
    };
    let page = detail["page"]
        .as_str()
        .ok_or_else(|| invalid("Browser interaction is missing its prepared page"))?;
    let document = detail["document"]
        .as_f64()
        .ok_or_else(|| invalid("Browser interaction is missing its prepared document"))?;
    Ok((page.to_owned(), document, detail["tab"].as_u64()))
}

fn same_origin_history_link(from: &str, to: &str) -> bool {
    let (Ok(mut from), Ok(mut to)) = (reqwest::Url::parse(from), reqwest::Url::parse(to)) else {
        return false;
    };
    if [&from, &to].into_iter().any(|url| {
        !matches!(url.scheme(), "http" | "https")
            || !url.has_host()
            || !url.username().is_empty()
            || url.password().is_some()
    }) || from.origin() != to.origin()
    {
        return false;
    }
    // Same-document fragment changes retain native behavior.
    from.set_fragment(None);
    to.set_fragment(None);
    from != to
}

struct BrowserClickTool(BrowserBackend);

#[async_trait]
impl Tool for BrowserClickTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "browser_click".to_string(),
            description: "Use this built-in action instead of shell-driven browser automation. Click a DOM element matching an evidenced CSS selector in the connected browser; inspect the page again to verify."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "selector": { "type": "string", "description": "CSS selector of the element to click." }
                },
                "required": ["selector"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        approve_page_action(&self.0, input, ctx, "Click").await
    }

    async fn execute(
        &self,
        input: Value,
        preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        validate_browser_input(&input)?;
        let (page, document, tab) = approved_page(preparation)?;
        let page_json = json!(page);
        let sel = input["selector"].as_str().unwrap_or("").trim();
        let sel_json = serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".to_string());
        // Only a same-origin, same-tab, ordinary hyperlink can receive a
        // host-side history hint. Keep the real DOM click and site handlers,
        // and recheck the exact anchor and document before delivering it.
        let candidate_expr = format!(
            "(() => {{ const el=document.querySelector({sel_json}); \
              if (!(el instanceof HTMLAnchorElement) || !el.hasAttribute('href') || el.hasAttribute('download') || \
                  ((el.getAttribute('target') || document.querySelector('base[target]')?.target || '_self').toLowerCase() !== '_self')) return null; \
              return {{from: location.href, to: el.href}}; }})()"
        );
        let candidate = if matches!(&self.0, BrowserBackend::Embedded(_)) {
            self.0
                .evaluate_inner(&candidate_expr, None, tab, false, &ctx.cancel)
                .await?
        } else {
            Value::Null
        };
        let link = candidate["from"]
            .as_str()
            .zip(candidate["to"].as_str())
            .filter(|(from, to)| same_origin_history_link(from, to));
        let recheck = link
            .map(|(from, to)| {
                let (from, to) = (json!(from), json!(to));
                format!(
                    "if (location.href !== {from} || !(el instanceof HTMLAnchorElement) || el.href !== {to} || \
                     el.hasAttribute('download') || ((el.getAttribute('target') || document.querySelector('base[target]')?.target || '_self').toLowerCase() !== '_self')) return 'LINK_CHANGED';"
                )
            })
            .unwrap_or_default();
        let click = if link.is_some() {
            // Capture a reference without preventing the event. A handler
            // that cancels its real default action leaves no history hint.
            "let observed; const capture = (event) => { if (event.target === el) observed = event; }; \
             window.addEventListener('click', capture, true); \
             try { el.click(); } finally { window.removeEventListener('click', capture, true); } \
             return {status: 'CLICKED', native_default: !!observed && !observed.defaultPrevented};"
        } else {
            "el.click(); return 'CLICKED';"
        };
        let expr = format!(
            "(() => {{ if (location.origin + location.pathname !== {page_json} || performance.timeOrigin !== {document}) return 'PAGE_CHANGED'; const blocked = ({PAGE_GATE})(); if (blocked) return blocked; const el = document.querySelector({sel_json}); if (!el) return 'NOT_FOUND'; if (!(el instanceof HTMLElement) || el.disabled || !el.getClientRects().length || getComputedStyle(el).visibility !== 'visible') return 'NOT_CLICKABLE'; if (el instanceof HTMLAnchorElement && el.hasAttribute('href') && !['http:', 'https:'].includes(el.protocol)) return 'UNSAFE_LINK'; {recheck} {click} }})()"
        );
        let value = self
            .0
            .evaluate_inner(&expr, link, tab, false, &ctx.cancel)
            .await?;
        let status = value
            .as_str()
            .or_else(|| value["status"].as_str())
            .unwrap_or("UNKNOWN");
        Ok(ToolOutput {
            content: format!("browser_click `{sel}` -> {status}"),
            is_error: status != "CLICKED",
            metadata: None,
        })
    }
}

struct BrowserTypeTool(BrowserBackend);

#[async_trait]
impl Tool for BrowserTypeTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "browser_type".to_string(),
            description: "Use Quench browser input to type text into an input or textarea matching an evidenced CSS selector. Never use this to bypass security challenges.".to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "selector": { "type": "string" },
                    "text": { "type": "string" },
                    "clear": { "type": "boolean" }
                },
                "required": ["selector", "text"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        approve_page_action(&self.0, input, ctx, "Type into").await
    }

    async fn execute(
        &self,
        input: Value,
        preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        validate_browser_input(&input)?;
        let (page, document, tab) = approved_page(preparation)?;
        let page_json = json!(page);
        let sel = input["selector"].as_str().unwrap_or("").trim();
        let text = input["text"].as_str().unwrap_or("");
        let clear = input.get("clear").and_then(Value::as_bool).unwrap_or(true);
        let sel_json = serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".to_string());
        let text_json = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string());
        let expr = format!(
            "(() => {{\
                if (location.origin + location.pathname !== {page_json} || performance.timeOrigin !== {document}) return 'PAGE_CHANGED'; const blocked = ({PAGE_GATE})(); if (blocked) return blocked; const el = document.querySelector({sel_json});\
                if (!el) return 'NOT_FOUND';\
                if (!(el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) || el.disabled || el.readOnly || !el.getClientRects().length || getComputedStyle(el).visibility !== 'visible' || ['password','file','hidden','button','submit','reset','image','checkbox','radio'].includes(el.type)) return 'NOT_EDITABLE_TEXT';\
                el.focus();\
                el.value = ({clear} ? '' : (el.value || '')) + {text_json};\
                el.dispatchEvent(new Event('input', {{ bubbles: true }}));\
                el.dispatchEvent(new Event('change', {{ bubbles: true }}));\
                return 'TYPED';\
            }})()"
        );
        let value = self
            .0
            .evaluate_inner(&expr, None, tab, false, &ctx.cancel)
            .await?;
        let status = value.as_str().unwrap_or("UNKNOWN");
        Ok(ToolOutput {
            content: format!("browser_type `{sel}` -> {status}"),
            is_error: status != "TYPED",
            metadata: None,
        })
    }
}

struct BrowserConsoleTool(BrowserBackend);

#[async_trait]
impl Tool for BrowserConsoleTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "browser_console".to_string(),
            description: "Preferred first-line frontend diagnostics (URL, title, readiness, link/form counts) without arbitrary JavaScript or external browser automation.".to_string(),
            parameters_schema: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        validate_browser_input(input)?;
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        validate_browser_input(&input)?;
        let value = self.0.evaluate(
            "JSON.stringify({ url: location.href, title: document.title, readyState: document.readyState, links: document.links.length, forms: document.forms.length })",
            &ctx.cancel,
        ).await?;
        let rendered = value
            .as_str()
            .ok_or_else(|| invalid("Browser diagnostics were not text"))?;
        Ok(ToolOutput {
            content: rendered.to_owned(),
            is_error: false,
            metadata: None,
        })
    }
}

struct BrowserScreenshotTool(BrowserBackend);

pub(crate) fn is_native_browser_screenshot(tool: &dyn Tool) -> bool {
    tool.type_id() == std::any::TypeId::of::<BrowserScreenshotTool>()
}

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
                    "full_page": { "type": "boolean" }
                },
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        validate_browser_input(input)?;
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        validate_browser_input(&input)?;
        let full_page = input
            .get("full_page")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut params = json!({ "format": "png" });
        if full_page {
            let metrics = self
                .0
                .command("Page.getLayoutMetrics", json!({}), &ctx.cancel)
                .await?;
            if matches!(self.0, BrowserBackend::Embedded(_)) {
                let tab = metrics["quenchTabId"].as_u64().ok_or_else(|| {
                    invalid("Cannot confirm the browser tab for full-page capture")
                })?;
                params["quenchExpectedTab"] = json!(tab);
            }
            params["captureBeyondViewport"] = Value::Bool(true);
            params["clip"] = screenshot_clip(&metrics)?;
        }
        let res = self
            .0
            .command("Page.captureScreenshot", params, &ctx.cancel)
            .await?;
        let b64 = res.get("data").and_then(Value::as_str).ok_or_else(|| {
            ToolError::InvalidInput("CDP returned no screenshot data".to_string())
        })?;
        if b64.len() > 32 * 1024 * 1024 {
            return Err(invalid("Browser screenshot exceeds the 24 MiB size limit"));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| ToolError::InvalidInput(format!("invalid base64 png: {e}")))?;
        if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(invalid("Browser screenshot is not a PNG"));
        }
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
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
            metadata: Some(json!({ "path": display, "bytes": bytes.len(),
                "model_image_data_url": quench_tools::computer::bounded_png_data_url(&bytes) })),
        })
    }
}

fn screenshot_clip(metrics: &Value) -> Result<Value, ToolError> {
    let size = metrics
        .get("cssContentSize")
        .or_else(|| metrics.get("contentSize"))
        .ok_or_else(|| invalid("Browser did not return full-page dimensions"))?;
    let width = size
        .get("width")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .ceil();
    let height = size
        .get("height")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .ceil();
    if width <= 0.0
        || height <= 0.0
        || width > 16_384.0
        || height > 16_384.0
        || width * height > 16_000_000.0
    {
        return Err(invalid(
            "Page exceeds the full-page screenshot size limit; capture the viewport instead",
        ));
    }
    Ok(json!({
        "x": size.get("x").and_then(Value::as_f64).unwrap_or(0.0).max(0.0),
        "y": size.get("y").and_then(Value::as_f64).unwrap_or(0.0).max(0.0),
        "width": width,
        "height": height,
        "scale": 1.0,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    struct NativeProbe {
        requests: std::sync::Mutex<Vec<crate::LlmRequest>>,
        url: String,
    }
    #[async_trait]
    impl crate::LlmProvider for NativeProbe {
        async fn stream(
            &self,
            req: crate::LlmRequest,
            _: CancellationToken,
            sink: mpsc::UnboundedSender<crate::LlmStreamEvent>,
        ) -> Result<(), crate::LlmError> {
            let mut requests = self.requests.lock().unwrap();
            requests.push(req);
            let event = if requests.len() == 1 {
                crate::LlmStreamEvent::ToolCall(crate::ToolCall::new(
                    "native-nav",
                    "browser_navigate",
                    json!({"url":self.url}).to_string(),
                ))
            } else {
                crate::LlmStreamEvent::TextDelta("fixture complete".into())
            };
            sink.send(event).unwrap();
            sink.send(crate::LlmStreamEvent::Done).unwrap();
            Ok(())
        }
    }

    #[tokio::test]
    async fn actual_model_request_prioritizes_native_browser_and_preserves_approval_and_denial() {
        use crate::{
            AgentConfig, AgentEvent, AgentRuntime, ApprovalDecision, PermissionMode,
            ToolPermission, UserCommand,
        };
        for denied in [false, true] {
            let workspace = tempfile::tempdir().unwrap();
            let html = workspace.path().join("fixture.html");
            std::fs::write(&html, "<h1>fixture browser</h1>").unwrap();
            let url = crate::browser::path_to_file_url(&html).unwrap();
            // Windows TEMP may use an 8.3 alias. The browser must still navigate
            // to exactly the canonical file validated in its workspace.
            let expected_url =
                crate::browser::path_to_file_url(&std::fs::canonicalize(&html).unwrap()).unwrap();
            let (requests, mut host) = mpsc::unbounded_channel();
            let mut tools = quench_tools::ToolRegistry::with_builtin();
            for tool in tools_for(BrowserBackend::Embedded(requests)) {
                tools.register(tool);
            }
            // Only advertise these capabilities in the fixture, never operate a desktop.
            for tool in quench_tools::computer_tools() {
                tools.register(tool);
            }
            let mut config =
                AgentConfig::new(workspace.path()).with_permission_mode(PermissionMode::Ask);
            config.tool_budget.max_direct_tools = 1;
            if denied {
                config
                    .tool_permissions
                    .insert("browser_navigate".into(), ToolPermission::Deny);
                config
                    .tool_permissions
                    .insert("click".into(), ToolPermission::Deny);
            }
            let provider = Arc::new(NativeProbe {
                requests: std::sync::Mutex::new(vec![]),
                url: url.clone(),
            });
            let (commands, cmd_rx) = mpsc::unbounded_channel();
            let (event_tx, mut events) = mpsc::unbounded_channel();
            let runtime = AgentRuntime::new(config, tools, provider.clone(), cmd_rx, event_tx);
            let task = tokio::spawn(runtime.run());
            commands
                .send(UserCommand::SendComposerMessage {
                    content: "Check the local frontend in the built-in browser.".into(),
                    images: vec![],
                })
                .unwrap();
            let mut got_approval = false;
            let mut nav_success = None;
            tokio::time::timeout(Duration::from_secs(5), async {
                while let Some(event) = events.recv().await {
                    match event {
                        AgentEvent::ApprovalPending { request } => {
                            assert!(!denied);
                            assert_eq!(request.call_id, "native-nav");
                            assert!(host.try_recv().is_err());
                            got_approval = true;
                            commands
                                .send(UserCommand::RespondApproval {
                                    call_id: request.call_id,
                                    decision: ApprovalDecision::Approve,
                                })
                                .unwrap();
                            let cd = host.recv().await.unwrap();
                            assert_eq!(cd.method, "Page.navigate");
                            assert_eq!(cd.params["url"], expected_url);
                            cd.reply.send(Ok(json!({"url":expected_url}))).unwrap();
                        }
                        AgentEvent::ToolCallFinished {
                            call_id, is_error, ..
                        } if call_id == "native-nav" => nav_success = Some(!is_error),
                        AgentEvent::TurnCompleted { .. } => break,
                        _ => {}
                    }
                }
            })
            .await
            .unwrap();
            assert_eq!(got_approval, !denied);
            assert_eq!(nav_success, Some(!denied));
            assert!(host.try_recv().is_err());
            {
                let requests = provider.requests.lock().unwrap();
                let first = &requests[0];
                let offered = |name: &str| first.tools.iter().any(|s| s.name == name);
                assert!(
                    offered("browser_read_page")
                        && offered("browser_console")
                        && offered("list_windows")
                );
                assert_eq!(offered("browser_navigate"), !denied);
                assert_eq!(offered("click"), !denied);
                let system = first
                    .messages
                    .iter()
                    .find(|m| m.role == crate::Role::System)
                    .unwrap();
                assert!(
                    system
                        .content
                        .contains("Quench native interaction priority")
                );
                assert!(system.content.contains("Do not substitute shell scripts"));
                assert!(system.content.contains("CAPTCHA/security challenge"));
            }
            commands.send(UserCommand::Shutdown).unwrap();
            task.await.unwrap().unwrap();
        }
    }

    struct ScreenshotProbe(std::sync::Mutex<Vec<crate::LlmRequest>>);
    #[async_trait]
    impl crate::LlmProvider for ScreenshotProbe {
        async fn stream(
            &self,
            req: crate::LlmRequest,
            _: CancellationToken,
            sink: mpsc::UnboundedSender<crate::LlmStreamEvent>,
        ) -> Result<(), crate::LlmError> {
            let mut requests = self.0.lock().unwrap();
            requests.push(req);
            let event = if requests.len() == 1 {
                crate::LlmStreamEvent::ToolCall(crate::ToolCall::new(
                    "capture",
                    "browser_screenshot",
                    "{}",
                ))
            } else {
                crate::LlmStreamEvent::TextDelta("fixture done".into())
            };
            sink.send(event).unwrap();
            sink.send(crate::LlmStreamEvent::Done).unwrap();
            Ok(())
        }
    }

    #[tokio::test]
    async fn native_screenshot_pixels_reach_only_compatible_current_turn_tool_result() {
        use crate::{
            AgentConfig, AgentEvent, AgentRuntime, AgentState, ProviderKind, ProviderModelMetadata,
            Role, UserCommand,
        };
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aV2sAAAAASUVORK5CYII=";
        for (protocol, vision, expected) in [
            (ProviderKind::Anthropic, Some(true), true),
            (ProviderKind::OpenAiResponses, Some(true), true),
            (ProviderKind::OpenAi, Some(true), true),
            (ProviderKind::OpenAi, Some(false), false),
            (ProviderKind::OpenAi, None, false),
            (ProviderKind::GoogleGemini, Some(true), true),
            (ProviderKind::GoogleGemini, Some(false), false),
            (ProviderKind::Anthropic, Some(false), false),
            (ProviderKind::Anthropic, None, false),
        ] {
            let workspace = tempfile::tempdir().unwrap();
            let (requests, mut host) = mpsc::unbounded_channel();
            let mut tools = quench_tools::ToolRegistry::new();
            for tool in tools_for(BrowserBackend::Embedded(requests)) {
                tools.register(tool);
            }
            let mut config = AgentConfig::new(workspace.path());
            config.provider_kind = protocol;
            config.model_request_policy.advertised.insert(
                config.model.clone(),
                ProviderModelMetadata {
                    supports_vision: vision,
                    ..Default::default()
                },
            );
            let provider = Arc::new(ScreenshotProbe(std::sync::Mutex::new(vec![])));
            let (commands, rx) = mpsc::unbounded_channel();
            let (tx, mut events) = mpsc::unbounded_channel();
            let runtime = AgentRuntime::new(config, tools, provider.clone(), rx, tx);
            let task = tokio::spawn(runtime.run());
            commands
                .send(UserCommand::SendMessage {
                    content: "Capture the fixture browser".into(),
                    images: vec![],
                })
                .unwrap();
            let capture = tokio::time::timeout(Duration::from_secs(5), host.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(capture.method, "Page.captureScreenshot");
            capture.reply.send(Ok(json!({"data":png}))).unwrap();
            for i in 0..2 {
                tokio::time::timeout(Duration::from_secs(5), async {
                    while let Some(event) = events.recv().await {
                        if matches!(
                            event,
                            AgentEvent::StateChanged {
                                state: AgentState::Idle
                            }
                        ) {
                            break;
                        }
                    }
                })
                .await
                .unwrap();
                if i == 0 {
                    commands
                        .send(UserCommand::SendMessage {
                            content: "Next turn without a capture".into(),
                            images: vec![],
                        })
                        .unwrap();
                }
            }
            {
                let requests = provider.0.lock().unwrap();
                assert_eq!(requests.len(), 3);
                let result = requests[1]
                    .messages
                    .iter()
                    .find(|m| m.tool_call_id.as_deref() == Some("capture"))
                    .unwrap();
                assert_eq!(result.role, Role::Tool);
                assert_eq!(!result.images.is_empty(), expected);
                if expected {
                    assert_eq!(result.images[0], format!("data:image/png;base64,{png}"));
                }
                assert!(
                    requests[1]
                        .messages
                        .iter()
                        .filter(|m| m.role == Role::User)
                        .all(|m| m.images.is_empty())
                );
                assert!(requests[2].messages.iter().all(|m| m.images.is_empty()));
            }
            commands.send(UserCommand::Shutdown).unwrap();
            task.await.unwrap().unwrap();
        }
    }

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

    fn fixture_context(root: &std::path::Path) -> ToolContext {
        ToolContext {
            call_id: "browser-fixture".into(),
            workspace: quench_tools::WorkspaceRoot::new(root).unwrap(),
            cancel: CancellationToken::new(),
            output_tx: None,
        }
    }

    #[test]
    fn external_is_opt_in_loopback_and_requires_an_unambiguous_page() {
        let (requests, _listener) = mpsc::unbounded_channel();
        assert!(matches!(
            configured_browser_backend(requests.clone(), None),
            BrowserBackend::Embedded(_)
        ));
        assert!(matches!(
            configured_browser_backend(requests.clone(), Some(" ")),
            BrowserBackend::Embedded(_)
        ));
        assert!(matches!(
            configured_browser_backend(requests, Some(" http://127.0.0.1:9123 ")),
            BrowserBackend::External(address) if address == "http://127.0.0.1:9123"
        ));
        for valid in [
            "http://127.0.0.1:9123",
            "http://localhost:8080",
            "http://[::1]:2222",
        ] {
            assert!(external_cdp_url(valid).is_ok(), "{valid}");
        }
        for invalid in [
            "https://127.0.0.1:9123",
            "http://127.0.0.1:9123/arbitrary",
            "http://x.test:9123",
            "http://user:pass@127.0.0.1:9123",
            "http://192.168.0.1:9123",
        ] {
            assert!(external_cdp_url(invalid).is_err(), "{invalid}");
        }
        let page = CdpTarget {
            id: "a".into(),
            kind: "page".into(),
            title: String::new(),
            url: String::new(),
            ws_url: "ws://127.0.0.1:9123/page".into(),
        };
        assert!(pick_page_target(&[page.clone(), page]).is_none());
    }

    #[tokio::test]
    async fn native_default_uses_channel_and_reports_completed_redirect() {
        let workspace = tempfile::tempdir().unwrap();
        let ctx = fixture_context(workspace.path());
        let (requests, mut host) = mpsc::unbounded_channel();
        let tool = BrowserNavigateTool(configured_browser_backend(requests, None));
        let input = json!({"url": "http://127.0.0.1:21001/start"});
        let pending = tool.prepare(&input, &ctx).await.unwrap();
        assert!(matches!(
            pending,
            ToolPreparation::NeedsExecutionApproval { .. }
        ));
        assert!(
            host.try_recv().is_err(),
            "prepare must not start navigation"
        );
        let respond = async {
            let request = host.recv().await.unwrap();
            assert_eq!(request.method, "Page.navigate");
            assert_eq!(request.params["url"], "http://127.0.0.1:21001/start");
            request
                .reply
                .send(Ok(json!({"url":"http://127.0.0.1:21001/final"})))
                .unwrap();
        };
        let (result, ()) = tokio::join!(tool.execute(input, pending, &ctx), respond);
        assert_eq!(
            result.unwrap().content,
            "Navigated browser to http://127.0.0.1:21001/final."
        );
    }

    #[tokio::test]
    async fn page_read_wait_is_bounded_and_interstitial_is_not_a_successful_read() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = fixture_context(dir.path());
        let (tx, mut host) = mpsc::unbounded_channel();
        let reader = BrowserReadPageTool(BrowserBackend::Embedded(tx));
        let input = json!({"selector":"#price","expected_text":"USD","wait_ms":99999});
        let prep = reader.prepare(&input, &ctx).await.unwrap();
        let observe = async {
            let req = host.recv().await.unwrap();
            assert_eq!(req.method, "Runtime.evaluate");
            assert_eq!(req.params["awaitPromise"], true);
            assert!(
                req.params["expression"]
                    .as_str()
                    .unwrap()
                    .ends_with(r##","#price","USD",12000,5000)"##)
            );
            let page = json!({"state":"human_verification_required","found":false});
            req.reply
                .send(Ok(json!({"result":{"value":page.to_string()}})))
                .unwrap();
        };
        let (out, ()) = tokio::join!(reader.execute(input, prep, &ctx), observe);
        assert!(out.unwrap().is_error);
        assert!(host.try_recv().is_err());
    }

    #[tokio::test]
    async fn tools_cannot_select_a_browser_or_supply_console_code() {
        let workspace = tempfile::tempdir().unwrap();
        let ctx = fixture_context(workspace.path());
        let (requests, mut host) = mpsc::unbounded_channel();
        for tool in tools_for(BrowserBackend::Embedded(requests)) {
            assert!(
                tool.spec().parameters_schema["properties"]
                    .get("cdp_url")
                    .is_none()
            );
            let forbidden_input = json!({"cdp_url":"http://127.0.0.1:9222"});
            assert!(tool.prepare(&forbidden_input, &ctx).await.is_err());
            if tool.spec().name == "browser_console" {
                assert!(
                    tool.spec().parameters_schema["properties"]
                        .get("expression")
                        .is_none()
                );
                let forbidden_input = json!({"expression":"document.body.remove()"});
                assert!(tool.prepare(&forbidden_input, &ctx).await.is_err());
                assert!(
                    tool.execute(forbidden_input, ToolPreparation::Ready, &ctx)
                        .await
                        .is_err()
                );
            }
        }
        assert!(host.try_recv().is_err());
        for url in [
            "about:blank",
            "file:///tmp/a",
            "http://user:pass@localhost/",
        ] {
            assert!(
                navigation_url(&json!({"url":url}), &ctx.workspace).is_err(),
                "{url}"
            );
        }
        // Existing HTML files inside the workspace open directly via file:/// without an HTTP server.
        let local_html = workspace.path().join("demo.html");
        std::fs::write(&local_html, "<!doctype html><h1>ok</h1>").unwrap();
        let file_url = crate::browser::path_to_file_url(&local_html).unwrap();
        let accepted = navigation_url(&json!({"url": file_url}), &ctx.workspace).unwrap();
        assert!(accepted.starts_with("file:///"), "{accepted}");
        assert!(accepted.ends_with("/demo.html"), "{accepted}");
        let special = workspace.path().join("中文 空格 100% #1.html");
        std::fs::write(&special, "<title>local</title>").unwrap();
        let special_url = crate::browser::path_to_file_url(&special).unwrap();
        let accepted = navigation_url(
            &json!({"url":format!("{special_url}?view=one%20two#part")}),
            &ctx.workspace,
        )
        .unwrap();
        let parsed = reqwest::Url::parse(&accepted).unwrap();
        assert_eq!(parsed.query(), Some("view=one%20two"));
        assert_eq!(parsed.fragment(), Some("part"));
        assert_eq!(
            crate::browser::existing_local_file_target(&accepted).unwrap(),
            std::fs::canonicalize(&special).unwrap()
        );
        let outside = tempfile::tempdir().unwrap();
        let hidden = outside.path().join("outside.html");
        std::fs::write(&hidden, "outside fixture").unwrap();
        let hidden_url = crate::browser::path_to_file_url(&hidden).unwrap();
        assert!(navigation_url(&json!({"url":hidden_url}), &ctx.workspace).is_err());
    }

    #[tokio::test]
    async fn click_is_prepared_against_a_page_and_fails_when_that_page_changes() {
        let workspace = tempfile::tempdir().unwrap();
        let ctx = fixture_context(workspace.path());
        let (requests, mut host) = mpsc::unbounded_channel();
        let tool = BrowserClickTool(BrowserBackend::Embedded(requests));
        let input = json!({"selector": "#fixture"});
        let harness = async {
            let probe = host.recv().await.unwrap();
            assert_eq!(probe.method, "Runtime.evaluate");
            assert_eq!(probe.params["expression"], PAGE_IDENTITY);
            probe
                .reply
                .send(Ok(
                    json!({"quenchTabId":41,"result":{"value":{"page":"http://127.0.0.1:21001/before","document":1234}}}),
                ))
                .unwrap();
            // The embedded path reads a possible same-tab link before the
            // guarded click. This probe must not activate the element or
            // supply a history hint on its own.
            let candidate = host.recv().await.unwrap();
            assert_eq!(candidate.method, "Runtime.evaluate");
            assert!(candidate.params.get("linkHistory").is_none());
            let expression = candidate.params["expression"].as_str().unwrap();
            assert!(expression.contains("document.querySelector"));
            assert!(!expression.contains(".click()"));
            candidate
                .reply
                .send(Ok(json!({"result":{"value":null}})))
                .unwrap();
            let action = host.recv().await.unwrap();
            assert_eq!(action.method, "Runtime.evaluate");
            assert_eq!(action.params["quenchExpectedTab"], 41);
            let expression = action.params["expression"].as_str().unwrap();
            assert!(expression.contains("http://127.0.0.1:21001/before"));
            assert!(
                expression.find("PAGE_CHANGED").unwrap() < expression.find(".click()").unwrap()
            );
            action
                .reply
                .send(Ok(json!({"result":{"value":"PAGE_CHANGED"}})))
                .unwrap();
        };
        let client = async {
            let prepared = tool.prepare(&input, &ctx).await.unwrap();
            assert!(
                matches!(&prepared, ToolPreparation::NeedsExecutionApproval { summary, .. } if summary.contains("/before"))
            );
            let outcome = tool.execute(input, prepared, &ctx).await.unwrap();
            assert!(outcome.is_error);
            assert!(outcome.content.contains("PAGE_CHANGED"));
        };
        tokio::join!(client, harness);
    }

    #[tokio::test]
    async fn closed_or_canceled_native_backend_never_falls_back_to_external() {
        let (requests, mut host) = mpsc::unbounded_channel();
        let backend = BrowserBackend::Embedded(requests);
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(matches!(
            backend.command("Page.navigate", json!({}), &cancel).await,
            Err(ToolError::Cancelled)
        ));
        assert!(
            host.try_recv().is_err(),
            "a canceled call must not reach the host"
        );
        drop(host);
        let error = backend
            .command("Page.navigate", json!({}), &CancellationToken::new())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Quench Browser is unavailable"));
    }

    #[test]
    fn full_page_screenshot_dimensions_are_bounded() {
        let clip =
            screenshot_clip(&json!({"cssContentSize":{"x":0,"y":0,"width":300,"height":511.5}}))
                .unwrap();
        assert_eq!(clip["height"].as_f64(), Some(512.0));
        for value in [
            json!({}),
            json!({"cssContentSize":{"width":4000,"height":5000}}),
        ] {
            assert!(screenshot_clip(&value).is_err());
        }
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
