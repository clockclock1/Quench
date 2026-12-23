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

/// How a worktree branch is folded back into its base branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeStrategy {
    /// Combine every worktree commit into one commit on the base branch.
    Squash,
    /// Keep the worktree history and record an explicit merge commit.
    MergeCommit,
}

/// Options controlling [`merge_worktree_to_base`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeMergeOptions {
    /// Merge strategy applied on the base branch.
    pub strategy: MergeStrategy,
    /// Commit message used for the squash commit or the merge commit.
    pub commit_message: String,
    /// Commit pending worktree changes before merging instead of refusing.
    pub auto_commit_worktree: bool,
    /// Remove the worktree and delete its branch after a successful merge.
    pub cleanup_after_merge: bool,
}

/// Outcome of a successful [`merge_worktree_to_base`] call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeMergeResult {
    /// Branch the worktree was merged into.
    pub base_branch: String,
    /// Branch that was merged.
    pub source_branch: String,
    /// Strategy that was applied.
    pub strategy: MergeStrategy,
    /// Short hash of the commit the base branch now points at.
    pub merge_commit: String,
    /// Number of files that differ between `base_branch` and `source_branch`.
    pub changed_files: usize,
    /// `true` when the worktree and its branch were removed afterwards.
    pub cleaned_up: bool,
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

    let mut child = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // The desktop runs this captured, non-interactive probe during launch.
        // A GUI-subsystem parent otherwise gives Git its own visible console.
        child.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let output = child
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
        .filter(|path| !path.is_empty() && !is_bookkeeping_path(path))
        .collect()
}

