//! Name → tool lookup used by the agent runtime.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::builtin::builtin_tools;
use crate::tool::{Tool, ToolSpec};

/// An ordered registry of tools available to the model.
#[derive(Default, Clone)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
    managed_skills: bool,
}

impl ToolRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a registry populated with every built-in tool.
    pub fn with_builtin() -> Self {
        let mut registry = Self::new();
        for tool in builtin_tools() {
            registry.register(tool);
        }
        registry
    }

    /// Opt this registry into refreshing the read-only Quench skill catalog each turn.
    pub fn enable_managed_skills(&mut self) {
        self.managed_skills = true;
    }
    /// Custom or narrowed registries never implicitly gain a skill loader.
    pub fn manages_skills(&self) -> bool {
        self.managed_skills
    }

    /// Insert (or replace) a tool by its spec name.
    pub fn register(&mut self, tool: Arc<dyn Tool>) -> &mut Self {
        let name = tool.spec().name;
        if name == crate::SKILL_TOOL_NAME {
            self.managed_skills = false;
        }
        self.tools.insert(name, tool);
        self
    }

    /// Remove a capability before building a scoped tool list.
    pub fn remove(&mut self, name: &str) {
        self.tools.remove(name);
        if name == crate::SKILL_TOOL_NAME {
            self.managed_skills = false;
        }
    }

    /// Look a tool up by name.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    /// Specs of every registered tool, sorted by name.
    pub fn specs(&self) -> Vec<ToolSpec> {
        self.tools.values().map(|tool| tool.spec()).collect()
    }

    /// Names of every registered tool, sorted.
    pub fn names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }

    /// Number of registered tools.
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    /// Whether the registry is empty.
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }
}

impl std::fmt::Debug for ToolRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolRegistry")
            .field("tools", &self.tools.keys().collect::<Vec<_>>())
            .finish()
    }
}
