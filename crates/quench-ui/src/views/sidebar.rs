//! Region 0 — the collapsible session sidebar.
//!
//! Lists every persisted session with its live status light, lets the user create a normal or
//! isolated (`git worktree`) session, select one, rename it inline and delete it. A delete that
//! would drop uncommitted worktree changes stops here and asks for a forced confirmation.
//!
//! The module renders a plain snapshot of [`WorkbenchState`] and reports intents through
//! [`SidebarActions`]; it never talks to the kernel, the disk or the git binary.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::theme::Theme;
use gpui_kit::{
    App, Entity, Hsla, InteractiveElement as _, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled, Window, div, px, rgb,
};
use quench_core::{SessionId, SessionMeta};

use crate::state::{DirtyDeletePrompt, SidebarStatus, WorkbenchState};

/// Width of the expanded sidebar.
pub const SIDEBAR_WIDTH: f32 = 256.0;

/// Longest branch label rendered before it is abbreviated with an ellipsis.
pub const MAX_BRANCH_CHARS: usize = 18;

/// Human readable label of a sidebar status light.
pub fn sidebar_status_label(status: SidebarStatus) -> &'static str {
    match status {
        SidebarStatus::Idle => "idle",
        SidebarStatus::Running => "running",
        SidebarStatus::AwaitingApproval => "awaiting approval",
        SidebarStatus::Error => "error",
    }
}

/// Colour of a sidebar status light: green idle, blue running, amber approval, red error.
pub fn sidebar_status_color(status: SidebarStatus) -> Hsla {
    match status {
        SidebarStatus::Idle => rgb(0x22c55e).into(),
        SidebarStatus::Running => rgb(0x3b82f6).into(),
        SidebarStatus::AwaitingApproval => rgb(0xf59e0b).into(),
        SidebarStatus::Error => rgb(0xef4444).into(),
    }
}

/// Abbreviates a worktree branch for the compact `⎇` badge.
pub fn short_branch_label(branch: &str) -> String {
    let trimmed = branch.trim();
    let head: String = trimmed.chars().take(MAX_BRANCH_CHARS).collect();
    if trimmed.chars().count() > MAX_BRANCH_CHARS {
        format!("{head}…")
    } else {
        head
    }
}

/// Callback invoked by sidebar buttons that need no session identifier.
pub type SidebarCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// Callback invoked by sidebar rows targeting a specific session.
pub type SessionCallback = Rc<dyn Fn(SessionId, &mut Window, &mut App)>;

/// Callbacks the sidebar reports user intents through.
///
/// Every field is an `Rc` so one closure can be attached to any number of session rows.
#[derive(Clone)]
pub struct SidebarActions {
    /// `+ 新会话` — create a session in the primary workspace.
    pub create_normal: SidebarCallback,
    /// `+ Worktree` — create a session on an isolated git worktree.
    pub create_worktree: SidebarCallback,
    /// `«` — collapse the sidebar.
    pub collapse: SidebarCallback,
    /// Select a session.
    pub select: SessionCallback,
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

/// A small filled circle used as a status light.
fn status_dot(color: Hsla) -> impl IntoElement {
    div().flex_none().size(px(8.0)).rounded_full().bg(color)
}

/// Renders the session list.
pub fn render(
    workbench: &WorkbenchState,
    rename_input: Entity<InputState>,
    actions: SidebarActions,
    theme: &Theme,
) -> impl IntoElement {
    let theme = theme.clone();
    let active = workbench.active_session_id.clone();
    let renaming = workbench.renaming_session.clone();
    let dirty = workbench.dirty_delete_prompt.clone();

    let mut list = div()
        .id("session-list")
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .gap_1()
        .py(px(6.0))
        .overflow_y_scroll();

    for meta in &workbench.sessions {
        let row_view = RowView {
            active: active.as_ref() == Some(&meta.id),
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
            &theme,
        ));
    }

    if workbench.sessions.is_empty() {
        list = list.child(
            div().px(px(10.0)).py(px(6.0)).child(
                Label::new("No sessions yet")
                    .text_xs()
                    .text_color(theme.muted_foreground),
            ),
        );
    }

    let create_normal = actions.create_normal.clone();
    let create_worktree = actions.create_worktree.clone();
    let collapse = actions.collapse.clone();
    let worktree_available = workbench.worktree_available;

    div()
        .flex_none()
        .flex()
        .flex_col()
        .w(px(SIDEBAR_WIDTH))
        .h_full()
        .border_r_1()
        .border_color(theme.border)
        .bg(theme.muted)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .w_full()
                .px(px(8.0))
                .py(px(8.0))
                .border_b_1()
                .border_color(theme.border)
                .child(
                    Button::new("new-session")
                        .label("+ 新会话")
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| create_normal(window, cx)),
                )
                .child(
                    Button::new("new-worktree-session")
                        .label("+ Worktree")
                        .small()
                        .outline()
                        .disabled(!worktree_available)
                        .tooltip("Create the session on an isolated git worktree")
                        .on_click(move |_, window, cx| create_worktree(window, cx)),
                )
                .child(
                    Button::new("collapse-sidebar")
                        .label("«")
                        .small()
                        .ghost()
                        .tooltip("Hide the session list")
                        .on_click(move |_, window, cx| collapse(window, cx)),
                ),
        )
        .child(list)
}

