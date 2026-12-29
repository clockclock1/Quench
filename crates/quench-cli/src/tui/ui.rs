//! Ratatui rendering layer for the Quench interactive TUI.

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};

use quench_core::{AgentMode, AgentState, ApprovalKind, PermissionMode, TodoStatus, WorkPhase};

use super::markdown;
use super::state::{
    ApprovalModal, CompletionPopup, ModalState, SLASH_COMMANDS, SidePanel, ToolCardStatus,
    TranscriptEntry, TuiState, agent_mode_label, permission_mode_label, thinking_level_label,
};
use super::theme;

/// Renders the entire TUI frame.
pub fn draw(frame: &mut Frame, state: &mut TuiState) {
    let area = frame.area();
    frame.render_widget(
        Block::default().style(
            Style::default()
                .bg(theme::BG_CANVAS)
                .fg(theme::TEXT_PRIMARY),
        ),
        area,
    );

    let input_height = composer_height(state, area.height);
    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(input_height),
            Constraint::Length(1),
        ])
        .split(area);

    draw_header(frame, root[0], state);

    let body_area = root[1];
    if state.side_panel != SidePanel::None && body_area.width >= 76 {
        let split = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(44), Constraint::Length(32)])
            .split(body_area);
        draw_transcript(frame, split[0], state);
        draw_side_panel(frame, split[1], state);
    } else {
        draw_transcript(frame, body_area, state);
    }

    draw_composer(frame, root[2], state);
    draw_status_bar(frame, root[3], state);

    // Floating completion popover anchored immediately above the composer.
    if state.modal.is_none()
        && state.approval.is_none()
        && let Some(popup) = state.popup.clone()
    {
        draw_popup(frame, root[2], &popup);
    }

    // Interactive overlays.
    if let Some(approval) = state.approval.clone() {
        draw_approval_modal(frame, area, &approval);
    } else if let Some(modal) = state.modal.clone() {
        draw_modal(frame, area, &modal);
    }
}

fn composer_height(state: &TuiState, total_height: u16) -> u16 {
    let line_count = state.composer.text.split('\n').count().max(1);
    let inner = line_count.clamp(1, 6) as u16;
    let max_allowed = total_height.saturating_sub(6).max(3);
    (inner + 2).min(max_allowed)
}

