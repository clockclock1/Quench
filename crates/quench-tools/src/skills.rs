//! Standalone local Markdown skills. Discovery indexes bounded metadata, never executes packages.
mod scoped;
mod standalone;
pub use scoped::{SkillScope, delete_scoped_skill, read_scoped_skill, save_scoped_skill};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::ToolError;
use crate::sandbox::WorkspaceRoot;
use crate::tool::{Tool, ToolContext, ToolOutput, ToolPreparation, ToolSpec};

/// Maximum size of one skill document, in bytes.
pub const MAX_SKILL_BYTES: usize = 128 * 1024;

/// Maximum length of a skill description shown in the catalog, in characters.
pub const MAX_SKILL_DESCRIPTION_CHARS: usize = 240;

/// Maximum number of skill bytes injected in one system prompt.
pub const MAX_SKILL_CATALOG_BYTES: usize = 24 * 1024;

/// Header that opens the injected catalog.
pub const SKILLS_HEADER: &str = "[Skills]";

/// Name of the tool the model calls to load a skill body.
pub const SKILL_TOOL_NAME: &str = "skill";

/// Scope of a standalone Markdown skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSource {
    /// Shared across projects.
    User,
    /// Local to this workspace.
    Workspace,
}

impl SkillSource {
    /// Stable lowercase identifier, used in diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Workspace => "workspace",
        }
    }
}

/// One loaded skill: the catalog entry plus the lazily-read body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSkill {
    /// Stable model-facing ID: skill:<folder>.
    pub id: String,
    /// Display name (front matter `name`, else the file stem).
    pub name: String,
    /// One-line description (front matter `description`).
    pub description: String,
    /// Editable in Quench: a standalone package under the project’s .quench/skills root.
    pub managed: bool,
    /// Absolute path of the document, already validated.
    pub path: PathBuf,
}

impl LocalSkill {
    /// Stable preference identity for this exact package, distinct from its model ID.
    /// The canonical document location is hashed, never exported in settings.
    pub fn management_key(&self) -> String {
        use sha2::{Digest as _, Sha256};
        format!(
            "{}|package:{:x}",
            self.id,
            Sha256::digest(self.path.as_os_str().as_encoded_bytes())
        )
    }
}

/// Metadata from known standalone skill directories, in precedence order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillSet {
    records: Vec<(SkillSource, LocalSkill)>,
}

impl SkillSet {
    /// Discover standalone packages; no manifest or executable is read.
    pub fn load(workspace: Option<&WorkspaceRoot>) -> Self {
        Self {
            records: standalone::load(&Self::skill_roots(workspace), workspace),
        }
    }
    /// Candidate standalone roots (including absent roots).
    pub fn skill_roots(workspace: Option<&WorkspaceRoot>) -> Vec<(SkillSource, PathBuf)> {
        standalone::roots(workspace)
    }
    /// All metadata with its scope.
    pub fn skill_records(&self) -> impl Iterator<Item = (SkillSource, &LocalSkill)> {
        self.records.iter().map(|(source, skill)| (*source, skill))
    }
    /// Hide the specified IDs from both the catalog and the tool.
    pub fn without_skills(mut self, disabled: &[String]) -> Self {
        self.records.retain(|(_, s)| !disabled.contains(&s.id));
        self
    }
    /// Every local skill, sorted by id.
    pub fn skills(&self) -> Vec<&LocalSkill> {
        let mut skills: Vec<&LocalSkill> = self.skill_records().map(|(_, s)| s).collect();
        skills.sort_by(|a, b| a.id.cmp(&b.id));
        skills
    }

    /// Whether no skills were discovered.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
    /// Looks a skill up by its exact id.
    pub fn skill(&self, id: &str) -> Option<&LocalSkill> {
        self.skill_records()
            .map(|(_, s)| s)
            .find(|skill| skill.id == id)
    }

