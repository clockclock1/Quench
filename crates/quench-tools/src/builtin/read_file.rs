//! `read_file` — bounded, sandboxed text file reader.

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{optional_u64, required_str, truncate_bytes};
use crate::error::ToolError;
use crate::tool::{Tool, ToolContext, ToolOutput, ToolPreparation, ToolSpec};

use std::{
    io::Read,
    sync::{Arc, OnceLock},
};

/// Process-wide maximum for bounded local file reads, independent of chat count.
pub fn local_file_read_parallelism() -> usize {
    static WIDTH: OnceLock<usize> = OnceLock::new();
    *WIDTH.get_or_init(|| {
        std::thread::available_parallelism()
            .map_or(4, usize::from)
            .saturating_mul(2)
            .clamp(4, 32)
    })
}
fn file_slots() -> Arc<tokio::sync::Semaphore> {
    static SLOTS: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
    SLOTS
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(local_file_read_parallelism())))
        .clone()
}
/// Count the complete file, but retain only an output-sized prefix of the requested
/// range. Normalizing CRLF may remove up to one byte per retained line.
fn read_window(
    reader: &mut impl Read,
    start: usize,
    end: Option<usize>,
    cancel: &tokio_util::sync::CancellationToken,
    path: &std::path::Path,
) -> Result<(usize, Vec<u8>, bool), ToolError> {
    let last = end
        .unwrap_or(usize::MAX)
        .min(start.saturating_add(MAX_LINES - 1));
    let cap = MAX_BYTES + MAX_LINES + 4;
    let mut chunk = vec![0; 64 * 1024];
    let mut retained = Vec::new();
    let mut lines = 0usize;
    let mut unterminated = false;
    let mut clipped = false;
    loop {
        if cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let n = reader
            .read(&mut chunk)
            .map_err(|e| ToolError::io(path, e))?;
        if n == 0 {
            break;
        }
        for part in chunk[..n].split_inclusive(|b| *b == b'\n') {
            if (start..=last).contains(&lines.saturating_add(1)) {
                let take = part.len().min(cap - retained.len());
                retained.extend_from_slice(&part[..take]);
                clipped |= take < part.len();
            }
            unterminated = part.last() != Some(&b'\n');
            if !unterminated {
                lines = lines.saturating_add(1);
            }
        }
    }
    Ok((
        lines.saturating_add(usize::from(unterminated)),
        retained,
        clipped,
    ))
}

/// Maximum bytes handed back to the model.
const MAX_BYTES: usize = 64 * 1024;
/// Maximum lines handed back to the model.
const MAX_LINES: usize = 500;

/// Model-visible content and its actual represented line range. Empty lines still
/// count; an omitted line or a separator alone must not advance the range.
struct RenderedWindow {
    content: String,
    shown_lines: usize,
    last_line_partial: bool,
    byte_truncated: bool,
}

