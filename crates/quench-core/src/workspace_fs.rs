//! Core facade for sandboxed workspace file-manager operations.
//!
//! Keeps `quench-ui` free of direct `quench-tools` imports while exposing safe
//! file/folder creation, renaming, deletion, and OS-explorer reveal helpers.

use std::path::Path;

use quench_tools::{
    WorkspaceRoot, create_workspace_entry, delete_workspace_entry, rename_workspace_entry,
};

use crate::error::CoreError;

/// Creates a new empty file or directory inside `workspace_dir`.
pub fn create_entry(
    workspace_dir: &Path,
    rel_path: &str,
    is_dir: bool,
) -> Result<String, CoreError> {
    let root = WorkspaceRoot::new(workspace_dir)?;
    Ok(create_workspace_entry(&root, rel_path, is_dir)?)
}

/// Renames or moves an existing file or directory inside `workspace_dir`.
pub fn rename_entry(workspace_dir: &Path, from: &str, to: &str) -> Result<String, CoreError> {
    let root = WorkspaceRoot::new(workspace_dir)?;
    Ok(rename_workspace_entry(&root, from, to)?)
}

/// Deletes an existing file or directory inside `workspace_dir` (refusing root & `.git`).
pub fn delete_entry(workspace_dir: &Path, rel_path: &str) -> Result<String, CoreError> {
    let root = WorkspaceRoot::new(workspace_dir)?;
    Ok(delete_workspace_entry(&root, rel_path)?)
}

/// Opens the system file manager revealing `rel_path` inside `workspace_dir`.
pub fn reveal_in_file_manager(workspace_dir: &Path, rel_path: &str) -> Result<(), CoreError> {
    let root = WorkspaceRoot::new(workspace_dir)?;
    let resolved = root.resolve_existing(Path::new(rel_path))?;

    #[cfg(target_os = "windows")]
    {
        let mut cmd = std::process::Command::new("explorer.exe");
        if resolved.is_file() {
            cmd.arg(format!("/select,{}", resolved.display()));
        } else {
            cmd.arg(&resolved);
        }
        cmd.spawn()
            .map_err(|e| CoreError::Session(format!("failed to launch explorer.exe: {e}")))?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("open");
        if resolved.is_file() {
            cmd.arg("-R");
        }
        cmd.arg(&resolved);
        cmd.spawn()
            .map_err(|e| CoreError::Session(format!("failed to launch Finder: {e}")))?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = if resolved.is_file() {
            resolved.parent().unwrap_or(workspace_dir)
        } else {
            resolved.as_path()
        };
        std::process::Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map_err(|e| CoreError::Session(format!("failed to launch xdg-open: {e}")))?;
        Ok(())
    }
}
