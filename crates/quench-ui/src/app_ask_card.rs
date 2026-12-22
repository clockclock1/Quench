//! A choice only repaints the choice dock, never the transcript behind it.
use super::*;
use crate::state::ActiveAskForm;
use std::collections::BTreeMap;
type Pick = Rc<dyn Fn(usize, String, bool, &mut App)>;
type Submit = Rc<dyn Fn(String, &mut App)>;

pub(super) struct AskChoiceDock {
    pub app: WeakEntity<QuenchApp>,
    pub session: Option<SessionId>,
    pub form: ActiveAskForm,
}

impl Render for AskChoiceDock {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(owner) = self.app.upgrade() else {
            return div().into_any_element();
        };
        let wb = &owner.read(cx).workbench;
        let mut tokens = ThemeTokens::for_mode(wb.theme_mode);
        tokens.reading_width = wb
            .settings
            .reading_width
            .map(f32::from)
            .unwrap_or(crate::theme::CONTENT_MAX_WIDTH)
            .clamp(480., 1400.);
        let selected = if wb.ask_form_call_id.as_deref() == Some(&self.form.call_id) {
            wb.ask_selections.clone()
        } else {
            BTreeMap::new()
        };
        let answer = wb.format_ask_answer(&self.form);
        let locale = wb.locale;
        let weak = self.app.clone();
        let scope = self.session.clone();
        let id = self.form.call_id.clone();
        let dock = cx.weak_entity();
        let pick: Pick = Rc::new(move |question, option, multi, cx| {
            let _ = weak.update(cx, |app, _| {
                if app.workbench.active_session_id == scope
                    && app
                        .workbench
                        .active_state()
                        .and_then(|s| s.active_ask_form())
                        .is_some_and(|form| form.call_id == id)
                {
                    app.workbench
                        .toggle_ask_option(&id, question, option, multi);
                }
            });
            let _ = dock.update(cx, |_, cx| cx.notify());
        });
        let owner = self.app.clone();
        let scope = self.session.clone();
        let id = self.form.call_id.clone();
        let submit: Submit = Rc::new(move |answer, cx| {
            let _ = owner.update(cx, |app, cx| {
                if app.workbench.active_session_id == scope
                    && app
                        .workbench
                        .active_state()
                        .and_then(|s| s.active_ask_form())
                        .is_some_and(|form| form.call_id == id)
                {
                    app.workbench.clear_ask_selections();
                    app.submit_or_queue(answer, cx);
                }
            });
        });
        controls(&self.form, &selected, answer, locale, &tokens, pick, submit).into_any_element()
    }
}

fn controls(
    form: &ActiveAskForm,
    selected: &BTreeMap<usize, Vec<String>>,
    formatted: Option<String>,
    locale: Locale,
    tokens: &ThemeTokens,
    pick: Pick,
    submit: Submit,
) -> impl IntoElement + use<> {
    let can_submit = formatted.is_some();
    let mut card = div()
        .id("ask-tool-card")
        .debug_selector(|| "ask-tool-card".into())
        .flex()
        .flex_col()
        .gap(px(10.0))
        .w_full()
        .max_w(px(tokens.reading_width))
        .p(px(14.0))
        .rounded(px(crate::theme::CARD_RADIUS))
        .bg(tokens.surface)
        .border_1()
        .border_color(tokens.accent.opacity(0.45))
        .shadow(tokens.shadow_popover())
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(Icons::sparkles(14.0, tokens.accent))
                .child(
                    Label::new(SharedString::from(form.header.clone()))
                        .id("ask-card-header")
                        .text_size(px(crate::theme::TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                ),
        );
    for (q_idx, q) in form.questions.iter().enumerate() {
        let selected_list = selected.get(&q_idx);
        let mut q_box = div().flex().flex_col().gap(px(6.0)).child(
            Label::new(SharedString::from(format!("{}. {}", q_idx + 1, q.question)))
                .id(SharedString::from(format!("ask-q-{q_idx}")))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_primary),
        );
        if !q.options.is_empty() {
            let mut opts = div().flex().flex_row().flex_wrap().gap(px(6.0));
            for (o_idx, opt) in q.options.iter().enumerate() {
                let is_picked = selected_list.is_some_and(|opts| opts.contains(opt));
                let pick_key = pick.clone();
                let key_value = opt.clone();
                let pick = pick.clone();
                let opt_val = opt.clone();
                let multi = q.multi_select;
                let hover_bg = tokens.tile_hover;
                opts = opts.child(
                    div()
                        .id(SharedString::from(format!("ask-opt-{q_idx}-{o_idx}")))
                        .debug_selector(move || format!("ask-opt-{q_idx}-{o_idx}"))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(PILL_RADIUS))
                        .bg(if is_picked {
                            tokens.active
                        } else {
                            tokens.surface_deep
                        })
                        .border_1()
                        .border_color(if is_picked {
                            tokens.accent
                        } else {
                            tokens.border_subtle
                        })
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .focusable()
                        .tab_stop(true)
                        .on_key_down(move |event, _, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                pick_key(q_idx, key_value.clone(), multi, cx);
                            }
                        })
                        .on_click(move |_, _, cx| pick(q_idx, opt_val.clone(), multi, cx))
                        .child(div().flex_none().w(px(11.)).h(px(11.)).child(
                            Icons::check(11., tokens.accent).opacity(if is_picked {
                                1.
                            } else {
                                0.
                            }),
                        ))
                        .child(
                            Label::new(SharedString::from(opt.clone()))
                                .id(SharedString::from(format!("ask-opt-lbl-{q_idx}-{o_idx}")))
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(if is_picked {
                                    tokens.text_primary
                                } else {
                                    tokens.text_secondary
                                }),
                        ),
                );
            }
            q_box = q_box.child(opts);
        }
        card = card.child(q_box);
    }
    let answer_payload = formatted.clone();
    card = card.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .pt(px(4.0))
            .child(
                Label::new(t(locale, TextKey::AskCustomPlaceholder))
                    .id("ask-custom-hint")
                    .text_size(px(crate::theme::TEXT_MICRO_PX))
                    .text_color(tokens.text_muted),
            )
            .child(
                Button::new("ask-submit-btn")
                    .debug_selector(|| "ask-submit".into())
                    .label(t(locale, TextKey::AskSubmit))
                    .small()
                    .primary()
                    .disabled(!can_submit)
                    .on_click(move |_, _, cx| {
                        if let Some(answer) = &answer_payload {
                            submit(answer.clone(), cx);
                        }
                    }),
            ),
    );
    div()
        .id("ask-dock-surface")
        .flex_none()
        .flex()
        .justify_center()
        .w_full()
        .px(px(crate::theme::CONTENT_PX))
        .pb(px(6.))
        .child(card)
}

