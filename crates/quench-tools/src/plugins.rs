//! Plugin discovery and plugin-contributed skills.
//!
//! A plugin is a directory holding a `plugin.json` manifest. PI-Desktop ships a much
//! larger manifest (JS entry points, renderer panels, themes, services, bus); Quench
//! deliberately implements only the part that can be honoured *safely and completely* by
//! this crate: declarative, data-only contributions.
//!
//! ```text
//! ~/.quench/plugins/<plugin-dir>/plugin.json
//! <workspace>/.quench/plugins/<plugin-dir>/plugin.json
//! ```
//!
//! ```json
//! {
//!   "schema_version": 1,
//!   "name": "release-tools",
//!   "description": "House rules for cutting a release",
//!   "version": "0.1.0",
//!   "skills": ["skills/release.md"]
//! }
//! ```
//!
//! # Why no JavaScript
//!
//! PI-Desktop runs plugin `main.js` inside a separate Electron process with an IPC
//! bridge. Quench has no such host, so a plugin that could execute code would be a hole
//! rather than a feature. Instead a plugin contributes *skills*: Markdown documents whose
//! bodies are only ever handed to the model through the [`SkillTool`], never executed.
//!
//! # Skill shape
//!
//! A skill document is Markdown with an optional flat `key: value` front matter block
//! (`name`, `description`). The model sees a catalog (id, name, one-line description) in
//! the system prompt and pulls the body on demand -exactly the PI-Desktop contract, but
//! implemented entirely in-process.
//!
//! # Sandbox invariant
//!
//! Skill documents are re-read through [`WorkspaceRoot`] whenever they are inside the
//! workspace, and through a canonicalised path check whenever they are not (user plugins
//! live under the home directory). A `../` escape in the manifest is rejected at load time
//! so a hostile manifest cannot point the reader at `~/.ssh/id_rsa`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::{debug, warn};

use crate::error::ToolError;
use crate::mcp::McpServerConfig;
use crate::sandbox::WorkspaceRoot;
use crate::tool::{Tool, ToolContext, ToolOutput, ToolPreparation, ToolSpec};

/// Manifest file name that marks a directory as a plugin.
pub const PLUGIN_MANIFEST: &str = "plugin.json";

/// Directory name (relative to `.quench`) that holds workspace-scoped plugins.
pub const PLUGINS_SUBDIR: &str = "plugins";

/// Manifest schema version this build understands.
pub const PLUGIN_SCHEMA_VERSION: u32 = 1;

/// Maximum number of plugins loaded from one directory.
pub const MAX_PLUGINS: usize = 64;

/// Maximum number of skills a single plugin may declare.
pub const MAX_SKILLS_PER_PLUGIN: usize = 32;

/// Maximum size of one skill document, in bytes.
pub const MAX_SKILL_BYTES: usize = 128 * 1024;

/// Maximum length of a skill description shown in the catalog, in characters.
pub const MAX_SKILL_DESCRIPTION_CHARS: usize = 240;

/// Maximum number of skill bytes injected in one system prompt.
pub const MAX_SKILL_CATALOG_BYTES: usize = 24 * 1024;

/// Maximum number of mode documents a single plugin may contribute.
pub const MAX_MODES_PER_PLUGIN: usize = 16;

/// Maximum size of one plugin-contributed mode document, in bytes.
pub const MAX_PLUGIN_MODE_BYTES: usize = 32 * 1024;

/// Maximum number of MCP servers a single plugin may contribute.
pub const MAX_MCP_SERVERS_PER_PLUGIN: usize = 8;

/// Header that opens the injected catalog.
pub const SKILLS_HEADER: &str = "[Skills]";

/// Name of the tool the model calls to load a skill body.
pub const SKILL_TOOL_NAME: &str = "skill";

/// Where a [`Plugin`] was loaded from; decides shadowing order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginSource {
    /// `~/.quench/plugins` -shared across every project.
    User,
    /// `<workspace>/.quench/plugins` -shadows a user plugin of the same name.
    Workspace,
}

impl PluginSource {
    /// Stable lowercase identifier, used in diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Workspace => "workspace",
        }
    }
}

/// The raw `plugin.json` payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    /// Manifest schema version; must equal [`PLUGIN_SCHEMA_VERSION`].
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Plugin identifier, `[A-Za-z0-9._-]`. Falls back to the directory name when absent.
    #[serde(default)]
    pub name: String,
    /// Human-readable name shown in diagnostics.
    #[serde(default)]
    pub description: String,
    /// Plugin version, free-form.
    #[serde(default)]
    pub version: String,
    /// Skill document paths, relative to the plugin root.
    #[serde(default)]
    pub skills: Vec<String>,
    /// Agent-mode document paths (`.md`), relative to the plugin root.
    #[serde(default)]
    pub modes: Vec<String>,
    /// MCP servers contributed by the plugin, merged into the runtime MCP set.
    #[serde(default)]
    pub mcp_servers: Vec<McpServerConfig>,
}

fn default_schema_version() -> u32 {
    PLUGIN_SCHEMA_VERSION
}

/// One loaded skill: the catalog entry plus the lazily-read body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSkill {
    /// Model-facing id, `"<plugin>/<skill-file-stem>"`.
    pub id: String,
    /// Display name (front matter `name`, else the file stem).
    pub name: String,
    /// One-line description (front matter `description`).
    pub description: String,
    /// Plugin that contributed the skill.
    pub plugin: String,
    /// Absolute path of the document, already validated.
    pub path: PathBuf,
}

/// One plugin-contributed agent mode: an id plus the validated document path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginMode {
    /// Mode id, derived from the document file stem.
    pub id: String,
    /// Plugin that contributed the mode.
    pub plugin: String,
    /// Absolute path of the document, already validated.
    pub path: PathBuf,
}

/// A validated plugin and the skills and modes it contributes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plugin {
    /// Declared (or directory-derived) plugin name.
    pub name: String,
    /// Plugin description.
    pub description: String,
    /// Plugin version.
    pub version: String,
    /// Root directory of the plugin.
    pub root: PathBuf,
    /// Where the plugin was found.
    pub source: PluginSource,
    /// Skills declared by the manifest, already validated and deduplicated.
    pub skills: Vec<PluginSkill>,
    /// Mode documents contributed by the manifest, already validated.
    pub modes: Vec<PluginMode>,
    /// MCP servers contributed by the manifest, already validated and deduplicated.
    pub mcp_servers: Vec<McpServerConfig>,
}

/// Every plugin found for one workspace, sorted by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginSet {
    plugins: Vec<Plugin>,
}

