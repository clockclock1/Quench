//! Project registry (`ProjectStore`) and safe Git repository cloning.
//!
//! Manages workspace projects (create, edit, archive, delete, icon/color metadata,
//! and `git clone` into a chosen local destination) persisted in `<data_root>/projects.json`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::error::CoreError;

const PROJECTS_FILE: &str = "projects.json";
const CLONE_TIMEOUT: Duration = Duration::from_secs(180);

/// One registered local workspace project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRecord {
    /// Stable slug identifier.
    pub id: String,
    /// Human-readable project name.
    pub name: String,
    /// Local directory path on disk.
    pub path: PathBuf,
    /// Optional short icon token / monogram label (no colored emoji).
    #[serde(default)]
    pub icon: String,
    /// Optional origin Git URL recorded when cloned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_url: Option<String>,
    /// Whether the project is archived (hidden from the default sidebar).
    #[serde(default)]
    pub archived: bool,
    /// Whether the project is pinned in the Project archive and sidebar.
    #[serde(default)]
    pub pinned: bool,
    /// Creation epoch milliseconds.
    #[serde(default)]
    pub created_at_ms: u64,
    /// Last updated epoch milliseconds.
    #[serde(default)]
    pub updated_at_ms: u64,
}

impl ProjectRecord {
    /// Builds a fresh project record for `path` with an auto-derived name if blank.
    pub fn new(id: impl Into<String>, name: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let name_raw = name.into();
        let display_name = if name_raw.trim().is_empty() {
            path.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("Project")
                .to_string()
        } else {
            name_raw.trim().to_string()
        };
        let now = crate::scheduler::now_epoch_ms();
        Self {
            id: id.into(),
            name: display_name,
            path,
            icon: String::new(),
            git_url: None,
            archived: false,
            pinned: false,
            created_at_ms: now,
            updated_at_ms: now,
        }
    }
}

/// File-backed registry of [`ProjectRecord`]s stored in `<root>/projects.json`.
#[derive(Debug, Clone)]
pub struct ProjectStore {
    path: PathBuf,
}

impl ProjectStore {
    /// Opens a store rooted at `root`.
    pub fn open(root: impl Into<PathBuf>) -> Self {
        Self {
            path: root.into().join(PROJECTS_FILE),
        }
    }

    /// Opens the default project store inside Quench's data root.
    pub fn default_location() -> Result<Self, CoreError> {
        Ok(Self::open(crate::paths::data_root()?))
    }

    /// Returns the filesystem path of the backing `projects.json` registry file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Loads every persisted project record.
    pub fn load_all(&self) -> Result<Vec<ProjectRecord>, CoreError> {
        let raw = match std::fs::read_to_string(&self.path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => {
                return Err(CoreError::Config(format!(
                    "failed to read projects `{}`: {e}",
                    self.path.display()
                )));
            }
        };
        if raw.trim().is_empty() {
            return Ok(Vec::new());
        }
        serde_json::from_str(&raw)
            .map_err(|e| CoreError::Config(format!("failed to parse projects: {e}")))
    }

