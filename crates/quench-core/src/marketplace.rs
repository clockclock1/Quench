//! Built-in MCP, Skill, and Plugin Marketplaces + local `.quenchplug`/`.piplug` installer.
//!
//! Provides offline-ready curated catalogs (and optional remote JSON registry fetching)
//! so users can discover and one-click install MCP servers, Skills, and Plugins directly
//! inside Quench.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use quench_tools::{McpServerConfig, WorkspaceRoot, save_workspace_skill};
use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Category of an item listed in the marketplace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MarketKind {
    /// Model Context Protocol server preset.
    Mcp,
    /// Reusable Markdown Skill template.
    Skill,
    /// Full plugin package (may bundle skills, MCP servers, modes, commands, themes).
    Plugin,
}

/// Curated MCP server entry in the MCP Market.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpMarketEntry {
    /// Stable slug id (also used as the MCP server name).
    pub id: String,
    /// Display name.
    pub name: String,
    /// Short description.
    pub description: String,
    /// Category tag (e.g. `developer`, `database`, `browser`, `docs`).
    pub category: String,
    /// Stdio command (empty when `url` is used).
    #[serde(default)]
    pub command: String,
    /// Stdio args.
    #[serde(default)]
    pub args: Vec<String>,
    /// Optional Streamable HTTP / SSE URL.
    #[serde(default)]
    pub url: Option<String>,
    /// Required environment variable keys the user should configure (e.g. `GITHUB_TOKEN`).
    #[serde(default)]
    pub required_env: Vec<String>,
}

impl McpMarketEntry {
    /// Converts this marketplace item into an [`McpServerConfig`] ready for `AppSettings`.
    pub fn to_mcp_config(&self, env_values: BTreeMap<String, String>) -> McpServerConfig {
        if let Some(url) = self.url.as_deref().filter(|u| !u.trim().is_empty()) {
            McpServerConfig::http(&self.id, url, env_values)
        } else {
            let mut cfg = McpServerConfig::new(&self.id, &self.command, self.args.clone());
            cfg.env = env_values;
            cfg
        }
    }
}

/// Curated reusable Skill entry in the Skill Market.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillMarketEntry {
    /// Stable skill slug.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Short catalog description.
    pub description: String,
    /// Category tag.
    pub category: String,
    /// Full Markdown instruction body installed into `SKILL.md`.
    pub body: String,
}

/// Curated Plugin bundle entry in the Plugin Market.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginMarketEntry {
    /// Plugin slug id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Semantic version string.
    pub version: String,
    /// Publisher / author.
    pub author: String,
    /// Description.
    pub description: String,
    /// Category tag.
    pub category: String,
    /// Capabilities advertised by this plugin (`skills`, `mcp`, `modes`, `theme`, `service`).
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Bundled skills installed with this plugin.
    #[serde(default)]
    pub skills: Vec<SkillMarketEntry>,
    /// Optional bundled MCP server configs.
    #[serde(default)]
    pub mcp_servers: Vec<McpServerConfig>,
}

/// Unified marketplace catalog returned to the UI.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketplaceCatalog {
    /// MCP server entries.
    pub mcp: Vec<McpMarketEntry>,
    /// Skill entries.
    pub skills: Vec<SkillMarketEntry>,
    /// Plugin entries.
    pub plugins: Vec<PluginMarketEntry>,
}

