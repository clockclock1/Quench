//! Collapsible 360px right-hand Worktree & Session Files inspector drawer.
//!
//! Hidden by default so the centered reading column retains full focus. Toggled from the title
//! bar's `branch` pill or right-panel icon button:
//! - `Worktree` tab: branch → base status, changed files with `+N -M` and `Open in Editor`,
//!   `Squash` / `Merge Commit` strategy switch, auto-commit & cleanup options, commit message,
//!   `Merge to Base` (with 2-step confirm + conflict feedback), and `Copy git command`;
//! - `Files` tab: unique files read/edited/written in the active session with one-click editor jump.

use super::controls::FocusVisibleButton as _;
use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::AnimationExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ElementId, Entity, Hsla, InteractiveElement as _, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div, px,
};
use quench_core::{
    MergeStrategy, SessionId, SessionMeta, TurnId, TurnSnapshot, WorkspacePreview,
    WorktreeDiffSummary,
};

use crate::i18n::{self, Locale, TextKey};
use crate::icons::Icons;
use crate::state::{
    BrowserTabState, FileTouchKind, MAX_BROWSER_TABS, PreviewState, TimelineItem, TimelineItems,
    TouchedFile, WorkDrawerTab, WorktreeMergeFeedback, build_folder_tree,
};
use crate::theme::{
    CARD_RADIUS, ITEM_RADIUS, TEXT_MICRO_PX, TEXT_MONO_PX, TEXT_SMALL_PX, TEXT_UI_PX,
    TOP_BAR_HEIGHT, ThemeTokens,
};

const DRAWER_PADDING: f32 = 10.0;
const FILES_PADDING: f32 = 8.;
const DRAWER_TAB_HEADER_HEIGHT: f32 = 38.0;
const BROWSER_TAB_STRIP_HEIGHT: f32 = 30.0;
const BROWSER_TOOLBAR_HEIGHT: f32 = 34.0;
/// Insets of the full-bleed `wry` WebView2 content box within the right dock.
///
/// The drawer uses flush edge-to-edge chrome (`0px` outer padding), so the WebView starts
/// immediately below the titlebar (`TOP_BAR_HEIGHT`), IDE underline tab strip
/// (`DRAWER_TAB_HEADER_HEIGHT`), browser page tab strip (`BROWSER_TAB_STRIP_HEIGHT`),
/// and unified browser address bar (`BROWSER_TOOLBAR_HEIGHT`).
pub(crate) const BROWSER_PANEL_TOP: f32 =
    TOP_BAR_HEIGHT + DRAWER_TAB_HEADER_HEIGHT + BROWSER_TAB_STRIP_HEIGHT + BROWSER_TOOLBAR_HEIGHT;
pub(crate) const BROWSER_PANEL_BOTTOM: f32 = 0.0;
pub(crate) const BROWSER_PANEL_SIDE: f32 = 1.0;

/// Largest preview body the drawer renders before clamping the text run.
const PREVIEW_MAX_CHARS: usize = 24_000;

/// Worktree tab snapshot when the active session is isolated on a worktree branch.
#[derive(Debug, Clone)]
pub struct WorktreePanelView {
    /// Branch the isolated worktree is on.
    pub branch: String,
    /// Branch the merge targets.
    pub base_branch: String,
    /// File-level diff statistics, once loaded.
    pub diff: Option<WorktreeDiffSummary>,
    /// Reason the last diff query failed, shown instead of the pending placeholder.
    pub diff_error: Option<String>,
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
pub fn strategy_label(locale: Locale, strategy: &MergeStrategy) -> &'static str {
    match strategy {
        MergeStrategy::Squash => i18n::t(locale, TextKey::SquashIntoOneCommit),
        MergeStrategy::MergeCommit => i18n::t(locale, TextKey::CreateMergeCommit),
    }
}

/// Localized pill tag for a touched-file kind.
pub fn touch_kind_label(locale: Locale, kind: FileTouchKind) -> &'static str {
    match kind {
        FileTouchKind::Read => i18n::t(locale, TextKey::TouchRead),
        FileTouchKind::Edit => i18n::t(locale, TextKey::TouchEdit),
        FileTouchKind::Write => i18n::t(locale, TextKey::TouchWrite),
    }
}

/// One-line summary of a diff, e.g. `2 个文件 · +41 −7`.
pub fn diff_summary(locale: Locale, diff: &WorktreeDiffSummary) -> String {
    i18n::fmt_diff_summary(
        locale,
        diff.files.len(),
        diff.total_insertions,
        diff.total_deletions,
    )
}

/// The commit message a merge uses for `branch` → `base_branch`.
pub fn default_commit_message(branch: &str, base_branch: &str) -> String {
    format!("merge worktree {branch} into {base_branch}")
}

