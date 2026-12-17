//! Centered 760px Claude Code + Zed conversation stream.
//!
//! - User messages sit inside a borderless 16px warm-tinted bubble;
//! - Assistant replies sit directly on the main canvas (`14px`, `1.65` line height, zero card or
//!   border), with 10px rounded recessed code blocks carrying a language badge and `Copy` /
//!   `Copied` toggle;
//! - Tool calls render as compact 28px single-line step rows spaced 2px apart with a subtle left
//!   guide line (`Read`, `Edit`, `Write`, `Search`, `Run`), optional `Open in Editor`, duration,
//!   expandable scrollable details, and an embedded 12-line live mini-terminal while `run_command`
//!   is running;
//! - Compaction checkpoints render as centered hairline dividers;
//! - Smart sticky bottom preserves user scroll position and surfaces `↓ Scroll to bottom`.

use crate::bridge::TurnAction;
use gpui_kit::AnimationExt as _;
use gpui_kit::StyledImage as _;
use gpui_kit::prelude::FluentBuilder as _;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::text::TextView;
use gpui_kit::component::theme::Theme;
use gpui_kit::{
    App, ClipboardItem, ElementId, Entity, InteractiveElement as _, IntoElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled, Window, div, px, rems,
};

use crate::i18n::{self, Locale, TextKey};
use crate::icons::Icons;
use crate::state::{
    FileTouchKind, ItemId, LiveActivity, LiveActivityKind, NoticeLevel, THINKING_PREVIEW_CHARS,
    TimelineBlock, TimelineItem, TimelineItems, ToolCardStatus, is_final_answer,
    is_intermediate_assistant, single_line_preview, subagent_workers, tail_lines,
    turn_modified_files,
};
use crate::theme::{
    ASSISTANT_LINE_HEIGHT_REMS, CARD_RADIUS, CONTENT_PX, FontScale, ITEM_RADIUS, MESSAGE_GAP,
    MONO_LINE_HEIGHT_REMS, PILL_RADIUS, STEP_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, TEXT_UI_PX,
    TOOL_CONSOLE_MAX_HEIGHT, TOOL_DRAWER_MAX_HEIGHT, TOOL_ROW_HEIGHT, TOOL_STACK_GAP, ThemeTokens,
    USER_BUBBLE_RADIUS, text_view_style,
};
use crate::views::status_color;

/// Longest tool output rendered inside an expanded step row before display clamping.
pub const MAX_RENDERED_OUTPUT_CHARS: usize = 16 * 1024;

/// Picks the console text to show in an expanded `run_command` step row.
///
/// Live streaming fills `command_output`; a replayed session only carries the final
/// `output`. Falling back keeps a restored conversation from rendering an empty console.
pub fn console_text<'a>(command_output: &'a str, output: &'a str) -> &'a str {
    if command_output.is_empty() {
        output
    } else {
        command_output
    }
}

/// Clamps a tool payload for display, appending a marker when it had to shrink.
pub fn clamp_for_display(text: &str, locale: Locale) -> String {
    if text.chars().count() <= MAX_RENDERED_OUTPUT_CHARS {
        return text.to_string();
    }
    let kept: String = text.chars().take(MAX_RENDERED_OUTPUT_CHARS).collect();
    format!("{kept}\n… {}", i18n::t(locale, TextKey::DisplayTruncated))
}

/// Status pill text for a tool call.
pub fn tool_status_label(status: ToolCardStatus) -> &'static str {
    status.label()
}

/// Compact glyph retained for callers/tests.
pub fn tool_status_glyph(status: ToolCardStatus) -> &'static str {
    match status {
        ToolCardStatus::PendingApproval => "◐",
        ToolCardStatus::Running => "◌",
        ToolCardStatus::Succeeded => "✓",
        ToolCardStatus::Failed => "✕",
        ToolCardStatus::Rejected | ToolCardStatus::Cancelled => "−",
    }
}

fn tool_status_icon(status: ToolCardStatus, tokens: &ThemeTokens) -> impl IntoElement {
    let color = status_color(status, tokens);
    if status == ToolCardStatus::Running {
        return div()
            .child(Icons::clock(14., color))
            .with_animation("tool-pulse", crate::motion::pulse(), |el, p| el.opacity(p))
            .into_any_element();
    }
    match status {
        ToolCardStatus::PendingApproval => Icons::alert(14.0, color),
        ToolCardStatus::Running => Icons::clock(14.0, color),
        ToolCardStatus::Succeeded => Icons::check(14.0, color),
        ToolCardStatus::Failed => Icons::close(14.0, color),
        ToolCardStatus::Rejected | ToolCardStatus::Cancelled => Icons::close(14.0, color),
    }
    .into_any_element()
}

fn caret(open: bool, color: gpui_kit::Hsla) -> impl IntoElement {
    Icons::chevron_right(12., color).with_animation(
        if open { "arrow-open" } else { "arrow-close" },
        crate::motion::enter(crate::motion::FAST_MS),
        move |icon, p| {
            icon.rotate(gpui_kit::radians(
                std::f32::consts::FRAC_PI_2 * if open { p } else { 1. - p },
            ))
        },
    )
}

/// Splits a tool invocation into `(Verb, target_summary)` for Claude Code style step rows.
///
/// The verb follows the workbench language; the target stays verbatim (paths and
/// commands are not translated).
pub fn tool_verb_and_target(
    locale: Locale,
    tool_name: &str,
    summary: &str,
) -> (&'static str, String) {
    let clean = summary.trim();
    match tool_name {
        "read_file" => (
            i18n::t(locale, TextKey::TouchRead),
            if clean.is_empty() {
                "file".to_string()
            } else {
                short_path_label(clean)
            },
        ),
        "edit_file" => (
            i18n::t(locale, TextKey::TouchEdit),
            if clean.is_empty() {
                "file".to_string()
            } else {
                short_path_label(clean)
            },
        ),
        "write_file" => (
            i18n::t(locale, TextKey::TouchWrite),
            if clean.is_empty() {
                "file".to_string()
            } else {
                short_path_label(clean)
            },
        ),
        "grep_search" => (
            i18n::t(locale, TextKey::TouchSearch),
            if clean.is_empty() {
                "workspace".to_string()
            } else {
                format!("\"{clean}\"")
            },
        ),
        "run_command" => (
            i18n::t(locale, TextKey::TouchRun),
            if clean.is_empty() {
                "command".to_string()
            } else {
                truncate_chars(clean, 60)
            },
        ),
        _ => (
            i18n::t(locale, TextKey::TouchTool),
            truncate_chars(clean, 56),
        ),
    }
}

/// Formats a tool invocation as a concise verb phrase (`Read runtime.rs`, `运行 cargo test`).
pub fn tool_verb_summary(locale: Locale, tool_name: &str, summary: &str) -> String {
    let (verb, target) = tool_verb_and_target(locale, tool_name, summary);
    if matches!(
        tool_name,
        "read_file" | "edit_file" | "write_file" | "grep_search" | "run_command"
    ) {
        format!("{verb} {target}")
    } else if target.is_empty() {
        tool_name.to_string()
    } else {
        format!("{verb} {target}")
    }
}

fn short_path_label(raw: &str) -> String {
    let (base_part, line_suffix) = match raw.rsplit_once(':') {
        Some((p, suffix))
            if suffix
                .chars()
                .all(|c| c.is_ascii_digit() || c == '-' || c == ',') =>
        {
            (p, Some(suffix))
        }
        _ => (raw, None),
    };
    let name = Path::new(base_part)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| base_part.to_string());
    match line_suffix {
        Some(suffix) => format!("{name}:{suffix}"),
        None => name,
    }
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max).collect();
    format!("{head}…")
}