#[cfg(all(test, feature = "ui-test-support"))]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    struct Harness {
        form: ActiveAskForm,
        choices: BTreeMap<usize, Vec<String>>,
        clicks: Rc<std::cell::Cell<usize>>,
    }
    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let weak = cx.weak_entity();
            let pick: Pick = Rc::new(move |i, value, _, cx| {
                let _ = weak.update(cx, |view, cx| {
                    let choices = view.choices.entry(i).or_default();
                    if choices.contains(&value) {
                        choices.retain(|v| v != &value);
                    } else {
                        choices.push(value);
                    }
                    view.clicks.set(view.clicks.get() + 1);
                    cx.notify();
                });
            });
            let answer = self
                .choices
                .get(&0)
                .filter(|v| !v.is_empty())
                .map(|v| v.join(", "));
            div().w(px(405.)).child(controls(
                &self.form,
                &self.choices,
                answer,
                Locale::En,
                &ThemeTokens::for_mode(UiThemeMode::PureWhite),
                pick,
                Rc::new(|_, _| {}),
            ))
        }
    }

    #[gpui_kit::test]
    fn choice_click_keeps_card_wrapped_options_and_submit_geometry(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let clicks = Rc::new(std::cell::Cell::new(0));
        let clicked = clicks.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|_| Harness {
                form: ActiveAskForm {
                    call_id: "choice-1".into(),
                    header: "Choose".into(),
                    questions: vec![quench_core::AskQuestion {
                        question: "Which options?".into(),
                        multi_select: true,
                        options: [
                            "Current branch",
                            "New worktree",
                            "Another option",
                            "Keep original",
                        ]
                        .map(String::from)
                        .to_vec(),
                    }],
                },
                choices: Default::default(),
                clicks: clicked.clone(),
            });
            gpui_kit::base::Root::new(view, window, cx)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let selectors = [
            "ask-tool-card",
            "ask-opt-0-0",
            "ask-opt-0-1",
            "ask-opt-0-2",
            "ask-opt-0-3",
            "ask-submit",
        ];
        let before = selectors.map(|key| cx.debug_bounds(key).expect("control rendered"));
        for (i, button) in [1, 2, 1, 2].into_iter().enumerate() {
            cx.simulate_click(before[button].center(), Default::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(clicks.get(), i + 1);
            assert_eq!(
                before,
                selectors.map(|key| cx.debug_bounds(key).unwrap()),
                "selection moved the dock or a hit target"
            );
        }
        // Without clicking again, the option keeps keyboard focus through re-render.
        cx.simulate_keystrokes("space");
        assert_eq!(
            clicks.get(),
            5,
            "focused option must still accept keyboard selection"
        );
        assert_eq!(before, selectors.map(|key| cx.debug_bounds(key).unwrap()));
    }
}
