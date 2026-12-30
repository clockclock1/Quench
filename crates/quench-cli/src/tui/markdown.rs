//! Terminal Markdown and unified-diff renderer with CJK-aware line wrapping.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

use super::glyphs::Glyphs;
use super::theme;

/// Renders a Markdown document into styled Ratatui lines wrapped to `max_width` columns
/// using Unicode glyphs (kept as a convenience helper for tests).
#[cfg(test)]
pub fn render_markdown(source: &str, max_width: usize) -> Vec<Line<'static>> {
    render_markdown_with_glyphs(source, max_width, Glyphs::unicode())
}

/// Renders a Markdown document into styled Ratatui lines using `glyphs`.
pub fn render_markdown_with_glyphs(
    source: &str,
    max_width: usize,
    glyphs: Glyphs,
) -> Vec<Line<'static>> {
    let width = max_width.max(8);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut in_code = false;
    let mut code_lang = String::new();
    let rule = glyphs.rule;
    let vbar = glyphs.vbar;

    for raw in source.split('\n') {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim_start();

        if let Some(rest) = trimmed.strip_prefix("```") {
            if !in_code {
                in_code = true;
                code_lang = rest.trim().to_string();
                let header = if code_lang.is_empty() {
                    format!("{rule}{rule}{rule} code ")
                } else {
                    format!("{rule}{rule}{rule} {} ", code_lang)
                };
                let fill = rule.repeat(width.saturating_sub(display_width(&header)).min(80));
                lines.push(Line::from(Span::styled(
                    format!("{header}{fill}"),
                    Style::default()
                        .fg(theme::text_muted())
                        .bg(theme::bg_deep()),
                )));
            } else {
                in_code = false;
                code_lang.clear();
                lines.push(Line::from(Span::styled(
                    rule.repeat(width.min(80)),
                    Style::default().fg(theme::border()).bg(theme::bg_deep()),
                )));
            }
            continue;
        }

        if in_code {
            let code_style = Style::default()
                .fg(theme::text_primary())
                .bg(theme::bg_deep());
            let wrapped = wrap_plain_spans(
                vec![Span::styled(format!(" {line}"), code_style)],
                width,
                " ",
                code_style,
            );
            lines.extend(wrapped);
            continue;
        }

        // Horizontal rule.
        if is_horizontal_rule(trimmed) {
            lines.push(Line::from(Span::styled(
                rule.repeat(width.min(72)),
                Style::default().fg(theme::border()),
            )));
            continue;
        }

        // Headings.
        if let Some((level, body)) = parse_heading(trimmed) {
            let color = match level {
                1 => theme::accent(),
                2 => theme::info(),
                _ => theme::text_primary(),
            };
            let style = Style::default().fg(color).add_modifier(Modifier::BOLD);
            let prefix = match level {
                1 => glyphs.h1_prefix,
                2 => glyphs.h2_prefix,
                _ => glyphs.h3_prefix,
            };
            let cont = " ".repeat(display_width(prefix));
            let mut spans = vec![Span::styled(prefix.to_string(), style)];
            spans.extend(parse_inline(body, style));
            lines.extend(wrap_plain_spans(spans, width, &cont, style));
            continue;
        }

        // Blockquotes.
        if let Some(body) = trimmed
            .strip_prefix("> ")
            .or_else(|| trimmed.strip_prefix('>'))
        {
            let base = Style::default()
                .fg(theme::text_secondary())
                .add_modifier(Modifier::ITALIC);
            let q_prefix = format!("{vbar} ");
            let mut spans = vec![Span::styled(
                q_prefix.clone(),
                Style::default().fg(theme::border_focus()),
            )];
            spans.extend(parse_inline(body.trim_start(), base));
            lines.extend(wrap_plain_spans(spans, width, &q_prefix, base));
            continue;
        }

        // Pipe tables (lightweight readable alignment).
        if trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.len() >= 3 {
            let is_sep = trimmed.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '));
            let style = if is_sep {
                Style::default().fg(theme::border())
            } else {
                Style::default().fg(theme::text_primary())
            };
            let spans = if is_sep {
                vec![Span::styled(
                    rule.repeat(width.min(trimmed.chars().count())),
                    style,
                )]
            } else {
                parse_inline(trimmed, style)
            };
            lines.extend(wrap_plain_spans(spans, width, "", style));
            continue;
        }

        // Bullet / numbered lists.
        if let Some((indent, bullet, body)) = parse_list_item(line, glyphs.bullet) {
            let base = Style::default().fg(theme::text_primary());
            let mut spans = vec![
                Span::raw(indent.to_string()),
                Span::styled(
                    bullet.clone(),
                    Style::default()
                        .fg(theme::accent())
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            spans.extend(parse_inline(body, base));
            let cont = " ".repeat(display_width(indent) + display_width(&bullet));
            lines.extend(wrap_plain_spans(spans, width, &cont, base));
            continue;
        }

        if trimmed.is_empty() {
            lines.push(Line::default());
            continue;
        }

        let base = Style::default().fg(theme::text_primary());
        let spans = parse_inline(line, base);
        lines.extend(wrap_plain_spans(spans, width, "", base));
    }

    if in_code {
        lines.push(Line::from(Span::styled(
            rule.repeat(width.min(80)),
            Style::default().fg(theme::border()).bg(theme::bg_deep()),
        )));
    }
    lines
}

/// Renders a unified diff into colorized Ratatui lines.
pub fn render_diff(unified_diff: &str) -> Vec<Line<'static>> {
    let body = unified_diff.trim_end_matches('\n');
    if body.trim().is_empty() {
        return vec![Line::from(Span::styled(
            "  (no changes)",
            Style::default().fg(theme::text_muted()),
        ))];
    }
    body.split('\n')
        .map(|line| {
            let line = line.trim_end_matches('\r');
            if line.starts_with("+++") || line.starts_with("---") {
                Line::from(Span::styled(
                    line.to_string(),
                    Style::default()
                        .fg(theme::text_secondary())
                        .add_modifier(Modifier::BOLD),
                ))
            } else if line.starts_with("@@") {
                Line::from(Span::styled(
                    line.to_string(),
                    Style::default().fg(theme::info()),
                ))
            } else if line.starts_with('+') {
                Line::from(Span::styled(
                    line.to_string(),
                    Style::default().fg(theme::ok()).bg(theme::bg_diff_add()),
                ))
            } else if line.starts_with('-') {
                Line::from(Span::styled(
                    line.to_string(),
                    Style::default().fg(theme::err()).bg(theme::bg_diff_del()),
                ))
            } else if line.starts_with("diff ") || line.starts_with("index ") {
                Line::from(Span::styled(
                    line.to_string(),
                    Style::default().fg(theme::text_muted()),
                ))
            } else {
                Line::from(Span::styled(
                    line.to_string(),
                    Style::default().fg(theme::text_secondary()),
                ))
            }
        })
        .collect()
}

