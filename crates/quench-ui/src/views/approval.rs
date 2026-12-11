//! Region 3 — the human-in-the-loop approval dock.
//!
//! Docked directly above the composer whenever [`crate::state::AppState::pending_approval`] is
//! set. An `ApprovalKind::Diff` request shows the unified diff with added lines green, removed
//! lines red and hunk headers cyan; an `ApprovalKind::ToolExecution` request shows the command
//! summary plus the full JSON arguments. Both offer an optional rejection reason and the
//! Approve / Reject buttons that make the app emit
//! [`quench_core::UserCommand::RespondApproval`].

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::text::TextView;
use gpui_kit::component::theme::Theme;
use gpui_kit::{
    App, DefiniteLength, ElementId, Entity, InteractiveElement as _, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div, px, rgb,
};

use crate::state::{DiffLine, DiffLineKind, parse_unified_diff};
use quench_core::{ApprovalKind, ApprovalRequest};

/// Added lines: green on green.
pub const ADDED_BG: u32 = 0x10361f;
/// Added lines: foreground.
pub const ADDED_FG: u32 = 0x4ade80;
/// Removed lines: red on red.
pub const REMOVED_BG: u32 = 0x3b1414;
/// Removed lines: foreground.
pub const REMOVED_FG: u32 = 0xf87171;
/// Hunk headers (`@@`) are cyan so they stand out from both sides of the diff.
pub const HUNK_FG: u32 = 0x22d3ee;

/// Longest diff rendered before the list is truncated for display.
pub const MAX_RENDERED_DIFF_LINES: usize = 2_000;

/// Total line counts of a diff, used for the `+n / -m` badge.
pub fn diff_counts(diff: &str) -> (usize, usize) {
    let lines = parse_unified_diff(diff);
    let added = lines
        .iter()
        .filter(|line| line.kind == DiffLineKind::Added)
        .count();
    let removed = lines
        .iter()
        .filter(|line| line.kind == DiffLineKind::Removed)
        .count();
    (added, removed)
}

/// `+3 -1` style badge.
pub fn diff_badge(diff: &str) -> String {
    let (added, removed) = diff_counts(diff);
    format!("+{added} -{removed}")
}

/// Foreground colour of a diff line by kind.
pub fn diff_line_fg(kind: DiffLineKind) -> u32 {
    match kind {
        DiffLineKind::Header => 0xd4d4d8,
        DiffLineKind::Hunk => HUNK_FG,
        DiffLineKind::Added => ADDED_FG,
        DiffLineKind::Removed => REMOVED_FG,
        DiffLineKind::Context => 0xa1a1aa,
    }
}

/// Background colour of a diff line by kind (contextual lines borrow the surface).
pub fn diff_line_bg(kind: DiffLineKind) -> Option<u32> {
    match kind {
        DiffLineKind::Added => Some(ADDED_BG),
        DiffLineKind::Removed => Some(REMOVED_BG),
        _ => None,
    }
}

/// Renders one diff line with its gutter prefix preserved.
fn render_diff_line(line: &DiffLine, index: usize) -> impl IntoElement {
    let mut element = div()
        .id(ElementId::Name(SharedString::from(format!("diff-{index}"))))
        .w_full()
        .px(px(8.0))
        .child(
            Label::new(line.text.clone())
                .text_sm()
                .text_color(gpui_kit::Hsla::from(rgb(diff_line_fg(line.kind)))),
        );
    if let Some(bg) = diff_line_bg(line.kind) {
        element = element.bg(gpui_kit::Hsla::from(rgb(bg)));
    }
    element
}

