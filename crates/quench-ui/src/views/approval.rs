//! Inline human-in-the-loop approval & Diff review card pinned directly above the composer.
//!
//! The destination is the primary preview for browser navigation. Unknown
//! tool inputs and other actions keep their inspectable argument or diff view.

use crate::views::controls::FocusVisibleButton as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::text::TextView;
use gpui_kit::component::theme::Theme;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ElementId, Entity, Hsla, InteractiveElement as _, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div, px, rems,
};
use quench_core::{ApprovalKind, ApprovalRequest};

use crate::i18n::{self, Locale, TextKey};
use crate::icons::Icons;
use crate::state::{DiffLine, DiffLineKind, parse_unified_diff};
use crate::theme::{
    APPROVAL_ACCENT_BAR_WIDTH, APPROVAL_MAX_BODY_HEIGHT, CARD_RADIUS, ITEM_RADIUS,
    MONO_LINE_HEIGHT_REMS, TEXT_MONO_PX, TEXT_SMALL_PX, ThemeTokens, text_view_style,
};

/// Longest diff rendered before the list is truncated for display.
pub const MAX_RENDERED_DIFF_LINES: usize = 2_000;

/// One unified diff row paired with optional old/new line numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberedDiffLine<'a> {
    pub kind: DiffLineKind,
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub text: &'a str,
}

/// Annotates [`DiffLine`] entries with old/new line numbers parsed from `@@ -a,b +c,d @@` hunks.
pub fn number_diff_lines<'a>(lines: &'a [DiffLine]) -> Vec<NumberedDiffLine<'a>> {
    let mut old_cur: Option<usize> = None;
    let mut new_cur: Option<usize> = None;
    let mut out = Vec::with_capacity(lines.len());

    for line in lines {
        match line.kind {
            DiffLineKind::Hunk => {
                let (o, n) = parse_hunk_starts(&line.text);
                old_cur = o;
                new_cur = n;
                out.push(NumberedDiffLine {
                    kind: line.kind,
                    old_line: None,
                    new_line: None,
                    text: &line.text,
                });
            }
            DiffLineKind::Added => {
                let n = new_cur;
                if let Some(ref mut v) = new_cur {
                    *v += 1;
                }
                out.push(NumberedDiffLine {
                    kind: line.kind,
                    old_line: None,
                    new_line: n,
                    text: &line.text,
                });
            }
            DiffLineKind::Removed => {
                let o = old_cur;
                if let Some(ref mut v) = old_cur {
                    *v += 1;
                }
                out.push(NumberedDiffLine {
                    kind: line.kind,
                    old_line: o,
                    new_line: None,
                    text: &line.text,
                });
            }
            DiffLineKind::Context => {
                let o = old_cur;
                let n = new_cur;
                if let Some(ref mut v) = old_cur {
                    *v += 1;
                }
                if let Some(ref mut v) = new_cur {
                    *v += 1;
                }
                out.push(NumberedDiffLine {
                    kind: line.kind,
                    old_line: o,
                    new_line: n,
                    text: &line.text,
                });
            }
            DiffLineKind::Header => {
                out.push(NumberedDiffLine {
                    kind: line.kind,
                    old_line: None,
                    new_line: None,
                    text: &line.text,
                });
            }
        }
    }
    out
}

fn parse_hunk_starts(header: &str) -> (Option<usize>, Option<usize>) {
    let Some(rest) = header.strip_prefix("@@ ") else {
        return (None, None);
    };
    let Some((range_part, _)) = rest.split_once(" @@") else {
        return (None, None);
    };
    let mut parts = range_part.split_whitespace();
    let old_start = parts
        .next()
        .and_then(|s| s.strip_prefix('-'))
        .and_then(|s| s.split(',').next())
        .and_then(|n| n.parse::<usize>().ok());
    let new_start = parts
        .next()
        .and_then(|s| s.strip_prefix('+'))
        .and_then(|s| s.split(',').next())
        .and_then(|n| n.parse::<usize>().ok());
    (old_start, new_start)
}

/// Total line counts of a diff, used for the `+n -m` badge.
pub fn diff_counts(diff: &str) -> (usize, usize) {
    counts_for_lines(&parse_unified_diff(diff))
}

fn counts_for_lines(lines: &[DiffLine]) -> (usize, usize) {
    lines
        .iter()
        .fold((0, 0), |(added, removed), line| match line.kind {
            DiffLineKind::Added => (added + 1, removed),
            DiffLineKind::Removed => (added, removed + 1),
            _ => (added, removed),
        })
}

