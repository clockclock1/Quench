//! Serene 248px collapsible session rail.
//!
//! Top action row: a full-width rounded `+ New chat` button paired with a compact `+ ⎇` worktree
//! icon button. Each 36px session row displays only a small status dot, a single-line truncated
//! title and an optional tiny worktree branch icon; rename and delete buttons remain
//! hidden until the row is hovered or active.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::{
    App, Entity, Hsla, InteractiveElement as _, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use quench_core::{SessionId, SessionMeta};

use crate::state::{DirtyDeletePrompt, SidebarStatus, WorkbenchState};
use crate::theme::{
    CARD_RADIUS, ITEM_RADIUS, SESSION_ROW_HEIGHT, SIDEBAR_PX, SIDEBAR_WIDTH, TEXT_SMALL_PX,
    TEXT_UI_PX, TOP_BAR_HEIGHT, ThemeTokens,
};

/// Expanded width of the left session rail (re-exported for callers/tests).
pub const SIDEBAR_WIDTH_PX: f32 = SIDEBAR_WIDTH;

/// Longest branch label rendered in auxiliary helpers before ellipsis.
pub const MAX_BRANCH_CHARS: usize = 18;

/// Human-readable label of a sidebar status light.
pub fn sidebar_status_label(status: SidebarStatus) -> &'static str {
    match status {
        SidebarStatus::Idle => "idle",
        SidebarStatus::Running => "running",
        SidebarStatus::AwaitingApproval => "awaiting approval",
        SidebarStatus::Error => "error",
    }
}

/// Low-saturation status dot colour resolved from [`ThemeTokens`].
pub fn sidebar_status_color(status: SidebarStatus, tokens: &ThemeTokens) -> Hsla {
    tokens.sidebar_status_color(status)
}

/// Abbreviates a worktree branch for compact tooltips/badges.
pub fn short_branch_label(branch: &str) -> String {
    let trimmed = branch.trim();
    let head: String = trimmed.chars().take(MAX_BRANCH_CHARS).collect();
    if trimmed.chars().count() > MAX_BRANCH_CHARS {
        format!("{head}…")
    } else {
        head
    }
}

/// Whether hover/active inline actions (rename, delete) should appear on a session row.
pub fn row_actions_visible(active: bool, hovered: bool, renaming: bool) -> bool {
    !renaming && (active || hovered)
}

/// Callback invoked by sidebar actions that need no session id.
pub type SidebarCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// Callback invoked by sidebar rows targeting a specific session.
pub type SessionCallback = Rc<dyn Fn(SessionId, &mut Window, &mut App)>;

/// Hover state callback for one session row (`true` on enter, `false` on leave).
pub type HoverCallback = Rc<dyn Fn(SessionId, bool, &mut Window, &mut App)>;

/// Callbacks the sidebar reports user intents through.
#[derive(Clone)]
pub struct SidebarActions {
    /// `+ New chat` — create a session in the primary workspace.
    pub create_normal: SidebarCallback,
    /// `⎇` — create a session on an isolated git worktree.
    pub create_worktree: SidebarCallback,
    /// Select a session.
    pub select: SessionCallback,
    /// Pointer hover entered/left a row.
    pub hover: HoverCallback,
    /// Start editing a session title inline.
    pub start_rename: SessionCallback,
    /// Save the edited title.
    pub commit_rename: SessionCallback,
    /// Abandon the title edit.
    pub cancel_rename: SidebarCallback,
    /// Delete a session (may come back as a forced-confirmation prompt).
    pub delete: SessionCallback,
    /// Delete a session and its dirty worktree.
    pub force_delete: SessionCallback,
    /// Leave the dirty worktree alone and keep the session.
    pub cancel_delete: SidebarCallback,
}

fn status_dot(color: Hsla) -> impl IntoElement {
    div().flex_none().size(px(6.5)).rounded_full().bg(color)
}

