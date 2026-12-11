//! Git worktree helpers.
//!
//! A *worktree* is a full checkout of the repository on its own branch, stored in a directory
//! next to (never inside) the main repository so creating one leaves `git status` in the primary
//! working tree untouched. Sessions that opt into isolation run their tools against the worktree
//! root instead of the main checkout.
//!
//! Everything here shells out to the `git` executable through [`std::process::Command`]; when
//! `git` is missing, [`is_git_repo`] degrades gracefully and reports `false` instead of failing.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::error::ToolError;

/// Maximum accepted length of a worktree short ID / session identifier.
pub const MAX_SHORT_ID_LEN: usize = 48;
/// Directory (next to the repository root) that holds worktrees created by Quench.
pub const WORKTREE_PARENT_DIR: &str = ".quench-worktrees";
/// Prefix every Quench-managed branch must carry before it may be deleted.
pub const BRANCH_PREFIX: &str = "quench/";

/// One Quench-managed worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeInfo {
    /// Short identifier validated by [`validate_short_id`].
    pub id: String,
    /// Branch checked out in the worktree, always `quench/<id>`.
    pub branch: String,
    /// Canonicalised worktree root.
    pub path: PathBuf,
    /// Branch the worktree was forked from (the branch that was current in the main repo).
    pub base_branch: String,
    /// Canonicalised root of the main repository.
    pub repo_root: PathBuf,
}

/// Diff statistics of a single file changed in a worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeFileStat {
    /// Repository-relative path.
    pub path: String,
    /// Git status letter (`"M"`, `"A"`, `"D"`, `"R"`, `"?"` for untracked).
    pub status: String,
    /// Added lines.
    pub insertions: usize,
    /// Removed lines.
    pub deletions: usize,
}

/// Aggregated diff of a worktree against its base branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeDiffSummary {
    /// Branch the summary was computed against.
    pub base_branch: String,
    /// Per-file statistics, sorted deterministically by path.
    pub files: Vec<WorktreeFileStat>,
    /// Sum of [`WorktreeFileStat::insertions`].
    pub total_insertions: usize,
    /// Sum of [`WorktreeFileStat::deletions`].
    pub total_deletions: usize,
}

/// Raw result of one `git` invocation.
struct GitOutput {
    success: bool,
    stdout: String,
    stderr: String,
}

impl GitOutput {
    fn stdout_trimmed(&self) -> &str {
        self.stdout.trim()
    }
}

/// Runs `git -C <cwd> <args...>` with `stdin` detached and lossy-decoded output.
fn run_git<I, S>(cwd: &Path, args: I) -> Result<GitOutput, ToolError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let args: Vec<OsString> = args
        .into_iter()
        .map(|arg| arg.as_ref().to_os_string())
        .collect();
    let command = args
        .iter()
        .map(|arg| format!(" {}", arg.to_string_lossy()))
        .fold(String::from("git"), |mut acc, arg| {
            acc.push_str(&arg);
            acc
        });

    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(&args)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| ToolError::GitCommandFailed {
            command: command.clone(),
            stderr: format!("could not spawn `git`: {error}"),
        })?;

    Ok(GitOutput {
        success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// Runs `git` and turns a non-zero exit into [`ToolError::GitCommandFailed`].
fn run_git_checked<I, S>(cwd: &Path, args: I) -> Result<String, ToolError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let args: Vec<OsString> = args
        .into_iter()
        .map(|arg| arg.as_ref().to_os_string())
        .collect();
    let command = args
        .iter()
        .map(|arg| format!(" {}", arg.to_string_lossy()))
        .fold(String::from("git"), |mut acc, arg| {
            acc.push_str(&arg);
            acc
        });
    let output = run_git(cwd, &args)?;
    if output.success {
        Ok(output.stdout)
    } else {
        Err(ToolError::GitCommandFailed {
            command,
            stderr: output.stderr.trim().to_string(),
        })
    }
}

/// Validates a worktree short ID.
///
/// Accepted IDs are non-empty, at most [`MAX_SHORT_ID_LEN`] bytes, ASCII
/// `[a-zA-Z0-9_-]` only, and they may not start with `-` or `.` nor contain `..`.
pub fn validate_short_id(short_id: &str) -> Result<(), ToolError> {
    let invalid = |reason: &str| {
        Err(ToolError::InvalidWorktreeId(format!(
            "`{short_id}`: {reason}"
        )))
    };

    if short_id.is_empty() {
        return invalid("must not be empty");
    }
    if short_id.len() > MAX_SHORT_ID_LEN {
        return invalid("must not be longer than 48 characters");
    }
    if short_id.starts_with('-') {
        return invalid("must not start with `-`");
    }
    if short_id.starts_with('.') {
        return invalid("must not start with `.`");
    }
    if short_id.contains("..") {
        return invalid("must not contain `..`");
    }
    if !short_id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        return invalid("may only contain ASCII letters, digits, `_` and `-`");
    }
    Ok(())
}

