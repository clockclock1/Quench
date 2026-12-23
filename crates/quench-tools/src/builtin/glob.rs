//! `glob` — glob-pattern file discovery inside the workspace sandbox.

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{optional_str, optional_u64, required_str};
use crate::error::ToolError;
use crate::tool::{Tool, ToolContext, ToolOutput, ToolPreparation, ToolSpec};

/// Default number of reported paths.
const DEFAULT_LIMIT: u64 = 200;
/// Hard ceiling for `limit`, independent of what the model asks for.
const MAX_LIMIT: usize = 1_000;
/// Directory names that are never walked: VCS internals and heavy build output.
const SKIP_DIRS: [&str; 6] = [".git", "node_modules", "target", "dist", "build", ".venv"];

/// Discovers workspace files by glob pattern.
///
/// Supported syntax: `**` matches any number of path segments, `*` and `?` match inside one
/// segment. Character classes are not supported, which keeps the matcher dependency-free and
/// deterministic across platforms.
pub struct GlobTool;

#[async_trait]
impl Tool for GlobTool {
    fn parallel_read(&self) -> bool {
        true
    }
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "glob".to_string(),
            description: "List workspace files matching a glob pattern. `**` spans any number of \
                          directories, `*` and `?` match within one path segment; a pattern \
                          without `/` is matched against file names at any depth. Respects \
                          .gitignore and skips .git/target/node_modules."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "pattern": {
                        "type": "string",
                        "description": "Glob pattern such as `**/*.rs`, `src/**/mod.rs` or `*.toml`"
                    },
                    "path": {
                        "type": "string",
                        "description": "Workspace-relative directory to search under (default \".\")"
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum number of paths to report (default 200, max 1000)"
                    }
                },
                "required": ["pattern"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        _input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let ctx = ctx.clone();
        tokio::task::spawn_blocking(move || walk(input, &ctx))
            .await
            .map_err(|_| ToolError::Execution("Workspace scan interrupted.".into()))?
    }
}

fn walk(input: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
    let pattern = required_str(&input, "pattern")?.trim().to_string();
    if pattern.is_empty() {
        return Err(ToolError::InvalidInput(
            "`pattern` must not be empty".to_string(),
        ));
    }
    let raw_root = optional_str(&input, "path")?.unwrap_or(".");
    let limit = usize::try_from(optional_u64(&input, "limit")?.unwrap_or(DEFAULT_LIMIT))
        .unwrap_or(MAX_LIMIT)
        .clamp(1, MAX_LIMIT);

    let matcher = normalize_pattern(&pattern);
    let root = ctx.workspace.resolve_existing(raw_root)?;
    let root_display = ctx.workspace.display_path(&root);

    let walker = ignore::WalkBuilder::new(&root)
        .follow_links(false)
        .require_git(false)
        .standard_filters(true)
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            !SKIP_DIRS.contains(&name.as_str())
        })
        .build();

    let mut matches: Vec<String> = Vec::new();
    let mut truncated = false;
    let mut scanned = 0usize;

    for entry in walker {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        scanned += 1;
        let relative = ctx.workspace.display_path(entry.path());
        // Paths under `path` are matched relative to that root so `path: "src"` plus
        // `pattern: "*.rs"` behaves the way a shell `cd src && ls *.rs` would.
        let candidate = if root_display == "." {
            relative.clone()
        } else {
            relative
                .strip_prefix(&format!("{root_display}/"))
                .unwrap_or(&relative)
                .to_string()
        };
        if glob_match(&matcher, &candidate) {
            matches.push(relative);
        }
    }

    // Sort before truncating so `limit` keeps a deterministic, lexicographic prefix
    // instead of whatever the platform directory walker happened to yield first.
    matches.sort();
    if matches.len() > limit {
        truncated = true;
        matches.truncate(limit);
    }
    let under = if root_display == "." {
        String::new()
    } else {
        format!(" under {root_display}")
    };
    let mut content = if matches.is_empty() {
        format!("No files match `{pattern}`{under}.")
    } else {
        matches.join("\n")
    };
    if truncated {
        content.push_str(&format!(
            "\n[truncated: stopped after {limit} paths (scanned {scanned} files)]"
        ));
    }

    tracing::debug!(
        pattern = %pattern,
        root = %root_display,
        matches = matches.len(),
        truncated,
        "glob finished"
    );

    Ok(ToolOutput {
        content,
        is_error: false,
        metadata: Some(json!({
            "pattern": pattern,
            "root": root_display,
            "matches": matches.len(),
            "scanned": scanned,
            "truncated": truncated,
        })),
    })
}

