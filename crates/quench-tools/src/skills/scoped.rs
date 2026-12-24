//! Managed package scopes. UI metadata, prompt catalog and read-tool resolution
//! all use the same discovery order. Never execute external skill packages.
use super::*;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeSet;

#[cfg(test)]
#[path = "scoped_tests.rs"]
mod tests;

/// Independent skill libraries. Workspace is retained for existing projects.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SkillScope {
    /// Available to every agent.
    #[default]
    Global,
    /// Available only in this project.
    Workspace,
    /// Available to the main agent ("main") or exactly one delegation role.
    Agent(String),
}

pub(super) fn home() -> Option<PathBuf> {
    let path = std::env::var_os("QUENCH_SKILLS_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| directories::BaseDirs::new().map(|b| b.home_dir().to_owned()))?;
    #[cfg(windows)]
    {
        checked_windows_home(&path)
    }
    #[cfg(not(windows))]
    {
        Some(path)
    }
}

// An NTFS 8.3 name is another name for the same directory entry, unlike a
// junction or symbolic link. Do not promote a canonicalized link target to
// a trusted skill home. Both discovery and mutation must use the same root.
#[cfg(windows)]
fn checked_windows_home(path: &Path) -> Option<PathBuf> {
    use std::os::windows::fs::MetadataExt as _;
    use std::path::{Component, Prefix};
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, GetLongPathNameW};
    if !path.is_absolute()
        || !matches!(path.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::UNC(_, _) | Prefix::VerbatimDisk(_) | Prefix::VerbatimUNC(_, _)))
        || path.components().any(|c| matches!(c, Component::ParentDir))
    {
        return None;
    }
    // Check from the root down, before following an ancestor to the leaf.
    let ancestors: Vec<_> = path.ancestors().collect();
    for part in ancestors.into_iter().rev() {
        let meta = std::fs::symlink_metadata(part).ok()?;
        if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
    }
    let canonical = dunce::canonicalize(path).ok()?;
    (canonical == path || windows_name(path, GetLongPathNameW).as_deref() == Some(&canonical))
        .then_some(canonical)
}

#[cfg(windows)]
fn windows_name(
    path: &Path,
    convert: unsafe extern "system" fn(*const u16, *mut u16, u32) -> u32,
) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
    let mut input: Vec<u16> = path.as_os_str().encode_wide().collect();
    if input.contains(&0) {
        return None;
    }
    input.push(0);
    // SAFETY: input is NUL-terminated; the first query has no output buffer
    // and the second passes exactly its allocated capacity, in UTF-16 units.
    let size = unsafe { convert(input.as_ptr(), std::ptr::null_mut(), 0) };
    if size == 0 || size > 32768 {
        return None;
    }
    let mut out = vec![0; size as usize];
    let used = unsafe { convert(input.as_ptr(), out.as_mut_ptr(), size) };
    (used > 0 && used < size).then(|| OsString::from_wide(&out[..used as usize]).into())
}

fn hex(s: &[u8]) -> String {
    s.iter().map(|x| format!("{x:02x}")).collect()
}