/// Formats a measured duration for the step row.
pub fn format_duration(duration_ms: Option<u128>) -> String {
    match duration_ms {
        None => String::new(),
        Some(ms) if ms < 1_000 => format!("{ms} ms"),
        Some(ms) => format!("{:.2} s", ms as f64 / 1_000.0),
    }
}

/// Header summary line retained for diagnostics & unit tests.
pub fn card_header_text(
    tool_name: &str,
    summary: &str,
    status: ToolCardStatus,
    duration_ms: Option<u128>,
) -> String {
    let mut parts = vec![tool_name.to_string()];
    if !summary.trim().is_empty() {
        parts.push(summary.trim().to_string());
    }
    parts.push(tool_status_label(status).to_string());
    let duration = format_duration(duration_ms);
    if !duration.is_empty() {
        parts.push(duration);
    }
    parts.join(" · ")
}

type TurnFn = std::rc::Rc<dyn Fn(usize, TurnAction, &mut App)>;
type ToggleFn = std::rc::Rc<dyn Fn(usize, &mut Window, &mut App)>;
type ToggleGroupFn = std::rc::Rc<dyn Fn(ItemId, bool, bool, &mut Window, &mut App)>;
type CopyFn = std::rc::Rc<dyn Fn(String, &mut App)>;
type OpenFn = std::rc::Rc<dyn Fn(String, Option<u32>, &mut Window, &mut App)>;
type CodeCopyFn = Arc<dyn Fn(String, &mut App) + Send + Sync>;
type CodePreviewFn = Arc<dyn Fn(String, String, &mut Window, &mut App) + Send + Sync>;
type InspectSubagentFn = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

struct TimelineRenderCtx<'a> {
    locale: Locale,
    model_name: &'a str,
    font_scale: FontScale,
    reply_font_scale: FontScale,
    show_thinking: bool,
    turn_action: &'a TurnFn,
    open_image: &'a CopyFn,
    turn: Option<usize>,
    toggle: &'a ToggleFn,
    toggle_group: &'a ToggleGroupFn,
    copy: &'a CopyFn,
    open: &'a OpenFn,
    on_code_copied: &'a CodeCopyFn,
    on_preview_code: &'a CodePreviewFn,
    on_inspect_subagent: &'a InspectSubagentFn,
    copied_code_key: Option<&'a str>,
    snapshot: &'a [TimelineItem],
    context_ratio: f32,
    expanded_groups: &'a HashSet<ItemId>,
    collapsed_groups: &'a HashSet<ItemId>,
    tokens: &'a ThemeTokens,
    gpui_theme: &'a Theme,
}

impl TimelineRenderCtx<'_> {
    fn is_group_expanded(&self, first_id: ItemId, any_running: bool, any_failed: bool) -> bool {
        if self.expanded_groups.contains(&first_id) {
            return true;
        }
        if self.collapsed_groups.contains(&first_id) {
            return false;
        }
        any_running || any_failed
    }
}

/// Renders the centered virtualized conversation stream with PI-Desktop `ProcessActivityGroup`s.
#[allow(clippy::too_many_arguments)]
pub fn render(
    locale: Locale,
    model_name: String,
    font_scale: FontScale,
    reply_font_scale: FontScale,
    show_thinking: bool,
    snapshot: TimelineItems,
    highlighted: Option<usize>,
    state: Entity<MessageScrollerState>,
    copied_code_key: Option<String>,
    expanded_groups: HashSet<ItemId>,
    collapsed_groups: HashSet<ItemId>,
    busy: bool,
    context_ratio: f32,
    live: Option<LiveActivity>,
    on_image: impl Fn(String, &mut App) + 'static,
    on_turn: impl Fn(usize, TurnAction, &mut App) + 'static,
    on_toggle: impl Fn(usize, &mut Window, &mut App) + 'static,
    on_toggle_group: impl Fn(ItemId, bool, bool, &mut Window, &mut App) + 'static,
    on_copy: impl Fn(String, &mut App) + 'static,
    on_code_copied: impl Fn(String, &mut App) + Send + Sync + 'static,
    on_preview_code: impl Fn(String, String, &mut Window, &mut App) + Send + Sync + 'static,
    on_inspect_subagent: impl Fn(&mut Window, &mut App) + 'static,
    on_open: impl Fn(String, Option<u32>, &mut Window, &mut App) + 'static,
    tokens: &ThemeTokens,
    gpui_theme: &Theme,
) -> impl IntoElement {
    let open_image: CopyFn = std::rc::Rc::new(on_image);
    let blocks = snapshot.blocks();
    let block_count = blocks.len();
    let live_block = live.as_ref().map(|_| block_count);
    let turn_action: TurnFn = std::rc::Rc::new(on_turn);
    let turns = turn_positions(&snapshot, blocks);
    let nav = turn_rail(&turns, &snapshot, state.clone(), tokens);
    let toggle: ToggleFn = std::rc::Rc::new(on_toggle);
    let toggle_group: ToggleGroupFn = std::rc::Rc::new(on_toggle_group);
    let copy: CopyFn = std::rc::Rc::new(on_copy);
    let open: OpenFn = std::rc::Rc::new(on_open);
    let code_copied: CodeCopyFn = Arc::new(on_code_copied);
    let preview_code: CodePreviewFn = Arc::new(on_preview_code);
    let inspect_subagent: InspectSubagentFn = std::rc::Rc::new(on_inspect_subagent);
    let tokens = tokens.clone();
    let gpui_theme = gpui_theme.clone();

    div()
        .flex()
        .flex_col()
        .flex_1()
        .size_full()
        .min_h(px(0.0))
        .relative()
        .child(
            MessageScroller::new("timeline", state, move |block_idx, window, cx| {
                if Some(block_idx) == live_block {
                    let Some(live) = live.as_ref() else {
                        return div().into_any_element();
                    };
                    let ctx = TimelineRenderCtx {
                        turn_action: &turn_action,
                        open_image: &open_image,
                        turn: None,
                        locale,
                        model_name: &model_name,
                        font_scale,
                        reply_font_scale,
                        show_thinking,
                        toggle: &toggle,
                        toggle_group: &toggle_group,
                        copy: &copy,
                        open: &open,
                        on_code_copied: &code_copied,
                        on_preview_code: &preview_code,
                        on_inspect_subagent: &inspect_subagent,
                        copied_code_key: copied_code_key.as_deref(),
                        snapshot: &snapshot,
                        context_ratio,
                        expanded_groups: &expanded_groups,
                        collapsed_groups: &collapsed_groups,
                        tokens: &tokens,
                        gpui_theme: &gpui_theme,
                    };
                    return render_live_activity(live, block_idx, &ctx);
                }
                let Some(block) = snapshot.blocks().get(block_idx) else {
                    return div().into_any_element();
                };
                let turn = turns
                    .partition_point(|(block, _)| *block <= block_idx)
                    .checked_sub(1);
                let ctx = TimelineRenderCtx {
                    turn_action: &turn_action,
                    open_image: &open_image,
                    turn: if busy { None } else { turn },
                    locale,
                    model_name: &model_name,
                    font_scale,
                    reply_font_scale,
                    show_thinking,
                    toggle: &toggle,
                    toggle_group: &toggle_group,
                    copy: &copy,
                    open: &open,
                    on_code_copied: &code_copied,
                    on_preview_code: &preview_code,
                    on_inspect_subagent: &inspect_subagent,
                    copied_code_key: copied_code_key.as_deref(),
                    expanded_groups: &expanded_groups,
                    collapsed_groups: &collapsed_groups,
                    tokens: &tokens,
                    gpui_theme: &gpui_theme,
                    snapshot: &snapshot,
                    context_ratio,
                };
                let row = match block {
                    TimelineBlock::Single(item_idx) => {
                        let Some(item) = snapshot.get(*item_idx) else {
                            return div().into_any_element();
                        };
                        render_item(item, *item_idx, &ctx, window, cx)
                    }
                    TimelineBlock::ActivityGroup { indices, first_id } => {
                        render_activity_group(&snapshot, indices, *first_id, block_idx, &ctx)
                    }
                };
                if highlighted == Some(block_idx) {
                    div()
                        .w_full()
                        .rounded(px(ITEM_RADIUS))
                        .bg(tokens.accent.opacity(0.15))
                        .child(row)
                        .into_any_element()
                } else {
                    row
                }
            })
            .scrollbar(true)
            .jump_button(true)
            .with_jump_button_renderer(move |button| {
                button
                    .xsmall()
                    .label(i18n::t(locale, TextKey::ScrollToBottom))
            }),
        )
        .children(nav)
        .into_any_element()
}

