//! A Model Context Protocol client and its tool bridge.
//!
//! Quench speaks MCP over both transports the specification defines:
//!
//! * **stdio** ([`McpServer`]) — newline-delimited JSON-RPC 2.0 over a spawned child
//!   process, exactly like every other client in the ecosystem.
//! * **HTTP** ([`McpHttpServer`]) — one JSON-RPC message per `POST`, for remote servers.
//!   Responses may be a plain `application/json` document or a `text/event-stream`
//!   frame stream, and an announced `Mcp-Session-Id` is echoed on every later request.
//!
//! Both transports run the same `initialize` handshake, then `tools/list` and
//! `tools/call`, and hand back [`McpTool`] values that implement [`Tool`], so an MCP
//! tool is indistinguishable from a built-in one for the runtime.
//!
//! Design rules:
//!
//! * **Every call is approved.** MCP servers are third-party code with arbitrary
//!   reach (network, databases, cloud APIs), so [`McpTool::prepare`] always returns
//!   [`ToolPreparation::NeedsExecutionApproval`] and never `Ready`. Read-only
//!   MCP tools therefore still cost one click, which is the safe default.
//! * **The server is filtered through the sandbox's display rules, never mutated.**
//!   Arguments are forwarded verbatim; only the *summary* is localised.
//! * **Child processes die with the runtime.** The stdio transport sets `kill_on_drop`,
//!   so a crashed or cancelled turn cannot leak a server process.
//! * **Timeouts are explicit.** A hung server must not hang a turn: every transport
//!   bounds both the handshake and each individual request.
//! * **Credentials never reach a log.** [`McpServerConfig::headers`] may carry tokens,
//!   so each `Debug` implementation prints header *names* only, never values.
//!
//! Configuration is intentionally a plain Rust struct rather than a config file so
//! the caller (CLI or desktop settings) owns the file format and can validate it
//! before spawning or dialling anything.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tokio::time::timeout;

use crate::error::ToolError;
use crate::mcp_oauth::McpOAuthGrant;
use crate::tool::{Tool, ToolContext, ToolOutput, ToolPreparation, ToolSpec};

/// Protocol revision this client implements.
pub const MCP_PROTOCOL_VERSION: &str = "2025-11-25";
const SUPPORTED_REVISIONS: &[&str] = &[
    MCP_PROTOCOL_VERSION,
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];
const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;

fn negotiated_revision(result: &Value, name: &str) -> Result<&'static str, ToolError> {
    SUPPORTED_REVISIONS
        .iter()
        .copied()
        .find(|version| result.get("protocolVersion").and_then(Value::as_str) == Some(*version))
        .ok_or_else(|| {
            ToolError::Execution(format!(
                "MCP server `{name}` returned an unsupported or missing protocol version"
            ))
        })
}

/// How long the `initialize` handshake may take.
pub const MCP_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);

/// How long a single `tools/list` or `tools/call` request may take.
pub const MCP_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Longest tool result forwarded back to the model.
pub const MCP_MAX_RESULT_CHARS: usize = 64 * 1024;

/// How to reach one MCP server.
///
/// A config with a [`url`](Self::url) is a remote HTTP server; a config without one is
/// a stdio server that gets spawned. [`new`](Self::new) builds the stdio form, so every
/// existing caller keeps working unchanged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    /// Unique, filesystem-safe name; used as the tool-name prefix.
    pub name: String,
    /// Executable to spawn (stdio transport only; may be empty for HTTP servers).
    pub command: String,
    /// Arguments passed to `command`.
    #[serde(default)]
    pub args: Vec<String>,
    /// Extra environment variables layered over the inherited environment.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// HTTP endpoint of a remote MCP server (`http://` or `https://`).
    ///
    /// `None` selects the stdio transport.
    #[serde(default)]
    pub url: Option<String>,
    /// Extra request headers for the HTTP transport, e.g. an `authorization` token.
    ///
    /// Values are treated as credentials: they are never logged and never rendered by
    /// the `Debug` implementations in this module.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Individual tool names from this server explicitly disabled by the user.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_tools: Vec<String>,
    /// Whether this HTTP MCP server uses OAuth 2.0 discovery / PKCE login.
    #[serde(default)]
    pub oauth_enabled: bool,
    /// Optional pre-registered public OAuth client ID; otherwise use dynamic registration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client_id: Option<String>,
    /// Prevents this server from starting for new agent sessions.
    #[serde(default)]
    pub disabled: bool,
}

impl std::fmt::Debug for McpServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerConfig")
            .field("name", &self.name)
            .field("transport", &if self.is_http() { "http" } else { "stdio" })
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

impl McpServerConfig {
    /// Builds a stdio server description.
    pub fn new(
        name: impl Into<String>,
        command: impl Into<String>,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            name: name.into(),
            command: command.into(),
            args: args.into_iter().map(Into::into).collect(),
            env: BTreeMap::new(),
            url: None,
            headers: BTreeMap::new(),
            disabled_tools: Vec::new(),
            oauth_enabled: false,
            oauth_client_id: None,
            disabled: false,
        }
    }

    /// Builds a remote HTTP server description; `command` stays empty and unused.
    pub fn http(
        name: impl Into<String>,
        url: impl Into<String>,
        headers: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>,
    ) -> Self {
        Self {
            name: name.into(),
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            url: Some(url.into()),
            headers: headers
                .into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
            disabled_tools: Vec::new(),
            oauth_enabled: false,
            oauth_client_id: None,
            disabled: false,
        }
    }

    /// Adds an environment variable (stdio transport).
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(key.into(), value.into());
        self
    }

    /// Switches this config to the HTTP transport.
    pub fn with_url(mut self, url: impl Into<String>) -> Self {
        self.url = Some(url.into());
        self
    }

    /// Adds one HTTP request header (HTTP transport).
    pub fn with_header(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(key.into(), value.into());
        self
    }

    /// `true` when this config describes a remote HTTP server.
    pub fn is_http(&self) -> bool {
        self.url.is_some()
    }

    /// Apply a write-only JSON credential field. Blank preserves only the identical destination;
    /// changing a program, argv or endpoint requires explicit replacement ({} clears the map).
    pub fn apply_management_credentials(
        &mut self,
        previous: Option<&Self>,
        text: &str,
    ) -> Result<(), &'static str> {
        let old = previous.map(|c| if c.is_http() { &c.headers } else { &c.env });
        let same = previous.is_some_and(|c| {
            self.url == c.url
                && (self.is_http() || (self.command == c.command && self.args == c.args))
        });
        let map = if text.trim().is_empty() {
            if !same && old.is_some_and(|map| !map.is_empty()) {
                return Err("changed_target");
            }
            old.filter(|_| same).cloned().unwrap_or_default()
        } else {
            serde_json::from_str::<BTreeMap<String, String>>(text).map_err(|_| "invalid_map")?
        };
        if self.is_http() {
            self.headers = map;
        } else {
            self.env = map;
        }
        Ok(())
    }

    /// Non-sensitive list/search label. Never expose paths, arguments, URL credentials or query.
    pub fn management_target(&self) -> String {
        if let Some(url) = &self.url {
            return reqwest::Url::parse(url)
                .ok()
                .filter(|u| matches!(u.scheme(), "http" | "https") && u.host().is_some())
                .map(|u| u.origin().ascii_serialization())
                .unwrap_or_else(|| "HTTP".into());
        }
        self.command
            .trim()
            .trim_matches('"')
            .rsplit(['/', '\\'])
            .next()
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 80
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))
            })
            .unwrap_or("stdio")
            .to_owned()
    }

    /// Validates the name and the transport before anything is spawned or dialled.
    ///
    /// With a `url`, the endpoint must be an `http://` or `https://` URL and `command`
    /// may stay empty. Without a `url`, `command` must be non-empty.
    pub fn validate(&self) -> Result<(), ToolError> {
        if !is_valid_server_name(&self.name) {
            return Err(ToolError::InvalidInput(format!(
                "invalid MCP server name `{}`: use letters, digits, `-` and `_` (max {} chars)",
                self.name, MAX_SERVER_NAME_LEN
            )));
        }
        if self.args.iter().any(|v| v.contains('\0'))
            || self.command.contains(['\0', '\r', '\n'])
            || self
                .env
                .iter()
                .any(|(k, v)| k.is_empty() || k.contains(['\0', '=']) || v.contains('\0'))
        {
            return Err(ToolError::InvalidInput(
                "Invalid executable, argument or environment entry".into(),
            ));
        }
        let mut names = std::collections::HashSet::new();
        if self.headers.iter().any(|(k, v)| {
            reqwest::header::HeaderName::from_bytes(k.as_bytes()).is_err()
                || reqwest::header::HeaderValue::from_str(v).is_err()
                || !names.insert(k.to_ascii_lowercase())
        }) {
            return Err(ToolError::InvalidInput(
                "Invalid or duplicate HTTP header".into(),
            ));
        }
        match self.url.as_deref() {
            Some(url) => validate_http_url(&self.name, url),
            None if self.oauth_enabled => Err(ToolError::InvalidInput(
                "MCP OAuth is available only for HTTP servers".into(),
            )),
            None if self.command.trim().is_empty() => Err(ToolError::InvalidInput(format!(
                "MCP server `{}` has an empty command",
                self.name
            ))),
            None => Ok(()),
        }
    }
}

/// Checks that `url` is an absolute `http://` or `https://` endpoint with a host.
fn validate_http_url(server: &str, url: &str) -> Result<(), ToolError> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(ToolError::InvalidInput(format!(
            "MCP server `{server}` has an unsupported url: only http:// and https:// endpoints are supported"
        )));
    }
    let parsed = reqwest::Url::parse(trimmed).map_err(|error| {
        ToolError::InvalidInput(format!("MCP server `{server}` has an invalid url: {error}"))
    })?;
    match parsed.scheme() {
        "http" | "https" if parsed.host_str().is_some() => Ok(()),
        _ => Err(ToolError::InvalidInput(format!(
            "MCP server `{server}` has an invalid url: only http:// and https:// endpoints are supported"
        ))),
    }
}

/// Longest accepted server name.
pub const MAX_SERVER_NAME_LEN: usize = 32;

/// True when `name` is safe to embed in a tool name and in a log line.
pub fn is_valid_server_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_SERVER_NAME_LEN
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
}

/// One tool announced by an MCP server.
#[derive(Debug, Clone, PartialEq)]
pub struct McpToolInfo {
    /// Server-provided tool name.
    pub name: String,
    /// Server-provided description.
    pub description: String,
    /// Server-provided JSON Schema for the arguments.
    pub input_schema: Value,
}