/// Feedback text independent of any theme.
pub fn feedback_text(
    locale: Locale,
    feedback: &Option<WorktreeMergeFeedback>,
    confirm_pending: bool,
) -> String {
    match feedback {
        None if confirm_pending => i18n::t(locale, TextKey::ConfirmMergeHint).to_string(),
        None => String::new(),
        Some(WorktreeMergeFeedback::Merged(result)) => {
            let commit = result.merge_commit.as_str();
            let short = if commit.len() > 12 {
                &commit[..12]
            } else {
                commit
            };
            let cleaned = if result.cleaned_up {
                i18n::t(locale, TextKey::MergedWorktreeRemoved)
            } else {
                ""
            };
            format!(
                "{}{short}{cleaned}",
                i18n::fmt_merged_into(
                    locale,
                    &result.source_branch,
                    &result.base_branch,
                    result.changed_files,
                )
            )
        }
        Some(WorktreeMergeFeedback::MainDirty { path, status }) => {
            format!("{}\n{status}", i18n::fmt_main_dirty(locale, path.as_str()))
        }
        Some(WorktreeMergeFeedback::SourceDirty { path, status }) => {
            format!(
                "{}\n{status}",
                i18n::fmt_source_dirty(locale, path.as_str())
            )
        }
        Some(WorktreeMergeFeedback::Conflict {
            base_branch,
            branch,
            conflicts,
        }) => format!(
            "{}\n{}",
            i18n::fmt_merge_conflict(locale, branch, base_branch, conflicts.len()),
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
        Some(WorktreeMergeFeedback::MainDirty { .. })
        | Some(WorktreeMergeFeedback::SourceDirty { .. }) => tokens.status_approval,
        Some(WorktreeMergeFeedback::Conflict { .. }) | Some(WorktreeMergeFeedback::Failed(_)) => {
            tokens.status_error
        }
    }
}

type Handler = Rc<dyn Fn(&mut Window, &mut App)>;
type StrategyHandler = Rc<dyn Fn(MergeStrategy, &mut Window, &mut App)>;
type TabHandler = Rc<dyn Fn(WorkDrawerTab, &mut Window, &mut App)>;
type MoveTabHandler = Rc<dyn Fn(WorkDrawerTab, isize, &mut Window, &mut App)>;
type OpenHandler = Rc<dyn Fn(String, Option<u32>, &mut Window, &mut App)>;
type PreviewHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;
type BrowserHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;
type BrowserTabHandler = Rc<dyn Fn(u64, &mut Window, &mut App)>;
type TurnFilterHandler = Rc<dyn Fn(Option<usize>, &mut Window, &mut App)>;
type WorkerHandler = Rc<dyn Fn(SessionId, &mut Window, &mut App)>;
type BoolHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type SnapshotSelectHandler = Rc<dyn Fn(TurnId, String, &mut Window, &mut App)>;
type SnapshotRollbackHandler = Rc<dyn Fn(TurnId, Option<String>, &mut Window, &mut App)>;

/// Extra state handed to the drawer for Turn Snapshots (A7) and File Manager CRUD (B5).
pub struct DrawerExtras<'a> {
    /// Open workspace tools in the user's tab order (Home is a launcher, not a tool).
    pub open_tabs: &'a [WorkDrawerTab],
    pub dock_tabs_scroll: &'a gpui_kit::ScrollHandle,
    /// Message-owned per-turn file snapshots for the active session.
    pub turn_snapshots: &'a [TurnSnapshot],
    /// When `true`, Review tab displays Turn Snapshots instead of Git working tree.
    pub review_show_snapshots: bool,
    /// Currently selected `(turn_id, rel_path)` in Turn Snapshots view.
    pub selected_snapshot_file: Option<(TurnId, &'a str)>,
    /// Optional 1-based line highlighted in the Files preview pane.
    pub preview_highlight_line: Option<usize>,
    /// Open read-only file tabs, containing relative path metadata only.
    pub preview_tabs: &'a [String],
    pub preview_tabs_scroll: &'a gpui_kit::ScrollHandle,
    /// Whether the attempt to add another tab hit the tab limit.
    pub preview_capacity_reached: bool,
    /// Latest file-manager create/delete/reveal feedback `(ok, message)`.
    pub file_manager_status: Option<(bool, &'a str)>,
    /// Input state for creating a new file or folder inside the Files tab.
    pub new_entry_input: Entity<InputState>,
    /// Read-only syntax-highlighted code editor state for the Files preview pane.
    pub preview_editor: Entity<gpui_kit::component::input::EditorState>,
    /// When `true`, `.md` files in the Files preview render as Markdown instead of raw lines.
    pub preview_markdown_rendered: bool,
    /// Active GPUI theme used for `TextView::markdown` syntax highlighting and table styling.
    pub gpui_theme: &'a gpui_kit::component::Theme,
    /// Snapshot for the built-in Terminal tab.
    pub terminal_state: crate::views::terminal_panel::TerminalPanelState<'a>,
    /// Actions for the built-in Terminal tab.
    pub terminal_actions: Rc<crate::views::terminal_panel::TerminalPanelActions>,
    /// Whether the embedded WRY browser is actively loading a document.
    pub browser_loading: bool,
    /// Latest page `<title>` reported by the embedded WRY browser.
    pub browser_title: Option<&'a str>,
    /// Current zoom scale (`0.5..=2.0`) applied to the embedded WRY browser.
    pub browser_zoom: f64,
    /// Open page tabs inside the embedded WRY browser.
    pub browser_tabs: &'a [BrowserTabState],
    /// Currently active browser tab identifier.
    pub active_browser_tab_id: u64,
    /// Horizontal scroll handle for the browser multi-tab strip.
    pub browser_tabs_scroll: &'a gpui_kit::ScrollHandle,
}

/// Actions emitted by the right Worktree & Files inspector drawer.
#[derive(Clone, Default)]
pub struct WorktreePanelActions {
    pub close: Option<Handler>,
    pub select_tab: Option<TabHandler>,
    pub close_tab: Option<TabHandler>,
    pub move_tab: Option<MoveTabHandler>,
    pub refresh: Option<Handler>,
    pub set_strategy: Option<StrategyHandler>,
    pub toggle_auto_commit: Option<Handler>,
    pub toggle_cleanup: Option<Handler>,
    pub merge: Option<Handler>,
    pub cancel_merge: Option<Handler>,
    pub copy_git_command: Option<Handler>,
    pub create_worktree: Option<Handler>,
    pub open_editor: Option<OpenHandler>,
    /// Refresh workspace Git Review status.
    pub refresh_review: Option<Handler>,
    /// Select a changed file to load & show its inline unified diff.
    pub select_review_file: Option<PreviewHandler>,
    /// Revert uncommitted changes to one changed file.
    pub revert_review_file: Option<PreviewHandler>,
    /// Switch Review tab between Git working tree (`false`) and Turn Snapshots (`true`).
    pub set_review_snapshots_mode: Option<BoolHandler>,
    /// Select one `(turn_id, rel_path)` inside Turn Snapshots to view its unified diff.
    pub select_snapshot_file: Option<SnapshotSelectHandler>,
    /// Roll back an entire turn (`None`) or one file (`Some(path)`) to its pre-turn snapshot.
    pub rollback_snapshot: Option<SnapshotRollbackHandler>,
    /// Refresh the workspace file tree.
    pub refresh_tree: Option<Handler>,
    /// Toggle a collapsed folder row inside the workspace file tree.
    pub toggle_tree_dir: Option<PreviewHandler>,
    /// Create a new file (`false`) or folder (`true`) from the Files tab input.
    pub create_workspace_entry: Option<BoolHandler>,
    /// Arm or confirm deletion of a workspace file/folder.
    pub delete_workspace_entry: Option<PreviewHandler>,
    /// Reveal a workspace file in the OS file manager.
    pub reveal_in_explorer: Option<PreviewHandler>,
    /// Open a workspace file with the OS default application.
    pub open_default_app: Option<PreviewHandler>,
    /// Open the OS "Open With..." application picker for a workspace file.
    pub open_with_app: Option<PreviewHandler>,
    /// Preview a workspace HTML/SVG artifact inside the right-side embedded browser.
    pub preview_in_browser: Option<PreviewHandler>,
    /// Open an interactive OS terminal rooted at a workspace directory (or file's parent).
    pub open_in_terminal: Option<PreviewHandler>,
    /// Close the currently selected diff in the Git Review tab.
    pub close_review_diff: Option<Handler>,
    /// Insert `@path` reference directly into the composer.
    pub insert_file_mention: Option<PreviewHandler>,
    /// Filter Git Review files to one 1-based user turn, or `None` for all changes.
    pub select_review_turn: Option<TurnFilterHandler>,
    /// Inspect one worker/subagent session's persisted transcript.
    pub inspect_worker: Option<WorkerHandler>,
    pub(crate) agent_run_actions: super::agent_runs::AgentRunActions,
    /// Opens the read-only preview for a workspace-relative path.
    pub preview_file: Option<PreviewHandler>,
    /// Closes the read-only preview.
    pub close_preview: Option<Handler>,
    /// Select and reload one existing read-only preview tab.
    pub select_preview_tab: Option<PreviewHandler>,
    /// Close one tab without disturbing an unrelated active preview.
    pub close_preview_tab: Option<PreviewHandler>,
    /// Toggles Markdown preview between rendered and raw source mode.
    pub toggle_preview_markdown: Option<Handler>,
    /// Load an address typed into the browser panel.
    pub browser_navigate: Option<BrowserHandler>,
    /// Move the browser panel back one entry.
    pub browser_back: Option<Handler>,
    /// Move the browser panel forward one entry.
    pub browser_forward: Option<Handler>,
    /// Reload the current page.
    pub browser_reload: Option<Handler>,
    /// Open WebView2 DevTools inspector window.
    pub browser_open_devtools: Option<Handler>,
    /// Increase page zoom by 10%.
    pub browser_zoom_in: Option<Handler>,
    /// Decrease page zoom by 10%.
    pub browser_zoom_out: Option<Handler>,
    /// Reset page zoom to 100%.
    pub browser_zoom_reset: Option<Handler>,
    /// Open the current address in the OS default browser.
    pub browser_open_external: Option<Handler>,
    /// Open a brand-new blank browser tab and focus the address bar.
    pub browser_new_tab: Option<Handler>,
    /// Switch to an existing browser tab by ID.
    pub browser_select_tab: Option<BrowserTabHandler>,
    /// Close a browser tab by ID.
    pub browser_close_tab: Option<BrowserTabHandler>,
}

fn call(action: &Option<Handler>, window: &mut Window, cx: &mut App) {
    if let Some(action) = action {
        action(window, cx);
    }
}

/// Renders the collapsible right workspace panel.
#[allow(clippy::too_many_arguments)]
pub fn render(
    locale: Locale,
    drawer_width: f32,
    active_tab: WorkDrawerTab,
    tab_in_titlebar: bool,
    tab_close_focus: &gpui_kit::FocusHandle,
    launcher_focus: &gpui_kit::FocusHandle,
    worktree_available: bool,
    worktree_view: Option<WorktreePanelView>,
    workspace_git_status: Option<&WorktreeDiffSummary>,
    review_selected_file: Option<&str>,
    review_file_diff: Option<&str>,
    review_file_error: Option<&str>,
    review_turn_files: &[(usize, Vec<String>)],
    review_turn_filter: Option<usize>,
    touched_files: &[TouchedFile],
    workspace_tree_files: &[String],
    collapsed_tree_dirs: &HashSet<String>,
    session_state: Option<&crate::state::AppState>,
    worker_sessions: &[SessionMeta],
    inspected_worker: Option<&(SessionMeta, TimelineItems)>,
    preview_path: Option<String>,
    preview: Option<PreviewState>,
    commit_message: Entity<InputState>,
    browser_address: Entity<InputState>,
    extras: DrawerExtras<'_>,
    actions: WorktreePanelActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let actions = Rc::new(actions);
    let panel_surface = tokens.workbench_rail();
    let _ = tab_in_titlebar;
    let header = WorkspaceStrip {
        locale,
        active: active_tab,
        tabs: extras.open_tabs.to_vec(),
        scroll: extras.dock_tabs_scroll.clone(),
        close_focus: tab_close_focus.clone(),
        actions: actions.clone(),
        tokens: tokens.clone(),
    };

    let body = match active_tab {
        WorkDrawerTab::Home => {
            drawer_home(locale, launcher_focus, &actions, tokens).into_any_element()
        }
        WorkDrawerTab::Review => render_review_tab(
            locale,
            workspace_git_status,
            review_selected_file,
            review_file_diff,
            review_file_error,
            review_turn_files,
            review_turn_filter,
            &extras,
            &actions,
            tokens,
        )
        .into_any_element(),
        WorkDrawerTab::Worktree => match worktree_view {
            Some(view) => render_worktree_tab(locale, view, commit_message, &actions, tokens)
                .into_any_element(),
            None => render_no_worktree_state(locale, worktree_available, &actions, tokens)
                .into_any_element(),
        },
        WorkDrawerTab::Files => render_files_tab(
            locale,
            drawer_width,
            touched_files,
            workspace_tree_files,
            collapsed_tree_dirs,
            preview_path,
            preview.as_ref(),
            &extras,
            &actions,
            tokens,
        )
        .into_any_element(),
        WorkDrawerTab::Terminal => crate::views::terminal_panel::render(
            locale,
            &extras.terminal_state,
            &extras.terminal_actions,
            tokens,
        )
        .into_any_element(),
        WorkDrawerTab::Subagents => {
            let old = (!worker_sessions.is_empty()).then(|| {
                render_legacy_workers(
                    worker_sessions,
                    inspected_worker
                        .filter(|(meta, _)| worker_sessions.iter().any(|w| w.id == meta.id)),
                    &actions,
                    tokens,
                )
                .into_any_element()
            });
            super::agent_runs::render_with_legacy(
                locale,
                session_state,
                actions.agent_run_actions.clone(),
                tokens,
                old,
            )
            .into_any_element()
        }
        WorkDrawerTab::Browser => render_browser_tab(
            locale,
            drawer_width,
            browser_address,
            extras.browser_tabs,
            extras.active_browser_tab_id,
            extras.browser_tabs_scroll,
            extras.browser_loading,
            extras.browser_title,
            extras.browser_zoom,
            &actions,
            tokens,
        )
        .into_any_element(),
    };

    let body_padding = match active_tab {
        WorkDrawerTab::Browser => 0.0,
        WorkDrawerTab::Files | WorkDrawerTab::Terminal => FILES_PADDING,
        WorkDrawerTab::Home
        | WorkDrawerTab::Review
        | WorkDrawerTab::Worktree
        | WorkDrawerTab::Subagents => DRAWER_PADDING,
    };
    div()
        .id("worktree-drawer")
        .flex_none()
        .flex()
        .flex_col()
        .w(px(drawer_width))
        .h_full()
        .bg(panel_surface)
        .border_l_1()
        .border_color(tokens.border_subtle)
        .child(header)
        .child({
            let content = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .when(body_padding > 0.0, |el| el.p(px(body_padding)))
                .child(body);
            if active_tab == WorkDrawerTab::Browser {
                // The native HWND isn't painted by GPUI. Do not fade or mount a
                // transition shield over the WebView2 chrome, host or input area.
                content.into_any_element()
            } else {
                content
                    .with_animation(
                        ElementId::Name(format!("workspace-pane-in:{}", active_tab.label()).into()),
                        crate::motion::pop_in(),
                        |el, p| el.opacity(crate::motion::settle_opacity(p)),
                    )
                    .into_any_element()
            }
        })
}

const WORKSPACE_TOOLS: [WorkDrawerTab; 6] = [
    WorkDrawerTab::Files,
    WorkDrawerTab::Review,
    WorkDrawerTab::Terminal,
    WorkDrawerTab::Worktree,
    WorkDrawerTab::Subagents,
    WorkDrawerTab::Browser,
];

fn dock_copy(locale: Locale, en: &'static str, zh: &'static str, tw: &'static str) -> &'static str {
    match locale {
        Locale::ZhCn => zh,
        Locale::ZhTw => tw,
        _ => en,
    }
}

fn tool_label(locale: Locale, tab: WorkDrawerTab) -> &'static str {
    match tab {
        WorkDrawerTab::Home => dock_copy(locale, "Workspace", "工作区", "工作區"),
        WorkDrawerTab::Files => i18n::t(locale, TextKey::DrawerHomeFiles),
        WorkDrawerTab::Review => i18n::t(locale, TextKey::DrawerHomeReview),
        WorkDrawerTab::Terminal => i18n::t(locale, TextKey::TerminalTab),
        WorkDrawerTab::Worktree => i18n::t(locale, TextKey::WorktreeTab),
        WorkDrawerTab::Subagents => dock_copy(locale, "Agents", "智能体", "智慧體"),
        WorkDrawerTab::Browser => i18n::t(locale, TextKey::BrowserTab),
    }
}

fn tool_icon(tab: WorkDrawerTab, size: f32, ink: Hsla) -> gpui_kit::component::Icon {
    match tab {
        WorkDrawerTab::Home => Icons::panel_right(size, ink),
        WorkDrawerTab::Files => Icons::folder(size, ink),
        WorkDrawerTab::Review => Icons::file(size, ink),
        WorkDrawerTab::Terminal => Icons::square_terminal(size, ink),
        WorkDrawerTab::Worktree => Icons::branch(size, ink),
        WorkDrawerTab::Subagents => Icons::bot(size, ink),
        WorkDrawerTab::Browser => Icons::globe(size, ink),
    }
}

fn tool_hint(locale: Locale, tab: WorkDrawerTab) -> &'static str {
    match tab {
        WorkDrawerTab::Files => dock_copy(
            locale,
            "Browse and preview project files",
            "浏览与预览项目文件",
            "瀏覽與預覽專案檔案",
        ),
        WorkDrawerTab::Review => dock_copy(
            locale,
            "Inspect diffs and snapshots",
            "查看差异与快照",
            "檢視差異與快照",
        ),
        WorkDrawerTab::Terminal => dock_copy(
            locale,
            "Use a workspace shell",
            "打开工作区终端",
            "開啟工作區終端",
        ),
        WorkDrawerTab::Worktree => dock_copy(
            locale,
            "Inspect the branch and merge changes",
            "查看分支与合并更改",
            "檢視分支與合併變更",
        ),
        WorkDrawerTab::Subagents => dock_copy(
            locale,
            "Inspect delegated work",
            "查看委派任务",
            "檢視委派任務",
        ),
        WorkDrawerTab::Browser => dock_copy(locale, "Preview a page", "预览网页", "預覽網頁"),
        WorkDrawerTab::Home => "",
    }
}

fn drawer_home(
    locale: Locale,
    launcher_focus: &gpui_kit::FocusHandle,
    actions: &Rc<WorktreePanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    // One ordered launcher rather than four large cards plus two unrelated pills.
    let mut list = div()
        .w_full()
        .flex()
        .flex_col()
        .rounded(px(10.))
        .overflow_hidden()
        .border_1()
        .border_color(tokens.border_subtle)
        .bg(tokens.surface);
    for (i, tab) in WORKSPACE_TOOLS.into_iter().enumerate() {
        let select = actions.select_tab.clone();
        let label = tool_label(locale, tab);
        let row = Button::new(("dock-launch", i))
            .ghost()
            .tab_stop(true)
            .when(i == 0, |b| b.track_focus(launcher_focus))
            .h(px(46.))
            .w_full()
            .px(px(10.))
            .rounded(px(0.))
            .accessibility_label(label)
            .on_click(move |_, w, cx| {
                if let Some(cb) = &select {
                    cb(tab, w, cx);
                }
            })
            .child(
                div()
                    .w_full()
                    .min_w(px(0.))
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(
                        div()
                            .flex_none()
                            .size(px(26.))
                            .rounded(px(7.))
                            .bg(tokens.inset_control_surface())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(tool_icon(tab, 14., tokens.text_secondary)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_color(tokens.text_primary)
                                    .child(label),
                            )
                            .child(
                                div()
                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_color(tokens.text_secondary)
                                    .child(tool_hint(locale, tab)),
                            ),
                    )
                    .child(Icons::chevron_right(12., tokens.text_muted)),
            )
            .keyboard_focus_ring();
        list = list.child(
            div()
                .w_full()
                .when(i > 0, |r| r.border_t_1().border_color(tokens.border_subtle))
                .child(row),
        );
    }
    div()
        .id("workspace-tool-launcher")
        .size_full()
        .overflow_y_scroll()
        .child(
            div()
                .p(px(6.))
                .flex()
                .flex_col()
                .gap(px(9.))
                .child(
                    div()
                        .px(px(3.))
                        .text_size(tokens.ui_text(TEXT_UI_PX))
                        .text_color(tokens.text_primary)
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(dock_copy(locale, "Open a tool", "打开工具", "開啟工具")),
                )
                .child(list),
        )
}

#[derive(Clone)]
struct DraggedDockTab(WorkDrawerTab);

struct DockDragLabel(&'static str, Hsla, Hsla);
impl gpui_kit::Render for DockDragLabel {
    fn render(&mut self, _: &mut Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        div()
            .px(px(9.))
            .py(px(4.))
            .rounded(px(6.))
            .text_size(px(12.))
            .text_color(self.1)
            .bg(self.2)
            .child(self.0)
    }
}

#[derive(IntoElement)]
struct WorkspaceStrip {
    locale: Locale,
    active: WorkDrawerTab,
    tabs: Vec<WorkDrawerTab>,
    scroll: gpui_kit::ScrollHandle,
    close_focus: gpui_kit::FocusHandle,
    actions: Rc<WorktreePanelActions>,
    tokens: ThemeTokens,
}

fn next_dock_tab(key: &str, idx: usize, n: usize) -> Option<usize> {
    if n == 0 || idx >= n {
        return None;
    }
    match key {
        "left" => Some((idx + n - 1) % n),
        "right" => Some((idx + 1) % n),
        "home" => Some(0),
        "end" => Some(n - 1),
        _ => None,
    }
}

impl gpui_kit::RenderOnce for WorkspaceStrip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use gpui_kit::AppContext as _;
        use gpui_kit::component::menu::DropdownMenu as _;
        let Self {
            locale,
            active,
            tabs,
            scroll,
            close_focus,
            actions,
            tokens,
        } = self;
        let add_label = dock_copy(locale, "Open a tool", "打开工具", "開啟工具");
        let menu_label = dock_copy(locale, "Panel tabs", "面板标签", "面板分頁");
        let close_label = dock_copy(locale, "Close tab", "关闭标签", "關閉分頁");
        let index = tabs.iter().position(|t| *t == active);
        let reveal = (active, index);
        let last = window.use_keyed_state("workspace-last-revealed-tab", cx, |_, _| {
            std::cell::Cell::new(None)
        });
        if last.read(cx).replace(Some(reveal)) != Some(reveal)
            && let Some(i) = index
        {
            scroll.scroll_to_item(i);
        }
        let focuses: Vec<_> = tabs
            .iter()
            .map(|t| {
                window
                    .use_keyed_state(
                        ElementId::Name(format!("dock-tab-focus-{}", t.label()).into()),
                        cx,
                        |_, cx| cx.focus_handle(),
                    )
                    .read(cx)
                    .clone()
            })
            .collect();
        let mut strip = div()
            .id("dock-horizontal-strip")
            .role(gpui_kit::Role::TabList)
            .aria_label(menu_label)
            .flex()
            .items_center()
            .gap(px(2.))
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .overflow_x_scroll()
            .track_scroll(&scroll);
        for (i, tab) in tabs.iter().copied().enumerate() {
            let selected = tab == active;
            let label = tool_label(locale, tab);
            let (fg, bg) = (tokens.text_primary, tokens.surface);
            let select = actions.select_tab.clone();
            let key_sel = actions.select_tab.clone();
            let key_close = actions.close_tab.clone();
            let close = actions.close_tab.clone();
            let middle_close = actions.close_tab.clone();
            let shift = actions.move_tab.clone();
            let reorder = actions.move_tab.clone();
            let tab_snapshot = tabs.clone();
            let order = tabs.clone();
            let handles = focuses.clone();
            let hovered = tokens.tile_hover;
            let tint = if selected {
                tokens.accent
            } else {
                tokens.text_muted
            };
            let opener = div()
                .id(("dock-tab-hit", tab as usize))
                .debug_selector(move || format!("dock-hit-{}", tab.label()))
                .role(gpui_kit::Role::Tab)
                .aria_selected(selected)
                .aria_label(label)
                .track_focus(&focuses[i])
                .tab_stop(selected || (index.is_none() && i == 0))
                .cursor_pointer()
                .flex()
                .items_center()
                .h_full()
                .px(px(6.))
                .gap(px(5.))
                .rounded(px(4.))
                .border_1()
                .border_color(tokens.border.opacity(0.))
                .focus_visible(move |s| s.border_color(tint))
                .on_click(move |_, w, cx| {
                    if !selected && let Some(cb) = &select {
                        cb(tab, w, cx)
                    }
                })
                .on_key_down(move |ev, w, cx| {
                    let key = ev.keystroke.key.as_str();
                    if matches!(key, "enter" | "space") {
                        if let Some(cb) = &key_sel {
                            cb(tab, w, cx);
                        }
                        cx.stop_propagation();
                    } else if key == "delete" {
                        if let Some(cb) = &key_close {
                            cb(tab, w, cx);
                        }
                        cx.stop_propagation();
                    } else if let Some(n) = next_dock_tab(key, i, order.len()) {
                        if ev.keystroke.modifiers.shift && matches!(key, "left" | "right") {
                            let delta = if key == "left" { -1 } else { 1 };
                            if let Some(cb) = &shift {
                                cb(tab, delta, w, cx);
                            }
                        } else {
                            if let Some(cb) = &key_sel {
                                cb(order[n], w, cx);
                            }
                            w.focus(&handles[n], cx);
                        }
                        cx.stop_propagation();
                    }
                })
                .child(tool_icon(tab, 13., tint))
                .child(
                    div()
                        .max_w(px(116.))
                        .min_w(px(0.))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(if selected { fg } else { tokens.text_secondary })
                        .child(label),
                );
            let close_text = SharedString::from(format!("{close_label}: {label}"));
            let closer = Button::new(("dock-tab-close", tab as usize))
                .debug_selector(move || format!("dock-close-{}", tab.label()))
                .ghost()
                .xsmall()
                .tab_stop(selected)
                .when(selected, |b| b.track_focus(&close_focus))
                .size(px(20.))
                .rounded(px(4.))
                .icon(Icons::close(10., tokens.text_muted))
                .tooltip(close_text.clone())
                .accessibility_label(close_text)
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    if let Some(cb) = &close {
                        cb(tab, w, cx);
                    }
                })
                .keyboard_focus_ring();
            let tab_actions = actions.clone();
            let others = tabs.clone();
            let tab_control = div()
                .id(("dock-tab-shell", tab as usize))
                .flex_none()
                .flex()
                .items_center()
                .relative()
                .h(px(29.))
                .pr(px(2.))
                .rounded(px(6.))
                .border_1()
                .border_color(if selected {
                    tokens.border_subtle
                } else {
                    tokens.border.opacity(0.)
                })
                .bg(if selected { bg } else { bg.opacity(0.) })
                .hover(move |s| if selected { s } else { s.bg(hovered) })
                .on_mouse_down(gpui_kit::MouseButton::Middle, move |_, w, cx| {
                    cx.stop_propagation();
                    if let Some(cb) = &middle_close {
                        cb(tab, w, cx);
                    }
                })
                .on_drag(DraggedDockTab(tab), move |_, _, _, cx| {
                    cx.new(|_| DockDragLabel(label, fg, bg))
                })
                .on_drop(move |drag: &DraggedDockTab, w, cx| {
                    if let Some(source) = tab_snapshot.iter().position(|x| *x == drag.0)
                        && source != i
                        && let Some(cb) = &reorder
                    {
                        cb(drag.0, i as isize - source as isize, w, cx);
                    }
                })
                .child(opener)
                .child(closer)
                .context_menu(move |menu, _, _| {
                    let c = tab_actions.close_tab.clone();
                    let co = tab_actions.close_tab.clone();
                    let other = others.clone();
                    let ml = tab_actions.move_tab.clone();
                    let mr = tab_actions.move_tab.clone();
                    menu.item(PopupMenuItem::new(close_label).on_click(move |_, w, cx| {
                        if let Some(cb) = &c {
                            cb(tab, w, cx);
                        }
                    }))
                    .item(
                        PopupMenuItem::new(dock_copy(
                            locale,
                            "Close other tabs",
                            "关闭其他标签",
                            "關閉其他分頁",
                        ))
                        .disabled(other.len() < 2)
                        .on_click(move |_, w, cx| {
                            if let Some(cb) = &co {
                                for t in other.iter().copied().filter(|t| *t != tab) {
                                    cb(t, w, cx);
                                }
                            }
                        }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(dock_copy(locale, "Move left", "向左移动", "向左移動"))
                            .disabled(i == 0)
                            .on_click(move |_, w, cx| {
                                if let Some(cb) = &ml {
                                    cb(tab, -1, w, cx);
                                }
                            }),
                    )
                    .item(
                        PopupMenuItem::new(dock_copy(locale, "Move right", "向右移动", "向右移動"))
                            .disabled(i + 1 == others.len())
                            .on_click(move |_, w, cx| {
                                if let Some(cb) = &mr {
                                    cb(tab, 1, w, cx);
                                }
                            }),
                    )
                });
            strip = strip.child(tab_control);
        }
        let add = actions.select_tab.clone();
        let collapse = actions.close.clone();
        let menu_select = actions.select_tab.clone();
        let hide = i18n::t(locale, TextKey::CloseDrawer);
        div()
            .id("drawer-ide-tab-strip")
            .h(px(DRAWER_TAB_HEADER_HEIGHT))
            .flex_none()
            .w_full()
            .flex()
            .items_center()
            .gap(px(2.))
            .px(px(4.))
            .bg(tokens.workbench_rail())
            .border_b_1()
            .border_color(tokens.border_subtle)
            .when(tabs.is_empty(), |row| {
                row.child(
                    div()
                        .pl(px(6.))
                        .flex_none()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary)
                        .child(tool_label(locale, WorkDrawerTab::Home)),
                )
            })
            .child(strip)
            .child(
                Button::new("dock-new-tab")
                    .debug_selector(|| "dock-add".into())
                    .ghost()
                    .xsmall()
                    .size(px(26.))
                    .tab_stop(true)
                    .icon(Icons::plus(15., tokens.text_secondary))
                    .tooltip(add_label)
                    .accessibility_label(add_label)
                    .on_click(move |_, w, cx| {
                        if let Some(cb) = &add {
                            cb(WorkDrawerTab::Home, w, cx);
                        }
                    })
                    .keyboard_focus_ring(),
            )
            .when(!tabs.is_empty(), |row| {
                row.child(
                    Button::new("dock-tabs-menu")
                        .ghost()
                        .xsmall()
                        .size(px(24.))
                        .tab_stop(true)
                        .icon(Icons::chevron_down(12., tokens.text_muted))
                        .accessibility_label(menu_label)
                        .tooltip(menu_label)
                        .dropdown_menu_with_anchor(
                            gpui_kit::Anchor::TopRight,
                            move |mut menu, _, _| {
                                for tab in tabs.iter().copied() {
                                    let act = menu_select.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(tool_label(locale, tab))
                                            .checked(tab == active)
                                            .on_click(move |_, w, cx| {
                                                if let Some(cb) = &act {
                                                    cb(tab, w, cx);
                                                }
                                            }),
                                    );
                                }
                                menu
                            },
                        ),
                )
            })
            .child(div().w(px(1.)).h(px(16.)).bg(tokens.border_subtle))
            .child(
                Button::new("drawer-close")
                    .debug_selector(|| "dock-hide".into())
                    .ghost()
                    .xsmall()
                    .size(px(26.))
                    .tab_stop(true)
                    .icon(Icons::panel_right(14., tokens.text_secondary))
                    .tooltip(hide)
                    .accessibility_label(hide)
                    .on_click(move |_, w, cx| call(&collapse, w, cx))
                    .keyboard_focus_ring(),
            )
    }
}