impl SkillScope {
    /// Namespace key for this library. Use enabled_in/toggle_in for project isolation.
    pub fn key(&self, id: &str) -> String {
        match self {
            Self::Global => format!("global|{id}"),
            Self::Workspace => format!("workspace|{id}"),
            Self::Agent(role) => format!("agent:{}|{id}", hex(role.as_bytes())),
        }
    }
    fn local_key(&self, workspace: &Path, id: &str) -> String {
        if matches!(self, Self::Workspace) {
            let p = dunce::canonicalize(workspace).unwrap_or_else(|_| workspace.to_owned());
            // A preferences export should not disclose an absolute project path.
            return format!(
                "workspace:{:x}|{id}",
                Sha256::digest(p.as_os_str().as_encoded_bytes())
            );
        }
        self.key(id)
    }
    /// Read a scoped enable/disable override without forgetting old unscoped choices.
    pub fn enabled_in(&self, workspace: &Path, disabled: &[String], id: &str) -> bool {
        self.enabled_checker(workspace, disabled)(id)
    }
    /// Prepare a list filter once, not a filesystem lookup per rendered row.
    pub fn enabled_checker<'a>(
        &self,
        workspace: &Path,
        disabled: &'a [String],
    ) -> impl Fn(&str) -> bool + use<'a> {
        let prefix = if disabled.is_empty() {
            String::new()
        } else {
            self.local_key(workspace, "")
        };
        move |id| {
            if disabled.is_empty() {
                return true;
            }
            let key = format!("{prefix}{id}");
            let enable = format!("+{key}");
            if disabled.contains(&enable) {
                return true;
            }
            if disabled.contains(&key) {
                return false;
            }
            // Legacy model-ID settings remain effective until an exact package
            // override is explicitly saved.
            let base_id = id.split_once("|package:").map_or(id, |(base, _)| base);
            let base_key = format!("{prefix}{base_id}");
            disabled.contains(&format!("+{base_key}"))
                || !(disabled.contains(&base_key) || disabled.iter().any(|s| s == base_id))
        }
    }
    /// Toggle this one package. A legacy disabled ID still applies in every other scope.
    pub fn toggle_in(&self, workspace: &Path, disabled: &mut Vec<String>, id: &str) {
        let enabled = self.enabled_in(workspace, disabled, id);
        self.set_enabled_in(workspace, disabled, id, !enabled);
    }

    /// Apply the requested state (not a blind toggle) to exactly one identity.
    /// Existing scope and legacy ID choices are preserved for other packages.
    pub fn set_enabled_in(
        &self,
        workspace: &Path,
        disabled: &mut Vec<String>,
        id: &str,
        enabled: bool,
    ) {
        let key = self.local_key(workspace, id);
        let enable = format!("+{key}");
        disabled.retain(|s| s != &key && s != &enable);
        if !enabled {
            disabled.push(key);
        } else if !self.enabled_in(workspace, disabled, id) {
            disabled.push(enable);
        }
    }
}

fn target_at(
    workspace: &WorkspaceRoot,
    scope: &SkillScope,
    home: Option<&Path>,
) -> Result<(WorkspaceRoot, PathBuf), ToolError> {
    if *scope == SkillScope::Workspace {
        return Ok((workspace.clone(), workspace.root().join(".quench/skills")));
    }
    let home =
        home.ok_or_else(|| ToolError::InvalidInput("User skills directory is unavailable".into()))?;
    let root = WorkspaceRoot::new(home)?;
    // A relocated home may be an intentional mount, but a symlink override
    // cannot silently grant write access somewhere else.
    if root.root() != home {
        return Err(ToolError::InvalidInput(
            "Redirected user skills directory".into(),
        ));
    }
    let native = match scope {
        SkillScope::Agent(role) => {
            if role.trim().is_empty() || role.len() > 96 {
                return Err(ToolError::InvalidInput("Invalid agent identity".into()));
            }
            root.root()
                .join(".quench/agents")
                .join(hex(role.as_bytes()))
                .join("skills")
        }
        _ => root.root().join(".quench/skills"),
    };
    Ok((root, native))
}

impl SkillSet {
    /// Enumerate one scope independently, even when another scope uses the same ID.
    pub fn for_management(workspace: &WorkspaceRoot, scope: &SkillScope) -> Self {
        Self::management_at(
            workspace,
            scope,
            home().as_deref(),
            &Self::skill_roots(Some(workspace)),
        )
    }
    fn management_at(
        workspace: &WorkspaceRoot,
        scope: &SkillScope,
        home: Option<&Path>,
        all: &[(SkillSource, PathBuf)],
    ) -> Self {
        let native = target_at(workspace, scope, home).ok().map(|(_, dir)| dir);
        let roots: Vec<_> = match scope {
            SkillScope::Agent(_) => native
                .iter()
                .map(|d| (SkillSource::User, d.clone()))
                .collect(),
            SkillScope::Workspace => all
                .iter()
                .filter(|(s, _)| *s == SkillSource::Workspace)
                .cloned()
                .collect(),
            SkillScope::Global => all
                .iter()
                .filter(|(s, _)| *s == SkillSource::User)
                .cloned()
                .collect(),
        };
        let mut records = standalone::load_management(&roots, Some(workspace));
        for (_, s) in &mut records {
            s.managed = native
                .as_deref()
                .is_some_and(|d| s.path.parent().and_then(Path::parent) == Some(d));
        }
        Self { records }
    }
    /// Resolve the actual agent library, including shared project/global packages.
    /// Disabled entries are removed *before* precedence, so a same-ID entry in
    /// another enabled library remains available.
    pub fn for_agent(workspace: &WorkspaceRoot, role: &str, disabled: &[String]) -> Self {
        Self::for_agent_at(
            workspace,
            role,
            disabled,
            home().as_deref(),
            &Self::skill_roots(Some(workspace)),
        )
    }
    fn for_agent_at(
        workspace: &WorkspaceRoot,
        role: &str,
        disabled: &[String],
        home: Option<&Path>,
        roots: &[(SkillSource, PathBuf)],
    ) -> Self {
        let mut records = Vec::new();
        let mut seen = BTreeSet::new();
        for scope in [
            SkillScope::Agent(role.into()),
            SkillScope::Workspace,
            SkillScope::Global,
        ] {
            let enabled = scope.enabled_checker(workspace.root(), disabled);
            for (source, skill) in Self::management_at(workspace, &scope, home, roots).records {
                if enabled(&skill.management_key()) && seen.insert(skill.id.clone()) {
                    records.push((source, skill));
                }
            }
        }
        Self { records }
    }
}