/// True when `path` names Quench's own bookkeeping directory rather than user work.
///
/// The worktree registry ([`REGISTRY_FILE`]) and legacy app metadata live under `.quench`, so a
/// bare `git status` reports them as untracked. They must never count as uncommitted changes or
/// they would block every merge into a repository that has merely been used by Quench.
fn is_bookkeeping_path(path: &str) -> bool {
    let path = path.trim().trim_matches('"');
    match path.strip_prefix(REGISTRY_SUBDIR) {
        Some(rest) => rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\'),
        None => false,
    }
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
    // Quench's own bookkeeping must never look like uncommitted user work: a registry record or a
    // saved plan would otherwise make every merge fail the clean-main-worktree check.
    let kept: Vec<&str> = output
        .lines()
        .filter(|line| !line.get(3..).is_some_and(is_bookkeeping_path))
        .collect();
    if kept.is_empty() {
        Ok(None)
    } else {
        Ok(Some(kept.join("\n")))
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

/// Command a user can run by hand to reproduce a merge inside their checkout.
pub fn manual_merge_command(base_branch: &str, branch: &str, strategy: MergeStrategy) -> String {
    match strategy {
        MergeStrategy::Squash => format!(
            "git checkout {base_branch} && git merge --squash {branch} && git commit -m \"merge: {branch}\""
        ),
        MergeStrategy::MergeCommit => {
            format!("git checkout {base_branch} && git merge --no-ff {branch}")
        }
    }
}

/// Lists files Git currently reports as conflicted, sorted by path.
fn conflicted_files(root: &Path) -> Vec<String> {
    match run_git(root, ["diff", "--name-only", "--diff-filter=U"]) {
        Ok(output) => output
            .stdout
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect(),
        Err(error) => {
            tracing::debug!(%error, "could not list conflicted files");
            Vec::new()
        }
    }
}

/// Restores a previously clean checkout after a failed merge.
///
/// `git merge --squash` records no `MERGE_HEAD`, so `merge --abort` alone cannot undo it;
/// `reset --hard` plus `clean -fd` restores the exact pre-merge state. The caller only reaches
/// this point after verifying the checkout had no local modifications, so nothing of value is lost.
fn restore_clean_checkout(root: &Path) {
    let _ = run_git(root, ["merge", "--abort"]);
    let _ = run_git(root, ["reset", "--hard", "HEAD"]);
    if matches!(has_uncommitted_changes(root), Ok(Some(_))) {
        let _ = run_git(root, ["clean", "-fd"]);
    }
}

/// Merges a Quench worktree branch back into the base branch of the main checkout.
///
/// The merge refuses to run when the main checkout is dirty or sits on another branch, so a
/// failure can never mix worktree changes into unrelated local edits. Conflicts abort the merge and
/// restore the main checkout to its pre-merge state.
pub fn merge_worktree_to_base(
    repo_path: &Path,
    worktree_path: &Path,
    branch: &str,
    base_branch: &str,
    options: &WorktreeMergeOptions,
) -> Result<WorktreeMergeResult, ToolError> {
    validate_removable_branch(branch)?;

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
    let commit_message = options.commit_message.trim();
    if commit_message.is_empty() {
        return Err(ToolError::InvalidInput(
            "commit message must not be empty".to_string(),
        ));
    }

    let root = repo_root(repo_path)?;

    if let Some(status) = has_uncommitted_changes(&root)? {
        return Err(ToolError::MainWorktreeDirty {
            path: root.display().to_string(),
            status,
        });
    }

    let current = current_branch(&root)?;
    if current != base_branch {
        return Err(ToolError::GitCommandFailed {
            command: format!("git -C {} rev-parse --abbrev-ref HEAD", root.display()),
            stderr: format!(
                "main checkout is on `{current}`, not on `{base_branch}`; switch to `{base_branch}` before merging"
            ),
        });
    }

    if let Some(status) = has_uncommitted_changes(worktree_path)? {
        if !options.auto_commit_worktree {
            return Err(ToolError::WorktreeDirty {
                path: worktree_path.display().to_string(),
                status,
            });
        }
        run_git_checked(worktree_path, ["add", "-A"])?;
        let checkpoint = format!("{commit_message} (worktree checkpoint)");
        run_git_checked(worktree_path, ["commit", "-m", &checkpoint])?;
    }

    let diff_arg = format!("{base_branch}..{branch}");
    let changed = run_git_checked(&root, ["diff", "--name-only", &diff_arg])?;
    let changed_files = changed
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count();
    if changed_files == 0 {
        return Err(ToolError::Execution(
            "no committed changes in worktree branch to merge".to_string(),
        ));
    }

    let merge_failed = |root: &Path| {
        let conflicts = conflicted_files(root);
        restore_clean_checkout(root);
        ToolError::WorktreeMergeConflict {
            base_branch: base_branch.to_string(),
            branch: branch.to_string(),
            conflicts,
        }
    };

    match options.strategy {
        MergeStrategy::MergeCommit => {
            let merge = run_git(&root, ["merge", "--no-ff", "-m", commit_message, branch])?;
            if !merge.success {
                return Err(merge_failed(&root));
            }
        }
        MergeStrategy::Squash => {
            let merge = run_git(&root, ["merge", "--squash", branch])?;
            if !merge.success {
                return Err(merge_failed(&root));
            }
            run_git_checked(&root, ["commit", "-m", commit_message])?;
        }
    }

    let merge_commit = run_git_checked(&root, ["rev-parse", "--short", "HEAD"])?
        .trim()
        .to_string();

    let cleaned_up = if options.cleanup_after_merge {
        remove_worktree(&root, worktree_path, branch, true)?;
        true
    } else {
        false
    };

    Ok(WorktreeMergeResult {
        base_branch: base_branch.to_string(),
        source_branch: branch.to_string(),
        strategy: options.strategy.clone(),
        merge_commit,
        changed_files,
        cleaned_up,
    })
}

// ---------------------------------------------------------------------------
// Worktree registry
// ---------------------------------------------------------------------------

/// File inside [`REGISTRY_SUBDIR`] that persists the worktree registry.
pub const REGISTRY_FILE: &str = "worktrees.json";
/// Directory created inside the repository root to hold Quench bookkeeping files.
pub const REGISTRY_SUBDIR: &str = ".quench";
/// Registry schema version written by this build.
///
/// Files carrying another version are ignored instead of migrated: a newer Quench may have written
/// fields this build does not know about and would silently drop.
pub const REGISTRY_SCHEMA_VERSION: u32 = 1;

/// One worktree remembered by the registry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeRecord {
    /// Short identifier, validated by [`validate_short_id`] when the worktree was created.
    pub short_id: String,
    /// Branch checked out in the worktree, normally `quench/<short_id>`.
    pub branch: String,
    /// Absolute worktree root as it was when the record was written.
    pub path: PathBuf,
    /// Branch the worktree was forked from.
    pub base_branch: String,
    /// Creation timestamp in milliseconds since the Unix epoch.
    pub created_ms: u64,
    /// Human readable label shown by the UI, when the session had one.
    pub title: Option<String>,
}

/// Persisted list of worktrees Quench created for one repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeRegistry {
    /// On-disk layout version; this build always writes [`REGISTRY_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Registered worktrees, in the order the last writer produced.
    pub worktrees: Vec<WorktreeRecord>,
}

impl Default for WorktreeRegistry {
    fn default() -> Self {
        Self {
            schema_version: REGISTRY_SCHEMA_VERSION,
            worktrees: Vec::new(),
        }
    }
}

/// Whether a [`WorktreeRecord`] still has a directory on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeRecordStatus {
    /// The recorded path exists.
    Present,
    /// The worktree was deleted or moved after it was registered.
    Missing,
}

impl std::fmt::Display for WorktreeRecordStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            Self::Present => "present",
            Self::Missing => "missing",
        };
        formatter.write_str(label)
    }
}

/// Reports whether `record` still points at a directory on disk.
pub fn record_status(record: &WorktreeRecord) -> WorktreeRecordStatus {
    if record.path.exists() {
        WorktreeRecordStatus::Present
    } else {
        WorktreeRecordStatus::Missing
    }
}

/// Returns `<repo_root>/.quench/worktrees.json`.
pub fn registry_path(repo_root: &Path) -> PathBuf {
    repo_root.join(REGISTRY_SUBDIR).join(REGISTRY_FILE)
}