/// Only the genuine pending branch mounts this indicator; finished/error
/// replacements stop its clock. The label and input geometry remain static.
fn pending_row(id: &'static str, label: &'static str, tokens: &ThemeTokens) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .flex_none()
                .w(px(12.0))
                .h(px(12.0))
                .child(Icons::clock(12.0, tokens.text_muted))
                .with_animation("clock", crate::motion::pulse(), |el, p| el.opacity(p)),
        )
        .child(
            Label::new(label)
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_muted),
        )
}

/// Draws the full-bleed browser tab body.
///
/// Uses a single sleek, borderless Chrome/Arc-style toolbar directly above the edge-to-edge
/// native `wry` (`WebView2`) viewport with zero redundant nested frames or padding gutters.
#[allow(clippy::too_many_arguments)]
fn render_browser_tab(
    locale: Locale,
    drawer_width: f32,
    address: Entity<InputState>,
    browser_tabs: &[BrowserTabState],
    active_browser_tab_id: u64,
    browser_tabs_scroll: &gpui_kit::ScrollHandle,
    browser_loading: bool,
    browser_title: Option<&str>,
    browser_zoom: f64,
    actions: &Rc<WorktreePanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let forward = actions.clone();
    let reload = actions.clone();
    let go = actions.clone();
    let back = actions.clone();
    let devtools = actions.clone();
    let zoom_out = actions.clone();
    let zoom_reset = actions.clone();
    let zoom_in = actions.clone();
    let open_external = actions.clone();
    let new_tab_actions = actions.clone();
    let address_go = address.clone();
    let address_copy = address.clone();

    let new_tab_tip = match locale {
        Locale::ZhCn => "新建标签页",
        Locale::ZhTw => "新增分頁",
        _ => "New tab",
    };
    let close_tab_tip = match locale {
        Locale::ZhCn => "关闭标签页",
        Locale::ZhTw => "關閉分頁",
        _ => "Close tab",
    };
    let can_add_tab = browser_tabs.len() < MAX_BROWSER_TABS && actions.browser_new_tab.is_some();

    let tab_strip = div()
        .id("drawer-browser-tab-bar")
        .flex_none()
        .h(px(BROWSER_TAB_STRIP_HEIGHT))
        .w_full()
        .pl(px(4.0))
        .pr(px(4.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .bg(tokens.surface_deep)
        .border_b_1()
        .border_color(tokens.border_subtle)
        .child(
            div()
                .id("drawer-browser-tabs-strip")
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .overflow_x_scroll()
                .track_scroll(browser_tabs_scroll)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .children(browser_tabs.iter().map(|tab| {
                    let tab_id = tab.id;
                    let active = tab_id == active_browser_tab_id;
                    let loading = tab.loading;
                    let label = tab.display_label(locale);
                    let select_actions = actions.clone();
                    let close_actions = actions.clone();
                    let middle_close_actions = actions.clone();

                    let icon = if loading {
                        div()
                            .flex_none()
                            .w(px(7.0))
                            .h(px(7.0))
                            .rounded_full()
                            .bg(tokens.accent)
                            .with_animation(
                                ElementId::Name(format!("browser-tab-load-{tab_id}").into()),
                                crate::motion::pulse(),
                                |el, p| el.opacity(p),
                            )
                            .into_any_element()
                    } else {
                        Icons::globe(
                            11.0,
                            if active {
                                tokens.accent
                            } else {
                                tokens.text_muted
                            },
                        )
                        .into_any_element()
                    };

                    div()
                        .id(ElementId::Name(
                            format!("drawer-browser-tab-{tab_id}").into(),
                        ))
                        .flex_none()
                        .h(px(26.0))
                        .min_w(px(74.0))
                        .max_w(px(164.0))
                        .px(px(7.0))
                        .rounded(px(6.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .cursor_pointer()
                        .bg(if active {
                            tokens.surface
                        } else {
                            tokens.surface_deep
                        })
                        .when(!active, |el| el.hover(|s| s.bg(tokens.hover.opacity(0.55))))
                        .on_mouse_down(gpui_kit::gpui::MouseButton::Middle, move |_, window, cx| {
                            cx.stop_propagation();
                            if let Some(close) = middle_close_actions.browser_close_tab.as_ref() {
                                close(tab_id, window, cx);
                            }
                        })
                        .on_click(move |_, window, cx| {
                            if let Some(select) = select_actions.browser_select_tab.as_ref() {
                                select(tab_id, window, cx);
                            }
                        })
                        .child(icon)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(if active {
                                    tokens.text_primary
                                } else {
                                    tokens.text_secondary
                                })
                                .child(label),
                        )
                        .child(
                            Button::new(ElementId::Name(
                                format!("drawer-browser-tab-close-{tab_id}").into(),
                            ))
                            .icon(Icons::close(
                                10.0,
                                if active {
                                    tokens.text_secondary
                                } else {
                                    tokens.text_muted
                                },
                            ))
                            .xsmall()
                            .ghost()
                            .w(px(16.0))
                            .h(px(16.0))
                            .tooltip(close_tab_tip)
                            .accessibility_label(close_tab_tip)
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                if let Some(close) = close_actions.browser_close_tab.as_ref() {
                                    close(tab_id, window, cx);
                                }
                            }),
                        )
                        .with_animation(
                            ElementId::Name(format!("drawer-browser-tab-in-{tab_id}").into()),
                            crate::motion::pop_in(),
                            |el, p| el.opacity(crate::motion::settle_opacity(p)),
                        )
                })),
        )
        .child(
            div().flex_none().h_full().flex().items_center().child(
                Button::new("drawer-browser-new-tab")
                    .icon(Icons::plus(
                        12.0,
                        if can_add_tab {
                            tokens.text_secondary
                        } else {
                            tokens.text_muted.opacity(0.38)
                        },
                    ))
                    .disabled(!can_add_tab)
                    .xsmall()
                    .ghost()
                    .w(px(22.0))
                    .h(px(22.0))
                    .tooltip(new_tab_tip)
                    .accessibility_label(new_tab_tip)
                    .on_click(move |_, window, cx| {
                        call(&new_tab_actions.browser_new_tab, window, cx)
                    }),
            ),
        );

    let copy_url_tip = match locale {
        Locale::ZhCn => "复制网址",
        Locale::ZhTw => "複製網址",
        _ => "Copy URL",
    };
    let devtools_tip = match locale {
        Locale::ZhCn => "开发者工具 (DevTools)",
        Locale::ZhTw => "開發者工具 (DevTools)",
        _ => "Open DevTools",
    };
    let external_tip = match locale {
        Locale::ZhCn => "在外部浏览器中打开",
        Locale::ZhTw => "在外部瀏覽器中開啟",
        _ => "Open in external browser",
    };
    let zoom_out_tip = match locale {
        Locale::ZhCn => "缩小页面",
        Locale::ZhTw => "縮小頁面",
        _ => "Zoom out",
    };
    let zoom_in_tip = match locale {
        Locale::ZhCn => "放大页面",
        Locale::ZhTw => "放大頁面",
        _ => "Zoom in",
    };
    let zoom_reset_tip = match locale {
        Locale::ZhCn => "重置缩放到 100%",
        Locale::ZhTw => "重設縮放到 100%",
        _ => "Reset zoom to 100%",
    };
    let zoom_pct = (browser_zoom * 100.0).round() as i32;
    let show_zoom_steppers = drawer_width >= 540.0 && actions.browser_zoom_in.is_some();
    let show_zoom_badge = zoom_pct != 100 && actions.browser_zoom_reset.is_some();
    let show_status_icon = drawer_width >= 340.0 || browser_loading;
    let show_copy_button = drawer_width >= 380.0;
    let status_tip = if browser_loading {
        match locale {
            Locale::ZhCn => "正在加载页面…".to_string(),
            Locale::ZhTw => "正在載入頁面…".to_string(),
            _ => "Loading page…".to_string(),
        }
    } else if let Some(title) = browser_title {
        title.to_string()
    } else {
        "WRY Embedded Browser".to_string()
    };

    let nav_cluster = div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(1.0))
        .child(
            Button::new("drawer-browser-back")
                .icon(Icons::chevron_left(
                    13.5,
                    if back.browser_back.is_some() {
                        tokens.text_secondary
                    } else {
                        tokens.text_muted.opacity(0.38)
                    },
                ))
                .disabled(back.browser_back.is_none())
                .xsmall()
                .ghost()
                .w(px(24.0))
                .h(px(24.0))
                .tab_stop(true)
                .tooltip(i18n::t(locale, TextKey::BrowserBack))
                .accessibility_label(i18n::t(locale, TextKey::BrowserBack))
                .on_click(move |_, window, cx| call(&back.browser_back, window, cx)),
        )
        .child(
            Button::new("drawer-browser-forward")
                .icon(Icons::chevron_right(
                    13.5,
                    if forward.browser_forward.is_some() {
                        tokens.text_secondary
                    } else {
                        tokens.text_muted.opacity(0.38)
                    },
                ))
                .disabled(forward.browser_forward.is_none())
                .xsmall()
                .ghost()
                .w(px(24.0))
                .h(px(24.0))
                .tab_stop(true)
                .tooltip(i18n::t(locale, TextKey::BrowserForward))
                .accessibility_label(i18n::t(locale, TextKey::BrowserForward))
                .on_click(move |_, window, cx| call(&forward.browser_forward, window, cx)),
        )
        .child(
            Button::new("drawer-browser-reload")
                .icon(Icons::refresh(
                    12.5,
                    if browser_loading {
                        tokens.accent
                    } else if reload.browser_reload.is_some() {
                        tokens.text_secondary
                    } else {
                        tokens.text_muted.opacity(0.38)
                    },
                ))
                .disabled(reload.browser_reload.is_none())
                .xsmall()
                .ghost()
                .w(px(24.0))
                .h(px(24.0))
                .tab_stop(true)
                .tooltip(i18n::t(locale, TextKey::BrowserReload))
                .accessibility_label(i18n::t(locale, TextKey::BrowserReload))
                .on_click(move |_, window, cx| call(&reload.browser_reload, window, cx)),
        );

    let omnibox = div()
        .flex_1()
        .min_w(px(0.0))
        .h(px(26.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .pl(px(if show_status_icon { 5.0 } else { 8.0 }))
        .pr(px(3.0))
        .rounded(px(5.))
        .bg(tokens.surface_deep)
        .border_1()
        .border_color(tokens.border_subtle)
        .when(show_status_icon, |el| {
            el.child(
                Button::new("drawer-browser-status-icon")
                    .icon(Icons::globe(
                        12.0,
                        if browser_loading {
                            tokens.accent
                        } else {
                            tokens.text_muted
                        },
                    ))
                    .xsmall()
                    .ghost()
                    .w(px(20.0))
                    .h(px(20.0))
                    .tooltip(status_tip),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(Input::new(&address).appearance(false).small()),
        )
        .when(show_copy_button, |el| {
            el.child(
                Button::new("drawer-browser-copy-url")
                    .icon(Icons::copy(11.5, tokens.text_muted))
                    .xsmall()
                    .ghost()
                    .w(px(22.0))
                    .h(px(22.0))
                    .tooltip(copy_url_tip)
                    .accessibility_label(copy_url_tip)
                    .on_click(move |_, _, cx| {
                        let url = address_copy.read(cx).value().trim().to_owned();
                        if !url.is_empty() {
                            cx.write_to_clipboard(gpui_kit::gpui::ClipboardItem::new_string(url));
                        }
                    }),
            )
        })
        .child(
            Button::new("drawer-browser-go")
                .icon(Icons::chevron_right(12.5, tokens.text_secondary))
                .xsmall()
                .ghost()
                .w(px(22.0))
                .h(px(22.0))
                .tab_stop(true)
                .tooltip(i18n::t(locale, TextKey::BrowserOpen))
                .accessibility_label(i18n::t(locale, TextKey::BrowserOpen))
                .on_click(move |_, window, cx| {
                    let url = address_go.read(cx).value();
                    if !url.trim().is_empty()
                        && let Some(navigate) = go.browser_navigate.as_ref()
                    {
                        navigate(url.trim().to_owned(), window, cx);
                    }
                }),
        );

    let tools_cluster = div()
        .id("drawer-browser-tools")
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(1.0))
        .when(show_zoom_steppers, |el| {
            el.child(
                Button::new("drawer-browser-zoom-out")
                    .label("−")
                    .xsmall()
                    .ghost()
                    .w(px(20.0))
                    .h(px(24.0))
                    .tooltip(zoom_out_tip)
                    .on_click(move |_, window, cx| call(&zoom_out.browser_zoom_out, window, cx)),
            )
        })
        .when(show_zoom_badge, |el| {
            el.child(
                Button::new("drawer-browser-zoom-reset")
                    .label(format!("{zoom_pct}%"))
                    .xsmall()
                    .ghost()
                    .h(px(22.0))
                    .px(px(5.0))
                    .rounded(px(5.0))
                    .bg(tokens.hover.opacity(0.65))
                    .tooltip(zoom_reset_tip)
                    .on_click(move |_, window, cx| {
                        call(&zoom_reset.browser_zoom_reset, window, cx)
                    }),
            )
        })
        .when(show_zoom_steppers, |el| {
            el.child(
                Button::new("drawer-browser-zoom-in")
                    .label("+")
                    .xsmall()
                    .ghost()
                    .w(px(20.0))
                    .h(px(24.0))
                    .tooltip(zoom_in_tip)
                    .on_click(move |_, window, cx| call(&zoom_in.browser_zoom_in, window, cx)),
            )
        })
        .child(
            Button::new("drawer-browser-devtools")
                .icon(Icons::code(
                    12.5,
                    if devtools.browser_open_devtools.is_some() {
                        tokens.text_secondary
                    } else {
                        tokens.text_muted.opacity(0.38)
                    },
                ))
                .disabled(devtools.browser_open_devtools.is_none())
                .xsmall()
                .ghost()
                .w(px(24.0))
                .h(px(24.0))
                .tooltip(devtools_tip)
                .accessibility_label(devtools_tip)
                .on_click(move |_, window, cx| call(&devtools.browser_open_devtools, window, cx)),
        )
        .child(
            Button::new("drawer-browser-external")
                .icon(Icons::external_link(12.5, tokens.text_secondary))
                .xsmall()
                .ghost()
                .w(px(24.0))
                .h(px(24.0))
                .tooltip(external_tip)
                .accessibility_label(external_tip)
                .on_click(move |_, window, cx| {
                    call(&open_external.browser_open_external, window, cx)
                }),
        );

    div()
        .id("drawer-browser-body")
        .flex()
        .flex_col()
        .w_full()
        .h_full()
        .child(tab_strip)
        .child(
            div()
                .id("drawer-browser-address")
                .flex_none()
                .h(px(BROWSER_TOOLBAR_HEIGHT))
                .w_full()
                .px(px(8.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .bg(tokens.sidebar)
                .border_b_1()
                .border_color(tokens.border_subtle)
                .child(nav_cluster)
                .child(omnibox)
                .child(tools_cluster),
        )
        .child(
            div()
                .id("drawer-browser-viewport-frame")
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .bg(tokens.canvas),
        )
}

fn render_no_worktree_state(
    locale: Locale,
    worktree_available: bool,
    actions: &Rc<WorktreePanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let actions = actions.clone();
    div()
        .flex()
        .flex_col()
        .gap(px(7.))
        .px(px(12.))
        .py(px(10.))
        .rounded(px(8.))
        .bg(tokens.surface)
        .border_1()
        .border_color(tokens.border_subtle)
        .child(
            Label::new(i18n::t(locale, TextKey::PrimaryWorkspaceSession))
                .text_size(tokens.ui_text(TEXT_UI_PX))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(tokens.text_primary),
        )
        .child(
            Label::new(if worktree_available {
                i18n::t(locale, TextKey::WorktreeCreateReady)
            } else {
                i18n::t(locale, TextKey::WorktreeRequiresGit)
            })
            .text_size(px(TEXT_SMALL_PX))
            .text_color(tokens.text_secondary),
        )
        .child(
            Button::new("drawer-create-worktree")
                .icon(Icons::branch_plus(14.0, tokens.accent_fg))
                .label(i18n::t(locale, TextKey::CreateWorktreeSession))
                .small()
                .primary()
                .disabled(!worktree_available)
                .on_click(move |_, window, cx| call(&actions.create_worktree, window, cx)),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_review_tab(
    locale: Locale,
    summary: Option<&WorktreeDiffSummary>,
    selected_file: Option<&str>,
    file_diff: Option<&str>,
    file_error: Option<&str>,
    turn_files: &[(usize, Vec<String>)],
    turn_filter: Option<usize>,
    extras: &DrawerExtras<'_>,
    actions: &Rc<WorktreePanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let git_cb = actions.set_review_snapshots_mode.clone();
    let snap_cb = actions.set_review_snapshots_mode.clone();
    let snap_count = extras.turn_snapshots.len();
    let git_label = match locale {
        Locale::ZhCn => "Git 改动",
        Locale::ZhTw => "Git 變更",
        _ => "Git",
    };
    let snap_label = match locale {
        Locale::ZhCn if snap_count > 0 => format!("按轮快照 ({snap_count})"),
        Locale::ZhCn => "按轮快照".to_string(),
        Locale::ZhTw if snap_count > 0 => format!("按輪快照 ({snap_count})"),
        Locale::ZhTw => "按輪快照".to_string(),
        _ if snap_count > 0 => format!("Snapshots ({snap_count})"),
        _ => "Snapshots".to_string(),
    };
    let mode_switch = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .child(
            Button::new("review-mode-git")
                .label(git_label)
                .xsmall()
                .ghost()
                .bg(if !extras.review_show_snapshots {
                    tokens.active
                } else {
                    tokens.surface_deep
                })
                .on_click(move |_, window, cx| {
                    if let Some(cb) = &git_cb {
                        cb(false, window, cx);
                    }
                }),
        )
        .child(
            Button::new("review-mode-snapshots")
                .label(SharedString::from(snap_label))
                .xsmall()
                .ghost()
                .bg(if extras.review_show_snapshots {
                    tokens.active
                } else {
                    tokens.surface_deep
                })
                .on_click(move |_, window, cx| {
                    if let Some(cb) = &snap_cb {
                        cb(true, window, cx);
                    }
                }),
        );

    if extras.review_show_snapshots {
        return render_snapshots_review(locale, mode_switch, file_error, extras, actions, tokens)
            .into_any_element();
    }

    let refresh_ref = actions.clone();
    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(mode_switch)
                .child(
                    Label::new(SharedString::from(
                        summary
                            .map(|s| {
                                format!(
                                    "{} · {} (+{} -{})",
                                    s.base_branch,
                                    s.files.len(),
                                    s.total_insertions,
                                    s.total_deletions
                                )
                            })
                            .unwrap_or_else(|| i18n::t(locale, TextKey::ReviewTab).to_string()),
                    ))
                    .id("review-summary-label")
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(tokens.text_secondary),
                ),
        )
        .child(
            Button::new("review-refresh")
                .icon(Icons::refresh(12.0, tokens.text_secondary))
                .xsmall()
                .ghost()
                .tooltip(i18n::t(locale, TextKey::RefreshTip))
                .on_click(move |_, window, cx| call(&refresh_ref.refresh_review, window, cx)),
        );

    let Some(summary) = summary else {
        let to_snaps = actions.set_review_snapshots_mode.clone();
        return div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .size_full()
            .child(header)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(10.0))
                    .p(px(14.0))
                    .rounded(px(CARD_RADIUS))
                    .bg(tokens.surface)
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .child(
                        Label::new(match locale {
                            Locale::ZhCn => "当前目录不是 Git 仓库。可切换到「按轮快照」查看本会话的文件改动并一键还原。",
                            Locale::ZhTw => "目前目錄不是 Git 倉庫。可切換到「按輪快照」檢視本會話的檔案改動並一鍵還原。",
                            _ => "This workspace is not a Git repository. Switch to Snapshots to inspect and roll back per-turn edits.",
                        })
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary),
                    )
                    .child(
                        Button::new("review-switch-to-snapshots")
                            .icon(Icons::clock(12.0, tokens.accent))
                            .label(match locale {
                                Locale::ZhCn if snap_count > 0 => {
                                    format!("查看按轮快照 ({snap_count})")
                                }
                                Locale::ZhCn => "切换到按轮快照".to_string(),
                                Locale::ZhTw if snap_count > 0 => {
                                    format!("檢視按輪快照 ({snap_count})")
                                }
                                Locale::ZhTw => "切換到按輪快照".to_string(),
                                _ if snap_count > 0 => format!("View Snapshots ({snap_count})"),
                                _ => "Switch to Snapshots".to_string(),
                            })
                            .small()
                            .outline()
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &to_snaps {
                                    cb(true, window, cx);
                                }
                            }),
                    ),
            )
            .into_any_element();
    };

    if summary.files.is_empty() {
        return div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .size_full()
            .child(header)
            .child(
                div()
                    .p(px(14.0))
                    .rounded(px(CARD_RADIUS))
                    .bg(tokens.surface)
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .child(
                        Label::new(i18n::t(locale, TextKey::ChangesEmpty))
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(tokens.text_muted),
                    ),
            )
            .into_any_element();
    }

    let allowed_paths: Option<&[String]> = turn_filter.and_then(|t_num| {
        turn_files
            .iter()
            .find(|(n, _)| *n == t_num)
            .map(|(_, paths)| paths.as_slice())
    });

    let mut turn_chips = (!turn_files.is_empty()).then(|| {
        let mut bar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(4.0));
        let all_cb = actions.select_review_turn.clone();
        bar = bar.child(
            Button::new("review-turn-all")
                .label(i18n::t(locale, TextKey::ReviewAllTurns))
                .xsmall()
                .ghost()
                .bg(if turn_filter.is_none() {
                    tokens.active
                } else {
                    tokens.surface
                })
                .on_click(move |_, window, cx| {
                    if let Some(cb) = &all_cb {
                        cb(None, window, cx);
                    }
                }),
        );
        for (turn_num, paths) in turn_files {
            let num = *turn_num;
            let cb = actions.select_review_turn.clone();
            let active = turn_filter == Some(num);
            bar = bar.child(
                Button::new(SharedString::from(format!("review-turn-{num}")))
                    .label(SharedString::from(format!("T{num} ({})", paths.len())))
                    .xsmall()
                    .ghost()
                    .bg(if active {
                        tokens.active
                    } else {
                        tokens.surface
                    })
                    .text_color(if active {
                        tokens.accent
                    } else {
                        tokens.text_secondary
                    })
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &cb {
                            cb(Some(num), window, cx);
                        }
                    }),
            );
        }
        bar
    });

    let mut file_list = div()
        .id("review-file-list")
        .flex()
        .flex_col()
        .gap(px(4.0))
        .max_h(px(220.0))
        .overflow_y_scroll();

    if let Some(chips) = turn_chips.take() {
        file_list = file_list.child(chips);
    }

    for (idx, file) in summary.files.iter().enumerate() {
        if let Some(filter_set) = allowed_paths {
            let norm = file.path.replace('\\', "/");
            if !filter_set.iter().any(|p| p == &norm || norm.ends_with(p)) {
                continue;
            }
        }
        let is_selected = selected_file == Some(file.path.as_str());
        let hover_bg = tokens.tile_hover;
        let row_bg = if is_selected {
            tokens.active
        } else {
            tokens.surface
        };
        let status_color = match file.status.as_str() {
            "A" | "?" => tokens.diff_add_fg,
            "D" => tokens.diff_del_fg,
            _ => tokens.accent,
        };
        let select_cb = actions.select_review_file.clone();
        let revert_cb = actions.revert_review_file.clone();
        let open_cb = actions.open_editor.clone();
        let ctx_actions = actions.clone();
        let ctx_path = file.path.clone();
        let icon_muted = tokens.text_secondary;
        let icon_danger = tokens.status_error;
        let path_select = file.path.clone();
        let path_revert = file.path.clone();
        let path_open = file.path.clone();

        file_list = file_list.child(
            div()
                .id(SharedString::from(format!("review-file-{idx}")))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .h(px(30.0))
                .px(px(8.0))
                .rounded(px(ITEM_RADIUS))
                .bg(row_bg)
                .hover(move |s| s.bg(hover_bg))
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    if let Some(cb) = &select_cb {
                        cb(path_select.clone(), window, cx);
                    }
                })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            Label::new(SharedString::from(file.status.clone()))
                                .id(SharedString::from(format!("review-st-{idx}")))
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(status_color),
                        )
                        .child(
                            div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                                Label::new(SharedString::from(file.path.clone()))
                                    .id(SharedString::from(format!("review-path-{idx}")))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_size(px(TEXT_MONO_PX))
                                    .text_color(tokens.text_primary),
                            ),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .children((file.insertions > 0 || file.deletions > 0).then(|| {
                            Label::new(SharedString::from(format!(
                                "+{} -{}",
                                file.insertions, file.deletions
                            )))
                            .id(SharedString::from(format!("review-stat-{idx}")))
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted)
                        }))
                        .child(
                            Button::new(SharedString::from(format!("review-open-{idx}")))
                                .icon(Icons::external_link(11.0, tokens.text_muted))
                                .xsmall()
                                .ghost()
                                .tooltip(i18n::t(locale, TextKey::OpenInEditor))
                                .accessibility_label(i18n::t(locale, TextKey::OpenInEditor))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(cb) = &open_cb {
                                        cb(path_open.clone(), None, window, cx);
                                    }
                                }),
                        )
                        .child(
                            Button::new(SharedString::from(format!("review-revert-{idx}")))
                                .icon(Icons::undo(11.0, tokens.status_error))
                                .xsmall()
                                .ghost()
                                .tooltip(match locale {
                                    Locale::ZhCn => "还原更改",
                                    Locale::ZhTw => "還原變更",
                                    _ => "Revert changes",
                                })
                                .accessibility_label(match locale {
                                    Locale::ZhCn => "还原更改",
                                    Locale::ZhTw => "還原變更",
                                    _ => "Revert changes",
                                })
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(cb) = &revert_cb {
                                        cb(path_revert.clone(), window, cx);
                                    }
                                }),
                        ),
                )
                .context_menu(move |menu, _, _| {
                    let open_cb = ctx_actions.open_editor.clone();
                    let reveal_cb = ctx_actions.reveal_in_explorer.clone();
                    let mention_cb = ctx_actions.insert_file_mention.clone();
                    let revert_cb = ctx_actions.revert_review_file.clone();
                    let p_open = ctx_path.clone();
                    let p_reveal = ctx_path.clone();
                    let p_mention = ctx_path.clone();
                    let p_copy = ctx_path.clone();
                    let p_revert = ctx_path.clone();
                    menu.item(
                        PopupMenuItem::new(i18n::t(locale, TextKey::OpenInEditor))
                            .icon(Icons::external_link(13., icon_muted))
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &open_cb {
                                    cb(p_open.clone(), None, window, cx);
                                }
                            }),
                    )
                    .item(
                        PopupMenuItem::new(match locale {
                            Locale::ZhCn => "在文件夹中显示",
                            Locale::ZhTw => "在資料夾中顯示",
                            _ => "Reveal in folder",
                        })
                        .icon(Icons::folder_open(13., icon_muted))
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &reveal_cb {
                                cb(p_reveal.clone(), window, cx);
                            }
                        }),
                    )
                    .item(
                        PopupMenuItem::new(match locale {
                            Locale::ZhCn => "引用到输入框 (@)",
                            Locale::ZhTw => "引用到輸入框 (@)",
                            _ => "Mention in composer (@)",
                        })
                        .icon(Icons::file(13., icon_muted))
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &mention_cb {
                                cb(p_mention.clone(), window, cx);
                            }
                        }),
                    )
                    .item(
                        PopupMenuItem::new(match locale {
                            Locale::ZhCn => "复制相对路径",
                            Locale::ZhTw => "複製相對路徑",
                            _ => "Copy relative path",
                        })
                        .icon(Icons::copy(13., icon_muted))
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(gpui_kit::gpui::ClipboardItem::new_string(
                                p_copy.clone(),
                            ));
                        }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(match locale {
                            Locale::ZhCn => "还原更改",
                            Locale::ZhTw => "還原變更",
                            _ => "Revert changes",
                        })
                        .icon(Icons::undo(13., icon_danger))
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &revert_cb {
                                cb(p_revert.clone(), window, cx);
                            }
                        }),
                    )
                }),
        );
    }

    let diff_pane = selected_file.map(|path| {
        let open_diff_cb = actions.open_editor.clone();
        let reveal_diff_cb = actions.reveal_in_explorer.clone();
        let close_diff_cb = actions.close_review_diff.clone();
        let diff_path_open = path.to_string();
        let diff_path_reveal = path.to_string();
        let diff_path_copy = path.to_string();
        let mut box_el = div()
            .id("review-diff-pane")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .rounded(px(CARD_RADIUS))
            .bg(tokens.surface_deep)
            .border_1()
            .border_color(tokens.border_subtle)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .border_b_1()
                    .border_color(tokens.border_subtle)
                    .child(
                        div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                            Label::new(SharedString::from(path.to_string()))
                                .id("review-diff-title")
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_secondary),
                        ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                Button::new("review-diff-copy-path")
                                    .icon(Icons::copy(11.0, tokens.text_muted))
                                    .xsmall()
                                    .ghost()
                                    .tooltip(match locale {
                                        Locale::ZhCn => "复制路径",
                                        Locale::ZhTw => "複製路徑",
                                        _ => "Copy path",
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(
                                            gpui_kit::gpui::ClipboardItem::new_string(
                                                diff_path_copy.clone(),
                                            ),
                                        );
                                    }),
                            )
                            .child(
                                Button::new("review-diff-reveal")
                                    .icon(Icons::folder_open(11.0, tokens.text_muted))
                                    .xsmall()
                                    .ghost()
                                    .tooltip(match locale {
                                        Locale::ZhCn => "在文件夹中显示",
                                        Locale::ZhTw => "在資料夾中顯示",
                                        _ => "Reveal in folder",
                                    })
                                    .on_click(move |_, window, cx| {
                                        if let Some(cb) = &reveal_diff_cb {
                                            cb(diff_path_reveal.clone(), window, cx);
                                        }
                                    }),
                            )
                            .child(
                                Button::new("review-diff-open-editor")
                                    .icon(Icons::external_link(11.0, tokens.text_muted))
                                    .xsmall()
                                    .ghost()
                                    .tooltip(i18n::t(locale, TextKey::OpenInEditor))
                                    .on_click(move |_, window, cx| {
                                        if let Some(cb) = &open_diff_cb {
                                            cb(diff_path_open.clone(), None, window, cx);
                                        }
                                    }),
                            )
                            .child(
                                Button::new("review-diff-close")
                                    .icon(Icons::close(11.0, tokens.text_muted))
                                    .xsmall()
                                    .ghost()
                                    .tooltip(i18n::t(locale, TextKey::PreviewClose))
                                    .on_click(move |_, window, cx| {
                                        call(&close_diff_cb, window, cx)
                                    }),
                            ),
                    ),
            );
        if let Some(err) = file_error {
            box_el = box_el.child(
                div().p(px(10.0)).child(
                    Label::new(SharedString::from(err.to_string()))
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.status_error),
                ),
            );
        } else if let Some(diff_text) = file_diff {
            let parsed = cached_parsed_diff(diff_text);
            let count = parsed.len();
            let tokens_copy = tokens.clone();
            let lines_col =
                gpui_kit::uniform_list("review-diff-lines", count, move |range, _, _| {
                    range
                        .map(|i| {
                            let line = &parsed[i];
                            let fg = crate::views::approval::diff_line_fg(line.kind, &tokens_copy);
                            let bg = crate::views::approval::diff_line_bg(line.kind, &tokens_copy);
                            let mut row = div()
                                .id(SharedString::from(format!("review-dl-{i}")))
                                .w_full()
                                .h(px(18.0))
                                .flex()
                                .items_center()
                                .px(px(8.0));
                            if let Some(fill) = bg {
                                row = row.bg(fill);
                            }
                            row.child(
                                Label::new(SharedString::from(line.text.clone()))
                                    .whitespace_nowrap()
                                    .text_size(px(TEXT_MICRO_PX))
                                    .text_color(fg),
                            )
                        })
                        .collect()
                })
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .py(px(4.0));
            box_el = box_el.child(lines_col);
        } else {
            box_el = box_el.child(div().p(px(10.0)).child(pending_row(
                "review-pending",
                i18n::t(locale, TextKey::PreviewLoading),
                tokens,
            )));
        }
        box_el.with_animation(
            SharedString::from(format!("review-diff-in-{path}")),
            crate::motion::pop_in(),
            |el, p| el.opacity(crate::motion::settle_opacity(p)),
        )
    });

    div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .size_full()
        .child(header)
        .child(file_list)
        .children(diff_pane)
        .into_any_element()
}

