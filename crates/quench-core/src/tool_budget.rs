//! Lazy per-turn tool activation and prompt tool-budget control.
//!
//! When a user attaches many MCP servers or plugins, serializing 40+ tool JSON schemas
//! into every LLM call wastes thousands of prompt tokens and degrades tool selection
//! accuracy. [`ToolBudgetPolicy`] keeps core built-in tools always active and defers
//! overflow tools behind a lightweight `activate_tools` meta-tool that unlocks
//! matching tools on demand for the remainder of the turn.

use std::collections::{BTreeSet, HashSet};

use quench_tools::ToolSpec;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Name of the built-in meta-tool that activates deferred tools on demand.
pub const ACTIVATE_TOOLS_NAME: &str = "activate_tools";

/// Default maximum number of tool schemas exposed directly before overflow tools
/// are deferred behind [`ACTIVATE_TOOLS_NAME`].
pub const DEFAULT_MAX_DIRECT_TOOLS: usize = 20;

/// Core built-in tools that are always sent directly in every turn.
pub const ALWAYS_ACTIVE_TOOLS: [&str; 17] = [
    "read_file",
    "edit_file",
    "write_file",
    "grep_search",
    "glob",
    "run_command",
    "todo",
    "ask",
    "web_fetch",
    "web_search",
    "task",
    "skill",
    "compress",
    "decompress",
    "search_context",
    "acp_status",
    "acp_retrieve",
];

/// User-configurable policy controlling lazy tool activation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolBudgetPolicy {
    /// Whether overflow tools are lazily deferred behind `activate_tools`.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Maximum number of tools sent directly before deferring non-core tools.
    #[serde(default = "default_max_direct_tools")]
    pub max_direct_tools: usize,
    /// Extra tool names the user pinned to always stay active.
    #[serde(default)]
    pub pinned_tools: BTreeSet<String>,
}

fn default_enabled() -> bool {
    true
}

fn default_max_direct_tools() -> usize {
    DEFAULT_MAX_DIRECT_TOOLS
}

impl Default for ToolBudgetPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            max_direct_tools: DEFAULT_MAX_DIRECT_TOOLS,
            pinned_tools: BTreeSet::new(),
        }
    }
}

/// Per-turn lazy activation tracker over a full list of registered [`ToolSpec`]s.
#[derive(Debug, Clone)]
pub struct LazyToolSelector {
    policy: ToolBudgetPolicy,
    activated: HashSet<String>,
}

impl LazyToolSelector {
    /// Starts a fresh per-turn selector with the given budget policy.
    pub fn new(policy: ToolBudgetPolicy) -> Self {
        Self {
            policy,
            activated: HashSet::new(),
        }
    }

    /// Returns whether any tools in `all_specs` are currently deferred.
    pub fn has_deferred(&self, all_specs: &[ToolSpec]) -> bool {
        !self.deferred_specs(all_specs).is_empty()
    }

    /// Computes the tool specs that should be sent in the current LLM request.
    ///
    /// When lazy activation is disabled or `all_specs.len() <= max_direct_tools`,
    /// every tool is returned directly without adding `activate_tools`.
    pub fn active_specs(&self, all_specs: &[ToolSpec]) -> Vec<ToolSpec> {
        if !self.policy.enabled || all_specs.len() <= self.policy.max_direct_tools {
            return all_specs.to_vec();
        }

        let mut active = Vec::new();
        let mut deferred = Vec::new();
        for spec in all_specs {
            if self.is_initially_active(&spec.name) || self.activated.contains(&spec.name) {
                active.push(spec.clone());
            } else {
                deferred.push(spec);
            }
        }

        if !deferred.is_empty() {
            active.push(activate_tools_spec(&deferred));
        }
        active
    }