fn turn_positions(items: &[TimelineItem], blocks: &[TimelineBlock]) -> Vec<(usize, usize)> {
    blocks
        .iter()
        .enumerate()
        .filter_map(|(block, b)| match b {
            TimelineBlock::Single(i)
                if matches!(items.get(*i), Some(TimelineItem::UserMessage { .. })) =>
            {
                Some((block, *i))
            }
            _ => None,
        })
        .collect()
}

fn turn_rail(
    turns: &[(usize, usize)],
    items: &[TimelineItem],
    state: Entity<MessageScrollerState>,
    tokens: &ThemeTokens,
) -> Option<impl IntoElement + use<>> {
    if turns.len() < 3 || tokens.column_width < 500. {
        return None;
    }
    let mut rail = div()
        .id("turn-rail")
        .min_h(px(0.))
        .w(px(23.))
        .flex()
        .flex_col()
        .overflow_y_scroll();
    for (ordinal, &(block, index)) in turns.iter().enumerate() {
        let TimelineItem::UserMessage { text, .. } = &items[index] else {
            continue;
        };
        let label = format!(
            "{}  {}",
            ordinal + 1,
            text.chars().take(90).collect::<String>()
        );
        let scroller = state.clone();
        let accent = tokens.accent;
        rail = rail.child(
            div()
                .id(("turn-marker", block))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .w(px(22.))
                .h(px(15.))
                .cursor_pointer()
                .group("turn-marker")
                .tooltip(move |w, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(label.clone()).build(w, cx)
                })
                .on_click(move |_, _, cx| {
                    scroller.update(cx, |s, cx| s.scroll_to_item(block, cx));
                })
                .child(
                    div()
                        .w(px(10.))
                        .h(px(2.))
                        .rounded_full()
                        .bg(tokens.text_muted)
                        .group_hover("turn-marker", move |s| s.w(px(19.)).h(px(3.)).bg(accent)),
                ),
        );
    }
    Some(
        div()
            .absolute()
            .top(px(28.))
            .bottom(px(28.))
            .left_0()
            .w(px(24.))
            .flex()
            .flex_col()
            .justify_center()
            .child(rail.max_h(px((turns.len() * 15) as f32))),
    )
}

fn turn_button(
    ctx: &TimelineRenderCtx<'_>,
    index: usize,
    action: TurnAction,
) -> Option<impl IntoElement + use<>> {
    let turn = ctx.turn?;
    let cb = ctx.turn_action.clone();
    let color = ctx.tokens.text_secondary;
    let (icon, key) = match action {
        TurnAction::Edit => (Icons::pencil(13., color), TextKey::EditTurn),
        TurnAction::Regenerate => (Icons::rotate_cw(13., color), TextKey::RegenerateTip),
        TurnAction::Branch => (Icons::branch(13., color), TextKey::ForkChatTip),
    };
    let label = i18n::t(ctx.locale, key);
    Some(
        Button::new(SharedString::from(format!("turn-{action:?}-{index}")))
            .icon(icon)
            .xsmall()
            .ghost()
            .tab_stop(true)
            .accessibility_label(label)
            .tooltip(label)
            .on_click(move |_, _, cx| cb(turn, action, cx)),
    )
}