/// Renders the serene 248px left session rail.
pub fn render(
    workbench: &WorkbenchState,
    rename_input: Entity<InputState>,
    actions: SidebarActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let active = workbench.active_session_id.clone();
    let hovered = workbench.hovered_session.clone();
    let renaming = workbench.renaming_session.clone();
    let dirty = workbench.dirty_delete_prompt.clone();

    let mut list = div()
        .id("session-list")
        .flex()
        .flex_col()
        .size_full()
        .gap(px(2.0))
        .overflow_y_scroll();

    for meta in &workbench.sessions {
        let row_view = RowView {
            active: active.as_ref() == Some(&meta.id),
            hovered: hovered.as_ref() == Some(&meta.id),
            status: workbench.session_status(&meta.id),
            renaming: renaming.as_ref() == Some(&meta.id),
            dirty: dirty
                .as_ref()
                .filter(|prompt| prompt.session_id == meta.id)
                .cloned(),
        };
        list = list.child(session_row(
            meta,
            row_view,
            rename_input.clone(),
            &actions,
            tokens,
        ));
    }

    if workbench.sessions.is_empty() {
        list = list.child(
            div().px(px(10.0)).py(px(12.0)).child(
                Label::new("No conversations yet")
                    .text_size(px(TEXT_SMALL_PX))
                    .text_color(tokens.text_muted),
            ),
        );
    }

    let create_normal = actions.create_normal.clone();
    let create_worktree = actions.create_worktree.clone();
    let worktree_available = workbench.worktree_available;

    div()
        .flex_none()
        .flex()
        .flex_col()
        .w(px(SIDEBAR_WIDTH_PX))
        .h_full()
        .bg(tokens.sidebar)
        .border_r_1()
        .border_color(tokens.border.opacity(0.45))
        .child(
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .w_full()
                .h(px(TOP_BAR_HEIGHT))
                .px(px(SIDEBAR_PX))
                .border_b_1()
                .border_color(tokens.border.opacity(0.45))
                .child(
                    div().flex_1().min_w(px(0.0)).child(
                        Button::new("new-session")
                            .icon(Icon::new(IconName::Plus).size(px(14.0)))
                            .label("New chat")
                            .small()
                            .secondary()
                            .w_full()
                            .h(px(28.0))
                            .rounded(px(ITEM_RADIUS))
                            .on_click(move |_, window, cx| create_normal(window, cx)),
                    ),
                )
                .child(
                    Button::new("new-worktree-session")
                        .icon(Icon::new(IconName::GitBranchPlus).size(px(15.0)))
                        .small()
                        .secondary()
                        .outline()
                        .w(px(30.0))
                        .h(px(28.0))
                        .rounded(px(ITEM_RADIUS))
                        .text_color(if worktree_available {
                            tokens.text_secondary
                        } else {
                            tokens.text_muted
                        })
                        .hover({
                            let fg = tokens.text_primary;
                            let bg = tokens.hover;
                            move |style| style.text_color(fg).bg(bg)
                        })
                        .disabled(!worktree_available)
                        .tooltip(if worktree_available {
                            "New Worktree session"
                        } else {
                            "Worktree unavailable (not a Git repository)"
                        })
                        .on_click(move |_, window, cx| create_worktree(window, cx)),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .px(px(SIDEBAR_PX))
                .py(px(6.0))
                .child(list),
        )
}

struct RowView {
    active: bool,
    hovered: bool,
    status: SidebarStatus,
    renaming: bool,
    dirty: Option<DirtyDeletePrompt>,
}

fn session_row(
    meta: &SessionMeta,
    row_view: RowView,
    rename_input: Entity<InputState>,
    actions: &SidebarActions,
    tokens: &ThemeTokens,
) -> Stateful<gpui_kit::Div> {
    let RowView {
        active,
        hovered,
        status,
        renaming,
        dirty,
    } = row_view;
    let id = meta.id.clone();

    let background = if active {
        tokens.surface
    } else if hovered {
        tokens.hover
    } else {
        tokens.sidebar
    };
    let hover_bg = tokens.hover;

    let select = actions.select.clone();
    let select_id = id.clone();
    let hover_cb = actions.hover.clone();
    let hover_id = id.clone();
    let mut row = div()
        .id(SharedString::from(format!("session-{}", meta.id.as_str())))
        .flex()
        .flex_col()
        .gap_1()
        .w_full()
        .rounded(px(ITEM_RADIUS))
        .bg(background)
        .hover(move |style| style.bg(hover_bg))
        .on_hover(move |is_hovered, window, cx| {
            hover_cb(hover_id.clone(), *is_hovered, window, cx);
        })
        .cursor_pointer()
        .on_click(move |_, window, cx| select(select_id.clone(), window, cx));

    let dot = status_dot(sidebar_status_color(status, tokens));
    let mut line = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .w_full()
        .h(px(SESSION_ROW_HEIGHT))
        .px(px(8.0))
        .child(dot);

    if renaming {
        let commit = actions.commit_rename.clone();
        let commit_id = id.clone();
        let cancel = actions.cancel_rename.clone();
        line = line
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(Input::new(&rename_input).small()),
            )
            .child(
                Button::new("save-rename")
                    .label("Save")
                    .small()
                    .primary()
                    .on_click(move |_, window, cx| commit(commit_id.clone(), window, cx)),
            )
            .child(
                Button::new("cancel-rename")
                    .icon(
                        Icon::new(IconName::X)
                            .size(px(13.0))
                            .text_color(tokens.text_muted),
                    )
                    .small()
                    .ghost()
                    .tooltip("Cancel rename")
                    .on_click(move |_, window, cx| cancel(window, cx)),
            );
    } else {
        let title_color = if active {
            tokens.text_primary
        } else {
            tokens.text_secondary
        };
        line = line.child(
            div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                Label::new(meta.title.clone())
                    .text_size(px(TEXT_UI_PX))
                    .text_color(title_color),
            ),
        );

        if meta.worktree_branch.is_some() {
            line = line.child(
                Icon::new(IconName::GitBranch)
                    .size(px(12.0))
                    .text_color(tokens.text_muted),
            );
        }

        if row_actions_visible(active, hovered, renaming) {
            let start = actions.start_rename.clone();
            let start_id = id.clone();
            let delete = actions.delete.clone();
            let delete_id = id.clone();
            line = line
                .child(
                    Button::new(SharedString::from(format!("rename-{}", meta.id.as_str())))
                        .icon(
                            Icon::new(IconName::Pencil)
                                .size(px(13.0))
                                .text_color(tokens.text_muted),
                        )
                        .small()
                        .ghost()
                        .tooltip("Rename")
                        .on_click(move |_, window, cx| start(start_id.clone(), window, cx)),
                )
                .child(
                    Button::new(SharedString::from(format!("delete-{}", meta.id.as_str())))
                        .icon(
                            Icon::new(IconName::X)
                                .size(px(13.0))
                                .text_color(tokens.text_muted),
                        )
                        .small()
                        .ghost()
                        .tooltip("Delete")
                        .on_click(move |_, window, cx| delete(delete_id.clone(), window, cx)),
                );
        }
    }

    row = row.child(line);

    if let Some(prompt) = dirty {
        let force = actions.force_delete.clone();
        let force_id = prompt.session_id;
        let cancel = actions.cancel_delete.clone();
        row = row.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .w_full()
                .p(px(8.0))
                .rounded(px(CARD_RADIUS))
                .bg(tokens.surface)
                .border_1()
                .border_color(tokens.status_error.opacity(0.6))
                .child(
                    Label::new("Uncommitted worktree changes")
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.status_error),
                )
                .child(
                    Label::new(prompt.status)
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(
                            Button::new("force-delete")
                                .label("Force delete")
                                .small()
                                .danger()
                                .on_click(move |_, window, cx| force(force_id.clone(), window, cx)),
                        )
                        .child(
                            Button::new("cancel-delete")
                                .label("Cancel")
                                .small()
                                .ghost()
                                .on_click(move |_, window, cx| cancel(window, cx)),
                        ),
                ),
        );
    }

    row
}