/// Returns `true` when `path` exists and is inside a Git working tree.
///
/// Missing paths, a missing `git` executable and non-repositories all return `false`.
pub fn is_git_repo(path: &Path) -> bool {
    if !path.exists() {
        return false;
    }
    match run_git(path, ["rev-parse", "--is-inside-work-tree"]) {
        Ok(output) => output.success && output.stdout_trimmed() == "true",
        Err(error) => {
            tracing::debug!(%error, path = %path.display(), "git is unavailable; treating path as non-repository");
            false
        }
    }
}

/// Resolves the canonical root of the working tree containing `path`.
pub fn repo_root(path: &Path) -> Result<PathBuf, ToolError> {
    let not_a_repo = || ToolError::NotAGitRepo {
        path: path.display().to_string(),
    };
    if !path.exists() {
        return Err(not_a_repo());
    }
    if !is_git_repo(path) {
        return Err(not_a_repo());
    }
    let stdout = run_git_checked(path, ["rev-parse", "--show-toplevel"])?;
    let top_level = stdout.trim();
    if top_level.is_empty() {
        return Err(not_a_repo());
    }
    dunce::canonicalize(top_level).map_err(|error| ToolError::io(top_level, error))
}

/// Returns the branch currently checked out at `repo_root`.
///
/// Detached HEADs fall back to the short commit hash; a repository without any commit is an error.
pub fn current_branch(repo_root: &Path) -> Result<String, ToolError> {
    let symbolic = run_git(repo_root, ["symbolic-ref", "--short", "-q", "HEAD"])?;
    let branch = symbolic.stdout.trim();
    if symbolic.success && !branch.is_empty() {
        return Ok(branch.to_string());
    }

    let short = run_git(repo_root, ["rev-parse", "--short", "HEAD"])?;
    let commit = short.stdout.trim();
    if short.success && !commit.is_empty() {
        return Ok(commit.to_string());
    }

    Err(ToolError::GitCommandFailed {
        command: "git rev-parse --short HEAD".to_string(),
        stderr: format!(
            "`{}` has no commit yet; create an initial commit before using isolated worktrees{}",
            repo_root.display(),
            if short.stderr.trim().is_empty() {
                String::new()
            } else {
                format!(" ({})", short.stderr.trim())
            }
        ),
    })
}

/// Creates `<repo_path_parent>/.quench-worktrees/<repo_dir_name>/<short_id>` worktree.
///
/// The parent directory always sits *next to* the repository root, so worktrees never appear as
/// untracked files inside it. Falls back to a directory under [`std::env::temp_dir`] when the
/// repository root has no parent.
pub fn create_worktree(repo_path: &Path, short_id: &str) -> Result<WorktreeInfo, ToolError> {
    let root = repo_root(repo_path)?;
    let parent = match (root.parent(), root.file_name()) {
        (Some(parent), Some(name)) => parent.join(WORKTREE_PARENT_DIR).join(name),
        _ => std::env::temp_dir().join("quench-worktrees"),
    };
    create_worktree_in(repo_path, &parent, short_id)
}