/// Renders one or more consecutive tool calls as a tight PI-Desktop `ProcessActivityGroup`,
/// plus a compact `TurnChangesCard` when files were modified.
fn render_activity_group(
    snapshot: &[TimelineItem],
    indices: &[usize],
    first_id: ItemId,
    block_idx: usize,
    ctx: &TimelineRenderCtx<'_>,
) -> gpui_kit::AnyElement {
    let locale = ctx.locale;
    let tokens = ctx.tokens;
    let count = indices.len();
    let mut any_running = false;
    let mut any_failed = false;
    let mut total_ms: u128 = 0;
    let mut has_duration = false;
    let mut preview_parts: Vec<String> = Vec::new();

    for &idx in indices {
        if let Some(TimelineItem::ToolCallCard {
            tool_name,
            summary,
            status,
            duration_ms,
            ..
        }) = snapshot.get(idx)
        {
            if matches!(
                status,
                ToolCardStatus::Running | ToolCardStatus::PendingApproval
            ) {
                any_running = true;
            }
            if *status == ToolCardStatus::Failed {
                any_failed = true;
            }
            if let Some(ms) = duration_ms {
                total_ms = total_ms.saturating_add(*ms);
                has_duration = true;
            }
            if preview_parts.len() < 3 {
                preview_parts.push(tool_verb_summary(locale, tool_name, summary));
            }
        }
    }

    let mut stack = div().flex().flex_col().gap(px(4.0)).w_full();

    if count == 1 {
        let item_idx = indices[0];
        if let Some(item) = snapshot.get(item_idx) {
            stack = stack.child(render_tool_step(item, item_idx, ctx));
        }
    } else {
        let open = ctx.is_group_expanded(first_id, any_running, any_failed);
        let toggle_group = ctx.toggle_group.clone();
        let hover_bg = tokens.tile_hover;
        let header_icon = if any_running {
            Icons::clock(13.0, tokens.status_running)
        } else if any_failed {
            Icons::alert(13.0, tokens.status_error)
        } else {
            Icons::sparkles(13.0, tokens.text_secondary)
        };
        let header_summary = i18n::fmt_activity_group_summary(locale, count, any_running);
        let preview_line = preview_parts.join(" · ");
        let total_dur = if has_duration && !any_running {
            format_duration(Some(total_ms))
        } else {
            String::new()
        };

        let header = div()
            .id(SharedString::from(format!("activity-group-{first_id}")))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .w_full()
            .h(px(30.0))
            .px(px(10.0))
            .rounded(px(ITEM_RADIUS))
            .bg(tokens.tile)
            .hover(move |s| s.bg(hover_bg))
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                toggle_group(first_id, any_running, any_failed, window, cx)
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(7.0))
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .child(header_icon)
                    .child(
                        Label::new(SharedString::from(header_summary))
                            .id(SharedString::from(format!("activity-summary-{first_id}")))
                            .whitespace_nowrap()
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(tokens.text_primary),
                    )
                    .children((!open && !preview_line.is_empty()).then(|| {
                        div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                            Label::new(SharedString::from(format!("· {preview_line}")))
                                .id(SharedString::from(format!("activity-preview-{first_id}")))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted),
                        )
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .children((!total_dur.is_empty()).then(|| {
                        Label::new(SharedString::from(total_dur))
                            .id(SharedString::from(format!("activity-dur-{first_id}")))
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted)
                    }))
                    .child(caret(open, tokens.text_muted)),
            );

        stack = stack.child(header);

        if open {
            let mut body = div()
                .flex()
                .flex_col()
                .gap(px(TOOL_STACK_GAP))
                .w_full()
                .ml(px(10.0))
                .pl(px(12.0))
                .py(px(2.0))
                .border_l_1()
                .border_color(tokens.border_subtle);
            for &idx in indices {
                if let Some(item) = snapshot.get(idx) {
                    body = body.child(render_tool_step(item, idx, ctx));
                }
            }
            stack = stack.child(body.with_animation(
                "activity-in",
                crate::motion::surface_in(),
                |el, p| el.opacity(p),
            ));
        }
    }

    // Inline subagent topology: one row per worker so fan-out is visible in the flow.
    let workers = subagent_workers(snapshot, indices);
    if !workers.is_empty() {
        let worker_count = workers.len();
        let mut rows = div().flex().flex_col().gap(px(4.0)).w_full();
        for (w_idx, worker) in workers.iter().enumerate() {
            let inspect = ctx.on_inspect_subagent.clone();
            let pulsing = matches!(
                worker.status,
                ToolCardStatus::Running | ToolCardStatus::PendingApproval
            );
            let dot = match worker.status {
                ToolCardStatus::Failed => Icons::alert(11.0, tokens.status_error),
                ToolCardStatus::Running | ToolCardStatus::PendingApproval => {
                    Icons::clock(11.0, tokens.status_running)
                }
                _ => Icons::check(11.0, tokens.status_ok),
            };
            let dot_el = if pulsing {
                div()
                    .flex_none()
                    .child(dot)
                    .with_animation("subagent-dot-pulse", crate::motion::pulse(), |el, p| {
                        el.opacity(p)
                    })
                    .into_any_element()
            } else {
                div().flex_none().child(dot).into_any_element()
            };
            let row_hover = tokens.tile_hover;
            rows = rows.child(
                div()
                    .id(SharedString::from(format!("subagent-{first_id}-{w_idx}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .w_full()
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(tokens.surface)
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .cursor_pointer()
                    .hover(move |s| s.bg(row_hover))
                    .on_click(move |_, window, cx| inspect(window, cx))
                    .child(dot_el)
                    .child(
                        Label::new(SharedString::from(worker.label.clone()))
                            .id(SharedString::from(format!(
                                "subagent-label-{first_id}-{w_idx}"
                            )))
                            .flex_none()
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_primary),
                    )
                    .child(
                        Label::new(SharedString::from(worker.summary.clone()))
                            .id(SharedString::from(format!(
                                "subagent-summary-{first_id}-{w_idx}"
                            )))
                            .flex_1()
                            .min_w(px(0.0))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                    )
                    .child(
                        Label::new(i18n::t(locale, TextKey::InspectWorkerLabel))
                            .id(SharedString::from(format!(
                                "subagent-inspect-{first_id}-{w_idx}"
                            )))
                            .flex_none()
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.accent),
                    ),
            );
        }
        stack = stack.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .w_full()
                .mt(px(2.0))
                .p(px(8.0))
                .rounded(px(CARD_RADIUS))
                .bg(tokens.tile)
                .border_1()
                .border_color(tokens.border_subtle)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(Icons::branch(12.0, tokens.text_muted))
                        .child(
                            Label::new(SharedString::from(i18n::fmt_subagent_topology(
                                locale,
                                worker_count,
                            )))
                            .id(SharedString::from(format!("subagent-hdr-{first_id}")))
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                        ),
                )
                .child(rows),
        );
    }

    // TurnChangesCard: the files a completed tool group touched, one chip per path.
    if !any_running {
        let modified = turn_modified_files(snapshot, indices);
        if !modified.is_empty() {
            let touched = modified.len();
            let mut chips = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .w_full();
            for (f_idx, file) in modified.into_iter().enumerate() {
                let open_cb = ctx.open.clone();
                let path = file.path.clone();
                let line = file.line;
                let short = short_path_label(&file.path);
                let tag_color = match file.kind {
                    FileTouchKind::Write => tokens.diff_add_fg,
                    FileTouchKind::Edit => tokens.accent,
                    FileTouchKind::Read => tokens.text_muted,
                };
                let chip_hover = tokens.tile_hover;
                chips = chips.child(
                    div()
                        .id(SharedString::from(format!(
                            "turn-change-{first_id}-{f_idx}"
                        )))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .h(px(24.0))
                        .px(px(8.0))
                        .rounded(px(PILL_RADIUS))
                        .bg(tokens.surface_deep)
                        .border_1()
                        .border_color(tokens.border_subtle)
                        .hover(move |s| s.bg(chip_hover))
                        .cursor_pointer()
                        .on_click(move |_, window, cx| open_cb(path.clone(), line, window, cx))
                        .child(Icons::file(11.0, tag_color))
                        .child(
                            Label::new(SharedString::from(short))
                                .id(SharedString::from(format!(
                                    "turn-change-name-{first_id}-{f_idx}"
                                )))
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_primary),
                        ),
                );
            }
            stack = stack.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .w_full()
                    .mt(px(2.0))
                    .p(px(10.0))
                    .rounded(px(CARD_RADIUS))
                    .bg(tokens.tile)
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(Icons::files(12.0, tokens.text_muted))
                                    .child(
                                        Label::new(i18n::t(locale, TextKey::TurnChangesTitle))
                                            .id(SharedString::from(format!(
                                                "turn-changes-hdr-{first_id}"
                                            )))
                                            .text_size(px(TEXT_MICRO_PX))
                                            .text_color(tokens.text_secondary),
                                    ),
                            )
                            .child(
                                Label::new(SharedString::from(touched.to_string()))
                                    .id(SharedString::from(format!(
                                        "turn-changes-count-{first_id}"
                                    )))
                                    .px(px(6.0))
                                    .rounded(px(PILL_RADIUS))
                                    .bg(tokens.surface_deep)
                                    .text_size(px(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted),
                            ),
                    )
                    .child(chips),
            );
        }
    }

    centered_row(tokens, block_idx, px(6.0), px(6.0), stack).into_any_element()
}

