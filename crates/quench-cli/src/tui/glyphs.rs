//! Terminal-safe glyph sets for modern Unicode terminals vs legacy Windows `conhost.exe`.
//!
//! Chinese Windows `conhost.exe` (`cmd.exe`) renders East Asian Ambiguous Width glyphs
//! (`·`, `…`, `█`, `░`, `●`, `╭`, `─`, `│`, `▌`, `✓`, `✗`, `▸`, `⠋`) as 2 columns wide
//! or tofu boxes while `unicode-width` counts them as 1 column — causing lines to wrap,
//! box borders to shatter, and the top header bar to scroll off-screen.

use ratatui::symbols::border::{PLAIN, ROUNDED, Set as BorderSet};

/// Symbol table selected at startup for the active terminal host.
#[derive(Debug, Clone, Copy)]
pub struct Glyphs {
    pub ascii: bool,
    pub border: BorderSet<'static>,
    pub sep: &'static str,
    pub ellipsis: &'static str,
    pub bar_fill: &'static str,
    pub bar_empty: &'static str,
    pub dot_ready: &'static str,
    pub prompt: &'static str,
    pub user_bar: &'static str,
    pub user_bar_cont: &'static str,
    pub rule: &'static str,
    pub vbar: &'static str,
    pub h1_prefix: &'static str,
    pub h2_prefix: &'static str,
    pub h3_prefix: &'static str,
    pub bullet: &'static str,
    pub tree_end: &'static str,
    pub check: &'static str,
    pub cross: &'static str,
    pub pending: &'static str,
    pub in_progress: &'static str,
    pub thought: &'static str,
    pub active_mark: &'static str,
    pub stream_cursor: &'static str,
    pub retry: &'static str,
    pub warn: &'static str,
    pub scroll_up: &'static str,
    pub delta: &'static str,
    pub arrow: &'static str,
    pub dash: &'static str,
    pub spinner: &'static [&'static str],
}

impl Glyphs {
    /// Detects the best glyph set for the current terminal.
    ///
    /// Set `QUENCH_ASCII=1` to force ASCII-safe glyphs, or `QUENCH_UNICODE=1` to force Unicode.
    pub fn detect() -> Self {
        if env_flag("QUENCH_ASCII") {
            return Self::ascii();
        }
        if env_flag("QUENCH_UNICODE") {
            return Self::unicode();
        }
        if is_legacy_windows_conhost() {
            Self::ascii()
        } else {
            Self::unicode()
        }
    }

    /// Strict 1-cell ASCII-safe glyphs for legacy Windows `cmd.exe` / `conhost.exe`.
    pub const fn ascii() -> Self {
        Self {
            ascii: true,
            border: ASCII_BORDER,
            sep: " | ",
            ellipsis: "...",
            bar_fill: "#",
            bar_empty: "-",
            dot_ready: "*",
            prompt: "> ",
            user_bar: "| ",
            user_bar_cont: "| ",
            rule: "-",
            vbar: "|",
            h1_prefix: "# ",
            h2_prefix: "## ",
            h3_prefix: "### ",
            bullet: "- ",
            tree_end: "   `- ",
            check: "+",
            cross: "x",
            pending: "o",
            in_progress: ">",
            thought: "~",
            active_mark: "> ",
            stream_cursor: "_",
            retry: "~",
            warn: "!",
            scroll_up: "^",
            delta: "d",
            arrow: "->",
            dash: "-",
            spinner: &["|", "/", "-", "\\"],
        }
    }

    /// Crisp Unicode glyphs for Windows Terminal, WezTerm, Alacritty, macOS, and Linux.
    pub const fn unicode() -> Self {
        Self {
            ascii: false,
            border: ROUNDED,
            sep: " · ",
            ellipsis: "…",
            bar_fill: "█",
            bar_empty: "░",
            dot_ready: "●",
            prompt: "› ",
            user_bar: "▌ ",
            user_bar_cont: "▌ ",
            rule: "─",
            vbar: "│",
            h1_prefix: "▌ ",
            h2_prefix: "▍ ",
            h3_prefix: "· ",
            bullet: "• ",
            tree_end: "   └ ",
            check: "✓",
            cross: "✗",
            pending: "○",
            in_progress: "◉",
            thought: "◌",
            active_mark: "▸ ",
            stream_cursor: "▊",
            retry: "↻",
            warn: "!",
            scroll_up: "↑",
            delta: "Δ",
            arrow: "→",
            dash: "—",
            spinner: &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"],
        }
    }

    /// Plain box-drawing set kept for reference if needed on UTF-8 modern consoles.
    #[allow(dead_code)]
    pub const fn plain_border() -> BorderSet<'static> {
        PLAIN
    }

    pub fn spinner_frame(self, tick: usize) -> &'static str {
        self.spinner[tick % self.spinner.len()]
    }

    /// Clips `text` to at most `max` terminal display columns using this terminal's ellipsis string.
    pub fn clip(self, text: &str, max: usize) -> String {
        use unicode_width::UnicodeWidthChar;
        if max == 0 {
            return String::new();
        }
        let total_w: usize = text.chars().map(|c| c.width().unwrap_or(0)).sum();
        if total_w <= max {
            return text.to_string();
        }
        let ell_w: usize = self.ellipsis.chars().map(|c| c.width().unwrap_or(0)).sum();
        if max <= ell_w {
            let mut out = String::new();
            let mut used = 0usize;
            for ch in text.chars() {
                let w = ch.width().unwrap_or(0);
                if used + w > max {
                    break;
                }
                out.push(ch);
                used += w;
            }
            return out;
        }
        let budget = max - ell_w;
        let mut out = String::new();
        let mut used = 0usize;
        for ch in text.chars() {
            let w = ch.width().unwrap_or(0);
            if used + w > budget {
                break;
            }
            out.push(ch);
            used += w;
        }
        out.push_str(self.ellipsis);
        out
    }
}

