//! Compact top-right Context Usage Inspector popover (inspired by PI-Desktop).
//!
//! Keeps the current model-window budget separate from cumulative session usage and timing.

use std::rc::Rc;

use quench_core::{compaction::ContextCompactionPolicy, metrics::SessionStats};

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
    CARD_RADIUS, ITEM_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, TEXT_UI_PX, ThemeTokens,
};
use crate::views::top_bar::TokenUsage;

type Handler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Actions emitted by the Context Usage Inspector popover.
#[derive(Clone, Default)]
pub struct ContextPopoverActions {
    pub focus: Option<gpui_kit::FocusHandle>,
    pub scroll: gpui_kit::ScrollHandle,
    pub close: Option<Handler>,
    pub compact: Option<Handler>,
}

/// Renders the context inspector inside the conversation column. Only its body scrolls.
#[allow(clippy::too_many_arguments)]
pub fn render(
    locale: Locale,
    model_name: &str,
    usage: TokenUsage,
    stats: Option<SessionStats>,
    reported_prompt: Option<u32>,
    request_context: Option<quench_core::metrics::RequestContext>,
    viewport: gpui_kit::Size<gpui_kit::Pixels>,
    context_tokens_used: u64,
    context_window_tokens: u32,
    configured_budget: Option<u32>,
    policy: ContextCompactionPolicy,
    context_ratio: f32,
    remaining: bool,
    busy: bool,
    actions: ContextPopoverActions,
    tokens: &ThemeTokens,
) -> impl IntoElement + use<> {
    let est_cost = stats
        .as_ref()
        .and_then(|s| s.prompt_tokens.zip(s.completion_tokens))
        .or_else(|| {
            (usage.prompt > 0 || usage.completion > 0).then_some((usage.prompt, usage.completion))
        })
        .and_then(|(input, output)| quench_core::estimate_cost_usd(model_name, input, output))
        .map(quench_core::format_cost_usd);
    let rows = InspectorRows::new(locale, stats.as_ref());
    let (ratio, count, suffix) = if remaining {
        (
            1.0 - context_ratio.clamp(0., 1.),
            u64::from(context_window_tokens).saturating_sub(context_tokens_used),
            TextKey::ContextRemainingSuffix,
        )
    } else {
        (
            context_ratio.clamp(0., 1.),
            context_tokens_used,
            TextKey::ContextUsedSuffix,
        )
    };
    let pct = super::top_bar::context_percent_label(ratio);
    let fill_color = pressure_color(policy, context_ratio, tokens);
    let width = (f32::from(viewport.width) - 24.).clamp(0., 350.);
    let max_height = (f32::from(viewport.height) - 18.).max(0.);
    let bar_width = ((width - 26.).max(0.) * ratio).max(0.);
    let scroll = actions.scroll;
    let focus = actions.focus;
    let close_bg = actions.close.clone();
    let close_btn = actions.close;
    let compact_btn = actions.compact;

    // Keep the status-bar figures together and above the fold. All read the same
    // active session snapshot; the remaining-context gauge is not token usage.
    let session_summary = metric_card(tokens)
        .debug_selector(|| "ctx-session-summary".into())
        .child(section_heading(
            "ctx-session-counts",
            t(locale, TextKey::SessionStatistics),
            rows.counts,
            tokens,
        ))
        .child(metric_row(
            "tps",
            t(locale, TextKey::SessionTps),
            rows.tps,
            tokens,
        ))
        .child(metric_row(
            "lifetime",
            t(locale, TextKey::SessionLifetimeTokens),
            rows.total_compact,
            tokens,
        ))
        .child(metric_row(
            "cache-hit",
            t(locale, TextKey::SessionCacheHit),
            rows.hit,
            tokens,
        ));
    let session_tokens = metric_card(tokens)
        .child(section_heading(
            "ctx-token-total",
            t(locale, TextKey::SessionTokenUsage),
            rows.total,
            tokens,
        ))
        .child(metric_row(
            "uncached",
            t(locale, TextKey::SessionUncachedInput),
            rows.uncached,
            tokens,
        ))
        .child(metric_row(
            "cache-read",
            t(locale, TextKey::SessionCacheRead),
            rows.cached,
            tokens,
        ))
        .child(metric_row(
            "output",
            t(locale, TextKey::SessionOutput),
            rows.output,
            tokens,
        ))
        .when_some(est_cost, |el, cost| {
            el.child(metric_row(
                "cost",
                t(locale, TextKey::SessionEstimate),
                cost,
                tokens,
            ))
        });
    let session_times = metric_card(tokens)
        .child(
            div()
                .pb(px(3.))
                .border_b_1()
                .border_color(tokens.border)
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_primary)
                .child(t(locale, TextKey::SessionTimings)),
        )
        .child(metric_row(
            "model-time",
            t(locale, TextKey::SessionModelTime),
            rows.model_time,
            tokens,
        ))
        .child(metric_row(
            "tool-time",
            t(locale, TextKey::SessionToolTime),
            rows.tool_time,
            tokens,
        ))
        .child(metric_row(
            "ttft",
            t(locale, TextKey::SessionTtft),
            rows.ttft,
            tokens,
        ));
    let body = div()
        .id("ctx-scroll-body")
        .debug_selector(|| "ctx-scroll-body".to_owned())
        .flex()
        .flex_col()
        .min_h(px(0.))
        .gap(px(7.))
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .child(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(4.))
                        .child(
                            Label::new(SharedString::from(format!("{pct} {}", t(locale, suffix))))
                                .id("ctx-used-pct")
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(tokens.text_primary),
                        )
                        .child(
                            Label::new(SharedString::from(format!(
                                "{} / {} tok",
                                grouped(count),
                                grouped(u64::from(context_window_tokens))
                            )))
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(5.))
                        .rounded_full()
                        .overflow_hidden()
                        .bg(tokens.surface_deep)
                        .child(div().h_full().rounded_full().bg(fill_color).with_animation(
                            "ctx-bar-grow",
                            crate::motion::surface_in(),
                            move |el, p| el.w(px(bar_width * p)),
                        )),
                ),
        )
        .child(session_summary)
        .when_some(configured_budget, |el, budget| {
            el.child(metric_row(
                "configured-context",
                t(locale, TextKey::ConfiguredContextBudget),
                format!("{} tok", grouped(u64::from(budget))),
                tokens,
            ))
        })
        .child(
            metric_card(tokens)
                .child(render_compaction_policy(locale, policy, tokens))
                .child(
                    Button::new("ctx-popover-compact")
                        .label(if busy {
                            t(locale, TextKey::ComposerPlaceholderBusy)
                        } else {
                            t(locale, TextKey::ContextCompactNow)
                        })
                        .small()
                        .primary()
                        .tab_stop(true)
                        .w_full()
                        .disabled(busy)
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &compact_btn {
                                cb(window, cx);
                            }
                        }),
                ),
        )
        .child(session_tokens)
        .child(session_times)
        .child(composition_card(
            locale,
            reported_prompt,
            request_context,
            tokens,
        ))
        .when(rows.partial, |el| {
            el.child(
                div()
                    .id("ctx-partial-note")
                    .flex_none()
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted)
                    .child(t(locale, TextKey::SessionPartial)),
            )
        });

    div()
        .id("context-popover-backdrop")
        .absolute()
        .inset_0()
        .overflow_hidden()
        .flex()
        .flex_col()
        .items_end()
        .pt(px(6.))
        .pb(px(12.))
        .pr(px(12.))
        .occlude()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            if let Some(cb) = &close_bg {
                cb(window, cx);
            }
        })
        .child(
            div()
                .id("context-popover-card")
                .debug_selector(|| "ctx-card".to_owned())
                .min_h(px(0.))
                .w(px(width))
                .max_h(px(max_height))
                .p(px(12.))
                .rounded(px(CARD_RADIUS))
                .bg(tokens.surface)
                .border_1()
                .border_color(tokens.border)
                .shadow(tokens.shadow_popover())
                .flex()
                .flex_col()
                .gap(px(6.))
                .when_some(focus, |el, handle| el.track_focus(&handle))
                .on_key_down(move |event, window, cx| {
                    let offset = scroll.offset();
                    let limit = scroll.max_offset().y;
                    let page = scroll.bounds().size.height;
                    let y = match event.keystroke.key.as_str() {
                        "home" => px(0.),
                        "end" => -limit,
                        "pageup" => offset.y + page,
                        "pagedown" => offset.y - page,
                        "up" => offset.y + px(28.),
                        "down" => offset.y - px(28.),
                        _ => return,
                    };
                    scroll.set_offset(gpui_kit::point(offset.x, y.clamp(-limit, px(0.))));
                    window.refresh();
                    cx.stop_propagation();
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex_none()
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
                                .debug_selector(|| "ctx-popover-close".into())
                                .icon(Icons::close(13., tokens.text_secondary))
                                .small()
                                .ghost()
                                .tab_stop(true)
                                .accessibility_label(t(locale, TextKey::ContextInspectorClose))
                                .tooltip(t(locale, TextKey::ContextInspectorClose))
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &close_btn {
                                        cb(window, cx);
                                    }
                                }),
                        ),
                )
                .child(body)
                .with_animation("ctx-popover-in", crate::motion::pop_in(), |el, p| {
                    // Keep hit targets and the scroll viewport stationary from the first frame.
                    el.opacity(crate::motion::settle_opacity(p))
                }),
        )
}