/// Dispatches one non-tool timeline row to its specialised renderer.
fn render_item(
    item: &TimelineItem,
    index: usize,
    ctx: &TimelineRenderCtx<'_>,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyElement {
    let hover = window.use_keyed_state(("message-hover", index), cx, |_, _| false);
    let hovered = *hover.read(cx);
    let update_hover = move |entered: &bool, _: &mut Window, cx: &mut App| {
        hover.update(cx, |value, cx| {
            if *value != *entered {
                *value = *entered;
                cx.notify();
            }
        });
    };
    let locale = ctx.locale;
    let body_px = ctx.font_scale.body_px();
    let toggle = ctx.toggle.clone();
    let copy = ctx.copy.clone();
    let on_code_copied = ctx.on_code_copied.clone();
    let copied_code_key = ctx.copied_code_key.map(str::to_string);
    let tokens = ctx.tokens;
    let rich_style = text_view_style(tokens, ctx.gpui_theme);

    match item.clone() {
        TimelineItem::UserMessage { id, text, images } => {
            let mut thumbnails = div().flex().flex_wrap().gap(px(6.)).max_w_full();
            let image_count = images.len();
            let has_images = image_count != 0;
            let image_label = format!(
                "{} {}",
                image_count,
                i18n::t(locale, TextKey::AttachImageCount)
            );
            for (position, url) in images.into_iter().enumerate() {
                let key = SharedString::from(format!("user-image-{id}-{position}"));
                let cache = window.use_keyed_state(key.clone(), cx, |_, _| {
                    (url.clone(), crate::views::gpui_image_from_data_url(&url))
                });
                if !Arc::ptr_eq(&cache.read(cx).0, &url) {
                    cache.update(cx, |value, _| {
                        *value = (url.clone(), crate::views::gpui_image_from_data_url(&url))
                    });
                }
                let open = ctx.open_image.clone();
                let tile = div()
                    .id(key)
                    .max_w_full()
                    .rounded(px(ITEM_RADIUS))
                    .overflow_hidden();
                let tile = if let Some(img) = cache.read(cx).1.clone() {
                    tile.cursor_pointer()
                        .child(
                            gpui_kit::img(img)
                                .with_fallback(move || {
                                    div()
                                        .text_size(px(TEXT_SMALL_PX))
                                        .child(i18n::t(locale, TextKey::ImagePreviewFailed))
                                        .into_any_element()
                                })
                                .w(px(132.))
                                .h(px(96.))
                                .max_w_full(),
                        )
                        .on_click(move |_, _, cx| open(url.to_string(), cx))
                } else {
                    tile.flex()
                        .items_center()
                        .gap(px(4.))
                        .child(Icons::paperclip(14., tokens.text_muted))
                        .child(i18n::t(locale, TextKey::ImagePreviewFailed))
                };
                thumbnails = thumbnails.child(tile);
            }
            let value = text.clone();
            let copy_action = copy.clone();
            let bubble = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .max_w(px(600.0))
                .px(px(15.0))
                .py(px(10.0))
                .rounded(px(USER_BUBBLE_RADIUS))
                .rounded_br(px(4.0))
                .bg(tokens.user_bubble)
                .when(has_images, |el| {
                    el.child(thumbnails).child(
                        div()
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(tokens.text_secondary)
                            .child(image_label),
                    )
                })
                .when(!text.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(px(body_px))
                            .line_height(rems(ASSISTANT_LINE_HEIGHT_REMS))
                            .text_color(tokens.text_primary)
                            .child(
                                TextView::markdown(
                                    ElementId::Name(format!("user-{id}").into()),
                                    text,
                                )
                                .style(rich_style)
                                .selectable(true),
                            ),
                    )
                });

            let block = div()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(4.0))
                .w_full()
                .id(("user-message", index))
                .on_hover(update_hover)
                .child(bubble)
                .child(
                    div()
                        .id(("user-tools", index))
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .focusable()
                        .tab_stop(false)
                        .in_focus(|s| s.opacity(1.))
                        .active(|s| s.opacity(0.78))
                        .children(turn_button(ctx, index, TurnAction::Edit))
                        .children(turn_button(ctx, index, TurnAction::Branch))
                        .child(
                            Button::new(SharedString::from(format!("copy-user-{index}")))
                                .icon(Icons::copy(12.0, tokens.text_muted))
                                .xsmall()
                                .ghost()
                                .tab_stop(true)
                                .tooltip(i18n::t(locale, TextKey::Copy))
                                .on_click(move |_, _, cx| copy_action(value.clone(), cx)),
                        )
                        .with_animation(
                            ("user-actions", hovered as usize),
                            crate::motion::enter(crate::motion::FAST_MS),
                            move |el, p| {
                                el.opacity(if hovered {
                                    crate::motion::lerp(0.55, 1., p)
                                } else {
                                    0.55
                                })
                            },
                        ),
                );

            centered_row(
                tokens,
                index,
                px(MESSAGE_GAP / 2.0),
                px(MESSAGE_GAP / 2.0),
                block,
            )
            .into_any_element()
        }
        TimelineItem::AssistantMessage {
            id,
            text,
            reasoning,
            reasoning_expanded,
            streaming,
            elapsed_ms,
            turn_tokens,
            ..
        } => {
            let value = text.clone();
            let copy_msg = copy.clone();
            let surface_deep = tokens.surface_deep;
            let border = tokens.border_subtle;
            let text_muted = tokens.text_muted;
            let text_secondary = tokens.text_secondary;
            let text_primary = tokens.text_primary;
            let accent = tokens.accent;
            let status_ok = tokens.status_ok;
            let final_answer = is_final_answer(ctx.snapshot, index);
            let intermediate = is_intermediate_assistant(ctx.snapshot, index);
            let text_tone = if intermediate {
                text_secondary
            } else {
                text_primary
            };

            let thinking_card = (ctx.show_thinking && !reasoning.trim().is_empty()).then(|| {
                let is_actively_thinking = streaming && text.is_empty();
                let expanded = reasoning_expanded;
                let toggle_reasoning = toggle.clone();
                let hover_bg = tokens.tile_hover;
                let reasoning_text = clamp_for_display(&reasoning, locale);
                let header_label = if is_actively_thinking {
                    i18n::t(locale, TextKey::ThinkingActive)
                } else {
                    i18n::t(locale, TextKey::ThinkingDoneLabel)
                };
                let icon = if is_actively_thinking {
                    div()
                        .child(Icons::sparkles(12.0, accent))
                        .with_animation("thinking-pulse", crate::motion::pulse(), |el, p| {
                            el.opacity(p)
                        })
                        .into_any_element()
                } else {
                    Icons::sparkles(12.0, text_muted).into_any_element()
                };
                let preview = single_line_preview(&reasoning, THINKING_PREVIEW_CHARS);
                let mut block = div().flex().flex_col().gap(px(4.0)).w_full().child(
                    div()
                        .id(SharedString::from(format!("thinking-header-{id}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .h(px(24.0))
                        .rounded(px(ITEM_RADIUS))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, window, cx| toggle_reasoning(index, window, cx))
                        .child(icon)
                        .child(
                            Label::new(header_label)
                                .id(SharedString::from(format!("thinking-lbl-{id}")))
                                .flex_none()
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(if is_actively_thinking {
                                    text_primary
                                } else {
                                    text_secondary
                                }),
                        )
                        .child(
                            Label::new(SharedString::from(format!("· {preview}")))
                                .id(SharedString::from(format!("thinking-preview-{id}")))
                                .flex_1()
                                .min_w(px(0.0))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(text_muted),
                        )
                        .child(caret(expanded, text_muted)),
                );
                if expanded {
                    block = block.child(
                        div()
                            .id(SharedString::from(format!("thinking-body-{id}")))
                            .max_h(px(240.0))
                            .overflow_y_scroll()
                            .ml(px(6.0))
                            .mb(px(4.0))
                            .pl(px(10.0))
                            .border_l_2()
                            .border_color(border)
                            .child(
                                TextView::markdown(
                                    ElementId::Name(format!("thinking-md-{id}").into()),
                                    reasoning_text,
                                )
                                .style(rich_style.clone())
                                .selectable(true)
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(text_secondary),
                            ),
                    );
                }
                block
            });

            let code_header_w = code_header_width(tokens);
            let code_header_bg = tokens.tile;
            let on_preview_code = ctx.on_preview_code.clone();
            let mut view = TextView::markdown(
                ElementId::Name(format!("assistant-{id}").into()),
                text.clone(),
            )
            .style(rich_style)
            .selectable(true)
            .code_block_actions(move |code_block, _window, _cx| {
                let lang = code_block
                    .lang()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| SharedString::from("code"));
                let lang_lower = lang.trim().to_ascii_lowercase();
                let is_previewable = matches!(
                    lang_lower.as_str(),
                    "mermaid" | "html" | "svg" | "latex" | "math"
                );
                let snippet = code_block.code().to_string();
                let preview_src = snippet.clone();
                let preview_cb = on_preview_code.clone();
                let block_key = format!("code-{id}-{}", snippet.len());
                let is_copied = copied_code_key.as_deref() == Some(block_key.as_str());
                let notify_copy = on_code_copied.clone();

                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .w(px(code_header_w))
                    .h(px(CODE_HEADER_HEIGHT))
                    .px(px(8.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(code_header_bg)
                    .border_1()
                    .border_color(border)
                    .child(
                        Label::new(lang)
                            .id(SharedString::from(format!("code-lang-{block_key}")))
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(text_muted),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .children(is_previewable.then(|| {
                                let key_preview = block_key.clone();
                                let preview_lang = lang_lower.clone();
                                Button::new(SharedString::from(format!("preview-{key_preview}")))
                                    .icon(Icons::globe(11.0, accent))
                                    .label(if preview_lang == "mermaid" {
                                        i18n::t(locale, TextKey::PreviewMermaid)
                                    } else {
                                        i18n::t(locale, TextKey::PreviewWidgetLabel)
                                    })
                                    .small()
                                    .ghost()
                                    .text_color(accent)
                                    .on_click(move |_, window, cx| {
                                        preview_cb(
                                            preview_lang.clone(),
                                            preview_src.clone(),
                                            window,
                                            cx,
                                        );
                                    })
                            }))
                            .child(
                                Button::new(SharedString::from(format!("copy-{block_key}")))
                                    .icon(if is_copied {
                                        Icons::check(11.0, status_ok)
                                    } else {
                                        Icons::copy(11.0, text_secondary)
                                    })
                                    .label(if is_copied {
                                        i18n::t(locale, TextKey::Copied)
                                    } else {
                                        i18n::t(locale, TextKey::Copy)
                                    })
                                    .small()
                                    .ghost()
                                    .text_color(if is_copied { status_ok } else { text_secondary })
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            snippet.clone(),
                                        ));
                                        notify_copy(block_key.clone(), cx);
                                    }),
                            ),
                    )
            });

            if streaming {
                view = view.stream_fade(true);
            }

            let mut body = div()
                .id(("assistant-message", index))
                .on_hover(update_hover)
                .flex()
                .flex_col()
                .gap(px(6.0))
                .w_full()
                .text_size(px(ctx.reply_font_scale.body_px()))
                .line_height(rems(ASSISTANT_LINE_HEIGHT_REMS))
                .text_color(text_tone)
                .children(thinking_card)
                .children((!text.is_empty() || !streaming).then_some(view));

            if streaming {
                body = body.child(
                    div().flex().flex_row().items_center().gap(px(6.0)).child(
                        Label::new(SharedString::from(i18n::t(locale, TextKey::StreamingLabel)))
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(accent),
                    ),
                );
            } else if final_answer {
                let turn_capsule =
                    format_turn_stats_with_cost(ctx.model_name, elapsed_ms, turn_tokens);
                let context_pct = (ctx.context_ratio.clamp(0.0, 1.0) * 100.0).round() as u32;
                let model_capsule = (!ctx.model_name.trim().is_empty()).then(|| {
                    Label::new(SharedString::from(ctx.model_name.to_string()))
                        .id(SharedString::from(format!("turn-model-{index}")))
                        .flex_none()
                        .px(px(8.0))
                        .rounded(px(ITEM_RADIUS))
                        .border_1()
                        .border_color(border)
                        .bg(surface_deep)
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(text_secondary)
                });
                let context_pill = (ctx.context_ratio > 0.0).then(|| {
                    Label::new(SharedString::from(i18n::fmt_context_usage(
                        locale,
                        context_pct,
                    )))
                    .id(SharedString::from(format!("turn-context-{index}")))
                    .flex_none()
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(text_muted)
                });
                let actions = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .flex_none()
                    .id(("assistant-tools", index))
                    .focusable()
                    .tab_stop(false)
                    .in_focus(|s| s.opacity(1.))
                    .active(|s| s.opacity(0.78))
                    .children(turn_button(ctx, index, TurnAction::Regenerate))
                    .children(turn_button(ctx, index, TurnAction::Branch))
                    .child(
                        Button::new(SharedString::from(format!("copy-assistant-{index}")))
                            .icon(Icons::copy(13.0, text_muted))
                            .xsmall()
                            .ghost()
                            .tab_stop(true)
                            .tooltip(i18n::t(locale, TextKey::Copy))
                            .on_click(move |_, _, cx| copy_msg(value.clone(), cx)),
                    )
                    .with_animation(
                        SharedString::from(format!("assistant-actions-{index}-{hovered}")),
                        crate::motion::enter(crate::motion::FAST_MS),
                        move |el, p| {
                            el.opacity(if hovered {
                                crate::motion::lerp(0.55, 1., p)
                            } else {
                                0.55
                            })
                        },
                    );
                body = body.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .w_full()
                        .pt(px(2.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .children(model_capsule)
                                .children(context_pill)
                                .children(turn_capsule.map(|meta| {
                                    Label::new(SharedString::from(meta))
                                        .id(SharedString::from(format!("turn-stats-{index}")))
                                        .flex_none()
                                        .text_size(px(TEXT_MICRO_PX))
                                        .text_color(text_muted)
                                })),
                        )
                        .child(actions),
                );
            }

            centered_row(
                tokens,
                index,
                px(MESSAGE_GAP / 2.0),
                px(MESSAGE_GAP / 2.0),
                body,
            )
            .into_any_element()
        }
        TimelineItem::SystemNotice { id, level, text } => {
            let color = match level {
                NoticeLevel::Info => tokens.text_muted,
                NoticeLevel::Warning => tokens.status_approval,
                NoticeLevel::Error => tokens.status_error,
            };
            centered_row(
                tokens,
                index,
                px(6.0),
                px(6.0),
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .w_full()
                    .child(div().flex_1().h(px(1.0)).bg(tokens.border_subtle))
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(PILL_RADIUS))
                            .bg(tokens.tile)
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(color)
                            .child(
                                TextView::markdown(
                                    ElementId::Name(format!("notice-{id}").into()),
                                    text,
                                )
                                .style(rich_style)
                                .selectable(true),
                            ),
                    )
                    .child(div().flex_1().h(px(1.0)).bg(tokens.border_subtle)),
            )
            .into_any_element()
        }
        TimelineItem::ToolCallCard { .. } => centered_row(
            tokens,
            index,
            px(2.0),
            px(2.0),
            render_tool_step(item, index, ctx),
        )
        .into_any_element(),
        TimelineItem::ContextCompacted {
            id,
            before_messages,
            after_messages,
            summary_preview,
            expanded,
        } => {
            let pill_text = i18n::fmt_compacted_pill(locale, before_messages, after_messages);
            let mut block = div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.0))
                .w_full()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .w_full()
                        .child(div().flex_1().h(px(1.0)).bg(tokens.border_subtle))
                        .child(
                            Button::new(SharedString::from(format!("compact-toggle-{id}")))
                                .label(SharedString::from(pill_text))
                                .small()
                                .ghost()
                                .rounded(px(PILL_RADIUS))
                                .text_color(tokens.text_muted)
                                .aria_expanded(expanded)
                                .on_click(move |_, window, cx| toggle(index, window, cx)),
                        )
                        .child(div().flex_1().h(px(1.0)).bg(tokens.border_subtle)),
                );
            if expanded && !summary_preview.trim().is_empty() {
                block = block.child(
                    div()
                        .w_full()
                        .max_w(px(620.0))
                        .p(px(10.0))
                        .rounded(px(ITEM_RADIUS))
                        .bg(tokens.tile)
                        .text_size(px(TEXT_UI_PX))
                        .child(
                            TextView::markdown(
                                ElementId::Name(format!("compact-summary-{id}").into()),
                                summary_preview.clone(),
                            )
                            .style(rich_style)
                            .selectable(true),
                        ),
                );
            }
            centered_row(tokens, index, px(10.0), px(10.0), block).into_any_element()
        }
    }
}