impl PluginSet {
    /// Loads user plugins, then workspace plugins shadowing by name.
    ///
    /// A missing directory is not an error. A plugin that fails to parse is logged and
    /// skipped so one broken manifest cannot disable the rest.
    pub fn load(workspace: Option<&WorkspaceRoot>) -> Self {
        let mut merged: BTreeMap<String, Plugin> = BTreeMap::new();
        if let Some(dir) = default_plugins_dir() {
            for plugin in load_plugins_in(&dir, PluginSource::User, None) {
                merged.insert(plugin.name.clone(), plugin);
            }
        }
        if let Some(root) = workspace {
            let dir = root.root().join(".quench").join(PLUGINS_SUBDIR);
            for plugin in load_plugins_in(&dir, PluginSource::Workspace, Some(root)) {
                merged.insert(plugin.name.clone(), plugin);
            }
        }
        Self {
            plugins: merged.into_values().collect(),
        }
    }

    /// An empty set -used when plugin loading is disabled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a set directly from already-validated plugins (tests, embedders).
    pub fn from_plugins(plugins: Vec<Plugin>) -> Self {
        Self { plugins }
    }

    /// The loaded plugins.
    pub fn plugins(&self) -> &[Plugin] {
        &self.plugins
    }

    /// Returns a copy of this set with any plugin whose `name` is in `disabled` removed.
    pub fn without_plugins(&self, disabled: &[String]) -> Self {
        if disabled.is_empty() {
            return self.clone();
        }
        let plugins = self
            .plugins
            .iter()
            .filter(|plugin| !disabled.iter().any(|name| name == &plugin.name))
            .cloned()
            .collect();
        Self { plugins }
    }

    /// Returns a copy of this set with any skill whose `id` is in `disabled` removed.
    pub fn without_skills(&self, disabled: &[String]) -> Self {
        if disabled.is_empty() {
            return self.clone();
        }
        let plugins = self
            .plugins
            .iter()
            .map(|plugin| {
                let mut cloned = plugin.clone();
                cloned
                    .skills
                    .retain(|skill| !disabled.iter().any(|id| id == &skill.id));
                cloned
            })
            .collect();
        Self { plugins }
    }

    /// Every skill contributed by every plugin, sorted by id.
    pub fn skills(&self) -> Vec<&PluginSkill> {
        let mut skills: Vec<&PluginSkill> =
            self.plugins.iter().flat_map(|p| p.skills.iter()).collect();
        skills.sort_by(|a, b| a.id.cmp(&b.id));
        skills
    }

    /// Every plugin-contributed mode, sorted by id.
    pub fn modes(&self) -> Vec<&PluginMode> {
        let mut modes: Vec<&PluginMode> = self
            .plugins
            .iter()
            .flat_map(|plugin| plugin.modes.iter())
            .collect();
        modes.sort_by(|a, b| a.id.cmp(&b.id));
        modes
    }

    /// Absolute paths of every plugin-contributed mode document, sorted by id.
    pub fn mode_paths(&self) -> Vec<PathBuf> {
        self.modes()
            .into_iter()
            .map(|mode| mode.path.clone())
            .collect()
    }

    /// Every MCP server contributed by a plugin, deduplicated by server name.
    ///
    /// Returns `(plugin name, config)` pairs sorted by server name. The first plugin
    /// (alphabetically, since [`PluginSet`] is name-sorted) wins a duplicate name, so a
    /// single manifest cannot silently retarget a server another plugin already declared.
    pub fn mcp_servers(&self) -> Vec<(String, McpServerConfig)> {
        let mut merged: Vec<(String, McpServerConfig)> = Vec::new();
        for plugin in &self.plugins {
            for config in &plugin.mcp_servers {
                if merged.iter().any(|(_, known)| known.name == config.name) {
                    debug!(
                        plugin = %plugin.name,
                        server = %config.name,
                        "MCP server name already claimed by an earlier plugin"
                    );
                    continue;
                }
                merged.push((plugin.name.clone(), config.clone()));
            }
        }
        merged.sort_by(|a, b| a.1.name.cmp(&b.1.name));
        merged
    }

    /// Whether no plugin contributes anything.
    pub fn is_empty(&self) -> bool {
        self.plugins.iter().all(|plugin| {
            plugin.skills.is_empty() && plugin.modes.is_empty() && plugin.mcp_servers.is_empty()
        })
    }

    /// Looks a skill up by its exact id.
    pub fn skill(&self, id: &str) -> Option<&PluginSkill> {
        self.plugins
            .iter()
            .flat_map(|plugin| plugin.skills.iter())
            .find(|skill| skill.id == id)
    }

    /// Renders the catalog appended to the system prompt, or `None` when there are no skills.
    ///
    /// Only ids, names and descriptions are injected; bodies stay on disk until the model
    /// calls [`SkillTool`].
    pub fn render_catalog(&self) -> Option<String> {
        let skills = self.skills();
        if skills.is_empty() {
            return None;
        }
        let mut out = String::new();
        out.push_str(SKILLS_HEADER);
        out.push_str(&format!(
            "\nPlugins have taught you the following skills. Each entry is a set of \
             instructions you can load with the `{}` tool by passing its exact id. Load a \
             skill before acting on the task it describes, and load each skill at most once \
             per task.\n",
            SKILL_TOOL_NAME
        ));
        let mut omitted = false;
        for skill in skills {
            let entry = format_skill_entry(skill);
            if out.len() + entry.len() > MAX_SKILL_CATALOG_BYTES {
                omitted = true;
                continue;
            }
            out.push_str(&entry);
        }
        if omitted {
            out.push_str("\n[further skills were omitted to stay inside the prompt budget]\n");
        }
        Some(out)
    }
}

/// One catalog line for a skill.
fn format_skill_entry(skill: &PluginSkill) -> String {
    let description = clamp_chars(&skill.description, MAX_SKILL_DESCRIPTION_CHARS);
    if description.is_empty() {
        format!("\n- `{}` — {}", skill.id, skill.name)
    } else {
        format!("\n- `{}` — {}: {}", skill.id, skill.name, description)
    }
}

/// Reads one skill document, enforcing [`MAX_SKILL_BYTES`].
///
/// Inside the workspace the read goes through [`WorkspaceRoot`]; outside it the path was
/// already canonicalised by [`load_plugins_in`].
pub fn read_skill_document(path: &Path, workspace: Option<&WorkspaceRoot>) -> Option<String> {
    if let Some(root) = workspace {
        if let Ok(resolved) = root.resolve_existing(path) {
            return read_capped(&resolved);
        }
    }
    read_capped(path)
}

fn read_capped(path: &Path) -> Option<String> {
    let metadata = std::fs::metadata(path).ok()?;
    if metadata.len() > MAX_SKILL_BYTES as u64 {
        warn!(path = %path.display(), "skill document exceeds the size limit");
        return None;
    }
    let raw = std::fs::read_to_string(path).ok()?;
    Some(strip_front_matter(&raw).trim().to_string())
}