/// Returns the terminal cell display width of a string (CJK = 2 cells).
pub fn display_width(text: &str) -> usize {
    text.chars().map(|ch| ch.width().unwrap_or(0)).sum()
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let mut count = 0usize;
    let mut marker = None;
    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if matches!(ch, '-' | '*' | '_') {
            if let Some(m) = marker {
                if m != ch {
                    return false;
                }
            } else {
                marker = Some(ch);
            }
            count += 1;
        } else {
            return false;
        }
    }
    count >= 3
}

fn parse_heading(trimmed: &str) -> Option<(usize, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = trimmed.get(hashes..)?;
    rest.strip_prefix(' ').map(|body| (hashes, body))
}

fn parse_list_item<'a>(line: &'a str, bullet: &str) -> Option<(&'a str, String, &'a str)> {
    let leading = line.len() - line.trim_start().len();
    let indent = &line[..leading];
    let trimmed = &line[leading..];
    if let Some(body) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
    {
        return Some((indent, bullet.to_string(), body));
    }
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 && digits <= 4 {
        let rest = &trimmed[digits..];
        if let Some(body) = rest.strip_prefix(". ") {
            return Some((indent, format!("{}. ", &trimmed[..digits]), body));
        }
    }
    None
}

fn parse_inline(text: &str, base: Style) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut buf = String::new();
    let mut chars = text.chars().peekable();
    let mut bold = false;
    let mut italic = false;

    let flush = |buf: &mut String, spans: &mut Vec<Span<'static>>, bold: bool, italic: bool| {
        if buf.is_empty() {
            return;
        }
        let mut style = base;
        if bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        if italic {
            style = style.add_modifier(Modifier::ITALIC);
        }
        spans.push(Span::styled(std::mem::take(buf), style));
    };

    while let Some(ch) = chars.next() {
        if ch == '`' {
            flush(&mut buf, &mut spans, bold, italic);
            let mut code = String::new();
            let mut closed = false;
            for next in chars.by_ref() {
                if next == '`' {
                    closed = true;
                    break;
                }
                code.push(next);
            }
            if closed {
                spans.push(Span::styled(
                    code,
                    Style::default().fg(theme::info()).bg(theme::bg_deep()),
                ));
            } else {
                buf.push('`');
                buf.push_str(&code);
            }
            continue;
        }
        if ch == '*' && chars.peek() == Some(&'*') {
            chars.next();
            flush(&mut buf, &mut spans, bold, italic);
            bold = !bold;
            continue;
        }
        if ch == '*' && chars.peek().is_some_and(|c| !c.is_whitespace() || italic) {
            flush(&mut buf, &mut spans, bold, italic);
            italic = !italic;
            continue;
        }
        if ch == '[' {
            let mut look = chars.clone();
            let mut label = String::new();
            let mut found_close = false;
            for c in look.by_ref() {
                if c == ']' {
                    found_close = true;
                    break;
                }
                if c == '\n' {
                    break;
                }
                label.push(c);
            }
            if found_close && look.peek() == Some(&'(') {
                look.next();
                let mut url = String::new();
                let mut depth = 1usize;
                let mut url_closed = false;
                for c in look.by_ref() {
                    if c == '(' {
                        depth += 1;
                        url.push(c);
                    } else if c == ')' {
                        depth -= 1;
                        if depth == 0 {
                            url_closed = true;
                            break;
                        }
                        url.push(c);
                    } else if c == '\n' {
                        break;
                    } else {
                        url.push(c);
                    }
                }
                if url_closed && !label.is_empty() {
                    flush(&mut buf, &mut spans, bold, italic);
                    let mut link_style = Style::default()
                        .fg(theme::info())
                        .add_modifier(Modifier::UNDERLINED);
                    if bold {
                        link_style = link_style.add_modifier(Modifier::BOLD);
                    }
                    spans.push(Span::styled(label, link_style));
                    chars = look;
                    continue;
                }
            }
        }
        buf.push(ch);
    }
    flush(&mut buf, &mut spans, bold, italic);
    spans
}