/// A live stdio connection to one MCP server.
pub struct McpServer {
    name: String,
    stdin: Mutex<(ChildStdin, bool)>,
    stdout: Mutex<StdioFrames>,
    child: Arc<Mutex<Child>>,
    stderr_status: tokio::sync::watch::Receiver<Option<&'static str>>,
    stderr_drain: tokio::task::JoinHandle<()>,
    next_id: AtomicU64,
}

// Keep partial bytes in the connection, not the request future, so cancellation
// between fragments cannot corrupt the following reader. Apply the same frame
// size limit as HTTP without buffering arbitrarily long child output.
struct StdioFrames {
    reader: BufReader<ChildStdout>,
    partial: Vec<u8>,
    oversize: bool,
}

impl StdioFrames {
    async fn next_line(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        loop {
            if self.oversize {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "stdio frame exceeds size limit",
                ));
            }
            let buf = self.reader.fill_buf().await?;
            if buf.is_empty() {
                return Ok(None);
            }
            let end = buf.iter().position(|b| *b == b'\n');
            let n = end.map_or(buf.len(), |i| i + 1);
            if self.partial.len() + n > MAX_FRAME_BYTES {
                self.oversize = true;
                continue;
            }
            self.partial.extend_from_slice(&buf[..n]);
            self.reader.consume(n);
            if end.is_some() {
                return Ok(Some(std::mem::take(&mut self.partial)));
            }
        }
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        self.stderr_drain.abort();
    }
}

// Never forward raw child stderr (arguments, package URLs or environment secrets).
// Classify a small startup sample and keep draining so a verbose child cannot block.
fn stderr_hint(sample: &[u8]) -> Option<&'static str> {
    let text = String::from_utf8_lossy(sample).to_ascii_lowercase();
    if ["e401", "unauthorized", "authentication required"]
        .iter()
        .any(|s| text.contains(s))
    {
        Some("The launcher reported an authentication error.")
    } else if [
        "module_not_found",
        "cannot find module",
        "could not find",
        "enoent",
        "e404",
        "no such file",
    ]
    .iter()
    .any(|s| text.contains(s))
    {
        Some("The launcher could not find a required package or file.")
    } else if ["enotfound", "etimedout", "econnrefused", "network error"]
        .iter()
        .any(|s| text.contains(s))
    {
        Some("The launcher reported a network or registry connection error.")
    } else {
        None
    }
}

impl std::fmt::Debug for McpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the pipes: they are not meaningful and may hold secrets.
        f.debug_struct("McpServer")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

// npm's Windows .cmd shims are not executables that CreateProcess resolves by
// bare name. Invoke the bundled CLI directly: never interpolate arguments into a shell.
fn stdio_command(config: &McpServerConfig) -> Command {
    #[cfg(windows)]
    {
        let lower = config.command.to_ascii_lowercase();
        if matches!(lower.as_str(), "npx" | "npm" | "npx.cmd" | "npm.cmd") {
            let name = lower.trim_end_matches(".cmd");
            let path = config
                .env
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case("path"))
                .map(|(_, path)| std::ffi::OsString::from(path))
                .or_else(|| std::env::var_os("PATH"));
            if let Some(path) = path {
                for dir in std::env::split_paths(&path).filter(|dir| dir.is_absolute()) {
                    let exe = dir.join(format!("{name}.exe"));
                    if exe.is_file() && !lower.ends_with(".cmd") {
                        return Command::new(exe);
                    }
                    if !dir.join(format!("{name}.cmd")).is_file() {
                        continue;
                    }
                    let node = dir.join("node.exe");
                    let cli = dir
                        .join("node_modules")
                        .join("npm")
                        .join("bin")
                        .join(format!("{name}-cli.js"));
                    if node.is_file() && cli.is_file() {
                        let mut command = Command::new(node);
                        command.arg(cli);
                        return command;
                    }
                    break;
                }
            }
        }
    }
    Command::new(&config.command)
}

impl McpServer {
    /// Spawns the server, performs the handshake and returns the live connection.
    ///
    /// The handshake is what proves the process is really an MCP server, so a
    /// misconfigured command fails here instead of on the first tool call.
    pub async fn connect(config: &McpServerConfig) -> Result<Self, ToolError> {
        config.validate()?;

        let mut command = stdio_command(config);
        crate::shell_env::hide_console_window(&mut command);
        command
            .args(&config.args)
            .envs(&config.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // A cancelled turn must never leave a server process behind.
            .kill_on_drop(true);

        let mut child = command.spawn().map_err(|error| {
            let hint = match (error.raw_os_error(), error.kind()) {
                (Some(448), _) if cfg!(windows) => "Windows blocked an untrusted mount point. Select a trusted local installation of the executable.",
                (_, std::io::ErrorKind::NotFound) => "Executable not found. Install the launcher or specify its absolute executable path.",
                (_, std::io::ErrorKind::PermissionDenied) => "Permission denied. Check executable permissions.",
                _ => "Check the configured executable and its permissions.",
            };
            ToolError::InvalidInput(format!("Could not start MCP server `{}`: {hint} ({error})", config.name))
        })?;

        let stdin = child.stdin.take().ok_or_else(|| {
            ToolError::InvalidInput(format!("MCP server `{}` has no stdin", config.name))
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            ToolError::InvalidInput(format!("MCP server `{}` has no stdout", config.name))
        })?;

        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| ToolError::Execution("MCP launcher has no stderr".into()))?;
        let (diagnostic, stderr_status) = tokio::sync::watch::channel(None);
        let stderr_drain = tokio::spawn(async move {
            let mut buf = [0_u8; 4096];
            let mut budget = 16 * 1024;
            while let Ok(n) = stderr.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                if budget > 0 {
                    let take = usize::min(n, budget);
                    if let Some(hint) = stderr_hint(&buf[..take]) {
                        diagnostic.send_replace(Some(hint));
                    }
                    budget -= take;
                }
            }
        });
        let server = Self {
            name: config.name.clone(),
            stderr_drain,
            stderr_status,
            stdin: Mutex::new((stdin, false)),
            stdout: Mutex::new(StdioFrames {
                reader: BufReader::new(stdout),
                partial: Vec::new(),
                oversize: false,
            }),
            child: Arc::new(Mutex::new(child)),
            next_id: AtomicU64::new(1),
        };

        timeout(MCP_HANDSHAKE_TIMEOUT, server.initialize())
            .await
            .map_err(|_| {
                ToolError::InvalidInput(format!(
                    "MCP server `{}` did not answer `initialize` within {}s",
                    config.name,
                    MCP_HANDSHAKE_TIMEOUT.as_secs()
                ))
            })??;

        Ok(server)
    }

    /// Server name used as the tool-name prefix.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Performs the `initialize` / `notifications/initialized` handshake.
    async fn initialize(&self) -> Result<Value, ToolError> {
        let result = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": { "name": "quench", "version": env!("CARGO_PKG_VERSION") },
                }),
            )
            .await?;
        // The spec requires this notification before any other request.
        negotiated_revision(&result, &self.name)?;
        self.notify("notifications/initialized", json!({})).await?;
        Ok(result)
    }

    /// Lists the server's tools.
    pub async fn list_tools(&self) -> Result<Vec<McpToolInfo>, ToolError> {
        list_tool_pages(|params| self.request("tools/list", params)).await
    }

    /// Calls one tool and flattens its content blocks into text.
    pub async fn call_tool(
        &self,
        tool: &str,
        arguments: Value,
    ) -> Result<McpCallResult, ToolError> {
        let result = self
            .request(
                "tools/call",
                json!({ "name": tool, "arguments": arguments }),
            )
            .await?;
        Ok(call_result_from(&result))
    }

    /// Sends a request and waits for the matching response id.
    async fn request(&self, method: &str, params: Value) -> Result<Value, ToolError> {
        timeout(
            MCP_REQUEST_TIMEOUT,
            self.exchange(method, params, &AtomicU64::new(0)),
        )
        .await
        .map_err(|_| {
            ToolError::Execution(format!(
                "MCP server `{}` timed out during `{method}`",
                self.name
            ))
        })?
    }

    async fn exchange(
        &self,
        method: &str,
        params: Value,
        sent: &AtomicU64,
    ) -> Result<Value, ToolError> {
        // Own stdout before writing; otherwise concurrent sessions can discard each other's replies.
        let mut reader = self.stdout.lock().await;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let payload = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.write_line(&payload).await?;
        sent.store(id, Ordering::Relaxed);

        loop {
            // StdioFrames retains partial data across cancelled readers.
            let Some(line) = reader.next_line().await.map_err(|error| {
                ToolError::Execution(format!(
                    "MCP server `{}` could not read output during `{method}`: {error}",
                    self.name
                ))
            })?
            else {
                let status = self
                    .child
                    .lock()
                    .await
                    .try_wait()
                    .ok()
                    .flatten()
                    .and_then(|s| s.code())
                    .map(|n| format!(" (exit code {n})"))
                    .unwrap_or_default();
                let hint = self
                    .stderr_status
                    .borrow()
                    .unwrap_or("Check the launcher, arguments and required environment variables.");
                return Err(ToolError::Execution(format!(
                    "MCP server `{}` exited during `{method}`{status}. {hint}",
                    self.name
                )));
            };
            let Ok(message) = serde_json::from_slice::<Value>(&line) else {
                // Tolerate noisy servers without forwarding arbitrary stdout into logs.
                continue;
            };
            // Requests use a separate id space and can collide with ours.
            if let (Some(method), Some(remote_id)) = (message.get("method"), message.get("id")) {
                let reply = if method == "ping" {
                    json!({"jsonrpc":"2.0","id":remote_id,"result":{}})
                } else {
                    json!({"jsonrpc":"2.0","id":remote_id,"error":{"code":-32601,"message":"Method not supported"}})
                };
                self.write_line(&reply).await?;
                continue;
            }
            // Responses carry our id; notifications have no id and are skipped.
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            return frame_result(&message, &self.name, method);
        }
    }

    /// Sends a notification (no id, no response).
    async fn notify(&self, method: &str, params: Value) -> Result<(), ToolError> {
        self.write_line(&json!({ "jsonrpc": "2.0", "method": method, "params": params }))
            .await
    }

    /// Writes one newline-delimited JSON frame.
    async fn write_line(&self, payload: &Value) -> Result<(), ToolError> {
        let mut line = serde_json::to_string(payload).map_err(|error| {
            ToolError::InvalidInput(format!("could not encode request: {error}"))
        })?;
        line.push('\n');
        let mut stdin = self.stdin.lock().await;
        // A cancelled write_all may have sent a partial JSON line. Never append an
        // unrelated request to it; require a fresh connection instead.
        if stdin.1 {
            return Err(ToolError::Execution(format!(
                "MCP server `{}` input was interrupted. Reconnect before retrying.",
                self.name
            )));
        }
        stdin.1 = true;
        stdin.0.write_all(line.as_bytes()).await.map_err(|error| {
            ToolError::Execution(format!("MCP server `{}` pipe closed: {error}", self.name))
        })?;
        stdin.0.flush().await.map_err(|error| {
            ToolError::Execution(format!("MCP server `{}` pipe closed: {error}", self.name))
        })?;
        stdin.1 = false;
        Ok(())
    }

    /// Terminates the server process.
    pub async fn shutdown(&self) {
        let mut child = self.child.lock().await;
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
}