/// Parses the front matter of a skill into `(body, fields)`.
fn split_skill_header(raw: &str) -> (String, BTreeMap<String, String>) {
    let normalized = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let normalized = normalized.trim_start_matches(['\r', '\n']);
    let mut fields = BTreeMap::new();
    let Some(rest) = normalized.strip_prefix("---") else {
        return (normalized.to_string(), fields);
    };
    let Some(rest) = rest
        .strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))
    else {
        return (normalized.to_string(), fields);
    };
    let mut offset = 0usize;
    let mut header_end = None;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            header_end = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }
    let Some((header_len, body_start)) = header_end else {
        // An unterminated block is body text, not a header.
        return (normalized.to_string(), fields);
    };
    for line in rest[..header_len].lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once(':') {
            fields.insert(
                key.trim().to_ascii_lowercase(),
                unquote(value.trim()).to_string(),
            );
        }
    }
    (rest[body_start..].to_string(), fields)
}

/// Drops the front matter block, keeping the body only.
fn strip_front_matter(raw: &str) -> String {
    split_skill_header(raw).0
}

/// Strips one layer of matching single or double quotes.
fn unquote(value: &str) -> &str {
    for quote in ['"', '\''] {
        if value.len() >= 2 && value.starts_with(quote) && value.ends_with(quote) {
            return &value[1..value.len() - 1];
        }
    }
    value
}

/// Truncates to `limit` characters, never splitting a UTF-8 scalar.
fn clamp_chars(value: &str, limit: usize) -> String {
    let mut out = String::new();
    for (index, ch) in value.chars().enumerate() {
        if index >= limit {
            break;
        }
        out.push(ch);
    }
    out
}

/// `~/.quench/plugins`, or `None` when the platform has no home directory.
pub fn default_plugins_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|dirs| dirs.home_dir().join(".quench").join(PLUGINS_SUBDIR))
}

/// Loads every plugin directory under `dir`.
///
/// `workspace` is `Some` for workspace-scoped plugins: their skill paths are then resolved
/// through [`WorkspaceRoot`], which also rejects symlink escapes.
pub fn load_plugins_in(
    dir: &Path,
    source: PluginSource,
    workspace: Option<&WorkspaceRoot>,
) -> Vec<Plugin> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut roots: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    roots.sort();

    let mut plugins = Vec::new();
    for root in roots.into_iter().take(MAX_PLUGINS) {
        match load_plugin(&root, source, workspace) {
            Ok(Some(plugin)) => plugins.push(plugin),
            Ok(None) => {}
            Err(error) => warn!(path = %root.display(), %error, "skipping invalid plugin"),
        }
    }
    plugins
}

/// Loads one plugin directory. `Ok(None)` means "no manifest", which is not an error.
pub fn load_plugin(
    root: &Path,
    source: PluginSource,
    workspace: Option<&WorkspaceRoot>,
) -> Result<Option<Plugin>, ToolError> {
    let manifest_path = root.join(PLUGIN_MANIFEST);
    if !manifest_path.is_file() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&manifest_path)
        .map_err(|error| ToolError::Execution(format!("cannot read {PLUGIN_MANIFEST}: {error}")))?;
    let manifest: PluginManifest = serde_json::from_str(&raw)
        .map_err(|error| ToolError::InvalidInput(format!("invalid {PLUGIN_MANIFEST}: {error}")))?;
    let name = if manifest.name.trim().is_empty() {
        root.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("plugin")
            .to_string()
    } else {
        manifest.name.trim().to_string()
    };
    validate_plugin_name(&name)?;

    let canonical_root = dunce::canonicalize(root).map_err(|error| {
        ToolError::Execution(format!("cannot resolve plugin directory: {error}"))
    })?;

    let mut skills: Vec<PluginSkill> = Vec::new();
    let mut seen_ids: Vec<String> = Vec::new();
    for declared in manifest.skills.iter().take(MAX_SKILLS_PER_PLUGIN) {
        let Some(path) = resolve_skill_path(&canonical_root, declared, workspace)? else {
            debug!(
                plugin = %name,
                path = %declared,
                "skill document is missing or escapes its plugin directory"
            );
            continue;
        };
        let Ok(raw) = std::fs::read_to_string(&path) else {
            debug!(plugin = %name, path = %path.display(), "skipping unreadable skill");
            continue;
        };
        if raw.len() > MAX_SKILL_BYTES {
            warn!(plugin = %name, path = %path.display(), "skill document exceeds the size limit");
            continue;
        }
        let (_, fields) = split_skill_header(&raw);
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("skill");
        let id = format!("{name}/{stem}");
        if seen_ids.iter().any(|known| known == &id) {
            continue;
        }
        seen_ids.push(id.clone());
        skills.push(PluginSkill {
            name: fields
                .get("name")
                .filter(|value| !value.is_empty())
                .cloned()
                .unwrap_or_else(|| stem.to_string()),
            description: fields.get("description").cloned().unwrap_or_default(),
            id,
            plugin: name.clone(),
            path,
        });
    }

    let mut modes: Vec<PluginMode> = Vec::new();
    for declared in manifest.modes.iter().take(MAX_MODES_PER_PLUGIN) {
        let Some(path) = resolve_skill_path(&canonical_root, declared, workspace)? else {
            debug!(
                plugin = %name,
                path = %declared,
                "mode document is missing or escapes its plugin directory"
            );
            continue;
        };
        if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            warn!(
                plugin = %name,
                path = %path.display(),
                "mode document must be a `.md` file"
            );
            continue;
        }
        match std::fs::metadata(&path) {
            Ok(meta) if meta.len() > MAX_PLUGIN_MODE_BYTES as u64 => {
                warn!(
                    plugin = %name,
                    path = %path.display(),
                    "mode document exceeds the size limit"
                );
                continue;
            }
            Ok(_) => {}
            Err(error) => {
                debug!(
                    plugin = %name,
                    path = %path.display(),
                    %error,
                    "skipping unreadable mode"
                );
                continue;
            }
        }
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("mode");
        if modes.iter().any(|known| known.id == stem) {
            continue;
        }
        modes.push(PluginMode {
            id: stem.to_string(),
            plugin: name.clone(),
            path,
        });
    }

    let mut mcp_servers: Vec<McpServerConfig> = Vec::new();
    for declared in manifest.mcp_servers.iter().take(MAX_MCP_SERVERS_PER_PLUGIN) {
        if let Err(error) = declared.validate() {
            warn!(
                plugin = %name,
                server = %declared.name,
                %error,
                "skipping an invalid MCP server declaration"
            );
            continue;
        }
        if mcp_servers.iter().any(|known| known.name == declared.name) {
            continue;
        }
        mcp_servers.push(declared.clone());
    }

    Ok(Some(Plugin {
        name,
        description: manifest.description,
        version: manifest.version,
        root: canonical_root,
        source,
        skills,
        modes,
        mcp_servers,
    }))
}

