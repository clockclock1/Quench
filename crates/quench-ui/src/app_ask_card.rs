//! Session- and call-keyed question form; its inputs never share state with the composer.
use super::*;
use crate::state::ActiveAskForm;
use gpui_kit::component::input::Input;

type Presentation = Rc<dyn Fn(&App) -> (Locale, ThemeTokens)>;
type Submit = Rc<dyn Fn(String, &mut App) -> bool>;

pub(super) struct AskChoiceDock {
    form: ActiveAskForm,
    presentation: Presentation,
    submit: Submit,
    fields: Vec<Entity<InputState>>,
    choices: Vec<Vec<String>>,
    _changes: Vec<Subscription>,
    sent: bool,
    failed: bool,
}

impl AskChoiceDock {
    pub(super) fn new(
        form: ActiveAskForm,
        presentation: Presentation,
        submit: Submit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut fields = Vec::new();
        let mut changes = Vec::new();
        for (i, q) in form.questions.iter().enumerate() {
            let field = cx.new(|cx| InputState::new(window, cx));
            let multi = q.multi_select;
            changes.push(cx.subscribe(
                &field,
                move |dock: &mut Self, field, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        if !multi && !field.read(cx).value().trim().is_empty() {
                            dock.choices[i].clear();
                        }
                        dock.failed = false;
                        cx.notify();
                    }
                },
            ));
            fields.push(field);
        }
        let choices = vec![Vec::new(); fields.len()];
        Self {
            form,
            presentation,
            submit,
            fields,
            choices,
            _changes: changes,
            sent: false,
            failed: false,
        }
    }

    fn answer(&self, cx: &App) -> Option<String> {
        let mut lines = Vec::new();
        for (i, q) in self.form.questions.iter().enumerate() {
            let custom = self.fields[i].read(cx).value();
            let mut values = self.choices[i]
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>();
            let text = custom.trim();
            if !text.is_empty() {
                if !q.multi_select {
                    values.clear();
                }
                values.push(text);
            }
            if values.is_empty() {
                continue;
            }
            let answer = values.join(", ");
            lines.push(if self.form.questions.len() == 1 {
                answer
            } else {
                format!("{}. {}: {}", i + 1, q.question, answer)
            });
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    fn pick(&mut self, i: usize, j: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.sent {
            return;
        }
        let q = &self.form.questions[i];
        let value = &q.options[j];
        let row = &mut self.choices[i];
        let was_picked = row.contains(value);
        if !q.multi_select {
            row.clear();
            if !self.fields[i].read(cx).value().is_empty() {
                self.fields[i].update(cx, |f, cx| f.set_value("", window, cx));
            }
        }
        if was_picked {
            row.retain(|v| v != value);
        } else {
            row.push(value.clone());
        }
        self.failed = false;
        cx.notify();
    }
}

impl Render for AskChoiceDock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (locale, tokens) = (self.presentation)(cx);
        let cap = (f32::from(window.viewport_size().height) * 0.46).clamp(96., 540.);
        let mut body = div()
            .id("ask-questions")
            .w_full()
            .max_h(px(cap))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(14.));
        for (i, q) in self.form.questions.iter().enumerate() {
            let mut section = div()
                .flex_none()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .w_full()
                        .child(
                            div()
                                .flex_none()
                                .min_w(px(22.))
                                .h(px(20.))
                                .px(px(4.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(5.))
                                .bg(tokens.tile_deep)
                                .text_size(px(crate::theme::TEXT_MICRO_PX))
                                .text_color(tokens.text_secondary)
                                .child(format!("{:02}", i + 1)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(crate::theme::TEXT_UI_PX))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(tokens.text_primary)
                                .child(q.question.clone()),
                        ),
                );
            if !q.options.is_empty() {
                section = section.child(
                    div()
                        .text_size(px(crate::theme::TEXT_MICRO_PX))
                        .text_color(tokens.text_muted)
                        .child(t(
                            locale,
                            if q.multi_select {
                                TextKey::AskMultiple
                            } else {
                                TextKey::AskSingle
                            },
                        )),
                );
            }
            for (j, label) in q.options.iter().enumerate() {
                let selected = self.choices[i].contains(label);
                let hover = tokens.tile_hover;
                let focus = tokens.border_focus;
                let key = cx.weak_entity();
                let click = key.clone();
                section = section.child(
                    div()
                        .id(SharedString::from(format!("ask-opt-{i}-{j}")))
                        .debug_selector(move || format!("ask-opt-{i}-{j}"))
                        .role(if q.multi_select {
                            gpui_kit::Role::CheckBox
                        } else {
                            gpui_kit::Role::RadioButton
                        })
                        .aria_label(label.clone())
                        .aria_toggled(if selected {
                            gpui_kit::accesskit::Toggled::True
                        } else {
                            gpui_kit::accesskit::Toggled::False
                        })
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .px(px(10.))
                        .py(px(7.))
                        .bg(if selected {
                            tokens.accent_tint
                        } else {
                            tokens.tile
                        })
                        .rounded(px(8.))
                        .border_1()
                        .border_color(if selected {
                            tokens.accent
                        } else {
                            tokens.border_subtle
                        })
                        .cursor_pointer()
                        .hover(move |s| if selected { s } else { s.bg(hover) })
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(move |s| s.border_color(focus))
                        .on_key_down(move |e, w, cx| {
                            if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                let _ = key.update(cx, |d, cx| d.pick(i, j, w, cx));
                            }
                        })
                        .on_click(move |_, w, cx| {
                            let _ = click.update(cx, |d, cx| d.pick(i, j, w, cx));
                        })
                        .child(
                            div()
                                .flex_none()
                                .size(px(15.))
                                .rounded(px(if q.multi_select { 3. } else { 8. }))
                                .border_1()
                                .when(selected, |el| el.bg(tokens.accent))
                                .border_color(if selected {
                                    tokens.accent
                                } else {
                                    tokens.text_muted
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(selected, |el| el.child(Icons::check(11., tokens.accent_fg))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(tokens.text_primary)
                                .child(label.clone()),
                        ),
                );
            }
            section = section
                .child(
                    div()
                        .pt(px(3.))
                        .text_size(px(crate::theme::TEXT_MICRO_PX))
                        .text_color(tokens.text_secondary)
                        .child(t(locale, TextKey::AskCustomPlaceholder)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("ask-field-{i}")))
                        .debug_selector(move || format!("ask-custom-{i}"))
                        .w_full()
                        .child(Input::new(&self.fields[i]).small().aria_label(format!(
                            "{}: {}",
                            q.question,
                            t(locale, TextKey::AskCustomPlaceholder)
                        ))),
                );
            body = body.child(section);
        }
        let disabled = self.sent || self.answer(cx).is_none();
        let button = Button::new("ask-submit-btn")
            .debug_selector(|| "ask-submit".into())
            .small()
            .primary()
            .tab_stop(true)
            .label(t(locale, TextKey::AskSubmit))
            .disabled(disabled)
            .on_click(cx.listener(|dock, _, _, cx| {
                if dock.sent {
                    return;
                }
                if let Some(answer) = dock.answer(cx) {
                    dock.sent = (dock.submit)(answer, cx);
                    dock.failed = !dock.sent;
                    cx.notify();
                }
            }));
        let surface = div()
            .id("ask-dock-surface")
            .w_full()
            .flex_none()
            .flex()
            .justify_center()
            .px(px(crate::theme::CONTENT_PX))
            .pb(px(6.))
            .child(
                div()
                    .id("ask-tool-card")
                    .debug_selector(|| "ask-tool-card".into())
                    .w_full()
                    .min_w_0()
                    .max_w(px(tokens.reading_width))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(px(crate::theme::CARD_RADIUS))
                    .bg(tokens.surface)
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(27.))
                                    .rounded(px(8.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(tokens.accent_tint)
                                    .child(Icons::sparkles(15., tokens.accent)),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_color(tokens.text_primary)
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child(self.form.header.clone()),
                            ),
                    )
                    .child(body)
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .border_t_1()
                            .border_color(tokens.border_subtle)
                            .pt(px(6.))
                            .child(
                                div()
                                    .text_size(px(crate::theme::TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted)
                                    .child(if self.failed {
                                        t(locale, TextKey::AskRetry)
                                    } else {
                                        ""
                                    }),
                            )
                            .child(button),
                    ),
            );
        crate::motion::enter_in_place(surface, "ask-presentation-in", cx.reduce_motion())
    }
}

#[cfg(all(test, feature = "ui-test-support"))]
#[path = "app_ask_card_window_tests.rs"]
mod question_layout_tests;

#[cfg(all(test, windows, feature = "ui-test-support"))]
#[path = "app_ai_cards_preview.rs"]
mod interaction_gallery;