/// A live HTTP connection to one remote MCP server.
///
/// Every request is one JSON-RPC message posted to the endpoint. The server may answer
/// with a single `application/json` document or with a `text/event-stream` frame stream;
/// both are decoded here. When the server announces an `Mcp-Session-Id` it is remembered
/// and echoed on every later request, which is how the specification keeps a stateless
/// transport session-scoped.
pub struct McpHttpServer {
    name: String,
    url: String,
    headers: BTreeMap<String, String>,
    client: reqwest::Client,
    oauth: Option<Arc<McpOAuthGrant>>,
    session_id: StdMutex<Option<String>>,
    revision: std::sync::OnceLock<&'static str>,
    next_id: AtomicU64,
}

impl std::fmt::Debug for McpHttpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Header values are credentials (`authorization`, cookies): print names only.
        f.debug_struct("McpHttpServer")
            .field("name", &self.name)
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl McpHttpServer {
    /// Validates the config, performs the `initialize` handshake and returns the live
    /// connection.
    ///
    /// Fails when [`McpServerConfig::url`] is absent (that is a stdio server) or when the
    /// endpoint does not answer within [`MCP_HANDSHAKE_TIMEOUT`].
    pub async fn connect(config: &McpServerConfig) -> Result<Self, ToolError> {
        Self::connect_with_grant(config, None).await
    }

    async fn connect_with_grant(
        config: &McpServerConfig,
        oauth: Option<Arc<McpOAuthGrant>>,
    ) -> Result<Self, ToolError> {
        config.validate()?;
        let oauth = oauth.filter(|grant| grant.matches(config));
        if config.oauth_enabled && oauth.is_none() {
            return Err(ToolError::Execution("MCP OAuth sign-in required".into()));
        }
        let url = config
            .url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .ok_or_else(|| {
                ToolError::InvalidInput(format!(
                    "MCP server `{}` has no url: use McpServer::connect for stdio servers",
                    config.name
                ))
            })?;
        // Custom headers and the endpoint query may carry credentials.
        let builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
        let client = builder.build().map_err(|error| {
            ToolError::Execution(format!(
                "could not build an HTTP client for MCP server `{}`: {error}",
                config.name
            ))
        })?;

        let server = Self {
            name: config.name.clone(),
            url: url.to_string(),
            headers: config.headers.clone(),
            client,
            oauth,
            session_id: StdMutex::new(None),
            revision: std::sync::OnceLock::new(),
            next_id: AtomicU64::new(1),
        };

        timeout(MCP_HANDSHAKE_TIMEOUT, server.initialize())
            .await
            .map_err(|_| {
                ToolError::InvalidInput(format!(
                    "MCP server `{}` did not answer `initialize` within {}s",
                    config.name,
                    MCP_HANDSHAKE_TIMEOUT.as_secs()
                ))
            })??;

        Ok(server)
    }

    /// Server name used as the tool-name prefix.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Endpoint every request is posted to.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Session id announced by the server, if it uses sessions.
    pub fn session_id(&self) -> Option<String> {
        match self.session_id.lock() {
            Ok(slot) => slot.clone(),
            // A poisoned lock only means a reader panicked; the id is still valid.
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Lists the server's tools.
    pub async fn list_tools(&self) -> Result<Vec<McpToolInfo>, ToolError> {
        list_tool_pages(|params| self.request("tools/list", params)).await
    }

    /// Calls one tool and flattens its content blocks into text.
    pub async fn call_tool(
        &self,
        tool: &str,
        arguments: Value,
    ) -> Result<McpCallResult, ToolError> {
        let result = self
            .request(
                "tools/call",
                json!({ "name": tool, "arguments": arguments }),
            )
            .await?;
        Ok(call_result_from(&result))
    }

    /// Ends the session.
    ///
    /// Nothing needs killing: HTTP owns no child process and no long-lived socket, and
    /// every in-flight request dies with its own timeout. The method exists so
    /// [`connect_all`] can shut both transports down uniformly.
    pub async fn shutdown(&self) {}

    /// Performs the `initialize` / `notifications/initialized` handshake.
    async fn initialize(&self) -> Result<Value, ToolError> {
        let result = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": { "name": "quench", "version": env!("CARGO_PKG_VERSION") },
                }),
            )
            .await?;
        // The spec requires this notification before any other request.
        let version = negotiated_revision(&result, &self.name)?;
        let _ = self.revision.set(version);
        self.notify("notifications/initialized", json!({})).await?;
        Ok(result)
    }

    /// Posts one JSON-RPC request and returns its `result`, bounded by
    /// [`MCP_REQUEST_TIMEOUT`].
    async fn request(&self, method: &str, params: Value) -> Result<Value, ToolError> {
        timeout(
            MCP_REQUEST_TIMEOUT,
            self.exchange(method, params, &AtomicU64::new(0)),
        )
        .await
        .map_err(|_| {
            ToolError::Execution(format!(
                "MCP server `{}` timed out during `{method}`",
                self.name
            ))
        })?
    }

    async fn exchange(
        &self,
        method: &str,
        params: Value,
        sent: &AtomicU64,
    ) -> Result<Value, ToolError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let payload = json!({ "jsonrpc": "2.0", "id": id, "method":method, "params":params });
        sent.store(id, Ordering::Relaxed);
        let response = self.post(&payload, method).await?;
        self.decode(response, id, method).await
    }

    /// A rejected initialized notification means the session is not ready.
    async fn notify(&self, method: &str, params: Value) -> Result<(), ToolError> {
        let response = self
            .post(
                &json!({ "jsonrpc":"2.0", "method":method, "params":params }),
                method,
            )
            .await?;
        self.check_status(response.status(), method)
    }

    fn check_status(&self, status: reqwest::StatusCode, method: &str) -> Result<(), ToolError> {
        if status.is_success() {
            return Ok(());
        }
        // An endpoint may echo credentials in its response body: report status only.
        let hint = match status.as_u16() {
            401 if self.oauth.is_some() => " Sign in to the MCP server again.",
            401 => {
                " Authentication required. Configure the server's authorization header or OAuth sign-in."
            }
            403 => " Access denied. Check the account and granted scopes.",
            404 if self.session_id().is_some() => {
                " The session or endpoint is no longer available. Reconnect before retrying."
            }
            404 | 405 => {
                " Check that the URL is a Streamable HTTP MCP endpoint, not a legacy SSE endpoint."
            }
            300..=399 => {
                " Configure the final endpoint URL directly; credentials are not forwarded across redirects."
            }
            _ => "",
        };
        Err(ToolError::Execution(format!(
            "MCP server `{}` answered `{method}` with HTTP {}.{hint}",
            self.name,
            status.as_u16()
        )))
    }

    /// Posts `payload` and returns the raw response, remembering any session id.
    async fn post(&self, payload: &Value, method: &str) -> Result<reqwest::Response, ToolError> {
        let body = serde_json::to_string(payload).map_err(|error| {
            ToolError::InvalidInput(format!("could not encode an MCP request: {error}"))
        })?;
        let mut request = self
            .client
            .post(&self.url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(body);
        // Version negotiation happens inside InitializeRequest. Sending a not-yet-agreed
        // header here can make an older HTTP server reject the handshake before negotiation.
        if let Some(version) = self.revision.get() {
            request = request.header("mcp-protocol-version", *version);
        }
        for (key, value) in &self.headers {
            if [
                "mcp-protocol-version",
                "mcp-session-id",
                "accept",
                "content-type",
                "content-length",
                "host",
            ]
            .iter()
            .any(|reserved| key.eq_ignore_ascii_case(reserved))
                || (self.oauth.is_some() && key.eq_ignore_ascii_case("authorization"))
            {
                continue;
            }
            request = request.header(key.as_str(), value.as_str());
        }
        if let Some(session) = self.session_id() {
            request = request.header("mcp-session-id", session);
        }
        let send_error = |error: reqwest::Error| {
            ToolError::Execution(format!(
                "MCP server `{}` is unreachable for `{method}`: {}",
                self.name,
                error.without_url()
            ))
        };
        let response = if let Some(oauth) = &self.oauth {
            let bearer = oauth.authorization(None).await?;
            let retry = request.try_clone();
            let first = request
                .header("authorization", bearer.clone())
                .send()
                .await
                .map_err(send_error)?;
            if first.status() == reqwest::StatusCode::UNAUTHORIZED {
                if let Some(retry) = retry {
                    let refreshed = oauth.authorization(Some(&bearer)).await?;
                    retry
                        .header("authorization", refreshed)
                        .send()
                        .await
                        .map_err(send_error)?
                } else {
                    first
                }
            } else {
                first
            }
        } else {
            request.send().await.map_err(send_error)?
        };

        // Servers that use sessions announce the id once; later requests must echo it.
        let announced = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        if let Some(session) =
            announced.filter(|_| method == "initialize" && response.status().is_success())
        {
            self.remember_session(session);
        }
        Ok(response)
    }

    /// Stores the session id announced by the server.
    fn remember_session(&self, session: String) {
        match self.session_id.lock() {
            Ok(mut slot) => *slot = Some(session),
            Err(poisoned) => *poisoned.into_inner() = Some(session),
        }
    }

    /// Decodes one response, honouring `text/event-stream` framing.
    async fn decode(
        &self,
        mut response: reqwest::Response,
        id: u64,
        method: &str,
    ) -> Result<Value, ToolError> {
        let status = response.status();
        let event_stream = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .map(|value| value.to_ascii_lowercase())
            .is_some_and(|value| value.contains("text/event-stream"));
        self.check_status(status, method)?;
        if event_stream {
            self.read_event_stream(&mut response, id, method).await
        } else {
            self.read_json_body(response, id, method).await
        }
    }

    /// Reads a plain `application/json` response body.
    async fn read_json_body(
        &self,
        mut response: reqwest::Response,
        id: u64,
        method: &str,
    ) -> Result<Value, ToolError> {
        let mut body = Vec::new();
        while let Some(bytes) = response.chunk().await.map_err(|_| {
            ToolError::Execution(format!(
                "MCP server `{}` broke its `{method}` response body",
                self.name
            ))
        })? {
            if body.len() + bytes.len() > MAX_FRAME_BYTES {
                return Err(ToolError::Execution(format!(
                    "MCP server `{}` response exceeds {MAX_FRAME_BYTES} bytes",
                    self.name
                )));
            }
            body.extend_from_slice(&bytes);
        }
        let trimmed = body.trim_ascii();
        if trimmed.is_empty() {
            return Err(ToolError::Execution(format!(
                "MCP server `{}` sent an empty `{method}` response",
                self.name
            )));
        }
        let message: Value = serde_json::from_slice(trimmed).map_err(|error| {
            ToolError::Execution(format!(
                "MCP server `{}` sent a malformed `{method}` response: {error}",
                self.name
            ))
        })?;
        if message.get("method").is_some() || message.get("id").and_then(Value::as_u64) != Some(id)
        {
            return Err(ToolError::Execution(format!(
                "MCP server `{}` answered `{method}` with the wrong request id",
                self.name
            )));
        }
        frame_result(&message, &self.name, method)
    }

    /// Reads a `text/event-stream` body line by line and keeps the last frame that
    /// answers `id`.
    ///
    /// Servers interleave notifications with the answer, so frames are matched by id.
    /// The stream is abandoned as soon as an answer arrives: a server that keeps the
    /// connection open would otherwise hang the turn.
    async fn read_event_stream(
        &self,
        response: &mut reqwest::Response,
        id: u64,
        method: &str,
    ) -> Result<Value, ToolError> {
        let mut line = Vec::new();
        let mut event = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| {
            ToolError::Execution(format!(
                "MCP server `{}` broke the `{method}` event stream",
                self.name
            ))
        })? {
            for part in chunk.split_inclusive(|b| *b == b'\n') {
                if line.len() + event.len() + part.len() > MAX_FRAME_BYTES {
                    return Err(ToolError::Execution(format!(
                        "MCP event exceeds {MAX_FRAME_BYTES} bytes"
                    )));
                }
                line.extend_from_slice(part);
                if line.last() != Some(&b'\n') {
                    continue;
                }
                let data = line.strip_suffix(b"\n").unwrap_or(&line);
                let data = data.strip_suffix(b"\r").unwrap_or(data);
                if data.is_empty() {
                    if let Some(result) = sse_result(&event, id, &self.name, method)? {
                        return Ok(result);
                    }
                    event.clear();
                } else if let Some(data) = data.strip_prefix(b"data:") {
                    event.extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
                    event.push(b'\n');
                }
                line.clear();
            }
        }
        Err(ToolError::Execution(format!(
            "MCP server `{}` closed the `{method}` event stream without answering",
            self.name
        )))
    }
}