/// Resolves the branch badge shown for a worktree session, if any.
pub fn branch_badge(meta: &SessionMeta) -> Option<String> {
    meta.worktree_branch
        .as_deref()
        .map(|branch| format!("⎇ {}", short_branch_label(branch)))
}

/// Convenience for callers that only need the absolute worktree path of a prompt.
pub fn dirty_worktree_path(prompt: Option<&DirtyDeletePrompt>) -> Option<PathBuf> {
    prompt.map(|prompt| prompt.worktree_path.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::UiThemeMode;

    #[test]
    fn sidebar_status_label_names_every_state() {
        assert_eq!(sidebar_status_label(SidebarStatus::Idle), "idle");
        assert_eq!(sidebar_status_label(SidebarStatus::Running), "running");
        assert_eq!(
            sidebar_status_label(SidebarStatus::AwaitingApproval),
            "awaiting approval"
        );
        assert_eq!(sidebar_status_label(SidebarStatus::Error), "error");
    }

    #[test]
    fn sidebar_status_color_is_distinct_per_state() {
        let tokens = ThemeTokens::for_mode(UiThemeMode::WarmDark);
        let statuses = [
            SidebarStatus::Idle,
            SidebarStatus::Running,
            SidebarStatus::AwaitingApproval,
            SidebarStatus::Error,
        ];
        let mut seen = Vec::new();
        for status in statuses {
            let color = format!("{:?}", sidebar_status_color(status, &tokens));
            assert!(!seen.contains(&color), "duplicate colour for {status:?}");
            seen.push(color);
        }
        assert_eq!(seen.len(), 4);
        assert_eq!(
            sidebar_status_color(SidebarStatus::AwaitingApproval, &tokens),
            tokens.status_approval
        );
    }

    #[test]
    fn row_actions_only_appear_on_hover_or_active() {
        assert!(!row_actions_visible(false, false, false));
        assert!(row_actions_visible(true, false, false));
        assert!(row_actions_visible(false, true, false));
        assert!(!row_actions_visible(true, true, true));
    }

    #[test]
    fn short_branch_label_abbreviates_long_branches() {
        assert_eq!(short_branch_label("main"), "main");
        assert_eq!(short_branch_label(" quench/s-1a2b "), "quench/s-1a2b");
        let long = "quench/really-long-feature-branch-name";
        let short = short_branch_label(long);
        assert!(short.ends_with('…'));
        assert_eq!(short.chars().count(), MAX_BRANCH_CHARS + 1);
        assert!(short.starts_with("quench/really-long"));
    }

    #[test]
    fn branch_badge_only_shows_for_worktree_sessions() {
        let mut meta = SessionMeta::new(
            SessionId::new("sess-1").expect("id"),
            "title",
            PathBuf::from("C:/work"),
            "deepseek-chat",
        );
        assert_eq!(branch_badge(&meta), None);
        meta.worktree_branch = Some("quench/sess-1".to_string());
        assert_eq!(branch_badge(&meta), Some("⎇ quench/sess-1".to_string()));
    }
}