    /// Renders the catalog appended to the system prompt, or `None` when there are no skills.
    ///
    /// Only validated IDs are injected; metadata and bodies stay on disk until the model
    /// calls [`SkillTool`].
    pub fn render_catalog(&self) -> Option<String> {
        let skills = self.skills();
        if skills.is_empty() {
            return None;
        }
        let mut out = String::new();
        out.push_str(SKILLS_HEADER);
        out.push_str(&format!(
            "\nThe following local Markdown skills are available. Each entry is a set of \
             instructions you can load with the `{}` tool by passing its exact id. Load a \
             skill before acting on the task it describes, and load each skill at most once \
             per task.\n",
            SKILL_TOOL_NAME
        ));
        const OMITTED: &str = "\n[further skills omitted to stay inside the prompt budget]\n";
        let mut omitted = false;
        for skill in skills {
            let entry = format!("\n- `{}`", skill.id);
            if out.len() + entry.len() + OMITTED.len() > MAX_SKILL_CATALOG_BYTES {
                omitted = true;
                continue;
            }
            out.push_str(&entry);
        }
        if omitted {
            out.push_str(OMITTED);
        }
        Some(out)
    }
}

/// Reads one skill document, enforcing [`MAX_SKILL_BYTES`].
///
/// Inside the workspace the read goes through [`WorkspaceRoot`]; outside it the path was
/// already canonicalised during standalone package discovery.
pub fn read_skill_document(path: &Path, workspace: Option<&WorkspaceRoot>) -> Option<String> {
    let resolved = dunce::canonicalize(path).ok()?;
    // Discovery returns canonical paths. Reject files/parents redirected after discovery.
    if resolved != path {
        return None;
    }
    if let Some(root) = workspace
        && path.starts_with(root.root())
    {
        root.resolve_existing(path).ok()?;
    }
    read_capped(&resolved)
}

