//! User-defined agent modes.
//!
//! Quench ships three fixed modes ([`AgentMode::Agent`], [`AgentMode::Plan`],
//! [`AgentMode::Goal`]). Real projects need more: a read-only reviewer, a test fixer that may
//! not touch production code, a documentation writer with a tiny step budget. This module lets
//! a user declare those modes as Markdown files with a small front-matter block, mirroring the
//! convention PI-Desktop uses for `~/.pi/modes/*.md`.
//!
//! ```text
//! ---
//! name: Reviewer
//! description: Read-only review, no edits
//! read-only: true
//! max-steps: 12
//! permission: ask
//! ---
//! You are a meticulous reviewer. Never edit files …
//! ```
//!
//! The front matter is parsed by hand: the workspace deliberately carries no YAML dependency and
//! the schema is a flat list of scalars, so a full parser would be all cost and no benefit.
//!
//! # Precedence
//!
//! Modes are loaded from two directories: the user directory ([`default_modes_dir`]) and the
//! workspace directory ([`workspace_modes_dir`]). A workspace mode shadows a user mode with the
//! same id, because a repository is the more specific statement of intent.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use tracing::warn;

use crate::config::PermissionMode;
use crate::error::CoreError;

/// Directory name (relative to `.quench`) that holds workspace-scoped modes.
pub const MODES_SUBDIR: &str = "modes";

/// File extension a mode file must carry.
pub const MODE_EXTENSION: &str = "md";

/// Maximum number of bytes read from one mode file.
pub const MAX_MODE_BYTES: usize = 32 * 1024;

/// Maximum number of modes loaded from a single directory.
pub const MAX_MODES: usize = 64;

/// Maximum number of steps a mode may request.
pub const MAX_MODE_STEPS: usize = 200;

/// Maximum number of tools a mode may allow-list.
pub const MAX_MODE_TOOLS: usize = 32;

/// Where a [`ModeDefinition`] came from; decides shadowing order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ModeSource {
    /// `~/.quench/modes` — shared across every project.
    User,
    /// `<workspace>/.quench/modes` — shadows the user directory.
    Workspace,
    /// A mode document contributed by a `.quench/plugins/<name>/plugin.json` manifest.
    Plugin,
}

impl ModeSource {
    /// Stable lowercase identifier, used in diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Workspace => "workspace",
            Self::Plugin => "plugin",
        }
    }
}

/// The built-in modes every installation has, in picker order: `(id, name, description)`.
///
/// User-defined modes are appended after these by the desktop shell's mode picker.
pub const DEFAULT_MODES: &[(&str, &str, &str)] = &[
    (
        "agent",
        "Agent",
        "Balanced default: inspect, edit, run, verify",
    ),
    (
        "plan",
        "Plan",
        "Read-only investigation that ends in a plan",
    ),
    (
        "goal",
        "Goal",
        "Autonomous end-to-end execution with a larger step budget",
    ),
];

/// One parsed mode definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeDefinition {
    /// Stable identifier, derived from the file name without extension.
    pub id: String,
    /// Human-readable name shown in the mode picker.
    pub name: String,
    /// One-line description shown next to [`Self::name`].
    pub description: String,
    /// Mode body appended to the system prompt.
    pub body: String,
    /// Whether the mode forbids file modification and shell execution.
    pub read_only: bool,
    /// Optional per-turn step ceiling overriding [`crate::AgentConfig::max_steps`].
    pub max_steps: Option<usize>,
    /// Optional approval policy overriding [`crate::AgentConfig::permission_mode`].
    pub permission: Option<PermissionMode>,
    /// Optional allow-list of tool names; `None` keeps every built-in tool available.
    pub tools: Option<Vec<String>>,
    /// Which directory the definition was loaded from.
    pub source: ModeSource,
}

