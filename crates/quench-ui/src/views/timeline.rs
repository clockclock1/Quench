//! Centered 780px conversation stream with serene prose and single-line tool steps.
//!
//! - User prompts sit inside a borderless 16px warm-tinted bubble;
//! - Assistant replies sit directly on the main canvas (no card/border) at 1.65 line height,
//!   with 10px rounded code blocks carrying a language badge and one-click `Copy`;
//! - Tool calls render as compact 32px single-line step rows (`Read runtime.rs`, `Edit ...`,
//!   `Search "..."`, `Run cargo test`) spaced 4px apart when consecutive; clicking expands
//!   monospaced scrollable details;
//! - Compaction checkpoints render as hairline pill dividers.

use std::path::Path;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::text::TextView;
use gpui_kit::component::theme::Theme;
use gpui_kit::{
    App, ClipboardItem, ElementId, Entity, InteractiveElement as _, IntoElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled, Window, div, px, rems,
};

use crate::state::{NoticeLevel, TimelineItem, ToolCardStatus};
use crate::theme::{
    ASSISTANT_LINE_HEIGHT_REMS, CONTENT_MAX_WIDTH, CONTENT_PX, ITEM_RADIUS, MESSAGE_GAP,
    PILL_RADIUS, TEXT_BODY_PX, TEXT_MONO_PX, TEXT_SMALL_PX, TEXT_UI_PX, TOOL_ROW_HEIGHT,
    TOOL_STACK_GAP, ThemeTokens, USER_BUBBLE_RADIUS, text_view_style,
};
use crate::views::status_color;

/// Longest tool output rendered inside an expanded step row before display clamping.
pub const MAX_RENDERED_OUTPUT_CHARS: usize = 16 * 1024;

/// Clamps a tool payload for display, appending a marker when it had to shrink.
pub fn clamp_for_display(text: &str) -> String {
    if text.chars().count() <= MAX_RENDERED_OUTPUT_CHARS {
        return text.to_string();
    }
    let kept: String = text.chars().take(MAX_RENDERED_OUTPUT_CHARS).collect();
    format!("{kept}\n… [display truncated]")
}

/// Status pill text for a tool call.
pub fn tool_status_label(status: ToolCardStatus) -> &'static str {
    status.label()
}

/// Compact glyph for a single-line tool step row.
pub fn tool_status_glyph(status: ToolCardStatus) -> &'static str {
    match status {
        ToolCardStatus::PendingApproval => "◐",
        ToolCardStatus::Running => "◌",
        ToolCardStatus::Succeeded => "✓",
        ToolCardStatus::Failed => "✕",
        ToolCardStatus::Rejected | ToolCardStatus::Cancelled => "−",
    }
}

/// Formats a tool invocation as a concise Claude Code verb phrase (`Read runtime.rs`, `Run cargo test`).
pub fn tool_verb_summary(tool_name: &str, summary: &str) -> String {
    let clean = summary.trim();
    match tool_name {
        "read_file" => {
            if clean.is_empty() {
                "Read file".to_string()
            } else {
                format!("Read {}", short_path_label(clean))
            }
        }
        "edit_file" => {
            if clean.is_empty() {
                "Edit file".to_string()
            } else {
                format!("Edit {}", short_path_label(clean))
            }
        }
        "write_file" => {
            if clean.is_empty() {
                "Write file".to_string()
            } else {
                format!("Write {}", short_path_label(clean))
            }
        }
        "grep_search" => {
            if clean.is_empty() {
                "Search workspace".to_string()
            } else {
                format!("Search \"{clean}\"")
            }
        }
        "run_command" => {
            if clean.is_empty() {
                "Run command".to_string()
            } else {
                format!("Run {}", truncate_chars(clean, 56))
            }
        }
        other => {
            if clean.is_empty() {
                other.to_string()
            } else {
                format!("{other} {}", truncate_chars(clean, 52))
            }
        }
    }
}