/// Normalises a user pattern: forward slashes, no leading `./`, and a `**/` prefix for
/// patterns that only name a file.
fn normalize_pattern(pattern: &str) -> String {
    let mut cleaned = pattern.replace('\\', "/");
    while let Some(stripped) = cleaned.strip_prefix("./") {
        cleaned = stripped.to_string();
    }
    let cleaned = cleaned.trim_start_matches('/').to_string();
    if cleaned.contains('/') {
        cleaned
    } else {
        format!("**/{cleaned}")
    }
}

/// Matches a `/`-separated relative path against a normalised glob pattern.
pub(crate) fn glob_match(pattern: &str, path: &str) -> bool {
    let patterns: Vec<&str> = pattern.split('/').filter(|part| !part.is_empty()).collect();
    let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    match_segments(&patterns, &segments)
}

fn match_segments(patterns: &[&str], segments: &[&str]) -> bool {
    let Some((head, tail)) = patterns.split_first() else {
        return segments.is_empty();
    };
    if *head == "**" {
        // `**` consumes zero or more segments.
        return (0..=segments.len()).any(|skip| match_segments(tail, &segments[skip..]));
    }
    match segments.split_first() {
        Some((segment, rest)) if match_segment(head, segment) => match_segments(tail, rest),
        _ => false,
    }
}

