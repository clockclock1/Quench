//! A compact progress strip for the agent's todo list.
//!
//! The `todo` tool replaces the whole list on every call, so this view is a pure function of
//! [`quench_core::TodoItem`]s. It stays above the composer where a full timeline card would
//! push the conversation out of view.
//!
//! Rendering rules that matter:
//!
//! * **Nothing renders when the list is empty** — the strip must not reserve space in a
//!   chat that never used the tool.
//! * **The in-progress item is always visible**, even when it falls outside
//!   [`MAX_VISIBLE_TODOS`], because that is the one row a reader is looking for.
//! * **Counts come from the list, not from separate state**, so the header can never
//!   disagree with the rows underneath it.

use gpui_kit::AnimationExt as _;
use gpui_kit::component::label::Label;
use gpui_kit::{
    FontWeight, IntoElement, ParentElement, SharedString, Styled, div, prelude::FluentBuilder as _,
    px, relative,
};
use quench_core::{TodoItem, TodoStatus};

use crate::i18n::{self, Locale, TextKey};
use crate::icons::Icons;
use crate::theme::{CARD_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, ThemeTokens};

/// How many todo rows the strip shows before it collapses into "+N more".
pub const MAX_VISIBLE_TODOS: usize = 4;

/// One row of the strip: the marker, the text and the colour it is drawn in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoRow {
    /// `[ ]` / `[~]` / `[x]`.
    pub marker: String,
    /// Item text, single line.
    pub text: String,
    /// Whether the row is the one currently being worked on.
    pub in_progress: bool,
    /// Whether the row is finished.
    pub completed: bool,
}

/// Builds the visible rows plus the count of rows that did not fit.
///
/// Pending rows are shown before completed ones so finished work scrolls away instead of
/// crowding out what is left, and the in-progress row is always included.
pub fn visible_rows(todos: &[TodoItem], max: usize) -> (Vec<TodoRow>, usize) {
    if todos.is_empty() || max == 0 {
        return (Vec::new(), todos.len());
    }

    // Stable order: in-progress, pending, completed — each in original order.
    let rank = |status: TodoStatus| match status {
        TodoStatus::InProgress => 0,
        TodoStatus::Pending => 1,
        TodoStatus::Completed => 2,
    };
    let mut ordered: Vec<&TodoItem> = todos.iter().collect();
    ordered.sort_by_key(|item| rank(item.status));

    let shown = ordered.len().min(max);
    let rows = ordered
        .into_iter()
        .take(shown)
        .map(|item| TodoRow {
            marker: item.status.marker().to_string(),
            text: single_line(&item.content),
            in_progress: item.status == TodoStatus::InProgress,
            completed: item.status == TodoStatus::Completed,
        })
        .collect();
    (rows, todos.len().saturating_sub(shown))
}

/// Collapses every whitespace run into one space so a row can never grow tall.
fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Header text such as `已完成 2/5` / `2/5 done`.
pub fn summary_label(locale: Locale, todos: &[TodoItem]) -> String {
    let done = todos
        .iter()
        .filter(|item| item.status == TodoStatus::Completed)
        .count();
    i18n::fmt_todo_summary(locale, done, todos.len())
}

