//! Ratatui rendering layer for the Quench interactive TUI.

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

use quench_core::{AgentMode, AgentState, ApprovalKind, PermissionMode, TodoStatus, WorkPhase};

use super::glyphs::Glyphs;
use super::markdown;
use super::state::{
    ApprovalModal, CompletionPopup, ModalState, SLASH_COMMANDS, SidePanel, ToolCardStatus,
    TranscriptEntry, TuiState, agent_mode_label, permission_mode_label, thinking_level_label,
};
use super::theme;

/// Renders the entire TUI frame.
pub fn draw(frame: &mut Frame, state: &mut TuiState) {
    let area = frame.area();
    if area.width < 12 || area.height < 5 {
        return;
    }

    // In legacy Windows `conhost.exe`, avoid repainting arbitrary RGB background cells across
    // blank areas that trigger double-width font fallback quirks; keep crisp dark canvas.
    frame.render_widget(
        Block::default().style(
            Style::default()
                .bg(theme::BG_CANVAS)
                .fg(theme::TEXT_PRIMARY),
        ),
        area,
    );

    let g = state.glyphs;
    // Legacy Windows `conhost.exe` clips column 0 inside its left frame border on
    // standard 120-column windows; reserve a 1-column gutter so borders and text stay intact.
    let layout_area = if g.ascii && area.width >= 20 {
        Rect {
            x: area.x + 1,
            y: area.y,
            width: area.width - 1,
            height: area.height,
        }
    } else {
        area
    };

    let input_height = composer_height(state, layout_area.width, layout_area.height);
    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(input_height),
            Constraint::Length(1),
        ])
        .split(layout_area);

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

    draw_composer(frame, root[2], state, g);
    draw_status_bar(frame, root[3], state, g);

    // Floating completion popover anchored immediately above the composer.
    if state.modal.is_none()
        && state.approval.is_none()
        && let Some(popup) = state.popup.clone()
    {
        draw_popup(frame, root[2], &popup, g);
    }

    // Interactive overlays.
    if let Some(approval) = state.approval.clone() {
        draw_approval_modal(frame, area, &approval, g);
    } else if let Some(modal) = state.modal.clone() {
        draw_modal(frame, area, &modal, g);
    }

    // Final safety net for legacy Windows `conhost.exe`: neutralize any East Asian Ambiguous
    // Width punctuation (`—`, `’`, `“`, `”`, `…`, `→`) emitted by models or tool outputs.
    if g.ascii {
        super::glyphs::sanitize_buffer_for_ascii(frame.buffer_mut());
    }
}

fn composer_inner_width(total_width: u16) -> usize {
    // Border (2) + horizontal padding (2) + prompt (2).
    total_width.saturating_sub(6).max(8) as usize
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
    let inner = line_count.clamp(1, 6) as u16;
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
                .fg(theme::TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_set(g.border)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(bg).fg(theme::TEXT_PRIMARY))
}

