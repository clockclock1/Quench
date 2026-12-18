//! Session rail: semantic navigation, grouped scrollable sessions/projects, and a fixed footer.

use gpui_kit::prelude::FluentBuilder as _;
use quench_core::settings::SidebarModule;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{Icon, Selectable as _};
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

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SidebarSort {
    #[default]
    Recent,
    Oldest,
    Name,
    Created,
}

impl SidebarSort {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Recent => "recent",
            Self::Oldest => "oldest",
            Self::Name => "name",
            Self::Created => "created",
        }
    }
    fn from_setting(value: Option<&str>) -> Self {
        match value {
            Some("oldest") => Self::Oldest,
            Some("name") => Self::Name,
            Some("created") => Self::Created,
            _ => Self::Recent,
        }
    }

    fn sort(self, rows: &mut [&SessionMeta]) {
        rows.sort_by(|a, b| {
            match self {
                Self::Recent => b.updated_at_ms.cmp(&a.updated_at_ms),
                Self::Oldest => a.updated_at_ms.cmp(&b.updated_at_ms),
                Self::Name => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
                Self::Created => b.created_at_ms.cmp(&a.created_at_ms),
            }
            .then_with(|| a.id.as_str().cmp(b.id.as_str()))
        });
        let positions: std::collections::HashMap<_, _> = rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.id.clone(), i))
            .collect();
        rows.sort_by_key(|row| {
            if let Some(parent_idx) = row
                .parent_session_id
                .as_ref()
                .and_then(|id| positions.get(id))
            {
                (*parent_idx, true)
            } else {
                (positions[&row.id], false)
            }
        });
    }
}

#[derive(Clone, Copy)]
pub(crate) enum SidebarViewAction {
    LoadMore,
    ToggleRecent,
    ToggleSort,
    Sort(SidebarSort),
    ShowArchived,
}

fn rail_label(
    locale: Locale,
    en: &'static str,
    zh: &'static str,
    tw: &'static str,
) -> &'static str {
    match locale {
        Locale::ZhCn => zh,
        Locale::ZhTw => tw,
        _ => en,
    }
}

pub(super) fn new_task_label(locale: Locale) -> &'static str {
    rail_label(locale, "New task", "新建任务", "新建任務")
}

type SidebarViewCallback = Rc<dyn Fn(SidebarViewAction, &mut App)>;
type ProjectRenameCallback = Rc<dyn Fn(String, &mut App)>;
type ProjectTaskCallback = Rc<dyn Fn(std::path::PathBuf, &mut App)>;
type ProjectMenuCallback = Rc<dyn Fn(std::path::PathBuf, &mut Window, &mut App)>;
type ProjectFlagsCallback = Rc<dyn Fn(String, Option<bool>, Option<bool>, &mut App)>;
type SessionMenuCallback = Rc<dyn Fn(SessionId, String, &mut Window, &mut App)>;

/// Callbacks the sidebar reports user intents through.
#[derive(Clone)]
pub struct SidebarActions {
    pub(crate) load_more: LoadMoreCallback,
    pub(crate) view: SidebarViewCallback,
    pub(crate) scheduled: SidebarCallback,
    pub(crate) projects: SidebarCallback,
    pub(crate) manage_projects: SidebarCallback,
    pub(crate) project_menu: ProjectMenuCallback,
    pub(crate) project_name_input: Entity<InputState>,
    pub(crate) rename_project: ProjectRenameCallback,
    pub(crate) project_flags: ProjectFlagsCallback,
    pub(crate) updates: SidebarCallback,
    pub(crate) new_project_session: ProjectTaskCallback,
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
    pub toggle_menu: SessionMenuCallback,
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

pub(super) fn relative_session_time(locale: Locale, now_ms: u64, then_ms: u64) -> String {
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
                .text_size(tokens.ui_text(TEXT_MICRO_PX))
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
    project: Option<&quench_core::projects::ProjectRecord>,
    folded: bool,
    show_project_new: bool,
    actions: &SidebarActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let toggle = actions.project.clone();
    let reorder = actions.project.clone();
    let path = workspace.to_owned();
    let target = path.clone();
    let hover = tokens.tile_hover;
    let accent = tokens.accent.opacity(0.2);
    let name = project.map(|p| p.name.clone()).unwrap_or_else(|| {
        workspace
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| workspace.display().to_string())
    });
    div()
        .id(SharedString::from(format!(
            "sidebar-workspace-{}",
            workspace.display()
        )))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .min_h(px(28.0))
        .w_full()
        .px(px(4.0))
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
                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted),
            ),
        )
        .when(project.is_some(), |header| {
            header.child({
                let menu = actions.project_menu.clone();
                let target = workspace.to_owned();
                Button::new(SharedString::from(format!(
                    "project-more:{}",
                    workspace.display()
                )))
                .small()
                .ghost()
                .tab_stop(true)
                .icon(Icons::ellipsis(13., tokens.text_muted))
                .accessibility_label("Project actions")
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    menu(target.clone(), window, cx);
                })
            })
        })
        .when(show_project_new, |header| {
            header.child({
                let create = actions.new_project_session.clone();
                let target = workspace.to_owned();
                Button::new(SharedString::from(format!(
                    "project-new:{}",
                    workspace.display()
                )))
                .small()
                .ghost()
                .tab_stop(true)
                .icon(Icons::plus(12., tokens.text_muted))
                .accessibility_label("New project session")
                .on_click(move |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    create(target.clone(), cx);
                })
            })
        })
}