/// Renders one compact tool-call step row + optional live mini-terminal / expandable details.
fn render_tool_step(
    item: &TimelineItem,
    index: usize,
    ctx: &TimelineRenderCtx<'_>,
) -> gpui_kit::AnyElement {
    let TimelineItem::ToolCallCard {
        call_id,
        tool_name,
        file_path,
        line,
        summary,
        arguments_pretty,
        status,
        expanded,
        duration_ms,
        output,
        command_output,
        ..
    } = item.clone()
    else {
        return div().into_any_element();
    };

    let locale = ctx.locale;
    let mono_px = ctx.font_scale.mono_px();
    let toggle = ctx.toggle.clone();
    let open = ctx.open.clone();
    let tokens = ctx.tokens;
    let rich_style = text_view_style(tokens, ctx.gpui_theme);

    let (verb, target) = tool_verb_and_target(locale, &tool_name, &summary);
    let duration = format_duration(duration_ms);
    let open_target = file_path.clone().map(|path| (path, line));
    let card_id = call_id.clone();
    let hover_bg = tokens.tile_hover;

    let is_subagent = tool_name == "task";
    let inspect_cb = ctx.on_inspect_subagent.clone();
    let step_bar = div()
        .id(SharedString::from(format!("step-{call_id}")))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .w_full()
        .h(px(TOOL_ROW_HEIGHT))
        .px(px(8.0))
        .rounded(px(STEP_RADIUS))
        .bg(if is_subagent {
            tokens.tile
        } else {
            tokens.canvas.opacity(0.0)
        })
        .border_1()
        .border_color(if is_subagent {
            tokens.border_subtle
        } else {
            tokens.canvas.opacity(0.0)
        })
        .cursor_pointer()
        .hover(move |style| style.bg(hover_bg))
        .on_click(move |_, window, cx| toggle(index, window, cx))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .flex_1()
                .min_w(px(0.0))
                .child(if is_subagent {
                    Icons::bot(14.0, tokens.accent).into_any_element()
                } else {
                    tool_status_icon(status, tokens).into_any_element()
                })
                .child(
                    Label::new(verb)
                        .id(SharedString::from(format!("tool-verb-{card_id}")))
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(if is_subagent {
                            tokens.accent
                        } else {
                            tokens.text_primary
                        }),
                )
                .child(
                    div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                        Label::new(SharedString::from(target))
                            .id(SharedString::from(format!("tool-target-{card_id}")))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(mono_px))
                            .text_color(tokens.text_secondary),
                    ),
                ),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .children(is_subagent.then(|| {
                    let inspect = inspect_cb.clone();
                    let button_id = SharedString::from(format!("inspect-sub-{card_id}"));
                    Button::new(button_id)
                        .label(i18n::t(locale, TextKey::InspectWorkerLabel))
                        .xsmall()
                        .ghost()
                        .text_color(tokens.accent)
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            inspect(window, cx);
                        })
                }))
                .children(open_target.map(|(path, line)| {
                    let open = open.clone();
                    let button_id = SharedString::from(format!("open-{card_id}"));
                    Button::new(button_id)
                        .icon(Icons::external_link(12.0, tokens.text_secondary))
                        .xsmall()
                        .ghost()
                        .tooltip(i18n::t(locale, TextKey::OpenInEditor))
                        .on_click(move |_, window, cx| open(path.clone(), line, window, cx))
                }))
                .children((!duration.is_empty()).then(|| {
                    Label::new(SharedString::from(duration))
                        .id(SharedString::from(format!("tool-dur-{card_id}")))
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted)
                }))
                .child(caret(expanded, tokens.text_muted)),
        );

    let live_terminal = status == ToolCardStatus::Running
        && tool_name == "run_command"
        && !command_output.is_empty()
        && !expanded;

    let mut container = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .w_full()
        .child(step_bar);

    if live_terminal {
        let live_tail = tail_lines(&command_output, 12);
        container = container.child(
            div()
                .ml(px(18.0))
                .p(px(10.0))
                .rounded(px(ITEM_RADIUS))
                .bg(tokens.surface_deep)
                .border_1()
                .border_color(tokens.border_subtle)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .pb(px(4.0))
                        .child(Icons::terminal(12.0, tokens.accent))
                        .child(
                            Label::new(SharedString::from(i18n::t(
                                locale,
                                TextKey::LiveOutputLabel,
                            )))
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                        ),
                )
                .child(
                    div()
                        .text_size(px(mono_px))
                        .line_height(rems(MONO_LINE_HEIGHT_REMS))
                        .child(
                            TextView::markdown(
                                ElementId::Name(format!("live-term-{call_id}").into()),
                                format!("```text\n{live_tail}\n```"),
                            )
                            .style(rich_style.clone())
                            .selectable(true),
                        ),
                ),
        );
    }

    if expanded {
        let source = if arguments_pretty.trim().is_empty() {
            "{}".to_string()
        } else {
            arguments_pretty.clone()
        };
        let drawer_border = if status == ToolCardStatus::Failed {
            tokens.status_error.opacity(0.65)
        } else {
            tokens.border_subtle
        };
        let mut details = div()
            .id(SharedString::from(format!("tool-detail-{call_id}")))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .ml(px(18.0))
            .max_h(px(TOOL_DRAWER_MAX_HEIGHT))
            .overflow_y_scroll()
            .p(px(10.0))
            .rounded(px(ITEM_RADIUS))
            .bg(tokens.surface_deep)
            .border_1()
            .border_color(drawer_border)
            .text_size(px(mono_px))
            .line_height(rems(MONO_LINE_HEIGHT_REMS))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        Label::new(SharedString::from(i18n::t(locale, TextKey::ArgumentsLabel)))
                            .id(SharedString::from(format!("tool-args-lbl-{card_id}")))
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                    )
                    .child(
                        TextView::markdown(
                            ElementId::Name(format!("args-{call_id}").into()),
                            format!("```json\n{source}\n```"),
                        )
                        .style(rich_style.clone())
                        .selectable(true),
                    ),
            );

        let streamed = clamp_for_display(console_text(&command_output, &output), locale);
        if !streamed.trim().is_empty() {
            details = details.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        Label::new(SharedString::from(i18n::t(locale, TextKey::ConsoleLabel)))
                            .id(SharedString::from(format!("tool-con-lbl-{card_id}")))
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("console-{call_id}")))
                            .w_full()
                            .max_h(px(TOOL_CONSOLE_MAX_HEIGHT))
                            .overflow_y_scroll()
                            .p(px(8.0))
                            .rounded(px(ITEM_RADIUS))
                            .bg(tokens.canvas)
                            .text_size(px(mono_px))
                            .line_height(rems(MONO_LINE_HEIGHT_REMS))
                            .text_color(tokens.text_muted)
                            .whitespace_normal()
                            .child(SharedString::from(streamed)),
                    ),
            );
        }

        if !command_output.is_empty() && !output.trim().is_empty() {
            details = details.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        Label::new(SharedString::from(i18n::t(locale, TextKey::OutputLabel)))
                            .id(SharedString::from(format!("tool-out-lbl-{card_id}")))
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                    )
                    .child(
                        TextView::markdown(
                            ElementId::Name(format!("result-{call_id}").into()),
                            format!("```text\n{}\n```", clamp_for_display(&output, locale)),
                        )
                        .style(rich_style)
                        .selectable(true),
                    ),
            );
        }

        container = container.child(details.with_animation(
            "details-in",
            crate::motion::surface_in(),
            |el, p| el.opacity(p),
        ));
    }

    container.into_any_element()
}