fn render_snapshots_review(
    locale: Locale,
    mode_switch: impl IntoElement,
    file_error: Option<&str>,
    extras: &DrawerExtras<'_>,
    actions: &Rc<WorktreePanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let refresh_snap = actions.clone();
    let mut root = div().flex().flex_col().gap(px(10.0)).size_full().child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(mode_switch)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        Label::new(SharedString::from(match locale {
                            Locale::ZhCn => format!("{} 轮快照", extras.turn_snapshots.len()),
                            Locale::ZhTw => format!("{} 輪快照", extras.turn_snapshots.len()),
                            _ => format!("{} turn(s)", extras.turn_snapshots.len()),
                        }))
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted),
                    )
                    .child(
                        Button::new("snap-review-refresh")
                            .icon(Icons::refresh(12.0, tokens.text_secondary))
                            .xsmall()
                            .ghost()
                            .tooltip(i18n::t(locale, TextKey::RefreshTip))
                            .on_click(move |_, window, cx| {
                                call(&refresh_snap.refresh_review, window, cx)
                            }),
                    ),
            ),
    );

    if let Some(err) = file_error {
        root = root.child(
            Label::new(SharedString::from(err.to_string()))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.status_error),
        );
    }

    if extras.turn_snapshots.is_empty() {
        return root.child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.0))
                .p(px(18.0))
                .rounded(px(CARD_RADIUS))
                .bg(tokens.surface)
                .border_1()
                .border_color(tokens.border_subtle)
                .child(
                    div()
                        .size(px(32.0))
                        .rounded(px(9.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(tokens.accent_tint)
                        .child(Icons::clock(16.0, tokens.accent)),
                )
                .child(
                    Label::new(match locale {
                        Locale::ZhCn => "当前会话尚未记录文件快照。编辑或写入文件后会按轮次自动归档，支持一键还原（非 Git 目录也可用）。",
                        Locale::ZhTw => "目前會話尚未記錄檔案快照。編輯或寫入檔案後會按輪次自動歸檔，支援一鍵還原（非 Git 目錄亦可用）。",
                        _ => "No per-turn snapshots recorded yet. File edits and writes in this session will appear here with 1-click rollback (works even outside Git).",
                    })
                    .text_size(px(TEXT_SMALL_PX))
                    .text_color(tokens.text_muted),
                ),
        );
    }

    let mut turns_list = div()
        .id("snapshot-turns-list")
        .flex()
        .flex_col()
        .gap(px(8.0))
        .max_h(px(280.0))
        .overflow_y_scroll();

    let mut selected_diff: Option<(String, String, usize, usize)> = None;
    let effective_sel = extras.selected_snapshot_file.or_else(|| {
        extras
            .turn_snapshots
            .iter()
            .rev()
            .find_map(|snap| snap.files.first().map(|f| (snap.turn_id, f.path.as_str())))
    });

    for snap in extras.turn_snapshots.iter().rev() {
        let tid = snap.turn_id;
        let rb_turn_cb = actions.rollback_snapshot.clone();
        let mut card = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(8.0))
            .rounded(px(CARD_RADIUS))
            .bg(tokens.surface)
            .border_1()
            .border_color(tokens.border_subtle)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        Label::new(SharedString::from(match locale {
                            Locale::ZhCn => format!(
                                "第 #{tid} 轮 · {} 个文件 · +{} -{}",
                                snap.files.len(),
                                snap.total_insertions(),
                                snap.total_deletions()
                            ),
                            Locale::ZhTw => format!(
                                "第 #{tid} 輪 · {} 個檔案 · +{} -{}",
                                snap.files.len(),
                                snap.total_insertions(),
                                snap.total_deletions()
                            ),
                            _ => format!(
                                "Turn #{tid} · {} file(s) · +{} -{}",
                                snap.files.len(),
                                snap.total_insertions(),
                                snap.total_deletions()
                            ),
                        }))
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_primary),
                    )
                    .child(
                        Button::new(SharedString::from(format!("snap-rb-turn-{tid}")))
                            .icon(Icons::undo(11.0, tokens.text_secondary))
                            .label(match locale {
                                Locale::ZhCn => "回滚本轮",
                                Locale::ZhTw => "還原本輪",
                                _ => "Rollback turn",
                            })
                            .xsmall()
                            .ghost()
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &rb_turn_cb {
                                    cb(tid, None, window, cx);
                                }
                            }),
                    ),
            );

        for (fidx, file) in snap.files.iter().enumerate() {
            let is_sel = effective_sel == Some((tid, file.path.as_str()));
            if is_sel {
                selected_diff = Some((
                    file.path.clone(),
                    file.unified_diff.clone(),
                    file.insertions,
                    file.deletions,
                ));
            }
            let sel_cb = actions.select_snapshot_file.clone();
            let rb_file_cb = actions.rollback_snapshot.clone();
            let open_cb = actions.open_editor.clone();
            let path_sel = file.path.clone();
            let path_rb = file.path.clone();
            let path_open = file.path.clone();
            let hover_bg = tokens.tile_hover;
            let restored_suffix = match locale {
                Locale::ZhCn => "已还原",
                Locale::ZhTw => "已還原",
                _ => "restored",
            };
            card = card.child(
                div()
                    .id(SharedString::from(format!("snap-file-{tid}-{fidx}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .flex_none()
                    .h(px(crate::theme::CONTROL_COMPACT_PX))
                    .px(px(6.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(if is_sel {
                        tokens.active
                    } else {
                        tokens.surface_deep
                    })
                    .hover(move |s| s.bg(hover_bg))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &sel_cb {
                            cb(tid, path_sel.clone(), window, cx);
                        }
                    })
                    .child(
                        div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                            Label::new(SharedString::from(if file.rolled_back {
                                format!("{} ({restored_suffix})", file.path)
                            } else {
                                file.path.clone()
                            }))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(TEXT_MONO_PX))
                            .text_color(if file.rolled_back {
                                tokens.text_muted
                            } else {
                                tokens.text_primary
                            }),
                        ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                Label::new(SharedString::from(format!(
                                    "+{} -{}",
                                    file.insertions, file.deletions
                                )))
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted),
                            )
                            .child(
                                Button::new(SharedString::from(format!("snap-open-{tid}-{fidx}")))
                                    .icon(Icons::external_link(11.0, tokens.text_muted))
                                    .xsmall()
                                    .ghost()
                                    .tooltip(i18n::t(locale, TextKey::OpenInEditor))
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        if let Some(cb) = &open_cb {
                                            cb(path_open.clone(), None, window, cx);
                                        }
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("snap-rb-{tid}-{fidx}")))
                                    .icon(Icons::undo(11.0, tokens.text_secondary))
                                    .label(match locale {
                                        Locale::ZhCn => "还原",
                                        Locale::ZhTw => "還原",
                                        _ => "Undo",
                                    })
                                    .xsmall()
                                    .ghost()
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        if let Some(cb) = &rb_file_cb {
                                            cb(tid, Some(path_rb.clone()), window, cx);
                                        }
                                    }),
                            ),
                    ),
            );
        }
        turns_list = turns_list.child(card);
    }

    root = root.child(turns_list);

    if let Some((path, unified, insertions, deletions)) = selected_diff {
        let parsed = cached_parsed_diff(&unified);
        let count = parsed.len();
        let diff_add_bg = tokens.diff_add_bg;
        let diff_add_fg = tokens.diff_add_fg;
        let diff_del_bg = tokens.diff_del_bg;
        let diff_del_fg = tokens.diff_del_fg;
        let accent = tokens.accent;
        let text_muted = tokens.text_muted;
        let text_secondary = tokens.text_secondary;
        let lines_col = gpui_kit::uniform_list("snap-diff-scroll", count, move |range, _, _| {
            range
                .map(|i| {
                    let line = &parsed[i];
                    let (bg, fg) = match line.kind {
                        crate::state::DiffLineKind::Added => (Some(diff_add_bg), diff_add_fg),
                        crate::state::DiffLineKind::Removed => (Some(diff_del_bg), diff_del_fg),
                        crate::state::DiffLineKind::Hunk => (None, accent),
                        crate::state::DiffLineKind::Header => (None, text_muted),
                        crate::state::DiffLineKind::Context => (None, text_secondary),
                    };
                    let mut row = div()
                        .id(("snap-dl", i))
                        .w_full()
                        .h(px(18.0))
                        .flex()
                        .items_center()
                        .px(px(8.0));
                    if let Some(fill) = bg {
                        row = row.bg(fill);
                    }
                    row.child(
                        Label::new(SharedString::from(line.text.clone()))
                            .whitespace_nowrap()
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(fg),
                    )
                })
                .collect()
        })
        .flex_1()
        .min_h(px(0.0))
        .w_full();
        root = root.child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .rounded(px(CARD_RADIUS))
                .bg(tokens.surface_deep)
                .border_1()
                .border_color(tokens.border_subtle)
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(8.0))
                        .py(px(5.0))
                        .border_b_1()
                        .border_color(tokens.border_subtle)
                        .child(
                            Label::new(SharedString::from(path))
                                .text_size(px(TEXT_MONO_PX))
                                .text_color(tokens.text_primary),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.0))
                                .child(
                                    Label::new(SharedString::from(format!("+{insertions}")))
                                        .text_size(px(TEXT_MICRO_PX))
                                        .text_color(tokens.diff_add_fg),
                                )
                                .child(
                                    Label::new(SharedString::from(format!("-{deletions}")))
                                        .text_size(px(TEXT_MICRO_PX))
                                        .text_color(tokens.diff_del_fg),
                                ),
                        ),
                )
                .child(lines_col),
        );
    }

    root
}