/// The input total and each estimated category describe one request, never lifetime usage.
fn composition_card(
    locale: Locale,
    reported: Option<u32>,
    snapshot: Option<quench_core::metrics::RequestContext>,
    tokens: &ThemeTokens,
) -> gpui_kit::Div {
    let labels = match locale {
        Locale::En => [
            "Last request · context",
            "Provider input",
            "System instructions",
            "Conversation",
            "Tool definitions",
            "Tool calls",
            "Tool results",
            "Reasoning sent",
            "Images (not estimated)",
            "Estimates use UTF-8 bytes ÷ 4. Images and protocol overhead are excluded.",
            "No category data for this request.",
        ],
        Locale::ZhCn => [
            "最近一次请求 · 上下文构成",
            "服务商报告的输入",
            "系统指令",
            "对话正文",
            "工具定义",
            "工具调用",
            "工具结果",
            "回传推理",
            "图片（未估算）",
            "分类按 UTF-8 字节数 ÷ 4 估算，不含图片和协议开销。",
            "此请求没有分类记录。",
        ],
        Locale::ZhTw => [
            "最近一次請求 · 上下文組成",
            "服務商回報的輸入",
            "系統指令",
            "對話內容",
            "工具定義",
            "工具呼叫",
            "工具結果",
            "回傳推理",
            "圖片（未估算）",
            "分類以 UTF-8 位元組數 ÷ 4 估算，不含圖片與協定開銷。",
            "此請求沒有分類記錄。",
        ],
        Locale::Ja => [
            "直近のリクエスト · 内訳",
            "プロバイダーの入力値",
            "システム指示",
            "会話本文",
            "ツール定義",
            "ツール呼び出し",
            "ツール結果",
            "送信した推論",
            "画像（推定対象外）",
            "UTF-8 バイト数 ÷ 4 の推定値。画像や通信形式の分は含みません。",
            "このリクエストに内訳はありません。",
        ],
        Locale::Ko => [
            "최근 요청 · 구성",
            "제공자가 보고한 입력",
            "시스템 지침",
            "대화 본문",
            "도구 정의",
            "도구 호출",
            "도구 결과",
            "전송된 추론",
            "이미지(추정 제외)",
            "UTF-8 바이트 수 ÷ 4 추정치입니다. 이미지와 프로토콜 오버헤드는 제외합니다.",
            "이 요청의 분류 기록이 없습니다.",
        ],
        Locale::De => [
            "Letzte Anfrage · Kontext",
            "Vom Anbieter gemeldete Eingabe",
            "Systemanweisungen",
            "Gespräch",
            "Werkzeugdefinitionen",
            "Werkzeugaufrufe",
            "Werkzeugergebnisse",
            "Übertragene Denkschritte",
            "Bilder (nicht geschätzt)",
            "Schätzung: UTF-8-Bytes ÷ 4, ohne Bilder und Protokollaufwand.",
            "Für diese Anfrage liegen keine Kategorien vor.",
        ],
        Locale::Es => [
            "Última solicitud · contexto",
            "Entrada según el proveedor",
            "Instrucciones del sistema",
            "Conversación",
            "Definiciones de herramientas",
            "Llamadas a herramientas",
            "Resultados de herramientas",
            "Razonamiento enviado",
            "Imágenes (sin estimar)",
            "Estimaciones: bytes UTF-8 ÷ 4, sin imágenes ni sobrecarga del protocolo.",
            "No hay desglose para esta solicitud.",
        ],
        Locale::Fr => [
            "Dernière requête · contexte",
            "Entrée selon le fournisseur",
            "Instructions système",
            "Conversation",
            "Définitions des outils",
            "Appels aux outils",
            "Résultats des outils",
            "Raisonnement transmis",
            "Images (non estimées)",
            "Estimations : octets UTF-8 ÷ 4, hors images et surcoût du protocole.",
            "Aucune ventilation pour cette requête.",
        ],
        Locale::PtBr => [
            "Última solicitação · contexto",
            "Entrada informada pelo provedor",
            "Instruções do sistema",
            "Conversa",
            "Definições de ferramentas",
            "Chamadas de ferramentas",
            "Resultados de ferramentas",
            "Raciocínio enviado",
            "Imagens (não estimadas)",
            "Estimativas: bytes UTF-8 ÷ 4, sem imagens e sobrecarga do protocolo.",
            "Não há detalhamento para esta solicitação.",
        ],
    };
    let mut card = metric_card(tokens)
        .child(section_heading(
            "ctx-composition",
            labels[0],
            String::new(),
            tokens,
        ))
        .child(metric_row(
            "provider-input",
            labels[1],
            reported.map_or_else(
                || UNKNOWN.into(),
                |v| format!("{} tok", grouped(u64::from(v))),
            ),
            tokens,
        ));
    if let Some(s) = snapshot {
        for ((key, value), label) in [
            ("system", s.system),
            ("conversation", s.conversation),
            ("tool-schemas", s.tool_schemas),
            ("tool-calls", s.tool_calls),
            ("tool-results", s.tool_results),
            ("reasoning", s.reasoning),
        ]
        .into_iter()
        .zip(&labels[2..8])
        {
            card = card.child(metric_row(
                key,
                label,
                format!("≈ {} tok", grouped(value)),
                tokens,
            ));
        }
        if s.images > 0 {
            card = card.child(metric_row(
                "images",
                labels[8],
                s.images.to_string(),
                tokens,
            ));
        }
    }
    card.child(
        div()
            .text_size(px(TEXT_MICRO_PX))
            .text_color(tokens.text_muted)
            .child(labels[if snapshot.is_some() { 9 } else { 10 }]),
    )
}

