//! Side sheet for reviewing a worktree diff and safely merging back to its base branch.
//!
//! Styled with [`ThemeTokens`] so it blends cleanly with the main warm canvas while retaining
//! two-step confirmation, Squash / Merge Commit toggle, conflict file lists and manual fallback.

use std::rc::Rc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::switch::Switch;
use gpui_kit::{
    App, Entity, Hsla, InteractiveElement as _, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use quench_core::{MergeStrategy, WorktreeDiffSummary};

use crate::state::WorktreeMergeFeedback;
use crate::theme::{CARD_RADIUS, ITEM_RADIUS, TEXT_SMALL_PX, TEXT_UI_PX, ThemeTokens};

/// Everything the panel renders, snapshotted from [`crate::state::WorkbenchState`].
#[derive(Debug, Clone)]
pub struct WorktreePanelView {
    /// Branch the isolated worktree is on.
    pub branch: String,
    /// Branch the merge targets.
    pub base_branch: String,
    /// File-level diff statistics, once loaded.
    pub diff: Option<WorktreeDiffSummary>,
    /// Strategy selected in the panel.
    pub strategy: MergeStrategy,
    /// Whether dirty worktree changes are committed first.
    pub auto_commit: bool,
    /// Whether the worktree is removed after a successful merge.
    pub cleanup_after_merge: bool,
    /// Whether the merge button is armed and waiting for confirmation.
    pub confirm_pending: bool,
    /// Result of the latest merge request.
    pub feedback: Option<WorktreeMergeFeedback>,
}

/// Human-readable name of a merge strategy.
pub fn strategy_label(strategy: &MergeStrategy) -> &'static str {
    match strategy {
        MergeStrategy::Squash => "Squash into one commit",
        MergeStrategy::MergeCommit => "Keep merge commit",
    }
}

/// One-line summary of a diff, e.g. `2 file(s) · +41 −7`.
pub fn diff_summary(diff: &WorktreeDiffSummary) -> String {
    format!(
        "{} file(s) · +{} −{}",
        diff.files.len(),
        diff.total_insertions,
        diff.total_deletions
    )
}

/// The commit message a merge uses for `branch` → `base_branch`.
pub fn default_commit_message(branch: &str, base_branch: &str) -> String {
    format!("merge worktree {branch} into {base_branch}")
}

/// Feedback text independent of any theme.
pub fn feedback_text(feedback: &Option<WorktreeMergeFeedback>, confirm_pending: bool) -> String {
    match feedback {
        None if confirm_pending => "Click Confirm to merge back into base branch.".to_string(),
        None => String::new(),
        Some(WorktreeMergeFeedback::Merged(result)) => {
            let commit = result.merge_commit.as_str();
            let short = if commit.len() > 12 {
                &commit[..12]
            } else {
                commit
            };
            format!(
                "Merged {} into {}: {} file(s), commit {short}{}",
                result.source_branch,
                result.base_branch,
                result.changed_files,
                if result.cleaned_up {
                    " (worktree removed)"
                } else {
                    ""
                }
            )
        }
        Some(WorktreeMergeFeedback::MainDirty { path, status }) => {
            format!("{path} has uncommitted changes — commit or stash them first:\n{status}")
        }
        Some(WorktreeMergeFeedback::Conflict {
            base_branch,
            branch,
            conflicts,
        }) => format!(
            "Conflict merging {branch} into {base_branch} (aborted cleanly): {} file(s)\n{}",
            conflicts.len(),
            conflicts.join("\n")
        ),
        Some(WorktreeMergeFeedback::Failed(message)) => message.clone(),
    }
}

/// Low-saturation colour of a feedback message.
pub fn feedback_color(
    feedback: &Option<WorktreeMergeFeedback>,
    confirm_pending: bool,
    tokens: &ThemeTokens,
) -> Hsla {
    match feedback {
        None if confirm_pending => tokens.status_approval,
        None => tokens.text_muted,
        Some(WorktreeMergeFeedback::Merged(_)) => tokens.status_ok,
        Some(WorktreeMergeFeedback::MainDirty { .. }) => tokens.status_approval,
        Some(WorktreeMergeFeedback::Conflict { .. }) | Some(WorktreeMergeFeedback::Failed(_)) => {
            tokens.status_error
        }
    }
}

type Handler = Rc<dyn Fn(&mut Window, &mut App)>;
type StrategyHandler = Rc<dyn Fn(MergeStrategy, &mut Window, &mut App)>;