/// `+3 -1` style badge.
pub fn diff_badge(diff: &str) -> String {
    let (added, removed) = diff_counts(diff);
    format!("+{added} -{removed}")
}

/// Foreground colour of a diff line resolved from [`ThemeTokens`].
pub fn diff_line_fg(kind: DiffLineKind, tokens: &ThemeTokens) -> Hsla {
    tokens.diff_line_fg(kind)
}

/// Background colour of a diff line resolved from [`ThemeTokens`].
pub fn diff_line_bg(kind: DiffLineKind, tokens: &ThemeTokens) -> Option<Hsla> {
    tokens.diff_line_bg(kind)
}

fn render_diff_line(
    line: &NumberedDiffLine<'_>,
    index: usize,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let gutter_num = line
        .new_line
        .or(line.old_line)
        .map(|n| format!("{n:>4}"))
        .unwrap_or_else(|| "    ".to_string());
    let mut element = div()
        .id(ElementId::Name(SharedString::from(format!("diff-{index}"))))
        .flex()
        .flex_row()
        .items_start()
        .gap(px(8.0))
        .w_full()
        .px(px(10.0))
        .py(px(1.5))
        .line_height(rems(MONO_LINE_HEIGHT_REMS))
        .child(
            Label::new(SharedString::from(gutter_num))
                .id(SharedString::from(format!("diff-ln-{index}")))
                .text_size(px(TEXT_MONO_PX))
                .text_color(tokens.text_muted),
        )
        .child(
            div().flex_1().min_w(px(0.0)).child(
                Label::new(SharedString::from(line.text.to_string()))
                    .id(SharedString::from(format!("diff-txt-{index}")))
                    .text_size(px(TEXT_MONO_PX))
                    .text_color(diff_line_fg(line.kind, tokens)),
            ),
        );
    if let Some(bg) = diff_line_bg(line.kind, tokens) {
        element = element.bg(bg);
    }
    element
}

/// Navigation has exactly one previewable argument. Any new or malformed
/// argument shape must fall back to the complete argument view.
fn browser_destination<'a>(
    tool_name: &str,
    summary: &'a str,
    arguments: &serde_json::Value,
) -> Option<&'a str> {
    if tool_name != "browser_navigate"
        || arguments.as_object().is_none_or(|obj| obj.len() != 1)
        || !arguments
            .get("url")
            .is_some_and(serde_json::Value::is_string)
    {
        return None;
    }

    // The browser tool creates this summary after normalization and validation.
    // Don't show the raw model input as if it were the effective destination.
    let summary = summary
        .strip_prefix(quench_core::BROWSER_ROUTE_REVIEW_PREFIX)
        .unwrap_or(summary);
    summary.strip_prefix("Navigate browser to ").filter(|url| {
        (url.starts_with("http://") || url.starts_with("https://"))
            && !url.chars().any(char::is_whitespace)
    })
}

