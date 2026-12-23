//! Session- and call-keyed question form; its inputs never share state with the composer.
use super::*;
use crate::state::ActiveAskForm;
use crate::views::controls::FocusVisibleButton as _;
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
    expanded: bool,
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
            expanded: true,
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
        let reduced = cx.reduce_motion();
        let answered = self
            .choices
            .iter()
            .zip(&self.fields)
            .filter(|(p, f)| !p.is_empty() || !f.read(cx).value().trim().is_empty())
            .count();
        let total = self.form.questions.len();
        let expanded = self.expanded;
        let openness = if reduced {
            f32::from(expanded)
        } else {
            gpui_kit::base::motion::transition(
                "ask-header-angle",
                f32::from(expanded),
                crate::motion::focus_transition(),
                window,
                cx,
            )
        };
        let mut body = div()
            .id("ask-questions")
            .debug_selector(|| "ask-questions".into())
            .w_full()
            .max_h(px(cap))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .px(px(14.))
            .py(px(8.))
            .gap(px(16.));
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
                        .flex_wrap()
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
                                .min_w(px(128.))
                                .whitespace_normal()
                                .text_size(tokens.ui_text(crate::theme::TEXT_UI_PX))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(tokens.text_primary)
                                .child(q.question.clone()),
                        )
                        .when(!q.options.is_empty(), |el| {
                            el.child(
                                div()
                                    .max_w_full()
                                    .whitespace_normal()
                                    .rounded(px(8.))
                                    .px(px(7.))
                                    .py(px(2.))
                                    .bg(tokens.tile_deep)
                                    .text_size(tokens.ui_text(crate::theme::TEXT_MICRO_PX))
                                    .text_color(tokens.text_secondary)
                                    .child(t(
                                        locale,
                                        if q.multi_select {
                                            TextKey::AskMultiple
                                        } else {
                                            TextKey::AskSingle
                                        },
                                    )),
                            )
                        }),
                );
            for (j, label) in q.options.iter().enumerate() {
                let selected = self.choices[i].contains(label);
                let check_progress = if reduced {
                    f32::from(selected)
                } else {
                    gpui_kit::base::motion::transition(
                        SharedString::from(format!("ask-mark-{i}-{j}")),
                        f32::from(selected),
                        gpui_kit::base::motion::Transition::new(Duration::from_millis(
                            crate::motion::CONTROL_FEEDBACK_MS,
                        )),
                        window,
                        cx,
                    )
                };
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
                        .min_h(px(44.))
                        .gap(px(12.))
                        .px(px(12.))
                        .py(px(7.))
                        .bg(if selected {
                            tokens.accent_tint
                        } else {
                            tokens.tile
                        })
                        .rounded(px(10.))
                        .border_1()
                        // Reserve the pixel so Tab focus never moves the row. Pointer
                        // selection is already communicated by its fill and check mark.
                        .border_color(tokens.surface.opacity(0.))
                        .cursor_pointer()
                        .hover(move |s| if selected { s } else { s.bg(hover) })
                        .active(move |s| s.bg(tokens.accent_tint))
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
                                .size(px(18.))
                                .rounded(px(if q.multi_select { 5. } else { 9. }))
                                .border_1()
                                .bg(tokens.accent.opacity(check_progress))
                                .border_color(if selected {
                                    tokens.accent
                                } else {
                                    tokens.text_muted
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(Icons::check(12., tokens.accent_fg.opacity(check_progress))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(tokens.ui_text(crate::theme::TEXT_UI_PX))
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
                        .child(
                            Input::new(&self.fields[i])
                                .h(px(tokens.form_control_height()))
                                .aria_label(format!(
                                    "{}: {}",
                                    q.question,
                                    t(locale, TextKey::AskCustomPlaceholder)
                                )),
                        ),
                );
            body = body.child(section);
        }
        let disabled = self.sent || self.answer(cx).is_none();
        let button = crate::views::controls::form_action(Button::new("ask-submit-btn"), &tokens)
            .debug_selector(|| "ask-submit".into())
            .flex_none()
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
            }))
            .keyboard_focus_ring();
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
                    .overflow_hidden()
                    .rounded(px(crate::theme::CARD_RADIUS))
                    .bg(tokens.surface)
                    .border_1()
                    .border_color(tokens.border)
                    .child(
                        Button::new("ask-disclosure")
                            .debug_selector(|| "ask-disclosure".into())
                            .ghost()
                            .tab_stop(true)
                            .aria_expanded(expanded)
                            .accessibility_label(self.form.header.clone())
                            .w_full()
                            .h(px(46.))
                            .px(px(12.))
                            .rounded(px(0.))
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.expanded = !d.expanded;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .flex_none()
                                            .size(px(30.))
                                            .rounded(px(9.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .bg(tokens.accent_tint)
                                            .child(Icons::sparkles(17., tokens.accent)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .text_size(tokens.ui_text(15.))
                                            .text_color(tokens.text_primary)
                                            .child(self.form.header.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(tokens.ui_text(crate::theme::TEXT_SMALL_PX))
                                            .text_color(tokens.text_secondary)
                                            .child(format!("{answered} / {total}")),
                                    )
                                    .child(
                                        Icons::chevron_right(14., tokens.text_secondary).rotate(
                                            gpui_kit::radians(
                                                std::f32::consts::FRAC_PI_2 * openness,
                                            ),
                                        ),
                                    ),
                            )
                            .keyboard_focus_ring(),
                    )
                    .child(
                        div().h(px(2.)).w_full().bg(tokens.tile_deep).child(
                            div()
                                .h_full()
                                .w(gpui_kit::relative(answered as f32 / total.max(1) as f32))
                                .bg(tokens.accent),
                        ),
                    )
                    .when(expanded, |card| {
                        card.child(crate::motion::enter_in_place(
                            body,
                            "ask-questions-in",
                            reduced,
                        ))
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .border_t_1()
                                .border_color(tokens.border_subtle)
                                .bg(tokens.tile)
                                .px(px(14.))
                                .py(px(9.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .whitespace_normal()
                                        .text_size(px(crate::theme::TEXT_MICRO_PX))
                                        .text_color(tokens.text_muted)
                                        .child(if self.failed {
                                            t(locale, TextKey::AskRetry)
                                        } else {
                                            ""
                                        }),
                                )
                                .child(button),
                        )
                    }),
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