/// Renders the serene collapsible left session rail (PI-Desktop continuous surface).
fn project_menu(
    p: &quench_core::projects::ProjectRecord,
    locale: Locale,
    actions: &SidebarActions,
    feedback: Option<&(bool, String)>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let pin = actions.project_flags.clone();
    let archive = actions.project_flags.clone();
    let pin_id = p.id.clone();
    let archive_id = p.id.clone();
    let pinned = p.pinned;
    let archived = p.archived;
    let path = p.path.to_string_lossy().into_owned();
    let name = p.name.clone();
    let manage = actions.manage_projects.clone();
    let rename = actions.rename_project.clone();
    let rename_id = p.id.clone();
    div()
        .id(SharedString::from(format!("project-menu:{}", p.id)))
        .flex()
        .flex_col()
        .pl(px(12.))
        .child(
            div()
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .child(rail_label(
                    locale,
                    "Project display name",
                    "项目显示名称",
                    "專案顯示名稱",
                )),
        )
        .child(Input::new(&actions.project_name_input).small())
        .child(
            Button::new("save-name")
                .small()
                .ghost()
                .tab_stop(true)
                .label(rail_label(
                    locale,
                    "Save project name",
                    "保存项目名称",
                    "儲存專案名稱",
                ))
                .on_click(move |_, _, cx| rename(rename_id.clone(), cx)),
        )
        .when_some(feedback, |menu, (ok, text)| {
            menu.child(
                div()
                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                    .text_color(if *ok {
                        tokens.text_secondary
                    } else {
                        tokens.status_error
                    })
                    .child(SharedString::from(text.clone())),
            )
        })
        .child(
            Button::new("manage")
                .small()
                .ghost()
                .tab_stop(true)
                .label(rail_label(locale, "Manage project", "管理项目", "管理專案"))
                .on_click(move |_, w, cx| manage(w, cx)),
        )
        .child(
            Button::new("pin")
                .small()
                .ghost()
                .tab_stop(true)
                .label(if pinned {
                    rail_label(locale, "Unpin project", "取消置顶项目", "取消釘選專案")
                } else {
                    rail_label(locale, "Pin project", "置顶项目", "釘選專案")
                })
                .on_click(move |_, _, cx| pin(pin_id.clone(), None, Some(!pinned), cx)),
        )
        .child(
            Button::new("archive")
                .small()
                .ghost()
                .tab_stop(true)
                .label(if archived {
                    rail_label(locale, "Restore project", "恢复项目", "還原專案")
                } else {
                    rail_label(locale, "Archive project", "归档项目", "封存專案")
                })
                .on_click(move |_, _, cx| archive(archive_id.clone(), Some(!archived), None, cx)),
        )
        .child(
            Button::new("copy-name")
                .small()
                .ghost()
                .tab_stop(true)
                .label(rail_label(
                    locale,
                    "Copy project name",
                    "复制项目名称",
                    "複製專案名稱",
                ))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(gpui_kit::gpui::ClipboardItem::new_string(name.clone()))
                }),
        )
        .child(
            Button::new("copy-path")
                .small()
                .ghost()
                .tab_stop(true)
                .label(rail_label(
                    locale,
                    "Copy project path",
                    "复制项目路径",
                    "複製專案路徑",
                ))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(gpui_kit::gpui::ClipboardItem::new_string(path.clone()))
                }),
        )
}