/// Renders the approval dock.
///
/// `reason_input` holds the optional rejection reason. `on_approve`, `on_reject` and
/// `on_cancel` return the intent to the app, which is the only place that talks to the bridge.
pub fn render(
    request: &ApprovalRequest,
    reason_input: Entity<InputState>,
    on_approve: impl Fn(&mut Window, &mut App) + 'static,
    on_reject: impl Fn(&mut Window, &mut App) + 'static,
    on_cancel: impl Fn(&mut Window, &mut App) + 'static,
    on_open_editor: impl Fn(String, Option<u32>, &mut Window, &mut App) + 'static,
    theme: &Theme,
) -> impl IntoElement {
    let theme = theme.clone();
    let accent = theme.warning;

    let (tool_name, body) = match &request.kind {
        ApprovalKind::Diff { tool_name, preview } => {
            let lines = parse_unified_diff(&preview.unified_diff);
            let display_path = preview.display_path.clone();
            let total = lines.len();
            let mut list = div()
                .id("approval-diff")
                .flex()
                .flex_col()
                .w_full()
                .py(px(4.0))
                .rounded(theme.radius)
                .bg(gpui_kit::Hsla::from(rgb(0x18181b)))
                .text_size(px(12.0));
            for (index, line) in lines.iter().take(MAX_RENDERED_DIFF_LINES).enumerate() {
                list = list.child(render_diff_line(line, index));
            }
            if total > MAX_RENDERED_DIFF_LINES {
                list = list.child(
                    Label::new(format!(
                        "… {} more diff lines not rendered",
                        total - MAX_RENDERED_DIFF_LINES
                    ))
                    .text_xs()
                    .text_color(theme.muted_foreground),
                );
            }
            (
                tool_name.clone(),
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .child(
                                Label::new(display_path.clone())
                                    .text_sm()
                                    .text_color(theme.foreground),
                            )
                            .child(
                                Label::new(diff_badge(&preview.unified_diff))
                                    .text_sm()
                                    .text_color(theme.muted_foreground),
                            )
                            .child(
                                Button::new("open-diff-editor")
                                    .label("Open in Editor")
                                    .small()
                                    .outline()
                                    .on_click(move |_, window, cx| {
                                        on_open_editor(display_path.clone(), None, window, cx)
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id("approval-diff-scroll")
                            .w_full()
                            .max_h(DefiniteLength::Fraction(0.45))
                            .overflow_y_scroll()
                            .child(list),
                    )
                    .into_any_element(),
            )
        }
        ApprovalKind::ToolExecution {
            tool_name,
            summary,
            arguments,
        } => {
            let pretty =
                serde_json::to_string_pretty(arguments).unwrap_or_else(|_| arguments.to_string());
            (
                tool_name.clone(),
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .w_full()
                    .child(
                        Label::new(summary.clone())
                            .text_sm()
                            .text_color(theme.foreground),
                    )
                    .child(
                        div()
                            .id("approval-args-scroll")
                            .w_full()
                            .max_h(DefiniteLength::Fraction(0.35))
                            .overflow_y_scroll()
                            .child(
                                TextView::markdown(
                                    ElementId::Name(SharedString::from("approval-args")),
                                    format!("```json\n{pretty}\n```"),
                                )
                                .selectable(true),
                            ),
                    )
                    .into_any_element(),
            )
        }
    };

    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .px(px(16.0))
        .py(px(12.0))
        .border_t_1()
        .border_color(accent)
        .bg(theme.popover)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(div().flex_none().size(px(8.0)).rounded_full().bg(accent))
                        .child(
                            Label::new(SharedString::from(format!(
                                "Approval needed · {tool_name}"
                            )))
                            .text_sm()
                            .text_color(theme.foreground),
                        ),
                )
                .child(
                    Button::new("cancel-turn")
                        .label("Stop")
                        .small()
                        .ghost()
                        .on_click(move |_, window, cx| on_cancel(window, cx)),
                ),
        )
        .child(body)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w_full()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(Input::new(&reason_input).small()),
                )
                .child(
                    Button::new("approve")
                        .label("Approve")
                        .small()
                        .primary()
                        .on_click(move |_, window, cx| on_approve(window, cx)),
                )
                .child(
                    Button::new("reject")
                        .label("Reject")
                        .small()
                        .danger()
                        .on_click(move |_, window, cx| on_reject(window, cx)),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1,3 +1,4 @@\n fn main() {\n-    old();\n+    new();\n+    more();\n }\n";

    #[test]
    fn diff_counts_match_the_sample() {
        assert_eq!(diff_counts(SAMPLE), (2, 1));
        assert_eq!(diff_badge(SAMPLE), "+2 -1");
    }

    #[test]
    fn colours_distinguish_added_and_removed_lines() {
        assert_ne!(
            diff_line_fg(DiffLineKind::Added),
            diff_line_fg(DiffLineKind::Removed)
        );
        assert_eq!(diff_line_bg(DiffLineKind::Added), Some(ADDED_BG));
        assert_eq!(diff_line_bg(DiffLineKind::Removed), Some(REMOVED_BG));
        assert_eq!(diff_line_bg(DiffLineKind::Context), None);
        assert_eq!(diff_line_fg(DiffLineKind::Hunk), HUNK_FG);
    }

    #[test]
    fn empty_diff_reports_zero_counts() {
        assert_eq!(diff_counts(""), (0, 0));
        assert_eq!(diff_badge(""), "+0 -0");
    }
}