fn draw_header(frame: &mut Frame, area: Rect, state: &TuiState, g: Glyphs) {
    let ws_name = state
        .workspace
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| state.workspace.display().to_string());

    let mode_color = match state.config.agent_mode {
        AgentMode::Agent => theme::ACCENT,
        AgentMode::Plan => theme::INFO,
        AgentMode::Goal => theme::WARN,
    };
    let perm_color = match state.config.permission_mode {
        PermissionMode::Ask => theme::TEXT_SECONDARY,
        PermissionMode::AcceptEdits => theme::WARN,
        PermissionMode::Auto => theme::ACCENT,
    };

    let brand = format!(" QUENCH {} ", env!("CARGO_PKG_VERSION"));
    let mode_badge = format!(" {} ", agent_mode_label(state.config.agent_mode));
    let perm_badge = format!(" {} ", permission_mode_label(state.config.permission_mode));
    let think_badge = (state.config.effective_thinking_level() != quench_core::ThinkingLevel::Off)
        .then(|| {
            format!(
                " think:{} ",
                thinking_level_label(state.config.effective_thinking_level())
            )
        });

    let right_fixed_w = markdown::display_width(&mode_badge)
        + 1
        + markdown::display_width(&perm_badge)
        + think_badge
            .as_ref()
            .map_or(0, |t| 1 + markdown::display_width(t));
    let left_budget = (area.width as usize).saturating_sub(right_fixed_w + 2);

    let mut left_spans = vec![Span::styled(
        brand.clone(),
        Style::default()
            .fg(theme::BG_DEEP)
            .bg(theme::ACCENT)
            .add_modifier(Modifier::BOLD),
    )];
    let mut used = markdown::display_width(&brand);

    let ws_part = format!(" {}", g.clip(&ws_name, 22));
    if used + markdown::display_width(&ws_part) <= left_budget {
        used += markdown::display_width(&ws_part);
        left_spans.push(Span::styled(
            ws_part,
            Style::default()
                .fg(theme::TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        ));
    }

    let model_room = left_budget.saturating_sub(used + markdown::display_width(g.sep) + 1);
    if model_room >= 6 {
        let model_txt = g.clip(&state.config.model, model_room.min(32));
        used += markdown::display_width(g.sep) + markdown::display_width(&model_txt);
        left_spans.push(Span::styled(g.sep, Style::default().fg(theme::TEXT_MUTED)));
        left_spans.push(Span::styled(
            model_txt,
            Style::default().fg(theme::BORDER_FOCUS),
        ));
    }

    let title_room = left_budget.saturating_sub(used + markdown::display_width(g.sep) + 1);
    if title_room >= 8 && state.session_title != "New session" {
        let title_txt = g.clip(&state.session_title, title_room.min(26));
        used += markdown::display_width(g.sep) + markdown::display_width(&title_txt);
        left_spans.push(Span::styled(g.sep, Style::default().fg(theme::TEXT_MUTED)));
        left_spans.push(Span::styled(
            title_txt,
            Style::default().fg(theme::TEXT_SECONDARY),
        ));
    }

    let pad = (area.width as usize).saturating_sub(used + right_fixed_w);
    if pad > 0 {
        left_spans.push(Span::raw(" ".repeat(pad)));
    }

    left_spans.push(Span::styled(
        mode_badge,
        Style::default()
            .fg(mode_color)
            .bg(theme::BG_SURFACE)
            .add_modifier(Modifier::BOLD),
    ));
    left_spans.push(Span::raw(" "));
    left_spans.push(Span::styled(
        perm_badge,
        Style::default()
            .fg(perm_color)
            .bg(theme::BG_SURFACE)
            .add_modifier(Modifier::BOLD),
    ));
    if let Some(t) = think_badge {
        left_spans.push(Span::raw(" "));
        left_spans.push(Span::styled(
            t,
            Style::default().fg(theme::INFO).bg(theme::BG_SURFACE),
        ));
    }

    let bar = Paragraph::new(Line::from(left_spans)).style(Style::default().bg(theme::BG_CHROME));
    frame.render_widget(bar, area);
}