/// Creates a worktree for `short_id` inside `worktrees_parent`.
///
/// See [`create_worktree`] for the layout used by the CLI/UI.
pub fn create_worktree_in(
    repo_path: &Path,
    worktrees_parent: &Path,
    short_id: &str,
) -> Result<WorktreeInfo, ToolError> {
    validate_short_id(short_id)?;
    let repo_root = repo_root(repo_path)?;
    let base_branch = current_branch(&repo_root)?;

    std::fs::create_dir_all(worktrees_parent)
        .map_err(|error| ToolError::io(worktrees_parent, error))?;
    let parent = dunce::canonicalize(worktrees_parent)
        .map_err(|error| ToolError::io(worktrees_parent, error))?;
    let worktree_dir = parent.join(short_id);
    if worktree_dir.exists() {
        return Err(ToolError::Execution(format!(
            "worktree path `{}` already exists",
            worktree_dir.display()
        )));
    }

    let branch = format!("{BRANCH_PREFIX}{short_id}");
    run_git_checked(
        &repo_root,
        [
            OsString::from("worktree"),
            OsString::from("add"),
            OsString::from("-b"),
            OsString::from(&branch),
            worktree_dir.clone().into_os_string(),
            OsString::from("HEAD"),
        ],
    )?;

    let canonical =
        dunce::canonicalize(&worktree_dir).map_err(|error| ToolError::io(&worktree_dir, error))?;
    Ok(WorktreeInfo {
        id: short_id.to_string(),
        branch,
        path: canonical,
        base_branch,
        repo_root,
    })
}

/// Parses `git diff --name-status` output into `path -> status letter`.
fn parse_name_status(stdout: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in stdout.lines().filter(|line| !line.trim().is_empty()) {
        let mut parts = line.split('\t');
        let Some(status_token) = parts.next() else {
            continue;
        };
        let Some(status) = status_token.chars().next() else {
            continue;
        };
        let paths: Vec<&str> = parts.collect();
        // Renames/copies report two paths; the destination is what changed in the worktree.
        if let Some(path) = paths.last().filter(|path| !path.is_empty()) {
            map.insert((*path).to_string(), status.to_string());
        }
    }
    map
}

/// Parses `git diff --numstat` output into `path -> (insertions, deletions)`.
fn parse_numstat(stdout: &str) -> BTreeMap<String, (usize, usize)> {
    let mut map = BTreeMap::new();
    for line in stdout.lines().filter(|line| !line.trim().is_empty()) {
        let mut parts = line.splitn(3, '\t');
        let (Some(insertions), Some(deletions), Some(path)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        // Binary files report `-` for both counters.
        let insertions = insertions.parse::<usize>().unwrap_or(0);
        let deletions = deletions.parse::<usize>().unwrap_or(0);
        map.insert(path.to_string(), (insertions, deletions));
    }
    map
}

/// Lists untracked paths reported by `git status --porcelain`.
fn parse_untracked(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix("?? "))
        .map(|path| path.trim().to_string())
        .filter(|path| !path.is_empty())
        .collect()
}

/// Summarises the committed, staged and unstaged changes of `worktree_path` against
/// `base_branch`, including untracked files (reported as status `"?"` with `0/0` line counts).
pub fn worktree_diff_summary(
    worktree_path: &Path,
    base_branch: &str,
) -> Result<WorktreeDiffSummary, ToolError> {
    let base_branch = base_branch.trim();
    if base_branch.is_empty() {
        return Err(ToolError::InvalidInput(
            "base branch must not be empty".to_string(),
        ));
    }
    if base_branch.starts_with('-') {
        return Err(ToolError::InvalidInput(format!(
            "base branch `{base_branch}` must not start with `-`"
        )));
    }
    if !worktree_path.exists() {
        return Err(ToolError::io(
            worktree_path,
            std::io::Error::new(std::io::ErrorKind::NotFound, "worktree does not exist"),
        ));
    }

    let name_status = run_git_checked(worktree_path, ["diff", "--name-status", base_branch])?;
    let numstat = run_git_checked(worktree_path, ["diff", "--numstat", base_branch])?;
    let status = run_git_checked(worktree_path, ["status", "--porcelain"])?;

    let stats = parse_numstat(&numstat);
    let mut entries: BTreeMap<String, WorktreeFileStat> = BTreeMap::new();

    for (path, status) in parse_name_status(&name_status) {
        let (insertions, deletions) = stats.get(&path).copied().unwrap_or((0, 0));
        entries.insert(
            path.clone(),
            WorktreeFileStat {
                path,
                status,
                insertions,
                deletions,
            },
        );
    }
    // Adopted stat-only entries (rare, e.g. filtered name-status) keep `"M"` as a safe default.
    for (path, (insertions, deletions)) in &stats {
        entries
            .entry(path.clone())
            .or_insert_with(|| WorktreeFileStat {
                path: path.clone(),
                status: "M".to_string(),
                insertions: *insertions,
                deletions: *deletions,
            });
    }
    for path in parse_untracked(&status) {
        entries.entry(path.clone()).or_insert(WorktreeFileStat {
            path,
            status: "?".to_string(),
            insertions: 0,
            deletions: 0,
        });
    }

    let files: Vec<WorktreeFileStat> = entries.into_values().collect();
    let total_insertions = files.iter().map(|file| file.insertions).sum();
    let total_deletions = files.iter().map(|file| file.deletions).sum();
    Ok(WorktreeDiffSummary {
        base_branch: base_branch.to_string(),
        files,
        total_insertions,
        total_deletions,
    })
}

