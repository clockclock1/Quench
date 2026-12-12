//! Persisted Plan-mode artifacts.
//!
//! In Plan mode the agent's only deliverable is a plan: a concrete, ordered description of the
//! change it would make. Today that text lives only in the transcript, which means it is lost
//! when the session is deleted and awkward to act on afterwards. This module writes the plan to
//! a file inside the workspace so the next turn — or another agent, or a human — can pick it up
//! as an ordinary working document.
//!
//! Layout:
//!
//! ```text
//! <workspace>/.quench/plans/<session>-turn-<n>.md
//! ```
//!
//! Files are written through [`WorkspaceRoot::resolve_for_write`], so the sandbox guarantee
//! applies: an artifact can never land outside the workspace, even if a session id or workspace
//! path is hostile.

use std::path::{Path, PathBuf};

use quench_tools::WorkspaceRoot;

use crate::error::CoreError;

/// Workspace-relative directory that holds plan artifacts.
pub const PLANS_SUBDIR: &str = ".quench/plans";

/// File extension for plan artifacts.
pub const PLAN_EXTENSION: &str = "md";

/// Maximum number of plan bytes persisted; longer plans are truncated.
pub const MAX_PLAN_BYTES: usize = 256 * 1024;

/// Maximum number of characters kept from a session id inside a file name.
pub const MAX_NAME_SEGMENT: usize = 40;

/// One plan artifact that was written to disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanArtifact {
    /// Canonical on-disk path.
    pub path: PathBuf,
    /// Workspace-relative display path (forward slashes).
    pub display: String,
    /// Number of bytes actually written.
    pub bytes: usize,
    /// Whether the plan body had to be cut short.
    pub truncated: bool,
}

/// Builds the artifact file name for one turn.
pub fn plan_filename(session_id: &str, turn_id: u64) -> String {
    format!(
        "{}-turn-{turn_id:03}.{PLAN_EXTENSION}",
        sanitize_segment(session_id)
    )
}

/// Reduces `value` to a safe single path segment.
///
/// Only ASCII alphanumerics plus `-` and `_` survive; everything else becomes `-`. This mirrors
/// the session-id alphabet so the two naming schemes stay readable together.
pub fn sanitize_segment(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars().take(MAX_NAME_SEGMENT) {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "session".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Composes the persisted document: a short provenance header followed by the plan body.
pub fn plan_document(session_id: &str, turn_id: u64, timestamp_ms: u64, body: &str) -> String {
    format!(
        "<!-- quench plan artifact -->\n\
         # Plan — turn {turn_id}\n\
         \n\
         - session: `{session_id}`\n\
         - turn: {turn_id}\n\
         - created_at_ms: {timestamp_ms}\n\
         \n\
         {body}\n",
        body = body.trim()
    )
}

/// Writes a plan artifact into `<workspace>/.quench/plans`.
///
/// An empty body is rejected: a plan artifact with no content is noise, and the caller is
/// expected to skip persistence in that case.
pub fn save_plan(
    workspace: &WorkspaceRoot,
    session_id: &str,
    turn_id: u64,
    body: &str,
) -> Result<PlanArtifact, CoreError> {
    if body.trim().is_empty() {
        return Err(CoreError::Agent(
            "refusing to persist an empty plan artifact".to_string(),
        ));
    }

    let mut clamped = body.trim().to_string();
    let truncated = clamped.len() > MAX_PLAN_BYTES;
    if truncated {
        clamp_utf8(&mut clamped, MAX_PLAN_BYTES);
    }

    let document = plan_document(session_id, turn_id, timestamp_ms(), &clamped);
    let relative = Path::new(PLANS_SUBDIR).join(plan_filename(session_id, turn_id));
    let path = workspace.resolve_for_write(&relative)?;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            CoreError::Session(format!("cannot create {}: {error}", parent.display()))
        })?;
    }
    std::fs::write(&path, document.as_bytes())
        .map_err(|error| CoreError::Session(format!("cannot write {}: {error}", path.display())))?;

    Ok(PlanArtifact {
        display: workspace.display_path(&path),
        path,
        bytes: document.len(),
        truncated,
    })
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

/// Milliseconds since the Unix epoch; used for the artifact header.
fn timestamp_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> (tempfile::TempDir, WorkspaceRoot) {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = WorkspaceRoot::new(dir.path()).expect("root");
        (dir, root)
    }

    #[test]
    fn file_name_is_sanitized_and_zero_padded() {
        assert_eq!(plan_filename("s-mxk79axh0", 7), "s-mxk79axh0-turn-007.md");
        assert_eq!(
            plan_filename("../../etc/passwd", 1),
            "etc-passwd-turn-001.md",
            "path separators must not survive"
        );
        assert_eq!(plan_filename("", 1), "session-turn-001.md");
    }

    #[test]
    fn saves_a_plan_inside_the_workspace() {
        let (_dir, root) = workspace();
        let artifact =
            save_plan(&root, "s-test", 3, "1. Add `foo`.\n2. Run tests.\n").expect("saved");
        assert!(artifact.path.exists());
        assert_eq!(artifact.display, ".quench/plans/s-test-turn-003.md");
        assert!(!artifact.truncated);

        let written = std::fs::read_to_string(&artifact.path).expect("read back");
        assert!(written.contains("# Plan — turn 3"));
        assert!(written.contains("- session: `s-test`"));
        assert!(written.contains("1. Add `foo`."));
        assert!(written.contains("2. Run tests."));
    }

    #[test]
    fn empty_plan_is_rejected() {
        let (_dir, root) = workspace();
        let error = save_plan(&root, "s-test", 1, "   \n\t ").expect_err("must reject");
        assert!(format!("{error}").contains("empty plan artifact"));
    }

    #[test]
    fn oversized_plan_is_truncated_and_flagged() {
        let (_dir, root) = workspace();
        let body = "z".repeat(MAX_PLAN_BYTES + 1024);
        let artifact = save_plan(&root, "s-test", 2, &body).expect("saved");
        assert!(artifact.truncated);
        let written = std::fs::read_to_string(&artifact.path).expect("read back");
        assert!(written.len() < MAX_PLAN_BYTES + 512);
    }

    #[test]
    fn document_records_provenance() {
        let document = plan_document("s-abc", 12, 1_700_000_000_000, "do the thing");
        assert!(document.starts_with("<!-- quench plan artifact -->"));
        assert!(document.contains("- turn: 12"));
        assert!(document.contains("- created_at_ms: 1700000000000"));
        assert!(document.ends_with("do the thing\n"));
    }
}