    /// Atomically persists the full project list.
    pub fn save_all(&self, projects: &[ProjectRecord]) -> Result<(), CoreError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                CoreError::Config(format!("failed to create `{}`: {e}", parent.display()))
            })?;
        }
        let json = serde_json::to_string_pretty(projects)
            .map_err(|e| CoreError::Config(format!("failed to serialize projects: {e}")))?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, format!("{json}\n"))
            .map_err(|e| CoreError::Config(format!("failed to write `{}`: {e}", tmp.display())))?;
        #[cfg(windows)]
        if self.path.exists() {
            let _ = std::fs::remove_file(&self.path);
        }
        std::fs::rename(&tmp, &self.path)
            .or_else(|_| std::fs::write(&self.path, format!("{json}\n")))
            .map_err(|e| {
                CoreError::Config(format!("failed to replace `{}`: {e}", self.path.display()))
            })
    }

    /// Inserts or updates a project by `id`.
    pub fn upsert(&self, mut record: ProjectRecord) -> Result<Vec<ProjectRecord>, CoreError> {
        record.updated_at_ms = crate::scheduler::now_epoch_ms();
        let mut all = self.load_all()?;
        if let Some(existing) = all.iter_mut().find(|p| p.id == record.id) {
            *existing = record;
        } else {
            all.push(record);
        }
        self.save_all(&all)?;
        Ok(all)
    }

    /// Registers a local workspace directory once, preserving any existing record.
    pub fn register_folder(&self, path: &Path) -> Result<Vec<ProjectRecord>, CoreError> {
        use sha2::{Digest as _, Sha256};
        let workspace = quench_tools::WorkspaceRoot::new(path)
            .map_err(|err| CoreError::Config(err.to_string()))?;
        let root = workspace.root();
        let mut all = self.load_all()?;
        let key = root.to_string_lossy();
        let key = if cfg!(windows) {
            key.to_lowercase()
        } else {
            key.into_owned()
        };
        let id = format!("local-{}", hex::encode(Sha256::digest(key.as_bytes())));
        if all
            .iter()
            .any(|project| project.id == id || project.path == root)
        {
            return Ok(all);
        }
        all.push(ProjectRecord::new(id, "", root));
        self.save_all(&all)?;
        Ok(all)
    }

    /// Archives or unarchives a project by `id`.
    pub fn set_archived(&self, id: &str, archived: bool) -> Result<Vec<ProjectRecord>, CoreError> {
        self.set_flags(id, Some(archived), None)
    }

    /// Updates only the supplied flags; existing names, paths and sessions are not touched.
    pub fn set_flags(
        &self,
        id: &str,
        archived: Option<bool>,
        pinned: Option<bool>,
    ) -> Result<Vec<ProjectRecord>, CoreError> {
        let mut all = self.load_all()?;
        let existing = all
            .iter_mut()
            .find(|project| project.id == id)
            .ok_or_else(|| CoreError::Config("project no longer exists".into()))?;
        if let Some(archived) = archived {
            existing.archived = archived;
        }
        if let Some(pinned) = pinned {
            existing.pinned = pinned;
        }
        existing.updated_at_ms = crate::scheduler::now_epoch_ms();
        self.save_all(&all)?;
        Ok(all)
    }

    /// Changes only the display name, preserving the project's stable identity.
    pub fn rename(&self, id: &str, name: &str) -> Result<Vec<ProjectRecord>, CoreError> {
        let trimmed = name.trim();
        if trimmed.is_empty() || name.chars().any(char::is_control) || trimmed.chars().count() > 120
        {
            return Err(CoreError::Config(
                "Project name must contain 1–120 characters and no control characters".into(),
            ));
        }
        let mut all = self.load_all()?;
        let record = all
            .iter_mut()
            .find(|project| project.id == id)
            .ok_or_else(|| CoreError::Config("project no longer exists".into()))?;
        record.name = trimmed.to_owned();
        self.save_all(&all)?;
        Ok(all)
    }

    /// Removes a project entry from the registry (never deletes files on disk).
    pub fn delete(&self, id: &str) -> Result<Vec<ProjectRecord>, CoreError> {
        let mut all = self.load_all()?;
        all.retain(|p| p.id != id);
        self.save_all(&all)?;
        Ok(all)
    }

    /// Removes every project whose normalized path is absent from `active_workspaces`.
    ///
    /// Never deletes any folder on disk. Returns `Ok(None)` without rewriting
    /// `projects.json` when no entry was removed.
    pub fn prune_empty(
        &self,
        active_workspaces: &[PathBuf],
    ) -> Result<Option<Vec<ProjectRecord>>, CoreError> {
        let mut all = self.load_all()?;
        if all.is_empty() {
            return Ok(None);
        }
        let active_keys: std::collections::HashSet<String> = active_workspaces
            .iter()
            .flat_map(|p| workspace_keys(p))
            .collect();
        let before = all.len();
        all.retain(|project| {
            workspace_keys(&project.path)
                .iter()
                .any(|key| active_keys.contains(key))
        });
        if all.len() == before {
            return Ok(None);
        }
        self.save_all(&all)?;
        Ok(Some(all))
    }
}

/// Returns `(modified_epoch_ms, byte_len)` for lightweight polling of external file changes.
pub fn file_stamp(path: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Some((mtime_ms, meta.len()))
}

