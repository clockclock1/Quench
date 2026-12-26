//! `edit_file` — exact string replacement with CRLF-safe matching and TOCTOU guard.

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{build_diff, from_lf, optional_bool, required_str, sha256_hex, to_lf, uses_crlf};
use crate::error::ToolError;
use crate::tool::{
    DiffPreview, StagedWrite, Tool, ToolContext, ToolOutput, ToolPreparation, ToolSpec,
};

/// Replaces an exact `old_string` with `new_string` inside an existing workspace file.
///
/// Matching is performed on an LF-normalised copy so model-provided `\n` works on Windows
/// files; the result is written back using the file's original newline style.
pub struct EditFileTool;

#[async_trait]
impl Tool for EditFileTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "edit_file".to_string(),
            description: "Replace an exact string in an existing file. `old_string` must be \
                          unique unless `replace_all` is true. Nothing is written until the \
                          user approves the returned diff."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative file path" },
                    "old_string": { "type": "string", "description": "Exact text to replace (use \\n line endings)" },
                    "new_string": { "type": "string", "description": "Replacement text" },
                    "replace_all": { "type": "boolean", "description": "Replace every occurrence (default false)" }
                },
                "required": ["path", "old_string", "new_string"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let raw_path = required_str(input, "path")?;
        let old_string = required_str(input, "old_string")?;
        let new_string = required_str(input, "new_string")?;
        let replace_all = optional_bool(input, "replace_all", false)?;

        if old_string.is_empty() {
            return Err(ToolError::InvalidInput(
                "`old_string` must not be empty".to_string(),
            ));
        }

        let resolved = ctx.workspace.resolve_existing(raw_path)?;
        if resolved.is_dir() {
            return Err(ToolError::InvalidInput(format!(
                "`{}` is a directory",
                ctx.workspace.display_path(&resolved)
            )));
        }
        let bytes = tokio::fs::read(&resolved)
            .await
            .map_err(|e| ToolError::io(&resolved, e))?;
        let base_sha256 = sha256_hex(&bytes);
        let original = String::from_utf8(bytes).map_err(|_| {
            ToolError::InvalidInput(format!(
                "`{}` is not valid UTF-8; edit_file only supports text files",
                ctx.workspace.display_path(&resolved)
            ))
        })?;

        let crlf = uses_crlf(&original);
        let original_lf = to_lf(&original);
        let old_lf = to_lf(old_string);
        let new_lf = to_lf(new_string);

        let matches = original_lf.matches(&old_lf).count();
        if matches == 0 {
            return Err(ToolError::NoMatch {
                path: ctx.workspace.display_path(&resolved),
            });
        }
        if matches > 1 && !replace_all {
            return Err(ToolError::AmbiguousMatch {
                path: ctx.workspace.display_path(&resolved),
                count: matches,
            });
        }

        let updated_lf = if replace_all {
            original_lf.replace(&old_lf, &new_lf)
        } else {
            original_lf.replacen(&old_lf, &new_lf, 1)
        };

        let display_path = ctx.workspace.display_path(&resolved);
        let (unified_diff, additions, deletions) =
            build_diff(&original_lf, &updated_lf, &display_path);

        let preview = DiffPreview {
            display_path,
            unified_diff,
            additions,
            deletions,
            base_sha256: Some(base_sha256),
        };
        let staged = StagedWrite {
            target_path: resolved,
            new_content: from_lf(&updated_lf, crlf),
            base_sha256: preview.base_sha256.clone(),
            create_parents: false,
        };

        Ok(ToolPreparation::NeedsDiffApproval { preview, staged })
    }

    async fn execute(
        &self,
        _input: Value,
        preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let ToolPreparation::NeedsDiffApproval { preview, staged } = preparation else {
            return Err(ToolError::Execution(
                "edit_file requires a prepared diff to execute".to_string(),
            ));
        };

        let current = tokio::fs::read(&staged.target_path)
            .await
            .map_err(|e| ToolError::io(&staged.target_path, e))?;
        let actual = sha256_hex(&current);
        match &staged.base_sha256 {
            Some(expected) if *expected == actual => {}
            Some(expected) => {
                return Err(ToolError::Conflict {
                    path: preview.display_path,
                    expected: expected.clone(),
                    actual,
                });
            }
            None => {
                return Err(ToolError::Conflict {
                    path: preview.display_path,
                    expected: "(expected existing file)".to_string(),
                    actual,
                });
            }
        }

        tokio::fs::write(&staged.target_path, staged.new_content.as_bytes())
            .await
            .map_err(|e| ToolError::io(&staged.target_path, e))?;

        tracing::debug!(
            path = %staged.target_path.display(),
            additions = preview.additions,
            deletions = preview.deletions,
            "edit_file wrote file"
        );

        let after_sha256 = sha256_hex(staged.new_content.as_bytes());
        let changed = staged.base_sha256.as_deref() != Some(after_sha256.as_str());

        Ok(ToolOutput {
            content: format!(
                "Updated {} (+{} -{}).",
                preview.display_path, preview.additions, preview.deletions
            ),
            is_error: false,
            metadata: Some(json!({
                "path": ctx.workspace.display_path(&staged.target_path),
                "additions": preview.additions,
                "deletions": preview.deletions,
                "after_sha256": after_sha256,
                "changed": changed,
            })),
        })
    }
}
