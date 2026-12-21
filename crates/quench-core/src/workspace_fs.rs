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

/// Opens an interactive system terminal rooted at `rel_path` (or its parent directory if it is a
/// file) inside `workspace_dir`.
pub fn open_in_terminal(workspace_dir: &Path, rel_path: Option<&str>) -> Result<(), CoreError> {
    let root = WorkspaceRoot::new(workspace_dir)?;
    let target_rel = rel_path.filter(|s| !s.trim().is_empty()).unwrap_or(".");
    let resolved = root.resolve_existing(Path::new(target_rel))?;
    let dir = if resolved.is_file() {
        resolved.parent().unwrap_or(workspace_dir)
    } else {
        resolved.as_path()
    };

    #[cfg(target_os = "windows")]
    {
        // Prefer Windows Terminal when installed; otherwise fall back to PowerShell in a new console.
        if std::process::Command::new("wt.exe")
            .arg("-d")
            .arg(dir)
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
        let escaped = dir.display().to_string().replace('\'', "''");
        std::process::Command::new("cmd.exe")
            .args([
                "/C",
                "start",
                "",
                "powershell.exe",
                "-NoExit",
                "-Command",
                &format!("Set-Location -LiteralPath '{escaped}'"),
            ])
            .spawn()
            .map_err(|e| CoreError::Session(format!("failed to launch terminal: {e}")))?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .args(["-a", "Terminal"])
            .arg(dir)
            .spawn()
            .map_err(|e| CoreError::Session(format!("failed to launch Terminal: {e}")))?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let candidates: &[(&str, &[&str])] = &[
            ("x-terminal-emulator", &["--working-directory"]),
            ("gnome-terminal", &["--working-directory"]),
            ("konsole", &["--workdir"]),
            ("alacritty", &["--working-directory"]),
            ("kitty", &["--directory"]),
            ("wezterm", &["start", "--cwd"]),
            ("xfce4-terminal", &["--working-directory"]),
        ];
        for (bin, args) in candidates {
            let mut cmd = std::process::Command::new(bin);
            cmd.args(*args).arg(dir);
            if cmd.spawn().is_ok() {
                return Ok(());
            }
        }
        Err(CoreError::Session(
            "failed to locate a supported terminal emulator".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_in_terminal_rejects_path_escape() {
        let dir = tempfile::tempdir().expect("tempdir");
        let err = open_in_terminal(dir.path(), Some("../outside"));
        assert!(err.is_err(), "sandbox must reject path traversal");
    }
}
