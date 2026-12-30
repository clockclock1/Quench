//! Multi-theme color palette engine for the Quench interactive TUI.

use std::cell::Cell;

use ratatui::style::Color;

/// Full semantic palette rendered by the TUI chrome, transcript, diffs, and modals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// Canvas / primary transcript background.
    pub bg_canvas: Color,
    /// Elevated card / panel surface.
    pub bg_surface: Color,
    /// Recessed input / code block / deep card background.
    pub bg_deep: Color,
    /// Header / status bar background.
    pub bg_chrome: Color,
    /// Highlighted selection row.
    pub bg_active: Color,
    /// Subtle tint for added diff lines.
    pub bg_diff_add: Color,
    /// Subtle tint for removed diff lines.
    pub bg_diff_del: Color,
    /// Primary crisp hairline border.
    pub border: Color,
    /// Focused input / modal border.
    pub border_focus: Color,
    /// Brand / primary accent.
    pub accent: Color,
    /// Warm amber for approvals / warnings / plan hints.
    pub warn: Color,
    /// Emerald / green for success / additions.
    pub ok: Color,
    /// Red for errors / deletions.
    pub err: Color,
    /// Cyan / blue for headings / plan mode / hunk headers.
    pub info: Color,
    /// Primary high-contrast foreground.
    pub text_primary: Color,
    /// Secondary foreground.
    pub text_secondary: Color,
    /// Muted hint / metadata foreground.
    pub text_muted: Color,
}

/// Built-in color themes selectable via `/theme` in the TUI.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TuiThemeId {
    #[default]
    TemperedSteel = 0,
    TemperedLight = 1,
    Classic = 2,
    TokyoNight = 3,
    CatppuccinMocha = 4,
    GruvboxDark = 5,
    Dracula = 6,
    Nord = 7,
    SolarizedDark = 8,
    SolarizedLight = 9,
    OneDark = 10,
    HighContrast = 11,
}

impl TuiThemeId {
    /// Ordered catalog of all built-in TUI themes.
    pub const ALL: [TuiThemeId; 12] = [
        Self::TemperedSteel,
        Self::TemperedLight,
        Self::Classic,
        Self::TokyoNight,
        Self::CatppuccinMocha,
        Self::GruvboxDark,
        Self::Dracula,
        Self::Nord,
        Self::SolarizedDark,
        Self::SolarizedLight,
        Self::OneDark,
        Self::HighContrast,
    ];

    /// Stable kebab-case identifier persisted in `settings.json`.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::TemperedSteel => "tempered-steel",
            Self::TemperedLight => "tempered-light",
            Self::Classic => "classic",
            Self::TokyoNight => "tokyo-night",
            Self::CatppuccinMocha => "catppuccin-mocha",
            Self::GruvboxDark => "gruvbox-dark",
            Self::Dracula => "dracula",
            Self::Nord => "nord",
            Self::SolarizedDark => "solarized-dark",
            Self::SolarizedLight => "solarized-light",
            Self::OneDark => "one-dark",
            Self::HighContrast => "high-contrast",
        }
    }

    /// Whether this theme uses a light canvas background.
    pub const fn is_light(self) -> bool {
        matches!(self, Self::TemperedLight | Self::SolarizedLight)
    }

    /// Returns the next theme in [`Self::ALL`] (wraps around).
    pub const fn next(self) -> Self {
        let idx = (self as usize + 1) % Self::ALL.len();
        Self::ALL[idx]
    }

    /// Parses a slug or common alias case-insensitively.
    pub fn parse(raw: &str) -> Option<Self> {
        let norm: String = raw
            .trim()
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c == '_' || c == ' ' { '-' } else { c })
            .collect();
        match norm.as_str() {
            "tempered-steel" | "tempered" | "steel" | "dark" | "default" => {
                Some(Self::TemperedSteel)
            }
            "tempered-light" | "light" => Some(Self::TemperedLight),
            "classic" | "claude" | "claude-code" => Some(Self::Classic),
            "tokyo-night" | "tokyo" | "tokyonight" => Some(Self::TokyoNight),
            "catppuccin-mocha" | "catppuccin" | "mocha" => Some(Self::CatppuccinMocha),
            "gruvbox-dark" | "gruvbox" => Some(Self::GruvboxDark),
            "dracula" => Some(Self::Dracula),
            "nord" => Some(Self::Nord),
            "solarized-dark" | "solarized" => Some(Self::SolarizedDark),
            "solarized-light" => Some(Self::SolarizedLight),
            "one-dark" | "onedark" | "atom" => Some(Self::OneDark),
            "high-contrast" | "contrast" | "hc" => Some(Self::HighContrast),
            _ => None,
        }
    }

    /// Resolves the initial TUI theme from desktop `AppSettings`.
    pub fn from_app_settings(
        tui_theme: Option<&str>,
        ui_style: Option<&str>,
        desktop_theme: Option<&str>,
    ) -> Self {
        if let Some(explicit) = tui_theme.and_then(Self::parse) {
            return explicit;
        }
        if desktop_theme.is_some_and(|t| t.trim().eq_ignore_ascii_case("light")) {
            return Self::TemperedLight;
        }
        if ui_style.is_some_and(|s| s.trim().eq_ignore_ascii_case("classic")) {
            return Self::Classic;
        }
        Self::TemperedSteel
    }

    /// Returns the static color palette for this theme.
    pub const fn palette(self) -> &'static Palette {
        &PALETTES[self as usize]
    }
}

