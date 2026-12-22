//! A compact progress strip for the agent's todo list.
//!
//! The `todo` tool replaces the entire list. The checklist derives its count and rows
//! from that one snapshot. Only the local disclosure and scroll position are UI state.
//!
//! Rendering rules that matter:
//!
//! * **Nothing renders when the list is empty** — the strip must not reserve space in a
//!   chat that never used the tool.
//! * **The in-progress item is always visible**, even when it falls outside
//!   [`MAX_VISIBLE_TODOS`], because that is the one row a reader is looking for.
//! * **Counts come from the list, not from separate state**, so the header can never
//!   disagree with the rows underneath it.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::{
    App, FontWeight, InteractiveElement as _, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px,
    relative,
};
use quench_core::{TodoItem, TodoStatus};

use crate::i18n::{self, Locale, TextKey};
use crate::icons::Icons;
use crate::theme::{CARD_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, ThemeTokens};

/// How many todo rows the strip shows before it collapses into "+N more".
pub const MAX_VISIBLE_TODOS: usize = 3;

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
    build_rows(todos, max, false)
}

fn build_rows(todos: &[TodoItem], max: usize, expanded: bool) -> (Vec<TodoRow>, usize) {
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
            text: if expanded {
                item.content.clone()
            } else {
                single_line(&item.content)
            },
            in_progress: item.status == TodoStatus::InProgress,
            completed: item.status == TodoStatus::Completed,
        })
        .collect();
    (rows, todos.len().saturating_sub(shown))
}

/// Collapses every whitespace run into one space so a row can never grow tall.
fn single_line(text: &str) -> String {
    // The list repaints while the agent is streaming. Never normalize or shape a
    // megabyte-long path for a 1-line summary; expanded rows keep the original.
    const PREVIEW: usize = 240;
    let mut chars = text.trim_start().chars();
    let mut out = String::with_capacity(64);
    let mut previous_space = false;
    for _ in 0..PREVIEW {
        let Some(ch) = chars.next() else {
            return out.trim_end().to_owned();
        };
        if ch.is_whitespace() {
            if !previous_space {
                out.push(' ');
            }
            previous_space = true;
        } else {
            out.push(ch);
            previous_space = false;
        }
    }
    if chars.next().is_some() {
        out.truncate(out.trim_end().len());
        out.push('…');
    }
    out
}

/// Header text such as `已完成 2/5` / `2/5 done`.
pub fn summary_label(locale: Locale, todos: &[TodoItem]) -> String {
    let done = todos
        .iter()
        .filter(|item| item.status == TodoStatus::Completed)
        .count();
    i18n::fmt_todo_summary(locale, done, todos.len())
}

pub(crate) struct TodoStrip<'a> {
    pub locale: Locale,
    pub todos: &'a [TodoItem],
    pub expanded: bool,
    pub summary_only: bool,
    pub turn_id: Option<quench_core::TurnId>,
    pub scope: u64,
    pub height: f32,
}

fn disclosure_label(locale: Locale, expanded: bool) -> &'static str {
    let (open, close) = match locale {
        Locale::ZhCn => ("展开任务明细", "收起任务明细"),
        Locale::ZhTw => ("展開任務明細", "收合任務明細"),
        Locale::Ja => ("すべてのタスクを表示", "タスクを折りたたむ"),
        Locale::Ko => ("작업 목록 펼치기", "작업 목록 접기"),
        Locale::De => ("Alle Aufgaben anzeigen", "Aufgaben einklappen"),
        Locale::Es => ("Ver todas las tareas", "Contraer la lista"),
        Locale::Fr => ("Afficher les tâches", "Réduire la liste"),
        Locale::PtBr => ("Ver todas as tarefas", "Recolher lista"),
        Locale::En => ("Show all tasks", "Collapse task details"),
    };
    if expanded { close } else { open }
}

