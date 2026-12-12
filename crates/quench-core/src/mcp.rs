//! Runtime-side MCP wiring: configured servers become registry tools.
//!
//! [`quench_tools::mcp`] owns the protocol; this module owns the *policy* of when a server
//! connects and how a failure is reported. Three rules matter:
//!
//! * **Connecting is asynchronous, so it cannot live in [`AgentConfig`](crate::AgentConfig).**
//!   The desktop shell connects once, then hands a registry to
//!   [`crate::AgentRuntime::spawn_with_session_and_tools`] for every session.
//! * **One connection serves every session.** [`McpToolSet`] holds `Arc`s on the tools, so
//!   opening a second session reuses the already-running servers instead of spawning a
//!   duplicate process per session.
//! * **A broken server never disables the healthy ones.** Both entry points return one
//!   `(server, error)` pair per failure and keep every tool that did connect.

use std::sync::Arc;

use quench_tools::{McpServerConfig, Tool, ToolError, ToolRegistry, connect_all};

/// The MCP tools of one app instance, reusable across sessions.
///
/// Cloning is cheap: the tools are `Arc`s and the servers live as long as any clone does.
#[derive(Clone, Default)]
pub struct McpToolSet {
    tools: Vec<Arc<dyn Tool>>,
}

impl McpToolSet {
    /// Connects every configured server and collects the tools they announce.
    ///
    /// Returns the set plus one `(server, error)` pair per server that failed to start or
    /// hand shake. An empty `configs` list is a cheap no-op.
    pub async fn connect(configs: &[McpServerConfig]) -> (Self, Vec<(String, ToolError)>) {
        if configs.is_empty() {
            return (Self::default(), Vec::new());
        }
        let (_servers, tools, failures) = connect_all(configs).await;
        for (server, error) in &failures {
            tracing::warn!(%server, %error, "MCP server did not connect");
        }
        let set = Self {
            tools: tools
                .into_iter()
                .map(|tool| Arc::new(tool) as Arc<dyn Tool>)
                .collect(),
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
            registry.register(Arc::clone(tool));
        }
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