/// Renders the strip, or `None` when there is nothing to show.
pub fn render(
    locale: Locale,
    todos: &[TodoItem],
    tokens: &ThemeTokens,
) -> Option<gpui_kit::AnyElement> {
    if todos.is_empty() {
        return None;
    }
    let (rows, hidden) = visible_rows(todos, MAX_VISIBLE_TODOS);
    let summary = summary_label(locale, todos);
    let done = todos
        .iter()
        .filter(|item| item.status == TodoStatus::Completed)
        .count();
    let ratio = (done as f32 / todos.len().max(1) as f32).clamp(0.0, 1.0);

    let mut list = div().flex().flex_col().gap(px(4.0)).w_full();
    for (idx, row) in rows.iter().enumerate() {
        let color = if row.in_progress {
            tokens.text_primary
        } else if row.completed {
            tokens.text_muted
        } else {
            tokens.text_secondary
        };
        let glyph = if row.completed {
            Icons::check(12.0, tokens.status_ok).into_any_element()
        } else if row.in_progress {
            div()
                .flex_none()
                .size(px(7.0))
                .rounded_full()
                .bg(tokens.accent)
                .with_animation(
                    SharedString::from(format!("todo-pulse-{idx}")),
                    crate::motion::pulse(),
                    |el, p| el.opacity(p),
                )
                .into_any_element()
        } else {
            div()
                .flex_none()
                .size(px(7.0))
                .rounded_full()
                .border_1()
                .border_color(tokens.text_muted)
                .into_any_element()
        };
        let text = row.text.clone();
        list = list.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(7.0))
                .w_full()
                .overflow_hidden()
                .child(
                    div()
                        .flex_none()
                        .w(px(14.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(glyph),
                )
                .child(
                    div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                        Label::new(SharedString::from(text))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .when(row.in_progress, |el| el.font_weight(FontWeight::MEDIUM))
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(color),
                    ),
                ),
        );
    }

    Some(
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .mx(px(16.0))
            .mb(px(6.0))
            .px(px(12.0))
            .py(px(9.0))
            .rounded(px(CARD_RADIUS))
            .bg(tokens.surface)
            .border_1()
            .border_color(tokens.border_subtle)
            .shadow(tokens.shadow_card())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .w_full()
                    .child(
                        Label::new(SharedString::from(i18n::t(locale, TextKey::TodoStripTitle)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(tokens.text_primary),
                    )
                    .child(
                        Label::new(SharedString::from(summary))
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(3.0))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(tokens.surface_deep)
                    .child(div().h_full().w(relative(ratio)).rounded_full().bg(
                        if done == todos.len() {
                            tokens.status_ok
                        } else {
                            tokens.accent
                        },
                    )),
            )
            .child(list)
            .when(hidden > 0, |this| {
                this.child(
                    Label::new(SharedString::from(i18n::fmt_todo_hidden(locale, hidden)))
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted),
                )
            })
            .with_animation("todo-strip-in", crate::motion::pop_in(), |el, p| {
                el.opacity(crate::motion::fade(p))
                    .mt(px(crate::motion::slide_up(p, 5.0)))
            })
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(content: &str, status: TodoStatus) -> TodoItem {
        TodoItem {
            content: content.to_string(),
            status,
        }
    }

    #[test]
    fn an_empty_list_renders_nothing() {
        let (rows, hidden) = visible_rows(&[], MAX_VISIBLE_TODOS);
        assert!(rows.is_empty());
        assert_eq!(hidden, 0);
    }

    #[test]
    fn the_in_progress_row_always_survives_the_cap() {
        let todos = vec![
            item("done a", TodoStatus::Completed),
            item("done b", TodoStatus::Completed),
            item("done c", TodoStatus::Completed),
            item("working", TodoStatus::InProgress),
        ];
        let (rows, hidden) = visible_rows(&todos, 1);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, "working");
        assert!(rows[0].in_progress);
        assert_eq!(hidden, 3);
    }

    #[test]
    fn pending_rows_are_shown_before_finished_ones() {
        let todos = vec![
            item("finished", TodoStatus::Completed),
            item("next up", TodoStatus::Pending),
        ];
        let (rows, hidden) = visible_rows(&todos, 2);
        assert_eq!(hidden, 0);
        assert_eq!(rows[0].text, "next up");
        assert_eq!(rows[1].text, "finished");
    }

    #[test]
    fn rows_stay_on_a_single_line() {
        let todos = vec![item("first\nsecond\tthird", TodoStatus::Pending)];
        let (rows, _) = visible_rows(&todos, MAX_VISIBLE_TODOS);
        assert_eq!(rows[0].text, "first second third");
    }

    #[test]
    fn markers_follow_the_status() {
        let todos = vec![
            item("a", TodoStatus::Pending),
            item("b", TodoStatus::InProgress),
            item("c", TodoStatus::Completed),
        ];
        let (rows, _) = visible_rows(&todos, MAX_VISIBLE_TODOS);
        assert_eq!(rows[0].marker, "[~]");
        assert!(rows[0].in_progress);
        assert_eq!(rows[1].marker, "[ ]");
        assert_eq!(rows[2].marker, "[x]");
        assert!(rows[2].completed);
    }

    #[test]
    fn zero_capacity_hides_everything_without_panicking() {
        let todos = vec![item("a", TodoStatus::Pending)];
        let (rows, hidden) = visible_rows(&todos, 0);
        assert!(rows.is_empty());
        assert_eq!(hidden, 1);
    }

    #[test]
    fn the_summary_counts_only_completed_items() {
        for locale in crate::i18n::ALL_LOCALES {
            let todos = vec![
                item("a", TodoStatus::Completed),
                item("b", TodoStatus::Pending),
                item("c", TodoStatus::Completed),
            ];
            let label = summary_label(locale, &todos);
            assert!(label.contains('2'), "{locale:?}: {label}");
            assert!(label.contains('3'), "{locale:?}: {label}");
        }
    }
}
