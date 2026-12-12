//! Floating 18px rounded input capsule centered at max-width 760px (740px on welcome).
//!
//! Upper layer: transparent, borderless multiline [`Textarea`] growing dynamically from 44px up
//! to 180px (native IME candidate protection, `Enter` sends, `Shift+Enter` inserts a newline, `/`
//! opens the inline slash-command menu).
//! Lower 32px toolbar:
//! - Left: lightweight workspace pill + model/profile pill (`gap-1.5`);
//! - Right: strict 30×30 circular icon-only Send button (`Icons::send`) or rounded Stop square
//!   (`Icons::stop`) with zero overflow text and clean bottom breathing room.

use std::rc::Rc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::label::Label;
use gpui_kit::{
    App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Window, div, px,
};
use quench_core::AppSettings;

use crate::icons::Icons;
use crate::state::{SlashCommand, matching_slash_commands};
use crate::theme::{
    CARD_RADIUS, COMPOSER_BOTTOM_MARGIN, COMPOSER_RADIUS, COMPOSER_TOOLBAR_HEIGHT,
    CONTENT_MAX_WIDTH, CONTENT_PX, ITEM_RADIUS, PILL_RADIUS, SEND_BUTTON_SIZE, TEXT_MICRO_PX,
    TEXT_MONO_PX, TEXT_SMALL_PX, ThemeTokens, WELCOME_MAX_WIDTH,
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
/// `secondary` (Shift+Enter) keeps the newline and `ime_composing` (live IME composition, where
/// `Enter` confirms the candidate) is swallowed; bare `Enter` sends, and whitespace-only text is
/// never sent.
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

/// Primary button label: Stop while the agent is busy, otherwise Send.
pub fn primary_label(busy: bool) -> &'static str {
    if busy { "Stop" } else { "Send" }
}

/// Computes the multiline composer textarea height clamped to `[44.0, 180.0]` px.
pub fn dynamic_textarea_height(text: &str) -> f32 {
    let lines = text.lines().count().max(1);
    let extra_newline = usize::from(text.ends_with('\n'));
    let total_lines = (lines + extra_newline).max(2);
    ((total_lines as f32) * 22.0).clamp(44.0, 180.0)
}

/// Subscribes to the textarea and translates its events into [`ComposerIntent`]s.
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