/// What the panel reports back to the app.
#[derive(Clone, Default)]
pub struct WorktreePanelActions {
    /// Closes the panel.
    pub close: Option<Handler>,
    /// Refreshes the diff summary.
    pub refresh: Option<Handler>,
    /// Switches the merge strategy.
    pub set_strategy: Option<StrategyHandler>,
    /// Flips auto-commit.
    pub toggle_auto_commit: Option<Handler>,
    /// Flips cleanup-after-merge.
    pub toggle_cleanup: Option<Handler>,
    /// Arms the merge or, when already armed, sends the request.
    pub merge: Option<Handler>,
    /// Cancels an armed merge confirmation.
    pub cancel_merge: Option<Handler>,
    /// Copies the manual `git` fallback command to the clipboard.
    pub copy_git_command: Option<Handler>,
}

fn call(action: &Option<Handler>, window: &mut Window, cx: &mut App) {
    if let Some(action) = action {
        action(window, cx);
    }
}

/// Renders the worktree merge sheet.
pub fn render(
    view: WorktreePanelView,
    commit_message: Entity<InputState>,
    actions: WorktreePanelActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let actions = Rc::new(actions);
    let message = feedback_text(&view.feedback, view.confirm_pending);
    let message_color = feedback_color(&view.feedback, view.confirm_pending, tokens);

    let mut files = div().flex().flex_col().gap(px(4.0)).w_full();
    if let Some(diff) = &view.diff {
        if diff.files.is_empty() {
            files = files.child(
                Label::new("No file changes ahead of base branch")
                    .text_size(px(TEXT_SMALL_PX))
                    .text_color(tokens.text_muted),
            );
        } else {
            for file in &diff.files {
                files = files.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(ITEM_RADIUS))
                        .child(
                            div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                                Label::new(SharedString::from(format!(
                                    "{} {}",
                                    file.status, file.path
                                )))
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(tokens.text_primary),
                            ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_row()
                                .gap(px(4.0))
                                .child(
                                    Label::new(SharedString::from(format!("+{}", file.insertions)))
                                        .text_size(px(TEXT_SMALL_PX))
                                        .text_color(tokens.diff_add_fg),
                                )
                                .child(
                                    Label::new(SharedString::from(format!("−{}", file.deletions)))
                                        .text_size(px(TEXT_SMALL_PX))
                                        .text_color(tokens.diff_del_fg),
                                ),
                        ),
                );
            }
        }
    } else {
        files = files.child(
            Label::new("Loading diff…")
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_muted),
        );
    }

    let strategy_button_label = strategy_label(&view.strategy);
    let other_strategy = match view.strategy {
        MergeStrategy::Squash => MergeStrategy::MergeCommit,
        MergeStrategy::MergeCommit => MergeStrategy::Squash,
    };
    let merge_label = if view.confirm_pending {
        format!("Confirm merge → {}", view.base_branch)
    } else {
        format!("Merge into {}", view.base_branch)
    };
    let summary = match &view.diff {
        Some(diff) => diff_summary(diff),
        None => "Diff pending".to_string(),
    };

    div()
        .id("worktree-panel")
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .w(px(340.0))
        .h_full()
        .p(px(14.0))
        .border_l_1()
        .border_color(tokens.border.opacity(0.6))
        .bg(tokens.sidebar)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    Label::new(SharedString::from(format!("⎇ {}", view.branch)))
                        .text_size(px(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
                .child({
                    let actions = actions.clone();
                    Button::new("worktree-close")
                        .label("×")
                        .small()
                        .ghost()
                        .on_click(move |_, window, cx| call(&actions.close, window, cx))
                }),
        )
        .child(
            Label::new(SharedString::from(summary))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_secondary),
        )
        .child(
            div()
                .id("worktree-files-scroll")
                .flex()
                .flex_col()
                .gap(px(4.0))
                .max_h(px(220.0))
                .overflow_y_scroll()
                .p(px(8.0))
                .rounded(px(CARD_RADIUS))
                .bg(tokens.surface)
                .child(files),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child({
                    let actions = actions.clone();
                    Button::new("worktree-refresh")
                        .label("Refresh")
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| call(&actions.refresh, window, cx))
                })
                .child({
                    let actions = actions.clone();
                    let strategy = other_strategy;
                    Button::new("worktree-strategy")
                        .label(SharedString::from(strategy_button_label))
                        .small()
                        .outline()
                        .tooltip("Switch merge strategy")
                        .on_click(move |_, window, cx| {
                            if let Some(action) = &actions.set_strategy {
                                action(strategy.clone(), window, cx);
                            }
                        })
                }),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    Label::new("Auto-commit dirty worktree")
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary),
                )
                .child({
                    let actions = actions.clone();
                    Switch::new("worktree-auto-commit")
                        .checked(view.auto_commit)
                        .on_click(move |_, window, cx| {
                            call(&actions.toggle_auto_commit, window, cx)
                        })
                }),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    Label::new("Clean up worktree after merge")
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary),
                )
                .child({
                    let actions = actions.clone();
                    Switch::new("worktree-cleanup")
                        .checked(view.cleanup_after_merge)
                        .on_click(move |_, window, cx| call(&actions.toggle_cleanup, window, cx))
                }),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    Label::new("Commit message")
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary),
                )
                .child(Input::new(&commit_message)),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child({
                    let actions = actions.clone();
                    Button::new("worktree-merge")
                        .label(SharedString::from(merge_label))
                        .small()
                        .primary()
                        .on_click(move |_, window, cx| call(&actions.merge, window, cx))
                })
                .children(view.confirm_pending.then(|| {
                    let actions = actions.clone();
                    Button::new("worktree-merge-cancel")
                        .label("Cancel")
                        .small()
                        .ghost()
                        .on_click(move |_, window, cx| call(&actions.cancel_merge, window, cx))
                }))
                .child({
                    let actions = actions.clone();
                    Button::new("worktree-copy-git")
                        .label("Copy Git Command")
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| call(&actions.copy_git_command, window, cx))
                }),
        )
        .children((!message.is_empty()).then(|| {
            div()
                .p(px(8.0))
                .rounded(px(ITEM_RADIUS))
                .bg(tokens.surface)
                .border_1()
                .border_color(message_color.opacity(0.45))
                .child(
                    Label::new(SharedString::from(message))
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(message_color),
                )
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::UiThemeMode;
    use quench_core::{WorktreeFileStat, WorktreeMergeResult};

    fn diff() -> WorktreeDiffSummary {
        WorktreeDiffSummary {
            base_branch: "main".to_string(),
            files: vec![
                WorktreeFileStat {
                    path: "src/a.rs".to_string(),
                    status: "M".to_string(),
                    insertions: 30,
                    deletions: 5,
                },
                WorktreeFileStat {
                    path: "src/b.rs".to_string(),
                    status: "A".to_string(),
                    insertions: 11,
                    deletions: 2,
                },
            ],
            total_insertions: 41,
            total_deletions: 7,
        }
    }

    #[test]
    fn summary_counts_files_and_lines() {
        assert_eq!(diff_summary(&diff()), "2 file(s) · +41 −7");
    }

    #[test]
    fn strategies_are_labelled_distinctly() {
        assert_ne!(
            strategy_label(&MergeStrategy::Squash),
            strategy_label(&MergeStrategy::MergeCommit)
        );
    }

    #[test]
    fn commit_message_names_both_branches() {
        let message = default_commit_message("quench/abc", "main");
        assert!(message.contains("quench/abc"));
        assert!(message.contains("main"));
    }

    #[test]
    fn feedback_text_covers_every_outcome() {
        let tokens = ThemeTokens::for_mode(UiThemeMode::WarmDark);
        assert!(feedback_text(&None, false).is_empty());
        assert!(feedback_text(&None, true).contains("Confirm"));

        let merged = WorktreeMergeFeedback::Merged(WorktreeMergeResult {
            base_branch: "main".to_string(),
            source_branch: "quench/abc".to_string(),
            strategy: MergeStrategy::Squash,
            merge_commit: "0123456789abcdef0123".to_string(),
            changed_files: 3,
            cleaned_up: true,
        });
        let text = feedback_text(&Some(merged.clone()), false);
        assert!(text.contains("0123456789ab"), "{text}");
        assert!(!text.contains("0123456789abcdef"), "{text}");
        assert!(text.contains("worktree removed"), "{text}");
        assert_eq!(
            feedback_color(&Some(merged), false, &tokens),
            tokens.status_ok
        );

        let dirty = WorktreeMergeFeedback::MainDirty {
            path: "/repo".to_string(),
            status: " M src/main.rs".to_string(),
        };
        assert!(feedback_text(&Some(dirty), false).contains("uncommitted"));

        let conflict = WorktreeMergeFeedback::Conflict {
            base_branch: "main".to_string(),
            branch: "quench/abc".to_string(),
            conflicts: vec!["src/a.rs".to_string(), "src/b.rs".to_string()],
        };
        assert!(feedback_text(&Some(conflict), false).contains("src/b.rs"));

        let failed = WorktreeMergeFeedback::Failed("boom".to_string());
        assert_eq!(feedback_text(&Some(failed), false), "boom");
    }
}
