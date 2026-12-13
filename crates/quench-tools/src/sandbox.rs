//! Workspace path sandbox.
//!
//! Every filesystem access performed by a tool must be resolved through
//! [`WorkspaceRoot`] first. Canonicalisation uses [`dunce::canonicalize`] so that
//! Windows `\\?\` prefixes never cause spurious prefix mismatches while symlinks
//! are still fully resolved before the containment check.

use std::path::{Component, Path, PathBuf};

use crate::error::ToolError;

/// A canonicalised workspace directory that tool inputs are confined to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceRoot {
    root: PathBuf,
}

impl WorkspaceRoot {
    /// Canonicalise `root` and wrap it in a sandbox handle.
    pub fn new(root: impl AsRef<Path>) -> Result<Self, ToolError> {
        let root = root.as_ref();
        let canonical = dunce::canonicalize(root).map_err(|e| ToolError::io(root, e))?;
        if !canonical.is_dir() {
            return Err(ToolError::InvalidInput(format!(
                "workspace root `{}` is not a directory",
                canonical.display()
            )));
        }
        Ok(Self { root: canonical })
    }

    /// The canonical workspace root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Render `path` relative to the root, using forward slashes (stable for diffs).
    pub fn display_path(&self, path: &Path) -> String {
        let relative = path.strip_prefix(&self.root).unwrap_or(path);
        let rendered = relative.to_string_lossy().replace('\\', "/");
        if rendered.is_empty() {
            ".".to_string()
        } else {
            rendered
        }
    }

    /// Resolve an existing path, rejecting anything that escapes the workspace.
    pub fn resolve_existing(&self, path: impl AsRef<Path>) -> Result<PathBuf, ToolError> {
        let candidate = self.candidate(path.as_ref())?;
        let canonical =
            dunce::canonicalize(&candidate).map_err(|e| ToolError::io(&candidate, e))?;
        self.ensure_inside(&candidate, &canonical)?;
        Ok(canonical)
    }

    /// Resolve a path that may not exist yet (new file or new nested directory).
    ///
    /// The nearest existing ancestor is canonicalised and containment-checked, then the
    /// remaining, not-yet-existing segments are validated: they must not contain `..`,
    /// a root component or a prefix component.
    pub fn resolve_for_write(&self, path: impl AsRef<Path>) -> Result<PathBuf, ToolError> {
        let candidate = self.candidate(path.as_ref())?;

        let mut existing = candidate.as_path();
        let mut remainder: Vec<std::ffi::OsString> = Vec::new();
        while !existing.exists() {
            let Some(name) = existing.file_name() else {
                return Err(ToolError::PathEscape {
                    path: candidate.display().to_string(),
                    root: self.root.display().to_string(),
                });
            };
            remainder.push(name.to_os_string());
            let Some(parent) = existing.parent() else {
                return Err(ToolError::PathEscape {
                    path: candidate.display().to_string(),
                    root: self.root.display().to_string(),
                });
            };
            existing = parent;
        }

        let canonical_ancestor =
            dunce::canonicalize(existing).map_err(|e| ToolError::io(existing, e))?;
        self.ensure_inside(existing, &canonical_ancestor)?;

        let mut resolved = canonical_ancestor;
        for segment in remainder.into_iter().rev() {
            let segment_path = Path::new(&segment);
            match segment_path.components().next() {
                Some(Component::ParentDir)
                | Some(Component::RootDir)
                | Some(Component::Prefix(_)) => {
                    return Err(ToolError::PathEscape {
                        path: candidate.display().to_string(),
                        root: self.root.display().to_string(),
                    });
                }
                None => {
                    return Err(ToolError::InvalidInput(format!(
                        "path `{}` contains an empty segment",
                        candidate.display()
                    )));
                }
                _ => {}
            }
            resolved.push(segment);
        }

        if resolved == self.root {
            return Err(ToolError::InvalidInput(
                "refusing to write to the workspace root itself".to_string(),
            ));
        }
        Ok(resolved)
    }

    fn candidate(&self, path: &Path) -> Result<PathBuf, ToolError> {
        if path.as_os_str().is_empty() {
            return Ok(self.root.clone());
        }
        if path.to_string_lossy().contains('\0') {
            return Err(ToolError::InvalidInput(
                "path contains a NUL byte".to_string(),
            ));
        }
        if path.is_absolute() {
            Ok(path.to_path_buf())
        } else {
            Ok(self.root.join(path))
        }
    }

    fn ensure_inside(&self, requested: &Path, canonical: &Path) -> Result<(), ToolError> {
        if canonical.starts_with(&self.root) {
            Ok(())
        } else {
            Err(ToolError::PathEscape {
                path: requested.display().to_string(),
                root: self.root.display().to_string(),
            })
        }
    }
}