fn short_path_label(raw: &str) -> String {
    let (base_part, line_suffix) = match raw.rsplit_once(':') {
        Some((p, suffix))
            if suffix
                .chars()
                .all(|c| c.is_ascii_digit() || c == '-' || c == ',') =>
        {
            (p, Some(suffix))
        }
        _ => (raw, None),
    };
    let name = Path::new(base_part)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| base_part.to_string());
    match line_suffix {
        Some(suffix) => format!("{name}:{suffix}"),
        None => name,
    }
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max).collect();
    format!("{head}…")
}

/// Formats a measured duration for the step row.
pub fn format_duration(duration_ms: Option<u128>) -> String {
    match duration_ms {
        None => String::new(),
        Some(ms) if ms < 1_000 => format!("{ms} ms"),
        Some(ms) => format!("{:.2} s", ms as f64 / 1_000.0),
    }
}

/// Header summary line retained for diagnostics & unit tests.
pub fn card_header_text(
    tool_name: &str,
    summary: &str,
    status: ToolCardStatus,
    duration_ms: Option<u128>,
) -> String {
    let mut parts = vec![tool_name.to_string()];
    if !summary.trim().is_empty() {
        parts.push(summary.trim().to_string());
    }
    parts.push(tool_status_label(status).to_string());
    let duration = format_duration(duration_ms);
    if !duration.is_empty() {
        parts.push(duration);
    }
    parts.join(" · ")
}

type ToggleFn = std::rc::Rc<dyn Fn(usize, &mut Window, &mut App)>;
type CopyFn = std::rc::Rc<dyn Fn(String, &mut App)>;
type OpenFn = std::rc::Rc<dyn Fn(String, Option<u32>, &mut Window, &mut App)>;

struct TimelineRenderCtx<'a> {
    toggle: &'a ToggleFn,
    copy: &'a CopyFn,
    open: &'a OpenFn,
    tokens: &'a ThemeTokens,
    gpui_theme: &'a Theme,
}

/// Renders the centered virtualized conversation stream.
pub fn render(
    items: &[TimelineItem],
    state: Entity<MessageScrollerState>,
    on_toggle: impl Fn(usize, &mut Window, &mut App) + 'static,
    on_copy: impl Fn(String, &mut App) + 'static,
    on_open: impl Fn(String, Option<u32>, &mut Window, &mut App) + 'static,
    tokens: &ThemeTokens,
    gpui_theme: &Theme,
) -> impl IntoElement {
    let snapshot: Vec<TimelineItem> = items.to_vec();
    let toggle: ToggleFn = std::rc::Rc::new(on_toggle);
    let copy: CopyFn = std::rc::Rc::new(on_copy);
    let open: OpenFn = std::rc::Rc::new(on_open);
    let tokens = tokens.clone();
    let gpui_theme = gpui_theme.clone();

    div()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .child(
            MessageScroller::new("timeline", state, move |index, _window, _cx| {
                let Some(item) = snapshot.get(index) else {
                    return div().into_any_element();
                };
                let prev_is_tool = index > 0
                    && matches!(
                        snapshot.get(index - 1),
                        Some(TimelineItem::ToolCallCard { .. })
                    );
                let next_is_tool = matches!(
                    snapshot.get(index + 1),
                    Some(TimelineItem::ToolCallCard { .. })
                );
                let ctx = TimelineRenderCtx {
                    toggle: &toggle,
                    copy: &copy,
                    open: &open,
                    tokens: &tokens,
                    gpui_theme: &gpui_theme,
                };
                render_item(item, index, prev_is_tool, next_is_tool, &ctx)
            })
            .scrollbar(true)
            .jump_button(true)
            .with_jump_button_renderer(|button| button.label("↓ Jump to latest")),
        )
        .into_any_element()
}

