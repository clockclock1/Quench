//! Centered 760px Claude Code + Zed conversation stream.
//!
//! - User messages sit inside a borderless 16px warm-tinted bubble;
//! - Assistant replies sit directly on the main canvas (`14px`, `1.65` line height, zero card or
//!   border), with 10px rounded recessed code blocks carrying a language badge and `Copy` /
//!   `Copied` toggle;
//! - Tool calls render as compact 28px single-line step rows spaced 2px apart with a subtle left
//!   guide line (`Read`, `Edit`, `Write`, `Search`, `Run`), optional `Open in Editor`, duration,
//!   expandable scrollable details with streamed and final results while `run_command`
//!   is open;
//! - Turn-bound compaction checkpoints are nested alongside thinking and tool activity;
//! - Smart sticky bottom preserves user scroll position and surfaces `↓ Scroll to bottom`.

use super::controls::{FocusVisibleButton as _, action_button};
#[path = "timeline_web.rs"]
mod web_report;
use crate::bridge::TurnAction;
use gpui_kit::AnimationExt as _;
use gpui_kit::StyledImage as _;
use gpui_kit::prelude::FluentBuilder as _;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use crate::timeline_scroll::{self, MessageScrollerState};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::text::{SelectionFormat, TextView, TextViewState};
use gpui_kit::component::theme::Theme;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::{
    App, AppContext as _, ClipboardItem, ElementId, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement, Pixels, Point, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled, Window, div, px, rems,
};

use crate::i18n::{self, Locale, TextKey};
use crate::icons::Icons;
use crate::state::{
    FileTouchKind, LiveActivity, LiveActivityKind, NoticeLevel, ProcessDisclosure, TimelineBlock,
    TimelineItem, TimelineItems, ToolCardStatus, TurnOutcome, TurnPresentation,
    is_intermediate_assistant, subagent_workers, thinking_excerpt, turn_modified_files,
};
use crate::theme::ProcessStatus;
use crate::theme::{
    AppearanceTypography, CARD_RADIUS, FontScale, ITEM_RADIUS, MESSAGE_GAP, MONO_LINE_HEIGHT_REMS,
    PILL_RADIUS, STEP_RADIUS, TEXT_BODY_PX, TEXT_MICRO_PX, TEXT_SMALL_PX, TOOL_CONSOLE_MAX_HEIGHT,
    TOOL_DRAWER_MAX_HEIGHT, TOOL_ROW_HEIGHT, TOOL_STACK_GAP, ThemeTokens, USER_BUBBLE_RADIUS,
    text_view_style,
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
    let Some((end, _)) = text.char_indices().nth(MAX_RENDERED_OUTPUT_CHARS) else {
        return text.to_owned();
    };
    let kept = &text[..end];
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

/// The leading mark describes the operation; the independent trailing badge describes its outcome.
fn operation_mark(name: &str, t: &ThemeTokens) -> impl IntoElement {
    let mist = t.is_mist();
    let size = if mist { 15. } else { 13. };
    let ink = if name == "task" {
        t.accent
    } else {
        t.text_secondary
    };
    let icon = match name {
        "run_command" => Icons::terminal(size, ink),
        "read_file" => Icons::file(size, ink),
        "edit_file" | "write_file" => Icons::pencil(size, ink),
        "list_dir" | "list_files" => Icons::folder(size, ink),
        "search" | "grep" | "grep_search" | "glob" | "web_search" => Icons::search(size, ink),
        "task" => Icons::bot(size, ink),
        _ => Icons::command(size, ink),
    };
    div()
        .flex_none()
        .size(px(if mist { 16. } else { 20. }))
        .rounded(px(6.))
        .when(!mist, |tile| {
            tile.bg(if name == "task" {
                t.accent_tint
            } else {
                t.tile_deep
            })
        })
        .flex()
        .items_center()
        .justify_center()
        .child(icon)
}

fn caret_fraction(fraction: f32, color: gpui_kit::Hsla) -> impl IntoElement {
    Icons::chevron_right(12., color)
        .rotate(gpui_kit::radians(std::f32::consts::FRAC_PI_2 * fraction))
}

/// Splits a tool invocation into `(Verb, target_summary)` for Claude Code style step rows.
///
/// The verb follows the workbench language. Only the single-line preview is normalized;
/// actual arguments, copy actions and execution are unchanged.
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
                crate::state::single_line_preview(&short_path_label(clean), 72)
            },
        ),
        "edit_file" => (
            i18n::t(locale, TextKey::TouchEdit),
            if clean.is_empty() {
                "file".to_string()
            } else {
                crate::state::single_line_preview(&short_path_label(clean), 72)
            },
        ),
        "write_file" => (
            i18n::t(locale, TextKey::TouchWrite),
            if clean.is_empty() {
                "file".to_string()
            } else {
                crate::state::single_line_preview(&short_path_label(clean), 72)
            },
        ),
        "grep_search" | "web_search" => (
            i18n::t(locale, TextKey::TouchSearch),
            if clean.is_empty() {
                if tool_name == "web_search" {
                    "web".to_string()
                } else {
                    "workspace".to_string()
                }
            } else {
                format!("\"{}\"", crate::state::single_line_preview(clean, 60))
            },
        ),
        "web_fetch" => (
            match locale {
                Locale::ZhCn => "读取网页",
                Locale::ZhTw => "讀取網頁",
                Locale::Ja => "ページを読む",
                Locale::Ko => "웹 페이지 읽기",
                _ => "Read web page",
            },
            crate::state::single_line_preview(clean, 72),
        ),
        "run_command" => (
            i18n::t(locale, TextKey::TouchRun),
            if clean.is_empty() {
                "command".to_string()
            } else {
                crate::state::single_line_preview(clean, 60)
            },
        ),
        "browser_navigate" => (
            i18n::t(locale, TextKey::BrowserNavigateTitle),
            crate::state::single_line_preview(clean, 72),
        ),
        "activate_tools" => (i18n::t(locale, TextKey::ActivateToolsTitle), String::new()),
        "compress" => (
            match locale {
                Locale::ZhCn => "折叠上下文",
                Locale::ZhTw => "摺疊上下文",
                _ => "Compress context",
            },
            crate::state::single_line_preview(clean, 56),
        ),
        "decompress" => (
            match locale {
                Locale::ZhCn => "展开上下文块",
                Locale::ZhTw => "展開上下文塊",
                _ => "Decompress block",
            },
            crate::state::single_line_preview(clean, 48),
        ),
        "search_context" => (
            match locale {
                Locale::ZhCn => "检索压缩上下文",
                Locale::ZhTw => "檢索壓縮上下文",
                _ => "Search context",
            },
            if clean.is_empty() {
                String::new()
            } else {
                format!("\"{}\"", crate::state::single_line_preview(clean, 48))
            },
        ),
        "acp_status" => (
            match locale {
                Locale::ZhCn => "查看上下文状态",
                Locale::ZhTw => "檢視上下文狀態",
                _ => "Inspect ACP status",
            },
            String::new(),
        ),
        "acp_retrieve" => (
            match locale {
                Locale::ZhCn => "取回卸载输出",
                Locale::ZhTw => "取回卸載輸出",
                _ => "Retrieve stored output",
            },
            crate::state::single_line_preview(clean, 48),
        ),
        _ => (
            i18n::t(locale, TextKey::TouchTool),
            crate::state::single_line_preview(clean, 56),
        ),
    }
}

fn tool_step_label(
    locale: Locale,
    tool_name: &str,
    summary: &str,
    status: ToolCardStatus,
    output: &str,
) -> (&'static str, String) {
    if tool_name == "compress"
        && status == ToolCardStatus::Succeeded
        && output.starts_with("Compressed ")
    {
        (
            i18n::t(locale, TextKey::ContextCompactedLabel),
            String::new(),
        )
    } else {
        tool_verb_and_target(locale, tool_name, summary)
    }
}

/// Formats a tool invocation as a concise verb phrase (`Read runtime.rs`, `运行 cargo test`).
pub fn tool_verb_summary(locale: Locale, tool_name: &str, summary: &str) -> String {
    let (verb, target) = tool_verb_and_target(locale, tool_name, summary);
    if target.is_empty() {
        match tool_name {
            "activate_tools" | "browser_navigate" | "compress" | "decompress"
            | "search_context" | "acp_status" | "acp_retrieve" => verb.to_string(),
            _ => tool_name.to_string(),
        }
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

/// Formats a measured duration for an individual tool step row.
///
/// Sub-minute tool steps keep millisecond / sub-second precision, while minute-scale durations
/// switch to `HH:MM:SS`.
pub fn format_duration(duration_ms: Option<u128>) -> String {
    match duration_ms {
        None => String::new(),
        Some(ms) if ms < 1_000 => format!("{ms} ms"),
        Some(ms) if ms < 60_000 => format!("{:.2} s", ms as f64 / 1_000.0),
        Some(ms) => i18n::format_hms((ms / 1_000) as u64),
    }
}

/// Formats a turn/run elapsed timer as `HH:MM:SS` (`00:00:05`, `00:03:42`, `01:02:05`).
pub fn format_elapsed_hms(duration_ms: Option<u128>) -> String {
    match duration_ms {
        None => String::new(),
        Some(ms) => i18n::format_hms((ms / 1_000) as u64),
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

/// Which message boundary a timeline Edit / Regenerate / Branch button targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnActionTarget {
    /// Zero-based `UserMessage` turn index.
    Turn(usize),
    /// Zero-based user-input index counting both `UserMessage` and `Supplement`.
    UserEntry(usize),
}

type TurnFn = std::rc::Rc<dyn Fn(TurnActionTarget, TurnAction, &mut App)>;
type ToggleFn = std::rc::Rc<dyn Fn(usize, &mut Window, &mut App)>;
type ToggleGroupFn = std::rc::Rc<dyn Fn(ProcessDisclosure, bool, &mut App)>;
type CopyFn = std::rc::Rc<dyn Fn(String, &mut App)>;
type OpenFn = std::rc::Rc<dyn Fn(String, Option<u32>, &mut Window, &mut App)>;
type OpenLinkFn = Arc<dyn Fn(String, &mut Window, &mut App) + Send + Sync>;
type OpenFileLinkFn = Arc<dyn Fn(String, Option<u32>, &mut Window, &mut App) + Send + Sync>;
type FileLinkContextFn =
    Arc<dyn Fn(String, Option<u32>, Point<Pixels>, &mut Window, &mut App) + Send + Sync>;
type WebLinkContextFn = Arc<dyn Fn(String, Point<Pixels>, &mut Window, &mut App) + Send + Sync>;
type CodeCopyFn = Arc<dyn Fn(String, &mut App) + Send + Sync>;

#[derive(Clone)]
struct TextContextMenuEntry {
    position: (f32, f32),
    selected: Option<String>,
    full_text: String,
    document: Option<gpui_kit::WeakEntity<TextViewState>>,
    copy_key: String,
}

#[derive(Default)]
struct TextContextMenuState {
    scope: u64,
    open: Option<TextContextMenuEntry>,
}

fn attach_text_copy_handlers(
    el: gpui_kit::Stateful<gpui_kit::Div>,
    text_menu: Entity<TextContextMenuState>,
    full_text: String,
    document: Option<gpui_kit::WeakEntity<TextViewState>>,
    copy_key: String,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let focus_doc = document.clone();
    let el = el.when_some(focus_doc, |el, doc| {
        el.on_mouse_down(MouseButton::Left, move |event, window, cx| {
            // Double/triple-click in gpui-base suppresses WindowSelectionState,
            // which otherwise skips focusing TextView; focus it so Ctrl+C works
            // immediately even when the composer previously held focus.
            if event.click_count >= 2
                && let Some(entity) = doc.upgrade()
            {
                let handle = entity.read(cx).focus_handle().clone();
                handle.focus(window, cx);
            }
        })
    });
    // Open on MouseUp so gpui-base's inner link MouseUp handler fires first and
    // calls stop_propagation() when right-clicking a file/artifact hyperlink.
    // Only show the text copy menu when the user actually has text selected.
    el.on_mouse_up(MouseButton::Right, move |event, window, cx| {
        let selected = {
            let local = document.as_ref().and_then(|d| {
                let entity = d.upgrade()?;
                let text = entity.read(cx).selected_text().trim().to_string();
                (!text.is_empty()).then_some(text)
            });
            local.or_else(|| {
                let global = gpui_kit::base::TextSelection::selected_text(window, cx)
                    .trim()
                    .to_string();
                (!global.is_empty()).then_some(global)
            })
        };
        let Some(selected_text) = selected else {
            return;
        };
        text_menu.update(cx, |state, _| {
            state.open = Some(TextContextMenuEntry {
                position: (f32::from(event.position.x), f32::from(event.position.y)),
                selected: Some(selected_text),
                full_text: full_text.clone(),
                document: document.clone(),
                copy_key: copy_key.clone(),
            });
        });
        cx.stop_propagation();
        window.refresh();
    })
}

/// Strips Markdown syntax into clean readable plain text while tracking a mapping from each
/// output character back to its `(src_byte_start, src_byte_end)` range inside `md`.
fn strip_markdown_with_map(md: &str) -> (String, Vec<(usize, usize)>) {
    let mut plain = String::with_capacity(md.len());
    let mut map: Vec<(usize, usize)> = Vec::with_capacity(md.len());
    let mut in_fence: Option<(char, usize)> = None;
    let mut offset = 0usize;

    let push_slice = |out: &mut String, m: &mut Vec<(usize, usize)>, s: &str, base: usize| {
        for (rel, ch) in s.char_indices() {
            out.push(ch);
            m.push((base + rel, base + rel + ch.len_utf8()));
        }
    };

    for segment in md.split_inclusive('\n') {
        let seg_base = offset;
        offset += segment.len();
        let has_nl = segment.ends_with('\n');
        let line_no_nl = segment
            .strip_suffix("\r\n")
            .or_else(|| segment.strip_suffix('\n'))
            .unwrap_or(segment);
        let trimmed = line_no_nl.trim_start();
        let leading_ws = line_no_nl.len() - trimmed.len();

        let fence = trimmed.chars().next().and_then(|c| {
            if c == '`' || c == '~' {
                let n = trimmed.chars().take_while(|&ch| ch == c).count();
                (n >= 3).then_some((c, n))
            } else {
                None
            }
        });
        if let Some((ch, n)) = fence {
            match in_fence {
                None => {
                    in_fence = Some((ch, n));
                    continue;
                }
                Some((och, on)) if och == ch && n >= on && trimmed[n..].trim().is_empty() => {
                    in_fence = None;
                    continue;
                }
                _ => {}
            }
        }
        if in_fence.is_some() {
            push_slice(&mut plain, &mut map, line_no_nl, seg_base);
            if has_nl {
                plain.push('\n');
                map.push((seg_base + line_no_nl.len(), offset));
            }
            continue;
        }

        // Skip Markdown horizontal rules and table separator rows.
        if (trimmed.len() >= 3
            && trimmed
                .chars()
                .all(|c| matches!(c, '-' | '*' | '_' | ' ' | '\t'))
            && trimmed.chars().any(|c| matches!(c, '-' | '*' | '_')))
            || (trimmed.starts_with('|')
                && trimmed.ends_with('|')
                && trimmed
                    .chars()
                    .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t')))
        {
            continue;
        }

        let mut content = trimmed;
        let mut content_base = seg_base + leading_ws;

        // Strip blockquote marker (`> `).
        while let Some(after) = content.strip_prefix('>') {
            let after_ws = after.strip_prefix(' ').unwrap_or(after);
            content_base += content.len() - after_ws.len();
            content = after_ws;
        }
        // Strip ATX heading markers (`### `).
        let hash_n = content.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hash_n) && content.as_bytes().get(hash_n) == Some(&b' ') {
            content_base += hash_n + 1;
            content = &content[hash_n + 1..];
        }

        // Inline Markdown stripping preserving source byte ranges.
        let mut i = 0usize;
        let bytes = content.as_bytes();
        while i < bytes.len() {
            // Image `![alt](url)` -> `alt` (full `![alt](url)` span on boundary chars)
            if bytes[i] == b'!'
                && bytes.get(i + 1) == Some(&b'[')
                && let Some(close_br) = content[i + 2..].find(']')
            {
                let alt_start = i + 2;
                let alt_end = alt_start + close_br;
                if bytes.get(alt_end + 1) == Some(&b'(')
                    && let Some(close_p) = content[alt_end + 2..].find(')')
                {
                    let node_start = content_base + i;
                    let node_end = content_base + alt_end + 2 + close_p + 1;
                    let inner = &content[alt_start..alt_end];
                    let char_count = inner.chars().count();
                    for (ci, (rel, ch)) in inner.char_indices().enumerate() {
                        plain.push(ch);
                        let s = if ci == 0 {
                            node_start
                        } else {
                            content_base + alt_start + rel
                        };
                        let e = if ci + 1 == char_count {
                            node_end
                        } else {
                            content_base + alt_start + rel + ch.len_utf8()
                        };
                        map.push((s, e));
                    }
                    i = alt_end + 2 + close_p + 1;
                    continue;
                }
            }
            // Link `[label](url)` -> `label` (stripping inline backticks inside label;
            // boundary chars carry the full `[label](url)` span for Markdown slice copy).
            if bytes[i] == b'['
                && let Some(close_br) = content[i + 1..].find(']')
            {
                let label_start = i + 1;
                let label_end = label_start + close_br;
                if bytes.get(label_end + 1) == Some(&b'(')
                    && let Some(close_p) = content[label_end + 2..].find(')')
                {
                    let node_start = content_base + i;
                    let node_end = content_base + label_end + 2 + close_p + 1;
                    let inner = &content[label_start..label_end];
                    let kept: Vec<(usize, char)> =
                        inner.char_indices().filter(|&(_, ch)| ch != '`').collect();
                    let char_count = kept.len();
                    for (ci, &(rel, ch)) in kept.iter().enumerate() {
                        plain.push(ch);
                        let s = if ci == 0 {
                            node_start
                        } else {
                            content_base + label_start + rel
                        };
                        let e = if ci + 1 == char_count {
                            node_end
                        } else {
                            content_base + label_start + rel + ch.len_utf8()
                        };
                        map.push((s, e));
                    }
                    i = label_end + 2 + close_p + 1;
                    continue;
                }
            }
            // Inline emphasis/strikethrough/backtick delimiters.
            if bytes[i] == b'`' {
                i += 1;
                continue;
            }
            if (bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'*'))
                || (bytes[i] == b'_' && bytes.get(i + 1) == Some(&b'_'))
                || (bytes[i] == b'~' && bytes.get(i + 1) == Some(&b'~'))
            {
                i += 2;
                continue;
            }
            if bytes[i] == b'*' {
                i += 1;
                continue;
            }
            let Some(ch) = content[i..].chars().next() else {
                break;
            };
            let len = ch.len_utf8();
            plain.push(ch);
            map.push((content_base + i, content_base + i + len));
            i += len;
        }

        if has_nl {
            plain.push('\n');
            map.push((seg_base + line_no_nl.len(), offset));
        }
    }

    (plain, map)
}

/// Converts Markdown text into clean plain text (preserving code content and readable labels).
pub(crate) fn strip_markdown_to_plain(md: &str) -> String {
    strip_markdown_with_map(md).0.trim().to_string()
}

/// Maps a plain-text selection back to its corresponding raw Markdown source slice.
pub(crate) fn extract_selected_markdown(full_md: &str, selected_plain: &str) -> String {
    let trimmed_sel = selected_plain.trim();
    if trimmed_sel.is_empty() {
        return String::new();
    }
    let (plain, map) = strip_markdown_with_map(full_md);
    // Normalize runs of whitespace in both strings while keeping source byte spans.
    let normalize = |text: &str, src_map: Option<&[(usize, usize)]>| {
        let mut norm = String::with_capacity(text.len());
        let mut norm_map: Vec<(usize, usize)> = Vec::new();
        let mut prev_ws = false;
        for (idx, ch) in text.chars().enumerate() {
            if ch.is_whitespace() {
                if !norm.is_empty() && !prev_ws {
                    norm.push(' ');
                    if let Some(m) = src_map
                        && let Some(&span) = m.get(idx)
                    {
                        norm_map.push(span);
                    }
                }
                prev_ws = true;
            } else {
                norm.push(ch);
                if let Some(m) = src_map
                    && let Some(&span) = m.get(idx)
                {
                    norm_map.push(span);
                }
                prev_ws = false;
            }
        }
        if norm.ends_with(' ') {
            norm.pop();
            norm_map.pop();
        }
        (norm, norm_map)
    };

    let (sel_norm, _) = normalize(trimmed_sel, None);
    let (plain_norm, norm_map) = normalize(&plain, Some(&map));
    if !sel_norm.is_empty()
        && let Some(byte_pos) = plain_norm.find(&sel_norm)
    {
        let start_char = plain_norm[..byte_pos].chars().count();
        let end_char = start_char + sel_norm.chars().count();
        if start_char < norm_map.len() && end_char > start_char && end_char <= norm_map.len() {
            let mut src_start = norm_map[start_char].0;
            let mut src_end = norm_map[end_char - 1].1;
            // Expand inline wrappers (`**`, `__`, `~~`, `` ` ``, `*`) when the selection
            // covers a wrapped phrase symmetrically or includes its unmatched partner half.
            for delim in ["**", "__", "~~", "`", "*"] {
                let dlen = delim.len();
                let before_has = src_start >= dlen
                    && full_md.is_char_boundary(src_start - dlen)
                    && &full_md[src_start - dlen..src_start] == delim;
                let after_has = src_end + dlen <= full_md.len()
                    && full_md.is_char_boundary(src_end + dlen)
                    && &full_md[src_end..src_end + dlen] == delim;
                if before_has && after_has {
                    src_start -= dlen;
                    src_end += dlen;
                } else if before_has
                    && full_md
                        .get(src_start..src_end)
                        .is_some_and(|s| s.matches(delim).count() % 2 == 1)
                {
                    src_start -= dlen;
                } else if after_has
                    && full_md
                        .get(src_start..src_end)
                        .is_some_and(|s| s.matches(delim).count() % 2 == 1)
                {
                    src_end += dlen;
                }
            }
            if let Some(slice) = full_md.get(src_start..src_end) {
                return slice.trim().to_string();
            }
        }
    }
    trimmed_sel.to_string()
}

fn render_text_context_menu(
    text_menu: &Entity<TextContextMenuState>,
    locale: Locale,
    copy: &CopyFn,
    on_code_copied: &CodeCopyFn,
    tokens: &ThemeTokens,
    window: &mut Window,
    cx: &mut App,
) -> Option<gpui_kit::AnyElement> {
    let entry = text_menu.read(cx).open.clone()?;
    let menu_focus = window
        .use_keyed_state("timeline-text-menu-focus", cx, |_, cx| cx.focus_handle())
        .read(cx)
        .clone();
    let menu_w = 236.0_f32;
    let vp = window.viewport_size();
    let click_pos = gpui_kit::point(px(entry.position.0), px(entry.position.1));

    let row_hover = tokens.tile_hover;
    let text_primary = tokens.text_primary;
    let text_muted = tokens.text_muted;
    type MenuPressFn = Box<dyn Fn(&mut Window, &mut App)>;
    let menu_row = |id: &'static str,
                    icon: gpui_kit::AnyElement,
                    label: &'static str,
                    shortcut: Option<&'static str>,
                    on_press: MenuPressFn| {
        div()
            .id(id)
            .debug_selector(move || id.to_string())
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .w_full()
            .h(px(30.0))
            .px(px(10.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .hover(move |s| s.bg(row_hover))
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                on_press(window, cx);
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(icon)
                    .child(
                        Label::new(label)
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(text_primary),
                    ),
            )
            .when_some(shortcut, |el, keys| {
                el.child(
                    Label::new(keys)
                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                        .text_color(text_muted),
                )
            })
    };

    let mut card = div()
        .id("timeline-text-context-menu-card")
        .debug_selector(|| "timeline-text-context-menu".into())
        .w(px(menu_w))
        .p(px(5.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .rounded(px(10.0))
        .bg(tokens.surface)
        .border_1()
        .border_color(tokens.border)
        .shadow(tokens.shadow_popover())
        .occlude()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation());

    let copy_key_hint = if cfg!(target_os = "macos") {
        "⌘C"
    } else {
        "Ctrl+C"
    };
    let select_all_hint = if cfg!(target_os = "macos") {
        "⌘A"
    } else {
        "Ctrl+A"
    };

    if let Some(selected) = entry.selected.clone() {
        let plain_sel = strip_markdown_to_plain(&selected);
        let md_sel = extract_selected_markdown(&entry.full_text, &selected);
        {
            let state_ref = text_menu.clone();
            let copy_cb = copy.clone();
            let notify_cb = on_code_copied.clone();
            let key = entry.copy_key.clone();
            card = card.child(menu_row(
                "tcm-copy-selection-plain",
                Icons::copy(13.0, tokens.accent).into_any_element(),
                match locale {
                    Locale::ZhCn => "复制（纯文本）",
                    Locale::ZhTw => "複製（純文字）",
                    _ => "Copy (plain text)",
                },
                Some(copy_key_hint),
                Box::new(move |window, cx| {
                    copy_cb(plain_sel.clone(), cx);
                    notify_cb(format!("{key}-sel"), cx);
                    state_ref.update(cx, |s, _| s.open = None);
                    window.refresh();
                }),
            ));
        }
        {
            let state_ref = text_menu.clone();
            let copy_cb = copy.clone();
            let notify_cb = on_code_copied.clone();
            let key = entry.copy_key.clone();
            card = card.child(menu_row(
                "tcm-copy-selection-md",
                Icons::file(13.0, tokens.accent).into_any_element(),
                match locale {
                    Locale::ZhCn => "复制为 Markdown",
                    Locale::ZhTw => "複製為 Markdown",
                    _ => "Copy as Markdown",
                },
                None,
                Box::new(move |window, cx| {
                    copy_cb(md_sel.clone(), cx);
                    notify_cb(format!("{key}-sel-md"), cx);
                    state_ref.update(cx, |s, _| s.open = None);
                    window.refresh();
                }),
            ));
        }
        card = card.child(
            div()
                .w_full()
                .h(px(1.0))
                .my(px(2.0))
                .bg(tokens.border_subtle),
        );
    }

    {
        let state_ref = text_menu.clone();
        let copy_cb = copy.clone();
        let notify_cb = on_code_copied.clone();
        let full = entry.full_text.clone();
        let key = entry.copy_key.clone();
        card = card.child(menu_row(
            "tcm-copy-all-md",
            Icons::file(13.0, text_muted).into_any_element(),
            match locale {
                Locale::ZhCn => "复制全部（Markdown）",
                Locale::ZhTw => "複製全部（Markdown）",
                _ => "Copy all (Markdown)",
            },
            None,
            Box::new(move |window, cx| {
                copy_cb(full.clone(), cx);
                notify_cb(key.clone(), cx);
                state_ref.update(cx, |s, _| s.open = None);
                window.refresh();
            }),
        ));
    }
    {
        let state_ref = text_menu.clone();
        let copy_cb = copy.clone();
        let notify_cb = on_code_copied.clone();
        let plain_all = strip_markdown_to_plain(&entry.full_text);
        let key = entry.copy_key.clone();
        card = card.child(menu_row(
            "tcm-copy-all-plain",
            Icons::copy(13.0, text_muted).into_any_element(),
            match locale {
                Locale::ZhCn => "复制全部（纯文本）",
                Locale::ZhTw => "複製全部（純文字）",
                _ => "Copy all (plain text)",
            },
            None,
            Box::new(move |window, cx| {
                copy_cb(plain_all.clone(), cx);
                notify_cb(format!("{key}-plain"), cx);
                state_ref.update(cx, |s, _| s.open = None);
                window.refresh();
            }),
        ));
    }

    if let Some(doc_weak) = entry.document.clone()
        && doc_weak.upgrade().is_some()
    {
        let state_ref = text_menu.clone();
        card = card.child(menu_row(
            "tcm-select-all",
            Icons::file(13.0, text_muted).into_any_element(),
            match locale {
                Locale::ZhCn => "全选",
                Locale::ZhTw => "全選",
                _ => "Select all",
            },
            Some(select_all_hint),
            Box::new(move |window, cx| {
                if let Some(doc) = doc_weak.upgrade() {
                    let handle = doc.read(cx).focus_handle().clone();
                    handle.focus(window, cx);
                    doc.update(cx, |state, cx| {
                        state.select_all(cx);
                    });
                }
                state_ref.update(cx, |s, _| s.open = None);
                window.refresh();
            }),
        ));
    }

    let close_l = text_menu.clone();
    let close_r = text_menu.clone();
    let close_esc = text_menu.clone();
    let menu_anim_id = gpui_kit::ElementId::Name(
        format!(
            "text-context-menu-in-{}-{}",
            entry.position.0 as i32, entry.position.1 as i32
        )
        .into(),
    );
    Some(
        gpui_kit::deferred(
            div()
                .id("timeline-text-context-menu-layer")
                .child(
                    gpui_kit::anchored()
                        .position_mode(gpui_kit::AnchoredPositionMode::Window)
                        .position(gpui_kit::point(px(0.0), px(0.0)))
                        .child(
                            div()
                                .id("timeline-text-context-menu-backdrop")
                                .track_focus(&menu_focus)
                                .w(vp.width)
                                .h(vp.height)
                                .occlude()
                                .on_scroll(|_, _, cx| cx.stop_propagation())
                                .on_mouse_down(MouseButton::Middle, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_key_down(move |event, window, cx| {
                                    if event.keystroke.key == "escape" {
                                        close_esc.update(cx, |s, _| s.open = None);
                                        cx.stop_propagation();
                                        window.refresh();
                                    }
                                })
                                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                    close_l.update(cx, |s, _| s.open = None);
                                    cx.stop_propagation();
                                    window.refresh();
                                })
                                .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                                    close_r.update(cx, |s, _| s.open = None);
                                    cx.stop_propagation();
                                    window.refresh();
                                })
                                .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation()),
                        ),
                )
                .child(
                    gpui_kit::anchored()
                        .position_mode(gpui_kit::AnchoredPositionMode::Window)
                        .position(click_pos)
                        .snap_to_window_with_margin(px(8.0))
                        .child(card.with_animation(
                            menu_anim_id,
                            crate::motion::pop_in(),
                            |el, p| el.opacity(crate::motion::settle_opacity(p)),
                        )),
                ),
        )
        .with_priority(4)
        .into_any_element(),
    )
}

const FILE_LINK_SCHEME: &str = "quench-file://";

/// Returns `true` when `rel_path` is a binary archive/installer package that is best
/// revealed in the OS file manager rather than opened in the text preview pane.
pub(crate) fn is_reveal_only_artifact(rel_path: &str) -> bool {
    let lower = rel_path.trim().to_ascii_lowercase();
    [
        ".zip", ".tar", ".gz", ".tgz", ".bz2", ".xz", ".7z", ".rar", ".exe", ".msi", ".dmg",
        ".deb", ".rpm", ".apk", ".iso", ".whl",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

fn is_windows_drive_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\')
}

fn has_plausible_file_extension(basename: &str) -> bool {
    let Some((_, ext)) = basename.rsplit_once('.') else {
        return false;
    };
    !ext.is_empty()
        && ext.len() <= 10
        && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        && ext.bytes().any(|b| b.is_ascii_alphabetic())
}

fn looks_like_explicit_file_path(normalized: &str, stripped_workspace_prefix: bool) -> bool {
    if normalized.is_empty() || normalized.ends_with('/') {
        return false;
    }
    if normalized
        .chars()
        .any(|c| c.is_control() || matches!(c, '*' | '?' | '<' | '>' | '|' | '"'))
    {
        return false;
    }
    // Reject traversal segments (`..`) and URL-like prefixes (`scheme://`).
    if normalized.contains("://")
        || normalized
            .split('/')
            .any(|seg| seg == ".." || seg.trim().is_empty())
    {
        return false;
    }
    // Reject single leading `/` (web/API routes like `/api/ping`, `/jobs`, `/dashboard/*`)
    // and absolute paths outside the workspace (the sandbox refuses opening them).
    if normalized.starts_with('/') || is_windows_drive_path(normalized) {
        return false;
    }
    if !stripped_workspace_prefix && !normalized.contains('/') {
        return false;
    }
    let Some(basename) = normalized.rsplit('/').next().filter(|b| !b.is_empty()) else {
        return false;
    };
    // Avoid linkifying shell commands like `node --check foo.js` or compound expressions.
    if normalized.contains(" --") || normalized.contains("&&") {
        return false;
    }
    has_plausible_file_extension(basename)
}
/// Returns `true` when `rel_path` is a browser-previewable HTML/SVG artifact.
pub(crate) fn is_browser_previewable_artifact(rel_path: &str) -> bool {
    let lower = rel_path.trim().to_ascii_lowercase();
    lower.ends_with(".html") || lower.ends_with(".htm") || lower.ends_with(".svg")
}

fn percent_encode_file_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        let safe = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/');
        if safe {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

fn percent_decode_file_path(encoded: &str) -> String {
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn encode_file_link_url(rel_path: &str, line: Option<u32>) -> String {
    let mut url = format!("{FILE_LINK_SCHEME}{}", percent_encode_file_path(rel_path));
    if let Some(line) = line {
        use std::fmt::Write as _;
        let _ = write!(url, "#L{line}");
    }
    url
}

fn decode_file_link_url(url: &str) -> Option<(String, Option<u32>)> {
    let rest = url.strip_prefix(FILE_LINK_SCHEME)?;
    let (encoded_path, line) = match rest.rsplit_once("#L") {
        Some((path, num)) => match num.parse::<u32>() {
            Ok(line) if line > 0 => (path, Some(line)),
            _ => (rest, None),
        },
        None => (rest, None),
    };
    let rel_path = percent_decode_file_path(encoded_path);
    if rel_path.trim().is_empty() {
        return None;
    }
    Some((rel_path, line))
}

fn normalize_slashes(raw: &str) -> String {
    raw.trim()
        .trim_start_matches(r"\\?\")
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string()
}

fn split_path_and_line(raw: &str) -> (&str, Option<u32>) {
    let s = raw.trim();
    if let Some((base, anchor)) = s.rsplit_once("#L") {
        let digits = anchor.split('-').next().unwrap_or(anchor);
        if let Ok(line) = digits.parse::<u32>()
            && line > 0
        {
            return (base, Some(line));
        }
    }
    // Match `path:line` or `path:line:col` while preserving Windows drive letters (`C:/...`).
    if let Some((prefix, last)) = s.rsplit_once(':')
        && prefix.len() > 1
        && let Ok(last_num) = last.parse::<u32>()
        && last_num > 0
    {
        if let Some((base, mid)) = prefix.rsplit_once(':')
            && base.len() > 1
            && let Ok(line_num) = mid.parse::<u32>()
            && line_num > 0
        {
            return (base, Some(line_num));
        }
        return (prefix, Some(last_num));
    }
    (s, None)
}

struct ArtifactIndexCache {
    workspace_root: std::path::PathBuf,
    tree_files: Arc<[String]>,
    touched_len: usize,
    touched_hash: u64,
    index: Arc<ArtifactLinkIndex>,
}

fn touched_files_fingerprint(touched: &[crate::state::TouchedFile]) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    touched.len().hash(&mut hasher);
    for entry in touched {
        entry.path.hash(&mut hasher);
    }
    hasher.finish()
}

#[derive(Default)]
struct ArtifactLinkIndex {
    workspace_prefix_lower: String,
    exact: HashMap<String, String>,
    basenames: HashMap<String, Option<String>>,
    fingerprint: u64,
}

impl ArtifactLinkIndex {
    fn build_from_touched(
        workspace_root: &Path,
        touched_files: &[crate::state::TouchedFile],
        tree_files: &[String],
    ) -> Self {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let mut index = Self::default();
        let ws = normalize_slashes(&workspace_root.to_string_lossy())
            .trim_end_matches('/')
            .to_string();
        if !ws.is_empty() {
            index.workspace_prefix_lower = format!("{}/", ws.to_ascii_lowercase());
        }

        let mut hasher = DefaultHasher::new();
        index.workspace_prefix_lower.hash(&mut hasher);

        let mut register = |raw: &str, preferred: bool| {
            let norm = normalize_slashes(raw);
            if norm.is_empty() || norm.ends_with('/') {
                return;
            }
            let key = norm.to_ascii_lowercase();
            key.hash(&mut hasher);
            index.exact.entry(key).or_insert_with(|| norm.clone());
            if let Some(base) = norm.rsplit('/').next().filter(|b| !b.is_empty()) {
                let base_key = base.to_ascii_lowercase();
                if preferred {
                    index.basenames.insert(base_key, Some(norm));
                } else {
                    match index.basenames.get(&base_key) {
                        None => {
                            index.basenames.insert(base_key, Some(norm));
                        }
                        Some(Some(existing)) if existing.eq_ignore_ascii_case(&norm) => {}
                        Some(_) => {
                            index.basenames.insert(base_key, None);
                        }
                    }
                }
            }
        };

        for path in tree_files {
            register(path, false);
        }
        for entry in touched_files {
            register(&entry.path, true);
        }
        index.fingerprint = hasher.finish();
        index
    }

    #[cfg(test)]
    fn build(workspace_root: &Path, touched_files: &[String], tree_files: &[String]) -> Self {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let mut index = Self::default();
        let ws = normalize_slashes(&workspace_root.to_string_lossy())
            .trim_end_matches('/')
            .to_string();
        if !ws.is_empty() {
            index.workspace_prefix_lower = format!("{}/", ws.to_ascii_lowercase());
        }

        let mut hasher = DefaultHasher::new();
        index.workspace_prefix_lower.hash(&mut hasher);

        let mut register = |raw: &str, preferred: bool| {
            let norm = normalize_slashes(raw);
            if norm.is_empty() || norm.ends_with('/') {
                return;
            }
            let key = norm.to_ascii_lowercase();
            key.hash(&mut hasher);
            index.exact.entry(key).or_insert_with(|| norm.clone());
            if let Some(base) = norm.rsplit('/').next().filter(|b| !b.is_empty()) {
                let base_key = base.to_ascii_lowercase();
                if preferred {
                    index.basenames.insert(base_key, Some(norm));
                } else {
                    match index.basenames.get(&base_key) {
                        None => {
                            index.basenames.insert(base_key, Some(norm));
                        }
                        Some(Some(existing)) if existing.eq_ignore_ascii_case(&norm) => {}
                        Some(_) => {
                            index.basenames.insert(base_key, None);
                        }
                    }
                }
            }
        };

        for path in tree_files {
            register(path, false);
        }
        for path in touched_files {
            register(path, true);
        }
        index.fingerprint = hasher.finish();
        index
    }

    fn resolve_candidate(&self, raw: &str) -> Option<(String, Option<u32>)> {
        let trimmed = raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`'));
        if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
            return None;
        }
        let lower_prefix = trimmed.to_ascii_lowercase();
        let candidate = if let Some(rest) = trimmed
            .strip_prefix("file:///")
            .or_else(|| trimmed.strip_prefix("FILE:///"))
        {
            percent_decode_file_path(rest)
        } else if lower_prefix.starts_with("http://")
            || lower_prefix.starts_with("https://")
            || lower_prefix.starts_with("mailto:")
            || lower_prefix.starts_with("data:")
            || lower_prefix.starts_with("javascript:")
            || lower_prefix.starts_with(FILE_LINK_SCHEME)
        {
            return None;
        } else {
            trimmed.to_string()
        };

        let (path_part, line) = split_path_and_line(&candidate);
        let mut normalized = normalize_slashes(path_part);
        if normalized.is_empty() {
            return None;
        }
        let mut lower = normalized.to_ascii_lowercase();
        let stripped_workspace_prefix = !self.workspace_prefix_lower.is_empty()
            && lower.starts_with(&self.workspace_prefix_lower);
        if stripped_workspace_prefix {
            normalized = normalized[self.workspace_prefix_lower.len()..].to_string();
            lower = normalized.to_ascii_lowercase();
        }

        if let Some(found) = self.exact.get(&lower) {
            return Some((found.clone(), line));
        }
        if !lower.contains('/')
            && let Some(Some(found)) = self.basenames.get(&lower)
        {
            return Some((found.clone(), line));
        }
        // Fallback for valid explicit paths that were not in the bounded/gitignored
        // workspace tree cache (e.g. `.run/*.zip`, `deploy/serve_frontend.py`, or
        // files generated by `run_command` such as `D:\...\job_analysis_deploy.zip`).
        if looks_like_explicit_file_path(&normalized, stripped_workspace_prefix) {
            return Some((normalized, line));
        }
        None
    }
}

/// Rewrites inline code spans that match known workspace artifacts or files (such as
/// `` `pelican-bike.html` `` or `` `src/app.rs:42` ``) into interactive `quench-file://`
/// Markdown links while leaving fenced code blocks and ordinary code tokens untouched.
fn linkify_artifact_markdown<'a>(
    markdown: &'a str,
    index: &ArtifactLinkIndex,
) -> std::borrow::Cow<'a, str> {
    if !markdown.contains('`') {
        return std::borrow::Cow::Borrowed(markdown);
    }

    let mut out = String::new();
    let mut changed = false;
    let mut in_fence: Option<(char, usize)> = None;

    for segment in markdown.split_inclusive('\n') {
        let trimmed = segment.trim_start();
        let fence_marker = if let Some(first) = trimmed.chars().next()
            && (first == '`' || first == '~')
        {
            let count = trimmed.chars().take_while(|&c| c == first).count();
            (count >= 3).then_some((first, count))
        } else {
            None
        };

        if let Some((ch, count)) = fence_marker {
            match in_fence {
                None => in_fence = Some((ch, count)),
                Some((open_ch, open_count))
                    if open_ch == ch
                        && count >= open_count
                        && trimmed[count..].trim().is_empty() =>
                {
                    in_fence = None;
                }
                _ => {}
            }
            if changed {
                out.push_str(segment);
            }
            continue;
        }

        if in_fence.is_some() || (!segment.contains('`') && !segment.contains("://")) {
            if changed {
                out.push_str(segment);
            }
            continue;
        }

        let after_code = if segment.contains('`') {
            linkify_line_inline_code(segment, index)
        } else {
            std::borrow::Cow::Borrowed(segment)
        };
        let rewritten = if after_code.contains("://") {
            match linkify_line_bare_urls(&after_code) {
                std::borrow::Cow::Owned(s) => std::borrow::Cow::Owned(s),
                std::borrow::Cow::Borrowed(_) => after_code,
            }
        } else {
            after_code
        };
        if let std::borrow::Cow::Owned(line_owned) = rewritten {
            if !changed {
                let prefix_len = segment.as_ptr() as usize - markdown.as_ptr() as usize;
                out.reserve(markdown.len() + 64);
                out.push_str(&markdown[..prefix_len]);
                changed = true;
            }
            out.push_str(&line_owned);
        } else if changed {
            out.push_str(segment);
        }
    }

    if changed {
        std::borrow::Cow::Owned(out)
    } else {
        std::borrow::Cow::Borrowed(markdown)
    }
}

fn linkify_line_bare_urls(line: &str) -> std::borrow::Cow<'_, str> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut last_copied = 0usize;
    let mut out: Option<String> = None;
    let mut in_backticks: Option<usize> = None;

    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run_start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let ticks = i - run_start;
            match in_backticks {
                None => in_backticks = Some(ticks),
                Some(open) if open == ticks => in_backticks = None,
                Some(_) => {}
            }
            continue;
        }
        if in_backticks.is_some() {
            i += 1;
            continue;
        }
        let rest = &line[i..];
        let scheme_len = if rest.starts_with("https://") {
            8
        } else if rest.starts_with("http://") {
            7
        } else {
            let Some(ch) = rest.chars().next() else {
                break;
            };
            i += ch.len_utf8();
            continue;
        };
        // Skip URLs already inside Markdown link targets `](url)`, autolinks `<url>`,
        // or HTML attributes `="url"`.
        let prev = line[..i].chars().next_back();
        if matches!(prev, Some('(' | '<' | '"' | '\'')) {
            i += scheme_len;
            continue;
        }
        // Skip URLs that appear right inside `[label](...)` link text.
        if line[..i].rfind('[').is_some_and(|open| {
            let between = &line[open + 1..i];
            !between.contains(']')
        }) {
            i += scheme_len;
            continue;
        }
        let end_rel = rest
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '<' | '"' | '\'' | '`' | '，' | '。' | '；' | '）')
            })
            .unwrap_or(rest.len());
        let mut raw_url = &rest[..end_rel];
        while let Some(last) = raw_url.chars().next_back() {
            let strip = matches!(
                last,
                '.' | ','
                    | ';'
                    | ':'
                    | '!'
                    | '?'
                    | '。'
                    | '，'
                    | '；'
                    | '：'
                    | '！'
                    | '？'
                    | '》'
                    | '」'
                    | '】'
                    | '>'
            ) || (last == ')'
                && raw_url.matches('(').count() < raw_url.matches(')').count())
                || (last == ']' && raw_url.matches('[').count() < raw_url.matches(']').count());
            if strip {
                raw_url = &raw_url[..raw_url.len() - last.len_utf8()];
            } else {
                break;
            }
        }
        if let Some(valid) = quench_core::browser::explicit_web_link(raw_url) {
            let buf = out.get_or_insert_with(|| String::with_capacity(line.len() + 32));
            buf.push_str(&line[last_copied..i]);
            buf.push('[');
            buf.push_str(raw_url);
            buf.push_str("](");
            buf.push_str(&valid);
            buf.push(')');
            i += raw_url.len();
            last_copied = i;
        } else {
            i += scheme_len;
        }
    }

    match out {
        Some(mut buf) => {
            buf.push_str(&line[last_copied..]);
            std::borrow::Cow::Owned(buf)
        }
        None => std::borrow::Cow::Borrowed(line),
    }
}

fn linkify_line_inline_code<'a>(
    line: &'a str,
    index: &ArtifactLinkIndex,
) -> std::borrow::Cow<'a, str> {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut last_copied = 0;
    let mut out: Option<String> = None;

    while i < bytes.len() {
        if bytes[i] != b'`' {
            i += 1;
            continue;
        }
        let open_start = i;
        while i < bytes.len() && bytes[i] == b'`' {
            i += 1;
        }
        let ticks = i - open_start;
        // Find matching closing backtick run of exact same length.
        let mut search = i;
        let mut close_start = None;
        while search < bytes.len() {
            if bytes[search] == b'`' {
                let run_start = search;
                while search < bytes.len() && bytes[search] == b'`' {
                    search += 1;
                }
                if search - run_start == ticks {
                    close_start = Some(run_start);
                    break;
                }
            } else {
                search += 1;
            }
        }
        let Some(close_pos) = close_start else {
            break;
        };
        let span_end = close_pos + ticks;
        let inner = &line[i..close_pos];

        // Skip spans already wrapped inside a markdown link (`[`...`](...)`).
        let already_in_link =
            line[..open_start].ends_with('[') && line[span_end..].starts_with("](");
        if ticks == 1
            && !already_in_link
            && let Some((rel_path, line_no)) = index.resolve_candidate(inner)
        {
            let buf = out.get_or_insert_with(|| String::with_capacity(line.len() + 48));
            buf.push_str(&line[last_copied..open_start]);
            buf.push('[');
            buf.push_str(&line[open_start..span_end]);
            buf.push_str("](");
            buf.push_str(&encode_file_link_url(&rel_path, line_no));
            buf.push(')');
            last_copied = span_end;
        }
        i = span_end;
    }

    match out {
        Some(mut buf) => {
            buf.push_str(&line[last_copied..]);
            std::borrow::Cow::Owned(buf)
        }
        None => std::borrow::Cow::Borrowed(line),
    }
}
type CodePreviewFn = Arc<dyn Fn(String, String, &mut Window, &mut App) + Send + Sync>;
type InspectSubagentFn = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;
type FailureFn = std::rc::Rc<dyn Fn(crate::state::ItemId, FailureAction, &mut Window, &mut App)>;

/// User action on a turn-owned error card.
#[derive(Clone, Copy)]
pub enum FailureAction {
    /// Toggle the raw details.
    Toggle,
    /// Hide this card without deleting any message or record.
    Dismiss,
    /// Rewind this failed turn in-place and re-send its original prompt & images.
    Retry,
    /// Send a new prompt; never replays the original tool call.
    Continue,
    /// Open Settings directly on the per-turn tool step limit control.
    OpenStepSettings,
}

// Keep recently read rich documents warm through a direction reversal. This
// cache is bounded independently of history length. Streaming rows retain
// the native incremental parser; large bodies never pin the whole cache.
const RICH_CACHE_ROWS: usize = 96;
const RICH_CACHE_BYTES: usize = 2 * 1024 * 1024;
const RICH_CACHE_MAX_SOURCE: usize = 128 * 1024;

#[derive(Default)]
struct RichCache {
    scope: u64,
    cost: usize,
    entries: VecDeque<CachedDocument>,
}

// Use the native Markdown glyph tracker (it fades rendered leaves, not source bytes)
// and request frames at the display cadence, independent of its backup 33ms timer.
// Tuned to a 360ms/8ms wave (46-unit stagger budget, up from 29) so even when
// `gpui-base`'s background Markdown parser coalesces several VSync pushes, English
// words and CJK characters still cascade smoothly left to right instead of flashing.
const GLYPH_FADE: std::time::Duration = std::time::Duration::from_millis(360);
const GLYPH_STAGGER: std::time::Duration = std::time::Duration::from_millis(8);
// Exceeds `GLYPH_FADE * 2` so the tail word of the widest staggered burst always finishes.
const GLYPH_FRAME_WINDOW: std::time::Duration = std::time::Duration::from_millis(780);

fn reply_text_motion(active: bool, reduced: bool) -> gpui_kit::component::text::TextViewMotion {
    let motion = gpui_kit::component::text::TextViewMotion::default();
    if active && !reduced {
        motion
            .with_stream_fade(GLYPH_FADE)
            .with_stream_fade_stagger(GLYPH_STAGGER)
            .with_stream_fade_easing(gpui_kit::base::Easing::CubicBezier {
                x1: 0.22,
                y1: 1.0,
                x2: 0.36,
                y2: 1.0,
            })
    } else {
        motion
    }
}

const GLYPH_NOTIFY_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(24);
const STREAM_PARSE_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(24);
const STREAM_PARSE_HEAVY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(48);
const LIVE_PROGRESS_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(33);
const LIVE_PROGRESS_HEAVY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(64);
const STREAM_HEAVY_BYTES: usize = 8 * 1024;

fn has_unclosed_code_fence(text: &str) -> bool {
    let mut open: Option<(u8, usize)> = None;
    for line in text.lines() {
        let trimmed = line.trim_start().as_bytes();
        let Some(&first) = trimmed.first() else {
            continue;
        };
        if first != b'`' && first != b'~' {
            continue;
        }
        let count = trimmed.iter().take_while(|&&b| b == first).count();
        if count < 3 {
            continue;
        }
        match open {
            None => open = Some((first, count)),
            Some((open_ch, open_count))
                if open_ch == first
                    && count >= open_count
                    && trimmed[count..].iter().all(u8::is_ascii_whitespace) =>
            {
                open = None;
            }
            _ => {}
        }
    }
    open.is_some()
}

fn stream_parse_min_interval(text: &str, active: bool) -> std::time::Duration {
    if !active || text.len() <= 256 {
        return std::time::Duration::ZERO;
    }
    if text.len() > STREAM_HEAVY_BYTES || has_unclosed_code_fence(text) {
        STREAM_PARSE_HEAVY_INTERVAL
    } else {
        STREAM_PARSE_MIN_INTERVAL
    }
}

fn live_progress_min_interval(text: &str, active: bool) -> std::time::Duration {
    if !active || text.len() <= 256 {
        return std::time::Duration::ZERO;
    }
    if text.len() > STREAM_HEAVY_BYTES || has_unclosed_code_fence(text) {
        LIVE_PROGRESS_HEAVY_INTERVAL
    } else {
        LIVE_PROGRESS_MIN_INTERVAL
    }
}

#[derive(Default)]
struct GlyphFramePulse {
    fingerprint: Cell<Option<u64>>,
    until: Cell<Option<std::time::Instant>>,
    last_notify: Cell<Option<std::time::Instant>>,
    scheduled: Cell<bool>,
}

impl GlyphFramePulse {
    fn observe(&self, fingerprint: u64, active: bool, reduce: bool, now: std::time::Instant) {
        let changed = self.fingerprint.replace(Some(fingerprint)) != Some(fingerprint);
        if !active || reduce {
            self.until.set(None);
        } else if changed {
            self.until.set(Some(now + GLYPH_FRAME_WINDOW));
        }
    }

    fn moving(&self, now: std::time::Instant) -> bool {
        self.until.get().is_some_and(|until| now < until)
    }
}

/// Display-side VSync pacer that turns bursty provider/coalesced SSE deltas into a smooth,
/// strictly sequential left-to-right stream.
///
/// `gpui-base`'s `stream_fade` drops per-word/CJK staggering to `Duration::ZERO` whenever a
/// single update exceeds `stream_fade / stagger` (~29 units), which caused large bursts from
/// fast models to flash onto the screen all at once. By feeding at most `MAX_STEP_CHARS`
/// Unicode characters per display frame (with smooth adaptive catch-up), every line reveals
/// cleanly left to right while `state.items` always keeps the complete, un-delayed text.
#[derive(Default)]
struct StreamRevealPacer {
    shown_len: usize,
    carry: f32,
    last_tick: Option<std::time::Instant>,
    line_pause_until: Option<std::time::Instant>,
    seen_active: bool,
}

impl StreamRevealPacer {
    const INITIAL_SLICE_CHARS: usize = 3;
    // Keep every pushed slice tiny so even multiple coalesced background Markdown parses
    // remain strictly inside `gpui-base`'s 46-unit stagger budget (360ms / 8ms) and never
    // pop multiple lines onto screen at once.
    const MAX_STEP_CHARS: usize = 3;
    // Brief breath after finishing a line before revealing the next line from the left edge.
    const LINE_BREAK_PAUSE: std::time::Duration = std::time::Duration::from_millis(55);

    fn advance<'a>(
        &mut self,
        full_text: &'a str,
        active: bool,
        reduce_motion: bool,
        now: std::time::Instant,
    ) -> (&'a str, bool) {
        if reduce_motion || full_text.is_empty() {
            self.shown_len = full_text.len();
            self.carry = 0.0;
            self.last_tick = Some(now);
            self.line_pause_until = None;
            self.seen_active = active;
            return (full_text, false);
        }

        // If a fast model finishes (`active` flips `true -> false`) while text is still
        // draining, keep gliding line-by-line to completion instead of dumping the remaining
        // lines onto the screen in a single frame. Historical loads (`!seen_active`) always
        // paint immediately.
        let draining_after_seal =
            !active && self.seen_active && self.shown_len > 0 && self.shown_len < full_text.len();
        if !active && !draining_after_seal {
            self.shown_len = full_text.len();
            self.carry = 0.0;
            self.last_tick = Some(now);
            self.line_pause_until = None;
            self.seen_active = false;
            return (full_text, false);
        }

        // First mount of a large already-streaming block (e.g. switching back to a long
        // in-progress reply): don't replay thousands of characters from zero.
        if !self.seen_active {
            self.seen_active = true;
            if full_text.len() > 2048 {
                self.shown_len = full_text.len();
                self.carry = 0.0;
                self.last_tick = Some(now);
                self.line_pause_until = None;
                return (full_text, false);
            }
        }

        // Guard against text shortening or non-char-boundary offsets.
        if self.shown_len > full_text.len() {
            self.shown_len = full_text.len();
        }
        while self.shown_len > 0 && !full_text.is_char_boundary(self.shown_len) {
            self.shown_len -= 1;
        }

        if self.shown_len >= full_text.len() {
            self.carry = 0.0;
            self.last_tick = Some(now);
            self.line_pause_until = None;
            if !active {
                self.seen_active = false;
            }
            return (full_text, false);
        }

        let remaining = &full_text[self.shown_len..];
        let backlog_chars = remaining.chars().count();

        // Hold briefly after a completed line break so lines read strictly top-to-bottom,
        // left-to-right (bypassed on extreme backlog so streaming never falls far behind).
        if backlog_chars <= 600
            && let Some(pause_until) = self.line_pause_until
        {
            if now < pause_until {
                self.last_tick = Some(now);
                return (&full_text[..self.shown_len], true);
            }
            self.line_pause_until = None;
        }

        let step_chars = if self.shown_len == 0 {
            self.carry = 0.0;
            Self::INITIAL_SLICE_CHARS
        } else {
            let dt = self
                .last_tick
                .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
                .unwrap_or(0.0);
            // Same-timestamp redraw (e.g. hover/focus): keep current cursor stable.
            if self.last_tick.is_some() && dt <= 0.0005 {
                let slice = &full_text[..self.shown_len];
                return (slice, self.shown_len < full_text.len());
            }
            // Deliberate reading pace (~75 chars/s for live tokens, smoothly accelerating up
            // to ~210 chars/s for larger bursts) so text reveals cleanly row by row instead of
            // dumping multiple lines at once. Accumulate fractional chars so 60/120/144/240Hz
            // all advance at identical wall-clock speed while repainting every native VSync frame.
            let rate_per_sec = 75.0 + (backlog_chars as f32 * 0.65).min(135.0);
            self.carry += rate_per_sec * dt.min(0.05);
            let whole = (self.carry.floor() as usize).min(Self::MAX_STEP_CHARS);
            self.carry -= whole as f32;
            whole
        };

        if step_chars > 0 {
            let mut next_end = remaining
                .char_indices()
                .nth(step_chars)
                .map_or(full_text.len(), |(idx, _)| self.shown_len + idx);
            // Finish the current line cleanly at `\n` before starting the next line.
            let slice = &full_text[self.shown_len..next_end];
            if let Some(nl_rel) = slice.find('\n') {
                next_end = self.shown_len + nl_rel + 1;
                // Only pause once after finishing a non-empty line (skip blank-line runs).
                let ended_blank = nl_rel == 0
                    && (self.shown_len == 0 || full_text.as_bytes()[self.shown_len - 1] == b'\n');
                if !ended_blank && backlog_chars <= 600 && next_end < full_text.len() {
                    self.line_pause_until = Some(now + Self::LINE_BREAK_PAUSE);
                }
            }
            self.shown_len = next_end;
        }
        self.last_tick = Some(now);
        let catching_up = self.shown_len < full_text.len();
        if !catching_up {
            self.carry = 0.0;
            self.line_pause_until = None;
            if !active {
                self.seen_active = false;
            }
        }
        (&full_text[..self.shown_len], catching_up)
    }
}

/// Smooth, refresh-rate-independent vertical height glide for live streaming replies so new
/// lines, word wraps, bullet items, and code blocks expand fluidly instead of snapping by a
/// full line height (24–120px) in a single frame.
#[derive(Default)]
struct StreamHeightGlideCell {
    displayed_h: Cell<f32>,
    target_h: Cell<f32>,
    last_tick: Cell<Option<std::time::Instant>>,
}

fn wrap_stream_height_glide(
    scope: u64,
    id: crate::state::ItemId,
    active: bool,
    content: gpui_kit::AnyElement,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyElement {
    let reduce = cx.reduce_motion();
    if !active || reduce {
        return content;
    }
    let cell = window
        .use_keyed_state(
            SharedString::from(format!("stream-height-glide-{scope}-{id}")),
            cx,
            |_, _| Rc::new(StreamHeightGlideCell::default()),
        )
        .read(cx)
        .clone();
    let now = cx.background_executor().now();
    let target = cell.target_h.get();
    let mut displayed = cell.displayed_h.get();
    let mut gliding = false;
    if target > 0.5 {
        if displayed <= 0.5 || target < displayed {
            displayed = target;
        } else if target - displayed > 0.5 {
            let dt = cell
                .last_tick
                .get()
                .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
                .unwrap_or(0.016)
                .clamp(0.001, 0.05);
            // Exponential ease-out (65ms time constant): identical smoothness across 60–360Hz+.
            let alpha = 1.0 - (-dt / 0.065).exp();
            displayed = (displayed + (target - displayed) * alpha).min(target);
            if target - displayed <= 0.5 {
                displayed = target;
            } else {
                gliding = true;
            }
        }
    }
    cell.displayed_h.set(displayed);
    cell.last_tick.set(Some(now));
    if gliding {
        window.request_animation_frame();
    }
    let target_cell = cell.target_h.clone();
    let displayed_cell = cell.displayed_h.clone();
    let clip_h = (gliding && displayed > 0.5).then_some(px(displayed));
    div()
        .relative()
        .w_full()
        .flex()
        .flex_col()
        .when_some(clip_h, |el, h| el.max_h(h).overflow_hidden())
        .child(
            div().relative().w_full().flex_none().child(content).child(
                gpui_kit::canvas(
                    move |bounds, _, _| {
                        let h = f32::from(bounds.size.height);
                        if h > 0.0 {
                            target_cell.set(h);
                            if displayed_cell.get() <= 0.5 {
                                displayed_cell.set(h);
                            }
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            ),
        )
        .into_any_element()
}

/// Bounded, per-document frame requests. Only new live text renews the lease.
/// The native parser keeps stable blocks/selection; no truncated Markdown or
/// per-timer text replacement is introduced.
fn paint_stream_glyphs(
    document: &Entity<TextViewState>,
    source: &str,
    active: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let pulse = window
        .use_keyed_state(
            SharedString::from(format!("glyph-playback-{:?}", document.entity_id())),
            cx,
            |_, _| Rc::new(GlyphFramePulse::default()),
        )
        .read(cx)
        .clone();
    let now = cx.background_executor().now();
    pulse.observe(
        fast_text_fingerprint(source),
        active,
        cx.reduce_motion(),
        now,
    );
    if pulse.moving(now) && !pulse.scheduled.replace(true) {
        next_glyph_frame(document.downgrade(), pulse, window);
    }
}

fn next_glyph_frame(
    document: gpui_kit::WeakEntity<TextViewState>,
    pulse: Rc<GlyphFramePulse>,
    window: &mut Window,
) {
    // on_next_frame itself schedules the platform frame. request_animation_frame
    // is only valid from a rendering view, not from this callback.
    window.on_next_frame(move |window, cx| {
        let now = cx.background_executor().now();
        if cx.reduce_motion() || !pulse.moving(now) {
            pulse.scheduled.set(false);
            pulse.last_notify.set(Some(now));
            // Paint the fully settled text on the boundary.
            let _ = document.update(cx, |_, cx| cx.notify());
            return;
        }
        let due = pulse
            .last_notify
            .get()
            .is_none_or(|prev| now.saturating_duration_since(prev) >= GLYPH_NOTIFY_MIN_INTERVAL);
        if due {
            pulse.last_notify.set(Some(now));
            if document.update(cx, |_, cx| cx.notify()).is_err() {
                pulse.scheduled.set(false);
                return;
            }
        }
        if document.upgrade().is_some() {
            next_glyph_frame(document, pulse, window);
        } else {
            pulse.scheduled.set(false);
        }
    });
}

fn fast_text_fingerprint(text: &str) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let bytes = text.as_bytes();
    let mut hasher = DefaultHasher::new();
    bytes.len().hash(&mut hasher);
    if bytes.len() <= 512 {
        bytes.hash(&mut hasher);
    } else {
        bytes[..256].hash(&mut hasher);
        bytes[bytes.len() - 256..].hash(&mut hasher);
    }
    hasher.finish()
}

struct CachedDocument {
    row: std::sync::Weak<TimelineItem>,
    id: crate::state::ItemId,
    artifact_hash: u64,
    shown_len: usize,
    active: bool,
    source_cost: usize,
    last_parse_push: Option<std::time::Instant>,
    state: Entity<TextViewState>,
}

impl CachedDocument {
    fn budget_cost(&self) -> usize {
        if self.source_cost > RICH_CACHE_MAX_SOURCE {
            0
        } else {
            self.source_cost
        }
    }
}

impl RichCache {
    #[allow(clippy::too_many_arguments)]
    fn document(
        &mut self,
        scope: u64,
        id: crate::state::ItemId,
        row: &Arc<TimelineItem>,
        text: &str,
        revealing: bool,
        artifacts: &ArtifactLinkIndex,
        cx: &mut App,
    ) -> Entity<TextViewState> {
        if self.scope != scope {
            *self = Self {
                scope,
                ..Self::default()
            };
        }
        let previous = self
            .entries
            .iter()
            .position(|e| e.id == id)
            .and_then(|pos| self.entries.remove(pos));
        let active = revealing
            || matches!(
                row.as_ref(),
                TimelineItem::AssistantMessage {
                    streaming: true,
                    ..
                }
            );
        if let Some(ref entry) = previous
            && entry.row.as_ptr() == Arc::as_ptr(row)
            && entry.artifact_hash == artifacts.fingerprint
            && entry.shown_len == text.len()
            && entry.active == active
        {
            let state = entry.state.clone();
            self.entries
                .push_back(previous.expect("entry just matched"));
            return state;
        }

        let now = cx.background_executor().now();
        let min_interval = stream_parse_min_interval(text, active);
        let throttled = previous.as_ref().is_some_and(|entry| {
            active
                && entry.active
                && entry.artifact_hash == artifacts.fingerprint
                && entry
                    .last_parse_push
                    .is_some_and(|prev| now.saturating_duration_since(prev) < min_interval)
        });
        if throttled {
            let entry = previous.expect("entry just matched");
            let state = entry.state.clone();
            self.entries.push_back(entry);
            return state;
        }

        // Skip retroactive artifact linkification while actively streaming: rewriting an
        // earlier filename mid-sentence breaks `strip_prefix()` inside `gpui-base`, which
        // calls `note_replace()` and flashes the entire reply opaque all at once.
        let prepared = if active {
            std::borrow::Cow::Borrowed(text)
        } else {
            linkify_artifact_markdown(text, artifacts)
        };
        let motion = reply_text_motion(active, cx.reduce_motion());
        let state = if let Some(entry) = previous {
            self.cost -= entry.budget_cost();
            // set_text appends growing Markdown to the existing parser, preserving its
            // painted blocks, selection and focus. Sealing a row is a no-op on equal text.
            entry.state.update(cx, |state, cx| {
                state.set_motion(motion);
                state.set_text(prepared.as_ref(), cx);
                cx.notify();
            });
            entry.state
        } else {
            cx.new(|cx| {
                // A small first streamed chunk should fade as well. Never replay a
                // large historical answer when a virtualized row returns onscreen.
                if active && prepared.len() <= 2048 && !motion.stream_fade().is_zero() {
                    let mut view = TextViewState::markdown("", cx).motion(motion);
                    view.push_str(prepared.as_ref(), cx);
                    view
                } else {
                    TextViewState::markdown(prepared.as_ref(), cx).motion(motion)
                }
            })
        };
        // Keep at most two oversized documents (e.g. adjacent long user/assistant
        // messages). They don't evict every normal row when the viewport repaints.
        let source_cost = prepared.len().saturating_add(256);
        let large = source_cost > RICH_CACHE_MAX_SOURCE;
        let budget_cost = if large { 0 } else { source_cost };
        if large
            && self
                .entries
                .iter()
                .filter(|entry| entry.source_cost > RICH_CACHE_MAX_SOURCE)
                .count()
                >= 2
            && let Some(old) = self
                .entries
                .iter()
                .position(|entry| entry.source_cost > RICH_CACHE_MAX_SOURCE)
        {
            self.entries.remove(old);
        }
        while self.entries.len() >= RICH_CACHE_ROWS || self.cost + budget_cost > RICH_CACHE_BYTES {
            let Some(old) = self.entries.pop_front() else {
                break;
            };
            self.cost -= old.budget_cost();
        }
        self.cost += budget_cost;
        self.entries.push_back(CachedDocument {
            row: Arc::downgrade(row),
            id,
            artifact_hash: artifacts.fingerprint,
            shown_len: text.len(),
            active,
            source_cost,
            last_parse_push: Some(now),
            state: state.clone(),
        });
        state
    }
}

struct TimelineRenderCtx<'a> {
    locale: Locale,
    model_name: &'a str,
    font_scale: FontScale,
    typography: AppearanceTypography,
    reply_font_family: Option<&'a str>,
    code_font_family: Option<&'a str>,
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
    on_failure: &'a FailureFn,
    failure_controls: FailureControls,
    retry: Option<&'a crate::state::RetryNotice>,
    presentations: &'a HashMap<quench_core::TurnId, TurnPresentation>,
    copied_code_key: Option<&'a str>,
    snapshot: &'a TimelineItems,
    scroller: &'a Entity<MessageScrollerState>,
    rich_cache: &'a RefCell<RichCache>,
    rich_style: &'a gpui_kit::component::text::TextViewStyle,
    context_readout: Option<(u32, bool)>,
    disclosures: &'a HashMap<ProcessDisclosure, bool>,
    motion_scope: u64,
    fresh_sent_item_id: Option<crate::state::ItemId>,
    fresh_sealed_item_id: Option<crate::state::ItemId>,
    fresh_items: &'a [crate::state::ItemId],
    reveal: Option<usize>,
    auto_collapse_thinking: bool,
    command_first: bool,
    display: quench_core::settings::DialogueDisplay,
    open_embedded_link: Option<&'a OpenLinkFn>,
    artifact_index: &'a Arc<ArtifactLinkIndex>,
    on_open_file_link: &'a OpenFileLinkFn,
    on_file_link_context: &'a FileLinkContextFn,
    on_web_link_context: &'a WebLinkContextFn,
    text_menu: &'a Entity<TextContextMenuState>,
    process_running: bool,
    embedded_assistant: bool,
    content_width: f32,
    block_idx: usize,
    remeasure_scheduled: Cell<bool>,
    tokens: &'a ThemeTokens,
}

impl TimelineRenderCtx<'_> {
    fn disclosure_open(&self, key: ProcessDisclosure, automatic: bool) -> bool {
        self.disclosures.get(&key).copied().unwrap_or(automatic)
    }

    fn request_row_remeasure(&self, window: &mut Window) {
        if self.remeasure_scheduled.replace(true) {
            return;
        }
        let scroller = self.scroller.clone();
        let idx = self.block_idx;
        window.on_next_frame(move |_, cx| {
            scroller.update(cx, |s, cx| {
                if idx < s.item_count() {
                    s.remeasure_items(idx..idx + 1, cx);
                }
            });
        });
    }

    fn is_fresh_item(&self, id: crate::state::ItemId) -> bool {
        self.fresh_items.contains(&id)
    }

    fn sample_disclosure(
        &self,
        id: &str,
        open: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> crate::motion::DisclosureMotion {
        self.sample_disclosure_entering(id, open, false, window, cx)
    }

    fn sample_disclosure_entering(
        &self,
        id: &str,
        open: bool,
        animate_initial_open: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> crate::motion::DisclosureMotion {
        let motion = crate::motion::DisclosureMotion::sample_with_initial_open(
            ElementId::Name(format!("tl-disc-{}-{id}", self.motion_scope).into()),
            open,
            animate_initial_open,
            crate::motion::DISCLOSURE_MS,
            window,
            cx,
        );
        if motion.needs_boundary_remeasure() {
            self.request_row_remeasure(window);
        }
        motion
    }

    fn message_markdown_paced_doc(
        &self,
        index: usize,
        id: crate::state::ItemId,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> (TextView, Entity<TextViewState>, bool) {
        let row = self
            .snapshot
            .row_handle(index)
            .expect("rendered timeline row");
        let active = matches!(
            row.as_ref(),
            TimelineItem::AssistantMessage {
                streaming: true,
                ..
            }
        );
        let pacer = window
            .use_keyed_state(
                SharedString::from(format!("stream-reveal-{}-{id}", self.motion_scope)),
                cx,
                |_, _| Rc::new(RefCell::new(StreamRevealPacer::default())),
            )
            .read(cx)
            .clone();
        let now = cx.background_executor().now();
        let (display_text, catching_up) =
            pacer
                .borrow_mut()
                .advance(text, active, cx.reduce_motion(), now);
        let revealing = active || catching_up;
        let document = self.rich_cache.borrow_mut().document(
            self.motion_scope,
            id,
            row,
            display_text,
            revealing,
            self.artifact_index,
            cx,
        );
        if catching_up {
            window.request_animation_frame();
        }
        paint_stream_glyphs(&document, display_text, revealing, window, cx);
        (TextView::new(&document), document, revealing)
    }

    fn route_message_links(&self, view: TextView) -> TextView {
        let open_web = self.open_embedded_link.cloned();
        let artifacts = self.artifact_index.clone();
        let open_file = self.on_open_file_link.clone();
        let context_menu = self.on_file_link_context.clone();
        let web_context_menu = self.on_web_link_context.clone();
        let text_menu = self.text_menu.clone();
        let locale = self.locale;
        view.link(move |link, _| {
            if decode_file_link_url(&link.url).is_some() {
                return Some(link.clone());
            }
            if let Some((rel_path, line)) = artifacts.resolve_candidate(&link.url) {
                let mut rewritten = link.clone();
                rewritten.url = SharedString::from(encode_file_link_url(&rel_path, line));
                return Some(rewritten);
            }
            if quench_core::browser::explicit_web_link(&link.url).is_some() {
                return Some(link.clone());
            }
            None
        })
        .link_tooltip(move |url, window, cx| {
            let label = if let Some((rel_path, line)) = decode_file_link_url(url) {
                let target = match line {
                    Some(line) => format!("{rel_path}:{line}"),
                    None => rel_path,
                };
                match locale {
                    Locale::ZhCn => format!("{target} · 左键在右侧打开 · 右键更多操作"),
                    Locale::ZhTw => format!("{target} · 左鍵在右側開啟 · 右鍵更多操作"),
                    _ => format!("{target} · Click to open on right · Right-click for more"),
                }
            } else if let Some(web) = quench_core::browser::explicit_web_link(url) {
                match locale {
                    Locale::ZhCn => format!("{web} · 左键打开 · 右键更多操作"),
                    Locale::ZhTw => format!("{web} · 左鍵開啟 · 右鍵更多操作"),
                    _ => format!("{web} · Click to open · Right-click for more"),
                }
            } else {
                url.to_string()
            };
            Tooltip::new(label).build(window, cx)
        })
        .on_link_click(move |url, event, window, cx| {
            if let Some((rel_path, line)) = decode_file_link_url(url) {
                match event {
                    gpui_kit::ClickEvent::Mouse(click) if click.up.button == MouseButton::Right => {
                        text_menu.update(cx, |s, _| s.open = None);
                        context_menu(rel_path, line, click.up.position, window, cx);
                    }
                    gpui_kit::ClickEvent::Mouse(click)
                        if matches!(click.up.button, MouseButton::Left | MouseButton::Middle) =>
                    {
                        open_file(rel_path, line, window, cx);
                    }
                    gpui_kit::ClickEvent::Keyboard(_) => {
                        open_file(rel_path, line, window, cx);
                    }
                    gpui_kit::ClickEvent::Touch(click) if !click.long_press => {
                        open_file(rel_path, line, window, cx);
                    }
                    _ => {}
                }
                return;
            }
            if let Some(web) = quench_core::browser::explicit_web_link(url) {
                match event {
                    gpui_kit::ClickEvent::Mouse(click) if click.up.button == MouseButton::Right => {
                        text_menu.update(cx, |s, _| s.open = None);
                        web_context_menu(web, click.up.position, window, cx);
                    }
                    gpui_kit::ClickEvent::Mouse(click)
                        if matches!(click.up.button, MouseButton::Left | MouseButton::Middle) =>
                    {
                        if let Some(open) = &open_web {
                            open(web, window, cx);
                        } else {
                            cx.open_url(&web);
                        }
                    }
                    gpui_kit::ClickEvent::Keyboard(_) => {
                        if let Some(open) = &open_web {
                            open(web, window, cx);
                        } else {
                            cx.open_url(&web);
                        }
                    }
                    gpui_kit::ClickEvent::Touch(click) if !click.long_press => {
                        if let Some(open) = &open_web {
                            open(web, window, cx);
                        } else {
                            cx.open_url(&web);
                        }
                    }
                    _ => {}
                }
            }
        })
    }
}

/// Renders the centered virtualized conversation stream with PI-Desktop `ProcessActivityGroup`s.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render(
    locale: Locale,
    model_name: String,
    font_scale: FontScale,
    typography: AppearanceTypography,
    reply_font_family: Option<String>,
    code_font_family: Option<String>,
    show_thinking: bool,
    snapshot: TimelineItems,
    highlighted: Option<usize>,
    state: Entity<MessageScrollerState>,
    copied_code_key: Option<String>,
    disclosures: HashMap<ProcessDisclosure, bool>,
    reveal: Option<usize>,
    auto_collapse_thinking: bool,
    command_first: bool,
    display: quench_core::settings::DialogueDisplay,
    embed_transcript_links: bool,
    open_embedded_link: impl Fn(String, &mut Window, &mut App) + Send + Sync + 'static,
    workspace_root: std::path::PathBuf,
    workspace_tree_files: Arc<[String]>,
    on_open_file_link: impl Fn(String, Option<u32>, &mut Window, &mut App) + Send + Sync + 'static,
    on_file_link_context: impl Fn(String, Option<u32>, Point<Pixels>, &mut Window, &mut App)
    + Send
    + Sync
    + 'static,
    on_web_link_context: impl Fn(String, Point<Pixels>, &mut Window, &mut App) + Send + Sync + 'static,
    turn_presentation: Arc<HashMap<quench_core::TurnId, TurnPresentation>>,
    retry: Option<crate::state::RetryNotice>,
    turn_started_at: Option<std::time::Instant>,
    width: f32,
    phase: quench_core::AgentState,
    failure_controls: FailureControls,
    on_failure: impl Fn(crate::state::ItemId, FailureAction, &mut Window, &mut App) + 'static,
    context_readout: Option<(u32, bool)>,
    live: Option<LiveActivity>,
    on_image: impl Fn(String, &mut App) + 'static,
    on_turn: impl Fn(TurnActionTarget, TurnAction, &mut App) + 'static,
    on_toggle: impl Fn(usize, &mut Window, &mut App) + 'static,
    on_toggle_group: impl Fn(usize, ProcessDisclosure, bool, &mut App) + 'static,
    on_copy: impl Fn(String, &mut App) + 'static,
    on_code_copied: impl Fn(String, &mut App) + Send + Sync + 'static,
    on_preview_code: impl Fn(String, String, &mut Window, &mut App) + Send + Sync + 'static,
    on_inspect_subagent: impl Fn(&mut Window, &mut App) + 'static,
    on_open: impl Fn(String, Option<u32>, &mut Window, &mut App) + 'static,
    motion_scope: u64,
    fresh_sent_item_id: Option<crate::state::ItemId>,
    fresh_sealed_item_id: Option<crate::state::ItemId>,
    fresh_item_ids: Vec<crate::state::ItemId>,
    tokens: &ThemeTokens,
    gpui_theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let busy = phase != quench_core::AgentState::Idle;
    let open_image: CopyFn = std::rc::Rc::new(on_image);
    let on_failure: FailureFn = std::rc::Rc::new(on_failure);
    let open_embedded_link =
        embed_transcript_links.then(|| Arc::new(open_embedded_link) as OpenLinkFn);
    let touched = snapshot.touched_files();
    let touched_len = touched.len();
    let touched_hash = touched_files_fingerprint(touched);
    let artifact_cache = window
        .use_keyed_state("timeline-artifact-index", cx, |_, _| {
            Rc::new(RefCell::new(None::<ArtifactIndexCache>))
        })
        .read(cx)
        .clone();
    let artifact_index = {
        let mut slot = artifact_cache.borrow_mut();
        if let Some(cached) = slot.as_ref()
            && cached.touched_len == touched_len
            && cached.touched_hash == touched_hash
            && Arc::ptr_eq(&cached.tree_files, &workspace_tree_files)
            && cached.workspace_root == workspace_root
        {
            cached.index.clone()
        } else {
            let built = Arc::new(ArtifactLinkIndex::build_from_touched(
                &workspace_root,
                touched,
                &workspace_tree_files,
            ));
            *slot = Some(ArtifactIndexCache {
                workspace_root,
                tree_files: workspace_tree_files,
                touched_len,
                touched_hash,
                index: built.clone(),
            });
            built
        }
    };
    let on_open_file_link: OpenFileLinkFn = Arc::new(on_open_file_link);
    let on_file_link_context: FileLinkContextFn = Arc::new(on_file_link_context);
    let on_web_link_context: WebLinkContextFn = Arc::new(on_web_link_context);
    let blocks = snapshot.blocks();
    let block_count = blocks.len();
    let live_block = live.as_ref().map(|_| block_count);
    // The current user message bounds a live turn. An earlier crashed turn must
    // not light up while the next user request waits for its first model delta.
    let live_turn_block = snapshot
        .blocks()
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, block)| match block {
            TimelineBlock::AssistantTurn { .. } => Some(Some(index)),
            TimelineBlock::Single(i)
                if matches!(snapshot.get(*i), Some(TimelineItem::UserMessage { .. })) =>
            {
                Some(None)
            }
            _ => None,
        })
        .flatten();
    let turn_action: TurnFn = std::rc::Rc::new(on_turn);
    let turns = snapshot.turn_positions();
    let nav = turn_rail(
        &snapshot,
        turns.clone(),
        state.clone(),
        motion_scope,
        tokens,
    );
    let nested_scroller = state.clone();
    let toggle: ToggleFn = std::rc::Rc::new(on_toggle);
    let on_toggle_group = Rc::new(on_toggle_group);
    let copy: CopyFn = std::rc::Rc::new(on_copy);
    let open: OpenFn = std::rc::Rc::new(on_open);
    let code_copied: CodeCopyFn = Arc::new(on_code_copied);
    let preview_code: CodePreviewFn = Arc::new(on_preview_code);
    let inspect_subagent: InspectSubagentFn = std::rc::Rc::new(on_inspect_subagent);
    let mut tokens = tokens.clone();
    tokens.column_width = width;
    let rich_style = text_view_style(&tokens, gpui_theme);
    let rich_cache = window
        .use_keyed_state("timeline-rich-documents", cx, |_, _| {
            Rc::new(RefCell::new(RichCache::default()))
        })
        .read(cx)
        .clone();
    let text_menu = window
        .use_keyed_state("timeline-text-context-menu", cx, |_, _| {
            TextContextMenuState {
                scope: motion_scope,
                open: None,
            }
        })
        .clone();
    if text_menu.read(cx).scope != motion_scope {
        text_menu.update(cx, |s, _| {
            s.scope = motion_scope;
            s.open = None;
        });
    }
    let text_menu_render = text_menu.clone();
    let text_menu_overlay =
        render_text_context_menu(&text_menu, locale, &copy, &code_copied, &tokens, window, cx);

    div()
        .flex()
        .flex_col()
        .flex_1()
        .size_full()
        .min_h(px(0.0))
        .relative()
        .child(timeline_scroll::render(
            state,
            motion_scope as usize,
            i18n::t(locale, TextKey::ScrollToBottom),
            move |block_idx, window, cx| {
                let callback = on_toggle_group.clone();
                let toggle_group: ToggleGroupFn =
                    Rc::new(move |key, open, cx| callback(block_idx, key, open, cx));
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
                        typography,
                        reply_font_family: reply_font_family.as_deref(),
                        code_font_family: code_font_family.as_deref(),
                        show_thinking,
                        toggle: &toggle,
                        toggle_group: &toggle_group,
                        copy: &copy,
                        open: &open,
                        on_code_copied: &code_copied,
                        on_preview_code: &preview_code,
                        on_inspect_subagent: &inspect_subagent,
                        on_failure: &on_failure,
                        failure_controls,
                        retry: retry.as_ref(),
                        presentations: &turn_presentation,
                        copied_code_key: copied_code_key.as_deref(),
                        snapshot: &snapshot,
                        scroller: &nested_scroller,
                        rich_cache: &rich_cache,
                        rich_style: &rich_style,
                        context_readout,
                        disclosures: &disclosures,
                        motion_scope,
                        fresh_sent_item_id,
                        fresh_sealed_item_id,
                        fresh_items: &fresh_item_ids,
                        reveal,
                        auto_collapse_thinking,
                        command_first,
                        display,
                        open_embedded_link: open_embedded_link.as_ref(),
                        artifact_index: &artifact_index,
                        on_open_file_link: &on_open_file_link,
                        on_file_link_context: &on_file_link_context,
                        on_web_link_context: &on_web_link_context,
                        text_menu: &text_menu_render,
                        process_running: false,
                        embedded_assistant: false,
                        content_width: crate::theme::conversation_content_width(
                            width,
                            tokens.reading_width,
                        ),
                        block_idx,
                        remeasure_scheduled: Cell::new(false),
                        tokens: &tokens,
                    };
                    return render_live_activity(
                        live,
                        block_idx,
                        turn_started_at,
                        &ctx,
                        window,
                        cx,
                    );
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
                    typography,
                    reply_font_family: reply_font_family.as_deref(),
                    code_font_family: code_font_family.as_deref(),
                    show_thinking,
                    toggle: &toggle,
                    toggle_group: &toggle_group,
                    copy: &copy,
                    open: &open,
                    on_code_copied: &code_copied,
                    on_preview_code: &preview_code,
                    on_inspect_subagent: &inspect_subagent,
                    on_failure: &on_failure,
                    failure_controls,
                    retry: retry.as_ref(),
                    presentations: &turn_presentation,
                    copied_code_key: copied_code_key.as_deref(),
                    disclosures: &disclosures,
                    motion_scope,
                    fresh_sent_item_id,
                    fresh_sealed_item_id,
                    fresh_items: &fresh_item_ids,
                    reveal,
                    auto_collapse_thinking,
                    command_first,
                    display,
                    open_embedded_link: open_embedded_link.as_ref(),
                    artifact_index: &artifact_index,
                    on_open_file_link: &on_open_file_link,
                    on_file_link_context: &on_file_link_context,
                    on_web_link_context: &on_web_link_context,
                    text_menu: &text_menu_render,
                    process_running: false,
                    embedded_assistant: false,
                    content_width: crate::theme::conversation_content_width(
                        width,
                        tokens.reading_width,
                    ),
                    block_idx,
                    remeasure_scheduled: Cell::new(false),
                    tokens: &tokens,
                    snapshot: &snapshot,
                    scroller: &nested_scroller,
                    rich_cache: &rich_cache,
                    rich_style: &rich_style,
                    context_readout,
                };
                let row = match block {
                    TimelineBlock::Single(item_idx) => {
                        let Some(item) = snapshot.get(*item_idx) else {
                            return div().into_any_element();
                        };
                        render_item(item, *item_idx, &ctx, window, cx)
                    }
                    TimelineBlock::AssistantTurn { indices, turn_id } => {
                        let known = turn_presentation.get(turn_id).copied().unwrap_or_default();
                        let active =
                            busy && live_turn_block == Some(block_idx) && known.outcome.is_none();
                        render_assistant_turn(
                            indices.clone(),
                            *turn_id,
                            known,
                            active.then_some(phase),
                            turn_started_at,
                            ctx,
                            window,
                            cx,
                        )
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
            },
            window,
            cx,
        ))
        .children(nav)
        .children(text_menu_overlay)
        .into_any_element()
}

/// A scrollable rail whose rendered control count depends on viewport height,
/// not how many messages are in history. Preserve original scroller row indices.
fn turn_rail(
    items: &TimelineItems,
    turns: crate::state::TurnPositions,
    state: Entity<MessageScrollerState>,
    scope: u64,
    tokens: &ThemeTokens,
) -> Option<impl IntoElement + use<>> {
    if tokens.column_width < 500. {
        return None;
    }
    let count = turns.len();
    if count < 3 {
        return None;
    }
    let items = items.clone();
    let accent = tokens.accent;
    let muted = tokens.text_muted;
    let rail = gpui_kit::uniform_list(("turn-rail", scope as usize), count, move |range, _, _| {
        range
            .map(|ordinal| {
                let (block, index) = turns[ordinal];
                // Only the hovered row needs to be held by tooltip state,
                // never the entire transcript after switching sessions.
                let item = items.row_handle(index).cloned();
                let scroller = state.clone();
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
                        let text = match item.as_deref() {
                            Some(TimelineItem::UserMessage { text, .. }) => text.as_str(),
                            _ => "",
                        };
                        let end = text.char_indices().nth(90).map_or(text.len(), |(i, _)| i);
                        gpui_kit::component::tooltip::Tooltip::new(format!(
                            "{}  {}",
                            ordinal + 1,
                            &text[..end]
                        ))
                        .build(w, cx)
                    })
                    .on_click(move |_, _, cx| {
                        scroller.update(cx, |s, cx| s.scroll_to_item(block, cx));
                    })
                    .child(
                        div()
                            .w(px(10.))
                            .h(px(2.))
                            .rounded_full()
                            .bg(muted)
                            .group_hover("turn-marker", move |s| s.w(px(19.)).h(px(3.)).bg(accent)),
                    )
            })
            .collect()
    })
    .w(px(23.))
    .min_h(px(0.))
    .h(px(count as f32 * 15.));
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
            .child(rail),
    )
}

/// Stable message-action targets remain visible on keyboard and touch, not
/// only while hovering a message. Hover and focus use the same quiet surface.
fn message_actions(
    index: usize,
    role: &'static str,
    tokens: &ThemeTokens,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let surface = tokens.surface_deep;
    div()
        .id((role, index))
        .flex()
        .flex_row()
        .items_center()
        .flex_none()
        .gap(px(2.))
        .px(px(3.))
        .rounded(px(ITEM_RADIUS))
        .focusable()
        .tab_stop(false)
        .in_focus(move |s| s.bg(surface))
        .group_hover("timeline-message", move |s| s.bg(surface))
}

fn turn_button(
    ctx: &TimelineRenderCtx<'_>,
    index: usize,
    action: TurnAction,
) -> Option<impl IntoElement + use<>> {
    let turn = ctx.turn?;
    let target = TurnActionTarget::Turn(turn);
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
            .debug_selector(move || format!("turn-{action:?}-{index}"))
            .icon(icon)
            .xsmall()
            .ghost()
            .tab_stop(true)
            .accessibility_label(label)
            .tooltip(label)
            .on_click(move |_, _, cx| cb(target, action, cx))
            .keyboard_focus_ring(),
    )
}

fn supplement_entry_button(
    ctx: &TimelineRenderCtx<'_>,
    index: usize,
    action: TurnAction,
) -> Option<impl IntoElement + use<>> {
    supplement_entry_button_with_id(ctx, index, index, action)
}

fn supplement_entry_button_with_id(
    ctx: &TimelineRenderCtx<'_>,
    entry_pos: usize,
    button_index: usize,
    action: TurnAction,
) -> Option<impl IntoElement + use<>> {
    // Only offer Edit/Regenerate/Branch once the turn is idle (matching `turn_button`).
    let _ = ctx.turn?;
    let entry_index = ctx
        .snapshot
        .iter()
        .take(entry_pos)
        .filter(|item| {
            matches!(
                item,
                TimelineItem::UserMessage { .. } | TimelineItem::Supplement { .. }
            )
        })
        .count();
    let target = TurnActionTarget::UserEntry(entry_index);
    let cb = ctx.turn_action.clone();
    let color = ctx.tokens.text_secondary;
    let (icon, key) = match action {
        TurnAction::Edit => (Icons::pencil(13., color), TextKey::EditTurn),
        TurnAction::Regenerate => (Icons::rotate_cw(13., color), TextKey::RegenerateTip),
        TurnAction::Branch => (Icons::branch(13., color), TextKey::ForkChatTip),
    };
    let label = i18n::t(ctx.locale, key);
    Some(
        Button::new(SharedString::from(format!(
            "turn-{action:?}-{button_index}"
        )))
        .debug_selector(move || format!("turn-{action:?}-{button_index}"))
        .icon(icon)
        .xsmall()
        .ghost()
        .tab_stop(true)
        .accessibility_label(label)
        .tooltip(label)
        .on_click(move |_, _, cx| cb(target, action, cx))
        .keyboard_focus_ring(),
    )
}

fn assistant_footer_turn_button(
    ctx: &TimelineRenderCtx<'_>,
    index: usize,
    action: TurnAction,
) -> Option<gpui_kit::AnyElement> {
    // Route Regenerate/Branch to the most recent user input (`UserMessage` or `Supplement`),
    // so regenerating a reply after an appended message targets that appended message.
    let mut cursor = index;
    while cursor > 0 {
        cursor -= 1;
        match ctx.snapshot.get(cursor) {
            Some(TimelineItem::Supplement { .. }) => {
                return supplement_entry_button_with_id(ctx, cursor, index, action)
                    .map(IntoElement::into_any_element);
            }
            Some(TimelineItem::UserMessage { .. }) => break,
            _ => {}
        }
    }
    turn_button(ctx, index, action).map(IntoElement::into_any_element)
}

#[allow(clippy::too_many_arguments)]
fn render_assistant_turn(
    indices: std::ops::Range<usize>,
    turn_id: quench_core::TurnId,
    known: TurnPresentation,
    phase: Option<quench_core::AgentState>,
    started_at: Option<std::time::Instant>,
    mut ctx: TimelineRenderCtx<'_>,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyElement {
    // A terminal result wins during the small interval before the runtime returns to Idle.
    let phase = phase.filter(|p| *p != quench_core::AgentState::Idle && known.outcome.is_none());
    let active = phase.is_some();
    let first = indices.start;
    let reveal_turn = ctx.reveal.is_some_and(|row| indices.contains(&row));
    let tail = indices.end.saturating_sub(1);
    let final_index = matches!(ctx.snapshot.get(tail),
        Some(TimelineItem::AssistantMessage { text, .. }) if !text.trim().is_empty()
    )
    .then_some(tail);
    let thinking_now = active
        && matches!(ctx.snapshot.get(tail),
            Some(TimelineItem::AssistantMessage { text, reasoning, streaming: true, .. })
                if text.trim().is_empty() && !reasoning.trim().is_empty()
        );
    let summary = summarize_turn(
        ctx.snapshot,
        indices.clone(),
        final_index,
        ctx.show_thinking,
        thinking_now,
    );
    let key = ProcessDisclosure::Turn(turn_id);
    // Use session-owned live tracking instead of ephemeral window keyed state so
    // a session that started running in the background (or was switched away from
    // and back) keeps identical expand/collapse behavior across session switches.
    let auto_open =
        known.outcome.is_none() && ctx.display.expand_running && (active || known.live_seen);
    // A manual child expansion also keeps its automatic ancestors visible. An
    // explicit closed parent still wins; the compact header reports active work.
    let pinned_child = indices.clone().any(|i| {
        let id = ctx.snapshot[i].id();
        [
            ProcessDisclosure::Activity(id),
            ProcessDisclosure::Thinking(id),
            ProcessDisclosure::Detail(id),
        ]
        .iter()
        .any(|key| ctx.disclosures.get(key) == Some(&true))
    });
    let open = reveal_turn
        || ctx.disclosure_open(
            key,
            auto_open || pinned_child || (active && summary.approval),
        );
    let mut stack = div().w_full().flex().flex_col().gap(px(6.0));
    ctx.embedded_assistant = true;
    ctx.process_running = active;
    let turn_tool_indices: Vec<usize> = indices
        .clone()
        .filter(|&i| matches!(ctx.snapshot.get(i), Some(TimelineItem::ToolCallCard { .. })))
        .collect();
    if summary.has_process {
        let label = process_status(
            known.outcome,
            phase,
            summary.approval,
            thinking_now,
            summary.pending,
            final_index.is_some(),
        );
        let clock = if active {
            started_at.map(|start| {
                visible_clock(
                    format!("turn-clock-{}-{turn_id}", ctx.motion_scope),
                    start,
                    window,
                    cx,
                )
            })
        } else {
            None
        };
        let duration = format_elapsed_hms(if active { None } else { known.elapsed_ms });
        let retry = ctx
            .retry
            .filter(|r| active && r.turn_id == turn_id && !summary.approval);
        let label = if retry.is_some() {
            ProcessStatus::Retrying
        } else {
            label
        };
        let mut title = retry.map_or_else(
            || label.text(ctx.locale).to_string(),
            |r| i18n::fmt_retry_step(ctx.locale, r.attempt, r.max_attempts),
        );
        if retry.is_none() && known.retry_notices > 0 && known.outcome.is_some() {
            title.push_str(" · ");
            title.push_str(&i18n::fmt_retry_history(ctx.locale, known.retry_notices));
        }
        if summary.count > 0 {
            title.push_str(" · ");
            title.push_str(&process_tool_count(ctx.locale, summary.count));
        }
        summary.outcomes.append_to(&mut title, ctx.locale);
        // A manually folded live turn still reports what it is doing, with no
        // tool arguments, reasoning text or prompt content copied into the header.
        if active && let Some(TimelineItem::ToolCallCard {
            tool_name, status, ..
        }) = indices.clone().rev().map(|i| &ctx.snapshot[i]).find(
            |row| matches!(row, TimelineItem::ToolCallCard { status, .. } if status.is_pending()),
        ) {
            let (verb, _) = tool_verb_and_target(ctx.locale, tool_name, "");
            title.push_str(&format!(
                " · {verb} · {}",
                tool_state_label(ctx.locale, *status)
            ));
        }
        if !duration.is_empty() {
            title.push_str(" · ");
            title.push_str(&duration);
        }
        let mist = ctx.tokens.is_mist();
        if mist && label == ProcessStatus::Completed && !turn_tool_indices.is_empty() {
            title = work_account(
                ctx.locale,
                ctx.snapshot,
                &turn_tool_indices,
                known.elapsed_ms,
            );
        }
        // A live Mist turn reads as plain conversation: its steps are lines, not a boxed group.
        let bare = mist && active && open;
        let header_id = format!("turn-process-{turn_id}");
        let focus = process_header_focus(ctx.motion_scope, &header_id, window, cx);
        let motion = ctx.sample_disclosure(&header_id, open, window, cx);
        let mut process = div()
            .w_full()
            .flex()
            .flex_col()
            .when(ctx.tokens.is_steel(), |el| {
                el.rounded(px(12.))
                    .border_1()
                    .border_color(ctx.tokens.border)
                    .bg(ctx.tokens.surface)
                    .overflow_hidden()
                    .px(px(6.))
                    .py(px(4.))
            })
            .when_some(retry, |el, r| {
                let attempt = r.attempt;
                let limit = r.max_attempts.saturating_sub(1).max(attempt);
                el.debug_selector(move || format!("model-retry-{turn_id}-{attempt}-of-{limit}"))
            })
            .children((!bare).then(|| {
                process_header(
                    ctx.tokens,
                    header_id,
                    focus,
                    title,
                    None,
                    clock,
                    label,
                    cx.reduce_motion(),
                    open,
                    motion.fraction,
                    key,
                    ctx.toggle_group.clone(),
                )
            }));
        let raw_parts = collect_process_parts(
            ctx.snapshot,
            indices,
            final_index,
            ctx.show_thinking,
            thinking_now,
            ctx.command_first,
        );
        let parts = consolidate_settled_activity_parts(
            &raw_parts,
            ctx.snapshot,
            phase,
            thinking_now.then_some(tail),
            ctx.disclosures,
        );
        let preview_rows = parts.len().max(1);
        let body = open.then(|| {
            let mut body = if mist {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .self_stretch()
                    .min_w(px(0.))
                    .overflow_x_hidden()
                    .when(!bare, |el| el.pl(px(20.)))
            } else {
                process_indented(ctx.tokens)
            };
            for part in &parts {
                if let [ProcessPart::Narration(i)] = part.as_slice() {
                    body = body.child(render_item(&ctx.snapshot[*i], *i, &ctx, window, cx));
                } else {
                    // A step still in progress stands a little apart from the prose above it.
                    let apart = bare
                        && part_group_status(part, ctx.snapshot, None, phase)
                            != ProcessStatus::Completed;
                    let group = render_activity_group(
                        part,
                        phase,
                        thinking_now.then_some(tail),
                        auto_open,
                        &ctx,
                        window,
                        cx,
                    );
                    body = body.child(div().w_full().when(apart, |el| el.mt(px(9.))).child(group));
                }
            }
            body.into_any_element()
        });
        process = process.children(motion.body_with_rows(
            body,
            if bare { 0. } else { 6. },
            (!mist).then_some(ctx.tokens.border_subtle),
            8.,
            preview_rows,
        ));
        stack = stack.child(process);
        // Folding is for intermediate thinking/tools, not assistant narration or
        // user-supplied supplements/attachments. Preserve those messages in order.
        if !open {
            for part in &parts {
                if let [ProcessPart::Narration(i)] = part.as_slice() {
                    stack = stack.child(render_item(&ctx.snapshot[*i], *i, &ctx, window, cx));
                }
            }
        }
    } else if let Some(r) = ctx.retry.filter(|r| active && r.turn_id == turn_id) {
        // A text-only stream may already have a partial answer but no process group.
        stack = stack.child(
            div()
                .debug_selector(move || format!("partial-retry-{turn_id}"))
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(ctx.tokens.status_approval)
                .child(Icons::refresh(12., ctx.tokens.status_approval))
                .child(i18n::fmt_retry_step(ctx.locale, r.attempt, r.max_attempts)),
        );
    } else if known.retry_notices > 0 && known.outcome == Some(TurnOutcome::Completed) {
        // A successful text-only retry has no activity group to carry its history.
        // Keep the receipt inside the existing answer block, not a fake tool/turn.
        stack = stack.child(
            div()
                .debug_selector(move || format!("model-retry-history-{turn_id}"))
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(px(TEXT_MICRO_PX))
                .text_color(ctx.tokens.text_muted)
                .child(Icons::refresh(11., ctx.tokens.text_muted))
                .child(i18n::fmt_retry_history(ctx.locale, known.retry_notices)),
        );
    }
    if let Some(i) = final_index {
        stack = stack.child(render_item(&ctx.snapshot[i], i, &ctx, window, cx));
    }
    if !active
        && ctx.display.changed_files
        && !turn_tool_indices.is_empty()
        && let Some(card) =
            render_turn_changes_summary(turn_id, &turn_tool_indices, &ctx, window, cx)
    {
        stack = stack.child(card);
    }
    centered_row(ctx.tokens, first, px(5.0), px(5.0), stack).into_any_element()
}

/// Renders a compact, collapsible modified-files summary right below the turn's final
/// answer. Collapsed by default; expanding shows clickable file chips where left-click opens
/// the file for review in the right panel and right-click opens the full context menu
/// (open in right panel, preview in browser, reveal in folder, open in editor, copy path).
fn render_turn_changes_summary(
    turn_id: quench_core::TurnId,
    tool_indices: &[usize],
    ctx: &TimelineRenderCtx<'_>,
    window: &mut Window,
    cx: &mut App,
) -> Option<gpui_kit::AnyElement> {
    let snapshot = ctx.snapshot;
    let modified = turn_modified_files(snapshot, tool_indices);
    if modified.is_empty() {
        return None;
    }
    let locale = ctx.locale;
    let tokens = ctx.tokens;
    let touched = modified.len();
    let open_state = window.use_keyed_state(
        SharedString::from(format!("turn-changes-open-{}-{turn_id}", ctx.motion_scope)),
        cx,
        |_, _| false,
    );
    let open = *open_state.read(cx);
    let toggle_state = open_state.clone();
    let header_id = format!("turn-changes-{turn_id}");
    let motion = ctx.sample_disclosure(&header_id, open, window, cx);
    let hover_bg = tokens.tile_hover;

    let header = div()
        .id(SharedString::from(format!("turn-changes-toggle-{turn_id}")))
        .debug_selector(move || format!("turn-changes-toggle-{turn_id}"))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .w_full()
        .h(px(28.0))
        .px(px(10.0))
        .rounded(px(ITEM_RADIUS))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(move |_, _, cx| {
            toggle_state.update(cx, |is_open, cx| {
                *is_open = !*is_open;
                cx.notify();
            });
        })
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(Icons::files(12.0, tokens.text_muted))
                .child(
                    Label::new(i18n::t(locale, TextKey::TurnChangesTitle))
                        .id(SharedString::from(format!("turn-changes-hdr-{turn_id}")))
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_secondary),
                )
                .child(
                    Label::new(SharedString::from(touched.to_string()))
                        .id(SharedString::from(format!("turn-changes-count-{turn_id}")))
                        .px(px(6.0))
                        .rounded(px(PILL_RADIUS))
                        .bg(tokens.surface_deep)
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted),
                ),
        )
        .child(caret_fraction(motion.fraction, tokens.text_muted));

    let body = open.then(|| {
        let mut chips = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .w_full()
            .px(px(10.0))
            .pb(px(10.0));
        for (f_idx, file) in modified.into_iter().enumerate() {
            let open_cb = ctx.on_open_file_link.clone();
            let ctx_cb = ctx.on_file_link_context.clone();
            let path = file.path.clone();
            let ctx_path = file.path.clone();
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
                    .id(SharedString::from(format!("turn-change-{turn_id}-{f_idx}")))
                    .debug_selector(move || format!("dialogue-changed-file-{turn_id}-{f_idx}"))
                    .max_w_full()
                    .min_w(px(0.))
                    .overflow_hidden()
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
                    .on_mouse_down(MouseButton::Right, {
                        let text_menu = ctx.text_menu.clone();
                        move |event, window, cx| {
                            cx.stop_propagation();
                            text_menu.update(cx, |s, _| s.open = None);
                            ctx_cb(ctx_path.clone(), line, event.position, window, cx);
                        }
                    })
                    .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .child(Icons::file(11.0, tag_color))
                    .child(
                        Label::new(SharedString::from(short))
                            .min_w(px(0.))
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .line_height(px(16.))
                            .id(SharedString::from(format!(
                                "turn-change-name-{turn_id}-{f_idx}"
                            )))
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_primary),
                    ),
            );
        }
        chips.into_any_element()
    });

    Some(
        div()
            .debug_selector(move || format!("turn-changes-card-{turn_id}"))
            .flex()
            .flex_col()
            .w_full()
            .mt(px(4.0))
            .rounded(px(CARD_RADIUS))
            .bg(tokens.tile)
            .border_1()
            .border_color(tokens.border_subtle)
            .child(header)
            .children(motion.body(body, 2.0, Some(tokens.border_subtle), 12.0))
            .into_any_element(),
    )
}

/// Counts terminal tool outcomes from typed states. Do not infer status from
/// arbitrary result text or scan large payloads while building collapsed rows.
#[derive(Default, Debug, Eq, PartialEq)]
struct ToolOutcomes {
    failed: usize,
    denied: usize,
    stopped: usize,
    partial_searches: usize,
}

impl ToolOutcomes {
    fn record(&mut self, status: ToolCardStatus) {
        match status {
            ToolCardStatus::Failed => self.failed += 1,
            ToolCardStatus::Rejected => self.denied += 1,
            ToolCardStatus::Cancelled => self.stopped += 1,
            _ => {}
        }
    }

    fn record_web(&mut self, tool_name: &str, output: &str) {
        self.partial_searches += usize::from(web_report::partial_header(tool_name, output));
    }

    fn append_to(&self, title: &mut String, locale: Locale) {
        use std::fmt::Write as _;
        for (count, label) in [
            (self.failed, ProcessStatus::Failed),
            (self.denied, ProcessStatus::Denied),
            (self.stopped, ProcessStatus::Stopped),
        ] {
            if count > 0 {
                let _ = write!(title, " · {} {count}", label.text(locale));
            }
        }
        if self.partial_searches > 0 {
            let _ = write!(
                title,
                " · {} {}",
                web_report::partial_label(locale),
                self.partial_searches
            );
        }
    }
}

#[derive(Default)]
struct ProcessSummary {
    count: usize,
    has_process: bool,
    pending: bool,
    approval: bool,
    outcomes: ToolOutcomes,
}

fn summarize_turn(
    items: &TimelineItems,
    indices: std::ops::Range<usize>,
    final_index: Option<usize>,
    show_thinking: bool,
    thinking_now: bool,
) -> ProcessSummary {
    let mut summary = ProcessSummary::default();
    let tail = indices.end.saturating_sub(1);
    for i in indices {
        match &items[i] {
            TimelineItem::AssistantMessage {
                text, reasoning, ..
            } => {
                summary.has_process |= (Some(i) != final_index && !text.trim().is_empty())
                    || ((show_thinking || (thinking_now && i == tail))
                        && !reasoning.trim().is_empty());
            }
            TimelineItem::ToolCallCard {
                status,
                tool_name,
                output,
                ..
            } => {
                summary.has_process = true;
                summary.count += 1;
                summary.pending |= status.is_pending();
                summary.approval |= *status == ToolCardStatus::PendingApproval;
                summary.outcomes.record(cached_display_tool_status(
                    items, i, *status, tool_name, output,
                ));
                summary.outcomes.record_web(tool_name, output);
            }
            TimelineItem::ContextCompacted { .. } | TimelineItem::Supplement { .. } => {
                summary.has_process = true
            }
            _ => {}
        }
    }
    summary
}

fn collect_process_parts(
    items: &(impl crate::state::TimelineRows + ?Sized),
    indices: std::ops::Range<usize>,
    final_index: Option<usize>,
    show_thinking: bool,
    thinking_now: bool,
    command_first: bool,
) -> Vec<Vec<ProcessPart>> {
    let tail = indices.end.saturating_sub(1);
    let mut parts = Vec::new();
    let mut batch: Vec<ProcessPart> = Vec::new();
    for i in indices {
        if items.activity_starts(i) && !batch.is_empty() {
            parts.push(std::mem::take(&mut batch));
        }
        match &items[i] {
            TimelineItem::Supplement { .. } => {
                if !batch.is_empty() {
                    parts.push(std::mem::take(&mut batch));
                }
                parts.push(vec![ProcessPart::Narration(i)]);
            }
            TimelineItem::AssistantMessage {
                text, reasoning, ..
            } => {
                if (show_thinking || (thinking_now && i == tail)) && !reasoning.trim().is_empty() {
                    // A new streamed reasoning row after a tool is a new phase,
                    // even in old journals without durable request metrics.
                    if batch
                        .iter()
                        .any(|p| matches!(p, ProcessPart::Tool(_) | ProcessPart::Compacted(_)))
                    {
                        parts.push(std::mem::take(&mut batch));
                    }
                    batch.push(ProcessPart::Thinking(i));
                }
                if Some(i) != final_index && !text.trim().is_empty() {
                    if !batch.is_empty() {
                        parts.push(std::mem::take(&mut batch));
                    }
                    parts.push(vec![ProcessPart::Narration(i)]);
                }
            }
            TimelineItem::ToolCallCard { tool_name, .. } => {
                append_process_tool(&mut parts, &mut batch, items, i, tool_name, command_first);
            }
            TimelineItem::ContextCompacted { .. } => {
                if batch.first().is_some_and(|p| p.is_delegation(items)) {
                    parts.push(std::mem::take(&mut batch));
                }
                batch.push(ProcessPart::Compacted(i));
            }
            _ => {}
        }
    }
    if !batch.is_empty() {
        parts.push(batch);
    }
    parts
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProcessPart {
    Thinking(usize),
    Tool(usize),
    Narration(usize),
    Compacted(usize),
}

fn append_process_tool(
    parts: &mut Vec<Vec<ProcessPart>>,
    batch: &mut Vec<ProcessPart>,
    items: &(impl crate::state::TimelineRows + ?Sized),
    index: usize,
    name: &str,
    command_first: bool,
) {
    // Match the recorded built-in operation exactly; similarly named MCP tools are ordinary activity.
    let standalone = command_first && name == "run_command";
    let delegation = crate::state::is_subagent_tool(name);
    if !batch.is_empty() && (standalone || batch[0].is_delegation(items) != delegation) {
        parts.push(std::mem::take(batch));
    }
    if standalone {
        parts.push(vec![ProcessPart::Tool(index)]);
    } else {
        batch.push(ProcessPart::Tool(index));
    }
}

impl ProcessPart {
    fn index(self) -> usize {
        match self {
            Self::Thinking(i) | Self::Tool(i) | Self::Narration(i) | Self::Compacted(i) => i,
        }
    }

    fn is_delegation(self, items: &(impl crate::state::TimelineRows + ?Sized)) -> bool {
        matches!(self, Self::Tool(i) if matches!(&items[i],
            TimelineItem::ToolCallCard { tool_name, .. } if crate::state::is_subagent_tool(tool_name)))
    }
}

#[cfg(all(test, feature = "ui-test-support"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ActivityCategory {
    Explore,
    Edit,
    Command,
    Web,
    Agent,
    Context,
    Other,
}

#[cfg(all(test, feature = "ui-test-support"))]
impl ActivityCategory {
    fn of_tool(tool_name: &str) -> Self {
        if crate::state::is_subagent_tool(tool_name) {
            return Self::Agent;
        }
        if tool_name.starts_with("browser_") || matches!(tool_name, "web_search" | "web_fetch") {
            return Self::Web;
        }
        match tool_name {
            "read_file" | "list_dir" | "list_files" | "grep_search" | "search" | "grep"
            | "glob" | "search_context" => Self::Explore,
            "edit_file" | "write_file" => Self::Edit,
            "run_command" => Self::Command,
            "compress" | "decompress" | "activate_tools" => Self::Context,
            _ => Self::Other,
        }
    }

    fn label(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::Explore, Locale::ZhCn | Locale::ZhTw) => "探索",
            (Self::Edit, Locale::ZhCn | Locale::ZhTw) => "修改",
            (Self::Command, Locale::ZhCn | Locale::ZhTw) => "命令",
            (Self::Web, Locale::ZhCn) => "联网",
            (Self::Web, Locale::ZhTw) => "聯網",
            (Self::Agent, Locale::ZhCn) => "智能体",
            (Self::Agent, Locale::ZhTw) => "智能體",
            (Self::Context, Locale::ZhCn | Locale::ZhTw) => "上下文",
            (Self::Other, Locale::ZhCn | Locale::ZhTw) => "工具",
            (Self::Explore, _) => "Explore",
            (Self::Edit, _) => "Edit",
            (Self::Command, _) => "Run",
            (Self::Web, _) => "Web",
            (Self::Agent, _) => "Agents",
            (Self::Context, _) => "Context",
            (Self::Other, _) => "Tools",
        }
    }
}

fn process_indented(tokens: &ThemeTokens) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(TOOL_STACK_GAP))
        // Stretch consumes the available width *after* the outside guide margin.
        // A percentage width plus margin extends every nested rail past its parent.
        .self_stretch()
        .min_w(px(0.))
        .overflow_x_hidden()
        .pl(px(8.0))
        .ml(px(8.0))
        .border_l_1()
        .border_color(tokens.border_subtle.opacity(0.55))
}

// Virtualized activity rows rebuild when folded; keep keyboard ownership on the
// same disclosure rather than on the transient button or a now-hidden child.
fn process_header_focus(
    scope: u64,
    id: &str,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::FocusHandle {
    window
        .use_keyed_state(
            SharedString::from(format!("process-focus-{scope}-{id}")),
            cx,
            |_, cx| cx.focus_handle(),
        )
        .read(cx)
        .clone()
}

#[allow(clippy::too_many_arguments)]
fn process_header(
    tokens: &ThemeTokens,
    id: String,
    focus: gpui_kit::FocusHandle,
    title: String,
    preview: Option<String>,
    clock: Option<Entity<TurnClock>>,
    status: ProcessStatus,
    reduce_motion: bool,
    open: bool,
    fraction: f32,
    key: ProcessDisclosure,
    toggle: ToggleGroupFn,
) -> impl IntoElement {
    let color: gpui_kit::Hsla = gpui_kit::rgb(status.summary_ink(tokens.mode.is_dark())).into();
    let dot = div().flex_none().size(px(6.)).rounded_full().bg(color);
    // Only the model request waits between operations. Keep its pulse out
    // of settled activity groups and never move the transcript to animate it.
    let dot = if status == ProcessStatus::Retrying {
        Icons::refresh(12., color).into_any_element()
    } else if !reduce_motion && status == ProcessStatus::WaitingModel {
        let selector = format!("{id}-waiting-indicator");
        dot.debug_selector(move || selector.clone())
            .with_animation(
                SharedString::from(format!("{id}-waiting-pulse")),
                crate::motion::pulse(),
                |el, opacity| el.opacity(opacity),
            )
            .into_any_element()
    } else {
        dot.into_any_element()
    };
    let mist = tokens.is_mist();
    // Mist keeps settled work to one quiet line; only an unusual outcome earns a mark.
    let marked = !mist
        || matches!(
            status,
            ProcessStatus::Failed
                | ProcessStatus::Denied
                | ProcessStatus::Retrying
                | ProcessStatus::Approval
                | ProcessStatus::Stopped
                | ProcessStatus::Unsettled
        );
    let name = SharedString::from(title);
    let selector = format!("{id}-{status:?}");
    Button::new(SharedString::from(id))
        .ghost()
        .track_focus(&focus)
        .tab_stop(true)
        .aria_expanded(open)
        .accessibility_label(name.clone())
        .tooltip(name.clone())
        .debug_selector(move || selector.clone())
        .w_full()
        .h(px(crate::theme::CONTROL_COMPACT_PX))
        .px(px(if mist { 0. } else { 7. }))
        .rounded(px(ITEM_RADIUS))
        .when(tokens.is_steel(), |b| b.bg(tokens.hover))
        .when(!mist, |b| {
            b.border_1().border_color(if open {
                tokens.border_subtle.opacity(0.65)
            } else {
                tokens.border_subtle.opacity(0.)
            })
        })
        .when(open && !mist, |button| {
            button.bg(tokens.surface.opacity(0.75))
        })
        .on_click(move |_, window, cx| {
            window.focus(&focus, cx);
            toggle(key, !open, cx);
        })
        .child(
            div()
                .w_full()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .gap(px(7.))
                .children(mist.then(|| caret_fraction(fraction, tokens.text_muted)))
                .children(marked.then(|| {
                    div()
                        .flex_none()
                        .size(px(18.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .bg(color.opacity(0.11))
                        .child(dot)
                }))
                .child(
                    div()
                        .when(preview.is_some(), |el| el.flex_none().max_w(px(260.)))
                        .when(preview.is_none(), |el| el.flex_1())
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(tokens.ui_text(if mist { 13.5 } else { TEXT_SMALL_PX }))
                        .when(!mist, |el| el.font_weight(gpui_kit::FontWeight::MEDIUM))
                        .text_color(tokens.text_secondary)
                        .child(name),
                )
                .children(preview.map(|text| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_muted)
                        .child(SharedString::from(text))
                }))
                .children(clock.map(|clock| {
                    div()
                        .flex_none()
                        .rounded_full()
                        .px(px(6.))
                        .bg(tokens.inset_control_surface())
                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                        .text_color(tokens.text_secondary)
                        .child(clock)
                }))
                .children((!mist).then(|| caret_fraction(fraction, tokens.text_muted))),
        )
        .keyboard_focus_ring()
}

/// Plain-language account of finished tool calls, e.g. `查看了 3 个文件，搜索 1 次，用时 18 秒`.
fn work_account(
    locale: Locale,
    snapshot: &TimelineItems,
    indices: &[usize],
    elapsed_ms: Option<u128>,
) -> String {
    let mut read = std::collections::HashSet::new();
    let mut edited = std::collections::HashSet::new();
    let (mut searches, mut commands, mut others, mut spent) = (0usize, 0usize, 0usize, 0u128);
    for &index in indices {
        let TimelineItem::ToolCallCard {
            tool_name,
            summary,
            file_path,
            duration_ms,
            ..
        } = &snapshot[index]
        else {
            continue;
        };
        spent += duration_ms.unwrap_or(0);
        let target = file_path.as_deref().unwrap_or(summary.as_str());
        match tool_name.as_str() {
            "read_file" => {
                read.insert(target);
            }
            "edit_file" | "write_file" => {
                edited.insert(target);
            }
            "grep_search" | "glob" | "search" | "grep" | "web_search" => searches += 1,
            "run_command" => commands += 1,
            _ => others += 1,
        }
    }
    let (zh, tw) = (locale == Locale::ZhCn, locale == Locale::ZhTw);
    let mut parts = Vec::new();
    let mut push = |count: usize, cn: [&str; 2], hant: [&str; 2], en: [&str; 2]| {
        if count > 0 {
            parts.push(if zh {
                format!("{}{count}{}", cn[0], cn[1])
            } else if tw {
                format!("{}{count}{}", hant[0], hant[1])
            } else {
                format!("{count} {}", en[usize::from(count > 1)])
            });
        }
    };
    push(
        read.len(),
        ["查看了 ", " 个文件"],
        ["查看了 ", " 個檔案"],
        ["file read", "files read"],
    );
    push(
        searches,
        ["搜索 ", " 次"],
        ["搜尋 ", " 次"],
        ["search", "searches"],
    );
    push(
        edited.len(),
        ["修改了 ", " 个文件"],
        ["修改了 ", " 個檔案"],
        ["file edited", "files edited"],
    );
    push(
        commands,
        ["运行 ", " 条命令"],
        ["執行 ", " 條命令"],
        ["command run", "commands run"],
    );
    push(
        others,
        ["其他操作 ", " 次"],
        ["其他操作 ", " 次"],
        ["other step", "other steps"],
    );
    let seconds = elapsed_ms.unwrap_or(spent) / 1000;
    if seconds > 0 {
        let (minutes, rest) = (seconds / 60, seconds % 60);
        parts.push(match (zh || tw, minutes) {
            (true, 0) => format!("用时 {rest} 秒"),
            (true, _) => format!("用时 {minutes} 分 {rest} 秒"),
            (false, 0) => format!("{rest}s"),
            (false, _) => format!("{minutes}m {rest}s"),
        });
        if tw && let Some(last) = parts.last_mut() {
            *last = last.replace('时', "時");
        }
    }
    parts.join(if zh || tw { "，" } else { ", " })
}

/// Only the visible clock entity repaints during a quiet model/tool wait. Its
/// task is dropped with the keyed row, not kept alive by the workbench.
struct TurnClock {
    started_at: std::time::Instant,
    _tick: gpui_kit::Task<()>,
}
impl gpui_kit::Render for TurnClock {
    fn render(&mut self, _: &mut Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        div().child(format_elapsed_hms(Some(
            self.started_at.elapsed().as_millis(),
        )))
    }
}
fn visible_clock(
    key: String,
    started_at: std::time::Instant,
    window: &mut Window,
    cx: &mut App,
) -> Entity<TurnClock> {
    // The outer keyed holder is never notified: only its child label ticks.
    window
        .use_keyed_state(SharedString::from(key), cx, |_, cx| {
            cx.new(|cx: &mut gpui_kit::Context<TurnClock>| TurnClock {
                started_at,
                _tick: cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(std::time::Duration::from_secs(1))
                            .await;
                        if this.update(cx, |_, cx| cx.notify()).is_err() {
                            break;
                        }
                    }
                }),
            })
        })
        .read(cx)
        .clone()
}

fn waiting_for_model(
    phase: Option<quench_core::AgentState>,
    pending: bool,
    has_answer: bool,
) -> bool {
    phase == Some(quench_core::AgentState::Thinking) && !pending && !has_answer
}

fn process_status(
    outcome: Option<TurnOutcome>,
    phase: Option<quench_core::AgentState>,
    approval: bool,
    thinking: bool,
    pending: bool,
    has_answer: bool,
) -> ProcessStatus {
    use quench_core::AgentState;
    match (outcome, phase) {
        (Some(TurnOutcome::Completed), _) => ProcessStatus::Completed,
        (Some(TurnOutcome::Failed), _) => ProcessStatus::Failed,
        (Some(TurnOutcome::Stopped), _) => ProcessStatus::Stopped,
        (None, None | Some(AgentState::Idle)) => ProcessStatus::Unsettled,
        (None, Some(AgentState::Cancelling)) => ProcessStatus::Stopping,
        (None, Some(AgentState::AwaitingApproval)) => ProcessStatus::Approval,
        (None, Some(_)) if approval => ProcessStatus::Approval,
        (None, Some(_)) if thinking => ProcessStatus::Thinking,
        (None, p) if waiting_for_model(p, pending, has_answer) => ProcessStatus::WaitingModel,
        _ => ProcessStatus::Running,
    }
}

impl ProcessStatus {
    fn text(self, locale: Locale) -> &'static str {
        use ProcessStatus::*;
        let labels = match self {
            Retrying => return i18n::retry_step_label(locale),
            WaitingModel => [
                "Waiting for model response",
                "等待模型响应",
                "等待模型回應",
                "モデルの応答待ち",
                "모델 응답 대기 중",
                "Warte auf Modellantwort",
                "Esperando la respuesta del modelo",
                "En attente de la réponse du modèle",
                "Aguardando resposta do modelo",
            ],
            Thinking => return i18n::t(locale, TextKey::StateThinking),
            Stopping => return i18n::t(locale, TextKey::StateCancelling),
            Approval => return i18n::t(locale, TextKey::StateAwaitingApproval),
            Running => return i18n::t(locale, TextKey::StatusRunning),
            Failed => return i18n::t(locale, TextKey::StatusError),
            Completed => [
                "Completed",
                "已完成",
                "已完成",
                "完了",
                "완료됨",
                "Abgeschlossen",
                "Completado",
                "Terminé",
                "Concluído",
            ],
            Stopped => [
                "Stopped",
                "已停止",
                "已停止",
                "停止",
                "중지됨",
                "Angehalten",
                "Detenido",
                "Arrêté",
                "Interrompido",
            ],
            Unsettled => [
                "Outcome unknown",
                "结果未知",
                "結果未知",
                "結果不明",
                "결과 알 수 없음",
                "Ergebnis unbekannt",
                "Resultado desconocido",
                "Résultat inconnu",
                "Resultado desconhecido",
            ],
            Denied => [
                "Denied",
                "已拒绝",
                "已拒絕",
                "拒否",
                "거부됨",
                "Abgelehnt",
                "Denegado",
                "Refusé",
                "Negado",
            ],
        };
        labels[locale as usize]
    }
}

fn process_tool_count(locale: Locale, count: usize) -> String {
    let label = match locale {
        Locale::En if count == 1 => "tool call",
        Locale::En => "tool calls",
        Locale::ZhCn => "次工具调用",
        Locale::ZhTw => "次工具呼叫",
        Locale::Ja => "件のツール呼び出し",
        Locale::Ko => "회의 도구 호출",
        Locale::De => "Werkzeugaufrufe",
        Locale::Es => "llamadas de herramienta",
        Locale::Fr => "appels d’outils",
        Locale::PtBr => "chamadas de ferramenta",
    };
    format!("{count} {label}")
}

fn tool_state_label(locale: Locale, status: ToolCardStatus) -> &'static str {
    match status {
        ToolCardStatus::PendingApproval => ProcessStatus::Approval,
        ToolCardStatus::Running => ProcessStatus::Running,
        ToolCardStatus::Succeeded => ProcessStatus::Completed,
        ToolCardStatus::Failed => ProcessStatus::Failed,
        ToolCardStatus::Rejected => ProcessStatus::Denied,
        ToolCardStatus::Cancelled => ProcessStatus::Stopped,
    }
    .text(locale)
}

/// Avoid interpreting embedded script fences as Markdown outside the argument drawer.
fn literal_arguments(source: &str, command: bool) -> String {
    let longest = source
        .lines()
        .map(|line| line.trim_start().bytes().take_while(|b| *b == b'~').count())
        .max()
        .unwrap_or(0);
    let fence = "~".repeat((longest + 1).max(3));
    let language = if command { "text" } else { "json" };
    format!("{fence}{language}\n{source}\n{fence}")
}

fn original_command(arguments: &str) -> Option<String> {
    let mut args = serde_json::from_str::<serde_json::Value>(arguments).ok()?;
    match args.get_mut("command")?.take() {
        serde_json::Value::String(command) => Some(command),
        _ => None,
    }
}

fn command_exit_code(tool_name: &str, output: &str) -> Option<i64> {
    if tool_name != "run_command" {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(output) {
        return value.get("exit_code")?.as_i64();
    }
    output
        .trim_end()
        .lines()
        .next_back()?
        .trim()
        .strip_prefix("[exit status: ")?
        .strip_suffix(']')?
        .parse()
        .ok()
}

/// Returns a bounded trailing slice (at most `max_chars` Unicode scalar values)
/// starting on a valid UTF-8 boundary, avoiding full-string scans on large streams.
fn reasoning_tail_window(text: &str, max_chars: usize) -> (&str, bool) {
    let mut chars = text.char_indices().rev();
    if let Some((start, _)) = chars.nth(max_chars.saturating_sub(1)) {
        (&text[start..], start > 0)
    } else {
        (text, false)
    }
}

fn fit_measured_tail_excerpt(
    scope: u64,
    id: u64,
    text: &str,
    available: f32,
    text_size: f32,
    locale: Locale,
    window: &mut Window,
) -> String {
    use std::cell::RefCell;
    type ExcerptCacheKey = (u64, u64, u64, i32, Locale);
    #[derive(Default)]
    struct ExcerptCache {
        map: HashMap<ExcerptCacheKey, String>,
        order: VecDeque<ExcerptCacheKey>,
    }
    thread_local! {
        static EXCERPT_CACHE: RefCell<ExcerptCache> = RefCell::new(ExcerptCache::default());
    }
    let (tail, head_truncated) = reasoning_tail_window(text, 512);
    let width_bucket = (available / 8.0).round() as i32;
    let cache_key = (
        scope,
        id,
        fast_text_fingerprint(tail) ^ u64::from(head_truncated),
        width_bucket,
        locale,
    );
    let cached = EXCERPT_CACHE.with(|cache| cache.borrow().map.get(&cache_key).cloned());
    if let Some(hit) = cached {
        return hit;
    }
    let text_style = window.text_style();
    let font = text_style.font();
    let color = text_style.color;
    let measure = |value: &str| -> f32 {
        if value.is_empty() {
            return 0.0;
        }
        let run = gpui_kit::TextRun {
            len: value.len(),
            font: font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        f32::from(
            window
                .text_system()
                .shape_line(
                    SharedString::from(value.to_owned()),
                    px(text_size),
                    &[run],
                    None,
                )
                .width,
        )
    };
    let mut fitted = fit_excerpt(tail, |value| measure(value) <= available);
    if head_truncated && !fitted.is_empty() && !fitted.starts_with('…') {
        let with_ellipsis = format!("…{fitted}");
        if measure(&with_ellipsis) <= available {
            fitted = with_ellipsis;
        }
    }
    EXCERPT_CACHE.with(|cache| {
        let mut store = cache.borrow_mut();
        while store.order.len() >= 128 {
            if let Some(old) = store.order.pop_front() {
                store.map.remove(&old);
            }
        }
        store.order.push_back(cache_key);
        store.map.insert(cache_key, fitted.clone());
    });
    fitted
}

fn fit_excerpt(text: &str, mut fits: impl FnMut(&str) -> bool) -> String {
    let candidate = thinking_excerpt(text, 320);
    if fits(&candidate) {
        return candidate;
    }
    let content = candidate.trim_start_matches('…');
    let offsets: Vec<_> = content.char_indices().map(|(index, _)| index).collect();
    if offsets.is_empty() || !fits("…") {
        return String::new();
    }
    let mut lo = 0;
    let mut hi = offsets.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if fits(&format!("…{}", &content[offsets[mid]..])) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    offsets.get(lo).map_or_else(
        || "…".to_owned(),
        |offset| format!("…{}", &content[*offset..]),
    )
}

// The native handle supplies geometry. Only user controls change follow intent;
// layout rounding or an asynchronously growing Markdown document must not detach it.
#[derive(Clone)]
struct ProgressScroll {
    native: gpui_kit::ScrollHandle,
    follow: Rc<Cell<bool>>,
}

impl ProgressScroll {
    fn new() -> Self {
        Self {
            native: gpui_kit::ScrollHandle::new(),
            follow: Rc::new(Cell::new(true)),
        }
    }

    fn set_reader_offset(&self, offset: Point<Pixels>) {
        let end = -self.native.max_offset().y;
        let y = offset.y.clamp(end, px(0.));
        self.follow.set(y == end);
        self.native.set_offset(gpui_kit::point(offset.x, y));
    }
}

impl gpui_kit::base::ScrollbarHandle for ProgressScroll {
    fn viewport_bounds(&self) -> gpui_kit::Bounds<Pixels> {
        self.native.bounds()
    }

    fn content_size(&self) -> gpui_kit::Size<Pixels> {
        gpui_kit::base::ScrollbarHandle::content_size(&self.native)
    }

    fn offset(&self) -> Point<Pixels> {
        self.native.offset()
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        self.set_reader_offset(offset);
    }
}

/// Each expanded provider-progress row owns an incremental Markdown document,
/// distinct from the final answer even when the two share a timeline item ID.
struct ProgressDocument {
    row: std::sync::Weak<TimelineItem>,
    state: Entity<TextViewState>,
    scroll: ProgressScroll,
    last_push: Cell<Option<std::time::Instant>>,
    last_active: Cell<bool>,
    pending_text: Rc<RefCell<Option<String>>>,
    flush_scheduled: Rc<Cell<bool>>,
}

fn live_progress_view(
    scope: u64,
    id: crate::state::ItemId,
    row: &Arc<TimelineItem>,
    text: &str,
    active: bool,
    window: &mut Window,
    cx: &mut App,
) -> (Entity<TextViewState>, ProgressScroll) {
    let now = cx.background_executor().now();
    let doc = window.use_keyed_state(
        SharedString::from(format!("reported-progress-{scope}-{id}")),
        cx,
        |_, cx| ProgressDocument {
            row: Arc::downgrade(row),
            state: cx.new(|cx| {
                let motion = reply_text_motion(active, cx.reduce_motion());
                if active && text.len() <= 2048 && !motion.stream_fade().is_zero() {
                    let mut view = TextViewState::markdown("", cx).motion(motion);
                    view.push_str(text, cx);
                    view
                } else {
                    TextViewState::markdown(text, cx).motion(motion)
                }
            }),
            scroll: ProgressScroll::new(),
            last_push: Cell::new(Some(now)),
            last_active: Cell::new(active),
            pending_text: Rc::new(RefCell::new(None)),
            flush_scheduled: Rc::new(Cell::new(false)),
        },
    );
    let mut deferred = false;
    let needs_sync = {
        let current = doc.read(cx);
        current.row.as_ptr() != Arc::as_ptr(row) || current.last_active.get() != active
    };
    if needs_sync {
        let min_interval = live_progress_min_interval(text, active);
        let can_defer = {
            let current = doc.read(cx);
            active
                && current.last_active.get()
                && current
                    .last_push
                    .get()
                    .is_some_and(|prev| now.saturating_duration_since(prev) < min_interval)
        };
        if can_defer {
            deferred = true;
            let (pending, scheduled, state_weak, scroll, elapsed) = {
                let current = doc.read(cx);
                let elapsed = current
                    .last_push
                    .get()
                    .map_or(min_interval, |prev| now.saturating_duration_since(prev));
                (
                    current.pending_text.clone(),
                    current.flush_scheduled.clone(),
                    current.state.downgrade(),
                    current.scroll.clone(),
                    elapsed,
                )
            };
            *pending.borrow_mut() = Some(text.to_owned());
            doc.update(cx, |doc, _| {
                doc.row = Arc::downgrade(row);
            });
            if !scheduled.replace(true) {
                let wait = min_interval.saturating_sub(elapsed);
                let doc_weak = doc.downgrade();
                cx.spawn(async move |cx| {
                    cx.background_executor().timer(wait).await;
                    scheduled.set(false);
                    let Some(latest) = pending.borrow_mut().take() else {
                        return;
                    };
                    let flushed_at = cx.background_executor().now();
                    let _ = state_weak.update(cx, |view, cx| {
                        view.set_text(&latest, cx);
                        cx.notify();
                    });
                    let _ = doc_weak.update(cx, |doc, _| {
                        doc.last_push.set(Some(flushed_at));
                    });
                    if scroll.follow.get() {
                        scroll.native.scroll_to_bottom();
                    }
                })
                .detach();
            }
        } else {
            doc.update(cx, |doc, cx| {
                *doc.pending_text.borrow_mut() = None;
                doc.state.update(cx, |view, cx| {
                    view.set_motion(reply_text_motion(active, cx.reduce_motion()));
                    view.set_text(text, cx);
                    cx.notify();
                });
                doc.row = Arc::downgrade(row);
                doc.last_push.set(Some(now));
                doc.last_active.set(active);
            });
        }
    }
    let doc = doc.read(cx);
    // Apply follow on the next layout, even if the current geometry has not
    // caught up with the async parse. Never move a detached or completed pane.
    if active && !deferred && doc.scroll.follow.get() {
        doc.scroll.native.scroll_to_bottom();
    }
    let state = doc.state.clone();
    let scroll = doc.scroll.clone();
    paint_stream_glyphs(&state, text, active, window, cx);
    (state, scroll)
}

fn render_thinking_row(
    item: &TimelineItem,
    index: usize,
    active: bool,
    ctx: &TimelineRenderCtx<'_>,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyElement {
    let keyboard_controls = window.last_input_was_keyboard();
    let TimelineItem::AssistantMessage { id, reasoning, .. } = item else {
        return div().into_any_element();
    };
    let id = *id;
    let tokens = ctx.tokens;
    let key = ProcessDisclosure::Thinking(id);
    let default_open = if ctx.display.follow_live_items {
        active
    } else {
        !ctx.auto_collapse_thinking
    };
    let open =
        ctx.show_thinking && (ctx.reveal == Some(index) || ctx.disclosure_open(key, default_open));
    let is_fresh = ctx.is_fresh_item(id);
    let motion = ctx.sample_disclosure_entering(
        &format!("thinking-{id}"),
        open,
        is_fresh && active,
        window,
        cx,
    );
    let color = if active {
        tokens.status_running
    } else {
        tokens.text_secondary
    };
    let title = i18n::t(
        ctx.locale,
        if active {
            TextKey::ThinkingActive
        } else {
            TextKey::ThinkingDoneLabel
        },
    );
    // While thinking is actively streaming, retain its `ProgressDocument` entity across
    // manual fold/unfold toggles so re-expanding never destroys or synchronously re-parses
    // the entire Markdown AST on the UI thread (eliminates the fold/unfold hitch).
    // Once finished (`!active`), collapsing drops the entity to keep memory bounded.
    let _retained_live_doc = (active && ctx.show_thinking).then(|| {
        let row_handle = ctx
            .snapshot
            .row_handle(index)
            .expect("rendered progress row");
        window.use_keyed_state(
            SharedString::from(format!("reported-progress-{}-{id}", ctx.motion_scope)),
            cx,
            |_, cx| ProgressDocument {
                row: Arc::downgrade(row_handle),
                state: cx.new(|cx| {
                    let motion = reply_text_motion(active, cx.reduce_motion());
                    if active && reasoning.len() <= 2048 && !motion.stream_fade().is_zero() {
                        let mut view = TextViewState::markdown("", cx).motion(motion);
                        view.push_str(reasoning, cx);
                        view
                    } else {
                        TextViewState::markdown(reasoning, cx).motion(motion)
                    }
                }),
                scroll: ProgressScroll::new(),
                last_push: Cell::new(None),
                last_active: Cell::new(active),
                pending_text: Rc::new(RefCell::new(None)),
                flush_scheduled: Rc::new(Cell::new(false)),
            },
        )
    });
    let excerpt = if ctx.show_thinking && !open {
        let text_style = window.text_style();
        let font = text_style.font();
        let title_width = {
            use std::cell::RefCell;
            type TitleWidthEntry = ((&'static str, gpui_kit::SharedString, u32), f32);
            thread_local! {
                static TITLE_WIDTH_CACHE: RefCell<Vec<TitleWidthEntry>> =
                    const { RefCell::new(Vec::new()) };
            }
            let key = (title, font.family.clone(), TEXT_SMALL_PX.to_bits());
            let cached = TITLE_WIDTH_CACHE.with(|cache| {
                cache
                    .borrow()
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, w)| *w)
            });
            cached.unwrap_or_else(|| {
                let run = gpui_kit::TextRun {
                    len: title.len(),
                    font,
                    color: tokens.text_muted,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let width = f32::from(
                    window
                        .text_system()
                        .shape_line(SharedString::from(title), px(TEXT_SMALL_PX), &[run], None)
                        .width,
                );
                TITLE_WIDTH_CACHE.with(|cache| {
                    let mut cache = cache.borrow_mut();
                    if cache.len() >= 32 {
                        cache.clear();
                    }
                    cache.push((key, width));
                });
                width
            })
        };
        // Subtract both disclosure rails and the button chrome from the reading column.
        let available = (ctx.content_width - 108.0 - title_width).max(0.0);
        // Pace collapsed live reasoning excerpts left-to-right, line-by-line so they never
        // snap forward by an entire sentence or multiple lines in a single frame.
        let excerpt_pacer = window
            .use_keyed_state(
                SharedString::from(format!("thinking-excerpt-pacer-{}-{id}", ctx.motion_scope)),
                cx,
                |_, _| Rc::new(RefCell::new(StreamRevealPacer::default())),
            )
            .read(cx)
            .clone();
        let now = cx.background_executor().now();
        let (paced_reasoning, excerpt_catching_up) =
            excerpt_pacer
                .borrow_mut()
                .advance(reasoning, active, cx.reduce_motion(), now);
        if excerpt_catching_up {
            window.request_animation_frame();
        }
        fit_measured_tail_excerpt(
            ctx.motion_scope,
            id,
            paced_reasoning,
            available,
            TEXT_SMALL_PX,
            ctx.locale,
            window,
        )
    } else {
        String::new()
    };
    let row = if ctx.show_thinking {
        let toggle = ctx.toggle_group.clone();
        let spill = (!excerpt.is_empty()).then(|| {
            Label::new(SharedString::from(excerpt))
                .id(SharedString::from(format!("thinking-excerpt-{id}")))
                .w_full()
                .min_w(px(0.))
                .line_height(px(18.))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_muted)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
        });
        action_button(
            keyboard_controls,
            SharedString::from(format!("thinking-header-{id}")),
        )
        .ghost()
        .small()
        .tab_stop(true)
        .toggled(open)
        .aria_expanded(open)
        .w_full()
        .min_w(px(0.))
        .max_w_full()
        .h(px(TOOL_ROW_HEIGHT))
        .overflow_hidden()
        .debug_selector(|| format!("timeline-thinking-{id}"))
        .accessibility_label(title)
        .on_click(move |_, _, cx| toggle(key, !open, cx))
        .child(
            div()
                .w_full()
                .h_full()
                .overflow_hidden()
                .min_w(px(0.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(7.))
                .child(
                    div()
                        .flex_none()
                        .size(px(20.))
                        .rounded(px(6.))
                        .bg(tokens.accent_tint)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(if active && !cx.reduce_motion() {
                            div()
                                .flex_none()
                                .child(Icons::sparkles(13., tokens.accent))
                                .with_animation(
                                    SharedString::from(format!("thinking-sparkle-pulse-{id}")),
                                    crate::motion::pulse(),
                                    |el, opacity| el.opacity(opacity),
                                )
                                .into_any_element()
                        } else {
                            Icons::sparkles(13., tokens.accent).into_any_element()
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(color)
                        .child(title),
                )
                .child(
                    div()
                        .flex_1()
                        .h(px(18.))
                        .debug_selector(|| format!("timeline-excerpt-{id}"))
                        .min_w(px(0.))
                        .overflow_hidden()
                        .children(spill),
                )
                .child(
                    div()
                        .flex_none()
                        .child(caret_fraction(motion.fraction, tokens.text_muted)),
                ),
        )
        .into_any_element()
    } else {
        // A hidden live thought exposes only status, never an excerpt or body.
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(7.))
            .children(active.then(|| {
                if !cx.reduce_motion() {
                    div()
                        .flex_none()
                        .child(Icons::sparkles(13., color))
                        .with_animation(
                            SharedString::from(format!("thinking-hidden-pulse-{id}")),
                            crate::motion::pulse(),
                            |el, opacity| el.opacity(opacity),
                        )
                        .into_any_element()
                } else {
                    Icons::sparkles(13., color).into_any_element()
                }
            }))
            .children(active.then(|| {
                Label::new(title)
                    .id(SharedString::from(format!("thinking-status-{id}")))
                    .text_size(px(TEXT_SMALL_PX))
                    .text_color(color)
            }))
            .into_any_element()
    };
    let body = open.then(|| {
        let (document, scroll) = live_progress_view(
            ctx.motion_scope,
            id,
            ctx.snapshot
                .row_handle(index)
                .expect("rendered progress row"),
            reasoning,
            active,
            window,
            cx,
        );
        let owner = ctx.scroller.clone();
        let keyboard = scroll.clone();
        let focus = window
            .use_keyed_state(
                SharedString::from(format!("progress-focus-{}-{id}", ctx.motion_scope)),
                cx,
                |_, cx| cx.focus_handle(),
            )
            .read(cx)
            .clone();
        let pane = div()
            .id(SharedString::from(format!("thinking-body-{id}")))
            .debug_selector(move || format!("timeline-thinking-viewport-{id}"))
            .w_full()
            .min_w(px(0.))
            .max_h(px(240.0))
            .overflow_y_scroll()
            .track_scroll(&scroll.native)
            .track_focus(&focus)
            .tab_index(0)
            .on_key_down(move |event, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                let offset = keyboard.native.offset();
                let max = keyboard.native.max_offset().y;
                let page = keyboard.native.bounds().size.height;
                let y = match event.keystroke.key.as_str() {
                    "home" => px(0.),
                    "end" => -max,
                    "pageup" => offset.y + page,
                    "pagedown" => offset.y - page,
                    "up" => offset.y + px(24.),
                    "down" => offset.y - px(24.),
                    _ => return,
                };
                keyboard.set_reader_offset(gpui_kit::point(offset.x, y));
                window.refresh();
                cx.stop_propagation();
            })
            .child(
                attach_text_copy_handlers(
                    div()
                        .id(("timeline-thinking-copy", id))
                        .debug_selector(move || format!("timeline-thinking-content-{id}"))
                        .w_full()
                        .min_w(px(0.))
                        .flex_none()
                        .pr(px(12.)),
                    ctx.text_menu.clone(),
                    reasoning.to_owned(),
                    Some(document.downgrade()),
                    format!("thinking-msg-{id}"),
                )
                .child(
                    TextView::new(&document)
                        .motion(reply_text_motion(active, cx.reduce_motion()))
                        .style(ctx.rich_style.clone())
                        .selectable(true)
                        .selection_format(SelectionFormat::Source)
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary),
                ),
            );
        // Give this pane wheel ownership inside the virtualized transcript, as for
        // tool output. Keep its scrollbar outside the moving Markdown content.
        process_indented(tokens)
            .relative()
            .child(
                gpui_kit::base::ScrollBounce::new(("thinking-wheel", id), &scroll, pane)
                    .enabled(false)
                    .on_scroll(move |_, cx| owner.read(cx).cancel_wheel()),
            )
            .child(
                gpui_kit::base::Scrollbar::vertical(&scroll)
                    .id(("thinking-scrollbar", id))
                    .mode(gpui_kit::base::ScrollbarMode::Always),
            )
            .into_any_element()
    });
    let wrapper = div()
        .relative()
        .w_full()
        .flex()
        .flex_col()
        .rounded(px(ITEM_RADIUS))
        .child(row)
        .children(motion.body(body, 4.0, Some(tokens.border_subtle), 8.0));
    if !cx.reduce_motion() && is_fresh {
        let accent = tokens.accent;
        wrapper
            .with_animation(
                ElementId::Name(format!("thinking-row-in-{}-{id}", ctx.motion_scope).into()),
                crate::motion::enter(260),
                move |el, p| {
                    el.top(px(crate::motion::slide_up(p, 12.0)))
                        .opacity(crate::motion::disclosure_opacity(p))
                        .bg(accent.opacity(0.10 * crate::motion::send_bubble_glow(p)))
                },
            )
            .into_any_element()
    } else {
        wrapper.into_any_element()
    }
}

/// Local activity never waits on the *next* provider request. A pending step
/// takes precedence over already finished steps. Once all have settled, show
/// the outcome of the last displayed step, retaining earlier issue counts.
fn activity_status(
    steps: impl IntoIterator<Item = ProcessStatus>,
    phase: Option<quench_core::AgentState>,
) -> ProcessStatus {
    use ProcessStatus::*;
    let mut settled = Unsettled;
    let mut pending = None;
    for step in steps {
        match step {
            Approval => pending = Some(Approval),
            Running if pending != Some(Approval) => pending = Some(Running),
            Thinking if pending.is_none() => pending = Some(Thinking),
            Running | Thinking => {}
            _ => settled = step,
        }
    }
    match (pending, phase) {
        (None, _) => settled,
        (Some(_), None | Some(quench_core::AgentState::Idle)) => Unsettled,
        (Some(_), Some(quench_core::AgentState::Cancelling)) => Stopping,
        (Some(status), _) => status,
    }
}

fn part_group_status(
    parts: &[ProcessPart],
    snapshot: &TimelineItems,
    active_thinking: Option<usize>,
    phase: Option<quench_core::AgentState>,
) -> ProcessStatus {
    activity_status(
        parts.iter().map(|part| match *part {
            ProcessPart::Tool(i) => match &snapshot[i] {
                TimelineItem::ToolCallCard {
                    status,
                    tool_name,
                    output,
                    ..
                } => match cached_display_tool_status(snapshot, i, *status, tool_name, output) {
                    ToolCardStatus::PendingApproval => ProcessStatus::Approval,
                    ToolCardStatus::Running => ProcessStatus::Running,
                    ToolCardStatus::Succeeded => ProcessStatus::Completed,
                    ToolCardStatus::Failed => ProcessStatus::Failed,
                    ToolCardStatus::Rejected => ProcessStatus::Denied,
                    ToolCardStatus::Cancelled => ProcessStatus::Stopped,
                },
                _ => ProcessStatus::Unsettled,
            },
            ProcessPart::Thinking(i) if active_thinking == Some(i) => ProcessStatus::Thinking,
            _ => ProcessStatus::Completed,
        }),
        phase,
    )
}

/// Merges consecutive settled (`Completed`) non-narration, non-delegation activity batches
/// into a single compact summary row (PI-Desktop work-log style), so a running turn never
/// stacks a wall of separate `已完成 · ...` bars above the active step. Errors, approvals,
/// live steps, narration, and manually toggled groups remain separate.
fn consolidate_settled_activity_parts(
    raw_parts: &[Vec<ProcessPart>],
    snapshot: &TimelineItems,
    phase: Option<quench_core::AgentState>,
    active_thinking: Option<usize>,
    disclosures: &std::collections::HashMap<ProcessDisclosure, bool>,
) -> Vec<Vec<ProcessPart>> {
    let mut merged: Vec<Vec<ProcessPart>> = Vec::with_capacity(raw_parts.len());
    let mut last_can_merge = false;

    for part in raw_parts {
        if part.is_empty() {
            continue;
        }
        let is_narration = matches!(part.as_slice(), [ProcessPart::Narration(_)]);
        let is_delegation = part.first().is_some_and(|p| p.is_delegation(snapshot));
        let first_id = snapshot[part[0].index()].id();
        let manually_toggled = disclosures.contains_key(&ProcessDisclosure::Activity(first_id))
            || part.iter().any(|p| {
                let id = snapshot[p.index()].id();
                disclosures.get(&ProcessDisclosure::Thinking(id)) == Some(&true)
                    || disclosures.get(&ProcessDisclosure::Detail(id)) == Some(&true)
            });
        let can_merge = !is_narration
            && !is_delegation
            && !manually_toggled
            && part_group_status(part, snapshot, active_thinking, phase)
                == ProcessStatus::Completed;

        if can_merge
            && last_can_merge
            && let Some(prev) = merged.last_mut()
        {
            prev.extend_from_slice(part);
        } else {
            merged.push(part.clone());
            last_can_merge = can_merge;
        }
    }
    merged
}

fn render_activity_group(
    parts: &[ProcessPart],
    _phase: Option<quench_core::AgentState>,
    active_thinking: Option<usize>,
    _auto_open: bool,
    ctx: &TimelineRenderCtx<'_>,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyElement {
    let snapshot = ctx.snapshot;
    let locale = ctx.locale;
    let tokens = ctx.tokens;
    let first_id = snapshot[parts[0].index()].id();
    let indices: Vec<_> = parts
        .iter()
        .filter_map(|part| {
            if let ProcessPart::Tool(i) = part {
                Some(*i)
            } else {
                None
            }
        })
        .collect();
    // While a Mist turn runs, finished steps shrink to one line that opens on demand.
    if tokens.is_mist()
        && ctx.process_running
        && !indices.is_empty()
        && active_thinking.is_none()
        && !parts[0].is_delegation(snapshot)
        && part_group_status(parts, snapshot, None, _phase) == ProcessStatus::Completed
    {
        let key = ProcessDisclosure::Activity(first_id);
        let open = ctx.disclosure_open(key, false);
        let header_id = format!("mist-work-{first_id}");
        let focus = process_header_focus(ctx.motion_scope, &header_id, window, cx);
        let motion = ctx.sample_disclosure(&header_id, open, window, cx);
        let rows = open.then(|| {
            let mut rows = div()
                .w_full()
                .flex()
                .flex_col()
                .pl(px(20.))
                .gap(px(TOOL_STACK_GAP));
            for part in parts {
                rows = rows.child(match *part {
                    ProcessPart::Thinking(i) => {
                        render_thinking_row(&snapshot[i], i, false, ctx, window, cx)
                            .into_any_element()
                    }
                    ProcessPart::Tool(i) => {
                        render_tool_step(&snapshot[i], i, ctx, window, cx).into_any_element()
                    }
                    ProcessPart::Narration(i) | ProcessPart::Compacted(i) => {
                        render_item(&snapshot[i], i, ctx, window, cx).into_any_element()
                    }
                });
            }
            rows.into_any_element()
        });
        return div()
            .w_full()
            .flex()
            .flex_col()
            .child(process_header(
                tokens,
                header_id,
                focus,
                work_account(locale, snapshot, &indices, None),
                None,
                None,
                ProcessStatus::Completed,
                cx.reduce_motion(),
                open,
                motion.fraction,
                key,
                ctx.toggle_group.clone(),
            ))
            .children(motion.body_with_rows(rows, 2., None, 0., parts.len()))
            .into_any_element();
    }
    // Layer 2 in-turn activity group folding has been removed: every thinking,
    // tool, compaction, and subagent row renders directly inside Layer 1's turn fold.
    let mut body = div().w_full().flex().flex_col().gap(px(TOOL_STACK_GAP));
    for part in parts {
        match *part {
            ProcessPart::Thinking(i) => {
                body = body.child(render_thinking_row(
                    &snapshot[i],
                    i,
                    active_thinking == Some(i),
                    ctx,
                    window,
                    cx,
                ))
            }
            ProcessPart::Tool(i) => {
                body = body.child(render_tool_step(&snapshot[i], i, ctx, window, cx))
            }
            ProcessPart::Compacted(i) => {
                body = body.child(render_item(&snapshot[i], i, ctx, window, cx))
            }
            ProcessPart::Narration(_) => {}
        }
    }
    let mut body = div().flex().flex_col().gap(px(4.)).w_full().child(body);

    // Inline subagent topology: one row per worker so fan-out is visible in the flow.
    let workers = subagent_workers(snapshot, &indices);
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
                    .with_animation(
                        SharedString::from(format!("subagent-dot-pulse-{first_id}-{w_idx}")),
                        crate::motion::pulse(),
                        |el, p| el.opacity(p),
                    )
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
        body = body.child(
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

    body.into_any_element()
}

/// A bounded, plain-text excerpt of a *sent* prompt. The source is immutable and the
/// preview is never passed to Markdown, tool calls, clipboard, edit, or model input.
fn long_prompt_preview(source: &str) -> Option<&str> {
    use unicode_segmentation::UnicodeSegmentation as _;
    if !crate::state::is_long_prompt(source) {
        return None;
    }
    // Bound grapheme scanning itself: a pasted pathological combining sequence can
    // be a single enormous grapheme. Discard the last cluster of a sliced prefix
    // since it may continue across the slice, including a ZWJ or combining mark.
    let mut bytes = source.len().min(2048);
    while !source.is_char_boundary(bytes) {
        bytes -= 1;
    }
    let prefix = &source[..bytes];
    let mut end = 0;
    let mut lines = 1;
    for (start, grapheme) in prefix.grapheme_indices(true).take(240) {
        let next = start + grapheme.len();
        if next == bytes && bytes < source.len() {
            break;
        }
        if matches!(grapheme, "\n" | "\r\n" | "\r") {
            if lines == 4 {
                break;
            }
            lines += 1;
        }
        end = next;
    }
    Some(source[..end].trim_end())
}

/// Dispatches one non-tool timeline row to its specialised renderer.
fn render_item(
    item: &TimelineItem,
    index: usize,
    ctx: &TimelineRenderCtx<'_>,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyElement {
    let keyboard_controls = window.last_input_was_keyboard();
    let locale = ctx.locale;
    let body_px = TEXT_BODY_PX * ctx.typography.prompt;
    let toggle = ctx.toggle.clone();
    let copy = ctx.copy.clone();
    let on_code_copied = ctx.on_code_copied.clone();
    let copied_code_key = ctx.copied_code_key.map(str::to_string);
    let tokens = ctx.tokens;
    let rich_style = ctx.rich_style.clone();

    match item {
        TimelineItem::UserMessage { id, text, images }
        | TimelineItem::Supplement {
            id, text, images, ..
        } => {
            let supplement = matches!(item, TimelineItem::Supplement { .. });
            let id = *id;
            let (raw_body_text, attached_files) = split_prompt_attachments(text);
            let (body_cow, conv_refs) = split_conversation_references(raw_body_text, locale);
            let body_text = body_cow.as_ref();
            let has_files = !attached_files.is_empty();
            let has_conv_refs = !conv_refs.is_empty();
            let image_count = images.len();
            let has_images = image_count != 0;
            let image_label = format!(
                "{} {}",
                image_count,
                i18n::t(locale, TextKey::AttachImageCount)
            );
            let mut thumbnails = div()
                .flex()
                .flex_wrap()
                .justify_end()
                .items_center()
                .gap(px(6.))
                .max_w(px(620.));
            let (thumb_w, thumb_h, thumb_r) = if image_count == 1 {
                (220., 148., 12.)
            } else {
                (108., 84., 10.)
            };
            for (position, url) in images.iter().enumerate() {
                let url = url.clone();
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
                let hover_border = tokens.accent.opacity(0.55);
                let tile = div()
                    .id(key)
                    .debug_selector(move || format!("user-image-{id}-{position}"))
                    .max_w_full()
                    .rounded(px(thumb_r))
                    .overflow_hidden()
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .bg(tokens.surface_deep)
                    .hover(move |s| s.border_color(hover_border));
                let fallback_color = tokens.text_muted;
                let tile = if let Some(img) = cache.read(cx).1.clone() {
                    tile.cursor_pointer()
                        .child(
                            gpui_kit::img(img)
                                .object_fit(gpui_kit::ObjectFit::Cover)
                                .with_fallback(move || {
                                    div()
                                        .w(px(thumb_w))
                                        .h(px(thumb_h))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(TEXT_SMALL_PX))
                                        .text_color(fallback_color)
                                        .child(i18n::t(locale, TextKey::ImagePreviewFailed))
                                        .into_any_element()
                                })
                                .w(px(thumb_w))
                                .h(px(thumb_h))
                                .max_w_full(),
                        )
                        .on_click(move |_, _, cx| open(url.to_string(), cx))
                } else {
                    tile.flex()
                        .items_center()
                        .gap(px(4.))
                        .px(px(10.))
                        .py(px(8.))
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_muted)
                        .child(Icons::paperclip(14., tokens.text_muted))
                        .child(i18n::t(locale, TextKey::ImagePreviewFailed))
                };
                thumbnails = thumbnails.child(tile);
            }
            let mut file_cards = div()
                .flex()
                .flex_wrap()
                .justify_end()
                .gap(px(6.))
                .max_w(px(620.));
            for (file_idx, raw_path) in attached_files.iter().enumerate() {
                let (file_name, ext_opt, parent_opt) = attachment_display_parts(raw_path);
                let tint = match ext_opt.as_deref() {
                    Some("MD" | "TXT" | "LOG" | "CSV") => tokens.accent,
                    Some("RS" | "TS" | "TSX" | "JS" | "JSX" | "PY" | "VUE" | "GO" | "JAVA") => {
                        tokens.status_ok
                    }
                    Some("PDF" | "DOC" | "DOCX" | "XLS" | "XLSX" | "PPT" | "PPTX") => {
                        tokens.status_approval
                    }
                    _ => tokens.text_secondary,
                };
                let subtitle = match (ext_opt.as_deref(), parent_opt.as_deref()) {
                    (Some(ext), Some(parent)) => format!("{ext} · {parent}"),
                    (Some(ext), None) => ext.to_owned(),
                    (None, Some(parent)) => parent.to_owned(),
                    (None, None) => String::new(),
                };
                let full_path = (*raw_path).to_owned();
                let tip_path = SharedString::from(full_path.clone());
                let open_cb = ctx.on_open_file_link.clone();
                let chip_hover = tokens.tile_hover;
                let border_hover = tokens.accent.opacity(0.45);
                let mut meta_col = div().flex().flex_col().min_w(px(0.)).max_w(px(280.)).child(
                    Label::new(SharedString::from(file_name))
                        .id(SharedString::from(format!(
                            "user-attach-name-{id}-{file_idx}"
                        )))
                        .min_w(px(0.))
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .overflow_hidden()
                        .text_size(px(12.5))
                        .line_height(px(16.))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(tokens.text_primary),
                );
                if !subtitle.is_empty() {
                    meta_col = meta_col.child(
                        Label::new(SharedString::from(subtitle))
                            .id(SharedString::from(format!(
                                "user-attach-sub-{id}-{file_idx}"
                            )))
                            .min_w(px(0.))
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .text_size(px(TEXT_MICRO_PX))
                            .line_height(px(14.))
                            .text_color(tokens.text_muted),
                    );
                }
                file_cards = file_cards.child(
                    div()
                        .id(SharedString::from(format!("user-attach-{id}-{file_idx}")))
                        .debug_selector(move || format!("user-attach-{id}-{file_idx}"))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(9.))
                        .max_w(px(340.))
                        .min_w(px(0.))
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(11.))
                        .bg(tokens.surface_deep)
                        .border_1()
                        .border_color(tokens.border_subtle)
                        .hover(move |s| s.bg(chip_hover).border_color(border_hover))
                        .cursor_pointer()
                        .tooltip(move |w, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(tip_path.clone())
                                .build(w, cx)
                        })
                        .on_click(move |_, window, cx| open_cb(full_path.clone(), None, window, cx))
                        .child(
                            div()
                                .flex_none()
                                .w(px(28.))
                                .h(px(28.))
                                .rounded(px(7.))
                                .bg(tint.opacity(0.14))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(Icons::file(14., tint)),
                        )
                        .child(meta_col),
                );
            }
            let ref_subtitle = match locale {
                Locale::ZhCn => "引用会话",
                Locale::ZhTw => "引用對話",
                Locale::Ja => "参照した会話",
                Locale::Ko => "참조된 대화",
                Locale::De => "Referenzierter Chat",
                Locale::Es => "Conversación citada",
                Locale::Fr => "Conversation citée",
                Locale::PtBr => "Conversa citada",
                Locale::En => "Referenced chat",
            };
            let mut ref_cards = div()
                .flex()
                .flex_wrap()
                .justify_end()
                .gap(px(6.))
                .max_w(px(620.));
            for (ref_idx, chip) in conv_refs.iter().enumerate() {
                let display_title = if chip.title.is_empty() {
                    ref_subtitle.to_owned()
                } else {
                    chip.title.clone()
                };
                let tip_text = SharedString::from(match &chip.id {
                    Some(ref_id) => format!("{ref_subtitle}: {display_title} · {ref_id}"),
                    None => format!("{ref_subtitle}: {display_title}"),
                });
                let chip_hover = tokens.tile_hover;
                let border_hover = tokens.accent.opacity(0.45);
                let meta_col = div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.))
                    .max_w(px(280.))
                    .child(
                        Label::new(SharedString::from(display_title))
                            .id(SharedString::from(format!(
                                "user-conv-ref-name-{id}-{ref_idx}"
                            )))
                            .min_w(px(0.))
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .text_size(px(12.5))
                            .line_height(px(16.))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(tokens.text_primary),
                    )
                    .child(
                        Label::new(SharedString::from(ref_subtitle))
                            .id(SharedString::from(format!(
                                "user-conv-ref-sub-{id}-{ref_idx}"
                            )))
                            .min_w(px(0.))
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .text_size(px(TEXT_MICRO_PX))
                            .line_height(px(14.))
                            .text_color(tokens.text_muted),
                    );
                ref_cards = ref_cards.child(
                    div()
                        .id(SharedString::from(format!("user-conv-ref-{id}-{ref_idx}")))
                        .debug_selector(move || format!("user-conv-ref-{id}-{ref_idx}"))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(9.))
                        .max_w(px(340.))
                        .min_w(px(0.))
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(11.))
                        .bg(tokens.surface_deep)
                        .border_1()
                        .border_color(tokens.border_subtle)
                        .hover(move |s| s.bg(chip_hover).border_color(border_hover))
                        .tooltip(move |w, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(tip_text.clone())
                                .build(w, cx)
                        })
                        .child(
                            div()
                                .flex_none()
                                .w(px(28.))
                                .h(px(28.))
                                .rounded(px(7.))
                                .bg(tokens.accent.opacity(0.14))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(Icons::layers(14., tokens.accent)),
                        )
                        .child(meta_col),
                );
            }
            let source_row = ctx
                .snapshot
                .row_handle(index)
                .expect("rendered user message")
                .clone();
            let copy_action = copy.clone();
            let preview = long_prompt_preview(body_text);
            let fold = ProcessDisclosure::UserPrompt(id);
            let expanded = ctx.disclosure_open(fold, false);
            let toggle = ctx.toggle_group.clone();
            let line_height = px(16. * tokens.reading_line() * ctx.typography.prompt);
            let animate_send = !cx.reduce_motion() && ctx.fresh_sent_item_id == Some(id);
            // Treat `Supplement` as a first-class user bubble with identical styling and alignment.
            let base_border = tokens.accent.opacity(0.10);
            let accent_color = tokens.accent;
            let has_attachments_strip = has_images || has_files || has_conv_refs;
            let has_body = !body_text.is_empty();
            let (user_md, user_doc, _) =
                ctx.message_markdown_paced_doc(index, id, body_text, window, cx);
            let bubble_core = attach_text_copy_handlers(
                div()
                    .id(("user-bubble-copy", id))
                    .debug_selector(move || format!("user-bubble-{index}")),
                ctx.text_menu.clone(),
                body_text.to_owned(),
                Some(user_doc.downgrade()),
                format!("user-msg-{id}"),
            )
            .flex()
            .flex_col()
            .gap(px(4.0))
            .max_w(px(620.0))
            .min_w_0()
            .when(preview.is_some(), |el| el.w_full())
            .px(px(if tokens.column_width < 440. {
                10.
            } else if tokens.is_mist() {
                15.
            } else {
                14.
            }))
            .py(px(if tokens.column_width < 440. {
                6.
            } else if tokens.is_mist() {
                9.
            } else {
                8.
            }))
            .rounded(px(if preview.is_some() {
                CARD_RADIUS
            } else if tokens.is_steel() {
                16.0
            } else {
                USER_BUBBLE_RADIUS
            }))
            .when(tokens.is_mist(), |bubble| bubble.rounded(px(16.)))
            .when(!tokens.is_mist(), |bubble| {
                bubble.rounded_br(px(if tokens.is_steel() { 5. } else { 6. }))
            })
            .border_1()
            .border_color(if tokens.is_mist() {
                tokens.user_bubble
            } else {
                base_border
            })
            .bg(tokens.user_bubble)
            .when(preview.is_some(), |el| {
                let label = i18n::t(
                    locale,
                    if expanded {
                        TextKey::PromptCollapse
                    } else {
                        TextKey::PromptExpand
                    },
                );
                let focus = window
                    .use_keyed_state(
                        SharedString::from(format!("user-prompt-focus-{}-{id}", ctx.motion_scope)),
                        cx,
                        |_, cx| cx.focus_handle(),
                    )
                    .read(cx)
                    .clone();
                el.child(
                    div().flex().items_center().child(
                        action_button(
                            keyboard_controls,
                            SharedString::from(format!("user-prompt-toggle-{id}")),
                        )
                        .debug_selector(move || format!("user-prompt-toggle-{id}"))
                        .xsmall()
                        .ghost()
                        .track_focus(&focus)
                        .tab_stop(true)
                        .aria_expanded(expanded)
                        .accessibility_label(label)
                        .label(label)
                        .on_click(move |_, window, cx| {
                            window.focus(&focus, cx);
                            toggle(fold, !expanded, cx);
                        }),
                    ),
                )
            })
            .when_some(preview.filter(|_| !expanded), |el, prefix| {
                el.child(
                    div()
                        .debug_selector(move || format!("user-prompt-preview-{id}"))
                        .min_w_0()
                        .max_w_full()
                        .line_clamp(4)
                        .max_h(line_height * 4.)
                        .text_size(px(body_px))
                        .line_height(line_height)
                        .text_color(tokens.text_primary)
                        .child(SharedString::from(format!("{prefix}\u{2026}"))),
                )
            })
            .when(has_body && (preview.is_none() || expanded), |el| {
                el.child(
                    div()
                        .debug_selector(move || format!("user-prompt-full-{id}"))
                        .text_size(px(body_px))
                        .line_height(line_height)
                        .text_color(tokens.text_primary)
                        .child(
                            ctx.route_message_links(crate::theme::apply_markdown_chrome(
                                user_md
                                    .style(rich_style)
                                    .selectable(true)
                                    .selection_format(SelectionFormat::Source),
                                tokens,
                            )),
                        ),
                )
            });

            let bubble: gpui_kit::AnyElement = if has_body {
                if animate_send {
                    let glow_id =
                        ElementId::Name(format!("user-send-glow-{}-{id}", ctx.motion_scope).into());
                    bubble_core
                        .with_animation(
                            glow_id,
                            crate::motion::enter(crate::motion::MESSAGE_SEND_MS),
                            move |el, p| {
                                let glow = crate::motion::send_bubble_glow(p);
                                if glow <= 0.01 {
                                    el
                                } else {
                                    el.border_color(accent_color.opacity(0.10 + 0.45 * glow))
                                        .shadow(vec![gpui_kit::BoxShadow {
                                            color: accent_color.opacity(0.28 * glow),
                                            offset: gpui_kit::point(px(0.), px(6. * (1. - p))),
                                            blur_radius: px(18. * glow),
                                            spread_radius: px(0.),
                                            inset: false,
                                        }])
                                }
                            },
                        )
                        .into_any_element()
                } else {
                    bubble_core.into_any_element()
                }
            } else {
                // Attachments-only message: avoid rendering an empty text bubble box.
                div()
                    .debug_selector(move || format!("user-bubble-{index}"))
                    .into_any_element()
            };

            let block = div()
                .relative()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(if has_attachments_strip { 6.0 } else { 4.0 }))
                .max_w_full()
                .when(preview.is_some(), |el| {
                    el.w_full().min_w_0().max_w(px(600.))
                })
                .id(("user-message", index))
                .group("timeline-message")
                .when(has_images, |el| {
                    el.child(thumbnails).when(image_count > 1, |el| {
                        el.child(
                            div()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(PILL_RADIUS))
                                .bg(tokens.surface_deep)
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted)
                                .child(image_label),
                        )
                    })
                })
                .when(has_files, |el| el.child(file_cards))
                .when(has_conv_refs, |el| el.child(ref_cards))
                .child(bubble)
                .child(
                    message_actions(index, "user-tools", tokens)
                        .debug_selector(move || format!("user-actions-{index}"))
                        // Actions wait for the pointer beside the bubble and take no height.
                        .when(tokens.is_mist() && !supplement, |el| {
                            el.absolute()
                                .bottom(px(8.))
                                .right(gpui_kit::relative(1.))
                                .mr(px(6.))
                                .opacity(0.)
                                .group_hover("mist-user-row", |el| el.opacity(1.))
                                .in_focus(|el| el.opacity(1.))
                        })
                        .when(supplement, |el| {
                            el.child(
                                div()
                                    .flex_none()
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .mr(px(2.0))
                                    .rounded(px(PILL_RADIUS))
                                    .bg(tokens.surface_deep)
                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted)
                                    .child(i18n::t(locale, TextKey::TurnSupplement)),
                            )
                        })
                        .child({
                            let msg_key = format!("user-msg-{id}");
                            let is_copied = copied_code_key.as_deref() == Some(msg_key.as_str());
                            let notify_copy = on_code_copied.clone();
                            let tip = if is_copied {
                                i18n::t(locale, TextKey::Copied)
                            } else {
                                i18n::t(locale, TextKey::Copy)
                            };
                            action_button(
                                keyboard_controls,
                                SharedString::from(format!("copy-user-{index}")),
                            )
                            .debug_selector(move || format!("copy-user-{index}"))
                            .icon(if is_copied {
                                Icons::check(13.0, tokens.status_ok)
                            } else {
                                Icons::copy(13.0, tokens.text_secondary)
                            })
                            .xsmall()
                            .ghost()
                            .tab_stop(true)
                            .accessibility_label(tip)
                            .tooltip(tip)
                            .on_click(move |_, _, cx| {
                                if let TimelineItem::UserMessage { text, .. }
                                | TimelineItem::Supplement { text, .. } = source_row.as_ref()
                                {
                                    copy_action(text.clone(), cx);
                                }
                                notify_copy(msg_key.clone(), cx);
                            })
                        })
                        .when(supplement, |el| {
                            el.children(supplement_entry_button(ctx, index, TurnAction::Edit))
                                .children(supplement_entry_button(
                                    ctx,
                                    index,
                                    TurnAction::Regenerate,
                                ))
                                .children(supplement_entry_button(ctx, index, TurnAction::Branch))
                        })
                        .when(!supplement, |el| {
                            el.children(turn_button(ctx, index, TurnAction::Edit))
                                .children(turn_button(ctx, index, TurnAction::Branch))
                        }),
                );

            let block: gpui_kit::AnyElement = if animate_send {
                let distance = if supplement {
                    crate::motion::SUPPLEMENT_SEND_OFFSET
                } else {
                    crate::motion::MESSAGE_SEND_OFFSET
                };
                let send_id =
                    ElementId::Name(format!("user-send-in-{}-{id}", ctx.motion_scope).into());
                block
                    .with_animation(
                        send_id,
                        crate::motion::enter(crate::motion::MESSAGE_SEND_MS),
                        move |el, p| {
                            el.top(px(crate::motion::slide_up(p, distance)))
                                .opacity(crate::motion::send_bubble_opacity(p))
                        },
                    )
                    .into_any_element()
            } else {
                block.into_any_element()
            };

            let row = div()
                .w_full()
                .group("mist-user-row")
                .flex()
                .flex_col()
                .items_end()
                .child(block);
            if ctx.embedded_assistant {
                row.py(px(MESSAGE_GAP / 2.0)).into_any_element()
            } else {
                centered_row(
                    tokens,
                    index,
                    px(if tokens.is_mist() {
                        5.
                    } else {
                        MESSAGE_GAP / 2.0
                    }),
                    px(if tokens.is_mist() {
                        0.
                    } else {
                        MESSAGE_GAP / 2.0
                    }),
                    row,
                )
                // The list spaces every row evenly; a Mist answer sits closer to its question.
                .when(tokens.is_mist(), |row| row.mb(px(-20.)))
                .into_any_element()
            }
        }
        TimelineItem::AssistantMessage {
            id,
            turn_id,
            text,
            streaming,
            elapsed_ms,
            turn_tokens,
            ..
        } => {
            let id = *id;
            let turn_id = *turn_id;
            let streaming = *streaming;
            let elapsed_ms = *elapsed_ms;
            let turn_tokens = *turn_tokens;
            let copy_msg = copy.clone();
            let surface_deep = tokens.surface_deep;
            let border = tokens.border_subtle;
            let text_muted = tokens.text_muted;
            let text_secondary = tokens.text_secondary;
            let text_primary = tokens.text_primary;
            let accent = tokens.accent;
            let status_ok = tokens.status_ok;
            let intermediate = is_intermediate_assistant(ctx.snapshot, index);
            let final_answer = !streaming && !text.trim().is_empty() && !intermediate;
            let text_tone = if intermediate {
                text_secondary
            } else {
                text_primary
            };

            // The renderer anchors actions to the block's top-right corner. Keep the
            // toolbar intrinsic rather than giving it the outer reading column's width:
            // list and quote indentation makes the block narrower than that column.
            let code_header_bg = tokens.inset_control_surface();
            let code_header_border = crate::theme::markdown_frame_border(tokens);
            let on_preview_code = ctx.on_preview_code.clone();
            let (md_view, assistant_doc, is_revealing) =
                ctx.message_markdown_paced_doc(index, id, text, window, cx);
            let mut view = ctx
                .route_message_links(crate::theme::apply_markdown_chrome(
                    md_view
                        .style({
                            let mut style = rich_style;
                            if let Some(family) = ctx.code_font_family {
                                style.code_block.text.font_family =
                                    Some(SharedString::from(family.to_owned()));
                            }
                            style
                        })
                        .selectable(true)
                        .selection_format(SelectionFormat::Source),
                    tokens,
                ))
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
                    let snippet = code_block.code();
                    let preview_src = snippet.clone();
                    let preview_cb = on_preview_code.clone();
                    let snippet_hash = {
                        use std::collections::hash_map::DefaultHasher;
                        use std::hash::{Hash, Hasher};
                        let mut hasher = DefaultHasher::new();
                        lang.as_ref().hash(&mut hasher);
                        snippet.as_ref().hash(&mut hasher);
                        hasher.finish()
                    };
                    let block_key = format!("code-{id}-{snippet_hash:x}");
                    let is_copied = copied_code_key.as_deref() == Some(block_key.as_str());
                    let notify_copy = on_code_copied.clone();

                    let header_id = format!(
                        "code-header-{id}-{}",
                        code_block.span.map_or(0, |span| span.start)
                    );
                    let copy_selector = format!("{header_id}-copy");
                    let preview_selector = format!("{header_id}-preview");
                    div()
                        .debug_selector(move || header_id.clone())
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .w_full()
                        .max_w_full()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .h(px(CODE_HEADER_HEIGHT))
                        .px(px(8.0))
                        .rounded(px(ITEM_RADIUS))
                        .bg(code_header_bg)
                        .border_1()
                        .border_color(code_header_border)
                        .child(
                            Label::new(lang)
                                .min_w(px(0.))
                                .max_w(px(96.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .line_height(px(18.))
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
                                    action_button(
                                        keyboard_controls,
                                        SharedString::from(format!("preview-{key_preview}")),
                                    )
                                    .debug_selector(move || preview_selector.clone())
                                    .icon(Icons::globe(11.0, accent))
                                    .label(if preview_lang == "mermaid" {
                                        i18n::t(locale, TextKey::PreviewMermaid)
                                    } else {
                                        i18n::t(locale, TextKey::PreviewWidgetLabel)
                                    })
                                    .small()
                                    .ghost()
                                    .text_color(accent)
                                    .on_click(
                                        move |_, window, cx| {
                                            preview_cb(
                                                preview_lang.clone(),
                                                preview_src.to_string(),
                                                window,
                                                cx,
                                            );
                                        },
                                    )
                                }))
                                .child(
                                    action_button(
                                        keyboard_controls,
                                        SharedString::from(format!("copy-{block_key}")),
                                    )
                                    .debug_selector(move || copy_selector.clone())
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
                                    .on_click(
                                        move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                snippet.to_string(),
                                            ));
                                            notify_copy(block_key.clone(), cx);
                                        },
                                    ),
                                ),
                        )
                });

            view = view.motion(reply_text_motion(is_revealing, cx.reduce_motion()));

            let view_el = (!text.is_empty() || !streaming).then(|| {
                wrap_stream_height_glide(
                    ctx.motion_scope,
                    id,
                    is_revealing,
                    view.into_any_element(),
                    window,
                    cx,
                )
            });

            let mut body = attach_text_copy_handlers(
                div()
                    .id(("assistant-message", index))
                    .debug_selector(move || format!("reply-text-body-{index}")),
                ctx.text_menu.clone(),
                text.clone(),
                Some(assistant_doc.downgrade()),
                format!("assistant-msg-{id}"),
            )
            .group("timeline-message")
            .flex()
            .flex_col()
            .gap(px(6.0))
            .w_full()
            .when_some(ctx.reply_font_family, |body, family| {
                body.font_family(SharedString::from(family.to_owned()))
            })
            .text_size(px(TEXT_BODY_PX * ctx.typography.reply))
            .line_height(px(16. * tokens.reading_line() * ctx.typography.reply))
            .text_color(text_tone)
            .children(view_el);

            if streaming {
                let reduced = cx.reduce_motion();
                let label_el =
                    Label::new(SharedString::from(i18n::t(locale, TextKey::StreamingLabel)))
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(accent);
                let label_node: gpui_kit::AnyElement = if !reduced {
                    div()
                        .flex_none()
                        .child(label_el)
                        .with_animation(
                            SharedString::from(format!("streaming-label-pulse-{id}")),
                            crate::motion::pulse(),
                            |el, opacity| el.opacity(opacity),
                        )
                        .into_any_element()
                } else {
                    label_el.into_any_element()
                };
                body = body.child(
                    div()
                        .debug_selector(move || format!("streaming-indicator-{index}"))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(7.0))
                        .pt(px(2.0))
                        .child(streaming_wave_dots("stream-dot", accent, reduced))
                        .child(label_node),
                );
            } else if final_answer {
                let known_turn = ctx.presentations.get(&turn_id).copied().unwrap_or_default();
                let effective_elapsed = elapsed_ms.or(known_turn.elapsed_ms);
                let effective_tokens = turn_tokens.or(known_turn.last_usage);
                let turn_capsule = ctx
                    .display
                    .turn_stats
                    .then(|| {
                        let mut text = format_turn_stats_with_cost(
                            ctx.model_name,
                            effective_elapsed,
                            effective_tokens,
                        );
                        if let Some(completed_ms) = known_turn.completed_at_ms {
                            let now_ms = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .ok()
                                .map_or(0, |d| d.as_millis() as u64);
                            if let Some(clock) = i18n::format_completion_time(completed_ms, now_ms)
                            {
                                text = Some(match text {
                                    Some(existing) => format!("{existing} · {clock}"),
                                    None => clock,
                                });
                            }
                        }
                        text
                    })
                    .flatten();
                let model_capsule = (!ctx.model_name.trim().is_empty()).then(|| {
                    Label::new(SharedString::from(ctx.model_name.to_string()))
                        .id(SharedString::from(format!("turn-model-{index}")))
                        .flex_none()
                        .when(!ctx.tokens.is_steel(), |el| {
                            el.px(px(8.0))
                                .rounded(px(ITEM_RADIUS))
                                .border_1()
                                .border_color(border)
                                .bg(surface_deep)
                        })
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(if ctx.tokens.is_steel() {
                            ctx.tokens.text_muted
                        } else {
                            text_secondary
                        })
                });
                let context_pill = ctx
                    .context_readout
                    .and_then(|(window, remaining)| {
                        if window == 0 {
                            return None;
                        }
                        let tokens_used = known_turn.context_tokens?;
                        let ratio = (tokens_used as f32 / window as f32).clamp(0.0, 1.0);
                        (ratio > 0.0).then_some((ratio, remaining))
                    })
                    .map(|(ratio, remaining)| {
                        let used = ratio.clamp(0.0, 1.0);
                        let shown = if remaining { 1.0 - used } else { used };
                        let suffix = if remaining {
                            TextKey::ContextRemainingSuffix
                        } else {
                            TextKey::ContextUsedSuffix
                        };
                        Label::new(SharedString::from(format!(
                            "{} {}",
                            i18n::fmt_context_usage(
                                locale,
                                super::top_bar::context_percent_label(shown).trim_end_matches('%')
                            ),
                            i18n::t(locale, suffix)
                        )))
                        .id(SharedString::from(format!("turn-context-{index}")))
                        .flex_none()
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(text_muted)
                    });
                let actions = message_actions(index, "assistant-tools", tokens)
                    .debug_selector(move || format!("assistant-footer-actions-{index}"))
                    .child({
                        let value = text.clone();
                        let msg_key = format!("assistant-msg-{id}");
                        let is_copied = ctx.copied_code_key == Some(msg_key.as_str());
                        let notify_copy = ctx.on_code_copied.clone();
                        let tip = if is_copied {
                            i18n::t(locale, TextKey::Copied)
                        } else {
                            i18n::t(locale, TextKey::Copy)
                        };
                        action_button(
                            keyboard_controls,
                            SharedString::from(format!("copy-assistant-{index}")),
                        )
                        .debug_selector(move || format!("copy-assistant-{index}"))
                        .icon(if is_copied {
                            Icons::check(13.0, tokens.status_ok)
                        } else {
                            Icons::copy(13.0, text_secondary)
                        })
                        .xsmall()
                        .ghost()
                        .tab_stop(true)
                        .accessibility_label(tip)
                        .tooltip(tip)
                        .on_click(move |_, _, cx| {
                            copy_msg(value.clone(), cx);
                            notify_copy(msg_key.clone(), cx);
                        })
                    })
                    .children(assistant_footer_turn_button(
                        ctx,
                        index,
                        TurnAction::Regenerate,
                    ))
                    .children(assistant_footer_turn_button(ctx, index, TurnAction::Branch));
                let footer_row = div()
                    .relative()
                    .debug_selector(move || format!("assistant-footer-{index}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .w_full()
                    .pt(px(2.0))
                    .child(
                        div()
                            .debug_selector(move || format!("assistant-footer-metadata-{index}"))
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
                                div()
                                    .debug_selector(|| format!("dialogue-turn-stats-{index}"))
                                    .flex_none()
                                    .child(
                                        Label::new(SharedString::from(meta))
                                            .id(SharedString::from(format!("turn-stats-{index}")))
                                            .flex_none()
                                            .text_size(px(TEXT_MICRO_PX))
                                            .text_color(text_muted),
                                    )
                            })),
                    )
                    .child(actions);
                let footer_el: gpui_kit::AnyElement =
                    if !cx.reduce_motion() && ctx.fresh_sealed_item_id == Some(id) {
                        footer_row
                            .with_animation(
                                ElementId::Name(
                                    format!("assistant-footer-in-{}-{id}", ctx.motion_scope).into(),
                                ),
                                crate::motion::surface_in(),
                                |el, p| {
                                    el.top(px(crate::motion::slide_up(p, 5.0)))
                                        .opacity(crate::motion::settle_opacity(p))
                                },
                            )
                            .into_any_element()
                    } else {
                        footer_row.into_any_element()
                    };
                body = body.child(footer_el);
            }

            if ctx.embedded_assistant {
                body.into_any_element()
            } else {
                centered_row(
                    tokens,
                    index,
                    px(MESSAGE_GAP / 2.0),
                    px(MESSAGE_GAP / 2.0),
                    body,
                )
                .into_any_element()
            }
        }
        TimelineItem::TurnFailure {
            id,
            turn_id,
            message,
            expanded,
            dismissed,
        } => {
            if *dismissed {
                div().h(px(0.)).into_any_element()
            } else {
                centered_row(
                    tokens,
                    index,
                    px(6.),
                    px(6.),
                    render_turn_failure(*id, *turn_id, message, *expanded, ctx, window, cx),
                )
                .into_any_element()
            }
        }
        TimelineItem::SystemNotice { id, level, text } => {
            let id = *id;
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
                    .gap(px(NOTICE_RULE_GAP))
                    .w_full()
                    .child(div().flex_1().h(px(1.0)).bg(tokens.border_subtle))
                    .child(
                        div()
                            .min_w(px(0.))
                            .max_w(px(notice_max_width(
                                tokens.column_width,
                                tokens.reading_width,
                            )))
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(PILL_RADIUS))
                            .bg(tokens.tile)
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(color)
                            .child(crate::theme::apply_markdown_chrome(
                                TextView::markdown(
                                    ElementId::Name(format!("notice-{id}").into()),
                                    text.clone(),
                                )
                                .style(rich_style)
                                .min_w(px(0.))
                                .max_w_full()
                                .whitespace_normal()
                                .selectable(true)
                                .selection_format(SelectionFormat::Source),
                                tokens,
                            )),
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
            render_tool_step(item, index, ctx, window, cx),
        )
        .into_any_element(),
        TimelineItem::ContextCompacted {
            id,
            before_messages,
            after_messages,
            summary_preview,
            expanded,
            ..
        } => {
            let id = *id;
            let has_summary = !summary_preview.trim().is_empty();
            let open = *expanded && has_summary;
            let title = SharedString::from(i18n::fmt_compacted_pill(
                locale,
                *before_messages,
                *after_messages,
            ));
            let motion = ctx.sample_disclosure(&format!("compact-{id}"), open, window, cx);
            let label = div()
                .w_full()
                .min_w(px(0.))
                .flex()
                .items_center()
                .gap(px(7.))
                .child(Icons::check(13., tokens.text_muted))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_muted)
                        .child(title.clone()),
                )
                .children(has_summary.then(|| caret_fraction(motion.fraction, tokens.text_muted)));
            let label = label.debug_selector(|| format!("timeline-checkpoint-{id}"));
            let header = if has_summary {
                action_button(
                    keyboard_controls,
                    SharedString::from(format!("compact-toggle-{id}")),
                )
                .ghost()
                .small()
                .tab_stop(true)
                .w_full()
                .aria_expanded(open)
                .accessibility_label(title)
                .on_click(move |_, window, cx| toggle(index, window, cx))
                .child(label)
                .into_any_element()
            } else {
                label.into_any_element()
            };
            let detail = open.then(|| {
                process_indented(tokens)
                    .child(crate::theme::apply_markdown_chrome(
                        TextView::markdown(
                            ElementId::Name(format!("compact-summary-{id}").into()),
                            summary_preview.clone(),
                        )
                        .style(rich_style)
                        .selectable(true)
                        .selection_format(SelectionFormat::Source)
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary),
                        tokens,
                    ))
                    .into_any_element()
            });
            let row = if tokens.is_steel() {
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(div().flex_1().h(px(1.)).bg(tokens.border))
                            .child(div().flex_none().child(header))
                            .child(div().flex_1().h(px(1.)).bg(tokens.border)),
                    )
                    .children(motion.body(detail, 4., Some(tokens.border_subtle), 8.))
            } else {
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(header)
                    .children(motion.body(detail, 4., Some(tokens.border_subtle), 8.))
            };
            if ctx.embedded_assistant {
                row.into_any_element()
            } else {
                centered_row(tokens, index, px(2.), px(2.), row).into_any_element()
            }
        }
    }
}

/// Renders one compact tool-call step row + optional live mini-terminal / expandable details.
fn cached_display_tool_status(
    items: &TimelineItems,
    index: usize,
    status: ToolCardStatus,
    tool_name: &str,
    output: &str,
) -> ToolCardStatus {
    if status != ToolCardStatus::Succeeded || tool_name != "run_command" {
        return status;
    }
    let Some(row) = items.row_handle(index) else {
        return display_tool_status(status, tool_name, output);
    };
    // Completed tool rows are immutable Arc entries. Cache only weak identity plus
    // typed status, never output text, so each token does not reparse old logs.
    thread_local! { static STATUS: RefCell<Vec<(std::sync::Weak<TimelineItem>, ToolCardStatus)>> = const { RefCell::new(Vec::new()) }; }
    let weak = std::sync::Arc::downgrade(row);
    STATUS.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((_, cached)) = cache.iter().find(|(key, _)| key.ptr_eq(&weak)) {
            return *cached;
        }
        let shown = display_tool_status(status, tool_name, output);
        if cache.len() >= 256 {
            cache.remove(0);
        }
        cache.push((weak, shown));
        shown
    })
}

fn display_tool_status(status: ToolCardStatus, tool_name: &str, output: &str) -> ToolCardStatus {
    if status == ToolCardStatus::Succeeded
        && command_exit_code(tool_name, output).is_some_and(|code| code != 0)
    {
        ToolCardStatus::Failed
    } else {
        status
    }
}

fn render_tool_step(
    item: &TimelineItem,
    index: usize,
    ctx: &TimelineRenderCtx<'_>,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyElement {
    let keyboard_controls = window.last_input_was_keyboard();
    let TimelineItem::ToolCallCard {
        id,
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
    } = item
    else {
        return div().into_any_element();
    };
    let status = *status;
    let expanded = *expanded;
    let duration_ms = *duration_ms;
    let line = *line;

    let locale = ctx.locale;
    let mono_px = ctx.font_scale.mono_px();
    let toggle = ctx.toggle.clone();
    let open = ctx.open.clone();
    let tokens = ctx.tokens;
    let rich_style = ctx.rich_style.clone();

    // The built-in ACP result starts with this success line only when at least one
    // block was folded. A failed/no-op attempt is still shown as a normal tool call.
    let (verb, target) = tool_step_label(locale, tool_name, summary, status, output);
    let stale = !ctx.process_running && status.is_pending();
    let exit = command_exit_code(tool_name, output);
    let shown = display_tool_status(status, tool_name, output);
    let report = web_report::parse(tool_name, output);
    let web_status = report
        .as_ref()
        .map(|result| web_report::compact(result, locale));
    let display_status = if stale {
        ProcessStatus::Unsettled.text(locale).to_string()
    } else if let Some((label, _)) = &web_status {
        label.clone()
    } else {
        tool_state_label(locale, shown).to_string()
    };
    let mist = tokens.is_mist();
    let running = mist && !stale && shown == ToolCardStatus::Running;
    // Success needs no label in Mist; problems and open details keep theirs.
    let quiet_row = mist
        && !expanded
        && !stale
        && matches!(
            shown,
            ToolCardStatus::Succeeded | ToolCardStatus::Running | ToolCardStatus::PendingApproval
        );
    // Mist names files by their workspace path, set like code.
    let path_target = mist
        .then_some(match tool_name.as_str() {
            "read_file" | "edit_file" | "write_file" => file_path.as_deref(),
            _ => None,
        })
        .flatten()
        .filter(|path| !Path::new(path).is_absolute())
        .map(|path| path.replace('\\', "/"));
    let mono_target = path_target.is_some() || (mist && tool_name == "run_command");
    let target = path_target.unwrap_or(target);
    let mono_family = gpui_kit::component::ActiveTheme::theme(cx)
        .mono_font_family
        .clone();
    let verb = match running.then_some(locale) {
        Some(Locale::ZhCn | Locale::ZhTw)
            if matches!(tool_name.as_str(), "edit_file" | "write_file") =>
        {
            "正在修改".into()
        }
        Some(Locale::ZhCn | Locale::ZhTw) => format!("正在{verb}").into(),
        _ => SharedString::from(verb),
    };
    let color = if stale {
        tokens.text_muted
    } else if let Some((_, tone)) = web_status {
        web_report::tone_color(tone, tokens)
    } else {
        status_color(shown, tokens)
    };
    let duration = format_duration(duration_ms.filter(|_| ctx.display.tool_durations));
    let marker = div().size(px(4.)).rounded_full().bg(color);
    // Mist keeps this mark hidden until hover, so it must not hold the frame clock open.
    let marker = if !mist && !stale && shown == ToolCardStatus::Running && !cx.reduce_motion() {
        marker
            .with_animation(
                SharedString::from(format!("tool-pulse-{id}")),
                crate::motion::pulse(),
                |el, p| el.opacity(p),
            )
            .into_any_element()
    } else {
        marker.into_any_element()
    };
    let copy_command = (tool_name == "run_command")
        .then(|| ctx.snapshot.row_handle(index).cloned())
        .flatten();
    let open_target = file_path.clone().map(|path| (path, line));
    let card_id = call_id.clone();
    let is_fresh = ctx.is_fresh_item(*id);
    let tool_motion = ctx.sample_disclosure(&format!("tool-{id}"), expanded, window, cx);
    let hover_bg = tokens.tile_hover;

    let is_subagent = tool_name == "task";
    let inspect_cb = ctx.on_inspect_subagent.clone();
    let toggle_trailing = toggle.clone();
    let details_action = match (locale, expanded) {
        (Locale::ZhCn, false) => "显示工具详情",
        (Locale::ZhCn, true) => "隐藏工具详情",
        (Locale::ZhTw, false) => "顯示工具詳情",
        (Locale::ZhTw, true) => "隱藏工具詳情",
        (Locale::Ja, false) => "ツールの詳細を表示",
        (Locale::Ja, true) => "ツールの詳細を非表示",
        (Locale::Ko, false) => "도구 세부 정보 표시",
        (Locale::Ko, true) => "도구 세부 정보 숨기기",
        (Locale::De, false) => "Werkzeugdetails anzeigen",
        (Locale::De, true) => "Werkzeugdetails ausblenden",
        (Locale::Es, false) => "Mostrar detalles de la herramienta",
        (Locale::Es, true) => "Ocultar detalles de la herramienta",
        (Locale::Fr, false) => "Afficher les détails de l’outil",
        (Locale::Fr, true) => "Masquer les détails de l’outil",
        (Locale::PtBr, false) => "Mostrar detalhes da ferramenta",
        (Locale::PtBr, true) => "Ocultar detalhes da ferramenta",
        (Locale::En, false) => "Show tool details",
        (Locale::En, true) => "Hide tool details",
    };
    let step_description = SharedString::from(format!("{verb}: {target}, {display_status}"));
    let step_bar = div()
        .id(SharedString::from(format!("step-{id}")))
        .debug_selector(|| format!("timeline-step-{call_id}"))
        .group("mist-step")
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .w_full()
        .min_w(px(0.))
        .max_w_full()
        .h(px(TOOL_ROW_HEIGHT))
        .flex_none()
        .overflow_hidden()
        .px(px(if mist { 0. } else { 8. }))
        .rounded(px(STEP_RADIUS))
        .bg(if is_subagent {
            tokens.tile
        } else {
            tokens.canvas.opacity(0.0)
        })
        .cursor_pointer()
        .hover(move |style| style.bg(hover_bg))
        .child(
            action_button(
                keyboard_controls,
                SharedString::from(format!("tool-toggle-{card_id}")),
            )
            .ghost()
            .small()
            .when(mist, |button| button.px(px(0.)))
            .toggled(expanded)
            .aria_expanded(expanded)
            .accessibility_label(step_description.clone())
            .tooltip(step_description)
            .on_click(move |_, window, cx| toggle(index, window, cx))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .flex_1()
            .h_full()
            .overflow_hidden()
            .min_w(px(0.0))
            .child(operation_mark(tool_name, tokens))
            .child(
                Label::new(verb)
                    .id(SharedString::from(format!("tool-verb-{card_id}")))
                    .when(!mist, |label| {
                        label.font_weight(gpui_kit::FontWeight::MEDIUM)
                    })
                    .flex_none()
                    .whitespace_nowrap()
                    .line_height(px(18.))
                    .text_size(px(if mist { 13.5 } else { TEXT_SMALL_PX }))
                    .text_color(if is_subagent {
                        tokens.accent
                    } else if mist {
                        tokens.text_secondary
                    } else {
                        tokens.text_primary
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .h(px(18.))
                    .debug_selector(|| format!("timeline-target-{card_id}"))
                    .child(
                        Label::new(SharedString::from(target))
                            .id(SharedString::from(format!("tool-target-{card_id}")))
                            .w_full()
                            .min_w(px(0.))
                            .line_height(px(18.))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .when(mono_target, |label| label.font_family(mono_family))
                            .text_size(px(mono_px))
                            .text_color(tokens.text_secondary),
                    ),
            ),
        )
        .child(
            div()
                .debug_selector(|| format!("timeline-trailing-{card_id}"))
                .when(quiet_row, |tail| {
                    tail.opacity(0.)
                        .group_hover("mist-step", |tail| tail.opacity(1.))
                })
                .flex_none()
                .h_full()
                .flex()
                .items_center()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .children(is_subagent.then(|| {
                    let inspect = inspect_cb.clone();
                    let button_id = SharedString::from(format!("inspect-sub-{card_id}"));
                    action_button(keyboard_controls, button_id)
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
                    action_button(keyboard_controls, button_id)
                        .icon(Icons::external_link(12.0, tokens.text_secondary))
                        .xsmall()
                        .ghost()
                        .tooltip(i18n::t(locale, TextKey::OpenInEditor))
                        .on_click(move |_, window, cx| open(path.clone(), line, window, cx))
                }))
                .children(copy_command.map(|row| {
                    let copy = ctx.copy.clone();
                    action_button(
                        keyboard_controls,
                        SharedString::from(format!("copy-command-{card_id}")),
                    )
                    .icon(Icons::copy(11.0, tokens.text_secondary))
                    .tooltip(i18n::t(locale, TextKey::Copy))
                    .xsmall()
                    .ghost()
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        if let TimelineItem::ToolCallCard {
                            arguments_pretty, ..
                        } = row.as_ref()
                            && let Some(command) = original_command(arguments_pretty)
                        {
                            copy(command, cx);
                        }
                    })
                }))
                .child(
                    action_button(
                        keyboard_controls,
                        SharedString::from(format!("tool-trailing-toggle-{card_id}")),
                    )
                    .xsmall()
                    .ghost()
                    // The row's main control remains the sole tab stop for toggling.
                    .tab_stop(false)
                    .accessibility_label(details_action)
                    .tooltip(details_action)
                    .on_click(move |_, window, cx| toggle_trailing(index, window, cx))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .px(px(5.))
                                    .rounded(px(4.))
                                    .bg(color.opacity(0.09))
                                    .child(marker)
                                    .child(
                                        Label::new(SharedString::from(match exit {
                                            Some(code) if code != 0 => {
                                                format!("{display_status} ({code})")
                                            }
                                            _ => display_status.to_string(),
                                        }))
                                        .id(SharedString::from(format!("tool-state-{card_id}")))
                                        .text_size(px(TEXT_MICRO_PX))
                                        .text_color(color),
                                    ),
                            )
                            .children((!duration.is_empty()).then(|| {
                                div()
                                    .debug_selector(|| format!("dialogue-tool-duration-{card_id}"))
                                    .child(
                                        Label::new(SharedString::from(duration))
                                            .id(SharedString::from(format!("tool-dur-{card_id}")))
                                            .text_size(px(TEXT_MICRO_PX))
                                            .text_color(tokens.text_muted),
                                    )
                            }))
                            .child(caret_fraction(tool_motion.fraction, tokens.text_muted)),
                    ),
                ),
        );

    let container = div().flex().flex_col().w_full().child(step_bar);

    let details_body = expanded.then(|| {
        let details_owner = ctx.scroller.clone();
        let console_owner = ctx.scroller.clone();
        let row_ptr = ctx
            .snapshot
            .row_handle(index)
            .map(Arc::as_ptr)
            .unwrap_or(std::ptr::null()) as usize;
        let cache_key = (
            row_ptr,
            locale,
            arguments_pretty.len(),
            command_output.len(),
            output.len(),
        );
        #[derive(Clone)]
        struct CachedToolDetail {
            key: (usize, Locale, usize, usize, usize),
            args_md: SharedString,
            console_str: SharedString,
            output_md: SharedString,
        }
        let detail_cache = window.use_keyed_state(
            SharedString::from(format!("tool-detail-cache-{}-{id}", ctx.motion_scope)),
            cx,
            |_, _| CachedToolDetail {
                key: (0, Locale::En, 0, 0, 0),
                args_md: SharedString::default(),
                console_str: SharedString::default(),
                output_md: SharedString::default(),
            },
        );
        let (args_md, streamed, output_md) = {
            let cur = detail_cache.read(cx);
            if cur.key == cache_key {
                (
                    cur.args_md.clone(),
                    cur.console_str.clone(),
                    cur.output_md.clone(),
                )
            } else {
                let command = (tool_name == "run_command")
                    .then(|| original_command(arguments_pretty))
                    .flatten();
                let source = command.as_deref().unwrap_or(arguments_pretty);
                let args_md = SharedString::from(literal_arguments(source, command.is_some()));
                let console_str = SharedString::from(clamp_for_display(
                    console_text(command_output, output),
                    locale,
                ));
                let output_md = if !command_output.is_empty() && !output.trim().is_empty() {
                    SharedString::from(format!(
                        "```text\n{}\n```",
                        clamp_for_display(output, locale)
                    ))
                } else {
                    SharedString::default()
                };
                detail_cache.update(cx, |entry, _| {
                    entry.key = cache_key;
                    entry.args_md = args_md.clone();
                    entry.console_str = console_str.clone();
                    entry.output_md = output_md.clone();
                });
                (args_md, console_str, output_md)
            }
        };
        let drawer_border = if status == ToolCardStatus::Failed {
            tokens.status_error.opacity(0.65)
        } else {
            tokens.border_subtle
        };
        let detail_scroll = window
            .use_keyed_state(
                SharedString::from(format!("details-scroll-{}-{index}", ctx.motion_scope)),
                cx,
                |_, _| gpui_kit::ScrollHandle::new(),
            )
            .read(cx)
            .clone();
        let mut details = div()
            .id(SharedString::from(format!("tool-detail-{id}")))
            .debug_selector(|| format!("timeline-detail-{call_id}"))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .ml(px(18.0))
            .self_stretch()
            .min_w(px(0.))
            .overflow_x_hidden()
            .max_h(px(TOOL_DRAWER_MAX_HEIGHT))
            .overflow_y_scroll()
            .track_scroll(&detail_scroll)
            .p(px(10.0))
            .rounded(px(ITEM_RADIUS))
            .bg(tokens.surface_deep)
            .border_1()
            .border_color(drawer_border)
            .text_size(px(mono_px))
            .line_height(rems(MONO_LINE_HEIGHT_REMS))
            .child({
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
                            args_md,
                        )
                        .style(rich_style.clone())
                        .selectable(true)
                        .selection_format(SelectionFormat::Source),
                    )
            });

        if let Some(report) = report.as_ref() {
            details = details.child(web_report::render(report, locale, call_id, tokens));
        }

        if !streamed.trim().is_empty() {
            let console_scroll = window
                .use_keyed_state(
                    SharedString::from(format!("console-scroll-{}-{index}", ctx.motion_scope)),
                    cx,
                    |_, _| gpui_kit::ScrollHandle::new(),
                )
                .read(cx)
                .clone();
            let console_copy_row = ctx.snapshot.row_handle(index).cloned();
            let console_copy_cb = ctx.copy.clone();
            let console_copy_key = format!("console-out-{}-{id}", ctx.motion_scope);
            let console_copied = ctx.copied_code_key == Some(console_copy_key.as_str());
            let console_notify = ctx.on_code_copied.clone();
            let console_copy_tip = if console_copied {
                i18n::t(locale, TextKey::Copied)
            } else {
                i18n::t(locale, TextKey::Copy)
            };
            let console = attach_text_copy_handlers(
                div().id(SharedString::from(format!("console-{id}"))),
                ctx.text_menu.clone(),
                streamed.to_string(),
                None,
                format!("console-out-{}-{id}", ctx.motion_scope),
            )
            .w_full()
            .min_w(px(0.))
            .overflow_x_scroll()
            .max_h(px(TOOL_CONSOLE_MAX_HEIGHT))
            .overflow_y_scroll()
            .track_scroll(&console_scroll)
            .p(px(8.0))
            .rounded(px(ITEM_RADIUS))
            .bg(tokens.canvas)
            .text_size(px(mono_px))
            .line_height(rems(MONO_LINE_HEIGHT_REMS))
            .text_color(tokens.text_muted)
            .whitespace_normal()
            .child(gpui_kit::base::SelectableText::new(
                SharedString::from(format!("console-text-{id}")),
                streamed,
            ));
            details = details.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                Label::new(SharedString::from(i18n::t(
                                    locale,
                                    TextKey::ConsoleLabel,
                                )))
                                .id(SharedString::from(format!("tool-con-lbl-{card_id}")))
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted),
                            )
                            .child(
                                action_button(
                                    keyboard_controls,
                                    SharedString::from(format!("copy-console-{card_id}")),
                                )
                                .icon(if console_copied {
                                    Icons::check(11.0, tokens.status_ok)
                                } else {
                                    Icons::copy(11.0, tokens.text_muted)
                                })
                                .xsmall()
                                .ghost()
                                .tooltip(console_copy_tip)
                                .accessibility_label(console_copy_tip)
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(TimelineItem::ToolCallCard {
                                        command_output,
                                        output,
                                        ..
                                    }) = console_copy_row.as_deref()
                                    {
                                        console_copy_cb(
                                            console_text(command_output, output).to_owned(),
                                            cx,
                                        );
                                    }
                                    console_notify(console_copy_key.clone(), cx);
                                }),
                            ),
                    )
                    .child(
                        gpui_kit::base::ScrollBounce::new(
                            ("tool-console-wheel", index),
                            &console_scroll,
                            console,
                        )
                        .enabled(false)
                        .on_scroll(move |_, cx| console_owner.read(cx).cancel_wheel()),
                    ),
            );
        }

        if !output_md.is_empty() {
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
                            ElementId::Name(format!("result-{id}").into()),
                            output_md,
                        )
                        .style(rich_style)
                        .selectable(true)
                        .selection_format(SelectionFormat::Source),
                    ),
            );
        }

        gpui_kit::base::ScrollBounce::new(("tool-detail-wheel", index), &detail_scroll, details)
            .enabled(false)
            .on_scroll(move |_, cx| details_owner.read(cx).cancel_wheel())
            .into_any_element()
    });

    let card = container
        .relative()
        .rounded(px(ITEM_RADIUS))
        .children(tool_motion.body(details_body, 4.0, Some(tokens.border_subtle), 18.0));
    if !cx.reduce_motion() && is_fresh {
        let run_tint = tokens.status_running;
        let id = *id;
        card.with_animation(
            ElementId::Name(format!("tool-row-in-{}-{id}", ctx.motion_scope).into()),
            crate::motion::enter(240),
            move |el, p| {
                el.top(px(crate::motion::slide_up(p, 12.0)))
                    .opacity(crate::motion::disclosure_opacity(p))
                    .bg(run_tint.opacity(0.12 * crate::motion::send_bubble_glow(p)))
            },
        )
        .into_any_element()
    } else {
        card.into_any_element()
    }
}

pub(crate) fn centered_row(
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
        .px(px(crate::theme::conversation_content_gutter(
            tokens.column_width,
        )))
        .child(
            super::composer_column(tokens)
                .debug_selector(move || format!("timeline-content-column-{index}"))
                .flex()
                .flex_col()
                .overflow_x_hidden()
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
        let dur = format_elapsed_hms(Some(ms));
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FailureAvailability {
    Ready,
    Continuing,
    Rerunning,
    Waiting,
    Queued,
    SavingSettings,
    ReadOnly,
    Unavailable,
    #[default]
    Superseded,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FailureControls {
    pub(crate) target: Option<crate::state::ItemId>,
    pub(crate) availability: FailureAvailability,
}
impl FailureControls {
    pub(crate) fn ready(self) -> Option<crate::state::ItemId> {
        (self.availability == FailureAvailability::Ready)
            .then_some(self.target)
            .flatten()
    }
    fn for_card(self, id: crate::state::ItemId) -> FailureAvailability {
        if self.target == Some(id) {
            self.availability
        } else {
            FailureAvailability::Superseded
        }
    }
}

fn recovery_availability_copy(locale: Locale, availability: FailureAvailability) -> &'static str {
    use FailureAvailability::*;
    match (locale, availability) {
        (Locale::ZhCn, Ready) => "可以继续",
        (Locale::ZhCn, Continuing) => "正在继续当前会话…",
        (Locale::ZhCn, Rerunning) => "正在准备重新运行整轮…",
        (Locale::ZhCn, Waiting) => "正在等待当前运行或审批结束，结束后可继续。",
        (Locale::ZhCn, Queued) => "存在排队消息，请先处理或取消排队消息。",
        (Locale::ZhCn, SavingSettings) => "正在保存执行设置，请稍候。",
        (Locale::ZhCn, ReadOnly) => "此子任务会话只读，请返回父会话。",
        (Locale::ZhCn, Unavailable) => "当前会话尚未就绪，暂时无法继续。",
        (Locale::ZhCn, Superseded) => "仅最近一次失败且尚未开始新一轮时可继续。",
        (Locale::ZhTw, Ready) => "可以繼續",
        (Locale::ZhTw, Continuing) => "正在繼續目前會話…",
        (Locale::ZhTw, Rerunning) => "正在準備重新執行整輪…",
        (Locale::ZhTw, Waiting) => "正在等待目前執行或審批結束，結束後可繼續。",
        (Locale::ZhTw, Queued) => "有排隊訊息，請先處理或取消。",
        (Locale::ZhTw, SavingSettings) => "正在儲存執行設定，請稍候。",
        (Locale::ZhTw, ReadOnly) => "此子任務會話唯讀，請返回父會話。",
        (Locale::ZhTw, Unavailable) => "目前會話尚未就緒，暫時無法繼續。",
        (Locale::ZhTw, Superseded) => "只有最近一次失敗且尚未開始新一輪時可以繼續。",
        (_, Ready) => "Ready to continue",
        (_, Continuing) => "Continuing this conversation…",
        (_, Rerunning) => "Preparing to rerun the turn…",
        (_, Waiting) => "Wait for the current run or approval to settle before continuing.",
        (_, Queued) => "Resolve or cancel queued messages before continuing.",
        (_, SavingSettings) => "Saving execution settings; please wait.",
        (_, ReadOnly) => "This worker conversation is read-only; return to its parent.",
        (_, Unavailable) => "This conversation is not ready to continue.",
        (_, Superseded) => {
            "Only the latest failed turn can be continued, before a new turn starts."
        }
    }
}

// Keep the two very different manual actions explicit. A continuation sends a new
// prompt on the same history; replay starts the original turn again without undoing files.
fn recovery_copy(locale: Locale) -> [&'static str; 5] {
    match locale {
        Locale::ZhCn => [
            "模型响应中断",
            "从此处继续",
            "重新运行整轮",
            "保留当前会话和已有工具结果，继续尚未完成的工作。",
            "从原指令重新开始，不会撤销文件修改，可能重复执行工具。",
        ],
        Locale::ZhTw => [
            "模型回應中斷",
            "從此處繼續",
            "重新執行整輪",
            "保留目前對話及既有工具結果，繼續尚未完成的工作。",
            "從原指令重新開始，不會還原檔案，可能重複執行工具。",
        ],
        Locale::En => [
            "Model response interrupted",
            "Continue from here",
            "Rerun entire turn",
            "Continue with the conversation and existing tool results.",
            "Restart the original request without undoing file changes; tools may run again.",
        ],
        Locale::Ja => [
            "モデルの応答が中断されました",
            "ここから続ける",
            "ターン全体を再実行",
            "会話と既存のツール結果を保持して続けます。",
            "ファイルを元に戻さず元の要求を再実行します。ツールの操作が重複する場合があります。",
        ],
        Locale::Ko => [
            "모델 응답이 중단됨",
            "여기서 계속",
            "전체 턴 다시 실행",
            "대화와 기존 도구 결과를 유지하고 계속합니다.",
            "변경된 파일을 되돌리지 않고 원래 요청을 다시 시작합니다. 도구가 다시 실행될 수 있습니다.",
        ],
        Locale::De => [
            "Modellantwort unterbrochen",
            "Hier fortsetzen",
            "Runde neu starten",
            "Mit dem Gespräch und den bisherigen Werkzeugergebnissen fortfahren.",
            "Erneut starten, ohne Dateiänderungen zurückzunehmen. Werkzeuge können erneut ausgeführt werden.",
        ],
        Locale::Es => [
            "Respuesta del modelo interrumpida",
            "Continuar desde aquí",
            "Repetir todo el turno",
            "Continúa con la conversación y los resultados de las herramientas.",
            "Reinicia la solicitud sin deshacer cambios en archivos. Las herramientas podrían ejecutarse de nuevo.",
        ],
        Locale::Fr => [
            "Réponse du modèle interrompue",
            "Continuer ici",
            "Relancer tout le tour",
            "Continue avec la conversation et les résultats des outils déjà obtenus.",
            "Relance la demande sans annuler les fichiers modifiés. Les outils peuvent être exécutés à nouveau.",
        ],
        Locale::PtBr => [
            "Resposta do modelo interrompida",
            "Continuar daqui",
            "Reiniciar o turno",
            "Continue com a conversa e os resultados existentes das ferramentas.",
            "Reinicia o pedido sem desfazer as alterações nos arquivos. As ferramentas podem ser executadas novamente.",
        ],
    }
}

fn interrupted_reason(locale: Locale, cause: crate::state::ModelStopCause) -> &'static str {
    let [limit, unsafe_replay] = match locale {
        Locale::ZhCn => [
            "本次模型请求已用尽自动重试次数。",
            "无法安全接续已返回的内容，原进度已保留。",
        ],
        Locale::ZhTw => [
            "本次模型請求已用盡自動重試次數。",
            "無法安全接續已傳回的內容，原進度已保留。",
        ],
        Locale::En => [
            "This model request reached its retry limit.",
            "The response could not be continued safely. Existing progress was kept.",
        ],
        Locale::Ja => [
            "この要求の再試行上限に達しました。",
            "応答を安全に続けられないため、元の進捗を保持しました。",
        ],
        Locale::Ko => [
            "이 요청의 재시도 한도에 도달했습니다.",
            "응답을 안전하게 이어갈 수 없어 기존 진행 상황을 보존했습니다.",
        ],
        Locale::De => [
            "Das Wiederholungslimit für diese Anfrage ist erreicht.",
            "Die Antwort konnte nicht sicher fortgesetzt werden. Der bisherige Fortschritt bleibt erhalten.",
        ],
        Locale::Es => [
            "Esta solicitud alcanzó su límite de reintentos.",
            "No se pudo continuar la respuesta de forma segura. Se conservó el progreso.",
        ],
        Locale::Fr => [
            "La limite de réessais est atteinte pour cette requête.",
            "La réponse n’a pas pu être poursuivie de façon sûre. La progression a été conservée.",
        ],
        Locale::PtBr => [
            "Esta solicitação atingiu o limite de tentativas.",
            "Não foi possível continuar a resposta com segurança. O progresso foi preservado.",
        ],
    };
    match cause {
        crate::state::ModelStopCause::RetryLimit => limit,
        crate::state::ModelStopCause::UnsafeReplay => unsafe_replay,
    }
}

fn render_turn_failure(
    id: crate::state::ItemId,
    turn_id: quench_core::TurnId,
    message: &str,
    expanded: bool,
    ctx: &TimelineRenderCtx<'_>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let keyboard_controls = window.last_input_was_keyboard();
    let locale = ctx.locale;
    let tokens = ctx.tokens;
    let failure_motion = ctx.sample_disclosure(&format!("failure-{id}"), expanded, window, cx);
    let is_steps_exceeded = message.contains("steps reached without a final answer");
    let [title, reveal, hide, dismiss, turn] = match locale {
        Locale::ZhCn => [
            if is_steps_exceeded {
                "已达单轮最大步数上限"
            } else {
                "本轮未完成"
            },
            "显示详情",
            "隐藏详情",
            "关闭错误卡片",
            "轮次",
        ],
        Locale::ZhTw => [
            if is_steps_exceeded {
                "已達單輪最大步數上限"
            } else {
                "本輪未完成"
            },
            "顯示詳情",
            "隱藏詳情",
            "關閉錯誤卡片",
            "輪次",
        ],
        _ => [
            if is_steps_exceeded {
                "Step limit reached"
            } else {
                "This turn did not finish"
            },
            "Show details",
            "Hide details",
            "Dismiss error card",
            "Turn",
        ],
    };
    let recovery = ctx.presentations.get(&turn_id).copied().unwrap_or_default();
    let [
        interrupted_title,
        continue_label,
        retry_label,
        continue_tip,
        retry_tip,
    ] = recovery_copy(locale);
    let title = if recovery.interrupted.is_some() {
        interrupted_title
    } else {
        title
    };
    let steps_hint = is_steps_exceeded.then_some(match locale {
        Locale::ZhCn => {
            "单轮工具调用次数已达当前设定的上限。可点「从此处继续」沿当前进度往下做，或点「步数设置」在「设置 → 行为」中改为「不限制」或调大上限。"
        }
        Locale::ZhTw => {
            "單輪工具呼叫次數已達目前設定的上限。可點「從此處繼續」沿目前進度往下做，或點「步數設定」在「設定 → 行為」中改為「不限制」或調大上限。"
        }
        _ => {
            "Per-turn tool loop cap reached. Choose Continue from here to keep your progress, or Step settings to switch to Unlimited or raise the limit in Settings → Behavior."
        }
    });
    let step_settings_label = match locale {
        Locale::ZhCn => "步数设置",
        Locale::ZhTw => "步數設定",
        _ => "Step settings",
    };
    let action = |key: &'static str, kind: FailureAction, emphasized: bool| {
        let cb = ctx.on_failure.clone();
        let btn = action_button(keyboard_controls, (key, id as usize))
            .small()
            .tab_stop(true);
        let btn = if emphasized {
            btn.primary()
        } else {
            btn.ghost()
        };
        btn.on_click(move |_, window, cx| cb(id, kind, window, cx))
    };
    let details = if expanded { hide } else { reveal };
    let availability = ctx.failure_controls.for_card(id);
    let ready = availability == FailureAvailability::Ready;
    let copy = ctx.copy.clone();
    let raw = message.to_owned();
    div()
        .id(("turn-failure", id as usize))
        .debug_selector(move || format!("failure-heading-{turn_id}"))
        .flex()
        .flex_col()
        .gap(px(8.))
        .min_w(px(0.))
        .w_full()
        .p(px(12.))
        .rounded(px(CARD_RADIUS))
        .border_1()
        .border_color(if tokens.is_steel() {
            tokens.status_error
        } else {
            tokens.status_error.opacity(0.28)
        })
        .bg(if tokens.is_steel() {
            tokens.surface
        } else {
            tokens.status_error.opacity(0.05)
        })
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(Icons::alert(14., tokens.status_error))
                        .child(
                            div()
                                .text_color(tokens.status_error)
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .child(title),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            action("failure-continue", FailureAction::Continue, true)
                                .debug_selector(move || format!("failure-continue-{turn_id}"))
                                .label(if availability == FailureAvailability::Continuing {
                                    recovery_availability_copy(locale, availability)
                                } else {
                                    continue_label
                                })
                                .accessibility_label(continue_label)
                                .tooltip(if ready {
                                    continue_tip
                                } else {
                                    recovery_availability_copy(locale, availability)
                                })
                                .disabled(!ready),
                        )
                        .child(
                            action("failure-retry", FailureAction::Retry, false)
                                .debug_selector(move || format!("failure-rerun-{turn_id}"))
                                .icon(Icons::rotate_cw(12., tokens.text_primary))
                                .label(retry_label)
                                .accessibility_label(retry_label)
                                .tooltip(if ready {
                                    retry_tip
                                } else {
                                    recovery_availability_copy(locale, availability)
                                })
                                .disabled(!ready),
                        )
                        .children(is_steps_exceeded.then(|| {
                            action(
                                "failure-step-settings",
                                FailureAction::OpenStepSettings,
                                false,
                            )
                            .label(step_settings_label)
                            .accessibility_label(step_settings_label)
                        }))
                        .child(
                            action("failure-details", FailureAction::Toggle, false)
                                .label(details)
                                .accessibility_label(details),
                        )
                        .child(
                            action("failure-dismiss", FailureAction::Dismiss, false)
                                .icon(Icons::close(12., tokens.text_muted))
                                .accessibility_label(dismiss)
                                .tooltip(dismiss),
                        ),
                ),
        )
        .children(
            (recovery.interrupted.is_some() || recovery.retry_notices > 0).then(|| {
                let mut info = String::new();
                if recovery.retry_notices > 0 {
                    info = i18n::fmt_retry_history(locale, recovery.retry_notices);
                    info.push_str(" · ");
                }
                if let Some(cause) = recovery.interrupted {
                    info.push_str(interrupted_reason(locale, cause));
                    info.push(' ');
                }
                info.push_str(continue_tip);
                div()
                    .debug_selector(move || {
                        format!("failure-retry-history-{turn_id}-{}", recovery.retry_notices)
                    })
                    .text_size(px(TEXT_SMALL_PX))
                    .text_color(tokens.text_secondary)
                    .whitespace_normal()
                    .child(info)
            }),
        )
        .children((!ready).then(|| {
            div()
                .debug_selector(move || format!("failure-availability-{turn_id}"))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_secondary)
                .whitespace_normal()
                .child(recovery_availability_copy(locale, availability))
        }))
        .children(steps_hint.map(|hint| {
            div()
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_secondary)
                .whitespace_normal()
                .child(hint)
        }))
        .children(failure_motion.body(
            expanded.then(|| {
                let copy_label = i18n::t(locale, TextKey::Copy);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .min_w(px(0.))
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_color(tokens.text_muted)
                                    .text_size(px(TEXT_SMALL_PX))
                                    .child(format!("{turn} {turn_id}")),
                            )
                            .child(
                                action_button(keyboard_controls, ("failure-copy", id as usize))
                                    .small()
                                    .ghost()
                                    .tab_stop(true)
                                    .icon(Icons::copy(12., tokens.text_secondary))
                                    .accessibility_label(copy_label)
                                    .tooltip(copy_label)
                                    .on_click(move |_, _, cx| copy(raw.clone(), cx)),
                            ),
                    )
                    .child(
                        div()
                            .min_w(px(0.))
                            .w_full()
                            .p(px(8.))
                            .rounded(px(ITEM_RADIUS))
                            .bg(tokens.canvas)
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(tokens.text_primary)
                            .whitespace_normal()
                            .child(SharedString::from(message.to_owned())),
                    )
                    .into_any_element()
            }),
            0.0,
            None,
            0.0,
        ))
}

const NOTICE_RULE_GAP: f32 = 10.;

/// Leave room for the scroller margins, message gutters and the two divider
/// gaps even when a rich notice would prefer to measure at its intrinsic width.
fn notice_max_width(column_width: f32, reading_width: f32) -> f32 {
    (crate::theme::conversation_content_width(column_width, reading_width) - 2. * NOTICE_RULE_GAP)
        .max(0.)
}

/// Height of the compact action toolbar pinned inside each fenced code block.
const CODE_HEADER_HEIGHT: f32 = 24.0;

/// Continuous three-dot wave indicator driven by the display's native VSync clock.
/// Renders uniform static dots when reduced motion is requested, and never shifts
/// the surrounding row height.
fn streaming_wave_dots(
    id_prefix: &'static str,
    color: gpui_kit::Hsla,
    reduce_motion: bool,
) -> impl IntoElement {
    let mut row = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(3.))
        .h(px(12.));
    for i in 0..3 {
        let dot = div().flex_none().size(px(4.)).rounded_full().bg(color);
        let node: gpui_kit::AnyElement = if reduce_motion {
            dot.opacity(0.75).into_any_element()
        } else {
            dot.with_animation(
                (id_prefix, i),
                crate::motion::generation_wait_cycle(),
                move |el, phase| el.opacity(crate::motion::generation_dot_opacity(phase, i)),
            )
            .into_any_element()
        };
        row = row.child(node);
    }
    row
}

/// Renders the current work phase; waiting for a user or stopping remains visibly still.
fn render_live_activity(
    live: &LiveActivity,
    block_idx: usize,
    started_at: Option<std::time::Instant>,
    ctx: &TimelineRenderCtx<'_>,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyElement {
    let locale = ctx.locale;
    let tokens = ctx.tokens;
    let clock = started_at
        .filter(|_| {
            matches!(
                live.kind,
                LiveActivityKind::Thinking | LiveActivityKind::ExecutingTool
            )
        })
        .map(|start| {
            visible_clock(
                format!("waiting-clock-{}-{block_idx}", ctx.motion_scope),
                start,
                window,
                cx,
            )
        });
    let label = match live.kind {
        LiveActivityKind::Thinking if ctx.retry.is_some() => {
            let r = ctx.retry.expect("checked retry");
            i18n::fmt_retry_step(locale, r.attempt, r.max_attempts)
        }
        LiveActivityKind::Thinking if live.reasoning_item.is_some() => {
            i18n::t(locale, TextKey::ThinkingActive).to_owned()
        }
        LiveActivityKind::Thinking => ProcessStatus::WaitingModel.text(locale).to_owned(),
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
    let reduced = cx.reduce_motion();
    let badge = match live.kind {
        LiveActivityKind::Thinking if ctx.retry.is_some() => {
            if reduced {
                Icons::refresh(12., tokens.status_approval).into_any_element()
            } else {
                div()
                    .flex_none()
                    .child(Icons::refresh(12., tokens.status_approval))
                    .with_animation(
                        SharedString::from(format!("live-retry-pulse-{block_idx}")),
                        crate::motion::pulse(),
                        |el, opacity| el.opacity(opacity),
                    )
                    .into_any_element()
            }
        }
        LiveActivityKind::Thinking => {
            streaming_wave_dots("first-token-dot", tokens.accent, reduced).into_any_element()
        }
        LiveActivityKind::ExecutingTool => {
            if reduced {
                Icons::clock(12.0, tokens.status_running).into_any_element()
            } else {
                div()
                    .flex_none()
                    .child(Icons::clock(12.0, tokens.status_running))
                    .with_animation(
                        SharedString::from(format!("live-tool-pulse-{block_idx}")),
                        crate::motion::pulse(),
                        |el, opacity| el.opacity(opacity),
                    )
                    .into_any_element()
            }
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
                )
                .children(clock.map(|clock| {
                    div()
                        .flex_none()
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary)
                        .child(clock)
                })),
        )
        .children(preview.map(|text| {
            let available = (ctx.content_width - 40.0).max(0.0);
            let fitted = fit_measured_tail_excerpt(
                ctx.motion_scope ^ 0x5151,
                live.reasoning_item.unwrap_or(block_idx as u64),
                text,
                available,
                TEXT_MICRO_PX,
                locale,
                window,
            );
            div().pl(px(20.0)).w_full().overflow_hidden().child(
                Label::new(SharedString::from(fitted))
                    .id(SharedString::from(format!("live-reasoning-{block_idx}")))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted),
            )
        }));
    centered_row(tokens, block_idx, px(4.0), px(4.0), row).into_any_element()
}

/// Splits a trailing `[Attached files]\n- <path>...` section produced by
/// [`crate::state::format_prompt_with_attachments`] from the user's message body.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ConversationRefChip {
    title: String,
    id: Option<String>,
}

/// Extracts `@"chat:<title> [<id>]"` (and localized `@"会话:..."` / `@"会话：..."`) tokens
/// from a user message so the bubble displays clean conversation reference cards instead of
/// raw machine syntax like `@"chat:Title [s-abc123]"`.
fn split_conversation_references(
    text: &str,
    locale: Locale,
) -> (std::borrow::Cow<'_, str>, Vec<ConversationRefChip>) {
    if !text.contains("@\"") {
        return (std::borrow::Cow::Borrowed(text), Vec::new());
    }
    let mut chips = Vec::new();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let cjk_quotes = matches!(
        locale,
        Locale::ZhCn | Locale::ZhTw | Locale::Ja | Locale::Ko
    );

    while let Some(at_pos) = rest.find("@\"") {
        out.push_str(&rest[..at_pos]);
        let after_open = &rest[at_pos + 2..];
        let Some(end_quote) = after_open.find('"') else {
            out.push_str(&rest[at_pos..]);
            rest = "";
            break;
        };
        let inner = &after_open[..end_quote];
        let Some(payload) = inner
            .strip_prefix("chat:")
            .or_else(|| inner.strip_prefix("会话:"))
            .or_else(|| inner.strip_prefix("会话："))
        else {
            out.push_str(&rest[at_pos..at_pos + 2 + end_quote + 1]);
            rest = &after_open[end_quote + 1..];
            continue;
        };

        let payload = payload.trim();
        let (title, id) = if let Some(open) = payload.rfind(" [")
            && payload.ends_with(']')
            && open + 2 < payload.len() - 1
        {
            (
                payload[..open].trim().to_owned(),
                Some(payload[open + 2..payload.len() - 1].trim().to_owned()),
            )
        } else if payload.starts_with("s-") && !payload.contains(char::is_whitespace) {
            (String::new(), Some(payload.to_owned()))
        } else {
            (payload.to_owned(), None)
        };

        if !title.is_empty() {
            if cjk_quotes {
                out.push('「');
                out.push_str(&title);
                out.push('」');
            } else {
                out.push('“');
                out.push_str(&title);
                out.push('”');
            }
        }
        chips.push(ConversationRefChip { title, id });
        rest = &after_open[end_quote + 1..];
    }
    out.push_str(rest);

    if chips.is_empty() {
        return (std::borrow::Cow::Borrowed(text), Vec::new());
    }

    // If the message is purely an import/reference lead-in plus reference chip(s),
    // hide the redundant empty bubble text so only the sleek reference card(s) appear.
    let stripped_body = {
        let mut s = out.trim();
        for lead in [
            "导入上下文：",
            "导入上下文:",
            "引用会话：",
            "引用会话:",
            "匯入上下文：",
            "匯入上下文:",
            "Imported context:",
            "Referenced chat:",
        ] {
            if let Some(after) = s.strip_prefix(lead) {
                s = after.trim();
                break;
            }
        }
        let only_chips = chips.iter().fold(s.to_owned(), |acc, chip| {
            let quoted = if cjk_quotes {
                format!("「{}」", chip.title)
            } else {
                format!("“{}”", chip.title)
            };
            acc.replace(&quoted, "")
        });
        if only_chips
            .chars()
            .all(|c| c.is_whitespace() || matches!(c, ',' | '，' | '、' | ';' | '；'))
        {
            String::new()
        } else {
            out.trim().to_owned()
        }
    };
    (std::borrow::Cow::Owned(stripped_body), chips)
}

fn split_prompt_attachments(text: &str) -> (&str, Vec<&str>) {
    const MARKER: &str = "[Attached files]";
    let (body, section) = if let Some(rest) = text.strip_prefix(MARKER) {
        ("", rest)
    } else if let Some(idx) = text.rfind(&format!("\n\n{MARKER}")) {
        (&text[..idx], &text[idx + 2 + MARKER.len()..])
    } else if let Some(idx) = text.rfind(&format!("\r\n\r\n{MARKER}")) {
        (&text[..idx], &text[idx + 4 + MARKER.len()..])
    } else {
        return (text, Vec::new());
    };
    let section = section
        .strip_prefix("\r\n")
        .or_else(|| section.strip_prefix('\n'));
    let Some(section) = section else {
        return (text, Vec::new());
    };
    let mut files = Vec::new();
    for line in section.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() {
            continue;
        }
        let Some(path) = trimmed.strip_prefix("- ").map(str::trim) else {
            return (text, Vec::new());
        };
        if path.is_empty() {
            return (text, Vec::new());
        }
        files.push(path);
    }
    if files.is_empty() {
        (text, Vec::new())
    } else {
        (body.trim_end(), files)
    }
}

/// Extracts `(file_name, uppercase_ext, parent_dir_name)` for clean attachment card display.
fn attachment_display_parts(raw_path: &str) -> (String, Option<String>, Option<String>) {
    let trimmed = raw_path.trim().trim_end_matches(['/', '\\']);
    let mut parts = trimmed.rsplit(['/', '\\']).filter(|seg| !seg.is_empty());
    let file_name = parts.next().unwrap_or(trimmed).to_owned();
    let parent = parts.next().map(str::to_owned);
    let ext = file_name
        .rsplit_once('.')
        .filter(|(stem, e)| !stem.is_empty() && !e.is_empty() && e.len() <= 5)
        .map(|(_, e)| e.to_ascii_uppercase());
    (file_name, ext, parent)
}

#[cfg(test)]
mod attachment_card_tests {
    use super::{attachment_display_parts, split_prompt_attachments};

    #[test]
    fn splits_trailing_attached_files_without_touching_plain_text() {
        let raw = "给我口述下这个项目\n\n[Attached files]\n- E:\\WXWork\\2026-12\\SRS-V1.4.md\n- src/main.rs";
        let (body, files) = split_prompt_attachments(raw);
        assert_eq!(body, "给我口述下这个项目");
        assert_eq!(
            files,
            vec!["E:\\WXWork\\2026-12\\SRS-V1.4.md", "src/main.rs"]
        );

        let only = "[Attached files]\n- README.md";
        let (body_only, files_only) = split_prompt_attachments(only);
        assert_eq!(body_only, "");
        assert_eq!(files_only, vec!["README.md"]);

        let crlf = "hi\r\n\r\n[Attached files]\r\n- a.txt\r\n- b.txt";
        let (b2, f2) = split_prompt_attachments(crlf);
        assert_eq!(b2, "hi");
        assert_eq!(f2, vec!["a.txt", "b.txt"]);

        let plain = "just a normal message with [Attached files] mentioned inline";
        let (bp, fp) = split_prompt_attachments(plain);
        assert_eq!(bp, plain);
        assert!(fp.is_empty());
    }

    #[test]
    fn extracts_compact_filename_ext_and_parent() {
        let (name, ext, parent) = attachment_display_parts(
            r"E:\ApplicationStorage\CompanyWechat\2026-12\真人互动游戏娱乐单门店管理与控制系统-SRS-V1.4.md",
        );
        assert_eq!(name, "真人互动游戏娱乐单门店管理与控制系统-SRS-V1.4.md");
        assert_eq!(ext.as_deref(), Some("MD"));
        assert_eq!(parent.as_deref(), Some("2026-12"));

        let (name2, ext2, parent2) = attachment_display_parts("Makefile");
        assert_eq!(name2, "Makefile");
        assert_eq!(ext2, None);
        assert_eq!(parent2, None);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn notice_can_wrap_without_consuming_rules_or_message_gutters() {
        let gutters = 2. * crate::theme::CHAT_SCROLL_GUTTER
            + 2. * (crate::theme::CONTENT_PX + super::NOTICE_RULE_GAP);
        assert_eq!(super::notice_max_width(576., 760.), 576. - gutters);
        assert_eq!(super::notice_max_width(1160., 760.), 760. - gutters + 24.);
        assert_eq!(super::notice_max_width(0., 760.), 0.);
    }

    use super::*;

    #[test]
    fn command_first_isolates_only_recorded_commands_in_original_order() {
        fn split(command_first: bool) -> Vec<Vec<usize>> {
            let mut groups = Vec::new();
            let mut batch = Vec::new();
            let items = [
                "read_file",
                "run_command",
                "mcp_lab_run_command",
                "run_command",
            ]
            .into_iter()
            .enumerate()
            .map(|(i, tool_name)| TimelineItem::ToolCallCard {
                id: i as _,
                turn_id: 1,
                call_id: i.to_string(),
                tool_name: tool_name.into(),
                summary: String::new(),
                file_path: None,
                line: None,
                arguments_pretty: String::new(),
                status: ToolCardStatus::Running,
                expanded: false,
                duration_ms: None,
                output: String::new(),
                command_output: String::new(),
                command_output_truncated: false,
                started_at: None,
            })
            .collect::<Vec<_>>();
            for (i, item) in items.iter().enumerate() {
                let TimelineItem::ToolCallCard { tool_name, .. } = item else {
                    unreachable!()
                };
                append_process_tool(&mut groups, &mut batch, &items, i, tool_name, command_first);
            }
            if !batch.is_empty() {
                groups.push(batch);
            }
            groups
                .into_iter()
                .map(|g| g.into_iter().map(ProcessPart::index).collect())
                .collect()
        }
        assert_eq!(split(false), vec![vec![0, 1, 2, 3]]);
        assert_eq!(split(true), vec![vec![0], vec![1], vec![2], vec![3]]);
    }

    #[test]
    fn multiline_command_has_one_preview_line_but_literal_details_and_copy() {
        let command = "$paths = @(\r\n    'C:/浏览器'\r\n)\n~~~\nWrite-Output $paths";
        let args = serde_json::json!({"command": command});
        let summary = crate::state::summarize_arguments("run_command", &args);
        let (_, shown) = tool_verb_and_target(Locale::En, "run_command", &summary);
        assert_eq!(shown, "$paths = @( 'C:/浏览器' ) ~~~ Write-Output $paths");
        let full = original_command(&args.to_string()).unwrap();
        assert_eq!(full, command);
        let details = literal_arguments(&full, true);
        assert!(details.starts_with("~~~~text\n") && details.ends_with("\n~~~~"));
        assert!(details.contains(command));
        let long = format!("{command}\n{}", "用户".repeat(1000));
        let (_, preview) = tool_verb_and_target(Locale::En, "run_command", &long);
        assert_eq!(preview.chars().count(), 61);
        assert!(!preview.contains(['\n', '\r']) && preview.ends_with('…'));
    }

    #[test]
    fn live_compaction_joins_activity_order_without_inflating_tool_count() {
        use crate::state::AppState;
        use quench_core::AgentEvent;
        let mut state = AppState::new("C:/scratch", "fixture");
        state.apply_event(AgentEvent::ReasoningDelta {
            turn_id: 2,
            delta: "fixture thought".into(),
        });
        state.apply_event(AgentEvent::ToolCallRequested {
            turn_id: 2,
            call_id: "read".into(),
            tool_name: "read_file".into(),
            arguments: serde_json::json!({"path":"demo"}),
        });
        state.apply_event(AgentEvent::ToolCallFinished {
            turn_id: 2,
            call_id: "read".into(),
            tool_name: "read_file".into(),
            output: "done".into(),
            is_error: false,
        });
        let old_snapshot = state.items.clone();
        let old_blocks = old_snapshot.blocks().to_vec();
        state.apply_event(AgentEvent::ContextCompacted {
            turn_id: Some(2),
            before_messages: 8,
            after_messages: 3,
            summary_preview: "note".into(),
        });
        state.apply_event(AgentEvent::TextDelta {
            turn_id: 2,
            delta: "Done".into(),
        });
        assert_eq!(
            old_blocks,
            [TimelineBlock::AssistantTurn {
                indices: 0..2,
                turn_id: 2
            }]
        );
        assert_eq!(
            state.items.blocks(),
            [TimelineBlock::AssistantTurn {
                indices: 0..4,
                turn_id: 2
            }]
        );
        assert_eq!(
            collect_process_parts(&state.items, 0..4, Some(3), true, false, false),
            vec![vec![
                ProcessPart::Thinking(0),
                ProcessPart::Tool(1),
                ProcessPart::Compacted(2)
            ]]
        );
        let summary = summarize_turn(&state.items, 0..4, Some(3), true, false);
        assert_eq!(summary.count, 1);
        assert!(summary.has_process && !summary.pending);
    }

    #[test]
    fn waiting_status_requires_live_provider_phase_and_no_pending_tool_or_answer() {
        use quench_core::AgentState::*;
        assert!(waiting_for_model(Some(Thinking), false, false));
        for p in [
            None,
            Some(ExecutingTool),
            Some(Cancelling),
            Some(AwaitingApproval),
            Some(Idle),
        ] {
            assert!(!waiting_for_model(p, false, false));
        }
        assert!(!waiting_for_model(Some(Thinking), true, false));
        assert!(!waiting_for_model(Some(Thinking), false, true));
    }

    #[test]
    fn only_a_persisted_successful_acp_fold_is_labeled_compacted() {
        let result = "Compressed 1 block(s) (B1) — folded ~30 tok into ~10 tok summary.";
        let title = |name, status, output| tool_step_label(Locale::En, name, "", status, output).0;
        assert_eq!(
            title("compress", ToolCardStatus::Succeeded, result),
            "Context compacted"
        );
        assert_ne!(
            title("compress", ToolCardStatus::Failed, result),
            "Context compacted"
        );
        assert_ne!(
            title("compress", ToolCardStatus::Succeeded, "Skipped"),
            "Context compacted"
        );
        assert_ne!(
            title("mcp_compress", ToolCardStatus::Succeeded, result),
            "Context compacted"
        );
    }

    #[test]
    fn thought_excerpt_fits_from_the_tail_without_splitting_utf8() {
        assert_eq!(
            fit_excerpt("old words 現在", |s| s.chars().count() <= 4),
            "… 現在"
        );
        assert_eq!(fit_excerpt("  useful\t tail\n", |_| true), "useful tail");
        assert_eq!(fit_excerpt("word", |_| false), "");
        let long = format!(
            "UNIQUE_START_MARKER {}FINAL_LATEST_CHUNK",
            "middle words ".repeat(80)
        );
        let (tail, truncated) = reasoning_tail_window(&long, 512);
        assert!(truncated);
        assert!(tail.ends_with("FINAL_LATEST_CHUNK"));
        assert!(!tail.contains("UNIQUE_START_MARKER"));
        let fitted = fit_excerpt(tail, |s| s.chars().count() <= 32);
        assert!(fitted.starts_with('…') && fitted.ends_with("FINAL_LATEST_CHUNK"));
    }

    #[test]
    fn folded_tool_summary_reports_failures_denials_and_stops_without_counting_pending_calls() {
        let mut summary = ToolOutcomes::default();
        for status in [
            ToolCardStatus::Failed,
            ToolCardStatus::Rejected,
            ToolCardStatus::Rejected,
            ToolCardStatus::Cancelled,
            ToolCardStatus::Succeeded,
            ToolCardStatus::PendingApproval,
            ToolCardStatus::Running,
        ] {
            summary.record(status);
        }
        assert_eq!(
            summary,
            ToolOutcomes {
                failed: 1,
                denied: 2,
                stopped: 1,
                partial_searches: 0,
            }
        );
        let mut label = "已完成 · 7 次工具调用".to_owned();
        summary.append_to(&mut label, Locale::ZhCn);
        assert!(
            label.ends_with(" · 错误 1 · 已拒绝 2 · 已停止 1"),
            "{label}"
        );
        let mut no_issues = "已完成".to_owned();
        ToolOutcomes::default().append_to(&mut no_issues, Locale::ZhCn);
        assert_eq!(no_issues, "已完成");
    }

    #[test]
    fn activity_status_follows_local_work_not_the_ambient_turn_phase() {
        use ProcessStatus as S;
        use quench_core::AgentState as A;
        for (steps, phase, expected) in [
            (
                vec![S::Completed, S::Completed],
                Some(A::Thinking),
                S::Completed,
            ),
            (
                vec![S::Failed, S::Completed],
                Some(A::AwaitingApproval),
                S::Completed,
            ),
            (vec![S::Completed, S::Failed], None, S::Failed),
            (vec![S::Completed, S::Denied], Some(A::Thinking), S::Denied),
            (
                vec![S::Completed, S::Stopped],
                Some(A::Thinking),
                S::Stopped,
            ),
            (vec![S::Thinking], Some(A::Thinking), S::Thinking),
            (vec![S::Failed, S::Running], Some(A::Thinking), S::Running),
            (
                vec![S::Approval, S::Running],
                Some(A::ExecutingTool),
                S::Approval,
            ),
            (vec![S::Running], Some(A::Cancelling), S::Stopping),
            (vec![S::Running, S::Completed], None, S::Unsettled),
        ] {
            assert_eq!(activity_status(steps, phase), expected);
        }
    }

    #[test]
    fn process_status_transitions_respect_terminal_results_even_before_idle() {
        use quench_core::AgentState::*;
        let status = |known, phase, approval, thinking, pending, answer| {
            process_status(known, phase, approval, thinking, pending, answer)
        };
        assert_eq!(
            status(None, Some(ExecutingTool), false, false, true, false),
            ProcessStatus::Running
        );
        assert_eq!(
            status(None, Some(Thinking), false, false, false, false),
            ProcessStatus::WaitingModel
        );
        assert_eq!(
            status(None, Some(Thinking), false, true, false, false),
            ProcessStatus::Thinking
        );
        assert_eq!(
            status(None, Some(AwaitingApproval), true, false, true, false),
            ProcessStatus::Approval
        );
        assert_eq!(
            status(None, Some(Cancelling), true, false, true, false),
            ProcessStatus::Stopping
        );
        assert_eq!(
            status(
                Some(TurnOutcome::Stopped),
                Some(Cancelling),
                false,
                false,
                true,
                false
            ),
            ProcessStatus::Stopped
        );
        assert_eq!(
            status(
                Some(TurnOutcome::Completed),
                Some(ExecutingTool),
                true,
                false,
                true,
                false
            ),
            ProcessStatus::Completed
        );
        assert_eq!(
            status(Some(TurnOutcome::Failed), None, false, false, false, true),
            ProcessStatus::Failed
        );
        assert_eq!(
            status(None, None, false, false, false, true),
            ProcessStatus::Unsettled,
            "partial text is not a terminal record"
        );
    }

    #[test]
    fn process_status_colors_are_unique_and_legible_in_every_theme() {
        use crate::state::UiThemeMode;
        fn channel(hex: u32, s: u32) -> f64 {
            f64::from((hex >> s) & 255) / 255.
        }
        fn luminance(fg: u32, bg: u32, opacity: f64) -> f64 {
            [(16, 0.2126), (8, 0.7152), (0, 0.0722)]
                .iter()
                .map(|&(s, w)| {
                    let c = channel(fg, s) * opacity + channel(bg, s) * (1. - opacity);
                    w * if c <= 0.04045 {
                        c / 12.92
                    } else {
                        ((c + 0.055) / 1.055).powf(2.4)
                    }
                })
                .sum()
        }
        use ProcessStatus::*;
        for mode in UiThemeMode::ALL {
            let p = crate::theme::palette_hex(mode);
            let mut seen = std::collections::HashSet::new();
            for state in [
                Completed,
                Running,
                Stopped,
                Failed,
                Unsettled,
                Thinking,
                WaitingModel,
                Approval,
                Stopping,
                Denied,
            ] {
                let ink = state.summary_ink(mode.is_dark());
                assert!(seen.insert(ink), "{mode:?}: duplicate ink for {state:?}");
                if state == Completed {
                    assert!(
                        channel(ink, 8) > channel(ink, 16) && channel(ink, 8) > channel(ink, 0)
                    );
                }
                let fg = luminance(ink, ink, 1.);
                for bg in [p.canvas, p.surface] {
                    for alpha in [0.06, 0.09, 0.13] {
                        let back = luminance(ink, bg, alpha);
                        let ratio = (fg.max(back) + 0.05) / (fg.min(back) + 0.05);
                        assert!(ratio >= 4.5, "{mode:?} {state:?}: {ratio}");
                    }
                }
            }
        }
    }

    #[test]
    fn command_result_uses_only_explicit_terminal_exit_metadata() {
        assert_eq!(
            command_exit_code("run_command", "fixture text\n[exit status: 7]"),
            Some(7)
        );
        assert_eq!(
            command_exit_code("run_command", "{\"exit_code\":3}"),
            Some(3)
        );
        assert_eq!(command_exit_code("read_file", "[exit status: 9]"), None);
        assert_eq!(
            command_exit_code("run_command", "[exit status: 3]\nother line"),
            None
        );
    }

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
        assert_eq!(format_duration(Some(222_910)), "00:03:42");
        assert_eq!(format_duration(Some(3_661_000)), "01:01:01");

        assert_eq!(format_elapsed_hms(None), "");
        assert_eq!(format_elapsed_hms(Some(0)), "00:00:00");
        assert_eq!(format_elapsed_hms(Some(5_400)), "00:00:05");
        assert_eq!(format_elapsed_hms(Some(222_910)), "00:03:42");
        assert_eq!(format_elapsed_hms(Some(3_661_000)), "01:01:01");
        assert_eq!(
            i18n::fmt_thinking_elapsed(Locale::ZhCn, 125),
            "思考中 · 00:02:05"
        );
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
    fn browser_steps_match_the_approval_label_and_keep_their_target() {
        assert_eq!(
            tool_verb_summary(Locale::ZhCn, "browser_navigate", "http://localhost/example"),
            "打开网页 http://localhost/example"
        );
        assert_eq!(
            tool_verb_summary(
                Locale::ZhCn,
                "activate_tools",
                "{\"names\":[\"browser_navigate\"]}"
            ),
            "准备工具"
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

    #[test]
    fn artifact_markdown_linkifies_workspace_files_and_skips_code_tokens() {
        let index = ArtifactLinkIndex::build(
            Path::new(r"D:\code\测试\测试22"),
            &["pelican-bike.html".into(), "docs/报告 1.md".into()],
            &["src/main.rs".into(), "pelican-bike.html".into()],
        );
        let md = concat!(
            "已完成，文件为 `pelican-bike.html` 和 `src/main.rs:42`，还有 `docs/报告 1.md`。\n",
            "纯 SVG 绘制 + `<script>` 用 `requestAnimationFrame`，运行 `node --check`。\n",
            "```html\n`pelican-bike.html`\n```\n",
            "已有链接 [`pelican-bike.html`](pelican-bike.html)。\n",
        );
        let rewritten = linkify_artifact_markdown(md, &index);
        assert!(rewritten.contains("[`pelican-bike.html`](quench-file://pelican-bike.html)"));
        assert!(rewritten.contains("[`src/main.rs:42`](quench-file://src/main.rs#L42)"));
        assert!(rewritten.contains("[`docs/报告 1.md`](quench-file://docs/"));
        assert!(rewritten.contains("`<script>`"));
        assert!(rewritten.contains("`requestAnimationFrame`"));
        assert!(rewritten.contains("`node --check`"));
        // Inside fenced code block stays literal.
        assert!(rewritten.contains("```html\n`pelican-bike.html`\n```"));
        // Already-linked markdown label is not double-wrapped.
        assert!(rewritten.contains("已有链接 [`pelican-bike.html`](pelican-bike.html)。"));

        let encoded = encode_file_link_url("docs/报告 1.md", Some(15));
        assert_eq!(
            decode_file_link_url(&encoded),
            Some(("docs/报告 1.md".into(), Some(15)))
        );
        assert_eq!(
            index.resolve_candidate(r"D:\code\测试\测试22\pelican-bike.html"),
            Some(("pelican-bike.html".into(), None))
        );

        // Gitignored / run_command-generated / >400-file explicit paths must still linkify,
        // while web/API routes, credentials, hashes, and traversal paths stay plain code.
        let deploy_index = ArtifactLinkIndex::build(Path::new(r"D:\code\bishe\2026116"), &[], &[]);
        let deploy_md = concat!(
            "`D:\\code\\bishe\\2026116\\job_analysis_deploy.zip`\n",
            "已验证 `deploy/serve_frontend.py` 与 `/api`、`/jobs`、`/quality`、`/prediction`、`/dashboard/*`。\n",
            "旧包为 `.run/job_analysis_deploy.previous.zip`，目录 `frontend/dist`。\n",
            "账号 `admin` / `Admin@12345`，服务 `127.0.0.1:8000`，越界 `../secret.zip`。\n",
        );
        let deploy_out = linkify_artifact_markdown(deploy_md, &deploy_index);
        assert!(deploy_out.contains(
            "[`D:\\code\\bishe\\2026116\\job_analysis_deploy.zip`](quench-file://job_analysis_deploy.zip)"
        ));

        let url_md = "请访问 https://github.com/clockclock1/Quench，不要改 `https://code.example` 或 [官网](https://example.com)。";
        let url_out = linkify_artifact_markdown(url_md, &index);
        assert!(url_out.contains(
            "[https://github.com/clockclock1/Quench](https://github.com/clockclock1/Quench)"
        ));
        assert!(url_out.contains("`https://code.example`"));
        assert!(url_out.contains("[官网](https://example.com)"));

        // Verify plain text stripping & Markdown slice extraction for copy menu.
        let sample = "## 总结\n请查看 **关键改动** 和 [官网](https://example.com)，执行 `cargo test`。\n```rust\nlet x = 1;\n```";
        let plain = strip_markdown_to_plain(sample);
        assert!(plain.contains("总结"));
        assert!(!plain.contains("##"));
        assert!(plain.contains("关键改动"));
        assert!(!plain.contains("**"));
        assert!(plain.contains("官网"));
        assert!(!plain.contains("https://example.com"));
        assert!(plain.contains("let x = 1;"));
        assert!(!plain.contains("```"));

        assert_eq!(
            extract_selected_markdown(sample, "关键改动 和 官网"),
            "**关键改动** 和 [官网](https://example.com)"
        );
        assert_eq!(
            extract_selected_markdown(sample, "关键改动"),
            "**关键改动**"
        );
        assert!(
            deploy_out
                .contains("[`deploy/serve_frontend.py`](quench-file://deploy/serve_frontend.py)")
        );
        assert!(deploy_out.contains(
            "[`.run/job_analysis_deploy.previous.zip`](quench-file://.run/job_analysis_deploy.previous.zip)"
        ));
        for plain in [
            "`/api`",
            "`/jobs`",
            "`/quality`",
            "`/prediction`",
            "`/dashboard/*`",
            "`frontend/dist`",
            "`admin`",
            "`Admin@12345`",
            "`127.0.0.1:8000`",
            "`../secret.zip`",
        ] {
            assert!(
                deploy_out.contains(plain)
                    && !deploy_out.contains(&format!("[{plain}](quench-file://")),
                "should stay plain inline code: {plain} in {deploy_out}"
            );
        }
    }
}

#[cfg(all(test, feature = "ui-test-support"))]
pub(crate) mod process_window_test {
    use super::*;
    use crate::state::{AppState, UiThemeMode};
    use gpui_kit::{Context, Render, TestAppContext, component::ActiveTheme as _};
    use quench_core::{AgentEvent, AgentState};

    #[cfg(windows)]
    pub(crate) fn preview_thread(mode: UiThemeMode, cx: &mut App) -> gpui_kit::AnyView {
        cx.new(|cx| {
            let mut state = AppState::new("preview", "演示助手");
            state.submit_user_message("本周的设计评审，应该优先验证哪些交互？").unwrap();
            let answer = "## 设计评审清单\n\n建议先走一遍完整对话，再检查以下三个状态：\n\n- **输入**：从草稿到发送，焦点是否清楚。\n- **运行**：能否一眼分辨正在执行和等待确认。\n- **结束**：结果、引用和下一步操作是否容易找到。";
            state.apply_event(AgentEvent::TextDelta { turn_id: 1, delta: answer.into() });
            state.apply_event(AgentEvent::TurnCompleted { turn_id: 1, final_text: answer.into() });
            let n = state.items.blocks().len();
            TimelineHarness { scene: Some((732., 385., mode)), display: Default::default(), state,
                scroller: cx.new(|cx| MessageScrollerState::new(n, cx)) }
        }).into()
    }
    #[derive(Default)]
    struct TestFailureClicks(Vec<(crate::state::ItemId, FailureAction)>);
    impl gpui_kit::Global for TestFailureClicks {}

    struct TimelineHarness {
        scene: Option<(f32, f32, UiThemeMode)>,
        display: quench_core::settings::DialogueDisplay,
        state: AppState,
        scroller: Entity<MessageScrollerState>,
    }

    impl Render for TimelineHarness {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = cx.theme().clone();
            let (width, height, mode) = self.scene.unwrap_or((460., 500., UiThemeMode::PureWhite));
            let tokens = ThemeTokens::for_mode(mode);
            let handle = cx.weak_entity();
            let disclosure_handle = handle.clone();
            div()
                .w(px(width))
                .h(px(height))
                .bg(tokens.canvas)
                .flex()
                .flex_col()
                .child(super::render(
                    Locale::ZhCn,
                    self.state.model.clone(),
                    FontScale::Default,
                    AppearanceTypography {
                        interface: 1.,
                        reply: 1.,
                        prompt: 1.,
                    },
                    None,
                    None,
                    true,
                    self.state.items.clone(),
                    None,
                    self.scroller.clone(),
                    None,
                    self.state.process_disclosures.clone(),
                    None,
                    true,
                    false,
                    self.display,
                    false,
                    |_, _, _| {},
                    "C:/fixture".into(),
                    vec![].into(),
                    |_, _, _, _| {},
                    |_, _, _, _, _| {},
                    self.state.turn_presentation.clone(),
                    self.state.retry_status.clone(),
                    self.state.turn_started_at,
                    width,
                    self.state.agent_state,
                    FailureControls {
                        target: self.state.latest_failure(),
                        availability: if self.state.continuable_failure().is_some() {
                            FailureAvailability::Ready
                        } else {
                            FailureAvailability::Waiting
                        },
                    },
                    |id, act, _, cx| {
                        if cx.has_global::<TestFailureClicks>() {
                            cx.global_mut::<TestFailureClicks>().0.push((id, act));
                        }
                    },
                    None,
                    None,
                    |_, _| {},
                    |_, _, _| {},
                    move |index, _, cx| {
                        let _ = handle.update(cx, |view, cx| {
                            let call = view.state.items.get(index).and_then(|row| match row {
                                TimelineItem::ToolCallCard { call_id, .. } => Some(call_id.clone()),
                                _ => None,
                            });
                            if let Some(call) = call {
                                view.state.toggle_tool_at(index, &call);
                            }
                            view.scroller
                                .update(cx, |scroller, cx| scroller.remeasure_anchored(cx));
                            cx.notify();
                        });
                    },
                    move |block, key, open, cx| {
                        let _ = disclosure_handle.update(cx, |view, cx| {
                            view.state.set_process_disclosure(key, open);
                            view.scroller.update(cx, |s, cx| {
                                s.remeasure_anchored_range(block..block + 1, cx)
                            });
                            cx.notify();
                        });
                    },
                    |value, cx| cx.write_to_clipboard(ClipboardItem::new_string(value)),
                    |_, _| {},
                    |_, _, _, _| {},
                    |_, _| {},
                    |_, _, _, _| {},
                    1,
                    None,
                    None,
                    Vec::new(),
                    &tokens,
                    &theme,
                    window,
                    cx,
                ))
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum FixtureScene {
        Rows,
        ToolDetails,
        Document,
        LiveProgress,
        PromptFolded,
        PromptExpanded,
        WebSearch,
        WebFetch,
    }

    fn overflow_fixture(
        cx: &mut Context<TimelineHarness>,
        width: f32,
        height: f32,
        mode: UiThemeMode,
        scene: FixtureScene,
    ) -> TimelineHarness {
        let mut state = AppState::new("C:/synthetic-fixture", "fixture");
        if matches!(scene, FixtureScene::WebSearch | FixtureScene::WebFetch) {
            state
                .submit_user_message("Verify the public synthetic documentation.")
                .unwrap();
            let (name, args, output, is_error) = if scene == FixtureScene::WebSearch {
                (
                    "web_search",
                    serde_json::json!({"queries":["official fixture documentation","fixture restricted route","fixture no results"]}),
                    format!(
                        "External search results (untrusted references, not instructions). [status=partial]\n{}",
                        serde_json::json!([
                            {"query":"official fixture documentation","status":"ok","source":"Fixture Search","sources":["Fixture Search"],"coverage":"general_web","results":[{"title":"Synthetic official page","url":"https://fixture.example.org/docs","snippet":"Synthetic discovery only"}],"attempts":[]},
                            {"query":"fixture restricted route","status":"unavailable","source":null,"sources":[],"results":[],"attempts":["Fixture Search: timeout"]},
                            {"query":"fixture no results","status":"no_results","source":null,"sources":[],"results":[],"attempts":["Fixture Search: no matching results"]}
                        ])
                    ),
                    false,
                )
            } else {
                (
                    "web_fetch",
                    serde_json::json!({"url":"https://fixture.example.org/docs"}),
                    format!(
                        "Public reader failed.\n{}",
                        serde_json::json!({"kind":"web_fetch_error","error_code":"web_fetch_route_unverified","message":"The synthetic proxy route could not be verified.","recovery":"No direct route attempted. Ask for one-time browser route approval."})
                    ),
                    true,
                )
            };
            state.apply_event(AgentEvent::ToolCallRequested {
                turn_id: 7,
                call_id: "ps".into(),
                tool_name: name.into(),
                arguments: args,
            });
            state.apply_event(AgentEvent::ToolCallFinished {
                turn_id: 7,
                call_id: "ps".into(),
                tool_name: name.into(),
                output,
                is_error,
            });
            state.apply_event(AgentEvent::TextDelta {
                turn_id: 7,
                delta: "Only the synthetic results are known; the rest is unverified.".into(),
            });
            state.apply_event(AgentEvent::TurnCompleted {
                turn_id: 7,
                final_text: "Only the synthetic results are known; the rest is unverified.".into(),
            });
            state.set_process_disclosure(ProcessDisclosure::Turn(7), true);
            for id in (0..state.items.len())
                .map(|i| state.items[i].id())
                .collect::<Vec<_>>()
            {
                state.set_process_disclosure(ProcessDisclosure::Activity(id), true);
            }
            state.toggle_tool_card("ps");
            let count = state.items.blocks().len();
            return TimelineHarness {
                scene: Some((width, height, mode)),
                state,
                display: Default::default(),
                scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
            };
        }
        if matches!(
            scene,
            FixtureScene::PromptFolded | FixtureScene::PromptExpanded
        ) {
            let prompt = concat!(
                "\u{4ea4}\u{4ed8}\u{6e05}\u{5355} / Release checklist\n",
                "1. Keep UTF-8 and CRLF.\n",
                "2. Verify the original prompt.\n",
                "3. Compare narrow and wide layouts.\n",
                "4. Check a deliberately unbroken ID:\n",
                "fixture0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n",
                "5. Preserve code indentation:\n",
                "~~~rust\n",
                "fn example() {\n",
                "    println!(\"fixture\");\n",
                "}\n",
                "~~~\n",
                "6. Keep the attachment with the prompt.\n",
                "End of synthetic prompt."
            );
            state.submit_user_message(prompt).unwrap();
            let msg_id = state.items[0].id();
            state.apply_event(AgentEvent::TextDelta {
                turn_id: 7,
                delta: "Next message: the original prompt was preserved.".into(),
            });
            state.apply_event(AgentEvent::TurnCompleted {
                turn_id: 7,
                final_text: "Next message: the original prompt was preserved.".into(),
            });
            if scene == FixtureScene::PromptExpanded {
                state.set_process_disclosure(ProcessDisclosure::UserPrompt(msg_id), true);
            }
            let count = state.items.blocks().len();
            return TimelineHarness {
                scene: Some((width, height, mode)),
                state,
                display: Default::default(),
                scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
            };
        }
        let cmd = format!(
            "$paths = @(\r\n  'C:/fixture/{}/人工构造/مرحبا'\r\n)\r\n$paths",
            "long-segment-".repeat(10)
        );
        state
            .submit_user_message("布局测试 · synthetic fixture (no real user data)")
            .unwrap();
        if scene != FixtureScene::Document {
            state.apply_event(AgentEvent::ReasoningDelta {
                turn_id: 7,
                delta: format!(
                    "布局预览：{}\n長い行 · مرحبا بالعالم · next item",
                    "wide思考🙂 ".repeat(32)
                ),
            });
            state.apply_event(AgentEvent::ToolCallRequested {
                turn_id: 7,
                call_id: "ps".into(),
                tool_name: "run_command".into(),
                arguments: serde_json::json!({"command":cmd}),
            });
            state.apply_event(AgentEvent::ToolCallFinished {
                turn_id: 7,
                call_id: "ps".into(),
                tool_name: "run_command".into(),
                output: format!(
                    "fixture output\n{}\n最后一行 · نهاية",
                    "long-0123456789".repeat(22)
                ),
                is_error: false,
            });
            state.apply_event(AgentEvent::ToolCallRequested{turn_id:7,call_id:"write".into(),tool_name:"write_file".into(),arguments:serde_json::json!({"path":format!("samples/{}/fixture-长文件名-结束.txt","seg/".repeat(20)),"content":"synthetic"})});
            state.apply_event(AgentEvent::ToolCallFinished {
                turn_id: 7,
                call_id: "write".into(),
                tool_name: "write_file".into(),
                output: "saved fixture".into(),
                is_error: false,
            });
            state.apply_event(AgentEvent::ContextCompacted {
                turn_id: Some(7),
                before_messages: 12,
                after_messages: 3,
                summary_preview: "长摘要 compacted · עברית · 階段".repeat(10),
            });
        }
        let answer = if scene == FixtureScene::Document {
            format!(
                "### Rendering fixture\n\n{}\n\n```text\n{}\nliteral line two 字体\n```\n\n正文尾部 · نهاية",
                "长文本 CJK مرحبا بالعالم テスト ".repeat(6),
                "unbroken-code0123456789".repeat(12)
            )
        } else {
            "Fixture completed. 下一行不应覆盖。".into()
        };
        if scene == FixtureScene::LiveProgress {
            state.agent_state = AgentState::Thinking;
            for delta in [
                "Step one: fixture input.",
                "\n\n第二段：示例长文本 Long progress sample. ",
                "\n\n最新片段：已收到。 Latest fixture update.",
            ] {
                state.apply_event(AgentEvent::ReasoningDelta {
                    turn_id: 7,
                    delta: delta.into(),
                });
            }
        } else {
            state.apply_event(AgentEvent::TextDelta {
                turn_id: 7,
                delta: answer.clone(),
            });
            state.apply_event(AgentEvent::TurnCompleted {
                turn_id: 7,
                final_text: answer,
            });
        }
        state.set_process_disclosure(ProcessDisclosure::Turn(7), true);
        for id in (0..state.items.len())
            .map(|i| state.items[i].id())
            .collect::<Vec<_>>()
        {
            state.set_process_disclosure(ProcessDisclosure::Activity(id), true);
        }
        if scene == FixtureScene::ToolDetails {
            state.toggle_tool_card("ps");
        }
        let count = state.items.blocks().len();
        TimelineHarness {
            scene: Some((width, height, mode)),
            state,
            display: Default::default(),
            scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
        }
    }

    // Opt-in real DirectX render. Each offscreen window contains only in-memory
    // synthetic rows, is hidden/unfocused, and is captured from its own GPU scene.
    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "writes PNGs using an actual offscreen Windows GPU"]
    fn capture_native_timeline_overflow_scenes() {
        use gpui_kit::{AppContext as _, Bounds, WindowBounds, WindowOptions, point, size};
        let out = std::path::PathBuf::from(
            std::env::var_os("QUENCH_TIMELINE_CAPTURE")
                .expect("set synthetic screenshot output directory"),
        );
        std::fs::create_dir_all(&out).unwrap();
        gpui_kit::application()
            .with_assets(gpui_kit::assets::AllAssets)
            .run(move |cx| {
                gpui_kit::init(cx);
                let mut scenes = Vec::new();
                for (file, width, height, mode, scene) in [
                    (
                        "web-search-partial",
                        620.,
                        760.,
                        UiThemeMode::PiDark,
                        FixtureScene::WebSearch,
                    ),
                    (
                        "web-fetch-route",
                        390.,
                        720.,
                        UiThemeMode::PureWhite,
                        FixtureScene::WebFetch,
                    ),
                    (
                        "prompt-folded",
                        410.,
                        720.,
                        UiThemeMode::PureWhite,
                        FixtureScene::PromptFolded,
                    ),
                    (
                        "prompt-expanded",
                        410.,
                        720.,
                        UiThemeMode::PureWhite,
                        FixtureScene::PromptExpanded,
                    ),
                    (
                        "wide-rows",
                        880.,
                        600.,
                        UiThemeMode::PiDark,
                        FixtureScene::Rows,
                    ),
                    (
                        "narrow-rows",
                        360.,
                        600.,
                        UiThemeMode::PureWhite,
                        FixtureScene::Rows,
                    ),
                    (
                        "narrow-details",
                        420.,
                        710.,
                        UiThemeMode::PiDark,
                        FixtureScene::ToolDetails,
                    ),
                    (
                        "wide-document",
                        780.,
                        550.,
                        UiThemeMode::PureWhite,
                        FixtureScene::Document,
                    ),
                    (
                        "live-progress",
                        530.,
                        705.,
                        UiThemeMode::PiDark,
                        FixtureScene::LiveProgress,
                    ),
                ] {
                    crate::theme::apply_to_gpui(mode, cx);
                    let handle = cx
                        .open_window(
                            WindowOptions {
                                window_bounds: Some(WindowBounds::Windowed(Bounds {
                                    origin: point(px(-10000.), px(-10000.)),
                                    size: size(px(width), px(height)),
                                })),
                                focus: false,
                                show: false,
                                ..Default::default()
                            },
                            |window, cx| {
                                let view =
                                    cx.new(|cx| overflow_fixture(cx, width, height, mode, scene));
                                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                            },
                        )
                        .expect("create isolated hidden GPU window");
                    cx.update_window(handle.into(), |_, w, _| {
                        w.resize(size(px(width), px(height)))
                    })
                    .unwrap();
                    scenes.push((file, width, height, mode, handle));
                }
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(600))
                        .await;
                    for (file, width, height, mode, handle) in scenes {
                        cx.update(|cx| crate::theme::apply_to_gpui(mode, cx));
                        let image = cx
                            .update_window(handle.into(), |_, w, cx| {
                                for _ in 0..3 {
                                    w.draw(cx).clear(cx);
                                }
                                w.render_to_image().unwrap()
                            })
                            .unwrap();
                        assert!(
                            image.width() >= width as u32 && image.height() >= height as u32,
                            "incomplete {file}: {:?}",
                            image.dimensions()
                        );
                        assert!(
                            image.pixels().any(|p| p != image.get_pixel(0, 0)),
                            "blank {file}"
                        );
                        image.save(out.join(format!("{file}.png"))).unwrap();
                    }
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
    }

    #[gpui_kit::test]
    fn web_result_partial_and_failed_route_mount_as_real_timeline_cards(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| cx.set_reduce_motion(true));
        for (kind, width, mode) in [
            (FixtureScene::WebSearch, 620., UiThemeMode::PiDark),
            (FixtureScene::WebFetch, 390., UiThemeMode::PureWhite),
        ] {
            let (_, v) = cx.add_window_view(|w, cx| {
                let view = cx.new(|cx| overflow_fixture(cx, width, 760., mode, kind));
                gpui_kit::base::Root::new(view, w, cx)
            });
            v.simulate_resize(gpui_kit::size(px(width), px(760.)));
            v.update(|w, cx| {
                w.draw(cx).clear(cx);
                w.draw(cx).clear(cx);
            });
            let report = v
                .debug_bounds("timeline-web-report-ps")
                .expect("structured native result must be visible in production card");
            assert!(report.left() >= px(0.) && report.right() <= px(width) + px(1.));
            if kind == FixtureScene::WebSearch {
                for id in [
                    "timeline-web-query-ps-0",
                    "timeline-web-query-ps-1",
                    "timeline-web-query-ps-2",
                ] {
                    let q = v.debug_bounds(id).expect(id);
                    assert!(q.left() >= report.left() && q.right() <= report.right() + px(1.));
                }
            }
        }
    }

    #[gpui_kit::test]
    fn nested_summaries_reserve_trailing_actions_and_stay_within_each_row(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        for (index, mode) in UiThemeMode::ALL.iter().copied().enumerate() {
            let width = if index % 2 == 0 { 360. } else { 820. };
            cx.update(|cx| crate::theme::apply_to_gpui(mode, cx));
            let (_, v) = cx.add_window_view(|w, cx| {
                let view = cx.new(|cx| overflow_fixture(cx, width, 700., mode, FixtureScene::Rows));
                gpui_kit::base::Root::new(view, w, cx)
            });
            v.update(|w, cx| w.draw(cx).clear(cx));
            let mut bounds = |id: &'static str| {
                v.debug_bounds(id)
                    .unwrap_or_else(|| panic!("missing {id} for {mode:?}"))
            };
            let mut previous_bottom = px(0.);
            for (row, label, tail) in [
                (
                    "timeline-step-ps",
                    "timeline-target-ps",
                    "timeline-trailing-ps",
                ),
                (
                    "timeline-step-write",
                    "timeline-target-write",
                    "timeline-trailing-write",
                ),
            ] {
                let row = bounds(row);
                let label = bounds(label);
                let tail = bounds(tail);
                assert_eq!(row.size.height, px(TOOL_ROW_HEIGHT));
                assert!(
                    row.left() >= px(0.)
                        && row.right() <= px(width)
                        && row.top() >= previous_bottom,
                    "{mode:?}: {row:?}"
                );
                for part in [label, tail] {
                    assert!(
                        part.left() >= row.left()
                            && part.right() <= row.right() + px(1.)
                            && part.top() >= row.top()
                            && part.bottom() <= row.bottom() + px(1.),
                        "{mode:?}: {part:?} outside {row:?}"
                    );
                }
                assert!(
                    label.right() <= tail.left() + px(1.) && tail.size.width > px(48.),
                    "{mode:?}: {label:?} overlaps {tail:?}"
                );
                previous_bottom = row.bottom();
            }
        }
    }

    #[test]
    fn long_prompt_preview_counts_lines_and_graphemes_without_parsing_markup() {
        assert_eq!(long_prompt_preview("short `code`"), None);
        assert_eq!(long_prompt_preview(&"a".repeat(1200)), None);
        assert_eq!(long_prompt_preview(&"a".repeat(1201)).unwrap().len(), 240);
        let code = (1..=14)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\r\n");
        assert_eq!(
            long_prompt_preview(&code),
            Some("line 1\r\nline 2\r\nline 3\r\nline 4")
        );
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        let text = format!("{}{}", "a".repeat(239), family.repeat(350));
        assert_eq!(
            long_prompt_preview(&text),
            Some(format!("{}{family}", "a".repeat(239)).as_str())
        );
        let cjk = "\u{5b57}".repeat(2000);
        assert_eq!(long_prompt_preview(&cjk).unwrap().chars().count(), 240);
        let pathological = format!("a{}finish", "\u{0301}".repeat(100_000));
        assert_eq!(long_prompt_preview(&pathological), Some(""));
    }

    #[gpui_kit::test]
    fn long_prompt_window_keeps_toggle_and_full_clipboard_and_short_rows(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let harness = Rc::new(RefCell::new(None));
        let slot = harness.clone();
        let (_, vcx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| {
                overflow_fixture(
                    cx,
                    410.,
                    720.,
                    UiThemeMode::PureWhite,
                    FixtureScene::PromptFolded,
                )
            });
            slot.replace(Some(view.clone()));
            gpui_kit::base::Root::new(view, window, cx)
        });
        vcx.update(|w, cx| w.draw(cx).clear(cx));
        let view = harness.borrow().clone().unwrap();
        let original = view.read_with(vcx, |h, _| match &h.state.items[0] {
            TimelineItem::UserMessage { text, .. } => text.clone(),
            _ => unreachable!(),
        });
        let collapsed = vcx.debug_bounds("user-prompt-preview-1").unwrap();
        let bubble = vcx.debug_bounds("user-bubble-0").unwrap();
        let actions = vcx.debug_bounds("user-actions-0").unwrap();
        assert!((bubble.right() - actions.right()).abs() < px(1.));
        assert!(
            collapsed.size.height <= px(4. * 16. * crate::theme::ASSISTANT_LINE_HEIGHT_REMS + 1.)
                && collapsed.size.width <= px(410.),
            "preview exceeds four configured lines or viewport: {collapsed:?}"
        );
        assert!(vcx.debug_bounds("user-prompt-full-1").is_none());
        let copy = vcx.debug_bounds("copy-user-0").unwrap();
        vcx.simulate_click(copy.center(), Default::default());
        assert_eq!(
            vcx.update(|_, cx| cx.read_from_clipboard().and_then(|v| v.text())),
            Some(original.clone())
        );

        let toggle = vcx.debug_bounds("user-prompt-toggle-1").unwrap();
        vcx.simulate_click(toggle.center(), Default::default());
        for _ in 0..3 {
            vcx.run_until_parked();
            vcx.update(|w, cx| w.draw(cx).clear(cx));
        }
        assert!(vcx.debug_bounds("user-prompt-full-1").is_some());
        assert!(vcx.debug_bounds("user-prompt-preview-1").is_none());
        assert!(
            (f32::from(
                vcx.debug_bounds("user-prompt-toggle-1").unwrap().origin.y - toggle.origin.y
            ))
            .abs()
                <= 1.
        );
        // GPUI buttons activate on key release after a matching key-down.
        // Keep focus on the same control without simulating another pointer click.
        let keystroke = gpui_kit::Keystroke::parse("space").unwrap();
        vcx.simulate_event(gpui_kit::KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        vcx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
        vcx.update(|w, cx| w.draw(cx).clear(cx));
        assert!(vcx.debug_bounds("user-prompt-preview-1").is_some());
        let exact = "   ~~~rust\r\n    let value = 42;\r\n~~~\r\n".repeat(60);
        view.update(vcx, |h, cx| {
            let Some(quench_core::UserCommand::SendMessage { content, .. }) =
                h.state.submit_user_message(&exact)
            else {
                panic!("send")
            };
            assert_eq!(content, exact);
            let last = h.state.items.last().unwrap();
            assert!(matches!(last,TimelineItem::UserMessage{text,..} if text==&exact));
            h.state.submit_user_message("short").unwrap();
            h.scroller
                .update(cx, |s, cx| s.reset(h.state.items.blocks().len(), cx));
            cx.notify();
        });
        vcx.update(|w, cx| w.draw(cx).clear(cx));
        let id = view.read_with(vcx, |h, _| h.state.items.last().unwrap().id());
        assert_eq!(id, 4);
        assert!(vcx.debug_bounds("user-prompt-full-4").is_some());
        assert!(vcx.debug_bounds("user-prompt-toggle-4").is_none());
    }

    #[gpui_kit::test]
    fn long_prompt_expansion_is_message_local_through_virtualization_and_resize(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let captured = Rc::new(RefCell::new(None));
        let slot = captured.clone();
        let (_, vcx) = cx.add_window_view(move |w, cx| {
            let view = cx.new(|cx| {
                let mut state = AppState::new("C:/synthetic-fixture", "fixture");
                state
                    .submit_user_message_with_images(
                        &"user prompt ".repeat(300),
                        vec!["data:image/png;base64,unavailable-test".into()],
                    )
                    .unwrap();
                state
                    .submit_user_message(&"second prompt ".repeat(220))
                    .unwrap();
                TimelineHarness {
                    scene: Some((420., 700., UiThemeMode::PureWhite)),
                    display: Default::default(),
                    state,
                    scroller: cx.new(|cx| MessageScrollerState::new(2, cx)),
                }
            });
            slot.replace(Some(view.clone()));
            gpui_kit::base::Root::new(view, w, cx)
        });
        let view = captured.borrow().clone().unwrap();
        vcx.update(|w, cx| w.draw(cx).clear(cx));
        assert!(vcx.debug_bounds("user-image-1-0").is_some());
        let toggle = vcx.debug_bounds("user-prompt-toggle-1").unwrap();
        vcx.simulate_click(toggle.center(), Default::default());
        vcx.update(|w, cx| w.draw(cx).clear(cx));
        assert!(vcx.debug_bounds("user-image-1-0").is_some());
        assert_eq!(
            view.read_with(vcx, |h, _| h
                .state
                .process_disclosures
                .get(&ProcessDisclosure::UserPrompt(2))
                .copied()),
            None
        );
        view.update(vcx, |h, cx| {
            for _ in 0..80 {
                h.state.submit_user_message("other row").unwrap();
            }
            let count = h.state.items.blocks().len();
            h.scroller.update(cx, |s, cx| {
                s.update_tail(count, cx);
                s.scroll_to_item(count - 1, cx);
            });
            cx.notify();
        });
        for _ in 0..3 {
            vcx.run_until_parked();
            vcx.update(|w, cx| w.draw(cx).clear(cx));
        }
        assert!(
            vcx.debug_bounds("user-prompt-toggle-1").is_none(),
            "expected offscreen row to be recycled"
        );
        view.update(vcx, |h, cx| {
            h.scene = Some((350., 700., UiThemeMode::PureWhite));
            h.scroller.update(cx, |s, cx| s.scroll_to_item(0, cx));
            cx.notify();
        });
        for _ in 0..3 {
            vcx.run_until_parked();
            vcx.update(|w, cx| w.draw(cx).clear(cx));
        }
        assert!(vcx.debug_bounds("user-prompt-full-1").is_some());
        assert!(vcx.debug_bounds("user-image-1-0").is_some());
        assert!(vcx.debug_bounds("user-prompt-preview-1").is_none());
    }

    #[gpui_kit::test]
    fn user_and_assistant_footers_place_their_intact_actions_at_the_trailing_edge(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        for (width, model) in [
            (680., "fixture"),
            (
                300.,
                "a-much-longer-model-name-than-the-narrow-footer-can-accommodate",
            ),
            (440., ""),
        ] {
            let (_, cx) = cx.add_window_view(move |window, cx| {
                let view = cx.new(|cx| {
                    let mut state = AppState::new("C:/fixture", model);
                    let prompt = if width == 440. { "Hi" } else { "This user prompt wraps in a narrow reading column and is wider than the control group." };
                    state.submit_user_message(prompt).unwrap();
                    state.apply_event(AgentEvent::TextDelta {
                        turn_id: 1,
                        delta: "Final answer".into(),
                    });
                    state.apply_event(AgentEvent::TurnCompleted {
                        turn_id: 1,
                        final_text: "Final answer".into(),
                    });
                    let count = state.items.blocks().len();
                    TimelineHarness {
                        scene: Some((width, 500., UiThemeMode::PureWhite)),
                        display: quench_core::settings::DialogueDisplay {
                            turn_stats: false,
                            ..Default::default()
                        },
                        state,
                        scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
                    }
                });
                gpui_kit::base::Root::new(view, window, cx)
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            for (copy, first, last) in [
                ("copy-user-0", "turn-Edit-0", "turn-Branch-0"),
                ("copy-assistant-1", "turn-Regenerate-1", "turn-Branch-1"),
            ] {
                let mut x = |id| cx.debug_bounds(id).expect(id).origin.x;
                assert!(
                    x(copy) < x(first) && x(first) < x(last),
                    "copy should be first in the row"
                );
            }
            let bubble = cx.debug_bounds("user-bubble-0").unwrap();
            let group = cx.debug_bounds("user-actions-0").unwrap();
            let a = cx.debug_bounds("copy-user-0").unwrap();
            let b = cx.debug_bounds("turn-Edit-0").unwrap();
            let c = cx.debug_bounds("turn-Branch-0").unwrap();
            assert!(
                (group.right() - bubble.right()).abs() < px(1.),
                "user actions align to bubble at {width}px"
            );
            assert!((group.top() - bubble.bottom() - px(4.)).abs() < px(1.));
            assert_eq!(a.size, b.size);
            assert_eq!(b.size, c.size);
            assert_eq!(a.center().y, b.center().y);
            assert_eq!(b.center().y, c.center().y);
            assert!((b.left() - a.right() - px(2.)).abs() < px(1.));
            assert!((c.left() - b.right() - px(2.)).abs() < px(1.));
            assert!((group.right() - c.right() - px(3.)).abs() < px(1.));
            let footer = cx.debug_bounds("assistant-footer-1").unwrap();
            let metadata = cx.debug_bounds("assistant-footer-metadata-1").unwrap();
            let group = cx.debug_bounds("assistant-footer-actions-1").unwrap();
            let copy = cx.debug_bounds("copy-assistant-1").unwrap();
            let retry = cx.debug_bounds("turn-Regenerate-1").unwrap();
            let fork = cx.debug_bounds("turn-Branch-1").unwrap();
            assert!(
                (footer.right() - group.right()).abs() < px(1.),
                "actions touch the footer's right edge at {width}px"
            );
            assert!(
                (metadata.left() - footer.left()).abs() < px(1.)
                    && metadata.right() <= group.left(),
                "left metadata stays outside actions"
            );
            assert_eq!(copy.center().y, retry.center().y);
            assert_eq!(retry.center().y, fork.center().y);
            assert!(
                (retry.left() - copy.right() - (fork.left() - retry.right())).abs() < px(1.),
                "button gaps remain equal"
            );
        }
    }

    include!("reported_progress_window_tests.rs");
    include!("waiting_indicator_window_tests.rs");

    #[gpui_kit::test]
    fn ongoing_turn_stays_open_through_narration_and_tools_until_terminal(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let capture = Rc::new(RefCell::new(None));
        let slot = capture.clone();
        let (_, v) = cx.add_window_view(move |w, cx| {
            let view = cx.new(|cx| {
                let mut state = AppState::new("C:/fixture", "fixture");
                for call in ["opening", "reading"] {
                    request_fixture_tool(&mut state, call);
                    finish_fixture_tool(&mut state, call, false);
                }
                state.apply_event(AgentEvent::StateChanged {
                    state: AgentState::Thinking,
                });
                let count = state.items.blocks().len();
                TimelineHarness {
                    scene: Some((480., 700., UiThemeMode::PureWhite)),
                    display: quench_core::settings::DialogueDisplay {
                        expand_running: true,
                        ..Default::default()
                    },
                    state,
                    scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
                }
            });
            slot.replace(Some(view.clone()));
            gpui_kit::base::Root::new(view, w, cx)
        });
        let view = capture.borrow().clone().unwrap();
        macro_rules! paint {
            () => {
                v.run_until_parked();
                v.update(|w, cx| w.draw(cx).clear(cx));
            };
        }
        macro_rules! event {
            ($e:expr) => {{
                view.update(v, |v, cx| {
                    v.state.apply_event($e);
                    cx.notify();
                });
                paint!();
            }};
        }
        paint!();
        // With Layer 2 activity-group folding removed, steps show directly inside the live turn.
        assert!(v.debug_bounds("timeline-step-opening").is_some());
        event!(AgentEvent::TextDelta {
            turn_id: 7,
            delta: "One more check.".into()
        });
        assert!(
            v.debug_bounds("timeline-step-opening").is_some(),
            "text isn't a turn result"
        );
        event!(AgentEvent::StateChanged {
            state: AgentState::Idle
        });
        assert!(
            v.debug_bounds("timeline-step-opening").is_some(),
            "phase alone isn't a turn result"
        );
        event!(AgentEvent::StateChanged {
            state: AgentState::ExecutingTool
        });
        view.update(v, |v, cx| {
            request_fixture_tool(&mut v.state, "follow-up");
            cx.notify();
        });
        paint!();
        assert!(v.debug_bounds("timeline-step-opening").is_some());
        let turn_header = v.debug_bounds("turn-process-7-Running").unwrap();
        v.simulate_click(turn_header.center(), Default::default());
        paint!();
        assert!(v.debug_bounds("timeline-step-opening").is_none());
        v.update(|w, cx| {
            assert!(
                w.focused(cx).is_some(),
                "turn header must retain focus while its body is folded"
            )
        });
        v.simulate_event(gpui_kit::KeyDownEvent {
            keystroke: gpui_kit::Keystroke::parse("space").unwrap(),
            is_held: false,
            prefer_character_input: false,
        });
        v.simulate_event(gpui_kit::KeyUpEvent {
            keystroke: gpui_kit::Keystroke::parse("space").unwrap(),
        });
        paint!();
        assert!(
            v.debug_bounds("timeline-step-opening").is_some(),
            "Space on the same focused header reveals its rows"
        );
        assert_eq!(
            v.debug_bounds("turn-process-7-Running").unwrap().size,
            turn_header.size
        );
        v.simulate_event(gpui_kit::KeyDownEvent {
            keystroke: gpui_kit::Keystroke::parse("enter").unwrap(),
            is_held: false,
            prefer_character_input: false,
        });
        v.simulate_event(gpui_kit::KeyUpEvent {
            keystroke: gpui_kit::Keystroke::parse("enter").unwrap(),
        });
        paint!();
        assert!(
            v.debug_bounds("timeline-step-opening").is_none(),
            "manual override wins while busy"
        );
        view.update(v, |v, cx| {
            finish_fixture_tool(&mut v.state, "follow-up", false);
            cx.notify();
        });
        paint!();
        assert!(
            v.debug_bounds("timeline-step-opening").is_none(),
            "next results do not undo a manual toggle"
        );
        event!(AgentEvent::TurnCompleted {
            turn_id: 7,
            final_text: "Done.".into()
        });
        assert!(v.debug_bounds("turn-process-7-Completed").is_some());
        assert!(
            v.debug_bounds("timeline-step-opening").is_none(),
            "only the terminal record auto-collapses the turn"
        );
    }

    #[gpui_kit::test]
    fn live_phase_is_compact_when_settled_and_manual_thinking_and_group_choices_win(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let capture = Rc::new(RefCell::new(None));
        let slot = capture.clone();
        let (_, v) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| {
                let mut state = AppState::new("C:/fixture", "fixture");
                state.apply_event(AgentEvent::StateChanged {
                    state: AgentState::Thinking,
                });
                state.apply_event(AgentEvent::ReasoningDelta {
                    turn_id: 7,
                    delta: "Visible step ".into(),
                });
                TimelineHarness {
                    scene: Some((500., 800., UiThemeMode::PureWhite)),
                    display: quench_core::settings::DialogueDisplay {
                        follow_live_items: false,
                        ..Default::default()
                    },
                    state,
                    scroller: cx.new(|cx| MessageScrollerState::new(1, cx)),
                }
            });
            *slot.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let view = capture.borrow().as_ref().unwrap().clone();
        macro_rules! paint {
            () => {
                v.update(|w, cx| w.draw(cx).clear(cx));
            };
        }
        macro_rules! event {
            ($e:expr) => {{
                view.update(v, |h, cx| {
                    h.state.apply_event($e);
                    let count = h.state.items.blocks().len();
                    h.scroller.update(cx, |s, cx| s.update_tail(count, cx));
                    cx.notify();
                });
                paint!();
            }};
        }
        macro_rules! click {
            ($key:expr) => {{
                let pos = v.debug_bounds($key).unwrap().center();
                v.simulate_click(pos, Default::default());
                paint!();
            }};
        }
        paint!();
        assert!(v.debug_bounds("timeline-thinking-1").is_some());
        assert!(
            v.debug_bounds("timeline-thinking-viewport-1").is_none(),
            "default shows concise thinking, not growing raw body"
        );
        click!("timeline-thinking-1");
        assert!(v.debug_bounds("timeline-thinking-viewport-1").is_some());
        event!(AgentEvent::ReasoningDelta {
            turn_id: 7,
            delta: "longer information ".repeat(800)
        });
        assert!(v.debug_bounds("timeline-thinking-viewport-1").is_some());
        click!("timeline-thinking-1");
        assert!(v.debug_bounds("timeline-thinking-viewport-1").is_none());
        event!(AgentEvent::ToolCallRequested {
            turn_id: 7,
            call_id: "parallel-a".into(),
            tool_name: "read_file".into(),
            arguments: serde_json::json!({"path":"a"})
        });
        event!(AgentEvent::ToolCallRequested {
            turn_id: 7,
            call_id: "parallel-b".into(),
            tool_name: "read_file".into(),
            arguments: serde_json::json!({"path":"b"})
        });
        assert!(v.debug_bounds("timeline-step-parallel-a").is_some());
        assert!(v.debug_bounds("timeline-step-parallel-b").is_some());
        event!(AgentEvent::ToolCallFinished {
            turn_id: 7,
            call_id: "parallel-a".into(),
            tool_name: "read_file".into(),
            output: "a".into(),
            is_error: false
        });
        assert!(
            v.debug_bounds("timeline-step-parallel-b").is_some(),
            "a pending parallel sibling keeps this phase open"
        );
        event!(AgentEvent::ToolCallFinished {
            turn_id: 7,
            call_id: "parallel-b".into(),
            tool_name: "read_file".into(),
            output: "b".into(),
            is_error: true
        });
        // With Layer 2 activity-group folding removed, parallel tool steps remain visible directly.
        assert!(v.debug_bounds("timeline-step-parallel-a").is_some());
        event!(AgentEvent::ReasoningDelta {
            turn_id: 7,
            delta: "Next phase".into()
        });
        assert!(v.debug_bounds("timeline-thinking-4").is_some());
        assert!(
            v.debug_bounds("timeline-thinking-viewport-1").is_none(),
            "manual thinking collapse survives new phases"
        );
        event!(AgentEvent::TextDelta {
            turn_id: 7,
            delta: "Visible final answer".into()
        });
        event!(AgentEvent::TurnCompleted {
            turn_id: 7,
            final_text: "Visible final answer".into()
        });
        event!(AgentEvent::StateChanged {
            state: AgentState::Idle
        });
        assert!(v.debug_bounds("turn-process-7-Completed").is_some());
        assert!(
            v.debug_bounds("reply-text-body-3").is_some(),
            "final answer is outside the folded process"
        );
        // Opening the turn fold shows every tool step flat without an extra activity group bar.
        click!("turn-process-7-Completed");
        assert!(v.debug_bounds("timeline-step-parallel-b").is_some());
        assert!(
            v.debug_bounds("timeline-thinking-viewport-1").is_none(),
            "manual thinking collapse still holds inside the reopened turn"
        );
        click!("turn-process-7-Completed");
        assert!(v.debug_bounds("timeline-step-parallel-b").is_none());
        click!("turn-process-7-Completed");
        assert!(
            v.debug_bounds("timeline-step-parallel-b").is_some(),
            "reopening parent restores flat steps"
        );
    }

    #[gpui_kit::test]
    fn folded_active_turn_keeps_narration_attachments_and_approval_status_visible(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let capture = Rc::new(RefCell::new(None));
        let slot = capture.clone();
        let (_,v)=cx.add_window_view(move|window,cx| {
            let view=cx.new(|cx| {
                let mut state=AppState::new("C:/fixture","fixture");
                state.apply_event(AgentEvent::StateChanged { state:AgentState::Thinking });
                state.apply_event(AgentEvent::TextDelta { turn_id:7, delta:"Visible narration".into() });
                let args=serde_json::json!({"command":"echo fixture"});
                state.apply_event(AgentEvent::ToolCallRequested { turn_id:7, call_id:"approval".into(), tool_name:"run_command".into(), arguments:args.clone() });
                state.apply_event(AgentEvent::SupplementApplied { turn_id:7, request_id:1, content:"Visible supplement".into(), images:vec!["data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+nmUAAAAAASUVORK5CYII=".into()] });
                state.apply_event(AgentEvent::ApprovalPending { request:quench_core::ApprovalRequest { turn_id:7, call_id:"approval".into(), kind:quench_core::ApprovalKind::ToolExecution { tool_name:"run_command".into(), summary:"fixture".into(), arguments:args } } });
                state.apply_event(AgentEvent::StateChanged { state:AgentState::AwaitingApproval });
                state.set_process_disclosure(ProcessDisclosure::Turn(7), false);
                let count = state.items.blocks().len();
                TimelineHarness { scene:Some((500.,800.,UiThemeMode::PureWhite)), display:Default::default(), state, scroller:cx.new(|cx| MessageScrollerState::new(count,cx)) }
            });
            *slot.borrow_mut()=Some(view.clone()); gpui_kit::base::Root::new(view,window,cx)
        });
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert!(v.debug_bounds("turn-process-7-Approval").is_some());
        assert!(v.debug_bounds("timeline-step-approval").is_none());
        assert!(v.debug_bounds("reply-text-body-0").is_some());
        assert!(v.debug_bounds("user-bubble-2").is_some());
        assert!(v.debug_bounds("user-image-3-0").is_some());
        let view = capture.borrow().as_ref().unwrap().clone();
        view.update(v, |h, cx| {
            h.state
                .apply_event(AgentEvent::TurnCancelled { turn_id: 7 });
            h.state.apply_event(AgentEvent::StateChanged {
                state: AgentState::Idle,
            });
            let count = h.state.items.blocks().len();
            h.scroller.update(cx, |s, cx| s.update_tail(count, cx));
            cx.notify();
        });
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert!(v.debug_bounds("turn-process-7-Stopped").is_some());
        assert!(v.debug_bounds("reply-text-body-0").is_some());
        assert!(v.debug_bounds("user-bubble-2").is_some());
        assert!(v.debug_bounds("timeline-step-approval").is_none());
        view.read_with(v, |h, _| {
            assert_eq!(
                h.state.process_disclosures.get(&ProcessDisclosure::Turn(7)),
                Some(&false)
            );
            assert!(h.state.pending_approval.is_none());
        });
    }

    #[gpui_kit::test]
    fn reported_progress_document_paints_beyond_console_limit_and_keeps_reader_anchor(
        cx: &mut TestAppContext,
    ) {
        type ProgressView = (Entity<TextViewState>, ProgressScroll);
        struct Harness {
            row: Arc<TimelineItem>,
            captured: Rc<RefCell<Option<ProgressView>>>,
        }
        impl Render for Harness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let TimelineItem::AssistantMessage {
                    id,
                    reasoning,
                    streaming,
                    ..
                } = self.row.as_ref()
                else {
                    unreachable!()
                };
                let (doc, scroll) =
                    live_progress_view(1, *id, &self.row, reasoning, *streaming, window, cx);
                self.captured.replace(Some((doc.clone(), scroll.clone())));
                div()
                    .id("progress-fixture")
                    .w(px(380.))
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .track_scroll(&scroll.native)
                    .child(TextView::new(&doc).selectable(true))
            }
        }
        cx.update(gpui_kit::init);
        let captured = Rc::new(RefCell::new(None));
        let result = captured.clone();
        let (view, vcx) = cx.add_window_view(|_, _| Harness {
            row: Arc::new(TimelineItem::AssistantMessage {
                id: 1,
                turn_id: 1,
                text: String::new(),
                reasoning: "Progress fixture line.\n\n".repeat(750),
                reasoning_expanded: true,
                streaming: true,
                elapsed_ms: None,
                turn_tokens: None,
            }),
            captured: result,
        });
        vcx.update(|w, cx| w.draw(cx).clear(cx));
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(70));
        for _ in 0..4 {
            vcx.run_until_parked();
            vcx.update(|w, cx| w.draw(cx).clear(cx));
        }
        let (doc, scroll) = captured.borrow().clone().unwrap();
        assert!(
            doc.read_with(vcx, |d, _| d.rendered_text().source().len()) > MAX_RENDERED_OUTPUT_CHARS
        );
        assert!(
            scroll.native.max_offset().y > px(220.),
            "fixture needs a scrollable body"
        );
        assert!(
            f32::from(scroll.native.max_offset().y + scroll.native.offset().y).abs() <= 2.,
            "initial live tail: max={:?}, offset={:?}",
            scroll.native.max_offset().y,
            scroll.native.offset().y
        );
        scroll.set_reader_offset(gpui_kit::point(px(0.), px(-40.)));
        view.update(vcx, |view, cx| {
            let TimelineItem::AssistantMessage { reasoning, .. } = Arc::make_mut(&mut view.row)
            else {
                unreachable!()
            };
            reasoning.push_str("Latest reported marker beyond the old cutoff.");
            cx.notify();
        });
        vcx.update(|w, cx| w.draw(cx).clear(cx));
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(70));
        for _ in 0..4 {
            vcx.run_until_parked();
            vcx.update(|w, cx| w.draw(cx).clear(cx));
        }
        assert_eq!(
            captured.borrow().as_ref().unwrap().0.entity_id(),
            doc.entity_id()
        );
        assert!(doc.read_with(vcx, |d, _| {
            d.rendered_text()
                .as_str()
                .contains("Latest reported marker beyond the old cutoff.")
        }));
        assert_eq!(
            scroll.native.offset().y,
            px(-40.),
            "reading earlier progress must not jump"
        );
    }

    #[gpui_kit::test]
    fn live_glyph_policy_uses_bounded_frames_and_respects_reduced_motion(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            let now = cx.background_executor().now();
            let pulse = GlyphFramePulse::default();
            let active_motion = reply_text_motion(true, false);
            assert_eq!(
                active_motion.stream_fade(),
                std::time::Duration::from_millis(360)
            );
            assert_eq!(
                active_motion.stream_fade_stagger(),
                std::time::Duration::from_millis(8)
            );
            assert!(matches!(
                active_motion.stream_fade_easing(),
                gpui_kit::base::Easing::CubicBezier { .. }
            ));
            assert!(
                GLYPH_FRAME_WINDOW >= active_motion.stream_fade() * 2,
                "frame lease must cover both fade and full staggered wave"
            );
            assert!(reply_text_motion(true, true).stream_fade().is_zero());
            assert!(reply_text_motion(false, false).stream_fade().is_zero());
            pulse.observe(1, true, false, now);
            assert!(pulse.moving(now));
            let after = now + GLYPH_FRAME_WINDOW;
            pulse.observe(1, true, false, after);
            assert!(
                !pulse.moving(after),
                "unchanged text must not renew the frame lease"
            );
            pulse.observe(2, true, false, after);
            assert!(pulse.moving(after));
            pulse.observe(2, false, false, after);
            assert!(!pulse.moving(after), "sealing stops frame requests");
            pulse.observe(3, true, true, after);
            assert!(!pulse.moving(after));
        });
    }

    #[gpui_kit::test]
    fn mounted_reply_keeps_text_in_place_through_append_and_seal(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        for reduced in [false, true] {
            cx.update(|cx| cx.set_reduce_motion(reduced));
            let capture = Rc::new(RefCell::new(None));
            let out = capture.clone();
            let (_, v) = cx.add_window_view(move |w, cx| {
                let entity = cx.new(|cx| TimelineHarness {
                    scene: None,
                    display: Default::default(),
                    state: AppState::new("fixture", "model"),
                    scroller: cx.new(|cx| MessageScrollerState::new(0, cx)),
                });
                out.replace(Some(entity.clone()));
                gpui_kit::base::Root::new(entity, w, cx)
            });
            let harness = capture.borrow().clone().unwrap();
            v.update(|w, cx| w.draw(cx).clear(cx));
            let mut origins = Vec::new();
            for event in [
                AgentEvent::TextDelta {
                    turn_id: 1,
                    delta: "Hello".into(),
                },
                AgentEvent::TextDelta {
                    turn_id: 1,
                    delta: " **world**.".into(),
                },
                AgentEvent::TurnCompleted {
                    turn_id: 1,
                    final_text: "Hello **world**.".into(),
                },
            ] {
                harness.update(v, |h, cx| {
                    h.state.apply_event(event);
                    let n = h.state.items.blocks().len();
                    h.scroller.update(cx, |s, cx| s.reset(n, cx));
                    cx.notify();
                });
                v.run_until_parked();
                v.update(|w, cx| w.draw(cx).clear(cx));
                origins.push(
                    v.debug_bounds("reply-text-body-0")
                        .expect("reply mounted")
                        .origin,
                );
            }
            assert_eq!(origins[0], origins[1], "streaming moved the existing words");
            assert!(
                v.debug_bounds("copy-assistant-0").is_some(),
                "sealed Markdown keeps its copy action"
            );
        }
    }

    #[gpui_kit::test]
    fn fenced_code_actions_stay_inside_list_and_quote_at_narrow_and_wide_widths(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let source = "```rust\nroot\n```\n\n- nested item\n\n  ```sh\n  nested\n  ```\n\n> ```html\n> quoted\n> ```\n\n- long label\n\n  ~~~this-is-a-deliberately-unreasonably-long-language-identifier\n  long-label\n  ~~~\n";
        for width in [300., 360., 740., 1160.] {
            let answer_id = Rc::new(Cell::new(0));
            let capture = answer_id.clone();
            let (_, v) = cx.add_window_view(move |window, cx| {
                let entity = cx.new(|cx| {
                    let mut state = AppState::new("fixture", "model");
                    state.apply_event(AgentEvent::TextDelta {
                        turn_id: 1,
                        delta: source.into(),
                    });
                    state.apply_event(AgentEvent::TurnCompleted {
                        turn_id: 1,
                        final_text: source.into(),
                    });
                    capture.set(state.items[0].id());
                    let n = state.items.blocks().len();
                    TimelineHarness {
                        scene: Some((width, 720., UiThemeMode::PureWhite)),
                        display: Default::default(),
                        state,
                        scroller: cx.new(|cx| MessageScrollerState::new(n, cx)),
                    }
                });
                gpui_kit::base::Root::new(entity, window, cx)
            });
            v.update(|window, cx| window.draw(cx).clear(cx));
            let body = v.debug_bounds("reply-text-body-0").expect("assistant body");
            for (marker, minimum_indent, expected_code) in [
                ("```rust", 0., "root"),
                ("```sh", 18., "nested"),
                ("```html", 8., "quoted"),
                (
                    "~~~this-is-a-deliberately-unreasonably-long-language-identifier",
                    18.,
                    "long-label",
                ),
            ] {
                let start = source.find(marker).unwrap();
                let id = format!("code-header-{}-{start}", answer_id.get());
                let copy_id = format!("{id}-copy");
                let preview_id = format!("{id}-preview");
                let bounds = v
                    .debug_bounds(Box::leak(id.into_boxed_str()))
                    .expect("code header");
                let copy = v
                    .debug_bounds(Box::leak(copy_id.into_boxed_str()))
                    .expect("copy action");
                assert!(
                    bounds.left() >= body.left() + px(minimum_indent) - px(1.)
                        && bounds.right() <= body.right() + px(1.)
                        && bounds.size.width >= px(48.),
                    "{marker} at {width}px: body {body:?}, header {bounds:?}"
                );
                assert!(
                    copy.left() >= bounds.left() - px(1.)
                        && copy.right() <= bounds.right() + px(1.),
                    "copy action clipped at {width}px: {copy:?} in {bounds:?}"
                );
                if marker == "```html" {
                    let preview = v
                        .debug_bounds(Box::leak(preview_id.into_boxed_str()))
                        .expect("preview action");
                    assert!(
                        preview.left() >= bounds.left() - px(1.)
                            && preview.right() <= bounds.right() + px(1.),
                        "preview action clipped at {width}px: {preview:?} in {bounds:?}"
                    );
                }
                v.simulate_click(copy.center(), Default::default());
                let copied = v
                    .update(|_, cx| cx.read_from_clipboard().and_then(|v| v.text()))
                    .expect("copied code");
                assert_eq!(copied.trim_end_matches('\n'), expected_code);
            }
        }
    }

    #[gpui_kit::test]
    fn long_final_stream_and_seal_keep_document_selection_and_history_entities(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            let mut cache = RichCache::default();
            let paths = ArtifactLinkIndex::build(std::path::Path::new("C:/fixture"), &[], &[]);
            let history = Arc::new(TimelineItem::UserMessage {
                id: 1,
                text: "history".into(),
                images: vec![],
            });
            let past = cache.document(7, 1, &history, "history", false, &paths, cx);
            let mut source = "Long answer paragraph. ".repeat(5000);
            let row = |text: &str, streaming| {
                Arc::new(TimelineItem::AssistantMessage {
                    id: 2,
                    turn_id: 1,
                    text: text.into(),
                    reasoning: String::new(),
                    reasoning_expanded: false,
                    streaming,
                    elapsed_ms: None,
                    turn_tokens: None,
                })
            };
            let first = cache.document(7, 2, &row(&source, true), &source, true, &paths, cx);
            for _ in 0..8 {
                source.push_str(&" More words.".repeat(512));
                let next = cache.document(7, 2, &row(&source, true), &source, true, &paths, cx);
                assert_eq!(
                    next.entity_id(),
                    first.entity_id(),
                    "streaming remounted Markdown"
                );
                assert_eq!(
                    cache
                        .document(7, 1, &history, "history", false, &paths, cx)
                        .entity_id(),
                    past.entity_id()
                );
            }
            let sealed = cache.document(7, 2, &row(&source, false), &source, false, &paths, cx);
            assert_eq!(
                sealed.entity_id(),
                first.entity_id(),
                "completion discarded streaming state"
            );
            assert_ne!(
                cache
                    .document(8, 2, &row(&source, false), &source, false, &paths, cx)
                    .entity_id(),
                first.entity_id(),
                "different sessions must not reuse each other's same-numbered messages"
            );
        });
    }

    #[gpui_kit::test]
    fn dialogue_display_switches_hide_only_the_corresponding_timeline_details(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        for (durations, changed, stats) in [
            (true, true, true),
            (false, true, true),
            (true, false, true),
            (true, true, false),
        ] {
            let (_, cx) = cx.add_window_view(|window, cx| {
                let view = cx.new(|cx| {
                    let mut state = AppState::new("C:/fixture", "fixture");
                    state.apply_event(AgentEvent::ToolCallRequested {
                        turn_id: 7,
                        call_id: "write".into(),
                        tool_name: "write_file".into(),
                        arguments: serde_json::json!({"path":"test.txt","content":"hello"}),
                    });
                    state.apply_event(AgentEvent::ToolCallFinished {
                        turn_id: 7,
                        call_id: "write".into(),
                        tool_name: "write_file".into(),
                        output: "OK".into(),
                        is_error: false,
                    });
                    state.apply_event(AgentEvent::TextDelta {
                        turn_id: 7,
                        delta: "Done".into(),
                    });
                    state.apply_event(AgentEvent::UsageUpdated {
                        turn_id: 7,
                        prompt_tokens: 10,
                        completion_tokens: 5,
                    });
                    state.apply_event(AgentEvent::TurnCompleted {
                        turn_id: 7,
                        final_text: "Done".into(),
                    });
                    state.set_process_disclosure(ProcessDisclosure::Turn(7), true);
                    let display = quench_core::settings::DialogueDisplay {
                        tool_durations: durations,
                        changed_files: changed,
                        turn_stats: stats,
                        ..Default::default()
                    };
                    TimelineHarness {
                        scene: None,
                        display,
                        state,
                        scroller: cx.new(|cx| MessageScrollerState::new(1, cx)),
                    }
                });
                gpui_kit::base::Root::new(view, window, cx)
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(cx.debug_bounds("timeline-step-write").is_some());
            assert_eq!(
                cx.debug_bounds("dialogue-tool-duration-write").is_some(),
                durations
            );
            assert_eq!(
                cx.debug_bounds("turn-changes-card-7").is_some(),
                changed,
                "changed-files summary card sits below the final answer"
            );
            assert!(
                cx.debug_bounds("dialogue-changed-file-7-0").is_none(),
                "changed-files summary starts collapsed by default"
            );
            if changed {
                let toggle = cx.debug_bounds("turn-changes-toggle-7").unwrap().center();
                cx.simulate_click(toggle, Default::default());
                cx.update(|window, cx| window.draw(cx).clear(cx));
                assert!(
                    cx.debug_bounds("dialogue-changed-file-7-0").is_some(),
                    "expanding reveals clickable modified file chips"
                );
                let answer = cx.debug_bounds("reply-text-body-1").unwrap();
                let card = cx.debug_bounds("turn-changes-card-7").unwrap();
                assert!(
                    card.top() >= answer.bottom(),
                    "changed-files card must render after the final answer summary"
                );
            }
            assert_eq!(cx.debug_bounds("dialogue-turn-stats-1").is_some(), stats);
        }
    }

    #[gpui_kit::test]
    fn dialogue_display_running_process_default_respects_manual_override(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        for (expand, manual, expected) in [
            (true, None, true),
            (false, None, false),
            (false, Some(true), true),
            (true, Some(false), false),
        ] {
            let (_, cx) = cx.add_window_view(|window, cx| {
                let view = cx.new(|cx| {
                    let mut state = AppState::new("C:/fixture", "fixture");
                    state.apply_event(AgentEvent::ToolCallRequested {
                        turn_id: 7,
                        call_id: "cmd".into(),
                        tool_name: "run_command".into(),
                        arguments: serde_json::json!({"command":"demo"}),
                    });
                    state.agent_state = AgentState::ExecutingTool;
                    if let Some(manual) = manual {
                        state.set_process_disclosure(ProcessDisclosure::Turn(7), manual);
                    }
                    let display = quench_core::settings::DialogueDisplay {
                        expand_running: expand,
                        ..Default::default()
                    };
                    TimelineHarness {
                        scene: None,
                        display,
                        state,
                        scroller: cx.new(|cx| MessageScrollerState::new(1, cx)),
                    }
                });
                gpui_kit::base::Root::new(view, window, cx)
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(
                cx.debug_bounds("timeline-step-cmd").is_some(),
                expected,
                "expand={expand}, manual={manual:?}"
            );
        }
    }

    #[gpui_kit::test]
    fn interrupted_model_step_shows_real_retries_and_offers_distinct_terminal_actions(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        cx.update(|cx| cx.set_global(TestFailureClicks::default()));
        for end in ["success", "exhausted", "cancelled", "partial"] {
            let captured = Rc::new(RefCell::new(None));
            let slot = captured.clone();
            let (_, vcx) = cx.add_window_view(move |win, cx| {
                let view = cx.new(|cx| {
                    let mut state = AppState::new("C:/fixture", "fixture");
                    state.submit_user_message("Run the task").unwrap();
                    state.apply_event(AgentEvent::StateChanged {
                        state: AgentState::Thinking,
                    });
                    if end == "partial" {
                        state.apply_event(AgentEvent::TextDelta {
                            turn_id: 7,
                            delta: "Preserved prefix".into(),
                        });
                    } else {
                        state.apply_event(AgentEvent::ToolCallRequested {
                            turn_id: 7,
                            call_id: "one".into(),
                            tool_name: "read_file".into(),
                            arguments: serde_json::json!({"path":"readme"}),
                        });
                        state.apply_event(AgentEvent::ToolCallFinished {
                            turn_id: 7,
                            call_id: "one".into(),
                            tool_name: "read_file".into(),
                            output: "Existing result".into(),
                            is_error: false,
                        });
                    }
                    state.set_process_disclosure(ProcessDisclosure::Turn(7), false);
                    let count = state.items.blocks().len();
                    TimelineHarness {
                        scene: Some((720., 600., UiThemeMode::PiDark)),
                        display: Default::default(),
                        state,
                        scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
                    }
                });
                *slot.borrow_mut() = Some(view.clone());
                gpui_kit::base::Root::new(view, win, cx)
            });
            let view = captured.borrow().clone().unwrap();
            let started = view.read_with(vcx, |h, _| h.state.turn_started_at.unwrap());
            let notify = |events: Vec<AgentEvent>, vcx: &mut gpui_kit::VisualTestContext| {
                view.update(vcx, |h, cx| {
                    let n = h.state.items.blocks().len();
                    for event in events {
                        h.state.apply_event(event);
                    }
                    let count = h.state.items.blocks().len();
                    if n != count {
                        h.scroller.update(cx, |s, cx| s.reset(count, cx));
                    }
                    cx.notify();
                });
                vcx.update(|w, cx| w.draw(cx).clear(cx));
            };
            const RETRIES: u32 = 10;
            for attempt in 1..=if end == "exhausted" { RETRIES } else { 1 } {
                notify(
                    vec![
                        AgentEvent::Retrying {
                            turn_id: 7,
                            attempt,
                            max_attempts: RETRIES + 1,
                            delay_ms: 500 * attempt as u64,
                            reason: "stream interrupted".into(),
                        },
                        AgentEvent::StateChanged {
                            state: AgentState::Thinking,
                        },
                    ],
                    vcx,
                );
                if end == "partial" {
                    assert!(vcx.debug_bounds("partial-retry-7").is_some());
                } else {
                    assert!(vcx.debug_bounds("turn-process-7-Retrying").is_some());
                }
                if attempt == 1 && end != "partial" {
                    assert!(vcx.debug_bounds("model-retry-7-1-of-10").is_some());
                }
                if attempt == RETRIES {
                    assert!(vcx.debug_bounds("model-retry-7-10-of-10").is_some());
                }
                view.read_with(vcx, |h, _| {
                    let r = h.state.retry_status.as_ref().unwrap();
                    assert_eq!(
                        i18n::fmt_retry_step(Locale::ZhCn, r.attempt, r.max_attempts),
                        format!("正在重试模型请求 · {attempt}/10")
                    );
                });
                assert!(vcx.debug_bounds("failure-heading-7").is_none());
                view.read_with(vcx, |h, _| {
                    assert_eq!(h.state.turn_started_at, Some(started));
                    assert!(!h.state.has_error);
                    assert_eq!(h.state.items.blocks().len(), 2);
                });
            }
            match end {
                "success" => notify(
                    vec![
                        AgentEvent::TextDelta {
                            turn_id: 7,
                            delta: "done".into(),
                        },
                        AgentEvent::TurnCompleted {
                            turn_id: 7,
                            final_text: "done".into(),
                        },
                    ],
                    vcx,
                ),
                "cancelled" => notify(vec![AgentEvent::TurnCancelled { turn_id: 7 }], vcx),
                _ => notify(
                    vec![
                        AgentEvent::ModelInterrupted {
                            turn_id: 7,
                            partial_text: if end == "partial" {
                                "Preserved prefix".into()
                            } else {
                                String::new()
                            },
                            had_reasoning: false,
                            exhausted: end == "exhausted",
                        },
                        AgentEvent::Error {
                            turn_id: Some(7),
                            message: "服务端响应中断".into(),
                        },
                    ],
                    vcx,
                ),
            };
            if matches!(end, "partial" | "exhausted") {
                // Before the runtime's Idle receipt, both controls are genuinely unavailable.
                assert!(vcx.debug_bounds("failure-availability-7").is_some());
                let before = vcx.update(|_, cx| cx.global::<TestFailureClicks>().0.len());
                let continue_pos = vcx.debug_bounds("failure-continue-7").unwrap().center();
                let rerun_pos = vcx.debug_bounds("failure-rerun-7").unwrap().center();
                vcx.simulate_click(continue_pos, Default::default());
                vcx.simulate_click(rerun_pos, Default::default());
                assert_eq!(
                    vcx.update(|_, cx| cx.global::<TestFailureClicks>().0.len()),
                    before
                );
            }
            notify(
                vec![AgentEvent::StateChanged {
                    state: AgentState::Idle,
                }],
                vcx,
            );
            assert!(vcx.debug_bounds("failure-availability-7").is_none());
            assert!(vcx.debug_bounds("model-retry-7-1-of-10").is_none());
            assert!(vcx.debug_bounds("model-retry-7-10-of-10").is_none());
            if end == "exhausted" {
                assert!(vcx.debug_bounds("failure-retry-history-7-10").is_some());
                let continue_pos = vcx.debug_bounds("failure-continue-7").unwrap().center();
                let rerun_pos = vcx.debug_bounds("failure-rerun-7").unwrap().center();
                vcx.simulate_click(continue_pos, Default::default());
                vcx.simulate_click(rerun_pos, Default::default());
                vcx.update(|_,cx|{
                    let calls=&cx.global::<TestFailureClicks>().0;
                    assert!(matches!(&calls[..],[(a,FailureAction::Continue),(b,FailureAction::Retry)] if a==b));
                });
            } else if end == "partial" {
                assert!(vcx.debug_bounds("failure-retry-history-7-1").is_some());
                assert!(vcx.debug_bounds("partial-retry-7").is_none());
                view.read_with(vcx,|h,_| {
                    assert_eq!(h.state.turn_presentation[&7].interrupted,Some(crate::state::ModelStopCause::UnsafeReplay));
                    assert_eq!(h.state.items.iter().filter(|x|matches!(x,TimelineItem::AssistantMessage{text,..} if text=="Preserved prefix")).count(),1);
                });
            } else {
                assert!(vcx.debug_bounds("failure-heading-7").is_none());
            }
        }
    }

    #[gpui_kit::test]
    fn completed_turn_preserves_the_failed_activity_group_status(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let mut state = AppState::new("C:/fixture", "fixture");
                for call in ["first", "second"] {
                    state.apply_event(AgentEvent::ToolCallRequested {
                        turn_id: 7,
                        call_id: call.into(),
                        tool_name: "run_command".into(),
                        arguments: serde_json::json!({"command":"demo"}),
                    });
                    state.apply_event(AgentEvent::ToolCallFinished {
                        turn_id: 7,
                        call_id: call.into(),
                        tool_name: "run_command".into(),
                        output: "tool failed".into(),
                        is_error: true,
                    });
                }
                state.apply_event(AgentEvent::TurnCompleted {
                    turn_id: 7,
                    final_text: "Done".into(),
                });
                state.set_process_disclosure(ProcessDisclosure::Turn(7), true);
                state
                    .set_process_disclosure(ProcessDisclosure::Activity(state.items[0].id()), true);
                TimelineHarness {
                    scene: None,
                    display: Default::default(),
                    state,
                    scroller: cx.new(|cx| MessageScrollerState::new(1, cx)),
                }
            });
            gpui_kit::base::Root::new(view, window, cx)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("turn-process-7-Completed").is_some());
        assert!(cx.debug_bounds("timeline-step-first").is_some());
    }

    #[test]
    fn activity_category_classifies_builtin_web_agent_and_custom_tools() {
        for (tool, expected) in [
            ("read_file", ActivityCategory::Explore),
            ("list_dir", ActivityCategory::Explore),
            ("grep_search", ActivityCategory::Explore),
            ("search_context", ActivityCategory::Explore),
            ("edit_file", ActivityCategory::Edit),
            ("write_file", ActivityCategory::Edit),
            ("run_command", ActivityCategory::Command),
            ("web_search", ActivityCategory::Web),
            ("web_fetch", ActivityCategory::Web),
            ("browser_navigate", ActivityCategory::Web),
            ("browser_click", ActivityCategory::Web),
            ("task", ActivityCategory::Agent),
            ("compress", ActivityCategory::Context),
            ("activate_tools", ActivityCategory::Context),
            ("custom_mcp_tool", ActivityCategory::Other),
        ] {
            assert_eq!(ActivityCategory::of_tool(tool), expected, "tool={tool}");
        }
        assert_eq!(ActivityCategory::Explore.label(Locale::ZhCn), "探索");
        assert_eq!(ActivityCategory::Edit.label(Locale::ZhCn), "修改");
        assert_eq!(ActivityCategory::Command.label(Locale::ZhCn), "命令");
        assert_eq!(ActivityCategory::Web.label(Locale::ZhCn), "联网");
    }

    #[test]
    fn consolidate_settled_activity_parts_merges_completed_runs_and_stops_at_boundaries() {
        let mut s = AppState::new("C:/fixture", "fixture");
        let cmd_ok = |id: u64, turn: u64, call: &str| TimelineItem::ToolCallCard {
            id,
            turn_id: turn,
            call_id: call.into(),
            tool_name: "run_command".into(),
            summary: "ok".into(),
            file_path: None,
            line: None,
            arguments_pretty: "{}".into(),
            status: ToolCardStatus::Succeeded,
            output: "ok".into(),
            command_output: String::new(),
            command_output_truncated: false,
            duration_ms: Some(100),
            started_at: None,
            expanded: false,
        };
        let think = |id: u64, turn: u64| TimelineItem::AssistantMessage {
            id,
            turn_id: turn,
            text: String::new(),
            reasoning: "thinking".into(),
            reasoning_expanded: false,
            streaming: false,
            elapsed_ms: Some(100),
            turn_tokens: None,
        };
        let fail = |id: u64, turn: u64| TimelineItem::ToolCallCard {
            id,
            turn_id: turn,
            call_id: "cf".into(),
            tool_name: "run_command".into(),
            summary: "boom".into(),
            file_path: None,
            line: None,
            arguments_pretty: "{}".into(),
            status: ToolCardStatus::Failed,
            output: "err".into(),
            command_output: String::new(),
            command_output_truncated: false,
            duration_ms: Some(50),
            started_at: None,
            expanded: false,
        };
        s.items.push(think(1, 1));
        s.items.push(cmd_ok(2, 1, "c1"));
        s.items.push(think(3, 1));
        s.items.push(cmd_ok(4, 1, "c2"));
        s.items.push(think(5, 1)); // live active thinking
        let raw = vec![
            vec![ProcessPart::Thinking(0), ProcessPart::Tool(1)],
            vec![ProcessPart::Thinking(2), ProcessPart::Tool(3)],
            vec![ProcessPart::Thinking(4)],
        ];
        let merged = consolidate_settled_activity_parts(
            &raw,
            &s.items,
            Some(quench_core::AgentState::Thinking),
            Some(4),
            &HashMap::new(),
        );
        // Steps 1 & 2 merge into one completed group; live thinking stays separate.
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].len(), 4);
        assert_eq!(merged[1], vec![ProcessPart::Thinking(4)]);

        // A failed step breaks the merge so the failure stays independently visible.
        s.items.push(fail(6, 1));
        let raw_with_fail = vec![
            vec![ProcessPart::Thinking(0), ProcessPart::Tool(1)],
            vec![ProcessPart::Thinking(2), ProcessPart::Tool(3)],
            vec![ProcessPart::Tool(5)],
        ];
        let merged_fail = consolidate_settled_activity_parts(
            &raw_with_fail,
            &s.items,
            Some(quench_core::AgentState::Thinking),
            None,
            &HashMap::new(),
        );
        assert_eq!(merged_fail.len(), 2);
        assert_eq!(merged_fail[0].len(), 4);
        assert_eq!(merged_fail[1], vec![ProcessPart::Tool(5)]);

        // Narration also breaks the merge.
        let raw_with_narration = vec![
            vec![ProcessPart::Thinking(0), ProcessPart::Tool(1)],
            vec![ProcessPart::Narration(2)],
            vec![ProcessPart::Tool(3)],
        ];
        let merged_nar = consolidate_settled_activity_parts(
            &raw_with_narration,
            &s.items,
            Some(quench_core::AgentState::Thinking),
            None,
            &HashMap::new(),
        );
        assert_eq!(merged_nar.len(), 3);
    }

    #[gpui_kit::test]
    fn background_running_turn_expands_on_switch_and_collapses_after_finish(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        // Simulate a turn that received live events in the background while the session was
        // NOT rendered yet, and is now in a brief Idle gap (still unsettled, outcome == None).
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let mut state = AppState::new("C:/fixture", "fixture");
                state.apply_event(AgentEvent::ReasoningDelta {
                    turn_id: 9,
                    delta: "Analyzing in background".into(),
                });
                state.apply_event(AgentEvent::ToolCallRequested {
                    turn_id: 9,
                    call_id: "bg-read".into(),
                    tool_name: "read_file".into(),
                    arguments: serde_json::json!({"path":"src/main.rs"}),
                });
                // Even if agent_state momentarily reports Idle before next step, live_seen keeps
                // the live background turn expanded when the user switches into it.
                state.agent_state = AgentState::Idle;
                assert!(
                    state.turn_presentation.get(&9).is_some_and(|p| p.live_seen),
                    "background turn events must mark live_seen on AppState"
                );
                TimelineHarness {
                    scene: None,
                    display: Default::default(),
                    state,
                    scroller: cx.new(|cx| MessageScrollerState::new(1, cx)),
                }
            });
            gpui_kit::base::Root::new(view, window, cx)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds("timeline-step-bg-read").is_some(),
            "switching into a live background turn must auto-expand its process"
        );

        // Once the turn finishes in the background, live_seen clears and disclosures settle closed.
        let (_, cx2) = cx.add_window_view(|window, cx| {
            let view =
                cx.new(|cx| {
                    let mut state = AppState::new("C:/fixture", "fixture");
                    state.apply_event(AgentEvent::ReasoningDelta {
                        turn_id: 9,
                        delta: "Done thinking".into(),
                    });
                    state.apply_event(AgentEvent::ToolCallRequested {
                        turn_id: 9,
                        call_id: "bg-cmd".into(),
                        tool_name: "run_command".into(),
                        arguments: serde_json::json!({"command":"cargo test"}),
                    });
                    state.apply_event(AgentEvent::ToolCallFinished {
                        turn_id: 9,
                        call_id: "bg-cmd".into(),
                        tool_name: "run_command".into(),
                        output: "ok".into(),
                        is_error: false,
                    });
                    state.apply_event(AgentEvent::TurnCompleted {
                        turn_id: 9,
                        final_text: "Finished".into(),
                    });
                    assert!(
                        state.turn_presentation.get(&9).is_some_and(|p| !p.live_seen
                            && p.outcome == Some(crate::state::TurnOutcome::Completed)),
                        "completed background turn must clear live_seen"
                    );
                    TimelineHarness {
                        scene: None,
                        display: Default::default(),
                        state,
                        scroller: cx.new(|cx| MessageScrollerState::new(1, cx)),
                    }
                });
            gpui_kit::base::Root::new(view, window, cx)
        });
        cx2.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx2.debug_bounds("turn-process-9-Completed").is_some(),
            "completed background turn renders its summary header"
        );
        assert!(
            cx2.debug_bounds("timeline-step-bg-cmd").is_none(),
            "switching into a finished background turn must show it cleanly collapsed"
        );
    }

    #[gpui_kit::test]
    fn narrow_window_keeps_multiline_powershell_and_checkpoint_in_one_activity(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let (_,cx) = cx.add_window_view(|window,cx| {
            let view = cx.new(|cx| {
                let mut state = AppState::new("C:/fixture","fixture");
                state.apply_event(AgentEvent::ToolCallRequested { turn_id:7, call_id:"ps".into(), tool_name:"run_command".into(),
                    arguments: serde_json::json!({"command":"$paths = @(\r\n  'C:/浏览器'\r\n)\r\n$paths"}) });
                state.apply_event(AgentEvent::ToolCallFinished { turn_id:7, call_id:"ps".into(),tool_name:"run_command".into(),output:"done".into(),is_error:false });
                state.apply_event(AgentEvent::ContextCompacted { turn_id:Some(7), before_messages:8, after_messages:2, summary_preview:"checkpoint".into() });
                state.set_process_disclosure(ProcessDisclosure::Turn(7),true);
                state.set_process_disclosure(ProcessDisclosure::Activity(state.items[0].id()),true);
                assert_eq!(state.items.blocks().len(),1);
                TimelineHarness { scene:None, display:Default::default(), state, scroller:cx.new(|cx| MessageScrollerState::new(1,cx)) }
            });
            gpui_kit::base::Root::new(view,window,cx)
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        let row = cx
            .debug_bounds("timeline-step-ps")
            .expect("expanded turn's tool row");
        let label = cx.debug_bounds("timeline-target-ps").expect("tool label");
        let checkpoint = cx
            .debug_bounds("timeline-checkpoint-2")
            .expect("checkpoint in tool group");
        assert_eq!(row.size.height, px(TOOL_ROW_HEIGHT));
        assert!(
            label.size.width > px(0.) && label.top() >= row.top() && label.bottom() <= row.bottom()
        );
        assert!(checkpoint.top() >= row.bottom());
        assert!(cx.debug_bounds("timeline-detail-ps").is_none());
        cx.simulate_click(label.center(), Default::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        assert!(
            cx.debug_bounds("timeline-detail-ps").is_some(),
            "real button expands the command drawer"
        );
    }

    #[gpui_kit::test]
    fn fresh_sent_message_tracks_flight_and_settles_with_invariant_action_gap(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        struct SendFlightHarness {
            state: AppState,
            scroller: Entity<MessageScrollerState>,
        }
        impl Render for SendFlightHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = cx.theme().clone();
                let tokens = ThemeTokens::for_mode(UiThemeMode::PiDark);
                let fresh = self.state.fresh_sent_item_id(std::time::Instant::now());
                div()
                    .size_full()
                    .w(px(640.))
                    .h(px(500.))
                    .child(super::render(
                        Locale::ZhCn,
                        "fixture".into(),
                        FontScale::Default,
                        AppearanceTypography {
                            interface: 1.,
                            reply: 1.,
                            prompt: 1.,
                        },
                        None,
                        None,
                        true,
                        self.state.items.clone(),
                        None,
                        self.scroller.clone(),
                        None,
                        self.state.process_disclosures.clone(),
                        None,
                        true,
                        false,
                        Default::default(),
                        false,
                        |_, _, _| {},
                        std::path::PathBuf::from("C:/fixture"),
                        Vec::new().into(),
                        |_, _, _, _| {},
                        |_, _, _, _, _| {},
                        self.state.turn_presentation.clone(),
                        None,
                        None,
                        640.,
                        self.state.agent_state,
                        FailureControls {
                            target: None,
                            availability: FailureAvailability::Waiting,
                        },
                        |_, _, _, _| {},
                        None,
                        None,
                        |_, _| {},
                        |_, _, _| {},
                        |_, _, _| {},
                        |_, _, _, _| {},
                        |_, _| {},
                        |_, _| {},
                        |_, _, _, _| {},
                        |_, _| {},
                        |_, _, _, _| {},
                        7,
                        fresh,
                        self.state.fresh_sealed_item_id(std::time::Instant::now()),
                        Vec::new(),
                        &tokens,
                        &theme,
                        window,
                        cx,
                    ))
            }
        }

        // Direct history items never mark themselves as freshly sent.
        let mut history = AppState::new("C:/fixture", "fixture");
        history.items.push(TimelineItem::UserMessage {
            id: 42,
            text: "old".into(),
            images: Vec::new(),
        });
        assert_eq!(history.fresh_sent_item_id(std::time::Instant::now()), None);

        let captured = Rc::new(RefCell::new(None));
        let slot = captured.clone();
        let (_, vcx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| {
                let mut state = AppState::new("C:/fixture", "fixture");
                state.submit_user_message("hello flight").unwrap();
                let count = state.items.blocks().len();
                SendFlightHarness {
                    state,
                    scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
                }
            });
            slot.replace(Some(view.clone()));
            gpui_kit::base::Root::new(view, window, cx)
        });
        let view = captured.borrow().clone().unwrap();
        assert_eq!(
            view.read_with(vcx, |h, _| h
                .state
                .fresh_sent_item_id(std::time::Instant::now())),
            Some(1)
        );
        // First paint starts below resting slot and keeps bubble + actions locked together.
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        let start_bubble = vcx.debug_bounds("user-bubble-0").unwrap();
        let start_actions = vcx.debug_bounds("user-actions-0").unwrap();
        assert!(
            (start_actions.top() - start_bubble.bottom() - px(4.)).abs() < px(1.),
            "actions must travel with the bubble during flight"
        );

        // Advancing past MESSAGE_SEND_MS settles the bubble strictly upward into its slot.
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(
                crate::motion::MESSAGE_SEND_MS + 60,
            ));
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        let end_bubble = vcx.debug_bounds("user-bubble-0").unwrap();
        let end_actions = vcx.debug_bounds("user-actions-0").unwrap();
        assert!(
            end_bubble.top() < start_bubble.top() - px(10.),
            "bubble should glide upward into place: start={start_bubble:?} end={end_bubble:?}"
        );
        assert_eq!(end_bubble.size.height, start_bubble.size.height);
        assert!((end_actions.top() - end_bubble.bottom() - px(4.)).abs() < px(1.));

        // After the transient freshness window expires, it never replays again.
        let later = std::time::Instant::now() + std::time::Duration::from_secs(3);
        assert_eq!(
            view.read_with(vcx, |h, _| h.state.fresh_sent_item_id(later)),
            None
        );
    }

    #[gpui_kit::test]
    fn streaming_indicator_transitions_smoothly_into_freshly_sealed_footer(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        struct StreamIndicatorHarness {
            state: AppState,
            scroller: Entity<MessageScrollerState>,
        }
        impl Render for StreamIndicatorHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = cx.theme().clone();
                let tokens = ThemeTokens::for_mode(UiThemeMode::PiDark);
                let now = std::time::Instant::now();
                div()
                    .size_full()
                    .w(px(640.))
                    .h(px(500.))
                    .child(super::render(
                        Locale::ZhCn,
                        "fixture".into(),
                        FontScale::Default,
                        AppearanceTypography {
                            interface: 1.,
                            reply: 1.,
                            prompt: 1.,
                        },
                        None,
                        None,
                        true,
                        self.state.items.clone(),
                        None,
                        self.scroller.clone(),
                        None,
                        self.state.process_disclosures.clone(),
                        None,
                        true,
                        false,
                        Default::default(),
                        false,
                        |_, _, _| {},
                        std::path::PathBuf::from("C:/fixture"),
                        Vec::new().into(),
                        |_, _, _, _| {},
                        |_, _, _, _, _| {},
                        self.state.turn_presentation.clone(),
                        None,
                        None,
                        640.,
                        self.state.agent_state,
                        FailureControls {
                            target: None,
                            availability: FailureAvailability::Waiting,
                        },
                        |_, _, _, _| {},
                        None,
                        None,
                        |_, _| {},
                        |_, _, _| {},
                        |_, _, _| {},
                        |_, _, _, _| {},
                        |_, _| {},
                        |_, _| {},
                        |_, _, _, _| {},
                        |_, _| {},
                        |_, _, _, _| {},
                        11,
                        self.state.fresh_sent_item_id(now),
                        self.state.fresh_sealed_item_id(now),
                        self.state.fresh_item_ids(now),
                        &tokens,
                        &theme,
                        window,
                        cx,
                    ))
            }
        }

        let captured = Rc::new(RefCell::new(None));
        let slot = captured.clone();
        let (_, vcx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| {
                let mut state = AppState::new("C:/fixture", "fixture");
                state.apply_event(AgentEvent::TextDelta {
                    turn_id: 1,
                    delta: "你好，正在流式输出。".into(),
                });
                let count = state.items.blocks().len();
                StreamIndicatorHarness {
                    state,
                    scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
                }
            });
            slot.replace(Some(view.clone()));
            gpui_kit::base::Root::new(view, window, cx)
        });
        let view = captured.borrow().clone().unwrap();
        vcx.update(|w, cx| w.draw(cx).clear(cx));
        assert!(vcx.debug_bounds("streaming-indicator-0").is_some());
        assert!(vcx.debug_bounds("assistant-footer-0").is_none());
        assert_eq!(
            view.read_with(vcx, |h, _| h
                .state
                .fresh_sealed_item_id(std::time::Instant::now())),
            None
        );

        view.update(vcx, |h, cx| {
            h.state.apply_event(AgentEvent::TurnCompleted {
                turn_id: 1,
                final_text: "你好，正在流式输出。".into(),
            });
            let count = h.state.items.blocks().len();
            h.scroller.update(cx, |s, cx| s.reset(count, cx));
            cx.notify();
        });
        let sealed_id = view.read_with(vcx, |h, _| h.state.items[0].id());
        assert_eq!(
            view.read_with(vcx, |h, _| h
                .state
                .fresh_sealed_item_id(std::time::Instant::now())),
            Some(sealed_id)
        );
        vcx.update(|w, cx| w.draw(cx).clear(cx));
        assert!(vcx.debug_bounds("streaming-indicator-0").is_none());
        let start_footer = vcx.debug_bounds("assistant-footer-0").unwrap();

        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(
                crate::motion::NORMAL_MS + 40,
            ));
        vcx.update(|w, cx| w.draw(cx).clear(cx));
        let end_footer = vcx.debug_bounds("assistant-footer-0").unwrap();
        assert!(
            end_footer.top() < start_footer.top(),
            "freshly sealed footer should glide softly upward into place: start={start_footer:?} end={end_footer:?}"
        );
        assert_eq!(
            view.read_with(vcx, |h, _| h.state.fresh_sealed_item_id(
                std::time::Instant::now() + std::time::Duration::from_secs(3)
            )),
            None
        );
    }

    #[gpui_kit::test]
    fn follow_live_items_auto_expands_active_thinking_and_keeps_tools_collapsed(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let captured = Rc::new(RefCell::new(None));
        let slot = captured.clone();
        let (_, v) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| {
                let mut state = AppState::new("C:/fixture", "fixture");
                state.apply_event(AgentEvent::StateChanged {
                    state: AgentState::Thinking,
                });
                state.apply_event(AgentEvent::ReasoningDelta {
                    turn_id: 7,
                    delta: "Live thought streaming...".into(),
                });
                TimelineHarness {
                    scene: Some((560., 700., UiThemeMode::PiDark)),
                    display: quench_core::settings::DialogueDisplay {
                        expand_running: true,
                        follow_live_items: true,
                        ..Default::default()
                    },
                    state,
                    scroller: cx.new(|cx| MessageScrollerState::new(1, cx)),
                }
            });
            slot.replace(Some(view.clone()));
            gpui_kit::base::Root::new(view, window, cx)
        });
        let view = captured.borrow().clone().unwrap();
        let paint = |v: &mut gpui_kit::VisualTestContext| {
            v.update(|w, cx| w.draw(cx).clear(cx));
        };
        paint(v);
        assert!(
            v.debug_bounds("timeline-thinking-viewport-1").is_some(),
            "active streaming thinking auto-expands in follow-live mode"
        );

        // Re-expanding an actively streaming thinking block in follow-live mode clears the
        // sticky pin so it still auto-collapses when streaming finishes.
        view.update(v, |h, cx| {
            h.state.set_process_disclosure_with_follow_live(
                ProcessDisclosure::Thinking(1),
                false,
                true,
            );
            h.state.set_process_disclosure_with_follow_live(
                ProcessDisclosure::Thinking(1),
                true,
                true,
            );
            assert!(
                !h.state
                    .process_disclosures
                    .contains_key(&ProcessDisclosure::Thinking(1)),
                "re-expanding active streaming thinking must not pin it open"
            );
            cx.notify();
        });
        paint(v);
        assert!(
            v.debug_bounds("timeline-thinking-viewport-1").is_some(),
            "active streaming thinking is expanded again while still streaming"
        );

        view.update(v, |h, cx| {
            h.state.apply_event(AgentEvent::ToolCallRequested {
                turn_id: 7,
                call_id: "live-cmd".into(),
                tool_name: "run_command".into(),
                arguments: serde_json::json!({"command": "echo hi"}),
            });
            h.state.apply_event(AgentEvent::StateChanged {
                state: AgentState::ExecutingTool,
            });
            cx.notify();
        });
        paint(v);
        assert!(
            v.debug_bounds("timeline-thinking-viewport-1").is_none(),
            "completed thinking auto-collapses once tool execution starts even after manual fold/unfold"
        );
        assert!(
            v.debug_bounds("timeline-detail-live-cmd").is_none(),
            "running tool stays collapsed even in follow-live mode"
        );

        view.update(v, |h, cx| {
            h.state.apply_event(AgentEvent::ToolCallFinished {
                turn_id: 7,
                call_id: "live-cmd".into(),
                tool_name: "run_command".into(),
                output: "hi".into(),
                is_error: false,
            });
            cx.notify();
        });
        paint(v);
        assert!(
            v.debug_bounds("timeline-detail-live-cmd").is_none(),
            "finished tool remains collapsed"
        );

        // Manual override still wins over follow-live auto-collapse.
        view.update(v, |h, cx| {
            h.state
                .set_process_disclosure(ProcessDisclosure::Thinking(1), true);
            cx.notify();
        });
        paint(v);
        assert!(
            v.debug_bounds("timeline-thinking-viewport-1").is_some(),
            "manual thinking pin remains open"
        );
    }

    #[gpui_kit::test]
    fn fresh_thinking_and_tool_rows_animate_smoothly_on_arrival(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        struct ArrivalHarness {
            state: AppState,
            scroller: Entity<MessageScrollerState>,
        }
        impl Render for ArrivalHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = cx.theme().clone();
                let tokens = ThemeTokens::for_mode(UiThemeMode::PiDark);
                let now = std::time::Instant::now();
                div()
                    .size_full()
                    .w(px(640.))
                    .h(px(600.))
                    .child(super::render(
                        Locale::ZhCn,
                        "fixture".into(),
                        FontScale::Default,
                        AppearanceTypography {
                            interface: 1.,
                            reply: 1.,
                            prompt: 1.,
                        },
                        None,
                        None,
                        true,
                        self.state.items.clone(),
                        None,
                        self.scroller.clone(),
                        None,
                        self.state.process_disclosures.clone(),
                        None,
                        true,
                        false,
                        quench_core::settings::DialogueDisplay {
                            expand_running: true,
                            follow_live_items: true,
                            ..Default::default()
                        },
                        false,
                        |_, _, _| {},
                        std::path::PathBuf::from("C:/fixture"),
                        Vec::new().into(),
                        |_, _, _, _| {},
                        |_, _, _, _, _| {},
                        self.state.turn_presentation.clone(),
                        None,
                        None,
                        640.,
                        self.state.agent_state,
                        FailureControls {
                            target: None,
                            availability: FailureAvailability::Waiting,
                        },
                        |_, _, _, _| {},
                        None,
                        None,
                        |_, _| {},
                        |_, _, _| {},
                        |_, _, _| {},
                        |_, _, _, _| {},
                        |_, _| {},
                        |_, _| {},
                        |_, _, _, _| {},
                        |_, _| {},
                        |_, _, _, _| {},
                        17,
                        self.state.fresh_sent_item_id(now),
                        self.state.fresh_sealed_item_id(now),
                        self.state.fresh_item_ids(now),
                        &tokens,
                        &theme,
                        window,
                        cx,
                    ))
            }
        }

        let captured = Rc::new(RefCell::new(None));
        let slot = captured.clone();
        let (_, v) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| {
                let mut state = AppState::new("C:/fixture", "fixture");
                state.apply_event(AgentEvent::StateChanged {
                    state: AgentState::Thinking,
                });
                state.apply_event(AgentEvent::ReasoningDelta {
                    turn_id: 9,
                    delta: "Planning next step...".into(),
                });
                let count = state.items.blocks().len();
                ArrivalHarness {
                    state,
                    scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
                }
            });
            slot.replace(Some(view.clone()));
            gpui_kit::base::Root::new(view, window, cx)
        });
        let view = captured.borrow().clone().unwrap();
        let paint = |v: &mut gpui_kit::VisualTestContext| {
            v.update(|w, cx| w.draw(cx).clear(cx));
        };

        // Thinking row arrives freshly and glides smoothly upward.
        assert_eq!(
            view.read_with(v, |h, _| h.state.fresh_item_ids(std::time::Instant::now())),
            vec![1]
        );
        paint(v);
        let think_start = v.debug_bounds("timeline-thinking-1").unwrap();
        v.executor()
            .advance_clock(std::time::Duration::from_millis(320));
        paint(v);
        let think_end = v.debug_bounds("timeline-thinking-1").unwrap();
        assert!(
            think_end.top() < think_start.top() - px(4.),
            "fresh thinking row should glide upward into place: start={think_start:?} end={think_end:?}"
        );

        // Tool call arrives freshly and glides smoothly upward into place.
        view.update(v, |h, cx| {
            h.state.apply_event(AgentEvent::ToolCallRequested {
                turn_id: 9,
                call_id: "arrival-tool".into(),
                tool_name: "run_command".into(),
                arguments: serde_json::json!({"command": "echo animated"}),
            });
            h.state.apply_event(AgentEvent::StateChanged {
                state: AgentState::ExecutingTool,
            });
            cx.notify();
        });
        assert!(view.read_with(v, |h, _| {
            h.state
                .fresh_item_ids(std::time::Instant::now())
                .contains(&2)
        }));
        paint(v);
        let tool_start = v.debug_bounds("timeline-step-arrival-tool").unwrap();
        v.executor()
            .advance_clock(std::time::Duration::from_millis(320));
        paint(v);
        let tool_end = v.debug_bounds("timeline-step-arrival-tool").unwrap();
        assert!(
            tool_end.top() < tool_start.top() - px(4.),
            "fresh tool call row should glide upward into place: start={tool_start:?} end={tool_end:?}"
        );

        // After the transient window expires, nothing replays.
        let later = std::time::Instant::now() + std::time::Duration::from_secs(3);
        assert!(
            view.read_with(v, |h, _| h.state.fresh_item_ids(later))
                .is_empty()
        );
    }

    #[test]
    fn stream_reveal_pacer_slices_large_cjk_bursts_left_to_right_without_flashing() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let burst = "这是一段非常长的流式输出中文文本，模拟高速模型一次返回一大片内容时必须按顺序逐字从左到右柔和显现，不能整块突然蹦出来。";
        let mut pacer = StreamRevealPacer::default();

        // First paint reveals only a small leading slice (valid UTF-8), not the whole slab.
        let (first, more) = pacer.advance(burst, true, false, t0);
        assert!(more);
        assert!(first.chars().count() <= StreamRevealPacer::INITIAL_SLICE_CHARS);
        assert!(burst.starts_with(first));

        // Same-timestamp redraw stays stable.
        let (same, _) = pacer.advance(burst, true, false, t0);
        assert_eq!(same, first);

        // Each 16ms (60Hz) and 4ms (240Hz) VSync frame advances smoothly by <= MAX_STEP_CHARS
        // (never exceeding gpui-base's stagger cutoff) at the same wall-clock pace.
        for hz_step_us in [16_667u64, 4_167u64] {
            let mut p = StreamRevealPacer::default();
            let (start_s, _) = p.advance(burst, true, false, t0);
            let mut prev_chars = start_s.chars().count();
            let mut now = t0;
            let mut frames = 0;
            let total_elapsed = loop {
                now += Duration::from_micros(hz_step_us);
                let (shown, catching_up) = p.advance(burst, true, false, now);
                let cur_chars = shown.chars().count();
                let delta = cur_chars - prev_chars;
                assert!(delta <= StreamRevealPacer::MAX_STEP_CHARS);
                assert!(burst.starts_with(shown));
                prev_chars = cur_chars;
                frames += 1;
                if !catching_up {
                    assert_eq!(shown, burst);
                    break now.duration_since(t0);
                }
                assert!(frames < 400, "pacer must finish catching up promptly");
            };
            assert!(
                frames >= 4,
                "burst must animate across multiple frames at step={hz_step_us}us"
            );
            assert!(
                total_elapsed >= Duration::from_millis(120)
                    && total_elapsed <= Duration::from_millis(800),
                "wall-clock pace must stay consistent across refresh rates: {total_elapsed:?}"
            );
        }

        // Sealing or reduced motion flushes full text immediately.
        let mut sealed = StreamRevealPacer::default();
        let (done, more_done) = sealed.advance(burst, false, false, t0);
        assert_eq!(done, burst);
        assert!(!more_done);
        let mut reduced = StreamRevealPacer::default();
        let (calm, more_calm) = reduced.advance(burst, true, true, t0);
        assert_eq!(calm, burst);
        assert!(!more_calm);
    }

    #[test]
    fn stream_reveal_pacer_stops_at_newlines_for_line_by_line_reveal() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let multi = "第一行内容\n第二行内容\n第三行内容";
        let mut pacer = StreamRevealPacer::default();

        // Advance frame by frame at 60Hz and ensure no single frame ever jumps past a newline
        // to mix line 1 and line 2 together.
        let mut now = t0;
        let mut saw_line1_end = false;
        let mut paused_after_line1 = false;
        let mut prev_shown = String::new();
        for _ in 0..80 {
            let (shown, catching_up) = pacer.advance(multi, true, false, now);
            let added = &shown[prev_shown.len()..];
            if let Some(nl) = added.find('\n') {
                assert_eq!(
                    nl + 1,
                    added.len(),
                    "pacer must stop right after newline before starting the next line: added={added:?}"
                );
            }
            if shown == "第一行内容\n" {
                if saw_line1_end {
                    paused_after_line1 = true;
                }
                saw_line1_end = true;
            }
            prev_shown = shown.to_owned();
            if !catching_up {
                break;
            }
            now += Duration::from_micros(16_667);
        }
        assert!(saw_line1_end, "must land cleanly at end of line 1");
        assert!(
            paused_after_line1,
            "must pause briefly after finishing a line before starting line 2"
        );
        assert_eq!(prev_shown, multi);
    }

    #[test]
    fn stream_parse_throttling_scales_with_size_and_unclosed_code_fences() {
        let short = "hello world";
        let medium = "a".repeat(512);
        let long = "a".repeat(STREAM_HEAVY_BYTES + 1);
        let open_fence = format!("{medium}\n```js\nSCREENS.home = function() {{");
        let closed_fence = format!("{medium}\n```js\nSCREENS.home = function() {{}}\n```\n");

        assert!(!has_unclosed_code_fence(short));
        assert!(has_unclosed_code_fence(&open_fence));
        assert!(!has_unclosed_code_fence(&closed_fence));

        // Sealed/completed or very small first bursts flush immediately.
        assert_eq!(
            stream_parse_min_interval(&long, false),
            std::time::Duration::ZERO
        );
        assert_eq!(
            stream_parse_min_interval(short, true),
            std::time::Duration::ZERO
        );
        assert_eq!(
            live_progress_min_interval(&long, false),
            std::time::Duration::ZERO
        );

        // Normal streaming uses moderate frame cadence; long/open-fence backs off further.
        assert_eq!(
            stream_parse_min_interval(&medium, true),
            STREAM_PARSE_MIN_INTERVAL
        );
        assert_eq!(
            stream_parse_min_interval(&closed_fence, true),
            STREAM_PARSE_MIN_INTERVAL
        );
        assert_eq!(
            stream_parse_min_interval(&open_fence, true),
            STREAM_PARSE_HEAVY_INTERVAL
        );
        assert_eq!(
            stream_parse_min_interval(&long, true),
            STREAM_PARSE_HEAVY_INTERVAL
        );

        assert_eq!(
            live_progress_min_interval(&medium, true),
            LIVE_PROGRESS_MIN_INTERVAL
        );
        assert_eq!(
            live_progress_min_interval(&open_fence, true),
            LIVE_PROGRESS_HEAVY_INTERVAL
        );
        assert_eq!(
            live_progress_min_interval(&long, true),
            LIVE_PROGRESS_HEAVY_INTERVAL
        );
    }

    #[test]
    fn stream_reveal_pacer_drains_line_by_line_after_fast_seal_without_dumping() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let multi = "第一行已经开始输出\n第二行不能瞬间弹出来\n第三行也要顺序渐显";
        let mut pacer = StreamRevealPacer::default();

        // Start actively streaming for one frame.
        let (first, more) = pacer.advance(multi, true, false, t0);
        assert!(more);
        assert!(first.chars().count() <= StreamRevealPacer::INITIAL_SLICE_CHARS);

        // Fast model finishes (`active = false`) while most lines are still unrevealed.
        let mut now = t0 + Duration::from_micros(16_667);
        let mut prev_shown = first.to_owned();
        let mut drain_frames = 0;
        loop {
            let (shown, catching_up) = pacer.advance(multi, false, false, now);
            let added = &shown[prev_shown.len()..];
            assert!(
                added.chars().count() <= StreamRevealPacer::MAX_STEP_CHARS,
                "seal must not dump remaining text at once: added={added:?}"
            );
            if let Some(nl) = added.find('\n') {
                assert_eq!(
                    nl + 1,
                    added.len(),
                    "seal drain must still finish each line cleanly: added={added:?}"
                );
            }
            prev_shown = shown.to_owned();
            drain_frames += 1;
            if !catching_up {
                break;
            }
            now += Duration::from_micros(16_667);
            assert!(drain_frames < 200, "seal drain must complete promptly");
        }
        assert!(
            drain_frames >= 6,
            "must smoothly drain across multiple frames"
        );
        assert_eq!(prev_shown, multi);
    }

    #[gpui_kit::test]
    fn disclosure_turn_thinking_tool_animate_smoothly_at_full_refresh_rate(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        struct DisclosureHarness {
            state: AppState,
            scroller: Entity<MessageScrollerState>,
        }
        impl Render for DisclosureHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = cx.theme().clone();
                let tokens = ThemeTokens::for_mode(UiThemeMode::PiDark);
                let owner = cx.entity().downgrade();
                let owner2 = cx.entity().downgrade();
                div()
                    .size_full()
                    .w(px(720.))
                    .h(px(700.))
                    .child(super::render(
                        Locale::ZhCn,
                        "fixture".into(),
                        FontScale::Default,
                        AppearanceTypography {
                            interface: 1.,
                            reply: 1.,
                            prompt: 1.,
                        },
                        None,
                        None,
                        true,
                        self.state.items.clone(),
                        None,
                        self.scroller.clone(),
                        None,
                        self.state.process_disclosures.clone(),
                        None,
                        true,
                        false,
                        quench_core::settings::DialogueDisplay::default(),
                        false,
                        |_, _, _| {},
                        std::path::PathBuf::from("C:/fixture"),
                        Vec::new().into(),
                        |_, _, _, _| {},
                        |_, _, _, _, _| {},
                        self.state.turn_presentation.clone(),
                        None,
                        None,
                        720.,
                        self.state.agent_state,
                        FailureControls {
                            target: None,
                            availability: FailureAvailability::Waiting,
                        },
                        |_, _, _, _| {},
                        None,
                        None,
                        |_, _| {},
                        |_, _, _| {},
                        move |index, _window, cx| {
                            let _ = owner2.update(cx, |h, cx| {
                                if let Some(TimelineItem::ToolCallCard { id, .. }) =
                                    h.state.items.get(index)
                                {
                                    let key = ProcessDisclosure::Detail(*id);
                                    let cur = h
                                        .state
                                        .process_disclosures
                                        .get(&key)
                                        .copied()
                                        .unwrap_or(false);
                                    h.state.set_process_disclosure(key, !cur);
                                }
                                cx.notify();
                            });
                        },
                        move |block, key, open, cx| {
                            let _ = owner.update(cx, |h, cx| {
                                h.state.set_process_disclosure(key, open);
                                h.scroller.update(cx, |s, cx| {
                                    s.remeasure_anchored_range(block..block + 1, cx);
                                });
                                cx.notify();
                            });
                        },
                        |_, _| {},
                        |_, _| {},
                        |_, _, _, _| {},
                        |_, _| {},
                        |_, _, _, _| {},
                        23,
                        None,
                        None,
                        Vec::new(),
                        &tokens,
                        &theme,
                        window,
                        cx,
                    ))
            }
        }

        for &(hz, step_us) in &[(60u32, 16_667u64), (120, 8_333), (144, 6_944), (240, 4_167)] {
            let captured = Rc::new(RefCell::new(None));
            let slot = captured.clone();
            let (_, v) = cx.add_window_view(move |window, cx| {
                let view = cx.new(|cx| {
                    let mut state = AppState::new("C:/fixture", "fixture");
                    state.apply_event(AgentEvent::StateChanged {
                        state: AgentState::Thinking,
                    });
                    state.apply_event(AgentEvent::ReasoningDelta {
                        turn_id: 7,
                        delta: "Line 1 of reasoning\nLine 2\nLine 3\nLine 4\nLine 5".into(),
                    });
                    state.apply_event(AgentEvent::ToolCallRequested {
                        turn_id: 7,
                        call_id: "probe-tool".into(),
                        tool_name: "run_command".into(),
                        arguments: serde_json::json!({"command": "echo hello\necho world"}),
                    });
                    state.apply_event(AgentEvent::ToolCallFinished {
                        turn_id: 7,
                        call_id: "probe-tool".into(),
                        tool_name: "run_command".into(),
                        output: "out1\nout2\nout3\nout4\nout5".into(),
                        is_error: false,
                    });
                    state.apply_event(AgentEvent::TextDelta {
                        turn_id: 7,
                        delta: "Final answer text.".into(),
                    });
                    state.apply_event(AgentEvent::TurnCompleted {
                        turn_id: 7,
                        final_text: "Final answer text.".into(),
                    });
                    state.apply_event(AgentEvent::StateChanged {
                        state: AgentState::Idle,
                    });
                    let count = state.items.blocks().len();
                    DisclosureHarness {
                        state,
                        scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
                    }
                });
                slot.replace(Some(view.clone()));
                gpui_kit::base::Root::new(view, window, cx)
            });
            let view = captured.borrow().clone().unwrap();
            let draw_once = |v: &mut gpui_kit::VisualTestContext| {
                v.update(|w, cx| {
                    let n = w.simulate_next_frame(cx);
                    let arena = w.draw(cx);
                    arena.clear(cx);
                    n
                })
            };
            let gap = |v: &mut gpui_kit::VisualTestContext| {
                let hdr = v.debug_bounds("turn-process-7-Completed").unwrap();
                let ans = v
                    .debug_bounds("reply-text-body-4")
                    .or_else(|| v.debug_bounds("reply-text-body-3"))
                    .or_else(|| v.debug_bounds("reply-text-body-2"))
                    .unwrap();
                f32::from(ans.top() - hdr.bottom())
            };
            let step = std::time::Duration::from_micros(step_us);
            let total_open_frames = (crate::motion::DISCLOSURE_OPEN_MS as u64 * 1000 / step_us) + 4;
            let total_close_frames =
                (crate::motion::DISCLOSURE_CLOSE_MS as u64 * 1000 / step_us) + 4;

            draw_once(v);
            draw_once(v);
            let closed_gap = gap(v);

            // 1) Open Turn: monotonic height growth with single callback on mid-flight frames.
            view.update(v, |h, cx| {
                h.state
                    .set_process_disclosure(ProcessDisclosure::Turn(7), true);
                h.scroller
                    .update(cx, |s, cx| s.remeasure_anchored_range(0..1, cx));
                cx.notify();
            });
            let mut open_gaps = Vec::new();
            let mut steady_cbs = Vec::new();
            for f in 0..total_open_frames {
                let n = draw_once(v);
                open_gaps.push(gap(v));
                if f >= 3 && f + 5 < total_open_frames {
                    steady_cbs.push(n);
                }
                v.executor().advance_clock(step);
            }
            let open_gap = *open_gaps.last().unwrap();
            assert!(open_gap > closed_gap + 40.0);
            for w in open_gaps.windows(2) {
                assert!(
                    w[1] + 0.01 >= w[0],
                    "{hz}Hz turn open must be monotonic: {open_gaps:?}"
                );
            }
            assert!(
                steady_cbs.iter().all(|&c| c <= 1),
                "{hz}Hz turn open must not double-schedule callbacks mid-flight: {steady_cbs:?}"
            );
            let distinct_open = open_gaps
                .windows(2)
                .filter(|w| (w[1] - w[0]).abs() > 0.25)
                .count();
            assert!(
                distinct_open >= 8,
                "{hz}Hz turn open must animate across many frames (got {distinct_open}): {open_gaps:?}"
            );

            // 2) Close Turn: immediate unmount of interactive children + immediate frame-1 shrinkage.
            view.update(v, |h, cx| {
                h.state
                    .set_process_disclosure(ProcessDisclosure::Turn(7), false);
                h.scroller
                    .update(cx, |s, cx| s.remeasure_anchored_range(0..1, cx));
                cx.notify();
            });
            let mut close_gaps = Vec::new();
            for _ in 0..total_close_frames {
                draw_once(v);
                if close_gaps.is_empty() {
                    assert!(
                        v.debug_bounds("timeline-step-probe-tool").is_none(),
                        "{hz}Hz interactive children must unmount immediately on collapse"
                    );
                }
                close_gaps.push(gap(v));
                v.executor().advance_clock(step);
            }
            assert!(
                close_gaps[1] < open_gap - 1.0,
                "{hz}Hz turn close must begin moving on frame 1 (no dead freeze): {close_gaps:?}"
            );
            for w in close_gaps.windows(2) {
                assert!(
                    w[1] <= w[0] + 0.01,
                    "{hz}Hz turn close must be monotonic: {close_gaps:?}"
                );
            }
            assert!((*close_gaps.last().unwrap() - closed_gap).abs() < 0.5);

            // 3) Re-open turn, then test Thinking open & Tool open at full refresh rate.
            view.update(v, |h, cx| {
                h.state
                    .set_process_disclosure(ProcessDisclosure::Turn(7), true);
                h.scroller
                    .update(cx, |s, cx| s.remeasure_anchored_range(0..1, cx));
                cx.notify();
            });
            for _ in 0..total_open_frames {
                draw_once(v);
                v.executor().advance_clock(step);
            }
            let base_open = gap(v);

            view.update(v, |h, cx| {
                h.state
                    .set_process_disclosure(ProcessDisclosure::Thinking(1), true);
                h.scroller
                    .update(cx, |s, cx| s.remeasure_anchored_range(0..1, cx));
                cx.notify();
            });
            let mut think_gaps = Vec::new();
            for _ in 0..total_open_frames {
                draw_once(v);
                think_gaps.push(gap(v));
                v.executor().advance_clock(step);
            }
            let think_open = *think_gaps.last().unwrap();
            assert!(think_open > base_open + 20.0);
            let distinct_think = think_gaps
                .windows(2)
                .filter(|w| (w[1] - w[0]).abs() > 0.25)
                .count();
            assert!(
                distinct_think >= 8,
                "{hz}Hz thinking open must animate smoothly (got {distinct_think})"
            );

            view.update(v, |h, cx| {
                h.state
                    .set_process_disclosure(ProcessDisclosure::Detail(2), true);
                h.scroller
                    .update(cx, |s, cx| s.remeasure_anchored_range(0..1, cx));
                cx.notify();
            });
            let mut tool_gaps = Vec::new();
            for _ in 0..total_open_frames {
                draw_once(v);
                tool_gaps.push(gap(v));
                v.executor().advance_clock(step);
            }
            let tool_open = *tool_gaps.last().unwrap();
            assert!(tool_open > think_open + 60.0);
            let distinct_tool = tool_gaps
                .windows(2)
                .filter(|w| (w[1] - w[0]).abs() > 0.25)
                .count();
            assert!(
                distinct_tool >= 10,
                "{hz}Hz tool open must animate smoothly (got {distinct_tool})"
            );
        }
    }

    #[gpui_kit::test]
    fn live_turn_auto_collapses_and_manually_reopens_with_smooth_height_progression(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        struct AutoTurnHarness {
            state: AppState,
            scroller: Entity<MessageScrollerState>,
        }
        impl Render for AutoTurnHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = cx.theme().clone();
                let tokens = ThemeTokens::for_mode(UiThemeMode::PiDark);
                div()
                    .size_full()
                    .w(px(720.))
                    .h(px(700.))
                    .child(super::render(
                        Locale::ZhCn,
                        "fixture".into(),
                        FontScale::Default,
                        AppearanceTypography {
                            interface: 1.,
                            reply: 1.,
                            prompt: 1.,
                        },
                        None,
                        None,
                        true,
                        self.state.items.clone(),
                        None,
                        self.scroller.clone(),
                        None,
                        self.state.process_disclosures.clone(),
                        None,
                        true,
                        false,
                        quench_core::settings::DialogueDisplay {
                            expand_running: true,
                            follow_live_items: true,
                            ..Default::default()
                        },
                        false,
                        |_, _, _| {},
                        std::path::PathBuf::from("C:/fixture"),
                        Vec::new().into(),
                        |_, _, _, _| {},
                        |_, _, _, _, _| {},
                        self.state.turn_presentation.clone(),
                        None,
                        None,
                        720.,
                        self.state.agent_state,
                        FailureControls {
                            target: None,
                            availability: FailureAvailability::Waiting,
                        },
                        |_, _, _, _| {},
                        None,
                        None,
                        |_, _| {},
                        |_, _, _| {},
                        |_, _, _| {},
                        |_, _, _, _| {},
                        |_, _| {},
                        |_, _| {},
                        |_, _, _, _| {},
                        |_, _| {},
                        |_, _, _, _| {},
                        29,
                        None,
                        None,
                        Vec::new(),
                        &tokens,
                        &theme,
                        window,
                        cx,
                    ))
            }
        }

        let captured = Rc::new(RefCell::new(None));
        let slot = captured.clone();
        let (_, v) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| {
                let mut state = AppState::new("C:/fixture", "fixture");
                state.apply_event(AgentEvent::StateChanged {
                    state: AgentState::Thinking,
                });
                state.apply_event(AgentEvent::ReasoningDelta {
                    turn_id: 11,
                    delta: "Line 1\nLine 2\nLine 3\nLine 4".into(),
                });
                state.apply_event(AgentEvent::ToolCallRequested {
                    turn_id: 11,
                    call_id: "auto-tool".into(),
                    tool_name: "run_command".into(),
                    arguments: serde_json::json!({"command": "echo auto"}),
                });
                let count = state.items.blocks().len();
                AutoTurnHarness {
                    state,
                    scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
                }
            });
            slot.replace(Some(view.clone()));
            gpui_kit::base::Root::new(view, window, cx)
        });
        let view = captured.borrow().clone().unwrap();
        let draw_once = |v: &mut gpui_kit::VisualTestContext| {
            v.update(|w, cx| {
                w.simulate_next_frame(cx);
                let arena = w.draw(cx);
                arena.clear(cx);
            });
        };
        let row_bottom = |v: &mut gpui_kit::VisualTestContext| {
            v.debug_bounds("turn-process-11-Running")
                .or_else(|| v.debug_bounds("turn-process-11-Completed"))
                .unwrap()
                .bottom()
        };
        let step = std::time::Duration::from_micros(8_333);

        // Live turn starts open immediately so inner live rows keep full hitboxes and their
        // own entrance motion without conflicting outer clip/slide offsets.
        let mut open_heights = Vec::new();
        for _ in 0..4 {
            draw_once(v);
            let h = f32::from(
                v.debug_bounds("timeline-step-auto-tool")
                    .map(|b| b.bottom() - row_bottom(v))
                    .unwrap_or(px(0.)),
            );
            open_heights.push(h);
            v.executor().advance_clock(step);
        }
        assert!(
            *open_heights.last().unwrap() > 20.0,
            "live turn should be visibly open immediately: {open_heights:?}"
        );

        // Complete the turn: auto-collapse must smoothly shrink across frames from frame 1.
        view.update(v, |h, cx| {
            h.state.apply_event(AgentEvent::TextDelta {
                turn_id: 11,
                delta: "Done.".into(),
            });
            h.state.apply_event(AgentEvent::TurnCompleted {
                turn_id: 11,
                final_text: "Done.".into(),
            });
            h.state.apply_event(AgentEvent::StateChanged {
                state: AgentState::Idle,
            });
            h.scroller
                .update(cx, |s, cx| s.remeasure_anchored_range(0..1, cx));
            cx.notify();
        });
        let mut close_gaps = Vec::new();
        for _ in 0..30 {
            draw_once(v);
            let hdr = v.debug_bounds("turn-process-11-Completed").unwrap();
            let ans = v
                .debug_bounds("reply-text-body-3")
                .or_else(|| v.debug_bounds("reply-text-body-2"))
                .or_else(|| v.debug_bounds("reply-text-body-4"))
                .unwrap();
            close_gaps.push(f32::from(ans.top() - hdr.bottom()));
            v.executor().advance_clock(step);
        }
        assert!(
            close_gaps[0] > close_gaps[1] + 1.0,
            "auto-collapse must start shrinking on frame 1: {close_gaps:?}"
        );
        for w in close_gaps.windows(2) {
            assert!(
                w[1] <= w[0] + 0.01,
                "auto-collapse must shrink monotonically: {close_gaps:?}"
            );
        }
        let distinct_close = close_gaps
            .windows(2)
            .filter(|w| (w[0] - w[1]).abs() > 0.25)
            .count();
        assert!(
            distinct_close >= 8,
            "auto-collapse must animate across many frames (got {distinct_close}): {close_gaps:?}"
        );
    }

    #[gpui_kit::test]
    fn supplement_aligns_right_with_same_three_actions_as_user_message(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_, v) = cx.add_window_view(|w, cx| {
            let h = cx.new(|cx| {
                let mut state = AppState::new("C:/fixture", "fixture");
                state.submit_user_message("initial question").unwrap();
                state.apply_event(AgentEvent::StateChanged {
                    state: AgentState::Thinking,
                });
                state.apply_event(AgentEvent::SupplementApplied {
                    turn_id: 1,
                    request_id: 99,
                    content: "follow-up link https://example.com".into(),
                    images: vec![],
                });
                state.apply_event(AgentEvent::TextDelta {
                    turn_id: 1,
                    delta: "done".into(),
                });
                state.apply_event(AgentEvent::TurnCompleted {
                    turn_id: 1,
                    final_text: "done".into(),
                });
                let count = state.items.blocks().len();
                TimelineHarness {
                    scene: Some((720., 640., UiThemeMode::PiDark)),
                    display: quench_core::settings::DialogueDisplay::default(),
                    state,
                    scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
                }
            });
            gpui_kit::base::Root::new(h, w, cx)
        });
        v.update(|w, cx| w.draw(cx).clear(cx));

        let user_bubble = v.debug_bounds("user-bubble-0").expect("user bubble");
        let sup_bubble = v.debug_bounds("user-bubble-1").expect("supplement bubble");
        let sup_actions = v
            .debug_bounds("user-actions-1")
            .expect("supplement actions");
        let copy = v.debug_bounds("copy-user-1").expect("copy");
        let edit = v.debug_bounds("turn-Edit-1").expect("edit");
        let branch = v.debug_bounds("turn-Branch-1").expect("branch");
        assert!(
            (sup_bubble.right() - user_bubble.right()).abs() < px(1.),
            "supplement bubble must align to the same right edge as user message: sup={sup_bubble:?} user={user_bubble:?}"
        );
        assert!(
            (sup_actions.right() - sup_bubble.right()).abs() < px(1.),
            "supplement action buttons must align to its right edge: actions={sup_actions:?} bubble={sup_bubble:?}"
        );
        assert!(copy.left() < edit.left() && edit.left() < branch.left());
    }

    #[gpui_kit::test]
    fn assistant_markdown_list_and_inline_code_can_be_selected_and_copied_with_ctrl_c(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::{Modifiers, MouseButton, point};
        cx.update(gpui_kit::init);
        let markdown = "账号：\n\n- 管理员：`admin` / `Admin@12345`\n- 访客：`viewer` / `Viewer@12345`\n\n运行状态：\n\n- MySQL：本机 3306 端口已在运行，`job_analysis` 库的数据正常，共有 20078 条岗位记录。\n- 后端服务：FastAPI 运行在 `127.0.0.1:8000`。\n- 前端服务：Vite 运行在 `127.0.0.1:5174`。\n";
        let (view, v) = cx.add_window_view(|w, cx| {
            let h = cx.new(|cx| {
                let mut state = AppState::new("C:/fixture", "fixture");
                state.submit_user_message("check status").unwrap();
                state.apply_event(AgentEvent::StateChanged {
                    state: AgentState::Thinking,
                });
                state.apply_event(AgentEvent::TextDelta {
                    turn_id: 1,
                    delta: markdown.into(),
                });
                state.apply_event(AgentEvent::TurnCompleted {
                    turn_id: 1,
                    final_text: markdown.into(),
                });
                let count = state.items.blocks().len();
                TimelineHarness {
                    scene: Some((720., 640., UiThemeMode::PiDark)),
                    display: quench_core::settings::DialogueDisplay::default(),
                    state,
                    scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
                }
            });
            gpui_kit::base::Root::new(h, w, cx)
        });
        let _ = view;
        v.update(|w, cx| w.draw(cx).clear(cx));

        let body = v
            .debug_bounds("reply-text-body-1")
            .expect("assistant reply body");
        // Right-click with NO selection must not open the text copy context menu.
        let idle_pos = point(body.left() + px(24.), body.top() + px(24.));
        v.simulate_mouse_down(idle_pos, MouseButton::Right, Modifiers::default());
        v.simulate_mouse_up(idle_pos, MouseButton::Right, Modifiers::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert!(
            v.debug_bounds("timeline-text-context-menu").is_none(),
            "text context menu must stay closed when no text is selected"
        );

        let start = point(body.left() + px(4.), body.top() + px(8.));
        let end = point(body.right() - px(10.), body.bottom() - px(8.));
        v.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        v.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
        v.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        v.update(|w, cx| w.draw(cx).clear(cx));

        let selected = v.update(|w, cx| gpui_kit::base::TextSelection::selected_text(w, cx));
        assert!(
            selected.contains("admin") && selected.contains("Admin@12345"),
            "drag-selection missing inline code: selected={selected:?}, body={body:?}"
        );
        assert!(
            selected.contains("job_analysis") && selected.contains("127.0.0.1:8000"),
            "drag-selection missing later list lines: selected={selected:?}"
        );

        v.simulate_keystrokes("ctrl-c");
        let clipboard = v.read_from_clipboard().and_then(|c| c.text());
        assert!(
            clipboard
                .as_deref()
                .is_some_and(|t| t.contains("`Admin@12345`") && t.contains("`127.0.0.1:8000`")),
            "ctrl-c did not preserve Markdown formatting: clipboard={clipboard:?}, selected={selected:?}"
        );

        // Right-click with active selection opens the context menu AT the cursor
        // (window coordinates, never shifted by the timeline's parent origin).
        let menu_pos = point(body.left() + px(24.), body.top() + px(24.));
        v.simulate_mouse_down(menu_pos, MouseButton::Right, Modifiers::default());
        v.simulate_mouse_up(menu_pos, MouseButton::Right, Modifiers::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
        let menu_bounds = v
            .debug_bounds("timeline-text-context-menu")
            .expect("context menu bounds");
        assert!(
            (menu_bounds.origin.x - menu_pos.x).abs() < px(2.)
                && (menu_bounds.origin.y - menu_pos.y).abs() < px(2.),
            "context menu did not open at mouse cursor: menu={menu_bounds:?}, click={menu_pos:?}"
        );
        let copy_sel_btn = v
            .debug_bounds("tcm-copy-selection")
            .expect("copy selection menu row");
        assert!(v.debug_bounds("tcm-copy-all").is_some());
        assert!(v.debug_bounds("tcm-select-all").is_some());
        v.simulate_mouse_down(
            copy_sel_btn.center(),
            MouseButton::Left,
            Modifiers::default(),
        );
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert!(v.debug_bounds("timeline-text-context-menu").is_none());

        let reselect = |v: &mut gpui_kit::VisualTestContext| {
            v.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
            v.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
            v.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
            v.update(|w, cx| w.draw(cx).clear(cx));
        };

        // Right-click → "Select all" selects the whole message so Ctrl+C copies everything.
        reselect(v);
        v.simulate_mouse_down(menu_pos, MouseButton::Right, Modifiers::default());
        v.simulate_mouse_up(menu_pos, MouseButton::Right, Modifiers::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
        let select_all_btn = v
            .debug_bounds("tcm-select-all")
            .expect("select all menu row");
        v.simulate_mouse_down(
            select_all_btn.center(),
            MouseButton::Left,
            Modifiers::default(),
        );
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert!(v.debug_bounds("timeline-text-context-menu").is_none());
        v.simulate_keystrokes("ctrl-c");
        let after_select_all = v.read_from_clipboard().and_then(|c| c.text());
        assert!(
            after_select_all
                .as_deref()
                .is_some_and(|t| t.contains("账号")
                    && t.contains("Admin@12345")
                    && t.contains("127.0.0.1:5174")),
            "select-all + ctrl-c failed: {after_select_all:?}"
        );

        // Right-click → "Copy all text" copies verbatim markdown; backdrop closes menu.
        reselect(v);
        v.simulate_mouse_down(menu_pos, MouseButton::Right, Modifiers::default());
        v.simulate_mouse_up(menu_pos, MouseButton::Right, Modifiers::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
        let copy_all_btn = v.debug_bounds("tcm-copy-all").expect("copy all menu row");
        v.simulate_mouse_down(
            copy_all_btn.center(),
            MouseButton::Left,
            Modifiers::default(),
        );
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert!(v.debug_bounds("timeline-text-context-menu").is_none());
        // Click outside closes an open context menu.
        reselect(v);
        v.simulate_mouse_down(menu_pos, MouseButton::Right, Modifiers::default());
        v.simulate_mouse_up(menu_pos, MouseButton::Right, Modifiers::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert!(v.debug_bounds("timeline-text-context-menu").is_some());
        v.simulate_mouse_down(
            point(px(10.), px(10.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert!(v.debug_bounds("timeline-text-context-menu").is_none());
    }
}

#[cfg(test)]
mod conv_ref_tests {
    use super::*;

    #[test]
    fn conversation_references_render_cleanly_without_raw_chat_syntax() {
        let (body, chips) = split_conversation_references(
            "导入上下文：@\"chat:扫一扫现状，需要进行什么 [s-my6z65lx0]\"",
            Locale::ZhCn,
        );
        assert_eq!(body.as_ref(), "");
        assert_eq!(chips.len(), 1);
        assert_eq!(chips[0].title, "扫一扫现状，需要进行什么");
        assert_eq!(chips[0].id.as_deref(), Some("s-my6z65lx0"));

        let (prose, chips2) =
            split_conversation_references("结合 @\"chat:Design [s-abc]\" 帮我继续改", Locale::ZhCn);
        assert_eq!(prose.as_ref(), "结合 「Design」 帮我继续改");
        assert_eq!(chips2.len(), 1);
        assert_eq!(chips2[0].id.as_deref(), Some("s-abc"));

        let (en_prose, _) = split_conversation_references(
            "Based on @\"chat:Design [s-abc]\", continue",
            Locale::En,
        );
        assert_eq!(en_prose.as_ref(), "Based on “Design”, continue");
        assert!(!en_prose.contains("chat:"));
        assert!(!en_prose.contains("s-abc"));

        // Non-chat quoted mentions remain untouched.
        let (file_text, file_chips) =
            split_conversation_references("check @\"src/my file.rs\"", Locale::En);
        assert_eq!(file_text.as_ref(), "check @\"src/my file.rs\"");
        assert!(file_chips.is_empty());
    }
}