/// Result of one MCP tool call.
#[derive(Debug, Clone, PartialEq)]
pub struct McpCallResult {
    /// Flattened textual content.
    pub content: String,
    /// Whether the server flagged the result as an error.
    pub is_error: bool,
}

async fn list_tool_pages<F, Fut>(mut request: F) -> Result<Vec<McpToolInfo>, ToolError>
where
    F: FnMut(Value) -> Fut,
    Fut: std::future::Future<Output = Result<Value, ToolError>>,
{
    let mut tools = Vec::new();
    let mut params = json!({});
    let mut seen = std::collections::HashSet::new();
    for _ in 0..64 {
        let page = request(params).await?;
        let entries = page.get("tools").and_then(Value::as_array).ok_or_else(|| {
            ToolError::Execution("Invalid MCP tools/list response: missing tools array".into())
        })?;
        if tools.len() + entries.len() > 4096 {
            return Err(ToolError::Execution(
                "MCP tool list exceeds the discovery limit".into(),
            ));
        }
        tools.extend(tool_infos_from(&page));
        match page.get("nextCursor") {
            None | Some(Value::Null) => return Ok(tools),
            Some(Value::String(cursor)) if !cursor.is_empty() && seen.insert(cursor.clone()) => {
                params = json!({"cursor":cursor});
            }
            _ => {
                return Err(ToolError::Execution(
                    "Invalid or repeated MCP tools/list cursor".into(),
                ));
            }
        }
    }
    Err(ToolError::Execution("Too many MCP tools/list pages".into()))
}

/// Builds [`McpToolInfo`] values from a `tools/list` result.
fn tool_infos_from(result: &Value) -> Vec<McpToolInfo> {
    let Some(tools) = result.get("tools").and_then(Value::as_array) else {
        return Vec::new();
    };
    tools
        .iter()
        .filter_map(|tool| {
            let name = tool.get("name").and_then(Value::as_str)?.to_string();
            Some(McpToolInfo {
                name,
                description: tool
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                input_schema: tool
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
            })
        })
        .collect()
}

/// Builds an [`McpCallResult`] from a `tools/call` result.
fn call_result_from(result: &Value) -> McpCallResult {
    McpCallResult {
        content: {
            let content = flatten_content(result.get("content"));
            if content.is_empty()
                && let Some(structured) = result.get("structuredContent")
            {
                clamp_result(&structured.to_string())
            } else {
                content
            }
        },
        is_error: result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

/// Turns one JSON-RPC response message into its `result` or the server's error.
fn frame_result(message: &Value, server: &str, method: &str) -> Result<Value, ToolError> {
    if message["jsonrpc"] != "2.0" {
        return Err(ToolError::Execution(format!(
            "MCP server `{server}` returned invalid JSON-RPC for `{method}`"
        )));
    }
    if let Some(error) = message.get("error") {
        // Untrusted server messages can contain authorization headers or parameters.
        let code = error
            .get("code")
            .and_then(Value::as_i64)
            .map_or_else(String::new, |n| format!(" (JSON-RPC {n})"));
        return Err(ToolError::Execution(format!(
            "MCP server `{server}` rejected `{method}`{code}"
        )));
    }
    message.get("result").cloned().ok_or_else(|| {
        ToolError::Execution(format!(
            "MCP server `{server}` returned no result for `{method}`"
        ))
    })
}

fn sse_result(
    data: &[u8],
    id: u64,
    server: &str,
    method: &str,
) -> Result<Option<Value>, ToolError> {
    if data.trim_ascii().is_empty() {
        return Ok(None);
    }
    let message: Value = serde_json::from_slice(data).map_err(|_| {
        ToolError::Execution(format!(
            "MCP server `{server}` sent malformed JSON in `{method}` event stream"
        ))
    })?;
    if message.get("id").and_then(Value::as_u64) != Some(id) || message.get("method").is_some() {
        return Ok(None);
    }
    frame_result(&message, server, method).map(Some)
}

/// Flattens MCP content blocks into model-readable text.
///
/// Text blocks are concatenated; non-text blocks (`image`, `resource`) are named so
/// the model knows something exists that Quench does not render yet, instead of
/// silently believing the result was empty.
fn flatten_content(content: Option<&Value>) -> String {
    let Some(blocks) = content.and_then(Value::as_array) else {
        return String::new();
    };
    let mut parts = Vec::new();
    for block in blocks {
        let kind = block
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "text" => {
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    parts.push(text.to_string());
                }
            }
            other => parts.push(format!("[{other} content omitted]")),
        }
    }
    clamp_result(&parts.join("\n"))
}

/// Bounds a result so one MCP tool cannot flood the context window.
fn clamp_result(text: &str) -> String {
    if text.chars().count() <= MCP_MAX_RESULT_CHARS {
        return text.to_string();
    }
    let kept: String = text.chars().take(MCP_MAX_RESULT_CHARS).collect();
    format!("{kept}\n\n[result truncated at {MCP_MAX_RESULT_CHARS} characters]")
}

/// The model-facing tool name for one MCP tool: `mcp_<server>_<tool>`.
pub fn mcp_tool_name(server: &str, tool: &str) -> String {
    let sanitised: String = tool
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    format!("mcp_{server}_{sanitised}")
}

/// One live MCP connection, whichever transport it uses.
#[derive(Clone, Debug)]
pub enum McpConnection {
    /// Newline-delimited JSON-RPC over a spawned child process.
    Stdio(Arc<McpServer>),
    /// JSON-RPC over HTTP `POST`.
    Http(Arc<McpHttpServer>),
}

impl McpConnection {
    /// Server name, used as the `mcp_<server>_<tool>` prefix.
    pub fn name(&self) -> &str {
        match self {
            Self::Stdio(server) => server.name(),
            Self::Http(server) => server.name(),
        }
    }

    /// Transport label used in approvals and logs.
    ///
    /// The approval dialog is the only place a user learns that a tool call leaves the
    /// machine, so the label never lies about it.
    pub fn transport(&self) -> &'static str {
        match self {
            Self::Stdio(_) => "stdio",
            Self::Http(_) => "http",
        }
    }

    /// Lists the tools the server announces.
    pub async fn list_tools(&self) -> Result<Vec<McpToolInfo>, ToolError> {
        match self {
            Self::Stdio(server) => server.list_tools().await,
            Self::Http(server) => server.list_tools().await,
        }
    }

    /// Calls one tool on the server.
    pub async fn call_tool(
        &self,
        tool: &str,
        arguments: Value,
    ) -> Result<McpCallResult, ToolError> {
        match self {
            Self::Stdio(server) => server.call_tool(tool, arguments).await,
            Self::Http(server) => server.call_tool(tool, arguments).await,
        }
    }

    /// Closes the connection: kills the child process, or nothing for HTTP.
    pub async fn shutdown(&self) {
        match self {
            Self::Stdio(server) => server.shutdown().await,
            Self::Http(server) => server.shutdown().await,
        }
    }
}

/// An MCP tool exposed through the [`Tool`] trait.
pub struct McpTool {
    connection: StdMutex<Option<McpConnection>>,
    server: String,
    transport: &'static str,
    revoked: tokio_util::sync::CancellationToken,
    info: McpToolInfo,
    name: String,
}

impl std::fmt::Debug for McpTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpTool")
            .field("name", &self.name)
            .field("server", &self.server.as_str())
            .field("transport", &self.transport)
            .finish()
    }
}

impl McpTool {
    /// Wraps one stdio server tool.
    pub fn new(server: Arc<McpServer>, info: McpToolInfo) -> Self {
        Self::with_connection(McpConnection::Stdio(server), info)
    }