/// Returns the built-in curated MCP, Skill, and Plugin marketplace catalog.
pub fn builtin_marketplace() -> MarketplaceCatalog {
    MarketplaceCatalog {
        mcp: vec![
            McpMarketEntry {
                id: "context7".into(),
                name: "Context7 Docs".into(),
                description: "Fetch up-to-date library documentation and code examples.".into(),
                category: "docs".into(),
                command: "npx".into(),
                args: vec!["-y".into(), "@upstash/context7-mcp".into()],
                url: None,
                required_env: vec![],
            },
            McpMarketEntry {
                id: "github".into(),
                name: "GitHub".into(),
                description: "Search repositories, inspect PRs, issues, and CI runs.".into(),
                category: "developer".into(),
                command: "npx".into(),
                args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
                url: None,
                required_env: vec!["GITHUB_PERSONAL_ACCESS_TOKEN".into()],
            },
            McpMarketEntry {
                id: "filesystem".into(),
                name: "Filesystem".into(),
                description: "Scoped file operations on explicitly authorized directories.".into(),
                category: "system".into(),
                command: "npx".into(),
                args: vec!["-y".into(), "@modelcontextprotocol/server-filesystem".into(), ".".into()],
                url: None,
                required_env: vec![],
            },
            McpMarketEntry {
                id: "memory".into(),
                name: "Knowledge Graph Memory".into(),
                description: "Persistent entity & relation memory across agent sessions.".into(),
                category: "memory".into(),
                command: "npx".into(),
                args: vec!["-y".into(), "@modelcontextprotocol/server-memory".into()],
                url: None,
                required_env: vec![],
            },
            McpMarketEntry {
                id: "postgres".into(),
                name: "PostgreSQL".into(),
                description: "Read-only schema inspection and SQL query execution.".into(),
                category: "database".into(),
                command: "npx".into(),
                args: vec!["-y".into(), "@modelcontextprotocol/server-postgres".into()],
                url: None,
                required_env: vec!["POSTGRES_URL".into()],
            },
            McpMarketEntry {
                id: "playwright".into(),
                name: "Playwright Browser".into(),
                description: "Automate headless/headed browsers with accessibility snapshots.".into(),
                category: "browser".into(),
                command: "npx".into(),
                args: vec!["-y".into(), "@playwright/mcp@latest".into()],
                url: None,
                required_env: vec![],
            },
            McpMarketEntry {
                id: "sequential-thinking".into(),
                name: "Sequential Thinking".into(),
                description: "Structured step-by-step reflective reasoning scratchpad.".into(),
                category: "reasoning".into(),
                command: "npx".into(),
                args: vec![
                    "-y".into(),
                    "@modelcontextprotocol/server-sequential-thinking".into(),
                ],
                url: None,
                required_env: vec![],
            },
        ],
        skills: vec![
            SkillMarketEntry {
                id: "code-review".into(),
                name: "Code Review".into(),
                description: "Audit diffs for correctness, security, race conditions, and edge cases."
                    .into(),
                category: "quality".into(),
                body: "# Code Review\n\nReview changes systematically:\n1. Inspect git diff and surrounding callers.\n2. Check error handling, boundary conditions, concurrency, and security.\n3. Report concrete file:line findings ordered by severity.\n".into(),
            },
            SkillMarketEntry {
                id: "tdd-workflow".into(),
                name: "Test-Driven Development".into(),
                description: "Write failing black-box tests first, then implement minimal green code."
                    .into(),
                category: "testing".into(),
                body: "# Test-Driven Development\n\n1. Reproduce the requirement or bug with a failing test.\n2. Implement the minimal clean fix.\n3. Re-run the full test suite and linter before declaring done.\n".into(),
            },
            SkillMarketEntry {
                id: "rust-perf".into(),
                name: "Rust Performance Audit".into(),
                description: "Find unnecessary clones, allocations, lock contention, and hot-loop overhead."
                    .into(),
                category: "rust".into(),
                body: "# Rust Performance Audit\n\nInspect hot paths for:\n- Unnecessary `.clone()` and `String`/`Vec` reallocations\n- Holding `Mutex` guards across `.await` points\n- Blocking I/O on async executor threads\n".into(),
            },
            SkillMarketEntry {
                id: "security-audit".into(),
                name: "Security Audit".into(),
                description: "Check path traversal, command injection, secret leaks, and auth checks."
                    .into(),
                category: "security".into(),
                body: "# Security Audit\n\nVerify:\n- All user-controlled paths pass sandbox canonicalization\n- Secrets are masked in Debug/logs and never committed\n- Shell commands avoid unquoted interpolation\n".into(),
            },
            SkillMarketEntry {
                id: "release-prep".into(),
                name: "Release Checklist".into(),
                description: "Prepare changelog, version bumps, CI checks, and release notes.".into(),
                category: "workflow".into(),
                body: "# Release Checklist\n\n1. Run fmt, clippy -D warnings, and full workspace tests.\n2. Summarize merged commits into CHANGELOG.md.\n3. Verify release workflow artifacts and tag cleanly.\n".into(),
            },
        ],
        plugins: vec![
            PluginMarketEntry {
                id: "rust-pro-pack".into(),
                name: "Rust Pro Pack".into(),
                version: "1.0.0".into(),
                author: "Quench Official".into(),
                description: "Bundles Rust review, performance audit, and clippy workflow skills."
                    .into(),
                category: "rust".into(),
                capabilities: vec!["skills".into()],
                skills: vec![SkillMarketEntry {
                    id: "rust-clippy-fix".into(),
                    name: "Clippy Zero-Warning Fixer".into(),
                    description: "Resolve clippy pedantic/warning diagnostics cleanly.".into(),
                    category: "rust".into(),
                    body: "# Clippy Zero-Warning Fixer\n\nRun `cargo clippy --workspace --all-targets -- -D warnings` and fix root causes rather than suppressing lints.\n".into(),
                }],
                mcp_servers: vec![],
            },
            PluginMarketEntry {
                id: "docs-companion".into(),
                name: "Docs Companion".into(),
                version: "1.0.0".into(),
                author: "Quench Official".into(),
                description: "Combines Context7 MCP server with technical documentation skills."
                    .into(),
                category: "docs".into(),
                capabilities: vec!["mcp".into(), "skills".into()],
                skills: vec![SkillMarketEntry {
                    id: "tech-docs".into(),
                    name: "Technical Docs Writer".into(),
                    description: "Write concise READMEs, ADRs, and API guides grounded in real code."
                        .into(),
                    category: "docs".into(),
                    body: "# Technical Docs Writer\n\nAlways inspect real source files before documenting APIs, flags, or architecture diagrams.\n".into(),
                }],
                mcp_servers: vec![McpServerConfig::new(
                    "context7",
                    "npx",
                    ["-y", "@upstash/context7-mcp"],
                )],
            },
        ],
    }
}