fn render_item(
    item: &TimelineItem,
    index: usize,
    prev_is_tool: bool,
    next_is_tool: bool,
    ctx: &TimelineRenderCtx<'_>,
) -> gpui_kit::AnyElement {
    let toggle = ctx.toggle.clone();
    let copy = ctx.copy.clone();
    let open = ctx.open.clone();
    let tokens = ctx.tokens;
    let rich_style = text_view_style(tokens, ctx.gpui_theme);

    match item.clone() {
        TimelineItem::UserMessage { id, text } => {
            let value = text.clone();
            let copy_action = copy.clone();
            let bubble = div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .max_w(px(600.0))
                .px(px(16.0))
                .py(px(12.0))
                .rounded(px(USER_BUBBLE_RADIUS))
                .bg(tokens.user_bubble)
                .child(
                    div()
                        .text_size(px(TEXT_BODY_PX))
                        .line_height(rems(1.5))
                        .text_color(tokens.text_primary)
                        .child(
                            TextView::markdown(ElementId::Name(format!("user-{id}").into()), text)
                                .style(rich_style)
                                .selectable(true),
                        ),
                )
                .child(
                    div().flex().flex_row().justify_end().child(
                        Button::new(SharedString::from(format!("copy-user-{index}")))
                            .label("Copy")
                            .small()
                            .ghost()
                            .on_click(move |_, _, cx| copy_action(value.clone(), cx)),
                    ),
                );
            centered_row(
                tokens,
                index,
                px(MESSAGE_GAP / 2.0),
                px(MESSAGE_GAP / 2.0),
                div().flex().flex_row().justify_end().w_full().child(bubble),
            )
            .into_any_element()
        }
        TimelineItem::AssistantMessage {
            id,
            text,
            streaming,
            ..
        } => {
            let value = text.clone();
            let copy_msg = copy.clone();
            let surface_deep = tokens.surface_deep;
            let border = tokens.border;
            let text_secondary = tokens.text_secondary;
            let text_primary = tokens.text_primary;

            let mut view = TextView::markdown(
                ElementId::Name(format!("assistant-{id}").into()),
                text.clone(),
            )
            .style(rich_style)
            .selectable(true)
            .code_block_actions(move |code_block, _window, _cx| {
                let lang = code_block
                    .lang()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| SharedString::from("code"));
                let snippet = code_block.code().to_string();
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(surface_deep.opacity(0.9))
                    .border_1()
                    .border_color(border.opacity(0.55))
                    .child(
                        Label::new(lang)
                            .text_size(px(11.0))
                            .text_color(text_secondary),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "copy-code-{id}-{}",
                            snippet.len()
                        )))
                        .label("Copy")
                        .small()
                        .ghost()
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(snippet.clone()));
                        }),
                    )
            });

            if streaming {
                view = view.stream_fade(true);
            }

            let mut body = div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .w_full()
                .text_size(px(TEXT_BODY_PX))
                .line_height(rems(ASSISTANT_LINE_HEIGHT_REMS))
                .text_color(text_primary)
                .child(view);

            if streaming {
                body = body.child(
                    div().flex().flex_row().items_center().gap_2().child(
                        Label::new("Streaming…")
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(tokens.accent),
                    ),
                );
            } else if !value.trim().is_empty() {
                body = body.child(
                    div().flex().flex_row().justify_start().child(
                        Button::new(SharedString::from(format!("copy-assistant-{index}")))
                            .label("Copy")
                            .small()
                            .ghost()
                            .on_click(move |_, _, cx| copy_msg(value.clone(), cx)),
                    ),
                );
            }

            centered_row(
                tokens,
                index,
                px(MESSAGE_GAP / 2.0),
                px(MESSAGE_GAP / 2.0),
                body,
            )
            .into_any_element()
        }
        TimelineItem::SystemNotice { id, level, text } => {
            let color = match level {
                NoticeLevel::Info => tokens.text_secondary,
                NoticeLevel::Warning => tokens.status_approval,
                NoticeLevel::Error => tokens.status_error,
            };
            centered_row(
                tokens,
                index,
                px(8.0),
                px(8.0),
                div()
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(tokens.surface)
                    .border_1()
                    .border_color(color.opacity(0.45))
                    .text_size(px(TEXT_UI_PX))
                    .text_color(tokens.text_primary)
                    .child(
                        TextView::markdown(ElementId::Name(format!("notice-{id}").into()), text)
                            .style(rich_style)
                            .selectable(true),
                    ),
            )
            .into_any_element()
        }
        TimelineItem::ToolCallCard {
            call_id,
            tool_name,
            file_path,
            line,
            summary,
            arguments_pretty,
            status,
            expanded,
            duration_ms,
            output,
            command_output,
            command_output_truncated,
            ..
        } => {
            let verb_title = tool_verb_summary(&tool_name, &summary);
            let duration = format_duration(duration_ms);
            let accent = status_color(status, tokens);
            let glyph = tool_status_glyph(status);
            let open_target = file_path.clone().map(|path| (path, line));
            let card_id = call_id.clone();
            let hover_bg = tokens.hover;

            let step_bar = div()
                .id(SharedString::from(format!("step-{call_id}")))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .w_full()
                .h(px(TOOL_ROW_HEIGHT))
                .px(px(10.0))
                .rounded(px(ITEM_RADIUS))
                .cursor_pointer()
                .hover(move |style| style.bg(hover_bg))
                .on_click(move |_, window, cx| toggle(index, window, cx))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            Label::new(glyph)
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(accent),
                        )
                        .child(
                            div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                                Label::new(SharedString::from(verb_title))
                                    .text_size(px(TEXT_UI_PX))
                                    .text_color(tokens.text_secondary),
                            ),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .children(open_target.map(|(path, line)| {
                            let open = open.clone();
                            let button_id = SharedString::from(format!("open-{card_id}"));
                            Button::new(button_id)
                                .label("↗")
                                .small()
                                .ghost()
                                .tooltip("Open in Editor")
                                .on_click(move |_, window, cx| open(path.clone(), line, window, cx))
                        }))
                        .children((!duration.is_empty()).then(|| {
                            Label::new(SharedString::from(duration))
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(tokens.text_muted)
                        }))
                        .child(
                            Label::new(if expanded { "▾" } else { "▸" })
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(tokens.text_muted),
                        ),
                );

            let mut container = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .w_full()
                .child(step_bar);

            if expanded {
                let source = if arguments_pretty.trim().is_empty() {
                    "{}".to_string()
                } else {
                    arguments_pretty.clone()
                };
                let mut details = div()
                    .id(SharedString::from(format!("tool-detail-{call_id}")))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .w_full()
                    .max_h(px(260.0))
                    .overflow_y_scroll()
                    .p(px(10.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(tokens.surface_deep)
                    .border_1()
                    .border_color(tokens.border.opacity(0.6))
                    .text_size(px(TEXT_MONO_PX))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                Label::new("Arguments")
                                    .text_size(px(TEXT_SMALL_PX))
                                    .text_color(tokens.text_muted),
                            )
                            .child(
                                TextView::markdown(
                                    ElementId::Name(format!("args-{call_id}").into()),
                                    format!("```json\n{source}\n```"),
                                )
                                .style(rich_style.clone())
                                .selectable(true),
                            ),
                    );

                if !command_output.is_empty() {
                    let mut streamed = clamp_for_display(&command_output);
                    if command_output_truncated {
                        streamed.push_str("\n… [console output limit reached]");
                    }
                    details = details.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                Label::new("Console")
                                    .text_size(px(TEXT_SMALL_PX))
                                    .text_color(tokens.text_muted),
                            )
                            .child(
                                TextView::markdown(
                                    ElementId::Name(format!("console-{call_id}").into()),
                                    format!("```text\n{streamed}\n```"),
                                )
                                .style(rich_style.clone())
                                .selectable(true),
                            ),
                    );
                }

                if !output.trim().is_empty() {
                    details = details.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                Label::new("Output")
                                    .text_size(px(TEXT_SMALL_PX))
                                    .text_color(tokens.text_muted),
                            )
                            .child(
                                TextView::markdown(
                                    ElementId::Name(format!("result-{call_id}").into()),
                                    format!("```text\n{}\n```", clamp_for_display(&output)),
                                )
                                .style(rich_style)
                                .selectable(true),
                            ),
                    );
                }

                container = container.child(details);
            }

            let pt = if prev_is_tool {
                px(TOOL_STACK_GAP / 2.0)
            } else {
                px(6.0)
            };
            let pb = if next_is_tool {
                px(TOOL_STACK_GAP / 2.0)
            } else {
                px(8.0)
            };
            centered_row(tokens, index, pt, pb, container).into_any_element()
        }
        TimelineItem::ContextCompacted {
            id,
            before_messages,
            after_messages,
            summary_preview,
            expanded,
        } => {
            let arrow = if expanded { "▾" } else { "▸" };
            let pill_text = format!(
                "Context compacted · {before_messages} → {after_messages} messages {arrow}"
            );
            let mut block = div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.0))
                .w_full()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .w_full()
                        .child(div().flex_1().h(px(1.0)).bg(tokens.border.opacity(0.6)))
                        .child(
                            Button::new(SharedString::from(format!("compact-toggle-{id}")))
                                .label(SharedString::from(pill_text))
                                .small()
                                .ghost()
                                .rounded(px(PILL_RADIUS))
                                .aria_expanded(expanded)
                                .on_click(move |_, window, cx| toggle(index, window, cx)),
                        )
                        .child(div().flex_1().h(px(1.0)).bg(tokens.border.opacity(0.6))),
                );
            if expanded && !summary_preview.trim().is_empty() {
                block = block.child(
                    div()
                        .w_full()
                        .max_w(px(620.0))
                        .p(px(10.0))
                        .rounded(px(ITEM_RADIUS))
                        .bg(tokens.surface)
                        .border_1()
                        .border_color(tokens.border.opacity(0.6))
                        .text_size(px(TEXT_UI_PX))
                        .child(
                            TextView::markdown(
                                ElementId::Name(format!("compact-summary-{id}").into()),
                                summary_preview.clone(),
                            )
                            .style(rich_style)
                            .selectable(true),
                        ),
                );
            }
            centered_row(tokens, index, px(10.0), px(10.0), block).into_any_element()
        }
    }
}