impl ModeDefinition {
    /// The block appended to the system prompt when this mode is active.
    pub fn system_prompt_increment(&self) -> String {
        let access = if self.read_only {
            " This mode is read-only: do not call `edit_file`, `write_file`, or `run_command`."
        } else {
            ""
        };
        let allowed = match self.tools.as_deref().filter(|tools| !tools.is_empty()) {
            Some(tools) => format!(
                "\nOnly these tools are available in this mode: {}.",
                tools.join(", ")
            ),
            None => String::new(),
        };
        format!(
            "[Custom Mode — {}]\n{}{}{}",
            self.name,
            self.body.trim(),
            access,
            allowed
        )
    }

    /// Whether the mode permits tools that modify the workspace.
    pub const fn allows_writes(&self) -> bool {
        !self.read_only
    }
}

/// Serialises a [`ModeDefinition`] to front-matter Markdown matching [`parse_mode`].
pub fn render_mode_markdown(mode: &ModeDefinition) -> String {
    let mut out = String::from("---\n");
    out.push_str(&format!("name: {}\n", mode.name.trim()));
    if !mode.description.trim().is_empty() {
        out.push_str(&format!("description: {}\n", mode.description.trim()));
    }
    if mode.read_only {
        out.push_str("read-only: true\n");
    }
    if let Some(steps) = mode.max_steps {
        out.push_str(&format!("max-steps: {steps}\n"));
    }
    if let Some(perm) = mode.permission {
        let p = match perm {
            PermissionMode::Ask => "ask",
            PermissionMode::AcceptEdits => "accept-edits",
            PermissionMode::Auto => "auto",
        };
        out.push_str(&format!("permission: {p}\n"));
    }
    if let Some(tools) = mode.tools.as_deref().filter(|t| !t.is_empty()) {
        out.push_str(&format!("tools: {}\n", tools.join(", ")));
    }
    out.push_str("---\n");
    out.push_str(mode.body.trim());
    out.push('\n');
    out
}

/// Validates and writes a workspace custom mode under `<workspace>/.quench/modes/<slug>.md`.
pub fn save_workspace_mode(
    workspace: &quench_tools::WorkspaceRoot,
    mode: &ModeDefinition,
) -> Result<PathBuf, CoreError> {
    let slug: String = mode
        .id
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    if slug.is_empty() {
        return Err(CoreError::Config("mode id must not be empty".to_string()));
    }
    let rendered = render_mode_markdown(mode);
    // Validate round-trip before touching disk.
    let _ = parse_mode(&slug, &rendered, ModeSource::Workspace)?;
    let rel = format!(".quench/{MODES_SUBDIR}/{slug}.{MODE_EXTENSION}");
    let target = workspace
        .resolve_for_write(&rel)
        .map_err(|err| CoreError::Config(err.to_string()))?;
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            CoreError::Config(format!("failed to create `{}`: {err}", parent.display()))
        })?;
    }
    std::fs::write(&target, rendered).map_err(|err| {
        CoreError::Config(format!("failed to write `{}`: {err}", target.display()))
    })?;
    Ok(target)
}

/// Deletes a workspace custom mode file `<workspace>/.quench/modes/<id>.md`.
pub fn delete_workspace_mode(
    workspace: &quench_tools::WorkspaceRoot,
    id: &str,
) -> Result<bool, CoreError> {
    let clean = id.trim();
    if clean.is_empty() || clean.contains('/') || clean.contains('\\') || clean.contains("..") {
        return Err(CoreError::Config(format!("invalid mode id `{id}`")));
    }
    let rel = format!(".quench/{MODES_SUBDIR}/{clean}.{MODE_EXTENSION}");
    let Ok(target) = workspace.resolve_existing(&rel) else {
        return Ok(false);
    };
    std::fs::remove_file(&target).map_err(|err| {
        CoreError::Config(format!("failed to remove `{}`: {err}", target.display()))
    })?;
    Ok(true)
}