struct RowView {
    active: bool,
    status: SidebarStatus,
    renaming: bool,
    dirty: Option<DirtyDeletePrompt>,
}

/// One session row plus, when it is waiting for one, its dirty-worktree confirmation.
fn session_row(
    meta: &SessionMeta,
    row_view: RowView,
    rename_input: Entity<InputState>,
    actions: &SidebarActions,
    theme: &Theme,
) -> Stateful<gpui_kit::Div> {
    let RowView {
        active,
        status,
        renaming,
        dirty,
    } = row_view;
    let id = meta.id.clone();
    let muted = theme.muted_foreground;
    let background = if active { theme.accent } else { theme.muted };

    let select = actions.select.clone();
    let select_id = id.clone();
    let mut row = div()
        .id(SharedString::from(format!("session-{}", meta.id.as_str())))
        .flex()
        .flex_col()
        .gap_1()
        .w_full()
        .px(px(8.0))
        .py(px(6.0))
        .rounded(theme.radius)
        .bg(background)
        .cursor_pointer()
        .on_click(move |_, window, cx| select(select_id.clone(), window, cx));

    let mut head = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .w_full()
        .child(status_dot(sidebar_status_color(status)))
        .child({
            let mut column = div().flex_1().min_w(px(0.0)).flex().flex_col().gap_1();
            column = if renaming {
                column.child(Input::new(&rename_input).small())
            } else {
                column.child(
                    Label::new(meta.title.clone())
                        .text_sm()
                        .text_color(theme.foreground),
                )
            };
            if let Some(branch) = meta.worktree_branch.as_deref() {
                column = column.child(
                    Label::new(SharedString::from(format!(
                        "⎇ {}",
                        short_branch_label(branch)
                    )))
                    .text_xs()
                    .text_color(muted),
                );
            }
            column
        })
        .child(
            Label::new(sidebar_status_label(status))
                .text_xs()
                .text_color(muted),
        );

    if renaming {
        let commit = actions.commit_rename.clone();
        let commit_id = id.clone();
        let cancel = actions.cancel_rename.clone();
        head = head
            .child(
                Button::new("save-rename")
                    .label("Save")
                    .small()
                    .primary()
                    .on_click(move |_, window, cx| commit(commit_id.clone(), window, cx)),
            )
            .child(
                Button::new("cancel-rename")
                    .label("Cancel")
                    .small()
                    .ghost()
                    .on_click(move |_, window, cx| cancel(window, cx)),
            );
    } else {
        let start = actions.start_rename.clone();
        let start_id = id.clone();
        let delete = actions.delete.clone();
        let delete_id = id.clone();
        head = head
            .child(
                Button::new(SharedString::from(format!("rename-{}", meta.id.as_str())))
                    .label("✎")
                    .small()
                    .ghost()
                    .tooltip("Rename this session")
                    .on_click(move |_, window, cx| start(start_id.clone(), window, cx)),
            )
            .child(
                Button::new(SharedString::from(format!("delete-{}", meta.id.as_str())))
                    .label("×")
                    .small()
                    .ghost()
                    .tooltip("Delete this session")
                    .on_click(move |_, window, cx| delete(delete_id.clone(), window, cx)),
            );
    }
    row = row.child(head);

    if let Some(prompt) = dirty {
        let force = actions.force_delete.clone();
        let force_id = prompt.session_id;
        let cancel = actions.cancel_delete.clone();
        row = row.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .p(px(6.0))
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.danger)
                .child(
                    Label::new("Worktree has uncommitted changes")
                        .text_xs()
                        .text_color(theme.danger),
                )
                .child(
                    Label::new(prompt.worktree_path.display().to_string())
                        .text_xs()
                        .text_color(muted),
                )
                .child(Label::new(prompt.status).text_xs().text_color(muted))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(
                            Button::new("force-delete")
                                .label("Force Delete")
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

/// Resolves the branch badge shown next to a session title, when it has a worktree.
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
        let statuses = [
            SidebarStatus::Idle,
            SidebarStatus::Running,
            SidebarStatus::AwaitingApproval,
            SidebarStatus::Error,
        ];
        let mut seen = Vec::new();
        for status in statuses {
            let color = format!("{:?}", sidebar_status_color(status));
            assert!(!seen.contains(&color), "duplicate colour for {status:?}");
            seen.push(color);
        }
        assert_eq!(seen.len(), 4);
        assert_eq!(
            sidebar_status_color(SidebarStatus::AwaitingApproval),
            Hsla::from(rgb(0xf59e0b))
        );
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
