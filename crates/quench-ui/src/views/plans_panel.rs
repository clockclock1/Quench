//! Plan-artifact panel: every plan Quench saved for this workspace, with preview and actions.
//!
//! Plan mode writes its deliverable to `<workspace>/.quench/plans/<session>-turn-<n>.md`
//! (see `quench_core::plans`). Without this panel that document is invisible: the reader has to
//! find the directory by hand and the plan cannot be handed back to the agent. The panel lists
//! the artifacts with a relative age and size, shows the raw Markdown of the selected one, and
//! offers the two things a plan is for:
//!
//! * **Reopen** — put the plan back in the composer so it can be edited or extended;
//! * **Execute** — start a fresh session whose first message is the plan.
//!
//! The panel renders plain text through a monospace block on purpose: no Markdown renderer is
//! introduced, so the plan is shown exactly as it was persisted.

use std::rc::Rc;

use gpui_kit::AnimationExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::{
    App, InteractiveElement as _, IntoElement, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px, rems,
};

use crate::i18n::{Locale, TextKey, t};
use crate::icons::Icons;
use crate::state::{PlanEntry, plan_age_label, plan_size_label};
use crate::theme::{
    CARD_RADIUS, ITEM_RADIUS, MODAL_RADIUS, MONO_LINE_HEIGHT_REMS, TEXT_MICRO_PX, TEXT_MONO_PX,
    TEXT_SMALL_PX, TEXT_UI_PX, ThemeTokens,
};

/// Panel width including the list column.
const PANEL_WIDTH: f32 = 760.0;
/// List column width.
const LIST_WIDTH: f32 = 280.0;
/// Tallest the preview body may grow before it scrolls.
const PREVIEW_MAX_HEIGHT: f32 = 360.0;
/// Tallest the plan list may grow before it scrolls.
const LIST_MAX_HEIGHT: f32 = 400.0;

/// Callback for panel actions that need no payload.
type VoidHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Callback invoked with the workspace-relative path of a plan row.
type PlanHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// Actions the plan panel reports user intents through.
#[derive(Clone, Default)]
pub struct PlansPanelActions {
    /// Dismisses the panel (scrim click or the close button).
    pub close: Option<VoidHandler>,
    /// Loads one plan body into the preview.
    pub select: Option<PlanHandler>,
    /// Fills the composer with the previewed plan body.
    pub reopen: Option<VoidHandler>,
    /// Starts a fresh session whose first user message is the previewed plan body.
    pub execute: Option<VoidHandler>,
}

/// One-line metadata shown under a plan title (`5m · 1.2 KB`).
pub fn plan_row_meta(entry: &PlanEntry, now_ms: u64) -> String {
    format!(
        "{} · {}",
        plan_age_label(entry.modified_ms, now_ms),
        plan_size_label(entry.bytes)
    )
}

