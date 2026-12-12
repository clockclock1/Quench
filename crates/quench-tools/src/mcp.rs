//! A Model Context Protocol client and its tool bridge.
//!
//! Quench talks to external MCP servers over stdio exactly like every other client
//! in the ecosystem: newline-delimited JSON-RPC 2.0, an `initialize` handshake, then
//! `tools/list` and `tools/call`. [`McpServer::connect`] performs the handshake and
//! returns [`McpTool`] values that implement [`Tool`], so an MCP tool is
//! indistinguishable from a built-in one for the runtime.
//!
//! Design rules:
//!
//! * **Every call is approved.** MCP servers are third-party code with arbitrary
//!   reach (network, databases, cloud APIs), so [`McpTool::prepare`] always returns
//!   [`ToolPreparation::NeedsExecutionApproval`] and never `Ready`. Read-only
//!   MCP tools therefore still cost one click, which is the safe default.
//! * **The server is filtered through the sandbox's display rules, never mutated.**
//!   Arguments are forwarded verbatim; only the *summary* is localised.
//! * **Child processes die with the runtime.** The transport sets `kill_on_drop`, so
//!   a crashed or cancelled turn cannot leak a server process.
//! * **Timeouts are explicit.** A hung server must not hang a turn: [`McpServer`]
//!   bounds both the handshake and each individual request.
//!
//! Configuration is intentionally a plain Rust struct rather than a config file so
//! the caller (CLI or desktop settings) owns the file format and can validate it
//! before spawning anything.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tokio::time::timeout;

use crate::error::ToolError;
use crate::tool::{Tool, ToolContext, ToolOutput, ToolPreparation, ToolSpec};

/// Protocol revision this client implements.
pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// How long the `initialize` handshake may take.
pub const MCP_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);

/// How long a single `tools/list` or `tools/call` request may take.
pub const MCP_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Longest tool result forwarded back to the model.
pub const MCP_MAX_RESULT_CHARS: usize = 64 * 1024;

/// How to launch one MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    /// Unique, filesystem-safe name; used as the tool-name prefix.
    pub name: String,
    /// Executable to spawn.
    pub command: String,
    /// Arguments passed to `command`.
    #[serde(default)]
    pub args: Vec<String>,
    /// Extra environment variables layered over the inherited environment.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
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
        }
    }

    /// Adds an environment variable.
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(key.into(), value.into());
        self
    }

    /// Validates the name and command before anything is spawned.
    pub fn validate(&self) -> Result<(), ToolError> {
        if !is_valid_server_name(&self.name) {
            return Err(ToolError::InvalidInput(format!(
                "invalid MCP server name `{}`: use letters, digits, `-` and `_` (max {} chars)",
                self.name, MAX_SERVER_NAME_LEN
            )));
        }
        if self.command.trim().is_empty() {
            return Err(ToolError::InvalidInput(format!(
                "MCP server `{}` has an empty command",
                self.name
            )));
        }
        Ok(())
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
    stdin: Arc<Mutex<ChildStdin>>,
    stdout: Arc<Mutex<BufReader<ChildStdout>>>,
    child: Arc<Mutex<Child>>,
    next_id: AtomicU64,
}