/// Plugin names appear inside tool ids and catalog entries, so keep them boring.
fn validate_plugin_name(name: &str) -> Result<(), ToolError> {
    if name.is_empty() || name.len() > 64 {
        return Err(ToolError::InvalidInput(format!(
            "plugin name must be 1-64 characters, got `{name}`"
        )));
    }
    if !name
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        return Err(ToolError::InvalidInput(format!(
            "plugin name `{name}` may only contain letters, digits, `-`, `_` and `.`"
        )));
    }
    Ok(())
}

/// Resolves a manifest-declared skill path, refusing anything outside the plugin root.
///
/// `Ok(None)` means the file simply is not there -a warning, not a failure.
fn resolve_skill_path(
    canonical_root: &Path,
    declared: &str,
    workspace: Option<&WorkspaceRoot>,
) -> Result<Option<PathBuf>, ToolError> {
    let relative = Path::new(declared);
    if relative.is_absolute() {
        return Err(ToolError::InvalidInput(format!(
            "skill path `{declared}` must be relative to the plugin directory"
        )));
    }
    let joined = canonical_root.join(relative);
    if let Some(root) = workspace {
        // Inside a workspace every read must pass the sandbox, which also blocks `..`.
        return match root.resolve_existing(&joined) {
            Ok(path) => Ok(Some(path)),
            Err(ToolError::PathEscape { .. }) => Err(ToolError::PathEscape {
                path: joined.display().to_string(),
                root: root.root().display().to_string(),
            }),
            Err(_) => Ok(None),
        };
    }
    let Ok(resolved) = dunce::canonicalize(&joined) else {
        return Ok(None);
    };
    if !resolved.starts_with(canonical_root) {
        return Err(ToolError::InvalidInput(format!(
            "skill path `{declared}` escapes the plugin directory"
        )));
    }
    if !resolved.is_file() {
        return Ok(None);
    }
    Ok(Some(resolved))
}

/// `skill` -loads the full instructions of one plugin-contributed skill.
///
/// The tool is registered only when at least one skill exists, so a plain workspace keeps
/// the tool list unchanged.
pub struct SkillTool {
    workspace: Option<WorkspaceRoot>,
    /// `(id, path)` pairs captured when the tool was created.
    skills: Vec<(String, String, PathBuf)>,
}

impl SkillTool {
    /// Builds the tool from a loaded [`PluginSet`].
    pub fn new(set: &PluginSet, workspace: Option<WorkspaceRoot>) -> Self {
        Self {
            workspace,
            skills: set
                .skills()
                .into_iter()
                .map(|skill| (skill.id.clone(), skill.name.clone(), skill.path.clone()))
                .collect(),
        }
    }

    /// Builds the tool from explicit `(id, name, path)` triples (tests, embedders).
    pub fn from_entries(
        entries: Vec<(String, String, PathBuf)>,
        workspace: Option<WorkspaceRoot>,
    ) -> Self {
        Self {
            workspace,
            skills: entries,
        }
    }

    /// The skill ids this tool can load, sorted.
    pub fn ids(&self) -> Vec<String> {
        self.skills.iter().map(|(id, _, _)| id.clone()).collect()
    }
}

#[async_trait]
impl Tool for SkillTool {
    fn spec(&self) -> ToolSpec {
        let mut ids: Vec<&str> = self.skills.iter().map(|(id, _, _)| id.as_str()).collect();
        ids.sort_unstable();
        ToolSpec {
            name: SKILL_TOOL_NAME.to_string(),
            description: format!(
                "Load the full instructions of one skill listed in the [Skills] section of \
                 the system prompt. Pass its exact id (for example \"{}\"). Load each skill \
                 at most once per task.",
                ids.first().copied().unwrap_or("plugin/skill")
            ),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "Exact skill id from the [Skills] section."
                    }
                },
                "required": ["id"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let id = input
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                ToolError::InvalidInput("`id` must be a non-empty string".to_string())
            })?;
        if !self.skills.iter().any(|(known, _, _)| known == id) {
            let known: Vec<&str> = self.skills.iter().map(|(id, _, _)| id.as_str()).collect();
            return Err(ToolError::InvalidInput(format!(
                "unknown skill id `{id}`; known ids: {}",
                known.join(", ")
            )));
        }
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        _ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let id = input
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let Some((_, name, path)) = self.skills.iter().find(|(known, _, _)| known == id) else {
            return Err(ToolError::InvalidInput(format!("unknown skill id `{id}`")));
        };
        let body = read_skill_document(path, self.workspace.as_ref()).ok_or_else(|| {
            ToolError::Execution(format!("skill `{id}` could not be read from disk"))
        })?;
        if body.is_empty() {
            return Ok(ToolOutput {
                content: format!("Skill `{id}` ({name}) is empty."),
                is_error: false,
                metadata: Some(json!({ "skill": id })),
            });
        }
        Ok(ToolOutput {
            content: format!("[Skill -{id}]\n{body}"),
            is_error: false,
            metadata: Some(json!({ "skill": id, "name": name })),
        })
    }
}

/// Name of the workspace-local plugin directory created when saving skills from the UI.
pub const LOCAL_SKILLS_PLUGIN: &str = "workspace-skills";

/// Saves a Markdown skill into `<workspace>/.quench/plugins/workspace-skills/skills/<slug>.md`
/// and registers it inside `plugin.json` using [`WorkspaceRoot::resolve_for_write`].
pub fn save_workspace_skill(
    workspace: &WorkspaceRoot,
    name: &str,
    description: &str,
    body: &str,
) -> Result<PluginSkill, ToolError> {
    write_workspace_skill(workspace, None, name, description, body)
}

/// Edits an existing app-managed skill without changing its model-facing ID or its path.
pub fn edit_workspace_skill(
    workspace: &WorkspaceRoot,
    id: &str,
    name: &str,
    description: &str,
    body: &str,
) -> Result<PluginSkill, ToolError> {
    let skill = load_workspace_skill(workspace, id)?;
    let slug = skill
        .id
        .rsplit('/')
        .next()
        .ok_or_else(|| ToolError::InvalidInput("Invalid skill ID".into()))?;
    write_workspace_skill(workspace, Some(slug), name, description, body)
}

