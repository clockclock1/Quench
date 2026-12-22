//! Role catalog and immutable, per-turn inheritance for Quench-managed agents.
//! Providers supply completions; this does not assume a vendor-hosted agent API.
use std::sync::Arc;

use crate::{AgentConfig, CustomSubagent, LlmProvider};

/// One local, built-in role. IDs are namespaced so custom roles remain distinct.
pub struct BuiltinRole {
    /// Stable identifier accepted by both delegation tools.
    pub id: &'static str,
    /// English role name.
    pub name: &'static str,
    /// Simplified Chinese role name.
    pub zh: &'static str,
    /// Traditional Chinese role name.
    pub tw: &'static str,
    /// System instructions for this role.
    pub instructions: &'static str,
    /// Restrict this role to workspace inspection tools, regardless of what it asks for.
    pub inspect_only: bool,
}

/// Available even on a fresh install with no saved personas.
pub const BUILTIN_ROLES: &[BuiltinRole] = &[
    BuiltinRole {
        id: "builtin:explorer",
        name: "Explorer",
        zh: "代码探索",
        tw: "程式碼探索",
        instructions: "Inspect the workspace without making changes. Locate relevant code and report concrete file references.",
        inspect_only: true,
    },
    BuiltinRole {
        id: "builtin:reviewer",
        name: "Reviewer",
        zh: "代码审查",
        tw: "程式碼審查",
        instructions: "Review the workspace without making changes. Report actionable findings and missing tests, citing file locations.",
        inspect_only: true,
    },
    BuiltinRole {
        id: "builtin:worker",
        name: "Implementation worker",
        zh: "实现助手",
        tw: "實作助手",
        instructions: "Implement the assigned change within the parent's permission limits. Verify changes and state what could not be checked.",
        inspect_only: false,
    },
];

pub(crate) type ParentTurn = (Arc<AgentConfig>, Arc<dyn LlmProvider>);
tokio::task_local! {
    // A registry outlives a turn. Never use process-wide mutable model/policy state:
    // concurrent sessions and an in-flight turn can all have different providers.
    pub(crate) static PARENT_TURN: ParentTurn;
}

pub(crate) fn active_turn() -> Option<ParentTurn> {
    PARENT_TURN.try_with(Clone::clone).ok()
}

pub(crate) struct Role<'a> {
    pub instructions: &'a str,
    pub model: Option<&'a str>,
    pub fallback: Option<&'a str>,
    pub inspect_only: bool,
}

pub(crate) fn role<'a>(id: &str, custom: &'a [CustomSubagent]) -> Option<Role<'a>> {
    if let Some(builtin) = BUILTIN_ROLES.iter().find(|r| r.id == id) {
        return Some(Role {
            instructions: builtin.instructions,
            model: None,
            fallback: None,
            inspect_only: builtin.inspect_only,
        });
    }
    custom.iter().find(|r| r.id == id).map(|r| Role {
        instructions: r.system_prompt.trim(),
        model: r.model.as_deref().filter(|s| !s.trim().is_empty()),
        fallback: r.fallback_model.as_deref().filter(|s| !s.trim().is_empty()),
        inspect_only: false,
    })
}

pub(crate) fn role_ids(config: Option<&AgentConfig>) -> Vec<&str> {
    BUILTIN_ROLES
        .iter()
        .map(|r| r.id)
        .chain(
            config
                .into_iter()
                .flat_map(|c| c.custom_subagents.iter().map(|r| r.id.as_str())),
        )
        .collect()
}

pub(crate) fn inspection_tool(name: &str) -> bool {
    matches!(name, "read_file" | "glob" | "grep_search")
}