/// Returns the `git status --porcelain` output of the worktree, or `None` when it is clean
/// (or does not exist).
pub fn has_uncommitted_changes(worktree_path: &Path) -> Result<Option<String>, ToolError> {
    if !worktree_path.exists() {
        return Ok(None);
    }
    let output = run_git_checked(worktree_path, ["status", "--porcelain"])?;
    let trimmed = output.trim_end_matches(['\n', '\r']);
    if trimmed.trim().is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed.to_string()))
    }
}

/// Rejects branch names Quench did not create.
fn validate_removable_branch(branch: &str) -> Result<(), ToolError> {
    let invalid = |reason: &str| {
        Err(ToolError::InvalidWorktreeId(format!(
            "`{branch}`: {reason}"
        )))
    };
    if branch.is_empty() {
        return invalid("branch must not be empty");
    }
    if !branch.starts_with(BRANCH_PREFIX) {
        return invalid("only `quench/` branches created by Quench may be removed");
    }
    let short = &branch[BRANCH_PREFIX.len()..];
    if short.is_empty() {
        return invalid("branch has no name after the `quench/` prefix");
    }
    if branch.contains("..") {
        return invalid("must not contain `..`");
    }
    if short.starts_with('-') {
        return invalid("must not start with `-`");
    }
    if branch.chars().any(char::is_whitespace) {
        return invalid("must not contain whitespace");
    }
    Ok(())
}