fn metric_card(tokens: &ThemeTokens) -> gpui_kit::Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(3.))
        .p(px(8.))
        .rounded(px(ITEM_RADIUS))
        .bg(tokens.surface_deep)
}

fn section_heading(
    id: &'static str,
    title: &'static str,
    value: String,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    div()
        .debug_selector(move || id.to_owned())
        .flex()
        .items_center()
        .justify_between()
        .gap(px(6.))
        .pb(px(3.))
        .border_b_1()
        .border_color(tokens.border)
        .text_size(px(TEXT_SMALL_PX))
        .text_color(tokens.text_primary)
        .child(title)
        .child(
            Label::new(SharedString::from(value))
                .id(id)
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_primary),
        )
}

const UNKNOWN: &str = "—";

/// Values are preformatted separately from the layout so unknown, zero and partial
/// measurements have identical semantics in a live, reopened or switched session.
struct InspectorRows {
    total_compact: String,
    total: String,
    hit: String,
    uncached: String,
    cached: String,
    output: String,
    counts: String,
    model_time: String,
    tool_time: String,
    ttft: String,
    tps: String,
    partial: bool,
}

impl InspectorRows {
    fn new(locale: Locale, stats: Option<&SessionStats>) -> Self {
        let tokens = |value: Option<u64>| {
            value.map_or_else(|| UNKNOWN.into(), |v| format!("{} tok", grouped(v)))
        };
        let duration =
            |value: Option<u64>| value.map_or_else(|| UNKNOWN.into(), |ms| format_ms(locale, ms));
        let counts = stats.map_or_else(
            || UNKNOWN.into(),
            |s| {
                let steps = if s.partial && s.turns != 0 && s.steps == 0 {
                    UNKNOWN.into()
                } else {
                    grouped(s.steps)
                };
                t(locale, TextKey::SessionTurnsSteps)
                    .replace("{t}", &grouped(s.turns))
                    .replace("{s}", &steps)
            },
        );
        Self {
            total_compact: stats
                .and_then(|s| s.total_tokens)
                .map_or_else(|| UNKNOWN.into(), compact_tokens),
            total: tokens(stats.and_then(|s| s.total_tokens)),
            hit: stats
                .and_then(|s| s.cache_hit_percent)
                .filter(|v| v.is_finite())
                .map_or_else(|| UNKNOWN.into(), |v| format!("{v:.0}%")),
            uncached: tokens(stats.and_then(|s| s.uncached_input_tokens)),
            cached: tokens(stats.and_then(|s| s.cache_read_tokens)),
            output: tokens(stats.and_then(|s| s.completion_tokens)),
            counts,
            model_time: duration(stats.and_then(|s| s.model_ms)),
            tool_time: duration(stats.and_then(|s| s.tool_ms)),
            ttft: duration(
                stats
                    .and_then(|s| s.mean_ttft_ms)
                    .filter(|ms| ms.is_finite() && *ms >= 0.)
                    .map(|ms| ms.round() as u64),
            ),
            tps: stats
                .and_then(|s| s.output_tps)
                .filter(|v| v.is_finite() && *v >= 0.)
                .map_or_else(|| UNKNOWN.into(), |v| format!("{} tok/s", decimal(v))),
            partial: stats.is_none_or(|s| s.partial),
        }
    }
}