/// Read the full document on explicit request. External packages are view-only.
pub fn read_scoped_skill(
    workspace: &WorkspaceRoot,
    scope: &SkillScope,
    id: &str,
) -> Result<(LocalSkill, String), ToolError> {
    let set = SkillSet::for_management(workspace, scope);
    let skill = set
        .skill_records()
        .map(|(_, skill)| skill)
        .find(|skill| skill.management_key() == id || skill.id == id)
        .cloned()
        .ok_or_else(|| ToolError::InvalidInput("Unknown skill in selected library".into()))?;
    if skill.managed {
        let (base, _) = target_at(workspace, scope, home().as_deref())?;
        read_editable_skill(&base, skill)
    } else {
        let body = read_skill_document(&skill.path, Some(workspace))
            .ok_or_else(|| ToolError::InvalidInput("Skill document is unavailable".into()))?;
        Ok((skill, body))
    }
}

fn managed(base: &WorkspaceRoot, native: &Path, id: &str) -> Result<LocalSkill, ToolError> {
    let mut matching =
        standalone::load_management(&[(SkillSource::Workspace, native.to_owned())], Some(base))
            .into_iter()
            .map(|(_, s)| s)
            .filter(|s| s.management_key() == id || s.id == id);
    let found = matching.next().ok_or_else(|| {
        ToolError::InvalidInput("Unknown or read-only skill in selected library".into())
    })?;
    if matching.next().is_some() {
        return Err(ToolError::InvalidInput(
            "Ambiguous skill ID; reload and choose the exact package".into(),
        ));
    }
    Ok(found)
}
/// Create/edit only Quench-owned Markdown packages in the selected library.
pub fn save_scoped_skill(
    workspace: &WorkspaceRoot,
    scope: &SkillScope,
    existing_id: Option<&str>,
    name: &str,
    desc: &str,
    body: &str,
) -> Result<LocalSkill, ToolError> {
    let (base, native) = target_at(workspace, scope, home().as_deref())?;
    save_at(&base, &native, existing_id, name, desc, body)
}
fn save_at(
    base: &WorkspaceRoot,
    native: &Path,
    existing_id: Option<&str>,
    name: &str,
    desc: &str,
    body: &str,
) -> Result<LocalSkill, ToolError> {
    let prev = existing_id
        .map(|id| managed(base, native, id))
        .transpose()?;
    write_workspace_skill(base, native, prev.as_ref(), name, desc, body)
}
/// Delete exactly the requested native SKILL.md. Preserve other package files.
pub fn delete_scoped_skill(
    workspace: &WorkspaceRoot,
    scope: &SkillScope,
    id: &str,
) -> Result<bool, ToolError> {
    let (base, native) = target_at(workspace, scope, home().as_deref())?;
    delete_at(&base, &native, id)
}
fn delete_at(base: &WorkspaceRoot, native: &Path, id: &str) -> Result<bool, ToolError> {
    let skill = managed(base, native, id)?;
    let path = base.resolve_existing(&skill.path)?;
    if path != skill.path {
        return Err(ToolError::InvalidInput("Redirected skill document".into()));
    }
    std::fs::remove_file(&path).map_err(|e| ToolError::io(&path, e))?;
    Ok(true)
}
