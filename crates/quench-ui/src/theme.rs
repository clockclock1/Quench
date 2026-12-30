//! Centralized Claude Code Desktop + Zed GPUI design system (`WarmDark` & `WarmLight`).
//!
//! Every colour hex, spacing step, radius and typography token lives here so individual views
//! never hardcode `rgb(...)` values or invent ad-hoc borders. Calling [`apply_to_gpui`] projects
//! the active palette onto `gpui_kit::component::theme::Theme` and `gpui-base` (`TextView`,
//! `Input`, `Textarea`, scrollbars, `TitleBar`).

use std::sync::Arc;

use gpui_kit::component::text::TextViewStyle;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{
    App, BoxShadow, FontWeight, HighlightStyle, Hsla, Overflow, Pixels, StyleRefinement,
    Styled as _, point, px, rems, rgb,
};
use quench_core::AgentState;

use crate::state::{DiffLineKind, SidebarStatus, ToolCardStatus, UiStyle, UiThemeMode};

/// Layout dimensions shared across the workbench shell.
/// Expanded sidebar width. Reference `--ds-sidebar-width` defaults to 275px
/// (`clamp(240px, 275px, min(520px, calc(100vw - 320px)))`).
pub const SIDEBAR_WIDTH: f32 = 275.0;
/// Narrowest expanded sidebar; below this the reference collapses instead.
pub const SIDEBAR_WIDTH_MIN: f32 = 240.0;
/// Widest expanded sidebar (`SIDEBAR_WIDTH_MAX` in `sidebar-preferences.ts`).
pub const SIDEBAR_WIDTH_MAX: f32 = 520.0;
/// Right Worktree & Files inspector drawer width.
pub const DRAWER_WIDTH: f32 = 360.0;
/// Minimal 40px integrated split title bar height.
pub const TOP_BAR_HEIGHT: f32 = 40.0;
/// Centered reading column width used by the timeline, inline approvals and composer.
pub const CONTENT_MAX_WIDTH: f32 = 760.0;
/// Centered composer max width on the empty welcome screen.
pub const WELCOME_MAX_WIDTH: f32 = 760.0;
/// Horizontal padding inside the centered column.
pub const CONTENT_PX: f32 = 24.0;
/// Vertical gap between distinct user / assistant turns.
pub const MESSAGE_GAP: f32 = 22.0;
/// Tight vertical gap between consecutive tool-call step rows.
pub const TOOL_STACK_GAP: f32 = 2.0;
/// Compact single-line tool-call step height.
pub const TOOL_ROW_HEIGHT: f32 = 28.0;
/// Sidebar session row height.
/// Height of one session row. The reference budgets rows as `18px` line pitch
/// (`--leading-row`) plus `10px` vertical padding, `min-height:28px`.
pub const SESSION_ROW_HEIGHT: f32 = 28.0;
/// Gap between consecutive sidebar rows (`.sidebar-session-group-list` `gap:1px`).
pub const SESSION_ROW_GAP: f32 = 1.0;
/// Left gutter reserved for the status mark inside a session row.
pub const SESSION_ROW_STATUS_GUTTER: f32 = 20.0;
/// Indent a nested (per-repository) session body under its group header.
/// Reference `.sidebar-session-group-body.project`: `margin-left:13px` + `padding-left:9px`.
pub const SESSION_GROUP_INDENT: f32 = 22.0;
/// Sidebar horizontal padding. The reference `.sidebar-body` uses an 8px inset.
pub const SIDEBAR_PX: f32 = 8.0;
/// Height of the sidebar's primary destinations (New chat) and the footer Settings row.
pub const SIDEBAR_ROW_HEIGHT: f32 = 32.0;
/// Height of the sidebar's top action strip. The reference uses its 46px toolbar height.
pub const SIDEBAR_HEADER_HEIGHT: f32 = 46.0;
/// Radius of a sidebar row / primary-nav item (`--radius-sm` = 10px in the reference).
pub const SIDEBAR_ROW_RADIUS: f32 = 10.0;
/// Bottom breathing space under the floating composer.
pub const COMPOSER_BOTTOM_MARGIN: f32 = 14.0;
/// Height of the bottom toolbar inside the composer capsule.
pub const CONTROL_COMPACT_PX: f32 = 32.;
/// Regular control height at desktop widths.
pub const CONTROL_ROOMY_PX: f32 = 38.;
/// Primary action target; independent of its interior animated glyph.
pub const ACTION_TARGET_PX: f32 = 40.;

/// Desktop form rhythm. These are for editing surfaces, not dense navigation or the composer.
pub const FORM_CONTROL_HEIGHT: f32 = CONTROL_ROOMY_PX;
/// A label stays closer to its own field than to the preceding row.
pub const FORM_LABEL_GAP: f32 = 7.;
pub const FORM_ROW_GAP: f32 = 14.;
pub const FORM_CARD_PADDING: f32 = 18.;
pub const COMPOSER_TOOLBAR_HEIGHT: f32 = 36.;
/// Diameter of the primary Send / Stop circle button.
pub const SEND_BUTTON_SIZE: f32 = 36.;
/// Left accent bar thickness on inline approval cards.
pub const APPROVAL_ACCENT_BAR_WIDTH: f32 = 3.0;
/// Maximum scroll height for expanded inline approval diffs / previews.
pub const APPROVAL_MAX_BODY_HEIGHT: f32 = 300.0;
/// Maximum height for an expanded tool-call drawer. Tall enough that the arguments block and
/// the console block behind it are both readable before the drawer itself has to scroll.
pub const TOOL_DRAWER_MAX_HEIGHT: f32 = 420.0;

/// Height cap for the scrollable console block inside an expanded `run_command` step row.
pub const TOOL_CONSOLE_MAX_HEIGHT: f32 = 260.0;
/// Corner radii.
pub const COMPOSER_RADIUS: f32 = 22.;
/// The virtual transcript keeps a narrow fixed scroll gutter on each side.
/// All chat-attached surfaces reserve exactly the same lane.
pub const CHAT_SCROLL_GUTTER: f32 = 12.;

/// Content padding smoothly contracts on narrow chat columns, even while a
/// sidebar is being resized. It is shared by transcript rows and the composer.
pub fn conversation_content_gutter(column_width: f32) -> f32 {
    let progress = ((column_width - 320.) / 200.).clamp(0., 1.);
    12. + progress * (CONTENT_PX - 12.)
}

/// Width cap after excluding the shared inner insets from the stored reading preference.
pub fn conversation_content_cap(column_width: f32, reading_width: f32) -> f32 {
    (reading_width - 2. * conversation_content_gutter(column_width)).max(0.)
}

/// Actual width of a chat card, not the padded reading-width preference.
/// This is the one geometric contract for layout, toolbar budgeting and menus.
pub fn conversation_content_width(column_width: f32, reading_width: f32) -> f32 {
    (column_width - 2. * (CHAT_SCROLL_GUTTER + conversation_content_gutter(column_width)))
        .max(0.)
        .min(conversation_content_cap(column_width, reading_width))
}
pub const MODAL_RADIUS: f32 = 16.0;
pub const USER_BUBBLE_RADIUS: f32 = 20.0;
pub const CARD_RADIUS: f32 = 12.0;
pub const CODE_BLOCK_RADIUS: f32 = 10.0;

/// Reserved top inset of a fenced code block so its action bar never covers the first line.
pub const CODE_BLOCK_TOP_INSET: f32 = 34.0;
/// Corner radius of a Markdown table frame.
pub const TABLE_RADIUS: f32 = 8.0;
/// Horizontal and vertical cell padding inside a Markdown table.
pub const TABLE_CELL_PX: f32 = 14.0;
pub const TABLE_CELL_PY: f32 = 6.5;
/// Extra vertical poise added to the Markdown table header band (on top of cell padding).
pub const TABLE_HEAD_EXTRA_PY: f32 = 1.0;
/// Corner radius of an inline Markdown code chip.
pub const INLINE_CODE_RADIUS: f32 = 5.0;
/// Heading scale (H1..H6) applied on top of the body reading size.
pub const HEADING_SCALE: [f32; 6] = [1.40, 1.22, 1.10, 1.0, 1.0, 1.0];
pub const ITEM_RADIUS: f32 = 8.0;
pub const STEP_RADIUS: f32 = 6.0;
pub const PILL_RADIUS: f32 = 999.0;

/// Typography sizes (in px).
pub const TEXT_WELCOME_PX: f32 = 24.0;
pub const TEXT_BODY_PX: f32 = 14.0;
pub const TEXT_UI_PX: f32 = 13.0;
pub const TEXT_SMALL_PX: f32 = 12.0;
pub const TEXT_MICRO_PX: f32 = 11.0;
pub const TEXT_MONO_PX: f32 = 12.5;
pub const ASSISTANT_LINE_HEIGHT_REMS: f32 = 1.65;
pub const MONO_LINE_HEIGHT_REMS: f32 = 1.55;

/// Reading text scale preference applied to timeline & code blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FontScale {
    Compact,
    #[default]
    Default,
    Comfortable,
}

impl FontScale {
    /// Parses a stored font scale setting (`"compact"`, `"default"`, `"comfortable"`).
    pub fn from_setting(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some(s) if s.eq_ignore_ascii_case("compact") => Self::Compact,
            Some(s) if s.eq_ignore_ascii_case("comfortable") => Self::Comfortable,
            _ => Self::Default,
        }
    }

    /// Persisted string key for `settings.json`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Default => "default",
            Self::Comfortable => "comfortable",
        }
    }

    /// Conversation body text size in px.
    pub const fn body_px(self) -> f32 {
        match self {
            Self::Compact => 13.0,
            Self::Default => TEXT_BODY_PX,
            Self::Comfortable => 15.0,
        }
    }

    /// Code block & diff text size in px.
    pub const fn mono_px(self) -> f32 {
        match self {
            Self::Compact => 11.5,
            Self::Default => TEXT_MONO_PX,
            Self::Comfortable => 13.5,
        }
    }
}

/// Independent interface and transcript sizes while preserving explicit legacy
/// transcript preferences. Fresh prompts and replies share the reply ramp.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AppearanceTypography {
    pub interface: f32,
    pub reply: f32,
    pub prompt: f32,
}

impl AppearanceTypography {
    pub fn from_settings(settings: &quench_core::AppSettings) -> Self {
        let interface = settings
            .ui_font_scale
            .map_or(1., quench_core::settings::normalize_type_scale);
        let legacy_factor = |value: Option<&str>| {
            value.and_then(|value| match value.trim().to_ascii_lowercase().as_str() {
                "compact" | "default" | "comfortable" => {
                    Some(FontScale::from_setting(Some(value)).body_px() / TEXT_BODY_PX)
                }
                _ => None,
            })
        };
        let prompt_legacy = legacy_factor(settings.font_scale.as_deref());
        let reply = settings
            .reply_font_scale_factor
            .map(quench_core::settings::normalize_type_scale)
            .or_else(|| legacy_factor(settings.reply_font_scale.as_deref()))
            .or(prompt_legacy)
            .unwrap_or(interface);
        Self {
            interface,
            reply,
            prompt: prompt_legacy.unwrap_or(reply),
        }
    }
}

/// Semantic palette hex codes (kept in `u32` so pure-Rust tests can assert exact contrast & values).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaletteHex {
    pub canvas: u32,
    pub sidebar: u32,
    pub surface: u32,
    pub surface_deep: u32,
    pub user_bubble: u32,
    pub hover: u32,
    pub active: u32,
    pub border: u32,
    pub border_focus: u32,
    pub text_primary: u32,
    pub text_secondary: u32,
    pub text_muted: u32,
    pub accent: u32,
    pub accent_hover: u32,
    pub accent_fg: u32,
    pub diff_surface: u32,
    pub diff_add_bg: u32,
    pub diff_add_fg: u32,
    pub diff_del_bg: u32,
    pub diff_del_fg: u32,
    pub diff_hunk_fg: u32,
    pub status_running: u32,
    pub status_approval: u32,
    pub status_error: u32,
    pub status_idle: u32,
    pub status_ok: u32,
    pub stop_bg: u32,
    pub stop_fg: u32,
}