/// Filters a [`MarketplaceCatalog`] by case-insensitive substring query.
pub fn filter_marketplace(catalog: &MarketplaceCatalog, query: &str) -> MarketplaceCatalog {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return catalog.clone();
    }
    MarketplaceCatalog {
        mcp: catalog
            .mcp
            .iter()
            .filter(|e| {
                e.id.to_ascii_lowercase().contains(&needle)
                    || e.name.to_ascii_lowercase().contains(&needle)
                    || e.description.to_ascii_lowercase().contains(&needle)
                    || e.category.to_ascii_lowercase().contains(&needle)
            })
            .cloned()
            .collect(),
        skills: catalog
            .skills
            .iter()
            .filter(|e| {
                e.id.to_ascii_lowercase().contains(&needle)
                    || e.name.to_ascii_lowercase().contains(&needle)
                    || e.description.to_ascii_lowercase().contains(&needle)
                    || e.category.to_ascii_lowercase().contains(&needle)
            })
            .cloned()
            .collect(),
        plugins: catalog
            .plugins
            .iter()
            .filter(|e| {
                e.id.to_ascii_lowercase().contains(&needle)
                    || e.name.to_ascii_lowercase().contains(&needle)
                    || e.description.to_ascii_lowercase().contains(&needle)
                    || e.category.to_ascii_lowercase().contains(&needle)
            })
            .cloned()
            .collect(),
    }
}

/// Installs a marketplace skill into `<workspace>/.quench/skills/<id>/SKILL.md`.
pub fn install_market_skill(
    workspace: &Path,
    entry: &SkillMarketEntry,
) -> Result<String, CoreError> {
    let root = WorkspaceRoot::new(workspace)?;
    let saved = save_workspace_skill(&root, &entry.name, &entry.description, &entry.body)?;
    Ok(saved.id)
}

