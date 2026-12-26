//! `write_file` — create or overwrite a file behind a diff approval gate.

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{build_diff, from_lf, required_str, sha256_hex, to_lf, uses_crlf};
use crate::error::ToolError;
use crate::tool::{
    DiffPreview, StagedWrite, Tool, ToolContext, ToolOutput, ToolPreparation, ToolSpec,
};

/// Creates a new file or overwrites an existing one; the disk is untouched until approval.
pub struct WriteFileTool;

#[async_trait]
impl Tool for WriteFileTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "write_file".to_string(),
            description: "Create a new file or overwrite an existing one with `content`. \
                          Missing parent directories are created. Nothing is written until \
                          the user approves the returned diff."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative file path" },
                    "content": { "type": "string", "description": "Full file content (use \\n line endings)" }
                },
                "required": ["path", "content"],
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
        let content = required_str(input, "content")?;
        let resolved = ctx.workspace.resolve_for_write(raw_path)?;
        if resolved.is_dir() {
            return Err(ToolError::InvalidInput(format!(
                "`{}` is a directory",
                ctx.workspace.display_path(&resolved)
            )));
        }

        let existing = resolved.exists();
        let (original_text, crlf, base_sha256) = if existing {
            let bytes = tokio::fs::read(&resolved)
                .await
                .map_err(|e| ToolError::io(&resolved, e))?;
            let text = String::from_utf8(bytes.clone()).map_err(|_| {
                ToolError::InvalidInput(format!(
                    "`{}` is not valid UTF-8; refusing to overwrite a binary file",
                    ctx.workspace.display_path(&resolved)
                ))
            })?;
            let crlf = uses_crlf(&text);
            (to_lf(&text), crlf, Some(sha256_hex(&bytes)))
        } else {
            (String::new(), false, None)
        };

        let content_lf = to_lf(content);
        let display_path = ctx.workspace.display_path(&resolved);
        let (unified_diff, additions, deletions) =
            build_diff(&original_text, &content_lf, &display_path);

        let preview = DiffPreview {
            display_path,
            unified_diff,
            additions,
            deletions,
            base_sha256: base_sha256.clone(),
        };
        let staged = StagedWrite {
            target_path: resolved,
            new_content: from_lf(&content_lf, crlf),
            base_sha256,
            create_parents: !existing,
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
                "write_file requires a prepared diff to execute".to_string(),
            ));
        };

        match &staged.base_sha256 {
            Some(expected) => {
                let current = tokio::fs::read(&staged.target_path)
                    .await
                    .map_err(|e| ToolError::io(&staged.target_path, e))?;
                let actual = sha256_hex(&current);
                if *expected != actual {
                    return Err(ToolError::Conflict {
                        path: preview.display_path,
                        expected: expected.clone(),
                        actual,
                    });
                }
            }
            None => {
                if staged.target_path.exists() {
                    let current = tokio::fs::read(&staged.target_path)
                        .await
                        .map_err(|e| ToolError::io(&staged.target_path, e))?;
                    return Err(ToolError::Conflict {
                        path: preview.display_path,
                        expected: "(expected new file)".to_string(),
                        actual: sha256_hex(&current),
                    });
                }
            }
        }

        if staged.create_parents {
            if let Some(parent) = staged.target_path.parent() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| ToolError::io(parent, e))?;
            }
        }

        tokio::fs::write(&staged.target_path, staged.new_content.as_bytes())
            .await
            .map_err(|e| ToolError::io(&staged.target_path, e))?;

        tracing::debug!(
            path = %staged.target_path.display(),
            additions = preview.additions,
            "write_file wrote file"
        );

        let after_sha256 = sha256_hex(staged.new_content.as_bytes());
        let changed = staged.base_sha256.as_deref() != Some(after_sha256.as_str());

        Ok(ToolOutput {
            content: format!(
                "Wrote {} (+{} -{}).",
                preview.display_path, preview.additions, preview.deletions
            ),
            is_error: false,
            metadata: Some(json!({
                "path": ctx.workspace.display_path(&staged.target_path),
                "additions": preview.additions,
                "deletions": preview.deletions,
                "created": staged.create_parents,
                "after_sha256": after_sha256,
                "changed": changed,
            })),
        })
    }
}