fn match_segment(pattern: &str, segment: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let segment: Vec<char> = segment.chars().collect();
    let (mut pi, mut si) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;

    while si < segment.len() {
        if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == segment[si]) {
            pi += 1;
            si += 1;
        } else if pi < pattern.len() && pattern[pi] == '*' {
            star = Some((pi, si));
            pi += 1;
        } else if let Some((star_pi, star_si)) = star {
            pi = star_pi + 1;
            si = star_si + 1;
            star = Some((star_pi, star_si + 1));
        } else {
            return false;
        }
    }
    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }
    pi == pattern.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::WorkspaceRoot;
    use tokio_util::sync::CancellationToken;

    fn context(root: &std::path::Path) -> ToolContext {
        ToolContext {
            call_id: "call-glob".to_string(),
            workspace: WorkspaceRoot::new(root).unwrap(),
            cancel: CancellationToken::new(),
            output_tx: None,
        }
    }

    async fn run(root: &std::path::Path, input: Value) -> ToolOutput {
        let ctx = context(root);
        let tool = GlobTool;
        let prepared = tool.prepare(&input, &ctx).await.unwrap();
        tool.execute(input, prepared, &ctx).await.unwrap()
    }

    /// Creates a small tree: root files plus nested `src/` and an ignored `target/`.
    fn sample_tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src/nested")).unwrap();
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        std::fs::write(root.join("Cargo.toml"), "").unwrap();
        std::fs::write(root.join("README.md"), "").unwrap();
        std::fs::write(root.join("src/lib.rs"), "").unwrap();
        std::fs::write(root.join("src/main.rs"), "").unwrap();
        std::fs::write(root.join("src/nested/mod.rs"), "").unwrap();
        std::fs::write(root.join("target/debug/quench.exe"), "").unwrap();
        dir
    }

    #[test]
    fn glob_match_handles_double_star_wildcards_and_question_marks() {
        assert!(glob_match("**/*.rs", "src/lib.rs"));
        assert!(glob_match("**/*.rs", "lib.rs"));
        assert!(glob_match("**/*.rs", "a/b/c/d.rs"));
        assert!(!glob_match("**/*.rs", "src/lib.toml"));
        assert!(glob_match("src/*.rs", "src/lib.rs"));
        assert!(!glob_match("src/*.rs", "src/nested/mod.rs"));
        assert!(glob_match("src/**/mod.rs", "src/mod.rs"));
        assert!(glob_match("src/**/mod.rs", "src/a/b/mod.rs"));
        assert!(glob_match("*.toml", "Cargo.toml"));
        assert!(glob_match("main.??", "main.rs"));
        assert!(!glob_match("main.???", "main.rs"));
        assert!(glob_match("**", "anything/at/all.txt"));
        assert!(!glob_match("src", "src/lib.rs"));
    }

    #[test]
    fn normalize_pattern_prefixes_bare_names_and_strips_dot_slashes() {
        assert_eq!(normalize_pattern("*.rs"), "**/*.rs");
        assert_eq!(normalize_pattern("./src/**/*.rs"), "src/**/*.rs");
        assert_eq!(normalize_pattern("src\\*.rs"), "src/*.rs");
        assert_eq!(normalize_pattern("/Cargo.toml"), "**/Cargo.toml");
    }

    #[tokio::test]
    async fn glob_finds_nested_files_and_skips_build_and_vcs_dirs() {
        let dir = sample_tree();
        let output = run(dir.path(), json!({ "pattern": "**/*.rs" })).await;
        assert!(!output.is_error);
        let mut listed: Vec<&str> = output.content.lines().collect();
        listed.sort_unstable();
        assert_eq!(
            listed,
            vec!["src/lib.rs", "src/main.rs", "src/nested/mod.rs"]
        );
        assert!(!output.content.contains("target"));
    }

    #[tokio::test]
    async fn glob_scopes_to_a_subdirectory_and_reports_truncation() {
        let dir = sample_tree();
        // A bare pattern applies at any depth (documented as `**/<pattern>`), so scoping it to
        // `src` still reaches `src/nested/mod.rs`.
        let scoped = run(dir.path(), json!({ "pattern": "*.rs", "path": "src" })).await;
        let mut listed: Vec<&str> = scoped.content.lines().collect();
        listed.sort_unstable();
        assert_eq!(
            listed,
            vec!["src/lib.rs", "src/main.rs", "src/nested/mod.rs"]
        );

        // Scoping also proves files outside the subdirectory are never considered: the root
        // `Cargo.toml` would match the same pattern without `path`.
        let outside = run(dir.path(), json!({ "pattern": "*.toml", "path": "src" })).await;
        assert!(outside.content.starts_with("No files match"));

        let capped = run(dir.path(), json!({ "pattern": "**/*.rs", "limit": 1 })).await;
        assert_eq!(capped.content.lines().next().unwrap(), "src/lib.rs");
        assert!(capped.content.contains("[truncated:"));
    }

    #[tokio::test]
    async fn truncation_keeps_the_lexicographic_prefix() {
        let dir = sample_tree();
        // Two matches share the same directory; only the sort order decides which survives.
        let capped = run(dir.path(), json!({ "pattern": "src/*.rs", "limit": 1 })).await;
        assert_eq!(
            capped.content.lines().next().unwrap(),
            "src/lib.rs",
            "limit must keep the sorted prefix, not the walker's first hit"
        );
        assert!(capped.content.contains("[truncated:"));
    }
    #[tokio::test]
    async fn glob_reports_the_empty_result_explicitly() {
        let dir = sample_tree();
        let output = run(dir.path(), json!({ "pattern": "**/*.py" })).await;
        assert!(!output.is_error);
        assert!(output.content.starts_with("No files match"));
    }

    #[tokio::test]
    async fn glob_rejects_an_empty_pattern_and_escapes_the_sandbox() {
        let dir = sample_tree();
        let ctx = context(dir.path());
        let tool = GlobTool;
        let empty = json!({ "pattern": "   " });
        let prepared = tool.prepare(&empty, &ctx).await.unwrap();
        assert!(matches!(
            tool.execute(empty, prepared, &ctx).await,
            Err(ToolError::InvalidInput(_))
        ));

        let escape = json!({ "pattern": "**/*.rs", "path": "../outside" });
        let prepared = tool.prepare(&escape, &ctx).await.unwrap();
        assert!(matches!(
            tool.execute(escape, prepared, &ctx).await,
            Err(ToolError::PathEscape { .. }) | Err(ToolError::Io { .. })
        ));
    }

    #[test]
    fn spec_documents_every_accepted_argument() {
        let spec = GlobTool.spec();
        assert_eq!(spec.name, "glob");
        let properties = spec.parameters_schema["properties"].as_object().unwrap();
        for key in ["pattern", "path", "limit"] {
            assert!(
                properties.contains_key(key),
                "missing `{key}` in glob schema"
            );
        }
        assert_eq!(spec.parameters_schema["required"], json!(["pattern"]));
    }
}
