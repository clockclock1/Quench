//! Ratatui rendering layer for the Quench interactive TUI.

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

use quench_core::{AgentMode, ApprovalKind, PermissionMode, TodoStatus, WorkPhase};

use super::glyphs::Glyphs;
use super::markdown;
use super::state::{
    ApprovalModal, CompletionPopup, ContextAction, ContextMenuState, ModalState, SLASH_COMMANDS,
    SidePanel, ToolCardStatus, TranscriptEntry, TuiState,
};
use super::theme;

/// Renders the entire TUI frame and applies the composer cursor position immediately.
#[cfg(test)]
pub fn draw(frame: &mut Frame, state: &mut TuiState) {
    if let Some(pos) = draw_deferred_cursor(frame, state) {
        frame.set_cursor_position(pos);
    }
}

/// Renders the entire TUI frame without calling `frame.set_cursor_position`,
/// returning the desired composer cursor coordinate so the event loop can write
/// `Hide -> diff -> MoveTo -> Show` atomically and prevent cursor flicker.
pub(crate) fn draw_deferred_cursor(frame: &mut Frame, state: &mut TuiState) -> Option<(u16, u16)> {
    theme::set_active(state.theme_id);
    let area = frame.area();
    if area.width < 12 || area.height < 5 {
        return None;
    }

    // In legacy Windows `conhost.exe`, avoid repainting arbitrary RGB background cells across
    // blank areas that trigger double-width font fallback quirks; keep crisp dark canvas.
    frame.render_widget(
        Block::default().style(
            Style::default()
                .bg(theme::bg_canvas())
                .fg(theme::text_primary()),
        ),
        area,
    );

    let g = state.glyphs;
    // Legacy Windows `conhost.exe` clips column 0 and can leave stale wrap/glyph
    // artifacts (e.g. from default 9001-line scrollback resizes) in the final column;
    // reserve a 1-column gutter on both edges and explicitly blank them.
    let layout_area = if g.ascii && area.width >= 24 {
        let buf = frame.buffer_mut();
        let gutter_style = Style::default()
            .bg(theme::bg_canvas())
            .fg(theme::text_primary());
        for y in area.y..area.y.saturating_add(area.height) {
            if let Some(left) = buf.cell_mut((area.x, y)) {
                left.set_symbol(" ");
                left.set_style(gutter_style);
            }
            if let Some(right) = buf.cell_mut((area.x + area.width - 1, y)) {
                right.set_symbol(" ");
                right.set_style(gutter_style);
            }
        }
        Rect {
            x: area.x + 1,
            y: area.y,
            width: area.width - 2,
            height: area.height,
        }
    } else if g.ascii && area.width >= 20 {
        Rect {
            x: area.x + 1,
            y: area.y,
            width: area.width - 1,
            height: area.height,
        }
    } else {
        area
    };

    let show_workbar =
        !state.todos.is_empty() || !state.work_runs.is_empty() || state.retry_notice.is_some();
    let input_height = composer_height(state, layout_area.width, layout_area.height);
    let root = if show_workbar && layout_area.height >= input_height + 5 {
        Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(1),
                Constraint::Length(1),
                Constraint::Length(input_height),
                Constraint::Length(1),
            ])
            .split(layout_area)
    } else {
        Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(1),
                Constraint::Length(input_height),
                Constraint::Length(1),
            ])
            .split(layout_area)
    };

    draw_header(frame, root[0], state, g);

    let body_area = root[1];
    if state.side_panel != SidePanel::None && body_area.width >= 76 {
        let split = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(44), Constraint::Length(32)])
            .split(body_area);
        draw_transcript(frame, split[0], state, g);
        draw_side_panel(frame, split[1], state, g);
    } else {
        draw_transcript(frame, body_area, state, g);
    }

    let (composer_area, status_area) = if root.len() == 5 {
        draw_workbar(frame, root[2], state, g);
        (root[3], root[4])
    } else {
        (root[2], root[3])
    };

    let cursor_pos = draw_composer(frame, composer_area, state, g);
    draw_status_bar(frame, status_area, state, g);

    // Floating completion popover anchored immediately above the composer.
    if state.modal.is_none()
        && state.approval.is_none()
        && let Some(popup) = state.popup.clone()
    {
        draw_popup(frame, composer_area, &popup, state, g);
    }

    // Interactive overlays.
    if let Some(approval) = state.approval.clone() {
        draw_approval_modal(frame, area, &approval, state, g);
    } else if let Some(modal) = state.modal.clone() {
        draw_modal(frame, area, &modal, state, g);
    }

    // Floating right-click context menu anchored at cursor coordinates.
    if let Some(menu) = state.context_menu.clone() {
        draw_context_menu(frame, area, &menu, state, g);
    } else {
        state.last_context_menu_area = None;
    }

    // Final safety net for legacy Windows `conhost.exe`: neutralize any East Asian Ambiguous
    // Width punctuation (`—`, `’`, `“`, `”`, `…`, `→`) emitted by models or tool outputs.
    if g.ascii {
        super::glyphs::sanitize_buffer_for_ascii(frame.buffer_mut());
    }

    cursor_pos
}

pub(crate) fn composer_inner_width(total_width: u16) -> usize {
    // Border (2) + horizontal padding (2) + prompt (2).
    total_width.saturating_sub(6).max(8) as usize
}

/// Computes the byte offset inside `text` corresponding to visual `(rel_row, rel_col)`
/// inside the wrapped composer viewport.
pub fn composer_offset_from_visual(
    text: &str,
    inner_width: usize,
    start_line: usize,
    rel_row: usize,
    rel_col: usize,
) -> usize {
    let limit = inner_width.max(8);
    let target_row = start_line.saturating_add(rel_row);
    let mut row = 0usize;
    let mut col = 0usize;
    for (idx, ch) in text.char_indices() {
        if row == target_row && col >= rel_col {
            return idx;
        }
        if ch == '\n' {
            if row == target_row {
                return idx;
            }
            row += 1;
            col = 0;
            continue;
        }
        let w = markdown::display_width(&ch.to_string());
        if col + w > limit && col > 0 {
            if row == target_row {
                return idx;
            }
            row += 1;
            col = 0;
        }
        if row == target_row && col + w > rel_col {
            return idx;
        }
        col += w;
    }
    text.len()
}

fn composer_wrapped_ranges(text: &str, inner_width: usize) -> Vec<(usize, usize)> {
    let limit = inner_width.max(8);
    let mut rows = Vec::new();
    let mut line_start = 0usize;
    let mut col = 0usize;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            rows.push((line_start, idx));
            line_start = idx + 1;
            col = 0;
            continue;
        }
        let w = markdown::display_width(&ch.to_string());
        if col + w > limit && col > 0 {
            rows.push((line_start, idx));
            line_start = idx;
            col = 0;
        }
        col += w;
    }
    rows.push((line_start, text.len()));
    rows
}

fn composer_wrapped_lines(text: &str, inner_width: usize) -> Vec<String> {
    let limit = inner_width.max(8);
    let mut rows = Vec::new();
    for raw in text.split('\n') {
        if raw.is_empty() {
            rows.push(String::new());
            continue;
        }
        let mut buf = String::new();
        let mut col = 0usize;
        for ch in raw.chars() {
            let w = markdown::display_width(&ch.to_string());
            if col + w > limit && col > 0 {
                rows.push(std::mem::take(&mut buf));
                col = 0;
            }
            buf.push(ch);
            col += w;
        }
        rows.push(buf);
    }
    if rows.is_empty() {
        rows.push(String::new());
    }
    rows
}

fn composer_cursor_visual(text: &str, cursor: usize, inner_width: usize) -> (usize, usize) {
    let limit = inner_width.max(8);
    let before = &text[..cursor.min(text.len())];
    let mut row = 0usize;
    let mut col = 0usize;
    for ch in before.chars() {
        if ch == '\n' {
            row += 1;
            col = 0;
            continue;
        }
        let w = markdown::display_width(&ch.to_string());
        if col + w > limit && col > 0 {
            row += 1;
            col = 0;
        }
        col += w;
    }
    (row, col)
}

fn composer_height(state: &TuiState, total_width: u16, total_height: u16) -> u16 {
    let inner_w = composer_inner_width(total_width);
    let line_count = composer_wrapped_lines(&state.composer.text, inner_w).len();
    let attachment_rows = usize::from(state.has_attachments());
    let inner = (line_count.clamp(1, 6) + attachment_rows) as u16;
    let max_allowed = total_height.saturating_sub(4).max(3);
    (inner + 2).min(max_allowed)
}

fn styled_block(
    title: String,
    border_color: ratatui::style::Color,
    bg: ratatui::style::Color,
    g: Glyphs,
) -> Block<'static> {
    Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(theme::text_primary())
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_set(g.border)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(bg).fg(theme::text_primary()))
}

fn draw_header(frame: &mut Frame, area: Rect, state: &TuiState, g: Glyphs) {
    let ws_name = state
        .workspace
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| state.workspace.display().to_string());

    let mode_color = match state.config.agent_mode {
        AgentMode::Agent => theme::accent(),
        AgentMode::Plan => theme::info(),
        AgentMode::Goal => theme::warn(),
    };
    let perm_color = match state.config.permission_mode {
        PermissionMode::Ask => theme::text_secondary(),
        PermissionMode::AcceptEdits => theme::warn(),
        PermissionMode::Auto => theme::accent(),
    };

    let loc = state.locale;
    let brand = format!(" QUENCH {} ", env!("CARGO_PKG_VERSION"));
    let mode_badge = format!(" {} ", loc.agent_mode(state.config.agent_mode));
    let perm_badge = format!(" {} ", loc.permission_mode(state.config.permission_mode));
    let think_badge = (state.config.effective_thinking_level() != quench_core::ThinkingLevel::Off)
        .then(|| {
            format!(
                " {}:{} ",
                loc.pick("think", "思考", "思考"),
                loc.thinking_level(state.config.effective_thinking_level())
            )
        });

    let update_badge = state.available_update_tag.as_ref().map(|tag| {
        let arrow = if g.ascii { "^" } else { "↑" };
        format!(" {arrow} {tag} ")
    });
    let right_fixed_w = update_badge
        .as_ref()
        .map_or(0, |b| markdown::display_width(b) + 1)
        + markdown::display_width(&mode_badge)
        + 1
        + markdown::display_width(&perm_badge)
        + think_badge
            .as_ref()
            .map_or(0, |t| 1 + markdown::display_width(t))
        + 1;
    let left_budget = (area.width as usize).saturating_sub(right_fixed_w + 2);

    let mut left_spans = vec![Span::styled(
        brand.clone(),
        Style::default()
            .fg(theme::bg_deep())
            .bg(theme::accent())
            .add_modifier(Modifier::BOLD),
    )];
    let mut used = markdown::display_width(&brand);

    let ws_part = format!(" {}", g.clip(&ws_name, 22));
    if used + markdown::display_width(&ws_part) <= left_budget {
        used += markdown::display_width(&ws_part);
        left_spans.push(Span::styled(
            ws_part,
            Style::default()
                .fg(theme::text_primary())
                .add_modifier(Modifier::BOLD),
        ));
    }

    let model_room = left_budget.saturating_sub(used + markdown::display_width(g.sep) + 1);
    if model_room >= 6 {
        let model_txt = g.clip(&state.config.model, model_room.min(32));
        used += markdown::display_width(g.sep) + markdown::display_width(&model_txt);
        left_spans.push(Span::styled(
            g.sep,
            Style::default().fg(theme::text_muted()),
        ));
        left_spans.push(Span::styled(
            model_txt,
            Style::default().fg(theme::border_focus()),
        ));
    }

    let title_room = left_budget.saturating_sub(used + markdown::display_width(g.sep) + 1);
    if title_room >= 8
        && state.session_title != "New session"
        && state.session_title != loc.new_session_title()
    {
        let title_txt = g.clip(&state.session_title, title_room.min(26));
        used += markdown::display_width(g.sep) + markdown::display_width(&title_txt);
        left_spans.push(Span::styled(
            g.sep,
            Style::default().fg(theme::text_muted()),
        ));
        left_spans.push(Span::styled(
            title_txt,
            Style::default().fg(theme::text_secondary()),
        ));
    }

    let pad = (area.width as usize).saturating_sub(used + right_fixed_w);
    if pad > 0 {
        left_spans.push(Span::raw(" ".repeat(pad)));
    }

    if let Some(badge) = update_badge {
        left_spans.push(Span::styled(
            badge,
            Style::default()
                .fg(theme::bg_deep())
                .bg(theme::warn())
                .add_modifier(Modifier::BOLD),
        ));
        left_spans.push(Span::raw(" "));
    }
    left_spans.push(Span::styled(
        mode_badge,
        Style::default()
            .fg(mode_color)
            .bg(theme::bg_surface())
            .add_modifier(Modifier::BOLD),
    ));
    left_spans.push(Span::raw(" "));
    left_spans.push(Span::styled(
        perm_badge,
        Style::default()
            .fg(perm_color)
            .bg(theme::bg_surface())
            .add_modifier(Modifier::BOLD),
    ));
    if let Some(t) = think_badge {
        left_spans.push(Span::raw(" "));
        left_spans.push(Span::styled(
            t,
            Style::default().fg(theme::info()).bg(theme::bg_surface()),
        ));
    }
    left_spans.push(Span::styled(" ", Style::default().bg(theme::bg_chrome())));

    let bar = pad_spans_to_width(left_spans, area.width as usize, theme::bg_chrome());
    frame.render_widget(
        Paragraph::new(bar).style(Style::default().bg(theme::bg_chrome())),
        area,
    );
}

