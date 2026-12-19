//! GPUI-facing widgets for the Claude Code Desktop + Zed inspired workbench.
//!
//! | module                | region                                                           |
//! | --------------------- | ---------------------------------------------------------------- |
//! | [`top_bar`]           | 40px split integrated titlebar: brand, title, branch, search, ctx |
//! | [`sidebar`]           | 248px session rail with Pinned/Recents, hover actions & Settings  |
//! | [`timeline`]          | centered 760px stream with borderless prose & 28px tool steps    |
//! | [`approval`]          | inline elevated review card above the composer                   |
//! | [`todo_strip`]        | compact todo progress strip above the composer                    |
//! | [`composer`]          | floating 18px rounded capsule with `/` commands & 30×30 send/stop|
//! | [`settings`]          | 640×500 modal drawer (Providers / Appearance / Editor / Shortcuts)|
//! | [`search_modal`]      | `Ctrl+K` session search & quick command palette                  |
//! | [`plans_panel`]       | plan-artifact drawer: list, raw preview, reopen & execute        |
//! | [`context_popover`]   | compact top-right context budget inspector & Compact trigger     |
//! | [`worktree_drawer`]   | 360px right Worktree diff/merge & session-touched Files drawer   |
//! | [`worktree_panel`]    | compatibility facade re-exporting worktree diff/merge helpers    |
//! | [`shortcuts_overlay`]  | `F1` keyboard-shortcut cheat sheet overlay                        |
//!
//! Every render function consumes [`ThemeTokens`] from [`crate::theme`] and a plain snapshot of
//! [`crate::state::AppState`] / [`crate::state::WorkbenchState`], reporting intents back to
//! [`crate::QuenchApp`] through closures. No view ever touches files, git, or the LLM directly.

pub mod approval;
pub mod composer;
pub mod context_popover;
pub mod plans_panel;
pub mod search_modal;
pub mod settings;
mod settings_controls;
pub mod settings_market;
pub mod settings_studio;
mod settings_system;
pub mod shortcuts_overlay;
pub mod sidebar;
pub mod timeline;
pub mod todo_strip;
pub mod top_bar;
pub mod worktree_drawer;
pub mod worktree_panel;

use std::sync::Arc;

use gpui_kit::{Hsla, Image, ImageFormat};

use crate::state::{ToolCardStatus, decode_data_url_image};
use crate::theme::ThemeTokens;

/// Colour of a tool status indicator dot resolved from the active palette.
pub fn status_color(status: ToolCardStatus, tokens: &ThemeTokens) -> Hsla {
    tokens.tool_status_color(status)
}

/// Converts raw image bytes and a MIME type into a GPUI [`Image`] handle for real pixel rendering.
pub(crate) fn gpui_image_from_mime_bytes(mime: &str, bytes: Vec<u8>) -> Option<Arc<Image>> {
    if bytes.is_empty() {
        return None;
    }
    let lower = mime.to_ascii_lowercase();
    let format = if lower.contains("png") {
        ImageFormat::Png
    } else if lower.contains("jpeg") || lower.contains("jpg") {
        ImageFormat::Jpeg
    } else if lower.contains("webp") {
        ImageFormat::Webp
    } else if lower.contains("gif") {
        ImageFormat::Gif
    } else if lower.contains("bmp") {
        ImageFormat::Bmp
    } else if lower.contains("svg") {
        ImageFormat::Svg
    } else {
        return None;
    };
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

/// Decodes a `data:image/...;base64,...` URL into a renderable GPUI [`Image`].
pub(crate) fn gpui_image_from_data_url(data_url: &str) -> Option<Arc<Image>> {
    let (mime, bytes) = decode_data_url_image(data_url)?;
    gpui_image_from_mime_bytes(&mime, bytes)
}
