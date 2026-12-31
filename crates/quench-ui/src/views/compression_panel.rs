//! Right-drawer Compression inspector displaying live Billion-Context (ACP)
//! blocks, compressible ranges, CCR telemetry, and hard compaction checkpoints.

use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement,
    StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px,
};
use quench_core::acp::{AcpBlockSummary, AcpOverview, format_tokens_k};

use crate::i18n::Locale;
use crate::icons::Icons;
use crate::state::{AppState, TimelineItem};
use crate::theme::{
    CARD_RADIUS, ITEM_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, TEXT_UI_PX, ThemeTokens,
};

type Handler = Rc<dyn Fn(&mut Window, &mut App)>;
type ToggleBlockHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// Callbacks emitted by the Compression drawer tab.
#[derive(Clone, Default)]
pub struct CompressionPanelActions {
    pub refresh: Option<Handler>,
    pub compact_now: Option<Handler>,
    pub toggle_block: Option<ToggleBlockHandler>,
}

fn copy(locale: Locale, en: &'static str, zh: &'static str, tw: &'static str) -> &'static str {
    match locale {
        Locale::ZhCn => zh,
        Locale::ZhTw => tw,
        _ => en,
    }
}

/// Renders the Compression inspector inside the right workspace drawer.
#[allow(clippy::too_many_arguments)]
pub fn render(
    locale: Locale,
    overview: Option<&AcpOverview>,
    session_state: Option<&AppState>,
    expanded_blocks: &HashSet<String>,
    loading: bool,
    busy: bool,
    has_session: bool,
    actions: CompressionPanelActions,
    tokens: &ThemeTokens,
) -> AnyElement {
    let refresh_cb = actions.refresh.clone();
    let compact_cb = actions.compact_now.clone();
    let toggle_cb = actions.toggle_block.clone();

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .pb(px(10.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .min_w(px(0.))
                .child(Icons::layers(14., tokens.accent))
                .child(
                    div()
                        .text_size(px(TEXT_UI_PX))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary)
                        .truncate()
                        .child(copy(locale, "Compression", "压缩", "壓縮")),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(
                    Button::new("acp-panel-refresh")
                        .ghost()
                        .xsmall()
                        .icon(Icons::refresh(12., tokens.text_secondary))
                        .label(copy(locale, "Refresh", "刷新", "重新整理"))
                        .disabled(!has_session || loading)
                        .when_some(refresh_cb, |btn, cb| {
                            btn.on_click(move |_, window, cx| cb(window, cx))
                        }),
                )
                .child(
                    Button::new("acp-panel-compact")
                        .ghost()
                        .xsmall()
                        .label(copy(locale, "Compact", "压缩", "壓縮"))
                        .disabled(!has_session || busy)
                        .when_some(compact_cb, |btn, cb| {
                            btn.on_click(move |_, window, cx| cb(window, cx))
                        }),
                ),
        );

    let mut body = div()
        .id("compression-panel-scroll")
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .gap(px(10.))
        .pr(px(2.));

    if !has_session {
        body = body.child(empty_card(
            copy(
                locale,
                "Open a conversation to inspect compression.",
                "打开一个会话后即可查看压缩状态。",
                "開啟一個會話後即可查看壓縮狀態。",
            ),
            tokens,
        ));
    } else if let Some(ov) = overview {
        body = body.child(render_summary_card(locale, ov, tokens));

        let active: Vec<&AcpBlockSummary> = ov.blocks.iter().filter(|b| !b.retired).collect();
        let retired: Vec<&AcpBlockSummary> = ov.blocks.iter().filter(|b| b.retired).collect();

        body = body.child(section_title(
            copy(locale, "Active Blocks", "活跃压缩块", "活躍壓縮塊"),
            Some(active.len().to_string()),
            tokens,
        ));
        if active.is_empty() {
            body = body.child(empty_card(
                copy(
                    locale,
                    "No ACP blocks yet. Long conversations compress automatically as context grows.",
                    "暂无 ACP 压缩块。长对话上下文增长后会自动分层折叠。",
                    "暫無 ACP 壓縮塊。長對話上下文增長後會自動分層折疊。",
                ),
                tokens,
            ));
        } else {
            for block in active {
                let expanded = expanded_blocks.contains(&block.block_id);
                body = body.child(render_block_card(
                    locale,
                    block,
                    expanded,
                    toggle_cb.clone(),
                    tokens,
                ));
            }
        }

        if !ov.compressible_ranges.is_empty() {
            body = body.child(section_title(
                copy(locale, "Compressible Ranges", "可压缩范围", "可壓縮範圍"),
                Some(ov.compressible_ranges.len().to_string()),
                tokens,
            ));
            let mut list = div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .p(px(8.))
                .rounded(px(CARD_RADIUS))
                .border_1()
                .border_color(tokens.border_subtle)
                .bg(tokens.surface);
            for (idx, range) in ov.compressible_ranges.iter().take(12).enumerate() {
                list = list.child(
                    div()
                        .id(("acp-range", idx))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .px(px(6.))
                        .py(px(4.))
                        .rounded(px(ITEM_RADIUS))
                        .bg(tokens.canvas.opacity(0.6))
                        .child(
                            div()
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_primary)
                                .truncate()
                                .child(format!("{}–{}", range.start_ref, range.end_ref)),
                        )
                        .child(
                            div()
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted)
                                .child(format!("{} tok", format_tokens_k(range.tokens))),
                        ),
                );
            }
            if ov.compressible_ranges.len() > 12 {
                list = list.child(
                    div()
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted)
                        .px(px(6.))
                        .child(format!(
                            "+{} {}",
                            ov.compressible_ranges.len() - 12,
                            copy(locale, "more", "个更多范围", "個更多範圍")
                        )),
                );
            }
            body = body.child(list);
        }

        if !retired.is_empty() {
            body = body.child(section_title(
                copy(locale, "Retired Blocks", "已退场块", "已退場塊"),
                Some(retired.len().to_string()),
                tokens,
            ));
            let ids = retired
                .iter()
                .map(|b| format!("{}[T{}]", b.block_id, b.tier))
                .collect::<Vec<_>>()
                .join(", ");
            body = body.child(
                div()
                    .p(px(8.))
                    .rounded(px(CARD_RADIUS))
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .bg(tokens.surface)
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted)
                    .child(ids),
            );
        }
    } else if loading {
        body = body.child(empty_card(
            copy(
                locale,
                "Loading compression telemetry…",
                "正在读取压缩状态…",
                "正在讀取壓縮狀態…",
            ),
            tokens,
        ));
    }

    // Hard compaction checkpoints from the durable session transcript.
    let checkpoints: Vec<(usize, usize, String)> = session_state
        .map(|state| {
            state
                .items
                .iter()
                .filter_map(|item| match item {
                    TimelineItem::ContextCompacted {
                        before_messages,
                        after_messages,
                        summary_preview,
                        ..
                    } => Some((*before_messages, *after_messages, summary_preview.clone())),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();

    if !checkpoints.is_empty() {
        body = body.child(section_title(
            copy(
                locale,
                "Compaction Checkpoints",
                "硬压缩检查点",
                "硬壓縮檢查點",
            ),
            Some(checkpoints.len().to_string()),
            tokens,
        ));
        for (idx, (before, after, preview)) in checkpoints.iter().enumerate() {
            body = body.child(
                div()
                    .id(("hard-compact-ckpt", idx))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .p(px(8.))
                    .rounded(px(CARD_RADIUS))
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .bg(tokens.surface)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(TEXT_MICRO_PX))
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(tokens.text_primary)
                                    .child(format!("#{} · {before} → {after}", idx + 1)),
                            )
                            .child(
                                div()
                                    .text_size(px(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted)
                                    .child(copy(locale, "msgs", "条消息", "則訊息")),
                            ),
                    )
                    .when(!preview.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_secondary)
                                .child(preview.clone()),
                        )
                    }),
            );
        }
    }

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .child(header)
        .child(body)
        .into_any_element()
}

