//! GPUI-facing widgets for the warm Claude-inspired workbench.
//!
//! | module              | region                                                          |
//! | ------------------- | --------------------------------------------------------------- |
//! | [`top_bar`]         | minimal 46px header: sidebar toggle, session title, branch, ctx |
//! | [`sidebar`]         | serene 248px session rail with hover-only actions               |
//! | [`timeline`]        | centered 780px reading stream with single-line tool step rows   |
//! | [`approval`]        | inline elevated review card with terracotta accent bar          |
//! | [`composer`]        | floating 18px rounded input capsule with model/workspace pills  |
//! | [`settings`]        | modal drawer (Providers / Appearance / Editor)                  |
//! | [`worktree_panel`]  | worktree diff review and safe merge confirmation sheet          |
//!
//! Every render function consumes [`ThemeTokens`] from [`crate::theme`] and a plain snapshot of
//! [`crate::state::AppState`] / [`crate::state::WorkbenchState`], reporting intents back to
//! [`crate::QuenchApp`] through closures. No view ever touches files, git, or the LLM directly.

pub mod approval;
pub mod composer;
pub mod settings;
pub mod sidebar;
pub mod timeline;
pub mod top_bar;
pub mod worktree_panel;

use gpui_kit::Hsla;

use crate::state::ToolCardStatus;
use crate::theme::ThemeTokens;

/// Colour of a tool status indicator dot resolved from the active palette.
pub fn status_color(status: ToolCardStatus, tokens: &ThemeTokens) -> Hsla {
    tokens.tool_status_color(status)
}
