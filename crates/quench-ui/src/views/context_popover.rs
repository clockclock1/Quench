//! Compact top-right Context Usage Inspector popover (inspired by PI-Desktop).
//!
//! Shows context window occupancy bar, prompt/completion/total tokens, configured auto-compact
//! threshold, and a one-click `Compact context` action.

use std::rc::Rc;

use gpui_kit::AnimationExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::{
    App, InteractiveElement as _, IntoElement, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px,
};

use crate::i18n::{Locale, TextKey, t};
use crate::icons::Icons;
use crate::theme::{
    CARD_RADIUS, ITEM_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, TEXT_UI_PX, TOP_BAR_HEIGHT, ThemeTokens,
};
use crate::views::top_bar::TokenUsage;

type Handler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Actions emitted by the Context Usage Inspector popover.
#[derive(Clone, Default)]
pub struct ContextPopoverActions {
    pub close: Option<Handler>,
    pub compact: Option<Handler>,
}

/// Renders the floating top-right 300px Context Usage Inspector card.
#[allow(clippy::too_many_arguments)]
pub fn render(
    locale: Locale,
    model_name: &str,
    usage: TokenUsage,
    context_tokens_used: u64,
    context_window_tokens: u32,
    auto_compact_ratio: f32,
    context_ratio: f32,
    remaining: bool,
    busy: bool,
    actions: ContextPopoverActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let actions = Rc::new(actions);
    let est_cost = quench_core::estimate_cost_usd(model_name, usage.prompt, usage.completion)
        .map(quench_core::format_cost_usd);
    let used_pct = (context_ratio.clamp(0.0, 1.0) * 100.0).round() as u32;
    let (pct, ratio, count, suffix) = if remaining {
        (
            100 - used_pct,
            1.0 - context_ratio.clamp(0., 1.),
            u64::from(context_window_tokens).saturating_sub(context_tokens_used),
            TextKey::ContextRemainingSuffix,
        )
    } else {
        (
            used_pct,
            context_ratio.clamp(0., 1.),
            context_tokens_used,
            TextKey::ContextUsedSuffix,
        )
    };
    let fill_color = if context_ratio >= auto_compact_ratio {
        tokens.status_approval
    } else {
        tokens.accent
    };
    let bar_width = (268.0 * ratio).max(if pct > 0 { 6.0 } else { 0.0 });
    let compact_pct = (auto_compact_ratio.clamp(0.0, 1.0) * 100.0).round() as u32;

    let close_bg = actions.close.clone();
    let close_btn = actions.close.clone();
    let compact_btn = actions.compact.clone();

    div()
        .id("context-popover-backdrop")
        .absolute()
        .inset_0()
        .occlude()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            if let Some(cb) = &close_bg {
                cb(window, cx);
            }
        })
        .child(
            div()
                .id("context-popover-card")
                .absolute()
                .top(px(TOP_BAR_HEIGHT + 6.0))
                .right(px(16.0))
                .w(px(300.0))
                .p(px(14.0))
                .rounded(px(CARD_RADIUS))
                .bg(tokens.surface)
                .border_1()
                .border_color(tokens.border)
                .shadow(tokens.shadow_popover())
                .flex()
                .flex_col()
                .gap(px(10.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            Label::new(t(locale, TextKey::ContextWindowTitle))
                                .id("ctx-window-title")
                                .text_size(px(TEXT_UI_PX))
                                .text_color(tokens.text_primary),
                        )
                        .child(
                            Button::new("ctx-popover-close")
                                .icon(Icons::close(13.0, tokens.text_secondary))
                                .small()
                                .ghost()
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &close_btn {
                                        cb(window, cx);
                                    }
                                }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    Label::new(SharedString::from(format!(
                                        "{pct}% {}",
                                        t(locale, suffix)
                                    )))
                                    .id("ctx-used-pct")
                                    .text_size(px(TEXT_SMALL_PX))
                                    .text_color(tokens.text_primary),
                                )
                                .child(
                                    Label::new(SharedString::from(format!(
                                        "{count} / {context_window_tokens} tok"
                                    )))
                                    .text_size(px(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted),
                                ),
                        )
                        .child(
                            div()
                                .w(px(268.0))
                                .h(px(6.0))
                                .rounded_full()
                                .overflow_hidden()
                                .bg(tokens.surface_deep)
                                .child(
                                    div().h_full().rounded_full().bg(fill_color).with_animation(
                                        "ctx-bar-grow",
                                        crate::motion::surface_in(),
                                        move |el, p| el.w(px(bar_width * p)),
                                    ),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .p(px(10.0))
                        .rounded(px(ITEM_RADIUS))
                        .bg(tokens.surface_deep)
                        .child(metric_row(
                            "prompt",
                            t(locale, TextKey::ContextPromptTokens),
                            usage.prompt.to_string(),
                            tokens,
                        ))
                        .child(metric_row(
                            "completion",
                            t(locale, TextKey::ContextCompletionTokens),
                            usage.completion.to_string(),
                            tokens,
                        ))
                        .child(metric_row(
                            "total",
                            t(locale, TextKey::ContextTotalTurnUsage),
                            usage.total().to_string(),
                            tokens,
                        ))
                        .child(metric_row(
                            "trigger",
                            t(locale, TextKey::ContextAutoCompactTrigger),
                            format!("{compact_pct}%"),
                            tokens,
                        ))
                        .when_some(est_cost, |el, cost| {
                            el.child(metric_row(
                                "cost",
                                t(locale, TextKey::EstimatedCostLabel),
                                cost,
                                tokens,
                            ))
                        }),
                )
                .child(
                    Button::new("ctx-popover-compact")
                        .label(if busy {
                            t(locale, TextKey::ComposerPlaceholderBusy)
                        } else {
                            t(locale, TextKey::ContextCompactNow)
                        })
                        .small()
                        .primary()
                        .w_full()
                        .disabled(busy)
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &compact_btn {
                                cb(window, cx);
                            }
                        }),
                )
                .with_animation("ctx-popover-in", crate::motion::pop_in(), |el, p| {
                    el.opacity(crate::motion::settle_opacity(p))
                        .mt(px(crate::motion::slide_down(p, 6.0)))
                }),
        )
}

fn metric_row(
    key: &'static str,
    label: &'static str,
    value: String,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            Label::new(label)
                .id(SharedString::from(format!("ctx-metric-label-{key}")))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_secondary),
        )
        .child(
            Label::new(SharedString::from(value))
                .id(SharedString::from(format!("ctx-metric-val-{key}")))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_primary),
        )
}