/// Parses one mode file.
///
/// `id` is normally the file stem. A missing front matter block is tolerated (the whole file
/// becomes the body and the name falls back to `id`), because a plain Markdown prompt is a
/// legitimate mode definition.
pub fn parse_mode(id: &str, raw: &str, source: ModeSource) -> Result<ModeDefinition, CoreError> {
    let trimmed_id = id.trim();
    if trimmed_id.is_empty() {
        return Err(CoreError::Config("mode id must not be empty".to_string()));
    }
    if raw.len() > MAX_MODE_BYTES {
        return Err(CoreError::Config(format!(
            "mode `{trimmed_id}` is {} bytes, over the {MAX_MODE_BYTES}-byte limit",
            raw.len()
        )));
    }

    let (front, body) = split_front_matter(raw);
    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    for line in front.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            return Err(CoreError::Config(format!(
                "mode `{trimmed_id}`: front-matter line `{line}` is not `key: value`"
            )));
        };
        let key = key.trim().to_ascii_lowercase().replace('_', "-");
        fields.insert(key, unquote(value.trim()).to_string());
    }

    let name = fields
        .get("name")
        .filter(|value| !value.is_empty())
        .cloned()
        .unwrap_or_else(|| trimmed_id.to_string());

    let read_only = match fields.get("read-only").map(String::as_str) {
        None | Some("") => false,
        Some("true" | "yes" | "1") => true,
        Some("false" | "no" | "0") => false,
        Some(other) => {
            return Err(CoreError::Config(format!(
                "mode `{trimmed_id}`: read-only must be a boolean, got `{other}`"
            )));
        }
    };

    let max_steps = match fields.get("max-steps").map(String::as_str) {
        None | Some("") => None,
        Some(raw_steps) => Some(
            raw_steps
                .parse::<usize>()
                .map_err(|_| {
                    CoreError::Config(format!(
                        "mode `{trimmed_id}`: max-steps must be an integer, got `{raw_steps}`"
                    ))
                })?
                .clamp(1, MAX_MODE_STEPS),
        ),
    };

    let permission = match fields.get("permission").map(String::as_str) {
        None | Some("") => None,
        Some(value) => Some(parse_permission(value).ok_or_else(|| {
            CoreError::Config(format!(
                "mode `{trimmed_id}`: permission must be `ask`, `accept-edits` or `auto`, got `{value}`"
            ))
        })?),
    };

    let tools = match fields.get("tools").map(String::as_str) {
        None | Some("") => None,
        Some(value) => {
            let mut parsed: Vec<String> = Vec::new();
            for entry in value
                .split([',', ' ', '\t', ';'])
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
            {
                let name = entry.to_ascii_lowercase();
                if !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                {
                    return Err(CoreError::Config(format!(
                        "mode `{trimmed_id}`: `tools` entries must be tool names, got `{entry}`"
                    )));
                }
                if !parsed.contains(&name) {
                    parsed.push(name);
                }
            }
            if parsed.len() > MAX_MODE_TOOLS {
                return Err(CoreError::Config(format!(
                    "mode `{trimmed_id}`: at most {MAX_MODE_TOOLS} tools, got {}",
                    parsed.len()
                )));
            }
            (!parsed.is_empty()).then_some(parsed)
        }
    };

    Ok(ModeDefinition {
        id: trimmed_id.to_string(),
        name,
        description: fields.get("description").cloned().unwrap_or_default(),
        body: body.trim().to_string(),
        read_only,
        max_steps,
        permission,
        tools,
        source,
    })
}

/// Parses an approval policy name.
pub fn parse_permission(value: &str) -> Option<PermissionMode> {
    match value.trim().to_ascii_lowercase().as_str() {
        "ask" => Some(PermissionMode::Ask),
        "accept-edits" | "acceptedits" | "accept_edits" => Some(PermissionMode::AcceptEdits),
        "auto" => Some(PermissionMode::Auto),
        _ => None,
    }
}