/// Full native button hit target with PI Desktop's leading icon and text grid.
fn navigation_button(
    id: &'static str,
    label: &'static str,
    icon: IconName,
    tokens: &ThemeTokens,
) -> Button {
    Button::new(id)
        .accessibility_label(label)
        .small()
        .ghost()
        .tab_stop(true)
        .min_w(px(0.))
        .h(px(SIDEBAR_ROW_HEIGHT))
        .px(px(8.))
        .rounded(px(6.))
        .child(
            div()
                .flex()
                .w_full()
                .min_w(px(0.))
                .items_center()
                .gap(px(8.))
                .child(Icon::new(icon).size(px(15.)).text_color(tokens.text_muted))
                .child(
                    div()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(tokens.ui_text(TEXT_UI_PX))
                        .text_color(tokens.text_secondary)
                        .child(label),
                ),
        )
}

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
    let visible = |module| workbench.settings.sidebar_module_visible(module);
    let sort = SidebarSort::from_setting(workbench.settings.sidebar_sort.as_deref());
    let show_archived = workbench.settings.sidebar_show_archived.unwrap_or(false);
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

    let render_rows = |rows: &[&SessionMeta], place: &str, pinned: bool| {
        let mut body = div()
            .id(SharedString::from(place.to_owned()))
            .flex()
            .flex_col()
            .w_full()
            .gap(px(1.));
        for meta in rows {
            let row_view = RowView {
                active: active.as_ref() == Some(&meta.id),
                hovered: hovered.as_ref() == Some(&meta.id),
                pinned,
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
                renaming: renaming.as_ref() == Some(&meta.id)
                    && workbench.sidebar_menu_place.as_deref() == Some(place),
                menu_open: menu_session.as_ref() == Some(&meta.id)
                    && workbench.sidebar_menu_place.as_deref() == Some(place),
                dirty: dirty
                    .as_ref()
                    .filter(|prompt| prompt.session_id == meta.id)
                    .cloned(),
            };
            body = body.child(session_row(
                locale,
                meta,
                place,
                row_view,
                rename_input.clone(),
                &actions,
                tokens,
            ));
        }
        body
    };

    let controls = |id: &'static str, label: &'static str, action| {
        let notify = actions.view.clone();
        Button::new(id)
            .label(label)
            .small()
            .ghost()
            .tab_stop(true)
            .on_click(move |_, _, cx| notify(action, cx))
    };
    let mut pinned: Vec<_> = groups
        .iter()
        .filter(|g| g.pinned)
        .flat_map(|g| g.sessions.iter().copied())
        .collect();
    let mut recent: Vec<_> = groups
        .iter()
        .filter(|g| !g.pinned)
        .flat_map(|g| g.sessions.iter().copied())
        .collect();
    if show_archived {
        for meta in &workbench.sessions {
            if meta.archived
                && !pinned.iter().chain(recent.iter()).any(|m| m.id == meta.id)
                && workbench.sidebar_filter.trim().is_empty()
            {
                if workbench.is_pinned(&meta.id) {
                    pinned.push(meta);
                } else {
                    recent.push(meta);
                }
            }
        }
    }
    sort.sort(&mut pinned);
    sort.sort(&mut recent);
    if visible(SidebarModule::Pinned) && !pinned.is_empty() {
        list = list
            .child(section_header(t(locale, TextKey::Pinned), tokens))
            .child(render_rows(&pinned, "sidebar-pinned-rows", true));
    }

    let page_size = workbench.settings.recent_session_page_size();
    if visible(SidebarModule::Recent) {
        let recent_running = if workbench
            .settings
            .sidebar_running_indicators
            .unwrap_or(true)
            && workbench.settings.sidebar_running_badge.unwrap_or(false)
        {
            workbench
                .sessions
                .iter()
                .filter(|row| {
                    !row.archived
                        && matches!(workbench.session_status(&row.id), SidebarStatus::Running)
                })
                .count()
        } else {
            0
        };
        let create = actions.create_normal.clone();
        list = list.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    controls(
                        "toggle-recent",
                        t(locale, TextKey::Recents),
                        SidebarViewAction::ToggleRecent,
                    )
                    .when(recent_running > 0, |button| {
                        button.label(SharedString::from(format!(
                            "{} · {recent_running}",
                            t(locale, TextKey::Recents)
                        )))
                    }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .when(visible(SidebarModule::RecentSort), |bar| {
                            bar.child(controls(
                                "recent-sort",
                                rail_label(locale, "Sort", "排序", "排序"),
                                SidebarViewAction::ToggleSort,
                            ))
                        })
                        .when(visible(SidebarModule::RecentNew), |bar| {
                            bar.child(
                                Button::new("recent-add")
                                    .icon(Icons::plus(14., tokens.text_muted))
                                    .small()
                                    .ghost()
                                    .tab_stop(true)
                                    .accessibility_label(t(locale, TextKey::NewChat))
                                    .on_click(move |_, window, cx| create(window, cx)),
                            )
                        }),
                ),
        );

        if visible(SidebarModule::RecentSort) && workbench.sidebar_sort_menu {
            for (id, label, order) in [
                (
                    "recent-sort-recent",
                    rail_label(locale, "Recent activity", "最近活动", "最近活動"),
                    SidebarSort::Recent,
                ),
                (
                    "recent-sort-oldest",
                    rail_label(locale, "Oldest activity", "最早活动", "最早活動"),
                    SidebarSort::Oldest,
                ),
                (
                    "recent-sort-name",
                    rail_label(locale, "Name", "名称", "名稱"),
                    SidebarSort::Name,
                ),
                (
                    "recent-sort-created",
                    rail_label(locale, "Recently created", "最近创建", "最近建立"),
                    SidebarSort::Created,
                ),
            ] {
                list = list.child(
                    controls(id, label, SidebarViewAction::Sort(order)).selected(sort == order),
                );
            }
            list = list.child(
                controls(
                    "show-archived",
                    rail_label(locale, "Show archived", "显示已归档", "顯示已封存"),
                    SidebarViewAction::ShowArchived,
                )
                .selected(show_archived),
            );
        }

        if !workbench.sidebar_recents_folded {
            let limit = if workbench.sidebar_filter.trim().is_empty() {
                page_size.saturating_mul(workbench.sidebar_global_pages)
            } else {
                recent.len()
            };
            list = list.child(render_rows(
                &recent[..recent.len().min(limit)],
                "sidebar-recent-rows",
                false,
            ));
            if recent.len() > limit {
                list = list.child(controls(
                    "recent-load-more",
                    t(locale, TextKey::SettingsSidebarLoadMore),
                    SidebarViewAction::LoadMore,
                ));
            }
        }
    }

    if visible(SidebarModule::Projects) {
        let projects = actions.projects.clone();
        list = list.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(section_header(
                    rail_label(locale, "Projects", "项目", "專案"),
                    tokens,
                ))
                .when(visible(SidebarModule::ProjectsAdd), |header| {
                    header.child(
                        Button::new("sidebar-project-add")
                            .small()
                            .ghost()
                            .tab_stop(true)
                            .icon(Icons::plus(14., tokens.text_muted))
                            .accessibility_label(rail_label(
                                locale,
                                "Add project",
                                "添加项目",
                                "新增專案",
                            ))
                            .on_click(move |_, window, cx| projects(window, cx)),
                    )
                }),
        );
        for group in groups.iter().filter(|g| !g.pinned) {
            let folded = workbench.sidebar_filter.trim().is_empty()
                && workbench
                    .settings
                    .collapsed_projects
                    .iter()
                    .any(|path| path == group.workspace);
            let registered = workbench
                .projects
                .iter()
                .find(|p| p.path == group.workspace);
            list = list.child(workspace_header(
                group.workspace,
                registered,
                folded,
                visible(SidebarModule::ProjectNew),
                &actions,
                tokens,
            ));
            if workbench.sidebar_project_menu.as_deref() == Some(group.workspace)
                && let Some(project) = workbench
                    .projects
                    .iter()
                    .find(|p| p.path == group.workspace)
            {
                list = list.child(project_menu(
                    project,
                    locale,
                    &actions,
                    workbench.project_feedback.as_ref(),
                    tokens,
                ));
            }
            if folded {
                continue;
            }
            let mut rows = group.sessions.clone();
            sort.sort(&mut rows);
            let limit = if workbench.sidebar_filter.trim().is_empty() {
                page_size.saturating_mul(
                    workbench
                        .sidebar_recent_pages
                        .get(group.workspace)
                        .copied()
                        .unwrap_or(1),
                )
            } else {
                rows.len()
            };
            list = list.child(render_rows(
                &rows[..rows.len().min(limit)],
                &format!("sidebar-project:{}", group.workspace.display()),
                false,
            ));
            if rows.len() > limit {
                let callback = actions.load_more.clone();
                let workspace = group.workspace.to_path_buf();
                list = list.child(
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
        }
        for project in &workbench.projects {
            if !groups
                .iter()
                .any(|g| !g.pinned && g.workspace == project.path)
                && (!project.archived || show_archived)
                && workbench.sidebar_filter.trim().is_empty()
            {
                let folded = workbench
                    .settings
                    .collapsed_projects
                    .contains(&project.path);
                list = list.child(workspace_header(
                    &project.path,
                    Some(project),
                    folded,
                    visible(SidebarModule::ProjectNew),
                    &actions,
                    tokens,
                ));
                if workbench.sidebar_project_menu.as_ref() == Some(&project.path) {
                    list = list.child(project_menu(
                        project,
                        locale,
                        &actions,
                        workbench.project_feedback.as_ref(),
                        tokens,
                    ));
                }
            }
        }
    }

    if visible(SidebarModule::Recent) && workbench.sessions.is_empty() {
        list = list.child(
            div().px(px(12.0)).py(px(14.0)).child(
                Label::new(t(locale, TextKey::NoConversationsYet))
                    .id("sidebar-empty-chats")
                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                    .text_color(tokens.text_muted),
            ),
        );
    } else if visible(SidebarModule::Recent) && groups.is_empty() {
        list = list.child(
            div().px(px(12.0)).py(px(14.0)).child(
                Label::new(t(locale, TextKey::NoMatchingChats))
                    .id("sidebar-no-matches")
                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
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

    div()
        .flex_none()
        .flex()
        .flex_col()
        .w(px(rail_width))
        .h_full()
        .bg(tokens.workbench_rail())
        .border_r_1()
        .border_color(tokens.border_subtle)
        .child({
            let nav = |id, label, icon, cb: SidebarCallback| {
                navigation_button(id, label, icon, tokens)
                    .w_full()
                    .on_click(move |_, window, cx| cb(window, cx))
            };
            let mut nav_rows = div()
                .flex_none()
                .flex()
                .flex_col()
                .px(px(8.))
                .pt(px(8.))
                .pb(px(6.))
                .gap(px(1.))
                .when(visible(SidebarModule::NewTask), |rows| {
                    rows.child(nav(
                        "new-session",
                        new_task_label(locale),
                        IconName::MessageSquarePlus,
                        create_normal,
                    ))
                })
                .when(visible(SidebarModule::Scheduled), |rows| {
                    rows.child(
                        nav(
                            "sidebar-scheduled",
                            rail_label(locale, "Scheduled", "定时任务", "排程任務"),
                            IconName::Clock,
                            actions.scheduled.clone(),
                        )
                        .selected(workbench.scheduled_page_open),
                    )
                });
            if visible(SidebarModule::PluginMarket) {
                nav_rows = nav_rows.child(nav(
                    "sidebar-plugins",
                    rail_label(locale, "Plugin Market", "插件市场", "外掛市集"),
                    IconName::Plug,
                    open_plugins.clone(),
                ));
            }
            nav_rows.when(worktree_available, |s| {
                s.child(nav(
                    "new-worktree-session",
                    t(locale, TextKey::NewWorktreeTip),
                    IconName::GitBranchPlus,
                    create_worktree,
                ))
            })
        })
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
                .px(px(8.0))
                .pt(px(7.0))
                .pb(px(4.0))
                .child(
                    navigation_button(
                        "sidebar-settings-footer",
                        t(locale, TextKey::Settings),
                        IconName::Settings,
                        tokens,
                    )
                    .selected(workbench.settings_open)
                    .flex_1()
                    .on_click(move |_, window, cx| open_settings(window, cx)),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(2.0))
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
                        .when(visible(SidebarModule::Version), |bar| {
                            bar.child({
                                let updates = actions.updates.clone();
                                Button::new("sidebar-version-badge")
                                    .accessibility_label(concat!("v", env!("CARGO_PKG_VERSION")))
                                    .child(
                                        div()
                                            .text_size(tokens.ui_text(11.0))
                                            .text_color(tokens.text_muted)
                                            .child(concat!("v", env!("CARGO_PKG_VERSION"))),
                                    )
                                    .small()
                                    .ghost()
                                    .tab_stop(true)
                                    .tooltip(t(locale, TextKey::SettingsInfo))
                                    .on_click(move |_, window, cx| updates(window, cx))
                            })
                        }),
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
    _hover_bg: Hsla,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    Button::new(id)
        .small()
        .ghost()
        .tab_stop(true)
        .w_full()
        .icon(icon)
        .label(label)
        .text_color(fg)
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
}

fn session_row(
    locale: Locale,
    meta: &SessionMeta,
    place: &str,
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
    let rclick_place = place.to_owned();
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
            rclick_menu(rclick_id.clone(), rclick_place.clone(), window, cx);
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
                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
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
                    .text_size(tokens.ui_text(TEXT_UI_PX))
                    .text_color(title_color),
                ),
        );

        if meta.worktree_branch.is_some() {
            line = line.child(Icons::branch(12.0, tokens.text_muted));
        }
        let actions_visible = row_actions_visible(active, hovered || menu_open, renaming);
        let timestamp_visible = show_updated && meta.updated_at_ms > 0 && !actions_visible;
        let mut trailing = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .w(px(if show_updated { 68.0 } else { 22.0 }));
        if timestamp_visible {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_millis() as u64);
            trailing = trailing.child(
                div()
                    .text_ellipsis()
                    .overflow_hidden()
                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted)
                    .child(relative_session_time(locale, now_ms, meta.updated_at_ms)),
            );
        }

        if !renaming {
            let toggle_cb = actions.toggle_menu.clone();
            let toggle_id = id.clone();
            let toggle_place = place.to_owned();
            let action_label = SharedString::from(format!(
                "{}: {}",
                rail_label(locale, "Session actions", "会话操作", "會話操作"),
                meta.title
            ));
            trailing = trailing.child(
                Button::new(SharedString::from(format!("more-{}", meta.id.as_str())))
                    .small()
                    .ghost()
                    .tab_stop(true)
                    .w(px(22.))
                    .h(px(22.))
                    .icon(Icons::ellipsis(13., tokens.text_secondary))
                    .accessibility_label(action_label)
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        toggle_cb(toggle_id.clone(), toggle_place.clone(), window, cx);
                    }),
            );
        }
        line = line.child(trailing);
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
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.status_error),
                )
                .child(
                    Label::new(prompt.status)
                        .id(SharedString::from(format!(
                            "sidebar-dirty-status-{}",
                            meta.id.as_str()
                        )))
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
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
                .text_size(tokens.ui_text(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(
            Label::new(SharedString::from(format!("→ {}", record.base_branch)))
                .id(SharedString::from(format!("orphan-base-{short_id}")))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                .text_color(tokens.text_muted),
        );

    if let Some(prompt) = dirty {
        card = card.child(
            Label::new(SharedString::from(prompt.status.clone()))
                .id(SharedString::from(format!("orphan-dirty-{short_id}")))
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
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
    fn sidebar_sort_modes_choose_distinct_stable_orders() {
        assert_eq!(
            SidebarSort::from_setting(Some("unknown")),
            SidebarSort::Recent
        );
        assert_eq!(SidebarSort::from_setting(None), SidebarSort::Recent);
        let make = |id, title, created, updated| {
            serde_json::from_value::<SessionMeta>(serde_json::json!({
                "id":id,"title":title,"workspace":"project","primary_workspace":"project",
                "model":"qa","created_at_ms":created,"updated_at_ms":updated,"prompt_tokens":0,"completion_tokens":0,"archived":false
            }))
            .unwrap()
        };
        let a = make("s-a", "Zulu", 20, 30);
        let b = make("s-b", "Alpha", 10, 10);
        let c = make("s-c", "Beta", 30, 20);
        for (sort, first) in [
            (SidebarSort::Recent, "s-a"),
            (SidebarSort::Oldest, "s-b"),
            (SidebarSort::Name, "s-b"),
            (SidebarSort::Created, "s-c"),
        ] {
            let mut rows = vec![&a, &b, &c];
            sort.sort(&mut rows);
            assert_eq!(rows[0].id.as_str(), first);
        }
    }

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
