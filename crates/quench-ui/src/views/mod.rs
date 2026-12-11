//! GPUI-facing widgets for the four workbench regions.
//!
//! | module      | region                                                         |
//! | ----------- | -------------------------------------------------------------- |
//! | [`top_bar`] | workspace switch, model, runtime state light, live token usage  |
//! | [`timeline`]| virtualized conversation stream with markdown and tool cards    |
//! | [`approval`]| human-in-the-loop approval dock with diff / command detail      |
//! | [`composer`]| multiline prompt input with Enter / Shift+Enter and Stop        |
//!
//! Every render function takes the resolved [`Theme`] plus a plain snapshot of
//! [`crate::state::AppState`] and returns user intents to [`crate::QuenchApp`] through closures.
//! No module here reads files, runs commands or calls a model.

pub mod approval;
pub mod composer;
pub mod sidebar;
pub mod timeline;
pub mod top_bar;

use crate::state::ToolCardStatus;
use gpui_kit::component::theme::Theme;
use gpui_kit::{Hsla, rgb};

/// Re-export so views can name the theme without reaching into `gpui_kit`.
pub type ViewTheme = Theme;

/// Colour of a runtime / tool status light.
pub fn status_color(status: ToolCardStatus) -> Hsla {
    match status {
        ToolCardStatus::PendingApproval => rgb(0xf59e0b).into(),
        ToolCardStatus::Running => rgb(0x8b5cf6).into(),
        ToolCardStatus::Succeeded => rgb(0x22c55e).into(),
        ToolCardStatus::Failed => rgb(0xef4444).into(),
        ToolCardStatus::Rejected => rgb(0x71717a).into(),
        ToolCardStatus::Cancelled => rgb(0xa1a1aa).into(),
    }
}