fn centered_row(
    tokens: &ThemeTokens,
    index: usize,
    pad_top: gpui_kit::Pixels,
    pad_bottom: gpui_kit::Pixels,
    content: impl IntoElement,
) -> Stateful<gpui_kit::Div> {
    div()
        .id(ElementId::Name(SharedString::from(format!("row-{index}"))))
        .flex()
        .flex_col()
        .items_center()
        .w_full()
        .pt(pad_top)
        .pb(pad_bottom)
        .h_auto()
        .text_color(tokens.text_primary)
        .child(
            div()
                .flex()
                .flex_col()
                .w_full()
                .max_w(px(tokens.reading_width))
                .px(px(CONTENT_PX))
                .child(content),
        )
}

/// Formats a completed turn's elapsed duration and token count (`"1.8s · 1.4k tok"`).
pub fn format_turn_stats(
    elapsed_ms: Option<u128>,
    turn_tokens: Option<(u32, u32)>,
) -> Option<String> {
    format_turn_stats_with_cost("", elapsed_ms, turn_tokens)
}

/// Formats a completed turn's elapsed duration, token count, and estimated USD cost.
pub fn format_turn_stats_with_cost(
    model_name: &str,
    elapsed_ms: Option<u128>,
    turn_tokens: Option<(u32, u32)>,
) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(ms) = elapsed_ms {
        let dur = format_duration(Some(ms));
        if !dur.is_empty() {
            parts.push(dur);
        }
    }
    if let Some((prompt, completion)) = turn_tokens {
        let total = u64::from(prompt) + u64::from(completion);
        if total >= 1_000 {
            parts.push(format!("{:.1}k tok", total as f64 / 1_000.0));
        } else if total > 0 {
            parts.push(format!("{total} tok"));
        }
        if !model_name.is_empty()
            && let Some(usd) =
                quench_core::estimate_cost_usd(model_name, u64::from(prompt), u64::from(completion))
        {
            parts.push(quench_core::format_cost_usd(usd));
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" · "))
    }
}