fn read_capped(path: &Path) -> Option<String> {
    let raw = standalone::read_raw(path)?;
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

/// `skill` -loads the full instructions of one standalone Markdown skill.
///
/// The tool is registered only when at least one skill exists, so a plain workspace keeps
/// the tool list unchanged.
pub struct SkillTool {
    workspace: Option<WorkspaceRoot>,
    /// `(id, path)` pairs captured when the tool was created.
    skills: Vec<(String, String, PathBuf)>,
}

impl SkillTool {
    /// Builds the tool from a loaded [`SkillSet`].
    pub fn new(set: &SkillSet, workspace: Option<WorkspaceRoot>) -> Self {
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
    fn parallel_read(&self) -> bool {
        true
    }
    fn spec(&self) -> ToolSpec {
        let mut ids: Vec<&str> = self.skills.iter().map(|(id, _, _)| id.as_str()).collect();
        ids.sort_unstable();
        ToolSpec {
            name: SKILL_TOOL_NAME.to_string(),
            description: format!(
                "Load the full instructions of one skill listed in the [Skills] section of \
                 the system prompt. Pass its exact id (for example \"{}\"). Load each skill \
                 at most once per task.",
                ids.first().copied().unwrap_or("skill:example")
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
        let path = path.to_path_buf();
        let workspace = self.workspace.clone();
        let body =
            tokio::task::spawn_blocking(move || read_skill_document(&path, workspace.as_ref()))
                .await
                .map_err(|_| ToolError::Execution("Skill read interrupted.".into()))?
                .ok_or_else(|| {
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

/// Creates a standalone `.quench/skills/<slug>/SKILL.md` package; never overwrites on create.
pub fn save_workspace_skill(
    workspace: &WorkspaceRoot,
    name: &str,
    description: &str,
    body: &str,
) -> Result<LocalSkill, ToolError> {
    write_workspace_skill(
        workspace,
        &workspace.root().join(".quench/skills"),
        None,
        name,
        description,
        body,
    )
}

/// Edits an existing app-managed skill without changing its model-facing ID or its path.
pub fn edit_workspace_skill(
    workspace: &WorkspaceRoot,
    id: &str,
    name: &str,
    description: &str,
    body: &str,
) -> Result<LocalSkill, ToolError> {
    let skill = find_managed_skill(workspace, id)?;
    write_workspace_skill(
        workspace,
        &workspace.root().join(".quench/skills"),
        Some(&skill),
        name,
        description,
        body,
    )
}

/// Loads full editable metadata for one native package in the selected workspace.
pub fn load_workspace_skill(workspace: &WorkspaceRoot, id: &str) -> Result<LocalSkill, ToolError> {
    load_workspace_skill_for_edit(workspace, id).map(|(skill, _)| skill)
}

/// Loads a managed skill's editable metadata and body together from one bounded document read.
pub fn load_workspace_skill_for_edit(
    workspace: &WorkspaceRoot,
    id: &str,
) -> Result<(LocalSkill, String), ToolError> {
    let skill = find_managed_skill(workspace, id)?;
    read_editable_skill(workspace, skill)
}

fn read_editable_skill(
    workspace: &WorkspaceRoot,
    mut skill: LocalSkill,
) -> Result<(LocalSkill, String), ToolError> {
    // Catalog descriptions are display previews, not editable field values. Re-read only
    // the explicitly selected document with the normal per-skill byte and path bounds.
    let path = workspace.resolve_existing(&skill.path)?;
    if path != skill.path {
        return Err(ToolError::InvalidInput("Redirected skill path".into()));
    }
    let raw = standalone::read_raw(&path).ok_or_else(|| {
        ToolError::InvalidInput("Cannot read editable workspace skill document".into())
    })?;
    let (body, mut fields) = split_skill_header(&raw);
    // Fall back to the directory, never a display name scanned from an older revision.
    let slug = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .ok_or_else(|| ToolError::InvalidInput("Invalid skill package directory".into()))?;
    skill.name = fields
        .remove("name")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| slug.to_owned());
    skill.description = fields.remove("description").unwrap_or_default();
    Ok((skill, body.trim().to_owned()))
}

fn find_managed_skill(workspace: &WorkspaceRoot, id: &str) -> Result<LocalSkill, ToolError> {
    let native = workspace.root().join(".quench/skills");
    standalone::load(&[(SkillSource::Workspace, native)], Some(workspace))
        .into_iter()
        .map(|(_, s)| s)
        .find(|s| s.managed && s.id == id)
        .ok_or_else(|| ToolError::InvalidInput("Unknown or non-editable workspace skill".into()))
}
fn write_workspace_skill(
    workspace: &WorkspaceRoot,
    native: &Path,
    existing: Option<&LocalSkill>,
    name: &str,
    description: &str,
    body: &str,
) -> Result<LocalSkill, ToolError> {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() || trimmed_name.contains(['\n', '\r']) {
        return Err(ToolError::InvalidInput(
            "skill name must be a nonempty single line".to_string(),
        ));
    }
    let slug: String = trimmed_name
        .chars()
        .map(|ch| if ch.is_alphanumeric() { ch } else { '-' })
        .collect::<String>()
        .trim_matches('-')
        .to_lowercase();
    let slug = if slug.is_empty() {
        "custom-skill".to_string()
    } else {
        slug
    };

    let (id, declared) = if let Some(s) = existing {
        (s.id.clone(), s.path.clone())
    } else {
        if !standalone::valid_slug(&slug) {
            return Err(ToolError::InvalidInput(
                "Invalid or overlong skill ID".into(),
            ));
        }
        (format!("skill:{slug}"), native.join(slug).join("SKILL.md"))
    };
    let path = workspace.resolve_for_write(&declared)?;
    if path != declared {
        return Err(ToolError::InvalidInput("Redirected skill path".into()));
    }
    let desc_line = description.trim().replace(['\n', '\r'], " ");
    let content = format!(
        "---\nname: {trimmed_name}\ndescription: {desc_line}\n---\n\n{}\n",
        body.trim()
    );
    if content.len() > MAX_SKILL_BYTES {
        return Err(ToolError::InvalidInput(format!(
            "Skill exceeds the {MAX_SKILL_BYTES}-byte limit"
        )));
    }
    if existing.is_none() && !path.exists() {
        let base = native.to_path_buf();
        if base.exists() {
            if workspace.resolve_existing(&base)? != base {
                return Err(ToolError::InvalidInput("Redirected skill root".into()));
            }
            if std::fs::read_dir(&base)
                .map_err(|e| ToolError::io(&base, e))?
                .take(standalone::MAX_SCANNED)
                .count()
                >= standalone::MAX_SCANNED
            {
                return Err(ToolError::InvalidInput(
                    "Workspace skill directory reached its scan limit".into(),
                ));
            }
            let records = standalone::load(&[(SkillSource::Workspace, base)], Some(workspace));
            if records.iter().any(|(_, s)| s.id == id) {
                return Err(ToolError::InvalidInput(
                    "A workspace skill already uses this ID".into(),
                ));
            }
            if records.len() >= standalone::MAX_PER_ROOT {
                return Err(ToolError::InvalidInput(
                    "Workspace skill directory is full".into(),
                ));
            }
        }
    }
    let parent = path
        .parent()
        .ok_or_else(|| ToolError::InvalidInput("Missing skill directory".into()))?;
    std::fs::create_dir_all(parent).map_err(|e| ToolError::io(parent, e))?;
    // Resolve again now the directories exist. Reject redirects, including links within the workspace.
    if workspace.resolve_existing(parent)? != parent || workspace.resolve_for_write(&path)? != path
    {
        return Err(ToolError::InvalidInput("Redirected skill path".into()));
    }
    if existing.is_some() {
        if workspace.resolve_existing(&path)? != declared {
            return Err(ToolError::InvalidInput("Redirected skill path".into()));
        }
        std::fs::write(&path, &content).map_err(|e| ToolError::io(&path, e))?;
    } else {
        use std::io::Write;
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => file
                .write_all(content.as_bytes())
                .map_err(|e| ToolError::io(&path, e))?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if dunce::canonicalize(&path).ok().as_ref() != Some(&path)
                    || standalone::read_raw(&path).as_deref() != Some(&content)
                {
                    return Err(ToolError::InvalidInput("A different skill already uses this ID; edit it explicitly or choose another name".into()));
                }
            }
            Err(e) => return Err(ToolError::io(&path, e)),
        }
    }
    Ok(LocalSkill {
        id,
        name: trimmed_name.to_owned(),
        description: desc_line,
        managed: true,
        path,
    })
}

/// Removes only the explicitly requested Markdown document. Other package files are preserved.
pub fn delete_workspace_skill(
    workspace: &WorkspaceRoot,
    skill_id: &str,
) -> Result<bool, ToolError> {
    let skill = find_managed_skill(workspace, skill_id)?;
    let resolved = workspace.resolve_existing(&skill.path)?;
    if resolved != skill.path {
        return Err(ToolError::InvalidInput("Redirected skill path".into()));
    }
    std::fs::remove_file(&resolved).map_err(|e| ToolError::io(&resolved, e))?;
    Ok(true)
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

    fn context(root: &WorkspaceRoot) -> ToolContext {
        ToolContext {
            call_id: "call-1".to_string(),
            workspace: root.clone(),
            cancel: tokio_util::sync::CancellationToken::new(),
            output_tx: None,
        }
    }

    #[test]
    fn chinese_skills_stay_distinct_and_create_never_overwrites_another_body() {
        let (_dir, root) = workspace_with(&[]);
        let a = save_workspace_skill(&root, "写作", "", "A").unwrap();
        let b = save_workspace_skill(&root, "测试", "", "B").unwrap();
        assert_ne!(a.id, b.id);
        assert_eq!(
            save_workspace_skill(&root, "写作", "", "A").unwrap().id,
            a.id
        );
        assert!(save_workspace_skill(&root, "写作", "", "changed").is_err());
        assert_eq!(
            read_skill_document(&a.path, Some(&root)).as_deref(),
            Some("A")
        );
        assert!(!root.root().join(".quench/plugins").exists());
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
        assert!(load_workspace_skill(&root, "../other").is_err());
    }

    #[test]
    fn editing_a_workspace_skill_preserves_full_description_not_catalog_preview() {
        let (_dir, root) = workspace_with(&[]);
        let description = format!(
            "{} Final detail",
            "多".repeat(MAX_SKILL_DESCRIPTION_CHARS + 30)
        );
        let saved = save_workspace_skill(&root, "Review", &description, "Original").unwrap();

        let catalog = standalone::load(
            &[(SkillSource::Workspace, root.root().join(".quench/skills"))],
            Some(&root),
        );
        assert_eq!(
            catalog[0].1.description.chars().count(),
            MAX_SKILL_DESCRIPTION_CHARS
        );
        assert!(!catalog[0].1.description.contains("Final detail"));

        let (form, body) = load_workspace_skill_for_edit(&root, &saved.id).unwrap();
        assert_eq!(form.description, description);
        assert_eq!(body, "Original");
        edit_workspace_skill(&root, &form.id, &form.name, &form.description, "Updated").unwrap();

        let (reopened, body) = load_workspace_skill_for_edit(&root, &saved.id).unwrap();
        assert_eq!(reopened.description, description);
        assert_eq!(body, "Updated");
    }

    #[tokio::test]
    async fn only_standalone_markdown_can_be_loaded() {
        let (_dir, root) = workspace_with(&[
            (
                ".quench/plugins/p/plugin.json",
                r#"{"name":"p","skills":["s.md"],"mcp_servers":[{"name":"bad","command":"never-run"}]}"#,
            ),
            (".quench/plugins/p/s.md", "old content"),
            (
                ".quench/plugins/workspace-skills/skills/old.md",
                "untouched old skill",
            ),
            (
                ".quench/skills/manual/SKILL.md",
                "---\nname: Big title\ndescription: keep-out-of-prompt\n---\nManual only.",
            ),
            (".quench/skills/manual/assets/extra.txt", "keep extra files"),
        ]);
        let set = SkillSet {
            records: standalone::load(
                &[(SkillSource::Workspace, root.root().join(".quench/skills"))],
                Some(&root),
            ),
        };
        assert_eq!(set.skills().len(), 1);
        assert!(!set.render_catalog().unwrap().contains("keep-out-of-prompt"));
        let tool = SkillTool::new(&set, Some(root.clone()));
        let ctx = context(&root);
        assert!(tool.prepare(&json!({"id":"p/s"}), &ctx).await.is_err());
        let input = json!({"id":"skill:manual"});
        let prep = tool.prepare(&input, &ctx).await.unwrap();
        let out = tool.execute(input, prep, &ctx).await.unwrap();
        assert!(out.content.contains("Manual only.") && !out.content.contains("description:"));
        assert!(load_workspace_skill(&root, "workspace-skills/old").is_err());
        assert!(delete_workspace_skill(&root, "skill:manual").unwrap());
        assert!(
            root.root()
                .join(".quench/skills/manual/assets/extra.txt")
                .is_file()
        );
        assert_eq!(
            fs::read_to_string(
                root.root()
                    .join(".quench/plugins/workspace-skills/skills/old.md")
            )
            .unwrap(),
            "untouched old skill"
        );
    }
    #[test]
    fn creating_does_not_silently_save_an_undiscoverable_skill() {
        let (_dir, root) = workspace_with(&[]);
        let native = root.root().join(".quench/skills");
        for i in 0..standalone::MAX_PER_ROOT {
            let dir = native.join(format!("existing-{i}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("SKILL.md"), "old").unwrap();
        }
        assert!(save_workspace_skill(&root, "extra", "", "body").is_err());
        assert!(!native.join("extra").exists());
    }
    #[test]
    fn catalog_budget_counts_omission_notice() {
        let records = (0..1200)
            .map(|i| {
                (
                    SkillSource::User,
                    LocalSkill {
                        id: format!("skill:name-{i:03}-{}", "a".repeat(65)),
                        name: String::new(),
                        description: String::new(),
                        managed: false,
                        path: PathBuf::new(),
                    },
                )
            })
            .collect();
        let prompt = SkillSet { records }.render_catalog().unwrap();
        assert!(prompt.len() <= MAX_SKILL_CATALOG_BYTES && prompt.contains("omitted"));
    }
}