/// Removes a Quench-managed worktree and its temporary branch.
///
/// Without `force` any uncommitted change aborts the removal with
/// [`ToolError::WorktreeDirty`], leaving both the directory and the branch untouched.
pub fn remove_worktree(
    repo_path: &Path,
    worktree_path: &Path,
    branch: &str,
    force: bool,
) -> Result<(), ToolError> {
    validate_removable_branch(branch)?;

    if !force {
        if let Some(status) = has_uncommitted_changes(worktree_path)? {
            return Err(ToolError::WorktreeDirty {
                path: worktree_path.display().to_string(),
                status,
            });
        }
    }

    let root = repo_root(repo_path)?;

    if worktree_path.exists() {
        let mut args: Vec<OsString> = vec![OsString::from("worktree"), OsString::from("remove")];
        if force {
            args.push(OsString::from("--force"));
        }
        args.push(worktree_path.as_os_str().to_os_string());
        let removal = run_git(&root, &args)?;
        if !removal.success {
            if force && cfg!(windows) {
                // Windows may keep handles on ignored files; delete what is left and prune.
                let _ = std::fs::remove_dir_all(worktree_path);
                let _ = run_git(&root, ["worktree", "prune"]);
            } else {
                return Err(ToolError::GitCommandFailed {
                    command: format!("git worktree remove {}", worktree_path.display()),
                    stderr: removal.stderr.trim().to_string(),
                });
            }
        }
    } else {
        run_git_checked(&root, ["worktree", "prune"])?;
    }

    // Delete the temporary branch; a branch that is already gone is not an error.
    let deletion = run_git(
        &root,
        [
            OsString::from("branch"),
            OsString::from("-D"),
            OsString::from(branch),
        ],
    )?;
    if !deletion.success {
        let exists = run_git(
            &root,
            [
                OsString::from("rev-parse"),
                OsString::from("--verify"),
                OsString::from("--quiet"),
                OsString::from(format!("refs/heads/{branch}")),
            ],
        )?;
        if exists.success {
            return Err(ToolError::GitCommandFailed {
                command: format!("git branch -D {branch}"),
                stderr: deletion.stderr.trim().to_string(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::WorkspaceRoot;
    use tempfile::TempDir;

    fn git_ok<I, S>(cwd: &Path, args: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args: Vec<OsString> = args
            .into_iter()
            .map(|arg| arg.as_ref().to_os_string())
            .collect();
        let output = run_git(cwd, &args).expect("git should be spawnable");
        assert!(
            output.success,
            "git {:?} failed: {}",
            args.iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            output.stderr.trim()
        );
    }

    fn git_stdout<I, S>(cwd: &Path, args: I) -> String
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args: Vec<OsString> = args
            .into_iter()
            .map(|arg| arg.as_ref().to_os_string())
            .collect();
        let output = run_git(cwd, &args).expect("git should be spawnable");
        assert!(
            output.success,
            "git {:?} failed: {}",
            args.iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            output.stderr.trim()
        );
        output.stdout.trim().to_string()
    }

    /// Creates a temporary repository with one commit and returns it.
    fn init_repo() -> TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path();
        git_ok(path, ["init", "-q"]);
        std::fs::write(path.join("README.md"), "# quench test repo\n").expect("write README");
        git_ok(path, ["add", "README.md"]);
        git_ok(
            path,
            [
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                "initial commit",
            ],
        );
        dir
    }

    fn branch_exists(repo: &Path, branch: &str) -> bool {
        let output = run_git(
            repo,
            [
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ],
        )
        .expect("git");
        output.success
    }

    #[test]
    fn non_repository_degrades_gracefully() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(!is_git_repo(dir.path()));

        let missing = dir.path().join("missing");
        assert!(!is_git_repo(&missing));

        match repo_root(dir.path()) {
            Err(ToolError::NotAGitRepo { path }) => {
                assert!(path.contains("quench") || !path.is_empty());
            }
            other => panic!("expected NotAGitRepo, got {other:?}"),
        }
        assert!(matches!(
            repo_root(&missing),
            Err(ToolError::NotAGitRepo { .. })
        ));
    }

    #[test]
    fn short_ids_are_strictly_validated() {
        for valid in ["abc", "a-b_c", "0", &"x".repeat(MAX_SHORT_ID_LEN)] {
            validate_short_id(valid)
                .unwrap_or_else(|error| panic!("{valid} should be valid: {error}"));
        }
        for invalid in [
            "",
            "../escape",
            "-flag",
            "a/b",
            "a b",
            ".hidden",
            "a..b",
            "ünicode",
        ] {
            match validate_short_id(invalid) {
                Err(ToolError::InvalidWorktreeId(_)) => {}
                other => panic!("`{invalid}` should be rejected, got {other:?}"),
            }
        }
        assert!(validate_short_id(&"x".repeat(MAX_SHORT_ID_LEN + 1)).is_err());
    }

    #[test]
    fn remove_refuses_branches_quench_did_not_create() {
        for branch in [
            "main",
            "master",
            "",
            "quench/../escape",
            "quench/-x",
            "quench/a b",
        ] {
            match remove_worktree(Path::new("."), Path::new("missing"), branch, false) {
                Err(ToolError::InvalidWorktreeId(_)) => {}
                other => panic!("branch `{branch}` should be rejected, got {other:?}"),
            }
        }
    }

    #[test]
    fn create_worktree_isolates_changes_from_main_checkout() {
        let repo = init_repo();
        let worktrees = tempfile::tempdir().expect("worktree parent");
        let info =
            create_worktree_in(repo.path(), worktrees.path(), "session1").expect("create worktree");

        assert_eq!(info.id, "session1");
        assert_eq!(info.branch, "quench/session1");
        assert_eq!(
            info.base_branch,
            current_branch(info.repo_root.as_path()).unwrap()
        );
        assert!(info.path.is_dir());
        assert_eq!(
            info.path,
            dunce::canonicalize(worktrees.path().join("session1")).unwrap()
        );
        assert!(branch_exists(repo.path(), "quench/session1"));

        // The worktree root is usable as a sandbox root.
        let workspace = WorkspaceRoot::new(&info.path).expect("worktree is a valid workspace root");
        assert!(workspace.root().ends_with("session1"));

        std::fs::write(
            info.path.join("README.md"),
            "# changed inside the worktree\n",
        )
        .expect("edit worktree file");
        std::fs::write(info.path.join("NEW.md"), "brand new\n").expect("add untracked file");

        let summary = worktree_diff_summary(&info.path, &info.base_branch).expect("diff summary");
        assert_eq!(summary.base_branch, info.base_branch);
        let readme = summary
            .files
            .iter()
            .find(|file| file.path == "README.md")
            .expect("README.md appears in the summary");
        assert_eq!(readme.status, "M");
        assert_eq!(readme.insertions, 1);
        assert_eq!(readme.deletions, 1);
        let untracked = summary
            .files
            .iter()
            .find(|file| file.path == "NEW.md")
            .expect("untracked file appears in the summary");
        assert_eq!(untracked.status, "?");
        assert_eq!((untracked.insertions, untracked.deletions), (0, 0));
        assert_eq!(summary.total_insertions, 1);
        assert_eq!(summary.total_deletions, 1);

        // The main checkout is untouched.
        assert_eq!(
            std::fs::read_to_string(repo.path().join("README.md")).unwrap(),
            "# quench test repo\n"
        );
        assert!(!repo.path().join("NEW.md").exists());
        assert_eq!(
            git_stdout(repo.path(), ["status", "--porcelain"]),
            "",
            "main checkout must stay clean"
        );
    }

    #[test]
    fn clean_worktree_is_removed_without_force() {
        let repo = init_repo();
        let worktrees = tempfile::tempdir().expect("worktree parent");
        let info =
            create_worktree_in(repo.path(), worktrees.path(), "clean").expect("create worktree");
        assert!(branch_exists(repo.path(), &info.branch));

        remove_worktree(repo.path(), &info.path, &info.branch, false).expect("clean removal");
        assert!(!info.path.exists());
        assert!(!branch_exists(repo.path(), &info.branch));
    }

    #[test]
    fn dirty_worktree_requires_force() {
        let repo = init_repo();
        let worktrees = tempfile::tempdir().expect("worktree parent");
        let info =
            create_worktree_in(repo.path(), worktrees.path(), "dirty").expect("create worktree");

        std::fs::write(info.path.join("README.md"), "# modified\n").expect("modify tracked file");
        std::fs::write(info.path.join("scratch.md"), "untracked\n").expect("add untracked file");
        assert!(has_uncommitted_changes(&info.path).unwrap().is_some());

        match remove_worktree(repo.path(), &info.path, &info.branch, false) {
            Err(ToolError::WorktreeDirty { path, status }) => {
                assert!(path.contains("dirty"));
                assert!(status.contains("README.md") || status.contains("scratch.md"));
            }
            other => panic!("expected WorktreeDirty, got {other:?}"),
        }
        assert!(
            info.path.exists(),
            "worktree must survive a refused removal"
        );
        assert!(branch_exists(repo.path(), &info.branch));

        remove_worktree(repo.path(), &info.path, &info.branch, true).expect("forced removal");
        assert!(!info.path.exists());
        assert!(!branch_exists(repo.path(), &info.branch));
        assert_eq!(has_uncommitted_changes(&info.path).unwrap(), None);
    }

    #[test]
    fn full_worktrees_live_next_to_the_repository() {
        let repo = init_repo();
        let info = create_worktree(repo.path(), "auto").expect("create worktree");
        assert_eq!(info.branch, "quench/auto");
        assert!(
            info.path
                .starts_with(dunce::canonicalize(repo.path().parent().unwrap()).unwrap()),
            "worktree `{}` must live outside the repository",
            info.path.display()
        );
        assert!(
            !info
                .path
                .starts_with(dunce::canonicalize(repo.path()).unwrap())
        );
        assert_eq!(git_stdout(repo.path(), ["status", "--porcelain"]), "");

        remove_worktree(repo.path(), &info.path, &info.branch, false).expect("cleanup");
    }
}