/// Trims trailing sentence punctuation from a bare URL token.
fn trim_url_trailing(raw: &str) -> &str {
    let mut s = raw;
    while let Some(last) = s.chars().next_back() {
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
                | '）'
                | '"'
                | '\''
                | '`'
                | '>'
        ) || (last == ')' && s.matches('(').count() < s.matches(')').count())
            || (last == ']' && s.matches('[').count() < s.matches(']').count());
        if strip {
            s = &s[..s.len() - last.len_utf8()];
        } else {
            break;
        }
    }
    s
}

/// Finds bare `http://` / `https://` URLs inside `text` as `(col_start, col_end, validated_url)`.
pub fn find_urls_in_line(text: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut search = 0usize;
    while search < text.len() {
        let rest = &text[search..];
        let next_http = rest.find("http://");
        let next_https = rest.find("https://");
        let rel = match (next_http, next_https) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => break,
        };
        let byte_start = search + rel;
        let tail = &text[byte_start..];
        let byte_end_rel = tail
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '<' | '"' | '\'' | '`' | '，' | '。' | '；' | '）')
            })
            .unwrap_or(tail.len());
        let cleaned = trim_url_trailing(&tail[..byte_end_rel]);
        if let Some(valid) = quench_core::browser::explicit_web_link(cleaned) {
            let col_start = display_width(&text[..byte_start]);
            let col_end = col_start + display_width(cleaned);
            out.push((col_start, col_end, valid));
        }
        search = byte_start + cleaned.len().max(7);
    }
    out
}