/// Overview precision only; the exact same total appears in the breakdown below.
fn compact_tokens(value: u64) -> String {
    let mut scale = 1u128;
    let units = ["", "K", "M", "B", "T", "Q", "E"];
    let value = u128::from(value);
    let mut unit = 0;
    // Carry the suffix at the rounding boundary (999,950 -> 1M, not 1000K).
    while unit + 1 < units.len() && (value * 10 + scale / 2) / scale >= 10_000 {
        unit += 1;
        scale *= 1_000;
    }
    let tenths = (value * 10 + scale / 2) / scale;
    let main = tenths / 10;
    let tenth = tenths % 10;
    let suffix = units[unit];
    if tenth == 0 {
        format!("{main}{suffix} tok")
    } else {
        format!("{main}.{tenth}{suffix} tok")
    }
}

fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut result = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, digit) in digits.bytes().enumerate() {
        if i != 0 && (digits.len() - i).is_multiple_of(3) {
            result.push(',');
        }
        result.push(char::from(digit));
    }
    result
}

fn decimal(v: f64) -> String {
    format!("{v:.1}").trim_end_matches(".0").to_owned()
}

fn format_ms(locale: Locale, ms: u64) -> String {
    let (min, sec, millis) = match locale {
        Locale::ZhCn | Locale::ZhTw => ("分", "秒", "毫秒"),
        Locale::Ja => ("分", "秒", "ミリ秒"),
        Locale::Ko => ("분", "초", "밀리초"),
        _ => (" min", " s", " ms"),
    };
    match ms {
        0 => format!("0{sec}"),
        1..1000 => format!("{ms}{millis}"),
        1000..60_000 => format!("{}{sec}", decimal(ms as f64 / 1000.)),
        _ => format!("{}{min} {}{sec}", ms / 60_000, ms / 1000 % 60),
    }
}