fn render_window(bytes: &[u8]) -> RenderedWindow {
    let decoded = String::from_utf8_lossy(bytes);
    let mut out = RenderedWindow {
        content: String::new(),
        shown_lines: 0,
        last_line_partial: false,
        byte_truncated: false,
    };
    for line in decoded.lines() {
        let separator = usize::from(out.shown_lines != 0);
        let remaining = MAX_BYTES - out.content.len();
        if remaining < separator {
            out.byte_truncated = true;
            break;
        }
        let (prefix, clipped) = truncate_bytes(line, remaining - separator);
        // Do not emit a newline which would claim an unseen next line. A truly
        // empty line, on the other hand, is a represented line.
        if clipped && prefix.is_empty() {
            out.byte_truncated = true;
            break;
        }
        if separator != 0 {
            out.content.push('\n');
        }
        out.content.push_str(&prefix);
        out.shown_lines += 1;
        if clipped {
            out.last_line_partial = true;
            out.byte_truncated = true;
            break;
        }
    }
    out
}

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
        let raw_path = required_str(&input, "path")?.to_owned();
        let start_line =
            usize::try_from(optional_u64(&input, "start_line")?.unwrap_or(1).max(1))
                .map_err(|_| ToolError::InvalidInput("`start_line` is too large".into()))?;
        let requested_end = optional_u64(&input, "end_line")?
            .map(usize::try_from)
            .transpose()
            .map_err(|_| ToolError::InvalidInput("`end_line` is too large".into()))?;
        if requested_end.is_some_and(|end| end < start_line) {
            return Err(ToolError::InvalidInput(
                "`end_line` must be greater than or equal to `start_line`".into(),
            ));
        }
        let slots = file_slots();
        let permit = tokio::select! {biased;_=ctx.cancel.cancelled()=>return Err(ToolError::Cancelled),r=slots.acquire_owned()=>r.map_err(|_|ToolError::Cancelled)?};
        let workspace = ctx.workspace.clone();
        let cancel = ctx.cancel.clone();
        let (resolved, total_lines, bytes, clipped) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            let path = workspace.resolve_existing(&raw_path)?;
            if !path.is_file() {
                return Err(ToolError::InvalidInput(format!(
                    "not a regular file: {}",
                    workspace.display_path(&path)
                )));
            }
            let mut file = std::fs::File::open(&path).map_err(|e| ToolError::io(&path, e))?;
            let (n, buf, cut) = read_window(&mut file, start_line, requested_end, &cancel, &path)?;
            Ok((path, n, buf, cut))
        })
        .await
        .map_err(|e| ToolError::Execution(e.to_string()))??;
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

        let end_line = requested_end.unwrap_or(total_lines);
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
        let requested_lines = end_line - start_line + 1;
        let line_truncated = requested_lines > MAX_LINES;
        let mut rendered = render_window(&bytes);
        // The raw-window cap includes normalization slack, but if it ever cuts
        // inside the last represented line, do not advertise continuation past
        // that line just because all retained bytes fit the rendered budget.
        if clipped && !rendered.byte_truncated && !bytes.ends_with(b"\n") {
            rendered.last_line_partial = true;
        }
        let byte_truncated = clipped || rendered.byte_truncated;
        let truncated = line_truncated || byte_truncated;
        let shown_end = start_line + rendered.shown_lines.saturating_sub(1);
        let mut content = rendered.content;
        let next_start_line = if truncated && !rendered.last_line_partial && shown_end < end_line {
            Some(shown_end + 1)
        } else {
            None
        };

        if truncated {
            content.push_str(&format!(
                "\n[truncated: showing lines {}-{} of {}",
                start_line, shown_end, total_lines
            ));
            if rendered.last_line_partial {
                content.push_str("; last line is partial; narrow the range or use byte-oriented tools for the rest");
            } else if let Some(next) = next_start_line {
                content.push_str(&format!("; continue with start_line={next}"));
            }
            content.push(']');
        }

        Ok(ToolOutput {
            content,
            is_error: false,
            metadata: Some(json!({
                "path": ctx.workspace.display_path(&resolved),
                "start_line": start_line,
                "end_line": shown_end,
                "total_lines": total_lines,
                "truncated": truncated,
                "line_truncated": line_truncated,
                "byte_truncated": byte_truncated,
                "last_line_partial": rendered.last_line_partial,
                "next_start_line": next_start_line,
            })),
        })
    }
}

#[cfg(test)]
mod local_file_window_tests {
    use super::*;
    #[test]
    fn local_file_window_keeps_bounded_storage_for_giant_lines_and_late_ranges() {
        let mut data = vec![b'x'; 2 * 1024 * 1024];
        data.extend_from_slice(b"\r\nb\r\nc\n\n");
        let cancel = tokio_util::sync::CancellationToken::new();
        let p = std::path::Path::new("fixture");
        let (n, prefix, cut) = read_window(&mut &data[..], 1, None, &cancel, p).unwrap();
        assert_eq!(n, 4);
        assert!(cut);
        assert_eq!(prefix.len(), MAX_BYTES + MAX_LINES + 4);
        let (n, selected, cut) = read_window(&mut &data[..], 2, Some(4), &cancel, p).unwrap();
        assert_eq!(n, 4);
        assert!(!cut);
        assert_eq!(
            String::from_utf8_lossy(&selected)
                .lines()
                .collect::<Vec<_>>(),
            ["b", "c", ""]
        );
        cancel.cancel();
        assert!(matches!(
            read_window(&mut &data[..], 1, None, &cancel, p),
            Err(ToolError::Cancelled)
        ));
        assert!(
            Arc::ptr_eq(&file_slots(), &file_slots()),
            "sessions share the same file budget"
        );
    }
}