#[allow(clippy::too_many_arguments)]
fn render_files_tab(
    locale: Locale,
    drawer_width: f32,
    touched_files: &[TouchedFile],
    workspace_tree_files: &[String],
    collapsed_tree_dirs: &HashSet<String>,
    preview_path: Option<String>,
    preview: Option<&PreviewState>,
    extras: &DrawerExtras<'_>,
    actions: &Rc<WorktreePanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    if let Some(path) = preview_path {
        let tabs = extras.preview_tabs;
        let body = render_preview_pane(
            locale,
            path.clone(),
            preview,
            extras.preview_highlight_line,
            extras.preview_markdown_rendered,
            tabs.is_empty(),
            extras.preview_editor.clone(),
            extras.gpui_theme,
            actions,
            tokens,
        );
        // Legacy direct preview with no indexed session still uses its original close.
        if tabs.is_empty() {
            return body.into_any_element();
        }
        let tree = preview_file_tree(
            locale,
            touched_files,
            workspace_tree_files,
            collapsed_tree_dirs,
            &path,
            actions,
            tokens,
        );
        let limit_hint = match locale {
            Locale::ZhCn => "最多打开 12 个预览标签，请先关闭一个。",
            Locale::ZhTw => "最多開啟 12 個預覽標籤，請先關閉一個。",
            _ => "At most 12 preview tabs can be open. Close one first.",
        };
        let document = div()
            .flex()
            .flex_col()
            .size_full()
            .min_h(px(0.))
            .min_w(px(0.))
            .gap(px(4.))
            .child(preview_tabs_strip(
                locale,
                tabs,
                &path,
                extras.preview_tabs_scroll,
                actions,
                tokens,
            ))
            .children(extras.preview_capacity_reached.then(|| {
                div()
                    .text_size(px(TEXT_SMALL_PX))
                    .text_color(tokens.status_approval)
                    .whitespace_normal()
                    .child(limit_hint)
            }))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .min_w(px(0.))
                    .overflow_hidden()
                    .child(body),
            );
        return files_split(drawer_width, tree, document, tokens).into_any_element();
    }

    let empty_document_title = match locale {
        Locale::ZhCn => "还没有打开的文件",
        Locale::ZhTw => "還沒有開啟的檔案",
        _ => "No open files",
    };
    let empty_document = div()
        .id("files-empty-document")
        .flex()
        .flex_col()
        .items_start()
        .justify_center()
        .gap(px(5.))
        .size_full()
        .px(px(14.))
        .bg(tokens.canvas)
        .child(
            div()
                .size(px(26.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .bg(tokens.accent_tint)
                .child(Icons::file(14., tokens.accent)),
        )
        .child(
            Label::new(empty_document_title)
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_primary),
        )
        .child(
            div()
                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                .text_color(tokens.text_muted)
                .child(super::settings::model_copy(
                    locale,
                    "Select a file to preview it here.",
                    "在左侧文件树中点击任意文件即可预览，右键可打开所在目录或终端。",
                    "在左側檔案樹點擊任意檔案即可預覽，右鍵可開啟目錄或終端機。",
                )),
        );
    let tree = render_manageable_file_tree(
        locale,
        touched_files,
        workspace_tree_files,
        collapsed_tree_dirs,
        actions,
        tokens,
    );
    div()
        .flex()
        .flex_col()
        .size_full()
        .min_h(px(0.))
        .child(files_management_bar(locale, extras, actions, tokens))
        .child(div().flex_1().min_h(px(0.)).child(files_split(
            drawer_width,
            tree,
            empty_document,
            tokens,
        )))
        .into_any_element()
}

fn files_tree_width(drawer_width: f32) -> Option<f32> {
    (drawer_width >= 280.).then(|| ((drawer_width - FILES_PADDING * 2.) * 0.39).clamp(102., 160.))
}

fn files_split(
    drawer_width: f32,
    tree: impl IntoElement,
    document: impl IntoElement,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let tree_width = files_tree_width(drawer_width);
    div()
        .flex()
        .size_full()
        .min_h(px(0.))
        .min_w(px(0.))
        .when(tree_width.is_none(), |split| split.flex_col())
        .child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .min_h(px(0.))
                .min_w(px(0.))
                .overflow_hidden()
                .border_color(tokens.border_subtle)
                .when_some(tree_width, |tree, width| {
                    tree.w(px(width)).h_full().border_r_1().pr(px(4.))
                })
                .when(tree_width.is_none(), |tree| {
                    tree.w_full().h(px(104.)).border_b_1().pb(px(4.))
                })
                .child(tree),
        )
        .child(
            div()
                .flex_1()
                .min_h(px(0.))
                .min_w(px(0.))
                .overflow_hidden()
                .when(tree_width.is_some(), |document| document.pl(px(6.)))
                .when(tree_width.is_none(), |document| document.pt(px(4.)))
                .child(document),
        )
}

fn files_management_bar(
    locale: Locale,
    extras: &DrawerExtras<'_>,
    actions: &Rc<WorktreePanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let create_file_cb = actions.create_workspace_entry.clone();
    let create_dir_cb = actions.create_workspace_entry.clone();
    let new_file = i18n::t(locale, TextKey::CreateFileTitle);
    let new_folder = super::settings::model_copy(locale, "New folder", "新建文件夹", "新增資料夾");
    let create_bar = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .mb(px(6.0))
        .p(px(4.0))
        .rounded(px(9.0))
        .bg(tokens.surface_deep)
        .border_1()
        .border_color(tokens.border_subtle)
        .child(
            div().flex_1().min_w(px(0.0)).pl(px(4.0)).child(
                Input::new(&extras.new_entry_input)
                    .appearance(false)
                    .small(),
            ),
        )
        .child(
            Button::new("ws-fm-new-file")
                .icon(Icons::file(11., tokens.text_secondary))
                .label(new_file)
                .tooltip(new_file)
                .xsmall()
                .ghost()
                .tab_stop(true)
                .on_click(move |_, window, cx| {
                    if let Some(cb) = &create_file_cb {
                        cb(false, window, cx);
                    }
                }),
        )
        .child(
            Button::new("ws-fm-new-dir")
                .icon(Icons::folder(11., tokens.accent))
                .label(new_folder)
                .tooltip(new_folder)
                .xsmall()
                .ghost()
                .tab_stop(true)
                .on_click(move |_, window, cx| {
                    if let Some(cb) = &create_dir_cb {
                        cb(true, window, cx);
                    }
                }),
        );

    let status_banner = extras.file_manager_status.map(|(ok, msg)| {
        Label::new(SharedString::from(msg.to_string()))
            .px(px(4.0))
            .pb(px(2.0))
            .text_size(px(TEXT_MICRO_PX))
            .text_color(if ok {
                tokens.status_ok
            } else {
                tokens.status_error
            })
            .with_animation(
                "file-operation-status-in",
                crate::motion::enter(crate::motion::FAST_MS),
                |el, p| el.opacity(crate::motion::settle_opacity(p)),
            )
    });

    div()
        .flex()
        .flex_col()
        .flex_none()
        .child(create_bar)
        .children(status_banner)
}

