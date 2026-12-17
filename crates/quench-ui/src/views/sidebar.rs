//! Serene 248px collapsible session rail.
//!
//! Layout:
//! - Top 36px action row: `[+] New chat` (`flex-1`, `rounded-[8px]`) paired with `36×36`
//!   `[branch-plus]` Worktree button (high-contrast monochrome icon when in a Git repo);
//! - Scrollable session list grouped into optional `Pinned` and `Recents` (`34px` borderless rows,
//!   hover/active-only 22×22 monochrome Pin / Rename / Delete buttons);
//! - Fixed bottom footer with subtle top border, `[settings] Settings`, and active model hint.

use gpui_kit::prelude::FluentBuilder as _;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::{AnimationExt as _, AppContext as _};
use gpui_kit::{
    App, Entity, Hsla, InteractiveElement as _, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div, px,
};
use quench_core::{SessionId, SessionMeta, WorktreeRecord};

use crate::i18n::{self, Locale, TextKey, t};
use crate::icons::Icons;
use crate::state::{DirtyDeletePrompt, OrphanCleanupPrompt, SidebarStatus, WorkbenchState};
use crate::theme::{
    CARD_RADIUS, ITEM_RADIUS, SESSION_ROW_GAP, SIDEBAR_PX, SIDEBAR_ROW_HEIGHT, SIDEBAR_ROW_RADIUS,
    SIDEBAR_WIDTH, TEXT_MICRO_PX, TEXT_SMALL_PX, TEXT_UI_PX, ThemeTokens,
};

/// Expanded width of the left session rail (re-exported for callers/tests).
pub const SIDEBAR_WIDTH_PX: f32 = SIDEBAR_WIDTH;

/// Longest branch label rendered in auxiliary helpers before ellipsis.
pub const MAX_BRANCH_CHARS: usize = 18;