/// This panel uses exactly the same gutters and custom reading width as the input capsule.
/// It does not read the desktop/window width to size itself: the parent is the actual chat lane.
pub(crate) fn render(
    props: TodoStrip<'_>,
    tokens: &ThemeTokens,
    toggle: impl Fn(&mut Window, &mut App) + Clone + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Option<gpui_kit::AnyElement> {
    let TodoStrip {
        locale,
        todos,
        expanded,
        summary_only,
        turn_id,
        scope,
        height,
    } = props;
    if todos.is_empty() {
        return None;
    }
    let total = todos.len();
    let done = todos
        .iter()
        .filter(|item| item.status == TodoStatus::Completed)
        .count();
    let max = if expanded {
        total
    } else if summary_only || done == total {
        0
    } else if height < 520. {
        1
    } else {
        MAX_VISIBLE_TODOS
    };
    let (rows, hidden) = build_rows(todos, max, expanded);
    let summary = i18n::fmt_todo_summary(locale, done, total);
    let accent = if done == total {
        tokens.status_ok
    } else {
        tokens.accent
    };
    let title = i18n::t(locale, TextKey::TodoStripTitle);
    let label = disclosure_label(locale, expanded);
    let compact = tokens.column_width < 330.;
    let counter = if compact {
        format!("{done}/{total}")
    } else {
        summary.clone()
    };
    let header_toggle = toggle.clone();
    let header = Button::new("todo-header")
        .ghost()
        .small()
        .tab_stop(true)
        .aria_expanded(expanded)
        .accessibility_label(SharedString::from(format!("{title}, {summary}, {label}")))
        .tooltip(label)
        .debug_selector(|| "todo-disclosure".into())
        .w_full()
        .min_w(px(0.))
        .h(tokens.ui_text(24.))
        .px(px(0.))
        .on_click(move |_, w, cx| header_toggle(w, cx))
        .child(
            div()
                .w_full()
                .min_w(px(0.))
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .child(if done == total {
                            Icons::circle_check(14., accent)
                        } else {
                            Icons::layers(14., accent)
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_primary)
                        .child(title),
                )
                .child(
                    div()
                        .debug_selector(|| format!("todo-count-{done}-{total}"))
                        .flex_none()
                        .whitespace_nowrap()
                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                        .text_color(if done == total {
                            tokens.status_ok
                        } else {
                            tokens.text_secondary
                        })
                        .child(SharedString::from(counter)),
                )
                .child(div().flex_none().flex().items_center().child(if expanded {
                    Icons::chevron_up(12., tokens.text_secondary)
                } else {
                    Icons::chevron_down(12., tokens.text_secondary)
                })),
        );
    let mut list = div()
        .id(("todo-list", scope))
        .debug_selector(|| "todo-list".into())
        .w_full()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap(px(3.))
        .overflow_x_hidden();
    for (index, row) in rows.into_iter().enumerate() {
        let glyph = if row.completed {
            Icons::check(11., tokens.status_ok).into_any_element()
        } else if row.in_progress {
            div()
                .size(px(7.))
                .rounded_full()
                .bg(accent)
                .into_any_element()
        } else {
            div()
                .size(px(7.))
                .rounded_full()
                .border_1()
                .border_color(tokens.text_muted)
                .into_any_element()
        };
        let line = tokens.ui_text(TEXT_SMALL_PX + 5.);
        list = list.child(
            div()
                .debug_selector(|| format!("todo-row-{index}"))
                .w_full()
                .min_w(px(0.))
                .max_w_full()
                .flex_none()
                .flex()
                .items_start()
                .gap(px(7.))
                .overflow_hidden()
                .child(
                    div()
                        .flex_none()
                        .h(line)
                        .w(px(14.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(glyph),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .line_height(line)
                        .text_color(if row.in_progress {
                            tokens.text_primary
                        } else if row.completed {
                            tokens.text_muted
                        } else {
                            tokens.text_secondary
                        })
                        .when(row.in_progress, |el| el.font_weight(FontWeight::MEDIUM))
                        .when(!expanded, |el| {
                            el.h(line).whitespace_nowrap().text_ellipsis()
                        })
                        .when(expanded, |el| el.whitespace_normal())
                        .child(SharedString::from(row.text)),
                ),
        );
    }
    let mut card = super::composer_column(tokens)
        .id("todo-card")
        .debug_selector(|| "todo-card".into())
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(4.))
        .px(px(10.))
        .py(px(6.))
        .overflow_hidden()
        .rounded(px(CARD_RADIUS))
        .bg(tokens.surface)
        .border_1()
        .border_color(tokens.border_subtle)
        .child(header)
        .child(
            div()
                .debug_selector(|| "todo-progress-track".into())
                .flex_none()
                .w_full()
                .h(px(3.))
                .rounded_full()
                .overflow_hidden()
                .bg(tokens.tile_deep)
                .child(
                    div()
                        .debug_selector(|| "todo-progress-fill".into())
                        .h_full()
                        .w(relative(done as f32 / total as f32))
                        .rounded_full()
                        .bg(accent),
                ),
        );
    if expanded {
        let scroll = window
            .use_keyed_state(
                SharedString::from(format!("todo-scroll-{scope}-{turn_id:?}")),
                cx,
                |_, _| gpui_kit::ScrollHandle::new(),
            )
            .read(cx)
            .clone();
        let keyboard = scroll.clone();
        let focus = window
            .use_keyed_state(
                SharedString::from(format!("todo-list-focus-{scope}-{turn_id:?}")),
                cx,
                |_, cx| cx.focus_handle(),
            )
            .read(cx)
            .clone();
        card = card.child(
            div()
                .relative()
                .w_full()
                .min_w(px(0.))
                .overflow_hidden()
                .child(
                    list.max_h(px((height * 0.25).clamp(68., 220.)))
                        .overflow_y_scroll()
                        .track_scroll(&scroll)
                        .track_focus(&focus)
                        .tab_index(0)
                        .on_key_down(move |event, w, cx| {
                            if event.keystroke.modifiers.modified() {
                                return;
                            }
                            let offset = keyboard.offset();
                            let limit = keyboard.max_offset().y;
                            let page = keyboard.bounds().size.height;
                            let y = match event.keystroke.key.as_str() {
                                "home" => px(0.),
                                "end" => -limit,
                                "pageup" => offset.y + page,
                                "pagedown" => offset.y - page,
                                "up" => offset.y + px(24.),
                                "down" => offset.y - px(24.),
                                _ => return,
                            };
                            keyboard.set_offset(gpui_kit::point(offset.x, y.clamp(-limit, px(0.))));
                            w.refresh();
                            cx.stop_propagation();
                        })
                        .pr(px(12.)),
                )
                .child(
                    gpui_kit::base::Scrollbar::vertical(&scroll)
                        .id(("todo-scrollbar", scope))
                        .mode(gpui_kit::base::ScrollbarMode::Always),
                ),
        );
    } else if max > 0 {
        card = card.child(list);
        if hidden > 0 {
            let hint = SharedString::from(i18n::fmt_todo_hidden(locale, hidden));
            card = card.child(
                div().flex().items_center().child(
                    Button::new("todo-more")
                        .debug_selector(|| "todo-more".into())
                        .ghost()
                        .xsmall()
                        .tab_stop(true)
                        .aria_expanded(false)
                        .tooltip(label)
                        .accessibility_label(SharedString::from(format!("{hint}, {label}")))
                        .label(hint)
                        .text_color(tokens.accent)
                        .on_click(move |_, w, cx| toggle(w, cx)),
                ),
            );
        }
    }
    Some(
        super::composer_lane()
            .flex_none()
            .pb(px(2.))
            .overflow_x_hidden()
            .child(card)
            .into_any_element(),
    )
}

#[cfg(all(test, feature = "ui-test-support"))]
#[path = "todo_strip_window_tests.rs"]
mod window_tests;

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
    fn a_long_summary_is_bounded_but_the_expanded_body_is_not_truncated() {
        let full = format!("当前项\\n{}", "多字符🙂".repeat(1_000));
        let todos = vec![item(&full, TodoStatus::InProgress)];
        assert!(visible_rows(&todos, 1).0[0].text.chars().count() <= 241);
        assert_eq!(build_rows(&todos, 1, true).0[0].text, full);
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