/// Loads every `*.md` mode from `dir`.
///
/// A missing directory is not an error — most projects have none. Files that fail to parse are
/// logged and skipped so one broken mode cannot disable the whole feature.
pub fn load_modes_in(dir: &Path, source: ModeSource) -> Vec<ModeDefinition> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut modes: Vec<ModeDefinition> = Vec::new();
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case(MODE_EXTENSION))
        })
        .collect();
    paths.sort();

    for path in paths.into_iter().take(MAX_MODES) {
        let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let Ok(raw) = std::fs::read_to_string(&path) else {
            warn!(path = %path.display(), "skipping unreadable mode file");
            continue;
        };
        match parse_mode(id, &raw, source) {
            Ok(mode) => modes.push(mode),
            Err(error) => warn!(path = %path.display(), %error, "skipping invalid mode file"),
        }
    }
    modes
}

/// Parses one explicitly named mode document, used for plugin contributions.
///
/// Returns `None` when the file is unreadable or the front matter is invalid; the reason is
/// logged so a broken plugin mode never disables the picker.
pub fn load_mode_file(path: &Path, source: ModeSource) -> Option<ModeDefinition> {
    let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
        warn!(path = %path.display(), "skipping mode document without a file stem");
        return None;
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        warn!(path = %path.display(), "skipping unreadable mode document");
        return None;
    };
    match parse_mode(id, &raw, source) {
        Ok(mode) => Some(mode),
        Err(error) => {
            warn!(path = %path.display(), %error, "skipping invalid mode document");
            None
        }
    }
}

/// `<workspace>/.quench/modes`.
pub fn workspace_modes_dir(workspace: &Path) -> PathBuf {
    workspace.join(".quench").join(MODES_SUBDIR)
}

/// `~/.quench/modes`, or `None` when the platform has no home directory.
pub fn default_modes_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|dirs| dirs.home_dir().join(".quench").join(MODES_SUBDIR))
}

/// Loads the merged mode set, in ascending precedence: plugin modes, then user modes, then
/// workspace modes, each shadowing the previous layer by id.
///
/// The result is sorted by id so the picker has a stable order.
pub fn load_modes(workspace: Option<&Path>) -> Vec<ModeDefinition> {
    let mut merged: BTreeMap<String, ModeDefinition> = BTreeMap::new();
    if let Some(workspace) = workspace {
        if let Ok(root) = quench_tools::WorkspaceRoot::new(workspace) {
            for path in quench_tools::PluginSet::load(Some(&root)).mode_paths() {
                if let Some(mode) = load_mode_file(&path, ModeSource::Plugin) {
                    merged.insert(mode.id.clone(), mode);
                }
            }
        }
    }
    if let Some(dir) = default_modes_dir() {
        for mode in load_modes_in(&dir, ModeSource::User) {
            merged.insert(mode.id.clone(), mode);
        }
    }
    if let Some(workspace) = workspace {
        for mode in load_modes_in(&workspace_modes_dir(workspace), ModeSource::Workspace) {
            merged.insert(mode.id.clone(), mode);
        }
    }
    merged.into_values().collect()
}

/// Splits a leading `---` front-matter block from the body.
///
/// Returns an empty front matter when the file has none, and treats an unterminated block as
/// body text so a stray `---` cannot swallow the prompt.
fn split_front_matter(raw: &str) -> (&str, &str) {
    let normalized = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let Some(rest) = normalized.strip_prefix("---") else {
        return ("", normalized);
    };
    let Some(rest) = rest
        .strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))
    else {
        return ("", normalized);
    };
    for (offset, line) in line_offsets(rest) {
        if line.trim_end() == "---" {
            return (&rest[..offset], &rest[offset + line.len()..]);
        }
    }
    ("", normalized)
}