/// Lists workspace-relative file paths inside `workspace`, respecting `.gitignore` and skipping
/// `.git`, filtered by `query` (case-insensitive substring) and capped at `limit`.
pub fn list_workspace_files(workspace: &WorkspaceRoot, query: &str, limit: usize) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }
    let needle = query.trim().to_ascii_lowercase();
    let mut matches: Vec<String> = Vec::new();
    let walk = ignore::WalkBuilder::new(workspace.root())
        .hidden(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build();

    for entry in walk.flatten() {
        let Some(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let rel = workspace.display_path(entry.path());
        if rel == "." {
            continue;
        }
        if needle.is_empty() || rel.to_ascii_lowercase().contains(&needle) {
            matches.push(rel);
        }
        // Collect enough candidates for stable ranking before stopping huge walks.
        if matches.len() >= limit.saturating_mul(24).max(200) {
            break;
        }
    }

    matches.sort_by(|a, b| rank_path(&needle, a).cmp(&rank_path(&needle, b)));
    matches.truncate(limit);
    matches
}

fn rank_path<'a>(needle: &str, path: &'a str) -> (u8, usize, &'a str) {
    if needle.is_empty() {
        return (0, path.len(), path);
    }
    let lower = path.to_ascii_lowercase();
    let file_name = lower.rsplit('/').next().unwrap_or(&lower);
    let tier = if file_name.starts_with(needle) {
        0
    } else if lower.starts_with(needle) {
        1
    } else if file_name.contains(needle) {
        2
    } else {
        3
    };
    (tier, path.len(), path)
}

/// Largest body the read-only work panel loads; longer files are truncated.
pub const WORKSPACE_PREVIEW_MAX_BYTES: usize = 192 * 1024;

/// Largest image handed to the panel as bytes; bigger assets are summarised instead.
pub const WORKSPACE_PREVIEW_MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// One workspace file resolved for the read-only preview panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspacePreview {
    /// UTF-8 text, capped at [`WORKSPACE_PREVIEW_MAX_BYTES`].
    Text {
        /// Workspace-relative path.
        path: String,
        /// Decoded body, cut on a char boundary when `truncated`.
        content: String,
        /// Whether the body was cut short.
        truncated: bool,
        /// Size of the file on disk.
        bytes: usize,
    },
    /// Image bytes the GUI turns into a data URL.
    Image {
        /// Workspace-relative path.
        path: String,
        /// Inferred MIME type.
        mime: String,
        /// Raw file bytes.
        bytes: Vec<u8>,
    },
    /// Anything the panel only summarises (binary file or oversized image).
    Binary {
        /// Workspace-relative path.
        path: String,
        /// Size of the file on disk.
        bytes: usize,
    },
}

impl WorkspacePreview {
    /// Workspace-relative path of the previewed file.
    pub fn path(&self) -> &str {
        match self {
            Self::Text { path, .. } | Self::Image { path, .. } | Self::Binary { path, .. } => path,
        }
    }
}

/// Infers the preview MIME type from a file extension.
pub fn preview_image_mime(path: &str) -> Option<&'static str> {
    let ext = path.rsplit('.').next()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "ico" => Some("image/x-icon"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

/// Reads one sandboxed workspace file for the read-only preview panel.
///
/// The path is validated through [`WorkspaceRoot::resolve_existing`], so symlinked or
/// `..`-escaping paths never reach the panel.
pub fn read_workspace_preview(
    workspace: &WorkspaceRoot,
    relative: &str,
) -> Result<WorkspacePreview, ToolError> {
    let resolved = workspace.resolve_existing(Path::new(relative))?;
    let metadata = std::fs::metadata(&resolved).map_err(|source| ToolError::Io {
        path: resolved.display().to_string(),
        source,
    })?;
    if !metadata.is_file() {
        return Err(ToolError::InvalidInput(format!(
            "{} is not a file",
            relative.trim()
        )));
    }
    let bytes = std::fs::read(&resolved).map_err(|source| ToolError::Io {
        path: resolved.display().to_string(),
        source,
    })?;
    let display = workspace.display_path(&resolved);
    let size = bytes.len();

    if let Some(mime) = preview_image_mime(&display) {
        if size <= WORKSPACE_PREVIEW_MAX_IMAGE_BYTES {
            return Ok(WorkspacePreview::Image {
                path: display,
                mime: mime.to_string(),
                bytes,
            });
        }
        return Ok(WorkspacePreview::Binary {
            path: display,
            bytes: size,
        });
    }

    match String::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => {
            let truncated = text.len() > WORKSPACE_PREVIEW_MAX_BYTES;
            Ok(WorkspacePreview::Text {
                path: display,
                content: clamp_preview_text(text),
                truncated,
                bytes: size,
            })
        }
        _ => Ok(WorkspacePreview::Binary {
            path: display,
            bytes: size,
        }),
    }
}