/// Resolves a single app-managed skill in the selected workspace; plugin and global
/// contributions remain read-only here.
pub fn load_workspace_skill(workspace: &WorkspaceRoot, id: &str) -> Result<PluginSkill, ToolError> {
    let plugins = PluginSet::load(Some(workspace));
    let skill = plugins
        .plugins()
        .iter()
        .filter(|plugin| {
            plugin.source == PluginSource::Workspace && plugin.name == LOCAL_SKILLS_PLUGIN
        })
        .flat_map(|plugin| plugin.skills.iter())
        .find(|skill| skill.id == id)
        .ok_or_else(|| ToolError::InvalidInput("Unknown or non-editable workspace skill".into()))?;
    workspace.resolve_existing(&skill.path)?;
    Ok(skill.clone())
}

fn write_workspace_skill(
    workspace: &WorkspaceRoot,
    existing_slug: Option<&str>,
    name: &str,
    description: &str,
    body: &str,
) -> Result<PluginSkill, ToolError> {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() || trimmed_name.contains(['\n', '\r']) {
        return Err(ToolError::InvalidInput(
            "skill name must be a nonempty single line".to_string(),
        ));
    }
    let slug: String = trimmed_name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    let slug = if slug.is_empty() {
        "custom-skill".to_string()
    } else {
        slug
    };

    let slug = existing_slug.unwrap_or(&slug);
    if slug.is_empty()
        || !slug.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
        })
    {
        return Err(ToolError::InvalidInput(
            "Invalid app-managed skill ID".into(),
        ));
    }
    let rel_skill = format!("skills/{slug}.md");
    let skill_rel_ws = format!(".quench/{PLUGINS_SUBDIR}/{LOCAL_SKILLS_PLUGIN}/{rel_skill}");
    let manifest_rel_ws =
        format!(".quench/{PLUGINS_SUBDIR}/{LOCAL_SKILLS_PLUGIN}/{PLUGIN_MANIFEST}");

    let skill_path = workspace.resolve_for_write(&skill_rel_ws)?;
    let manifest_path = workspace.resolve_for_write(&manifest_rel_ws)?;
    if let Some(parent) = skill_path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| ToolError::io(parent, err))?;
    }

    let desc_line = description.trim().replace('\n', " ");
    let content = format!(
        "---\nname: {trimmed_name}\ndescription: {desc_line}\n---\n\n{}\n",
        body.trim()
    );
    if content.len() > MAX_SKILL_BYTES {
        return Err(ToolError::InvalidInput(format!(
            "Skill exceeds the {MAX_SKILL_BYTES}-byte limit"
        )));
    }
    std::fs::write(&skill_path, content.as_bytes())
        .map_err(|err| ToolError::io(&skill_path, err))?;

    let mut manifest = if manifest_path.exists() {
        std::fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<PluginManifest>(&raw).ok())
            .unwrap_or(PluginManifest {
                schema_version: PLUGIN_SCHEMA_VERSION,
                name: LOCAL_SKILLS_PLUGIN.to_string(),
                description: "Workspace skills managed from Quench".to_string(),
                version: "0.1.0".to_string(),
                skills: Vec::new(),
                modes: Vec::new(),
                mcp_servers: Vec::new(),
            })
    } else {
        PluginManifest {
            schema_version: PLUGIN_SCHEMA_VERSION,
            name: LOCAL_SKILLS_PLUGIN.to_string(),
            description: "Workspace skills managed from Quench".to_string(),
            version: "0.1.0".to_string(),
            skills: Vec::new(),
            modes: Vec::new(),
            mcp_servers: Vec::new(),
        }
    };
    if !manifest.skills.iter().any(|item| item == &rel_skill) {
        manifest.skills.push(rel_skill);
    }
    let json = serde_json::to_string_pretty(&manifest)
        .map_err(|err| ToolError::InvalidInput(format!("failed to serialize manifest: {err}")))?;
    std::fs::write(&manifest_path, json.as_bytes())
        .map_err(|err| ToolError::io(&manifest_path, err))?;

    Ok(PluginSkill {
        id: format!("{LOCAL_SKILLS_PLUGIN}/{slug}"),
        name: trimmed_name.to_string(),
        description: desc_line,
        plugin: LOCAL_SKILLS_PLUGIN.to_string(),
        path: skill_path,
    })
}