fn prettify_chat_refs(text: &str, locale: super::i18n::TuiLocale) -> String {
    if !text.contains("@\"") {
        return text.to_string();
    }
    let tag = locale.pick("Ref", "引用", "引用");
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find("@\"") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 2..];
        let Some(end) = after.find('"') else {
            out.push_str(&rest[pos..]);
            rest = "";
            break;
        };
        let inner = &after[..end];
        if let Some(payload) = inner
            .strip_prefix("chat:")
            .or_else(|| inner.strip_prefix("会话:"))
            .or_else(|| inner.strip_prefix("会话："))
        {
            let payload = payload.trim();
            let title = if let Some(open) = payload.rfind(" [")
                && payload.ends_with(']')
            {
                payload[..open].trim()
            } else {
                payload
            };
            out.push_str(&format!("[{tag}: {title}]"));
        } else {
            out.push_str(&rest[pos..pos + 2 + end + 1]);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn draw_transcript(frame: &mut Frame, area: Rect, state: &mut TuiState, g: Glyphs) {
    // Reserve right gap + 1-col proportional scrollbar rail so text never slams into the edge
    // or shifts horizontally once the transcript grows past one viewport.
    let content_width = area.width.saturating_sub(4).max(10) as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();

    if state.transcript.is_empty() {
        lines.extend(welcome_lines(state, content_width, g));
    } else {
        for entry in &state.transcript {
            match entry {
                TranscriptEntry::User { text } => {
                    let display_text = prettify_chat_refs(text, state.locale);
                    lines.push(Line::default());
                    for (idx, part) in display_text.split('\n').enumerate() {
                        let prefix = if idx == 0 {
                            format!("{}{}", g.user_bar, g.prompt)
                        } else {
                            format!("{}  ", g.user_bar_cont)
                        };
                        let p_style = Style::default()
                            .fg(theme::accent())
                            .bg(theme::bg_surface())
                            .add_modifier(Modifier::BOLD);
                        let t_style = Style::default()
                            .fg(theme::text_primary())
                            .bg(theme::bg_surface());
                        let cont = format!("{}  ", g.user_bar_cont);
                        let spans = vec![
                            Span::styled(prefix, p_style),
                            Span::styled(part.to_string(), t_style),
                        ];
                        lines.extend(markdown::wrap_plain_spans(
                            spans,
                            content_width,
                            &cont,
                            t_style,
                        ));
                    }
                    lines.push(Line::default());
                }
                TranscriptEntry::Reasoning { text, streaming } => {
                    if !state.show_thinking && !state.expand_reasoning {
                        continue;
                    }
                    let glyph = if *streaming {
                        state.spinner_glyph()
                    } else {
                        g.thought
                    };
                    let r_mod = if g.ascii {
                        Modifier::empty()
                    } else {
                        Modifier::ITALIC
                    };
                    let show_expanded = state.expand_reasoning
                        || (*streaming && state.dialogue_display.follow_live_items);
                    if !show_expanded {
                        let chars = text.chars().count();
                        let preview = (*streaming)
                            .then(|| {
                                text.lines()
                                    .rev()
                                    .map(str::trim)
                                    .find(|l| !l.is_empty())
                                    .map(|l| g.clip(l, content_width.saturating_sub(34)))
                            })
                            .flatten();
                        let mut label = if *streaming {
                            format!(
                                " {glyph} {}{} ({chars} {}{}Ctrl+T)",
                                state.locale.thinking_hdr(),
                                g.ellipsis,
                                state.locale.chars_label(),
                                g.sep
                            )
                        } else {
                            format!(
                                " {} {} ({chars} {}{}Ctrl+T)",
                                g.thought,
                                state.locale.thought_hdr(),
                                state.locale.chars_label(),
                                g.sep
                            )
                        };
                        if let Some(prev) = preview
                            && content_width > 42
                        {
                            label.push_str(&format!("{}{prev}", g.sep));
                        }
                        lines.push(Line::from(Span::styled(
                            label,
                            Style::default().fg(theme::text_muted()).add_modifier(r_mod),
                        )));
                        continue;
                    }
                    let hdr = if *streaming {
                        format!(" {glyph} {}", state.locale.thinking_hdr())
                    } else {
                        format!(" {} {}", g.thought, state.locale.thought_hdr())
                    };
                    lines.push(Line::from(Span::styled(
                        hdr,
                        Style::default()
                            .fg(theme::text_muted())
                            .add_modifier(Modifier::BOLD),
                    )));
                    let r_style = Style::default()
                        .fg(theme::text_secondary())
                        .add_modifier(r_mod);
                    let r_prefix = format!(" {} ", g.vbar);
                    for raw in text.split('\n') {
                        let spans = vec![
                            Span::styled(r_prefix.clone(), Style::default().fg(theme::border())),
                            Span::styled(raw.trim_end_matches('\r').to_string(), r_style),
                        ];
                        lines.extend(markdown::wrap_plain_spans(
                            spans,
                            content_width,
                            &r_prefix,
                            r_style,
                        ));
                    }
                    lines.push(Line::default());
                }
                TranscriptEntry::Assistant { text, streaming } => {
                    let mut rendered = markdown::render_markdown_with_glyphs(
                        text,
                        content_width.saturating_sub(1),
                        g,
                    );
                    for line in &mut rendered {
                        if !line.spans.is_empty() {
                            line.spans.insert(0, Span::raw(" "));
                        }
                    }
                    if *streaming && let Some(last) = rendered.last_mut() {
                        last.spans.push(Span::styled(
                            format!(" {}", g.stream_cursor),
                            Style::default().fg(theme::accent()),
                        ));
                    }
                    lines.extend(rendered);
                    if !*streaming {
                        lines.push(Line::default());
                    }
                }
                TranscriptEntry::ToolCall {
                    name,
                    args_summary,
                    output,
                    status,
                    elapsed_ms,
                    ..
                } => {
                    let (icon, color) = match status {
                        ToolCardStatus::Running => (state.spinner_glyph(), theme::info()),
                        ToolCardStatus::AwaitingApproval => ("?", theme::warn()),
                        ToolCardStatus::Succeeded => (g.check, theme::ok()),
                        ToolCardStatus::Failed => (g.cross, theme::err()),
                    };
                    let dur = if state.dialogue_display.tool_durations {
                        elapsed_ms
                            .map(|ms| {
                                if ms >= 1000 {
                                    format!(" {:.1}s", ms as f64 / 1000.0)
                                } else {
                                    format!(" {ms}ms")
                                }
                            })
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    let args_budget = content_width
                        .saturating_sub(name.len() + dur.len() + 6)
                        .max(8);
                    let clipped_args = g.clip(args_summary, args_budget);
                    let header_spans = if state.transcript_command_first && !clipped_args.is_empty()
                    {
                        vec![
                            Span::styled(
                                format!(" {icon} "),
                                Style::default().fg(color).bg(theme::bg_surface()),
                            ),
                            Span::styled(
                                clipped_args,
                                Style::default()
                                    .fg(theme::text_primary())
                                    .bg(theme::bg_surface())
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!(" ({name})"),
                                Style::default()
                                    .fg(theme::text_muted())
                                    .bg(theme::bg_surface()),
                            ),
                            Span::styled(
                                format!("{dur} "),
                                Style::default()
                                    .fg(theme::text_muted())
                                    .bg(theme::bg_surface()),
                            ),
                        ]
                    } else {
                        vec![
                            Span::styled(
                                format!(" {icon} "),
                                Style::default().fg(color).bg(theme::bg_surface()),
                            ),
                            Span::styled(
                                name.clone(),
                                Style::default()
                                    .fg(theme::text_primary())
                                    .bg(theme::bg_surface())
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!(" {clipped_args}"),
                                Style::default()
                                    .fg(theme::text_secondary())
                                    .bg(theme::bg_surface()),
                            ),
                            Span::styled(
                                format!("{dur} "),
                                Style::default()
                                    .fg(theme::text_muted())
                                    .bg(theme::bg_surface()),
                            ),
                        ]
                    };
                    lines.push(pad_spans_to_width(
                        header_spans,
                        content_width.saturating_add(1),
                        theme::bg_surface(),
                    ));
                    if !output.trim().is_empty() {
                        let expand_this = state.expand_tool_output
                            || (*status == ToolCardStatus::Running
                                && state.dialogue_display.expand_running);
                        if expand_this {
                            let line_prefix = format!("   {} ", g.vbar);
                            for raw in output.lines().take(24) {
                                lines.push(Line::from(vec![
                                    Span::styled(
                                        line_prefix.clone(),
                                        Style::default().fg(theme::border()),
                                    ),
                                    Span::styled(
                                        g.clip(raw, content_width.saturating_sub(6)),
                                        Style::default().fg(theme::text_secondary()),
                                    ),
                                ]));
                            }
                            if output.lines().count() > 24 {
                                lines.push(Line::from(Span::styled(
                                    format!(
                                        "{line_prefix}{} {}",
                                        g.ellipsis,
                                        state.locale.more_lines(output.lines().count() - 24)
                                    ),
                                    Style::default().fg(theme::text_muted()),
                                )));
                            }
                        } else {
                            let one_line = output.split_whitespace().collect::<Vec<_>>().join(" ");
                            let preview = g.clip(&one_line, content_width.saturating_sub(8));
                            lines.push(Line::from(vec![
                                Span::styled(
                                    g.tree_end.to_string(),
                                    Style::default().fg(theme::border()),
                                ),
                                Span::styled(preview, Style::default().fg(theme::text_muted())),
                            ]));
                        }
                    }
                }
                TranscriptEntry::DiffNotice {
                    tool_name,
                    path,
                    additions,
                    deletions,
                    approved,
                    reason,
                } => {
                    let (badge, color) = if *approved {
                        (
                            format!("{} {}", g.check, state.locale.applied()),
                            theme::ok(),
                        )
                    } else {
                        (
                            format!("{} {}", g.cross, state.locale.rejected()),
                            theme::err(),
                        )
                    };
                    let mut spans = vec![
                        Span::styled(format!(" {badge} "), Style::default().fg(color)),
                        Span::styled(
                            format!("{tool_name} "),
                            Style::default().fg(theme::text_secondary()),
                        ),
                        Span::styled(
                            path.clone(),
                            Style::default()
                                .fg(theme::text_primary())
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!(" +{additions}"), Style::default().fg(theme::ok())),
                        Span::styled(format!(" -{deletions}"), Style::default().fg(theme::err())),
                    ];
                    if let Some(r) = reason
                        && !r.trim().is_empty()
                    {
                        spans.push(Span::styled(
                            format!(" ({r})"),
                            Style::default().fg(theme::text_muted()),
                        ));
                    }
                    lines.push(Line::from(spans));
                }
                TranscriptEntry::System { text } => {
                    lines.push(Line::from(Span::styled(
                        format!(" - {text}"),
                        Style::default().fg(theme::text_muted()),
                    )));
                }
                TranscriptEntry::Error { text } => {
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!(" {} {}: ", g.cross, state.locale.error_prefix()),
                            Style::default()
                                .fg(theme::err())
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(text.clone(), Style::default().fg(theme::err())),
                    ]));
                }
            }
        }
    }

    if let Some(retry) = &state.retry_notice {
        lines.push(Line::from(Span::styled(
            format!(" {} {retry}", g.retry),
            Style::default().fg(theme::warn()),
        )));
    }

    let viewport_h = area.height as usize;
    let total = lines.len();
    state.last_rendered_lines = total;
    state.last_viewport_height = viewport_h;
    let max_scroll = total.saturating_sub(viewport_h);
    if state.scroll_from_bottom > max_scroll {
        state.scroll_from_bottom = max_scroll;
    }
    let start = max_scroll.saturating_sub(state.scroll_from_bottom);
    let end = (start + viewport_h).min(total);
    let visible = lines[start..end].to_vec();

    // Collect URL hit-test regions strictly for the currently visible viewport rows so
    // right-clicking a bare URL or Markdown link opens the browser/copy menu accurately.
    state.visible_url_hits.clear();
    let mut md_link_map: Vec<(String, String)> = Vec::new();
    for entry in state.transcript.iter().rev().take(60) {
        let raw = match entry {
            TranscriptEntry::Assistant { text, .. } | TranscriptEntry::User { text } => {
                text.as_str()
            }
            _ => continue,
        };
        if raw.contains("](") {
            for pair in markdown::extract_markdown_links(raw) {
                if !md_link_map.iter().any(|(l, _)| l == &pair.0) {
                    md_link_map.push(pair);
                }
            }
        }
    }
    for (row_off, line) in visible.iter().enumerate() {
        let screen_row = area.y + row_off as u16;
        let mut plain = String::new();
        let mut col_cursor = 0usize;
        for span in &line.spans {
            let text = span.content.as_ref();
            let span_w = markdown::display_width(text);
            if span.style.add_modifier.contains(Modifier::UNDERLINED)
                && let Some((_, url)) = md_link_map.iter().find(|(label, _)| label == text.trim())
            {
                state.visible_url_hits.push(super::state::UrlHit {
                    row: screen_row,
                    x_start: area.x + col_cursor as u16,
                    x_end: area.x + (col_cursor + span_w) as u16,
                    url: url.clone(),
                });
            }
            plain.push_str(text);
            col_cursor += span_w;
        }
        for (c_start, c_end, url) in markdown::find_urls_in_line(&plain) {
            state.visible_url_hits.push(super::state::UrlHit {
                row: screen_row,
                x_start: area.x + c_start as u16,
                x_end: area.x + c_end as u16,
                url,
            });
        }
    }

    let paragraph = Paragraph::new(visible).style(Style::default().bg(theme::bg_canvas()));
    frame.render_widget(paragraph, area);

    // Proportional right-edge scrollbar when transcript exceeds one viewport.
    if total > viewport_h {
        draw_scrollbar(frame, area, total, viewport_h, start, theme::bg_canvas(), g);
    }

    // Subtle scroll indicator when scrolled above bottom (inset left of scrollbar).
    if state.scroll_from_bottom > 0 && area.width > 20 {
        let label = state
            .locale
            .scroll_badge(g.scroll_up, state.scroll_from_bottom);
        let badge_w = (markdown::display_width(&label) as u16).min(area.width.saturating_sub(2));
        let badge_x = area.x + area.width.saturating_sub(badge_w + 2);
        let badge_area = Rect {
            x: badge_x,
            y: area.y,
            width: badge_w,
            height: 1,
        };
        // Avoid bisecting a wide CJK character directly left of the badge on `conhost.exe`.
        if badge_x > area.x
            && let Some(prev) = frame.buffer_mut().cell_mut((badge_x - 1, area.y))
            && markdown::display_width(prev.symbol()) >= 2
        {
            prev.set_symbol(" ");
            prev.set_style(
                Style::default()
                    .fg(theme::text_primary())
                    .bg(theme::bg_canvas()),
            );
        }
        clear_surface(frame, badge_area, theme::bg_active());
        frame.render_widget(
            Paragraph::new(label).style(
                Style::default()
                    .fg(theme::text_primary())
                    .bg(theme::bg_active()),
            ),
            badge_area,
        );
    }
}

