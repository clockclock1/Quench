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
    custom_open: Vec<bool>,
    option_focus: Vec<Vec<FocusHandle>>,
    custom_focus: Vec<FocusHandle>,
    custom_rows: Vec<usize>,
    scroll: gpui_kit::ScrollHandle,
    last_focus_reveal: Option<usize>,
    placeholder_locale: Option<Locale>,
    #[cfg(all(test, windows, feature = "ui-test-support"))]
    pub(super) native_probe_rows: Rc<
        std::cell::RefCell<
            std::collections::HashMap<(usize, usize), gpui_kit::Bounds<gpui_kit::Pixels>>,
        >,
    >,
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
        let mut option_focus = Vec::new();
        let mut custom_focus = Vec::new();
        let mut custom_open = Vec::new();
        let mut custom_rows = Vec::new();
        let mut next_row = 0;
        for (i, q) in form.questions.iter().enumerate() {
            let field = cx.new(|cx| InputState::new(window, cx));
            // Direct scroll children are question heading, options, then custom input/disclosure.
            let mut focuses = Vec::new();
            for j in 0..q.options.len() {
                let focus = cx.focus_handle().tab_stop(true);
                let row = next_row + j + 1;
                changes.push(cx.on_focus(&focus, window, move |dock: &mut Self, w, cx| {
                    Self::reveal_row(&dock.scroll, row);
                    w.refresh();
                    cx.notify();
                }));
                focuses.push(focus);
            }
            option_focus.push(focuses);
            let row = next_row + q.options.len() + 1;
            custom_rows.push(row);
            next_row = row + 1;
            let button_focus = cx.focus_handle().tab_stop(true);
            let field_focus = field.read(cx).focus_handle(cx);
            for handle in [&button_focus, &field_focus] {
                changes.push(cx.on_focus(handle, window, move |dock: &mut Self, w, cx| {
                    Self::reveal_row(&dock.scroll, row);
                    w.refresh();
                    cx.notify();
                }));
            }
            custom_focus.push(button_focus);
            custom_open.push(q.options.is_empty());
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
            custom_open,
            option_focus,
            custom_focus,
            custom_rows,
            scroll: Default::default(),
            last_focus_reveal: None,
            placeholder_locale: None,
            #[cfg(all(test, windows, feature = "ui-test-support"))]
            native_probe_rows: Default::default(),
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

    fn reveal_row(scroll: &gpui_kit::ScrollHandle, row: usize) {
        // GPUI recalculates child bounds during prepaint, so schedule the native
        // minimal-scroll reveal against the actual next layout, not stale bounds.
        scroll.scroll_to_item(row);
    }

    fn reveal_probe(scroll: gpui_kit::ScrollHandle, focus: FocusHandle) -> gpui_kit::AnyElement {
        // Fast-layer pointer scrolling may leave a cached layout offset while focus
        // changes. Correct once against the actual prepainted row if the native
        // item reveal missed it, without fighting later manual wheel scrolling.
        gpui_kit::canvas(
            move |row, w, _| {
                let viewport = scroll.bounds();
                if viewport.size.height <= px(0.) {
                    return;
                }
                let delta = if row.top() < viewport.top() {
                    viewport.top() - row.top()
                } else if row.bottom() > viewport.bottom() {
                    viewport.bottom() - row.bottom()
                } else {
                    px(0.)
                };
                if delta.abs() > px(1.) {
                    let mut offset = scroll.offset();
                    offset.y = (offset.y + delta).clamp(-scroll.max_offset().y, px(0.));
                    let scroll = scroll.clone();
                    let focus = focus.clone();
                    w.on_next_frame(move |w, _| {
                        if focus.is_focused(w) {
                            scroll.set_offset(offset);
                            w.refresh();
                        }
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    fn focus_option(&mut self, i: usize, j: usize, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.option_focus[i].get(j) {
            handle.focus(w, cx);
            let row = self.custom_rows[i] - self.option_focus[i].len() + j;
            Self::reveal_row(&self.scroll, row);
            w.refresh();
            cx.notify();
        }
    }

    fn focus_custom_control(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        if self.custom_open[i] {
            self.fields[i].update(cx, |input, cx| input.focus(w, cx));
        } else {
            self.custom_focus[i].focus(w, cx);
        }
        Self::reveal_row(&self.scroll, self.custom_rows[i]);
        w.refresh();
        cx.notify();
    }

    // All answer controls remain reachable in source order even when a long form clips
    // most of them. Do not trap Tab at the beginning/end of the dock.
    fn tab_from_custom(&mut self, reverse: bool, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let current = (0..self.fields.len()).find(|&i| {
            self.custom_focus[i].is_focused(w)
                || self.fields[i].read(cx).focus_handle(cx).is_focused(w)
        });
        let Some(i) = current else { return false };
        if reverse {
            if let Some(j) = self.option_focus[i].len().checked_sub(1) {
                self.focus_option(i, j, w, cx);
                true
            } else if let Some(previous) = i.checked_sub(1) {
                self.focus_custom_control(previous, w, cx);
                true
            } else {
                false
            }
        } else if i + 1 < self.fields.len() {
            if self.option_focus[i + 1].is_empty() {
                self.focus_custom_control(i + 1, w, cx);
            } else {
                self.focus_option(i + 1, 0, w, cx);
            }
            true
        } else {
            false
        }
    }

    fn show_custom(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.sent {
            return;
        }
        self.custom_open[i] = true;
        let field = self.fields[i].clone();
        field.update(cx, |input, cx| input.focus(window, cx));
        let scroll = self.scroll.clone();
        let row = self.custom_rows[i];
        scroll.scroll_to_item(row);
        window.on_next_frame(move |w, cx| {
            if field.read(cx).focus_handle(cx).is_focused(w) {
                scroll.scroll_to_item(row);
                w.refresh();
            }
        });
        cx.notify();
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
        if self.placeholder_locale != Some(locale) {
            self.placeholder_locale = Some(locale);
            for field in &self.fields {
                field.update(cx, |input, cx| {
                    input.set_placeholder(t(locale, TextKey::AskCustomPlaceholder), window, cx)
                });
            }
        }
        // The card is a compact dock, not another conversation viewport. Leave room for
        // the composer and chat even with arbitrarily many or multiline options.
        let cap = (f32::from(window.viewport_size().height) * 0.38).clamp(88., 360.);
        let scale = tokens.ui_font_scale.max(1.);
        let row_height = 36. + (scale - 1.) * 14.;
        let custom_height = 32. + (scale - 1.) * 14.;
        let narrow = tokens.column_width.min(tokens.reading_width) < 560. * scale;
        let reduced = cx.reduce_motion();
        let answered = self
            .choices
            .iter()
            .zip(&self.fields)
            .filter(|(p, f)| !p.is_empty() || !f.read(cx).value().trim().is_empty())
            .count();
        let total = self.form.questions.len();
        let expanded = self.expanded;
        // Native Tab traversal can move focus before a row's key handler runs.
        // Reconcile the actual focused control at render, then reveal against the
        // real next layout. A stable focus does not fight pointer scrolling.
        let focused_row = if expanded {
            (0..self.fields.len()).find_map(|i| {
                self.option_focus[i]
                    .iter()
                    .position(|f| f.is_focused(window))
                    .map(|j| self.custom_rows[i] - self.option_focus[i].len() + j)
                    .or_else(|| {
                        (self.custom_focus[i].is_focused(window)
                            || self.fields[i].read(cx).focus_handle(cx).is_focused(window))
                        .then_some(self.custom_rows[i])
                    })
            })
        } else {
            None
        };
        let focus_changed = self.last_focus_reveal != focused_row;
        if focus_changed {
            self.last_focus_reveal = focused_row;
            if let Some(row) = focused_row {
                Self::reveal_row(&self.scroll, row);
            }
        }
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
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .px(px(12.))
            .py(px(7.))
            .gap(px(4.));
        for (i, q) in self.form.questions.iter().enumerate() {
            let mut heading = div()
                .id(("ask-question-heading", i))
                .debug_selector(move || format!("ask-question-heading-{i}"))
                .when(i > 0, |d| {
                    d.mt(px(7.))
                        .pt(px(8.))
                        .border_t_1()
                        .border_color(tokens.border_subtle)
                })
                .flex_none()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_start()
                        .gap(px(6.))
                        .w_full()
                        .when(total > 1, |d| {
                            d.child(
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
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .whitespace_normal()
                                .text_size(tokens.ui_text(crate::theme::TEXT_UI_PX))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(tokens.text_primary)
                                .child(q.question.clone()),
                        )
                        .when(!q.options.is_empty() && !narrow, |el| {
                            el.child(
                                div()
                                    .max_w_full()
                                    .whitespace_normal()
                                    .rounded(px(8.))
                                    .px(px(5.))
                                    .py(px(1.))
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
            if narrow && !q.options.is_empty() {
                heading = heading.child(
                    div()
                        .min_w_0()
                        .w_full()
                        .whitespace_normal()
                        .pl(px(if total > 1 { 28. } else { 0. }))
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
                );
            }
            body = body.child(heading);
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
                let row_focus = self.option_focus[i][j].clone();
                let option_count = q.options.len();
                let correction = (focus_changed
                    && focused_row == Some(self.custom_rows[i] - option_count + j))
                .then(|| Self::reveal_probe(self.scroll.clone(), row_focus.clone()));
                #[cfg(all(test, windows, feature = "ui-test-support"))]
                let probe = Some(
                    gpui_kit::canvas(
                        {
                            let rows = self.native_probe_rows.clone();
                            move |bounds, _, _| {
                                rows.borrow_mut().insert((i, j), bounds);
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0()
                    .into_any_element(),
                );
                #[cfg(not(all(test, windows, feature = "ui-test-support")))]
                let probe: Option<gpui_kit::AnyElement> = None;
                body = body.child(
                    div()
                        .id(SharedString::from(format!("ask-opt-{i}-{j}")))
                        .debug_selector(move || format!("ask-opt-{i}-{j}"))
                        .role(if q.multi_select {
                            gpui_kit::Role::CheckBox
                        } else {
                            gpui_kit::Role::RadioButton
                        })
                        .aria_label(label.clone())
                        .relative()
                        .aria_toggled(if selected {
                            gpui_kit::accesskit::Toggled::True
                        } else {
                            gpui_kit::accesskit::Toggled::False
                        })
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .flex_none()
                        .min_h(px(row_height))
                        .gap(px(8.))
                        .px(px(9.))
                        .py(px(5.))
                        .bg(if selected {
                            tokens.accent_tint
                        } else {
                            tokens.tile
                        })
                        .rounded(px(8.))
                        .border_1()
                        // Reserve the pixel so Tab focus never moves the row. Pointer
                        // selection is already communicated by its fill and check mark.
                        .border_color(tokens.surface.opacity(0.))
                        .cursor_pointer()
                        .hover(move |s| if selected { s } else { s.bg(hover) })
                        .active(move |s| s.bg(tokens.accent_tint))
                        .track_focus(&self.option_focus[i][j])
                        .tab_stop(true)
                        .focus_visible(move |s| s.border_color(focus))
                        .on_key_down(move |e, w, cx| {
                            if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                let _ = key.update(cx, |d, cx| d.pick(i, j, w, cx));
                            } else if !e.keystroke.modifiers.control
                                && !e.keystroke.modifiers.alt
                                && !e.keystroke.modifiers.platform
                            {
                                // Native Tab can skip clipped hitboxes; explicitly preserve
                                // order within the question and let edge Tab leave naturally.
                                let reverse = matches!(e.keystroke.key.as_str(), "up")
                                    || (e.keystroke.key == "tab" && e.keystroke.modifiers.shift);
                                let forward = e.keystroke.key == "down"
                                    || (e.keystroke.key == "tab" && !e.keystroke.modifiers.shift);
                                let next = if reverse {
                                    j.checked_sub(1)
                                } else if forward && j + 1 < option_count {
                                    Some(j + 1)
                                } else {
                                    None
                                };
                                if let Some(next) = next {
                                    cx.stop_propagation();
                                    let _ = key.update(cx, |d, cx| d.focus_option(i, next, w, cx));
                                } else if e.keystroke.key == "tab"
                                    && forward
                                    && j + 1 == option_count
                                {
                                    cx.stop_propagation();
                                    let _ =
                                        key.update(cx, |d, cx| d.focus_custom_control(i, w, cx));
                                } else if e.keystroke.key == "tab" && reverse && j == 0 && i > 0 {
                                    cx.stop_propagation();
                                    let _ = key
                                        .update(cx, |d, cx| d.focus_custom_control(i - 1, w, cx));
                                }
                            }
                        })
                        .on_click(move |_, w, cx| {
                            row_focus.focus(w, cx);
                            let _ = click.update(cx, |d, cx| d.pick(i, j, w, cx));
                        })
                        .child(
                            div()
                                .flex_none()
                                .size(px(16.))
                                .rounded(px(if q.multi_select { 4. } else { 8. }))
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
                        )
                        .children(probe)
                        .children(correction),
                );
            }
            // Keep a real free-text question always editable; otherwise reveal the optional
            // answer only on demand. The state owns the answer, not the rendered control.
            let correction =
                (focus_changed && focused_row == Some(self.custom_rows[i])).then(|| {
                    Self::reveal_probe(
                        self.scroll.clone(),
                        if self.custom_open[i] {
                            self.fields[i].read(cx).focus_handle(cx)
                        } else {
                            self.custom_focus[i].clone()
                        },
                    )
                });
            if self.custom_open[i] {
                let field = self.fields[i].clone();
                body = body.child(
                    div()
                        .id(("ask-field", i))
                        .debug_selector(move || format!("ask-custom-{i}"))
                        .relative()
                        .w_full()
                        .min_w_0()
                        .flex_none()
                        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                            field.update(cx, |input, cx| input.focus(w, cx));
                        })
                        .child(
                            Input::new(&self.fields[i])
                                .w_full()
                                .h(px(custom_height.max(tokens.form_control_height() - 2.)))
                                .disabled(self.sent)
                                .aria_label(format!(
                                    "{}: {}",
                                    q.question,
                                    t(locale, TextKey::AskCustomPlaceholder)
                                )),
                        )
                        .children(correction),
                );
            } else {
                body = body.child(
                    div()
                        .relative()
                        .w_full()
                        .flex_none()
                        .child(
                            Button::new(("ask-custom-toggle", i))
                                .debug_selector(move || format!("ask-custom-toggle-{i}"))
                                .ghost()
                                .small()
                                .h(px(custom_height))
                                .px(px(8.))
                                .w_full()
                                .tab_stop(true)
                                .track_focus(&self.custom_focus[i])
                                .aria_expanded(false)
                                .disabled(self.sent)
                                .accessibility_label(format!(
                                    "{}: {}",
                                    q.question,
                                    t(locale, TextKey::AskCustomPlaceholder)
                                ))
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(Icons::plus(14., tokens.text_secondary))
                                        .child(
                                            div()
                                                .text_size(
                                                    tokens.ui_text(crate::theme::TEXT_SMALL_PX),
                                                )
                                                .text_color(tokens.text_secondary)
                                                .child(t(locale, TextKey::AskCustomPlaceholder)),
                                        ),
                                )
                                .on_click(cx.listener(move |d, _, w, cx| d.show_custom(i, w, cx)))
                                .keyboard_focus_ring(),
                        )
                        .children(correction),
                );
            }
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
        let surface = crate::views::composer_lane(&tokens)
            .id("ask-dock-surface")
            .flex_none()
            .pb(px(5.))
            .child(
                crate::views::composer_column(&tokens)
                    .id("ask-tool-card")
                    .debug_selector(|| "ask-tool-card".into())
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(px(if tokens.is_steel() {
                        14.
                    } else {
                        crate::theme::CARD_RADIUS
                    }))
                    .bg(tokens.surface)
                    .when(tokens.is_steel(), |el| el.border(px(1.5)))
                    .when(!tokens.is_steel(), |el| el.border_1())
                    .border_color(if tokens.is_steel() {
                        tokens.border_focus
                    } else {
                        tokens.border
                    })
                    .on_key_down(cx.listener(|d, e: &gpui_kit::KeyDownEvent, w, cx| {
                        let key = &e.keystroke;
                        if key.key == "tab"
                            && !key.modifiers.control
                            && !key.modifiers.alt
                            && !key.modifiers.platform
                            && d.tab_from_custom(key.modifiers.shift, w, cx)
                        {
                            cx.stop_propagation();
                        }
                    }))
                    .child(
                        Button::new("ask-disclosure")
                            .debug_selector(|| "ask-disclosure".into())
                            .ghost()
                            .tab_stop(true)
                            .aria_expanded(expanded)
                            .accessibility_label(self.form.header.clone())
                            .w_full()
                            .h(px(38. + (scale - 1.) * 14.))
                            .px(px(10.))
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
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex_none()
                                            .size(px(25.))
                                            .rounded(px(7.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .bg(tokens.accent_tint)
                                            .child(Icons::sparkles(14., tokens.accent)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .text_size(tokens.ui_text(14.))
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
                        card.child(
                            div()
                                .w_full()
                                .flex_none()
                                .on_scroll(|_, _, cx| cx.stop_propagation())
                                .child(crate::motion::enter_in_place(
                                    body,
                                    "ask-questions-in",
                                    reduced,
                                )),
                        )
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
                                .px(px(12.))
                                .py(px(5.))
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