/// Loads the worktree registry of `repo_root`.
///
/// A missing file, unparsable JSON or an unsupported [`WorktreeRegistry::schema_version`] all
/// degrade to an empty registry (logged at `debug`), so damaged bookkeeping can never break
/// worktree creation.
pub fn load_registry(repo_root: &Path) -> WorktreeRegistry {
    let path = registry_path(repo_root);
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) => {
            tracing::debug!(%error, path = %path.display(), "no readable worktree registry; starting empty");
            return WorktreeRegistry::default();
        }
    };

    match serde_json::from_str::<WorktreeRegistry>(&raw) {
        Ok(registry) if registry.schema_version == REGISTRY_SCHEMA_VERSION => registry,
        Ok(registry) => {
            tracing::debug!(
                path = %path.display(),
                found = registry.schema_version,
                expected = REGISTRY_SCHEMA_VERSION,
                "worktree registry schema mismatch; starting empty"
            );
            WorktreeRegistry::default()
        }
        Err(error) => {
            tracing::debug!(%error, path = %path.display(), "worktree registry is not valid JSON; starting empty");
            WorktreeRegistry::default()
        }
    }
}

/// Writes `registry` to [`registry_path`], replacing the previous file atomically.
///
/// The payload is written to `worktrees.json.tmp` first and then renamed over the target, so an
/// interrupted write leaves the previous registry intact instead of a half-written JSON file.
pub fn save_registry(repo_root: &Path, registry: &WorktreeRegistry) -> Result<(), ToolError> {
    let directory = repo_root.join(REGISTRY_SUBDIR);
    std::fs::create_dir_all(&directory).map_err(|error| ToolError::io(&directory, error))?;

    let path = registry_path(repo_root);
    let payload = serde_json::to_vec_pretty(registry)
        .map_err(|error| ToolError::io(&path, std::io::Error::other(error)))?;
    let temporary = directory.join(format!("{REGISTRY_FILE}.tmp"));
    std::fs::write(&temporary, payload).map_err(|error| ToolError::io(&temporary, error))?;
    std::fs::rename(&temporary, &path).map_err(|error| {
        // Never leave a stale temp file behind when the rename is refused.
        let _ = std::fs::remove_file(&temporary);
        ToolError::io(&path, error)
    })?;
    Ok(())
}

/// Records `info` in the registry of `repo_root` and returns the stored record.
///
/// Registering a `short_id` that is already known updates that entry in place (branch, path, base
/// branch and title) instead of appending a duplicate, and keeps the original
/// [`WorktreeRecord::created_ms`] so listings stay ordered across re-registrations.
pub fn register_worktree(
    repo_root: &Path,
    info: &WorktreeInfo,
    base_branch: &str,
    title: Option<&str>,
    now_ms: u64,
) -> Result<WorktreeRecord, ToolError> {
    let mut registry = load_registry(repo_root);
    let mut record = WorktreeRecord {
        short_id: info.id.clone(),
        branch: info.branch.clone(),
        path: info.path.clone(),
        base_branch: base_branch.to_string(),
        created_ms: now_ms,
        title: title.map(str::to_string),
    };

    let known = registry
        .worktrees
        .iter()
        .position(|entry| entry.short_id == record.short_id);
    match known {
        Some(index) => {
            // Re-registration updates the entry in place and keeps its original creation time.
            record.created_ms = registry.worktrees[index].created_ms;
            registry.worktrees[index].clone_from(&record);
        }
        None => registry.worktrees.push(record.clone()),
    }

    save_registry(repo_root, &registry)?;
    Ok(record)
}

/// Removes the record for `short_id`; returns `true` when an entry was actually deleted.
pub fn unregister_worktree(repo_root: &Path, short_id: &str) -> Result<bool, ToolError> {
    let mut registry = load_registry(repo_root);
    let before = registry.worktrees.len();
    registry
        .worktrees
        .retain(|record| record.short_id != short_id);
    let removed = before != registry.worktrees.len();
    if removed {
        save_registry(repo_root, &registry)?;
    }
    Ok(removed)
}

/// Drops every record whose [`WorktreeRecord::path`] no longer exists.
///
/// Returns how many records were removed; the registry is only rewritten when something was
/// actually pruned.
pub fn prune_missing(repo_root: &Path) -> Result<usize, ToolError> {
    let mut registry = load_registry(repo_root);
    let before = registry.worktrees.len();
    registry
        .worktrees
        .retain(|record| record_status(record) == WorktreeRecordStatus::Present);
    let removed = before - registry.worktrees.len();
    if removed > 0 {
        save_registry(repo_root, &registry)?;
    }
    Ok(removed)
}

/// Lists the registered worktrees of `repo_root`, newest first.
pub fn list_registered(repo_root: &Path) -> Vec<WorktreeRecord> {
    let mut records = load_registry(repo_root).worktrees;
    records.sort_by(|left, right| {
        right
            .created_ms
            .cmp(&left.created_ms)
            .then_with(|| left.short_id.cmp(&right.short_id))
    });
    records
}

/// Maximum bytes returned by [`workspace_file_diff`] to keep UI rendering snappy.
pub const MAX_WORKSPACE_DIFF_BYTES: usize = 64 * 1024;