fn draw_header(frame: &mut Frame, area: Rect, state: &TuiState) {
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

    let mut spans = vec![
        Span::styled(
            format!(" QUENCH {} ", env!("CARGO_PKG_VERSION")),
            Style::default()
                .fg(theme::BG_DEEP)
                .bg(theme::ACCENT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            ws_name,
            Style::default()
                .fg(theme::TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · ", Style::default().fg(theme::TEXT_MUTED)),
        Span::styled(
            clip_chars(&state.session_title, 28),
            Style::default().fg(theme::TEXT_SECONDARY),
        ),
        Span::styled(" · ", Style::default().fg(theme::TEXT_MUTED)),
        Span::styled(
            clip_chars(&state.config.model, 32),
            Style::default().fg(theme::BORDER_FOCUS),
        ),
        Span::raw("  "),
        Span::styled(
            format!(" {} ", agent_mode_label(state.config.agent_mode)),
            Style::default()
                .fg(mode_color)
                .bg(theme::BG_SURFACE)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            format!(" {} ", permission_mode_label(state.config.permission_mode)),
            Style::default()
                .fg(perm_color)
                .bg(theme::BG_SURFACE)
                .add_modifier(Modifier::BOLD),
        ),
    ];

    if state.config.effective_thinking_level() != quench_core::ThinkingLevel::Off {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            format!(
                " think:{} ",
                thinking_level_label(state.config.effective_thinking_level())
            ),
            Style::default().fg(theme::INFO).bg(theme::BG_SURFACE),
        ));
    }

    let bar = Paragraph::new(Line::from(spans)).style(Style::default().bg(theme::BG_CHROME));
    frame.render_widget(bar, area);
}

fn draw_transcript(frame: &mut Frame, area: Rect, state: &mut TuiState) {
    let content_width = area.width.saturating_sub(3) as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();

    if state.transcript.is_empty() {
        lines.extend(welcome_lines(state, content_width));
    } else {
        for entry in &state.transcript {
            match entry {
                TranscriptEntry::User { text } => {
                    lines.push(Line::default());
                    for (idx, part) in text.split('\n').enumerate() {
                        let prefix = if idx == 0 { "▌ › " } else { "▌   " };
                        let p_style = Style::default()
                            .fg(theme::ACCENT)
                            .bg(theme::BG_SURFACE)
                            .add_modifier(Modifier::BOLD);
                        let t_style = Style::default()
                            .fg(theme::TEXT_PRIMARY)
                            .bg(theme::BG_SURFACE);
                        let mut spans = vec![Span::styled(prefix.to_string(), p_style)];
                        spans.push(Span::styled(part.to_string(), t_style));
                        lines.extend(markdown::wrap_plain_spans(
                            spans,
                            content_width,
                            "▌   ",
                            t_style,
                        ));
                    }
                    lines.push(Line::default());
                }
                TranscriptEntry::Reasoning { text, streaming } => {
                    let glyph = if *streaming {
                        state.spinner_glyph()
                    } else {
                        "◌"
                    };
                    if !state.expand_reasoning {
                        let chars = text.chars().count();
                        let label = if *streaming {
                            format!("{glyph} Thinking… ({chars} chars · Ctrl+T to expand)")
                        } else {
                            format!("◌ Thought ({chars} chars · Ctrl+T to expand)")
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
                        format!("{glyph} Thinking")
                    } else {
                        "◌ Thought".to_string()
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
                    for raw in text.split('\n') {
                        let spans = vec![
                            Span::styled("│ ", Style::default().fg(theme::BORDER)),
                            Span::styled(raw.trim_end_matches('\r').to_string(), r_style),
                        ];
                        lines.extend(markdown::wrap_plain_spans(
                            spans,
                            content_width,
                            "│ ",
                            r_style,
                        ));
                    }
                    lines.push(Line::default());
                }
                TranscriptEntry::Assistant { text, streaming } => {
                    let mut rendered = markdown::render_markdown(text, content_width);
                    if *streaming {
                        if let Some(last) = rendered.last_mut() {
                            last.spans
                                .push(Span::styled(" ▊", Style::default().fg(theme::ACCENT)));
                        }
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
                        ToolCardStatus::Succeeded => ("✓", theme::OK),
                        ToolCardStatus::Failed => ("✗", theme::ERR),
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
                            format!(" {}", args_summary),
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
                            for raw in output.lines().take(24) {
                                lines.push(Line::from(vec![
                                    Span::styled("   │ ", Style::default().fg(theme::BORDER)),
                                    Span::styled(
                                        raw.to_string(),
                                        Style::default().fg(theme::TEXT_SECONDARY),
                                    ),
                                ]));
                            }
                            if output.lines().count() > 24 {
                                lines.push(Line::from(Span::styled(
                                    format!("   │ … ({} more lines)", output.lines().count() - 24),
                                    Style::default().fg(theme::TEXT_MUTED),
                                )));
                            }
                        } else {
                            let one_line = output.split_whitespace().collect::<Vec<_>>().join(" ");
                            let preview = clip_chars(&one_line, content_width.saturating_sub(8));
                            lines.push(Line::from(vec![
                                Span::styled("   └ ", Style::default().fg(theme::BORDER)),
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
                        ("✓ applied", theme::OK)
                    } else {
                        ("✗ rejected", theme::ERR)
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
                        format!(" · {text}"),
                        Style::default().fg(theme::TEXT_MUTED),
                    )));
                }
                TranscriptEntry::Error { text } => {
                    lines.push(Line::from(vec![
                        Span::styled(
                            " ✗ error: ",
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
            format!(" ↻ {retry}"),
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
        let label = format!(" ↑ {} lines (End) ", state.scroll_from_bottom);
        let badge_w = (label.chars().count() as u16).min(area.width);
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

fn welcome_lines(state: &TuiState, width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    lines.push(Line::default());
    lines.push(Line::from(vec![
        Span::styled(
            "  ▌ ",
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
            " — Native Rust Coding Agent TUI",
            Style::default().fg(theme::TEXT_SECONDARY),
        ),
    ]));
    lines.push(Line::default());
    lines.push(Line::from(vec![
        Span::styled("    Workspace  ", Style::default().fg(theme::TEXT_MUTED)),
        Span::styled(
            clip_chars(
                &state.workspace.display().to_string(),
                width.saturating_sub(16),
            ),
            Style::default().fg(theme::TEXT_PRIMARY),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled("    Model      ", Style::default().fg(theme::TEXT_MUTED)),
        Span::styled(
            state.config.model.clone(),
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
            "    ⚠ No API key configured. Run /model or set QUENCH_API_KEY.",
            Style::default().fg(theme::WARN),
        )));
    }
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        "    Tips: type `/` for commands · `@` to attach file context · Shift+Tab permission · Ctrl+G todos · /help",
        Style::default().fg(theme::TEXT_MUTED),
    )));
    lines.push(Line::default());
    lines
}

fn draw_side_panel(frame: &mut Frame, area: Rect, state: &TuiState) {
    let title = match state.side_panel {
        SidePanel::Todos => {
            let (done, total) = state.todo_counts();
            format!(" Checklist ({done}/{total}) ")
        }
        SidePanel::Agents => format!(" Subagents ({}) ", state.work_runs.len()),
        SidePanel::None => return,
    };

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::BORDER))
        .style(
            Style::default()
                .bg(theme::BG_SURFACE)
                .fg(theme::TEXT_PRIMARY),
        );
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
                        TodoStatus::Completed => ("✓", theme::OK),
                        TodoStatus::InProgress => ("◉", theme::INFO),
                        TodoStatus::Pending => ("○", theme::TEXT_MUTED),
                        TodoStatus::Blocked => ("!", theme::WARN),
                        TodoStatus::Cancelled => ("×", theme::TEXT_MUTED),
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
                        Span::styled(format!("• {:?} ", run.phase), Style::default().fg(color)),
                        Span::styled(
                            clip_chars(&run.title, inner.width.saturating_sub(12) as usize),
                            Style::default().fg(theme::TEXT_PRIMARY),
                        ),
                    ]));
                    lines.push(Line::from(Span::styled(
                        format!(
                            "  steps {} · tools {}",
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

fn draw_composer(frame: &mut Frame, area: Rect, state: &TuiState) {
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
        " Queue follow-up (Ctrl+C to stop) "
    } else {
        " Message · / commands · @ files "
    };

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(theme::BG_DEEP).fg(theme::TEXT_PRIMARY));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let (cursor_line, cursor_col) = state.composer.cursor_line_col();
    let max_lines = inner.height.max(1) as usize;
    let raw_lines: Vec<&str> = state.composer.text.split('\n').collect();
    let start_line = if cursor_line >= max_lines {
        cursor_line + 1 - max_lines
    } else {
        0
    };

    let display_lines: Vec<Line<'static>> = if state.composer.text.is_empty() {
        vec![Line::from(vec![
            Span::styled(
                "› ",
                Style::default()
                    .fg(theme::ACCENT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "Ask Quench to inspect, edit, or run tests…",
                Style::default().fg(theme::TEXT_MUTED),
            ),
        ])]
    } else {
        raw_lines
            .iter()
            .enumerate()
            .skip(start_line)
            .take(max_lines)
            .map(|(i, text)| {
                let prefix = if i == 0 { "› " } else { "  " };
                Line::from(vec![
                    Span::styled(
                        prefix,
                        Style::default()
                            .fg(theme::ACCENT)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        (*text).to_string(),
                        Style::default().fg(theme::TEXT_PRIMARY),
                    ),
                ])
            })
            .collect()
    };

    frame.render_widget(Paragraph::new(display_lines), inner);

    if state.modal.is_none() && state.approval.is_none() && inner.width > 2 && inner.height > 0 {
        let visible_row = cursor_line.saturating_sub(start_line) as u16;
        let cx = inner.x + (2 + cursor_col as u16).min(inner.width.saturating_sub(1));
        let cy = inner.y + visible_row.min(inner.height.saturating_sub(1));
        frame.set_cursor_position((cx, cy));
    }
}

fn draw_status_bar(frame: &mut Frame, area: Rect, state: &TuiState) {
    let mut left_spans = Vec::new();
    if let Some(flash) = state.active_flash() {
        left_spans.push(Span::styled(
            format!(" {flash} "),
            Style::default().fg(theme::WARN),
        ));
    } else if state.is_busy() {
        let label = match state.agent_state {
            AgentState::Thinking => "thinking",
            AgentState::AwaitingApproval => "awaiting approval",
            AgentState::ExecutingTool => "running tool",
            AgentState::Cancelling => "cancelling",
            AgentState::Idle => "idle",
        };
        let elapsed = state
            .turn_started_at
            .map(|t| format!(" {:.1}s", t.elapsed().as_secs_f64()))
            .unwrap_or_default();
        left_spans.push(Span::styled(
            format!(" {} {label}{elapsed} ", state.spinner_glyph()),
            Style::default()
                .fg(theme::ACCENT)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        left_spans.push(Span::styled(" ● ready ", Style::default().fg(theme::OK)));
    }

    let pct = (state.context_ratio() * 100.0).round() as u32;
    let bar_cells = 8usize;
    let filled = ((state.context_ratio() * bar_cells as f64).round() as usize).min(bar_cells);
    let ctx_bar = format!("{}{}", "█".repeat(filled), "░".repeat(bar_cells - filled));
    let ctx_color = if pct >= 85 {
        theme::ERR
    } else if pct >= 65 {
        theme::WARN
    } else {
        theme::TEXT_SECONDARY
    };
    left_spans.push(Span::styled(
        format!(" ctx {ctx_bar} {pct}%"),
        Style::default().fg(ctx_color),
    ));

    if let Some(cost) = state.estimated_cost() {
        left_spans.push(Span::styled(
            format!(" · {cost}"),
            Style::default().fg(theme::TEXT_SECONDARY),
        ));
    }

    let (done, total) = state.todo_counts();
    if total > 0 {
        left_spans.push(Span::styled(
            format!(" · todos {done}/{total}"),
            Style::default().fg(theme::INFO),
        ));
    }
    if let Some(snap) = &state.last_snapshot_summary {
        left_spans.push(Span::styled(
            format!(" · Δ {snap}"),
            Style::default().fg(theme::TEXT_MUTED),
        ));
    }

    let hints = " Shift+Tab perm · Ctrl+O tools · Ctrl+T think · Ctrl+G todos · Ctrl+C stop";
    left_spans.push(Span::styled(hints, Style::default().fg(theme::TEXT_MUTED)));

    frame.render_widget(
        Paragraph::new(Line::from(left_spans)).style(Style::default().bg(theme::BG_CHROME)),
        area,
    );
}

fn draw_popup(frame: &mut Frame, composer_area: Rect, popup: &CompletionPopup) {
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
    let w = composer_area.width.min(72);
    let area = Rect {
        x: composer_area.x,
        y: composer_area.y.saturating_sub(h),
        width: w,
        height: h,
    };
    frame.render_widget(Clear, area);
    let title = match popup {
        CompletionPopup::Slash { .. } => " Commands (Tab/Enter to pick) ",
        CompletionPopup::Mention { .. } => " Files (Tab/Enter to insert) ",
    };
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::BORDER_FOCUS))
        .style(Style::default().bg(theme::BG_SURFACE));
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
            Line::from(vec![
                Span::styled(
                    if active { "▸ " } else { "  " },
                    Style::default().fg(theme::ACCENT).bg(bg),
                ),
                Span::styled(
                    format!("{:<24}", clip_chars(&name, 23)),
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
                    clip_chars(&desc, inner.width.saturating_sub(28) as usize),
                    Style::default().fg(theme::TEXT_SECONDARY).bg(bg),
                ),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_approval_modal(frame: &mut Frame, full: Rect, approval: &ApprovalModal) {
    let w = full.width.saturating_sub(6).clamp(40, 96);
    let h = full.height.saturating_sub(4).clamp(12, 28);
    let area = centered_rect(full, w, h);
    frame.render_widget(Clear, area);

    let title = match &approval.request.kind {
        ApprovalKind::Diff { tool_name, preview } => format!(
            " Approval · {tool_name} · {} (+{} -{}) ",
            preview.display_path, preview.additions, preview.deletions
        ),
        ApprovalKind::ToolExecution { tool_name, .. } => {
            format!(" Approval · {tool_name} ")
        }
        ApprovalKind::RecoveredToolBatch { .. } => {
            " Approval · Recovered tool proposals ".to_string()
        }
    };

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::WARN))
        .style(
            Style::default()
                .bg(theme::BG_SURFACE)
                .fg(theme::TEXT_PRIMARY),
        );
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

    let body_lines: Vec<Line<'static>> = match &approval.request.kind {
        ApprovalKind::Diff { preview, .. } => markdown::render_diff(&preview.unified_diff),
        ApprovalKind::ToolExecution {
            summary, arguments, ..
        } => {
            let mut v = vec![Line::from(Span::styled(
                summary.clone(),
                Style::default()
                    .fg(theme::TEXT_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            ))];
            v.push(Line::default());
            for line in serde_json::to_string_pretty(arguments)
                .unwrap_or_else(|_| arguments.to_string())
                .lines()
            {
                v.push(Line::from(Span::styled(
                    line.to_string(),
                    Style::default().fg(theme::TEXT_SECONDARY),
                )));
            }
            v
        }
        ApprovalKind::RecoveredToolBatch { proposals } => serde_json::to_string_pretty(proposals)
            .unwrap_or_else(|_| proposals.to_string())
            .lines()
            .map(|l| {
                Line::from(Span::styled(
                    l.to_string(),
                    Style::default().fg(theme::WARN),
                ))
            })
            .collect(),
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
            "─".repeat(sections[1].width as usize),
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
                format!(" {} {label}", if active { "▸" } else { " " }),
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
                format!("{}▊", approval.reason),
                Style::default().fg(theme::TEXT_PRIMARY),
            ),
        ]));
    }
    frame.render_widget(Paragraph::new(opt_lines), sections[2]);
}

fn draw_modal(frame: &mut Frame, full: Rect, modal: &ModalState) {
    let w = full.width.saturating_sub(6).clamp(36, 78);
    let h = full.height.saturating_sub(4).clamp(10, 22);
    let area = centered_rect(full, w, h);
    frame.render_widget(Clear, area);

    match modal {
        ModalState::Help => {
            let block = Block::default()
                .title(" Quench TUI · Help (Esc to close) ")
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(theme::BORDER_FOCUS))
                .style(
                    Style::default()
                        .bg(theme::BG_SURFACE)
                        .fg(theme::TEXT_PRIMARY),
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
                Line::from("  Enter         Send message / accept popup"),
                Line::from("  Alt+Enter     Insert newline (also Shift+Enter)"),
                Line::from("  Tab           Accept / or @ completion"),
                Line::from("  Shift+Tab     Cycle permission mode (Ask → Edits → Auto)"),
                Line::from("  Ctrl+O        Toggle expanded tool output"),
                Line::from("  Ctrl+T        Toggle reasoning / thinking blocks"),
                Line::from("  Ctrl+G        Toggle live checklist / subagents panel"),
                Line::from("  PgUp / PgDn   Scroll transcript (Home/End jump)"),
                Line::from("  Ctrl+C        Cancel active turn (press twice to quit)"),
                Line::default(),
                Line::from(Span::styled(
                    "Slash commands",
                    Style::default()
                        .fg(theme::INFO)
                        .add_modifier(Modifier::BOLD),
                )),
            ];
            for cmd in SLASH_COMMANDS {
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("  {:<22}", format!("{} {}", cmd.name, cmd.args)),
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
            let block = Block::default()
                .title(" Switch Model / Provider (Enter select · Esc close) ")
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(theme::BORDER_FOCUS))
                .style(
                    Style::default()
                        .bg(theme::BG_SURFACE)
                        .fg(theme::TEXT_PRIMARY),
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
                Span::styled(format!("{filter}▊"), Style::default().fg(theme::INFO)),
            ])];
            lines.push(Line::from(Span::styled(
                "─".repeat(inner.width as usize),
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
                        if item.is_current { " ● " } else { "   " },
                        Style::default().fg(theme::OK).bg(bg),
                    ),
                    Span::styled(
                        clip_chars(&item.model, 36),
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
            let block = Block::default()
                .title(" Resume Session (Enter open · Esc close) ")
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(theme::BORDER_FOCUS))
                .style(
                    Style::default()
                        .bg(theme::BG_SURFACE)
                        .fg(theme::TEXT_PRIMARY),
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
                Span::styled(format!("{filter}▊"), Style::default().fg(theme::INFO)),
            ])];
            lines.push(Line::from(Span::styled(
                "─".repeat(inner.width as usize),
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
                        if active { "▸ " } else { "  " },
                        Style::default().fg(theme::ACCENT).bg(bg),
                    ),
                    Span::styled(
                        format!("{:<32}", clip_chars(&item.title, 31)),
                        Style::default().fg(theme::TEXT_PRIMARY).bg(bg),
                    ),
                    Span::styled(
                        format!("  {} · {}", item.id.as_str(), item.model),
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
            let block = Block::default()
                .title(format!(" {title} (Esc to close) "))
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(theme::BORDER_FOCUS))
                .style(
                    Style::default()
                        .bg(theme::BG_SURFACE)
                        .fg(theme::TEXT_PRIMARY),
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

fn clip_chars(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if s.chars().count() <= max {
        return s.to_string();
    }
    let head: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{head}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use quench_core::{AgentConfig, AgentEvent, ApprovalRequest, SessionId};
    use quench_tools::DiffPreview;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn sample_state() -> TuiState {
        let tmp = std::env::temp_dir();
        TuiState::new(
            tmp.clone(),
            AgentConfig::new(tmp),
            Vec::new(),
            SessionId::generate(),
            "demo session".to_string(),
        )
    }

    #[test]
    fn renders_cleanly_at_small_and_standard_sizes() {
        for (w, h) in [(60, 20), (120, 36)] {
            let mut state = sample_state();
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|f| draw(f, &mut state)).unwrap();

            state.apply_event(AgentEvent::TextDelta {
                turn_id: 1,
                delta: "# Hello\n\nTesting **bold** and `code`.".into(),
            });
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