/// Tempered Steel Dark palette: cool steel-gray surfaces with hot orange accent and steel-blue focus.
pub const TEMPERED_STEEL_DARK_HEX: PaletteHex = PaletteHex {
    canvas: 0x15181D,
    sidebar: 0x101216,
    surface: 0x1C2027,
    surface_deep: 0x0E1013,
    user_bubble: 0x232933,
    hover: 0x21262F,
    active: 0x2A303B,
    border: 0x2A303A,
    border_focus: 0x93BDD1,
    text_primary: 0xEEF1F4,
    text_secondary: 0xB9C1CB,
    text_muted: 0x8B95A3,
    accent: 0xFF8A3D,
    accent_hover: 0xFFA25E,
    accent_fg: 0x1D1307,
    diff_surface: 0x0F1216,
    diff_add_bg: 0x152A1E,
    diff_add_fg: 0x63D68E,
    diff_del_bg: 0x2E1A1B,
    diff_del_fg: 0xFF7F74,
    diff_hunk_fg: 0x7E8A99,
    status_running: 0x93BDD1,
    status_approval: 0xFFC24D,
    status_error: 0xFF6F66,
    status_idle: 0x6C7582,
    status_ok: 0x58C987,
    stop_bg: 0x322E29,
    stop_fg: 0xF2EBE1,
};

/// Tempered Steel Light palette: crisp cool daylight surfaces with burnt orange accent and steel-blue focus.
/// `text_muted` and `accent` are slightly deepened relative to the HTML prototype so every surface passes WCAG AA (>= 4.5).
pub const TEMPERED_STEEL_LIGHT_HEX: PaletteHex = PaletteHex {
    canvas: 0xF4F5F7,
    sidebar: 0xEBEDF0,
    surface: 0xFFFFFF,
    surface_deep: 0xEFF1F4,
    user_bubble: 0xE4ECF2,
    hover: 0xEEF2F5,
    active: 0xE0E9EF,
    border: 0xDCE0E6,
    border_focus: 0x2E6E8E,
    text_primary: 0x1C2026,
    text_secondary: 0x49525E,
    text_muted: 0x5E6775,
    accent: 0xB34608,
    accent_hover: 0x993B06,
    accent_fg: 0xFFFFFF,
    diff_surface: 0xF0F2F5,
    diff_add_bg: 0xE4F3E9,
    diff_add_fg: 0x1E7E46,
    diff_del_bg: 0xFBE9E7,
    diff_del_fg: 0xC23B3B,
    diff_hunk_fg: 0x6E7885,
    status_running: 0x2E6E8E,
    status_approval: 0x96660A,
    status_error: 0xC23B3B,
    status_idle: 0x939CA7,
    status_ok: 0x1E7E46,
    stop_bg: 0xE6EDF1,
    stop_fg: 0x182630,
};

/// Quench Graphite palette; retains the historical saved theme key.
pub const PI_DARK_HEX: PaletteHex = PaletteHex {
    canvas: 0x191A20,
    sidebar: 0x14151A,
    surface: 0x23252E,
    surface_deep: 0x1B1D24,
    user_bubble: 0x30324A,
    hover: 0x2A2C37,
    active: 0x34374B,
    border: 0x3B3E4B,
    border_focus: 0xA4A5FF,
    text_primary: 0xF5F4F7,
    text_secondary: 0xC3C3CF,
    text_muted: 0xA3A4B4,
    accent: 0xB7B8FF,
    accent_hover: 0xCBCBFF,
    accent_fg: 0x1F2045,
    diff_surface: 0x121824,
    diff_add_bg: 0x16291E,
    diff_add_fg: 0x40C977,
    diff_del_bg: 0x2E1A1A,
    diff_del_fg: 0xFF6764,
    diff_hunk_fg: 0x9A9A9A,
    status_running: 0xA8BFFF,
    status_approval: 0xFF8549,
    status_error: 0xFF6764,
    status_idle: 0x6E6E6E,
    status_ok: 0x40C977,
    stop_bg: 0x2D3A51,
    stop_fg: 0xF0F4FF,
};

/// Quench Daylight palette; retains the historical saved theme key.
pub const PI_LIGHT_HEX: PaletteHex = PaletteHex {
    canvas: 0xF8F8FB,
    sidebar: 0xF0F0F5,
    surface: 0xFFFFFF,
    surface_deep: 0xECECF3,
    user_bubble: 0xEEEFFD,
    hover: 0xE9EAF2,
    active: 0xE1E2F5,
    border: 0xD8D8E3,
    border_focus: 0x6164C9,
    text_primary: 0x22232E,
    text_secondary: 0x494C60,
    text_muted: 0x606477,
    accent: 0x4F52AD,
    accent_hover: 0x40428D,
    accent_fg: 0xFFFFFF,
    diff_surface: 0xF1F4FA,
    diff_add_bg: 0xE6F4EA,
    diff_add_fg: 0x1E7E46,
    diff_del_bg: 0xFCE8E6,
    diff_del_fg: 0xC83A3A,
    diff_hunk_fg: 0x5C5C62,
    status_running: 0x3856A8,
    status_approval: 0xC86B1A,
    status_error: 0xC83A3A,
    status_idle: 0x8E8E95,
    status_ok: 0x1E7E46,
    stop_bg: 0xE5ECF8,
    stop_fg: 0x172340,
};

/// Pure black canvas and rails. Slightly lifted neutrals distinguish editable surfaces.
pub const PURE_BLACK_HEX: PaletteHex = PaletteHex {
    canvas: 0x000000,
    sidebar: 0x000000,
    surface: 0x141414,
    surface_deep: 0x0A0A0A,
    user_bubble: 0x202020,
    hover: 0x242424,
    active: 0x303030,
    border: 0x383838,
    border_focus: 0xB2B2B2,
    text_primary: 0xF3F3F3,
    text_secondary: 0xC1C1C1,
    text_muted: 0xA0A0A0,
    accent: 0xECECEC,
    accent_hover: 0xFFFFFF,
    accent_fg: 0x101010,
    diff_surface: 0x101010,
    status_running: 0xA8BFFF,
    stop_bg: 0x292929,
    stop_fg: 0xF4F4F4,
    ..PI_DARK_HEX
};

/// Tokyo Night palette: midnight indigo canvas with crisp electric blue accents.
pub const TOKYO_NIGHT_HEX: PaletteHex = PaletteHex {
    canvas: 0x1A1B26,
    sidebar: 0x16161E,
    surface: 0x24283B,
    surface_deep: 0x13141C,
    user_bubble: 0x293250,
    hover: 0x2B3046,
    active: 0x343B58,
    border: 0x3B4261,
    border_focus: 0x7AA2F7,
    text_primary: 0xE6ECFF,
    text_secondary: 0xB8C4E8,
    text_muted: 0x9AA6CC,
    accent: 0x7AA2F7,
    accent_hover: 0x98B8FF,
    accent_fg: 0x111522,
    diff_surface: 0x161822,
    status_running: 0x7AA2F7,
    status_approval: 0xE0AF68,
    status_error: 0xF7768E,
    status_ok: 0x9ECE6A,
    stop_bg: 0x2E3550,
    stop_fg: 0xE6ECFF,
    ..PI_DARK_HEX
};

/// Catppuccin Mocha palette: velvet plum-slate dark surfaces with lavender mauve accents.
pub const CATPPUCCIN_MOCHA_HEX: PaletteHex = PaletteHex {
    canvas: 0x1E1E2E,
    sidebar: 0x181825,
    surface: 0x28283C,
    surface_deep: 0x14141F,
    user_bubble: 0x342E4C,
    hover: 0x313244,
    active: 0x3D3E56,
    border: 0x45475A,
    border_focus: 0xCBA6F7,
    text_primary: 0xECEFF9,
    text_secondary: 0xC6CEE8,
    text_muted: 0xA6AFCB,
    accent: 0xCBA6F7,
    accent_hover: 0xD9BCFA,
    accent_fg: 0x1A1626,
    diff_surface: 0x181826,
    status_running: 0x89B4FA,
    status_approval: 0xFAB387,
    status_error: 0xF38BA8,
    status_ok: 0xA6E3A1,
    stop_bg: 0x36364D,
    stop_fg: 0xECEFF9,
    ..PI_DARK_HEX
};

/// Catppuccin Latte palette: soft cool milk daylight surfaces with deep mauve accents.
pub const CATPPUCCIN_LATTE_HEX: PaletteHex = PaletteHex {
    canvas: 0xEFF1F5,
    sidebar: 0xE6E9EF,
    surface: 0xFFFFFF,
    surface_deep: 0xE8ECF4,
    user_bubble: 0xEAE3FC,
    hover: 0xE2E6F0,
    active: 0xD6DCED,
    border: 0xCCD0DA,
    border_focus: 0x6D28D9,
    text_primary: 0x1E2030,
    text_secondary: 0x444963,
    text_muted: 0x575D7A,
    accent: 0x6D28D9,
    accent_hover: 0x5B21B6,
    accent_fg: 0xFFFFFF,
    diff_surface: 0xEDF0F6,
    status_running: 0x1E66F5,
    status_approval: 0xD05C18,
    status_error: 0xD20F39,
    status_ok: 0x2B8A3E,
    stop_bg: 0xE3E6F0,
    stop_fg: 0x1E2030,
    ..PI_LIGHT_HEX
};

/// Nord palette: arctic blue-gray slate with frost cyan accents.
pub const NORD_HEX: PaletteHex = PaletteHex {
    canvas: 0x242933,
    sidebar: 0x1E222B,
    surface: 0x2E3440,
    surface_deep: 0x1B1F27,
    user_bubble: 0x334154,
    hover: 0x353C4A,
    active: 0x3E4757,
    border: 0x434C5E,
    border_focus: 0x88C0D0,
    text_primary: 0xECEFF4,
    text_secondary: 0xC8D1DF,
    text_muted: 0xA4B1C4,
    accent: 0x88C0D0,
    accent_hover: 0xA0D1DF,
    accent_fg: 0x142029,
    diff_surface: 0x1E232C,
    status_running: 0x81A1C1,
    status_approval: 0xEBCB8B,
    status_error: 0xE27882,
    status_ok: 0xA3BE8C,
    stop_bg: 0x374050,
    stop_fg: 0xECEFF4,
    ..PI_DARK_HEX
};

/// Tokyo Day palette: cool crisp daylight counterpart to Tokyo Night.
pub const TOKYO_LIGHT_HEX: PaletteHex = PaletteHex {
    canvas: 0xF1F3F9,
    sidebar: 0xE6E9F2,
    surface: 0xFFFFFF,
    surface_deep: 0xE8ECF5,
    user_bubble: 0xE0E7FA,
    hover: 0xE2E7F4,
    active: 0xD3DCEF,
    border: 0xCBD2E3,
    border_focus: 0x2E58C6,
    text_primary: 0x1A2138,
    text_secondary: 0x414B6B,
    text_muted: 0x525D80,
    accent: 0x2E58C6,
    accent_hover: 0x2145A6,
    accent_fg: 0xFFFFFF,
    diff_surface: 0xECEFF7,
    status_running: 0x2E58C6,
    status_approval: 0xB8620F,
    status_error: 0xC62B4A,
    status_ok: 0x2B7A3E,
    stop_bg: 0xDFE5F2,
    stop_fg: 0x1A2138,
    ..PI_LIGHT_HEX
};

/// Nord Light palette: snowstorm frost daylight counterpart to Nord.
pub const NORD_LIGHT_HEX: PaletteHex = PaletteHex {
    canvas: 0xF2F4F8,
    sidebar: 0xE5E9F0,
    surface: 0xFFFFFF,
    surface_deep: 0xECEFF4,
    user_bubble: 0xDFE8F2,
    hover: 0xE2E7F0,
    active: 0xD4DCE8,
    border: 0xCBD3DF,
    border_focus: 0x2E6485,
    text_primary: 0x242933,
    text_secondary: 0x434C5E,
    text_muted: 0x535E73,
    accent: 0x2E6485,
    accent_hover: 0x224E69,
    accent_fg: 0xFFFFFF,
    diff_surface: 0xEEF1F6,
    status_running: 0x2E6485,
    status_approval: 0xB06319,
    status_error: 0xBF3B49,
    status_ok: 0x3D7A47,
    stop_bg: 0xDFE5EE,
    stop_fg: 0x242933,
    ..PI_LIGHT_HEX
};