/// Installs a marketplace plugin bundle into `<plugins_root>/<plugin_id>/` (manifest + skills + mcp).
pub fn install_market_plugin(
    plugins_root: &Path,
    entry: &PluginMarketEntry,
) -> Result<PathBuf, CoreError> {
    let slug = sanitize_plugin_slug(&entry.id)?;
    let dir = plugins_root.join(&slug);
    std::fs::create_dir_all(&dir).map_err(|e| {
        CoreError::Config(format!(
            "failed to create plugin dir `{}`: {e}",
            dir.display()
        ))
    })?;

    let manifest = serde_json::json!({
        "schema_version": 1,
        "name": entry.name,
        "version": entry.version,
        "description": entry.description,
        "author": entry.author,
        "capabilities": entry.capabilities,
        "mcp_servers": entry.mcp_servers,
    });
    let manifest_path = dir.join("plugin.json");
    let json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| CoreError::Config(format!("failed to serialize plugin manifest: {e}")))?;
    std::fs::write(&manifest_path, format!("{json}\n")).map_err(|e| {
        CoreError::Config(format!(
            "failed to write `{}`: {e}",
            manifest_path.display()
        ))
    })?;

    for skill in &entry.skills {
        let skill_dir = dir.join("skills").join(&skill.id);
        std::fs::create_dir_all(&skill_dir).map_err(|e| {
            CoreError::Config(format!(
                "failed to create skill dir `{}`: {e}",
                skill_dir.display()
            ))
        })?;
        let doc = format!(
            "---\nname: {}\ndescription: {}\n---\n\n{}\n",
            skill.name, skill.description, skill.body
        );
        std::fs::write(skill_dir.join("SKILL.md"), doc)
            .map_err(|e| CoreError::Config(format!("failed to write skill `{}`: {e}", skill.id)))?;
    }
    Ok(dir)
}

/// Uninstalls an installed plugin directory `<plugins_root>/<plugin_id>` safely.
pub fn uninstall_plugin(plugins_root: &Path, plugin_id: &str) -> Result<bool, CoreError> {
    let slug = sanitize_plugin_slug(plugin_id)?;
    let target = plugins_root.join(slug);
    if !target.exists() {
        return Ok(false);
    }
    std::fs::remove_dir_all(&target).map_err(|e| {
        CoreError::Config(format!(
            "failed to uninstall plugin `{}`: {e}",
            target.display()
        ))
    })?;
    Ok(true)
}

fn sanitize_plugin_slug(raw: &str) -> Result<String, CoreError> {
    let slug = raw.trim();
    if slug.is_empty()
        || slug.contains("..")
        || slug.contains('/')
        || slug.contains('\\')
        || !slug
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(CoreError::Config(format!("invalid plugin id `{raw}`")));
    }
    Ok(slug.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marketplace_search_and_install_round_trip() {
        let catalog = builtin_marketplace();
        assert!(!catalog.mcp.is_empty());
        assert!(!catalog.skills.is_empty());
        assert!(!catalog.plugins.is_empty());

        let filtered = filter_marketplace(&catalog, "rust");
        assert!(filtered.skills.iter().any(|s| s.id == "rust-perf"));
        assert!(filtered.plugins.iter().any(|p| p.id == "rust-pro-pack"));

        let ws = tempfile::tempdir().unwrap();
        let installed_skill = install_market_skill(ws.path(), &catalog.skills[0]).unwrap();
        assert!(!installed_skill.is_empty());

        let plugins_dir = tempfile::tempdir().unwrap();
        let installed_dir = install_market_plugin(plugins_dir.path(), &catalog.plugins[0]).unwrap();
        assert!(installed_dir.join("plugin.json").is_file());
        assert!(uninstall_plugin(plugins_dir.path(), &catalog.plugins[0].id).unwrap());
        assert!(!installed_dir.exists());
    }
}