/// Occupancy band shared by the inspector and the composer gauge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContextPressure {
    Normal,
    High,
    Fallback,
    Emergency,
}

fn context_pressure(policy: ContextCompactionPolicy, ratio: f32) -> ContextPressure {
    match policy {
        ContextCompactionPolicy::Fixed { threshold } if ratio >= threshold => ContextPressure::High,
        ContextCompactionPolicy::Adaptive { emergency, .. } if ratio >= emergency => {
            ContextPressure::Emergency
        }
        ContextCompactionPolicy::Adaptive { fallback, .. } if ratio >= fallback => {
            ContextPressure::Fallback
        }
        ContextCompactionPolicy::Adaptive { high_pressure, .. } if ratio >= high_pressure => {
            ContextPressure::High
        }
        _ => ContextPressure::Normal,
    }
}

pub(super) fn pressure_color(
    policy: ContextCompactionPolicy,
    ratio: f32,
    tokens: &ThemeTokens,
) -> gpui_kit::Hsla {
    match context_pressure(policy, ratio) {
        ContextPressure::Normal => tokens.accent,
        ContextPressure::High => tokens.status_approval,
        ContextPressure::Fallback => tokens.status_error.opacity(0.78),
        ContextPressure::Emergency => tokens.status_error,
    }
}

fn threshold_label(ratio: f32) -> String {
    let pct = format!("{:.2}", f64::from(ratio) * 100.0);
    format!("{}%", pct.trim_end_matches('0').trim_end_matches('.'))
}

pub(super) fn render_compaction_policy(
    locale: Locale,
    policy: ContextCompactionPolicy,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let adaptive = matches!(policy, ContextCompactionPolicy::Adaptive { .. });
    let mut view = div()
        .flex()
        .flex_col()
        .min_w(px(0.))
        .gap(px(4.))
        .child(metric_row(
            "policy",
            t(locale, TextKey::ContextCompressionPolicy),
            t(
                locale,
                if adaptive {
                    TextKey::ContextAdaptiveCompression
                } else {
                    TextKey::ContextFixedCompression
                },
            )
            .to_owned(),
            tokens,
        ));
    match policy {
        ContextCompactionPolicy::Fixed { threshold } => view.child(metric_row(
            "trigger",
            t(locale, TextKey::ContextAutoCompactTrigger),
            threshold_label(threshold),
            tokens,
        )),
        ContextCompactionPolicy::Adaptive {
            high_pressure,
            fallback,
            emergency,
        } => {
            let mut thresholds = [
                ("high", TextKey::ContextHighPressure, high_pressure),
                ("fallback", TextKey::ContextCompressionFallback, fallback),
                ("emergency", TextKey::ContextEmergencyPressure, emergency),
            ];
            thresholds.sort_by(|a, b| a.2.total_cmp(&b.2));
            for (id, key, threshold) in thresholds {
                view = view.child(metric_row(
                    id,
                    t(locale, key),
                    threshold_label(threshold),
                    tokens,
                ));
            }
            view.child(
                div()
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted)
                    .child(t(locale, TextKey::ContextAdaptiveCompressionHint)),
            )
        }
    }
}