/// One Light palette: clean Atom/Zed daylight counterpart to One Dark Pro.
pub const ONE_LIGHT_HEX: PaletteHex = PaletteHex {
    canvas: 0xFAFAFA,
    sidebar: 0xF0F1F4,
    surface: 0xFFFFFF,
    surface_deep: 0xEFEFF2,
    user_bubble: 0xE3EEFA,
    hover: 0xE9EBEF,
    active: 0xDCE1E8,
    border: 0xD3D6DC,
    border_focus: 0x2B6CB0,
    text_primary: 0x23262E,
    text_secondary: 0x494E5C,
    text_muted: 0x595F70,
    accent: 0x2B6CB0,
    accent_hover: 0x1F558F,
    accent_fg: 0xFFFFFF,
    diff_surface: 0xF4F5F7,
    status_running: 0x2B6CB0,
    status_approval: 0xB36814,
    status_error: 0xC83737,
    status_ok: 0x2A7B40,
    stop_bg: 0xE5E7EC,
    stop_fg: 0x23262E,
    ..PI_LIGHT_HEX
};

/// Gruvbox Light palette: warm vintage parchment counterpart to Gruvbox Dark.
pub const GRUVBOX_LIGHT_HEX: PaletteHex = PaletteHex {
    canvas: 0xFBF1C7,
    sidebar: 0xF2E5BC,
    surface: 0xFFF9E2,
    surface_deep: 0xF4E8C1,
    user_bubble: 0xEFE0B4,
    hover: 0xEBDBB2,
    active: 0xE2CFA1,
    border: 0xD5C4A1,
    border_focus: 0x9D4A0A,
    text_primary: 0x282523,
    text_secondary: 0x504945,
    text_muted: 0x5E554F,
    accent: 0x9D4A0A,
    accent_hover: 0x7E3A06,
    accent_fg: 0xFFFDF5,
    diff_surface: 0xF5EBC4,
    status_running: 0x076678,
    status_approval: 0xB5540E,
    status_error: 0xAF2521,
    status_ok: 0x596E0B,
    stop_bg: 0xE8D8AE,
    stop_fg: 0x282523,
    ..PI_LIGHT_HEX
};

/// Everforest Light palette: calm botanical paper counterpart to Everforest Dark.
pub const EVERFOREST_LIGHT_HEX: PaletteHex = PaletteHex {
    canvas: 0xF8F4E8,
    sidebar: 0xEFEAD9,
    surface: 0xFFFDF5,
    surface_deep: 0xF2EDDE,
    user_bubble: 0xE5EEDB,
    hover: 0xEAE4D3,
    active: 0xDFD8C4,
    border: 0xD3CCB8,
    border_focus: 0x3D6E37,
    text_primary: 0x2B3330,
    text_secondary: 0x4E5954,
    text_muted: 0x5B6661,
    accent: 0x3D6E37,
    accent_hover: 0x2E5729,
    accent_fg: 0xFFFFFF,
    diff_surface: 0xF3EEE1,
    status_running: 0x2D6D73,
    status_approval: 0xA86A14,
    status_error: 0xBA3B40,
    status_ok: 0x3D6E37,
    stop_bg: 0xE6E0CE,
    stop_fg: 0x2B3330,
    ..PI_LIGHT_HEX
};

/// One Dark Pro palette: classic Atom/Zed charcoal with sky-blue accents.
pub const ONE_DARK_HEX: PaletteHex = PaletteHex {
    canvas: 0x21252B,
    sidebar: 0x1B1E23,
    surface: 0x282C34,
    surface_deep: 0x171A1F,
    user_bubble: 0x2A394C,
    hover: 0x303540,
    active: 0x3A404D,
    border: 0x3E4451,
    border_focus: 0x61AFEF,
    text_primary: 0xE6ECF5,
    text_secondary: 0xB8C1CE,
    text_muted: 0x9BA5B4,
    accent: 0x61AFEF,
    accent_hover: 0x82C2F5,
    accent_fg: 0x101C29,
    diff_surface: 0x1B1E24,
    status_running: 0x61AFEF,
    status_approval: 0xE5C07B,
    status_error: 0xE06C75,
    status_ok: 0x98C379,
    stop_bg: 0x333944,
    stop_fg: 0xE6ECF5,
    ..PI_DARK_HEX
};

/// Gruvbox Dark palette: warm retro espresso surfaces with amber gold accents.
pub const GRUVBOX_DARK_HEX: PaletteHex = PaletteHex {
    canvas: 0x22201F,
    sidebar: 0x1C1A19,
    surface: 0x2C2927,
    surface_deep: 0x171514,
    user_bubble: 0x3D3529,
    hover: 0x36322F,
    active: 0x443E3A,
    border: 0x504945,
    border_focus: 0xFABD2F,
    text_primary: 0xF5EBD2,
    text_secondary: 0xD2C3A5,
    text_muted: 0xB3A487,
    accent: 0xFABD2F,
    accent_hover: 0xFCCC5B,
    accent_fg: 0x1F1A0C,
    diff_surface: 0x1D1B1A,
    status_running: 0x83A598,
    status_approval: 0xFE8019,
    status_error: 0xFB594B,
    status_ok: 0xB8BB26,
    stop_bg: 0x3C3733,
    stop_fg: 0xF5EBD2,
    ..PI_DARK_HEX
};

/// Everforest Dark palette: calm forest moss slate with sage green accents.
pub const EVERFOREST_DARK_HEX: PaletteHex = PaletteHex {
    canvas: 0x232A2E,
    sidebar: 0x1D2326,
    surface: 0x2D353B,
    surface_deep: 0x191F22,
    user_bubble: 0x334039,
    hover: 0x343F44,
    active: 0x3D484D,
    border: 0x475258,
    border_focus: 0xA7C080,
    text_primary: 0xEAE4D3,
    text_secondary: 0xC6C0AE,
    text_muted: 0xA4AE9E,
    accent: 0xA7C080,
    accent_hover: 0xBAD099,
    accent_fg: 0x162014,
    diff_surface: 0x1E2428,
    status_running: 0x7FBBB3,
    status_approval: 0xDBBC7F,
    status_error: 0xE67E80,
    status_ok: 0xA7C080,
    stop_bg: 0x364146,
    stop_fg: 0xEAE4D3,
    ..PI_DARK_HEX
};

/// Pure white canvas and rails, with restrained gray controls and dark ink.
pub const PURE_WHITE_HEX: PaletteHex = PaletteHex {
    canvas: 0xFFFFFF,
    sidebar: 0xFFFFFF,
    surface: 0xFFFFFF,
    surface_deep: 0xF5F5F5,
    user_bubble: 0xF0F0F0,
    hover: 0xF1F1F1,
    active: 0xE6E6E6,
    border: 0xD6D6D6,
    border_focus: 0x646464,
    text_primary: 0x141414,
    text_secondary: 0x404040,
    text_muted: 0x5A5A5A,
    accent: 0x242424,
    accent_hover: 0x000000,
    accent_fg: 0xFFFFFF,
    diff_surface: 0xF8F8F8,
    status_running: 0x3856A8,
    stop_bg: 0xE9E9E9,
    stop_fg: 0x161616,
    ..PI_LIGHT_HEX
};

/// Warm Charcoal Dark palette (Claude Dark).
pub const WARM_DARK_HEX: PaletteHex = PaletteHex {
    canvas: 0x262624,
    sidebar: 0x1F1F1D,
    surface: 0x30302E,
    surface_deep: 0x1A1917,
    user_bubble: 0x30302E,
    hover: 0x383734,
    active: 0x3D3C38,
    border: 0x3A3935,
    border_focus: 0x56544E,
    text_primary: 0xECEBE4,
    text_secondary: 0xA6A49B,
    text_muted: 0x74726A,
    accent: 0xD97757,
    accent_hover: 0xE28566,
    accent_fg: 0xFFFFFF,
    diff_surface: 0x1A1917,
    diff_add_bg: 0x1E2E24,
    diff_add_fg: 0x8AD1A3,
    diff_del_bg: 0x342020,
    diff_del_fg: 0xE68F8F,
    diff_hunk_fg: 0xA6A49B,
    status_running: 0xD97757,
    status_approval: 0xD9A757,
    status_error: 0xD96B6B,
    status_idle: 0x74726A,
    status_ok: 0x8AD1A3,
    stop_bg: 0x3D3C38,
    stop_fg: 0xECEBE4,
};

/// Warm Parchment Light palette (aligned with Claude Light).
pub const WARM_LIGHT_HEX: PaletteHex = PaletteHex {
    canvas: 0xFAF9F5,
    sidebar: 0xF3F1EA,
    surface: 0xFFFFFF,
    surface_deep: 0xF0EEE6,
    user_bubble: 0xF0EEE6,
    hover: 0xEAE7DE,
    active: 0xE4E0D5,
    border: 0xE6E3DA,
    border_focus: 0xC7C2B6,
    text_primary: 0x1F1E1D,
    text_secondary: 0x66645D,
    text_muted: 0x96938A,
    accent: 0xD97757,
    accent_hover: 0xC96848,
    accent_fg: 0xFFFFFF,
    diff_surface: 0xF0EEE6,
    diff_add_bg: 0xE6F4EA,
    diff_add_fg: 0x1E6F3D,
    diff_del_bg: 0xFCE8E6,
    diff_del_fg: 0xB3261E,
    diff_hunk_fg: 0x66645D,
    status_running: 0xD97757,
    status_approval: 0xB87D14,
    status_error: 0xC43E3E,
    status_idle: 0x96938A,
    status_ok: 0x1E6F3D,
    stop_bg: 0xE4E0D5,
    stop_fg: 0x1F1E1D,
};

/// Mist daylight. `canvas` is the floating pane, `sidebar` the window behind it.
pub const MIST_LIGHT_HEX: PaletteHex = PaletteHex {
    canvas: 0xFFFFFF,
    sidebar: 0xE9EBEE,
    surface: 0xFCFCFD,
    surface_deep: 0xF4F5F7,
    user_bubble: 0xF0F1F4,
    hover: 0xF2F3F5,
    active: 0xDADDE2,
    border: 0xD9DCE1,
    border_focus: 0x6F7A8C,
    text_primary: 0x1C1E22,
    text_secondary: 0x4F545D,
    text_muted: 0x5F6570,
    accent: 0x1C1E22,
    accent_hover: 0x34373E,
    accent_fg: 0xFFFFFF,
    diff_surface: 0xFFFFFF,
    diff_add_bg: 0xE8F5EC,
    diff_add_fg: 0x1D6B3A,
    diff_del_bg: 0xFCECEC,
    diff_del_fg: 0xA83232,
    diff_hunk_fg: 0x5F6570,
    status_running: 0x2F6FDE,
    status_approval: 0xC2500F,
    status_error: 0xB3282D,
    status_idle: 0x8A909B,
    status_ok: 0x1D6B3A,
    stop_bg: 0x1C1E22,
    stop_fg: 0xFFFFFF,
};

/// Mist night: identical hierarchy on neutral charcoal.
pub const MIST_DARK_HEX: PaletteHex = PaletteHex {
    canvas: 0x1C1E22,
    sidebar: 0x121316,
    surface: 0x222429,
    surface_deep: 0x17191D,
    user_bubble: 0x2A2D33,
    hover: 0x292C32,
    active: 0x31353C,
    border: 0x353941,
    border_focus: 0x8FA0B8,
    text_primary: 0xE6E8EB,
    text_secondary: 0xB4B9C2,
    text_muted: 0x9298A3,
    accent: 0xE6E8EB,
    accent_hover: 0xFFFFFF,
    accent_fg: 0x17181B,
    diff_surface: 0x17191D,
    diff_add_bg: 0x1C3227,
    diff_add_fg: 0x8FD6A8,
    diff_del_bg: 0x3A2225,
    diff_del_fg: 0xF0A0A0,
    diff_hunk_fg: 0x9298A3,
    status_running: 0x8AB0FF,
    status_approval: 0xF2955C,
    status_error: 0xFF8088,
    status_idle: 0x6C7582,
    status_ok: 0x8FD6A8,
    stop_bg: 0xE6E8EB,
    stop_fg: 0x17181B,
};

/// Gap between the floating Mist panes and the window edge.
pub const MIST_PANE_GAP: f32 = 10.;
/// Corner radius of a floating Mist pane.
pub const MIST_PANE_RADIUS: f32 = 14.;

