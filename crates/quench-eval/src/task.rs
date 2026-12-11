//! Task discovery and manifest parsing for `evals/tasks`.

use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

/// One declared verification rule applied to the solved workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Check {
    /// The relative path must exist.
    FileExists {
        /// Workspace-relative path.
        path: String,
    },
    /// The file must be stored with CRLF line endings only (no bare `\n`).
    CrlfOnly {
        /// Workspace-relative path.
        path: String,
    },
}

impl Check {
    /// Workspace-relative path touched by this check.
    pub fn path(&self) -> &str {
        match self {
            Check::FileExists { path } | Check::CrlfOnly { path } => path,
        }
    }
}

/// Verification block of `task.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifySpec {
    /// Command run inside the solved workspace (for example `cargo test`).
    #[serde(default)]
    pub command: Option<String>,
    /// Command timeout in seconds.
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    /// Declarative post-command checks.
    #[serde(default)]
    pub checks: Vec<Check>,
}

/// Manifest stored as `task.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSpec {
    /// Stable task identifier (also the directory name).
    pub id: String,
    /// Human readable title.
    pub title: String,
    /// Category used by grouping and `--filter`.
    pub category: String,
    /// Prompt file name, relative to the task root.
    #[serde(default = "default_prompt_file")]
    pub prompt: String,
    /// Points awarded when the task passes.
    #[serde(default = "default_weight")]
    pub weight: u32,
    /// Verification instructions.
    #[serde(default)]
    pub verify: VerifySpec,
}

fn default_prompt_file() -> String {
    "prompt.txt".to_string()
}

fn default_weight() -> u32 {
    10
}

/// A loaded task: manifest plus prompt and repository-relative locations.
#[derive(Debug, Clone)]
pub struct Task {
    /// Parsed manifest.
    pub spec: TaskSpec,
    /// Task directory (`evals/tasks/<id>`).
    pub root: PathBuf,
    /// Prompt text read from [`TaskSpec::prompt`].
    pub prompt: String,
}

impl Task {
    /// Directory of the buggy project the agent has to fix.
    pub fn project_dir(&self) -> PathBuf {
        self.root.join("project")
    }

    /// Optional directory of tests hidden from the agent while it works.
    pub fn hidden_tests_dir(&self) -> PathBuf {
        self.root.join("hidden_tests")
    }

    /// Loads one task from `root`.
    pub fn load(root: impl AsRef<Path>) -> anyhow::Result<Self> {
        let root = root.as_ref().to_path_buf();
        let manifest_path = root.join("task.json");
        let raw = fs::read_to_string(&manifest_path)
            .with_context(|| format!("reading {}", manifest_path.display()))?;
        let spec: TaskSpec = serde_json::from_str(&raw)
            .with_context(|| format!("parsing {}", manifest_path.display()))?;
        if spec.id.trim().is_empty() {
            bail!("{}: task id must not be empty", manifest_path.display());
        }
        if spec.category.trim().is_empty() {
            bail!(
                "{}: task category must not be empty",
                manifest_path.display()
            );
        }
        if spec.weight == 0 {
            bail!("{}: task weight must be positive", manifest_path.display());
        }
        if !root.join("project").is_dir() {
            bail!("{}: missing project/ directory", root.display());
        }
        let prompt_path = root.join(&spec.prompt);
        let prompt = fs::read_to_string(&prompt_path)
            .with_context(|| format!("reading {}", prompt_path.display()))?;
        if prompt.trim().is_empty() {
            bail!("{}: prompt must not be empty", prompt_path.display());
        }
        Ok(Self { spec, root, prompt })
    }
}

/// All tasks loaded from a task directory.
#[derive(Debug, Clone, Default)]
pub struct TaskSet {
    /// Tasks sorted by id.
    pub tasks: Vec<Task>,
}

impl TaskSet {
    /// Loads every immediate subdirectory holding a `task.json`, sorted by id.
    pub fn load(dir: impl AsRef<Path>) -> anyhow::Result<Self> {
        let dir = dir.as_ref();
        if !dir.is_dir() {
            bail!("tasks directory {} does not exist", dir.display());
        }
        let mut roots = Vec::new();
        for entry in fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() && path.join("task.json").is_file() {
                roots.push(path);
            }
        }
        roots.sort();
        let mut tasks = Vec::with_capacity(roots.len());
        for root in roots {
            tasks.push(Task::load(&root)?);
        }
        if tasks.is_empty() {
            bail!("no tasks found under {}", dir.display());
        }
        let mut ids: Vec<&str> = tasks.iter().map(|task| task.spec.id.as_str()).collect();
        ids.sort_unstable();
        let before = ids.len();
        ids.dedup();
        if ids.len() != before {
            bail!("duplicate task ids under {}", dir.display());
        }
        Ok(Self { tasks })
    }

    /// Applies a case-insensitive substring filter over id and category.
    pub fn filtered(&self, filter: Option<&str>) -> Vec<&Task> {
        let needle = filter.map(|value| value.to_ascii_lowercase());
        self.tasks
            .iter()
            .filter(|task| match &needle {
                None => true,
                Some(needle) => {
                    task.spec.id.to_ascii_lowercase().contains(needle)
                        || task.spec.category.to_ascii_lowercase().contains(needle)
                }
            })
            .collect()
    }

    /// Total weight across all loaded tasks.
    pub fn max_points(&self) -> u32 {
        self.tasks.iter().map(|task| task.spec.weight).sum()
    }

    /// Parses the raw JSON of a manifest (used by metadata tests).
    pub fn raw_spec(dir: impl AsRef<Path>) -> anyhow::Result<TaskSpec> {
        let path = dir.as_ref().join("task.json");
        let raw =
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&raw).with_context(|| format!("parsing {}", path.display()))
    }
}

/// Resolves the default `evals/tasks` directory.
///
/// Prefers the compile-time workspace location, then walks up from the current
/// directory so the binary also works from a relocated checkout.
pub fn default_tasks_dir() -> PathBuf {
    let from_manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evals/tasks");
    if from_manifest.is_dir() {
        return from_manifest;
    }
    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            let candidate = ancestor.join("evals/tasks");
            if candidate.is_dir() {
                return candidate;
            }
        }
    }
    from_manifest
}

/// Rejects absolute paths and any `..` traversal in a declared relative path.
pub fn safe_relative_path(path: &str) -> anyhow::Result<PathBuf> {
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        bail!("absolute path is not allowed: {path}");
    }
    // `Path::new("C:/abs")` only yields `Component::Prefix` on Windows; reject drive-letter
    // paths explicitly so the check behaves identically on Linux CI runners.
    if has_windows_drive_prefix(path) {
        bail!("absolute path is not allowed: {path}");
    }
    for component in candidate.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir => bail!("path traversal is not allowed: {path}"),
            Component::RootDir | Component::Prefix(_) => {
                bail!("absolute path is not allowed: {path}")
            }
        }
    }
    Ok(candidate.to_path_buf())
}

/// Returns true when `path` starts with a Windows drive designator such as `C:` or `c:/`.
///
/// Platform independent on purpose: the same task manifests are validated on Windows and Linux.
fn has_windows_drive_prefix(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}
