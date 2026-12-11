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
}