/// Extracts `(label, validated_url)` pairs from inline Markdown `[label](url)` links.
pub fn extract_markdown_links(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '[' {
            continue;
        }
        let mut look = chars.clone();
        let mut label = String::new();
        let mut found_close = false;
        for c in look.by_ref() {
            if c == ']' {
                found_close = true;
                break;
            }
            if c == '\n' {
                break;
            }
            label.push(c);
        }
        if !found_close || look.peek() != Some(&'(') {
            continue;
        }
        look.next();
        let mut url = String::new();
        let mut depth = 1usize;
        let mut url_closed = false;
        for c in look.by_ref() {
            if c == '(' {
                depth += 1;
                url.push(c);
            } else if c == ')' {
                depth -= 1;
                if depth == 0 {
                    url_closed = true;
                    break;
                }
                url.push(c);
            } else if c == '\n' {
                break;
            } else {
                url.push(c);
            }
        }
        if url_closed
            && !label.is_empty()
            && let Some(valid) = quench_core::browser::explicit_web_link(url.trim())
        {
            out.push((label, valid));
            chars = look;
        }
    }
    out
}

/// Converts Markdown text into clean readable plain text (preserving code content and labels).
pub fn strip_markdown_to_plain(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut in_fence: Option<(char, usize)> = None;

    for segment in md.split_inclusive('\n') {
        let has_nl = segment.ends_with('\n');
        let line_no_nl = segment
            .strip_suffix("\r\n")
            .or_else(|| segment.strip_suffix('\n'))
            .unwrap_or(segment);
        let trimmed = line_no_nl.trim_start();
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
            out.push_str(line_no_nl);
            if has_nl {
                out.push('\n');
            }
            continue;
        }
        if trimmed.len() >= 3
            && trimmed
                .chars()
                .all(|c| matches!(c, '-' | '*' | '_' | ' ' | '\t'))
            && trimmed.chars().any(|c| matches!(c, '-' | '*' | '_'))
        {
            continue;
        }
        let mut content = trimmed;
        while let Some(after) = content.strip_prefix('>') {
            content = after.strip_prefix(' ').unwrap_or(after);
        }
        let hash_n = content.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hash_n) && content.as_bytes().get(hash_n) == Some(&b' ') {
            content = &content[hash_n + 1..];
        }
        let bytes = content.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'!'
                && bytes.get(i + 1) == Some(&b'[')
                && let Some(close_br) = content[i + 2..].find(']')
            {
                let alt_start = i + 2;
                let alt_end = alt_start + close_br;
                if bytes.get(alt_end + 1) == Some(&b'(')
                    && let Some(close_p) = content[alt_end + 2..].find(')')
                {
                    out.push_str(&content[alt_start..alt_end]);
                    i = alt_end + 2 + close_p + 1;
                    continue;
                }
            }
            if bytes[i] == b'['
                && let Some(close_br) = content[i + 1..].find(']')
            {
                let label_start = i + 1;
                let label_end = label_start + close_br;
                if bytes.get(label_end + 1) == Some(&b'(')
                    && let Some(close_p) = content[label_end + 2..].find(')')
                {
                    for ch in content[label_start..label_end].chars() {
                        if ch != '`' {
                            out.push(ch);
                        }
                    }
                    i = label_end + 2 + close_p + 1;
                    continue;
                }
            }
            if bytes[i] == b'`' || bytes[i] == b'*' {
                i += 1;
                continue;
            }
            if (bytes[i] == b'_' && bytes.get(i + 1) == Some(&b'_'))
                || (bytes[i] == b'~' && bytes.get(i + 1) == Some(&b'~'))
            {
                i += 2;
                continue;
            }
            let Some(ch) = content[i..].chars().next() else {
                break;
            };
            out.push(ch);
            i += ch.len_utf8();
        }
        if has_nl {
            out.push('\n');
        }
    }
    out.trim().to_string()
}