/// Localized label of a sidebar status light.
pub fn sidebar_status_label(locale: Locale, status: SidebarStatus) -> &'static str {
    match status {
        SidebarStatus::Idle => i18n::t(locale, TextKey::StatusIdle),
        SidebarStatus::Running => i18n::t(locale, TextKey::StatusRunning),
        SidebarStatus::AwaitingApproval => i18n::t(locale, TextKey::StateAwaitingApproval),
        SidebarStatus::Error => i18n::t(locale, TextKey::StatusError),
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

/// Whether hover/active inline actions (pin, rename, delete) should appear on a session row.
pub fn row_actions_visible(active: bool, hovered: bool, renaming: bool) -> bool {
    !renaming && (active || hovered)
}

/// Callback invoked by sidebar actions that need no session id.
pub type SidebarCallback = Rc<dyn Fn(&mut Window, &mut App)>;
type ProjectCallback = Rc<dyn Fn(PathBuf, Option<PathBuf>, &mut App)>;
type LoadMoreCallback = Rc<dyn Fn(PathBuf, &mut App)>;

/// Callback invoked by sidebar rows targeting a specific session.
pub type SessionCallback = Rc<dyn Fn(SessionId, &mut Window, &mut App)>;

/// Hover state callback for one session row (`true` on enter, `false` on leave).
pub type HoverCallback = Rc<dyn Fn(SessionId, bool, &mut Window, &mut App)>;

/// Callback invoked by an orphan-worktree row, addressed by its registry id.
pub type OrphanCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// Cleanup callback for an orphan row; `true` asks for a forced removal.
pub type OrphanCleanCallback = Rc<dyn Fn(String, bool, &mut Window, &mut App)>;

/// Callbacks the sidebar reports user intents through.
#[derive(Clone)]
pub struct SidebarActions {
    pub(crate) load_more: LoadMoreCallback,
    /// `+ New chat` — create a session in the primary workspace.
    pub create_normal: SidebarCallback,
    /// Fold a group or move the dragged project to this slot.
    pub project: ProjectCallback,
    /// Worktree button — create a session on an isolated git worktree.
    pub create_worktree: SidebarCallback,
    /// Select a session.
    pub select: SessionCallback,
    /// Hover entered/left a row.
    pub hover: HoverCallback,
    /// Open or close the `⋯` / right-click overflow menu for one session.
    pub toggle_menu: SessionCallback,
    /// Pin or unpin a session row.
    pub toggle_pin: SessionCallback,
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
    /// Archive or unarchive a session (transcript is kept).
    pub toggle_archive: SessionCallback,
    /// Copy a session's transcript into a new session.
    pub fork: SessionCallback,
    /// Bottom fixed `Settings` footer button.
    pub open_settings: SidebarCallback,
    /// Bottom fixed `Plugins` shortcut button (opens Settings directly on Plugins Marketplace).
    pub open_plugins: SidebarCallback,
    /// Bottom `Import session` row: pick a transcript file and import it as a new session.
    pub import_session: SidebarCallback,
    /// Reuse an orphaned worktree (`short_id`) as a new session.
    pub adopt_orphan: OrphanCallback,
    /// Remove an orphaned worktree; the flag forces removal of a dirty checkout.
    pub clean_orphan: OrphanCleanCallback,
}

fn relative_session_time(locale: Locale, now_ms: u64, then_ms: u64) -> String {
    let elapsed_minutes = now_ms.saturating_sub(then_ms) / 60_000;
    let (amount, units) = match elapsed_minutes {
        0..=59 => (elapsed_minutes, ["m", "分钟", "分鐘"]),
        60..=1439 => (elapsed_minutes / 60, ["h", "小时", "小時"]),
        _ => (elapsed_minutes / 1440, ["d", "天", "天"]),
    };
    let unit = match locale {
        Locale::ZhCn => units[1],
        Locale::ZhTw => units[2],
        _ => units[0],
    };
    format!("{amount}{unit}")
}

fn status_dot(status: SidebarStatus, tokens: &ThemeTokens) -> impl IntoElement {
    let color = sidebar_status_color(status, tokens);
    let dot_color = match status {
        SidebarStatus::Idle => color.opacity(0.42),
        _ => color,
    };
    let dot = div().flex_none().size(px(6.0)).rounded_full().bg(dot_color);
    // The active conversation already conveys progress with motion. Keep rail
    // status readable without requesting animation frames for every busy session.
    match status {
        SidebarStatus::AwaitingApproval => Icons::alert(12., color).into_any_element(),
        SidebarStatus::Error => Icons::close(12., color).into_any_element(),
        _ => dot.into_any_element(),
    }
}
fn section_header(label: impl Into<SharedString>, tokens: &ThemeTokens) -> impl IntoElement {
    let label = label.into();
    div()
        .flex()
        .flex_none()
        .items_center()
        .min_h(px(22.0))
        .w_full()
        .px(px(10.0))
        .pt(px(10.0))
        .pb(px(2.0))
        .child(
            Label::new(label.clone())
                .id(SharedString::from(format!("sidebar-sec-{label}")))
                .text_size(px(TEXT_MICRO_PX))
                .text_color(tokens.text_muted),
        )
}

#[derive(Clone)]
struct ProjectDrag {
    path: PathBuf,
    bg: Hsla,
    fg: Hsla,
    border: Hsla,
}
impl gpui_kit::Render for ProjectDrag {
    fn render(&mut self, _: &mut Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        div()
            .px(px(10.))
            .py(px(5.))
            .rounded(px(8.))
            .bg(self.bg)
            .border_1()
            .border_color(self.border)
            .text_color(self.fg)
            .child(
                self.path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string(),
            )
    }
}

/// Renders the heading that introduces one repository's sessions.
fn workspace_header(
    workspace: &std::path::Path,
    folded: bool,
    actions: &SidebarActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let toggle = actions.project.clone();
    let reorder = actions.project.clone();
    let path = workspace.to_owned();
    let target = path.clone();
    let hover = tokens.tile_hover;
    let accent = tokens.accent.opacity(0.2);
    let name = workspace
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| workspace.display().to_string());
    div()
        .id(SharedString::from(format!(
            "sidebar-workspace-{}",
            workspace.display()
        )))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .min_h(px(24.0))
        .w_full()
        .px(px(10.0))
        .pt(px(8.0))
        .pb(px(2.0))
        .rounded(px(6.))
        .cursor_pointer()
        .group("project-heading")
        .hover(move |s| s.bg(hover))
        .on_drag(
            ProjectDrag {
                path: path.clone(),
                bg: tokens.surface,
                fg: tokens.text_primary,
                border: tokens.border_subtle,
            },
            |drag, _, _, cx| cx.new(|_| drag.clone()),
        )
        .drag_over::<ProjectDrag>(move |style, _, _, _| style.bg(accent))
        .on_drop(move |drag: &ProjectDrag, _, cx| {
            reorder(target.clone(), Some(drag.path.clone()), cx)
        })
        .on_click(move |_, _, cx| toggle(path.clone(), None, cx))
        .child(if folded {
            Icons::chevron_right(11., tokens.text_muted)
        } else {
            Icons::chevron_down(11., tokens.text_muted)
        })
        .child(Icons::folder(12.0, tokens.text_muted))
        .child(
            div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                Label::new(SharedString::from(name))
                    .id(SharedString::from(format!(
                        "sidebar-workspace-label-{}",
                        workspace.display()
                    )))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted),
            ),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(13.))
                .text_color(tokens.text_muted)
                .opacity(0.)
                .group_hover("project-heading", |s| s.opacity(1.))
                .child("⠿"),
        )
}