    /// Lists all specs currently deferred (not yet activated for this turn).
    pub fn deferred_specs<'a>(&self, all_specs: &'a [ToolSpec]) -> Vec<&'a ToolSpec> {
        if !self.policy.enabled || all_specs.len() <= self.policy.max_direct_tools {
            return Vec::new();
        }
        all_specs
            .iter()
            .filter(|spec| {
                !self.is_initially_active(&spec.name) && !self.activated.contains(&spec.name)
            })
            .collect()
    }

    /// Executes an `activate_tools` call, unlocking tools by exact name or keyword query
    /// and returning a human-readable summary for the model.
    pub fn handle_activate_call(&mut self, input: &Value, all_specs: &[ToolSpec]) -> String {
        let mut matched: Vec<String> = Vec::new();
        let all_names: HashSet<&str> = all_specs.iter().map(|s| s.name.as_str()).collect();

        if let Some(names) = input.get("names").and_then(Value::as_array) {
            for item in names {
                if let Some(name) = item.as_str().map(str::trim)
                    && all_names.contains(name)
                    && self.activated.insert(name.to_string())
                {
                    matched.push(name.to_string());
                }
            }
        }

        if let Some(query) = input.get("query").and_then(Value::as_str) {
            let needle = query.trim().to_ascii_lowercase();
            if !needle.is_empty() {
                for spec in all_specs {
                    let hay_name = spec.name.to_ascii_lowercase();
                    let hay_desc = spec.description.to_ascii_lowercase();
                    if (hay_name.contains(&needle) || hay_desc.contains(&needle))
                        && self.activated.insert(spec.name.clone())
                    {
                        matched.push(spec.name.clone());
                    }
                }
            }
        }

        matched.sort();
        matched.dedup();
        if matched.is_empty() {
            let remaining: Vec<&str> = self
                .deferred_specs(all_specs)
                .into_iter()
                .map(|s| s.name.as_str())
                .collect();
            if remaining.is_empty() {
                "All available tools are already active.".to_string()
            } else {
                format!(
                    "No deferred tools matched that request. Remaining deferred tools: {}",
                    remaining.join(", ")
                )
            }
        } else {
            format!(
                "Activated {} tool(s) for this turn: {}. You can call them now.",
                matched.len(),
                matched.join(", ")
            )
        }
    }

    /// Explicitly marks a tool name active (for example when the model invokes a
    /// deferred tool directly by name).
    pub fn mark_active(&mut self, name: &str) {
        self.activated.insert(name.to_string());
    }

    fn is_initially_active(&self, name: &str) -> bool {
        ALWAYS_ACTIVE_TOOLS.contains(&name) || self.policy.pinned_tools.contains(name)
    }
}

fn activate_tools_spec(deferred: &[&ToolSpec]) -> ToolSpec {
    let preview_list = deferred
        .iter()
        .take(40)
        .map(|s| s.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let suffix = if deferred.len() > 40 {
        format!(" (+{} more)", deferred.len() - 40)
    } else {
        String::new()
    };
    ToolSpec {
        name: ACTIVATE_TOOLS_NAME.to_string(),
        description: format!(
            "Unlock deferred MCP/plugin/optional tools for this turn before calling them. \
             Deferred tools available ({}): {preview_list}{suffix}",
            deferred.len()
        ),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "names": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Exact deferred tool names to activate."
                },
                "query": {
                    "type": "string",
                    "description": "Keyword to match against deferred tool names and descriptions."
                }
            },
            "additionalProperties": false
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_spec(name: &str, desc: &str) -> ToolSpec {
        ToolSpec {
            name: name.to_string(),
            description: desc.to_string(),
            parameters_schema: json!({"type": "object"}),
        }
    }

    #[test]
    fn defers_overflow_tools_and_activates_on_demand() {
        let mut specs = vec![
            fake_spec("read_file", "read"),
            fake_spec("edit_file", "edit"),
        ];
        for i in 0..8 {
            specs.push(fake_spec(
                &format!("mcp__github__tool_{i}"),
                "GitHub issue helper",
            ));
        }
        let policy = ToolBudgetPolicy {
            enabled: true,
            max_direct_tools: 4,
            pinned_tools: BTreeSet::new(),
        };
        let mut selector = LazyToolSelector::new(policy);

        let initial = selector.active_specs(&specs);
        assert!(initial.iter().any(|s| s.name == "read_file"));
        assert!(initial.iter().any(|s| s.name == ACTIVATE_TOOLS_NAME));
        assert!(!initial.iter().any(|s| s.name == "mcp__github__tool_0"));

        let reply = selector.handle_activate_call(
            &json!({"names": ["mcp__github__tool_0"], "query": "tool_3"}),
            &specs,
        );
        assert!(reply.contains("mcp__github__tool_0"));
        assert!(reply.contains("mcp__github__tool_3"));

        let after = selector.active_specs(&specs);
        assert!(after.iter().any(|s| s.name == "mcp__github__tool_0"));
        assert!(after.iter().any(|s| s.name == "mcp__github__tool_3"));
        assert!(!after.iter().any(|s| s.name == "mcp__github__tool_7"));
    }

    #[test]
    fn does_not_defer_when_under_budget_or_disabled() {
        let specs = vec![
            fake_spec("read_file", "read"),
            fake_spec("mcp__demo__ping", "ping"),
        ];
        let selector = LazyToolSelector::new(ToolBudgetPolicy::default());
        let active = selector.active_specs(&specs);
        assert_eq!(active.len(), 2);
        assert!(!active.iter().any(|s| s.name == ACTIVATE_TOOLS_NAME));
    }
}