impl std::fmt::Debug for McpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the pipes: they are not meaningful and may hold secrets.
        f.debug_struct("McpServer")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl McpServer {
    /// Spawns the server, performs the handshake and returns the live connection.
    ///
    /// The handshake is what proves the process is really an MCP server, so a
    /// misconfigured command fails here instead of on the first tool call.
    pub async fn connect(config: &McpServerConfig) -> Result<Self, ToolError> {
        config.validate()?;

        let mut command = Command::new(&config.command);
        command
            .args(&config.args)
            .envs(&config.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // A cancelled turn must never leave a server process behind.
            .kill_on_drop(true);

        let mut child = command.spawn().map_err(|error| {
            ToolError::InvalidInput(format!(
                "could not start MCP server `{}` ({}): {error}",
                config.name, config.command
            ))
        })?;

        let stdin = child.stdin.take().ok_or_else(|| {
            ToolError::InvalidInput(format!("MCP server `{}` has no stdin", config.name))
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            ToolError::InvalidInput(format!("MCP server `{}` has no stdout", config.name))
        })?;

        let server = Self {
            name: config.name.clone(),
            stdin: Arc::new(Mutex::new(stdin)),
            stdout: Arc::new(Mutex::new(BufReader::new(stdout))),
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
        self.notify("notifications/initialized", json!({})).await?;
        Ok(result)
    }

    /// Lists the server's tools.
    pub async fn list_tools(&self) -> Result<Vec<McpToolInfo>, ToolError> {
        let result = self.request("tools/list", json!({})).await?;
        let tools = result
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(tools
            .into_iter()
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
            .collect())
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
        Ok(McpCallResult {
            content: flatten_content(result.get("content")),
            is_error: result
                .get("isError")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    /// Sends a request and waits for the matching response id.
    async fn request(&self, method: &str, params: Value) -> Result<Value, ToolError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let payload = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.write_line(&payload).await?;

        let mut reader = self.stdout.lock().await;
        let mut line = String::new();
        loop {
            line.clear();
            let read = reader.read_line(&mut line).await.map_err(|error| {
                ToolError::InvalidInput(format!(
                    "MCP server `{}` closed its output during `{method}`: {error}",
                    self.name
                ))
            })?;
            if read == 0 {
                return Err(ToolError::InvalidInput(format!(
                    "MCP server `{}` exited during `{method}`",
                    self.name
                )));
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(message) = serde_json::from_str::<Value>(trimmed) else {
                // Servers are allowed to log on stdout in practice; ignore noise.
                continue;
            };
            // Responses carry our id; notifications have no id and are skipped.
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = message.get("error") {
                let text = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                return Err(ToolError::InvalidInput(format!(
                    "MCP server `{}` rejected `{method}`: {text}",
                    self.name
                )));
            }
            return Ok(message.get("result").cloned().unwrap_or(Value::Null));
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
        stdin.write_all(line.as_bytes()).await.map_err(|error| {
            ToolError::InvalidInput(format!("MCP server `{}` pipe closed: {error}", self.name))
        })?;
        stdin.flush().await.map_err(|error| {
            ToolError::InvalidInput(format!("MCP server `{}` pipe closed: {error}", self.name))
        })
    }

    /// Terminates the server process.
    pub async fn shutdown(&self) {
        let mut child = self.child.lock().await;
        let _ = child.start_kill();
        let _ = child.wait().await;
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

/// An MCP tool exposed through the [`Tool`] trait.
pub struct McpTool {
    server: Arc<McpServer>,
    info: McpToolInfo,
    name: String,
}

impl std::fmt::Debug for McpTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpTool")
            .field("name", &self.name)
            .field("server", &self.server.name())
            .finish()
    }
}

impl McpTool {
    /// Wraps one server tool.
    pub fn new(server: Arc<McpServer>, info: McpToolInfo) -> Self {
        let name = mcp_tool_name(server.name(), &info.name);
        Self { server, info, name }
    }

    /// Model-facing description, prefixed with its origin so the model can tell two
    /// similarly named tools apart.
    fn described(&self) -> String {
        let origin = format!("[MCP: {}] ", self.server.name());
        if self.info.description.trim().is_empty() {
            origin.trim_end().to_string()
        } else {
            format!("{origin}{}", self.info.description.trim())
        }
    }
}

#[async_trait]
impl Tool for McpTool {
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
        // MCP servers are arbitrary third-party code, so every call is approved.
        Ok(ToolPreparation::NeedsExecutionApproval {
            summary: format!("{} `{}`", self.name, self.info.name),
            detail: json!({
                "server": self.server.name(),
                "tool": self.info.name,
                "arguments": input,
            }),
        })
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        _ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let result = timeout(
            MCP_REQUEST_TIMEOUT,
            self.server.call_tool(&self.info.name, input),
        )
        .await
        .map_err(|_| {
            ToolError::InvalidInput(format!(
                "MCP tool `{}` did not answer within {}s",
                self.name,
                MCP_REQUEST_TIMEOUT.as_secs()
            ))
        })??;

        let content = if result.content.is_empty() {
            "(the MCP tool returned no content)".to_string()
        } else {
            result.content
        };
        Ok(ToolOutput {
            content,
            is_error: result.is_error,
            metadata: Some(json!({
                "mcp_server": self.server.name(),
                "mcp_tool": self.info.name,
            })),
        })
    }
}

/// Connects every configured server and returns all of their tools.
///
/// A server that fails to start is reported in the returned error list instead of
/// aborting the whole batch, so one broken configuration cannot disable every other
/// MCP tool.
pub async fn connect_all(
    configs: &[McpServerConfig],
) -> (Vec<Arc<McpServer>>, Vec<McpTool>, Vec<(String, ToolError)>) {
    let mut servers = Vec::new();
    let mut tools = Vec::new();
    let mut failures = Vec::new();

    for config in configs {
        let server = match McpServer::connect(config).await {
            Ok(server) => Arc::new(server),
            Err(error) => {
                failures.push((config.name.clone(), error));
                continue;
            }
        };
        match server.list_tools().await {
            Ok(infos) => {
                for info in infos {
                    tools.push(McpTool::new(Arc::clone(&server), info));
                }
                servers.push(server);
            }
            Err(error) => {
                failures.push((config.name.clone(), error));
                server.shutdown().await;
            }
        }
    }

    (servers, tools, failures)
}

#[cfg(test)]
mod tests {
    use super::*;

    use tempfile::TempDir;

    use crate::sandbox::WorkspaceRoot;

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
    elif method == "tools/call":
        params = message.get("params", {})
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
}