/// Wraps styled spans into lines fitting within `max_width` terminal cells.
///
/// Keeps ASCII/Latin words, numbers, and punctuation intact across line breaks whenever a
/// token fits on the next line, while breaking CJK characters cleanly per display cell and
/// hard-wrapping individual oversized tokens (such as long file paths or hashes).
pub fn wrap_plain_spans(
    spans: Vec<Span<'static>>,
    max_width: usize,
    continuation_indent: &str,
    cont_style: Style,
) -> Vec<Line<'static>> {
    let limit = max_width.max(8);
    let cont_width = display_width(continuation_indent).min(limit.saturating_sub(2));
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut col = 0usize;

    let push_newline =
        |out: &mut Vec<Line<'static>>, current: &mut Vec<Span<'static>>, col: &mut usize| {
            out.push(Line::from(std::mem::take(current)));
            if cont_width > 0 {
                current.push(Span::styled(continuation_indent.to_string(), cont_style));
                *col = cont_width;
            } else {
                *col = 0;
            }
        };

    let append_styled = |current: &mut Vec<Span<'static>>, text: &str, style: Style| {
        if text.is_empty() {
            return;
        }
        if let Some(last) = current.last_mut()
            && last.style == style
        {
            last.content.to_mut().push_str(text);
        } else {
            current.push(Span::styled(text.to_string(), style));
        }
    };

    // Group contiguous characters into wrappable atoms:
    // - CJK / wide chars are individual atoms (may break anywhere cleanly)
    // - ASCII/Latin non-whitespace runs stay together as a single word atom
    // - Whitespace runs are separate atoms (trimmed when wrapping at line start)
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum AtomKind {
        Word,
        Space,
        Wide,
    }
    let classify = |ch: char| -> AtomKind {
        if ch.is_whitespace() {
            AtomKind::Space
        } else if ch.width().unwrap_or(0) >= 2 {
            AtomKind::Wide
        } else {
            AtomKind::Word
        }
    };

    let mut atoms: Vec<(AtomKind, String, Style, usize)> = Vec::new();
    for span in spans {
        let style = span.style;
        let mut chars = span.content.chars().peekable();
        while let Some(ch) = chars.next() {
            let kind = classify(ch);
            if kind == AtomKind::Wide {
                let w = ch.width().unwrap_or(0);
                let mut s = String::new();
                s.push(ch);
                atoms.push((kind, s, style, w));
                continue;
            }
            let mut s = String::new();
            let mut w = ch.width().unwrap_or(0);
            s.push(ch);
            while let Some(&next) = chars.peek() {
                if classify(next) != kind {
                    break;
                }
                s.push(next);
                w += next.width().unwrap_or(0);
                chars.next();
            }
            atoms.push((kind, s, style, w));
        }
    }

    for (kind, text, style, atom_w) in atoms {
        if kind == AtomKind::Space {
            if col == cont_width && !out.is_empty() {
                // Swallow leading spaces at wrapped continuation line starts.
                continue;
            }
            if col + atom_w > limit && col > cont_width {
                push_newline(&mut out, &mut current, &mut col);
                continue;
            }
            append_styled(&mut current, &text, style);
            col += atom_w;
            continue;
        }

        if col + atom_w <= limit {
            append_styled(&mut current, &text, style);
            col += atom_w;
            continue;
        }

        // Token fits cleanly on a fresh line: wrap before it instead of splitting mid-word.
        let fresh_cap = limit.saturating_sub(cont_width).max(1);
        if atom_w <= fresh_cap && col > cont_width {
            push_newline(&mut out, &mut current, &mut col);
            append_styled(&mut current, &text, style);
            col += atom_w;
            continue;
        }

        // Oversized single token (or narrow viewport): hard-wrap per character.
        let mut chunk = String::new();
        for ch in text.chars() {
            let w = ch.width().unwrap_or(0);
            if col + w > limit && col > cont_width {
                if !chunk.is_empty() {
                    append_styled(&mut current, &chunk, style);
                    chunk.clear();
                }
                push_newline(&mut out, &mut current, &mut col);
            }
            chunk.push(ch);
            col += w;
        }
        if !chunk.is_empty() {
            append_styled(&mut current, &chunk, style);
        }
    }

    if !current.is_empty() || out.is_empty() {
        out.push(Line::from(current));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_headings_code_blocks_lists_and_inline_styles() {
        let md = "# Title\n\nHello **world** with `code`.\n\n- item 1\n- item 2\n\n```rust\nfn main() {}\n```";
        let lines = render_markdown(md, 60);
        let text: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert!(text.iter().any(|l| l.contains("Title")));
        assert!(
            text.iter()
                .any(|l| l.contains("world") && l.contains("code"))
        );
        assert!(text.iter().any(|l| l.contains("• item 1")));
        assert!(text.iter().any(|l| l.contains("─── rust")));
        assert!(text.iter().any(|l| l.contains("fn main() {}")));
    }

    #[test]
    fn renders_cjk_wrapping_by_display_width() {
        let lines = render_markdown("中文宽度测试文本需要正确折行显示", 10);
        assert!(lines.len() >= 3);
        for line in &lines {
            let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            assert!(display_width(&text) <= 10, "overflowed line: {text}");
        }
    }

    #[test]
    fn wraps_ascii_words_without_mid_word_splits() {
        let style = Style::default();
        let lines = wrap_plain_spans(
            vec![Span::styled(
                "thin stroke #67c7c4 opacity .6 stroke-linecap round".to_string(),
                style,
            )],
            28,
            " | ",
            style,
        );
        let texts: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        for line in &texts {
            assert!(display_width(line) <= 28, "line overflowed: {line:?}");
        }
        assert!(
            texts.iter().any(|l| l.contains("opacity")),
            "expected 'opacity' intact without mid-word split: {texts:?}"
        );
        assert!(
            texts.iter().any(|l| l.contains("round")),
            "expected 'round' intact without mid-word split: {texts:?}"
        );
    }

    #[test]
    fn renders_diff_colors() {
        let lines = render_diff("--- a.rs\n+++ b.rs\n@@ -1 +1 @@\n-old\n+new\n ctx");
        assert_eq!(lines[0].spans[0].style.fg, Some(theme::text_secondary()));
        assert_eq!(lines[2].spans[0].style.fg, Some(theme::info()));
        assert_eq!(lines[3].spans[0].style.fg, Some(theme::err()));
        assert_eq!(lines[4].spans[0].style.fg, Some(theme::ok()));
        assert_eq!(lines[5].spans[0].style.fg, Some(theme::text_secondary()));
    }

    #[test]
    fn renders_inline_markdown_links_without_raw_brackets() {
        let lines = render_markdown("录制完成: [demo_run.mp4](demo_run.mp4)", 60);
        let text: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "录制完成: demo_run.mp4");
        assert!(
            lines[0]
                .spans
                .iter()
                .any(|s| s.content == "demo_run.mp4" && s.style.fg == Some(theme::info()))
        );
    }

    #[test]
    fn finds_bare_urls_and_markdown_links_safely() {
        let line = "访问 https://github.com/clockclock1/Quench，或 http://localhost:8080/api)。";
        let hits = find_urls_in_line(line);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].2, "https://github.com/clockclock1/Quench");
        assert_eq!(hits[1].2, "http://localhost:8080/api");

        // Unsafe schemes must be rejected.
        assert!(find_urls_in_line("javascript:alert(1) file:///etc/passwd").is_empty());

        let md = "查看 [官网](https://example.com/docs) 和 [坏链接](javascript:alert(1))";
        let links = extract_markdown_links(md);
        assert_eq!(
            links,
            vec![("官网".to_string(), "https://example.com/docs".to_string())]
        );
    }

    #[test]
    fn strip_markdown_to_plain_cleans_syntax_and_keeps_code_lines() {
        let md = "## 标题\n这是 **加粗** 和 `code`，详见 [文档](https://example.com)。\n```rust\nlet x = 1;\n```";
        let plain = strip_markdown_to_plain(md);
        assert!(plain.contains("标题"));
        assert!(!plain.contains("##"));
        assert!(plain.contains("这是 加粗 和 code，详见 文档。"));
        assert!(plain.contains("let x = 1;"));
        assert!(!plain.contains("```"));
    }
}