/// Summarises uncommitted changes (staged, unstaged, and untracked) in any Git workspace.
///
/// Unlike [`worktree_diff_summary`], this works in ordinary non-worktree repositories as well,
/// comparing the working tree against `HEAD` (or returning untracked/staged files if no commits
/// exist yet).
pub fn workspace_git_status(workspace: &Path) -> Result<WorktreeDiffSummary, ToolError> {
    if !workspace.exists() {
        return Err(ToolError::io(
            workspace,
            std::io::Error::new(std::io::ErrorKind::NotFound, "workspace does not exist"),
        ));
    }
    let branch = current_branch(workspace).unwrap_or_else(|_| "HEAD".to_string());
    let has_head = run_git(workspace, ["rev-parse", "--verify", "HEAD"])
        .map(|o| o.success)
        .unwrap_or(false);

    let (name_status, numstat) = if has_head {
        (
            run_git_checked(workspace, ["diff", "--name-status", "HEAD"])?,
            run_git_checked(workspace, ["diff", "--numstat", "HEAD"])?,
        )
    } else {
        (
            run_git_checked(workspace, ["diff", "--cached", "--name-status"])?,
            run_git_checked(workspace, ["diff", "--cached", "--numstat"])?,
        )
    };
    let status = run_git_checked(workspace, ["status", "--porcelain"])?;

    let stats = parse_numstat(&numstat);
    let mut entries: BTreeMap<String, WorktreeFileStat> = BTreeMap::new();
    for (path, st) in parse_name_status(&name_status) {
        let (insertions, deletions) = stats.get(&path).copied().unwrap_or((0, 0));
        entries.insert(
            path.clone(),
            WorktreeFileStat {
                path,
                status: st,
                insertions,
                deletions,
            },
        );
    }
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
        base_branch: branch,
        files,
        total_insertions,
        total_deletions,
    })
}

/// Validates a repository-relative path against `workspace` through [`crate::sandbox::WorkspaceRoot`].
fn validate_git_relative_path(workspace: &Path, relative_path: &str) -> Result<String, ToolError> {
    let trimmed = relative_path.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return Err(ToolError::InvalidInput(format!(
            "invalid relative path `{relative_path}`"
        )));
    }
    let root = crate::sandbox::WorkspaceRoot::new(workspace)?;
    let _ = root.resolve_for_write(trimmed)?;
    Ok(trimmed.replace('\\', "/"))
}

/// Returns the unified diff of one workspace file against `HEAD` (or a synthetic addition diff
/// for untracked files), truncated safely to [`MAX_WORKSPACE_DIFF_BYTES`].
pub fn workspace_file_diff(workspace: &Path, relative_path: &str) -> Result<String, ToolError> {
    let rel = validate_git_relative_path(workspace, relative_path)?;
    let has_head = run_git(workspace, ["rev-parse", "--verify", "HEAD"])
        .map(|o| o.success)
        .unwrap_or(false);
    let diff = if has_head {
        run_git_checked(workspace, ["diff", "HEAD", "--", &rel])?
    } else {
        run_git_checked(workspace, ["diff", "--cached", "--", &rel])?
    };

    let raw = if !diff.trim().is_empty() {
        diff
    } else {
        // Untracked or freshly created file: synthesise a unified diff from disk contents.
        let root = crate::sandbox::WorkspaceRoot::new(workspace)?;
        if let Ok(resolved) = root.resolve_existing(&rel) {
            if let Ok(bytes) = std::fs::read(&resolved) {
                let text = String::from_utf8_lossy(&bytes);
                let lines: Vec<&str> = text.lines().collect();
                let mut out = format!(
                    "--- /dev/null\n+++ b/{rel}\n@@ -0,0 +1,{} @@\n",
                    lines.len()
                );
                for line in lines {
                    out.push('+');
                    out.push_str(line);
                    out.push('\n');
                    if out.len() >= MAX_WORKSPACE_DIFF_BYTES {
                        break;
                    }
                }
                out
            } else {
                String::new()
            }
        } else {
            String::new()
        }
    };

    if raw.len() <= MAX_WORKSPACE_DIFF_BYTES {
        return Ok(raw);
    }
    let mut end = MAX_WORKSPACE_DIFF_BYTES;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    let mut truncated = raw[..end].to_string();
    truncated.push_str("\n... (diff truncated)\n");
    Ok(truncated)
}