fn render_summary_card(locale: Locale, ov: &AcpOverview, tokens: &ThemeTokens) -> AnyElement {
    let window = ov.window_tokens.max(1);
    let ratio = (ov.context_tokens as f32 / window as f32).clamp(0.0, 1.0);
    let pct = (ratio * 100.0).round() as u32;
    let fill_color = if ratio >= 0.85 {
        tokens.status_error
    } else if ratio >= 0.65 {
        tokens.status_approval
    } else {
        tokens.accent
    };

    let (status_label, status_color) = if !ov.enabled {
        (
            copy(
                locale,
                "ACP off · hard compact only",
                "ACP 已关闭 · 仅硬压缩",
                "ACP 已關閉 · 僅硬壓縮",
            ),
            tokens.text_muted,
        )
    } else if ov.t1_harvest_stall {
        (
            copy(
                locale,
                "T1 harvest low · retrying next turn",
                "T1 回收偏少 · 下轮继续",
                "T1 回收偏少 · 下輪繼續",
            ),
            tokens.status_approval,
        )
    } else if ov.estimate_hold_streak > ov.max_estimate_hold_rounds {
        (
            copy(
                locale,
                "Estimate fallback (no usage sample)",
                "无计费样本 · 估算回退",
                "無計費樣本 · 估算回退",
            ),
            tokens.status_approval,
        )
    } else {
        (
            copy(locale, "Healthy", "运行正常", "運行正常"),
            tokens.status_ok,
        )
    };

    let tiers_text = format!(
        "T1:{}  T2:{}  T3:{}",
        ov.tier_counts[0], ov.tier_counts[1], ov.tier_counts[2]
    );
    let ccr_text = if ov.ccr_enabled || ov.ccr_stored_count > 0 {
        format!("{} / {}", ov.ccr_stored_count, ov.ccr_retrieval_count)
    } else {
        copy(locale, "Off", "未启用", "未啟用").to_string()
    };

    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(10.))
        .rounded(px(CARD_RADIUS))
        .border_1()
        .border_color(tokens.border_subtle)
        .bg(tokens.surface)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(TEXT_SMALL_PX))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(tokens.text_primary)
                        .child(format!(
                            "{} / {}",
                            format_tokens_k(ov.context_tokens),
                            format_tokens_k(window)
                        )),
                )
                .child(
                    div()
                        .text_size(px(TEXT_SMALL_PX))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(fill_color)
                        .child(format!("{pct}%")),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(6.))
                .rounded(px(999.))
                .bg(tokens.canvas)
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .rounded(px(999.))
                        .bg(fill_color)
                        .w(gpui_kit::relative(ratio.max(0.01))),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child(div().w(px(6.)).h(px(6.)).rounded(px(999.)).bg(status_color))
                        .child(
                            div()
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(status_color)
                                .child(status_label),
                        ),
                )
                .child(
                    div()
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted)
                        .child(tiers_text),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .pt(px(6.))
                .border_t_1()
                .border_color(tokens.border_subtle)
                .child(stat_row(
                    copy(locale, "Active / Created", "活跃 / 总创建", "活躍 / 總建立"),
                    format!("{} / {}", ov.active_block_count, ov.total_created_blocks),
                    tokens,
                ))
                .child(stat_row(
                    copy(locale, "Cumulative Folded", "累计折叠", "累計折疊"),
                    format!(
                        "{} tok",
                        format_tokens_k(ov.cumulative_compressed_tokens as usize)
                    ),
                    tokens,
                ))
                .child(stat_row(
                    copy(
                        locale,
                        "CCR Store / Retrieve",
                        "CCR 卸载 / 取回",
                        "CCR 卸載 / 取回",
                    ),
                    ccr_text,
                    tokens,
                )),
        )
        .into_any_element()
}