/// Produces canonical and raw comparison keys for matching workspace paths across processes.
pub fn workspace_keys(path: &Path) -> Vec<String> {
    let normalize = |p: &Path| -> String {
        let s = p.to_string_lossy();
        let trimmed = s.trim_end_matches(['/', '\\']);
        let base = if trimmed.is_empty() {
            s.as_ref()
        } else {
            trimmed
        };
        if cfg!(windows) {
            base.replace('/', "\\").to_lowercase()
        } else {
            base.to_owned()
        }
    };
    let mut keys = Vec::with_capacity(2);
    let raw = normalize(path);
    if !raw.is_empty() {
        keys.push(raw);
    }
    if let Ok(canon) = std::fs::canonicalize(path) {
        let ck = {
            let s = normalize(&canon);
            #[cfg(windows)]
            {
                s.strip_prefix("\\\\?\\").unwrap_or(&s).to_owned()
            }
            #[cfg(not(windows))]
            {
                s
            }
        };
        if !ck.is_empty() && !keys.contains(&ck) {
            keys.push(ck);
        }
    }
    keys
}

/// Validates a Git clone URL (allowing `https://`, `http://`, `ssh://`, `git@`, or local path).
pub fn validate_git_clone_url(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.starts_with('-') {
        return Err(CoreError::Config(format!(
            "invalid git repository URL `{raw}`"
        )));
    }
    let ok_scheme = trimmed.starts_with("https://")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("ssh://")
        || trimmed.starts_with("git@")
        || Path::new(trimmed).exists();
    if !ok_scheme {
        return Err(CoreError::Config(format!(
            "unsupported git clone URL `{trimmed}` (expected https://, ssh://, git@, or existing local repo)"
        )));
    }
    Ok(trimmed.to_string())
}