/// Compact Codewhale-inspired Workbar strip displayed directly above the composer when
/// todos, subagent runs, or retry notices are active.
fn draw_workbar(frame: &mut Frame, area: Rect, state: &TuiState, g: Glyphs) {
    let bg = theme::bg_surface();
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;

    if let Some(retry) = &state.retry_notice {
        let txt = format!(
            " {} {} ",
            g.retry,
            g.clip(retry, area.width.saturating_sub(4) as usize)
        );
        used += markdown::display_width(&txt);
        spans.push(Span::styled(txt, Style::default().fg(theme::warn()).bg(bg)));
    } else {
        spans.push(Span::styled(" ", Style::default().bg(bg)));
        used += 1;
    }

    let (done, total) = state.todo_counts();
    if total > 0 {
        let active_title = state
            .todos
            .iter()
            .find(|t| t.status == TodoStatus::InProgress)
            .map(|t| t.content.as_str());
        let label = format!("{} {done}/{total}", state.locale.status_todos());
        let mark = if done == total {
            g.check
        } else {
            g.in_progress
        };
        let mark_color = if done == total {
            theme::ok()
        } else {
            theme::info()
        };
        let lead = format!("{mark} {label}");
        used += markdown::display_width(&lead);
        spans.push(Span::styled(lead, Style::default().fg(mark_color).bg(bg)));
        if let Some(title) = active_title {
            let room = (area.width as usize).saturating_sub(used + 26);
            if room >= 8 {
                let txt = format!("{}{}", g.sep, g.clip(title, room));
                used += markdown::display_width(&txt);
                spans.push(Span::styled(
                    txt,
                    Style::default().fg(theme::text_secondary()).bg(bg),
                ));
            }
        }
    }

    if !state.work_runs.is_empty() {
        let prefix = if total > 0 { g.sep } else { "" };
        let txt = format!(
            "{prefix}{}",
            state.locale.workbar_agents(state.work_runs.len())
        );
        if used + markdown::display_width(&txt) < area.width.saturating_sub(2) as usize {
            used += markdown::display_width(&txt);
            spans.push(Span::styled(
                txt,
                Style::default().fg(theme::accent()).bg(bg),
            ));
        }
    }

    let hint = state.locale.workbar_toggle_hint();
    let hint_w = markdown::display_width(hint);
    if used + hint_w + 2 <= area.width as usize {
        let gap = (area.width as usize).saturating_sub(used + hint_w);
        if gap > 0 {
            spans.push(Span::styled(" ".repeat(gap), Style::default().bg(bg)));
        }
        spans.push(Span::styled(
            hint.to_string(),
            Style::default().fg(theme::text_muted()).bg(bg),
        ));
    }

    let line = pad_spans_to_width(spans, area.width as usize, bg);
    frame.render_widget(Paragraph::new(line).style(Style::default().bg(bg)), area);
}

fn welcome_lines(state: &TuiState, width: usize, g: Glyphs) -> Vec<Line<'static>> {
    let loc = state.locale;
    let mut lines = Vec::new();
    lines.push(Line::default());
    lines.push(Line::from(vec![
        Span::styled(
            format!("  {}", g.h1_prefix),
            Style::default()
                .fg(theme::accent())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("Quench {}", env!("CARGO_PKG_VERSION")),
            Style::default()
                .fg(theme::text_primary())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            loc.coding_agent_subtitle(),
            Style::default().fg(theme::text_secondary()),
        ),
    ]));
    lines.push(Line::default());
    lines.push(Line::from(vec![
        Span::styled(
            format!("    {}", loc.label_workspace()),
            Style::default().fg(theme::text_muted()),
        ),
        Span::styled(
            g.clip(
                &state.workspace.display().to_string(),
                width.saturating_sub(16),
            ),
            Style::default().fg(theme::text_primary()),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled(
            format!("    {}", loc.label_model()),
            Style::default().fg(theme::text_muted()),
        ),
        Span::styled(
            g.clip(&state.config.model, width.saturating_sub(16)),
            Style::default().fg(theme::border_focus()),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled(
            format!("    {}", loc.label_session()),
            Style::default().fg(theme::text_muted()),
        ),
        Span::styled(
            state.session_id.as_str().to_string(),
            Style::default().fg(theme::text_secondary()),
        ),
    ]));
    if state.config.api_key.trim().is_empty() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            format!("    {} {}", g.warn, loc.no_api_key_hint()),
            Style::default().fg(theme::warn()),
        )));
    }
    lines.push(Line::default());
    let tips_text = loc.welcome_tips(g.sep);
    let tips_style = Style::default().fg(theme::text_muted());
    lines.extend(markdown::wrap_plain_spans(
        vec![Span::styled(tips_text, tips_style)],
        width,
        "          ",
        tips_style,
    ));
    lines.push(Line::default());
    lines
}

fn draw_side_panel(frame: &mut Frame, area: Rect, state: &TuiState, g: Glyphs) {
    let loc = state.locale;
    let title = match state.side_panel {
        SidePanel::Todos => {
            let (done, total) = state.todo_counts();
            loc.checklist_title(done, total)
        }
        SidePanel::Agents => loc.subagents_title(state.work_runs.len()),
        SidePanel::None => return,
    };

    let block = styled_block(title, theme::border(), theme::bg_surface(), g);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line<'static>> = Vec::new();
    match state.side_panel {
        SidePanel::Todos => {
            if state.todos.is_empty() {
                lines.push(Line::from(Span::styled(
                    loc.no_todos(),
                    Style::default().fg(theme::text_muted()),
                )));
            } else {
                for item in &state.todos {
                    let (glyph, color) = match item.status {
                        TodoStatus::Completed => (g.check, theme::ok()),
                        TodoStatus::InProgress => (g.in_progress, theme::info()),
                        TodoStatus::Pending => (g.pending, theme::text_muted()),
                        TodoStatus::Blocked => (g.warn, theme::warn()),
                        TodoStatus::Cancelled => ("x", theme::text_muted()),
                    };
                    lines.push(Line::from(vec![
                        Span::styled(format!("{glyph} "), Style::default().fg(color)),
                        Span::styled(
                            item.content.clone(),
                            Style::default().fg(if item.status == TodoStatus::Completed {
                                theme::text_muted()
                            } else {
                                theme::text_primary()
                            }),
                        ),
                    ]));
                }
            }
        }
        SidePanel::Agents => {
            if state.work_runs.is_empty() {
                lines.push(Line::from(Span::styled(
                    loc.no_subagents(),
                    Style::default().fg(theme::text_muted()),
                )));
            } else {
                let mut runs: Vec<_> = state.work_runs.values().collect();
                runs.sort_by_key(|r| r.details.queued_at_ms.unwrap_or(0));
                for run in runs.into_iter().rev() {
                    let color = match run.phase {
                        WorkPhase::Running | WorkPhase::Queued => theme::info(),
                        WorkPhase::Blocked => theme::warn(),
                        WorkPhase::Returned => theme::ok(),
                        WorkPhase::Failed | WorkPhase::Cancelled => theme::err(),
                        _ => theme::text_muted(),
                    };
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("- {} ", loc.work_phase(run.phase)),
                            Style::default().fg(color),
                        ),
                        Span::styled(
                            g.clip(&run.title, inner.width.saturating_sub(12) as usize),
                            Style::default().fg(theme::text_primary()),
                        ),
                    ]));
                    lines.push(Line::from(Span::styled(
                        loc.steps_tools(run.details.steps, run.details.tool_calls),
                        Style::default().fg(theme::text_muted()),
                    )));
                }
            }
        }
        SidePanel::None => {}
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn draw_composer(
    frame: &mut Frame,
    area: Rect,
    state: &mut TuiState,
    g: Glyphs,
) -> Option<(u16, u16)> {
    let border_color = if state.approval.is_some() {
        theme::warn()
    } else if state.is_busy() {
        theme::accent()
    } else if state.config.agent_mode == AgentMode::Plan {
        theme::info()
    } else if state.config.permission_mode == PermissionMode::Auto {
        theme::accent()
    } else {
        theme::border_focus()
    };

    let title = if state.is_busy() {
        state.locale.composer_busy_title().to_string()
    } else if !state.enter_to_send {
        state.locale.composer_ctrl_send_title(g.sep)
    } else {
        state.locale.composer_idle_title(g.sep)
    };

    let block = styled_block(title, border_color, theme::bg_deep(), g);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 4 || inner.height == 0 {
        return None;
    }

    // Reserve the top row inside the composer for attached image/file chips when present,
    // keeping `state.last_composer_area` strictly bound to the editable text lines.
    let inner = if state.has_attachments() && inner.height >= 2 {
        let strip = Rect::new(inner.x, inner.y, inner.width, 1);
        draw_attachment_strip(frame, strip, state, g);
        Rect::new(inner.x, inner.y + 1, inner.width, inner.height - 1)
    } else {
        inner
    };

    // Reserve 1 space padding left & right so text & IME cursor never touch borders.
    let inner_w = composer_inner_width(area.width);
    let (cursor_line, cursor_col) =
        composer_cursor_visual(&state.composer.text, state.composer.cursor, inner_w);
    let max_lines = inner.height as usize;
    let ranges = composer_wrapped_ranges(&state.composer.text, inner_w);
    let start_line = if cursor_line >= max_lines {
        cursor_line + 1 - max_lines
    } else {
        0
    };
    state.last_composer_area = Some(inner);
    state.last_composer_start_line = start_line;

    let prompt_w = markdown::display_width(g.prompt);
    let sel = state.composer.selection_range();
    let display_lines: Vec<Line<'static>> = if state.composer.text.is_empty() {
        // Leave 1 blank cell right under the hardware cursor so it never overlaps/garbles
        // the first character of the localized placeholder text.
        let ph = g.clip(
            state.locale.composer_placeholder(),
            inner_w.saturating_sub(1),
        );
        vec![Line::from(vec![
            Span::raw(" "),
            Span::styled(
                g.prompt,
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(ph, Style::default().fg(theme::text_muted())),
        ])]
    } else {
        ranges
            .iter()
            .enumerate()
            .skip(start_line)
            .take(max_lines)
            .map(|(i, &(r_start, r_end))| {
                let prefix = if i == 0 {
                    g.prompt.to_string()
                } else {
                    " ".repeat(prompt_w)
                };
                let mut spans = vec![
                    Span::raw(" "),
                    Span::styled(
                        prefix,
                        Style::default()
                            .fg(theme::accent())
                            .add_modifier(Modifier::BOLD),
                    ),
                ];
                let slice = &state.composer.text[r_start..r_end];
                if let Some((s_start, s_end)) = sel {
                    let lo = s_start.max(r_start).min(r_end);
                    let hi = s_end.max(r_start).min(r_end);
                    if lo < hi {
                        if r_start < lo {
                            spans.push(Span::styled(
                                state.composer.text[r_start..lo].to_string(),
                                Style::default().fg(theme::text_primary()),
                            ));
                        }
                        spans.push(Span::styled(
                            state.composer.text[lo..hi].to_string(),
                            Style::default()
                                .fg(theme::bg_deep())
                                .bg(theme::border_focus())
                                .add_modifier(Modifier::BOLD),
                        ));
                        if hi < r_end {
                            spans.push(Span::styled(
                                state.composer.text[hi..r_end].to_string(),
                                Style::default().fg(theme::text_primary()),
                            ));
                        }
                    } else {
                        spans.push(Span::styled(
                            slice.to_string(),
                            Style::default().fg(theme::text_primary()),
                        ));
                    }
                } else {
                    spans.push(Span::styled(
                        slice.to_string(),
                        Style::default().fg(theme::text_primary()),
                    ));
                }
                Line::from(spans)
            })
            .collect()
    };

    clear_surface(frame, inner, theme::bg_deep());
    frame.render_widget(Paragraph::new(display_lines), inner);

    if state.modal.is_none() && state.approval.is_none() && state.context_menu.is_none() {
        let visible_row = cursor_line.saturating_sub(start_line) as u16;
        let cx = inner.x
            + (1 + prompt_w + cursor_col).min(inner.width.saturating_sub(1) as usize) as u16;
        let cy = inner.y + visible_row.min(inner.height.saturating_sub(1));
        Some((cx, cy))
    } else {
        None
    }
}

