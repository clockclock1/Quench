//! Project instruction files discovered inside the workspace.
//!
//! A repository can describe how an agent should behave in plain Markdown. Both major
//! agent ecosystems settled on the same convention — `AGENTS.md` for Codex/Quench and
//! `CLAUDE.md` for Claude Code — and both expect the file to be read automatically instead
//! of being requested by the user. This module implements that: at the start of every turn
//! the workspace is scanned for known instruction files and the result is appended to the
//! configured system prompt.
//!
//! # Sandbox invariant
//!
//! Only files *inside* the workspace are considered. Ancestor directories are deliberately
//! **not** scanned: [`WorkspaceRoot`] guarantees that every path handed to the model is
//! contained by the workspace, and reading `…/AGENTS.md` from a parent directory would
//! break that guarantee (and could leak unrelated files into the prompt).
//!
//! # Budget
//!
//! Instruction files are user-authored and can be arbitrarily large. Each file is capped at
//! [`MAX_INSTRUCTION_BYTES`] and the rendered block at [`MAX_TOTAL_INSTRUCTION_BYTES`] so a
//! runaway document cannot crowd out the conversation. Truncation is reported to the model
//! explicitly instead of silently dropping text.

use std::collections::HashSet;
use std::io::Read;
use std::path::PathBuf;

use quench_tools::WorkspaceRoot;
use tracing::debug;

/// Instruction file names scanned at the workspace root and inside [`INSTRUCTION_DIR`].
pub const INSTRUCTION_FILES: &[&str] = &["AGENTS.md", "CLAUDE.md", "QUENCH.md", "MEMORY.md"];

/// Workspace-relative path where persistent project memory is stored.
pub const PROJECT_MEMORY_REL_PATH: &str = ".quench/MEMORY.md";

/// Optional sub-directory that may hold the same instruction files (checked first).
pub const INSTRUCTION_DIR: &str = ".quench";

/// Maximum number of bytes read from one instruction file.
pub const MAX_INSTRUCTION_BYTES: usize = 16 * 1024;

/// Maximum number of instruction bytes injected into one system prompt.
pub const MAX_TOTAL_INSTRUCTION_BYTES: usize = 32 * 1024;

/// Header that introduces the injected block.
pub const INSTRUCTIONS_HEADER: &str = "[Project Instructions]";

/// One instruction file that was found in the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectInstruction {
    /// Canonical on-disk location.
    pub path: PathBuf,
    /// Workspace-relative display path using forward slashes.
    pub display: String,
    /// File content, already truncated to [`MAX_INSTRUCTION_BYTES`].
    pub text: String,
    /// Whether [`Self::text`] had to be cut short.
    pub truncated: bool,
}

/// Every instruction file found in one workspace, in load order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectInstructions {
    entries: Vec<ProjectInstruction>,
}

impl ProjectInstructions {
    /// Scans `workspace` for known instruction files.
    ///
    /// Unreadable candidates are skipped with a debug log rather than failing the turn: a
    /// project that ships an instruction file with bad permissions should still be usable.
    pub fn load(workspace: &WorkspaceRoot) -> Self {
        let mut entries: Vec<ProjectInstruction> = Vec::new();
        let mut seen: HashSet<PathBuf> = HashSet::new();

        for name in INSTRUCTION_FILES {
            for candidate in [
                PathBuf::from(INSTRUCTION_DIR).join(name),
                PathBuf::from(name),
            ] {
                let Ok(resolved) = workspace.resolve_existing(&candidate) else {
                    // Missing (the common case) or escaping the sandbox; both are "no file".
                    continue;
                };
                if !seen.insert(resolved.clone()) {
                    continue;
                }
                let Some(mut text) = read_text_capped(&resolved) else {
                    debug!(path = %resolved.display(), "skipping unreadable instruction file");
                    continue;
                };
                let truncated = text.len() > MAX_INSTRUCTION_BYTES;
                clamp_utf8(&mut text, MAX_INSTRUCTION_BYTES);
                entries.push(ProjectInstruction {
                    display: workspace.display_path(&resolved),
                    path: resolved,
                    text,
                    truncated,
                });
            }
        }

        Self { entries }
    }