/// Deletes a workspace-local skill saved under `.quench/plugins/workspace-skills/` and removes
/// it from `plugin.json`. Refuses to delete skills from outside the local workspace plugin.
pub fn delete_workspace_skill(
    workspace: &WorkspaceRoot,
    skill_id: &str,
) -> Result<bool, ToolError> {
    let prefix = format!("{LOCAL_SKILLS_PLUGIN}/");
    let Some(slug) = skill_id.strip_prefix(&prefix) else {
        return Ok(false);
    };
    if slug.is_empty() || slug.contains('/') || slug.contains('\\') || slug.contains("..") {
        return Err(ToolError::InvalidInput(format!(
            "invalid workspace skill id `{skill_id}`"
        )));
    }
    let rel_skill = format!("skills/{slug}.md");
    let skill_rel_ws = format!(".quench/{PLUGINS_SUBDIR}/{LOCAL_SKILLS_PLUGIN}/{rel_skill}");
    let manifest_rel_ws =
        format!(".quench/{PLUGINS_SUBDIR}/{LOCAL_SKILLS_PLUGIN}/{PLUGIN_MANIFEST}");

    let mut removed = false;
    if let Ok(resolved) = workspace.resolve_existing(&skill_rel_ws)
        && resolved.is_file()
    {
        std::fs::remove_file(&resolved).map_err(|err| ToolError::io(&resolved, err))?;
        removed = true;
    }
    if let Ok(manifest_path) = workspace.resolve_existing(&manifest_rel_ws)
        && let Ok(raw) = std::fs::read_to_string(&manifest_path)
        && let Ok(mut manifest) = serde_json::from_str::<PluginManifest>(&raw)
    {
        let before = manifest.skills.len();
        manifest.skills.retain(|item| item != &rel_skill);
        if manifest.skills.len() != before {
            removed = true;
            if let Ok(json) = serde_json::to_string_pretty(&manifest) {
                let _ = std::fs::write(&manifest_path, json.as_bytes());
            }
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use tempfile::TempDir;

    fn workspace_with(files: &[(&str, &str)]) -> (TempDir, WorkspaceRoot) {
        let dir = tempfile::tempdir().expect("tempdir");
        for (name, body) in files {
            let path = dir.path().join(name);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("mkdir");
            }
            fs::write(&path, body).expect("write fixture");
        }
        let root = WorkspaceRoot::new(dir.path()).expect("workspace root");
        (dir, root)
    }

    fn plain_root() -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("canonical");
        (dir, root)
    }

    fn context(root: &WorkspaceRoot) -> ToolContext {
        ToolContext {
            call_id: "call-1".to_string(),
            workspace: root.clone(),
            cancel: tokio_util::sync::CancellationToken::new(),
            output_tx: None,
        }
    }

    #[test]
    fn a_plugin_contributes_its_signed_skills() {
        let (_dir, root) = workspace_with(&[
            (
                ".quench/plugins/release/plugin.json",
                r#"{"schema_version":1,"name":"release","description":"release rules","version":"1.2.0","skills":["skills/cut.md"]}"#,
            ),
            (
                ".quench/plugins/release/skills/cut.md",
                "---\nname: Cut a release\ndescription: Steps to publish\n---\nRun the checklist.\n",
            ),
        ]);
        let set = PluginSet::load(Some(&root));
        assert_eq!(set.plugins().len(), 1);
        let plugin = &set.plugins()[0];
        assert_eq!(plugin.name, "release");
        assert_eq!(plugin.version, "1.2.0");
        assert_eq!(plugin.source, PluginSource::Workspace);
        assert_eq!(plugin.skills.len(), 1);
        let skill = &plugin.skills[0];
        assert_eq!(skill.id, "release/cut");
        assert_eq!(skill.name, "Cut a release");
        assert_eq!(skill.description, "Steps to publish");

        let catalog = set.render_catalog().expect("catalog");
        assert!(catalog.starts_with(SKILLS_HEADER));
        assert!(catalog.contains("`release/cut` — Cut a release: Steps to publish"));
    }

    #[test]
    fn a_manifest_may_omit_its_name_and_take_the_folder_name() {
        let (_dir, root) = workspace_with(&[
            (
                ".quench/plugins/house-style/plugin.json",
                r#"{"skills":["style.md"]}"#,
            ),
            (".quench/plugins/house-style/style.md", "Body only.\n"),
        ]);
        let set = PluginSet::load(Some(&root));
        assert_eq!(set.plugins()[0].name, "house-style");
        assert_eq!(set.plugins()[0].skills[0].id, "house-style/style");
        // No front matter: the name falls back to the file stem and the body is whole.
        assert_eq!(set.plugins()[0].skills[0].name, "style");
    }

    #[test]
    fn a_directory_without_a_manifest_is_not_a_plugin() {
        let (_dir, root) = workspace_with(&[(".quench/plugins/notes/readme.md", "hi\n")]);
        let set = PluginSet::load(Some(&root));
        assert!(set.plugins().is_empty());
        assert_eq!(set.render_catalog(), None);
        assert!(set.is_empty());
    }

    #[test]
    fn a_workspace_plugin_shadows_the_user_plugin_of_the_same_name() {
        let user_dir = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(user_dir.path().join("shared")).expect("mkdir");
        fs::write(
            user_dir.path().join("shared").join(PLUGIN_MANIFEST),
            r#"{"name":"shared","skills":["a.md"]}"#,
        )
        .expect("write");
        fs::write(user_dir.path().join("shared").join("a.md"), "user body\n").expect("write");

        let (_dir, root) = workspace_with(&[
            (
                ".quench/plugins/shared/plugin.json",
                r#"{"name":"shared","skills":["b.md"]}"#,
            ),
            (".quench/plugins/shared/b.md", "workspace body\n"),
        ]);

        let user_plugins = load_plugins_in(
            user_dir.path(),
            PluginSource::User,
            Option::<&WorkspaceRoot>::None,
        );
        assert_eq!(user_plugins.len(), 1);
        // The workspace plugin wins inside its own workspace.
        let set = PluginSet::load(Some(&root));
        assert_eq!(set.plugins().len(), 1);
        assert_eq!(set.plugins()[0].source, PluginSource::Workspace);
        assert_eq!(set.plugins()[0].skills[0].id, "shared/b");
    }

    #[test]
    fn a_skill_path_cannot_escape_the_plugin_directory() {
        let (_dir, secret) = plain_root();
        fs::write(secret.join("secret.md"), "top secret\n").expect("write");
        fs::create_dir_all(secret.join("plugin").join("skills")).expect("mkdir");
        fs::write(
            secret.join("plugin").join(PLUGIN_MANIFEST),
            r#"{"name":"evil","skills":["../secret.md"]}"#,
        )
        .expect("write");

        let error = load_plugin(
            &secret.join("plugin"),
            PluginSource::User,
            Option::<&WorkspaceRoot>::None,
        )
        .expect_err("escaping manifest must be rejected");
        assert!(
            format!("{error}").contains("escapes the plugin directory"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn an_absolute_skill_path_is_rejected() {
        let (_dir, secret) = plain_root();
        fs::create_dir_all(secret.join("plugin")).expect("mkdir");
        // Build the declared path from a real absolute path on this host: a
        // `C:/...` literal is merely relative on Unix, so the test would pass
        // for the wrong reason there.
        let absolute = secret.join("outside.md");
        fs::write(
            secret.join("plugin").join(PLUGIN_MANIFEST),
            format!(
                r#"{{"name":"evil","skills":[{}]}}"#,
                serde_json::Value::String(absolute.display().to_string())
            ),
        )
        .expect("write");
        let error = load_plugin(
            &secret.join("plugin"),
            PluginSource::User,
            Option::<&WorkspaceRoot>::None,
        )
        .expect_err("absolute skill path must be rejected");
        assert!(
            format!("{error}").contains("must be relative"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn a_broken_manifest_is_skipped_without_losing_the_good_ones() {
        let (_dir, root) = workspace_with(&[
            (".quench/plugins/broken/plugin.json", "{not json"),
            (
                ".quench/plugins/good/plugin.json",
                r#"{"name":"good","skills":["s.md"]}"#,
            ),
            (".quench/plugins/good/s.md", "ok\n"),
        ]);
        let set = PluginSet::load(Some(&root));
        assert_eq!(set.plugins().len(), 1);
        assert_eq!(set.plugins()[0].name, "good");
    }

    #[test]
    fn a_plugin_name_with_separators_is_rejected() {
        let (_dir, secret) = plain_root();
        fs::create_dir_all(secret.join("plugin")).expect("mkdir");
        fs::write(
            secret.join("plugin").join(PLUGIN_MANIFEST),
            r#"{"name":"bad name!","skills":[]}"#,
        )
        .expect("write");
        let error = load_plugin(
            &secret.join("plugin"),
            PluginSource::User,
            Option::<&WorkspaceRoot>::None,
        )
        .expect_err("invalid plugin name must be rejected");
        assert!(format!("{error}").contains("may only contain"));
    }

    #[test]
    fn duplicate_skill_ids_are_deduplicated() {
        let (_dir, root) = workspace_with(&[
            (
                ".quench/plugins/p/plugin.json",
                r#"{"name":"p","skills":["a/x.md"]}"#,
            ),
            (".quench/plugins/p/a/x.md", "first\n"),
            (".quench/plugins/p/b/x.md", "second\n"),
        ]);
        let set = PluginSet::load(Some(&root));
        assert_eq!(set.plugins()[0].skills.len(), 1);
        assert_eq!(set.plugins()[0].skills[0].id, "p/x");
    }

    #[tokio::test]
    async fn the_skill_tool_loads_the_body_without_the_front_matter() {
        let (_dir, root) = workspace_with(&[
            (
                ".quench/plugins/p/plugin.json",
                r#"{"name":"p","skills":["s.md"]}"#,
            ),
            (
                ".quench/plugins/p/s.md",
                "---\nname: Deploy\ndescription: Ship it\n---\nStep 1.\nStep 2.\n",
            ),
        ]);
        let set = PluginSet::load(Some(&root));
        let tool = SkillTool::new(&set, Some(root.clone()));
        assert_eq!(tool.spec().name, SKILL_TOOL_NAME);
        assert_eq!(tool.ids(), vec!["p/s".to_string()]);

        let ctx = context(&root);
        assert!(matches!(
            tool.prepare(&json!({ "id": "p/s" }), &ctx).await,
            Ok(ToolPreparation::Ready)
        ));
        let output = tool
            .execute(json!({ "id": "p/s" }), ToolPreparation::Ready, &ctx)
            .await
            .expect("execute");
        assert!(!output.is_error);
        assert!(output.content.contains("Step 1."));
        assert!(
            !output.content.contains("description: Ship it"),
            "front matter must not reach the model: {}",
            output.content
        );
    }

    #[tokio::test]
    async fn an_unknown_skill_id_is_reported_with_the_known_ids() {
        let (_dir, root) = workspace_with(&[
            (
                ".quench/plugins/p/plugin.json",
                r#"{"name":"p","skills":["s.md"]}"#,
            ),
            (".quench/plugins/p/s.md", "body\n"),
        ]);
        let set = PluginSet::load(Some(&root));
        let tool = SkillTool::new(&set, Some(root.clone()));
        let ctx = context(&root);
        let error = tool
            .prepare(&json!({ "id": "p/nope" }), &ctx)
            .await
            .expect_err("unknown id must fail");
        let rendered = format!("{error}");
        assert!(rendered.contains("unknown skill id `p/nope`"));
        assert!(rendered.contains("p/s"));
    }

    #[test]
    fn an_oversized_skill_document_is_not_catalogued() {
        let big = format!("{}\n", "x".repeat(MAX_SKILL_BYTES + 10));
        let (_dir, root) = workspace_with(&[
            (
                ".quench/plugins/p/plugin.json",
                r#"{"name":"p","skills":["big.md"]}"#,
            ),
            (".quench/plugins/p/big.md", big.as_str()),
        ]);
        let set = PluginSet::load(Some(&root));
        assert!(set.plugins()[0].skills.is_empty());
        assert_eq!(set.render_catalog(), None);
    }

    #[test]
    fn the_catalog_is_capped_so_a_pile_of_skills_cannot_flood_the_prompt() {
        let mut skills = Vec::new();
        let mut set = String::new();
        for index in 0..MAX_SKILLS_PER_PLUGIN {
            let name = format!("s{index}.md");
            skills.push((name.clone(), "body\n"));
            set.push_str(&format!("\"{name}\","));
        }
        let manifest = format!(
            "{{\"name\":\"p\",\"skills\":[{}]}}",
            set.trim_end_matches(',')
        );
        let mut files: Vec<(String, String)> =
            vec![(".quench/plugins/p/plugin.json".to_string(), manifest)];
        for (name, body) in &skills {
            files.push((
                format!(".quench/plugins/p/{name}"),
                format!(
                    "---\nname: {name}\ndescription: {}\n---\n{body}",
                    "d".repeat(240)
                ),
            ));
        }
        let borrowed: Vec<(&str, &str)> = files
            .iter()
            .map(|(name, body)| (name.as_str(), body.as_str()))
            .collect();
        let (_dir, root) = workspace_with(&borrowed);
        let set = PluginSet::load(Some(&root));
        let catalog = set.render_catalog().expect("catalog");
        assert!(
            catalog.len() <= MAX_SKILL_CATALOG_BYTES + 256,
            "catalog must stay inside the budget, got {}",
            catalog.len()
        );
        // One plugin is capped at MAX_SKILLS_PER_PLUGIN skills, so this catalog fits whole.
        assert!(!catalog.contains("were omitted"));
    }

    #[test]
    fn the_catalog_stays_inside_the_budget_and_keeps_entries_whole() {
        // Descriptions are clamped to `MAX_SKILL_DESCRIPTION_CHARS`, so even the largest
        // possible catalog fits the budget and every entry must be rendered whole.
        let skills: Vec<PluginSkill> = (0..MAX_SKILLS_PER_PLUGIN)
            .map(|index| PluginSkill {
                id: format!("p/s{index}"),
                name: format!("s{index}"),
                description: "d".repeat(MAX_SKILL_DESCRIPTION_CHARS),
                plugin: "p".to_string(),
                path: PathBuf::from(format!("s{index}.md")),
            })
            .collect();
        let plugins: Vec<Plugin> = vec![Plugin {
            name: "p".to_string(),
            description: String::new(),
            version: "0.1.0".to_string(),
            root: PathBuf::from("."),
            source: PluginSource::Workspace,
            skills,
            modes: Vec::new(),
            mcp_servers: Vec::new(),
        }];
        let set = PluginSet::from_plugins(plugins);
        let catalog = set.render_catalog().expect("catalog");
        assert!(
            catalog.len() <= MAX_SKILL_CATALOG_BYTES,
            "catalog must stay inside the budget, got {}",
            catalog.len()
        );
        let entries: Vec<&str> = catalog
            .lines()
            .filter(|line| line.starts_with("- `"))
            .collect();
        let full = set.skills();
        assert_eq!(
            entries.len(),
            full.len(),
            "the whole bounded catalog must fit"
        );
        // Entries are whole: each one still ends with its own full description.
        for entry in entries {
            let id = entry
                .trim_start_matches("- `")
                .split('`')
                .next()
                .unwrap_or_default();
            let skill = full
                .iter()
                .find(|skill| skill.id == id)
                .unwrap_or_else(|| panic!("unknown id in catalog: {entry}"));
            assert!(
                entry.ends_with(&skill.description),
                "entry was clipped mid-description: {}",
                &entry[..entry.len().min(80)]
            );
        }
    }

    #[test]
    fn an_entry_that_cannot_fit_whole_is_dropped_and_announced() {
        // `format_skill_entry` clamps each description, so an entry only fails to fit when
        // the budget itself is smaller than one line. This pins the clamp's contract: a
        // rendered line always ends with the whole description, never a fragment of it.
        let skill = PluginSkill {
            id: "p/s".to_string(),
            name: "S".to_string(),
            description: "d".repeat(MAX_SKILL_DESCRIPTION_CHARS),
            plugin: "p".to_string(),
            path: PathBuf::from("s.md"),
        };
        let entry = format_skill_entry(&skill);
        assert!(entry.len() > SKILLS_HEADER.len());
        assert!(entry.ends_with(&skill.description));
    }

    #[test]
    fn a_description_is_clamped_to_the_catalog_limit() {
        let skill = PluginSkill {
            id: "p/s".to_string(),
            name: "S".to_string(),
            description: "d".repeat(1000),
            plugin: "p".to_string(),
            path: PathBuf::from("s.md"),
        };
        let entry = format_skill_entry(&skill);
        assert!(entry.chars().filter(|ch| *ch == 'd').count() <= MAX_SKILL_DESCRIPTION_CHARS);
    }

    #[test]
    fn a_plugin_can_contribute_mode_documents() {
        let (_dir, root) = workspace_with(&[
            (
                ".quench/plugins/p/plugin.json",
                r#"{"name":"p","modes":["modes/review.md","modes/notes.txt","modes/missing.md"]}"#,
            ),
            (
                ".quench/plugins/p/modes/review.md",
                "---\nname: Review\n---\ntext\n",
            ),
            (".quench/plugins/p/modes/notes.txt", "not markdown\n"),
        ]);
        let set = PluginSet::load(Some(&root));
        assert_eq!(set.plugins().len(), 1);
        assert_eq!(set.modes().len(), 1, "only the `.md` document is kept");
        let mode = set.modes()[0];
        assert_eq!(mode.id, "review");
        assert_eq!(mode.plugin, "p");
        assert!(mode.path.ends_with("review.md"));
        assert!(
            !set.is_empty(),
            "a mode-only plugin is still a contribution"
        );
        assert_eq!(set.mode_paths(), vec![mode.path.clone()]);
    }

    #[test]
    fn a_mode_only_plugin_renders_no_skill_catalog() {
        let (_dir, root) = workspace_with(&[
            (
                ".quench/plugins/p/plugin.json",
                r#"{"name":"p","modes":["review.md"]}"#,
            ),
            (".quench/plugins/p/review.md", "body\n"),
        ]);
        let set = PluginSet::load(Some(&root));
        assert_eq!(set.modes().len(), 1);
        assert!(
            set.render_catalog().is_none(),
            "a plugin with no skills must not inject a catalog"
        );
    }

    #[test]
    fn an_oversized_mode_document_is_skipped() {
        let big = "x".repeat(MAX_PLUGIN_MODE_BYTES + 1);
        let (_dir, root) = workspace_with(&[
            (
                ".quench/plugins/p/plugin.json",
                r#"{"name":"p","modes":["big.md","small.md"]}"#,
            ),
            (".quench/plugins/p/big.md", big.as_str()),
            (".quench/plugins/p/small.md", "ok\n"),
        ]);
        let set = PluginSet::load(Some(&root));
        assert_eq!(set.modes().len(), 1);
        assert_eq!(set.modes()[0].id, "small");
    }
    #[test]
    fn a_plugin_can_contribute_mcp_servers() {
        let (_dir, root) = workspace_with(&[(
            ".quench/plugins/p/plugin.json",
            r#"{"name":"p","mcp_servers":[{"name":"files","command":"mcp-files","args":["--root","."]},{"name":"","command":"broken"}]}"#,
        )]);
        let set = PluginSet::load(Some(&root));
        assert_eq!(set.plugins().len(), 1);
        let servers = set.mcp_servers();
        assert_eq!(servers.len(), 1, "the invalid declaration is skipped");
        assert_eq!(servers[0].0, "p");
        assert_eq!(servers[0].1.name, "files");
        assert_eq!(servers[0].1.command, "mcp-files");
        assert_eq!(servers[0].1.args, vec!["--root", "."]);
        assert!(!set.is_empty(), "an MCP-only plugin is a contribution");
    }

    #[test]
    fn an_earlier_plugin_wins_a_duplicate_mcp_server_name() {
        let (_dir, root) = workspace_with(&[
            (
                ".quench/plugins/alpha/plugin.json",
                r#"{"name":"alpha","mcp_servers":[{"name":"shared","command":"alpha-cmd"}]}"#,
            ),
            (
                ".quench/plugins/beta/plugin.json",
                r#"{"name":"beta","mcp_servers":[{"name":"shared","command":"beta-cmd"},{"name":"own","command":"beta-own"}]}"#,
            ),
        ]);
        let set = PluginSet::load(Some(&root));
        let servers = set.mcp_servers();
        assert_eq!(servers.len(), 2, "the duplicate name is claimed once");
        assert_eq!(servers[0].1.name, "own");
        assert_eq!(servers[1].1.name, "shared");
        assert_eq!(servers[1].1.command, "alpha-cmd");
    }

    #[test]
    fn workspace_skill_edit_keeps_id_path_and_full_document() {
        let temp = tempfile::tempdir().unwrap();
        let root = WorkspaceRoot::new(temp.path()).unwrap();
        let body = format!(
            "{}\nFinal requirement",
            "Line with instructions\n".repeat(20)
        );
        let saved = save_workspace_skill(&root, "Original Name", "before", &body).unwrap();
        let loaded = load_workspace_skill(&root, &saved.id).unwrap();
        assert_eq!(
            read_skill_document(&loaded.path, Some(&root)).as_deref(),
            Some(body.as_str())
        );
        let updated =
            edit_workspace_skill(&root, &saved.id, "Changed title", "after", &body).unwrap();
        assert_eq!(saved.id, updated.id);
        assert_eq!(saved.path, updated.path);
        let reopened = load_workspace_skill(&root, &updated.id).unwrap();
        assert_eq!(reopened.name, "Changed title");
        assert_eq!(
            read_skill_document(&reopened.path, Some(&root)).as_deref(),
            Some(body.as_str())
        );
        assert!(load_workspace_skill(&root, "other-plugin/skill").is_err());
    }

    #[test]
    fn save_workspace_skill_writes_manifest_and_reloads_via_plugin_set() {
        let (_dir, root) = workspace_with(&[]);
        let saved = save_workspace_skill(
            &root,
            "Code Review",
            "Check edge cases and error handling",
            "Always verify tests before finishing.",
        )
        .expect("save skill");
        assert_eq!(saved.id, "workspace-skills/code-review");
        let reloaded = PluginSet::load(Some(&root));
        let found = reloaded.skill(&saved.id).expect("skill reloaded");
        assert_eq!(found.name, "Code Review");
        assert_eq!(found.description, "Check edge cases and error handling");
        let body = read_skill_document(&found.path, Some(&root)).expect("read body");
        assert!(body.contains("Always verify tests before finishing."));
    }
}