/// Renders the serene collapsible left session rail (PI-Desktop continuous surface).
pub fn render(
    workbench: &WorkbenchState,
    _active_model: &str,
    rename_input: Entity<InputState>,
    filter_input: Entity<InputState>,
    actions: SidebarActions,
    tokens: &ThemeTokens,
    rail_width: f32,
) -> impl IntoElement {
    let locale = workbench.locale;
    let active = workbench.active_session_id.clone();
    let hovered = workbench.hovered_session.clone();
    let renaming = workbench.renaming_session.clone();
    let menu_session = workbench.session_menu.clone();
    let dirty = workbench.dirty_delete_prompt.clone();
    let groups = workbench.session_groups();

    let mut list = div()
        .id("session-list")
        .flex()
        .flex_col()
        .gap(px(SESSION_ROW_GAP))
        .size_full()
        .overflow_y_scroll();

    let mut pinned_heading_drawn = false;
    let mut recents_heading_drawn = false;
    for group in &groups {
        if group.pinned {
            if !pinned_heading_drawn {
                list = list.child(section_header(t(locale, TextKey::Pinned), tokens));
                pinned_heading_drawn = true;
            }
        } else {
            if !recents_heading_drawn {
                let recent_title = t(locale, TextKey::Recents);
                let show_badge = workbench
                    .settings
                    .sidebar_running_indicators
                    .unwrap_or(true)
                    && workbench.settings.sidebar_running_badge.unwrap_or(false);
                let running = if show_badge {
                    workbench
                        .sessions
                        .iter()
                        .filter(|meta| {
                            matches!(workbench.session_status(&meta.id), SidebarStatus::Running)
                        })
                        .count()
                } else {
                    0
                };
                let heading = if running > 0 {
                    format!("{recent_title} · {running}")
                } else {
                    recent_title.to_string()
                };
                list = list.child(section_header(heading, tokens));
                recents_heading_drawn = true;
            }
            let folded = workbench.sidebar_filter.trim().is_empty()
                && workbench
                    .settings
                    .collapsed_projects
                    .iter()
                    .any(|path| path == group.workspace);
            list = list.child(workspace_header(group.workspace, folded, &actions, tokens));
            if folded {
                continue;
            }
        }
        let mut group_body = div().flex().flex_col().w_full().gap(px(2.0));
        if !group.pinned && groups.len() > 1 {
            group_body = group_body.pl(px(10.0));
        }
        let page_size = workbench.settings.recent_session_page_size();
        let pages = workbench
            .sidebar_recent_pages
            .get(group.workspace)
            .copied()
            .unwrap_or(1);
        let limit = if group.pinned || !workbench.sidebar_filter.trim().is_empty() {
            group.sessions.len()
        } else {
            page_size.saturating_mul(pages)
        };
        for (index, meta) in group.sessions.iter().enumerate() {
            if index >= limit && active.as_ref() != Some(&meta.id) {
                continue;
            }
            let row_view = RowView {
                active: active.as_ref() == Some(&meta.id),
                hovered: hovered.as_ref() == Some(&meta.id),
                pinned: group.pinned,
                worker: meta.parent_session_id.is_some(),
                show_running: workbench
                    .settings
                    .sidebar_running_indicators
                    .unwrap_or(true),
                show_updated: workbench
                    .settings
                    .sidebar_session_timestamps
                    .unwrap_or(false),
                status: workbench.session_status(&meta.id),
                renaming: renaming.as_ref() == Some(&meta.id),
                menu_open: menu_session.as_ref() == Some(&meta.id),
                dirty: dirty
                    .as_ref()
                    .filter(|prompt| prompt.session_id == meta.id)
                    .cloned(),
            };
            group_body = group_body.child(session_row(
                locale,
                meta,
                row_view,
                rename_input.clone(),
                &actions,
                tokens,
            ));
        }
        if group.sessions.len() > limit {
            let callback = actions.load_more.clone();
            let workspace = group.workspace.to_path_buf();
            group_body = group_body.child(
                Button::new(SharedString::from(format!(
                    "sidebar-load-more:{}",
                    workspace.display()
                )))
                .label(t(locale, TextKey::SettingsSidebarLoadMore))
                .small()
                .ghost()
                .tab_stop(true)
                .on_click(move |_, _, cx| callback(workspace.clone(), cx)),
            );
        }
        list = list.child(group_body);
    }

    if workbench.sessions.is_empty() {
        list = list.child(
            div().px(px(12.0)).py(px(14.0)).child(
                Label::new(t(locale, TextKey::NoConversationsYet))
                    .id("sidebar-empty-chats")
                    .text_size(px(TEXT_SMALL_PX))
                    .text_color(tokens.text_muted),
            ),
        );
    } else if groups.is_empty() {
        list = list.child(
            div().px(px(12.0)).py(px(14.0)).child(
                Label::new(t(locale, TextKey::NoMatchingChats))
                    .id("sidebar-no-matches")
                    .text_size(px(TEXT_SMALL_PX))
                    .text_color(tokens.text_muted),
            ),
        );
    }

    let create_normal = actions.create_normal.clone();
    let create_worktree = actions.create_worktree.clone();
    let open_settings = actions.open_settings.clone();
    let open_plugins = actions.open_plugins.clone();
    let import_session = actions.import_session.clone();
    let worktree_available = workbench.worktree_available;
    let tile_hover = tokens.tile_hover;
    let footer_hover = tokens.tile_hover;

    div()
        .flex_none()
        .flex()
        .flex_col()
        .w(px(rail_width))
        .h_full()
        .bg(tokens.sidebar)
        .border_r_1()
        .border_color(tokens.border_subtle)
        .child(
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .w_full()
                .px(px(10.0))
                .pt(px(6.0))
                .pb(px(6.0))
                .child(
                    div()
                        .id("new-session")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(34.0))
                        .px(px(10.0))
                        .rounded(px(SIDEBAR_ROW_RADIUS))
                        .bg(tokens.tile)
                        .hover(move |s| s.bg(tile_hover))
                        .cursor_pointer()
                        .on_click(move |_, window, cx| create_normal(window, cx))
                        .child(Icons::plus(15.0, tokens.text_primary))
                        .child(
                            Label::new(t(locale, TextKey::NewChat))
                                .id("sidebar-new-chat-label")
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(TEXT_UI_PX))
                                .text_color(tokens.text_primary),
                        ),
                )
                .child(
                    div().rounded(px(SIDEBAR_ROW_RADIUS)).bg(tokens.tile).child(
                        Button::new("new-worktree-session")
                            .icon(Icons::branch_plus(15.0, tokens.text_secondary))
                            .small()
                            .ghost()
                            .w(px(34.0))
                            .h(px(34.0))
                            .rounded(px(SIDEBAR_ROW_RADIUS))
                            .opacity(if worktree_available { 1.0 } else { 0.35 })
                            .disabled(!worktree_available)
                            .tooltip(if worktree_available {
                                t(locale, TextKey::NewWorktreeTip)
                            } else {
                                t(locale, TextKey::WorktreeRequiresGit)
                            })
                            .on_click(move |_, window, cx| create_worktree(window, cx)),
                    ),
                ),
        )
        .child(
            div().flex_none().w_full().px(px(10.0)).pb(px(6.0)).child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(7.0))
                    .h(px(SIDEBAR_ROW_HEIGHT))
                    .px(px(10.0))
                    .rounded(px(SIDEBAR_ROW_RADIUS))
                    .bg(tokens.tile)
                    .child(Icons::search(13.0, tokens.text_muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(Input::new(&filter_input).small().appearance(false)),
                    ),
            ),
        )
        .child(
            div()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .px(px(10.0))
                .pb(px(6.0))
                .child(list),
        )
        .child(render_orphans(
            locale,
            &workbench.orphan_worktrees,
            workbench.orphan_cleanup_prompt.as_ref(),
            &actions,
            tokens,
        ))
        .child(
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(4.0))
                .w_full()
                .px(px(10.0))
                .py(px(8.0))
                .border_t_1()
                .border_color(tokens.border_subtle)
                .child(
                    div()
                        .id("sidebar-settings-footer")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(7.0))
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(30.0))
                        .px(px(8.0))
                        .rounded(px(SIDEBAR_ROW_RADIUS))
                        .cursor_pointer()
                        .hover(move |s| s.bg(footer_hover))
                        .on_click(move |_, window, cx| open_settings(window, cx))
                        .child(Icons::settings(14.0, tokens.text_muted))
                        .child(
                            Label::new(t(locale, TextKey::Settings))
                                .id("sidebar-settings-label")
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(TEXT_UI_PX))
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
                        .when(
                            workbench.settings.sidebar_plugins.unwrap_or(true),
                            |toolbar| {
                                toolbar.child(
                                    Button::new("sidebar-plugins-footer")
                                        .small()
                                        .ghost()
                                        .w(px(26.0))
                                        .h(px(26.0))
                                        .rounded(px(SIDEBAR_ROW_RADIUS))
                                        .icon(Icons::puzzle(14.0, tokens.text_muted))
                                        .tooltip(t(locale, TextKey::PluginsTab))
                                        .accessibility_label(t(locale, TextKey::PluginsTab))
                                        .on_click(move |_, window, cx| open_plugins(window, cx)),
                                )
                            },
                        )
                        .when(
                            workbench.settings.sidebar_import.unwrap_or(true),
                            |toolbar| {
                                toolbar.child(
                                    Button::new("sidebar-import-session")
                                        .small()
                                        .ghost()
                                        .w(px(26.0))
                                        .h(px(26.0))
                                        .rounded(px(SIDEBAR_ROW_RADIUS))
                                        .icon(Icons::download(14.0, tokens.text_muted))
                                        .tooltip(t(locale, TextKey::ImportSession))
                                        .accessibility_label(t(locale, TextKey::ImportSession))
                                        .on_click(move |_, window, cx| import_session(window, cx)),
                                )
                            },
                        )
                        .child(
                            Label::new(concat!("v", env!("CARGO_PKG_VERSION")))
                                .id("sidebar-version-badge")
                                .pl(px(4.0))
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted),
                        ),
                ),
        )
}

