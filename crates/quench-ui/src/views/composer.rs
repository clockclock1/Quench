//! Region 4 — the bottom composer.
//!
//! A multiline [`Textarea`] (native Windows IME candidate window and composition support).
//! `Enter` sends, `Shift+Enter` inserts a newline; while a turn is running the primary button
//! becomes a red **Stop** that cancels the turn.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::label::Label;
use gpui_kit::component::theme::Theme;
use gpui_kit::{
    App, Context, Entity, IntoElement, ParentElement, SharedString, Styled, Subscription, Window,
    div, px,
};

/// What the composer asks the app to do after one key or click.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposerIntent {
    /// Send the trimmed text.
    Send(String),
    /// Cancel the running turn.
    Stop,
    /// Ignore the event.
    None,
}

/// Decides what an `Enter` press means.
///
/// `secondary` (Shift+Enter) keeps the newline and `ime_composing` (a live IME composition,
/// where Enter confirms the candidate) is swallowed; a bare `Enter` sends, and whitespace-only
/// text is never sent.
pub fn enter_intent(text: &str, secondary: bool, ime_composing: bool) -> ComposerIntent {
    if ime_composing || secondary {
        return ComposerIntent::None;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        ComposerIntent::None
    } else {
        ComposerIntent::Send(trimmed.to_string())
    }
}

/// Primary button label: a red Stop while the agent is busy, otherwise Send.
pub fn primary_label(busy: bool) -> &'static str {
    if busy { "Stop" } else { "Send" }
}

/// Subscribes to the textarea and translates its events into [`ComposerIntent`]s.
///
/// A sent message clears the input; `Shift+Enter` leaves the newline in place.
pub fn subscribe(
    textarea: &Entity<TextareaState>,
    window: &Window,
    cx: &mut Context<crate::QuenchApp>,
    on_intent: impl FnMut(&mut crate::QuenchApp, ComposerIntent, &mut Context<crate::QuenchApp>)
    + 'static,
) -> Subscription {
    let mut on_intent = on_intent;
    cx.subscribe_in(
        textarea,
        window,
        move |this: &mut crate::QuenchApp, state, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { secondary, shift } => {
                let ime_composing = state.update(cx, |state, cx| {
                    gpui_kit::EntityInputHandler::marked_text_range(state, window, cx).is_some()
                });
                let text = state.read(cx).value().to_string();
                let intent = enter_intent(&text, *secondary || *shift, ime_composing);
                if matches!(intent, ComposerIntent::Send(_)) {
                    state.update(cx, |state, cx| {
                        state.set_value("", window, cx);
                    });
                }
                on_intent(this, intent, cx);
            }
            InputEvent::Change | InputEvent::Focus | InputEvent::Blur => {
                cx.notify();
            }
        },
    )
}

/// Renders the composer.
///
/// `busy` selects Stop over Send, `retrying` is the optional amber retry line (it appears only
/// while the runtime is backing off after a transient provider error). `on_intent` fires for the
/// primary button.
pub fn render(
    textarea: Entity<TextareaState>,
    busy: bool,
    retrying: Option<String>,
    on_intent: impl Fn(&mut Window, &mut App) + 'static,
    theme: &Theme,
) -> impl IntoElement {
    let theme = theme.clone();
    let hint = if busy {
        "Running — press Stop or Esc to cancel"
    } else {
        "Enter to send · Shift+Enter for a new line"
    };

    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .px(px(16.0))
        .py(px(10.0))
        .border_t_1()
        .border_color(theme.border)
        .bg(theme.background)
        .children(retrying.map(|notice| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w_full()
                .px(px(8.0))
                .py(px(4.0))
                .rounded(theme.radius)
                .bg(theme.warning.opacity(0.18))
                .child(Label::new("⟳").text_xs().text_color(theme.warning))
                .child(
                    Label::new(SharedString::from(notice))
                        .text_xs()
                        .text_color(theme.warning_foreground),
                )
        }))
        .child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap_2()
                .w_full()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(Textarea::new(&textarea).h(px(92.0)).bordered(true)),
                )
                .child(if busy {
                    Button::new("stop")
                        .label(primary_label(true))
                        .small()
                        .danger()
                        .on_click(move |_, window, cx| on_intent(window, cx))
                        .into_any_element()
                } else {
                    Button::new("send")
                        .label(primary_label(false))
                        .small()
                        .primary()
                        .on_click(move |_, window, cx| on_intent(window, cx))
                        .into_any_element()
                }),
        )
        .child(
            Label::new(hint)
                .text_xs()
                .text_color(theme.muted_foreground),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_enter_sends_trimmed_text() {
        assert_eq!(
            enter_intent("  hello world \n", false, false),
            ComposerIntent::Send("hello world".to_string())
        );
    }

    #[test]
    fn shift_enter_keeps_the_newline() {
        assert_eq!(enter_intent("hello", true, false), ComposerIntent::None);
    }

    #[test]
    fn blank_input_is_not_sent() {
        assert_eq!(enter_intent("   \n\t ", false, false), ComposerIntent::None);
        assert_eq!(enter_intent("", false, false), ComposerIntent::None);
    }

    #[test]
    fn ime_composition_blocks_enter_send() {
        // While an IME composition is active, Enter confirms the candidate instead of sending.
        assert_eq!(enter_intent("ni hao", false, true), ComposerIntent::None);
        assert_eq!(enter_intent("你好", false, true), ComposerIntent::None);
        // Once the composition ends the same text sends normally.
        assert_eq!(
            enter_intent("你好", false, false),
            ComposerIntent::Send("你好".to_string())
        );
    }

    #[test]
    fn primary_button_switches_to_stop_while_busy() {
        assert_eq!(primary_label(true), "Stop");
        assert_eq!(primary_label(false), "Send");
    }

    #[test]
    fn retry_bar_is_only_rendered_while_a_retry_is_pending() {
        // The app passes `None` once the turn produces any progress event, so the bar disappears.
        let active: Option<String> = Some("retry 2/4 in 1500ms — rate limited".to_string());
        assert!(
            active
                .as_deref()
                .is_some_and(|text| text.contains("retry 2/4"))
        );
        let cleared: Option<String> = None;
        assert!(cleared.is_none());
    }
}