/// Clones `url` into `dest_dir` using `git clone -- <url> <dest_dir>` with cancellation.
pub async fn clone_git_repository(
    url: &str,
    dest_dir: &Path,
    cancel: &CancellationToken,
) -> Result<PathBuf, CoreError> {
    let clean_url = validate_git_clone_url(url)?;
    if dest_dir.exists() {
        return Err(CoreError::Config(format!(
            "clone destination `{}` already exists",
            dest_dir.display()
        )));
    }
    if let Some(parent) = dest_dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            CoreError::Config(format!("failed to create `{}`: {e}", parent.display()))
        })?;
    }
    let mut cmd = Command::new("git");
    cmd.kill_on_drop(true)
        .arg("clone")
        .arg("--")
        .arg(&clean_url)
        .arg(dest_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    let child = cmd
        .spawn()
        .map_err(|e| CoreError::Config(format!("failed to launch git: {e}")))?;

    let output = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(CoreError::Config("git clone cancelled".into())),
        _ = tokio::time::sleep(CLONE_TIMEOUT) => return Err(CoreError::Config("git clone timed out".into())),
        res = child.wait_with_output() => res.map_err(|e| CoreError::Config(format!("git clone failed: {e}")))?,
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(CoreError::Config(format!("git clone failed: {stderr}")));
    }
    Ok(dest_dir.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_folder_and_change_flags_preserves_the_workspace() {
        let folder = tempfile::tempdir().unwrap();
        let workspace = folder.path().join("working-project");
        std::fs::create_dir(&workspace).unwrap();
        let mark = workspace.join("keep.txt");
        std::fs::write(&mark, "keep me").unwrap();
        let store = ProjectStore::open(folder.path().join("registry"));
        let first = store.register_folder(&workspace).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].name, "working-project");
        assert_eq!(store.register_folder(&workspace.join(".")).unwrap(), first);
        let id = &first[0].id;
        let pinned = store.set_flags(id, None, Some(true)).unwrap();
        assert!(pinned[0].pinned && !pinned[0].archived);
        let archived = store.set_archived(id, true).unwrap();
        assert!(archived[0].pinned && archived[0].archived);
        assert!(!store.set_archived(id, false).unwrap()[0].archived);
        assert!(store.register_folder(&mark).is_err());
        assert_eq!(std::fs::read_to_string(&mark).unwrap(), "keep me");
    }

    #[test]
    fn project_store_crud_and_archive_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProjectStore::open(dir.path());
        let proj = ProjectRecord::new("quench", "Quench", dir.path());
        let list = store.upsert(proj).unwrap();
        assert_eq!(list.len(), 1);
        assert!(!list[0].archived);

        let archived = store.set_archived("quench", true).unwrap();
        assert!(archived[0].archived);

        let after_del = store.delete("quench").unwrap();
        assert!(after_del.is_empty());
    }

    #[test]
    fn validates_clone_urls_and_rejects_option_injection() {
        assert!(validate_git_clone_url("https://github.com/clockclock1/Quench.git").is_ok());
        assert!(validate_git_clone_url("git@github.com:clockclock1/Quench.git").is_ok());
        assert!(validate_git_clone_url("--upload-pack=evil").is_err());
        assert!(validate_git_clone_url("ftp://example.com/repo").is_err());
    }

    #[test]
    fn prune_empty_removes_only_empty_projects_and_keeps_disk_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let active_dir = tmp.path().join("active-proj");
        let empty_dir = tmp.path().join("empty-proj");
        std::fs::create_dir(&active_dir).unwrap();
        std::fs::create_dir(&empty_dir).unwrap();
        let sentinel = empty_dir.join("keep.txt");
        std::fs::write(&sentinel, "do not delete").unwrap();

        let store = ProjectStore::open(tmp.path().join("data"));
        store.register_folder(&active_dir).unwrap();
        store.register_folder(&empty_dir).unwrap();
        assert_eq!(store.load_all().unwrap().len(), 2);

        // Pass a dot-suffixed variant (and uppercase on Windows) to verify normalization.
        #[cfg(windows)]
        let active_variant = PathBuf::from(active_dir.join(".").to_string_lossy().to_uppercase());
        #[cfg(not(windows))]
        let active_variant = active_dir.join(".");
        let pruned = store
            .prune_empty(std::slice::from_ref(&active_variant))
            .unwrap()
            .expect("empty project should be pruned");
        assert_eq!(pruned.len(), 1);
        assert_eq!(pruned[0].name, "active-proj");
        // The folder on disk and its files must remain intact.
        assert!(empty_dir.is_dir());
        assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "do not delete");

        // Second call with no change returns None without rewriting.
        assert!(
            store
                .prune_empty(std::slice::from_ref(&active_variant))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn file_stamp_tracks_missing_and_written_files() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("sample.json");
        assert!(file_stamp(&p).is_none());
        std::fs::write(&p, "[]").unwrap();
        let s1 = file_stamp(&p).expect("written file must have stamp");
        assert_eq!(s1.1, 2);
        std::fs::write(&p, "[1,2,3]").unwrap();
        let s2 = file_stamp(&p).expect("updated file must have stamp");
        assert_eq!(s2.1, 7);
    }
}

#[cfg(test)]
mod rename_tests {
    use super::*;

    #[test]
    fn rename_preserves_project_identity_and_rejects_invalid_names() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ProjectStore::open(tmp.path());
        let path = tmp.path().join("project");
        let mut project = ProjectRecord::new("stable-id", "Original", path.clone());
        project.pinned = true;
        project.archived = true;
        project.git_url = Some("https://example.invalid/fixture".into());
        store.upsert(project).unwrap();
        let before = store.load_all().unwrap().pop().unwrap();
        for invalid in ["  ", "bad\nname", "\0bad"] {
            assert!(store.rename("stable-id", invalid).is_err());
        }
        assert!(store.rename("unknown", "Other").is_err());
        let original = std::fs::read(&store.path).unwrap();
        assert_eq!(store.load_all().unwrap()[0].name, "Original");
        let staging = store.path.with_extension("json.tmp");
        std::fs::create_dir(&staging).unwrap();
        assert!(store.rename("stable-id", "Cannot write").is_err());
        assert_eq!(std::fs::read(&store.path).unwrap(), original);
        std::fs::remove_dir(&staging).unwrap();
        store.rename("stable-id", "  Renamed  ").unwrap();
        let after = ProjectStore::open(tmp.path())
            .load_all()
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(after.name, "Renamed");
        assert_eq!(after.id, before.id);
        assert_eq!(after.path, path);
        assert_eq!((after.archived, after.pinned), (true, true));
        assert_eq!(after.git_url, before.git_url);
        assert_eq!(after.updated_at_ms, before.updated_at_ms);
    }
}