struct RowView {
    active: bool,
    hovered: bool,
    pinned: bool,
    worker: bool,
    show_running: bool,
    show_updated: bool,
    status: SidebarStatus,
    renaming: bool,
    menu_open: bool,
    dirty: Option<DirtyDeletePrompt>,
}

fn session_menu_item(
    id: SharedString,
    icon: gpui_kit::component::Icon,
    label: &'static str,
    fg: Hsla,
    hover_bg: Hsla,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id.clone())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .w_full()
        .h(px(28.0))
        .px(px(8.0))
        .rounded(px(ITEM_RADIUS))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .child(icon)
        .child(
            Label::new(label)
                .id(SharedString::from(format!("{id}-lbl")))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .text_size(px(TEXT_SMALL_PX))
                .text_color(fg),
        )
}

fn session_row(
    locale: Locale,
    meta: &SessionMeta,
    row_view: RowView,
    rename_input: Entity<InputState>,
    actions: &SidebarActions,
    tokens: &ThemeTokens,
) -> impl IntoElement + use<> {
    let RowView {
        active,
        hovered,
        pinned,
        status,
        renaming,
        menu_open,
        dirty,
        worker,
        show_running,
        show_updated,
    } = row_view;
    let id = meta.id.clone();

    let background = if active {
        tokens.tile_deep
    } else if status == SidebarStatus::AwaitingApproval {
        tokens.status_approval.opacity(0.12)
    } else if hovered || menu_open {
        tokens.tile_hover
    } else {
        tokens.sidebar
    };
    let focus_bg = tokens.tile_deep;
    let select = actions.select.clone();
    let select_id = id.clone();
    let hover_cb = actions.hover.clone();
    let hover_id = id.clone();
    let rclick_menu = actions.toggle_menu.clone();
    let rclick_id = id.clone();
    let mut row = div()
        .id(SharedString::from(format!("session-{}", meta.id.as_str())))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .w_full()
        .rounded(px(SIDEBAR_ROW_RADIUS))
        .bg(background)
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.bg(focus_bg))
        .active(move |s| s.opacity(0.76))
        .on_hover(move |is_hovered, window, cx| {
            hover_cb(hover_id.clone(), *is_hovered, window, cx);
        })
        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
            cx.stop_propagation();
            rclick_menu(rclick_id.clone(), window, cx);
        })
        .cursor_pointer()
        .on_click(move |_, window, cx| select(select_id.clone(), window, cx));

    let mut line = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .w_full()
        .h(px(32.0))
        .px(px(10.0))
        .overflow_hidden()
        .when(
            show_running || !matches!(status, SidebarStatus::Running),
            |line| line.child(status_dot(status, tokens)),
        );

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
                    .icon(Icons::check(13.0, tokens.accent_fg))
                    .small()
                    .primary()
                    .w(px(24.0))
                    .h(px(24.0))
                    .tooltip(t(locale, TextKey::SaveTitleTip))
                    .on_click(move |_, window, cx| commit(commit_id.clone(), window, cx)),
            )
            .child(
                Button::new("cancel-rename")
                    .icon(Icons::close(13.0, tokens.text_muted))
                    .small()
                    .ghost()
                    .w(px(22.0))
                    .h(px(22.0))
                    .tooltip(t(locale, TextKey::CancelRenameTip))
                    .on_click(move |_, window, cx| cancel(window, cx)),
            );
    } else {
        let title_color = if active {
            tokens.text_primary
        } else {
            tokens.text_secondary
        };
        if worker {
            line = line.child(
                Label::new(t(locale, TextKey::WorkerBadge))
                    .id(SharedString::from(format!(
                        "sidebar-worker-{}",
                        meta.id.as_str()
                    )))
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted),
            );
        }
        line = line.child(
            div()
                .id("session-title-preview")
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .when(!menu_open, |title| {
                    title.tooltip({
                        let label = crate::i18n::session_title(locale, &meta.title).to_string();
                        move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(label.clone())
                                .build(window, cx)
                        }
                    })
                })
                .child(
                    Label::new(SharedString::from(crate::i18n::session_title(
                        locale,
                        &meta.title,
                    )))
                    .id(SharedString::from(format!(
                        "sidebar-title-{}",
                        meta.id.as_str()
                    )))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(px(TEXT_UI_PX))
                    .text_color(title_color),
                ),
        );

        if show_updated
            && meta.updated_at_ms > 0
            && !row_actions_visible(active, hovered || menu_open, renaming)
        {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_millis() as u64);
            line = line.child(
                Label::new(relative_session_time(locale, now_ms, meta.updated_at_ms))
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted),
            );
        }
        if meta.worktree_branch.is_some() {
            line = line.child(Icons::branch(12.0, tokens.text_muted));
        }

        if row_actions_visible(active, hovered || menu_open, renaming) {
            let toggle_cb = actions.toggle_menu.clone();
            let toggle_id = id.clone();
            let btn_hover = tokens.tile_deep;
            line = line.child(
                div()
                    .id(SharedString::from(format!("more-{}", meta.id.as_str())))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.0))
                    .rounded(px(6.0))
                    .hover(move |s| s.bg(btn_hover))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        toggle_cb(toggle_id.clone(), window, cx);
                    })
                    .child(Icons::ellipsis(13.0, tokens.text_secondary))
                    .with_animation(
                        "ellipsis-in",
                        crate::motion::enter(crate::motion::FAST_MS),
                        |el, p| el.opacity(p),
                    ),
            );
        } else {
            // A row's title must not jump or change its truncation on hover.
            line = line.child(div().flex_none().size(px(22.0)));
        }
    }

    row = row.child(line);

    if menu_open && !renaming {
        let pin_cb = actions.toggle_pin.clone();
        let pin_id = id.clone();
        let start = actions.start_rename.clone();
        let start_id = id.clone();
        let fork_cb = actions.fork.clone();
        let fork_id = id.clone();
        let archive_cb = actions.toggle_archive.clone();
        let archive_id = id.clone();
        let archived_now = meta.archived;
        let delete = actions.delete.clone();
        let delete_id = id.clone();
        let menu_hover = tokens.tile_hover;

        row = row.relative().child(
            div().absolute().top(px(30.)).left(px(5.)).child(
                gpui_kit::deferred(
                    gpui_kit::anchored().child(
                        div()
                            .w(px(208.))
                            .occlude()
                            .id(SharedString::from(format!(
                                "session-menu-{}",
                                meta.id.as_str()
                            )))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .mx(px(6.0))
                            .mb(px(6.0))
                            .p(px(4.0))
                            .rounded(px(CARD_RADIUS))
                            .bg(tokens.surface)
                            .border_1()
                            .border_color(tokens.border_subtle)
                            .shadow(tokens.shadow_popover())
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(session_menu_item(
                                SharedString::from(format!("menu-pin-{}", meta.id.as_str())),
                                if pinned {
                                    Icons::pin_off(13.0, tokens.accent)
                                } else {
                                    Icons::pin(13.0, tokens.text_secondary)
                                },
                                if pinned {
                                    t(locale, TextKey::UnpinChatTip)
                                } else {
                                    t(locale, TextKey::PinChatTip)
                                },
                                tokens.text_primary,
                                menu_hover,
                                move |window, cx| pin_cb(pin_id.clone(), window, cx),
                            ))
                            .child(session_menu_item(
                                SharedString::from(format!("menu-rename-{}", meta.id.as_str())),
                                Icons::pencil(13.0, tokens.text_secondary),
                                t(locale, TextKey::RenameChatTip),
                                tokens.text_primary,
                                menu_hover,
                                move |window, cx| start(start_id.clone(), window, cx),
                            ))
                            .child(session_menu_item(
                                SharedString::from(format!("menu-fork-{}", meta.id.as_str())),
                                Icons::copy(13.0, tokens.text_secondary),
                                t(locale, TextKey::ForkChatTip),
                                tokens.text_primary,
                                menu_hover,
                                move |window, cx| fork_cb(fork_id.clone(), window, cx),
                            ))
                            .child(session_menu_item(
                                SharedString::from(format!("menu-archive-{}", meta.id.as_str())),
                                Icons::layers(
                                    13.0,
                                    if archived_now {
                                        tokens.accent
                                    } else {
                                        tokens.text_secondary
                                    },
                                ),
                                if archived_now {
                                    t(locale, TextKey::UnarchiveChatTip)
                                } else {
                                    t(locale, TextKey::ArchiveChatTip)
                                },
                                tokens.text_primary,
                                menu_hover,
                                move |window, cx| archive_cb(archive_id.clone(), window, cx),
                            ))
                            .child(
                                div()
                                    .w_full()
                                    .h(px(1.0))
                                    .my(px(2.0))
                                    .bg(tokens.border_subtle),
                            )
                            .child(session_menu_item(
                                SharedString::from(format!("menu-delete-{}", meta.id.as_str())),
                                Icons::trash(13.0, tokens.status_error),
                                t(locale, TextKey::DeleteChatTip),
                                tokens.status_error,
                                menu_hover,
                                move |window, cx| delete(delete_id.clone(), window, cx),
                            ))
                            .with_animation(
                                "session-menu-in",
                                crate::motion::surface_in(),
                                |el, p| el.opacity(p).mt(px(-6. * (1. - p))),
                            ),
                    ),
                )
                .with_priority(3),
            ),
        );
    }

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
                    Label::new(t(locale, TextKey::DirtyWorktreeTitle))
                        .id(SharedString::from(format!(
                            "sidebar-dirty-title-{}",
                            meta.id.as_str()
                        )))
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.status_error),
                )
                .child(
                    Label::new(prompt.status)
                        .id(SharedString::from(format!(
                            "sidebar-dirty-status-{}",
                            meta.id.as_str()
                        )))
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
                                .label(t(locale, TextKey::ForceDelete))
                                .small()
                                .danger()
                                .on_click(move |_, window, cx| force(force_id.clone(), window, cx)),
                        )
                        .child(
                            Button::new("cancel-delete")
                                .label(t(locale, TextKey::Cancel))
                                .small()
                                .ghost()
                                .on_click(move |_, window, cx| cancel(window, cx)),
                        ),
                ),
        );
    }

    row
}