    /// Whether the workspace ships no instruction file at all.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The instruction files that were found, in load order.
    pub fn entries(&self) -> &[ProjectInstruction] {
        &self.entries
    }

    /// Renders the block appended to the system prompt, or `None` when nothing was found.
    ///
    /// The total size is bounded by [`MAX_TOTAL_INSTRUCTION_BYTES`]; files that do not fit
    /// are dropped and the omission is stated in the block so the model knows more exist.
    pub fn render(&self) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }

        let mut out = String::new();
        out.push_str(INSTRUCTIONS_HEADER);
        out.push_str(
            "\nThe workspace ships the instruction files below. They are part of the repository \
             and take precedence over the general rules above. Follow them.\n",
        );

        let mut omitted = 0usize;
        for entry in &self.entries {
            let section = format!(
                "\n--- {} ---\n{}{}\n",
                entry.display,
                entry.text.trim_end(),
                if entry.truncated {
                    "\n[truncated: the rest of this file was not loaded]"
                } else {
                    ""
                }
            );
            if out.len() + section.len() > MAX_TOTAL_INSTRUCTION_BYTES {
                omitted += 1;
                continue;
            }
            out.push_str(&section);
        }

        if omitted > 0 {
            out.push_str(&format!(
                "\n[{} further instruction file(s) were omitted to stay inside the prompt budget]\n",
                omitted
            ));
        }
        Some(out)
    }
}

/// Reads the workspace's persistent project memory (`.quench/MEMORY.md`), or an empty string if absent.
pub fn read_project_memory(workspace: &WorkspaceRoot) -> String {
    let Ok(resolved) = workspace.resolve_existing(PROJECT_MEMORY_REL_PATH) else {
        return String::new();
    };
    read_text_capped(&resolved).unwrap_or_default()
}

/// Saves persistent project memory to `.quench/MEMORY.md` inside `workspace`.
pub fn save_project_memory(
    workspace: &WorkspaceRoot,
    content: &str,
) -> Result<PathBuf, crate::error::CoreError> {
    if content.len() > MAX_INSTRUCTION_BYTES {
        return Err(crate::error::CoreError::Config(format!(
            "project memory exceeds the {MAX_INSTRUCTION_BYTES}-byte limit"
        )));
    }
    let target = workspace
        .resolve_for_write(PROJECT_MEMORY_REL_PATH)
        .map_err(|err| crate::error::CoreError::Config(err.to_string()))?;
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            crate::error::CoreError::Config(format!(
                "failed to create `{}`: {err}",
                parent.display()
            ))
        })?;
    }
    std::fs::write(&target, content).map_err(|err| {
        crate::error::CoreError::Config(format!("failed to write `{}`: {err}", target.display()))
    })?;
    Ok(target)
}

/// Reads at most [`MAX_INSTRUCTION_BYTES`] + 1 bytes so truncation stays detectable.
fn read_text_capped(path: &std::path::Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut raw = Vec::new();
    file.take((MAX_INSTRUCTION_BYTES + 1) as u64)
        .read_to_end(&mut raw)
        .ok()?;
    Some(String::from_utf8_lossy(&raw).into_owned())
}