/// Height of the full-width header strip drawn at the top of every code block.
const CODE_HEADER_HEIGHT: f32 = 24.0;

/// Width of the code block header strip: the assistant markdown column
/// (`MessageScroller` rows inset `px_3` per side, [`centered_row`] gutters of
/// `CONTENT_PX` per side, capped by `tokens.reading_width`) minus the 8px insets
/// `gpui-base` anchors `code_block_actions` at.
fn code_header_width(tokens: &ThemeTokens) -> f32 {
    let row = (tokens.column_width - 24.0).max(0.0);
    let column = row.min(tokens.reading_width);
    (column - 2.0 * CONTENT_PX - 16.0).max(120.0)
}

/// Renders the current work phase; waiting for a user or stopping remains visibly still.
fn render_live_activity(
    live: &LiveActivity,
    block_idx: usize,
    ctx: &TimelineRenderCtx<'_>,
) -> gpui_kit::AnyElement {
    let locale = ctx.locale;
    let tokens = ctx.tokens;
    let secs = live.elapsed_ms.unwrap_or(0) as u64 / 1_000;
    let label = match live.kind {
        LiveActivityKind::Thinking => i18n::fmt_thinking_elapsed(locale, secs),
        LiveActivityKind::ExecutingTool => live
            .active_tool
            .as_ref()
            .map(|(tool, summary)| tool_verb_summary(locale, tool, summary))
            .unwrap_or_else(|| i18n::t(locale, TextKey::StateExecutingTool).to_string()),
        LiveActivityKind::AwaitingApproval => {
            i18n::state_label(locale, quench_core::AgentState::AwaitingApproval).to_string()
        }
        LiveActivityKind::Cancelling => {
            i18n::state_label(locale, quench_core::AgentState::Cancelling).to_string()
        }
    };
    let badge = match live.kind {
        LiveActivityKind::Thinking => div()
            .flex_none()
            .child(Icons::sparkles(12.0, tokens.accent))
            .with_animation("live-activity-pulse", crate::motion::pulse(), |el, p| {
                el.opacity(p)
            })
            .into_any_element(),
        LiveActivityKind::ExecutingTool => {
            Icons::clock(12.0, tokens.status_running).into_any_element()
        }
        LiveActivityKind::AwaitingApproval => {
            Icons::shield(12.0, tokens.status_approval).into_any_element()
        }
        LiveActivityKind::Cancelling => Icons::stop(12.0, tokens.text_muted).into_any_element(),
    };
    let preview = if ctx.show_thinking {
        live.reasoning_preview.as_deref()
    } else {
        None
    };
    let row = div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .w_full()
        .pt(px(4.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(badge)
                .child(
                    Label::new(SharedString::from(label))
                        .id(SharedString::from(format!("live-activity-{block_idx}")))
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary),
                ),
        )
        .children(preview.map(|text| {
            div().pl(px(20.0)).w_full().overflow_hidden().child(
                Label::new(SharedString::from(text.to_owned()))
                    .id(SharedString::from(format!("live-reasoning-{block_idx}")))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted),
            )
        }));
    centered_row(tokens, block_idx, px(4.0), px(4.0), row).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_keeps_short_payloads_untouched() {
        assert_eq!(clamp_for_display("hello", Locale::En), "hello");
    }

    #[test]
    fn clamp_truncates_long_payloads_with_a_marker() {
        let long = "x".repeat(MAX_RENDERED_OUTPUT_CHARS + 10);
        let clamped = clamp_for_display(&long, Locale::En);
        assert!(clamped.ends_with("[display truncated]"));
        assert!(clamped.chars().count() < long.chars().count() + 40);
        assert!(clamped.starts_with(&"x".repeat(MAX_RENDERED_OUTPUT_CHARS)));
    }

    #[test]
    fn console_falls_back_to_the_finished_output_when_nothing_streamed() {
        // A restored session has no streamed chunks, only the final tool output.
        assert_eq!(console_text("", "5 passed"), "5 passed");
    }

    #[test]
    fn console_prefers_the_live_stream_over_the_final_output() {
        assert_eq!(
            console_text("running 5 tests", "5 passed"),
            "running 5 tests"
        );
    }

    #[test]
    fn durations_switch_to_seconds() {
        assert_eq!(format_duration(None), "");
        assert_eq!(format_duration(Some(12)), "12 ms");
        assert_eq!(format_duration(Some(1_500)), "1.50 s");
    }

    #[test]
    fn tool_verb_summary_renders_natural_step_phrases() {
        assert_eq!(
            tool_verb_summary(
                Locale::En,
                "read_file",
                "crates/quench-core/src/runtime.rs:1-40"
            ),
            "Read runtime.rs:1-40"
        );
        assert_eq!(
            tool_verb_summary(Locale::En, "edit_file", "Cargo.toml"),
            "Edit Cargo.toml"
        );
        assert_eq!(
            tool_verb_summary(Locale::En, "grep_search", "AgentEvent"),
            "Search \"AgentEvent\""
        );
        assert_eq!(
            tool_verb_summary(Locale::En, "run_command", "cargo test --workspace"),
            "Run cargo test --workspace"
        );
    }

    #[test]
    fn tool_step_verbs_follow_the_workbench_language() {
        // The verb is localized; the command and path stay verbatim.
        assert_eq!(
            tool_verb_summary(Locale::ZhCn, "run_command", "cargo test"),
            "运行 cargo test"
        );
        assert_eq!(
            tool_verb_summary(Locale::ZhCn, "read_file", "src/lib.rs"),
            "读取 lib.rs"
        );
        assert_eq!(
            tool_verb_summary(Locale::ZhCn, "grep_search", "AgentEvent"),
            "搜索 \"AgentEvent\""
        );
        assert_eq!(
            tool_verb_summary(Locale::Ja, "run_command", "cargo test"),
            "実行 cargo test"
        );
        // Every non-English locale must avoid the English verb.
        for locale in crate::i18n::ALL_LOCALES {
            if locale == Locale::En {
                continue;
            }
            let text = tool_verb_summary(locale, "run_command", "cargo test");
            assert!(
                !text.starts_with("Run "),
                "{locale:?} must not use the English verb: {text}"
            );
            assert!(text.contains("cargo test"), "{locale:?}: {text}");
        }
    }

    #[test]
    fn header_joins_name_summary_status_and_duration() {
        let header = card_header_text(
            "read_file",
            "src/main.rs",
            ToolCardStatus::Succeeded,
            Some(42),
        );
        assert_eq!(header, "read_file · src/main.rs · succeeded · 42 ms");
        let header = card_header_text("run_command", "", ToolCardStatus::Running, None);
        assert_eq!(header, "run_command · running");
    }
}
