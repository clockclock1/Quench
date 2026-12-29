//! Tempered Steel palette shared across the Quench interactive TUI.

use ratatui::style::Color;

/// Canvas / primary transcript background (`#12161B`).
pub const BG_CANVAS: Color = Color::Rgb(18, 22, 27);
/// Elevated card / panel surface (`#1C2027`).
pub const BG_SURFACE: Color = Color::Rgb(28, 32, 39);
/// Recessed input / code block / deep card background (`#0E1013`).
pub const BG_DEEP: Color = Color::Rgb(14, 16, 19);
/// Header / status bar background (`#101317`).
pub const BG_CHROME: Color = Color::Rgb(16, 19, 23);
/// Highlighted selection row (`#252C37`).
pub const BG_ACTIVE: Color = Color::Rgb(37, 44, 55);
/// Subtle green tint for added diff lines.
pub const BG_DIFF_ADD: Color = Color::Rgb(20, 42, 30);
/// Subtle red tint for removed diff lines.
pub const BG_DIFF_DEL: Color = Color::Rgb(48, 24, 28);

/// Primary crisp hairline border (`#4C586A`, readable on dark conhost & WT).
pub const BORDER: Color = Color::Rgb(76, 88, 106);
/// Steel blue focus border (`#5B9BD5`).
pub const BORDER_FOCUS: Color = Color::Rgb(91, 155, 213);

/// Quench tempered-steel orange accent (`#F97316`).
pub const ACCENT: Color = Color::Rgb(249, 115, 22);
/// Warm amber for approvals / warnings / plan hints (`#F59E0B`).
pub const WARN: Color = Color::Rgb(245, 158, 11);
/// Emerald green for success / additions (`#34D399`).
pub const OK: Color = Color::Rgb(52, 211, 153);
/// Soft red for errors / deletions (`#F87171`).
pub const ERR: Color = Color::Rgb(248, 113, 113);
/// Cyan for headings / plan mode / hunk headers (`#38BDF8`).
pub const INFO: Color = Color::Rgb(56, 189, 248);

/// Primary high-contrast foreground (`#E6EDF3`).
pub const TEXT_PRIMARY: Color = Color::Rgb(230, 237, 243);
/// Secondary foreground (`#9BA7B4`).
pub const TEXT_SECONDARY: Color = Color::Rgb(155, 167, 180);
/// Muted hint / metadata foreground (`#8492A4`).
pub const TEXT_MUTED: Color = Color::Rgb(132, 146, 164);
