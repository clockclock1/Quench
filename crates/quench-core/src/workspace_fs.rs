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

/// Opens `rel_path` inside `workspace_dir` using the operating system's default application.
pub fn open_with_default_app(workspace_dir: &Path, rel_path: &str) -> Result<(), CoreError> {
    let root = WorkspaceRoot::new(workspace_dir)?;
    let resolved = root.resolve_existing(Path::new(rel_path))?;

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = std::process::Command::new("cmd.exe");
        cmd.args(["/C", "start", ""])
            .arg(&resolved)
            .creation_flags(CREATE_NO_WINDOW);
        cmd.spawn().map_err(|e| {
            CoreError::Session(format!("failed to open file with default app: {e}"))
        })?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&resolved)
            .spawn()
            .map_err(|e| {
                CoreError::Session(format!("failed to open file with default app: {e}"))
            })?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(&resolved)
            .spawn()
            .map_err(|e| {
                CoreError::Session(format!("failed to open file with default app: {e}"))
            })?;
        Ok(())
    }
}

/// Prompts the user to choose another application to open `rel_path` inside `workspace_dir`.
pub fn open_with_app_picker(workspace_dir: &Path, rel_path: &str) -> Result<(), CoreError> {
    let root = WorkspaceRoot::new(workspace_dir)?;
    let resolved = root.resolve_existing(Path::new(rel_path))?;

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = std::process::Command::new("rundll32.exe");
        cmd.arg("shell32.dll,OpenAs_RunDLL")
            .arg(&resolved)
            .creation_flags(CREATE_NO_WINDOW);
        cmd.spawn()
            .map_err(|e| CoreError::Session(format!("failed to open app picker: {e}")))?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .args(["-R"])
            .arg(&resolved)
            .spawn()
            .map_err(|e| CoreError::Session(format!("failed to reveal file in Finder: {e}")))?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(&resolved)
            .spawn()
            .map_err(|e| CoreError::Session(format!("failed to launch xdg-open: {e}")))?;
        Ok(())
    }
}

/// Resolves a sandboxed workspace file to a canonical `file:///` URL so the embedded browser
/// can open local HTML/SVG artifacts directly without starting a local HTTP server.
pub fn resolve_workspace_file_url(
    workspace_dir: &Path,
    rel_path: &str,
) -> Result<String, CoreError> {
    let root = WorkspaceRoot::new(workspace_dir)?;
    let resolved = root.resolve_existing(Path::new(rel_path))?;
    let meta = std::fs::metadata(&resolved)
        .map_err(|e| CoreError::Session(format!("failed to stat preview file: {e}")))?;
    if !meta.is_file() {
        return Err(CoreError::Session(format!(
            "cannot preview non-file path: {rel_path}"
        )));
    }
    crate::browser::path_to_file_url(&resolved).ok_or_else(|| {
        CoreError::Session(format!(
            "failed to convert workspace path to file:/// URL: {rel_path}"
        ))
    })
}

/// Reads a sandboxed workspace text file up to `max_bytes` for local preview rendering.
pub fn read_workspace_text_file(
    workspace_dir: &Path,
    rel_path: &str,
    max_bytes: usize,
) -> Result<String, CoreError> {
    let root = WorkspaceRoot::new(workspace_dir)?;
    let resolved = root.resolve_existing(Path::new(rel_path))?;
    let meta = std::fs::metadata(&resolved)
        .map_err(|e| CoreError::Session(format!("failed to stat preview file: {e}")))?;
    if !meta.is_file() {
        return Err(CoreError::Session(format!(
            "cannot preview non-file path: {rel_path}"
        )));
    }
    if meta.len() > max_bytes as u64 {
        return Err(CoreError::Session(format!(
            "preview file exceeds {} byte limit: {rel_path}",
            max_bytes
        )));
    }
    let bytes = std::fs::read(&resolved)
        .map_err(|e| CoreError::Session(format!("failed to read preview file: {e}")))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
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

    #[test]
    fn external_open_and_preview_helpers_reject_path_escape() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(open_with_default_app(dir.path(), "../outside.html").is_err());
        assert!(open_with_app_picker(dir.path(), "../outside.html").is_err());
        assert!(read_workspace_text_file(dir.path(), "../outside.html", 1024).is_err());
    }

    #[test]
    fn read_workspace_text_file_reads_sandboxed_html() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("demo.html"), "<h1>hello</h1>").expect("write");
        let body = read_workspace_text_file(dir.path(), "demo.html", 1024).expect("read");
        assert_eq!(body, "<h1>hello</h1>");
        let url = resolve_workspace_file_url(dir.path(), "demo.html").expect("file url");
        assert!(url.starts_with("file:///"), "{url}");
        assert!(url.ends_with("/demo.html"), "{url}");
        assert!(resolve_workspace_file_url(dir.path(), "../outside.html").is_err());
    }
}