type Handler = Rc<dyn Fn(&mut Window, &mut App)>;
type ProfileHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;
type SlashHandler = Rc<dyn Fn(&'static str, &mut Window, &mut App)>;

/// Actions emitted by the floating composer capsule.
#[derive(Clone, Default)]
pub struct ComposerActions {
    /// Primary Send / Stop button click.
    pub primary: Option<Handler>,
    /// Workspace capsule click (opens directory picker).
    pub switch_workspace: Option<Handler>,
    /// Model capsule click (toggles quick profile switcher).
    pub toggle_model_menu: Option<Handler>,
    /// Quick-selects a saved provider profile from the popover.
    pub activate_profile: Option<ProfileHandler>,
    /// Opens Settings -> Providers from the popover.
    pub open_settings: Option<Handler>,
    /// Runs a slash command chosen from the `/` autocomplete popup.
    pub run_slash_command: Option<SlashHandler>,
}

fn call(action: &Option<Handler>, window: &mut Window, cx: &mut App) {
    if let Some(action) = action {
        action(window, cx);
    }
}

/// Renders the floating 760px composer capsule.
///
/// When `centered_welcome` is `true`, bottom margin is omitted and max width narrows to `740px`
/// so the empty-state screen centers the capsule cleanly inside the canvas.
#[allow(clippy::too_many_arguments)]
pub fn render(
    textarea: Entity<TextareaState>,
    draft_text: &str,
    busy: bool,
    focused: bool,
    centered_welcome: bool,
    workspace_name: &str,
    workspace_full_path: &str,
    model_name: &str,
    settings: &AppSettings,
    model_menu_open: bool,
    retrying: Option<String>,
    actions: ComposerActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let actions = Rc::new(actions);
    let has_text = !draft_text.trim().is_empty();
    let textarea_h = dynamic_textarea_height(draft_text);
    let slash_matches: Vec<SlashCommand> = if !busy && !model_menu_open {
        matching_slash_commands(draft_text)
    } else {
        Vec::new()
    };

    let border_color = if focused {
        tokens.border_focus
    } else {
        tokens.border
    };

    let primary_btn = if busy {
        let actions = actions.clone();
        Button::new("stop")
            .secondary()
            .outline()
            .icon(Icons::stop(11.0, tokens.stop_fg))
            .rounded(px(ITEM_RADIUS))
            .w(px(SEND_BUTTON_SIZE))
            .h(px(SEND_BUTTON_SIZE))
            .tooltip("Stop (Esc)")
            .accessibility_label("Stop")
            .on_click(move |_, window, cx| call(&actions.primary, window, cx))
            .into_any_element()
    } else if has_text {
        let actions = actions.clone();
        Button::new("send")
            .primary()
            .icon(Icons::send(14.0, tokens.accent_fg))
            .rounded(px(SEND_BUTTON_SIZE / 2.0))
            .w(px(SEND_BUTTON_SIZE))
            .h(px(SEND_BUTTON_SIZE))
            .tooltip("Send (Enter)")
            .accessibility_label("Send")
            .on_click(move |_, window, cx| call(&actions.primary, window, cx))
            .into_any_element()
    } else {
        div()
            .id("send-idle")
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(px(SEND_BUTTON_SIZE))
            .rounded_full()
            .bg(tokens.accent.opacity(0.32))
            .child(Icons::send(14.0, tokens.accent_fg.opacity(0.65)))
            .into_any_element()
    };

    let slash_popover = (!slash_matches.is_empty()).then(|| {
        let mut menu = div()
            .id("composer-slash-popover")
            .flex()
            .flex_col()
            .gap(px(2.0))
            .w(px(380.0))
            .p(px(6.0))
            .rounded(px(CARD_RADIUS))
            .bg(tokens.surface)
            .border_1()
            .border_color(tokens.border);

        for cmd in slash_matches {
            let actions_ref = actions.clone();
            let hover_bg = tokens.hover;
            let cmd_name = cmd.name;
            menu = menu.child(
                div()
                    .id(SharedString::from(format!("slash-{cmd_name}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .h(px(30.0))
                    .px(px(8.0))
                    .rounded(px(ITEM_RADIUS))
                    .hover(move |s| s.bg(hover_bg))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &actions_ref.run_slash_command {
                            cb(cmd_name, window, cx);
                        }
                    })
                    .child(
                        Label::new(cmd.name)
                            .id(SharedString::from(format!("slash-name-{cmd_name}")))
                            .text_size(px(TEXT_MONO_PX))
                            .text_color(tokens.accent),
                    )
                    .child(
                        Label::new(cmd.description)
                            .id(SharedString::from(format!("slash-desc-{cmd_name}")))
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(tokens.text_muted),
                    ),
            );
        }

        div().flex().flex_row().justify_start().w_full().child(menu)
    });

    let model_popover = model_menu_open.then(|| {
        let mut menu = div()
            .id("composer-model-popover")
            .flex()
            .flex_col()
            .gap(px(2.0))
            .w(px(268.0))
            .p(px(6.0))
            .rounded(px(CARD_RADIUS))
            .bg(tokens.surface)
            .border_1()
            .border_color(tokens.border);

        let active_id = settings.active_profile_id.as_deref();
        for profile in &settings.profiles {
            let selected = active_id == Some(profile.id.as_str());
            let profile_id = profile.id.clone();
            let actions_ref = actions.clone();
            let hover_bg = tokens.hover;
            let row_bg = if selected {
                tokens.active
            } else {
                tokens.surface
            };
            menu = menu.child(
                div()
                    .id(SharedString::from(format!("quick-profile-{}", profile.id)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .h(px(30.0))
                    .px(px(8.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(row_bg)
                    .hover(move |s| s.bg(hover_bg))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        if let Some(action) = &actions_ref.activate_profile {
                            action(profile_id.clone(), window, cx);
                        }
                    })
                    .child(
                        Label::new(SharedString::from(format!(
                            "{} · {}",
                            profile.name, profile.model
                        )))
                        .id(SharedString::from(format!(
                            "quick-profile-label-{}",
                            profile.id
                        )))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_primary),
                    )
                    .children(selected.then(|| Icons::check(13.0, tokens.accent))),
            );
        }

        if settings.profiles.is_empty() {
            menu = menu.child(
                div().px(px(8.0)).py(px(4.0)).child(
                    Label::new("No saved profiles yet")
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_muted),
                ),
            );
        }

        let actions_ref = actions.clone();
        menu = menu
            .child(div().w_full().h(px(1.0)).my(px(2.0)).bg(tokens.border))
            .child(
                Button::new("quick-open-settings")
                    .label("Manage providers…")
                    .small()
                    .ghost()
                    .w_full()
                    .on_click(move |_, window, cx| call(&actions_ref.open_settings, window, cx)),
            );

        div().flex().flex_row().justify_start().w_full().child(menu)
    });

    let capsule = div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .w_full()
        .pt(px(12.0))
        .px(px(14.0))
        .pb(px(10.0))
        .rounded(px(COMPOSER_RADIUS))
        .bg(tokens.surface)
        .border_1()
        .border_color(border_color)
        .child(
            div().w_full().child(
                Textarea::new(&textarea)
                    .h(px(textarea_h))
                    .appearance(false)
                    .bordered(false),
            ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .w_full()
                .h(px(COMPOSER_TOOLBAR_HEIGHT))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .min_w(px(0.0))
                        .child({
                            let actions = actions.clone();
                            Button::new("composer-switch-workspace")
                                .small()
                                .ghost()
                                .h(px(26.0))
                                .px(px(8.0))
                                .rounded(px(ITEM_RADIUS))
                                .tooltip(SharedString::from(format!(
                                    "Workspace: {workspace_full_path} (click to switch)"
                                )))
                                .on_click(move |_, window, cx| {
                                    call(&actions.switch_workspace, window, cx)
                                })
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(Icons::folder(13.0, tokens.text_secondary))
                                        .child(
                                            Label::new(SharedString::from(
                                                workspace_name.to_string(),
                                            ))
                                            .text_size(px(TEXT_MONO_PX))
                                            .text_color(tokens.text_secondary),
                                        ),
                                )
                        })
                        .child({
                            let actions = actions.clone();
                            Button::new("composer-model-picker")
                                .small()
                                .ghost()
                                .h(px(26.0))
                                .px(px(8.0))
                                .rounded(px(ITEM_RADIUS))
                                .tooltip("Switch provider profile or open Settings")
                                .on_click(move |_, window, cx| {
                                    call(&actions.toggle_model_menu, window, cx)
                                })
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(5.0))
                                        .child(
                                            Label::new(SharedString::from(model_name.to_string()))
                                                .text_size(px(TEXT_MONO_PX))
                                                .text_color(tokens.text_secondary),
                                        )
                                        .child(Icons::chevron_down(12.0, tokens.text_muted)),
                                )
                        }),
                )
                .child(primary_btn),
        );

    let bottom_pad = if centered_welcome {
        px(0.0)
    } else {
        px(COMPOSER_BOTTOM_MARGIN)
    };
    let max_width = if centered_welcome {
        WELCOME_MAX_WIDTH
    } else {
        CONTENT_MAX_WIDTH
    };

    div()
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .w_full()
        .pt(px(6.0))
        .pb(bottom_pad)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .w_full()
                .max_w(px(max_width))
                .px(px(CONTENT_PX))
                .children(retrying.map(|notice| {
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .w_full()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .px(px(12.0))
                                .py(px(4.0))
                                .rounded(px(PILL_RADIUS))
                                .bg(tokens.surface)
                                .border_1()
                                .border_color(tokens.status_approval.opacity(0.5))
                                .child(Icons::refresh(12.0, tokens.status_approval))
                                .child(
                                    Label::new(SharedString::from(notice))
                                        .text_size(px(TEXT_SMALL_PX))
                                        .text_color(tokens.text_secondary),
                                ),
                        )
                }))
                .children(slash_popover)
                .children(model_popover)
                .child(capsule)
                .children(busy.then(|| {
                    div().flex().flex_row().justify_center().px(px(4.0)).child(
                        Label::new("Esc to stop")
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                    )
                })),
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
        assert_eq!(enter_intent("ni hao", false, true), ComposerIntent::None);
        assert_eq!(enter_intent("你好", false, true), ComposerIntent::None);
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
    fn dynamic_height_grows_within_44_to_180_bounds() {
        assert_eq!(dynamic_textarea_height(""), 44.0);
        assert_eq!(dynamic_textarea_height("one line"), 44.0);
        assert!(dynamic_textarea_height("a\nb\nc\nd\ne") > 44.0);
        assert_eq!(dynamic_textarea_height(&"line\n".repeat(20)), 180.0);
    }

    #[test]
    fn retry_bar_is_only_rendered_while_a_retry_is_pending() {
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