fn render_block_card(
    locale: Locale,
    block: &AcpBlockSummary,
    expanded: bool,
    toggle: Option<ToggleBlockHandler>,
    tokens: &ThemeTokens,
) -> AnyElement {
    let span = match (&block.start_ref, &block.end_ref) {
        (Some(s), Some(e)) => format!("{s}–{e}"),
        _ => format!(
            "{} {}",
            block.message_count,
            copy(locale, "msgs", "条", "則")
        ),
    };
    let saved_pct = if block.compressed_tokens > 0 {
        let kept = block.summary_tokens.min(block.compressed_tokens);
        (((block.compressed_tokens - kept) as f64 / block.compressed_tokens as f64) * 100.0).round()
            as u32
    } else {
        0
    };
    let tier_color = match block.tier {
        3 => tokens.status_error,
        2 => tokens.status_approval,
        _ => tokens.accent,
    };
    let block_id_click = block.block_id.clone();
    let header_row = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(6.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .min_w(px(0.))
                .child(if expanded {
                    Icons::chevron_down(12., tokens.text_muted)
                } else {
                    Icons::chevron_right(12., tokens.text_muted)
                })
                .child(
                    div()
                        .text_size(px(TEXT_SMALL_PX))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary)
                        .child(block.block_id.clone()),
                )
                .child(
                    div()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(tier_color.opacity(0.14))
                        .text_size(px(TEXT_MICRO_PX))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(tier_color)
                        .child(format!("T{}", block.tier)),
                )
                .child(
                    div()
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted)
                        .truncate()
                        .child(span),
                ),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(TEXT_MICRO_PX))
                .text_color(tokens.text_secondary)
                .child(format!(
                    "{}→{} (-{}%)",
                    format_tokens_k(block.compressed_tokens),
                    format_tokens_k(block.summary_tokens),
                    saved_pct
                )),
        );

    div()
        .id(gpui_kit::ElementId::Name(
            format!("acp-block:{}", block.block_id).into(),
        ))
        .flex()
        .flex_col()
        .gap(px(4.))
        .p(px(8.))
        .rounded(px(CARD_RADIUS))
        .border_1()
        .border_color(if expanded {
            tokens.border
        } else {
            tokens.border_subtle
        })
        .bg(tokens.surface)
        .cursor_pointer()
        .hover(|s| s.border_color(tokens.border))
        .when_some(toggle, |el, cb| {
            el.on_click(move |_, window, cx| cb(block_id_click.clone(), window, cx))
        })
        .child(header_row)
        .when_some(
            block.topic.as_ref().filter(|t| !t.trim().is_empty()),
            |el, topic| {
                el.child(
                    div()
                        .pl(px(18.))
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_secondary)
                        .truncate()
                        .child(topic.clone()),
                )
            },
        )
        .when(expanded, |el| {
            el.child(
                div()
                    .mt(px(4.))
                    .p(px(8.))
                    .rounded(px(ITEM_RADIUS))
                    .bg(tokens.canvas)
                    .text_size(px(TEXT_SMALL_PX))
                    .text_color(tokens.text_primary)
                    .child(block.summary.clone()),
            )
        })
        .into_any_element()
}

fn section_title(label: &'static str, count: Option<String>, tokens: &ThemeTokens) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .pt(px(4.))
        .child(
            div()
                .text_size(px(TEXT_MICRO_PX))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(tokens.text_muted)
                .child(label),
        )
        .when_some(count, |el, c| {
            el.child(
                div()
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted)
                    .child(c),
            )
        })
        .into_any_element()
}

fn stat_row(label: &'static str, value: String, tokens: &ThemeTokens) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(TEXT_MICRO_PX))
                .text_color(tokens.text_muted)
                .child(label),
        )
        .child(
            div()
                .text_size(px(TEXT_MICRO_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(tokens.text_primary)
                .child(value),
        )
        .into_any_element()
}

fn empty_card(message: &'static str, tokens: &ThemeTokens) -> AnyElement {
    div()
        .p(px(12.))
        .rounded(px(CARD_RADIUS))
        .border_1()
        .border_color(tokens.border_subtle)
        .bg(tokens.surface)
        .text_size(px(TEXT_SMALL_PX))
        .text_color(tokens.text_muted)
        .child(message)
        .into_any_element()
}
