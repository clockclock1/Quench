//! ANSI rendering helpers for the Quench terminal shell.

use quench_core::event::{ApprovalKind, ApprovalRequest};
use quench_tools::DiffPreview;

/// Reset all attributes.
pub const RESET: &str = "\x1b[0m";
/// Bold text.
pub const BOLD: &str = "\x1b[1m";
/// Faint text.
pub const DIM: &str = "\x1b[2m";
/// Red foreground.
pub const RED: &str = "\x1b[31m";
/// Green foreground.
pub const GREEN: &str = "\x1b[32m";
/// Yellow foreground.
pub const YELLOW: &str = "\x1b[33m";
/// Cyan foreground.
pub const CYAN: &str = "\x1b[36m";
/// Magenta foreground.
pub const MAGENTA: &str = "\x1b[35m";

const MAX_ARGUMENT_CHARS: usize = 200;
const MAX_OUTPUT_CHARS: usize = 400;

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max).collect();
    format!("{head}…")
}

/// Colours one line of a unified diff.
pub fn colorize_diff_line(line: &str) -> String {
    if line.starts_with("+++") || line.starts_with("---") {
        format!("{BOLD}{DIM}{line}{RESET}")
    } else if line.starts_with("@@") {
        format!("{CYAN}{line}{RESET}")
    } else if line.starts_with('+') {
        format!("{GREEN}{line}{RESET}")
    } else if line.starts_with('-') {
        format!("{RED}{line}{RESET}")
    } else if line.starts_with("diff ") || line.starts_with("index ") {
        format!("{DIM}{line}{RESET}")
    } else {
        line.to_string()
    }
}

/// Renders a [`DiffPreview`] as a coloured unified diff with a stats header.
pub fn render_diff(preview: &DiffPreview) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{BOLD}{MAGENTA}{}{RESET} {GREEN}+{}{RESET} {RED}-{}{RESET}",
        preview.display_path, preview.additions, preview.deletions
    ));
    if preview.base_sha256.is_none() {
        out.push_str(&format!(" {DIM}(new file){RESET}"));
    }
    let body = preview.unified_diff.trim_end_matches('\n');
    if body.trim().is_empty() {
        out.push_str(&format!("\n  {DIM}(no changes){RESET}"));
        return out;
    }
    for line in body.split('\n') {
        out.push('\n');
        out.push_str("  ");
        out.push_str(&colorize_diff_line(line));
    }
    out.push_str(RESET);
    out
}

/// Renders an [`ApprovalRequest`] for the terminal.
pub fn render_approval(request: &ApprovalRequest) -> String {
    match &request.kind {
        ApprovalKind::RecoveredToolBatch { proposals } => format!(
            "{BOLD}{YELLOW}Review regenerated tool proposals (not executed){RESET}\n{proposals:#}"
        ),
        ApprovalKind::Diff { tool_name, preview } => format!(
            "{BOLD}{YELLOW}diff proposed by `{tool_name}`{RESET}\n{}",
            render_diff(preview)
        ),
        ApprovalKind::ToolExecution {
            tool_name,
            summary,
            arguments,
        } => format!(
            "{BOLD}{YELLOW}execution proposed by `{tool_name}`{RESET}\n  {summary}\n  {DIM}{}{RESET}",
            clip(&arguments.to_string(), MAX_ARGUMENT_CHARS)
        ),
    }
}

/// Renders a finished tool call header, including a clipped one-line result.
pub fn render_tool_finished(tool_name: &str, output: &str, is_error: bool) -> String {
    let (label, colour) = if is_error {
        ("failed", RED)
    } else {
        ("ok", GREEN)
    };
    let one_line = output.split_whitespace().collect::<Vec<_>>().join(" ");
    format!(
        "{colour}{label}{RESET} {BOLD}{tool_name}{RESET} {DIM}{}{RESET}",
        clip(&one_line, MAX_OUTPUT_CHARS)
    )
}

/// Returns the terminal prompt string.
pub fn prompt() -> String {
    format!("{BOLD}{CYAN}›{RESET} ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use quench_core::event::{ApprovalKind, ApprovalRequest};
    use quench_tools::DiffPreview;

    fn preview() -> DiffPreview {
        DiffPreview {
            display_path: "src/demo.rs".to_string(),
            unified_diff: "--- a/src/demo.rs\n+++ b/src/demo.rs\n@@ -1,2 +1,2 @@\n-fn old() {}\n+fn new() {}\n fn keep() {}\n"
                .to_string(),
            additions: 1,
            deletions: 1,
            base_sha256: Some("abc".to_string()),
        }
    }

    #[test]
    fn diff_lines_are_colored_by_kind() {
        assert!(colorize_diff_line("+added").contains(GREEN));
        assert!(colorize_diff_line("+added").contains("+added"));
        assert!(colorize_diff_line("-removed").contains(RED));
        assert!(colorize_diff_line("@@ -1 +1 @@").contains(CYAN));
        assert!(colorize_diff_line(" context").starts_with(" context"));
        assert!(!colorize_diff_line(" context").contains(RESET));
    }

    #[test]
    fn rendered_diff_keeps_lines_and_colors_them() {
        let rendered = render_diff(&preview());
        assert!(rendered.contains("src/demo.rs"));
        assert!(rendered.contains("+1"));
        assert!(rendered.contains("-1"));
        assert!(rendered.contains(&format!("{GREEN}+fn new() {{}}{RESET}")));
        assert!(rendered.contains(&format!("{RED}-fn old() {{}}{RESET}")));
        assert!(rendered.contains(" fn keep() {}"));
        assert!(rendered.contains(&format!("{CYAN}@@ -1,2 +1,2 @@{RESET}")));
        assert!(rendered.ends_with(RESET));
    }

    #[test]
    fn empty_diff_is_reported_as_no_changes() {
        let mut empty = preview();
        empty.unified_diff = String::new();
        let rendered = render_diff(&empty);
        assert!(rendered.contains("(no changes)"));
    }

    #[test]
    fn diff_approval_is_rendered_with_tool_name() {
        let request = ApprovalRequest {
            turn_id: 7,
            call_id: "call_1".to_string(),
            kind: ApprovalKind::Diff {
                tool_name: "edit_file".to_string(),
                preview: preview(),
            },
        };
        let rendered = render_approval(&request);
        assert!(rendered.contains("edit_file"));
        assert!(rendered.contains("src/demo.rs"));
        assert!(rendered.contains(&format!("{GREEN}+fn new() {{}}{RESET}")));
    }

    #[test]
    fn execution_approval_is_rendered_with_summary() {
        let request = ApprovalRequest {
            turn_id: 1,
            call_id: "call_2".to_string(),
            kind: ApprovalKind::ToolExecution {
                tool_name: "run_command".to_string(),
                summary: "run `cargo test` in .".to_string(),
                arguments: serde_json::json!({ "command": "cargo test" }),
            },
        };
        let rendered = render_approval(&request);
        assert!(rendered.contains("run_command"));
        assert!(rendered.contains("cargo test"));
    }

    #[test]
    fn tool_finished_marks_errors() {
        assert!(render_tool_finished("read_file", "ok output", false).contains(GREEN));
        assert!(render_tool_finished("read_file", "boom", true).contains(RED));
    }
}
