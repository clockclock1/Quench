//! The `F1` keyboard-shortcut cheat sheet.
//!
//! Rows come from [`crate::shortcuts::SHORTCUTS`], the same table a unit test
//! checks against the live `KeyBinding` list in `app.rs`, so the sheet can only
//! ever describe shortcuts the workbench really binds.

use crate::views::controls::FocusVisibleButton as _;
use std::rc::Rc;

use gpui_kit::AnimationExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::{
    App, InteractiveElement as _, IntoElement, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};

use crate::i18n::{TextKey, t};
use crate::icons::Icons;
use crate::shortcuts::{
    EMERGENCY_STOP_ID, SHORTCUT_GROUPS, configured_keystroke, pretty_keystroke, shortcuts_in,
};
use crate::state::WorkbenchState;
use crate::theme::{
    CARD_RADIUS, ITEM_RADIUS, MODAL_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, TEXT_UI_PX, ThemeTokens,
};

type VoidHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Actions emitted by the shortcut cheat sheet.
#[derive(Clone, Default)]
pub struct ShortcutsOverlayActions {
    /// Dismisses the sheet (scrim click or the close button).
    pub close: Option<VoidHandler>,
}

/// Renders the centered shortcut sheet over a dark scrim.
pub fn render(
    workbench: &WorkbenchState,
    actions: ShortcutsOverlayActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let close_scrim = actions.close.clone();
    let close_btn = actions.close.clone();
    let locale = workbench.locale;

    let mut sections = div()
        .id("shortcuts-scroll")
        .flex()
        .flex_1()
        .min_h(px(0.0))
        .flex_col()
        .gap(px(10.0))
        .overflow_y_scroll();
    for group in SHORTCUT_GROUPS {
        let mut rows = div().flex().flex_col().gap(px(2.0));
        for shortcut in shortcuts_in(group) {
            let settings = &workbench.settings;
            let keystroke = configured_keystroke(
                shortcut,
                &settings.keybindings,
                &settings.unbound_keybindings,
            )
            .map(|key| {
                if shortcut.id == EMERGENCY_STOP_ID && key != "escape" {
                    format!("Esc / {}", pretty_keystroke(&key))
                } else {
                    pretty_keystroke(&key)
                }
            })
            .unwrap_or_else(|| t(locale, TextKey::ShortcutUnbound).to_string());
            let hover_bg = tokens.tile_hover;
            rows = rows.child(
                div()
                    .id(SharedString::from(format!("shortcut-row-{}", shortcut.id)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(10.0))
                    .min_h(px(crate::theme::CONTROL_COMPACT_PX))
                    .py(px(6.0))
                    .rounded(px(ITEM_RADIUS))
                    .hover(move |s| s.bg(hover_bg))
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(104.0))
                            .flex()
                            .flex_row()
                            .justify_end()
                            .child(
                                div()
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded(px(6.0))
                                    .bg(tokens.surface_deep)
                                    .border_1()
                                    .border_color(tokens.border)
                                    .child(
                                        Label::new(keystroke)
                                            .id(SharedString::from(format!(
                                                "shortcut-keys-{}",
                                                shortcut.id
                                            )))
                                            .text_size(px(TEXT_MICRO_PX))
                                            .text_color(tokens.text_primary),
                                    ),
                            ),
                    )
                    .child(
                        div().flex_1().min_w(px(0.0)).child(
                            Label::new(t(locale, shortcut.label_key))
                                .id(SharedString::from(format!(
                                    "shortcut-label-{}",
                                    shortcut.id
                                )))
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(tokens.text_primary),
                        ),
                    ),
            );
        }
        sections = sections.child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div().px(px(10.0)).pt(px(4.0)).pb(px(2.0)).child(
                        Label::new(t(locale, group.label_key()))
                            .id(SharedString::from(format!("shortcut-group-{group:?}")))
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                    ),
                )
                .child(rows),
        );
    }

    let scrim_color = tokens.scrim;
    div()
        .id("shortcuts-overlay")
        .absolute()
        .inset_0()
        .occlude()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .flex()
        .items_start()
        .justify_center()
        .pt(px(40.0))
        .pb(px(16.0))
        .px(px(16.0))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            if let Some(cb) = &close_scrim {
                cb(window, cx);
            }
        })
        .child(
            div()
                .id("shortcuts-sheet")
                .relative()
                .flex()
                .flex_col()
                .gap(px(crate::theme::FORM_ROW_GAP))
                .w_full()
                .max_w(px(520.0))
                .max_h_full()
                .overflow_hidden()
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
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .pb(px(8.0))
                        .border_b_1()
                        .border_color(tokens.border)
                        .child(Icons::search(14.0, tokens.text_secondary))
                        .child(
                            div().flex_1().min_w(px(0.0)).child(
                                Label::new(t(locale, TextKey::ShortcutsTitle))
                                    .text_size(px(TEXT_UI_PX))
                                    .text_color(tokens.text_primary),
                            ),
                        )
                        .child(
                            Button::new("shortcuts-close")
                                .icon(Icons::close(13.0, tokens.text_secondary))
                                .small()
                                .ghost()
                                .rounded(px(CARD_RADIUS))
                                .tooltip(SharedString::from(t(locale, TextKey::ShortcutsHint)))
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &close_btn {
                                        cb(window, cx);
                                    }
                                })
                                .keyboard_focus_ring(),
                        ),
                )
                .child(sections)
                .child(
                    div()
                        .flex_none()
                        .px(px(10.0))
                        .pt(px(4.0))
                        .border_t_1()
                        .border_color(tokens.border)
                        .child(
                            Label::new(t(locale, TextKey::ShortcutsHint))
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted),
                        ),
                )
                .with_animation(
                    "shortcuts-sheet-in",
                    crate::motion::surface_in(),
                    |el, p| {
                        el.top(px(crate::motion::slide_up(p, 8.0)))
                            .opacity(crate::motion::settle_opacity(p))
                    },
                ),
        )
        .with_animation(
            "shortcuts-scrim-in",
            crate::motion::pop_in(),
            move |el, p| el.bg(scrim_color.opacity(crate::motion::fade(p))),
        )
}