/// Corner radius of the Mist composer once it is taller than its one-line capsule.
pub const MIST_COMPOSER_RADIUS: f32 = 20.;

/// Left and right breathing room around the conversation pane. It shrinks continuously as a
/// dock slides in, so opening one never adds a layout jump to the animation.
pub fn mist_pane_insets(style: UiStyle, left_dock: f32, right_dock: f32) -> (f32, f32) {
    if !style.is_mist() {
        return (0., 0.);
    }
    let inset = |dock: f32| (MIST_PANE_GAP - dock).clamp(0., MIST_PANE_GAP);
    (inset(left_dock), inset(right_dock))
}

/// Resolved `Hsla` design tokens for a [`UiStyle`] + [`UiThemeMode`].
#[derive(Debug, Clone)]
pub struct ThemeTokens {
    /// Shared width for prose and composer.
    pub reading_width: f32,
    /// Available space for the current composer.
    pub column_width: f32,
    /// Independent semantic text ramp. Does not scale the window or control geometry.
    pub ui_font_scale: f32,
    /// Top-level interface style (`Classic` Claude Code shell vs `TemperedSteel` prototype v5 shell).
    pub style: UiStyle,
    pub mode: UiThemeMode,
    pub hex: PaletteHex,
    pub canvas: Hsla,
    pub sidebar: Hsla,
    pub surface: Hsla,
    pub surface_deep: Hsla,
    pub user_bubble: Hsla,
    pub hover: Hsla,
    pub active: Hsla,
    pub border: Hsla,
    pub border_focus: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_fg: Hsla,
    pub diff_surface: Hsla,
    pub diff_add_bg: Hsla,
    pub diff_add_fg: Hsla,
    pub diff_del_bg: Hsla,
    pub diff_del_fg: Hsla,
    pub diff_hunk_fg: Hsla,
    pub status_running: Hsla,
    pub status_approval: Hsla,
    pub status_error: Hsla,
    pub status_idle: Hsla,
    pub status_ok: Hsla,
    pub stop_bg: Hsla,
    pub stop_fg: Hsla,
    pub scrim: Hsla,
    pub accent_tint: Hsla,
    /// Soft divider-free tonal tile fill (`text_primary` mixed at ~4%).
    pub tile: Hsla,
    /// Hovered tonal tile fill (`text_primary` mixed at ~7%).
    pub tile_hover: Hsla,
    /// Deeper tonal tile fill (`text_primary` mixed at ~10%).
    pub tile_deep: Hsla,
    /// Ultra-subtle edge stroke for floating cards and optional hairlines.
    pub border_subtle: Hsla,
}

/// Lifecycle badges for timeline summaries. Tool outcomes are counted independently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProcessStatus {
    Stopping,
    Retrying,
    WaitingModel,
    Thinking,
    Approval,
    Running,
    Failed,
    Completed,
    Stopped,
    Unsettled,
    Denied,
}

impl ProcessStatus {
    /// Keep lifecycle hues stable across custom accent palettes. Each pair is checked
    /// for contrast against the actual themes, including the tinted hover treatment.
    pub(crate) const fn summary_ink(self, dark: bool) -> u32 {
        let (light, night) = match self {
            Self::Completed => (0x16633B, 0x79DDA0),
            Self::Running => (0x224F9B, 0x91BFFF),
            Self::Stopped => (0x844310, 0xFFC074),
            Self::Failed => (0x962E38, 0xFF9DA6),
            Self::Unsettled => (0x4B5563, 0xB8C0CC),
            Self::Thinking => (0x64349B, 0xD1B3FF),
            Self::WaitingModel => (0x0C5E69, 0x83D8E0),
            Self::Approval | Self::Retrying => (0x665000, 0xF6DE84),
            Self::Stopping => (0x8A415E, 0xF0A7C3),
            Self::Denied => (0x783E74, 0xE6B3E3),
        };
        if dark { night } else { light }
    }
}

impl ThemeTokens {
    /// Whether the active UI style is the Tempered Steel prototype v5 interface.
    pub const fn is_steel(&self) -> bool {
        self.style.is_steel()
    }

    /// Whether the active UI style is the floating-pane Mist interface.
    pub const fn is_mist(&self) -> bool {
        self.style.is_mist()
    }

    /// Line height of prose, relative to a 16px root.
    pub fn reading_line(&self) -> f32 {
        if self.is_mist() {
            1.4
        } else {
            ASSISTANT_LINE_HEIGHT_REMS
        }
    }

    /// Colour of the window behind the panes, shared with the title bar.
    pub fn window_chrome(&self) -> Hsla {
        if self.is_steel() || self.is_mist() {
            self.sidebar
        } else {
            self.canvas
        }
    }

    /// Smoothly blends every semantic colour token between `self` and `other` at `t` in `[0, 1]`.
    pub fn lerp(&self, other: &Self, t: f32) -> Self {
        let p = t.clamp(0.0, 1.0);
        if p <= 0.0 {
            return self.clone();
        }
        if p >= 1.0 {
            return other.clone();
        }
        let mix = |a: Hsla, b: Hsla| {
            let ar: gpui_kit::Rgba = a.into();
            let br: gpui_kit::Rgba = b.into();
            gpui_kit::Rgba {
                r: ar.r + (br.r - ar.r) * p,
                g: ar.g + (br.g - ar.g) * p,
                b: ar.b + (br.b - ar.b) * p,
                a: ar.a + (br.a - ar.a) * p,
            }
            .into()
        };
        let mut out = other.clone();
        out.canvas = mix(self.canvas, other.canvas);
        out.sidebar = mix(self.sidebar, other.sidebar);
        out.surface = mix(self.surface, other.surface);
        out.surface_deep = mix(self.surface_deep, other.surface_deep);
        out.user_bubble = mix(self.user_bubble, other.user_bubble);
        out.hover = mix(self.hover, other.hover);
        out.active = mix(self.active, other.active);
        out.border = mix(self.border, other.border);
        out.border_focus = mix(self.border_focus, other.border_focus);
        out.text_primary = mix(self.text_primary, other.text_primary);
        out.text_secondary = mix(self.text_secondary, other.text_secondary);
        out.text_muted = mix(self.text_muted, other.text_muted);
        out.accent = mix(self.accent, other.accent);
        out.accent_hover = mix(self.accent_hover, other.accent_hover);
        out.accent_fg = mix(self.accent_fg, other.accent_fg);
        out.diff_surface = mix(self.diff_surface, other.diff_surface);
        out.diff_add_bg = mix(self.diff_add_bg, other.diff_add_bg);
        out.diff_add_fg = mix(self.diff_add_fg, other.diff_add_fg);
        out.diff_del_bg = mix(self.diff_del_bg, other.diff_del_bg);
        out.diff_del_fg = mix(self.diff_del_fg, other.diff_del_fg);
        out.diff_hunk_fg = mix(self.diff_hunk_fg, other.diff_hunk_fg);
        out.status_running = mix(self.status_running, other.status_running);
        out.status_approval = mix(self.status_approval, other.status_approval);
        out.status_error = mix(self.status_error, other.status_error);
        out.status_idle = mix(self.status_idle, other.status_idle);
        out.status_ok = mix(self.status_ok, other.status_ok);
        out.stop_bg = mix(self.stop_bg, other.stop_bg);
        out.stop_fg = mix(self.stop_fg, other.stop_fg);
        out.scrim = mix(self.scrim, other.scrim);
        out.accent_tint = mix(self.accent_tint, other.accent_tint);
        out.tile = mix(self.tile, other.tile);
        out.tile_hover = mix(self.tile_hover, other.tile_hover);
        out.tile_deep = mix(self.tile_deep, other.tile_deep);
        out.border_subtle = mix(self.border_subtle, other.border_subtle);
        out
    }

    /// Returns the full semantic token set for `mode` (infers `TemperedSteel` for the steel presets, `Classic` for the original 18).
    pub fn for_mode(mode: UiThemeMode) -> Self {
        let style = if mode.is_tempered_steel() {
            UiStyle::TemperedSteel
        } else if mode.is_mist() {
            UiStyle::Mist
        } else {
            UiStyle::Classic
        };
        Self::for_style(style, mode)
    }

    /// Returns the full semantic token set for an explicit `style` + `mode` pair.
    pub fn for_style(style: UiStyle, mode: UiThemeMode) -> Self {
        let hex = palette_hex_for_style(style, mode);
        let dark = mode.is_dark();
        let scrim: Hsla = rgb(if dark { 0x000000 } else { 0x181818 }).into();
        let accent: Hsla = rgb(hex.accent).into();
        let text_primary: Hsla = rgb(hex.text_primary).into();
        Self {
            style,
            mode,
            hex,
            reading_width: CONTENT_MAX_WIDTH,
            column_width: CONTENT_MAX_WIDTH,
            ui_font_scale: 1.,
            canvas: rgb(hex.canvas).into(),
            sidebar: rgb(hex.sidebar).into(),
            surface: rgb(hex.surface).into(),
            surface_deep: rgb(hex.surface_deep).into(),
            user_bubble: rgb(hex.user_bubble).into(),
            hover: rgb(hex.hover).into(),
            active: rgb(hex.active).into(),
            border: rgb(hex.border).into(),
            border_focus: rgb(hex.border_focus).into(),
            text_primary,
            text_secondary: rgb(hex.text_secondary).into(),
            text_muted: rgb(hex.text_muted).into(),
            accent,
            accent_hover: rgb(hex.accent_hover).into(),
            accent_fg: rgb(hex.accent_fg).into(),
            diff_surface: rgb(hex.diff_surface).into(),
            diff_add_bg: rgb(hex.diff_add_bg).into(),
            diff_add_fg: rgb(hex.diff_add_fg).into(),
            diff_del_bg: rgb(hex.diff_del_bg).into(),
            diff_del_fg: rgb(hex.diff_del_fg).into(),
            diff_hunk_fg: rgb(hex.diff_hunk_fg).into(),
            status_running: rgb(hex.status_running).into(),
            status_approval: rgb(hex.status_approval).into(),
            status_error: rgb(hex.status_error).into(),
            status_idle: rgb(hex.status_idle).into(),
            status_ok: rgb(hex.status_ok).into(),
            stop_bg: rgb(hex.stop_bg).into(),
            stop_fg: rgb(hex.stop_fg).into(),
            scrim: scrim.opacity(if dark { 0.56 } else { 0.32 }),
            accent_tint: accent.opacity(if dark { 0.12 } else { 0.10 }),
            tile: text_primary.opacity(if dark { 0.04 } else { 0.035 }),
            tile_hover: text_primary.opacity(if dark { 0.075 } else { 0.065 }),
            tile_deep: text_primary.opacity(if dark { 0.10 } else { 0.09 }),
            border_subtle: text_primary.opacity(if dark { 0.07 } else { 0.08 }),
        }
    }

    /// Navigation is a same-family inset surface rather than pure black.
    pub fn workbench_rail(&self) -> Hsla {
        self.sidebar
    }

    /// Quiet, theme-derived control rail embedded in a raised surface. Opaque so
    /// attached controls keep the same contrast over light, dark and custom themes.
    pub fn inset_control_surface(&self) -> Hsla {
        gpui_kit::base::animation::Lerp::lerp(&self.surface, &self.surface_deep, 0.48)
    }

    /// Form controls reserve one text line with breathing room for the preferred interface size.
    /// A smaller text preference never shrinks the pointer target.
    pub fn form_control_height(&self) -> f32 {
        FORM_CONTROL_HEIGHT + (self.ui_font_scale.clamp(1., 2.) - 1.) * 20.
    }

    /// Semantic interface typography, separate from reply/code sizing.
    pub fn ui_text(&self, size: f32) -> Pixels {
        px(size * self.ui_font_scale)
    }

    /// Soft elevated drop shadow for the floating composer capsule (PI-Desktop `--ds-shadow-composer`).
    pub fn shadow_composer(&self, focused: bool) -> Vec<BoxShadow> {
        self.shadow_composer_focus(if focused { 1.0 } else { 0.0 })
    }