const PALETTES: [Palette; TuiThemeId::ALL.len()] = [
    // 0: Tempered Steel (default dark graphite + forged orange)
    Palette {
        bg_canvas: Color::Rgb(18, 22, 27),
        bg_surface: Color::Rgb(28, 32, 39),
        bg_deep: Color::Rgb(14, 16, 19),
        bg_chrome: Color::Rgb(16, 19, 23),
        bg_active: Color::Rgb(37, 44, 55),
        bg_diff_add: Color::Rgb(20, 42, 30),
        bg_diff_del: Color::Rgb(48, 24, 28),
        border: Color::Rgb(76, 88, 106),
        border_focus: Color::Rgb(91, 155, 213),
        accent: Color::Rgb(249, 115, 22),
        warn: Color::Rgb(245, 158, 11),
        ok: Color::Rgb(52, 211, 153),
        err: Color::Rgb(248, 113, 113),
        info: Color::Rgb(56, 189, 248),
        text_primary: Color::Rgb(230, 237, 243),
        text_secondary: Color::Rgb(155, 167, 180),
        text_muted: Color::Rgb(132, 146, 164),
    },
    // 1: Tempered Light (crisp warm-steel daylight palette)
    Palette {
        bg_canvas: Color::Rgb(246, 247, 249),
        bg_surface: Color::Rgb(255, 255, 255),
        bg_deep: Color::Rgb(235, 238, 242),
        bg_chrome: Color::Rgb(238, 241, 245),
        bg_active: Color::Rgb(219, 232, 248),
        bg_diff_add: Color::Rgb(220, 247, 231),
        bg_diff_del: Color::Rgb(253, 226, 226),
        border: Color::Rgb(186, 195, 206),
        border_focus: Color::Rgb(37, 99, 235),
        accent: Color::Rgb(194, 65, 12),
        warn: Color::Rgb(180, 83, 9),
        ok: Color::Rgb(21, 128, 61),
        err: Color::Rgb(185, 28, 28),
        info: Color::Rgb(3, 105, 161),
        text_primary: Color::Rgb(24, 30, 38),
        text_secondary: Color::Rgb(68, 78, 92),
        text_muted: Color::Rgb(100, 112, 128),
    },
    // 2: Classic (Claude Code warm charcoal + terracotta)
    Palette {
        bg_canvas: Color::Rgb(24, 24, 23),
        bg_surface: Color::Rgb(36, 35, 33),
        bg_deep: Color::Rgb(18, 18, 17),
        bg_chrome: Color::Rgb(20, 20, 19),
        bg_active: Color::Rgb(52, 48, 44),
        bg_diff_add: Color::Rgb(24, 44, 31),
        bg_diff_del: Color::Rgb(54, 27, 27),
        border: Color::Rgb(84, 80, 74),
        border_focus: Color::Rgb(217, 119, 87),
        accent: Color::Rgb(217, 119, 87),
        warn: Color::Rgb(229, 170, 78),
        ok: Color::Rgb(92, 196, 132),
        err: Color::Rgb(232, 106, 106),
        info: Color::Rgb(126, 184, 218),
        text_primary: Color::Rgb(238, 235, 229),
        text_secondary: Color::Rgb(180, 174, 165),
        text_muted: Color::Rgb(138, 132, 124),
    },
    // 3: Tokyo Night
    Palette {
        bg_canvas: Color::Rgb(26, 27, 38),
        bg_surface: Color::Rgb(36, 40, 59),
        bg_deep: Color::Rgb(22, 22, 30),
        bg_chrome: Color::Rgb(21, 22, 32),
        bg_active: Color::Rgb(46, 52, 82),
        bg_diff_add: Color::Rgb(28, 48, 52),
        bg_diff_del: Color::Rgb(58, 32, 44),
        border: Color::Rgb(65, 72, 104),
        border_focus: Color::Rgb(122, 162, 247),
        accent: Color::Rgb(122, 162, 247),
        warn: Color::Rgb(224, 175, 104),
        ok: Color::Rgb(158, 206, 106),
        err: Color::Rgb(247, 118, 142),
        info: Color::Rgb(125, 207, 255),
        text_primary: Color::Rgb(192, 202, 245),
        text_secondary: Color::Rgb(169, 177, 214),
        text_muted: Color::Rgb(118, 128, 168),
    },
    // 4: Catppuccin Mocha
    Palette {
        bg_canvas: Color::Rgb(30, 30, 46),
        bg_surface: Color::Rgb(49, 50, 68),
        bg_deep: Color::Rgb(24, 24, 37),
        bg_chrome: Color::Rgb(17, 17, 27),
        bg_active: Color::Rgb(69, 71, 90),
        bg_diff_add: Color::Rgb(33, 56, 46),
        bg_diff_del: Color::Rgb(66, 36, 48),
        border: Color::Rgb(88, 91, 112),
        border_focus: Color::Rgb(180, 190, 254),
        accent: Color::Rgb(203, 166, 247),
        warn: Color::Rgb(249, 226, 175),
        ok: Color::Rgb(166, 227, 161),
        err: Color::Rgb(243, 139, 168),
        info: Color::Rgb(137, 220, 235),
        text_primary: Color::Rgb(205, 214, 244),
        text_secondary: Color::Rgb(166, 173, 200),
        text_muted: Color::Rgb(127, 132, 156),
    },
    // 5: Gruvbox Dark
    Palette {
        bg_canvas: Color::Rgb(40, 40, 40),
        bg_surface: Color::Rgb(50, 48, 47),
        bg_deep: Color::Rgb(29, 32, 33),
        bg_chrome: Color::Rgb(32, 32, 32),
        bg_active: Color::Rgb(80, 73, 69),
        bg_diff_add: Color::Rgb(45, 58, 32),
        bg_diff_del: Color::Rgb(70, 34, 30),
        border: Color::Rgb(102, 92, 84),
        border_focus: Color::Rgb(250, 189, 47),
        accent: Color::Rgb(254, 128, 25),
        warn: Color::Rgb(250, 189, 47),
        ok: Color::Rgb(184, 187, 38),
        err: Color::Rgb(251, 73, 52),
        info: Color::Rgb(131, 165, 152),
        text_primary: Color::Rgb(235, 219, 178),
        text_secondary: Color::Rgb(213, 196, 161),
        text_muted: Color::Rgb(168, 153, 132),
    },
    // 6: Dracula
    Palette {
        bg_canvas: Color::Rgb(40, 42, 54),
        bg_surface: Color::Rgb(52, 55, 70),
        bg_deep: Color::Rgb(33, 34, 44),
        bg_chrome: Color::Rgb(30, 31, 41),
        bg_active: Color::Rgb(68, 71, 90),
        bg_diff_add: Color::Rgb(32, 58, 42),
        bg_diff_del: Color::Rgb(68, 34, 46),
        border: Color::Rgb(98, 114, 164),
        border_focus: Color::Rgb(189, 147, 249),
        accent: Color::Rgb(189, 147, 249),
        warn: Color::Rgb(241, 250, 140),
        ok: Color::Rgb(80, 250, 123),
        err: Color::Rgb(255, 85, 85),
        info: Color::Rgb(139, 233, 253),
        text_primary: Color::Rgb(248, 248, 242),
        text_secondary: Color::Rgb(200, 206, 224),
        text_muted: Color::Rgb(140, 152, 186),
    },
    // 7: Nord
    Palette {
        bg_canvas: Color::Rgb(46, 52, 64),
        bg_surface: Color::Rgb(59, 66, 82),
        bg_deep: Color::Rgb(38, 43, 53),
        bg_chrome: Color::Rgb(36, 41, 51),
        bg_active: Color::Rgb(67, 76, 94),
        bg_diff_add: Color::Rgb(42, 62, 54),
        bg_diff_del: Color::Rgb(68, 44, 48),
        border: Color::Rgb(76, 86, 106),
        border_focus: Color::Rgb(136, 192, 208),
        accent: Color::Rgb(136, 192, 208),
        warn: Color::Rgb(235, 203, 139),
        ok: Color::Rgb(163, 190, 140),
        err: Color::Rgb(191, 97, 106),
        info: Color::Rgb(129, 161, 193),
        text_primary: Color::Rgb(236, 239, 244),
        text_secondary: Color::Rgb(216, 222, 233),
        text_muted: Color::Rgb(152, 164, 186),
    },
    // 8: Solarized Dark
    Palette {
        bg_canvas: Color::Rgb(0, 43, 54),
        bg_surface: Color::Rgb(7, 54, 66),
        bg_deep: Color::Rgb(0, 33, 42),
        bg_chrome: Color::Rgb(0, 36, 46),
        bg_active: Color::Rgb(16, 70, 84),
        bg_diff_add: Color::Rgb(10, 60, 46),
        bg_diff_del: Color::Rgb(66, 32, 36),
        border: Color::Rgb(88, 110, 117),
        border_focus: Color::Rgb(38, 139, 210),
        accent: Color::Rgb(203, 75, 22),
        warn: Color::Rgb(181, 137, 0),
        ok: Color::Rgb(133, 153, 0),
        err: Color::Rgb(220, 50, 47),
        info: Color::Rgb(42, 161, 152),
        text_primary: Color::Rgb(238, 232, 213),
        text_secondary: Color::Rgb(147, 161, 161),
        text_muted: Color::Rgb(118, 138, 143),
    },
    // 9: Solarized Light
    Palette {
        bg_canvas: Color::Rgb(253, 246, 227),
        bg_surface: Color::Rgb(238, 232, 213),
        bg_deep: Color::Rgb(245, 238, 219),
        bg_chrome: Color::Rgb(233, 226, 206),
        bg_active: Color::Rgb(218, 210, 188),
        bg_diff_add: Color::Rgb(219, 240, 212),
        bg_diff_del: Color::Rgb(248, 221, 214),
        border: Color::Rgb(184, 178, 160),
        border_focus: Color::Rgb(38, 139, 210),
        accent: Color::Rgb(203, 75, 22),
        warn: Color::Rgb(166, 122, 0),
        ok: Color::Rgb(92, 126, 0),
        err: Color::Rgb(211, 44, 41),
        info: Color::Rgb(26, 122, 146),
        text_primary: Color::Rgb(7, 54, 66),
        text_secondary: Color::Rgb(88, 110, 117),
        text_muted: Color::Rgb(120, 134, 138),
    },
    // 10: One Dark
    Palette {
        bg_canvas: Color::Rgb(40, 44, 52),
        bg_surface: Color::Rgb(49, 53, 63),
        bg_deep: Color::Rgb(33, 37, 43),
        bg_chrome: Color::Rgb(30, 34, 40),
        bg_active: Color::Rgb(62, 68, 81),
        bg_diff_add: Color::Rgb(34, 56, 40),
        bg_diff_del: Color::Rgb(64, 34, 38),
        border: Color::Rgb(75, 82, 99),
        border_focus: Color::Rgb(97, 175, 239),
        accent: Color::Rgb(97, 175, 239),
        warn: Color::Rgb(229, 192, 123),
        ok: Color::Rgb(152, 195, 121),
        err: Color::Rgb(224, 108, 117),
        info: Color::Rgb(86, 182, 194),
        text_primary: Color::Rgb(215, 220, 228),
        text_secondary: Color::Rgb(171, 178, 191),
        text_muted: Color::Rgb(128, 135, 150),
    },
    // 11: High Contrast
    Palette {
        bg_canvas: Color::Rgb(0, 0, 0),
        bg_surface: Color::Rgb(18, 18, 18),
        bg_deep: Color::Rgb(0, 0, 0),
        bg_chrome: Color::Rgb(10, 10, 10),
        bg_active: Color::Rgb(40, 40, 68),
        bg_diff_add: Color::Rgb(0, 56, 20),
        bg_diff_del: Color::Rgb(72, 0, 18),
        border: Color::Rgb(140, 140, 140),
        border_focus: Color::Rgb(0, 229, 255),
        accent: Color::Rgb(255, 176, 0),
        warn: Color::Rgb(255, 230, 0),
        ok: Color::Rgb(0, 255, 128),
        err: Color::Rgb(255, 82, 82),
        info: Color::Rgb(0, 229, 255),
        text_primary: Color::Rgb(255, 255, 255),
        text_secondary: Color::Rgb(220, 220, 220),
        text_muted: Color::Rgb(175, 175, 175),
    },
];

