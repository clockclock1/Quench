//! Action controls distinguish semantic selection from input-modality focus.
//! GPUI invalidates the window when modality changes; no global preference or
//! application event hook is needed. Text entry controls keep their own focus policy.
use gpui_kit::component::{FocusableExt as _, button::Button};
use gpui_kit::{App, IntoElement, RenderOnce, Styled, Window, px};

/// For builders already in a render pass. GPUI refreshes the window when
/// pointer/keyboard modality changes, even if the focused element stays the same.
pub(crate) fn action_button(keyboard: bool, id: impl Into<gpui_kit::ElementId>) -> Button {
    Button::new(id).focus_ring(keyboard)
}

/// Opt-in sizing for text actions on a form. A menu, sidebar or composer button that does
/// not opt in keeps its existing metrics; hover/focus never changes the hit rectangle.
pub(crate) fn form_action(button: Button, tokens: &crate::theme::ThemeTokens) -> Button {
    button
        .h(px(tokens.form_control_height()))
        .min_w(px(crate::theme::ACTION_TARGET_PX))
        .px(px(12.))
        .rounded(px(crate::theme::ITEM_RADIUS))
        .text_size(tokens.ui_text(crate::theme::TEXT_UI_PX))
}

pub(crate) trait FocusVisibleButton {
    /// Keep the native role, focus, tooltip and handlers, but show keyboard ink
    /// only following keyboard input, never just because a pointer restored focus.
    fn keyboard_focus_ring(self) -> KeyboardFocusButton;
}

impl FocusVisibleButton for Button {
    fn keyboard_focus_ring(self) -> KeyboardFocusButton {
        KeyboardFocusButton(self)
    }
}

fn for_modality(button: Button, window: &Window) -> Button {
    let enabled = button.is_focus_ring_enabled() && window.last_input_was_keyboard();
    button.focus_ring(enabled)
}

#[derive(IntoElement)]
pub(crate) struct KeyboardFocusButton(Button);

impl RenderOnce for KeyboardFocusButton {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        for_modality(self.0, window)
    }
}
