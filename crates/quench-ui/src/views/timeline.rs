//! Region 2 — the main conversation stream.
//!
//! Backed by [`MessageScroller`]'s virtual list (`ListState` + `FollowMode::Tail`), so a very
//! long transcript costs only the visible rows. Assistant and user text goes through
//! [`TextView::markdown`] (streaming-safe, mouse-selectable, Ctrl+C works natively); tool calls
//! render as collapsible cards.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::text::TextView;
use gpui_kit::component::theme::Theme;
use gpui_kit::{
    App, ElementId, Entity, InteractiveElement as _, IntoElement, ParentElement, SharedString,
    Stateful, Styled, Window, div, px,
};

use crate::state::{NoticeLevel, TimelineItem, ToolCardStatus};
use crate::views::status_color;

/// Longest tool output rendered inside an expanded card before it is clamped.
///
/// Keeps a pathological tool result from laying out megabytes of text in one frame; the full
/// value still lives in [`crate::state::AppState`] and can be copied from the truncated view.
pub const MAX_RENDERED_OUTPUT_CHARS: usize = 16 * 1024;

/// Clamps a tool payload for display, appending a marker when it had to shrink.
pub fn clamp_for_display(text: &str) -> String {
    if text.chars().count() <= MAX_RENDERED_OUTPUT_CHARS {
        return text.to_string();
    }
    let kept: String = text.chars().take(MAX_RENDERED_OUTPUT_CHARS).collect();
    format!("{kept}\n… [display truncated]")
}

/// Status pill text used by the tool card header.
pub fn tool_status_label(status: ToolCardStatus) -> &'static str {
    status.label()
}

/// Formats a measured duration for the card header.
pub fn format_duration(duration_ms: Option<u128>) -> String {
    match duration_ms {
        None => String::new(),
        Some(ms) if ms < 1_000 => format!("{ms} ms"),
        Some(ms) => format!("{:.2} s", ms as f64 / 1_000.0),
    }
}

/// Header summary line of a tool card: `name · summary · status · duration`.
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

/// Renders the conversation stream.
///
/// `on_toggle` receives the index of the item whose card header was clicked; the app mutates
/// [`crate::state::AppState`] and repaints. `on_copy` receives the text to place on the
/// clipboard.
pub fn render(
    items: &[TimelineItem],
    state: Entity<MessageScrollerState>,
    on_toggle: impl Fn(usize, &mut Window, &mut App) + 'static,
    on_copy: impl Fn(String, &mut App) + 'static,
    on_open: impl Fn(String, Option<u32>, &mut Window, &mut App) + 'static,
    theme: &Theme,
) -> impl IntoElement {
    if items.is_empty() {
        return empty_state(theme).into_any_element();
    }

    let snapshot: Vec<TimelineItem> = items.to_vec();
    let toggle = std::rc::Rc::new(on_toggle);
    let copy = std::rc::Rc::new(on_copy);
    let open = std::rc::Rc::new(on_open);
    let theme = theme.clone();

    div()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .child(
            MessageScroller::new("timeline", state, move |index, _window, _cx| {
                let Some(item) = snapshot.get(index) else {
                    return div().into_any_element();
                };
                render_item(
                    item,
                    index,
                    toggle.clone(),
                    copy.clone(),
                    open.clone(),
                    &theme,
                )
            })
            .scrollbar(true)
            .jump_button(true)
            .with_jump_button_renderer(|button| button.label("回到底部")),
        )
        .into_any_element()
}

/// Shown before the first message.
fn empty_state(theme: &Theme) -> impl IntoElement {
    let theme = theme.clone();
    div()
        .flex()
        .flex_col()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .p(px(24.0))
        .child(Label::new("Quench").text_xl())
        .child(
            Label::new("Ask for a change: read, edit or run commands in this workspace.")
                .text_sm()
                .text_color(theme.muted_foreground),
        )
}

type ToggleFn = std::rc::Rc<dyn Fn(usize, &mut Window, &mut App)>;
type CopyFn = std::rc::Rc<dyn Fn(String, &mut App)>;
type OpenFn = std::rc::Rc<dyn Fn(String, Option<u32>, &mut Window, &mut App)>;

