//! UI-agnostic file-name search behind the command palette's `@` file picker.
//!
//! The palette needs fuzzy file-name hits for the *current workspace* without
//! blocking the GPUI render thread, so the walk here is deliberately bounded:
//! at most [`FILE_SEARCH_MAX_DEPTH`] directory levels and at most
//! [`FILE_SEARCH_MAX_NODES`] visited entries. A pathological tree therefore
//! costs a predictable amount of work instead of hanging the UI.
//!
//! VCS/build directories that never contain user files (see
//! [`FILE_SEARCH_SKIP_DIRS`]) are pruned, unreadable directories are ignored,
//! and only regular files are reported — never directories.

use std::path::{Path, PathBuf};

use tracing::debug;

use crate::error::CoreError;

/// Deepest directory level relative to the root that is walked.
pub const FILE_SEARCH_MAX_DEPTH: usize = 6;

/// Maximum number of filesystem entries visited during one search.
pub const FILE_SEARCH_MAX_NODES: usize = 5_000;

/// Default cap on the number of hits returned when `limit` is zero or larger.
pub const FILE_SEARCH_MAX_HITS: usize = 200;

/// Directory names never descended into during a file search.
pub const FILE_SEARCH_SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".quench",
    ".quench-worktrees",
];

/// One file-name match produced by [`find_files`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHit {
    /// Workspace-relative path with forward slashes.
    pub rel_path: String,
    /// Relevance score, higher first: `SCORE_TIER_STEP * tier + length_bonus`.
    pub score: u32,
}

/// Score distance between two adjacent match tiers.
///
/// Every tier is worth more than the largest possible length bonus, so the tier
/// order is total and the raw score stays a faithful ranking key.
const SCORE_TIER_STEP: u32 = 100;

/// Largest bonus a short relative path can earn; strictly below [`SCORE_TIER_STEP`].
const SCORE_LENGTH_BONUS_CAP: u32 = SCORE_TIER_STEP - 1;

/// Searches `root` for files whose name matches `query`.
///
/// Matching is case-insensitive and tiered: an exact basename match scores
/// highest, then a basename prefix, then a basename subsequence, then a full
/// relative-path prefix and finally a full relative-path subsequence. Ties are
/// broken by path length (shorter first) and then alphabetically, so results are
/// stable across runs.
///
/// The walk stops after [`FILE_SEARCH_MAX_NODES`] entries or
/// [`FILE_SEARCH_MAX_DEPTH`] levels of nesting. `limit` is clamped to
/// `1..=`[`FILE_SEARCH_MAX_HITS`]; a `limit` of `0` yields no hits.
///
/// Returns [`CoreError::Config`] when `root` is missing or not a directory, so a
/// caller can distinguish "no matches" (an empty vector) from "bad workspace".
pub fn find_files(root: &Path, query: &str, limit: usize) -> Result<Vec<FileHit>, CoreError> {
    if !root.is_dir() {
        return Err(CoreError::Config(format!(
            "file search root `{}` is not a directory",
            root.display()
        )));
    }
    if limit == 0 {
        return Ok(Vec::new());
    }
    let limit = limit.min(FILE_SEARCH_MAX_HITS);
    let needle = query.trim().to_ascii_lowercase();

    let mut hits: Vec<FileHit> = Vec::new();
    let mut visited = 0usize;
    // Depth-first walk with an explicit stack so deep trees cannot overflow it.
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];

    while let Some((dir, depth)) = stack.pop() {
        if visited >= FILE_SEARCH_MAX_NODES {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            debug!(dir = %dir.display(), "file search skipped an unreadable directory");
            continue;
        };
        for entry in entries {
            if visited >= FILE_SEARCH_MAX_NODES {
                break;
            }
            let Ok(entry) = entry else {
                continue;
            };
            visited += 1;
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            // Symlinks are not followed: they could escape the workspace or loop.
            if file_type.is_dir() {
                if depth + 1 < FILE_SEARCH_MAX_DEPTH && !is_skipped_dir(&entry.file_name()) {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let Some(rel) = relative_forward_slashed(root, &path) else {
                continue;
            };
            if let Some(score) = score_file(&rel, &needle) {
                hits.push(FileHit {
                    rel_path: rel,
                    score,
                });
            }
        }
    }

    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.rel_path.len().cmp(&b.rel_path.len()))
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });
    hits.truncate(limit);
    Ok(hits)
}