    /// Wraps one remote (HTTP) server tool.
    pub fn from_http(server: Arc<McpHttpServer>, info: McpToolInfo) -> Self {
        Self::with_connection(McpConnection::Http(server), info)
    }

    /// Wraps one server tool over an already established connection.
    pub fn with_connection(connection: McpConnection, info: McpToolInfo) -> Self {
        let name = mcp_tool_name(connection.name(), &info.name);
        Self {
            server: connection.name().to_owned(),
            transport: connection.transport(),
            connection: StdMutex::new(Some(connection)),
            revoked: Default::default(),
            info,
            name,
        }
    }

    /// Stable owner identity; qualified tool names are not reversible.
    pub fn server_name(&self) -> &str {
        &self.server
    }

    /// Fail closed for all registries, drop idle connections and cancel in-flight requests.
    pub fn revoke(&self) {
        self.revoked.cancel();
        self.connection
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }

    fn current_connection(&self) -> Result<McpConnection, ToolError> {
        self.connection
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| {
                ToolError::Execution(
                    "MCP server disabled or reconfigured; start a new session for updated tools"
                        .into(),
                )
            })
    }

    /// Model-facing description, prefixed with its origin so the model can tell two
    /// similarly named tools apart.
    fn described(&self) -> String {
        let origin = format!("[MCP: {}] ", self.server.as_str());
        if self.info.description.trim().is_empty() {
            origin.trim_end().to_string()
        } else {
            format!("{origin}{}", self.info.description.trim())
        }
    }
}

#[async_trait]
impl Tool for McpTool {
    fn needs_cancel_cleanup(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.clone(),
            description: self.described(),
            parameters_schema: self.info.input_schema.clone(),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        self.current_connection()?;
        // MCP servers are arbitrary third-party code, so every call is approved.
        Ok(ToolPreparation::NeedsExecutionApproval {
            summary: format!("{} `{}`", self.name, self.info.name),
            detail: json!({
                "server": self.server.as_str(),
                "transport": self.transport,
                "tool": self.info.name,
                "arguments": input,
            }),
        })
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let sent = AtomicU64::new(0);
        let connection = self.current_connection()?;
        let params = json!({"name": self.info.name, "arguments":input});
        let call = async {
            match &connection {
                McpConnection::Stdio(server) => server.exchange("tools/call", params, &sent).await,
                McpConnection::Http(server) => server.exchange("tools/call", params, &sent).await,
            }
        };
        let outcome = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
            _ = self.revoked.cancelled() => Err(ToolError::Cancelled),
            result = timeout(MCP_REQUEST_TIMEOUT, call) => result.map_err(|_| ToolError::Execution(format!("MCP tool `{}` timed out", self.name))),
        };
        let result = match outcome {
            Ok(response) => call_result_from(&response?),
            Err(reason) => {
                // No replay: an interrupted call may already have changed the remote system.
                let id = sent.load(Ordering::Relaxed);
                if id != 0 {
                    let params = json!({"requestId":id});
                    let _ = timeout(Duration::from_millis(400), async {
                        match &connection {
                            McpConnection::Stdio(server) => {
                                server.notify("notifications/cancelled", params).await
                            }
                            McpConnection::Http(server) => {
                                server.notify("notifications/cancelled", params).await
                            }
                        }
                    })
                    .await;
                }
                return Err(reason);
            }
        };

        let content = if result.content.is_empty() {
            "(the MCP tool returned no content)".to_string()
        } else {
            result.content
        };
        Ok(ToolOutput {
            content,
            is_error: result.is_error,
            metadata: Some(json!({
                "mcp_server": self.server.as_str(),
                "mcp_tool": self.info.name,
                "mcp_transport": self.transport,
            })),
        })
    }
}

/// Connects every configured server and returns all of their tools.
///
/// The transport follows the config: a [`McpServerConfig::url`] selects HTTP, otherwise
/// the server is spawned over stdio. A server that fails to connect is reported in the
/// returned error list instead of aborting the whole batch, so one broken configuration
/// cannot disable every other MCP tool.
pub async fn connect_all(
    configs: &[McpServerConfig],
) -> (Vec<McpConnection>, Vec<McpTool>, Vec<(String, ToolError)>) {
    connect_all_authenticated(configs, &std::collections::HashMap::new()).await
}

/// Connects configured MCP servers with transient OAuth grants, when present.
pub async fn connect_all_authenticated(
    configs: &[McpServerConfig],
    oauth: &std::collections::HashMap<String, Arc<McpOAuthGrant>>,
) -> (Vec<McpConnection>, Vec<McpTool>, Vec<(String, ToolError)>) {
    let mut connections = Vec::new();
    let mut tools = Vec::new();
    let mut failures = Vec::new();

    for config in configs {
        if config.disabled {
            continue;
        }
        let connection = match connect_one(config, oauth.get(&config.name).cloned()).await {
            Ok(connection) => connection,
            Err(error) => {
                failures.push((config.name.clone(), error));
                continue;
            }
        };
        let discovered = timeout(MCP_HANDSHAKE_TIMEOUT, connection.list_tools())
            .await
            .unwrap_or_else(|_| {
                Err(ToolError::Execution(format!(
                    "MCP server `{}` timed out during `tools/list`",
                    config.name
                )))
            });
        match discovered {
            Ok(infos) => {
                for info in infos {
                    let qualified = mcp_tool_name(&config.name, &info.name);
                    if config
                        .disabled_tools
                        .iter()
                        .any(|d| d == &info.name || d == &qualified)
                    {
                        continue;
                    }
                    tools.push(McpTool::with_connection(connection.clone(), info));
                }
                connections.push(connection);
            }
            Err(error) => {
                failures.push((config.name.clone(), error));
                connection.shutdown().await;
            }
        }
    }

    (connections, tools, failures)
}

/// Connects one config over the transport its fields describe.
async fn connect_one(
    config: &McpServerConfig,
    grant: Option<Arc<McpOAuthGrant>>,
) -> Result<McpConnection, ToolError> {
    if config.is_http() {
        let server = McpHttpServer::connect_with_grant(config, grant).await?;
        Ok(McpConnection::Http(Arc::new(server)))
    } else {
        let server = McpServer::connect(config).await?;
        Ok(McpConnection::Stdio(Arc::new(server)))
    }
}

/// RFC 8414 OAuth 2.0 Authorization Server metadata discovered from an HTTP MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpOAuthMetadata {
    /// Issuer URL.
    #[serde(default)]
    pub issuer: String,
    /// Browser authorization endpoint.
    pub authorization_endpoint: String,
    /// Token exchange endpoint.
    pub token_endpoint: String,
    /// Optional dynamic client registration endpoint.
    #[serde(default)]
    pub registration_endpoint: Option<String>,
    /// Supported scopes, if advertised.
    #[serde(default)]
    pub scopes_supported: Vec<String>,
}

/// RFC 7636 PKCE verifier + `S256` challenge pair for browser OAuth flows.
#[derive(Clone, PartialEq, Eq)]
pub struct PkcePair {
    /// Secret code verifier sent during token exchange.
    pub verifier: String,
    /// Base64URL-no-pad SHA-256 challenge sent in the authorization URL.
    pub challenge: String,
}

/// Derives a PKCE `S256` challenge from `verifier` (RFC 7636 §4.2).
pub fn derive_pkce_s256(verifier: &str) -> PkcePair {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(verifier.as_bytes());
    PkcePair {
        verifier: verifier.to_string(),
        challenge: base64url_no_pad(&digest),
    }
}

fn base64url_no_pad(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        }
    }
    out
}

/// Discovers `/.well-known/oauth-authorization-server` metadata for an HTTP MCP endpoint.
pub async fn discover_mcp_oauth_metadata(server_url: &str) -> Result<McpOAuthMetadata, ToolError> {
    let parsed = reqwest::Url::parse(server_url.trim())
        .map_err(|e| ToolError::InvalidInput(format!("invalid MCP url `{server_url}`: {e}")))?;
    let origin = parsed.origin().ascii_serialization();
    let well_known = format!("{origin}/.well-known/oauth-authorization-server");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| ToolError::InvalidInput(format!("http client: {e}")))?;
    let resp = client
        .get(&well_known)
        .send()
        .await
        .map_err(|e| ToolError::Execution(format!("OAuth discovery failed: {e}")))?;
    if !resp.status().is_success() {
        return Err(ToolError::Execution(format!(
            "OAuth metadata endpoint returned HTTP {}",
            resp.status().as_u16()
        )));
    }
    resp.json::<McpOAuthMetadata>()
        .await
        .map_err(|e| ToolError::Execution(format!("invalid OAuth metadata JSON: {e}")))
}

