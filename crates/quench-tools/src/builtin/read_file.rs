//! `read_file` — bounded, sandboxed text file reader.

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{optional_u64, required_str, truncate_bytes};
use crate::error::ToolError;
use crate::tool::{Tool, ToolContext, ToolOutput, ToolPreparation, ToolSpec};

/// Maximum bytes handed back to the model.
const MAX_BYTES: usize = 64 * 1024;
/// Maximum lines handed back to the model.
const MAX_LINES: usize = 500;

/// Reads a UTF-8 (lossily decoded) text file with optional 1-based line range.
pub struct ReadFileTool;

#[async_trait]
impl Tool for ReadFileTool {
    fn parallel_read(&self) -> bool {
        true
    }
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read_file".to_string(),
            description: format!(
                "Read a text file from the workspace. Optional 1-based start_line/end_line \
                 select a range. Output is capped at {MAX_LINES} lines / {MAX_BYTES} bytes and \
                 an explicit `[truncated ...]` note is appended when the cap is hit."
            ),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative file path" },
                    "start_line": { "type": "integer", "minimum": 1, "description": "First line (1-based, inclusive)" },
                    "end_line": { "type": "integer", "minimum": 1, "description": "Last line (1-based, inclusive)" }
                },
                "required": ["path"],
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
        let raw_path = required_str(&input, "path")?;
        let resolved = ctx.workspace.resolve_existing(raw_path)?;
        if resolved.is_dir() {
            return Err(ToolError::InvalidInput(format!(
                "`{}` is a directory, not a file",
                ctx.workspace.display_path(&resolved)
            )));
        }

        let bytes = tokio::fs::read(&resolved)
            .await
            .map_err(|e| ToolError::io(&resolved, e))?;
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().collect();
        let total_lines = lines.len();

        if total_lines == 0 {
            return Ok(ToolOutput {
                content: String::new(),
                is_error: false,
                metadata: Some(json!({
                    "path": ctx.workspace.display_path(&resolved),
                    "total_lines": 0,
                    "truncated": false,
                })),
            });
        }

        let start_line = optional_u64(&input, "start_line")?.unwrap_or(1).max(1) as usize;
        let end_line = optional_u64(&input, "end_line")?
            .map(|value| value as usize)
            .unwrap_or(total_lines);

        if end_line < start_line {
            return Err(ToolError::InvalidInput(
                "`end_line` must be greater than or equal to `start_line`".to_string(),
            ));
        }
        if start_line > total_lines {
            return Ok(ToolOutput {
                content: format!(
                    "[file has {total_lines} lines; start_line {start_line} is past the end]"
                ),
                is_error: true,
                metadata: Some(
                    json!({ "path": ctx.workspace.display_path(&resolved), "total_lines": total_lines }),
                ),
            });
        }

        let end_line = end_line.min(total_lines);
        let mut count = end_line - start_line + 1;
        let mut truncated = false;
        if count > MAX_LINES {
            count = MAX_LINES;
            truncated = true;
        }

        let slice = &lines[start_line - 1..start_line - 1 + count];
        let mut content = slice.join("\n");
        let (capped, byte_truncated) = truncate_bytes(&content, MAX_BYTES);
        content = capped;
        truncated |= byte_truncated;

        if truncated {
            content.push_str(&format!(
                "\n[truncated: showing lines {}-{} of {}; narrow the range or increase limits by reading in slices]",
                start_line,
                start_line + count - 1,
                total_lines
            ));
        }

        Ok(ToolOutput {
            content,
            is_error: false,
            metadata: Some(json!({
                "path": ctx.workspace.display_path(&resolved),
                "start_line": start_line,
                "end_line": start_line + count - 1,
                "total_lines": total_lines,
                "truncated": truncated,
            })),
        })
    }
}