/// Returns `true` when `name` is one of [`FILE_SEARCH_SKIP_DIRS`].
fn is_skipped_dir(name: &std::ffi::OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    FILE_SEARCH_SKIP_DIRS
        .iter()
        .any(|skipped| name.eq_ignore_ascii_case(skipped))
}

/// Renders `path` relative to `root` with `/` separators, or `None` if it is not inside it.
fn relative_forward_slashed(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    let rendered = relative.to_string_lossy().replace('\\', "/");
    if rendered.is_empty() || rendered == "." {
        None
    } else {
        Some(rendered)
    }
}

/// Scores one relative path against an already-lowercased needle.
///
/// The returned score is `SCORE_TIER_STEP * tier + length_bonus`, where the bonus
/// rewards shorter paths without ever reaching the next tier. Ranking therefore
/// follows the tier order exactly as documented on [`find_files`].
///
/// Returns `None` when neither the basename nor the full path matches.
fn score_file(rel_path: &str, needle: &str) -> Option<u32> {
    let lower = rel_path.to_ascii_lowercase();
    let basename = lower.rsplit('/').next().unwrap_or(&lower);
    // Tier ids: 1 = path subsequence, 5 = exact basename; 0 = empty query.
    let tier = if needle.is_empty() {
        0
    } else if basename == needle {
        5
    } else if basename.starts_with(needle) {
        4
    } else if is_subsequence(needle, basename) {
        3
    } else if lower.starts_with(needle) {
        2
    } else if is_subsequence(needle, &lower) {
        1
    } else {
        return None;
    };

    // Shorter paths win ties; the bonus stays below `SCORE_TIER_STEP`.
    let length_bonus = SCORE_LENGTH_BONUS_CAP.saturating_sub((rel_path.chars().count() / 8) as u32);
    Some(tier * SCORE_TIER_STEP + length_bonus)
}

/// Returns `true` when every char of `needle` appears in `haystack` in order.
fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut haystack = haystack.chars();
    needle
        .chars()
        .all(|wanted| haystack.any(|candidate| candidate == wanted))
}