fn render_manageable_file_tree(
    locale: Locale,
    touched_files: &[TouchedFile],
    workspace_tree_files: &[String],
    collapsed_tree_dirs: &HashSet<String>,
    actions: &Rc<WorktreePanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    if touched_files.is_empty() && workspace_tree_files.is_empty() {
        return div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .p(px(14.0))
                    .rounded(px(CARD_RADIUS))
                    .bg(tokens.surface)
                    .border_1()
                    .border_color(tokens.border)
                    .child(
                        Label::new(i18n::t(locale, TextKey::NoFilesTouchedYet))
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(tokens.text_muted),
                    ),
            )
            .into_any_element();
    }

    let mut list = div()
        .id("drawer-touched-files")
        .flex()
        .flex_col()
        .gap(px(4.0))
        .size_full()
        .overflow_y_scroll();

    if !touched_files.is_empty() {
        list = list.child(
            Label::new(i18n::t(locale, TextKey::SessionFilesSection))
                .id("drawer-session-files-heading")
                .px(px(4.0))
                .pb(px(2.0))
                .text_size(px(TEXT_MICRO_PX))
                .text_color(tokens.text_muted),
        );
    }

    for (idx, file) in touched_files.iter().enumerate() {
        let preview_path = file.path.clone();
        let path = file.path.clone();
        let line = file.line;
        let preview = actions.preview_file.clone();
        let open = actions.open_editor.clone();
        let badge_color = match file.kind {
            FileTouchKind::Write => tokens.diff_add_fg,
            FileTouchKind::Edit => tokens.accent,
            FileTouchKind::Read => tokens.text_muted,
        };
        let hover_bg = tokens.hover;
        list = list.child(
            div()
                .id(SharedString::from(format!("touched-file-{idx}")))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .h(px(32.0))
                .px(px(8.0))
                .rounded(px(ITEM_RADIUS))
                .bg(tokens.surface)
                .hover(move |s| s.bg(hover_bg))
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    if let Some(cb) = &preview {
                        cb(preview_path.clone(), window, cx);
                    }
                })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .flex_1()
                        .min_w(px(0.0))
                        .child(Icons::file(13.0, tokens.text_secondary))
                        .child(
                            div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                                Label::new(SharedString::from(file.path.clone()))
                                    .id(SharedString::from(format!("drawer-touched-path-{idx}")))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_size(px(TEXT_MONO_PX))
                                    .text_color(tokens.text_primary),
                            ),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            Label::new(touch_kind_label(locale, file.kind))
                                .id(SharedString::from(format!("drawer-touched-kind-{idx}")))
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(badge_color),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("touched-file-editor-{idx}")))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(cb) = &open {
                                        cb(path.clone(), line, window, cx);
                                    }
                                })
                                .child(Icons::external_link(12.0, tokens.text_muted)),
                        ),
                ),
        );
    }

    if !workspace_tree_files.is_empty() {
        let refresh_cb = actions.clone();
        list = list.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .pt(px(if touched_files.is_empty() { 0.0 } else { 10.0 }))
                .px(px(4.0))
                .pb(px(2.0))
                .child(
                    Label::new(SharedString::from(format!(
                        "{} ({})",
                        i18n::t(locale, TextKey::WorkspaceFilesSection),
                        workspace_tree_files.len()
                    )))
                    .id("drawer-workspace-tree-heading")
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted),
                )
                .child(
                    Button::new("drawer-tree-refresh")
                        .icon(Icons::refresh(11.0, tokens.text_muted))
                        .xsmall()
                        .ghost()
                        .tooltip(i18n::t(locale, TextKey::RefreshTip))
                        .on_click(move |_, window, cx| call(&refresh_cb.refresh_tree, window, cx)),
                ),
        );
        let tree_rows = build_folder_tree(workspace_tree_files, collapsed_tree_dirs);
        for (idx, row) in tree_rows.into_iter().take(280).enumerate() {
            let indent = (row.depth * 8).min(30) as f32;
            let hover_bg = tokens.tile_hover;
            let icon_muted = tokens.text_secondary;
            let icon_danger = tokens.status_error;
            if row.is_dir {
                let toggle_cb = actions.toggle_tree_dir.clone();
                let dir_path = row.path.clone();
                let ctx_actions = actions.clone();
                let ctx_path = row.path.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("ws-tree-dir-{idx}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .flex_none()
                        .h(px(crate::theme::CONTROL_COMPACT_PX))
                        .pl(px(8.0 + indent))
                        .pr(px(8.0))
                        .rounded(px(ITEM_RADIUS))
                        .hover(move |s| s.bg(hover_bg))
                        .cursor_pointer()
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &toggle_cb {
                                cb(dir_path.clone(), window, cx);
                            }
                        })
                        .child(if row.collapsed {
                            Icons::chevron_right(11.0, tokens.text_muted)
                        } else {
                            Icons::chevron_down(11.0, tokens.text_muted)
                        })
                        .child(Icons::folder(12.0, tokens.accent))
                        .child(
                            Label::new(SharedString::from(row.label))
                                .id(SharedString::from(format!("ws-tree-dir-lbl-{idx}")))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(TEXT_MONO_PX))
                                .text_color(tokens.text_primary),
                        )
                        .context_menu(move |menu, _, _| {
                            let reveal_cb = ctx_actions.reveal_in_explorer.clone();
                            let open_cb = ctx_actions.open_editor.clone();
                            let term_cb = ctx_actions.open_in_terminal.clone();
                            let delete_cb = ctx_actions.delete_workspace_entry.clone();
                            let p_reveal = ctx_path.clone();
                            let p_open = ctx_path.clone();
                            let p_term = ctx_path.clone();
                            let p_copy = ctx_path.clone();
                            let p_del = ctx_path.clone();
                            menu.item(
                                PopupMenuItem::new(match locale {
                                    Locale::ZhCn => "打开文件夹",
                                    Locale::ZhTw => "開啟資料夾",
                                    _ => "Open folder",
                                })
                                .icon(Icons::folder_open(13., icon_muted))
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &reveal_cb {
                                        cb(p_reveal.clone(), window, cx);
                                    }
                                }),
                            )
                            .item(
                                PopupMenuItem::new(match locale {
                                    Locale::ZhCn => "在终端中打开",
                                    Locale::ZhTw => "在終端機中開啟",
                                    _ => "Open in terminal",
                                })
                                .icon(Icons::terminal(13., icon_muted))
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &term_cb {
                                        cb(p_term.clone(), window, cx);
                                    }
                                }),
                            )
                            .item(
                                PopupMenuItem::new(i18n::t(locale, TextKey::OpenInEditor))
                                    .icon(Icons::external_link(13., icon_muted))
                                    .on_click(move |_, window, cx| {
                                        if let Some(cb) = &open_cb {
                                            cb(p_open.clone(), None, window, cx);
                                        }
                                    }),
                            )
                            .item(
                                PopupMenuItem::new(match locale {
                                    Locale::ZhCn => "复制相对路径",
                                    Locale::ZhTw => "複製相對路徑",
                                    _ => "Copy relative path",
                                })
                                .icon(Icons::copy(13., icon_muted))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(
                                        gpui_kit::gpui::ClipboardItem::new_string(p_copy.clone()),
                                    );
                                }),
                            )
                            .separator()
                            .item(
                                PopupMenuItem::new(match locale {
                                    Locale::ZhCn => "删除文件夹",
                                    Locale::ZhTw => "刪除資料夾",
                                    _ => "Delete folder",
                                })
                                .icon(Icons::trash(13., icon_danger))
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &delete_cb {
                                        cb(p_del.clone(), window, cx);
                                    }
                                }),
                            )
                        }),
                );
                continue;
            }
            let preview_cb = actions.preview_file.clone();
            let open_cb = actions.open_editor.clone();
            let mention_cb = actions.insert_file_mention.clone();
            let ctx_actions = actions.clone();
            let ctx_path = row.path.clone();

            let path_preview = row.path.clone();
            let path_open = row.path.clone();
            let path_mention = row.path.clone();
            let file_label = SharedString::from(row.path);
            list = list.child(
                div()
                    .id(SharedString::from(format!("ws-tree-file-row-{idx}")))
                    .group("ws-file-row")
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_none()
                    .gap(px(2.))
                    .pl(px(indent))
                    .pr(px(4.))
                    .h(px(crate::theme::CONTROL_COMPACT_PX))
                    .rounded(px(ITEM_RADIUS))
                    .hover(move |s| s.bg(hover_bg))
                    .child(
                        Button::new(SharedString::from(format!("ws-tree-file-{idx}")))
                            .small()
                            .ghost()
                            .tab_stop(true)
                            .flex_1()
                            .min_w(px(0.))
                            .h(px(crate::theme::CONTROL_COMPACT_PX))
                            .accessibility_label(file_label.clone())
                            .tooltip(file_label)
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &preview_cb {
                                    cb(path_preview.clone(), window, cx);
                                }
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(5.))
                                    .w_full()
                                    .min_w(px(0.))
                                    .child(Icons::file(12., tokens.text_muted))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .text_size(px(TEXT_SMALL_PX))
                                            .child(row.label),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.))
                            .opacity(0.0)
                            .group_hover("ws-file-row", |s| s.opacity(1.0))
                            .child(
                                Button::new(SharedString::from(format!("ws-tree-mention-{idx}")))
                                    .label("@")
                                    .xsmall()
                                    .ghost()
                                    .tooltip(match locale {
                                        Locale::ZhCn => "引用到输入框 (@)",
                                        Locale::ZhTw => "引用到輸入框 (@)",
                                        _ => "Mention in composer (@)",
                                    })
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        if let Some(cb) = &mention_cb {
                                            cb(path_mention.clone(), window, cx);
                                        }
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("ws-tree-open-{idx}")))
                                    .icon(Icons::external_link(11.0, tokens.text_muted))
                                    .xsmall()
                                    .ghost()
                                    .tooltip(i18n::t(locale, TextKey::OpenInEditor))
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        if let Some(cb) = &open_cb {
                                            cb(path_open.clone(), None, window, cx);
                                        }
                                    }),
                            ),
                    )
                    .context_menu(move |menu, _, _| {
                        let open_cb = ctx_actions.open_editor.clone();
                        let default_app_cb = ctx_actions.open_default_app.clone();
                        let open_with_cb = ctx_actions.open_with_app.clone();
                        let browser_cb = ctx_actions.preview_in_browser.clone();
                        let reveal_cb = ctx_actions.reveal_in_explorer.clone();
                        let term_cb = ctx_actions.open_in_terminal.clone();
                        let mention_cb = ctx_actions.insert_file_mention.clone();
                        let delete_cb = ctx_actions.delete_workspace_entry.clone();
                        let is_web_previewable =
                            crate::views::timeline::is_browser_previewable_artifact(&ctx_path);
                        let p_open = ctx_path.clone();
                        let p_default = ctx_path.clone();
                        let p_with = ctx_path.clone();
                        let p_browser = ctx_path.clone();
                        let p_reveal = ctx_path.clone();
                        let p_term = ctx_path.clone();
                        let p_mention = ctx_path.clone();
                        let p_copy = ctx_path.clone();
                        let p_del = ctx_path.clone();
                        let mut menu = menu;
                        if is_web_previewable {
                            menu = menu.item(
                                PopupMenuItem::new(match locale {
                                    Locale::ZhCn => "在内置浏览器预览",
                                    Locale::ZhTw => "在內建瀏覽器預覽",
                                    _ => "Preview in built-in browser",
                                })
                                .icon(Icons::globe(13., icon_muted))
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &browser_cb {
                                        cb(p_browser.clone(), window, cx);
                                    }
                                }),
                            );
                        }
                        menu.item(
                            PopupMenuItem::new(match locale {
                                Locale::ZhCn => "使用默认应用打开",
                                Locale::ZhTw => "使用預設應用程式開啟",
                                _ => "Open with default app",
                            })
                            .icon(Icons::external_link(13., icon_muted))
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &default_app_cb {
                                    cb(p_default.clone(), window, cx);
                                }
                            }),
                        )
                        .item(
                            PopupMenuItem::new(match locale {
                                Locale::ZhCn => "用其他应用打开…",
                                Locale::ZhTw => "使用其他應用程式開啟…",
                                _ => "Open with another app…",
                            })
                            .icon(Icons::settings(13., icon_muted))
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &open_with_cb {
                                    cb(p_with.clone(), window, cx);
                                }
                            }),
                        )
                        .item(
                            PopupMenuItem::new(i18n::t(locale, TextKey::OpenInEditor))
                                .icon(Icons::code(13., icon_muted))
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &open_cb {
                                        cb(p_open.clone(), None, window, cx);
                                    }
                                }),
                        )
                        .item(
                            PopupMenuItem::new(match locale {
                                Locale::ZhCn => "在资源管理器中显示",
                                Locale::ZhTw => "在檔案管理員中顯示",
                                _ => "Reveal in File Explorer",
                            })
                            .icon(Icons::folder_open(13., icon_muted))
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &reveal_cb {
                                    cb(p_reveal.clone(), window, cx);
                                }
                            }),
                        )
                        .item(
                            PopupMenuItem::new(match locale {
                                Locale::ZhCn => "在此处打开终端",
                                Locale::ZhTw => "在此處開啟終端機",
                                _ => "Open containing folder in terminal",
                            })
                            .icon(Icons::terminal(13., icon_muted))
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &term_cb {
                                    cb(p_term.clone(), window, cx);
                                }
                            }),
                        )
                        .item(
                            PopupMenuItem::new(match locale {
                                Locale::ZhCn => "引用到输入框 (@)",
                                Locale::ZhTw => "引用到輸入框 (@)",
                                _ => "Mention in composer (@)",
                            })
                            .icon(Icons::file(13., icon_muted))
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &mention_cb {
                                    cb(p_mention.clone(), window, cx);
                                }
                            }),
                        )
                        .item(
                            PopupMenuItem::new(match locale {
                                Locale::ZhCn => "复制相对路径",
                                Locale::ZhTw => "複製相對路徑",
                                _ => "Copy relative path",
                            })
                            .icon(Icons::copy(13., icon_muted))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(gpui_kit::gpui::ClipboardItem::new_string(
                                    p_copy.clone(),
                                ));
                            }),
                        )
                        .separator()
                        .item(
                            PopupMenuItem::new(match locale {
                                Locale::ZhCn => "删除文件",
                                Locale::ZhTw => "刪除檔案",
                                _ => "Delete file",
                            })
                            .icon(Icons::trash(13., icon_danger))
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &delete_cb {
                                    cb(p_del.clone(), window, cx);
                                }
                            }),
                        )
                    }),
            );
        }
    }

    list.into_any_element()
}

fn preview_tabs_strip(
    locale: Locale,
    tabs: &[String],
    active: &str,
    scroll: &gpui_kit::ScrollHandle,
    actions: &Rc<WorktreePanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    div()
        .id("read-only-file-tabs")
        .flex()
        .flex_none()
        .w_full()
        .min_w(px(0.))
        .h(px(30.))
        .items_center()
        .gap(px(2.))
        .bg(tokens.surface_deep)
        .overflow_x_scroll()
        .track_scroll(scroll)
        .children(tabs.iter().map(|tab| {
            let select = actions.select_preview_tab.clone();
            let close = actions.close_preview_tab.clone();
            let selected = active == tab;
            let select_path = tab.clone();
            let close_path = tab.clone();
            let display = tab.rsplit(['/', '\\']).next().unwrap_or(tab);
            let close_label = SharedString::from(format!(
                "{}: {tab}",
                i18n::t(locale, TextKey::DrawerCloseTab)
            ));
            let tab_label = SharedString::from(tab.clone());
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(2.))
                .pr(px(3.))
                .h(px(26.))
                .rounded(px(5.))
                .bg(if selected {
                    tokens.accent_tint
                } else {
                    tokens.surface_deep
                })
                .child(
                    Button::new(SharedString::from(format!("select-preview-tab-{tab}")))
                        .ghost()
                        .small()
                        .tab_stop(true)
                        .selected(selected)
                        .toggled(selected)
                        .max_w(px(120.))
                        .accessibility_label(tab_label.clone())
                        .tooltip(tab_label)
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &select {
                                cb(select_path.clone(), window, cx);
                            }
                        })
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .overflow_hidden()
                                .text_size(px(TEXT_SMALL_PX))
                                .child(display.to_owned()),
                        ),
                )
                .child(
                    Button::new(SharedString::from(format!("close-preview-tab-{tab}")))
                        .ghost()
                        .xsmall()
                        .tab_stop(true)
                        .icon(Icons::close(10., tokens.text_muted))
                        .accessibility_label(close_label.clone())
                        .tooltip(close_label)
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &close {
                                cb(close_path.clone(), window, cx);
                            }
                        })
                        .keyboard_focus_ring(),
                )
        }))
}