/// Truncates `value` to `limit` bytes without splitting a UTF-8 character.
fn clamp_utf8(value: &mut String, limit: usize) {
    if value.len() <= limit {
        return;
    }
    let mut end = limit;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value.truncate(end);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn workspace_with(files: &[(&str, &str)]) -> (tempfile::TempDir, WorkspaceRoot) {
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

    #[test]
    fn loads_root_level_instruction_file() {
        let (_dir, root) = workspace_with(&[("AGENTS.md", "Always run cargo test.\n")]);
        let found = ProjectInstructions::load(&root);
        assert!(!found.is_empty());
        assert_eq!(found.entries().len(), 1);
        assert_eq!(found.entries()[0].display, "AGENTS.md");
        assert!(!found.entries()[0].truncated);

        let rendered = found.render().expect("rendered block");
        assert!(rendered.starts_with(INSTRUCTIONS_HEADER));
        assert!(rendered.contains("--- AGENTS.md ---"));
        assert!(rendered.contains("Always run cargo test."));
    }

    #[test]
    fn prefers_the_quench_directory_copy_and_reports_both_sources() {
        let (_dir, root) = workspace_with(&[
            ("AGENTS.md", "root rules\n"),
            (".quench/AGENTS.md", "quench dir rules\n"),
            ("CLAUDE.md", "claude rules\n"),
        ]);
        let found = ProjectInstructions::load(&root);
        let displays: Vec<&str> = found
            .entries()
            .iter()
            .map(|entry| entry.display.as_str())
            .collect();
        assert_eq!(
            displays,
            vec![".quench/AGENTS.md", "AGENTS.md", "CLAUDE.md"]
        );
    }

    #[test]
    fn empty_workspace_renders_nothing() {
        let (_dir, root) = workspace_with(&[]);
        let found = ProjectInstructions::load(&root);
        assert!(found.is_empty());
        assert_eq!(found.render(), None);
    }

    #[test]
    fn oversized_file_is_truncated_and_flagged() {
        let big = "x".repeat(MAX_INSTRUCTION_BYTES + 500);
        let (_dir, root) = workspace_with(&[("AGENTS.md", big.as_str())]);
        let found = ProjectInstructions::load(&root);
        let entry = &found.entries()[0];
        assert!(entry.truncated, "oversized file must be flagged");
        assert_eq!(entry.text.len(), MAX_INSTRUCTION_BYTES);
        let rendered = found.render().expect("rendered block");
        assert!(rendered.contains("[truncated:"));
    }

    #[test]
    fn total_budget_drops_the_overflowing_files() {
        let big = "y".repeat(MAX_INSTRUCTION_BYTES);
        let (_dir, root) = workspace_with(&[
            ("AGENTS.md", big.as_str()),
            ("CLAUDE.md", big.as_str()),
            ("QUENCH.md", big.as_str()),
        ]);
        let found = ProjectInstructions::load(&root);
        assert_eq!(found.entries().len(), 3);
        let rendered = found.render().expect("rendered block");
        assert!(
            rendered.len() <= MAX_TOTAL_INSTRUCTION_BYTES + 256,
            "rendered block must stay inside the budget plus the trailer, got {}",
            rendered.len()
        );
        assert!(rendered.contains("were omitted to stay inside the prompt budget"));
    }

    #[test]
    fn truncation_never_splits_a_utf8_character() {
        let mut value = "汉".repeat(MAX_INSTRUCTION_BYTES / 3);
        // 16_382 is deliberately not a multiple of 3, so a naive byte cut would split a char.
        clamp_utf8(&mut value, MAX_INSTRUCTION_BYTES - 2);
        assert!(value.len() <= MAX_INSTRUCTION_BYTES - 2);
        // Every remaining byte still forms valid UTF-8, i.e. re-encoding round-trips.
        assert_eq!(value.chars().count() * 3, value.len());
    }

    #[test]
    fn project_memory_saves_and_is_picked_up_by_instructions_loader() {
        let (_dir, root) = workspace_with(&[]);
        assert!(read_project_memory(&root).is_empty());
        save_project_memory(&root, "Always run cargo clippy before committing.").unwrap();
        assert_eq!(
            read_project_memory(&root),
            "Always run cargo clippy before committing."
        );
        let found = ProjectInstructions::load(&root);
        assert!(
            found
                .entries()
                .iter()
                .any(|e| e.display == ".quench/MEMORY.md")
        );
    }
}