/// Renders the inline centered approval card above the composer.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render(
    locale: Locale,
    request: &ApprovalRequest,
    reason_input: Entity<InputState>,
    frame: &crate::motion::ApprovalFrame,
    on_approve: impl Fn(&mut Window, &mut App) + 'static,
    on_reject: impl Fn(&mut Window, &mut App) + 'static,
    on_approve_for_session: impl Fn(&mut Window, &mut App) + 'static,
    on_cancel: impl Fn(&mut Window, &mut App) + 'static,
    on_open_editor: impl Fn(String, Option<u32>, &mut Window, &mut App) + 'static,
    tokens: &ThemeTokens,
    gpui_theme: &Theme,
) -> impl IntoElement {
    let rich_style = text_view_style(tokens, gpui_theme);
    let interactive = frame.interactive;
    let browser_route_review = matches!(&request.kind, ApprovalKind::ToolExecution {tool_name,summary,..} if tool_name=="browser_navigate" && summary.starts_with(quench_core::BROWSER_ROUTE_REVIEW_PREFIX));
    let browser_route_warning = match locale {
        Locale::ZhCn => {
            "浏览器使用独立的网络线路，可能不同于当前读取器的代理设置。请确认目标和线路；仅本次导航授权。"
        }
        Locale::ZhTw => {
            "瀏覽器使用獨立網路線路，可能與目前讀取器的代理設定不同。請確認目標與線路；僅授權本次導覽。"
        }
        Locale::Ja => {
            "ブラウザーは読取ツールと異なるネットワーク経路を使う場合があります。宛先と経路を確認してください。この許可は今回だけです。"
        }
        Locale::Ko => {
            "브라우저 경로는 리더의 프록시 설정과 다를 수 있습니다. 대상과 경로를 확인하세요. 이번 탐색에만 허용합니다."
        }
        Locale::De => {
            "Der Browser nutzt eine eigene Route, die vom Reader-Proxy abweichen kann. Ziel und Route prüfen; nur einmalige Freigabe."
        }
        Locale::Es => {
            "El navegador usa su propia ruta, que puede diferir del proxy del lector. Confirma el destino y la ruta; permiso solo una vez."
        }
        Locale::Fr => {
            "Le navigateur utilise sa propre route, qui peut différer du proxy du lecteur. Vérifiez la destination et la route ; accord unique."
        }
        Locale::PtBr => {
            "O navegador usa rota própria, que pode diferir do proxy do leitor. Confira destino e rota; autorização apenas uma vez."
        }
        Locale::En => {
            "The browser uses its own network route, which may differ from the reader proxy settings. Review the destination and route; this approval is for this navigation only."
        }
    };

    let (action_kind_label, header_detail, counts_badge, open_target, body) = match &request.kind {
        ApprovalKind::RecoveredToolBatch { proposals } => {
            // Show proposal JSON literally; never treat model-controlled text as
            // markup, links, executable commands, or an authorization receipt.
            let json = frame
                .display
                .json
                .get_or_init(|| {
                    SharedString::from(
                        serde_json::to_string_pretty(proposals)
                            .unwrap_or_else(|_| proposals.to_string()),
                    )
                })
                .clone();
            let (title, detail) = match locale {
                Locale::ZhCn => (
                    "检查重新生成的工具调用",
                    "这批调用尚未执行。请核对下方工具和参数。本次允许不会跳过后续权限检查。",
                ),
                Locale::ZhTw => (
                    "檢查重新產生的工具呼叫",
                    "這批呼叫尚未執行。請核對工具與參數。本次允許不會略過後續權限檢查。",
                ),
                Locale::Ja => (
                    "再生成したツール呼び出しを確認",
                    "これらは未実行です。ツールと引数を確認してください。許可は今回限りです。",
                ),
                Locale::Ko => (
                    "다시 생성한 도구 호출 검토",
                    "아직 실행되지 않았습니다. 도구와 인수를 확인하세요. 승인은 이번 한 번만 적용됩니다.",
                ),
                Locale::De => (
                    "Neu erzeugte Werkzeugaufrufe prüfen",
                    "Noch nicht ausgeführt. Prüfen Sie Werkzeuge und Argumente. Die Freigabe gilt einmalig.",
                ),
                Locale::Es => (
                    "Revisar las llamadas regeneradas",
                    "Estas llamadas no se han ejecutado. Revisa las herramientas y sus argumentos. El permiso es solo para esta vez.",
                ),
                Locale::Fr => (
                    "Vérifier les appels régénérés",
                    "Ces appels n’ont pas été exécutés. Vérifiez les outils et leurs arguments. L’autorisation ne vaut que pour cette fois.",
                ),
                Locale::PtBr => (
                    "Revisar as chamadas regeneradas",
                    "Estas chamadas não foram executadas. Confira as ferramentas e seus argumentos. A autorização vale apenas desta vez.",
                ),
                Locale::En => (
                    "Review regenerated tool calls",
                    "None of these calls has run. Check the tools and arguments below. This approval is one-time; normal permission checks still follow.",
                ),
            };
            (
                title,
                String::new(),
                None,
                None,
                div()
                    .id("recover-proposals")
                    .debug_selector(|| "recover-proposals".into())
                    .w_full()
                    .max_h(px(APPROVAL_MAX_BODY_HEIGHT))
                    .overflow_y_scroll()
                    .overflow_x_scroll()
                    .p(px(10.))
                    .rounded(px(ITEM_RADIUS))
                    .bg(tokens.diff_surface)
                    .child(
                        div()
                            .pb(px(6.))
                            .text_color(tokens.text_primary)
                            .child(detail),
                    )
                    .child(
                        div()
                            .w_full()
                            .whitespace_normal()
                            .text_size(px(TEXT_MONO_PX))
                            .text_color(tokens.text_secondary)
                            .child(json),
                    )
                    .into_any_element(),
            )
        }
        ApprovalKind::Diff { tool_name, preview } => {
            let (parsed, (added, removed)) = frame.display.diff.get_or_init(|| {
                let lines = parse_unified_diff(&preview.unified_diff);
                let counts = counts_for_lines(&lines);
                (lines, counts)
            });
            let numbered = number_diff_lines(parsed);
            let display_path = preview.display_path.clone();
            let total = numbered.len();

            let mut list = div()
                .id("approval-diff")
                .flex()
                .flex_col()
                .w_full()
                .py(px(6.0))
                .rounded(px(ITEM_RADIUS))
                .bg(tokens.diff_surface)
                .text_size(px(TEXT_MONO_PX));
            let mist = tokens.is_mist();
            if mist {
                list = list.font_family(gpui_theme.mono_font_family.clone());
            }
            for (index, line) in numbered.iter().take(MAX_RENDERED_DIFF_LINES).enumerate() {
                // The card header already names the file, and the gutter carries line numbers.
                if mist && line.kind == DiffLineKind::Header {
                    continue;
                }
                if mist && line.kind == DiffLineKind::Hunk && index < 4 {
                    continue;
                }
                list = list.child(render_diff_line(line, index, tokens));
            }
            if total > MAX_RENDERED_DIFF_LINES {
                list = list.child(
                    div().px(px(10.0)).py(px(4.0)).child(
                        Label::new(i18n::fmt_diff_omitted(
                            locale,
                            total - MAX_RENDERED_DIFF_LINES,
                        ))
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_muted),
                    ),
                );
            }

            let op_label = if mist && tool_name == "write_file" {
                super::mist::copy(
                    locale,
                    "允许写入这个文件吗？",
                    "允許寫入這個檔案嗎？",
                    "Allow writing this file?",
                )
            } else if mist {
                super::mist::copy(
                    locale,
                    "允许修改这个文件吗？",
                    "允許修改這個檔案嗎？",
                    "Allow editing this file?",
                )
            } else if tool_name == "write_file" {
                i18n::t(locale, TextKey::CreateFileTitle)
            } else {
                i18n::t(locale, TextKey::EditFileTitle)
            };
            (
                op_label,
                display_path.clone(),
                Some((*added, *removed)),
                Some(display_path),
                div()
                    .id("approval-diff-scroll")
                    .w_full()
                    .max_h(px(APPROVAL_MAX_BODY_HEIGHT))
                    .overflow_y_scroll()
                    .overflow_x_scroll()
                    .child(list)
                    .into_any_element(),
            )
        }
        ApprovalKind::ToolExecution {
            tool_name,
            summary,
            arguments,
        } => {
            if let Some(destination) = browser_destination(tool_name, summary, arguments) {
                (
                    i18n::t(locale, TextKey::BrowserNavigateTitle),
                    String::new(),
                    None,
                    None,
                    div()
                        .id("approval-destination")
                        .w_full()
                        .max_h(px(APPROVAL_MAX_BODY_HEIGHT))
                        .overflow_y_scroll()
                        .overflow_x_scroll()
                        .p(px(10.0))
                        .rounded(px(ITEM_RADIUS))
                        .bg(tokens.diff_surface)
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .children(browser_route_review.then(|| {
                            div()
                                .w_full()
                                .whitespace_normal()
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.status_approval)
                                .debug_selector(|| "approval-browser-route-warning".into())
                                .child(browser_route_warning)
                        }))
                        .child(
                            Label::new(SharedString::from(destination.to_owned()))
                                .id("approval-destination-value")
                                .whitespace_nowrap()
                                .text_size(px(TEXT_MONO_PX))
                                .text_color(tokens.text_primary),
                        )
                        .into_any_element(),
                )
            } else {
                let markdown = frame
                    .display
                    .json
                    .get_or_init(|| {
                        let pretty = serde_json::to_string_pretty(arguments)
                            .unwrap_or_else(|_| arguments.to_string());
                        SharedString::from(format!("```json\n{pretty}\n```"))
                    })
                    .clone();
                let op_label = if tool_name == "run_command" {
                    i18n::t(locale, TextKey::RunCommandTitle)
                } else {
                    i18n::t(locale, TextKey::ExecuteToolTitle)
                };
                // The tool layer builds an English `Run `cmd` in dir` summary; rebuild it
                // here so the approval header follows the workbench language. `cwd` is
                // optional in the tool schema, so a missing value means the workspace root.
                let detail = if tool_name == "run_command" {
                    match arguments.get("command") {
                        Some(serde_json::Value::String(command)) => {
                            let cwd = arguments.get("cwd").and_then(serde_json::Value::as_str);
                            i18n::fmt_run_command_summary(locale, command, cwd)
                        }
                        _ => summary.clone(),
                    }
                } else {
                    tool_name.clone()
                };
                (
                    op_label,
                    detail,
                    None,
                    None,
                    div()
                        .id("approval-args-scroll")
                        .w_full()
                        .max_h(px(APPROVAL_MAX_BODY_HEIGHT))
                        .overflow_y_scroll()
                        .p(px(10.0))
                        .rounded(px(ITEM_RADIUS))
                        .bg(tokens.diff_surface)
                        .text_size(px(TEXT_MONO_PX))
                        .line_height(rems(MONO_LINE_HEIGHT_REMS))
                        .children(
                            (tool_name != "run_command" && !summary.is_empty()).then(|| {
                                div()
                                    .pb(px(6.))
                                    .text_size(px(TEXT_SMALL_PX))
                                    .text_color(tokens.text_secondary)
                                    .child(summary.clone())
                            }),
                        )
                        .child(crate::theme::apply_markdown_chrome(
                            TextView::markdown(
                                ElementId::Name(SharedString::from("approval-args")),
                                markdown,
                            )
                            .style(rich_style)
                            .selectable(interactive),
                            tokens,
                        ))
                        .into_any_element(),
                )
            }
        }
    };

    let steel = tokens.is_steel();
    let steel_border = if matches!(request.kind, ApprovalKind::Diff { .. }) {
        tokens.accent
    } else {
        tokens.status_approval
    };
    // Mist joins the card to the composer below it, so both read as one question.
    let mist = tokens.is_mist();
    let card = div()
        .flex()
        .flex_row()
        .w_full()
        .overflow_hidden()
        .when(!mist, |el| {
            el.rounded(px(if steel { 14. } else { CARD_RADIUS }))
        })
        .when(mist, |el| {
            el.rounded_t(px(crate::theme::MIST_COMPOSER_RADIUS))
        })
        .bg(tokens.surface)
        .when(steel, |el| el.border(px(1.5)))
        .when(!steel, |el| el.border_1())
        .border_color(if steel { steel_border } else { tokens.border })
        .when(!mist, |el| el.shadow(tokens.shadow_card()))
        .child(
            div()
                .flex_none()
                .w(px(if mist { 0. } else { APPROVAL_ACCENT_BAR_WIDTH }))
                .bg(if steel {
                    steel_border
                } else {
                    tokens.status_approval.opacity(0.8)
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .min_h(px(if mist { 46. } else { 58. }))
                        .px(px(14.))
                        .py(px(8.))
                        .border_b_1()
                        .border_color(tokens.border_subtle)
                        .child(
                            div()
                                .flex_none()
                                .size(px(if mist { 9. } else { 34. }))
                                .rounded(px(10.))
                                .bg(tokens.status_approval.opacity(if mist { 1. } else { 0.13 }))
                                .flex()
                                .items_center()
                                .justify_center()
                                .children(
                                    (!mist).then(|| Icons::shield(19., tokens.status_approval)),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .when(!mist, |el| el.flex_col().gap(px(2.)))
                                .when(mist, |el| el.items_center().gap(px(10.)))
                                .child(
                                    div()
                                        .min_w_0()
                                        .when(!mist, |el| el.whitespace_normal())
                                        .when(mist, |el| el.flex_none().whitespace_nowrap())
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .text_size(tokens.ui_text(if mist { 14. } else { 15. }))
                                        .text_color(tokens.text_primary)
                                        .child(action_kind_label),
                                )
                                .when(!header_detail.is_empty() || counts_badge.is_some(), |el| {
                                    el.child(
                                        div()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(7.))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                                    .text_color(tokens.text_secondary)
                                                    .child(header_detail),
                                            )
                                            .children(counts_badge.map(|(added, removed)| {
                                                div()
                                                    .flex_none()
                                                    .flex()
                                                    .gap(px(4.))
                                                    .child(
                                                        div()
                                                            .text_color(tokens.diff_add_fg)
                                                            .child(format!("+{added}")),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_color(tokens.diff_del_fg)
                                                            .child(format!("-{removed}")),
                                                    )
                                                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                            })),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.0))
                                .children(open_target.map(|path| {
                                    Button::new("open-diff-editor")
                                        .disabled(!interactive)
                                        .tab_stop(interactive)
                                        .icon(Icons::external_link(12.0, tokens.text_secondary))
                                        .accessibility_label(i18n::t(locale, TextKey::OpenInEditor))
                                        .tooltip(i18n::t(locale, TextKey::OpenInEditor))
                                        .small()
                                        .ghost()
                                        .on_click(move |_, window, cx| {
                                            on_open_editor(path.clone(), None, window, cx)
                                        })
                                        .keyboard_focus_ring()
                                }))
                                // Mist already has a stop button on the composer below.
                                .children((!mist).then(|| {
                                    Button::new("cancel-turn")
                                        .disabled(!interactive)
                                        .tab_stop(interactive)
                                        .icon(Icons::stop(10.0, tokens.text_secondary))
                                        .small()
                                        .ghost()
                                        .accessibility_label(i18n::t(locale, TextKey::StopTurnTip))
                                        .tooltip(i18n::t(locale, TextKey::StopTurnTip))
                                        .on_click(move |_, window, cx| on_cancel(window, cx))
                                        .keyboard_focus_ring()
                                })),
                        ),
                )
                .child(
                    div()
                        .when(!mist, |el| {
                            el.px(px(crate::theme::FORM_CARD_PADDING))
                                .py(px(crate::theme::FORM_ROW_GAP))
                        })
                        .when(mist, |el| el.py(px(4.)))
                        .child(body),
                )
                .child(
                    div()
                        .flex()
                        .when(!mist, |el| el.flex_col().items_start())
                        .when(mist, |el| el.items_center())
                        .gap_2()
                        .w_full()
                        .min_h(px(48.0))
                        .bg(if steel { tokens.surface } else { tokens.tile })
                        .border_t_1()
                        .border_color(if steel {
                            tokens.border
                        } else {
                            tokens.border_subtle
                        })
                        .py(px(if mist { 7. } else { 12. }))
                        .px(px(if mist {
                            10.
                        } else {
                            crate::theme::FORM_CARD_PADDING
                        }))
                        .child(
                            div()
                                .when(!mist, |el| el.w_full())
                                .when(mist, |el| el.flex_1())
                                .min_w_0()
                                .flex()
                                .items_center()
                                .min_h(px(tokens.form_control_height()))
                                .px(px(10.0))
                                .py(px(2.0))
                                .rounded(px(if steel { 9.0 } else { ITEM_RADIUS }))
                                .bg(if steel {
                                    tokens.surface_deep
                                } else {
                                    tokens.canvas
                                })
                                .border_1()
                                .border_color(if steel {
                                    tokens.border
                                } else {
                                    tokens.border_subtle
                                })
                                .child(
                                    Input::new(&reason_input)
                                        .disabled(!interactive)
                                        .small()
                                        .appearance(false)
                                        .bordered(false),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .flex_wrap()
                                .gap(px(6.0))
                                .justify_end()
                                .ml_auto()
                                .min_w(px(0.))
                                .child(
                                    super::controls::form_action(Button::new("reject"), tokens)
                                        .disabled(!interactive)
                                        .tab_stop(interactive)
                                        .label(i18n::t(locale, TextKey::Deny))
                                        .when(!mist, |b| b.outline())
                                        .when(mist, |b| b.ghost())
                                        .on_click(move |_, window, cx| on_reject(window, cx))
                                        .keyboard_focus_ring(),
                                )
                                .when(
                                    !browser_route_review
                                        && !matches!(
                                            &request.kind,
                                            ApprovalKind::RecoveredToolBatch { .. }
                                        ),
                                    |el| {
                                        el.child(
                                            super::controls::form_action(
                                                Button::new("approve-session"),
                                                tokens,
                                            )
                                            .debug_selector(|| "approval-session".into())
                                            .disabled(!interactive)
                                            .tab_stop(interactive)
                                            .label(i18n::t(locale, TextKey::AllowForSession))
                                            .when(!mist, |b| b.outline())
                                            .when(mist, |b| b.ghost())
                                            .on_click(move |_, window, cx| {
                                                on_approve_for_session(window, cx)
                                            })
                                            .keyboard_focus_ring(),
                                        )
                                    },
                                )
                                .child(
                                    super::controls::form_action(Button::new("approve"), tokens)
                                        .debug_selector(|| "approval-once".into())
                                        .disabled(!interactive)
                                        .tab_stop(interactive)
                                        .label(i18n::t(locale, TextKey::Allow))
                                        .primary()
                                        .on_click(move |_, window, cx| on_approve(window, cx))
                                        .keyboard_focus_ring(),
                                ),
                        ),
                ),
        );

    let measured = frame.natural_height.clone();
    let content = div()
        .relative()
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .w_full()
        .pb(px(if mist { 0. } else { 10. }))
        .child(
            gpui_kit::canvas(
                move |bounds, _, _| measured.set(f32::from(bounds.size.height)),
                |_, (), _, _| {},
            )
            .absolute()
            .top_0()
            .right_0()
            .bottom_0()
            .left_0(),
        )
        .child(super::composer_lane(tokens).child(super::composer_column(tokens).child(card)));
    let outer = div()
        .flex_none()
        .flex()
        .flex_col()
        .w_full()
        .min_h(px(0.))
        .overflow_hidden()
        .opacity(if frame.moving {
            0.25 + 0.75 * frame.visible
        } else {
            1.
        });
    if frame.moving {
        outer
            .max_h(px(frame.natural_height.get() * frame.visible))
            .child(content)
    } else {
        outer.child(content)
    }
}

#[cfg(all(test, feature = "ui-test-support"))]
mod recovered_batch_window_tests {
    use super::*;
    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::{AppContext as _, Context, Render, TestAppContext};
    use std::cell::Cell;
    use std::rc::Rc;

    struct Scene {
        width: f32,
        mode: crate::state::UiThemeMode,
        input: Entity<InputState>,
        once: Rc<Cell<usize>>,
        route_review: bool,
    }
    impl Render for Scene {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let req = ApprovalRequest {
                turn_id: 1,
                call_id: "recovered-call".into(),
                kind: if self.route_review {
                    ApprovalKind::ToolExecution {
                        tool_name: "browser_navigate".into(),
                        summary: format!(
                            "{}Navigate browser to https://fixture.example.org/source",
                            quench_core::BROWSER_ROUTE_REVIEW_PREFIX
                        ),
                        arguments: serde_json::json!({"url":"https://fixture.example.org/source"}),
                    }
                } else {
                    ApprovalKind::RecoveredToolBatch {
                        proposals: serde_json::json!([{"name":"read_file","arguments":{"path":"literal.md"}}]),
                    }
                },
            };
            let session = quench_core::SessionId::new("fixture").unwrap();
            let mut motion = crate::motion::ApprovalMotion::default();
            let frame = motion
                .update(Some(&session), Some(&req), std::time::Instant::now(), true)
                .unwrap();
            let once = self.once.clone();
            let theme = cx.theme().clone();
            div().w(px(self.width)).child(super::render(
                Locale::ZhCn,
                &req,
                self.input.clone(),
                &frame,
                move |_, _| once.set(once.get() + 1),
                |_, _| {},
                |_, _| panic!("unexpected session grant"),
                |_, _| {},
                |_, _, _, _| {},
                &crate::theme::ThemeTokens::for_mode(self.mode),
                &theme,
            ))
        }
    }
    #[gpui_kit::test]
    fn recovered_tool_batch_requires_one_time_approval(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        for (width, mode) in [
            (360., crate::state::UiThemeMode::PiDark),
            (650., crate::state::UiThemeMode::PureWhite),
        ] {
            let clicks = Rc::new(Cell::new(0));
            let once = clicks.clone();
            let (_, cx) = cx.add_window_view(move |w, cx| {
                let input = cx.new(|cx| InputState::new(w, cx));
                let v = cx.new(|_| Scene {
                    input,
                    once,
                    width,
                    mode,
                    route_review: false,
                });
                gpui_kit::base::Root::new(v, w, cx)
            });
            cx.update(|w, cx| w.draw(cx).clear(cx));
            assert!(cx.debug_bounds("recover-proposals").is_some());
            assert!(cx.debug_bounds("approval-session").is_none());
            let bounds = cx.debug_bounds("approval-once").unwrap();
            assert!(bounds.size.height >= px(crate::theme::FORM_CONTROL_HEIGHT));
            assert!(bounds.origin.x >= px(0.) && bounds.origin.x + bounds.size.width <= px(width));
            let button = bounds.center();
            cx.simulate_click(button, Default::default());
            assert_eq!(clicks.get(), 1);
        }
        let mut state = crate::state::AppState::new("fixture", "test");
        state.pending_approval = Some(ApprovalRequest {
            turn_id: 1,
            call_id: "recovered-call".into(),
            kind: ApprovalKind::RecoveredToolBatch {
                proposals: serde_json::json!([]),
            },
        });
        assert!(state.approve_pending_for_session().is_none());
        assert!(
            state.pending_approval.is_some(),
            "blocked shortcut must not consume the request"
        );
        assert!(matches!(
            state.approve_pending(),
            Some(quench_core::UserCommand::RespondApproval {
                decision: quench_core::ApprovalDecision::Approve,
                ..
            })
        ));
    }
    #[gpui_kit::test]
    fn browser_route_review_warns_and_only_approves_once(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let clicks = Rc::new(Cell::new(0));
        let once = clicks.clone();
        let (_, v) = cx.add_window_view(move |w, cx| {
            let input = cx.new(|cx| InputState::new(w, cx));
            let view = cx.new(|_| Scene {
                input,
                once,
                width: 400.,
                mode: crate::state::UiThemeMode::PiDark,
                route_review: true,
            });
            gpui_kit::base::Root::new(view, w, cx)
        });
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert!(v.debug_bounds("approval-browser-route-warning").is_some());
        assert!(v.debug_bounds("approval-session").is_none());
        let hit = v.debug_bounds("approval-once").unwrap().center();
        v.simulate_click(hit, Default::default());
        assert_eq!(clicks.get(), 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::UiThemeMode;

    const SAMPLE: &str = "--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1,3 +1,4 @@\n fn main() {\n-    old();\n+    new();\n+    more();\n }\n";

    #[test]
    fn only_explicit_single_destination_can_replace_the_raw_arguments() {
        let args = serde_json::json!({"url": "127.0.0.1:4321"});
        let summary = "Navigate browser to http://127.0.0.1:4321/";
        assert_eq!(
            browser_destination("browser_navigate", summary, &args),
            Some("http://127.0.0.1:4321/")
        );
        assert_eq!(browser_destination("other_tool", summary, &args), None);
        assert_eq!(
            browser_destination("browser_navigate", "invalid", &args),
            None
        );
        assert_eq!(
            browser_destination(
                "browser_navigate",
                summary,
                &serde_json::json!({"url": "http://localhost", "other": "keep visible"})
            ),
            None
        );
        assert_eq!(
            browser_destination("browser_navigate", summary, &serde_json::json!({"url": 42})),
            None
        );
    }

    #[test]
    fn diff_counts_match_the_sample() {
        assert_eq!(diff_counts(SAMPLE), (2, 1));
        assert_eq!(diff_badge(SAMPLE), "+2 -1");
    }

    #[test]
    fn colours_distinguish_added_and_removed_lines() {
        let tokens = ThemeTokens::for_mode(UiThemeMode::WarmDark);
        assert_ne!(
            diff_line_fg(DiffLineKind::Added, &tokens),
            diff_line_fg(DiffLineKind::Removed, &tokens)
        );
        assert_eq!(
            diff_line_bg(DiffLineKind::Added, &tokens),
            Some(tokens.diff_add_bg)
        );
        assert_eq!(
            diff_line_bg(DiffLineKind::Removed, &tokens),
            Some(tokens.diff_del_bg)
        );
        assert_eq!(diff_line_bg(DiffLineKind::Context, &tokens), None);
        assert_eq!(
            diff_line_fg(DiffLineKind::Hunk, &tokens),
            tokens.diff_hunk_fg
        );
    }

    #[test]
    fn number_diff_lines_tracks_old_and_new_hunk_lines() {
        let parsed = parse_unified_diff(SAMPLE);
        let numbered = number_diff_lines(&parsed);
        let ctx_first = numbered
            .iter()
            .find(|line| line.text == " fn main() {")
            .expect("context line");
        assert_eq!(ctx_first.old_line, Some(1));
        assert_eq!(ctx_first.new_line, Some(1));

        let removed = numbered
            .iter()
            .find(|line| line.text == "-    old();")
            .expect("removed line");
        assert_eq!(removed.old_line, Some(2));
        assert_eq!(removed.new_line, None);

        let added_second = numbered
            .iter()
            .find(|line| line.text == "+    more();")
            .expect("second added line");
        assert_eq!(added_second.old_line, None);
        assert_eq!(added_second.new_line, Some(3));
    }

    #[test]
    fn empty_diff_reports_zero_counts() {
        assert_eq!(diff_counts(""), (0, 0));
        assert_eq!(diff_badge(""), "+0 -0");
    }
}