fn centered_row(
    tokens: &ThemeTokens,
    index: usize,
    pad_top: gpui_kit::Pixels,
    pad_bottom: gpui_kit::Pixels,
    content: impl IntoElement,
) -> Stateful<gpui_kit::Div> {
    div()
        .id(ElementId::Name(SharedString::from(format!("row-{index}"))))
        .flex()
        .flex_col()
        .items_center()
        .w_full()
        .pt(pad_top)
        .pb(pad_bottom)
        .h_auto()
        .text_color(tokens.text_primary)
        .child(
            div()
                .flex()
                .flex_col()
                .w_full()
                .max_w(px(CONTENT_MAX_WIDTH))
                .px(px(CONTENT_PX))
                .child(content),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_keeps_short_payloads_untouched() {
        assert_eq!(clamp_for_display("hello"), "hello");
    }

    #[test]
    fn clamp_truncates_long_payloads_with_a_marker() {
        let long = "x".repeat(MAX_RENDERED_OUTPUT_CHARS + 10);
        let clamped = clamp_for_display(&long);
        assert!(clamped.ends_with("[display truncated]"));
        assert!(clamped.chars().count() < long.chars().count() + 40);
        assert!(clamped.starts_with(&"x".repeat(MAX_RENDERED_OUTPUT_CHARS)));
    }

    #[test]
    fn durations_switch_to_seconds() {
        assert_eq!(format_duration(None), "");
        assert_eq!(format_duration(Some(12)), "12 ms");
        assert_eq!(format_duration(Some(1_500)), "1.50 s");
    }

    #[test]
    fn tool_verb_summary_renders_natural_claude_step_phrases() {
        assert_eq!(
            tool_verb_summary("read_file", "crates/quench-core/src/runtime.rs:1-40"),
            "Read runtime.rs:1-40"
        );
        assert_eq!(
            tool_verb_summary("edit_file", "Cargo.toml"),
            "Edit Cargo.toml"
        );
        assert_eq!(
            tool_verb_summary("grep_search", "AgentEvent"),
            "Search \"AgentEvent\""
        );
        assert_eq!(
            tool_verb_summary("run_command", "cargo test --workspace"),
            "Run cargo test --workspace"
        );
    }

    #[test]
    fn header_joins_name_summary_status_and_duration() {
        let header = card_header_text(
            "read_file",
            "src/main.rs",
            ToolCardStatus::Succeeded,
            Some(42),
        );
        assert_eq!(header, "read_file · src/main.rs · succeeded · 42 ms");
        let header = card_header_text("run_command", "", ToolCardStatus::Running, None);
        assert_eq!(header, "run_command · running");
    }
}