    /// Ambient elevation only: editor focus is drawn once, by the shell's hairline.
    pub fn shadow_composer_focus(&self, focus: f32) -> Vec<BoxShadow> {
        let f = focus.clamp(0.0, 1.0);
        let dark = self.mode.is_dark();
        let black: Hsla = rgb(0x000000).into();
        vec![
            BoxShadow {
                color: black.opacity(if dark {
                    0.23 + 0.05 * f
                } else {
                    0.045 + 0.02 * f
                }),
                offset: point(px(0.0), px(3.0 + f)),
                blur_radius: px(12.0 + 3.0 * f),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: black.opacity(if dark {
                    0.16 + 0.10 * f
                } else {
                    0.03 + 0.03 * f
                }),
                offset: point(px(0.0), px(1.0 + f)),
                blur_radius: px(4.0 + 2.0 * f),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Barely visible lift of a Mist pane or tile over the window colour.
    pub fn shadow_pane(&self) -> Vec<BoxShadow> {
        let black: Hsla = rgb(0x000000).into();
        vec![BoxShadow {
            color: black.opacity(if self.mode.is_dark() { 0.30 } else { 0.08 }),
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(3.0),
            spread_radius: px(0.0),
            inset: false,
        }]
    }

    /// Subtle elevation shadow for inline cards, starter chips, and floating toasts.
    pub fn shadow_card(&self) -> Vec<BoxShadow> {
        let dark = self.mode.is_dark();
        let black: Hsla = rgb(0x000000).into();
        vec![
            BoxShadow {
                color: black.opacity(if dark { 0.34 } else { 0.08 }),
                offset: point(px(0.0), px(4.0)),
                blur_radius: px(14.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: black.opacity(if dark { 0.18 } else { 0.04 }),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(3.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Floating popover / dropdown menu shadow (PI-Desktop `--ds-shadow-dialog`).
    pub fn shadow_popover(&self) -> Vec<BoxShadow> {
        let dark = self.mode.is_dark();
        let black: Hsla = rgb(0x000000).into();
        vec![
            BoxShadow {
                color: black.opacity(if dark { 0.52 } else { 0.14 }),
                offset: point(px(0.0), px(10.0)),
                blur_radius: px(28.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: black.opacity(if dark { 0.26 } else { 0.06 }),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(6.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Modal dialog shadow (Settings / Search Palette).
    pub fn shadow_dialog(&self) -> Vec<BoxShadow> {
        let dark = self.mode.is_dark();
        let black: Hsla = rgb(0x000000).into();
        vec![BoxShadow {
            color: black.opacity(if dark { 0.60 } else { 0.18 }),
            offset: point(px(0.0), px(18.0)),
            blur_radius: px(48.0),
            spread_radius: px(0.0),
            inset: false,
        }]
    }

    /// Low-saturation status dot colour for a sidebar session state.
    pub fn sidebar_status_color(&self, status: SidebarStatus) -> Hsla {
        match status {
            SidebarStatus::Idle => self.status_idle,
            SidebarStatus::Running => self.status_running,
            SidebarStatus::Completed => self.status_ok,
            SidebarStatus::AwaitingApproval => self.status_approval,
            SidebarStatus::Error => self.status_error,
        }
    }

    /// Low-saturation status colour for an [`AgentState`].
    pub fn agent_state_color(&self, state: AgentState) -> Hsla {
        match state {
            AgentState::Idle => self.status_idle,
            AgentState::Thinking | AgentState::ExecutingTool => self.status_running,
            AgentState::AwaitingApproval => self.status_approval,
            AgentState::Cancelling => self.status_error,
        }
    }

    /// Low-saturation status colour for a [`ToolCardStatus`].
    pub fn tool_status_color(&self, status: ToolCardStatus) -> Hsla {
        match status {
            ToolCardStatus::PendingApproval => self.status_approval,
            ToolCardStatus::Running => self.status_running,
            ToolCardStatus::Succeeded => self.status_ok,
            ToolCardStatus::Failed => self.status_error,
            ToolCardStatus::Rejected | ToolCardStatus::Cancelled => self.status_idle,
        }
    }

    /// Foreground colour of one unified diff line.
    pub fn diff_line_fg(&self, kind: DiffLineKind) -> Hsla {
        match kind {
            DiffLineKind::Header => self.text_primary,
            DiffLineKind::Hunk => self.diff_hunk_fg,
            DiffLineKind::Added => self.diff_add_fg,
            DiffLineKind::Removed => self.diff_del_fg,
            DiffLineKind::Context => self.text_secondary,
        }
    }

    /// Optional background highlight of one unified diff line.
    pub fn diff_line_bg(&self, kind: DiffLineKind) -> Option<Hsla> {
        match kind {
            DiffLineKind::Added => Some(self.diff_add_bg),
            DiffLineKind::Removed => Some(self.diff_del_bg),
            _ => None,
        }
    }
}

/// Returns the Tempered Steel prototype v5 palette hex values (from `原型.html`),
/// with minor `text_muted`/`accent` nudges on `OneDark`, `CatppuccinLatte`, and `PureWhite`
/// so every surface satisfies WCAG AA contrast (>= 4.5).
pub const fn steel_palette_hex(mode: UiThemeMode) -> PaletteHex {
    match mode {
        UiThemeMode::TemperedSteelDark => TEMPERED_STEEL_DARK_HEX,
        UiThemeMode::TemperedSteelLight => TEMPERED_STEEL_LIGHT_HEX,
        UiThemeMode::TokyoNight => PaletteHex {
            canvas: 0x1A1C2A,
            sidebar: 0x151724,
            surface: 0x22263A,
            surface_deep: 0x12141F,
            user_bubble: 0x2A3050,
            hover: 0x272C44,
            active: 0x313856,
            border: 0x333A55,
            border_focus: 0x7AA2F7,
            text_primary: 0xE8ECFA,
            text_secondary: 0xB9C2E4,
            text_muted: 0x8E99C2,
            accent: 0x7AA2F7,
            accent_hover: 0x93B4FA,
            accent_fg: 0x10162A,
            diff_surface: 0x141726,
            diff_add_bg: 0x1B2B2A,
            diff_add_fg: 0x9ECE6A,
            diff_del_bg: 0x33202E,
            diff_del_fg: 0xF7768E,
            diff_hunk_fg: 0x7E88B0,
            status_running: 0x7AA2F7,
            status_approval: 0xE0AF68,
            status_error: 0xF7768E,
            status_idle: 0x5E688C,
            status_ok: 0x9ECE6A,
            stop_bg: 0x2B3050,
            stop_fg: 0xE8ECFA,
        },
        UiThemeMode::Nord => PaletteHex {
            canvas: 0x262B36,
            sidebar: 0x20242E,
            surface: 0x2F3542,
            surface_deep: 0x1C2029,
            user_bubble: 0x344155,
            hover: 0x343B49,
            active: 0x3C4456,
            border: 0x3E4658,
            border_focus: 0x88C0D0,
            text_primary: 0xEDF0F5,
            text_secondary: 0xC6CEDC,
            text_muted: 0x9AA6BA,
            accent: 0x88C0D0,
            accent_hover: 0x9CCEDB,
            accent_fg: 0x16222B,
            diff_surface: 0x20242E,
            diff_add_bg: 0x26332B,
            diff_add_fg: 0xA3BE8C,
            diff_del_bg: 0x37262B,
            diff_del_fg: 0xE38A93,
            diff_hunk_fg: 0x8A97AC,
            status_running: 0x81A1C1,
            status_approval: 0xEBCB8B,
            status_error: 0xE38A93,
            status_idle: 0x6B768C,
            status_ok: 0xA3BE8C,
            stop_bg: 0x39424F,
            stop_fg: 0xEDF0F5,
        },
        UiThemeMode::CatppuccinMocha => PaletteHex {
            canvas: 0x1E1E2E,
            sidebar: 0x181825,
            surface: 0x26263A,
            surface_deep: 0x151521,
            user_bubble: 0x322C4A,
            hover: 0x2E2E44,
            active: 0x383854,
            border: 0x3E3E58,
            border_focus: 0xCBA6F7,
            text_primary: 0xEDF0FA,
            text_secondary: 0xC3CBE6,
            text_muted: 0x9CA6C4,
            accent: 0xCBA6F7,
            accent_hover: 0xD8BAF9,
            accent_fg: 0x1C1730,
            diff_surface: 0x191926,
            diff_add_bg: 0x1F3129,
            diff_add_fg: 0xA6E3A1,
            diff_del_bg: 0x37222E,
            diff_del_fg: 0xF38BA8,
            diff_hunk_fg: 0x8E97B8,
            status_running: 0x89B4FA,
            status_approval: 0xFAB387,
            status_error: 0xF38BA8,
            status_idle: 0x6E7394,
            status_ok: 0xA6E3A1,
            stop_bg: 0x34344E,
            stop_fg: 0xEDF0FA,
        },
        UiThemeMode::PureBlack => PaletteHex {
            canvas: 0x000000,
            sidebar: 0x050505,
            surface: 0x121212,
            surface_deep: 0x0A0A0A,
            user_bubble: 0x1C1C1C,
            hover: 0x1A1A1A,
            active: 0x242424,
            border: 0x2A2A2A,
            border_focus: 0xB8C4D4,
            text_primary: 0xF4F4F4,
            text_secondary: 0xC4C4C4,
            text_muted: 0x9A9A9A,
            accent: 0xF2F2F2,
            accent_hover: 0xFFFFFF,
            accent_fg: 0x0A0A0A,
            diff_surface: 0x080808,
            diff_add_bg: 0x12241A,
            diff_add_fg: 0x4CC97E,
            diff_del_bg: 0x2A1517,
            diff_del_fg: 0xFF6F6A,
            diff_hunk_fg: 0x8A8A8A,
            status_running: 0xA8BFFF,
            status_approval: 0xFF9A52,
            status_error: 0xFF6F6A,
            status_idle: 0x6E6E6E,
            status_ok: 0x4CC97E,
            stop_bg: 0x262626,
            stop_fg: 0xF4F4F4,
        },
        UiThemeMode::WarmDark => PaletteHex {
            canvas: 0x1F1B18,
            sidebar: 0x191512,
            surface: 0x292420,
            surface_deep: 0x171310,
            user_bubble: 0x332A24,
            hover: 0x2F2822,
            active: 0x3A312A,
            border: 0x3D352D,
            border_focus: 0xD8A48A,
            text_primary: 0xF2EAE2,
            text_secondary: 0xCDBFB2,
            text_muted: 0xA08E7E,
            accent: 0xD97757,
            accent_hover: 0xE58E6E,
            accent_fg: 0x241209,
            diff_surface: 0x1A1512,
            diff_add_bg: 0x22301F,
            diff_add_fg: 0x9CC184,
            diff_del_bg: 0x38211C,
            diff_del_fg: 0xE88B7A,
            diff_hunk_fg: 0xA08E7E,
            status_running: 0xD8A48A,
            status_approval: 0xE0A458,
            status_error: 0xE06C5C,
            status_idle: 0x7A6C5E,
            status_ok: 0x8FB573,
            stop_bg: 0x3A2E26,
            stop_fg: 0xF2E6DA,
        },
        UiThemeMode::GruvboxDark => PaletteHex {
            canvas: 0x262423,
            sidebar: 0x201E1C,
            surface: 0x302C29,
            surface_deep: 0x1D1B19,
            user_bubble: 0x3A342C,
            hover: 0x35302B,
            active: 0x403A33,
            border: 0x45403A,
            border_focus: 0x83A598,
            text_primary: 0xF2E5BC,
            text_secondary: 0xD5C4A1,
            text_muted: 0xA89984,
            accent: 0xFABD2F,
            accent_hover: 0xFCD06B,
            accent_fg: 0x28210A,
            diff_surface: 0x22201D,
            diff_add_bg: 0x32361F,
            diff_add_fg: 0xB8BB26,
            diff_del_bg: 0x3D2622,
            diff_del_fg: 0xFB7A6B,
            diff_hunk_fg: 0xA89984,
            status_running: 0x83A598,
            status_approval: 0xFE8019,
            status_error: 0xFB594B,
            status_idle: 0x7C7261,
            status_ok: 0xB8BB26,
            stop_bg: 0x3C3836,
            stop_fg: 0xEBDBB2,
        },
        UiThemeMode::EverforestDark => PaletteHex {
            canvas: 0x272E33,
            sidebar: 0x21282D,
            surface: 0x2E363C,
            surface_deep: 0x1E2429,
            user_bubble: 0x35424A,
            hover: 0x333D44,
            active: 0x3B474F,
            border: 0x414E55,
            border_focus: 0x7FBBB3,
            text_primary: 0xE3E8D8,
            text_secondary: 0xBEC5B2,
            text_muted: 0x93A195,
            accent: 0xA7C080,
            accent_hover: 0xBAD099,
            accent_fg: 0x1C2616,
            diff_surface: 0x232A2E,
            diff_add_bg: 0x2C3A2A,
            diff_add_fg: 0xA7C080,
            diff_del_bg: 0x3A2C2E,
            diff_del_fg: 0xE67E80,
            diff_hunk_fg: 0x93A195,
            status_running: 0x7FBBB3,
            status_approval: 0xDBBC7F,
            status_error: 0xE67E80,
            status_idle: 0x75817A,
            status_ok: 0xA7C080,
            stop_bg: 0x374247,
            stop_fg: 0xE3E8D8,
        },
        UiThemeMode::OneDark => PaletteHex {
            canvas: 0x282C34,
            sidebar: 0x21252B,
            surface: 0x2F343F,
            surface_deep: 0x1F2329,
            user_bubble: 0x363D4A,
            hover: 0x343A45,
            active: 0x3E4654,
            border: 0x3E4451,
            border_focus: 0x61AFEF,
            text_primary: 0xE6EAF2,
            text_secondary: 0xABB2BF,
            text_muted: 0x9AA2B0,
            accent: 0x61AFEF,
            accent_hover: 0x82C2F5,
            accent_fg: 0x10151D,
            diff_surface: 0x23272F,
            diff_add_bg: 0x26382C,
            diff_add_fg: 0x98C379,
            diff_del_bg: 0x3B2A2E,
            diff_del_fg: 0xE06C75,
            diff_hunk_fg: 0x828997,
            status_running: 0x61AFEF,
            status_approval: 0xE5C07B,
            status_error: 0xE06C75,
            status_idle: 0x636D7E,
            status_ok: 0x98C379,
            stop_bg: 0x3A404D,
            stop_fg: 0xE6EAF2,
        },
        UiThemeMode::CatppuccinLatte => PaletteHex {
            canvas: 0xEFF1F5,
            sidebar: 0xE6E9EF,
            surface: 0xFFFFFF,
            surface_deep: 0xE9ECF2,
            user_bubble: 0xE4DCF5,
            hover: 0xE9EDF4,
            active: 0xDDE3EE,
            border: 0xCCD0DA,
            border_focus: 0x8839EF,
            text_primary: 0x4C4F69,
            text_secondary: 0x5C5F77,
            text_muted: 0x5E627A,
            accent: 0x7A2FE0,
            accent_hover: 0x6824C4,
            accent_fg: 0xFFFFFF,
            diff_surface: 0xF2F4F8,
            diff_add_bg: 0xE2F2E4,
            diff_add_fg: 0x2E8B4F,
            diff_del_bg: 0xFBE7EC,
            diff_del_fg: 0xD20F39,
            diff_hunk_fg: 0x8C8FA1,
            status_running: 0x1E66F5,
            status_approval: 0xDF8E1D,
            status_error: 0xD20F39,
            status_idle: 0x9CA0B0,
            status_ok: 0x40A02B,
            stop_bg: 0xDCE0E8,
            stop_fg: 0x4C4F69,
        },
        UiThemeMode::PureWhite => PaletteHex {
            canvas: 0xFAFAFA,
            sidebar: 0xF2F2F2,
            surface: 0xFFFFFF,
            surface_deep: 0xF0F0F0,
            user_bubble: 0xECECEC,
            hover: 0xF3F3F3,
            active: 0xE8E8E8,
            border: 0xE0E0E0,
            border_focus: 0x2E6E8E,
            text_primary: 0x171717,
            text_secondary: 0x525252,
            text_muted: 0x626262,
            accent: 0x171717,
            accent_hover: 0x333333,
            accent_fg: 0xFFFFFF,
            diff_surface: 0xF5F5F5,
            diff_add_bg: 0xE7F4EA,
            diff_add_fg: 0x1E7E46,
            diff_del_bg: 0xFCE9E7,
            diff_del_fg: 0xC83A3A,
            diff_hunk_fg: 0x8A8A8A,
            status_running: 0x2E6E8E,
            status_approval: 0xB7791F,
            status_error: 0xD64541,
            status_idle: 0xA3A3A3,
            status_ok: 0x2E9E5B,
            stop_bg: 0xE8E8E8,
            stop_fg: 0x262626,
        },
        other => palette_hex(other),
    }
}

/// Returns the palette hex values for the given UI style and theme preset.
pub const fn palette_hex_for_style(style: UiStyle, mode: UiThemeMode) -> PaletteHex {
    match style {
        UiStyle::Classic | UiStyle::Mist => palette_hex(mode),
        UiStyle::TemperedSteel => steel_palette_hex(mode),
    }
}

/// Returns the pure-integer palette hex values for `mode` (GPUI-independent for unit testing).
pub const fn palette_hex(mode: UiThemeMode) -> PaletteHex {
    match mode {
        UiThemeMode::TemperedSteelDark => TEMPERED_STEEL_DARK_HEX,
        UiThemeMode::TemperedSteelLight => TEMPERED_STEEL_LIGHT_HEX,
        UiThemeMode::PiDark => PI_DARK_HEX,
        UiThemeMode::PiLight => PI_LIGHT_HEX,
        UiThemeMode::WarmDark => WARM_DARK_HEX,
        UiThemeMode::WarmLight => WARM_LIGHT_HEX,
        UiThemeMode::TokyoNight => TOKYO_NIGHT_HEX,
        UiThemeMode::TokyoLight => TOKYO_LIGHT_HEX,
        UiThemeMode::CatppuccinMocha => CATPPUCCIN_MOCHA_HEX,
        UiThemeMode::CatppuccinLatte => CATPPUCCIN_LATTE_HEX,
        UiThemeMode::Nord => NORD_HEX,
        UiThemeMode::NordLight => NORD_LIGHT_HEX,
        UiThemeMode::OneDark => ONE_DARK_HEX,
        UiThemeMode::OneLight => ONE_LIGHT_HEX,
        UiThemeMode::GruvboxDark => GRUVBOX_DARK_HEX,
        UiThemeMode::GruvboxLight => GRUVBOX_LIGHT_HEX,
        UiThemeMode::EverforestDark => EVERFOREST_DARK_HEX,
        UiThemeMode::EverforestLight => EVERFOREST_LIGHT_HEX,
        UiThemeMode::PureBlack => PURE_BLACK_HEX,
        UiThemeMode::PureWhite => PURE_WHITE_HEX,
        UiThemeMode::MistLight => MIST_LIGHT_HEX,
        UiThemeMode::MistDark => MIST_DARK_HEX,
    }
}

/// Table chrome colours derived from the active palette (dark and light alike):
/// a high-contrast header foreground over a tonal band, soft row separators and
/// a hover/active pair that stays legible in every [`UiThemeMode`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TablePalette {
    /// Body background of a Markdown table.
    pub surface: Hsla,
    /// Alternate (even) row background; kept equal to `surface` so tables stay calm.
    pub even: Hsla,
    /// Header band background.
    pub head: Hsla,
    /// Header text colour.
    pub head_foreground: Hsla,
    /// Footer band background.
    pub foot: Hsla,
    /// Footer text colour.
    pub foot_foreground: Hsla,
    /// Row separator colour.
    pub row_border: Hsla,
    /// Hovered row background.
    pub hover: Hsla,
    /// Selected row background.
    pub active: Hsla,
    /// Selected row outline.
    pub active_border: Hsla,
}

/// Derives the [`TablePalette`] for `tokens`.
pub fn table_palette(tokens: &ThemeTokens) -> TablePalette {
    let row_border = gpui_kit::base::animation::Lerp::lerp(&tokens.surface, &tokens.border, 0.65);
    TablePalette {
        surface: tokens.surface,
        even: tokens.surface,
        head: tokens.inset_control_surface(),
        head_foreground: tokens.text_primary,
        foot: tokens.tile,
        foot_foreground: tokens.text_secondary,
        row_border,
        hover: tokens.hover,
        active: tokens.active,
        active_border: tokens.border_focus,
    }
}

/// Soft border colour shared by Markdown code blocks and embedded code headers.
pub fn markdown_frame_border(tokens: &ThemeTokens) -> Hsla {
    gpui_kit::base::animation::Lerp::lerp(&tokens.surface_deep, &tokens.border, 0.65)
}

/// Rich-text / Markdown [`TextViewStyle`] tuned for calm, high-contrast reading across themes.
pub fn text_view_style(tokens: &ThemeTokens, gpui_theme: &Theme) -> TextViewStyle {
    // `gpui-base` reserves 28px of top padding only when it draws its own
    // language badge; supplying `code_block_actions` suppresses that badge and
    // drops the inset to 14px, which lets the action chip overlap the first
    // code line. Reserve our own inset instead so the first line stays clear.
    let code_block = StyleRefinement::default()
        .bg(tokens.surface_deep)
        .border_1()
        .border_color(markdown_frame_border(tokens))
        .pt(px(CODE_BLOCK_TOP_INSET))
        .px(px(14.0))
        .pb(px(12.0))
        .rounded(px(CODE_BLOCK_RADIUS));

    // Markdown tables: fit their content while the reading column is wide
    // enough, wrap when it narrows and scroll horizontally below that floor, so
    // cells are never clipped vertically in a narrow column.
    let palette = table_palette(tokens);
    let mut table = StyleRefinement::default()
        .bg(tokens.surface)
        .border_1()
        .border_color(palette.row_border)
        .rounded(px(TABLE_RADIUS));
    table.overflow.x = Some(Overflow::Scroll);

    // `gpui-base` nests table cells inside the header row container, so keep
    // header vertical padding minimal instead of stacking full padding twice.
    let head_border = gpui_kit::base::animation::Lerp::lerp(&tokens.surface, &tokens.border, 0.90);
    let mut table_head = StyleRefinement::default()
        .bg(palette.head)
        .text_color(palette.head_foreground)
        .border_color(head_border)
        .pt(px(TABLE_HEAD_EXTRA_PY))
        .pb(px(TABLE_HEAD_EXTRA_PY));
    table_head.text.font_weight = Some(FontWeight::SEMIBOLD);

    // Use a transparent cell border color to quiet `gpui-base`'s vertical
    // column dividers while keeping horizontal row separators clean.
    let table_cell = StyleRefinement::default()
        .px(px(TABLE_CELL_PX))
        .py(px(TABLE_CELL_PY))
        .border_color(gpui_kit::transparent_black());

    type HeadingSizeFn =
        Arc<dyn Fn(u8, gpui_kit::Pixels) -> gpui_kit::Pixels + Send + Sync + 'static>;
    static HEADING_FONT_SIZE: std::sync::OnceLock<HeadingSizeFn> = std::sync::OnceLock::new();
    let heading_font_size = Some(Arc::clone(HEADING_FONT_SIZE.get_or_init(|| {
        Arc::new(|level, base| {
            let scale = HEADING_SCALE
                .get((level as usize).saturating_sub(1))
                .copied()
                .unwrap_or(1.0);
            base * scale
        })
    })));

    TextViewStyle {
        paragraph_gap: rems(0.75),
        heading_font_size,
        highlight_theme: gpui_theme.highlight_theme.clone(),
        code_block,
        table,
        table_head,
        table_cell,
        inline_code: HighlightStyle {
            color: Some(tokens.text_primary),
            background_color: Some(tokens.tile_hover),
            ..Default::default()
        },
        is_dark: tokens.mode.is_dark(),
        ..Default::default()
    }
}

/// Applies shared inline-code, blockquote and list-marker chrome onto a [`TextView`].
///
/// Kept translucent on inline code and quotes so the same refinement blends
/// cleanly over the reading canvas, user bubbles, cards and drawer previews.
pub fn apply_markdown_chrome(
    view: gpui_kit::component::text::TextView,
    tokens: &ThemeTokens,
) -> gpui_kit::component::text::TextView {
    let quote_bar = gpui_kit::base::animation::Lerp::lerp(
        &tokens.surface,
        &tokens.border_focus,
        if tokens.mode.is_dark() { 0.55 } else { 0.65 },
    );
    view.inline_code_style(
        StyleRefinement::default()
            .bg(tokens.tile_hover)
            .border_1()
            .border_color(tokens.border_subtle)
            .rounded(px(INLINE_CODE_RADIUS))
            .px(px(5.0))
            .py(px(1.0))
            .text_color(tokens.text_primary),
    )
    .blockquote_style(
        StyleRefinement::default()
            .bg(tokens.tile)
            .border_l_2()
            .border_color(quote_bar)
            .rounded_r(px(6.0))
            .pl(px(14.0))
            .pr(px(12.0))
            .py(px(8.0))
            .text_color(tokens.text_secondary),
    )
    .list_style(StyleRefinement::default().text_color(tokens.text_muted))
}

/// Applies the interface scale to GPUI components that use native rem text.
pub fn apply_native_type_scale(scale: f32, cx: &mut App) {
    let size = px(16. * quench_core::settings::normalize_type_scale(scale));
    if Theme::global(cx).font_size != size {
        Theme::update(cx, |theme| theme.font_size = size);
    }
}

/// Synchronizes `mode` onto `gpui-kit`'s global `Theme` and Base layer (`TextView`, inputs, scrollbars).
pub fn apply_to_gpui(mode: UiThemeMode, cx: &mut App) {
    let style = if mode.is_tempered_steel() {
        UiStyle::TemperedSteel
    } else if mode.is_mist() {
        UiStyle::Mist
    } else {
        UiStyle::Classic
    };
    apply_style_to_gpui(style, mode, cx);
}

/// Synchronizes an explicit `style` + `mode` pair onto `gpui-kit`'s global `Theme` and Base layer.
pub fn apply_style_to_gpui(style: UiStyle, mode: UiThemeMode, cx: &mut App) {
    let tokens = ThemeTokens::for_style(style, mode);
    apply_tokens_to_gpui(&tokens, mode, cx);
}

/// Projects an arbitrary (possibly mid-transition interpolated) [`ThemeTokens`] onto `gpui-kit`'s global `Theme`.
pub fn apply_tokens_to_gpui(tokens: &ThemeTokens, mode: UiThemeMode, cx: &mut App) {
    apply_tokens_to_gpui_ext(tokens, mode, true, cx);
}

/// Same as [`apply_tokens_to_gpui`], allowing callers mid-transition to defer the discrete
/// `Theme::change` polarity flip until halfway through the blend to prevent a frame-0 flash.
pub fn apply_tokens_to_gpui_ext(
    tokens: &ThemeTokens,
    mode: UiThemeMode,
    allow_mode_flip: bool,
    cx: &mut App,
) {
    let target_mode = if mode.is_dark() {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    if allow_mode_flip && Theme::global(cx).mode != target_mode {
        Theme::change(target_mode, None, cx);
    }

    Theme::update(cx, |theme| {
        theme.radius = px(ITEM_RADIUS);
        theme.radius_lg = px(CARD_RADIUS);
        theme.mono_font_family = if cfg!(target_os = "windows") {
            "Cascadia Mono".into()
        } else {
            "JetBrains Mono".into()
        };

        let c = &mut theme.colors;
        c.background = tokens.canvas;
        c.foreground = tokens.text_primary;
        c.muted = tokens.surface;
        c.muted_foreground = tokens.text_secondary;
        c.popover = tokens.surface;
        c.popover_foreground = tokens.text_primary;
        c.list_hover = tokens.hover;
        c.list_active = tokens.active;
        c.list_active_border = if tokens.is_steel() {
            tokens.border_focus
        } else {
            tokens.accent
        };
        c.switch = tokens.border;
        c.switch_thumb = if tokens.is_steel() {
            tokens.text_primary
        } else if tokens.is_mist() && tokens.mode.is_dark() {
            // The checked track is near-white here, so a white thumb would vanish.
            tokens.text_muted
        } else {
            rgb(0xFFFFFF).into()
        };
        c.accent = tokens.hover;
        c.accent_foreground = tokens.text_primary;
        c.border = tokens.border;
        c.input = tokens.border;
        c.ring = if tokens.is_steel() {
            tokens.border_focus
        } else {
            tokens.accent
        };
        c.caret = tokens.accent;
        c.selection = tokens.accent.opacity(0.24);

        c.primary = tokens.accent;
        c.primary_hover = tokens.accent_hover;
        c.primary_active = tokens.accent_hover;
        c.primary_foreground = tokens.accent_fg;
        c.button_primary = tokens.accent;
        c.button_primary_hover = tokens.accent_hover;
        c.button_primary_active = tokens.accent_hover;
        c.button_primary_foreground = tokens.accent_fg;

        c.secondary = tokens.surface;
        c.secondary_hover = tokens.hover;
        c.secondary_active = tokens.hover;
        c.secondary_foreground = tokens.text_primary;
        c.button_secondary = tokens.surface;
        c.button_secondary_hover = tokens.hover;
        c.button_secondary_active = tokens.hover;
        c.button_secondary_foreground = tokens.text_primary;

        c.sidebar = tokens.sidebar;
        c.sidebar_foreground = tokens.text_primary;
        c.sidebar_accent = tokens.hover;
        c.sidebar_accent_foreground = tokens.text_primary;
        c.sidebar_border = tokens.border;
        c.sidebar_primary = tokens.accent;
        c.sidebar_primary_foreground = tokens.accent_fg;

        c.warning = tokens.status_approval;
        c.warning_foreground = tokens.text_primary;
        c.info = tokens.accent;
        c.info_foreground = tokens.text_primary;
        c.success = tokens.status_ok;
        c.success_foreground = tokens.text_primary;
        c.danger = tokens.status_error;
        c.danger_hover = tokens.status_error;
        c.danger_active = tokens.status_error;
        c.danger_foreground = tokens.accent_fg;
        c.button_danger = tokens.status_error;
        c.button_danger_hover = tokens.status_error;
        c.button_danger_active = tokens.status_error;
        c.button_danger_foreground = tokens.accent_fg;
        c.link = tokens.accent;
        c.link_hover = tokens.accent_hover;
        c.link_active = tokens.accent_hover;

        c.scrollbar = tokens.canvas.opacity(0.0);
        c.scrollbar_thumb = tokens.border;
        c.scrollbar_thumb_hover = tokens.text_muted;
        c.overlay = tokens.scrim;
        c.title_bar = tokens.window_chrome();
        c.title_bar_border = tokens.border;

        // Markdown / data tables: high-contrast header text over a tonal band,
        // soft row separators and a hover/active pair shared by dark & light.
        let tables = table_palette(tokens);
        c.table = tables.surface;
        c.table_even = tables.even;
        c.table_head = tables.head;
        c.table_head_foreground = tables.head_foreground;
        c.table_foot = tables.foot;
        c.table_foot_foreground = tables.foot_foreground;
        c.table_row_border = tables.row_border;
        c.table_hover = tables.hover;
        c.table_active = tables.active;
        c.table_active_border = tables.active_border;
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn theme_tokens_lerp_preserves_endpoints_and_blends_midpoint() {
        use super::ThemeTokens;
        use crate::state::{UiStyle, UiThemeMode};
        let dark = ThemeTokens::for_style(UiStyle::TemperedSteel, UiThemeMode::TemperedSteelDark);
        let light = ThemeTokens::for_style(UiStyle::TemperedSteel, UiThemeMode::TemperedSteelLight);
        let start = dark.lerp(&light, 0.0);
        let end = dark.lerp(&light, 1.0);
        let mid = dark.lerp(&light, 0.5);
        assert_eq!(start.canvas, dark.canvas);
        assert_eq!(end.canvas, light.canvas);
        let dr: gpui_kit::Rgba = dark.canvas.into();
        let lr: gpui_kit::Rgba = light.canvas.into();
        let mr: gpui_kit::Rgba = mid.canvas.into();
        assert!((mr.r - (dr.r + lr.r) * 0.5).abs() < 0.01);
        assert!((mr.g - (dr.g + lr.g) * 0.5).abs() < 0.01);
        assert!((mr.b - (dr.b + lr.b) * 0.5).abs() < 0.01);
        assert_eq!(mid.style, UiStyle::TemperedSteel);
    }

    #[test]
    fn chat_content_width_tracks_visible_split_and_reading_preference() {
        use super::{CONTENT_MAX_WIDTH, conversation_content_width};
        use crate::motion::Layout;
        assert_eq!(conversation_content_width(1600., 1200.), 1152.);
        assert_eq!(conversation_content_width(1600., CONTENT_MAX_WIDTH), 712.);
        assert_eq!(conversation_content_width(320., 1400.), 272.);
        assert_eq!(conversation_content_width(420., 1400.), 360.);
        let unsplit = Layout::fit(1600., 0., 0.);
        let split = Layout::fit(1600., 240., 360.);
        let wider_dock = Layout::fit(1600., 240., 500.);
        let reading = 1400.;
        let actual = |layout: Layout| conversation_content_width(layout.column(), reading);
        assert!(actual(unsplit) > actual(split));
        assert!(actual(split) > actual(wider_dock));
        for viewport in [320., 520., 900., 1338., 1600.] {
            for (left, right) in [(0., 0.), (240., 0.), (240., 360.), (0., 800.)] {
                let column = Layout::fit(viewport, left, right).column();
                for reading in [480., 760., 1400.] {
                    let w = conversation_content_width(column, reading);
                    assert!(w >= 0. && w <= column && w <= reading);
                }
            }
        }
    }

    #[test]
    fn pure_palettes_keep_exact_canvas_and_round_trip_their_saved_keys() {
        assert_eq!(palette_hex(UiThemeMode::PureBlack).canvas, 0x000000);
        assert_eq!(palette_hex(UiThemeMode::PureWhite).canvas, 0xFFFFFF);
        assert_eq!(palette_hex(UiThemeMode::PureBlack).sidebar, 0x000000);
        assert_eq!(palette_hex(UiThemeMode::PureWhite).sidebar, 0xFFFFFF);
        for mode in UiThemeMode::ALL {
            assert_eq!(UiThemeMode::from_setting(Some(mode.as_str())), mode);
            assert_eq!(mode.toggled().toggled(), mode);
            assert_ne!(mode.is_dark(), mode.toggled().is_dark());
        }
    }

    #[test]
    fn appearance_typography_preserves_old_axes_and_inherits_for_fresh_profiles() {
        use quench_core::AppSettings;
        let fresh = AppearanceTypography::from_settings(&AppSettings::default());
        assert_eq!(
            fresh,
            AppearanceTypography {
                interface: 1.,
                reply: 1.,
                prompt: 1.
            }
        );

        let mut settings = AppSettings {
            ui_font_scale: Some(1.125),
            ..AppSettings::default()
        };
        let inherited = AppearanceTypography::from_settings(&settings);
        assert_eq!(
            inherited,
            AppearanceTypography {
                interface: 1.125,
                reply: 1.125,
                prompt: 1.125
            }
        );

        settings.reply_font_scale_factor = Some(1.25);
        let split = AppearanceTypography::from_settings(&settings);
        assert_eq!(
            split,
            AppearanceTypography {
                interface: 1.125,
                reply: 1.25,
                prompt: 1.25
            }
        );

        settings.font_scale = Some("compact".into());
        settings.reply_font_scale = Some("comfortable".into());
        settings.reply_font_scale_factor = None;
        let migrated = AppearanceTypography::from_settings(&settings);
        assert_eq!(migrated.interface, 1.125);
        assert_eq!(migrated.prompt * TEXT_BODY_PX, 13.);
        assert_eq!(migrated.reply * TEXT_BODY_PX, 15.);

        settings.reply_font_scale = None;
        assert_eq!(
            AppearanceTypography::from_settings(&settings).reply * TEXT_BODY_PX,
            13.
        );
        settings.reply_font_scale_factor = Some(1.25);
        let override_reply = AppearanceTypography::from_settings(&settings);
        assert_eq!(override_reply.reply, 1.25);
        assert_eq!(override_reply.prompt * TEXT_BODY_PX, 13.);

        let mut tokens = ThemeTokens::for_mode(UiThemeMode::PiDark);
        tokens.ui_font_scale = split.interface;
        assert_eq!(tokens.ui_text(TEXT_UI_PX), px(TEXT_UI_PX * 1.125));
    }

    use super::*;

    #[test]
    fn form_density_preserves_target_size_and_spacing_hierarchy() {
        let mut t = ThemeTokens::for_mode(UiThemeMode::PureWhite);
        t.ui_font_scale = 0.8;
        assert_eq!(t.form_control_height(), 38.);
        t.ui_font_scale = 1.;
        assert_eq!(t.form_control_height(), 38.);
        t.ui_font_scale = 1.5;
        assert_eq!(t.form_control_height(), 48.);
        t.ui_font_scale = 2.;
        assert_eq!(t.form_control_height(), 58.);
        assert_eq!(
            (FORM_LABEL_GAP, FORM_ROW_GAP, FORM_CARD_PADDING),
            (7., 14., 18.)
        );
    }

    #[test]
    fn sidebar_geometry_matches_the_reference_shell() {
        // Values transcribed from the reference sidebar stylesheet; a drift here means
        // the shell no longer lines up with pi-desktop's column and row metrics.
        assert_eq!(SIDEBAR_WIDTH, 275.0);
        assert_eq!(SIDEBAR_WIDTH_MIN, 240.0);
        assert_eq!(SIDEBAR_WIDTH_MAX, 520.0);
        assert_eq!(SIDEBAR_PX, 8.0);
        assert_eq!(SIDEBAR_HEADER_HEIGHT, 46.0);
        assert_eq!(SIDEBAR_ROW_HEIGHT, 32.0);
        assert_eq!(SIDEBAR_ROW_RADIUS, 10.0);
        // `--leading-row` 18px plus 10px of vertical padding.
        assert_eq!(SESSION_ROW_HEIGHT, 28.0);
        assert_eq!(SESSION_ROW_GAP, 1.0);
        // The 20px status gutter plus the 6px trailing pad keeps titles aligned.
        assert_eq!(SESSION_ROW_STATUS_GUTTER, 20.0);
        assert_eq!(SESSION_GROUP_INDENT, 22.0);
        // Checked at compile time so the metrics cannot drift apart silently.
        const {
            assert!(SIDEBAR_WIDTH_MIN < SIDEBAR_WIDTH && SIDEBAR_WIDTH < SIDEBAR_WIDTH_MAX);
            assert!(SESSION_ROW_HEIGHT < SIDEBAR_ROW_HEIGHT);
            assert!(SESSION_ROW_STATUS_GUTTER + SIDEBAR_PX <= SIDEBAR_WIDTH);
        }
    }

    #[test]
    fn warm_dark_palette_matches_claude_charcoal_spec() {
        let p = palette_hex(UiThemeMode::WarmDark);
        assert_eq!(p.canvas, 0x262624);
        assert_eq!(p.sidebar, 0x1F1F1D);
        assert_eq!(p.surface, 0x30302E);
        assert_eq!(p.surface_deep, 0x1A1917);
        assert_eq!(p.user_bubble, 0x30302E);
        assert_eq!(p.hover, 0x383734);
        assert_eq!(p.active, 0x3D3C38);
        assert_eq!(p.border, 0x3A3935);
        assert_eq!(p.border_focus, 0x56544E);
        assert_eq!(p.text_primary, 0xECEBE4);
        assert_eq!(p.text_secondary, 0xA6A49B);
        assert_eq!(p.text_muted, 0x74726A);
        assert_eq!(p.accent, 0xD97757);
        assert_eq!(p.accent_hover, 0xE28566);
        assert_eq!(p.diff_add_bg, 0x1E2E24);
        assert_eq!(p.diff_add_fg, 0x8AD1A3);
        assert_eq!(p.diff_del_bg, 0x342020);
        assert_eq!(p.diff_del_fg, 0xE68F8F);
        assert_eq!(p.status_running, 0xD97757);
        assert_eq!(p.status_approval, 0xD9A757);
        assert_eq!(p.status_error, 0xD96B6B);
        assert_eq!(p.status_idle, 0x74726A);
    }

    #[test]
    fn warm_light_palette_matches_claude_cream_spec() {
        let p = palette_hex(UiThemeMode::WarmLight);
        assert_eq!(p.canvas, 0xFAF9F5);
        assert_eq!(p.sidebar, 0xF3F1EA);
        assert_eq!(p.surface, 0xFFFFFF);
        assert_eq!(p.surface_deep, 0xF0EEE6);
        assert_eq!(p.user_bubble, 0xF0EEE6);
        assert_eq!(p.hover, 0xEAE7DE);
        assert_eq!(p.active, 0xE4E0D5);
        assert_eq!(p.border, 0xE6E3DA);
        assert_eq!(p.border_focus, 0xC7C2B6);
        assert_eq!(p.text_primary, 0x1F1E1D);
        assert_eq!(p.text_secondary, 0x66645D);
        assert_eq!(p.text_muted, 0x96938A);
        assert_eq!(p.accent, 0xD97757);
        assert_eq!(p.accent_hover, 0xC96848);
    }

    #[test]
    fn quench_palettes_keep_default_and_active_text_legible() {
        fn luminance(hex: u32) -> f64 {
            let channel = |shift: u32| {
                let value = f64::from((hex >> shift) & 255) / 255.;
                if value <= 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            channel(16) * 0.2126 + channel(8) * 0.7152 + channel(0) * 0.0722
        }
        let contrast = |a, b| {
            let (a, b) = (luminance(a), luminance(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        };
        for mode in [
            UiThemeMode::TemperedSteelDark,
            UiThemeMode::TemperedSteelLight,
            UiThemeMode::PiDark,
            UiThemeMode::PiLight,
            UiThemeMode::TokyoNight,
            UiThemeMode::TokyoLight,
            UiThemeMode::CatppuccinMocha,
            UiThemeMode::CatppuccinLatte,
            UiThemeMode::Nord,
            UiThemeMode::NordLight,
            UiThemeMode::OneDark,
            UiThemeMode::OneLight,
            UiThemeMode::GruvboxDark,
            UiThemeMode::GruvboxLight,
            UiThemeMode::EverforestDark,
            UiThemeMode::EverforestLight,
            UiThemeMode::PureBlack,
            UiThemeMode::PureWhite,
            UiThemeMode::MistLight,
            UiThemeMode::MistDark,
        ] {
            let p = palette_hex(mode);
            if matches!(mode, UiThemeMode::PureBlack | UiThemeMode::PureWhite) {
                assert_eq!(p.sidebar, p.canvas);
            } else {
                assert_ne!(p.sidebar, p.canvas);
            }
            for bg in [p.canvas, p.sidebar, p.surface] {
                for fg in [p.text_primary, p.text_secondary, p.text_muted, p.accent] {
                    assert!(contrast(fg, bg) >= 4.5, "{mode:?}: {fg:06X} on {bg:06X}");
                }
            }
            assert!(contrast(p.accent, p.accent_fg) >= 4.5);
        }
        for mode in UiThemeMode::STEEL_ALL {
            let p = steel_palette_hex(mode);
            assert_ne!(p.sidebar, p.canvas, "steel {mode:?}");
            for bg in [p.canvas, p.sidebar, p.surface] {
                for fg in [p.text_primary, p.text_secondary, p.text_muted, p.accent] {
                    assert!(
                        contrast(fg, bg) >= 4.5,
                        "steel {mode:?}: {fg:06X} on {bg:06X}"
                    );
                }
            }
            assert!(contrast(p.accent, p.accent_fg) >= 4.5, "steel {mode:?}");
        }
    }

    #[test]
    fn mist_insets_shrink_continuously_and_leave_other_styles_untouched() {
        assert_eq!(mist_pane_insets(UiStyle::Classic, 0., 0.), (0., 0.));
        assert_eq!(mist_pane_insets(UiStyle::TemperedSteel, 0., 0.), (0., 0.));
        assert_eq!(
            mist_pane_insets(UiStyle::Mist, 0., 275.),
            (MIST_PANE_GAP, 0.)
        );
        let mut previous = MIST_PANE_GAP;
        for step in 0..=40 {
            let (inset, _) = mist_pane_insets(UiStyle::Mist, step as f32 * 0.5, 0.);
            assert!(inset <= previous && previous - inset <= 0.5 + f32::EPSILON);
            previous = inset;
        }
        assert_eq!(previous, 0.);
    }

    #[test]
    fn status_colours_remain_distinct_across_both_themes() {
        for mode in UiThemeMode::ALL {
            let tokens = ThemeTokens::for_mode(mode);
            let colors = [
                tokens.sidebar_status_color(SidebarStatus::Idle),
                tokens.sidebar_status_color(SidebarStatus::Running),
                tokens.sidebar_status_color(SidebarStatus::AwaitingApproval),
                tokens.sidebar_status_color(SidebarStatus::Error),
            ];
            let mut formatted: Vec<String> = colors.iter().map(|c| format!("{c:?}")).collect();
            formatted.sort();
            formatted.dedup();
            assert_eq!(formatted.len(), colors.len());
        }
    }

    #[test]
    fn text_view_style_tracks_mode_scrolls_tables_and_keeps_header_contrast() {
        for mode in UiThemeMode::ALL {
            let tokens = ThemeTokens::for_mode(mode);
            let style = text_view_style(&tokens, &Theme::default());

            assert_eq!(style.is_dark, mode.is_dark(), "{mode:?}");

            // Narrow reading columns scroll horizontally instead of clipping cells.
            assert_eq!(style.table.overflow.x, Some(Overflow::Scroll), "{mode:?}");
            assert_eq!(style.table.background, Some(tokens.surface.into()));

            // Header text is the primary ink over a calm inset tonal band, never
            // body-surface ink, and must not stack full vertical padding on top
            // of the nested cell padding.
            let palette = table_palette(&tokens);
            let expected_head = tokens.inset_control_surface();
            let expected_row_border =
                gpui_kit::base::animation::Lerp::lerp(&tokens.surface, &tokens.border, 0.65);
            assert_eq!(palette.head, expected_head);
            assert_eq!(palette.head_foreground, tokens.text_primary);
            assert_eq!(palette.row_border, expected_row_border);
            assert_eq!(style.table.border_color, Some(palette.row_border));
            assert_eq!(style.table_head.background, Some(palette.head.into()));
            assert_eq!(style.table_head.text.color, Some(palette.head_foreground));
            assert_eq!(
                style.table_head.text.font_weight,
                Some(FontWeight::SEMIBOLD)
            );
            assert_eq!(
                style.table_head.padding.top,
                Some(px(TABLE_HEAD_EXTRA_PY).into())
            );
            assert_eq!(
                style.table_head.padding.bottom,
                Some(px(TABLE_HEAD_EXTRA_PY).into())
            );
            assert_eq!(
                style.table_cell.padding.left,
                Some(px(TABLE_CELL_PX).into())
            );
            assert_eq!(style.table_cell.padding.top, Some(px(TABLE_CELL_PY).into()));
            assert_eq!(
                style.table_cell.border_color,
                Some(gpui_kit::transparent_black())
            );
            assert_eq!(
                style.code_block.border_color,
                Some(markdown_frame_border(&tokens))
            );
            assert_eq!(
                style.code_block.padding.top,
                Some(px(CODE_BLOCK_TOP_INSET).into())
            );
            assert_eq!(style.inline_code.color, Some(tokens.text_primary));
            assert_eq!(style.inline_code.background_color, Some(tokens.tile_hover));

            let heading = style.heading_font_size.as_ref().expect("heading scale");
            let base = px(TEXT_BODY_PX);
            assert_eq!(heading(1, base), base * HEADING_SCALE[0]);
            assert_eq!(heading(2, base), base * HEADING_SCALE[1]);
            assert_eq!(heading(3, base), base * HEADING_SCALE[2]);
            for level in 4..=6u8 {
                assert_eq!(heading(level, base), base, "H{level}");
            }
        }
    }

    #[test]
    fn table_palette_differs_between_dark_and_light_palettes() {
        let dark_tokens = ThemeTokens::for_mode(UiThemeMode::WarmDark);
        let light_tokens = ThemeTokens::for_mode(UiThemeMode::WarmLight);
        let dark = table_palette(&dark_tokens);
        let light = table_palette(&light_tokens);
        assert_eq!(dark.head, dark_tokens.inset_control_surface());
        assert_eq!(light.head, light_tokens.inset_control_surface());
        assert_ne!(format!("{dark:?}"), format!("{light:?}"));
    }
}