/// Renders worktrees left behind by an earlier run that no session owns any more.
///
/// The section disappears completely when the registry holds no orphans, so the rail keeps its
/// common-case shape.
fn render_orphans(
    locale: Locale,
    orphans: &[WorktreeRecord],
    prompt: Option<&OrphanCleanupPrompt>,
    actions: &SidebarActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let mut section = div().flex_none().w_full();
    if !orphans.is_empty() {
        let mut rows = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .w_full()
            .px(px(SIDEBAR_PX))
            .py(px(4.0));
        for record in orphans {
            rows = rows.child(orphan_row(locale, record, prompt, actions, tokens));
        }
        section = section
            .child(
                div()
                    .w_full()
                    .px(px(SIDEBAR_PX))
                    .child(section_header(t(locale, TextKey::OrphansTitle), tokens)),
            )
            .child(rows);
    }
    section
}

/// One orphan row: branch, base branch, the optional dirty excerpt and its two actions.
fn orphan_row(
    locale: Locale,
    record: &WorktreeRecord,
    prompt: Option<&OrphanCleanupPrompt>,
    actions: &SidebarActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let short_id = record.short_id.clone();
    let dirty = prompt.filter(|prompt| prompt.short_id == short_id);
    let force = dirty.is_some();
    let adopt = actions.adopt_orphan.clone();
    let adopt_id = short_id.clone();
    let clean = actions.clean_orphan.clone();
    let clean_id = short_id.clone();

    let mut card = div()
        .id(SharedString::from(format!("orphan-{short_id}")))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .w_full()
        .px(px(8.0))
        .py(px(6.0))
        .rounded(px(ITEM_RADIUS))
        .bg(tokens.sidebar)
        .border_1()
        .border_color(if force {
            tokens.status_error.opacity(0.6)
        } else {
            tokens.border
        })
        .child(
            Label::new(short_branch_label(&record.branch))
                .id(SharedString::from(format!("orphan-branch-{short_id}")))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(
            Label::new(SharedString::from(format!("→ {}", record.base_branch)))
                .id(SharedString::from(format!("orphan-base-{short_id}")))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .text_size(px(TEXT_MICRO_PX))
                .text_color(tokens.text_muted),
        );

    if let Some(prompt) = dirty {
        card = card.child(
            Label::new(SharedString::from(prompt.status.clone()))
                .id(SharedString::from(format!("orphan-dirty-{short_id}")))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.status_error),
        );
    }

    card.child(
        div()
            .flex()
            .flex_row()
            .gap_2()
            .child(
                Button::new(SharedString::from(format!("orphan-adopt-{short_id}")))
                    .label(t(locale, TextKey::OrphanRestore))
                    .small()
                    .ghost()
                    .on_click(move |_, window, cx| adopt(adopt_id.clone(), window, cx)),
            )
            .child(
                Button::new(SharedString::from(format!("orphan-clean-{short_id}")))
                    .label(t(
                        locale,
                        if force {
                            TextKey::OrphanForceCleanup
                        } else {
                            TextKey::OrphanCleanup
                        },
                    ))
                    .small()
                    .danger()
                    .on_click(move |_, window, cx| clean(clean_id.clone(), force, window, cx)),
            ),
    )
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
        let en = Locale::En;
        assert_eq!(sidebar_status_label(en, SidebarStatus::Idle), "idle");
        assert_eq!(sidebar_status_label(en, SidebarStatus::Running), "running");
        assert_eq!(
            sidebar_status_label(en, SidebarStatus::AwaitingApproval),
            "Awaiting approval"
        );
        assert_eq!(sidebar_status_label(en, SidebarStatus::Error), "error");
        assert_eq!(
            sidebar_status_label(Locale::ZhCn, SidebarStatus::Running),
            "运行中"
        );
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