fn draw_attachment_strip(frame: &mut Frame, area: Rect, state: &TuiState, g: Glyphs) {
    clear_surface(frame, area, theme::bg_deep());
    let loc = state.locale;
    let hint = loc.attachment_strip_clear_hint();
    let hint_w = markdown::display_width(hint) + 2;
    let mut used = 1usize;
    let max_w = (area.width as usize).saturating_sub(hint_w.max(1));

    let mut spans = vec![Span::raw(" ")];
    for (idx, img) in state.pending_images.iter().enumerate() {
        let chip = format!(
            "[{} {} {} {}]",
            loc.attachment_image_word(),
            idx + 1,
            g.sep,
            super::attachments::image_size_label(img.byte_len)
        );
        let cw = markdown::display_width(&chip) + 1;
        if used + cw > max_w {
            let rem = state.pending_images.len() - idx + state.pending_files.len();
            if rem > 0 && used + 5 <= max_w {
                spans.push(Span::styled(
                    format!("+{rem} "),
                    Style::default().fg(theme::text_muted()),
                ));
            }
            break;
        }
        used += cw;
        spans.push(Span::styled(
            chip,
            Style::default()
                .fg(theme::accent())
                .bg(theme::bg_surface())
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::raw(" "));
    }
    for (idx, path) in state.pending_files.iter().enumerate() {
        let short = std::path::Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(path.as_str());
        let short = g.clip(short, 20);
        let chip = format!("[{}: {}]", loc.attachment_file_word(), short);
        let cw = markdown::display_width(&chip) + 1;
        if used + cw > max_w {
            let rem = state.pending_files.len() - idx;
            if rem > 0 && used + 5 <= max_w {
                spans.push(Span::styled(
                    format!("+{rem} "),
                    Style::default().fg(theme::text_muted()),
                ));
            }
            break;
        }
        used += cw;
        spans.push(Span::styled(
            chip,
            Style::default().fg(theme::info()).bg(theme::bg_surface()),
        ));
        spans.push(Span::raw(" "));
    }
    if (area.width as usize) > used + hint_w {
        let pad = (area.width as usize).saturating_sub(used + hint_w);
        if pad > 0 {
            spans.push(Span::raw(" ".repeat(pad)));
        }
        spans.push(Span::styled(
            hint.to_string(),
            Style::default().fg(theme::text_muted()),
        ));
        spans.push(Span::raw(" "));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_context_menu(
    frame: &mut Frame,
    full: Rect,
    menu: &ContextMenuState,
    state: &mut TuiState,
    g: Glyphs,
) {
    let loc = state.locale;
    let labels: Vec<(&str, &str, bool)> = menu
        .items
        .iter()
        .map(|(action, enabled)| match action {
            ContextAction::OpenUrl(_) => (loc.ctx_open_url(), "", *enabled),
            ContextAction::CopyUrl(_) => (loc.ctx_copy_url(), "", *enabled),
            ContextAction::Copy => (loc.ctx_copy(), "Ctrl+C", *enabled),
            ContextAction::CopyMarkdown => (loc.ctx_copy_markdown(), "", *enabled),
            ContextAction::Cut => (loc.ctx_cut(), "Ctrl+X", *enabled),
            ContextAction::Paste => (loc.ctx_paste(), "Ctrl+V", *enabled),
            ContextAction::SelectAll => (loc.ctx_select_all(), "Ctrl+A", *enabled),
            ContextAction::CopyLastReply => (loc.ctx_copy_last_reply(), "", *enabled),
            ContextAction::CopyLastReplyMarkdown => (loc.ctx_copy_last_reply_md(), "", *enabled),
        })
        .collect();
    if labels.is_empty() {
        state.last_context_menu_area = None;
        return;
    }

    let max_label_w = labels
        .iter()
        .map(|(l, s, _)| {
            markdown::display_width(l)
                + if s.is_empty() {
                    0
                } else {
                    2 + markdown::display_width(s)
                }
        })
        .max()
        .unwrap_or(10);
    let w = (max_label_w + 4).clamp(16, full.width.saturating_sub(2) as usize) as u16;
    let h = (labels.len() + 2).min(full.height.saturating_sub(2) as usize) as u16;
    let max_x = full.x + full.width.saturating_sub(w);
    let max_y = full.y + full.height.saturating_sub(h);
    let rect = Rect {
        x: menu.col.clamp(full.x, max_x),
        y: menu.row.clamp(full.y, max_y),
        width: w,
        height: h,
    };
    state.last_context_menu_area = Some(rect);
    clear_surface(frame, rect, theme::bg_surface());

    let block = styled_block(String::new(), theme::border_focus(), theme::bg_surface(), g);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let inner_w = inner.width as usize;
    let lines: Vec<Line<'static>> = labels
        .iter()
        .enumerate()
        .map(|(idx, &(label, shortcut, enabled))| {
            let active = idx == menu.selected && enabled;
            let bg = if active {
                theme::bg_active()
            } else {
                theme::bg_surface()
            };
            let fg = if !enabled {
                theme::text_muted()
            } else if active {
                theme::text_primary()
            } else {
                theme::text_secondary()
            };
            let lw = markdown::display_width(label);
            let sw = markdown::display_width(shortcut);
            let pad = inner_w.saturating_sub(lw + sw + 2);
            Line::from(vec![
                Span::styled(
                    format!(" {label}"),
                    Style::default().fg(fg).bg(bg).add_modifier(if active {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ),
                Span::styled(" ".repeat(pad), Style::default().bg(bg)),
                Span::styled(
                    format!("{shortcut} "),
                    Style::default().fg(theme::text_muted()).bg(bg),
                ),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

fn format_busy_elapsed(elapsed: std::time::Duration) -> String {
    let secs = elapsed.as_secs();
    if secs >= 60 {
        format!(" {:02}:{:02}", secs / 60, secs % 60)
    } else {
        format!(" {secs}s")
    }
}

fn draw_status_bar(frame: &mut Frame, area: Rect, state: &TuiState, g: Glyphs) {
    let mut left_spans = Vec::new();
    let mut left_w = 0usize;
    let bar_bg = theme::bg_chrome();

    if let Some(flash) = state.active_flash() {
        let txt = format!(" {} ", g.clip(flash, area.width.saturating_sub(2) as usize));
        left_w += markdown::display_width(&txt);
        left_spans.push(Span::styled(
            txt,
            Style::default().fg(theme::warn()).bg(bar_bg),
        ));
    } else if state.is_busy() {
        let label = state.locale.agent_state(state.agent_state);
        let elapsed = state
            .turn_started_at
            .map(|t| format_busy_elapsed(t.elapsed()))
            .unwrap_or_default();
        let txt = format!(" {} {label}{elapsed} ", state.spinner_glyph());
        left_w += markdown::display_width(&txt);
        left_spans.push(Span::styled(
            txt,
            Style::default()
                .fg(theme::accent())
                .bg(bar_bg)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        let txt = format!(" {} {} ", g.dot_ready, state.locale.status_ready());
        left_w += markdown::display_width(&txt);
        left_spans.push(Span::styled(
            txt,
            Style::default().fg(theme::ok()).bg(bar_bg),
        ));
    }

    if state.show_context_usage {
        let raw_ratio = state.context_ratio();
        let display_ratio = if state.context_usage_remaining {
            (1.0 - raw_ratio).clamp(0.0, 1.0)
        } else {
            raw_ratio.clamp(0.0, 1.0)
        };
        let used = state.context_tokens_used();
        let window = state.config.effective_context_window_tokens();
        let display_tokens = if state.context_usage_remaining {
            u64::from(window).saturating_sub(used)
        } else {
            used
        };
        let pct_label = super::state::format_context_percent(display_ratio);
        let pct_used = (raw_ratio * 100.0).round() as u32;
        let bar_cells = 8usize;
        let filled = ((display_ratio * bar_cells as f64).round() as usize).min(bar_cells);
        let ctx_bar = format!(
            "{}{}",
            g.bar_fill.repeat(filled),
            g.bar_empty.repeat(bar_cells - filled)
        );
        let ctx_color = if pct_used >= 85 {
            theme::err()
        } else if pct_used >= 65 {
            theme::warn()
        } else {
            theme::text_secondary()
        };
        let ctx_label = if state.context_usage_remaining {
            state.locale.pick("rem", "剩余上下文", "剩餘上下文")
        } else {
            state.locale.status_ctx()
        };
        let counts = if used > 0 || window != quench_core::DEFAULT_CONTEXT_WINDOW_TOKENS {
            format!(
                " {}/{}",
                super::state::format_short_tokens(display_tokens),
                super::state::format_short_tokens(u64::from(window))
            )
        } else {
            String::new()
        };
        let ctx_txt = if g.ascii {
            if area.width >= 96 {
                format!("{ctx_label} [{ctx_bar}] {pct_label}{counts}")
            } else {
                format!("{ctx_label} [{ctx_bar}] {pct_label}")
            }
        } else if area.width >= 96 {
            format!("{ctx_label} {ctx_bar} {pct_label}{counts}")
        } else {
            format!("{ctx_label} {ctx_bar} {pct_label}")
        };
        left_w += markdown::display_width(&ctx_txt);
        left_spans.push(Span::styled(
            ctx_txt,
            Style::default().fg(ctx_color).bg(bar_bg),
        ));
    }

    if state.dialogue_display.turn_stats
        && let Some(cost) = state.estimated_cost()
    {
        let cost_txt = format!("{}{cost}", g.sep);
        left_w += markdown::display_width(&cost_txt);
        left_spans.push(Span::styled(
            cost_txt,
            Style::default().fg(theme::text_secondary()).bg(bar_bg),
        ));
    }

    let (done, total) = state.todo_counts();
    if total > 0 {
        let todo_txt = format!("{}{} {done}/{total}", g.sep, state.locale.status_todos());
        left_w += markdown::display_width(&todo_txt);
        left_spans.push(Span::styled(
            todo_txt,
            Style::default().fg(theme::info()).bg(bar_bg),
        ));
    }
    if state.dialogue_display.changed_files
        && let Some(snap) = &state.last_snapshot_summary
    {
        let snap_txt = format!("{}{} {snap}", g.sep, g.delta);
        if left_w + markdown::display_width(&snap_txt) < area.width as usize {
            left_w += markdown::display_width(&snap_txt);
            left_spans.push(Span::styled(
                snap_txt,
                Style::default().fg(theme::text_muted()).bg(bar_bg),
            ));
        }
    }

    let build_hint_spans = |pairs: &[(&'static str, &'static str)]| -> (Vec<Span<'static>>, usize) {
        let mut out = Vec::new();
        let mut w = 0usize;
        for (idx, &(key, label)) in pairs.iter().enumerate() {
            if idx > 0 {
                w += markdown::display_width(g.sep);
                out.push(Span::styled(
                    g.sep,
                    Style::default().fg(theme::border()).bg(bar_bg),
                ));
            }
            w += markdown::display_width(key) + 1 + markdown::display_width(label);
            out.push(Span::styled(
                key,
                Style::default()
                    .fg(theme::text_secondary())
                    .bg(bar_bg)
                    .add_modifier(Modifier::BOLD),
            ));
            out.push(Span::styled(
                format!(" {label}"),
                Style::default().fg(theme::text_muted()).bg(bar_bg),
            ));
        }
        w += 1;
        out.push(Span::styled(" ", Style::default().bg(bar_bg)));
        (out, w)
    };

    let candidates = [
        build_hint_spans(state.locale.status_hint_pairs_full()),
        build_hint_spans(state.locale.status_hint_pairs_compact()),
        (
            vec![
                Span::styled(
                    "/help",
                    Style::default()
                        .fg(theme::text_secondary())
                        .bg(bar_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" ", Style::default().bg(bar_bg)),
            ],
            6,
        ),
    ];
    let room = (area.width as usize).saturating_sub(left_w + 2);
    if let Some((hint_spans, hint_w)) = candidates.into_iter().find(|(_, w)| *w <= room) {
        let gap = (area.width as usize).saturating_sub(left_w + hint_w);
        if gap > 0 {
            left_spans.push(Span::styled(" ".repeat(gap), Style::default().bg(bar_bg)));
        }
        left_spans.extend(hint_spans);
    }

    let line = pad_spans_to_width(left_spans, area.width as usize, bar_bg);
    frame.render_widget(
        Paragraph::new(line).style(Style::default().bg(bar_bg)),
        area,
    );
}

/// Explicitly paints every cell of `area` with `bg` so legacy Windows `conhost.exe`
/// never bleeds stale double-width CJK glyphs or `Color::Reset` gaps under overlays.
fn clear_surface(frame: &mut Frame, area: Rect, bg: ratatui::style::Color) {
    frame.render_widget(Clear, area);
    let buf = frame.buffer_mut();
    let style = Style::default().fg(theme::text_primary()).bg(bg);
    for y in area.y..area.y.saturating_add(area.height) {
        for x in area.x..area.x.saturating_add(area.width) {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.set_symbol(" ");
                cell.set_style(style);
            }
        }
    }
}

/// Pads `spans` to exact `target_w` display columns using `bg` so highlights span
/// smoothly edge-to-edge and never leave ragged trailing cells.
fn pad_spans_to_width(
    mut spans: Vec<Span<'static>>,
    target_w: usize,
    bg: ratatui::style::Color,
) -> Line<'static> {
    let used: usize = spans
        .iter()
        .map(|s| markdown::display_width(s.content.as_ref()))
        .sum();
    if used < target_w {
        spans.push(Span::styled(
            " ".repeat(target_w - used),
            Style::default().bg(bg),
        ));
    }
    Line::from(spans)
}

/// Renders a crisp 1-column proportional scrollbar along the right edge of `area`.
/// Uses strict 1-cell ASCII (`:`/`#`) on `conhost.exe` and clean bars (`│`/`┃`) on modern terminals.
fn draw_scrollbar(
    frame: &mut Frame,
    area: Rect,
    total: usize,
    visible: usize,
    offset: usize,
    bg: ratatui::style::Color,
    g: Glyphs,
) {
    if total <= visible || visible == 0 || area.width == 0 || area.height == 0 {
        return;
    }
    let track_h = area.height as usize;
    let thumb_h = ((visible * track_h) / total).clamp(1, track_h);
    let max_offset = total.saturating_sub(visible);
    let max_thumb_top = track_h.saturating_sub(thumb_h);
    let thumb_top = (offset.min(max_offset) * max_thumb_top + max_offset / 2)
        .checked_div(max_offset)
        .unwrap_or(0);
    let track_ch = if g.ascii { ":" } else { "│" };
    let thumb_ch = if g.ascii { "#" } else { "┃" };
    let x = area.x + area.width - 1;
    let buf = frame.buffer_mut();
    for i in 0..track_h {
        let y = area.y + i as u16;
        if let Some(cell) = buf.cell_mut((x, y)) {
            let in_thumb = i >= thumb_top && i < thumb_top + thumb_h;
            cell.set_symbol(if in_thumb { thumb_ch } else { track_ch });
            cell.set_style(
                Style::default()
                    .fg(if in_thumb {
                        theme::border_focus()
                    } else {
                        theme::border()
                    })
                    .bg(bg),
            );
        }
    }
}

fn draw_popup(
    frame: &mut Frame,
    composer_area: Rect,
    popup: &CompletionPopup,
    state: &mut TuiState,
    g: Glyphs,
) {
    let loc = state.locale;
    let all_items: Vec<(String, String)> = match popup {
        CompletionPopup::Slash { matches, .. } => matches
            .iter()
            .map(|&i| {
                let c = SLASH_COMMANDS[i];
                let name = if c.args.is_empty() {
                    c.name.to_string()
                } else {
                    format!("{} {}", c.name, c.args)
                };
                (name, loc.slash_description(c.name).to_string())
            })
            .collect(),
        CompletionPopup::Mention { matches, .. } => matches
            .iter()
            .map(|p| (format!("@{p}"), loc.popup_workspace_file().to_string()))
            .collect(),
    };
    let total = all_items.len();
    if total == 0 {
        return;
    }
    let selected = match popup {
        CompletionPopup::Slash { selected, .. } | CompletionPopup::Mention { selected, .. } => {
            (*selected).min(total - 1)
        }
    };
    let max_visible = (composer_area.y.saturating_sub(2) as usize).clamp(1, 10);
    let visible = total.min(max_visible);
    state.last_popup_page = visible;
    let h = (visible as u16 + 2).min(composer_area.y);
    if h < 3 {
        return;
    }
    let start =
        super::state::clamp_scroll_to_selection(selected, state.popup_scroll, visible, total);
    state.popup_scroll = start;
    let has_above = start > 0;
    let has_below = start + visible < total;

    let w = composer_area.width.min(78);
    let area = Rect {
        x: composer_area.x,
        y: composer_area.y.saturating_sub(h),
        width: w,
        height: h,
    };
    clear_surface(frame, area, theme::bg_surface());
    let is_mention = matches!(popup, CompletionPopup::Mention { .. });
    let name_col = if is_mention {
        inner_name_width(w, 16).clamp(24, 52)
    } else {
        26
    };
    let base_title = match popup {
        CompletionPopup::Slash { .. } => loc.popup_commands(),
        CompletionPopup::Mention { .. } => loc.popup_files(),
    };
    let title = if total > visible {
        let more_hint = match (has_above, has_below) {
            (true, true) => " ^/v",
            (true, false) => " ^",
            (false, true) => " v",
            (false, false) => "",
        };
        format!(
            " {base_title} {}/{total}{more_hint} (PgUp/PgDn{}Tab/Enter) ",
            selected + 1,
            g.sep
        )
    } else if is_mention {
        format!(" {base_title} ({}) ", loc.popup_insert())
    } else {
        format!(" {base_title} ({}) ", loc.popup_pick())
    };
    let block = styled_block(
        g.clip(&title, w.saturating_sub(2) as usize),
        theme::border_focus(),
        theme::bg_surface(),
        g,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let show_bar = total > visible && inner.width > 6;
    let text_w = (inner.width as usize).saturating_sub(if show_bar { 2 } else { 0 });
    let text_area = Rect {
        width: text_w as u16,
        ..inner
    };

    let lines: Vec<Line<'static>> = all_items
        .into_iter()
        .enumerate()
        .skip(start)
        .take(visible)
        .map(|(abs_i, (name, desc))| {
            let active = abs_i == selected;
            let bg = if active {
                theme::bg_active()
            } else {
                theme::bg_surface()
            };
            let clipped_name = g.clip(&name, name_col);
            let name_pad = name_col.saturating_sub(markdown::display_width(&clipped_name));
            let mark_w = markdown::display_width(if active { g.active_mark } else { "  " });
            let desc_budget = text_w.saturating_sub(mark_w + name_col + 2);
            let spans = vec![
                Span::styled(
                    if active { g.active_mark } else { "  " },
                    Style::default().fg(theme::accent()).bg(bg),
                ),
                Span::styled(
                    format!("{clipped_name}{}  ", " ".repeat(name_pad)),
                    Style::default()
                        .fg(if active {
                            theme::text_primary()
                        } else {
                            theme::info()
                        })
                        .bg(bg)
                        .add_modifier(if active {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
                Span::styled(
                    g.clip(&desc, desc_budget),
                    Style::default().fg(theme::text_secondary()).bg(bg),
                ),
            ];
            pad_spans_to_width(spans, text_w, bg)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), text_area);
    if show_bar {
        draw_scrollbar(frame, inner, total, visible, start, theme::bg_surface(), g);
    }
}

fn draw_approval_modal(
    frame: &mut Frame,
    full: Rect,
    approval: &ApprovalModal,
    state: &mut TuiState,
    g: Glyphs,
) {
    let w = full.width.saturating_sub(6).clamp(40, 96);
    let h = full.height.saturating_sub(4).clamp(12, 28);
    let area = centered_rect(full, w, h);
    clear_surface(frame, area, theme::bg_surface());

    let loc = state.locale;
    let raw_title = match &approval.request.kind {
        ApprovalKind::Diff { tool_name, preview } => format!(
            " {}{}{tool_name}{}{} (+{} -{}) ",
            loc.approval_word(),
            g.sep,
            g.sep,
            preview.display_path,
            preview.additions,
            preview.deletions
        ),
        ApprovalKind::ToolExecution { tool_name, .. } => {
            format!(" {}{}{tool_name} ", loc.approval_word(), g.sep)
        }
        ApprovalKind::RecoveredToolBatch { .. } => {
            format!(
                " {}{}{}",
                loc.approval_word(),
                g.sep,
                loc.approval_recovered()
            )
        }
    };
    let title = g.clip(&raw_title, w.saturating_sub(4) as usize);

    let block = styled_block(title, theme::warn(), theme::bg_surface(), g);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(4),
            Constraint::Length(1),
            Constraint::Length(if approval.typing_reason { 5 } else { 4 }),
        ])
        .split(inner);

    let body_width = sections[0].width.saturating_sub(1).max(12) as usize;
    let body_lines: Vec<Line<'static>> = match &approval.request.kind {
        ApprovalKind::Diff { preview, .. } => markdown::render_diff(&preview.unified_diff),
        ApprovalKind::ToolExecution {
            summary, arguments, ..
        } => {
            let sum_style = Style::default()
                .fg(theme::text_primary())
                .add_modifier(Modifier::BOLD);
            let mut v = markdown::wrap_plain_spans(
                vec![Span::styled(summary.clone(), sum_style)],
                body_width,
                "",
                sum_style,
            );
            v.push(Line::default());
            let arg_style = Style::default().fg(theme::text_secondary());
            for line in serde_json::to_string_pretty(arguments)
                .unwrap_or_else(|_| arguments.to_string())
                .lines()
            {
                v.extend(markdown::wrap_plain_spans(
                    vec![Span::styled(line.to_string(), arg_style)],
                    body_width,
                    "  ",
                    arg_style,
                ));
            }
            v
        }
        ApprovalKind::RecoveredToolBatch { proposals } => {
            let warn_style = Style::default().fg(theme::warn());
            serde_json::to_string_pretty(proposals)
                .unwrap_or_else(|_| proposals.to_string())
                .lines()
                .flat_map(|l| {
                    markdown::wrap_plain_spans(
                        vec![Span::styled(l.to_string(), warn_style)],
                        body_width,
                        "  ",
                        warn_style,
                    )
                })
                .collect()
        }
    };

    let view_h = sections[0].height as usize;
    let total_lines = body_lines.len();
    let max_scroll = total_lines.saturating_sub(view_h);
    state.last_approval_max_scroll = max_scroll;
    state.last_approval_page = view_h.saturating_sub(1).max(4);
    let scroll = approval.diff_scroll.min(max_scroll);
    if let Some(live_approval) = &mut state.approval {
        live_approval.diff_scroll = scroll;
    }
    let slice_end = (scroll + view_h).min(total_lines);
    let slice = body_lines[scroll..slice_end].to_vec();
    frame.render_widget(
        Paragraph::new(slice).style(Style::default().bg(theme::bg_deep())),
        sections[0],
    );
    if max_scroll > 0 {
        draw_scrollbar(
            frame,
            sections[0],
            total_lines,
            view_h,
            scroll,
            theme::bg_deep(),
            g,
        );
    }

    let sep_w = sections[1].width as usize;
    let sep_text = if max_scroll > 0 {
        let label = loc.approval_lines(scroll + 1, slice_end, total_lines);
        let label_w = markdown::display_width(&label);
        if label_w < sep_w {
            format!("{label}{}", g.rule.repeat(sep_w - label_w))
        } else {
            g.clip(&label, sep_w)
        }
    } else {
        g.rule.repeat(sep_w)
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            sep_text,
            Style::default().fg(if max_scroll > 0 {
                theme::text_muted()
            } else {
                theme::border()
            }),
        ))),
        sections[1],
    );

    let options = loc.approval_options();
    let mut opt_lines: Vec<Line<'static>> = options
        .iter()
        .enumerate()
        .map(|(i, label)| {
            let active = i == approval.selected && !approval.typing_reason;
            Line::from(Span::styled(
                format!(
                    " {} {label}",
                    if active { g.active_mark.trim() } else { " " }
                ),
                Style::default()
                    .fg(if active {
                        theme::bg_deep()
                    } else if i == 0 || i == 1 {
                        theme::ok()
                    } else {
                        theme::err()
                    })
                    .bg(if active {
                        theme::accent()
                    } else {
                        theme::bg_surface()
                    })
                    .add_modifier(if active {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ))
        })
        .collect();
    if approval.typing_reason {
        opt_lines.push(Line::from(vec![
            Span::styled(loc.approval_reason(), Style::default().fg(theme::warn())),
            Span::styled(
                format!("{}{}", approval.reason, g.stream_cursor),
                Style::default().fg(theme::text_primary()),
            ),
        ]));
    }
    frame.render_widget(Paragraph::new(opt_lines), sections[2]);
}

fn draw_modal(frame: &mut Frame, full: Rect, modal: &ModalState, state: &mut TuiState, g: Glyphs) {
    let w = full.width.saturating_sub(4).clamp(36, 86);
    let h = match modal {
        ModalState::Help => full.height.saturating_sub(3).clamp(12, 29),
        ModalState::Update => full.height.saturating_sub(4).clamp(14, 24),
        ModalState::ThemePicker { .. } => full.height.saturating_sub(4).clamp(10, 16),
        _ => full.height.saturating_sub(4).clamp(10, 22),
    };
    let area = centered_rect(full, w, h);
    clear_surface(frame, area, theme::bg_surface());

    let loc = state.locale;
    match modal {
        ModalState::Help => {
            let inner_w = w.saturating_sub(2) as usize;
            let inner_h = h.saturating_sub(2) as usize;
            let mut lines = vec![Line::from(Span::styled(
                loc.help_shortcuts_hdr(),
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD),
            ))];
            for row in loc.help_shortcuts_rows() {
                lines.push(Line::from(row));
            }
            lines.push(Line::default());
            lines.push(Line::from(Span::styled(
                loc.help_commands_hdr(),
                Style::default()
                    .fg(theme::info())
                    .add_modifier(Modifier::BOLD),
            )));
            let cmd_col = 36usize.min(inner_w.saturating_sub(18)).max(20);
            for cmd in SLASH_COMMANDS {
                let full_cmd = if cmd.args.is_empty() {
                    cmd.name.to_string()
                } else {
                    format!("{} {}", cmd.name, cmd.args)
                };
                let spans = vec![
                    Span::styled(
                        format!(
                            "  {:<width$}  ",
                            g.clip(&full_cmd, cmd_col),
                            width = cmd_col
                        ),
                        Style::default().fg(theme::text_primary()),
                    ),
                    Span::styled(
                        loc.slash_description(cmd.name),
                        Style::default().fg(theme::text_secondary()),
                    ),
                ];
                lines.extend(markdown::wrap_plain_spans(
                    spans,
                    inner_w,
                    "  ",
                    Style::default().fg(theme::text_secondary()),
                ));
            }
            let total = lines.len();
            let max_scroll = total.saturating_sub(inner_h);
            state.last_modal_max_scroll = max_scroll;
            state.last_modal_page = inner_h.saturating_sub(1).max(4);
            let scroll = state.modal_scroll.min(max_scroll);
            state.modal_scroll = scroll;
            let end = (scroll + inner_h).min(total);
            let title = loc.help_title(g.sep, (max_scroll > 0).then_some((scroll + 1, end, total)));
            let block = styled_block(
                g.clip(&title, w.saturating_sub(2) as usize),
                theme::border_focus(),
                theme::bg_surface(),
                g,
            );
            let inner = block.inner(area);
            frame.render_widget(block, area);
            frame.render_widget(Paragraph::new(lines[scroll..end].to_vec()), inner);
            if max_scroll > 0 {
                draw_scrollbar(frame, inner, total, inner_h, scroll, theme::bg_surface(), g);
            }
        }
        ModalState::ModelPicker {
            items,
            filter,
            selected,
        } => {
            let q = filter.to_lowercase();
            let filtered: Vec<_> = items
                .iter()
                .enumerate()
                .filter(|(_, m)| {
                    q.is_empty()
                        || m.model.to_lowercase().contains(&q)
                        || m.profile_name.to_lowercase().contains(&q)
                })
                .collect();
            let inner_h = h.saturating_sub(2) as usize;
            let max_rows = inner_h.saturating_sub(2).max(1);
            state.last_modal_page = max_rows;
            state.last_modal_max_scroll = filtered.len().saturating_sub(max_rows);
            let title = loc.model_picker_title(
                g.sep,
                (!filtered.is_empty())
                    .then(|| ((*selected).min(filtered.len() - 1) + 1, filtered.len())),
            );
            let block = styled_block(
                g.clip(&title, w.saturating_sub(2) as usize),
                theme::border_focus(),
                theme::bg_surface(),
                g,
            );
            let inner = block.inner(area);
            frame.render_widget(block, area);
            let mut lines = vec![Line::from(vec![
                Span::styled(loc.filter_label(), Style::default().fg(theme::text_muted())),
                Span::styled(
                    format!("{filter}{}", g.stream_cursor),
                    Style::default().fg(theme::info()),
                ),
            ])];
            lines.push(Line::from(Span::styled(
                g.rule.repeat(inner.width as usize),
                Style::default().fg(theme::border()),
            )));
            let start = super::state::clamp_scroll_to_selection(
                *selected,
                state.picker_scroll,
                max_rows,
                filtered.len(),
            );
            state.picker_scroll = start;
            let show_bar = filtered.len() > max_rows && inner.width > 8;
            let text_w = (inner.width as usize).saturating_sub(if show_bar { 2 } else { 0 });
            for (pos, (_, item)) in filtered.iter().enumerate().skip(start).take(max_rows) {
                let active = pos == *selected;
                let bg = if active {
                    theme::bg_active()
                } else {
                    theme::bg_surface()
                };
                let model_clipped = g.clip(&item.model, 36.min(text_w.saturating_sub(10)));
                let ctx_badge = super::state::format_short_tokens(u64::from(item.context_window));
                let spans = vec![
                    Span::styled(
                        if item.is_current {
                            format!(" {} ", g.dot_ready)
                        } else {
                            "   ".to_string()
                        },
                        Style::default().fg(theme::ok()).bg(bg),
                    ),
                    Span::styled(
                        model_clipped,
                        Style::default()
                            .fg(theme::text_primary())
                            .bg(bg)
                            .add_modifier(if active {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                    Span::styled(
                        format!("  {}  [{ctx_badge}]", item.profile_name),
                        Style::default().fg(theme::text_muted()).bg(bg),
                    ),
                ];
                lines.push(pad_spans_to_width(spans, text_w, bg));
            }
            if filtered.is_empty() {
                lines.push(Line::from(Span::styled(
                    loc.no_matching_models(),
                    Style::default().fg(theme::text_muted()),
                )));
            }
            frame.render_widget(Paragraph::new(lines), inner);
            if show_bar {
                let bar_area = Rect {
                    x: inner.x,
                    y: inner.y + 2,
                    width: inner.width,
                    height: inner.height.saturating_sub(2),
                };
                draw_scrollbar(
                    frame,
                    bar_area,
                    filtered.len(),
                    max_rows,
                    start,
                    theme::bg_surface(),
                    g,
                );
            }
        }
        ModalState::SessionPicker {
            items,
            filter,
            selected,
        } => {
            let q = filter.to_lowercase();
            let filtered: Vec<_> = items
                .iter()
                .filter(|s| {
                    q.is_empty()
                        || s.title.to_lowercase().contains(&q)
                        || s.id.as_str().to_lowercase().contains(&q)
                })
                .collect();
            let inner_h = h.saturating_sub(2) as usize;
            let max_rows = inner_h.saturating_sub(2).max(1);
            state.last_modal_page = max_rows;
            state.last_modal_max_scroll = filtered.len().saturating_sub(max_rows);
            let title = loc.session_picker_title(
                g.sep,
                (!filtered.is_empty())
                    .then(|| ((*selected).min(filtered.len() - 1) + 1, filtered.len())),
            );
            let block = styled_block(
                g.clip(&title, w.saturating_sub(2) as usize),
                theme::border_focus(),
                theme::bg_surface(),
                g,
            );
            let inner = block.inner(area);
            frame.render_widget(block, area);
            let mut lines = vec![Line::from(vec![
                Span::styled(loc.filter_label(), Style::default().fg(theme::text_muted())),
                Span::styled(
                    format!("{filter}{}", g.stream_cursor),
                    Style::default().fg(theme::info()),
                ),
            ])];
            lines.push(Line::from(Span::styled(
                g.rule.repeat(inner.width as usize),
                Style::default().fg(theme::border()),
            )));
            let start = super::state::clamp_scroll_to_selection(
                *selected,
                state.picker_scroll,
                max_rows,
                filtered.len(),
            );
            state.picker_scroll = start;
            let show_bar = filtered.len() > max_rows && inner.width > 8;
            let text_w = (inner.width as usize).saturating_sub(if show_bar { 2 } else { 0 });
            let title_col = 30usize.min(text_w.saturating_sub(20)).max(12);
            for (pos, item) in filtered.iter().enumerate().skip(start).take(max_rows) {
                let active = pos == *selected;
                let bg = if active {
                    theme::bg_active()
                } else {
                    theme::bg_surface()
                };
                let title_clipped = g.clip(&item.title, title_col);
                let title_pad = title_col.saturating_sub(markdown::display_width(&title_clipped));
                let meta_budget = text_w.saturating_sub(title_col + 4);
                let meta_txt = g.clip(
                    &format!("{}{}{}", item.id.as_str(), g.sep, item.model),
                    meta_budget,
                );
                let spans = vec![
                    Span::styled(
                        if active { g.active_mark } else { "  " },
                        Style::default().fg(theme::accent()).bg(bg),
                    ),
                    Span::styled(
                        format!("{title_clipped}{}  ", " ".repeat(title_pad)),
                        Style::default().fg(theme::text_primary()).bg(bg),
                    ),
                    Span::styled(meta_txt, Style::default().fg(theme::text_muted()).bg(bg)),
                ];
                lines.push(pad_spans_to_width(spans, text_w, bg));
            }
            if filtered.is_empty() {
                lines.push(Line::from(Span::styled(
                    loc.no_matching_sessions(),
                    Style::default().fg(theme::text_muted()),
                )));
            }
            frame.render_widget(Paragraph::new(lines), inner);
            if show_bar {
                let bar_area = Rect {
                    x: inner.x,
                    y: inner.y + 2,
                    width: inner.width,
                    height: inner.height.saturating_sub(2),
                };
                draw_scrollbar(
                    frame,
                    bar_area,
                    filtered.len(),
                    max_rows,
                    start,
                    theme::bg_surface(),
                    g,
                );
            }
        }
        ModalState::Info { title, lines } => {
            let inner_w = w.saturating_sub(2) as usize;
            let inner_h = h.saturating_sub(2) as usize;
            let base_style = Style::default().fg(theme::text_primary());
            let content: Vec<Line<'static>> = lines
                .iter()
                .flat_map(|l| {
                    markdown::wrap_plain_spans(
                        vec![Span::styled(l.clone(), base_style)],
                        inner_w,
                        "  ",
                        base_style,
                    )
                })
                .collect();
            let total = content.len();
            let max_scroll = total.saturating_sub(inner_h);
            state.last_modal_max_scroll = max_scroll;
            state.last_modal_page = inner_h.saturating_sub(1).max(4);
            let scroll = state.modal_scroll.min(max_scroll);
            state.modal_scroll = scroll;
            let end = (scroll + inner_h).min(total);
            let hdr = loc.info_title(
                title,
                g.sep,
                (max_scroll > 0).then_some((scroll + 1, end, total)),
            );
            let block = styled_block(
                g.clip(&hdr, w.saturating_sub(2) as usize),
                theme::border_focus(),
                theme::bg_surface(),
                g,
            );
            let inner = block.inner(area);
            frame.render_widget(block, area);
            frame.render_widget(
                Paragraph::new(content[scroll..end].to_vec()).alignment(Alignment::Left),
                inner,
            );
            if max_scroll > 0 {
                draw_scrollbar(frame, inner, total, inner_h, scroll, theme::bg_surface(), g);
            }
        }
        ModalState::ThemePicker { selected, previous } => {
            let all = super::theme::TuiThemeId::ALL;
            let total = all.len();
            let sel = (*selected).min(total.saturating_sub(1));
            let inner_h = h.saturating_sub(2) as usize;
            let max_rows = inner_h.max(1);
            state.last_modal_page = max_rows;
            state.last_modal_max_scroll = total.saturating_sub(max_rows);
            let title = loc.theme_picker_title(g.sep, (sel + 1, total));
            let block = styled_block(
                g.clip(&title, w.saturating_sub(2) as usize),
                theme::border_focus(),
                theme::bg_surface(),
                g,
            );
            let inner = block.inner(area);
            frame.render_widget(block, area);
            let start =
                super::state::clamp_scroll_to_selection(sel, state.picker_scroll, max_rows, total);
            state.picker_scroll = start;
            let show_bar = total > max_rows && inner.width > 8;
            let text_w = (inner.width as usize).saturating_sub(if show_bar { 2 } else { 0 });
            let swatch = if g.ascii { "#" } else { "■" };
            let mut lines = Vec::with_capacity(max_rows);
            for (pos, &id) in all.iter().enumerate().skip(start).take(max_rows) {
                let active = pos == sel;
                let bg = if active {
                    theme::bg_active()
                } else {
                    theme::bg_surface()
                };
                let pal = id.palette();
                let name = loc.theme_name(id);
                let kind = loc.theme_kind_label(id.is_light());
                let slug = id.slug();
                let marker = if id == *previous {
                    format!(" {} ", g.dot_ready)
                } else {
                    "   ".to_string()
                };
                let ptr = if active {
                    format!("{} ", g.prompt)
                } else {
                    "  ".to_string()
                };
                let fixed_w = 3 + 2 + 12 + 2 + 18 + 7;
                let name_w = text_w.saturating_sub(fixed_w).clamp(12, 24);
                let name_clipped = g.clip(name, name_w);
                let name_pad = name_w.saturating_sub(markdown::display_width(&name_clipped));
                let slug_clipped = g.clip(slug, 18);
                let slug_pad = 18usize.saturating_sub(markdown::display_width(&slug_clipped));
                let spans = vec![
                    Span::styled(
                        ptr,
                        Style::default()
                            .fg(theme::accent())
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(marker, Style::default().fg(theme::ok()).bg(bg)),
                    Span::styled(
                        format!("{name_clipped}{}", " ".repeat(name_pad)),
                        Style::default()
                            .fg(if active {
                                theme::text_primary()
                            } else {
                                theme::text_secondary()
                            })
                            .bg(bg)
                            .add_modifier(if active {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                    Span::styled(
                        format!("  {slug_clipped}{}  ", " ".repeat(slug_pad)),
                        Style::default().fg(theme::text_muted()).bg(bg),
                    ),
                    Span::styled(
                        format!("{kind:<5} "),
                        Style::default().fg(theme::text_muted()).bg(bg),
                    ),
                    Span::styled(swatch, Style::default().fg(pal.bg_canvas).bg(bg)),
                    Span::styled(swatch, Style::default().fg(pal.accent).bg(bg)),
                    Span::styled(swatch, Style::default().fg(pal.info).bg(bg)),
                    Span::styled(swatch, Style::default().fg(pal.ok).bg(bg)),
                    Span::styled(swatch, Style::default().fg(pal.warn).bg(bg)),
                    Span::styled(swatch, Style::default().fg(pal.err).bg(bg)),
                ];
                lines.push(Line::from(spans));
            }
            frame.render_widget(Paragraph::new(lines), inner);
            if show_bar {
                draw_scrollbar(frame, inner, total, max_rows, start, theme::bg_surface(), g);
            }
        }
        ModalState::Update => {
            draw_update_modal(frame, area, state, g);
        }
    }
}

fn format_bytes_human(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn draw_update_modal(frame: &mut Frame, area: Rect, state: &mut TuiState, g: Glyphs) {
    use super::state::{UpdateAction, UpdatePhase};
    let loc = state.locale;
    let hdr = format!(
        " {} {} {} ",
        loc.update_title(),
        g.sep.trim(),
        env!("CARGO_PKG_VERSION")
    );
    let block = styled_block(
        g.clip(&hdr, area.width.saturating_sub(2) as usize),
        theme::border_focus(),
        theme::bg_surface(),
        g,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height < 6 || inner.width < 20 {
        return;
    }

    let inner_w = inner.width as usize;
    let silent_supported = cfg!(windows) && quench_core::updates::cli_in_registered_install();
    let requires_uac = silent_supported && quench_core::updates::cli_requires_elevation();
    let current = env!("CARGO_PKG_VERSION");

    // Top summary section.
    let mut header_lines: Vec<Line<'static>> = Vec::new();
    match &state.latest_release {
        Some(rel) if rel.has_update => {
            header_lines.push(Line::from(vec![
                Span::styled(
                    format!("{}: ", loc.pick("Version", "版本", "版本")),
                    Style::default().fg(theme::text_muted()),
                ),
                Span::styled(
                    current.to_string(),
                    Style::default().fg(theme::text_secondary()),
                ),
                Span::styled(
                    format!(" {} ", g.arrow),
                    Style::default().fg(theme::text_muted()),
                ),
                Span::styled(
                    rel.tag_name.clone(),
                    Style::default()
                        .fg(theme::accent())
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
            if let Some(asset) =
                quench_core::updates::pick_platform_asset(&rel.assets, std::env::consts::OS)
            {
                let info = format!(
                    "{}: {} ({})",
                    loc.pick("Package", "安装包", "安裝包"),
                    asset.name,
                    format_bytes_human(asset.size_bytes)
                );
                header_lines.push(Line::from(Span::styled(
                    g.clip(&info, inner_w),
                    Style::default().fg(theme::text_secondary()),
                )));
            }
            let mode_text = if silent_supported {
                loc.update_mode_silent(requires_uac)
            } else {
                loc.update_mode_manual()
            };
            header_lines.push(Line::from(Span::styled(
                g.clip(
                    &format!("{}: {mode_text}", loc.pick("Mode", "方式", "方式")),
                    inner_w,
                ),
                Style::default().fg(theme::info()),
            )));
        }
        Some(_rel) => {
            header_lines.push(Line::from(Span::styled(
                g.clip(&loc.update_up_to_date(current), inner_w),
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD),
            )));
        }
        None if state.update_phase == UpdatePhase::Checking => {
            header_lines.push(Line::from(Span::styled(
                loc.update_checking(g.ellipsis),
                Style::default().fg(theme::info()),
            )));
        }
        None => {
            header_lines.push(Line::from(Span::styled(
                g.clip(
                    &format!(
                        "{}: {current}",
                        loc.pick("Current version", "当前版本", "目前版本")
                    ),
                    inner_w,
                ),
                Style::default().fg(theme::text_primary()),
            )));
        }
    }

    // Live progress / verified cache / warning / error line.
    if state.update_phase == UpdatePhase::Downloading {
        let (received, total) = state.update_progress.unwrap_or((0, 0));
        let ratio = if total > 0 {
            (received as f64 / total as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let bar_w = inner_w.saturating_sub(28).clamp(8, 32);
        let filled = (ratio * bar_w as f64).round() as usize;
        let bar: String =
            g.bar_fill.repeat(filled) + &g.bar_empty.repeat(bar_w.saturating_sub(filled));
        let pct = (ratio * 100.0).round() as u32;
        let detail = if total > 0 {
            format!(
                " {pct:>3}% {} / {}",
                format_bytes_human(received),
                format_bytes_human(total)
            )
        } else {
            format!(" {}", format_bytes_human(received))
        };
        header_lines.push(Line::from(vec![
            Span::styled("[", Style::default().fg(theme::text_muted())),
            Span::styled(bar, Style::default().fg(theme::accent())),
            Span::styled("]", Style::default().fg(theme::text_muted())),
            Span::styled(detail, Style::default().fg(theme::text_primary())),
        ]));
    } else if let Some(pkg) = &state.staged_update {
        let ready = format!(
            "{}: {}",
            loc.pick("Ready", "已校验", "已校驗"),
            pkg.file_path.display()
        );
        header_lines.push(Line::from(Span::styled(
            g.clip(&ready, inner_w),
            Style::default().fg(theme::accent()),
        )));
    } else if state.update_partial_bytes > 0 {
        let partial = format!(
            "{}: {}",
            loc.pick("Cached partial", "已缓存分片", "已快取分片"),
            format_bytes_human(state.update_partial_bytes)
        );
        header_lines.push(Line::from(Span::styled(
            g.clip(&partial, inner_w),
            Style::default().fg(theme::warn()),
        )));
    }

    if let Some(err) = &state.update_error {
        header_lines.push(Line::from(Span::styled(
            g.clip(err, inner_w),
            Style::default().fg(theme::err()),
        )));
    } else if let Some(notice) = &state.update_notice {
        header_lines.push(Line::from(Span::styled(
            g.clip(notice, inner_w),
            Style::default().fg(theme::warn()),
        )));
    }

    header_lines.push(Line::from(Span::styled(
        g.rule.repeat(inner_w),
        Style::default().fg(theme::border()),
    )));

    // Reserve bottom 2 lines for action buttons + key hint.
    let footer_h = 2u16;
    let header_h = (header_lines.len() as u16).min(inner.height.saturating_sub(footer_h + 1));
    let notes_h = inner.height.saturating_sub(header_h + footer_h);

    let header_area = Rect::new(inner.x, inner.y, inner.width, header_h);
    let notes_area = Rect::new(inner.x, inner.y + header_h, inner.width, notes_h);
    let footer_area = Rect::new(inner.x, inner.y + header_h + notes_h, inner.width, footer_h);

    frame.render_widget(Paragraph::new(header_lines), header_area);

    // Scrollable release notes body.
    if notes_h > 0 {
        let base_style = Style::default().fg(theme::text_secondary());
        let mut raw_notes: Vec<String> = Vec::new();
        if let Some(rel) = &state.latest_release
            && !rel.body.trim().is_empty()
        {
            raw_notes.push(
                loc.pick("Release notes:", "更新说明：", "更新說明：")
                    .to_string(),
            );
            raw_notes.extend(rel.body.lines().map(str::to_string));
        }
        let wrapped: Vec<Line<'static>> = raw_notes
            .iter()
            .flat_map(|l| {
                markdown::wrap_plain_spans(
                    vec![Span::styled(l.clone(), base_style)],
                    inner_w,
                    "",
                    base_style,
                )
            })
            .collect();
        let total = wrapped.len();
        let view_h = notes_h as usize;
        let max_scroll = total.saturating_sub(view_h);
        state.last_modal_max_scroll = max_scroll;
        state.last_modal_page = view_h.saturating_sub(1).max(3);
        let scroll = state.modal_scroll.min(max_scroll);
        state.modal_scroll = scroll;
        let end = (scroll + view_h).min(total);
        frame.render_widget(
            Paragraph::new(wrapped[scroll..end].to_vec()).alignment(Alignment::Left),
            notes_area,
        );
        if max_scroll > 0 {
            draw_scrollbar(
                frame,
                notes_area,
                total,
                view_h,
                scroll,
                theme::bg_surface(),
                g,
            );
        }
    }

    // Action button row.
    let actions = state.update_actions();
    let selected = state
        .update_selected_action
        .min(actions.len().saturating_sub(1));
    state.update_selected_action = selected;
    let recheck = state.latest_release.is_some();
    let resume = state.update_partial_bytes > 0;
    let retry = state.update_phase == UpdatePhase::Failed;

    let mut btn_spans: Vec<Span<'static>> = Vec::new();
    for (idx, act) in actions.iter().enumerate() {
        if idx > 0 {
            btn_spans.push(Span::raw("  "));
        }
        let label = match act {
            UpdateAction::Check => loc.update_btn_check(recheck),
            UpdateAction::Download => loc.update_btn_download(resume, retry),
            UpdateAction::CancelDownload => loc.update_btn_cancel(),
            UpdateAction::Apply => loc.update_btn_apply(silent_supported),
            UpdateAction::Close => loc.update_btn_close(),
        };
        let is_sel = idx == selected;
        let style = if is_sel {
            Style::default()
                .fg(theme::bg_deep())
                .bg(if *act == UpdateAction::Apply {
                    theme::accent()
                } else {
                    theme::border_focus()
                })
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(theme::text_primary())
                .bg(theme::bg_active())
        };
        btn_spans.push(Span::styled(format!(" {label} "), style));
    }

    let hint = g.clip(&loc.update_modal_footer_hint(g.sep, g.ascii), inner_w);
    let footer_lines = vec![
        Line::from(btn_spans),
        Line::from(Span::styled(hint, Style::default().fg(theme::text_muted()))),
    ];
    frame.render_widget(Paragraph::new(footer_lines), footer_area);
}

fn inner_name_width(popup_w: u16, desc_min: usize) -> usize {
    (popup_w as usize).saturating_sub(desc_min + 6)
}

fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect {
        x,
        y,
        width: width.min(area.width),
        height: height.min(area.height),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quench_core::{AgentConfig, AgentEvent, ApprovalRequest, SessionId};
    use quench_tools::DiffPreview;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn sample_state(glyphs: Glyphs) -> TuiState {
        let tmp = std::env::temp_dir();
        let mut s = TuiState::new(
            tmp.clone(),
            AgentConfig::new(tmp),
            Vec::new(),
            SessionId::generate(),
            "demo session".to_string(),
        );
        s.glyphs = glyphs;
        s.locale = super::super::i18n::TuiLocale::En;
        s
    }

    #[test]
    fn ascii_mode_emits_zero_non_ascii_chrome_and_keeps_header_on_row_0() {
        let mut state = sample_state(Glyphs::ascii());
        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut state)).unwrap();

        let buf = terminal.backend().buffer();
        let row0: String = (0..100).map(|x| buf[(x, 0)].symbol()).collect();
        assert!(row0.contains("QUENCH"), "row 0 missing header: {row0:?}");
        for y in 0..24 {
            for x in 0..100 {
                let sym = buf[(x, y)].symbol();
                assert!(
                    sym.is_ascii(),
                    "non-ASCII symbol {sym:?} leaked at ({x},{y}) in ASCII mode"
                );
            }
        }
    }

    #[test]
    fn renders_cleanly_in_both_glyph_modes_across_sizes_and_modals() {
        for glyphs in [Glyphs::ascii(), Glyphs::unicode()] {
            for (w, h) in [(60, 20), (120, 36)] {
                let mut state = sample_state(glyphs);
                let backend = TestBackend::new(w, h);
                let mut terminal = Terminal::new(backend).unwrap();
                terminal.draw(|f| draw(f, &mut state)).unwrap();

                state.apply_event(AgentEvent::TextDelta {
                    turn_id: 1,
                    delta: "# Hello\n\nTesting **bold** and `code`.".into(),
                });
                state.composer.set_text("你好 world".into());
                terminal.draw(|f| draw(f, &mut state)).unwrap();

                state.composer.set_text("/mo".into());
                state.refresh_popup();
                state.side_panel = SidePanel::Todos;
                terminal.draw(|f| draw(f, &mut state)).unwrap();

                state.approval = Some(ApprovalModal {
                    request: ApprovalRequest {
                        turn_id: 1,
                        call_id: "c1".into(),
                        kind: ApprovalKind::Diff {
                            tool_name: "edit_file".into(),
                            preview: DiffPreview {
                                display_path: "src/main.rs".into(),
                                unified_diff: "--- a\n+++ b\n@@ -1 +1 @@\n-old\n+new\n".into(),
                                additions: 1,
                                deletions: 1,
                                base_sha256: Some("abc".into()),
                            },
                        },
                    },
                    selected: 0,
                    typing_reason: false,
                    reason: String::new(),
                    diff_scroll: 0,
                });
                terminal.draw(|f| draw(f, &mut state)).unwrap();

                state.approval = None;
                state.open_model_picker();
                terminal.draw(|f| draw(f, &mut state)).unwrap();
            }
        }
    }

    #[test]
    fn tool_execution_approval_wraps_long_commands_without_clipping() {
        let mut state = sample_state(Glyphs::ascii());
        let tail_marker = "TAIL_CHECK_987654";
        let cmd = format!(
            "python -c \"import calc; assert calc.add(2, 3) == 5 and calc.add(-1, 1) == 0 and '{tail_marker}' == '{tail_marker}'\""
        );
        state.approval = Some(ApprovalModal {
            request: ApprovalRequest {
                turn_id: 1,
                call_id: "c-run".into(),
                kind: ApprovalKind::ToolExecution {
                    tool_name: "run_command".into(),
                    summary: format!("Run `{cmd}`"),
                    arguments: serde_json::json!({ "command": cmd }),
                },
            },
            selected: 0,
            typing_reason: false,
            reason: String::new(),
            diff_scroll: 0,
        });

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut state)).unwrap();
        let buffer = terminal.backend().buffer();
        let joined: String = buffer.content().iter().map(|c| c.symbol()).collect();
        assert!(
            joined.contains(tail_marker),
            "expected wrapped approval modal to reveal command tail `{tail_marker}`"
        );
    }

    #[test]
    fn slash_command_popup_windows_past_eighth_item() {
        let mut state = sample_state(Glyphs::ascii());
        state.composer.set_text("/".into());
        state.refresh_popup();
        if let Some(CompletionPopup::Slash {
            matches, selected, ..
        }) = &mut state.popup
        {
            assert!(matches.len() > 10, "expected > 10 slash commands");
            *selected = matches.len() - 1;
        } else {
            panic!("expected Slash completion popup");
        }

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut state)).unwrap();
        let joined: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            joined.contains("/quit"),
            "expected scrolled command popup to display /quit"
        );
        let expected_counter = format!("{}/{}", SLASH_COMMANDS.len(), SLASH_COMMANDS.len());
        assert!(
            joined.contains(&expected_counter),
            "expected popup counter {expected_counter}"
        );
    }

    #[test]
    fn info_modal_scrolls_and_clamps_to_bottom() {
        let mut state = sample_state(Glyphs::ascii());
        state.modal = Some(ModalState::Info {
            title: "Skills".into(),
            lines: (1..=40).map(|i| format!("SKILL_ROW_{i:02}")).collect(),
        });

        let backend = TestBackend::new(80, 18);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut state)).unwrap();
        let top_text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(top_text.contains("SKILL_ROW_01"));
        assert!(!top_text.contains("SKILL_ROW_40"));
        assert!(state.last_modal_max_scroll > 0);

        state.modal_scroll = usize::MAX;
        terminal.draw(|f| draw(f, &mut state)).unwrap();
        let bot_text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(bot_text.contains("SKILL_ROW_40"));
        assert_eq!(state.modal_scroll, state.last_modal_max_scroll);
    }

    #[test]
    fn zh_cn_renders_localized_chrome_and_commands() {
        let mut state = sample_state(Glyphs::ascii());
        state.locale = super::super::i18n::TuiLocale::ZhCn;
        state.composer.set_text("/".into());
        state.refresh_popup();

        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut state)).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        for expected in ["智 能 体", "询 问", "就 绪", "命 令"] {
            assert!(
                rendered.contains(expected),
                "expected localized ZhCn label {expected:?} in frame: {rendered:?}"
            );
        }
    }

    #[test]
    fn header_renders_available_update_badge() {
        for (glyphs, expected) in [
            (Glyphs::unicode(), "↑ v9.9.9"),
            (Glyphs::ascii(), "^ v9.9.9"),
        ] {
            let mut state = sample_state(glyphs);
            state.available_update_tag = Some("v9.9.9".into());
            let backend = TestBackend::new(100, 10);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|f| draw(f, &mut state)).unwrap();
            let row0: String = (0..100)
                .map(|x| terminal.backend().buffer()[(x, 0)].symbol().to_string())
                .collect();
            assert!(
                row0.contains(expected),
                "expected update badge {expected:?} in header: {row0:?}"
            );
        }
    }

    #[test]
    fn update_modal_renders_progress_and_actions() {
        use super::super::state::UpdatePhase;
        let mut state = sample_state(Glyphs::ascii());
        state.locale = super::super::i18n::TuiLocale::ZhCn;
        state.modal = Some(ModalState::Update);
        state.update_phase = UpdatePhase::Downloading;
        state.update_progress = Some((50, 100));
        state.latest_release = Some(quench_core::ReleaseInfo {
            verified_metadata: true,
            tag_name: "v9.9.9".into(),
            name: "v9.9.9".into(),
            body: "Line 1\nLine 2".into(),
            html_url: "https://example.invalid".into(),
            published_at: "2026-12-29T00:00:00Z".into(),
            has_update: true,
            assets: Vec::new(),
        });

        let backend = TestBackend::new(90, 22);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut state)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.contains("v9.9.9"));
        assert!(text.contains("50%"));
        assert!(text.contains("取 消 下 载"));
    }

    #[test]
    fn context_menu_and_selection_highlight_render_cleanly() {
        let mut state = sample_state(Glyphs::ascii());
        state.locale = super::super::i18n::TuiLocale::ZhCn;
        state.composer.set_text("你好世界".into());
        state.composer.select_all();
        state.context_menu = Some(ContextMenuState {
            col: 12,
            row: 8,
            selected: 0,
            items: vec![
                (ContextAction::Copy, true),
                (ContextAction::Cut, true),
                (ContextAction::Paste, true),
                (ContextAction::SelectAll, true),
            ],
        });

        let backend = TestBackend::new(90, 22);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut state)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(state.last_composer_area.is_some());
        assert!(state.last_context_menu_area.is_some());
        for expected in [
            "复 制", "剪 切", "粘 贴", "全 选", "Ctrl+C", "Ctrl+V", "Ctrl+A",
        ] {
            assert!(
                text.contains(expected),
                "expected context menu item {expected:?} in frame"
            );
        }
        // Selected composer cell must use focus highlight background.
        let area = state.last_composer_area.unwrap();
        let cell = &terminal.backend().buffer()[(area.x + 3, area.y)];
        assert_eq!(cell.bg, theme::border_focus());
    }

    #[test]
    fn status_bar_busy_uses_stable_seconds_and_full_bg() {
        assert_eq!(
            format_busy_elapsed(std::time::Duration::from_millis(9500)),
            " 9s"
        );
        assert_eq!(
            format_busy_elapsed(std::time::Duration::from_secs(65)),
            " 01:05"
        );

        let mut state = sample_state(Glyphs::ascii());
        state.locale = super::super::i18n::TuiLocale::ZhCn;
        state.agent_state = quench_core::AgentState::Thinking;
        state.turn_started_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(9));

        let backend = TestBackend::new(80, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut cursor_pos = None;
        terminal
            .draw(|f| {
                cursor_pos = draw_deferred_cursor(f, &mut state);
            })
            .unwrap();
        assert!(
            cursor_pos.is_some(),
            "composer cursor should be returned for deferred Show"
        );

        // Verify safe left & right gutters are explicitly blanked in ASCII conhost mode.
        let buf = terminal.backend().buffer();
        for y in 0..12u16 {
            assert_eq!(
                buf[(0, y)].symbol(),
                " ",
                "left gutter col 0 dirty at row {y}"
            );
            assert_eq!(
                buf[(79, y)].symbol(),
                " ",
                "right gutter col 79 dirty at row {y}"
            );
        }

        let row = 11u16;
        let line: String = (1..79).map(|x| buf[(x, row)].symbol()).collect();
        assert!(
            line.contains(" 9s ") && !line.contains(" 9."),
            "busy status bar should show whole seconds without sub-second decimals: {line:?}"
        );
        let mut skip_next = false;
        for x in 1..79 {
            if skip_next {
                skip_next = false;
                continue;
            }
            assert_eq!(
                buf[(x, row)].bg,
                theme::bg_chrome(),
                "status bar col {x} ({:?}) must have explicit BG_CHROME",
                buf[(x, row)].symbol()
            );
            if markdown::display_width(buf[(x, row)].symbol()) == 2 {
                skip_next = true;
            }
        }
    }

    #[test]
    fn workbar_and_transcript_scrollbar_render_cleanly() {
        let mut state = sample_state(Glyphs::ascii());
        state.locale = super::super::i18n::TuiLocale::ZhCn;
        state.todos = vec![quench_core::TodoItem {
            content: "优化换行与滚动条".into(),
            status: quench_core::TodoStatus::InProgress,
        }];
        for i in 0..30 {
            state.transcript.push(TranscriptEntry::System {
                text: format!("line {i}"),
            });
        }

        let backend = TestBackend::new(84, 16);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut state)).unwrap();

        let buf = terminal.backend().buffer();
        let all: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(
            all.contains("0/1") && all.contains("Ctrl+G"),
            "expected workbar progress and Ctrl+G hint in frame"
        );
        // Transcript right-edge scrollbar inside layout_area (col 82) should draw '#' or ':'.
        let has_bar = (1..10u16).any(|y| matches!(buf[(82, y)].symbol(), "#" | ":"));
        assert!(
            has_bar,
            "expected proportional scrollbar on transcript right edge"
        );
    }
}