fn draw_transcript(frame: &mut Frame, area: Rect, state: &mut TuiState, g: Glyphs) {
    let content_width = area.width.saturating_sub(2).max(10) as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();

    if state.transcript.is_empty() {
        lines.extend(welcome_lines(state, content_width, g));
    } else {
        for entry in &state.transcript {
            match entry {
                TranscriptEntry::User { text } => {
                    lines.push(Line::default());
                    for (idx, part) in text.split('\n').enumerate() {
                        let prefix = if idx == 0 {
                            format!("{}{}", g.user_bar, g.prompt)
                        } else {
                            format!("{}  ", g.user_bar_cont)
                        };
                        let p_style = Style::default()
                            .fg(theme::ACCENT)
                            .bg(theme::BG_SURFACE)
                            .add_modifier(Modifier::BOLD);
                        let t_style = Style::default()
                            .fg(theme::TEXT_PRIMARY)
                            .bg(theme::BG_SURFACE);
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
                    let glyph = if *streaming {
                        state.spinner_glyph()
                    } else {
                        g.thought
                    };
                    if !state.expand_reasoning {
                        let chars = text.chars().count();
                        let label = if *streaming {
                            format!(
                                " {glyph} Thinking{} ({chars} chars{}Ctrl+T)",
                                g.ellipsis, g.sep
                            )
                        } else {
                            format!(" {} Thought ({chars} chars{}Ctrl+T)", g.thought, g.sep)
                        };
                        lines.push(Line::from(Span::styled(
                            label,
                            Style::default()
                                .fg(theme::TEXT_MUTED)
                                .add_modifier(Modifier::ITALIC),
                        )));
                        continue;
                    }
                    let hdr = if *streaming {
                        format!(" {glyph} Thinking")
                    } else {
                        format!(" {} Thought", g.thought)
                    };
                    lines.push(Line::from(Span::styled(
                        hdr,
                        Style::default()
                            .fg(theme::TEXT_MUTED)
                            .add_modifier(Modifier::BOLD),
                    )));
                    let r_style = Style::default()
                        .fg(theme::TEXT_SECONDARY)
                        .add_modifier(Modifier::ITALIC);
                    let r_prefix = format!(" {} ", g.vbar);
                    for raw in text.split('\n') {
                        let spans = vec![
                            Span::styled(r_prefix.clone(), Style::default().fg(theme::BORDER)),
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
                            Style::default().fg(theme::ACCENT),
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
                        ToolCardStatus::Running => (state.spinner_glyph(), theme::INFO),
                        ToolCardStatus::AwaitingApproval => ("?", theme::WARN),
                        ToolCardStatus::Succeeded => (g.check, theme::OK),
                        ToolCardStatus::Failed => (g.cross, theme::ERR),
                    };
                    let dur = elapsed_ms
                        .map(|ms| {
                            if ms >= 1000 {
                                format!(" {:.1}s", ms as f64 / 1000.0)
                            } else {
                                format!(" {ms}ms")
                            }
                        })
                        .unwrap_or_default();
                    let args_budget = content_width
                        .saturating_sub(name.len() + dur.len() + 6)
                        .max(8);
                    let header_spans = vec![
                        Span::styled(
                            format!(" {icon} "),
                            Style::default().fg(color).bg(theme::BG_SURFACE),
                        ),
                        Span::styled(
                            name.clone(),
                            Style::default()
                                .fg(theme::TEXT_PRIMARY)
                                .bg(theme::BG_SURFACE)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!(" {}", g.clip(args_summary, args_budget)),
                            Style::default()
                                .fg(theme::TEXT_SECONDARY)
                                .bg(theme::BG_SURFACE),
                        ),
                        Span::styled(
                            format!("{dur} "),
                            Style::default().fg(theme::TEXT_MUTED).bg(theme::BG_SURFACE),
                        ),
                    ];
                    lines.push(Line::from(header_spans));
                    if !output.trim().is_empty() {
                        if state.expand_tool_output {
                            let line_prefix = format!("   {} ", g.vbar);
                            for raw in output.lines().take(24) {
                                lines.push(Line::from(vec![
                                    Span::styled(
                                        line_prefix.clone(),
                                        Style::default().fg(theme::BORDER),
                                    ),
                                    Span::styled(
                                        g.clip(raw, content_width.saturating_sub(6)),
                                        Style::default().fg(theme::TEXT_SECONDARY),
                                    ),
                                ]));
                            }
                            if output.lines().count() > 24 {
                                lines.push(Line::from(Span::styled(
                                    format!(
                                        "{line_prefix}{} ({} more lines)",
                                        g.ellipsis,
                                        output.lines().count() - 24
                                    ),
                                    Style::default().fg(theme::TEXT_MUTED),
                                )));
                            }
                        } else {
                            let one_line = output.split_whitespace().collect::<Vec<_>>().join(" ");
                            let preview = g.clip(&one_line, content_width.saturating_sub(8));
                            lines.push(Line::from(vec![
                                Span::styled(
                                    g.tree_end.to_string(),
                                    Style::default().fg(theme::BORDER),
                                ),
                                Span::styled(preview, Style::default().fg(theme::TEXT_MUTED)),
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
                        (format!("{} applied", g.check), theme::OK)
                    } else {
                        (format!("{} rejected", g.cross), theme::ERR)
                    };
                    let mut spans = vec![
                        Span::styled(format!(" {badge} "), Style::default().fg(color)),
                        Span::styled(
                            format!("{tool_name} "),
                            Style::default().fg(theme::TEXT_SECONDARY),
                        ),
                        Span::styled(
                            path.clone(),
                            Style::default()
                                .fg(theme::TEXT_PRIMARY)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!(" +{additions}"), Style::default().fg(theme::OK)),
                        Span::styled(format!(" -{deletions}"), Style::default().fg(theme::ERR)),
                    ];
                    if let Some(r) = reason
                        && !r.trim().is_empty()
                    {
                        spans.push(Span::styled(
                            format!(" ({r})"),
                            Style::default().fg(theme::TEXT_MUTED),
                        ));
                    }
                    lines.push(Line::from(spans));
                }
                TranscriptEntry::System { text } => {
                    lines.push(Line::from(Span::styled(
                        format!(" - {text}"),
                        Style::default().fg(theme::TEXT_MUTED),
                    )));
                }
                TranscriptEntry::Error { text } => {
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!(" {} error: ", g.cross),
                            Style::default().fg(theme::ERR).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(text.clone(), Style::default().fg(theme::ERR)),
                    ]));
                }
            }
        }
    }

    if let Some(retry) = &state.retry_notice {
        lines.push(Line::from(Span::styled(
            format!(" {} {retry}", g.retry),
            Style::default().fg(theme::WARN),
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

    let paragraph = Paragraph::new(visible).style(Style::default().bg(theme::BG_CANVAS));
    frame.render_widget(paragraph, area);

    // Subtle scroll indicator when scrolled above bottom.
    if state.scroll_from_bottom > 0 && area.width > 18 {
        let label = format!(" {} {} lines (End) ", g.scroll_up, state.scroll_from_bottom);
        let badge_w = (markdown::display_width(&label) as u16).min(area.width);
        let badge_area = Rect {
            x: area.x + area.width.saturating_sub(badge_w + 1),
            y: area.y,
            width: badge_w,
            height: 1,
        };
        frame.render_widget(
            Paragraph::new(label).style(
                Style::default()
                    .fg(theme::TEXT_PRIMARY)
                    .bg(theme::BG_ACTIVE),
            ),
            badge_area,
        );
    }
}

fn welcome_lines(state: &TuiState, width: usize, g: Glyphs) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    lines.push(Line::default());
    lines.push(Line::from(vec![
        Span::styled(
            format!("  {}", g.h1_prefix),
            Style::default()
                .fg(theme::ACCENT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("Quench {}", env!("CARGO_PKG_VERSION")),
            Style::default()
                .fg(theme::TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            " - Coding Agent TUI",
            Style::default().fg(theme::TEXT_SECONDARY),
        ),
    ]));
    lines.push(Line::default());
    lines.push(Line::from(vec![
        Span::styled("    Workspace  ", Style::default().fg(theme::TEXT_MUTED)),
        Span::styled(
            g.clip(
                &state.workspace.display().to_string(),
                width.saturating_sub(16),
            ),
            Style::default().fg(theme::TEXT_PRIMARY),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled("    Model      ", Style::default().fg(theme::TEXT_MUTED)),
        Span::styled(
            g.clip(&state.config.model, width.saturating_sub(16)),
            Style::default().fg(theme::BORDER_FOCUS),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled("    Session    ", Style::default().fg(theme::TEXT_MUTED)),
        Span::styled(
            state.session_id.as_str().to_string(),
            Style::default().fg(theme::TEXT_SECONDARY),
        ),
    ]));
    if state.config.api_key.trim().is_empty() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            format!(
                "    {} No API key configured. Run /model or set QUENCH_API_KEY.",
                g.warn
            ),
            Style::default().fg(theme::WARN),
        )));
    }
    lines.push(Line::default());
    let tips_text = format!(
        "    Tips: / commands{}@ files{}Shift+Tab perm{}Ctrl+G todos{}/help",
        g.sep, g.sep, g.sep, g.sep
    );
    let tips_style = Style::default().fg(theme::TEXT_MUTED);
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
    let title = match state.side_panel {
        SidePanel::Todos => {
            let (done, total) = state.todo_counts();
            format!(" Checklist ({done}/{total}) ")
        }
        SidePanel::Agents => format!(" Subagents ({}) ", state.work_runs.len()),
        SidePanel::None => return,
    };

    let block = styled_block(title, theme::BORDER, theme::BG_SURFACE, g);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line<'static>> = Vec::new();
    match state.side_panel {
        SidePanel::Todos => {
            if state.todos.is_empty() {
                lines.push(Line::from(Span::styled(
                    "No checklist items yet.",
                    Style::default().fg(theme::TEXT_MUTED),
                )));
            } else {
                for item in &state.todos {
                    let (glyph, color) = match item.status {
                        TodoStatus::Completed => (g.check, theme::OK),
                        TodoStatus::InProgress => (g.in_progress, theme::INFO),
                        TodoStatus::Pending => (g.pending, theme::TEXT_MUTED),
                        TodoStatus::Blocked => (g.warn, theme::WARN),
                        TodoStatus::Cancelled => ("x", theme::TEXT_MUTED),
                    };
                    lines.push(Line::from(vec![
                        Span::styled(format!("{glyph} "), Style::default().fg(color)),
                        Span::styled(
                            item.content.clone(),
                            Style::default().fg(if item.status == TodoStatus::Completed {
                                theme::TEXT_MUTED
                            } else {
                                theme::TEXT_PRIMARY
                            }),
                        ),
                    ]));
                }
            }
        }
        SidePanel::Agents => {
            if state.work_runs.is_empty() {
                lines.push(Line::from(Span::styled(
                    "No subagent runs yet.",
                    Style::default().fg(theme::TEXT_MUTED),
                )));
            } else {
                let mut runs: Vec<_> = state.work_runs.values().collect();
                runs.sort_by_key(|r| r.details.queued_at_ms.unwrap_or(0));
                for run in runs.into_iter().rev() {
                    let color = match run.phase {
                        WorkPhase::Running | WorkPhase::Queued => theme::INFO,
                        WorkPhase::Blocked => theme::WARN,
                        WorkPhase::Returned => theme::OK,
                        WorkPhase::Failed | WorkPhase::Cancelled => theme::ERR,
                        _ => theme::TEXT_MUTED,
                    };
                    lines.push(Line::from(vec![
                        Span::styled(format!("- {:?} ", run.phase), Style::default().fg(color)),
                        Span::styled(
                            g.clip(&run.title, inner.width.saturating_sub(12) as usize),
                            Style::default().fg(theme::TEXT_PRIMARY),
                        ),
                    ]));
                    lines.push(Line::from(Span::styled(
                        format!(
                            "  steps {} / tools {}",
                            run.details.steps, run.details.tool_calls
                        ),
                        Style::default().fg(theme::TEXT_MUTED),
                    )));
                }
            }
        }
        SidePanel::None => {}
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn draw_composer(frame: &mut Frame, area: Rect, state: &TuiState, g: Glyphs) {
    let border_color = if state.approval.is_some() {
        theme::WARN
    } else if state.is_busy() {
        theme::ACCENT
    } else if state.config.agent_mode == AgentMode::Plan {
        theme::INFO
    } else if state.config.permission_mode == PermissionMode::Auto {
        theme::ACCENT
    } else {
        theme::BORDER_FOCUS
    };

    let title = if state.is_busy() {
        " Queue follow-up (Ctrl+C stop) ".to_string()
    } else {
        format!(" Message{}/ commands{}@ files ", g.sep, g.sep)
    };

    let block = styled_block(title, border_color, theme::BG_DEEP, g);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 4 || inner.height == 0 {
        return;
    }

    // Reserve 1 space padding left & right so text & IME cursor never touch borders.
    let inner_w = composer_inner_width(area.width);
    let (cursor_line, cursor_col) =
        composer_cursor_visual(&state.composer.text, state.composer.cursor, inner_w);
    let max_lines = inner.height as usize;
    let wrapped = composer_wrapped_lines(&state.composer.text, inner_w);
    let start_line = if cursor_line >= max_lines {
        cursor_line + 1 - max_lines
    } else {
        0
    };

    let prompt_w = markdown::display_width(g.prompt);
    let display_lines: Vec<Line<'static>> = if state.composer.text.is_empty() {
        let ph = g.clip("Ask Quench to inspect, edit, or run tests", inner_w);
        vec![Line::from(vec![
            Span::raw(" "),
            Span::styled(
                g.prompt,
                Style::default()
                    .fg(theme::ACCENT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(ph, Style::default().fg(theme::TEXT_MUTED)),
        ])]
    } else {
        wrapped
            .iter()
            .enumerate()
            .skip(start_line)
            .take(max_lines)
            .map(|(i, text)| {
                let prefix = if i == 0 {
                    g.prompt.to_string()
                } else {
                    " ".repeat(prompt_w)
                };
                Line::from(vec![
                    Span::raw(" "),
                    Span::styled(
                        prefix,
                        Style::default()
                            .fg(theme::ACCENT)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(text.clone(), Style::default().fg(theme::TEXT_PRIMARY)),
                ])
            })
            .collect()
    };

    frame.render_widget(Paragraph::new(display_lines), inner);

    if state.modal.is_none() && state.approval.is_none() {
        let visible_row = cursor_line.saturating_sub(start_line) as u16;
        let cx = inner.x
            + (1 + prompt_w + cursor_col).min(inner.width.saturating_sub(1) as usize) as u16;
        let cy = inner.y + visible_row.min(inner.height.saturating_sub(1));
        frame.set_cursor_position((cx, cy));
    }
}

fn draw_status_bar(frame: &mut Frame, area: Rect, state: &TuiState, g: Glyphs) {
    let mut left_spans = Vec::new();
    let mut left_w = 0usize;

    if let Some(flash) = state.active_flash() {
        let txt = format!(" {} ", g.clip(flash, area.width.saturating_sub(2) as usize));
        left_w += markdown::display_width(&txt);
        left_spans.push(Span::styled(txt, Style::default().fg(theme::WARN)));
    } else if state.is_busy() {
        let label = match state.agent_state {
            AgentState::Thinking => "thinking",
            AgentState::AwaitingApproval => "approval",
            AgentState::ExecutingTool => "tool",
            AgentState::Cancelling => "stopping",
            AgentState::Idle => "idle",
        };
        let elapsed = state
            .turn_started_at
            .map(|t| format!(" {:.1}s", t.elapsed().as_secs_f64()))
            .unwrap_or_default();
        let txt = format!(" {} {label}{elapsed} ", state.spinner_glyph());
        left_w += markdown::display_width(&txt);
        left_spans.push(Span::styled(
            txt,
            Style::default()
                .fg(theme::ACCENT)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        let txt = format!(" {} ready ", g.dot_ready);
        left_w += markdown::display_width(&txt);
        left_spans.push(Span::styled(txt, Style::default().fg(theme::OK)));
    }

    let pct = (state.context_ratio() * 100.0).round() as u32;
    let bar_cells = 8usize;
    let filled = ((state.context_ratio() * bar_cells as f64).round() as usize).min(bar_cells);
    let ctx_bar = format!(
        "{}{}",
        g.bar_fill.repeat(filled),
        g.bar_empty.repeat(bar_cells - filled)
    );
    let ctx_color = if pct >= 85 {
        theme::ERR
    } else if pct >= 65 {
        theme::WARN
    } else {
        theme::TEXT_SECONDARY
    };
    let ctx_txt = if g.ascii {
        format!("ctx [{ctx_bar}] {pct}%")
    } else {
        format!("ctx {ctx_bar} {pct}%")
    };
    left_w += markdown::display_width(&ctx_txt);
    left_spans.push(Span::styled(ctx_txt, Style::default().fg(ctx_color)));

    if let Some(cost) = state.estimated_cost() {
        let cost_txt = format!("{}{cost}", g.sep);
        left_w += markdown::display_width(&cost_txt);
        left_spans.push(Span::styled(
            cost_txt,
            Style::default().fg(theme::TEXT_SECONDARY),
        ));
    }

    let (done, total) = state.todo_counts();
    if total > 0 {
        let todo_txt = format!("{}todos {done}/{total}", g.sep);
        left_w += markdown::display_width(&todo_txt);
        left_spans.push(Span::styled(todo_txt, Style::default().fg(theme::INFO)));
    }
    if let Some(snap) = &state.last_snapshot_summary {
        let snap_txt = format!("{}{} {snap}", g.sep, g.delta);
        if left_w + markdown::display_width(&snap_txt) < area.width as usize {
            left_w += markdown::display_width(&snap_txt);
            left_spans.push(Span::styled(
                snap_txt,
                Style::default().fg(theme::TEXT_MUTED),
            ));
        }
    }

    let full_hints = [
        format!(
            "Shift+Tab perm{}Ctrl+O tools{}Ctrl+T think{}Ctrl+C stop ",
            g.sep, g.sep, g.sep
        ),
        format!("Shift+Tab perm{}Ctrl+C stop ", g.sep),
        "/help ".to_string(),
    ];
    let room = (area.width as usize).saturating_sub(left_w + 2);
    if let Some(hints) = full_hints
        .iter()
        .find(|h| markdown::display_width(h) <= room)
    {
        let gap = (area.width as usize).saturating_sub(left_w + markdown::display_width(hints));
        if gap > 0 {
            left_spans.push(Span::styled(
                " ".repeat(gap),
                Style::default().bg(theme::BG_CHROME),
            ));
        }
        left_spans.push(Span::styled(
            hints.clone(),
            Style::default().fg(theme::TEXT_MUTED).bg(theme::BG_CHROME),
        ));
    }

    let bg_fill = Block::default().style(Style::default().bg(theme::BG_CHROME));
    frame.render_widget(bg_fill, area);
    frame.render_widget(
        Paragraph::new(Line::from(left_spans)).style(Style::default().bg(theme::BG_CHROME)),
        area,
    );
}

fn draw_popup(frame: &mut Frame, composer_area: Rect, popup: &CompletionPopup, g: Glyphs) {
    let items: Vec<(String, String)> = match popup {
        CompletionPopup::Slash { matches, .. } => matches
            .iter()
            .take(8)
            .map(|&i| {
                let c = SLASH_COMMANDS[i];
                let name = if c.args.is_empty() {
                    c.name.to_string()
                } else {
                    format!("{} {}", c.name, c.args)
                };
                (name, c.description.to_string())
            })
            .collect(),
        CompletionPopup::Mention { matches, .. } => matches
            .iter()
            .take(8)
            .map(|p| (format!("@{p}"), "workspace file".to_string()))
            .collect(),
    };
    if items.is_empty() {
        return;
    }
    let selected = match popup {
        CompletionPopup::Slash { selected, .. } | CompletionPopup::Mention { selected, .. } => {
            *selected
        }
    };
    let h = (items.len() as u16 + 2).min(composer_area.y);
    if h < 3 {
        return;
    }
    let w = composer_area.width.min(78);
    let area = Rect {
        x: composer_area.x,
        y: composer_area.y.saturating_sub(h),
        width: w,
        height: h,
    };
    frame.render_widget(Clear, area);
    let is_mention = matches!(popup, CompletionPopup::Mention { .. });
    let name_col = if is_mention {
        inner_name_width(w, 16).clamp(24, 52)
    } else {
        26
    };
    let title = match popup {
        CompletionPopup::Slash { .. } => " Commands (Tab/Enter pick) ".to_string(),
        CompletionPopup::Mention { .. } => " Files (Tab/Enter insert) ".to_string(),
    };
    let block = styled_block(title, theme::BORDER_FOCUS, theme::BG_SURFACE, g);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let lines: Vec<Line<'static>> = items
        .into_iter()
        .enumerate()
        .map(|(i, (name, desc))| {
            let active = i == selected;
            let bg = if active {
                theme::BG_ACTIVE
            } else {
                theme::BG_SURFACE
            };
            let desc_budget = (inner.width as usize).saturating_sub(name_col + 4);
            Line::from(vec![
                Span::styled(
                    if active { g.active_mark } else { "  " },
                    Style::default().fg(theme::ACCENT).bg(bg),
                ),
                Span::styled(
                    format!("{:<width$}  ", g.clip(&name, name_col), width = name_col),
                    Style::default()
                        .fg(if active {
                            theme::TEXT_PRIMARY
                        } else {
                            theme::INFO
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
                    Style::default().fg(theme::TEXT_SECONDARY).bg(bg),
                ),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_approval_modal(frame: &mut Frame, full: Rect, approval: &ApprovalModal, g: Glyphs) {
    let w = full.width.saturating_sub(6).clamp(40, 96);
    let h = full.height.saturating_sub(4).clamp(12, 28);
    let area = centered_rect(full, w, h);
    frame.render_widget(Clear, area);

    let raw_title = match &approval.request.kind {
        ApprovalKind::Diff { tool_name, preview } => format!(
            " Approval{}{tool_name}{}{} (+{} -{}) ",
            g.sep, g.sep, preview.display_path, preview.additions, preview.deletions
        ),
        ApprovalKind::ToolExecution { tool_name, .. } => {
            format!(" Approval{}{tool_name} ", g.sep)
        }
        ApprovalKind::RecoveredToolBatch { .. } => {
            format!(" Approval{}Recovered tool proposals ", g.sep)
        }
    };
    let title = g.clip(&raw_title, w.saturating_sub(4) as usize);

    let block = styled_block(title, theme::WARN, theme::BG_SURFACE, g);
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
                .fg(theme::TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD);
            let mut v = markdown::wrap_plain_spans(
                vec![Span::styled(summary.clone(), sum_style)],
                body_width,
                "",
                sum_style,
            );
            v.push(Line::default());
            let arg_style = Style::default().fg(theme::TEXT_SECONDARY);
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
            let warn_style = Style::default().fg(theme::WARN);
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
    let max_scroll = body_lines.len().saturating_sub(view_h);
    let scroll = approval.diff_scroll.min(max_scroll);
    let slice = body_lines[scroll..(scroll + view_h).min(body_lines.len())].to_vec();
    frame.render_widget(
        Paragraph::new(slice).style(Style::default().bg(theme::BG_DEEP)),
        sections[0],
    );

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            g.rule.repeat(sections[1].width as usize),
            Style::default().fg(theme::BORDER),
        ))),
        sections[1],
    );

    let options = [
        "[y] Approve once",
        "[s] Approve for session",
        "[n] Reject",
        "[r] Reject with reason",
    ];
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
                        theme::BG_DEEP
                    } else if i == 0 || i == 1 {
                        theme::OK
                    } else {
                        theme::ERR
                    })
                    .bg(if active {
                        theme::ACCENT
                    } else {
                        theme::BG_SURFACE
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
            Span::styled(" Reason: ", Style::default().fg(theme::WARN)),
            Span::styled(
                format!("{}{}", approval.reason, g.stream_cursor),
                Style::default().fg(theme::TEXT_PRIMARY),
            ),
        ]));
    }
    frame.render_widget(Paragraph::new(opt_lines), sections[2]);
}

fn draw_modal(frame: &mut Frame, full: Rect, modal: &ModalState, g: Glyphs) {
    let w = full.width.saturating_sub(4).clamp(36, 86);
    let h = match modal {
        ModalState::Help => full.height.saturating_sub(3).clamp(12, 29),
        _ => full.height.saturating_sub(4).clamp(10, 22),
    };
    let area = centered_rect(full, w, h);
    frame.render_widget(Clear, area);

    match modal {
        ModalState::Help => {
            let block = styled_block(
                format!(" Quench TUI{}Help (Esc close) ", g.sep),
                theme::BORDER_FOCUS,
                theme::BG_SURFACE,
                g,
            );
            let inner = block.inner(area);
            frame.render_widget(block, area);
            let mut lines = vec![
                Line::from(Span::styled(
                    "Keyboard shortcuts",
                    Style::default()
                        .fg(theme::ACCENT)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from("  Enter         Send / accept   Alt+Enter  Newline   Tab  Complete"),
                Line::from("  Shift+Tab     Cycle perm      Ctrl+O     Tools     Ctrl+T  Thinking"),
                Line::from(
                    "  Ctrl+G        Checklist/Agent PgUp/PgDn  Scroll    Ctrl+C  Stop/Quit",
                ),
                Line::default(),
                Line::from(Span::styled(
                    "Slash commands",
                    Style::default()
                        .fg(theme::INFO)
                        .add_modifier(Modifier::BOLD),
                )),
            ];
            let cmd_col = 36usize
                .min((inner.width as usize).saturating_sub(18))
                .max(20);
            for cmd in SLASH_COMMANDS {
                let full_cmd = if cmd.args.is_empty() {
                    cmd.name.to_string()
                } else {
                    format!("{} {}", cmd.name, cmd.args)
                };
                lines.push(Line::from(vec![
                    Span::styled(
                        format!(
                            "  {:<width$}  ",
                            g.clip(&full_cmd, cmd_col),
                            width = cmd_col
                        ),
                        Style::default().fg(theme::TEXT_PRIMARY),
                    ),
                    Span::styled(cmd.description, Style::default().fg(theme::TEXT_SECONDARY)),
                ]));
            }
            frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        }
        ModalState::ModelPicker {
            items,
            filter,
            selected,
        } => {
            let block = styled_block(
                format!(" Switch Model / Provider (Enter select{}Esc close) ", g.sep),
                theme::BORDER_FOCUS,
                theme::BG_SURFACE,
                g,
            );
            let inner = block.inner(area);
            frame.render_widget(block, area);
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
            let mut lines = vec![Line::from(vec![
                Span::styled(" Filter: ", Style::default().fg(theme::TEXT_MUTED)),
                Span::styled(
                    format!("{filter}{}", g.stream_cursor),
                    Style::default().fg(theme::INFO),
                ),
            ])];
            lines.push(Line::from(Span::styled(
                g.rule.repeat(inner.width as usize),
                Style::default().fg(theme::BORDER),
            )));
            let max_rows = inner.height.saturating_sub(2) as usize;
            let start = selected.saturating_sub(max_rows.saturating_sub(1));
            for (pos, (_, item)) in filtered.iter().enumerate().skip(start).take(max_rows) {
                let active = pos == *selected;
                let bg = if active {
                    theme::BG_ACTIVE
                } else {
                    theme::BG_SURFACE
                };
                lines.push(Line::from(vec![
                    Span::styled(
                        if item.is_current {
                            format!(" {} ", g.dot_ready)
                        } else {
                            "   ".to_string()
                        },
                        Style::default().fg(theme::OK).bg(bg),
                    ),
                    Span::styled(
                        g.clip(&item.model, 36),
                        Style::default()
                            .fg(theme::TEXT_PRIMARY)
                            .bg(bg)
                            .add_modifier(if active {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                    Span::styled(
                        format!("  {}", item.profile_name),
                        Style::default().fg(theme::TEXT_MUTED).bg(bg),
                    ),
                ]));
            }
            if filtered.is_empty() {
                lines.push(Line::from(Span::styled(
                    "  No matching models.",
                    Style::default().fg(theme::TEXT_MUTED),
                )));
            }
            frame.render_widget(Paragraph::new(lines), inner);
        }
        ModalState::SessionPicker {
            items,
            filter,
            selected,
        } => {
            let block = styled_block(
                format!(" Resume Session (Enter open{}Esc close) ", g.sep),
                theme::BORDER_FOCUS,
                theme::BG_SURFACE,
                g,
            );
            let inner = block.inner(area);
            frame.render_widget(block, area);
            let q = filter.to_lowercase();
            let filtered: Vec<_> = items
                .iter()
                .filter(|s| {
                    q.is_empty()
                        || s.title.to_lowercase().contains(&q)
                        || s.id.as_str().to_lowercase().contains(&q)
                })
                .collect();
            let mut lines = vec![Line::from(vec![
                Span::styled(" Filter: ", Style::default().fg(theme::TEXT_MUTED)),
                Span::styled(
                    format!("{filter}{}", g.stream_cursor),
                    Style::default().fg(theme::INFO),
                ),
            ])];
            lines.push(Line::from(Span::styled(
                g.rule.repeat(inner.width as usize),
                Style::default().fg(theme::BORDER),
            )));
            let max_rows = inner.height.saturating_sub(2) as usize;
            let start = selected.saturating_sub(max_rows.saturating_sub(1));
            for (pos, item) in filtered.iter().enumerate().skip(start).take(max_rows) {
                let active = pos == *selected;
                let bg = if active {
                    theme::BG_ACTIVE
                } else {
                    theme::BG_SURFACE
                };
                lines.push(Line::from(vec![
                    Span::styled(
                        if active { g.active_mark } else { "  " },
                        Style::default().fg(theme::ACCENT).bg(bg),
                    ),
                    Span::styled(
                        format!("{:<32}", g.clip(&item.title, 31)),
                        Style::default().fg(theme::TEXT_PRIMARY).bg(bg),
                    ),
                    Span::styled(
                        format!("  {}{}{}", item.id.as_str(), g.sep, item.model),
                        Style::default().fg(theme::TEXT_MUTED).bg(bg),
                    ),
                ]));
            }
            if filtered.is_empty() {
                lines.push(Line::from(Span::styled(
                    "  No matching saved sessions.",
                    Style::default().fg(theme::TEXT_MUTED),
                )));
            }
            frame.render_widget(Paragraph::new(lines), inner);
        }
        ModalState::Info { title, lines } => {
            let block = styled_block(
                format!(" {title} (Esc close) "),
                theme::BORDER_FOCUS,
                theme::BG_SURFACE,
                g,
            );
            let inner = block.inner(area);
            frame.render_widget(block, area);
            let content: Vec<Line<'static>> = lines
                .iter()
                .map(|l| Line::from(Span::raw(l.clone())))
                .collect();
            frame.render_widget(
                Paragraph::new(content)
                    .wrap(Wrap { trim: false })
                    .alignment(Alignment::Left),
                inner,
            );
        }
    }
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
}