/// Renders the plan-artifact panel over a dark scrim.
pub fn render(
    locale: Locale,
    plans: &[PlanEntry],
    open_plan: Option<&(String, String)>,
    error: Option<&str>,
    now_ms: u64,
    actions: PlansPanelActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let close_scrim = actions.close.clone();
    let close_btn = actions.close.clone();

    let mut list = div()
        .id("plan-list")
        .flex()
        .flex_col()
        .gap(px(2.0))
        .w_full()
        .max_h(px(LIST_MAX_HEIGHT))
        .overflow_y_scroll();

    if plans.is_empty() {
        list = list.child(
            div().px(px(10.0)).py(px(10.0)).child(
                Label::new(t(locale, TextKey::PlansEmpty))
                    .id("plan-empty")
                    .whitespace_normal()
                    .text_size(px(TEXT_SMALL_PX))
                    .text_color(tokens.text_muted),
            ),
        );
    }

    for (index, entry) in plans.iter().enumerate() {
        let selected = open_plan.is_some_and(|(title, _)| title == &entry.title);
        let select = actions.select.clone();
        let path = entry.path.clone();
        let hover_bg = if selected {
            tokens.active
        } else {
            tokens.hover
        };
        list = list.child(
            div()
                .id(SharedString::from(format!("plan-row-{index}")))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .w_full()
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(ITEM_RADIUS))
                .bg(if selected {
                    tokens.active
                } else {
                    tokens.sidebar
                })
                .hover(move |style| style.bg(hover_bg))
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    if let Some(select) = &select {
                        select(path.clone(), window, cx);
                    }
                })
                .child(
                    Label::new(SharedString::from(entry.title.clone()))
                        .id(SharedString::from(format!("plan-title-{index}")))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(TEXT_UI_PX))
                        .text_color(if selected {
                            tokens.text_primary
                        } else {
                            tokens.text_secondary
                        }),
                )
                .child(
                    Label::new(SharedString::from(plan_row_meta(entry, now_ms)))
                        .id(SharedString::from(format!("plan-meta-{index}")))
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted),
                ),
        );
    }

    let preview = match open_plan {
        Some((title, body)) => {
            let reopen = actions.reopen.clone();
            let execute = actions.execute.clone();
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .flex_1()
                .min_w(px(0.0))
                .child(
                    Label::new(SharedString::from(title.clone()))
                        .id("plan-preview-title")
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(
                            super::controls::form_action(Button::new("plan-reopen"), tokens)
                                .label(t(locale, TextKey::PlansReopen))
                                .icon(Icons::pencil(13.0, tokens.accent_fg))
                                .primary()
                                .on_click(move |_, window, cx| {
                                    if let Some(reopen) = &reopen {
                                        reopen(window, cx);
                                    }
                                }),
                        )
                        .child(
                            super::controls::form_action(Button::new("plan-execute"), tokens)
                                .label(t(locale, TextKey::PlansExecute))
                                .icon(Icons::send(12.0, tokens.text_primary))
                                .secondary()
                                .on_click(move |_, window, cx| {
                                    if let Some(execute) = &execute {
                                        execute(window, cx);
                                    }
                                }),
                        ),
                )
                .child(
                    div()
                        .id("plan-preview-body")
                        .w_full()
                        .max_h(px(PREVIEW_MAX_HEIGHT))
                        .overflow_y_scroll()
                        .p(px(crate::theme::FORM_ROW_GAP))
                        .rounded(px(ITEM_RADIUS))
                        .bg(tokens.canvas)
                        .border_1()
                        .border_color(tokens.border)
                        .text_size(px(TEXT_MONO_PX))
                        .line_height(rems(MONO_LINE_HEIGHT_REMS))
                        .text_color(tokens.text_secondary)
                        .whitespace_normal()
                        .child(SharedString::from(body.clone())),
                )
                .into_any_element()
        }
        None => {
            let (label, color) = match error {
                Some(message) => (message.to_string(), tokens.status_error),
                None => (
                    t(locale, TextKey::PlansSelectHint).to_string(),
                    tokens.text_muted,
                ),
            };
            div()
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .items_start()
                .child(
                    Label::new(SharedString::from(label))
                        .id("plan-preview-hint")
                        .whitespace_normal()
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(color),
                )
                .into_any_element()
        }
    };

    div()
        .id("plans-panel")
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_start()
        .justify_center()
        .pt(px(48.0))
        .pb(px(16.0))
        .px(px(16.0))
        .bg(tokens.scrim)
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            if let Some(close) = &close_scrim {
                close(window, cx);
            }
        })
        .child(
            div()
                .id("plans-sheet")
                .flex()
                .flex_col()
                .gap(px(crate::theme::FORM_ROW_GAP))
                .w_full()
                .max_w(px(PANEL_WIDTH))
                .max_h_full()
                .overflow_y_scroll()
                .p(px(crate::theme::FORM_CARD_PADDING))
                .rounded(px(MODAL_RADIUS))
                .bg(tokens.surface)
                .border_1()
                .border_color(tokens.border)
                .shadow(tokens.shadow_dialog())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .pb(px(8.0))
                        .border_b_1()
                        .border_color(tokens.border)
                        .child(Icons::files(14.0, tokens.text_secondary))
                        .child(
                            div().flex_1().min_w(px(0.0)).child(
                                Label::new(t(locale, TextKey::PlansTitle))
                                    .id("plans-title")
                                    .text_size(px(TEXT_UI_PX))
                                    .text_color(tokens.text_primary),
                            ),
                        )
                        .child(
                            Button::new("plans-close")
                                .w(px(crate::theme::CONTROL_COMPACT_PX))
                                .h(px(crate::theme::CONTROL_COMPACT_PX))
                                .icon(Icons::close(13.0, tokens.text_secondary))
                                .ghost()
                                .rounded(px(CARD_RADIUS))
                                .tooltip(t(locale, TextKey::CloseTip))
                                .on_click(move |_, window, cx| {
                                    if let Some(close) = &close_btn {
                                        close(window, cx);
                                    }
                                }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(12.0))
                        .w_full()
                        .child(div().flex_none().w(px(LIST_WIDTH)).child(list))
                        .child(preview),
                )
                .with_animation("plans-sheet-in", crate::motion::surface_in(), |el, p| {
                    el.opacity(crate::motion::settle_opacity(p))
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_meta_combines_age_and_size() {
        let entry = PlanEntry {
            title: "Add the panel".to_string(),
            path: ".quench/plans/s-1-turn-003.md".to_string(),
            modified_ms: 1_700_000_000_000,
            bytes: 2048,
        };
        assert_eq!(
            plan_row_meta(&entry, 1_700_000_000_000),
            "now · 2 KB",
            "a fresh artifact reads as just saved"
        );
        assert_eq!(
            plan_row_meta(&entry, 1_700_000_000_000 + 5 * 60_000),
            "5m · 2 KB"
        );
        assert_eq!(
            plan_row_meta(&entry, 1_700_000_000_000 + 3 * 3_600_000),
            "3h · 2 KB"
        );
    }
}
