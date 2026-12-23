//! `grep_search` — regex search across the workspace honouring `.gitignore`.

use async_trait::async_trait;
use regex::RegexBuilder;
use serde_json::{Value, json};

use super::{optional_bool, optional_str, required_str};
use crate::error::ToolError;
use crate::tool::{Tool, ToolContext, ToolOutput, ToolPreparation, ToolSpec};

/// Maximum number of reported matches before truncation kicks in.
const MAX_MATCHES: usize = 200;
/// Maximum number of bytes of report text returned to the model.
const MAX_BYTES: usize = 64 * 1024;
/// Files larger than this are skipped to keep the search cheap.
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Matches longer than this are clipped so a single line cannot eat the budget.
const MAX_LINE_CHARS: usize = 300;

/// Searches workspace files line by line with a regular expression.
pub struct GrepSearchTool;

#[async_trait]
impl Tool for GrepSearchTool {
    fn parallel_read(&self) -> bool {
        true
    }
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "grep_search".to_string(),
            description: "Search text files inside the workspace with a regular expression. \
                          Respects .gitignore, skips binary and oversized files, and truncates \
                          the report at 200 matches / 64 KiB."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Rust/PCRE-style regular expression" },
                    "path": { "type": "string", "description": "Workspace-relative file or directory to search (default \".\")" },
                    "case_insensitive": { "type": "boolean", "description": "Case-insensitive matching (default false)" }
                },
                "required": ["pattern"],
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
        let ctx = ctx.clone();
        tokio::task::spawn_blocking(move || walk(input, &ctx))
            .await
            .map_err(|_| ToolError::Execution("Workspace scan interrupted.".into()))?
    }
}

fn walk(input: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
    let pattern = required_str(&input, "pattern")?;
    let raw_root = optional_str(&input, "path")?.unwrap_or(".");
    let case_insensitive = optional_bool(&input, "case_insensitive", false)?;

    let regex = RegexBuilder::new(pattern)
        .case_insensitive(case_insensitive)
        .build()
        .map_err(|e| ToolError::InvalidInput(format!("invalid regex `{pattern}`: {e}")))?;

    let root = ctx.workspace.resolve_existing(raw_root)?;

    let walker = ignore::WalkBuilder::new(&root)
        .follow_links(false)
        .require_git(false)
        .standard_filters(true)
        .build();

    let mut lines: Vec<String> = Vec::new();
    let mut bytes = 0usize;
    let mut truncated = false;
    let mut files: Vec<String> = Vec::new();
    let mut hit_files = 0usize;

    'outer: for entry in walker {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        let is_file = entry
            .file_type()
            .map(|kind| kind.is_file())
            .unwrap_or(false);
        if !is_file {
            continue;
        }
        let path = entry.path();
        let metadata = match std::fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        if metadata.len() > MAX_FILE_BYTES {
            continue;
        }
        let data = match std::fs::read(path) {
            Ok(data) => data,
            Err(_) => continue,
        };
        if is_binary(&data) {
            continue;
        }
        let text = String::from_utf8_lossy(&data);
        let display = ctx.workspace.display_path(path);
        let mut matched_here = false;

        for (index, line) in text.lines().enumerate() {
            if index % 128 == 0 && ctx.cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            if !regex.is_match(line) {
                continue;
            }
            matched_here = true;
            let clipped = clip(line, MAX_LINE_CHARS);
            let rendered = format!("{display}:{}: {clipped}", index + 1);
            bytes += rendered.len() + 1;
            lines.push(rendered);
            if lines.len() >= MAX_MATCHES || bytes >= MAX_BYTES {
                truncated = true;
                break 'outer;
            }
        }
        if matched_here {
            hit_files += 1;
            if files.len() < 20 {
                files.push(display);
            }
        }
    }

    let root_display = ctx.workspace.display_path(&root);
    let mut content = if lines.is_empty() {
        format!("No matches for `{pattern}` under {root_display}.")
    } else {
        let mut body = lines.join("\n");
        if bytes > MAX_BYTES {
            body = body.chars().take(MAX_BYTES).collect();
            truncated = true;
        }
        body
    };

    if truncated {
        content.push_str(&format!(
            "\n[truncated: stopped at {} matches / {} bytes; limits are {} matches / {} bytes]",
            lines.len(),
            bytes,
            MAX_MATCHES,
            MAX_BYTES
        ));
    }

    tracing::debug!(
        root = %root_display,
        matches = lines.len(),
        truncated,
        "grep_search finished"
    );

    Ok(ToolOutput {
        content,
        is_error: false,
        metadata: Some(json!({
            "root": root_display,
            "matches": lines.len(),
            "files": hit_files,
            "truncated": truncated,
            "sample_files": files,
        })),
    })
}

fn is_binary(data: &[u8]) -> bool {
    let probe = &data[..data.len().min(8 * 1024)];
    probe.contains(&0)
}

fn clip(line: &str, max_chars: usize) -> String {
    let trimmed = line.trim_end_matches('\r');
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars).collect();
    out.push_str("… [line clipped]");
    out
}