/// Discards uncommitted modifications to one sandboxed file in `workspace`.
///
/// Tracked files are restored to `HEAD` via `git checkout HEAD -- <path>`; untracked files
/// inside the workspace sandbox are removed.
pub fn revert_workspace_file(workspace: &Path, relative_path: &str) -> Result<(), ToolError> {
    let rel = validate_git_relative_path(workspace, relative_path)?;
    let tracked = run_git(workspace, ["ls-files", "--error-unmatch", "--", &rel])
        .map(|o| o.success)
        .unwrap_or(false);
    if tracked {
        let _ = run_git_checked(workspace, ["checkout", "HEAD", "--", &rel])?;
        Ok(())
    } else {
        let root = crate::sandbox::WorkspaceRoot::new(workspace)?;
        let resolved = root.resolve_existing(&rel)?;
        if resolved.is_file() {
            std::fs::remove_file(&resolved).map_err(|err| ToolError::io(&resolved, err))?;
        }
        Ok(())
    }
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
    ///
    /// The identity is stored repo-local so `git commit` inside a linked worktree (which shares the
    /// configuration) works without per-invocation `-c` overrides.
    fn init_repo() -> TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path();
        git_ok(path, ["init", "-q"]);
        git_ok(path, ["config", "user.name", "Test"]);
        git_ok(path, ["config", "user.email", "test@example.com"]);
        git_ok(path, ["config", "commit.gpgsign", "false"]);
        std::fs::write(path.join("README.md"), "# quench test repo\n").expect("write README");
        git_ok(path, ["add", "README.md"]);
        git_ok(path, ["commit", "-q", "-m", "initial commit"]);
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
            read_text(&repo.path().join("README.md")),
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
    /// Commits everything currently pending in `dir` with `message`.
    fn commit_all(dir: &Path, message: &str) {
        git_ok(dir, ["add", "-A"]);
        git_ok(dir, ["commit", "-q", "-m", message]);
    }

    /// Reads a text file with CRLF normalized to LF so assertions stay platform independent.
    fn read_text(path: &Path) -> String {
        std::fs::read_to_string(path)
            .expect("read text file")
            .replace("\r\n", "\n")
    }

    fn merge_options(strategy: MergeStrategy, message: &str) -> WorktreeMergeOptions {
        WorktreeMergeOptions {
            strategy,
            commit_message: message.to_string(),
            auto_commit_worktree: false,
            cleanup_after_merge: false,
        }
    }

    #[test]
    fn merge_commit_lands_worktree_branch_on_base_and_cleans_up() {
        let repo = init_repo();
        let worktrees = tempfile::tempdir().expect("worktree parent");
        let info =
            create_worktree_in(repo.path(), worktrees.path(), "feat").expect("create worktree");

        std::fs::write(info.path.join("FEATURE.md"), "feature work\n").expect("write feature");
        commit_all(&info.path, "worktree change");

        let options = WorktreeMergeOptions {
            cleanup_after_merge: true,
            ..merge_options(MergeStrategy::MergeCommit, "merge: feat")
        };
        let result = merge_worktree_to_base(
            repo.path(),
            &info.path,
            &info.branch,
            &info.base_branch,
            &options,
        )
        .expect("merge commit");

        assert_eq!(result.base_branch, info.base_branch);
        assert_eq!(result.source_branch, "quench/feat");
        assert_eq!(result.strategy, MergeStrategy::MergeCommit);
        assert_eq!(result.changed_files, 1);
        assert!(result.cleaned_up);
        assert_eq!(
            result.merge_commit,
            git_stdout(repo.path(), ["rev-parse", "--short", "HEAD"])
        );

        // The commit landed on the base branch and the worktree content is in the checkout.
        assert!(repo.path().join("FEATURE.md").is_file());
        assert_eq!(
            git_stdout(repo.path(), ["log", "-1", "--format=%s"]),
            "merge: feat"
        );
        assert_eq!(git_stdout(repo.path(), ["status", "--porcelain"]), "");

        // Cleanup removed both the worktree directory and its branch.
        assert!(!info.path.exists());
        assert!(!branch_exists(repo.path(), &info.branch));
    }

    #[test]
    fn squash_merge_auto_commits_dirty_worktree_changes() {
        let repo = init_repo();
        let worktrees = tempfile::tempdir().expect("worktree parent");
        let info =
            create_worktree_in(repo.path(), worktrees.path(), "squash").expect("create worktree");

        // Leave the change uncommitted; `auto_commit_worktree` must commit it for us.
        std::fs::write(info.path.join("README.md"), "# changed in worktree\n").expect("write");
        assert!(has_uncommitted_changes(&info.path).unwrap().is_some());

        let options = WorktreeMergeOptions {
            auto_commit_worktree: true,
            ..merge_options(MergeStrategy::Squash, "squash: session")
        };
        let result = merge_worktree_to_base(
            repo.path(),
            &info.path,
            &info.branch,
            &info.base_branch,
            &options,
        )
        .expect("squash merge");

        assert_eq!(result.strategy, MergeStrategy::Squash);
        assert_eq!(result.changed_files, 1);
        assert!(!result.cleaned_up);
        assert_eq!(
            read_text(&repo.path().join("README.md")),
            "# changed in worktree\n"
        );
        assert_eq!(
            git_stdout(repo.path(), ["log", "-1", "--format=%s"]),
            "squash: session"
        );
        assert_eq!(git_stdout(repo.path(), ["status", "--porcelain"]), "");
        // The branch history was not replayed: one new commit on top of the initial one.
        assert_eq!(
            git_stdout(repo.path(), ["rev-list", "--count", "HEAD"]),
            "2"
        );
        // The auto-commit checkpoint must not reuse the merge message, otherwise
        // the branch history shows two identical subjects.
        let subjects = git_stdout(repo.path(), ["log", "--format=%s", "-2"]);
        let mut subjects = subjects.lines();
        assert_eq!(subjects.next().unwrap_or_default(), "squash: session");
        assert_ne!(
            subjects.next().unwrap_or_default(),
            "squash: session",
            "auto-commit checkpoint must differ from the merge commit subject"
        );
    }

    #[test]
    fn main_worktree_dirty_rejects_merge() {
        let repo = init_repo();
        let worktrees = tempfile::tempdir().expect("worktree parent");
        let info =
            create_worktree_in(repo.path(), worktrees.path(), "dirty").expect("create worktree");
        std::fs::write(info.path.join("README.md"), "# worktree\n").expect("write");
        commit_all(&info.path, "worktree change");

        // Now dirty the main checkout.
        std::fs::write(repo.path().join("README.md"), "# local edit\n").expect("dirty main");

        let options = merge_options(MergeStrategy::MergeCommit, "merge");
        match merge_worktree_to_base(
            repo.path(),
            &info.path,
            &info.branch,
            &info.base_branch,
            &options,
        ) {
            Err(ToolError::MainWorktreeDirty { path, status }) => {
                assert!(!path.is_empty());
                assert!(status.contains("README.md"));
            }
            other => panic!("expected MainWorktreeDirty, got {other:?}"),
        }
        assert_eq!(
            read_text(&repo.path().join("README.md")),
            "# local edit\n",
            "the refused merge must not touch the checkout"
        );
        assert!(info.path.exists());
    }

    #[test]
    fn merge_conflict_aborts_and_leaves_main_checkout_clean() {
        for strategy in [MergeStrategy::MergeCommit, MergeStrategy::Squash] {
            let repo = init_repo();
            let worktrees = tempfile::tempdir().expect("worktree parent");
            let info = create_worktree_in(repo.path(), worktrees.path(), "conflict")
                .expect("create worktree");

            std::fs::write(info.path.join("README.md"), "worktree line\n").expect("write");
            commit_all(&info.path, "worktree change");
            // Base and worktree touch the same line -> a merge conflict.
            std::fs::write(repo.path().join("README.md"), "base line\n").expect("write base");
            commit_all(repo.path(), "base change");

            let options = merge_options(strategy.clone(), "merge: conflict");
            match merge_worktree_to_base(
                repo.path(),
                &info.path,
                &info.branch,
                &info.base_branch,
                &options,
            ) {
                Err(ToolError::WorktreeMergeConflict {
                    base_branch,
                    branch,
                    conflicts,
                }) => {
                    assert_eq!(base_branch, info.base_branch, "{strategy:?}");
                    assert_eq!(branch, info.branch, "{strategy:?}");
                    assert!(
                        conflicts.iter().any(|file| file == "README.md"),
                        "{strategy:?}: conflicts must list README.md, got {conflicts:?}"
                    );
                }
                other => panic!("expected WorktreeMergeConflict for {strategy:?}, got {other:?}"),
            }

            assert_eq!(
                has_uncommitted_changes(repo.path()).unwrap(),
                None,
                "{strategy:?}: main checkout must be restored to a clean state"
            );
            assert_eq!(
                read_text(&repo.path().join("README.md")),
                "base line\n",
                "{strategy:?}: base commit must survive the aborted merge"
            );
            let merge_head =
                run_git(repo.path(), ["rev-parse", "-q", "--verify", "MERGE_HEAD"]).expect("git");
            assert!(!merge_head.success, "{strategy:?}: MERGE_HEAD must be gone");
        }
    }

    #[test]
    fn manual_merge_commands_cover_both_strategies() {
        assert_eq!(
            manual_merge_command("main", "quench/x", MergeStrategy::Squash),
            "git checkout main && git merge --squash quench/x && git commit -m \"merge: quench/x\""
        );
        assert_eq!(
            manual_merge_command("main", "quench/x", MergeStrategy::MergeCommit),
            "git checkout main && git merge --no-ff quench/x"
        );
    }

    /// Reads the stored record for `short_id`, failing the test when it is absent.
    fn registered(repo: &Path, short_id: &str) -> WorktreeRecord {
        load_registry(repo)
            .worktrees
            .into_iter()
            .find(|record| record.short_id == short_id)
            .unwrap_or_else(|| panic!("`{short_id}` should be registered"))
    }

    #[test]
    fn registered_worktree_roundtrips_through_disk() {
        let repo = init_repo();
        let worktrees = tempfile::tempdir().expect("worktree parent");
        let info =
            create_worktree_in(repo.path(), worktrees.path(), "reg1").expect("create worktree");

        let record = register_worktree(
            repo.path(),
            &info,
            &info.base_branch,
            Some("first task"),
            1_700_000_000_000,
        )
        .expect("register worktree");
        assert_eq!(record.short_id, "reg1");
        assert_eq!(record.branch, "quench/reg1");
        assert_eq!(record.path, info.path);
        assert_eq!(record.base_branch, info.base_branch);
        assert_eq!(record.created_ms, 1_700_000_000_000);
        assert_eq!(record.title.as_deref(), Some("first task"));

        let path = registry_path(repo.path());
        assert_eq!(path, repo.path().join(REGISTRY_SUBDIR).join(REGISTRY_FILE));
        assert!(path.is_file(), "registry must be persisted at {path:?}");
        assert_eq!(
            record_status(&registered(repo.path(), "reg1")),
            WorktreeRecordStatus::Present
        );

        let registry = load_registry(repo.path());
        assert_eq!(registry.schema_version, REGISTRY_SCHEMA_VERSION);
        assert_eq!(registry.worktrees, vec![record.clone()]);
        assert_eq!(list_registered(repo.path()), vec![record]);
        assert_eq!(
            WorktreeRegistry::default().schema_version,
            REGISTRY_SCHEMA_VERSION
        );
        assert!(WorktreeRegistry::default().worktrees.is_empty());
    }

    #[test]
    fn re_registering_updates_in_place_and_keeps_creation_time() {
        let repo = init_repo();
        let worktrees = tempfile::tempdir().expect("worktree parent");
        let info =
            create_worktree_in(repo.path(), worktrees.path(), "again").expect("create worktree");

        let first = register_worktree(repo.path(), &info, &info.base_branch, Some("old"), 1_000)
            .expect("first registration");
        let second = register_worktree(repo.path(), &info, &info.base_branch, Some("new"), 2_000)
            .expect("second registration");

        assert_eq!(second.short_id, "again");
        assert_eq!(second.title.as_deref(), Some("new"));
        assert_eq!(
            second.created_ms, first.created_ms,
            "re-registration must keep the original creation time"
        );

        let registry = load_registry(repo.path());
        assert_eq!(
            registry.worktrees.len(),
            1,
            "re-registration must not append a duplicate: {:?}",
            registry.worktrees
        );
        assert_eq!(registry.worktrees[0], second);
    }

    #[test]
    fn prune_missing_drops_worktrees_deleted_from_disk() {
        let repo = init_repo();
        let worktrees = tempfile::tempdir().expect("worktree parent");
        let keep =
            create_worktree_in(repo.path(), worktrees.path(), "keep").expect("worktree keep");
        let gone =
            create_worktree_in(repo.path(), worktrees.path(), "gone").expect("worktree gone");
        register_worktree(repo.path(), &keep, &keep.base_branch, None, 10).expect("register keep");
        register_worktree(repo.path(), &gone, &gone.base_branch, None, 20).expect("register gone");

        remove_worktree(repo.path(), &gone.path, &gone.branch, true).expect("remove worktree");
        assert_eq!(
            record_status(&registered(repo.path(), "gone")),
            WorktreeRecordStatus::Missing
        );
        assert_eq!(
            record_status(&registered(repo.path(), "keep")),
            WorktreeRecordStatus::Present
        );

        assert_eq!(prune_missing(repo.path()).expect("prune"), 1);
        assert_eq!(list_registered(repo.path()).len(), 1);
        assert_eq!(registered(repo.path(), "keep").short_id, "keep");
        assert_eq!(prune_missing(repo.path()).expect("second prune"), 0);
    }

    #[test]
    fn corrupt_registry_loads_as_empty_instead_of_panicking() {
        let repo = init_repo();
        let path = registry_path(repo.path());
        std::fs::create_dir_all(path.parent().expect("registry parent")).expect("create .quench");

        std::fs::write(&path, "{ this is not json").expect("write garbage");
        assert_eq!(load_registry(repo.path()), WorktreeRegistry::default());
        assert!(load_registry(repo.path()).worktrees.is_empty());

        // A file written by another schema version is ignored rather than half-understood.
        let future = format!(
            "{{\"schema_version\": {}, \"worktrees\": []}}",
            REGISTRY_SCHEMA_VERSION + 1
        );
        std::fs::write(&path, future).expect("write future schema");
        let registry = load_registry(repo.path());
        assert_eq!(registry.schema_version, REGISTRY_SCHEMA_VERSION);
        assert!(registry.worktrees.is_empty());

        // Structurally valid JSON that lacks the registry fields.
        std::fs::write(&path, "{}").expect("write empty object");
        assert!(load_registry(repo.path()).worktrees.is_empty());

        // A missing file is not an error either.
        std::fs::remove_file(&path).expect("remove registry");
        assert!(load_registry(repo.path()).worktrees.is_empty());
    }

    #[test]
    fn save_registry_replaces_atomically_and_leaves_no_temp_file() {
        let repo = init_repo();
        let registry = WorktreeRegistry {
            schema_version: REGISTRY_SCHEMA_VERSION,
            worktrees: vec![WorktreeRecord {
                short_id: "one".to_string(),
                branch: "quench/one".to_string(),
                path: repo.path().join("one"),
                base_branch: "main".to_string(),
                created_ms: 42,
                title: None,
            }],
        };

        save_registry(repo.path(), &registry).expect("save registry");
        let path = registry_path(repo.path());
        assert!(path.is_file());
        let temporary = path.with_file_name(format!("{REGISTRY_FILE}.tmp"));
        assert!(
            !temporary.exists(),
            "`{}` must not survive an atomic replace",
            temporary.display()
        );

        let raw = std::fs::read_to_string(&path).expect("read registry");
        assert!(
            raw.contains('\n') && raw.contains("  "),
            "registry must be pretty printed: {raw}"
        );
        assert_eq!(load_registry(repo.path()), registry);

        // A second save replaces the existing target instead of failing on it.
        save_registry(repo.path(), &WorktreeRegistry::default()).expect("overwrite registry");
        assert!(load_registry(repo.path()).worktrees.is_empty());
        assert!(!temporary.exists());
    }

    #[test]
    fn list_registered_returns_newest_first() {
        let repo = init_repo();
        let worktrees = tempfile::tempdir().expect("worktree parent");
        let plan = [("oldest", 1_000_u64), ("newest", 3_000), ("middle", 2_000)];
        for (short_id, created_ms) in plan {
            let info = create_worktree_in(repo.path(), worktrees.path(), short_id)
                .expect("create worktree");
            register_worktree(repo.path(), &info, &info.base_branch, None, created_ms)
                .expect("register worktree");
        }

        let ids: Vec<String> = list_registered(repo.path())
            .into_iter()
            .map(|record| record.short_id)
            .collect();
        assert_eq!(ids, vec!["newest", "middle", "oldest"]);
    }

    #[test]
    fn unregister_reports_whether_a_record_was_removed() {
        let repo = init_repo();
        let worktrees = tempfile::tempdir().expect("worktree parent");
        let info =
            create_worktree_in(repo.path(), worktrees.path(), "drop").expect("create worktree");
        register_worktree(repo.path(), &info, &info.base_branch, None, 7).expect("register");

        assert!(
            !unregister_worktree(repo.path(), "missing-id").expect("unknown id"),
            "an unknown short id must report false"
        );
        assert_eq!(
            load_registry(repo.path()).worktrees.len(),
            1,
            "an unknown short id must not touch the registry"
        );

        assert!(
            unregister_worktree(repo.path(), "drop").expect("known id"),
            "a known short id must report true"
        );
        assert!(load_registry(repo.path()).worktrees.is_empty());
        assert!(
            !unregister_worktree(repo.path(), "drop").expect("already removed"),
            "a second removal must report false"
        );
    }

    #[test]
    fn bookkeeping_records_never_mark_a_repository_dirty() {
        let repo = init_repo();
        assert_eq!(
            has_uncommitted_changes(repo.path()).expect("clean repo"),
            None,
            "a freshly initialised repository is clean"
        );

        let worktrees = tempfile::tempdir().expect("worktree parent");
        let info =
            create_worktree_in(repo.path(), worktrees.path(), "bookkeeping").expect("create");
        register_worktree(repo.path(), &info, &info.base_branch, None, 1).expect("register");
        let plans = repo.path().join(REGISTRY_SUBDIR).join("plans");
        std::fs::create_dir_all(&plans).expect("plans dir");
        std::fs::write(plans.join("p.md"), "# plan\n").expect("plan");
        assert!(
            registry_path(repo.path()).exists(),
            "the registry really is inside the bookkeeping directory"
        );

        assert_eq!(
            has_uncommitted_changes(repo.path()).expect("bookkeeping only"),
            None,
            "the registry and legacy bookkeeping must not count as uncommitted work"
        );
        let summary = worktree_diff_summary(repo.path(), &info.base_branch).expect("summary");
        assert!(
            summary
                .files
                .iter()
                .all(|file| !file.path.starts_with(REGISTRY_SUBDIR)),
            "bookkeeping files are never listed as changed: {:?}",
            summary.files
        );

        std::fs::write(repo.path().join("README.md"), "# edited\n").expect("real change");
        let dirty = has_uncommitted_changes(repo.path()).expect("dirty repo");
        assert!(
            dirty
                .as_deref()
                .is_some_and(|status| status.contains("README.md")),
            "real changes are still reported: {dirty:?}"
        );
    }

    #[test]
    fn workspace_git_status_diff_and_revert_work_in_ordinary_repo() {
        let repo = init_repo();
        std::fs::write(repo.path().join("README.md"), "# changed\nsecond\n").expect("edit");
        std::fs::write(repo.path().join("notes.txt"), "brand new\n").expect("new file");

        let status = workspace_git_status(repo.path()).expect("status");
        assert!(status.files.iter().any(|f| f.path == "README.md"));
        assert!(
            status
                .files
                .iter()
                .any(|f| f.path == "notes.txt" && f.status == "?")
        );

        let diff = workspace_file_diff(repo.path(), "README.md").expect("diff");
        assert!(diff.contains("+# changed"));

        let new_diff = workspace_file_diff(repo.path(), "notes.txt").expect("untracked diff");
        assert!(new_diff.contains("+brand new"));

        assert!(
            workspace_file_diff(repo.path(), "../outside.txt").is_err(),
            "escape path must be refused"
        );

        revert_workspace_file(repo.path(), "README.md").expect("revert tracked");
        revert_workspace_file(repo.path(), "notes.txt").expect("revert untracked");
        assert!(!repo.path().join("notes.txt").exists());
        let after = workspace_git_status(repo.path()).expect("clean status");
        assert!(after.files.is_empty(), "after revert: {:?}", after.files);
    }
}