/// Pure ASCII box-drawing border set (guaranteed 1 cell wide on every console font).
pub const ASCII_BORDER: BorderSet<'static> = BorderSet {
    top_left: "+",
    top_right: "+",
    bottom_left: "+",
    bottom_right: "+",
    vertical_left: "|",
    vertical_right: "|",
    horizontal_top: "-",
    horizontal_bottom: "-",
};

/// Returns `true` when running inside legacy Windows `conhost.exe` (e.g. `cmd.exe`
/// or Windows PowerShell 5.1 launched outside Windows Terminal / modern emulators).
pub fn is_legacy_windows_conhost() -> bool {
    #[cfg(windows)]
    {
        std::env::var_os("WT_SESSION").is_none()
            && std::env::var_os("TERM_PROGRAM").is_none()
            && std::env::var_os("ALACRITTY_SOCKET").is_none()
            && std::env::var_os("WEZTERM_EXECUTABLE").is_none()
            && std::env::var_os("ConEmuPID").is_none()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Maps East Asian Ambiguous Width punctuation and symbols emitted by LLMs or tool output
/// to strict 1-column ASCII equivalents so Chinese Windows `conhost.exe` never desyncs cursor
/// coordinates with `ratatui` (CJK ideographs and kana keep their native 2-cell width).
pub fn sanitize_ambiguous_char(ch: char) -> Option<&'static str> {
    match ch {
        '\u{00A0}' | '\u{2007}' | '\u{202F}' => Some(" "),
        '—' | '–' | '―' | '−' | '─' | '━' | '═' => Some("-"),
        '‘' | '’' | '‚' | '‛' | '′' => Some("'"),
        '“' | '”' | '„' | '‟' | '″' => Some("\""),
        '…' => Some("."),
        '→' | '⇒' | '➜' | '▸' | '›' | '▶' => Some(">"),
        '←' | '⇐' | '◂' | '‹' | '◀' => Some("<"),
        '↑' => Some("^"),
        '↓' => Some("v"),
        '•' | '·' | '∙' | '◦' | '●' | '○' | '◉' | '◌' => Some("*"),
        '×' => Some("x"),
        '÷' => Some("/"),
        '±' | '≈' => Some("~"),
        '≠' => Some("!"),
        '≤' => Some("<"),
        '≥' => Some(">"),
        '✓' | '✔' => Some("+"),
        '✗' | '✘' => Some("x"),
        '│' | '┃' | '▌' | '▍' | '▎' | '▏' | '▊' | '█' | '║' => Some("|"),
        '░' | '▒' | '▓' => Some("-"),
        '§' => Some("S"),
        '°' => Some("o"),
        _ => None,
    }
}

/// Replaces any East Asian Ambiguous Width glyph in a rendered Ratatui buffer with its
/// 1-column ASCII equivalent when running in legacy Windows `conhost.exe`.
pub fn sanitize_buffer_for_ascii(buf: &mut ratatui::buffer::Buffer) {
    for cell in &mut buf.content {
        let sym = cell.symbol();
        if sym.is_ascii() {
            continue;
        }
        let mut chars = sym.chars();
        if let (Some(ch), None) = (chars.next(), chars.next())
            && let Some(repl) = sanitize_ambiguous_char(ch)
        {
            cell.set_symbol(repl);
        }
    }
}

fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_glyphs_are_strictly_single_byte_ascii() {
        let g = Glyphs::ascii();
        for s in [
            g.sep,
            g.ellipsis,
            g.bar_fill,
            g.bar_empty,
            g.dot_ready,
            g.prompt,
            g.user_bar,
            g.rule,
            g.vbar,
            g.h1_prefix,
            g.h2_prefix,
            g.h3_prefix,
            g.bullet,
            g.tree_end,
            g.check,
            g.cross,
            g.pending,
            g.in_progress,
            g.thought,
            g.active_mark,
            g.stream_cursor,
            g.retry,
            g.scroll_up,
            g.delta,
            g.arrow,
            g.dash,
            g.border.top_left,
            g.border.top_right,
            g.border.bottom_left,
            g.border.bottom_right,
            g.border.vertical_left,
            g.border.vertical_right,
            g.border.horizontal_top,
            g.border.horizontal_bottom,
        ] {
            assert!(s.is_ascii(), "non-ASCII glyph leaked: {s:?}");
        }
        for frame in g.spinner {
            assert!(frame.is_ascii() && frame.len() == 1);
        }
    }

    #[test]
    fn clip_uses_glyph_ellipsis() {
        assert_eq!(Glyphs::ascii().clip("abcdef", 5), "ab...");
        assert_eq!(Glyphs::unicode().clip("abcdef", 5), "abcd…");
        assert_eq!(Glyphs::ascii().clip("abc", 5), "abc");
        // CJK wide chars take 2 columns each; must never overflow `max` display columns.
        assert_eq!(Glyphs::ascii().clip("你好世界测试", 7), "你好...");
        assert_eq!(Glyphs::unicode().clip("你好世界测试", 7), "你好世…");
    }

    #[test]
    fn sanitize_buffer_replaces_model_ambiguous_punctuation_and_keeps_cjk() {
        use ratatui::buffer::Buffer;
        use ratatui::layout::Rect;
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 1));
        buf.set_string(0, 0, "It’s “ok” — 你好…", ratatui::style::Style::default());
        sanitize_buffer_for_ascii(&mut buf);
        let rendered: String = buf.content().iter().map(|c| c.symbol()).collect::<String>();
        assert!(
            rendered.contains("It's \"ok\" - 你 好 ."),
            "got: {rendered:?}"
        );
    }
}