/// Yields `(byte_offset, line)` for every line in `text`, preserving the terminator.
fn line_offsets(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut offset = 0usize;
    text.split_inclusive('\n').map(move |line| {
        let start = offset;
        offset += line.len();
        (start, line)
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const REVIEWER: &str = "---\nname: Reviewer\ndescription: Read-only review\nread-only: true\n\
                            max-steps: 12\npermission: ask\n---\nYou review code carefully.\n";

    #[test]
    fn parses_full_front_matter() {
        let mode = parse_mode("reviewer", REVIEWER, ModeSource::Workspace).expect("parsed");
        assert_eq!(mode.id, "reviewer");
        assert_eq!(mode.name, "Reviewer");
        assert_eq!(mode.description, "Read-only review");
        assert!(mode.read_only);
        assert!(!mode.allows_writes());
        assert_eq!(mode.max_steps, Some(12));
        assert_eq!(mode.permission, Some(PermissionMode::Ask));
        assert_eq!(mode.body, "You review code carefully.");
        assert_eq!(mode.source, ModeSource::Workspace);
    }

    #[test]
    fn files_without_front_matter_are_pure_prompts() {
        let mode = parse_mode("docs", "Write documentation.", ModeSource::User).expect("parsed");
        assert_eq!(mode.name, "docs");
        assert!(!mode.read_only);
        assert_eq!(mode.max_steps, None);
        assert_eq!(mode.body, "Write documentation.");
        assert_eq!(
            mode.system_prompt_increment(),
            "[Custom Mode — docs]\nWrite documentation."
        );
    }

    #[test]
    fn unterminated_front_matter_is_treated_as_body() {
        let raw = "---\nname: Broken\nno closing marker\n";
        let mode = parse_mode("broken", raw, ModeSource::User).expect("parsed");
        assert_eq!(mode.name, "broken");
        assert!(mode.body.contains("no closing marker"));
    }

    #[test]
    fn crlf_front_matter_parses_too() {
        let raw = "---\r\nname: Windows\r\nread-only: true\r\n---\r\nBody\r\n";
        let mode = parse_mode("win", raw, ModeSource::User).expect("parsed");
        assert_eq!(mode.name, "Windows");
        assert!(mode.read_only);
        assert_eq!(mode.body, "Body");
    }

    #[test]
    fn invalid_values_are_rejected_with_the_reason() {
        let bad_bool = parse_mode("x", "---\nread-only: maybe\n---\n", ModeSource::User)
            .expect_err("read-only must be boolean");
        assert!(format!("{bad_bool}").contains("read-only must be a boolean"));

        let bad_steps = parse_mode("x", "---\nmax-steps: lots\n---\n", ModeSource::User)
            .expect_err("max-steps must be an integer");
        assert!(format!("{bad_steps}").contains("max-steps must be an integer"));

        let bad_permission = parse_mode("x", "---\npermission: yolo\n---\n", ModeSource::User)
            .expect_err("permission must be known");
        assert!(format!("{bad_permission}").contains("permission must be"));
    }

    #[test]
    fn step_budget_is_clamped() {
        let mode =
            parse_mode("x", "---\nmax-steps: 100000\n---\n", ModeSource::User).expect("parsed");
        assert_eq!(mode.max_steps, Some(MAX_MODE_STEPS));
    }

    #[test]
    fn read_only_mode_states_the_restriction_in_its_prompt() {
        let mode = parse_mode("reviewer", REVIEWER, ModeSource::User).expect("parsed");
        let prompt = mode.system_prompt_increment();
        assert!(prompt.contains("[Custom Mode — Reviewer]"));
        assert!(prompt.contains("This mode is read-only"));
        assert!(prompt.contains("do not call `edit_file`"));
    }

    #[test]
    fn workspace_modes_shadow_user_modes_by_id() {
        let home = tempfile::tempdir().expect("tempdir");
        let workspace = tempfile::tempdir().expect("tempdir");
        let user_dir = workspace_modes_dir(home.path());
        let ws_dir = workspace_modes_dir(workspace.path());
        fs::create_dir_all(&user_dir).expect("mkdir");
        fs::create_dir_all(&ws_dir).expect("mkdir");
        fs::write(
            user_dir.join("reviewer.md"),
            "---\nname: User Reviewer\n---\nuser body\n",
        )
        .expect("write");
        fs::write(
            ws_dir.join("reviewer.md"),
            "---\nname: Repo Reviewer\n---\nrepo body\n",
        )
        .expect("write");
        fs::write(ws_dir.join("notes.txt"), "not a mode").expect("write");

        let user = load_modes_in(&user_dir, ModeSource::User);
        let scoped = load_modes_in(&ws_dir, ModeSource::Workspace);
        assert_eq!(user.len(), 1);
        assert_eq!(scoped.len(), 1, "only *.md files are modes");
        assert_eq!(scoped[0].name, "Repo Reviewer");

        // Shadowing is expressed by loading workspace modes after user modes by id.
        let mut merged: BTreeMap<String, ModeDefinition> = BTreeMap::new();
        merged.insert(user[0].id.clone(), user[0].clone());
        merged.insert(scoped[0].id.clone(), scoped[0].clone());
        assert_eq!(merged.len(), 1);
        assert_eq!(merged["reviewer"].name, "Repo Reviewer");
        assert_eq!(merged["reviewer"].source, ModeSource::Workspace);
    }

    #[test]
    fn missing_directory_yields_no_modes() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(load_modes_in(&dir.path().join("nope"), ModeSource::User).is_empty());
    }

    #[test]
    fn permission_names_round_trip() {
        assert_eq!(parse_permission("ask"), Some(PermissionMode::Ask));
        assert_eq!(parse_permission("Auto"), Some(PermissionMode::Auto));
        assert_eq!(
            parse_permission("accept-edits"),
            Some(PermissionMode::AcceptEdits)
        );
        assert_eq!(parse_permission("nope"), None);
    }

    #[test]
    fn tools_allowlist_is_parsed_and_deduped() {
        let raw = "---\nname: Focused\ntools: read_file, GREP_SEARCH ; read_file\n---\nbody\n";
        let mode = parse_mode("focused", raw, ModeSource::User).expect("mode");
        assert_eq!(
            mode.tools,
            Some(vec!["read_file".to_string(), "grep_search".to_string()])
        );
        assert!(
            mode.system_prompt_increment()
                .contains("Only these tools are available in this mode: read_file, grep_search.")
        );
    }

    #[test]
    fn modes_without_tools_keep_every_tool() {
        let mode = parse_mode("plain", "body only", ModeSource::User).expect("mode");
        assert_eq!(mode.tools, None);
        assert!(!mode.system_prompt_increment().contains("Only these tools"));
    }

    #[test]
    fn invalid_tool_names_and_overflow_are_rejected() {
        let invalid = "---\ntools: read_file$.txt\n---\n";
        assert!(parse_mode("bad", invalid, ModeSource::User).is_err());

        let many: Vec<String> = (0..=MAX_MODE_TOOLS).map(|i| format!("tool{i}")).collect();
        let overflow = format!("---\ntools: {}\n---\n", many.join(","));
        assert!(parse_mode("many", &overflow, ModeSource::User).is_err());
    }

    #[test]
    fn empty_tools_field_is_not_a_restriction() {
        let mode = parse_mode("empty", "---\ntools:  \n---\nbody", ModeSource::User).expect("mode");
        assert_eq!(mode.tools, None);
    }

    #[test]
    fn save_and_delete_workspace_mode_round_trips() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = quench_tools::WorkspaceRoot::new(dir.path()).expect("root");
        let def = ModeDefinition {
            id: "audit".to_string(),
            name: "Security Audit".to_string(),
            description: "Read-only security check".to_string(),
            body: "Inspect for vulnerabilities without modifying files.".to_string(),
            read_only: true,
            max_steps: Some(15),
            permission: Some(PermissionMode::Ask),
            tools: Some(vec!["read_file".to_string(), "grep_search".to_string()]),
            source: ModeSource::Workspace,
        };
        let path = save_workspace_mode(&root, &def).expect("save mode");
        assert!(path.exists());
        let loaded = load_modes_in(&workspace_modes_dir(dir.path()), ModeSource::Workspace);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "Security Audit");
        assert!(loaded[0].read_only);
        assert_eq!(loaded[0].max_steps, Some(15));
        assert!(delete_workspace_mode(&root, "audit").expect("delete"));
        assert!(!path.exists());
    }
}