/// Convenience for callers that only need the paths.
///
/// Keeps the palette protocol (which ships `Vec<String>`) independent of the
/// scoring shape.
pub fn find_file_paths(root: &Path, query: &str, limit: usize) -> Result<Vec<String>, CoreError> {
    Ok(find_files(root, query, limit)?
        .into_iter()
        .map(|hit| hit.rel_path)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_file(root: &Path, rel: &str, body: &str) {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(&path, body).expect("write fixture");
    }

    #[test]
    fn a_basename_match_outranks_a_path_only_match() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("mkdir ws");
        // `store/ledger/notes.rs` matches only through its directory; `ledger.rs`
        // matches its basename, so it must rank first.
        write_file(&root, "store/ledger/notes.rs", "notes");
        write_file(&root, "ledger.rs", "code");

        let hits = find_files(&root, "ledger", 10).expect("search");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].rel_path, "ledger.rs");
        assert_eq!(hits[1].rel_path, "store/ledger/notes.rs");
        assert!(
            hits[0].score > hits[1].score,
            "ledger.rs scored {} vs store/ledger/notes.rs {}",
            hits[0].score,
            hits[1].score
        );
    }

    #[test]
    fn exact_and_prefix_basename_matches_rank_above_subsequences() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("mkdir ws");
        write_file(&root, "src/lib_settings.rs", "subsequence");
        write_file(&root, "src/lib_shared.rs", "prefix");
        write_file(&root, "lib", "exact");

        let hits = find_files(&root, "lib", 10).expect("search");
        assert_eq!(
            hits.iter()
                .map(|hit| hit.rel_path.as_str())
                .collect::<Vec<_>>(),
            vec!["lib", "src/lib_shared.rs", "src/lib_settings.rs"]
        );
        assert_eq!(hits[0].score.max(hits[1].score), hits[0].score);
    }

    #[test]
    fn hidden_and_build_directories_are_skipped() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("mkdir ws");
        write_file(&root, "kept.txt", "x");
        write_file(&root, ".git/config", "x");
        write_file(&root, "node_modules/pkg/index.js", "x");
        write_file(&root, "target/debug/app.exe", "x");
        write_file(&root, ".quench/sessions/a.jsonl", "x");
        write_file(&root, ".quench-worktrees/one/b.rs", "x");

        let hits = find_files(&root, "", 50).expect("search");
        assert_eq!(
            hits.iter()
                .map(|hit| hit.rel_path.as_str())
                .collect::<Vec<_>>(),
            vec!["kept.txt"]
        );
        // And they cannot be found by name either.
        assert!(find_files(&root, "config", 50).expect("search").is_empty());
        assert!(find_files(&root, "index", 50).expect("search").is_empty());
    }

    #[test]
    fn the_limit_is_respected_and_results_are_deterministic() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("mkdir ws");
        for index in 0..8 {
            write_file(&root, &format!("mod_{index}.rs"), "x");
        }

        let all = find_files(&root, "mod_", 50).expect("search");
        assert_eq!(all.len(), 8);

        let capped = find_files(&root, "mod_", 3).expect("search");
        assert_eq!(capped.len(), 3);
        assert_eq!(capped, all[..3].to_vec());

        assert!(find_files(&root, "mod_", 0).expect("search").is_empty());
    }

    #[test]
    fn a_query_matching_nothing_returns_no_hits() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("mkdir ws");
        write_file(&root, "src/main.rs", "fn main() {}");

        assert!(
            find_files(&root, "zzzz-does-not-exist", 20)
                .expect("search")
                .is_empty()
        );
        assert!(find_files(&root, "xyz", 20).expect("search").is_empty());
    }

    #[test]
    fn nested_files_are_discovered_with_forward_slashes() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("mkdir ws");
        write_file(&root, "a/b/c/d/deep_widget.rs", "x");

        let hits = find_files(&root, "deep_widget", 10).expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rel_path, "a/b/c/d/deep_widget.rs");
        assert!(!hits[0].rel_path.contains('\\'));
    }

    #[test]
    fn directories_are_never_reported() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(root.join("widgets")).expect("mkdir widgets");

        let hits = find_files(&root, "widgets", 10).expect("search");
        assert!(hits.is_empty(), "got {hits:?}");
    }

    #[test]
    fn a_missing_root_is_an_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = dir.path().join("nope");
        let outcome = find_files(&missing, "anything", 10);
        assert!(
            matches!(outcome, Err(CoreError::Config(_))),
            "expected a Config error, got {outcome:?}"
        );
        // A file is not a usable root either.
        let file = dir.path().join("regular.txt");
        std::fs::write(&file, "x").expect("write file");
        assert!(matches!(
            find_files(&file, "x", 10),
            Err(CoreError::Config(_))
        ));
    }

    #[test]
    fn walk_depth_is_bounded() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("mkdir ws");
        // Depth 2 is inside the budget, depth 12 is not.
        write_file(&root, "a/b/shallow.rs", "x");
        write_file(&root, "a/b/c/d/e/f/g/h/i/j/k/deep.rs", "x");

        assert_eq!(
            find_files(&root, "shallow", 10)
                .expect("search")
                .iter()
                .map(|hit| hit.rel_path.as_str())
                .collect::<Vec<_>>(),
            vec!["a/b/shallow.rs"]
        );
        assert!(find_files(&root, "deep", 10).expect("search").is_empty());
    }

    #[test]
    fn file_paths_are_a_projection_of_the_scored_hits() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("mkdir ws");
        write_file(&root, "src/main.rs", "x");

        assert_eq!(
            find_file_paths(&root, "main", 10).expect("search"),
            vec!["src/main.rs".to_string()]
        );
    }
}