thread_local! {
    static ACTIVE_THEME: Cell<TuiThemeId> = const { Cell::new(TuiThemeId::TemperedSteel) };
}

/// Activates `id` for all subsequent `theme::*()` color lookups on this thread.
#[inline]
pub fn set_active(id: TuiThemeId) {
    ACTIVE_THEME.with(|cell| cell.set(id));
}

/// Returns the currently active theme identifier on this thread.
#[inline]
pub fn active_id() -> TuiThemeId {
    ACTIVE_THEME.with(Cell::get)
}

/// Returns the active [`Palette`] with zero allocation or locking.
#[inline]
pub fn current() -> &'static Palette {
    active_id().palette()
}

#[inline]
pub fn bg_canvas() -> Color {
    current().bg_canvas
}
#[inline]
pub fn bg_surface() -> Color {
    current().bg_surface
}
#[inline]
pub fn bg_deep() -> Color {
    current().bg_deep
}
#[inline]
pub fn bg_chrome() -> Color {
    current().bg_chrome
}
#[inline]
pub fn bg_active() -> Color {
    current().bg_active
}
#[inline]
pub fn bg_diff_add() -> Color {
    current().bg_diff_add
}
#[inline]
pub fn bg_diff_del() -> Color {
    current().bg_diff_del
}
#[inline]
pub fn border() -> Color {
    current().border
}
#[inline]
pub fn border_focus() -> Color {
    current().border_focus
}
#[inline]
pub fn accent() -> Color {
    current().accent
}
#[inline]
pub fn warn() -> Color {
    current().warn
}
#[inline]
pub fn ok() -> Color {
    current().ok
}
#[inline]
pub fn err() -> Color {
    current().err
}
#[inline]
pub fn info() -> Color {
    current().info
}
#[inline]
pub fn text_primary() -> Color {
    current().text_primary
}
#[inline]
pub fn text_secondary() -> Color {
    current().text_secondary
}
#[inline]
pub fn text_muted() -> Color {
    current().text_muted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel_lum(c: Color) -> f64 {
        let Color::Rgb(r, g, b) = c else {
            return 0.0;
        };
        let chan = |v: u8| {
            let s = f64::from(v) / 255.0;
            if s <= 0.03928 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * chan(r) + 0.7152 * chan(g) + 0.0722 * chan(b)
    }

    fn contrast_ratio(a: Color, b: Color) -> f64 {
        let (la, lb) = (rel_lum(a), rel_lum(b));
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn every_theme_slug_round_trips_and_meets_readability_contrast() {
        for id in TuiThemeId::ALL {
            assert_eq!(TuiThemeId::parse(id.slug()), Some(id));
            let p = id.palette();
            let canvas_cr = contrast_ratio(p.text_primary, p.bg_canvas);
            let surface_cr = contrast_ratio(p.text_primary, p.bg_surface);
            assert!(
                canvas_cr >= 7.0,
                "{} text/canvas contrast too low: {canvas_cr:.2}",
                id.slug()
            );
            assert!(
                surface_cr >= 6.0,
                "{} text/surface contrast too low: {surface_cr:.2}",
                id.slug()
            );
        }
    }

    #[test]
    fn parses_aliases_and_resolves_from_app_settings() {
        assert_eq!(TuiThemeId::parse("tokyo"), Some(TuiThemeId::TokyoNight));
        assert_eq!(
            TuiThemeId::parse("Catppuccin Mocha"),
            Some(TuiThemeId::CatppuccinMocha)
        );
        assert_eq!(
            TuiThemeId::from_app_settings(Some("dracula"), Some("classic"), Some("light")),
            TuiThemeId::Dracula
        );
        assert_eq!(
            TuiThemeId::from_app_settings(None, None, Some("light")),
            TuiThemeId::TemperedLight
        );
        assert_eq!(
            TuiThemeId::from_app_settings(None, Some("classic"), Some("dark")),
            TuiThemeId::Classic
        );
        assert_eq!(
            TuiThemeId::from_app_settings(None, None, None),
            TuiThemeId::TemperedSteel
        );
    }
}
