//! Runtime-side MCP wiring: configured servers become registry tools.
//!
//! [`quench_tools::mcp`] owns the protocol; this module owns the *policy* of when a server
//! connects and how a failure is reported. Three rules matter:
//!
//! * **Connecting is asynchronous, so it cannot live in [`AgentConfig`](crate::AgentConfig).**
//!   The desktop shell and TUI connect asynchronously, then push updates live into every
//!   running session via [`crate::UserCommand::SyncMcpTools`], and hand the current registry
//!   to [`crate::AgentRuntime::spawn_with_session_and_tools`] for newly opened sessions.
//! * **One connection serves every session.** [`McpToolSet`] holds `Arc`s on the tools, so
//!   opening a second session reuses the already-running servers instead of spawning a
//!   duplicate process per session.
//! * **A broken server never disables the healthy ones.** Both entry points return one
//!   `(server, error)` pair per failure and keep every tool that did connect.

use quench_tools::mcp::McpTool;
use std::sync::{Arc, Weak};

use quench_tools::{
    McpServerConfig, Tool, ToolError, ToolRegistry, mcp::connect_all_authenticated,
};

pub use quench_tools::mcp_oauth::{McpOAuthGrant, McpOAuthLogin};

/// The MCP tools of one app instance, reusable across sessions.
///
/// Cloning is cheap: the tools are `Arc`s and the servers live as long as any clone does.
#[derive(Clone, Default)]
pub struct McpToolSet {
    tools: Vec<Arc<McpTool>>,
}

/// Weak handles across all session registries, including older connection generations.
#[derive(Default)]
pub struct McpSessionAccess {
    handles: Vec<Weak<McpTool>>,
}

impl McpSessionAccess {
    /// Track tools without holding their connections open.
    pub fn track(&mut self, set: &McpToolSet) {
        self.handles.retain(|tool| tool.strong_count() > 0);
        self.handles.extend(set.tools.iter().map(Arc::downgrade));
    }

    /// Invalidate every occurrence of this server, without touching other servers.
    pub fn revoke(&mut self, name: &str) {
        self.handles.retain(|handle| {
            let Some(tool) = handle.upgrade() else {
                return false;
            };
            if tool.server_name() == name {
                tool.revoke();
                false
            } else {
                true
            }
        });
    }
}

/// Parses the settings panel's JSON array into validated MCP server configs.
///
/// Accepts the shape the panel documents, one object per server:
/// `[{"name": "docs", "command": "npx", "args": ["-y", "docs-server"], "env": {"K": "V"}}]`.
/// An empty or whitespace-only document means "no servers". Every entry is validated before
/// anything is spawned, so an invalid document fails without launching a single process.
pub fn parse_server_configs(text: &str) -> Result<Vec<McpServerConfig>, ToolError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let configs: Vec<McpServerConfig> = serde_json::from_str(trimmed).map_err(|error| {
        ToolError::InvalidInput(format!(
            "invalid MCP server JSON at line {}, column {}",
            error.line(),
            error.column()
        ))
    })?;
    for config in &configs {
        config.validate()?;
    }
    let mut names = std::collections::HashSet::new();
    for config in &configs {
        if !names.insert(config.name.to_ascii_lowercase()) {
            return Err(ToolError::InvalidInput(format!(
                "duplicate MCP server name `{}`",
                config.name
            )));
        }
    }
    Ok(configs)
}

/// Renders configs as the indented JSON the settings panel edits.
pub fn render_server_configs(configs: &[McpServerConfig]) -> String {
    if configs.is_empty() {
        return String::new();
    }
    serde_json::to_string_pretty(configs).unwrap_or_default()
}

impl McpToolSet {
    /// Connects every configured server and collects the tools they announce.
    ///
    /// Returns the set plus one `(server, error)` pair per server that failed to start or
    /// hand shake. An empty `configs` list is a cheap no-op.
    pub async fn connect(configs: &[McpServerConfig]) -> (Self, Vec<(String, ToolError)>) {
        Self::connect_authenticated(configs, &std::collections::HashMap::new()).await
    }

    /// Connects configured servers using volatile OAuth grants supplied by the app.
    pub async fn connect_authenticated(
        configs: &[McpServerConfig],
        oauth: &std::collections::HashMap<String, Arc<McpOAuthGrant>>,
    ) -> (Self, Vec<(String, ToolError)>) {
        if configs.is_empty() {
            return (Self::default(), Vec::new());
        }
        let (_servers, tools, failures) = connect_all_authenticated(configs, oauth).await;
        for (server, _) in &failures {
            tracing::warn!(%server, "MCP server did not connect");
        }
        let set = Self {
            tools: tools.into_iter().map(Arc::new).collect(),
        };
        if !set.tools.is_empty() {
            tracing::debug!(tools = set.tools.len(), "connected MCP servers");
        }
        (set, failures)
    }

    /// `true` when no MCP tool is available, i.e. the registry is built-in only.
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// Number of tools the connected servers announced.
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    /// Names of the connected tools, in connection order.
    pub fn names(&self) -> Vec<String> {
        self.tools.iter().map(|tool| tool.spec().name).collect()
    }

