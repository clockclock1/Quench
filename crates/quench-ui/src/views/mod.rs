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
//! | [`context_popover`]   | compact top-right context budget inspector & Compact trigger     |
//! | [`worktree_drawer`]   | 360px right Worktree diff/merge & session-touched Files drawer   |
//! | [`worktree_panel`]    | compatibility facade re-exporting worktree diff/merge helpers    |
//! | [`shortcuts_overlay`]  | `F1` keyboard-shortcut cheat sheet overlay                        |
//!
//! Every render function consumes [`ThemeTokens`] from [`crate::theme`] and a plain snapshot of
//! [`crate::state::AppState`] / [`crate::state::WorkbenchState`], reporting intents back to
//! [`crate::QuenchApp`] through closures. No view ever touches files, git, or the LLM directly.

/// The task checklist and the input capsule use the same physical conversation column.
/// Insets belong inside the flexible parent (never a 100% card plus outside margins).
pub(crate) fn composer_lane(tokens: &crate::theme::ThemeTokens) -> gpui_kit::Div {
    use gpui_kit::{Styled as _, div, px};
    div()
        .w_full()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .items_center()
        .px(px(crate::theme::CHAT_SCROLL_GUTTER
            + crate::theme::conversation_content_gutter(
                tokens.column_width,
            )))
}

pub(crate) fn composer_column(tokens: &crate::theme::ThemeTokens) -> gpui_kit::Div {
    use gpui_kit::{Styled as _, div, px};
    div()
        .w_full()
        .min_w(px(0.))
        .max_w(px(crate::theme::conversation_content_cap(
            tokens.column_width,
            tokens.reading_width,
        )))
}

pub(crate) mod agent_runs;
pub mod approval;
pub mod composer;
pub mod compression_panel;
pub mod context_popover;
pub(crate) mod controls;
pub(crate) mod home;
pub(crate) mod mist;
mod nav_motion;
#[cfg(all(test, feature = "ui-test-support"))]
mod permission_default_window_tests;
pub mod rewind_modal;
pub mod search_modal;
pub mod settings;
mod settings_controls;
pub mod settings_management;
pub mod settings_studio;
mod settings_system;
pub mod shortcuts_overlay;
pub mod sidebar;
pub mod terminal_panel;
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

/// Decodes a `data:image/...;base64,...` URL into a renderable GPUI [`Image`], cached on the UI
/// thread so keystrokes and repaints never re-run base64 decoding.
pub(crate) fn gpui_image_from_data_url(data_url: &str) -> Option<Arc<Image>> {
    use std::cell::RefCell;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    const MAX_ENTRIES: usize = 16;
    type ImageCacheEntry = (u64, usize, Option<Arc<Image>>);

    thread_local! {
        static CACHE: RefCell<Vec<ImageCacheEntry>> = const { RefCell::new(Vec::new()) };
    }

    let mut hasher = DefaultHasher::new();
    data_url.hash(&mut hasher);
    let key_hash = hasher.finish();
    let key_len = data_url.len();

    CACHE.with(|cache| {
        let mut entries = cache.borrow_mut();
        if let Some(pos) = entries
            .iter()
            .position(|(h, l, _)| *h == key_hash && *l == key_len)
        {
            return entries[pos].2.clone();
        }
        let decoded = decode_data_url_image(data_url)
            .and_then(|(mime, bytes)| gpui_image_from_mime_bytes(&mime, bytes));
        if entries.len() >= MAX_ENTRIES {
            entries.remove(0);
        }
        entries.push((key_hash, key_len, decoded.clone()));
        decoded
    })
}

/// Cached variant of [`gpui_image_from_mime_bytes`] that avoids cloning raw preview buffers on
/// every repaint.
pub(crate) fn gpui_image_from_mime_bytes_cached(mime: &str, bytes: &[u8]) -> Option<Arc<Image>> {
    use std::cell::RefCell;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    const MAX_ENTRIES: usize = 8;
    type ImageCacheEntry = (u64, usize, Option<Arc<Image>>);

    thread_local! {
        static CACHE: RefCell<Vec<ImageCacheEntry>> = const { RefCell::new(Vec::new()) };
    }

    if bytes.is_empty() {
        return None;
    }
    let mut hasher = DefaultHasher::new();
    mime.hash(&mut hasher);
    bytes.len().hash(&mut hasher);
    // Hash head + tail slices so large images stay O(1) to key while avoiding collisions.
    let head = &bytes[..bytes.len().min(256)];
    let tail = &bytes[bytes.len().saturating_sub(256)..];
    head.hash(&mut hasher);
    tail.hash(&mut hasher);
    let key_hash = hasher.finish();
    let key_len = bytes.len();

    CACHE.with(|cache| {
        let mut entries = cache.borrow_mut();
        if let Some(pos) = entries
            .iter()
            .position(|(h, l, _)| *h == key_hash && *l == key_len)
        {
            return entries[pos].2.clone();
        }
        let decoded = gpui_image_from_mime_bytes(mime, bytes.to_vec());
        if entries.len() >= MAX_ENTRIES {
            entries.remove(0);
        }
        entries.push((key_hash, key_len, decoded.clone()));
        decoded
    })
}