fn metric_row(
    key: &'static str,
    label: &'static str,
    value: String,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    div()
        .debug_selector(move || format!("ctx-row-{key}"))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(7.))
        .child(
            Label::new(label)
                .id(SharedString::from(format!("ctx-metric-label-{key}")))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_secondary),
        )
        .child(
            Label::new(SharedString::from(value))
                .id(SharedString::from(format!("ctx-metric-val-{key}")))
                .max_w(gpui_kit::relative(0.62))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_primary),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_stats() -> SessionStats {
        SessionStats {
            turns: 2,
            steps: 10,
            total_tokens: Some(1_237_458),
            prompt_tokens: Some(1_229_138),
            completion_tokens: Some(8_320),
            cache_read_tokens: Some(941_760),
            uncached_input_tokens: Some(287_378),
            cache_hit_percent: Some(76.62),
            model_ms: Some(274_000),
            tool_ms: Some(12_100),
            mean_ttft_ms: Some(24_500.),
            output_tps: Some(154.),
            partial: false,
        }
    }

    #[test]
    fn session_inspector_matches_both_reference_cards() {
        let rows = InspectorRows::new(Locale::ZhCn, Some(&fixture_stats()));
        assert_eq!(
            [
                rows.total.as_str(),
                &rows.hit,
                &rows.uncached,
                &rows.cached,
                &rows.output
            ],
            [
                "1,237,458 tok",
                "77%",
                "287,378 tok",
                "941,760 tok",
                "8,320 tok"
            ]
        );
        assert_eq!(
            [
                rows.counts.as_str(),
                &rows.model_time,
                &rows.tool_time,
                &rows.ttft,
                &rows.tps
            ],
            ["2 轮 · 10 步", "4分 34秒", "12.1秒", "24.5秒", "154 tok/s"]
        );
        assert!(!rows.partial);
    }

    #[test]
    fn summary_matches_status_reference_without_confusing_occupancy_or_rounding_the_breakdown() {
        let snapshot = SessionStats {
            turns: 1,
            steps: 16,
            total_tokens: Some(2_923_456),
            cache_hit_percent: Some(82.1),
            output_tps: Some(146.),
            ..Default::default()
        };
        let rows = InspectorRows::new(Locale::ZhCn, Some(&snapshot));
        assert_eq!(
            [
                rows.counts,
                rows.tps,
                rows.total_compact,
                rows.hit,
                rows.total
            ],
            [
                "1 轮 · 16 步",
                "146 tok/s",
                "2.9M tok",
                "82%",
                "2,923,456 tok"
            ]
        );
        let unknown = InspectorRows::new(Locale::ZhCn, None);
        assert_eq!(
            [
                unknown.counts,
                unknown.tps,
                unknown.total_compact,
                unknown.hit
            ],
            [UNKNOWN; 4]
        );
        for (n, s) in [
            (0, "0 tok"),
            (999, "999 tok"),
            (1_000, "1K tok"),
            (999_949, "999.9K tok"),
            (999_950, "1M tok"),
        ] {
            assert_eq!(compact_tokens(n), s);
        }
    }

    #[test]
    fn session_inspector_keeps_unknown_distinct_from_zero() {
        let rows = InspectorRows::new(Locale::En, None);
        assert_eq!([rows.total, rows.counts, rows.ttft, rows.tps], [UNKNOWN; 4]);
        assert!(rows.partial);
        let partial = SessionStats {
            turns: 1,
            completion_tokens: Some(0),
            tool_ms: Some(0),
            partial: true,
            ..Default::default()
        };
        let rows = InspectorRows::new(Locale::En, Some(&partial));
        assert_eq!(
            [
                rows.output.as_str(),
                &rows.tool_time,
                &rows.uncached,
                &rows.hit,
                &rows.counts
            ],
            ["0 tok", "0 s", UNKNOWN, UNKNOWN, "Turns: 1 · Steps: —"]
        );
        assert!(rows.partial);
        assert_eq!(
            InspectorRows::new(Locale::En, Some(&SessionStats::default())).counts,
            "Turns: 0 · Steps: 0"
        );
    }

    #[cfg(feature = "ui-test-support")]
    mod window {
        use super::*;
        use crate::state::UiThemeMode;
        use gpui_kit::{AppContext as _, Context, Render, TestAppContext, size};

        struct Harness {
            actions: ContextPopoverActions,
            stats: Option<SessionStats>,
            height: f32,
            width: f32,
            open: bool,
        }
        impl Render for Harness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let viewport = size(px(self.width), px(self.height));
                let open = cx.weak_entity();
                let close = cx.weak_entity();
                let mut actions = self.actions.clone();
                actions.close = Some(Rc::new(move |_, cx| {
                    let _ = close.update(cx, |v, cx| {
                        v.open = false;
                        cx.notify();
                    });
                }));
                div()
                    .relative()
                    .w(viewport.width)
                    .h(viewport.height)
                    .child(crate::views::composer::context_inspector_trigger(
                        Locale::ZhCn,
                        0.002,
                        true,
                        true,
                        ContextCompactionPolicy::Fixed { threshold: 0.8 },
                        Some(Rc::new(move |_, cx| {
                            let _ = open.update(cx, |v, cx| {
                                v.open = true;
                                cx.notify();
                            });
                        })),
                        &ThemeTokens::for_mode(UiThemeMode::PureWhite),
                    ))
                    .children(self.open.then(|| {
                        super::super::render(
                            Locale::ZhCn,
                            "model",
                            TokenUsage {
                                prompt: 0,
                                completion: 0,
                            },
                            self.stats.clone(),
                            Some(5_666),
                            Some(quench_core::metrics::RequestContext {
                                system: 600,
                                conversation: 5_000,
                                ..Default::default()
                            }),
                            viewport,
                            5_666,
                            1_050_000,
                            None,
                            ContextCompactionPolicy::from_acp(
                                &quench_core::acp::AcpConfig::default_for_window(1_050_000),
                                0.8,
                            ),
                            5_666. / 1_050_000.,
                            true,
                            false,
                            actions,
                            &ThemeTokens::for_mode(UiThemeMode::PureWhite),
                        )
                    }))
            }
        }

        #[gpui_kit::test]
        fn request_composition_overlay_neither_covers_nor_resizes_neighboring_panes(
            cx: &mut TestAppContext,
        ) {
            use std::cell::Cell;
            struct Panes(gpui_kit::Entity<Harness>, Rc<Cell<u32>>);
            impl Render for Panes {
                fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                    let side = |id: &'static str, w, n| {
                        let hits = self.1.clone();
                        div()
                            .id(id)
                            .debug_selector(move || id.into())
                            .w(px(w))
                            .h_full()
                            .flex_none()
                            .on_click(move |_, _, _| hits.set(hits.get() + n))
                    };
                    div()
                        .w(px(540.))
                        .h(px(400.))
                        .flex()
                        .child(side("context-test-left", 90., 1))
                        .child(self.0.clone())
                        .child(side("context-test-right", 130., 10))
                }
            }
            cx.update(gpui_kit::init);
            let hits = Rc::new(Cell::new(0u32));
            let handle = hits.clone();
            let (_, cx) = cx.add_window_view(|window, cx| {
                let inner = cx.new(|_| Harness {
                    actions: Default::default(),
                    stats: None,
                    height: 400.,
                    width: 320.,
                    open: false,
                });
                let root = cx.new(|_| Panes(inner, handle));
                gpui_kit::base::Root::new(root, window, cx)
            });
            cx.update(|w, cx| w.draw(cx).clear(cx));
            let left = cx.debug_bounds("context-test-left").unwrap();
            let right = cx.debug_bounds("context-test-right").unwrap();
            let chip = cx.debug_bounds("composer-context-chip").unwrap();
            cx.simulate_click(chip.center(), Default::default());
            cx.update(|w, cx| w.draw(cx).clear(cx));
            let card = cx.debug_bounds("ctx-card").unwrap();
            assert!(card.left() >= left.right() && card.right() <= right.left());
            for (id, bounds) in [("context-test-left", left), ("context-test-right", right)] {
                assert_eq!(cx.debug_bounds(id), Some(bounds));
                cx.simulate_click(bounds.center(), Default::default());
            }
            assert_eq!(
                hits.get(),
                11,
                "neighboring panes are not under the inspector backdrop"
            );
            assert!(cx.debug_bounds("ctx-card").is_some());
        }

        #[gpui_kit::test]
        fn populated_context_inspector_fits_normal_window_and_stacks_rows(cx: &mut TestAppContext) {
            cx.update(gpui_kit::init);
            let (_, cx) = cx.add_window_view(|window, cx| {
                let view = cx.new(|_| Harness {
                    actions: Default::default(),
                    stats: Some(fixture_stats()),
                    height: 680.,
                    width: 460.,
                    open: true,
                });
                gpui_kit::base::Root::new(view, window, cx)
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let card = cx.debug_bounds("ctx-card").unwrap();
            let body = cx.debug_bounds("ctx-scroll-body").unwrap();
            assert!(card.left() >= px(0.) && card.right() <= px(460.) && card.bottom() <= px(680.));
            let mut prior = body.top();
            for name in [
                "ctx-session-counts",
                "ctx-row-tps",
                "ctx-row-lifetime",
                "ctx-row-cache-hit",
                "ctx-token-total",
                "ctx-row-uncached",
                "ctx-row-cache-read",
                "ctx-row-output",
                "ctx-row-model-time",
                "ctx-row-tool-time",
                "ctx-row-ttft",
            ] {
                let row = cx.debug_bounds(name).expect(name);
                assert!(
                    row.top() >= prior && row.bottom() <= body.bottom(),
                    "{name}: {row:?} outside {body:?}"
                );
                prior = row.bottom();
            }
        }

        #[gpui_kit::test]
        fn actual_compact_trigger_opens_low_occupancy_summary_at_304px(cx: &mut TestAppContext) {
            cx.update(gpui_kit::init);
            let (_, cx) = cx.add_window_view(|window, cx| {
                let v = cx.new(|_| Harness {
                    actions: Default::default(),
                    stats: Some(fixture_stats()),
                    width: 304.,
                    height: 300.,
                    open: false,
                });
                gpui_kit::base::Root::new(v, window, cx)
            });
            cx.update(|w, cx| w.draw(cx).clear(cx));
            assert!(cx.debug_bounds("ctx-card").is_none());
            let trigger = cx
                .debug_bounds("composer-context-chip")
                .expect("context details button even below one percent");
            cx.simulate_click(trigger.center(), Default::default());
            cx.update(|w, cx| w.draw(cx).clear(cx));
            let body = cx.debug_bounds("ctx-scroll-body").unwrap();
            let summary = cx.debug_bounds("ctx-session-summary").unwrap();
            assert!(
                summary.left() >= px(0.)
                    && summary.right() <= px(304.)
                    && summary.top() >= body.top()
                    && summary.bottom() <= body.bottom()
            );
            for name in [
                "ctx-session-counts",
                "ctx-row-tps",
                "ctx-row-lifetime",
                "ctx-row-cache-hit",
            ] {
                let row = cx
                    .debug_bounds(name)
                    .expect("summary metric visible before scrolling");
                assert!(
                    row.top() >= summary.top()
                        && row.bottom() <= summary.bottom()
                        && row.left() >= summary.left()
                        && row.right() <= summary.right()
                );
            }
            let close = cx.debug_bounds("ctx-popover-close").unwrap();
            cx.simulate_click(close.center(), Default::default());
            cx.update(|w, cx| w.draw(cx).clear(cx));
            assert!(cx.debug_bounds("ctx-card").is_none());
        }

        #[gpui_kit::test]
        fn absent_context_inspector_stays_in_short_window(cx: &mut TestAppContext) {
            cx.update(gpui_kit::init);
            let (_, cx) = cx.add_window_view(|window, cx| {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                let view = cx.new(|_| Harness {
                    actions: ContextPopoverActions {
                        focus: Some(focus),
                        ..Default::default()
                    },
                    stats: None,
                    height: 280.,
                    width: 304.,
                    open: true,
                });
                gpui_kit::base::Root::new(view, window, cx)
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let card = cx.debug_bounds("ctx-card").unwrap();
            let body = cx.debug_bounds("ctx-scroll-body").unwrap();
            assert!(card.top() >= px(6.) && card.bottom() <= px(280.));
            assert!(
                body.top() > card.top()
                    && body.size.height > px(0.)
                    && body.bottom() <= card.bottom()
            );
            cx.simulate_keystrokes("end");
            cx.update(|window, cx| window.draw(cx).clear(cx));
            for id in [
                "ctx-row-system",
                "ctx-row-conversation",
                "ctx-row-tool-schemas",
                "ctx-row-tool-calls",
                "ctx-row-tool-results",
                "ctx-row-reasoning",
            ] {
                let row = cx.debug_bounds(id).expect(id);
                assert!(row.left() >= card.left() && row.right() <= card.right());
            }
            let last = cx
                .debug_bounds("ctx-row-reasoning")
                .expect("last breakdown row after End");
            assert!(
                last.top() >= body.top() && last.bottom() <= body.bottom(),
                "{last:?} outside {body:?}"
            );
        }
    }
    #[test]
    fn context_pressure_matches_adaptive_bands_and_fixed_mode() {
        let acp = quench_core::acp::AcpConfig::default_for_window(128_000);
        let adaptive = ContextCompactionPolicy::from_acp(&acp, 0.8);
        assert_eq!(context_pressure(adaptive, 0.749), ContextPressure::Normal);
        assert_eq!(context_pressure(adaptive, 0.75), ContextPressure::High);
        assert_eq!(context_pressure(adaptive, 0.80), ContextPressure::High);
        assert_eq!(context_pressure(adaptive, 0.92), ContextPressure::Fallback);
        assert_eq!(context_pressure(adaptive, 0.95), ContextPressure::Emergency);

        let adaptive_custom = ContextCompactionPolicy::from_acp(&acp, 0.97);
        assert_eq!(
            context_pressure(adaptive_custom, 0.92),
            ContextPressure::High
        );
        assert_eq!(
            context_pressure(adaptive_custom, 0.95),
            ContextPressure::Emergency
        );

        let fixed = ContextCompactionPolicy::Fixed { threshold: 0.62 };
        assert_eq!(context_pressure(fixed, 0.619), ContextPressure::Normal);
        assert_eq!(context_pressure(fixed, 0.62), ContextPressure::High);
        assert_eq!(context_pressure(fixed, 0.95), ContextPressure::High);
    }

    #[test]
    fn threshold_label_shows_configured_precision_without_float_artifacts() {
        assert_eq!(threshold_label(0.92), "92%");
        assert_eq!(threshold_label(0.9325), "93.25%");
    }
}