/// One row of the virtual list.
fn render_item(
    item: &TimelineItem,
    index: usize,
    toggle: ToggleFn,
    copy: CopyFn,
    open: OpenFn,
    theme: &Theme,
) -> gpui_kit::AnyElement {
    match item.clone() {
        TimelineItem::UserMessage { id, text } => {
            let value = text.clone();
            let body = div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    Label::new("You")
                        .text_xs()
                        .text_color(theme.muted_foreground),
                )
                .child(
                    TextView::markdown(ElementId::Name(format!("user-{id}").into()), text)
                        .selectable(true),
                )
                .child(
                    Button::new(SharedString::from(format!("copy-user-{index}")))
                        .label("Copy")
                        .small()
                        .ghost()
                        .on_click(move |_, _, cx| copy(value.clone(), cx)),
                );
            row(theme, index, body).into_any_element()
        }
        TimelineItem::AssistantMessage {
            id,
            text,
            streaming,
            ..
        } => {
            let value = text.clone();
            let mut view = TextView::markdown(
                ElementId::Name(format!("assistant-{id}").into()),
                text.clone(),
            )
            .selectable(true);
            if streaming {
                view = view.stream_fade(true);
            }
            let mut label = Label::new(if streaming {
                "Quench · streaming"
            } else {
                "Quench"
            })
            .text_xs()
            .text_color(theme.muted_foreground);
            if streaming {
                label = label.text_color(theme.primary);
            }
            let body = div()
                .flex()
                .flex_col()
                .gap_1()
                .child(label)
                .child(view)
                .child(
                    Button::new(SharedString::from(format!("copy-assistant-{index}")))
                        .label("Copy")
                        .small()
                        .ghost()
                        .on_click(move |_, _, cx| copy(value.clone(), cx)),
                );
            row(theme, index, body).into_any_element()
        }
        TimelineItem::SystemNotice { id, level, text } => {
            let color = match level {
                NoticeLevel::Info => theme.info,
                NoticeLevel::Warning => theme.warning,
                NoticeLevel::Error => theme.danger,
            };
            row(
                theme,
                index,
                div()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(color)
                    .child(
                        TextView::markdown(ElementId::Name(format!("notice-{id}").into()), text)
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
            let header = card_header_text(&tool_name, &summary, status, duration_ms);
            let accent = status_color(status);
            // File tools carry the path they target, so the card can offer "Open in Editor".
            let open_target = file_path.clone().map(|path| (path, line));
            let card_id = call_id.clone();
            let mut card = div()
                .flex()
                .flex_col()
                .gap_2()
                .p(px(10.0))
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .bg(theme.muted)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            Button::new(SharedString::from(format!("toggle-{call_id}")))
                                .label(SharedString::from(format!(
                                    "{} {header}",
                                    if expanded { "▾" } else { "▸" }
                                )))
                                .small()
                                .ghost()
                                .aria_expanded(expanded)
                                .on_click(move |_, window, cx| toggle(index, window, cx)),
                        )
                        .children(open_target.map(|(path, line)| {
                            let open = open.clone();
                            let button_id = SharedString::from(format!("open-{card_id}"));
                            Button::new(button_id)
                                .label("Open in Editor")
                                .small()
                                .ghost()
                                .on_click(move |_, window, cx| open(path.clone(), line, window, cx))
                        }))
                        .child(div().flex_none().size(px(8.0)).rounded_full().bg(accent)),
                );

            if expanded {
                let source = if arguments_pretty.trim().is_empty() {
                    "{}".to_string()
                } else {
                    arguments_pretty.clone()
                };
                card = card.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            Label::new("arguments")
                                .text_xs()
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            TextView::markdown(
                                ElementId::Name(format!("args-{call_id}").into()),
                                format!("```json\n{source}\n```"),
                            )
                            .selectable(true),
                        ),
                );

                if !command_output.is_empty() {
                    let mut streamed = clamp_for_display(&command_output);
                    if command_output_truncated {
                        streamed.push_str("\n… [console output limit reached]");
                    }
                    card = card.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                Label::new("console")
                                    .text_xs()
                                    .text_color(theme.muted_foreground),
                            )
                            .child(
                                TextView::markdown(
                                    ElementId::Name(format!("console-{call_id}").into()),
                                    format!("```text\n{streamed}\n```"),
                                )
                                .selectable(true),
                            ),
                    );
                }

                if !output.trim().is_empty() {
                    card = card.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                Label::new("result")
                                    .text_xs()
                                    .text_color(theme.muted_foreground),
                            )
                            .child(
                                TextView::markdown(
                                    ElementId::Name(format!("result-{call_id}").into()),
                                    format!("```text\n{}\n```", clamp_for_display(&output)),
                                )
                                .selectable(true),
                            ),
                    );
                }
            }

            row(theme, index, card).into_any_element()
        }
        TimelineItem::ContextCompacted {
            id,
            before_messages,
            after_messages,
            summary_preview,
            expanded,
        } => {
            let label = if expanded { "▾" } else { "▸" };
            let mut card = div()
                .flex()
                .flex_col()
                .gap_1()
                .p(px(8.0))
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .child(
                    Button::new(SharedString::from(format!("compact-toggle-{id}")))
                        .label(SharedString::from(format!(
                            "{label} context compacted · {before_messages} → {after_messages} messages"
                        )))
                        .small()
                        .ghost()
                        .aria_expanded(expanded)
                        .on_click(move |_, window, cx| toggle(index, window, cx)),
                );
            if expanded && !summary_preview.trim().is_empty() {
                card = card.child(
                    TextView::markdown(
                        ElementId::Name(format!("compact-summary-{id}").into()),
                        summary_preview.clone(),
                    )
                    .selectable(true),
                );
            }
            row(
                theme,
                index,
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .items_center()
                    .child(div().w_full().max_w(px(560.0)).child(card)),
            )
            .into_any_element()
        }
    }
}

/// Common row chrome: full width, horizontal padding and a stable element id.
fn row(theme: &Theme, index: usize, content: impl IntoElement) -> Stateful<gpui_kit::Div> {
    div()
        .id(ElementId::Name(SharedString::from(format!("row-{index}"))))
        .flex()
        .flex_col()
        .w_full()
        .px(px(16.0))
        .py(px(8.0))
        .child(content)
        .h_auto()
        .text_color(theme.foreground)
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