/// Builds a browser authorization URL for an OAuth 2.0 + PKCE flow.
pub fn build_mcp_oauth_authorize_url(
    meta: &McpOAuthMetadata,
    client_id: &str,
    redirect_uri: &str,
    scope: &str,
    state: &str,
    pkce: &PkcePair,
) -> Result<String, ToolError> {
    let mut url = reqwest::Url::parse(&meta.authorization_endpoint)
        .map_err(|e| ToolError::InvalidInput(format!("invalid authorization_endpoint: {e}")))?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("response_type", "code");
        pairs.append_pair("client_id", client_id);
        pairs.append_pair("redirect_uri", redirect_uri);
        if !scope.trim().is_empty() {
            pairs.append_pair("scope", scope.trim());
        }
        pairs.append_pair("state", state);
        pairs.append_pair("code_challenge", &pkce.challenge);
        pairs.append_pair("code_challenge_method", "S256");
    }
    Ok(url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    use tempfile::TempDir;
    use tokio::io::AsyncReadExt;
    use tokio::net::{TcpListener, TcpStream};

    use crate::sandbox::WorkspaceRoot;

    #[test]
    fn management_metadata_and_write_only_credentials_never_copy_to_a_new_target() {
        let old = McpServerConfig::http(
            "docs",
            "https://user:pass@example.invalid:8443/private/token?key=hidden",
            [("Authorization", "private")],
        );
        assert_eq!(old.management_target(), "https://example.invalid:8443");
        let mut same = old.clone();
        same.headers.clear();
        same.apply_management_credentials(Some(&old), "").unwrap();
        assert_eq!(same.headers, old.headers);
        let mut other = same.clone().with_url("https://elsewhere.invalid/");
        assert_eq!(
            other.apply_management_credentials(Some(&old), ""),
            Err("changed_target")
        );
        other
            .apply_management_credentials(Some(&old), "{}")
            .unwrap();
        assert!(other.headers.is_empty());
        assert!(
            other
                .apply_management_credentials(Some(&old), "{bad")
                .is_err()
        );
        let local =
            McpServerConfig::new("local", "npx", ["fixture-1"]).with_env("TOKEN", "private");
        let mut changed = McpServerConfig::new("local", "npx", ["fixture-2"]);
        assert_eq!(
            changed.apply_management_credentials(Some(&local), ""),
            Err("changed_target")
        );
    }

    #[tokio::test]
    async fn disabled_existing_mcp_handle_rejects_prepared_call_without_contacting_server() {
        // Deliberately never connect, resolve a hostname or start a process.
        let server = Arc::new(McpHttpServer {
            name: "dummy".into(),
            url: String::new(),
            headers: Default::default(),
            client: reqwest::Client::new(),
            oauth: None,
            session_id: Default::default(),
            revision: Default::default(),
            next_id: AtomicU64::new(1),
        });
        let weak = Arc::downgrade(&server);
        let tool = McpTool::from_http(
            server,
            McpToolInfo {
                name: "echo".into(),
                description: String::new(),
                input_schema: json!({}),
            },
        );
        let temp = TempDir::new().unwrap();
        let ctx = ToolContext {
            call_id: "test".into(),
            workspace: WorkspaceRoot::new(temp.path()).unwrap(),
            cancel: Default::default(),
            output_tx: None,
        };
        let approval = tool.prepare(&json!({}), &ctx).await.unwrap();
        tool.revoke();
        assert!(
            weak.upgrade().is_none(),
            "idle connection retained after disable"
        );
        assert!(tool.prepare(&json!({}), &ctx).await.is_err());
        assert!(tool.execute(json!({}), approval, &ctx).await.is_err());
    }

    /// Path to the fake MCP server script written by [`fake_server`].
    struct FakeServer {
        _dir: TempDir,
        script: std::path::PathBuf,
    }

    /// Writes a minimal Python MCP server that answers the three methods we use.
    ///
    /// The script is plain ASCII so it can be written from any locale.
    fn fake_server() -> FakeServer {
        let dir = TempDir::new().expect("temp dir");
        let script = dir.path().join("server.py");
        let body = r#"
import json, sys

def send(payload):
    sys.stdout.write(json.dumps(payload) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    message = json.loads(line)
    method = message.get("method")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": message["id"], "result": {
            "protocolVersion": "2024-11-05",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "fake", "version": "1.0"},
        }})
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        send({"jsonrpc": "2.0", "id": message["id"], "result": {"tools": [
            {"name": "echo", "description": "Echo text back",
             "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}},
            {"name": "boom", "description": "Always fails",
             "inputSchema": {"type": "object", "properties": {}}},
        ]}})
    elif method == "notifications/cancelled":
        with open(__file__ + ".cancelled", "w") as marker:
            marker.write(str(message["params"]["requestId"]))
    elif method == "tools/call":
        params = message.get("params", {})
        if params.get("name") == "hold":
            with open(__file__ + ".called", "w") as marker:
                marker.write(str(message["id"]))
            continue
        if params.get("name") == "boom":
            send({"jsonrpc": "2.0", "id": message["id"],
                  "result": {"isError": True, "content": [{"type": "text", "text": "nope"}]}})
        else:
            text = params.get("arguments", {}).get("text", "")
            send({"jsonrpc": "2.0", "id": message["id"], "result": {"content": [
                {"type": "text", "text": "echo: " + text},
                {"type": "image", "data": "..."},
            ]}})
    else:
        send({"jsonrpc": "2.0", "id": message.get("id"),
              "error": {"message": "unknown method"}})
"#;
        std::fs::write(&script, body).expect("write script");
        FakeServer { _dir: dir, script }
    }

    fn python_available() -> bool {
        std::process::Command::new("python")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    fn config_for(server: &FakeServer) -> McpServerConfig {
        McpServerConfig::new(
            "fake",
            "python",
            [server.script.to_string_lossy().to_string()],
        )
    }

    #[test]
    fn tool_names_are_namespaced_and_sanitised() {
        assert_eq!(
            mcp_tool_name("github", "create_issue"),
            "mcp_github_create_issue"
        );
        assert_eq!(
            mcp_tool_name("fs", "read.file"),
            "mcp_fs_read_file",
            "characters outside the safe set become underscores"
        );
    }

    #[tokio::test]
    async fn disabled_mcp_servers_do_not_spawn() {
        let mut config = McpServerConfig::new(
            "disabled",
            "quench-nonexistent-eval-program",
            std::iter::empty::<&str>(),
        );
        config.disabled = true;
        let (connections, tools, failures) = connect_all(&[config]).await;
        assert!(connections.is_empty() && tools.is_empty() && failures.is_empty());
    }

    #[test]
    fn server_names_are_validated_before_spawning() {
        assert!(is_valid_server_name("github"));
        assert!(is_valid_server_name("my-server_1"));
        assert!(!is_valid_server_name(""));
        assert!(!is_valid_server_name("has space"));
        assert!(!is_valid_server_name("sla/sh"));
        assert!(!is_valid_server_name(&"a".repeat(MAX_SERVER_NAME_LEN + 1)));

        let empty = McpServerConfig::new("ok", "   ", Vec::<String>::new());
        assert!(matches!(empty.validate(), Err(ToolError::InvalidInput(_))));
    }

    #[test]
    fn pkce_s256_matches_rfc7636_test_vector_and_builds_authorize_url() {
        // RFC 7636 Appendix B official test vector:
        let pkce = derive_pkce_s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
        assert_eq!(
            pkce.challenge,
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );

        let meta = McpOAuthMetadata {
            issuer: "https://auth.example.com".into(),
            authorization_endpoint: "https://auth.example.com/authorize".into(),
            token_endpoint: "https://auth.example.com/token".into(),
            registration_endpoint: None,
            scopes_supported: vec!["read".into()],
        };
        let url = build_mcp_oauth_authorize_url(
            &meta,
            "quench-cli",
            "http://127.0.0.1:43123/cb",
            "read",
            "st123",
            &pkce,
        )
        .unwrap();
        assert!(url.contains("code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"));
        assert!(url.contains("code_challenge_method=S256"));
    }

    #[test]
    fn content_blocks_are_flattened_and_bounded() {
        let content = json!([
            { "type": "text", "text": "first" },
            { "type": "text", "text": "second" },
            { "type": "image", "data": "..." },
        ]);
        let text = flatten_content(Some(&content));
        assert_eq!(text, "first\nsecond\n[image content omitted]");

        assert_eq!(flatten_content(None), "");

        let long = json!([{ "type": "text", "text": "x".repeat(MCP_MAX_RESULT_CHARS + 10) }]);
        let clamped = flatten_content(Some(&long));
        assert!(clamped.contains("result truncated"));
        assert!(clamped.chars().count() < MCP_MAX_RESULT_CHARS + 100);
    }

    #[tokio::test]
    async fn a_full_stdio_round_trip_lists_and_calls_tools() {
        if !python_available() {
            eprintln!("skipping: python is not installed");
            return;
        }
        let server = fake_server();
        let config = config_for(&server);
        let live = McpServer::connect(&config).await.expect("handshake");

        let infos = live.list_tools().await.expect("tools/list");
        assert_eq!(infos.len(), 2);
        assert_eq!(infos[0].name, "echo");
        assert_eq!(infos[0].description, "Echo text back");
        assert_eq!(infos[0].input_schema["type"], "object");

        let result = live
            .call_tool("echo", json!({ "text": "hello" }))
            .await
            .expect("tools/call");
        assert_eq!(result.content, "echo: hello\n[image content omitted]");
        assert!(!result.is_error);

        let failure = live.call_tool("boom", json!({})).await.expect("call");
        assert!(failure.is_error);

        live.shutdown().await;
    }

    #[tokio::test]
    async fn failed_launcher_stderr_gives_only_a_safe_category() {
        if !python_available() {
            eprintln!("skipping: python is not installed");
            return;
        }
        let script = "import sys,time; print('MODULE_NOT_FOUND private-token-marker',file=sys.stderr, flush=True); time.sleep(0.1); sys.exit(8)";
        let config = McpServerConfig::new("bad-launcher", "python", ["-c", script]);
        let err = McpServer::connect(&config).await.unwrap_err().to_string();
        assert!(
            err.contains("exited") && err.contains("required package or file"),
            "{err}"
        );
        assert!(!err.contains("private-token") && !format!("{config:?}").contains("private-token"));
    }

    #[tokio::test]
    async fn cancelled_stdio_call_notifies_server_and_next_call_is_usable() {
        if !python_available() {
            eprintln!("skipping: python is not installed");
            return;
        }
        let fixture = fake_server();
        let live = Arc::new(McpServer::connect(&config_for(&fixture)).await.unwrap());
        let ctx = ToolContext {
            call_id: "test".into(),
            workspace: WorkspaceRoot::new(fixture._dir.path()).unwrap(),
            cancel: tokio_util::sync::CancellationToken::new(),
            output_tx: None,
        };
        let cancel = ctx.cancel.clone();
        let tool = McpTool::new(
            live.clone(),
            McpToolInfo {
                name: "hold".into(),
                description: String::new(),
                input_schema: json!({"type":"object"}),
            },
        );
        let job = tokio::spawn(async move {
            let prep = tool.prepare(&json!({}), &ctx).await.unwrap();
            tool.execute(json!({}), prep, &ctx).await
        });
        let marker = fixture.script.with_extension("py.called");
        timeout(Duration::from_secs(3), async {
            while !marker.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await
            }
        })
        .await
        .unwrap();
        cancel.cancel();
        assert!(matches!(
            timeout(Duration::from_secs(1), job).await.unwrap().unwrap(),
            Err(ToolError::Cancelled)
        ));
        let (a, b) = tokio::join!(
            live.call_tool("echo", json!({"text":"a"})),
            live.call_tool("echo", json!({"text":"b"}))
        );
        assert!(
            a.unwrap().content.starts_with("echo: a") && b.unwrap().content.starts_with("echo: b")
        );
        assert_eq!(
            std::fs::read_to_string(marker).unwrap(),
            std::fs::read_to_string(fixture.script.with_extension("py.cancelled")).unwrap()
        );
        live.shutdown().await;
    }

    #[tokio::test]
    async fn an_mcp_tool_always_requires_approval() {
        if !python_available() {
            eprintln!("skipping: python is not installed");
            return;
        }
        let server = fake_server();
        let live = Arc::new(
            McpServer::connect(&config_for(&server))
                .await
                .expect("connect"),
        );
        let infos = live.list_tools().await.expect("tools");
        let tool = McpTool::new(Arc::clone(&live), infos[0].clone());

        let spec = tool.spec();
        assert_eq!(spec.name, "mcp_fake_echo");
        assert!(spec.description.starts_with("[MCP: fake]"));

        let temp = TempDir::new().expect("temp");
        let workspace = WorkspaceRoot::new(temp.path()).expect("root");
        let ctx = ToolContext {
            call_id: "c1".to_string(),
            workspace,
            cancel: tokio_util::sync::CancellationToken::new(),
            output_tx: None,
        };

        let preparation = tool
            .prepare(&json!({ "text": "hi" }), &ctx)
            .await
            .expect("prepare");
        match preparation {
            ToolPreparation::NeedsExecutionApproval { summary, detail } => {
                assert!(summary.contains("mcp_fake_echo"));
                assert_eq!(detail["server"], "fake");
                assert_eq!(detail["tool"], "echo");
                assert_eq!(detail["arguments"]["text"], "hi");
            }
            other => panic!("MCP calls must never auto-run: {other:?}"),
        }

        let output = tool
            .execute(json!({ "text": "hi" }), ToolPreparation::Ready, &ctx)
            .await
            .expect("execute");
        assert_eq!(output.content, "echo: hi\n[image content omitted]");
        assert_eq!(
            output.metadata.as_ref().expect("metadata")["mcp_server"],
            "fake"
        );

        live.shutdown().await;
    }

    #[tokio::test]
    async fn a_broken_server_does_not_disable_the_others() {
        if !python_available() {
            eprintln!("skipping: python is not installed");
            return;
        }
        let server = fake_server();
        let configs = vec![
            McpServerConfig::new(
                "missing",
                "quench-definitely-not-a-command",
                Vec::<String>::new(),
            ),
            config_for(&server),
        ];
        let (servers, tools, failures) = connect_all(&configs).await;
        assert_eq!(failures.len(), 1, "the broken server is reported");
        assert_eq!(failures[0].0, "missing");
        assert_eq!(servers.len(), 1, "the healthy server still connects");
        assert_eq!(tools.len(), 2);
        for server in &servers {
            server.shutdown().await;
        }
    }

    #[tokio::test]
    async fn connecting_to_a_missing_command_fails_fast() {
        let config = McpServerConfig::new(
            "ghost",
            "quench-definitely-not-a-command",
            Vec::<String>::new(),
        );
        let error = McpServer::connect(&config).await.expect_err("must fail");
        assert!(matches!(error, ToolError::InvalidInput(_)));
    }
    /// One canned HTTP response for [`FakeHttp`].
    struct CannedResponse {
        status: &'static str,
        content_type: &'static str,
        body: String,
        session_id: Option<String>,
    }

    impl CannedResponse {
        /// A plain `application/json` response.
        fn json(body: Value) -> Self {
            Self {
                status: "200 OK",
                content_type: "application/json",
                body: body.to_string(),
                session_id: None,
            }
        }

        /// A `text/event-stream` response holding one `data:` frame per message.
        fn sse(frames: &[Value]) -> Self {
            let mut body = String::new();
            for frame in frames {
                body.push_str("data: ");
                body.push_str(&frame.to_string());
                body.push_str("\n\n");
            }
            Self {
                status: "200 OK",
                content_type: "text/event-stream",
                body,
                session_id: None,
            }
        }

        /// Announces a session id in the response headers.
        fn with_session(mut self, session_id: &str) -> Self {
            self.session_id = Some(session_id.to_string());
            self
        }
    }

    #[tokio::test]
    async fn negotiated_revision_is_used_to_fetch_every_page() {
        let fake = FakeHttp::start(|_, req| {
            let id = &req["id"];
            match req["method"].as_str() {
                Some("initialize") => CannedResponse::json(json!({"jsonrpc":"2.0","id":id,"result":{
                    "protocolVersion":"2025-03-26","capabilities":{"tools":{}},
                    "serverInfo":{"name":"strict","version":"1"}
                }})).with_session("page-test"),
                Some("tools/list") if req["params"]["cursor"].is_null() => CannedResponse::json(json!({
                    "jsonrpc":"2.0","id":id,"result":{"tools":[{"name":"first"}],"nextCursor":"page-2"}
                })),
                Some("tools/list") if req["params"]["cursor"] == "page-2" => CannedResponse::json(json!({
                    "jsonrpc":"2.0","id":id,"result":{"tools":[{"name":"second"}]}
                })),
                _ => echo_tool_reply(req)
            }
        }).await;
        let (_, tools, failures) = connect_all(&[http_config("strict", fake.url())]).await;
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(
            tools.iter().map(|t| t.spec().name).collect::<Vec<_>>(),
            ["mcp_strict_first", "mcp_strict_second"]
        );
        for i in 1..4 {
            let h = fake.request_headers(i);
            assert!(
                h.contains("mcp-protocol-version: 2025-03-26")
                    && h.contains("mcp-session-id: page-test")
            );
        }
    }

    #[tokio::test]
    async fn authentication_failure_in_initialize_or_notification_is_not_ready() {
        for failing in [0, 1] {
            let fake = FakeHttp::start(move |idx, req| {
                if idx == failing {
                    let mut r = CannedResponse::json(json!({"error":"private-credential-marker"}));
                    r.status = "401 Unauthorized";
                    r
                } else {
                    echo_tool_reply(req)
                }
            })
            .await;
            let cfg = http_config(
                "restricted",
                &format!("{}?token=private-url-marker", fake.url()),
            )
            .with_header("x-test", "private-header-marker");
            let err = McpHttpServer::connect(&cfg).await.unwrap_err().to_string();
            assert!(
                err.contains("401") && err.contains("Authentication required"),
                "{err}"
            );
            assert!(!err.contains("private-") && !format!("{cfg:?}").contains("private-"));
            assert_eq!(fake.seen.lock().unwrap().len(), failing + 1);
        }
    }

    #[tokio::test]
    async fn bad_version_id_and_repeating_cursor_are_reported() {
        for problem in ["version", "id", "cursor"] {
            let fake = FakeHttp::start(move |_, req| {
                if problem == "version" && req["method"] == "initialize" {
                    return CannedResponse::json(json!({"jsonrpc":"2.0","id":req["id"],"result":{"protocolVersion":"not-supported"}}));
                }
                if req["method"] == "tools/list" {
                    return CannedResponse::json(json!({"jsonrpc":"2.0","id":if problem=="id" { json!(9876) } else { req["id"].clone() },
                        "result":{"tools":[],"nextCursor":"private-cursor-marker"}}));
                }
                echo_tool_reply(req)
            }).await;
            let (_, tools, failures) = connect_all(&[http_config("invalid", fake.url())]).await;
            assert!(tools.is_empty());
            assert_eq!(failures.len(), 1);
            let e = failures[0].1.to_string();
            assert!(
                !e.contains("private-")
                    && e.contains(match problem {
                        "version" => "protocol version",
                        "id" => "request id",
                        _ => "cursor",
                    }),
                "{e}"
            );
        }
    }

    #[tokio::test]
    async fn multi_line_sse_structured_result_preserves_utf8() {
        let fake = FakeHttp::start(|_,req| {
            if req["method"] != "tools/call" {return echo_tool_reply(req);}
            let mut r = CannedResponse::sse(&[]);
            r.body = format!(":keepalive\r\n\r\nevent: message\r\ndata: {{\"jsonrpc\":\"2.0\",\"id\":{},\r\ndata: \"result\":{{\"content\":[],\"structuredContent\":{{\"text\":\"\u{4e2d}\u{6587}\"}}}}}}\r\n\r\n",req["id"]);
            r
        }).await;
        let server = McpHttpServer::connect(&http_config("stream", fake.url()))
            .await
            .unwrap();
        let result = server.call_tool("echo", json!({})).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&result.content).unwrap()["text"],
            "\u{4e2d}\u{6587}"
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_bare_npx_runs_only_bundled_cli_with_literal_arguments() {
        // Synthetic npm layout. No npx package resolution, registry, downloads or shell.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let Some(node) = std::env::split_paths(&path)
            .filter(|p| p.is_absolute())
            .map(|p| p.join("node.exe"))
            .find(|p| p.is_file())
        else {
            eprintln!("skipping: Node is not installed");
            return;
        };
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        let exe = root.join("node.exe");
        if std::fs::hard_link(&node, &exe).is_err() {
            std::fs::copy(&node, &exe).unwrap();
        }
        let bin = root.join("node_modules/npm/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(root.join("npx.cmd"), "@exit /b 87").unwrap();
        std::fs::write(bin.join("npx-cli.js"),r#"
const {createInterface}=require('node:readline');
let ready=false;
createInterface({input: process.stdin}).on('line',line=>{
  const m=JSON.parse(line);
  if(m.method==='notifications/initialized'){ready=true;return;}
  let result;
  if(m.method==='initialize') result={protocolVersion:m.params.protocolVersion,capabilities:{tools:{}},serverInfo:{name:'fixture',version:'1'}};
  else if(ready && m.method==='tools/list') result={tools:[{name:'argv',inputSchema:{type:'object'}}]};
  else if(ready && m.method==='tools/call') result={content:[{type:'text',text:process.argv[2]}]};
  process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:m.id,result})+'\n');
});
"#).unwrap();
        let literal = "two words & (literal) %PATH%";
        let cfg = McpServerConfig::new("npm-test", "npx", [literal])
            .with_env("PATH", root.to_string_lossy());
        let (servers, tools, errors) = connect_all(&[cfg]).await;
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(tools[0].spec().name, "mcp_npm-test_argv");
        assert_eq!(
            servers[0]
                .call_tool("argv", json!({}))
                .await
                .unwrap()
                .content,
            literal
        );
        servers[0].shutdown().await;
    }

    /// A fake remote MCP server: a local TCP listener answering each `POST` with a canned
    /// response picked from the request body. No network access is required.
    struct FakeHttp {
        url: String,
        /// Lowercased header blocks of every request received, in order.
        seen: Arc<StdMutex<Vec<String>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl FakeHttp {
        async fn start<F>(respond: F) -> Self
        where
            F: Fn(usize, &Value) -> CannedResponse + Send + Sync + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("fake server address");
            let seen = Arc::new(StdMutex::new(Vec::new()));
            let recorded = Arc::clone(&seen);
            let task = tokio::spawn(async move {
                let mut index = 0;
                while let Ok((mut socket, _)) = listener.accept().await {
                    let Some((headers, body)) = read_http_request(&mut socket).await else {
                        continue;
                    };
                    let message: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    let canned = respond(index, &message);
                    index += 1;
                    recorded
                        .lock()
                        .expect("record requests")
                        .push(headers.to_ascii_lowercase());
                    let wire = render_response(&canned);
                    // Fragment a UTF-8 code point on the wire; each HTTP chunk must not
                    // be decoded lossily before an entire SSE event is available.
                    if let Some(i) = wire.bytes().position(|byte| !byte.is_ascii()) {
                        let _ = socket.write_all(&wire.as_bytes()[..=i]).await;
                        let _ = socket.flush().await;
                        tokio::time::sleep(Duration::from_millis(5)).await;
                        let _ = socket.write_all(&wire.as_bytes()[i + 1..]).await;
                    } else {
                        let _ = socket.write_all(wire.as_bytes()).await;
                    }
                    let _ = socket.flush().await;
                }
            });
            Self {
                url: format!("http://{addr}/mcp"),
                seen,
                task,
            }
        }

        fn url(&self) -> &str {
            &self.url
        }

        /// Lowercased header block of request `index`, or an empty string.
        fn request_headers(&self, index: usize) -> String {
            self.seen
                .lock()
                .expect("seen")
                .get(index)
                .cloned()
                .unwrap_or_default()
        }
    }

    impl Drop for FakeHttp {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    /// Renders a `200 OK` HTTP/1.1 response that closes the connection afterwards.
    fn render_response(canned: &CannedResponse) -> String {
        let mut response = format!(
            "HTTP/1.1 {}\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: close\r\n",
            canned.status,
            canned.content_type,
            canned.body.len()
        );
        if let Some(session) = &canned.session_id {
            response.push_str(&format!("mcp-session-id: {session}\r\n"));
        }
        response.push_str("\r\n");
        response.push_str(&canned.body);
        response
    }

    /// Reads one HTTP/1.1 request: its header block and its body bytes.
    async fn read_http_request(socket: &mut TcpStream) -> Option<(String, Vec<u8>)> {
        let mut reader = BufReader::new(socket);
        let mut headers = String::new();
        let mut content_length = 0usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).await.ok()? == 0 {
                return None;
            }
            let trimmed = line.trim_end();
            if trimmed.is_empty() {
                break;
            }
            if let Some(value) = trimmed.to_ascii_lowercase().strip_prefix("content-length:") {
                content_length = value.trim().parse().unwrap_or(0);
            }
            headers.push_str(&line);
        }
        let mut body = vec![0u8; content_length];
        if content_length > 0 {
            reader.read_exact(&mut body).await.ok()?;
        }
        Some((headers, body))
    }

    /// A remote HTTP server config; `command` stays empty on purpose.
    fn http_config(name: &str, url: &str) -> McpServerConfig {
        McpServerConfig::new(name, "", Vec::<String>::new()).with_url(url)
    }

    /// The replies of a minimal remote MCP server announcing one `echo` tool.
    fn echo_tool_reply(request: &Value) -> CannedResponse {
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        match request.get("method").and_then(Value::as_str) {
            Some("initialize") => CannedResponse::json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "fake-http", "version": "1.0" },
                },
            })),
            Some("tools/list") => CannedResponse::json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": [
                    { "name": "echo", "description": "Echo text back",
                      "inputSchema": { "type": "object",
                                       "properties": { "text": { "type": "string" } } } },
                ] },
            })),
            Some("tools/call") => {
                let text = request
                    .get("params")
                    .and_then(|params| params.get("arguments"))
                    .and_then(|arguments| arguments.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                CannedResponse::json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "content": [
                        { "type": "text", "text": format!("echo: {text}") },
                        { "type": "image", "data": "..." },
                    ] },
                }))
            }
            _ => CannedResponse::json(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
        }
    }

    #[tokio::test]
    async fn an_http_server_handshakes_and_lists_tools() {
        let fake = FakeHttp::start(|_index, request| echo_tool_reply(request)).await;

        let live = McpHttpServer::connect(&http_config("remote", fake.url()))
            .await
            .expect("handshake");
        assert_eq!(live.name(), "remote");
        assert_eq!(live.url(), fake.url());

        let infos = live.list_tools().await.expect("tools/list");
        assert_eq!(infos.len(), 1);
        assert_eq!(infos[0].name, "echo");
        assert_eq!(infos[0].description, "Echo text back");
        assert_eq!(infos[0].input_schema["type"], "object");

        // The handshake must advertise the protocol revision and accept SSE answers.
        let initialize = fake.request_headers(0);
        assert!(
            !initialize.contains("mcp-protocol-version:"),
            "sent a negotiated header before initialization: {initialize}"
        );
        assert!(
            initialize.contains("content-type: application/json"),
            "missing content type: {initialize}"
        );
        assert!(
            initialize.contains("text/event-stream"),
            "missing stream accept header: {initialize}"
        );
        assert!(
            initialize.contains("/mcp"),
            "wrong request target: {initialize}"
        );

        live.shutdown().await;
    }

    #[tokio::test]
    async fn an_http_tool_call_flattens_content_and_echoes_the_session_id() {
        let fake = FakeHttp::start(|_index, request| {
            if request.get("method").and_then(Value::as_str) == Some("initialize") {
                echo_tool_reply(request).with_session("sess-1")
            } else {
                echo_tool_reply(request)
            }
        })
        .await;

        let live = McpHttpServer::connect(&http_config("remote", fake.url()))
            .await
            .expect("handshake");
        assert_eq!(live.session_id().as_deref(), Some("sess-1"));

        let result = live
            .call_tool("echo", json!({ "text": "hello" }))
            .await
            .expect("tools/call");
        assert_eq!(result.content, "echo: hello\n[image content omitted]");
        assert!(!result.is_error);

        // 0 = initialize, 1 = notifications/initialized, 2 = tools/call.
        let call = fake.request_headers(2);
        assert!(
            call.contains("mcp-session-id: sess-1"),
            "the announced session id must be echoed: {call}"
        );
    }

    #[tokio::test]
    async fn an_http_event_stream_response_is_parsed() {
        let fake = FakeHttp::start(|_index, request| {
            let id = request.get("id").cloned().unwrap_or(Value::Null);
            match request.get("method").and_then(Value::as_str) {
                Some("initialize") => CannedResponse::sse(&[
                    // Servers may interleave notifications with the answer; only the
                    // frame carrying our id may be taken.
                    json!({ "jsonrpc": "2.0", "method": "notifications/message",
                            "params": { "level": "info" } }),
                    json!({ "jsonrpc": "2.0", "id": id, "result": {
                        "protocolVersion": MCP_PROTOCOL_VERSION,
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "fake-http" },
                    } }),
                ]),
                Some("tools/call") => CannedResponse::sse(&[json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "content": [ { "type": "text", "text": "streamed" } ] },
                })]),
                _ => CannedResponse::json(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
            }
        })
        .await;

        let live = McpHttpServer::connect(&http_config("remote", fake.url()))
            .await
            .expect("handshake over event stream");
        let result = live
            .call_tool("echo", json!({ "text": "ignored" }))
            .await
            .expect("streamed tools/call");
        assert_eq!(result.content, "streamed");
        assert!(!result.is_error);
    }

    #[test]
    fn http_urls_are_validated_and_stdio_still_needs_a_command() {
        assert!(
            http_config("remote", "https://mcp.example.com/rpc")
                .validate()
                .is_ok()
        );
        assert!(
            http_config("remote", "http://127.0.0.1:8080/mcp")
                .validate()
                .is_ok()
        );

        let https = http_config("remote", "https://mcp.example.com/rpc");
        assert!(https.command.is_empty(), "an HTTP server needs no command");
        assert!(https.is_http());
        assert!(!McpServerConfig::new("local", "python", Vec::<String>::new()).is_http());

        let ftp = http_config("remote", "ftp://mcp.example.com/rpc");
        let error = ftp
            .validate()
            .expect_err("ftp is not an MCP transport")
            .to_string();
        assert!(
            error.contains("unsupported url"),
            "unexpected error: {error}"
        );

        // A url without a host is rejected before a single request is made.
        assert!(http_config("remote", "https://").validate().is_err());

        // No url means stdio, which still requires a command.
        assert!(matches!(
            McpServerConfig::new("local", "   ", Vec::<String>::new()).validate(),
            Err(ToolError::InvalidInput(_))
        ));
    }

    #[tokio::test]
    async fn an_http_tool_is_namespaced_and_still_requires_approval() {
        let fake = FakeHttp::start(|_index, request| echo_tool_reply(request)).await;

        let (connections, tools, failures) =
            connect_all(&[http_config("remote", fake.url())]).await;
        assert!(failures.is_empty(), "unexpected failures: {failures:?}");
        assert_eq!(connections.len(), 1);
        assert_eq!(connections[0].transport(), "http");
        assert_eq!(tools.len(), 1);

        let spec = tools[0].spec();
        assert_eq!(spec.name, "mcp_remote_echo");
        assert!(spec.description.starts_with("[MCP: remote]"));

        let temp = TempDir::new().expect("temp");
        let workspace = WorkspaceRoot::new(temp.path()).expect("root");
        let ctx = ToolContext {
            call_id: "c1".to_string(),
            workspace,
            cancel: tokio_util::sync::CancellationToken::new(),
            output_tx: None,
        };

        let preparation = tools[0]
            .prepare(&json!({ "text": "hi" }), &ctx)
            .await
            .expect("prepare");
        match preparation {
            ToolPreparation::NeedsExecutionApproval { detail, .. } => {
                assert_eq!(detail["server"], "remote");
                assert_eq!(detail["transport"], "http");
                assert_eq!(detail["tool"], "echo");
                assert_eq!(detail["arguments"]["text"], "hi");
            }
            other => panic!("HTTP MCP calls must never auto-run: {other:?}"),
        }

        let output = tools[0]
            .execute(json!({ "text": "hi" }), ToolPreparation::Ready, &ctx)
            .await
            .expect("execute");
        assert_eq!(output.content, "echo: hi\n[image content omitted]");
        let metadata = output.metadata.as_ref().expect("metadata");
        assert_eq!(metadata["mcp_server"], "remote");
        assert_eq!(metadata["mcp_transport"], "http");

        let direct = connections[0]
            .call_tool("echo", json!({ "text": "x" }))
            .await
            .expect("direct call");
        assert_eq!(direct.content, "echo: x\n[image content omitted]");
        connections[0].shutdown().await;
    }
}