/// The narrow companion tree is a read-only selector; existing CRUD lives in the full tree.
fn preview_file_tree(
    locale: Locale,
    touched_files: &[TouchedFile],
    workspace_tree_files: &[String],
    collapsed: &HashSet<String>,
    active: &str,
    actions: &Rc<WorktreePanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let fallback;
    let files = if workspace_tree_files.is_empty() {
        fallback = touched_files
            .iter()
            .map(|file| file.path.clone())
            .collect::<Vec<_>>();
        &fallback
    } else {
        workspace_tree_files
    };
    let title = i18n::t(locale, TextKey::WorkspaceFilesSection);
    div()
        .flex()
        .flex_col()
        .size_full()
        .min_w(px(0.))
        .min_h(px(0.))
        .rounded(px(ITEM_RADIUS))
        .border_1()
        .border_color(tokens.border_subtle)
        .child(
            div()
                .flex_none()
                .px(px(6.))
                .py(px(4.))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_muted)
                .child(title),
        )
        .child(
            div()
                .id("preview-companion-tree")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_y_scroll()
                .children(
                    build_folder_tree(files, collapsed)
                        .into_iter()
                        .take(280)
                        .map(|row| {
                            let is_dir = row.is_dir;
                            let cb = if is_dir {
                                actions.toggle_tree_dir.clone()
                            } else {
                                actions.preview_file.clone()
                            };
                            let selected = !is_dir && row.path == active;
                            let path = row.path;
                            let target = path.clone();
                            let ctx_path = path.clone();
                            let ctx_actions = actions.clone();
                            let icon_muted = tokens.text_secondary;
                            let icon_danger = tokens.status_error;
                            div()
                                .id(SharedString::from(format!("preview-tree-wrap-{path}")))
                                .w_full()
                                .child(
                                    Button::new(SharedString::from(format!("preview-tree-{path}")))
                                        .ghost()
                                        .small()
                                        .tab_stop(true)
                                        .w_full()
                                        .selected(selected)
                                        .toggled(selected)
                                        .accessibility_label(SharedString::from(path))
                                        .on_click(move |_, window, cx| {
                                            if let Some(cb) = &cb {
                                                cb(target.clone(), window, cx);
                                            }
                                        })
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(4.))
                                                .min_w(px(0.))
                                                .w_full()
                                                .pl(px((row.depth * 8).min(30) as f32))
                                                .child(if is_dir {
                                                    Icons::folder(11., tokens.text_muted)
                                                } else {
                                                    Icons::file(11., tokens.text_muted)
                                                })
                                                .child(
                                                    div()
                                                        .whitespace_nowrap()
                                                        .text_ellipsis()
                                                        .overflow_hidden()
                                                        .text_size(px(TEXT_SMALL_PX))
                                                        .child(row.label),
                                                ),
                                        ),
                                )
                                .context_menu(move |menu, _, _| {
                                    let open_cb = ctx_actions.open_editor.clone();
                                    let default_app_cb = ctx_actions.open_default_app.clone();
                                    let open_with_cb = ctx_actions.open_with_app.clone();
                                    let browser_cb = ctx_actions.preview_in_browser.clone();
                                    let reveal_cb = ctx_actions.reveal_in_explorer.clone();
                                    let term_cb = ctx_actions.open_in_terminal.clone();
                                    let mention_cb = ctx_actions.insert_file_mention.clone();
                                    let delete_cb = ctx_actions.delete_workspace_entry.clone();
                                    let is_web_previewable = !is_dir
                                        && crate::views::timeline::is_browser_previewable_artifact(
                                            &ctx_path,
                                        );
                                    let p_open = ctx_path.clone();
                                    let p_default = ctx_path.clone();
                                    let p_with = ctx_path.clone();
                                    let p_browser = ctx_path.clone();
                                    let p_reveal = ctx_path.clone();
                                    let p_term = ctx_path.clone();
                                    let p_mention = ctx_path.clone();
                                    let p_copy = ctx_path.clone();
                                    let p_del = ctx_path.clone();
                                    let mut menu = menu;
                                    if is_web_previewable {
                                        menu = menu.item(
                                            PopupMenuItem::new(match locale {
                                                Locale::ZhCn => "在内置浏览器预览",
                                                Locale::ZhTw => "在內建瀏覽器預覽",
                                                _ => "Preview in built-in browser",
                                            })
                                            .icon(Icons::globe(13., icon_muted))
                                            .on_click(move |_, window, cx| {
                                                if let Some(cb) = &browser_cb {
                                                    cb(p_browser.clone(), window, cx);
                                                }
                                            }),
                                        );
                                    }
                                    if !is_dir {
                                        menu = menu
                                            .item(
                                                PopupMenuItem::new(match locale {
                                                    Locale::ZhCn => "使用默认应用打开",
                                                    Locale::ZhTw => "使用預設應用程式開啟",
                                                    _ => "Open with default app",
                                                })
                                                .icon(Icons::external_link(13., icon_muted))
                                                .on_click(move |_, window, cx| {
                                                    if let Some(cb) = &default_app_cb {
                                                        cb(p_default.clone(), window, cx);
                                                    }
                                                }),
                                            )
                                            .item(
                                                PopupMenuItem::new(match locale {
                                                    Locale::ZhCn => "用其他应用打开…",
                                                    Locale::ZhTw => "使用其他應用程式開啟…",
                                                    _ => "Open with another app…",
                                                })
                                                .icon(Icons::settings(13., icon_muted))
                                                .on_click(move |_, window, cx| {
                                                    if let Some(cb) = &open_with_cb {
                                                        cb(p_with.clone(), window, cx);
                                                    }
                                                }),
                                            );
                                    }
                                    menu = menu
                                        .item(
                                            PopupMenuItem::new(i18n::t(
                                                locale,
                                                TextKey::OpenInEditor,
                                            ))
                                            .icon(Icons::code(13., icon_muted))
                                            .on_click(move |_, window, cx| {
                                                if let Some(cb) = &open_cb {
                                                    cb(p_open.clone(), None, window, cx);
                                                }
                                            }),
                                        )
                                        .item(
                                            PopupMenuItem::new(match locale {
                                                Locale::ZhCn => "在资源管理器中显示",
                                                Locale::ZhTw => "在檔案管理員中顯示",
                                                _ => "Reveal in File Explorer",
                                            })
                                            .icon(Icons::folder_open(13., icon_muted))
                                            .on_click(move |_, window, cx| {
                                                if let Some(cb) = &reveal_cb {
                                                    cb(p_reveal.clone(), window, cx);
                                                }
                                            }),
                                        )
                                        .item(
                                            PopupMenuItem::new(match locale {
                                                Locale::ZhCn => "在终端中打开",
                                                Locale::ZhTw => "在終端機中開啟",
                                                _ => "Open in terminal",
                                            })
                                            .icon(Icons::terminal(13., icon_muted))
                                            .on_click(move |_, window, cx| {
                                                if let Some(cb) = &term_cb {
                                                    cb(p_term.clone(), window, cx);
                                                }
                                            }),
                                        );
                                    if !is_dir {
                                        menu = menu.item(
                                            PopupMenuItem::new(match locale {
                                                Locale::ZhCn => "引用到输入框 (@)",
                                                Locale::ZhTw => "引用到輸入框 (@)",
                                                _ => "Mention in composer (@)",
                                            })
                                            .icon(Icons::file(13., icon_muted))
                                            .on_click(move |_, window, cx| {
                                                if let Some(cb) = &mention_cb {
                                                    cb(p_mention.clone(), window, cx);
                                                }
                                            }),
                                        );
                                    }
                                    menu.item(
                                        PopupMenuItem::new(match locale {
                                            Locale::ZhCn => "复制相对路径",
                                            Locale::ZhTw => "複製相對路徑",
                                            _ => "Copy relative path",
                                        })
                                        .icon(Icons::copy(13., icon_muted))
                                        .on_click(
                                            move |_, _, cx| {
                                                cx.write_to_clipboard(
                                                    gpui_kit::gpui::ClipboardItem::new_string(
                                                        p_copy.clone(),
                                                    ),
                                                );
                                            },
                                        ),
                                    )
                                    .separator()
                                    .item(
                                        PopupMenuItem::new(match locale {
                                            Locale::ZhCn => "删除",
                                            Locale::ZhTw => "刪除",
                                            _ => "Delete",
                                        })
                                        .icon(Icons::trash(13., icon_danger))
                                        .on_click(
                                            move |_, window, cx| {
                                                if let Some(cb) = &delete_cb {
                                                    cb(p_del.clone(), window, cx);
                                                }
                                            },
                                        ),
                                    )
                                })
                        }),
                ),
        )
}

/// Caches parsed unified diffs on the UI thread so high-Hz repaints never re-parse diff text.
fn cached_parsed_diff(diff_text: &str) -> std::sync::Arc<Vec<crate::state::DiffLine>> {
    use std::cell::RefCell;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    type DiffCacheEntry = (u64, usize, std::sync::Arc<Vec<crate::state::DiffLine>>);
    const MAX_ENTRIES: usize = 8;

    thread_local! {
        static CACHE: RefCell<Vec<DiffCacheEntry>> = const { RefCell::new(Vec::new()) };
    }

    let mut hasher = DefaultHasher::new();
    let bytes = diff_text.as_bytes();
    bytes.len().hash(&mut hasher);
    if bytes.len() <= 512 {
        bytes.hash(&mut hasher);
    } else {
        bytes[..256].hash(&mut hasher);
        bytes[bytes.len() - 256..].hash(&mut hasher);
    }
    let key_hash = hasher.finish();
    let key_len = bytes.len();

    CACHE.with(|cache| {
        let mut entries = cache.borrow_mut();
        if let Some(pos) = entries
            .iter()
            .position(|(h, l, _)| *h == key_hash && *l == key_len)
        {
            return std::sync::Arc::clone(&entries[pos].2);
        }
        let parsed = std::sync::Arc::new(crate::state::parse_unified_diff(diff_text));
        if entries.len() >= MAX_ENTRIES {
            entries.remove(0);
        }
        entries.push((key_hash, key_len, std::sync::Arc::clone(&parsed)));
        parsed
    })
}

/// Maps a workspace file path to the `syntect` language token understood by `gpui-kit`.
pub(crate) fn syntax_language_for_path(path: &str) -> &'static str {
    let file_name = path.rsplit(['/', '\\']).next().unwrap_or(path).trim();
    let lower_name = file_name.to_ascii_lowercase();
    match lower_name.as_str() {
        "dockerfile" => return "dockerfile",
        "makefile" | "gnumakefile" => return "make",
        "cmakelists.txt" => return "cmake",
        "cargo.lock" | "cargo.toml" => return "toml",
        ".gitignore" | ".gitattributes" | ".env" | ".env.local" => return "bash",
        _ => {}
    }
    let ext = lower_name
        .rsplit_once('.')
        .map(|(_, ext)| ext)
        .unwrap_or("");
    match ext {
        "rs" => "rust",
        "html" | "htm" => "html",
        "svg" | "xml" | "xhtml" | "plist" | "csproj" | "xaml" => "xml",
        "css" => "css",
        "scss" => "scss",
        "less" => "less",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "jsx",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "json" | "jsonc" | "jsonl" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "md" | "markdown" | "mdx" => "markdown",
        "py" | "pyi" | "pyw" => "python",
        "go" => "go",
        "java" => "java",
        "kt" | "kts" => "kotlin",
        "c" | "h" => "c",
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => "cpp",
        "cs" => "csharp",
        "rb" => "ruby",
        "php" => "php",
        "swift" => "swift",
        "sh" | "bash" | "zsh" | "fish" => "bash",
        "ps1" | "psm1" | "psd1" => "powershell",
        "bat" | "cmd" => "batch",
        "sql" => "sql",
        "lua" => "lua",
        "graphql" | "gql" => "graphql",
        "proto" => "protobuf",
        "diff" | "patch" => "diff",
        "ini" | "cfg" | "conf" => "ini",
        "vue" => "html",
        "svelte" => "html",
        "astro" => "html",
        "zig" => "zig",
        "scala" => "scala",
        "ex" | "exs" => "elixir",
        "r" => "r",
        "dart" => "dart",
        "tex" => "latex",
        _ => "text",
    }
}

/// Clamps preview source text to [`PREVIEW_MAX_CHARS`] for fast syntax highlighting.
pub(crate) fn clamp_preview_source(content: &str) -> String {
    clamp_preview_text(content, PREVIEW_MAX_CHARS)
}

/// First `max_chars` characters, so a large preview never builds a giant text run.
fn clamp_preview_text(content: &str, max_chars: usize) -> String {
    if content.len() <= max_chars || content.chars().count() <= max_chars {
        return content.to_string();
    }
    let mut clamped: String = content.chars().take(max_chars).collect();
    clamped.push('…');
    clamped
}

fn format_kib(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    }
}

#[allow(clippy::too_many_arguments)]
fn render_preview_pane(
    locale: Locale,
    path: String,
    preview: Option<&PreviewState>,
    highlight_line: Option<usize>,
    markdown_rendered: bool,
    show_single_close: bool,
    preview_editor: Entity<gpui_kit::component::input::EditorState>,
    gpui_theme: &gpui_kit::component::Theme,
    actions: &Rc<WorktreePanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let close = actions.close_preview.clone();
    let toggle_md = actions.toggle_preview_markdown.clone();
    let syntax_lang = syntax_language_for_path(&path);
    let is_web_previewable =
        cfg!(windows) && crate::views::timeline::is_browser_previewable_artifact(&path);
    let is_markdown = crate::state::is_markdown_path(&path)
        && matches!(
            preview,
            Some(PreviewState::Ready(WorkspacePreview::Text { .. }))
        );
    let md_toggle = is_markdown.then(|| {
        let icon = if markdown_rendered {
            Icons::code(12.0, tokens.text_secondary)
        } else {
            Icons::eye(12.0, tokens.accent)
        };
        let label = if markdown_rendered {
            i18n::t(locale, TextKey::PreviewSource)
        } else {
            i18n::t(locale, TextKey::PreviewRendered)
        };
        Button::new("drawer-preview-md-toggle")
            .xsmall()
            .ghost()
            .icon(icon)
            .label(label)
            .on_click(move |_, window, cx| call(&toggle_md, window, cx))
    });
    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .px(px(10.0))
        .py(px(6.0))
        .bg(tokens.surface)
        .border_b_1()
        .border_color(tokens.border_subtle)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .flex_1()
                .min_w(px(0.0))
                .child(Icons::file(13.0, tokens.text_secondary))
                .child(
                    div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                        Label::new(SharedString::from(path.clone()))
                            .id("drawer-preview-path")
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(TEXT_MONO_PX))
                            .text_color(tokens.text_primary),
                    ),
                )
                .children((syntax_lang != "text").then(|| {
                    div()
                        .flex_none()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(tokens.tile)
                        .border_1()
                        .border_color(tokens.border_subtle)
                        .text_size(px(10.0))
                        .text_color(tokens.text_muted)
                        .child(SharedString::from(syntax_lang.to_ascii_uppercase()))
                })),
        )
        .child({
            let open_cb = actions.open_editor.clone();
            let reveal_cb = actions.reveal_in_explorer.clone();
            let browser_cb = actions.preview_in_browser.clone();
            let p_open = path.clone();
            let p_reveal = path.clone();
            let p_browser = path.clone();
            let p_copy = path.clone();
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .children(is_web_previewable.then(|| {
                    Button::new("drawer-preview-browser")
                        .icon(Icons::globe(12.0, tokens.accent))
                        .xsmall()
                        .ghost()
                        .tooltip(match locale {
                            Locale::ZhCn => "在内置浏览器预览",
                            Locale::ZhTw => "在內建瀏覽器預覽",
                            _ => "Preview in built-in browser",
                        })
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &browser_cb {
                                cb(p_browser.clone(), window, cx);
                            }
                        })
                }))
                .children(md_toggle)
                .child(
                    Button::new("drawer-preview-copy-path")
                        .icon(Icons::copy(12.0, tokens.text_secondary))
                        .xsmall()
                        .ghost()
                        .tooltip(match locale {
                            Locale::ZhCn => "复制路径",
                            Locale::ZhTw => "複製路徑",
                            _ => "Copy path",
                        })
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(gpui_kit::gpui::ClipboardItem::new_string(
                                p_copy.clone(),
                            ));
                        }),
                )
                .child(
                    Button::new("drawer-preview-reveal")
                        .icon(Icons::folder_open(12.0, tokens.text_secondary))
                        .xsmall()
                        .ghost()
                        .tooltip(match locale {
                            Locale::ZhCn => "在文件夹中显示",
                            Locale::ZhTw => "在資料夾中顯示",
                            _ => "Reveal in folder",
                        })
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &reveal_cb {
                                cb(p_reveal.clone(), window, cx);
                            }
                        }),
                )
                .child(
                    Button::new("drawer-preview-open-editor")
                        .icon(Icons::external_link(12.0, tokens.text_secondary))
                        .xsmall()
                        .ghost()
                        .tooltip(i18n::t(locale, TextKey::OpenInEditor))
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &open_cb {
                                cb(p_open.clone(), highlight_line.map(|l| l as u32), window, cx);
                            }
                        }),
                )
                .children(show_single_close.then(|| {
                    Button::new("drawer-preview-close")
                        .icon(Icons::close(13.0, tokens.text_secondary))
                        .small()
                        .ghost()
                        .tooltip(i18n::t(locale, TextKey::PreviewClose))
                        .on_click(move |_, window, cx| call(&close, window, cx))
                }))
        });

    let body: AnyElement = match preview {
        None => div()
            .p(px(12.0))
            .child(
                Label::new(i18n::t(locale, TextKey::PreviewLoading))
                    .text_size(px(TEXT_SMALL_PX))
                    .text_color(tokens.text_muted),
            )
            .into_any_element(),
        Some(PreviewState::Loading) => div()
            .p(px(12.0))
            .child(pending_row(
                "file-preview-pending",
                i18n::t(locale, TextKey::PreviewLoading),
                tokens,
            ))
            .into_any_element(),
        Some(PreviewState::Failed(message)) => div()
            .p(px(12.0))
            .child(
                Label::new(SharedString::from(message.clone()))
                    .text_size(px(TEXT_SMALL_PX))
                    .text_color(tokens.status_error),
            )
            .into_any_element(),
        Some(PreviewState::Ready(WorkspacePreview::Text {
            content, truncated, ..
        })) => {
            let mut column = div().flex().flex_col().gap(px(6.0)).size_full();
            if *truncated {
                column = column.child(
                    Label::new(i18n::t(locale, TextKey::PreviewTruncated))
                        .id("drawer-preview-truncated")
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted),
                );
            }
            if is_markdown && markdown_rendered && highlight_line.is_none() {
                let clamped = clamp_preview_text(content, PREVIEW_MAX_CHARS);
                let md_body = div()
                    .id("drawer-preview-md-body")
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .px(px(4.0))
                    .py(px(6.0))
                    .overflow_y_scroll()
                    .text_color(tokens.text_primary)
                    .child(
                        TextView::markdown(
                            ElementId::Name(format!("drawer-md-{}", path).into()),
                            clamped,
                        )
                        .style(crate::theme::text_view_style(tokens, gpui_theme))
                        .selectable(true),
                    );
                column.child(md_body).into_any_element()
            } else {
                let code_view = div()
                    .id("drawer-preview-syntax-body")
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .child(
                        gpui_kit::component::input::Editor::new(&preview_editor)
                            .readonly(true)
                            .appearance(false)
                            .bordered(false)
                            .h(gpui_kit::relative(1.0))
                            .text_size(px(TEXT_MONO_PX))
                            .gutter_style(
                                gpui_kit::component::input::GutterStyle::default()
                                    .with_line_number_color(tokens.text_muted)
                                    .with_active_line_number_color(tokens.accent)
                                    .with_line_number_font_size(px(TEXT_MICRO_PX)),
                            ),
                    );
                column.child(code_view).into_any_element()
            }
        }
        Some(PreviewState::Ready(WorkspacePreview::Image { mime, bytes, .. })) => {
            let decoded = crate::views::gpui_image_from_mime_bytes_cached(mime, bytes);
            div()
                .id("drawer-preview-image-scroll")
                .flex()
                .flex_col()
                .gap(px(8.0))
                .p(px(10.0))
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .child(
                    Label::new(SharedString::from(format!(
                        "{mime} · {}",
                        format_kib(bytes.len())
                    )))
                    .id("drawer-preview-image")
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted),
                )
                .child(match decoded {
                    Some(img) => div()
                        .p(px(6.0))
                        .rounded(px(CARD_RADIUS))
                        .bg(tokens.surface_deep)
                        .border_1()
                        .border_color(tokens.border_subtle)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            gpui_kit::img(img)
                                .max_w_full()
                                .max_h(px(360.0))
                                .rounded(px(ITEM_RADIUS)),
                        )
                        .into_any_element(),
                    None => Label::new(i18n::t(locale, TextKey::PreviewImageHint))
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted)
                        .into_any_element(),
                })
                .into_any_element()
        }
        Some(PreviewState::Ready(WorkspacePreview::Binary { bytes, .. })) => div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(12.0))
            .child(
                Label::new(SharedString::from(format!(
                    "{} · {}",
                    i18n::t(locale, TextKey::PreviewBinary),
                    format_kib(*bytes)
                )))
                .id("drawer-preview-binary")
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_primary),
            )
            .into_any_element(),
    };

    div()
        .flex()
        .flex_col()
        .size_full()
        .rounded(px(10.0))
        .bg(tokens.surface_deep)
        .border_1()
        .border_color(tokens.border_subtle)
        .overflow_hidden()
        .child(header)
        .child(
            div()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .p(px(4.0))
                .child(body),
        )
        .with_animation(
            SharedString::from(format!("preview-pane-in-{path}")),
            crate::motion::pop_in(),
            |el, p| el.opacity(crate::motion::settle_opacity(p)),
        )
}