    /// Adds every connected tool to `registry`.
    ///
    /// The registry owns only the `Arc`, so two sessions can share one server process.
    pub fn extend_registry(&self, registry: &mut ToolRegistry) {
        for tool in &self.tools {
            registry.register(tool.clone());
        }
    }

    /// Adds connected tools approved by `filter` (allowing role/permission wrappers) to `registry`.
    pub fn register_filtered(
        &self,
        registry: &mut ToolRegistry,
        mut filter: impl FnMut(&str, Arc<dyn Tool>) -> Option<Arc<dyn Tool>>,
    ) {
        for tool in &self.tools {
            let name = tool.spec().name;
            if let Some(wrapped) = filter(&name, tool.clone()) {
                registry.register(wrapped);
            }
        }
    }
}

impl PartialEq for McpToolSet {
    fn eq(&self, other: &Self) -> bool {
        self.tools.len() == other.tools.len()
            && self
                .tools
                .iter()
                .zip(&other.tools)
                .all(|(a, b)| Arc::ptr_eq(a, b))
    }
}

impl std::fmt::Debug for McpToolSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpToolSet")
            .field("tools", &self.names())
            .finish()
    }
}

/// Connects every configured MCP server and registers the tools each one announces.
///
/// Convenience wrapper over [`McpToolSet::connect`] for callers that own a registry but do
/// not need to reuse the connection.
pub async fn register_mcp_tools(
    registry: &mut ToolRegistry,
    configs: &[McpServerConfig],
) -> Vec<(String, ToolError)> {
    let (set, failures) = McpToolSet::connect(configs).await;
    set.extend_registry(registry);
    failures
}

/// Builds a registry with the built-in tools plus every configured MCP tool.
pub async fn registry_with_mcp(
    configs: &[McpServerConfig],
) -> (ToolRegistry, Vec<(String, ToolError)>) {
    let mut registry = quench_tools::builtin_registry();
    let failures = register_mcp_tools(&mut registry, configs).await;
    (registry, failures)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn no_configured_servers_leave_the_builtin_registry_untouched() {
        let mut registry = quench_tools::builtin_registry();
        let before = registry.names();
        let failures = register_mcp_tools(&mut registry, &[]).await;
        assert!(failures.is_empty());
        assert_eq!(registry.names(), before);
        assert!(!registry.is_empty());
    }

    #[tokio::test]
    async fn an_empty_set_is_reported_as_empty() {
        let (set, failures) = McpToolSet::connect(&[]).await;
        assert!(failures.is_empty());
        assert!(set.is_empty());
        assert_eq!(set.len(), 0);
        assert!(set.names().is_empty());
    }
    #[test]
    fn server_config_json_round_trips_through_the_panel() {
        let configs = vec![
            McpServerConfig::new("docs", "npx", ["-y", "docs-server"]),
            McpServerConfig::new("git", "uvx", ["mcp-server-git"]).with_env("GIT_DIR", "/repo"),
        ];

        let rendered = render_server_configs(&configs);
        assert!(rendered.contains("\"docs\""));
        assert_eq!(parse_server_configs(&rendered).unwrap(), configs);
    }

    #[test]
    fn blank_server_json_means_no_servers() {
        assert!(parse_server_configs("").unwrap().is_empty());
        assert!(parse_server_configs("  \n\t ").unwrap().is_empty());
        assert!(render_server_configs(&[]).is_empty());
    }

    #[test]
    fn invalid_server_json_is_rejected_before_spawning() {
        assert!(parse_server_configs("{not json}").is_err());
        assert!(parse_server_configs("[{\"name\": \"a\"}]").is_err());
        // Duplicate names would collide on the `mcp_<server>_<tool>` prefix.
        let duplicate = r#"[
            {"name": "dup", "command": "npx", "args": []},
            {"name": "dup", "command": "uvx", "args": []}
        ]"#;
        let error = parse_server_configs(duplicate).unwrap_err().to_string();
        assert!(error.contains("duplicate"), "unexpected error: {error}");
    }

    #[test]
    fn an_invalid_server_name_is_rejected_not_silently_dropped() {
        let bad = r#"[{"name": "bad name!", "command": "npx", "args": []}]"#;
        assert!(parse_server_configs(bad).is_err());
    }

    #[tokio::test]
    async fn a_broken_server_is_reported_without_losing_builtin_tools() {
        let (registry, failures) = registry_with_mcp(&[McpServerConfig::new(
            "broken",
            "quench-definitely-not-a-real-binary",
            Vec::<String>::new(),
        )])
        .await;
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].0, "broken");
        // The built-in set survives: MCP is additive, never a replacement.
        assert!(registry.get("read_file").is_some());
        assert!(registry.get("todo").is_some());
    }

    #[tokio::test]
    async fn invalid_server_names_are_filtered_before_spawning() {
        let (registry, failures) = registry_with_mcp(&[McpServerConfig::new(
            "bad name!",
            "quench-definitely-not-a-real-binary",
            Vec::<String>::new(),
        )])
        .await;
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].0, "bad name!");
        assert!(registry.get("read_file").is_some());
    }
}