fn clamp_preview_text(text: String) -> String {
    if text.len() <= WORKSPACE_PREVIEW_MAX_BYTES {
        return text;
    }
    let mut end = WORKSPACE_PREVIEW_MAX_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_path_is_relative_and_forward_slashed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/file.txt"), "x").unwrap();
        let root = WorkspaceRoot::new(dir.path()).unwrap();
        let resolved = root.resolve_existing("sub/file.txt").unwrap();
        assert_eq!(root.display_path(&resolved), "sub/file.txt");
    }

    #[test]
    fn nul_bytes_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let root = WorkspaceRoot::new(dir.path()).unwrap();
        let bad = "bad\0name";
        assert!(matches!(
            root.resolve_for_write(bad),
            Err(ToolError::InvalidInput(_))
        ));
    }

    #[test]
    fn list_workspace_files_respects_gitignore_filters_and_caps() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(dir.path().join(".gitignore"), "ignored_dir/\n").unwrap();
        std::fs::create_dir_all(dir.path().join("ignored_dir")).unwrap();
        std::fs::write(dir.path().join("ignored_dir/secret.rs"), "").unwrap();
        std::fs::create_dir_all(dir.path().join("src/nested")).unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "").unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "").unwrap();
        std::fs::write(dir.path().join("src/nested/mod.rs"), "").unwrap();

        let root = WorkspaceRoot::new(dir.path()).unwrap();
        let all = list_workspace_files(&root, "", 20);
        assert!(all.contains(&"Cargo.toml".to_string()));
        assert!(all.contains(&"src/lib.rs".to_string()));
        assert!(all.contains(&"src/nested/mod.rs".to_string()));
        assert!(!all.iter().any(|p| p == ".git" || p.starts_with(".git/")));
        assert!(!all.iter().any(|p| p.contains("ignored_dir")));

        let rs_only = list_workspace_files(&root, "lib", 20);
        assert_eq!(rs_only, vec!["src/lib.rs".to_string()]);

        let capped = list_workspace_files(&root, "", 2);
        assert_eq!(capped.len(), 2);
    }

    #[test]
    fn read_workspace_preview_classifies_text_images_and_binaries() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "pub fn hi() {}\n").unwrap();
        std::fs::write(dir.path().join("logo.png"), [0x89, b'P', b'N', b'G', 0x00]).unwrap();
        std::fs::write(dir.path().join("blob.bin"), [0xff, 0xfe, 0x00]).unwrap();
        let root = WorkspaceRoot::new(dir.path()).unwrap();

        match read_workspace_preview(&root, "src/lib.rs").unwrap() {
            WorkspacePreview::Text {
                path,
                content,
                truncated,
                bytes,
            } => {
                assert_eq!(path, "src/lib.rs");
                assert_eq!(content, "pub fn hi() {}\n");
                assert!(!truncated);
                assert_eq!(bytes, 15);
            }
            other => panic!("expected text preview, got {other:?}"),
        }

        match read_workspace_preview(&root, "logo.png").unwrap() {
            WorkspacePreview::Image { path, mime, bytes } => {
                assert_eq!(path, "logo.png");
                assert_eq!(mime, "image/png");
                assert_eq!(bytes.len(), 5);
            }
            other => panic!("expected image preview, got {other:?}"),
        }

        assert!(matches!(
            read_workspace_preview(&root, "blob.bin").unwrap(),
            WorkspacePreview::Binary { bytes: 3, .. }
        ));
    }

    #[test]
    fn read_workspace_preview_rejects_paths_outside_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(dir.path().join("escape.txt"), "outside\n").unwrap();
        let root = WorkspaceRoot::new(&workspace).unwrap();
        assert!(matches!(
            read_workspace_preview(&root, "../escape.txt"),
            Err(ToolError::PathEscape { .. })
        ));
    }

    #[test]
    fn oversized_text_previews_are_cut_on_a_char_boundary() {
        let unit = "汉字".repeat(WORKSPACE_PREVIEW_MAX_BYTES);
        let clamped = clamp_preview_text(unit);
        assert!(clamped.len() <= WORKSPACE_PREVIEW_MAX_BYTES);
        assert!(clamped.ends_with('字'));
    }
}