fn render_legacy_workers(
    workers: &[SessionMeta],
    inspected: Option<&(SessionMeta, TimelineItems)>,
    actions: &Rc<WorktreePanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let mut root = div()
        .id("drawer-legacy-workers")
        .flex()
        .flex_col()
        .gap(px(8.0))
        .w_full()
        .flex_none();

    // Legacy child transcripts predate typed run telemetry; never infer a live status.
    for (idx, worker) in workers.iter().enumerate() {
        let is_selected = inspected.is_some_and(|(m, _)| m.id == worker.id);
        let inspect_cb = actions.inspect_worker.clone();
        let worker_id = worker.id.clone();
        let hover_bg = tokens.tile_hover;
        root = root.child(
            div()
                .id(SharedString::from(format!("drawer-worker-{idx}")))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .px(px(8.0))
                .py(px(6.0))
                .rounded(px(ITEM_RADIUS))
                .bg(if is_selected {
                    tokens.active
                } else {
                    tokens.surface
                })
                .border_1()
                .border_color(tokens.border_subtle)
                .hover(move |s| s.bg(hover_bg))
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    if let Some(cb) = &inspect_cb {
                        cb(worker_id.clone(), window, cx);
                    }
                })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .flex_1()
                        .min_w(px(0.0))
                        .child(Icons::bot(13.0, tokens.accent))
                        .child(
                            Label::new(SharedString::from(worker.title.clone()))
                                .id(SharedString::from(format!("drawer-worker-title-{idx}")))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(tokens.text_primary),
                        ),
                )
                .child(
                    Label::new(SharedString::from(format!(
                        "{} tok",
                        worker.prompt_tokens + worker.completion_tokens
                    )))
                    .id(SharedString::from(format!("drawer-worker-tok-{idx}")))
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted),
                ),
        );
    }

    if let Some((meta, items)) = inspected {
        let mut transcript = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .p(px(10.0))
            .rounded(px(CARD_RADIUS))
            .bg(tokens.surface_deep)
            .border_1()
            .border_color(tokens.border_subtle)
            .child(
                Label::new(SharedString::from(format!(
                    "{} · {}",
                    meta.title, meta.model
                )))
                .id("drawer-worker-inspected-hdr")
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.accent),
            );
        for (i, item) in items.iter().take(40).enumerate() {
            let line = match item {
                TimelineItem::UserMessage { text, .. } => {
                    format!("Task: {}", clamp_preview_text(text, 220))
                }
                TimelineItem::AssistantMessage { text, .. } if !text.trim().is_empty() => {
                    format!("Reply: {}", clamp_preview_text(text, 300))
                }
                TimelineItem::ToolCallCard {
                    tool_name,
                    summary,
                    status,
                    ..
                } => format!("[{}] {} {}", status.label(), tool_name, summary),
                _ => continue,
            };
            transcript = transcript.child(
                Label::new(SharedString::from(line))
                    .id(SharedString::from(format!("drawer-worker-row-{i}")))
                    .text_size(px(TEXT_MONO_PX))
                    .text_color(tokens.text_secondary),
            );
        }
        root = root.child(transcript);
    }
    root
}

fn render_worktree_tab(
    locale: Locale,
    view: WorktreePanelView,
    commit_message: Entity<InputState>,
    actions: &Rc<WorktreePanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let message = feedback_text(locale, &view.feedback, view.confirm_pending);
    let message_color = feedback_color(&view.feedback, view.confirm_pending, tokens);

    let mut files = div().flex().flex_col().gap(px(4.0)).w_full();
    if let Some(diff) = &view.diff {
        if diff.files.is_empty() {
            files = files.child(
                Label::new(i18n::t(locale, TextKey::NoFileChangesAhead))
                    .text_size(px(TEXT_SMALL_PX))
                    .text_color(tokens.text_muted),
            );
        } else {
            for (idx, file) in diff.files.iter().enumerate() {
                let path = file.path.clone();
                let open = actions.open_editor.clone();
                let hover_bg = tokens.hover;
                files = files.child(
                    div()
                        .id(SharedString::from(format!("wt-file-{idx}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px(px(6.0))
                        .py(px(4.0))
                        .rounded(px(ITEM_RADIUS))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &open {
                                cb(path.clone(), None, window, cx);
                            }
                        })
                        .child(
                            div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                                Label::new(SharedString::from(format!(
                                    "{} {}",
                                    file.status, file.path
                                )))
                                .id(SharedString::from(format!("wt-file-path-{idx}")))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(TEXT_MONO_PX))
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
                                        .id(SharedString::from(format!("wt-file-add-{idx}")))
                                        .text_size(px(TEXT_SMALL_PX))
                                        .text_color(tokens.diff_add_fg),
                                )
                                .child(
                                    Label::new(SharedString::from(format!("−{}", file.deletions)))
                                        .id(SharedString::from(format!("wt-file-del-{idx}")))
                                        .text_size(px(TEXT_SMALL_PX))
                                        .text_color(tokens.diff_del_fg),
                                ),
                        ),
                );
            }
        }
    } else if view.diff_error.is_none() {
        files = files.child(pending_row(
            "worktree-diff-pending",
            i18n::t(locale, TextKey::LoadingDiff),
            tokens,
        ));
    }

    let strategy_button_label = strategy_label(locale, &view.strategy);
    let other_strategy = match view.strategy {
        MergeStrategy::Squash => MergeStrategy::MergeCommit,
        MergeStrategy::MergeCommit => MergeStrategy::Squash,
    };
    let merge_label = if view.confirm_pending {
        format!(
            "{} → {}",
            i18n::t(locale, TextKey::ConfirmMergePrefix),
            view.base_branch
        )
    } else {
        format!(
            "{} ({})",
            i18n::t(locale, TextKey::MergeToBasePrefix),
            view.base_branch
        )
    };
    let (summary, summary_color) = match (&view.diff, &view.diff_error) {
        (Some(diff), _) => (diff_summary(locale, diff), tokens.text_secondary),
        (None, Some(error)) => (i18n::fmt_diff_failed(locale, error), tokens.status_error),
        (None, None) => (
            i18n::t(locale, TextKey::DiffPending).to_string(),
            tokens.text_secondary,
        ),
    };

    div()
        .id("worktree-tab-scroll")
        .flex()
        .flex_col()
        .gap(px(10.0))
        .size_full()
        .overflow_y_scroll()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(Icons::branch(13.0, tokens.accent))
                .child(
                    Label::new(SharedString::from(format!(
                        "{} → {}",
                        view.branch, view.base_branch
                    )))
                    .text_size(px(TEXT_UI_PX))
                    .text_color(tokens.text_primary),
                ),
        )
        .child(
            Label::new(SharedString::from(summary))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(summary_color),
        )
        .child(
            div()
                .id("worktree-files-scroll")
                .flex()
                .flex_col()
                .gap(px(4.0))
                .p(px(8.0))
                .rounded(px(CARD_RADIUS))
                .bg(tokens.surface)
                .border_1()
                .border_color(tokens.border)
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
                        .label(i18n::t(locale, TextKey::Refresh))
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
                        .tooltip(i18n::t(locale, TextKey::SwitchMergeStrategy))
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
                    Label::new(i18n::t(locale, TextKey::AutoCommitDirtyWorktree))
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
                    Label::new(i18n::t(locale, TextKey::CleanUpAfterMerge))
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
                    Label::new(i18n::t(locale, TextKey::CommitMessage))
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
                        .label(i18n::t(locale, TextKey::Cancel))
                        .small()
                        .ghost()
                        .on_click(move |_, window, cx| call(&actions.cancel_merge, window, cx))
                }))
                .child({
                    let actions = actions.clone();
                    Button::new("worktree-copy-git")
                        .label(i18n::t(locale, TextKey::CopyGitCommand))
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
                .with_animation(
                    if view.confirm_pending {
                        "merge-confirm-in"
                    } else {
                        "merge-feedback-in"
                    },
                    crate::motion::enter(crate::motion::FAST_MS),
                    |el, p| el.opacity(crate::motion::settle_opacity(p)),
                )
        }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn dock_keyboard_navigation_follows_visible_tab_order() {
        assert_eq!(next_dock_tab("left", 0, 3), Some(2));
        assert_eq!(next_dock_tab("right", 2, 3), Some(0));
        assert_eq!(next_dock_tab("home", 2, 3), Some(0));
        assert_eq!(next_dock_tab("end", 0, 3), Some(2));
        assert_eq!(next_dock_tab("delete", 0, 3), None);
        assert_eq!(next_dock_tab("right", 0, 0), None);
    }

    #[cfg(feature = "ui-test-support")]
    #[gpui_kit::test]
    fn dock_strip_mounts_only_open_tabs_and_separates_close_add_and_collapse(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{AppContext as _, Context, Render};
        type Events = Rc<std::cell::RefCell<Vec<(&'static str, WorkDrawerTab)>>>;
        struct Harness {
            events: Events,
            focus: gpui_kit::FocusHandle,
            scroll: gpui_kit::ScrollHandle,
        }
        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let select = self.events.clone();
                let close = self.events.clone();
                let hide = self.events.clone();
                div().w(px(360.)).child(WorkspaceStrip {
                    locale: Locale::En,
                    active: WorkDrawerTab::Files,
                    tabs: vec![WorkDrawerTab::Files, WorkDrawerTab::Review],
                    scroll: self.scroll.clone(),
                    close_focus: self.focus.clone(),
                    actions: Rc::new(WorktreePanelActions {
                        select_tab: Some(Rc::new(move |t, _, _| {
                            select.borrow_mut().push(("select", t))
                        })),
                        close_tab: Some(Rc::new(move |t, _, _| {
                            close.borrow_mut().push(("close", t))
                        })),
                        close: Some(Rc::new(move |_, _| {
                            hide.borrow_mut().push(("hide", WorkDrawerTab::Home))
                        })),
                        ..Default::default()
                    }),
                    tokens: ThemeTokens::for_mode(UiThemeMode::PureWhite),
                })
            }
        }
        cx.update(gpui_kit::init);
        let events: Events = Default::default();
        let out = events.clone();
        let (_, v) = cx.add_window_view(|w, cx| {
            let h = cx.new(|cx| Harness {
                events: out,
                focus: cx.focus_handle(),
                scroll: gpui_kit::ScrollHandle::new(),
            });
            gpui_kit::base::Root::new(h, w, cx)
        });
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert!(v.debug_bounds("dock-hit-Browser").is_none());
        for key in [
            "dock-hit-Review",
            "dock-close-Review",
            "dock-add",
            "dock-hide",
        ] {
            let hit = v
                .debug_bounds(key)
                .unwrap_or_else(|| panic!("missing {key}"))
                .center();
            v.simulate_click(hit, Default::default());
        }
        assert_eq!(
            &*events.borrow(),
            &[
                ("select", WorkDrawerTab::Review),
                ("close", WorkDrawerTab::Review),
                ("select", WorkDrawerTab::Home),
                ("hide", WorkDrawerTab::Home)
            ]
        );
    }

    #[test]
    fn files_split_leaves_readable_document_space_at_reference_and_min_width() {
        for width in [280., 300., 351., 359.] {
            let tree = super::files_tree_width(width).unwrap();
            assert!(tree >= 102.);
            assert!(width - super::FILES_PADDING * 2. - tree - 6. >= 150.);
        }
        assert!(super::files_tree_width(279.).is_none());
        assert_eq!(super::files_tree_width(640.), Some(160.));
    }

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
        assert_eq!(
            diff_summary(Locale::En, &diff()),
            "2 file(s) · +41 −7".to_string()
        );
        assert_eq!(
            diff_summary(Locale::ZhCn, &diff()),
            "2 个文件 · +41 −7".to_string()
        );
    }

    #[test]
    fn strategies_are_labelled_distinctly() {
        assert_ne!(
            strategy_label(Locale::En, &MergeStrategy::Squash),
            strategy_label(Locale::En, &MergeStrategy::MergeCommit)
        );
        assert_eq!(
            strategy_label(Locale::ZhCn, &MergeStrategy::Squash),
            "压缩为单次提交 (Squash)"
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
        assert!(feedback_text(Locale::En, &None, false).is_empty());
        assert!(feedback_text(Locale::En, &None, true).contains("Confirm"));

        let merged = WorktreeMergeFeedback::Merged(WorktreeMergeResult {
            base_branch: "main".to_string(),
            source_branch: "quench/abc".to_string(),
            strategy: MergeStrategy::Squash,
            merge_commit: "0123456789abcdef0123".to_string(),
            changed_files: 3,
            cleaned_up: true,
        });
        let text = feedback_text(Locale::En, &Some(merged.clone()), false);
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
        assert!(feedback_text(Locale::En, &Some(dirty), false).contains("uncommitted"));

        let source_dirty = WorktreeMergeFeedback::SourceDirty {
            path: "/repo/wt".to_string(),
            status: " M src/lib.rs".to_string(),
        };
        let text = feedback_text(Locale::ZhCn, &Some(source_dirty.clone()), false);
        assert!(text.contains("有未提交的更改"), "{text}");
        assert!(text.contains(" M src/lib.rs"), "{text}");
        assert_eq!(
            feedback_color(&Some(source_dirty), false, &tokens),
            tokens.status_approval
        );

        let conflict = WorktreeMergeFeedback::Conflict {
            base_branch: "main".to_string(),
            branch: "quench/abc".to_string(),
            conflicts: vec!["src/a.rs".to_string(), "src/b.rs".to_string()],
        };
        assert!(feedback_text(Locale::En, &Some(conflict), false).contains("src/b.rs"));

        let failed = WorktreeMergeFeedback::Failed("boom".to_string());
        assert_eq!(feedback_text(Locale::En, &Some(failed), false), "boom");
    }

    #[test]
    fn syntax_language_for_path_maps_common_source_and_markup_files() {
        assert_eq!(syntax_language_for_path("pelican-bike.html"), "html");
        assert_eq!(
            syntax_language_for_path("crates/quench-ui/src/app.rs"),
            "rust"
        );
        assert_eq!(syntax_language_for_path("web/App.tsx"), "tsx");
        assert_eq!(syntax_language_for_path("scripts/build.ps1"), "powershell");
        assert_eq!(syntax_language_for_path("Cargo.toml"), "toml");
        assert_eq!(syntax_language_for_path("Dockerfile"), "dockerfile");
        assert_eq!(syntax_language_for_path("diagram.svg"), "xml");
        assert_eq!(syntax_language_for_path("notes.unknownext"), "text");
    }
}
