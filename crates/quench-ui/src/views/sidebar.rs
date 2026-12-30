//! Session rail: semantic navigation, grouped scrollable sessions/projects, and a fixed footer.

use super::controls::FocusVisibleButton as _;
use gpui_kit::prelude::FluentBuilder as _;
use quench_core::settings::SidebarModule;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::AnimationExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{Icon, Selectable as _};
use gpui_kit::{
    App, Entity, Focusable as _, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement, SharedString, StatefulInteractiveElement as _, Styled, Window, div,
    px,
};
use quench_core::{SessionId, SessionMeta, WorktreeRecord};

use crate::i18n::{self, Locale, TextKey, t};
use crate::icons::Icons;
use crate::state::{DirtyDeletePrompt, OrphanCleanupPrompt, SidebarStatus, WorkbenchState};
use crate::theme::{
    CARD_RADIUS, ITEM_RADIUS, SESSION_ROW_GAP, SIDEBAR_PX, SIDEBAR_WIDTH, TEXT_MICRO_PX,
    TEXT_SMALL_PX, TEXT_UI_PX, ThemeTokens,
};

/// Expanded width of the left session rail (re-exported for callers/tests).
pub const SIDEBAR_WIDTH_PX: f32 = SIDEBAR_WIDTH;

/// Longest branch label rendered in auxiliary helpers before ellipsis.
pub const MAX_BRANCH_CHARS: usize = 18;

/// Localized label of a sidebar status light.
pub fn sidebar_status_label(locale: Locale, status: SidebarStatus) -> &'static str {
    match status {
        SidebarStatus::Idle => i18n::t(locale, TextKey::StatusIdle),
        SidebarStatus::Completed => i18n::t(locale, TextKey::StatusCompleted),
        SidebarStatus::Running => i18n::t(locale, TextKey::StatusRunning),
        SidebarStatus::AwaitingApproval => i18n::t(locale, TextKey::StateAwaitingApproval),
        SidebarStatus::Error => i18n::t(locale, TextKey::StatusError),
    }
}

/// Only running and unread completion need a primary mark. Errors have their own diagnostic.
fn session_indicator(
    locale: Locale,
    status: SidebarStatus,
) -> Option<(IconName, SidebarStatus, &'static str)> {
    match status {
        SidebarStatus::Completed => Some((
            IconName::CircleCheck,
            status,
            sidebar_status_label(locale, status),
        )),
        SidebarStatus::AwaitingApproval => Some((
            IconName::Clock,
            status,
            sidebar_status_label(locale, status),
        )),
        SidebarStatus::Running => Some((
            IconName::LoaderCircle,
            SidebarStatus::Running,
            match locale {
                Locale::ZhCn => "正在运行",
                Locale::ZhTw => "正在執行",
                _ => sidebar_status_label(locale, SidebarStatus::Running),
            },
        )),
        SidebarStatus::Idle | SidebarStatus::Error => None,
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
type ProjectCallback = Rc<dyn Fn(PathBuf, &mut App)>;
type LoadMoreCallback = Rc<dyn Fn(PathBuf, &mut App)>;

/// Callback invoked by sidebar rows targeting a specific session.
pub type SessionCallback = Rc<dyn Fn(SessionId, &mut Window, &mut App)>;

/// Hover state callback for one session row (`true` on enter, `false` on leave).
pub type HoverCallback = Rc<dyn Fn(SessionId, bool, &mut Window, &mut App)>;

/// Callback invoked by an orphan-worktree row, addressed by its registry id.
pub type OrphanCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// Cleanup callback for an orphan row; `true` asks for a forced removal.
pub type OrphanCleanCallback = Rc<dyn Fn(String, bool, &mut Window, &mut App)>;

type ProjectRecord = quench_core::projects::ProjectRecord;

struct RailProject<'a> {
    workspace: &'a Path,
    record: Option<&'a ProjectRecord>,
    sessions: Vec<&'a SessionMeta>,
}

#[derive(Clone)]
struct CachedRailGroup {
    workspace: std::path::PathBuf,
    project_idx: Option<usize>,
    session_indices: Vec<usize>,
}

struct SidebarGroupCache {
    /// Last index stamp these groups were validated against.
    stamp: Option<crate::state::IndexStamp>,
    projects_len: usize,
    sessions_len: usize,
    data_sig: u64,
    active: Option<SessionId>,
    filter: String,
    show_archived: bool,
    groups: Vec<CachedRailGroup>,
}

fn sidebar_data_signature(projects: &[ProjectRecord], sessions: &[SessionMeta]) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    projects.len().hash(&mut hasher);
    for p in projects {
        p.path.hash(&mut hasher);
        p.name.hash(&mut hasher);
        p.archived.hash(&mut hasher);
        p.pinned.hash(&mut hasher);
    }
    sessions.len().hash(&mut hasher);
    for s in sessions {
        s.id.as_str().hash(&mut hasher);
        s.primary_workspace.hash(&mut hasher);
        s.archived.hash(&mut hasher);
        s.pinned.hash(&mut hasher);
        s.last_sent_at_ms().hash(&mut hasher);
        crate::state::is_main_conversation(s).hash(&mut hasher);
    }
    hasher.finish()
}

#[cfg(test)]
fn cached_rail_projects<'a>(
    cache: &'a mut Option<SidebarGroupCache>,
    projects: &'a [ProjectRecord],
    sessions: &'a [SessionMeta],
    active: Option<&SessionId>,
    filter: &str,
    show_archived: bool,
) -> Vec<RailProject<'a>> {
    stamped_rail_projects(
        cache,
        None,
        projects,
        sessions,
        active,
        filter,
        show_archived,
    )
}

/// Same projection, but an unchanged `stamp` skips hashing the whole history on a repaint.
fn stamped_rail_projects<'a>(
    cache: &'a mut Option<SidebarGroupCache>,
    stamp: Option<crate::state::IndexStamp>,
    projects: &'a [ProjectRecord],
    sessions: &'a [SessionMeta],
    active: Option<&SessionId>,
    filter: &str,
    show_archived: bool,
) -> Vec<RailProject<'a>> {
    let known = cache
        .as_ref()
        .filter(|c| stamp.is_some() && c.stamp == stamp)
        .map(|c| c.data_sig);
    let data_sig = known.unwrap_or_else(|| sidebar_data_signature(projects, sessions));
    let hit = cache.as_ref().is_some_and(|c| {
        c.projects_len == projects.len()
            && c.sessions_len == sessions.len()
            && c.data_sig == data_sig
            && c.active.as_ref() == active
            && c.show_archived == show_archived
            && c.filter == filter
    });
    if !hit {
        let project_pos: std::collections::HashMap<&Path, usize> = projects
            .iter()
            .enumerate()
            .map(|(i, p)| (p.path.as_path(), i))
            .collect();
        let session_pos: std::collections::HashMap<&str, usize> = sessions
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id.as_str(), i))
            .collect();
        let built = rail_projects(projects, sessions, active, filter, show_archived);
        let stored: Vec<CachedRailGroup> = built
            .into_iter()
            .map(|g| CachedRailGroup {
                workspace: g.workspace.to_path_buf(),
                project_idx: g
                    .record
                    .and_then(|r| project_pos.get(r.path.as_path()).copied()),
                session_indices: g
                    .sessions
                    .into_iter()
                    .filter_map(|s| session_pos.get(s.id.as_str()).copied())
                    .collect(),
            })
            .collect();
        *cache = Some(SidebarGroupCache {
            stamp,
            projects_len: projects.len(),
            sessions_len: sessions.len(),
            data_sig,
            active: active.cloned(),
            filter: filter.to_owned(),
            show_archived,
            groups: stored,
        });
    }
    if let Some(c) = cache.as_mut() {
        c.stamp = stamp;
    }
    cache
        .as_ref()
        .map(|c| {
            c.groups
                .iter()
                .map(|g| RailProject {
                    workspace: g
                        .project_idx
                        .and_then(|i| projects.get(i))
                        .map_or(g.workspace.as_path(), |r| r.path.as_path()),
                    record: g.project_idx.and_then(|i| projects.get(i)),
                    sessions: g
                        .session_indices
                        .iter()
                        .filter_map(|&i| sessions.get(i))
                        .collect(),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn rail_projects<'a>(
    projects: &'a [ProjectRecord],
    sessions: &'a [SessionMeta],
    active: Option<&SessionId>,
    filter: &str,
    show_archived: bool,
) -> Vec<RailProject<'a>> {
    let trimmed = filter.trim();
    let query = if trimmed.is_empty() {
        String::new()
    } else {
        trimmed.to_lowercase()
    };
    let query_path = if query.contains('\\') {
        query.replace('\\', "/")
    } else {
        query.clone()
    };
    let mut groups: BTreeMap<&Path, RailProject<'_>> = projects
        .iter()
        .map(|record| {
            let workspace = record.path.as_path();
            (
                workspace,
                RailProject {
                    workspace,
                    record: Some(record),
                    sessions: Vec::new(),
                },
            )
        })
        .collect();
    for session in sessions
        .iter()
        .filter(|meta| crate::state::is_main_conversation(meta))
    {
        let workspace = session.primary_workspace.as_path();
        let is_active = active == Some(&session.id);
        if session.archived && !show_archived && !is_active {
            continue;
        }
        let group = groups.entry(workspace).or_insert_with(|| RailProject {
            workspace,
            record: None,
            sessions: Vec::new(),
        });
        if !group.record.is_some_and(|record| record.archived) || show_archived || is_active {
            group.sessions.push(session);
        }
    }
    let mut groups: Vec<_> = groups
        .into_values()
        .filter(|project| {
            (!project.record.is_some_and(|record| record.archived)
                || show_archived
                || !project.sessions.is_empty())
                && (query.is_empty()
                    || project
                        .record
                        .is_some_and(|record| record.name.to_lowercase().contains(&query))
                    || project
                        .workspace
                        .to_string_lossy()
                        .to_lowercase()
                        .replace('\\', "/")
                        .contains(&query_path))
        })
        .collect();
    for project in &mut groups {
        project.sessions.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.last_sent_at_ms().cmp(&a.last_sent_at_ms()))
                .then_with(|| a.id.as_str().cmp(b.id.as_str()))
        });
    }
    groups.sort_by(|a, b| {
        let a_pinned = a.record.is_some_and(|r| r.pinned);
        let b_pinned = b.record.is_some_and(|r| r.pinned);
        let last_sent = |project: &RailProject<'_>| {
            project
                .sessions
                .first()
                .map(|session| session.last_sent_at_ms())
        };
        b_pinned
            .cmp(&a_pinned)
            .then_with(|| last_sent(b).cmp(&last_sent(a)))
            .then_with(|| a.workspace.cmp(b.workspace))
    });
    groups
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

type ArchiveVisibilityCallback = Rc<dyn Fn(&mut App)>;
type ProjectRenameCallback = Rc<dyn Fn(String, &mut App)>;
type ProjectTaskCallback = Rc<dyn Fn(std::path::PathBuf, &mut App)>;
type ProjectMenuCallback = Rc<dyn Fn(std::path::PathBuf, &mut Window, &mut App)>;
type ProjectFlagsCallback = Rc<dyn Fn(String, Option<bool>, Option<bool>, &mut App)>;
type SessionMenuCallback = Rc<dyn Fn(SessionId, String, &mut Window, &mut App)>;

/// Callbacks the sidebar reports user intents through.
#[derive(Clone)]
pub struct SidebarActions {
    pub(crate) load_more: LoadMoreCallback,
    pub(crate) toggle_archived: ArchiveVisibilityCallback,
    /// Top nav: start a new task/session in the active workspace.
    pub(crate) new_task: SidebarCallback,
    /// Top nav: open the standalone Scheduled Tasks page.
    pub(crate) open_scheduled_tasks: SidebarCallback,
    pub(crate) projects: SidebarCallback,
    pub(crate) manage_projects: SidebarCallback,
    pub(crate) project_menu: ProjectMenuCallback,
    pub(crate) dismiss_project_menu: ProjectMenuCallback,
    pub(crate) project_name_input: Entity<InputState>,
    pub(crate) rename_project: ProjectRenameCallback,
    pub(crate) project_flags: ProjectFlagsCallback,
    pub(crate) remove_project: ProjectRenameCallback,
    pub(crate) delete_workspace_sessions: ProjectMenuCallback,
    pub(crate) register_project: ProjectTaskCallback,
    pub(crate) updates: SidebarCallback,
    pub(crate) new_project_session: ProjectTaskCallback,
    pub(crate) new_project_worktree_session: ProjectTaskCallback,
    pub(crate) open_folder: ProjectTaskCallback,
    pub(crate) open_in_editor: ProjectTaskCallback,
    pub(crate) open_in_terminal: ProjectTaskCallback,
    /// Toggle a project group.
    pub project: ProjectCallback,
    /// Select a session.
    pub select: SessionCallback,
    /// Hover entered/left a row.
    pub hover: HoverCallback,
    /// Open or close the `⋯` overflow menu for one session.
    pub toggle_menu: SessionMenuCallback,
    /// Pin or unpin a session near the top of its project group.
    pub toggle_pin: SessionCallback,
    /// Export a session transcript to Markdown.
    pub export_markdown: SessionCallback,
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

/// Pixels kept mounted beyond each edge of the list. The offset is applied before the frame is
/// built, so this only has to cover estimate errors, not a frame of scrolling.
const RAIL_OVERSCAN: f32 = 120.;

/// What the list last measured. Off-screen groups and rows become spacers of these heights, so a
/// frame only builds what can be seen, however many projects and sessions exist.
#[derive(Default)]
struct RailExtents {
    /// Layout inputs the measurements belong to.
    key: Option<(u32, u32, crate::state::UiStyle)>,
    /// Outer height of one ordinary session row.
    row: std::cell::Cell<f32>,
    /// Height of each group, with the row count and fold state it was measured for.
    groups: std::cell::RefCell<std::collections::HashMap<PathBuf, (usize, bool, f32)>>,
}

impl RailExtents {
    fn begin(&mut self, key: (u32, u32, crate::state::UiStyle)) {
        if self.key != Some(key) {
            self.key = Some(key);
            self.row.set(0.);
            self.groups.borrow_mut().clear();
        }
    }

    fn row(&self) -> f32 {
        let measured = self.row.get();
        if measured > 0. { measured } else { 38. }
    }

    /// Measured height when it still applies, otherwise an estimate good enough to skip far groups.
    fn group(&self, workspace: &Path, shown: usize, folded: bool, more: bool) -> f32 {
        match self.groups.borrow().get(workspace) {
            Some(&(rows, was_folded, height)) if rows == shown && was_folded == folded => height,
            _ if folded => 34.,
            _ => 40. + shown as f32 * (self.row() + SESSION_ROW_GAP) + if more { 26. } else { 0. },
        }
    }
}

/// Rows of a group whose first row starts at `top` that intersect `visible`.
fn mounted_rows(
    top: f32,
    count: usize,
    pitch: f32,
    visible: &std::ops::Range<f32>,
) -> std::ops::Range<usize> {
    let at = |y: f32| (((y - top) / pitch).floor().max(0.) as usize).min(count);
    let first = at(visible.start);
    first..(at(visible.end) + 1).clamp(first, count.max(first))
}

/// Height of `rows` skipped rows including the gaps between them.
fn skipped_height(rows: usize, extent: f32) -> f32 {
    rows as f32 * extent + rows.saturating_sub(1) as f32 * SESSION_ROW_GAP
}

const SESSION_STATUS_SIZE: f32 = 16.;

fn sidebar_status_tooltip(
    label: &'static str,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyView {
    gpui_kit::component::tooltip::Tooltip::element(move |_, _| {
        div()
            .debug_selector(move || format!("sidebar-status-tip-{label}"))
            .child(label)
    })
    .build(window, cx)
}

/// A tiny view owns the display-frame invalidation; the conversation list itself
/// doesn't need to render at display frequency. Its identity follows the session.
#[derive(IntoElement)]
struct RunningGlyph {
    key: SharedString,
    color: Hsla,
}
struct RunningGlyphView {
    epoch: std::time::Instant,
    color: Hsla,
}

impl gpui_kit::RenderOnce for RunningGlyph {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let view = w.use_keyed_state(self.key, cx, |_, cx| RunningGlyphView {
            epoch: cx.background_executor().now(),
            color: self.color,
        });
        if view.read(cx).color != self.color {
            view.update(cx, |view, cx| {
                view.color = self.color;
                cx.notify();
            });
        }
        view
    }
}
impl gpui_kit::Render for RunningGlyphView {
    fn render(&mut self, _: &mut Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        let (epoch, color) = (self.epoch, self.color);
        gpui_kit::canvas(
            |_, _, _| (),
            move |bounds, (), w, cx| {
                if bounds.intersect(&w.content_mask().bounds).is_empty() {
                    return;
                }
                let elapsed = cx
                    .background_executor()
                    .now()
                    .saturating_duration_since(epoch);
                let moving = !cx.reduce_motion();
                let angle = if moving {
                    (elapsed.as_secs_f64() % 1.4 / 1.4) as f32 * std::f32::consts::TAU
                } else {
                    0.
                };
                let center = bounds.center();
                let scale = w.scale_factor();
                let matrix = gpui_kit::TransformationMatrix::unit()
                    .translate(center.scale(scale))
                    .rotate(gpui_kit::radians(angle))
                    .translate(center.scale(-scale));
                let _ = w.paint_svg(
                    bounds,
                    IconName::LoaderCircle.path(),
                    None,
                    matrix,
                    color,
                    cx,
                );
                if moving {
                    w.request_animation_frame();
                }
            },
        )
        .size(px(14.))
        .flex_none()
    }
}

/// Visible marks share a fixed footprint. Idle rows get the space back for their title.
fn session_status_badge(
    locale: Locale,
    id: &SessionId,
    status: SidebarStatus,
    animate: bool,
    tokens: &ThemeTokens,
) -> Option<impl IntoElement + use<>> {
    let (shape, primary, label) = session_indicator(locale, status)?;
    let color = sidebar_status_color(primary, tokens);
    let row_id = SharedString::from(format!("sidebar-status-{}", id.as_str()));
    let debug_id = row_id.clone();
    let glyph = if animate && status == SidebarStatus::Running {
        RunningGlyph {
            key: SharedString::from(format!("sidebar-spin-{}", id.as_str())),
            color,
        }
        .into_any_element()
    } else {
        Icon::new(shape)
            .size(px(14.))
            .text_color(color)
            .into_any_element()
    };
    Some(
        div()
            .id(row_id)
            .debug_selector(move || format!("{debug_id}-{label}"))
            .role(gpui_kit::Role::Image)
            .aria_label(label)
            .flex_none()
            .size(px(SESSION_STATUS_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .tooltip(move |w, cx| sidebar_status_tooltip(label, w, cx))
            .child(glyph),
    )
}

/// Only exceptional states need a second symbol; it never competes with the lifecycle icon.
fn session_diagnostic(
    locale: Locale,
    id: &SessionId,
    status: SidebarStatus,
    tokens: &ThemeTokens,
) -> Option<impl IntoElement + use<>> {
    let color = sidebar_status_color(status, tokens);
    let icon = match status {
        SidebarStatus::AwaitingApproval => Icons::alert(12., color),
        SidebarStatus::Error => Icons::close(12., color),
        _ => return None,
    };
    let label = sidebar_status_label(locale, status);
    let id = SharedString::from(format!("sidebar-diagnostic-{}", id.as_str()));
    let debug_id = id.clone();
    Some(
        div()
            .id(id)
            .debug_selector(move || format!("{debug_id}-{label}"))
            .role(gpui_kit::Role::Image)
            .aria_label(label)
            .flex_none()
            .flex()
            .items_center()
            .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(label).build(w, cx))
            .child(icon),
    )
}

fn section_header(label: impl Into<SharedString>, tokens: &ThemeTokens) -> impl IntoElement {
    let label = label.into();
    let steel = tokens.is_steel();
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(if steel { 8.0 } else { 0.0 }))
        .min_h(px(22.0))
        .w_full()
        .px(px(10.0))
        .pt(px(if steel { 12.0 } else { 10.0 }))
        .pb(px(if steel { 4.0 } else { 2.0 }))
        .child(
            Label::new(label.clone())
                .id(SharedString::from(format!("sidebar-sec-{label}")))
                .text_size(tokens.ui_text(if steel { 10.5 } else { TEXT_MICRO_PX }))
                .when(steel, |l| l.font_weight(FontWeight::BOLD))
                .text_color(tokens.text_muted),
        )
        .when(steel, |row| {
            row.child(div().flex_1().h(px(1.0)).bg(tokens.border))
        })
}

/// Renders the heading that introduces one repository's sessions.
#[allow(clippy::too_many_arguments)]
fn workspace_header(
    group: &RailProject<'_>,
    expansion: f32,
    folded: bool,
    compact: bool,
    workspace_missing: bool,
    locale: Locale,
    actions: &SidebarActions,
    tokens: &ThemeTokens,
) -> impl IntoElement + use<> {
    let workspace = group.workspace;
    let project = group.record;
    let toggle = actions.project.clone();
    let path = workspace.to_owned();
    let pinned_project = project.is_some_and(|p| p.pinned);
    let name = project.map(|p| p.name.clone()).unwrap_or_else(|| {
        workspace
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| workspace.display().to_string())
    });
    let toggle_label = SharedString::from(format!(
        "{}: {name}",
        if folded {
            rail_label(locale, "Expand project", "展开项目", "展開專案")
        } else {
            rail_label(locale, "Collapse project", "收起项目", "收合專案")
        }
    ));
    let ctx_workspace = workspace.to_owned();
    let ctx_project = project.cloned();
    let ctx_actions = actions.clone();
    let session_count = group.sessions.len();
    let archived = project.is_some_and(|p| p.archived);
    let icon_muted = tokens.text_secondary;
    let icon_accent = tokens.accent;
    let icon_danger = tokens.status_error;
    let hover_bg = tokens.tile_hover;
    let mist = tokens.is_mist();
    let row_h = if mist {
        26.
    } else if compact {
        28.
    } else {
        30.
    };
    div()
        .when(mist, |row| row.mt(px(13.)))
        .id(SharedString::from(format!(
            "sidebar-workspace-{}",
            workspace.display()
        )))
        .group("project-row")
        .flex()
        .items_center()
        .gap(px(2.))
        .min_w_0()
        .min_h(px(row_h))
        .w_full()
        .rounded(px(8.))
        .pr(px(2.))
        .hover(move |s| s.bg(hover_bg))
        .child(
            Button::new(SharedString::from(format!(
                "project-toggle:{}",
                workspace.display()
            )))
            .small()
            .ghost()
            .tab_stop(true)
            .flex_1()
            .min_w(px(0.))
            .h(px(row_h))
            .px(px(if mist {
                12.
            } else if compact {
                3.
            } else {
                6.
            }))
            .accessibility_label(toggle_label)
            .tooltip(SharedString::from(if workspace_missing {
                format!(
                    "{name} · {session_count} {} · {}\n{}\n{}",
                    rail_label(locale, "sessions", "个会话", "個工作階段"),
                    rail_label(locale, "Folder deleted", "目录已删除", "目錄已刪除"),
                    workspace.display(),
                    rail_label(
                        locale,
                        "View, export, or delete these sessions.",
                        "仅可查看、导出或删除该工作区的会话。",
                        "僅可檢視、匯出或刪除該工作區的會話。"
                    )
                )
            } else {
                format!(
                    "{name} · {session_count} {}\n{}",
                    rail_label(locale, "sessions", "个会话", "個工作階段"),
                    workspace.display()
                )
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .debug_selector({
                        let workspace = workspace.display().to_string();
                        move || format!("rail-project-toggle-{workspace}")
                    })
                    .gap(px(if compact { 4. } else { 6. }))
                    .w_full()
                    .min_w_0()
                    // Mist headings are plain captions; a chevron only marks a folded group.
                    .children((!mist || folded).then(|| {
                        Icons::chevron_right(11., tokens.text_muted)
                            .rotate(gpui_kit::radians(std::f32::consts::FRAC_PI_2 * expansion))
                    }))
                    .children((!mist || workspace_missing || archived).then(|| {
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(16.))
                            .child(if archived {
                                Icon::new(IconName::Archive)
                                    .size(px(13.))
                                    .text_color(tokens.text_muted)
                            } else if workspace_missing {
                                Icons::folder(14., tokens.status_error.opacity(0.75))
                            } else if compact && pinned_project {
                                Icons::pin(12., tokens.accent)
                            } else {
                                Icons::folder(
                                    14.,
                                    if pinned_project {
                                        tokens.accent
                                    } else {
                                        tokens.text_secondary
                                    },
                                )
                            })
                    }))
                    .child(
                        div()
                            .debug_selector({
                                let ws = workspace.display().to_string();
                                move || format!("rail-project-name-{ws}")
                            })
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(tokens.ui_text(TEXT_UI_PX))
                            .when(!mist, |name| name.font_weight(FontWeight::MEDIUM))
                            .when(mist, |name| name.text_size(tokens.ui_text(12.5)))
                            .text_color(if mist {
                                tokens.text_muted
                            } else if workspace_missing {
                                tokens.text_secondary
                            } else {
                                tokens.text_primary
                            })
                            .child(name),
                    )
                    .when(!compact && workspace_missing, |row| {
                        row.child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(crate::theme::PILL_RADIUS))
                                .bg(tokens.status_error.opacity(0.12))
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .text_color(tokens.status_error)
                                .child(rail_label(locale, "Missing", "已删除", "已刪除")),
                        )
                    })
                    .when(!compact && !mist && session_count > 0, |row| {
                        row.child(
                            div()
                                .flex_none()
                                .px(px(2.))
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted.opacity(0.72))
                                .child(session_count.to_string()),
                        )
                    })
                    .when(pinned_project && (!compact || archived), |row| {
                        row.child(Icons::pin(11., tokens.accent))
                    }),
            )
            .on_click(move |_, _, cx| toggle(path.clone(), cx))
            .keyboard_focus_ring(),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(1.))
                .opacity(0.0)
                .group_hover("project-row", |s| s.opacity(1.0))
                .in_focus(|s| s.opacity(1.0))
                .when(project.is_some(), |cluster| {
                    cluster.child({
                        let menu = actions.project_menu.clone();
                        let target = workspace.to_owned();
                        let label = rail_label(locale, "Project actions", "项目操作", "專案操作");
                        Button::new(SharedString::from(format!(
                            "project-more:{}",
                            workspace.display()
                        )))
                        .small()
                        .ghost()
                        .tab_stop(true)
                        .size(px(22.))
                        .rounded(px(6.))
                        .icon(Icons::ellipsis(13., tokens.text_secondary))
                        .accessibility_label(label)
                        .tooltip(label)
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            menu(target.clone(), window, cx);
                        })
                        .keyboard_focus_ring()
                    })
                })
                .when(!workspace_missing, |el| {
                    let create = actions.new_project_session.clone();
                    let target = workspace.to_owned();
                    let label = rail_label(
                        locale,
                        "New project session",
                        "新建项目会话",
                        "新增專案會話",
                    );
                    el.child(
                        Button::new(SharedString::from(format!(
                            "project-new:{}",
                            workspace.display()
                        )))
                        .small()
                        .ghost()
                        .tab_stop(true)
                        .size(px(22.))
                        .rounded(px(6.))
                        .icon(Icons::plus(13., tokens.text_secondary))
                        .accessibility_label(label)
                        .tooltip(label)
                        .on_click(move |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                            create(target.clone(), cx);
                        })
                        .keyboard_focus_ring(),
                    )
                }),
        )
        .context_menu(move |mut menu, _window, _cx| {
            let new_chat = ctx_actions.new_project_session.clone();
            let new_chat_ws = ctx_workspace.clone();
            let new_wt = ctx_actions.new_project_worktree_session.clone();
            let new_wt_ws = ctx_workspace.clone();
            let open_folder = ctx_actions.open_folder.clone();
            let open_folder_ws = ctx_workspace.clone();
            let open_editor = ctx_actions.open_in_editor.clone();
            let open_editor_ws = ctx_workspace.clone();
            let open_term = ctx_actions.open_in_terminal.clone();
            let open_term_ws = ctx_workspace.clone();
            let copy_path_str = ctx_workspace.to_string_lossy().into_owned();

            menu = menu
                .item(
                    PopupMenuItem::new(rail_label(locale, "New session", "新建会话", "新增會話"))
                        .icon(Icons::new_task(13., icon_muted))
                        .disabled(workspace_missing)
                        .on_click(move |_, _, cx| new_chat(new_chat_ws.clone(), cx)),
                )
                .item(
                    PopupMenuItem::new(rail_label(
                        locale,
                        "New worktree session",
                        "新建 Worktree 会话",
                        "新增 Worktree 會話",
                    ))
                    .icon(Icons::branch_plus(13., icon_muted))
                    .disabled(workspace_missing)
                    .on_click(move |_, _, cx| new_wt(new_wt_ws.clone(), cx)),
                )
                .separator()
                .item(
                    PopupMenuItem::new(rail_label(
                        locale,
                        "Open folder",
                        "打开文件夹",
                        "開啟資料夾",
                    ))
                    .icon(Icons::folder_open(13., icon_muted))
                    .disabled(workspace_missing)
                    .on_click(move |_, _, cx| open_folder(open_folder_ws.clone(), cx)),
                )
                .item(
                    PopupMenuItem::new(rail_label(
                        locale,
                        "Open in editor",
                        "在编辑器中打开",
                        "在編輯器中開啟",
                    ))
                    .icon(Icons::external_link(13., icon_muted))
                    .disabled(workspace_missing)
                    .on_click(move |_, _, cx| open_editor(open_editor_ws.clone(), cx)),
                )
                .item(
                    PopupMenuItem::new(rail_label(
                        locale,
                        "Open in terminal",
                        "在终端中打开",
                        "在終端機中開啟",
                    ))
                    .icon(Icons::terminal(13., icon_muted))
                    .disabled(workspace_missing)
                    .on_click(move |_, _, cx| open_term(open_term_ws.clone(), cx)),
                )
                .item(
                    PopupMenuItem::new(rail_label(locale, "Copy path", "复制路径", "複製路徑"))
                        .icon(Icons::copy(13., icon_muted))
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(gpui_kit::gpui::ClipboardItem::new_string(
                                copy_path_str.clone(),
                            ));
                        }),
                )
                .separator();

            if let Some(record) = ctx_project.clone() {
                let pin_cb = ctx_actions.project_flags.clone();
                let pin_id = record.id.clone();
                let pinned_now = record.pinned;
                let rename_menu_cb = ctx_actions.project_menu.clone();
                let rename_ws = ctx_workspace.clone();
                let manage_cb = ctx_actions.manage_projects.clone();
                let archive_cb = ctx_actions.project_flags.clone();
                let archive_id = record.id.clone();
                let archived_now = record.archived;
                let remove_cb = ctx_actions.remove_project.clone();
                let remove_id = record.id.clone();

                menu = menu
                    .item(
                        PopupMenuItem::new(if pinned_now {
                            rail_label(locale, "Unpin project", "取消置顶项目", "取消釘選專案")
                        } else {
                            rail_label(locale, "Pin project", "置顶项目", "釘選專案")
                        })
                        .icon(if pinned_now {
                            Icons::pin_off(13., icon_accent)
                        } else {
                            Icons::pin(13., icon_muted)
                        })
                        .on_click(move |_, _, cx| {
                            pin_cb(pin_id.clone(), None, Some(!pinned_now), cx);
                        }),
                    )
                    .item(
                        PopupMenuItem::new(rail_label(
                            locale,
                            "Rename project",
                            "重命名项目",
                            "重新命名專案",
                        ))
                        .icon(Icons::pencil(13., icon_muted))
                        .on_click(move |_, window, cx| {
                            rename_menu_cb(rename_ws.clone(), window, cx);
                        }),
                    )
                    .item(
                        PopupMenuItem::new(rail_label(
                            locale,
                            "Manage project",
                            "管理项目",
                            "管理專案",
                        ))
                        .icon(Icons::settings(13., icon_muted))
                        .on_click(move |_, window, cx| manage_cb(window, cx)),
                    )
                    .item(
                        PopupMenuItem::new(if archived_now {
                            rail_label(locale, "Restore project", "恢复项目", "還原專案")
                        } else {
                            rail_label(locale, "Archive project", "归档项目", "封存專案")
                        })
                        .icon(Icons::layers(13., icon_muted))
                        .on_click(move |_, _, cx| {
                            archive_cb(archive_id.clone(), Some(!archived_now), None, cx);
                        }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(rail_label(
                            locale,
                            "Remove from sidebar",
                            "从侧边栏移除",
                            "從側邊欄移除",
                        ))
                        .icon(Icons::trash(13., icon_danger))
                        .on_click(move |_, _, cx| remove_cb(remove_id.clone(), cx)),
                    );
            } else {
                let register_cb = ctx_actions.register_project.clone();
                let register_ws = ctx_workspace.clone();
                menu = menu.item(
                    PopupMenuItem::new(rail_label(
                        locale,
                        "Add to projects",
                        "添加到项目列表",
                        "加入到專案列表",
                    ))
                    .icon(Icons::plus(13., icon_muted))
                    .on_click(move |_, _, cx| register_cb(register_ws.clone(), cx)),
                );
            }
            let delete_ws_cb = ctx_actions.delete_workspace_sessions.clone();
            let delete_ws_path = ctx_workspace.clone();
            menu = menu.separator().item(
                PopupMenuItem::new(rail_label(
                    locale,
                    "Delete all workspace sessions",
                    "删除整个工作区的会话",
                    "刪除整個工作區的會話",
                ))
                .icon(Icons::trash(13., icon_danger))
                .on_click(move |_, window, cx| {
                    delete_ws_cb(delete_ws_path.clone(), window, cx);
                }),
            );
            menu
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
    let archive = actions.project_flags.clone();
    let archive_id = p.id.clone();
    let archived = p.archived;
    let pin = actions.project_flags.clone();
    let pin_id = p.id.clone();
    let pinned = p.pinned;
    let remove = actions.remove_project.clone();
    let remove_id = p.id.clone();
    let open_folder = actions.open_folder.clone();
    let open_folder_path = p.path.clone();
    let open_editor = actions.open_in_editor.clone();
    let open_editor_path = p.path.clone();
    let open_terminal = actions.open_in_terminal.clone();
    let open_terminal_path = p.path.clone();
    let dismiss_copy_name = actions.dismiss_project_menu.clone();
    let dismiss_copy_name_path = p.path.clone();
    let dismiss_copy_path = actions.dismiss_project_menu.clone();
    let dismiss_copy_path_owner = p.path.clone();
    let dismiss_manage = actions.dismiss_project_menu.clone();
    let dismiss_manage_path = p.path.clone();
    let dismiss_open_folder = actions.dismiss_project_menu.clone();
    let dismiss_open_folder_path = p.path.clone();
    let dismiss_open_editor = actions.dismiss_project_menu.clone();
    let dismiss_open_editor_path = p.path.clone();
    let dismiss_open_term = actions.dismiss_project_menu.clone();
    let dismiss_open_term_path = p.path.clone();
    let path = p.path.to_string_lossy().into_owned();
    let name = p.name.clone();
    let manage = actions.manage_projects.clone();
    let rename = actions.rename_project.clone();
    let rename_id = p.id.clone();
    div()
        .id(SharedString::from(format!("project-menu:{}", p.id)))
        .flex()
        .flex_col()
        .gap(px(4.))
        .mx(px(4.))
        .mb(px(4.))
        .p(px(8.))
        .rounded(px(8.))
        .bg(tokens.surface)
        .border_1()
        .border_color(tokens.border_subtle)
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
                .justify_start()
                .w_full()
                .min_w_0()
                .px(px(8.))
                .ghost()
                .tab_stop(true)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_start()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_primary)
                        .child(rail_label(
                            locale,
                            "Save project name",
                            "保存项目名称",
                            "儲存專案名稱",
                        )),
                )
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
        .child(div().w_full().h(px(1.)).my(px(2.)).bg(tokens.border_subtle))
        .child(
            Button::new("open-folder")
                .small()
                .justify_start()
                .w_full()
                .min_w_0()
                .px(px(8.))
                .ghost()
                .tab_stop(true)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_start()
                        .gap(px(8.))
                        .child(Icons::folder_open(13., tokens.text_secondary))
                        .child(
                            div()
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.text_secondary)
                                .child(rail_label(
                                    locale,
                                    "Open folder",
                                    "打开文件夹",
                                    "開啟資料夾",
                                )),
                        ),
                )
                .on_click(move |_, w, cx| {
                    open_folder(open_folder_path.clone(), cx);
                    dismiss_open_folder(dismiss_open_folder_path.clone(), w, cx);
                }),
        )
        .child(
            Button::new("open-editor")
                .small()
                .justify_start()
                .w_full()
                .min_w_0()
                .px(px(8.))
                .ghost()
                .tab_stop(true)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_start()
                        .gap(px(8.))
                        .child(Icons::external_link(13., tokens.text_secondary))
                        .child(
                            div()
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.text_secondary)
                                .child(rail_label(
                                    locale,
                                    "Open in editor",
                                    "在编辑器中打开",
                                    "在編輯器中開啟",
                                )),
                        ),
                )
                .on_click(move |_, w, cx| {
                    open_editor(open_editor_path.clone(), cx);
                    dismiss_open_editor(dismiss_open_editor_path.clone(), w, cx);
                }),
        )
        .child(
            Button::new("open-terminal")
                .small()
                .justify_start()
                .w_full()
                .min_w_0()
                .px(px(8.))
                .ghost()
                .tab_stop(true)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_start()
                        .gap(px(8.))
                        .child(Icons::terminal(13., tokens.text_secondary))
                        .child(
                            div()
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.text_secondary)
                                .child(rail_label(
                                    locale,
                                    "Open in terminal",
                                    "在终端中打开",
                                    "在終端機中開啟",
                                )),
                        ),
                )
                .on_click(move |_, w, cx| {
                    open_terminal(open_terminal_path.clone(), cx);
                    dismiss_open_term(dismiss_open_term_path.clone(), w, cx);
                }),
        )
        .child(div().w_full().h(px(1.)).my(px(2.)).bg(tokens.border_subtle))
        .child(
            Button::new("pin-project")
                .small()
                .justify_start()
                .w_full()
                .min_w_0()
                .px(px(8.))
                .ghost()
                .tab_stop(true)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_start()
                        .gap(px(8.))
                        .child(if pinned {
                            Icons::pin_off(13., tokens.accent)
                        } else {
                            Icons::pin(13., tokens.text_secondary)
                        })
                        .child(
                            div()
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.text_secondary)
                                .child(if pinned {
                                    rail_label(
                                        locale,
                                        "Unpin project",
                                        "取消置顶项目",
                                        "取消釘選專案",
                                    )
                                } else {
                                    rail_label(locale, "Pin project", "置顶项目", "釘選專案")
                                }),
                        ),
                )
                .on_click(move |_, _, cx| pin(pin_id.clone(), None, Some(!pinned), cx)),
        )
        .child(
            Button::new("manage")
                .small()
                .justify_start()
                .w_full()
                .min_w_0()
                .px(px(8.))
                .ghost()
                .tab_stop(true)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_start()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary)
                        .child(rail_label(locale, "Manage project", "管理项目", "管理專案")),
                )
                .on_click(move |_, w, cx| {
                    dismiss_manage(dismiss_manage_path.clone(), w, cx);
                    manage(w, cx);
                }),
        )
        .child(
            Button::new("archive")
                .small()
                .justify_start()
                .w_full()
                .min_w_0()
                .px(px(8.))
                .ghost()
                .tab_stop(true)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_start()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary)
                        .child(if archived {
                            rail_label(locale, "Restore project", "恢复项目", "還原專案")
                        } else {
                            rail_label(locale, "Archive project", "归档项目", "封存專案")
                        }),
                )
                .on_click(move |_, _, cx| archive(archive_id.clone(), Some(!archived), None, cx)),
        )
        .child(
            Button::new("copy-name")
                .small()
                .justify_start()
                .w_full()
                .min_w_0()
                .px(px(8.))
                .ghost()
                .tab_stop(true)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_start()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary)
                        .child(rail_label(
                            locale,
                            "Copy project name",
                            "复制项目名称",
                            "複製專案名稱",
                        )),
                )
                .on_click(move |_, w, cx| {
                    cx.write_to_clipboard(gpui_kit::gpui::ClipboardItem::new_string(name.clone()));
                    dismiss_copy_name(dismiss_copy_name_path.clone(), w, cx);
                }),
        )
        .child(
            Button::new("copy-path")
                .small()
                .justify_start()
                .w_full()
                .min_w_0()
                .px(px(8.))
                .ghost()
                .tab_stop(true)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_start()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary)
                        .child(rail_label(
                            locale,
                            "Copy project path",
                            "复制项目路径",
                            "複製專案路徑",
                        )),
                )
                .on_click(move |_, w, cx| {
                    cx.write_to_clipboard(gpui_kit::gpui::ClipboardItem::new_string(path.clone()));
                    dismiss_copy_path(dismiss_copy_path_owner.clone(), w, cx);
                }),
        )
        .child(div().w_full().h(px(1.)).my(px(2.)).bg(tokens.border_subtle))
        .child(
            Button::new("remove-project")
                .small()
                .justify_start()
                .w_full()
                .min_w_0()
                .px(px(8.))
                .ghost()
                .tab_stop(true)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_start()
                        .gap(px(8.))
                        .child(Icons::trash(13., tokens.status_error))
                        .child(
                            div()
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.status_error)
                                .child(rail_label(
                                    locale,
                                    "Remove from sidebar",
                                    "从侧边栏移除",
                                    "從側邊欄移除",
                                )),
                        ),
                )
                .on_click(move |_, _, cx| remove(remove_id.clone(), cx)),
        )
        .relative()
        .with_animation(
            SharedString::from(format!("project-menu-in-{}", p.id)),
            crate::motion::pop_in(),
            |el, progress| {
                el.top(px(crate::motion::slide_down(progress, 4.0)))
                    .opacity(crate::motion::settle_opacity(progress))
            },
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
        .h(px(30.))
        .px(px(8.))
        .rounded(px(7.))
        .child(
            div()
                .flex()
                .w_full()
                .min_w(px(0.))
                .items_center()
                .gap(px(8.))
                .child(Icon::new(icon).size(px(14.)).text_color(tokens.text_muted))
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

#[allow(clippy::too_many_arguments)]
pub fn render(
    workbench: &WorkbenchState,
    _active_model: &str,
    rename_input: Entity<InputState>,
    filter_input: Entity<InputState>,
    actions: SidebarActions,
    tokens: &ThemeTokens,
    rail_width: f32,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let locale = workbench.locale;
    let visible = |module| workbench.settings.sidebar_module_visible(module);
    let show_archived = workbench.settings.sidebar_show_archived.unwrap_or(false);
    let active = workbench.active_session_id.clone();
    let renaming = workbench.renaming_session.clone();
    let menu_session = workbench.session_menu.clone();
    let dirty = workbench.dirty_delete_prompt.clone();
    let group_cache = window
        .use_keyed_state("sidebar-rail-groups", cx, |_, _| {
            std::rc::Rc::new(std::cell::RefCell::new(None::<SidebarGroupCache>))
        })
        .read(cx)
        .clone();
    let mut group_cache_guard = group_cache.borrow_mut();
    let groups = stamped_rail_projects(
        &mut group_cache_guard,
        Some(workbench.index_stamp()),
        &workbench.projects,
        &workbench.sessions,
        active.as_ref(),
        &workbench.sidebar_filter,
        show_archived,
    );

    let session_list_scroll = window
        .use_keyed_state("sidebar-session-list-scroll", cx, |_, _| {
            gpui_kit::ScrollHandle::new()
        })
        .read(cx)
        .clone();
    let mut list = div()
        .id("session-list")
        .track_scroll(&session_list_scroll)
        .flex()
        .flex_col()
        .gap(px(SESSION_ROW_GAP))
        .size_full()
        .overflow_y_scroll();

    // Track already-seen session IDs so initial launch never animates historical rows,
    // while a freshly created session row (e.g. clicking New Task) glides smoothly into place.
    #[derive(Default)]
    struct SeenSessions {
        initialized: bool,
        last_len: usize,
        last_sig: u64,
        seen: std::collections::HashSet<SessionId>,
        fresh: std::collections::HashMap<SessionId, std::time::Instant>,
    }
    let seen_state = window.use_keyed_state("sidebar-seen-sessions", cx, |_, _| {
        std::rc::Rc::new(std::cell::RefCell::new(SeenSessions::default()))
    });
    let sessions_sig = {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let mut h = DefaultHasher::new();
        workbench.sessions.len().hash(&mut h);
        if let Some(first) = workbench.sessions.first() {
            first.id.as_str().hash(&mut h);
        }
        if let Some(last) = workbench.sessions.last() {
            last.id.as_str().hash(&mut h);
        }
        h.finish()
    };
    let fresh_session_ids: std::collections::HashSet<SessionId> = {
        let now = std::time::Instant::now();
        let mut tracker = seen_state.read(cx).borrow_mut();
        if !tracker.fresh.is_empty() {
            tracker.fresh.retain(|_, at| {
                now.saturating_duration_since(*at) < std::time::Duration::from_millis(1500)
            });
        }
        if !tracker.initialized {
            tracker.initialized = true;
            tracker.last_len = workbench.sessions.len();
            tracker.last_sig = sessions_sig;
            for meta in &workbench.sessions {
                tracker.seen.insert(meta.id.clone());
            }
        } else if tracker.last_len != workbench.sessions.len() || tracker.last_sig != sessions_sig {
            tracker.last_len = workbench.sessions.len();
            tracker.last_sig = sessions_sig;
            for meta in &workbench.sessions {
                if tracker.seen.insert(meta.id.clone()) {
                    tracker.fresh.insert(meta.id.clone(), now);
                }
            }
        }
        if tracker.fresh.is_empty() {
            std::collections::HashSet::new()
        } else {
            tracker.fresh.keys().cloned().collect()
        }
    };
    let reduce_motion = cx.reduce_motion();

    // Turning off decorative running indicators leaves the static state readable.
    let animate_running = !reduce_motion
        && workbench
            .settings
            .sidebar_running_indicators
            .unwrap_or(true);
    let extents = window
        .use_keyed_state("sidebar-rail-extents", cx, |_, _| {
            std::rc::Rc::new(std::cell::RefCell::new(RailExtents::default()))
        })
        .read(cx)
        .clone();
    extents.borrow_mut().begin((
        rail_width.to_bits(),
        tokens.ui_font_scale.to_bits(),
        tokens.style,
    ));
    let viewport = {
        let known = f32::from(session_list_scroll.bounds().size.height);
        if known > 0. {
            known
        } else {
            f32::from(window.viewport_size().height)
        }
    };
    let scrolled = -f32::from(session_list_scroll.offset().y);
    let on_screen = scrolled - RAIL_OVERSCAN..scrolled + viewport + RAIL_OVERSCAN;
    let render_rows = |rows: &[&SessionMeta], place: &str, mounted: std::ops::Range<usize>| {
        let extent = extents.borrow().row();
        let mut body = div()
            .id(SharedString::from(place.to_owned()))
            .flex()
            .flex_col()
            .w_full()
            .gap(px(SESSION_ROW_GAP))
            .when(mounted.start > 0, |body| {
                body.child(div().h(px(skipped_height(mounted.start, extent))))
            });
        for (position, meta) in rows[mounted.clone()].iter().enumerate() {
            let row_view = RowView {
                row_height: session_row_height(rail_width),
                stack_metadata: stack_metadata(rail_width, tokens.ui_font_scale),
                active: active.as_ref() == Some(&meta.id),
                steps: tokens
                    .is_mist()
                    .then(|| workbench.states.get(&meta.id))
                    .flatten()
                    .and_then(|state| super::mist::progress(&state.todos)),
                animate_running,
                show_updated: workbench
                    .settings
                    .sidebar_session_timestamps
                    .unwrap_or(false),
                status: workbench.session_status_for_meta(meta),
                renaming: renaming.as_ref() == Some(&meta.id)
                    && workbench.sidebar_menu_place.as_deref() == Some(place),
                menu_open: menu_session.as_ref() == Some(&meta.id)
                    && workbench.sidebar_menu_place.as_deref() == Some(place),
                dirty: dirty
                    .as_ref()
                    .filter(|prompt| prompt.session_id == meta.id)
                    .cloned(),
            };
            let row_el = session_row(
                locale,
                meta,
                place,
                row_view,
                rename_input.clone(),
                &actions,
                tokens,
            );
            let child: gpui_kit::AnyElement =
                if !reduce_motion && fresh_session_ids.contains(&meta.id) {
                    let accent = tokens.accent;
                    div()
                        .relative()
                        .w_full()
                        .rounded(px(7.))
                        .child(row_el)
                        .with_animation(
                            SharedString::from(format!(
                                "sidebar-session-in-{place}-{}",
                                meta.id.as_str()
                            )),
                            crate::motion::enter(crate::motion::MESSAGE_SEND_MS),
                            move |el, p| {
                                let glow = crate::motion::send_bubble_glow(p);
                                el.top(px(crate::motion::slide_down(p, 10.0)))
                                    .opacity(crate::motion::disclosure_opacity(p))
                                    .bg(accent.opacity(0.18 * glow))
                            },
                        )
                        .into_any_element()
                } else {
                    row_el.into_any_element()
                };
            let ordinary =
                position == 0 && renaming.is_none() && menu_session.is_none() && dirty.is_none();
            body = body.child(if ordinary {
                let extents = extents.clone();
                div()
                    .relative()
                    .w_full()
                    .child(child)
                    .child(
                        gpui_kit::canvas(
                            move |bounds, _, _| {
                                extents.borrow().row.set(f32::from(bounds.size.height));
                            },
                            |_, (), _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .into_any_element()
            } else {
                child
            });
        }
        let after = rows.len() - mounted.end;
        body.when(after > 0, |body| {
            body.child(div().h(px(skipped_height(after, extent))))
        })
    };

    let page_size = workbench.settings.recent_session_page_size();
    let searching = !workbench.sidebar_filter.trim().is_empty();
    {
        let projects = actions.projects.clone();
        let toggle = actions.toggle_archived.clone();
        let archive_label = if show_archived {
            rail_label(locale, "Hide archived", "隐藏已归档", "隱藏已封存")
        } else {
            rail_label(locale, "Show archived", "显示已归档", "顯示已封存")
        };
        let add_project_label = rail_label(locale, "Add project", "添加项目", "新增專案");
        list = list.when(!tokens.is_mist(), |list| {
            list.child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(if tokens.is_steel() { 8.0 } else { 0.0 }))
                    .px(px(6.))
                    .pt(px(8.))
                    .pb(px(3.))
                    .child(
                        Label::new(rail_label(locale, "Projects", "项目", "專案"))
                            .id("sidebar-sec-projects")
                            .text_size(tokens.ui_text(if tokens.is_steel() {
                                10.5
                            } else {
                                TEXT_MICRO_PX
                            }))
                            .font_weight(if tokens.is_steel() {
                                FontWeight::BOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(tokens.text_muted),
                    )
                    .when(tokens.is_steel(), |row| {
                        row.child(div().flex_1().h(px(1.0)).bg(tokens.border))
                    })
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                Button::new("show-archived")
                                    .xsmall()
                                    .ghost()
                                    .w(px(22.0))
                                    .h(px(22.0))
                                    .rounded(px(6.0))
                                    .tab_stop(true)
                                    .icon(Icon::new(IconName::Archive).size(px(13.0)).text_color(
                                        if show_archived {
                                            tokens.accent
                                        } else {
                                            tokens.text_muted
                                        },
                                    ))
                                    .tooltip(archive_label)
                                    .accessibility_label(archive_label)
                                    .selected(show_archived)
                                    .on_click(move |_, _, cx| toggle(cx))
                                    .keyboard_focus_ring(),
                            )
                            .child(
                                Button::new("sidebar-project-add")
                                    .xsmall()
                                    .ghost()
                                    .w(px(22.0))
                                    .h(px(22.0))
                                    .rounded(px(6.0))
                                    .tab_stop(true)
                                    .icon(Icons::folder_plus(13.0, tokens.text_secondary))
                                    .tooltip(add_project_label)
                                    .accessibility_label(add_project_label)
                                    .on_click(move |_, window, cx| projects(window, cx))
                                    .keyboard_focus_ring(),
                            ),
                    ),
            )
        });
        // Content offset of the next group, and the height of the skipped run before it.
        let mut cursor = if tokens.is_mist() { 0. } else { 34. };
        let mut skipped = 0.;
        for group in &groups {
            let folded = workbench
                .settings
                .collapsed_projects
                .iter()
                .any(|p| p == group.workspace);
            let shown = if folded {
                0
            } else {
                let pages = workbench
                    .sidebar_recent_pages
                    .get(group.workspace)
                    .copied()
                    .unwrap_or(1);
                group.sessions.len().min(page_size.saturating_mul(pages))
            };
            let height = extents.borrow().group(
                group.workspace,
                shown,
                folded,
                group.sessions.len() > page_size,
            );
            // A row or heading being edited stays mounted wherever it is.
            let pinned = workbench.sidebar_project_menu.as_deref() == Some(group.workspace)
                || [renaming.as_ref(), menu_session.as_ref()]
                    .into_iter()
                    .flatten()
                    .chain(dirty.as_ref().map(|prompt| &prompt.session_id))
                    .any(|id| group.sessions.iter().any(|meta| &meta.id == id));
            let group_top = cursor;
            cursor += height + SESSION_ROW_GAP;
            if !pinned && (cursor < on_screen.start || group_top > on_screen.end) {
                skipped += height + if skipped > 0. { SESSION_ROW_GAP } else { 0. };
                continue;
            }
            if skipped > 0. {
                list = list.child(div().flex_none().h(px(skipped)));
                skipped = 0.;
            }
            let mut block = div()
                .relative()
                .flex_none()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(SESSION_ROW_GAP));
            let group_motion = crate::motion::DisclosureMotion::sample(
                gpui_kit::ElementId::Name(
                    format!("sidebar-project-disc:{}", group.workspace.display()).into(),
                ),
                !folded,
                crate::motion::DISCLOSURE_MS,
                window,
                cx,
            );
            let header = workspace_header(
                group,
                group_motion.fraction,
                folded,
                rail_width < 304. * tokens.ui_font_scale.max(1.),
                workbench.missing_workspaces.contains(group.workspace),
                locale,
                &actions,
                tokens,
            );
            if workbench.sidebar_project_menu.as_deref() == Some(group.workspace)
                && let Some(project) = group.record
            {
                let close = actions.dismiss_project_menu.clone();
                let owner = group.workspace.to_owned();
                // Capture outside mouse-down even when the target stops bubbling.
                // Keep both the owner trigger and the editable inline panel inside.
                block = block.child(
                    div()
                        .id(SharedString::from(format!(
                            "project-menu-owner:{}",
                            project.id
                        )))
                        .on_mouse_down_out(move |_, window, cx| close(owner.clone(), window, cx))
                        .child(header)
                        .child(project_menu(
                            project,
                            locale,
                            &actions,
                            workbench.project_feedback.as_ref(),
                            tokens,
                        )),
                );
            } else {
                block = block.child(header);
            }
            let section = (!folded).then(|| {
                let rows = &group.sessions;
                let pages = workbench
                    .sidebar_recent_pages
                    .get(group.workspace)
                    .copied()
                    .unwrap_or(1);
                let limit = page_size.saturating_mul(pages);
                let expanded_more = pages > 1;
                let place = format!("sidebar-project:{}", group.workspace.display());
                let mut container = div()
                    .min_w_0()
                    .when(!tokens.is_mist(), |rows| {
                        rows.ml(px(if rail_width >= 240. { 11. } else { 4. }))
                            .border_l_1()
                            .border_color(tokens.border_subtle.opacity(0.45))
                            .pl(px(if rail_width >= 240. { 6. } else { 2. }))
                    })
                    .flex()
                    .flex_col()
                    .pb(px(4.))
                    .child({
                        let rows = &rows[..rows.len().min(limit)];
                        let mounted = if pinned {
                            0..rows.len()
                        } else {
                            mounted_rows(
                                group_top + 32.,
                                rows.len(),
                                extents.borrow().row() + SESSION_ROW_GAP,
                                &on_screen,
                            )
                        };
                        render_rows(rows, &place, mounted)
                    });
                if rows.len() > page_size {
                    let callback = actions.load_more.clone();
                    let workspace = group.workspace.to_path_buf();
                    let remaining = rows.len().saturating_sub(limit);
                    let label = if expanded_more && remaining == 0 {
                        match locale {
                            Locale::ZhCn => "收起会话".to_string(),
                            Locale::ZhTw => "收合會話".to_string(),
                            _ => "Show less".to_string(),
                        }
                    } else {
                        match locale {
                            Locale::ZhCn => format!("展开其余 {remaining} 个会话"),
                            Locale::ZhTw => format!("展開其餘 {remaining} 個會話"),
                            _ => format!("Show {remaining} more"),
                        }
                    };
                    let icon = if expanded_more && remaining == 0 {
                        Icons::chevron_up(12., tokens.text_muted)
                    } else {
                        Icons::chevron_down(12., tokens.text_muted)
                    };
                    container = container.child(
                        Button::new(SharedString::from(format!(
                            "sidebar-load-more:{}",
                            workspace.display()
                        )))
                        .small()
                        .ghost()
                        .tab_stop(true)
                        .w_full()
                        .px(px(8.))
                        .h(px(26.))
                        .rounded(px(7.))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_start()
                                .gap(px(5.))
                                .child(icon)
                                .child(
                                    div()
                                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                        .text_color(tokens.text_muted)
                                        .child(label),
                                ),
                        )
                        .on_click(move |_, _, cx| callback(workspace.clone(), cx))
                        .keyboard_focus_ring(),
                    );
                }
                container.into_any_element()
            });
            let settled = !group_motion.moving && !pinned;
            let owner = group.workspace.to_path_buf();
            let measured = extents.clone();
            list = list.child(
                block
                    .children(group_motion.body(section, 0.0, None, 0.0))
                    .child(
                        gpui_kit::canvas(
                            move |bounds, _, _| {
                                if settled {
                                    let height = f32::from(bounds.size.height);
                                    measured
                                        .borrow()
                                        .groups
                                        .borrow_mut()
                                        .insert(owner, (shown, folded, height));
                                }
                            },
                            |_, (), _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    ),
            );
        }
        if skipped > 0. {
            list = list.child(div().flex_none().h(px(skipped)));
        }
        if groups.is_empty() {
            if searching {
                list = list.child(
                    div()
                        .debug_selector(|| "rail-search-empty".into())
                        .px(px(8.))
                        .py(px(16.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(Icons::search(14., tokens.text_muted))
                        .child(
                            Label::new(t(locale, TextKey::NoMatchingProjects))
                                .id("sidebar-no-projects")
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.text_muted),
                        ),
                );
            } else {
                let add_project = actions.projects.clone();
                let add_cta =
                    rail_label(locale, "Add local project", "添加本地项目", "新增本地專案");
                list = list.child(
                    div()
                        .debug_selector(|| "rail-empty-projects".into())
                        .mx(px(4.))
                        .mt(px(4.))
                        .p(px(12.))
                        .rounded(px(8.))
                        .bg(tokens.tile)
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(Icons::folder(15., tokens.text_secondary))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                        .text_color(tokens.text_secondary)
                                        .child(
                                            Label::new(t(locale, TextKey::NoProjectsInSidebar))
                                                .id("sidebar-no-projects"),
                                        ),
                                ),
                        )
                        .child(
                            Button::new("sidebar-empty-add-project")
                                .small()
                                .ghost()
                                .tab_stop(true)
                                .min_w_0()
                                .h(px(30.))
                                .px(px(8.))
                                .rounded(px(6.))
                                .bg(tokens.surface)
                                .accessibility_label(add_cta)
                                .child(
                                    div()
                                        .debug_selector(|| "rail-empty-add-cta".into())
                                        .flex()
                                        .min_w_0()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(Icons::folder_plus(13., tokens.accent))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                                .text_color(tokens.text_primary)
                                                .child(add_cta),
                                        ),
                                )
                                .on_click(move |_, window, cx| add_project(window, cx))
                                .keyboard_focus_ring(),
                        ),
                );
            }
        }
    }

    let open_settings = actions.open_settings.clone();
    let new_task_action = actions.new_task.clone();
    let open_scheduled_action = actions.open_scheduled_tasks.clone();
    let scheduled_active = workbench.scheduled_page_open;
    let enabled_scheduled = workbench
        .scheduled_tasks
        .iter()
        .filter(|task| task.enabled)
        .count();
    let scheduled_label = rail_label(locale, "Scheduled tasks", "定时任务", "定時任務");
    // Native buttons give mouse, keyboard, and assistive navigation the same action.
    let steel = tokens.is_steel();
    let mist = tokens.is_mist();
    let destination = |id: &'static str,
                       label: &'static str,
                       icon: gpui_kit::AnyElement,
                       emphasized: bool,
                       selected: bool,
                       count: usize| {
        let steel_primary = steel && emphasized && !selected;
        Button::new(id)
            .small()
            .when(steel_primary, |b| b.primary())
            .when(!steel_primary, |b| b.ghost())
            .tab_stop(true)
            .w_full()
            .min_w_0()
            .h(px(if steel_primary {
                36.
            } else if mist && emphasized {
                38.
            } else if emphasized {
                32.
            } else {
                30.
            }))
            .px(px(if steel_primary || mist { 11. } else { 9. }))
            .rounded(px(if steel_primary || mist { 10. } else { 8. }))
            .accessibility_label(label)
            .selected(selected)
            .when(steel_primary, |b| b.shadow(tokens.shadow_card()))
            .when(emphasized && !selected && mist, |b| {
                b.bg(tokens.canvas).shadow(tokens.shadow_pane())
            })
            .when(emphasized && !selected && !steel_primary && !mist, |b| {
                b.bg(tokens.surface.opacity(0.75))
                    .border_1()
                    .border_color(tokens.border_subtle.opacity(0.8))
            })
            .when(selected, |b| {
                if tokens.is_steel() {
                    b.relative().bg(tokens.active).child(
                        div()
                            .absolute()
                            .left_0()
                            .top(px(6.))
                            .bottom(px(6.))
                            .w(px(3.))
                            .rounded(px(2.))
                            .bg(tokens.accent),
                    )
                } else {
                    b.bg(tokens.accent_tint)
                        .border_1()
                        .border_color(tokens.accent.opacity(0.22))
                }
            })
            .child(
                div()
                    .debug_selector(move || id.into())
                    .flex()
                    .w_full()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .size(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(tokens.ui_text(TEXT_UI_PX))
                            .text_color(if steel_primary {
                                tokens.accent_fg
                            } else if emphasized || selected {
                                tokens.text_primary
                            } else {
                                tokens.text_secondary
                            })
                            .when(steel_primary, |l| l.font_weight(FontWeight::BOLD))
                            .when(!steel_primary && (emphasized || selected), |l| {
                                l.font_weight(if mist {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                            })
                            .child(label),
                    )
                    .when(steel_primary, |r| {
                        r.child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(5.))
                                .border_1()
                                .border_color(tokens.accent_fg.opacity(0.28))
                                .text_size(tokens.ui_text(10.0))
                                .text_color(tokens.accent_fg.opacity(0.85))
                                .child("Ctrl+N"),
                        )
                    })
                    .when(count > 0, |r| {
                        r.child(
                            div()
                                .flex_none()
                                .px(px(if steel { 7. } else { 5.5 }))
                                .py(px(1.))
                                .rounded(px(999.))
                                .bg(if steel {
                                    tokens.accent
                                } else {
                                    tokens.tile_deep
                                })
                                .when(steel, |b| b.font_weight(FontWeight::BOLD))
                                .text_color(if steel {
                                    tokens.accent_fg
                                } else {
                                    tokens.text_secondary
                                })
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .child(count.to_string()),
                        )
                    }),
            )
    };
    let top_nav = div()
        .flex_none()
        .w_full()
        .when(mist, |nav| nav.pl(px(2.)).pr(px(12.)).pb(px(6.)))
        .when(!mist, |nav| nav.px(px(8.)).pt(px(8.)).pb(px(4.)))
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            destination(
                "sidebar-nav-new-task",
                new_task_label(locale),
                if mist {
                    Icons::plus(16., tokens.text_primary)
                } else {
                    Icons::new_task(
                        15.,
                        if steel {
                            tokens.accent_fg
                        } else {
                            tokens.accent
                        },
                    )
                }
                .into_any_element(),
                true,
                false,
                0,
            )
            .on_click(move |_, window, cx| new_task_action(window, cx))
            .keyboard_focus_ring(),
        )
        // Mist keeps scheduled tasks and settings on the icon rail.
        .children((!mist).then(|| {
            destination(
                "sidebar-nav-scheduled",
                scheduled_label,
                Icons::clock(
                    15.,
                    if scheduled_active {
                        tokens.accent
                    } else {
                        tokens.text_muted
                    },
                )
                .into_any_element(),
                false,
                scheduled_active,
                enabled_scheduled,
            )
            .on_click(move |_, window, cx| open_scheduled_action(window, cx))
            .keyboard_focus_ring()
        }));
    let filter_focused = window.last_input_was_keyboard()
        && filter_input.read(cx).focus_handle(cx).is_focused(window);
    let filter_focus_t = gpui_kit::base::motion::transition(
        ("sidebar-filter", "focus"),
        if filter_focused { 1.0_f32 } else { 0.0_f32 },
        crate::motion::focus_transition(),
        window,
        cx,
    );
    let filter_border = gpui_kit::base::animation::Lerp::lerp(
        &if steel {
            tokens.border
        } else {
            tokens.border_subtle.opacity(0.65)
        },
        &if steel {
            tokens.border_focus
        } else {
            tokens.border_focus.opacity(0.6)
        },
        filter_focus_t,
    );
    let has_filter_text = !workbench.sidebar_filter.is_empty();
    let clear_filter_input = filter_input.clone();

    div()
        .flex_none()
        .flex()
        .flex_col()
        .w(px(rail_width))
        .h_full()
        .bg(tokens.workbench_rail())
        .group("mist-sidebar")
        .when(!tokens.is_mist(), |rail| rail.border_r_1())
        .border_color(if steel {
            tokens.border
        } else {
            tokens.border_subtle
        })
        .child(top_nav)
        .child(
            div()
                .flex_none()
                .w_full()
                .px(px(8.))
                .pt(px(2.))
                .pb(px(6.))
                // Search lives in the caption row; an active filter always stays visible.
                .when(mist && !has_filter_text, |field| field.hidden())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .debug_selector(|| "rail-search-field".into())
                        .gap(px(6.))
                        .h(px(30.))
                        .pl(px(9.0))
                        .pr(px(if has_filter_text { 3.0 } else { 8.0 }))
                        .rounded(px(if steel { 9. } else { 8. }))
                        .bg(if steel {
                            tokens.surface
                        } else {
                            tokens.inset_control_surface()
                        })
                        .border_1()
                        .border_color(filter_border)
                        .child(Icons::search(
                            13.0,
                            if filter_focused {
                                tokens.accent
                            } else {
                                tokens.text_muted
                            },
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(Input::new(&filter_input).small().appearance(false)),
                        )
                        .when(has_filter_text, |bar| {
                            bar.child(
                                Button::new("sidebar-filter-clear")
                                    .xsmall()
                                    .ghost()
                                    .w(px(22.0))
                                    .h(px(22.0))
                                    .rounded(px(6.0))
                                    .icon(Icons::close(11.0, tokens.text_muted))
                                    .tooltip(rail_label(
                                        locale,
                                        "Clear filter",
                                        "清空筛选",
                                        "清除篩選",
                                    ))
                                    .accessibility_label(rail_label(
                                        locale,
                                        "Clear filter",
                                        "清空筛选",
                                        "清除篩選",
                                    ))
                                    .on_click(move |_, window, cx| {
                                        clear_filter_input.update(cx, |input, cx| {
                                            input.set_value("", window, cx);
                                            cx.emit(gpui_kit::component::input::InputEvent::Change);
                                        });
                                    }),
                            )
                        }),
                ),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .when(mist, |pane| pane.pl(px(2.)).pr(px(12.)))
                .when(!mist, |pane| pane.px(px(8.0)))
                .pb(px(6.0))
                .child(list)
                .child(crate::motion::smooth_wheel_overlay(
                    "sidebar-session-list-wheel",
                    &session_list_scroll,
                    None,
                    window,
                    cx,
                )),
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
                .py(px(6.))
                .when(!tokens.is_mist(), |footer| footer.border_t_1())
                // Housekeeping stays out of sight until the pointer or focus is in the sidebar.
                .when(mist, |footer| {
                    footer
                        .opacity(0.)
                        .group_hover("mist-sidebar", |footer| footer.opacity(1.))
                        .in_focus(|footer| footer.opacity(1.))
                })
                .border_color(tokens.border_subtle)
                .children(mist.then(|| {
                    let projects = actions.projects.clone();
                    let toggle = actions.toggle_archived.clone();
                    let archive = if show_archived {
                        rail_label(locale, "Hide archived", "隐藏已归档", "隱藏已封存")
                    } else {
                        rail_label(locale, "Show archived", "显示已归档", "顯示已封存")
                    };
                    let add = rail_label(locale, "Add project", "添加项目", "新增專案");
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .child(
                            Button::new("mist-add-project")
                                .small()
                                .ghost()
                                .tab_stop(true)
                                .size(px(28.))
                                .rounded(px(8.))
                                .icon(Icons::folder_plus(15., tokens.text_muted))
                                .tooltip(add)
                                .accessibility_label(add)
                                .on_click(move |_, window, cx| projects(window, cx))
                                .keyboard_focus_ring(),
                        )
                        .child(
                            Button::new("mist-show-archived")
                                .small()
                                .ghost()
                                .tab_stop(true)
                                .size(px(28.))
                                .rounded(px(8.))
                                .icon(Icon::new(IconName::Archive).size(px(15.)).text_color(
                                    if show_archived {
                                        tokens.accent
                                    } else {
                                        tokens.text_muted
                                    },
                                ))
                                .tooltip(archive)
                                .accessibility_label(archive)
                                .selected(show_archived)
                                .on_click(move |_, _, cx| toggle(cx))
                                .keyboard_focus_ring(),
                        )
                }))
                .children((!mist).then(|| {
                    navigation_button(
                        "sidebar-settings-footer",
                        t(locale, TextKey::Settings),
                        IconName::Settings,
                        tokens,
                    )
                    .selected(workbench.settings_open)
                    .flex_1()
                    .on_click(move |_, window, cx| open_settings(window, cx))
                    .keyboard_focus_ring()
                }))
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(2.0))
                        // Mist announces updates on the icon rail and never shows a version.
                        .when(!mist && visible(SidebarModule::Version), |bar| {
                            bar.child(render_version_badge(
                                locale, workbench, &actions, tokens, cx,
                            ))
                        }),
                ),
        )
}

/// Tooltip and readiness of a verified pending update, for the Mist rail.
pub(crate) fn pending_update(locale: Locale, workbench: &WorkbenchState) -> Option<(String, bool)> {
    let notice = sidebar_update_notice(workbench)?;
    Some((format_sidebar_update_tooltip(locale, &notice), notice.ready))
}

struct SidebarUpdateNotice {
    version: String,
    ready: bool,
    downloading: bool,
    percent: Option<u8>,
}

fn sidebar_update_notice(workbench: &WorkbenchState) -> Option<SidebarUpdateNotice> {
    let release = workbench
        .latest_release
        .as_ref()
        .filter(|rel| rel.verified_metadata && rel.has_update)?;
    let ready = workbench
        .staged_update
        .as_ref()
        .is_some_and(|(asset, _)| workbench.is_current_update(asset));
    let downloading = workbench.downloading_update;
    let percent = if downloading {
        workbench
            .update_download_bytes
            .and_then(|(done, total)| (total > 0).then(|| ((done * 100) / total).min(100) as u8))
    } else {
        None
    };
    let raw = release.tag_name.trim();
    let version = if raw.starts_with('v') || raw.starts_with('V') {
        raw.to_owned()
    } else {
        format!("v{raw}")
    };
    Some(SidebarUpdateNotice {
        version,
        ready,
        downloading,
        percent,
    })
}

fn format_sidebar_update_tooltip(locale: Locale, notice: &SidebarUpdateNotice) -> String {
    let version = &notice.version;
    if notice.ready {
        match locale {
            Locale::ZhCn => format!("新版本 {version} 已就绪，点击安装"),
            Locale::ZhTw => format!("新版本 {version} 已就緒，點擊安裝"),
            Locale::Ja => format!("新バージョン {version} の準備完了。クリックしてインストール"),
            Locale::Ko => format!("새 버전 {version} 준비 완료 — 클릭하여 설치"),
            Locale::De => format!("Update {version} bereit — zum Installieren klicken"),
            Locale::Es => format!("Actualización {version} lista — haz clic para instalar"),
            Locale::Fr => format!("Mise à jour {version} prête — cliquez pour installer"),
            Locale::PtBr => format!("Atualização {version} pronta — clique para instalar"),
            Locale::En => format!("Update {version} ready — click to install"),
        }
    } else if notice.downloading {
        let pct = notice
            .percent
            .map(|p| format!(" · {p}%"))
            .unwrap_or_default();
        match locale {
            Locale::ZhCn => format!("正在下载新版本 {version}{pct}，点击查看"),
            Locale::ZhTw => format!("正在下載新版本 {version}{pct}，點擊查看"),
            Locale::Ja => format!("新バージョン {version} をダウンロード中{pct}"),
            Locale::Ko => format!("새 버전 {version} 다운로드 중{pct}"),
            Locale::De => format!("Update {version} wird heruntergeladen{pct}"),
            Locale::Es => format!("Descargando actualización {version}{pct}"),
            Locale::Fr => format!("Téléchargement de {version}{pct}"),
            Locale::PtBr => format!("Baixando atualização {version}{pct}"),
            Locale::En => format!("Downloading update {version}{pct}"),
        }
    } else {
        match locale {
            Locale::ZhCn => format!("发现新版本 {version}，点击查看并更新"),
            Locale::ZhTw => format!("發現新版本 {version}，點擊查看並更新"),
            Locale::Ja => format!("新しいバージョン {version} が利用可能です。クリックして更新"),
            Locale::Ko => format!("새 버전 {version} 사용 가능 — 클릭하여 업데이트"),
            Locale::De => format!("Neue Version {version} verfügbar — zum Aktualisieren klicken"),
            Locale::Es => format!("Nueva versión {version} disponible — haz clic para actualizar"),
            Locale::Fr => {
                format!("Nouvelle version {version} disponible — cliquez pour mettre à jour")
            }
            Locale::PtBr => format!("Nova versão {version} disponível — clique para atualizar"),
            Locale::En => format!("New version {version} available — click to update"),
        }
    }
}

fn render_version_badge(
    locale: Locale,
    workbench: &WorkbenchState,
    actions: &SidebarActions,
    tokens: &ThemeTokens,
    cx: &App,
) -> impl IntoElement {
    let updates = actions.updates.clone();
    let notice = sidebar_update_notice(workbench);
    let (label, tooltip, content) = if let Some(notice) = notice {
        let tone = if notice.ready {
            tokens.status_ok
        } else {
            tokens.accent
        };
        let tooltip = format_sidebar_update_tooltip(locale, &notice);
        // Static on purpose: an update can stay pending for days, and a breathing dot would redraw
        // the whole window at the display rate for all of them.
        let dot = div()
            .debug_selector(|| "rail-update-dot".into())
            .size(px(6.))
            .rounded_full()
            .flex_shrink_0()
            .bg(tone);
        let pill = div()
            .debug_selector(|| "rail-version-label".into())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .px(px(6.))
            .py(px(2.))
            .rounded(px(6.))
            .bg(tone.opacity(0.14))
            .border_1()
            .border_color(tone.opacity(0.34))
            .text_size(tokens.ui_text(TEXT_MICRO_PX))
            .text_color(tone)
            .child(dot)
            .child(concat!("v", env!("CARGO_PKG_VERSION")))
            .child(
                div()
                    .text_color(tone)
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("↑"),
            );
        let element = if cx.reduce_motion() {
            pill.into_any_element()
        } else {
            pill.with_animation(
                SharedString::from(format!("sidebar-update-pill-{}", notice.version)),
                crate::motion::pop_in(),
                |el, p| el.opacity(crate::motion::settle_opacity(p)),
            )
            .into_any_element()
        };
        (tooltip.clone(), tooltip, element)
    } else {
        (
            concat!("v", env!("CARGO_PKG_VERSION")).to_owned(),
            t(locale, TextKey::SettingsInfo).to_owned(),
            div()
                .debug_selector(|| "rail-version-label".into())
                .px(px(if tokens.is_steel() { 8. } else { 5. }))
                .py(px(1.))
                .rounded(px(if tokens.is_steel() { 999. } else { 5. }))
                .when(tokens.is_steel(), |el| {
                    el.border_1().border_color(tokens.border)
                })
                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                .text_color(tokens.text_muted.opacity(0.82))
                .child(concat!("v", env!("CARGO_PKG_VERSION")))
                .into_any_element(),
        )
    };

    Button::new("sidebar-version-badge")
        .accessibility_label(label)
        .child(content)
        .xsmall()
        .ghost()
        .tab_stop(true)
        .tooltip(tooltip)
        .on_click(move |_, window, cx| updates(window, cx))
        .keyboard_focus_ring()
}

struct RowView {
    row_height: f32,
    stack_metadata: bool,
    active: bool,
    /// Finished and total checklist steps, when the session is loaded and has a checklist.
    steps: Option<(usize, usize)>,
    animate_running: bool,
    show_updated: bool,
    status: SidebarStatus,
    renaming: bool,
    menu_open: bool,
    dirty: Option<DirtyDeletePrompt>,
}

const SESSION_ACTION_SIZE: f32 = 22.;
const SESSION_ACTION_INSET: f32 = 8.;
fn stack_metadata(rail_width: f32, font_scale: f32) -> bool {
    rail_width < 280. * font_scale.max(1.)
}

fn session_row_height(rail_width: f32) -> f32 {
    if rail_width < 240. { 34. } else { 38. }
}

fn session_menu_width(font_scale: f32) -> f32 {
    (164. * font_scale.max(1.)).min(248.)
}

fn session_menu_item(
    id: SharedString,
    icon: gpui_kit::component::Icon,
    label: &'static str,
    fg: Hsla,
    font_scale: f32,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    Button::new(id)
        .small()
        .ghost()
        .tab_stop(true)
        .accessibility_label(label)
        .w_full()
        .h(px(27. * font_scale.max(1.)))
        .px(px(8.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_start()
                .w_full()
                .min_w_0()
                .gap(px(8.))
                .text_color(fg)
                .text_size(px(TEXT_UI_PX * font_scale))
                .child(icon)
                .child(
                    div()
                        .text_ellipsis()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(label),
                ),
        )
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .keyboard_focus_ring()
}

/// Trailing text of a Mist row: what needs you, then progress, then when it was last used.
fn mist_row_label(
    locale: Locale,
    meta: &SessionMeta,
    status: SidebarStatus,
    steps: Option<(usize, usize)>,
    tokens: &ThemeTokens,
) -> (SharedString, Hsla) {
    match (status, steps) {
        (SidebarStatus::AwaitingApproval, _) => (
            rail_label(locale, "Needs you", "等你处理", "等你處理").into(),
            tokens.status_approval,
        ),
        (SidebarStatus::Running, Some((done, total))) => {
            (format!("{done}/{total}").into(), tokens.text_muted)
        }
        (SidebarStatus::Running, None) => (
            rail_label(locale, "Running", "运行中", "執行中").into(),
            tokens.text_muted,
        ),
        (SidebarStatus::Error, _) => (
            rail_label(locale, "Failed", "出错", "出錯").into(),
            tokens.status_error,
        ),
        _ => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_millis() as u64);
            let age = super::mist::age_label(locale, now, meta.last_sent_at_ms(), false);
            (age.into(), tokens.text_muted)
        }
    }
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
        row_height,
        stack_metadata,
        active,
        steps,
        status,
        renaming,
        menu_open,
        dirty,
        animate_running,
        show_updated,
    } = row_view;
    // In a narrow rail timestamps belong below the title, not in a fixed
    // 68-pixel trailing column that leaves little or no title to read.
    let last_sent = meta.last_sent_at_ms();
    let time = (show_updated && last_sent > 0 && !renaming).then(|| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64);
        relative_session_time(locale, now, last_sent)
    });
    let mist = tokens.is_mist();
    let time = if mist { None } else { time };
    let text_height = TEXT_UI_PX * tokens.ui_font_scale * 1.5;
    let stacked_time = stack_metadata && time.is_some();
    let row_height = if mist { 35. } else { row_height }.max(
        text_height
            + 8.
            + if stacked_time {
                TEXT_MICRO_PX * tokens.ui_font_scale * 1.5
            } else {
                0.
            },
    );
    let id = meta.id.clone();
    let pinned_now = meta.pinned;
    let archived_now = meta.archived;
    let session_dir = meta
        .worktree_path
        .clone()
        .unwrap_or_else(|| meta.workspace.clone());

    let background = if status == SidebarStatus::AwaitingApproval && !mist {
        tokens.status_approval.opacity(0.12)
    } else if active {
        if tokens.is_steel() || tokens.is_mist() {
            tokens.active
        } else {
            tokens.accent_tint
        }
    } else if menu_open {
        tokens.tile_hover
    } else {
        tokens.sidebar
    };
    let active_border = if active && !tokens.is_steel() && !tokens.is_mist() {
        tokens.accent.opacity(0.20)
    } else {
        tokens.sidebar.opacity(0.)
    };
    let hover_bg = if active || status == SidebarStatus::AwaitingApproval {
        background
    } else {
        tokens.tile_hover
    };
    let focus_bg = if active || status == SidebarStatus::AwaitingApproval {
        background
    } else {
        tokens.tile_deep
    };
    let focus_border = tokens.border_focus;
    let select = actions.select.clone();
    let select_id = id.clone();
    let dbl_rename = actions.start_rename.clone();
    let dbl_rename_id = id.clone();
    let mut row = div()
        .id(SharedString::from(format!("session-{}", meta.id.as_str())))
        .relative()
        .role(gpui_kit::Role::Group)
        .aria_label({
            let mut label = crate::i18n::session_title(locale, &meta.title).to_string();
            if let Some((_, _, primary)) = session_indicator(locale, status) {
                label.push_str(" · ");
                label.push_str(primary);
            }
            if matches!(
                status,
                SidebarStatus::Error | SidebarStatus::AwaitingApproval
            ) {
                label.push_str(" · ");
                label.push_str(sidebar_status_label(locale, status));
            }
            label
        })
        .group("sidebar-row")
        .flex()
        .flex_col()
        .gap(px(4.0))
        .w_full()
        .rounded(px(if mist { 9. } else { 7. }))
        .bg(background)
        .border_1()
        .border_color(active_border)
        .focusable()
        .tab_stop(true)
        .hover(move |s| s.bg(hover_bg))
        .focus_visible(move |s| s.bg(focus_bg).border_color(focus_border))
        .active(move |s| s.opacity(0.84))
        .cursor_pointer()
        .on_click(move |event, window, cx| {
            if !renaming && event.click_count() >= 2 {
                dbl_rename(dbl_rename_id.clone(), window, cx);
            } else {
                select(select_id.clone(), window, cx);
            }
        })
        .when(!mist, |row| {
            row.child(super::nav_motion::RowMark {
                key: format!("session-mark-{}", meta.id.as_str()).into(),
                selected: active,
                color: tokens.accent,
                center_y: row_height * 0.5,
            })
        });

    let mut line = div()
        .debug_selector(|| format!("rail-session-line-{}", meta.id.as_str()))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(if mist { 10. } else { 8. }))
        .w_full()
        .h(px(row_height))
        .pl(px(if mist { 11. } else { 12. }))
        .pr(px(if mist { 11. } else { 6. }))
        .overflow_hidden();
    line = if mist {
        let untouched = meta.last_user_message_at_ms == 0
            && crate::i18n::session_title(locale, &meta.title) != meta.title.as_str();
        line.child(super::mist::session_mark(status, steps, untouched, tokens))
    } else {
        line.children(session_status_badge(
            locale,
            &meta.id,
            status,
            animate_running,
            tokens,
        ))
    };

    if renaming {
        line = line.children(session_diagnostic(locale, &meta.id, status, tokens));
        let commit = actions.commit_rename.clone();
        let commit_id = id.clone();
        let cancel = actions.cancel_rename.clone();
        line = line.child(
            div()
                .id(SharedString::from(format!(
                    "session-rename-wrap-{}",
                    meta.id.as_str()
                )))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .flex_1()
                .min_w(px(0.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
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
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            commit(commit_id.clone(), window, cx);
                        }),
                )
                .child(
                    Button::new("cancel-rename")
                        .icon(Icons::close(13.0, tokens.text_muted))
                        .small()
                        .ghost()
                        .w(px(22.0))
                        .h(px(22.0))
                        .tooltip(t(locale, TextKey::CancelRenameTip))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            cancel(window, cx);
                        }),
                ),
        );
    } else {
        let title_color = if archived_now && !active {
            tokens.text_muted
        } else if active || status == SidebarStatus::Completed {
            tokens.text_primary
        } else {
            tokens.text_secondary
        };
        line = line.child(
            div()
                .id(SharedString::from(format!(
                    "session-title-preview-{}",
                    meta.id.as_str()
                )))
                .debug_selector({
                    let id = meta.id.clone();
                    move || format!("session-title-preview-{}", id.as_str())
                })
                .flex_1()
                .flex()
                .flex_col()
                .justify_center()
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
                    .text_size(tokens.ui_text(if mist { 13.5 } else { TEXT_UI_PX }))
                    .text_color(title_color)
                    .when(active, |label| {
                        label.font_weight(if mist {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                    }),
                )
                .when(stacked_time, |title| {
                    title.child(
                        div()
                            .debug_selector({
                                let id = meta.id.clone();
                                move || format!("rail-time-stacked-{id}")
                            })
                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                            .line_height(tokens.ui_text(TEXT_MICRO_PX * 1.45))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(tokens.text_muted)
                            .child(time.clone().unwrap_or_default()),
                    )
                }),
        );

        if !mist {
            line = line.children(session_diagnostic(locale, &meta.id, status, tokens));
        }
        if pinned_now {
            line = line.child(Icons::pin(11.0, tokens.accent));
        }
        if meta.worktree_branch.is_some() {
            line = line.child(Icons::branch(12.0, tokens.text_muted));
        }
        let inline_time = time.filter(|_| !stacked_time);
        let mist_label = mist.then(|| mist_row_label(locale, meta, status, steps, tokens));
        let mut trailing = div()
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(4.0))
            .when(mist, |slot| {
                slot.min_w(px(SESSION_ACTION_SIZE))
                    .h(px(SESSION_ACTION_SIZE))
            })
            .when(!mist, |slot| {
                slot.w(px(if inline_time.is_some() {
                    68. * tokens.ui_font_scale.max(1.)
                } else {
                    SESSION_ACTION_SIZE
                }))
            })
            .children(mist_label.map(|(label, ink)| {
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                    .text_color(ink)
                    .when(menu_open, |label| label.opacity(0.))
                    .group_hover("sidebar-row", |label| label.opacity(0.))
                    .child(label)
            }));
        if let Some(time) = inline_time {
            trailing = trailing.child(
                div()
                    .debug_selector({
                        let id = meta.id.clone();
                        move || format!("rail-time-inline-{id}")
                    })
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted)
                    .child(time),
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
            let always_show_more = (active && !mist) || menu_open;
            trailing = trailing.child(
                div()
                    .id(SharedString::from(format!(
                        "session-action-hit-{}",
                        meta.id.as_str()
                    )))
                    .flex_none()
                    // The menu takes the label's place on hover instead of reserving a column.
                    .when(mist, |el| el.absolute().right_0().top_0())
                    .focusable()
                    .tab_stop(false)
                    .when(!always_show_more, |el| {
                        el.opacity(0.0)
                            .group_hover("sidebar-row", |s| s.opacity(1.0))
                            .in_focus(|s| s.opacity(1.))
                    })
                    // Let a second click toggle closed rather than let the
                    // root dismiss on mouse-down and then reopen on click.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new(SharedString::from(format!("more-{}", meta.id.as_str())))
                            .small()
                            .ghost()
                            .tab_stop(true)
                            .w(px(SESSION_ACTION_SIZE))
                            .h(px(SESSION_ACTION_SIZE))
                            .when(menu_open, |button| button.bg(tokens.active))
                            .icon(Icons::ellipsis(13., tokens.text_secondary))
                            .accessibility_label(action_label)
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                toggle_cb(toggle_id.clone(), toggle_place.clone(), window, cx);
                            })
                            .keyboard_focus_ring(),
                    ),
            );
        }
        line = line.child(trailing);
    }

    row = row.child(line);

    if menu_open && !renaming {
        let start = actions.start_rename.clone();
        let start_id = id.clone();
        let pin_cb = actions.toggle_pin.clone();
        let pin_id = id.clone();
        let fork_cb = actions.fork.clone();
        let fork_id = id.clone();
        let open_folder = actions.open_folder.clone();
        let open_folder_dir = session_dir.clone();
        let open_editor = actions.open_in_editor.clone();
        let open_editor_dir = session_dir.clone();
        let open_term = actions.open_in_terminal.clone();
        let open_term_dir = session_dir.clone();
        let export_cb = actions.export_markdown.clone();
        let export_id = id.clone();
        let archive_cb = actions.toggle_archive.clone();
        let archive_id = id.clone();
        let delete = actions.delete.clone();
        let delete_id = id.clone();
        let scale = tokens.ui_font_scale;

        row = row.relative().child(
            div()
                .absolute()
                .right(px(SESSION_ACTION_INSET))
                .top(px((row_height - SESSION_ACTION_SIZE) / 2.))
                .w(px(SESSION_ACTION_SIZE))
                .h(px(SESSION_ACTION_SIZE))
                .child(
                    gpui_kit::deferred(
                        gpui_kit::anchored()
                            .position_mode(gpui_kit::AnchoredPositionMode::Local)
                            .anchor(gpui_kit::Anchor::TopRight)
                            .attach(
                                gpui_kit::Bounds::new(
                                    gpui_kit::point(px(0.), px(0.)),
                                    gpui_kit::size(
                                        px(SESSION_ACTION_SIZE),
                                        px(SESSION_ACTION_SIZE),
                                    ),
                                ),
                                gpui_kit::Anchor::BottomRight,
                            )
                            .offset(gpui_kit::point(px(0.), px(5.)))
                            .snap_to_window()
                            .child(
                                div()
                                    .w(px(session_menu_width(scale)))
                                    .occlude()
                                    .id(SharedString::from(format!(
                                        "session-menu-{}",
                                        meta.id.as_str()
                                    )))
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.))
                                    .p(px(4.))
                                    .rounded(px(10.))
                                    .bg(tokens.surface)
                                    .border_1()
                                    .border_color(tokens.border_subtle)
                                    .shadow(tokens.shadow_popover())
                                    .child(
                                        div()
                                            .px(px(7.))
                                            .pt(px(4.))
                                            .pb(px(5.))
                                            .min_w_0()
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .text_color(tokens.text_secondary)
                                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                            .child(
                                                crate::i18n::session_title(locale, &meta.title)
                                                    .to_string(),
                                            ),
                                    )
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(|_, _, cx| cx.stop_propagation())
                                    .child(session_menu_item(
                                        SharedString::from(format!(
                                            "menu-rename-{}",
                                            meta.id.as_str()
                                        )),
                                        Icons::pencil(13.0, tokens.text_secondary),
                                        t(locale, TextKey::RenameChatTip),
                                        tokens.text_primary,
                                        scale,
                                        move |window, cx| start(start_id.clone(), window, cx),
                                    ))
                                    .child(session_menu_item(
                                        SharedString::from(format!(
                                            "menu-pin-{}",
                                            meta.id.as_str()
                                        )),
                                        if pinned_now {
                                            Icons::pin_off(13.0, tokens.accent)
                                        } else {
                                            Icons::pin(13.0, tokens.text_secondary)
                                        },
                                        if pinned_now {
                                            rail_label(locale, "Unpin", "取消置顶", "取消釘選")
                                        } else {
                                            rail_label(locale, "Pin", "置顶会话", "釘選會話")
                                        },
                                        tokens.text_primary,
                                        scale,
                                        move |window, cx| pin_cb(pin_id.clone(), window, cx),
                                    ))
                                    .child(session_menu_item(
                                        SharedString::from(format!(
                                            "menu-fork-{}",
                                            meta.id.as_str()
                                        )),
                                        Icons::branch_plus(13.0, tokens.text_secondary),
                                        t(locale, TextKey::ForkChatTip),
                                        tokens.text_primary,
                                        scale,
                                        move |window, cx| fork_cb(fork_id.clone(), window, cx),
                                    ))
                                    .child(
                                        div()
                                            .w_full()
                                            .h(px(1.0))
                                            .my(px(2.0))
                                            .bg(tokens.border_subtle),
                                    )
                                    .child(session_menu_item(
                                        SharedString::from(format!(
                                            "menu-folder-{}",
                                            meta.id.as_str()
                                        )),
                                        Icons::folder_open(13.0, tokens.text_secondary),
                                        rail_label(
                                            locale,
                                            "Open folder",
                                            "打开文件夹",
                                            "開啟資料夾",
                                        ),
                                        tokens.text_primary,
                                        scale,
                                        move |_, cx| open_folder(open_folder_dir.clone(), cx),
                                    ))
                                    .child(session_menu_item(
                                        SharedString::from(format!(
                                            "menu-editor-{}",
                                            meta.id.as_str()
                                        )),
                                        Icons::external_link(13.0, tokens.text_secondary),
                                        rail_label(
                                            locale,
                                            "Open in editor",
                                            "在编辑器中打开",
                                            "在編輯器中開啟",
                                        ),
                                        tokens.text_primary,
                                        scale,
                                        move |_, cx| open_editor(open_editor_dir.clone(), cx),
                                    ))
                                    .child(session_menu_item(
                                        SharedString::from(format!(
                                            "menu-term-{}",
                                            meta.id.as_str()
                                        )),
                                        Icons::terminal(13.0, tokens.text_secondary),
                                        rail_label(
                                            locale,
                                            "Open in terminal",
                                            "在终端中打开",
                                            "在終端機中開啟",
                                        ),
                                        tokens.text_primary,
                                        scale,
                                        move |_, cx| open_term(open_term_dir.clone(), cx),
                                    ))
                                    .child(session_menu_item(
                                        SharedString::from(format!(
                                            "menu-export-{}",
                                            meta.id.as_str()
                                        )),
                                        Icons::download(13.0, tokens.text_secondary),
                                        rail_label(
                                            locale,
                                            "Export Markdown",
                                            "导出 Markdown",
                                            "匯出 Markdown",
                                        ),
                                        tokens.text_primary,
                                        scale,
                                        move |window, cx| export_cb(export_id.clone(), window, cx),
                                    ))
                                    .child(
                                        div()
                                            .w_full()
                                            .h(px(1.0))
                                            .my(px(2.0))
                                            .bg(tokens.border_subtle),
                                    )
                                    .child(session_menu_item(
                                        SharedString::from(format!(
                                            "menu-archive-{}",
                                            meta.id.as_str()
                                        )),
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
                                        scale,
                                        move |window, cx| {
                                            archive_cb(archive_id.clone(), window, cx)
                                        },
                                    ))
                                    .child(session_menu_item(
                                        SharedString::from(format!(
                                            "menu-delete-{}",
                                            meta.id.as_str()
                                        )),
                                        Icons::trash(13.0, tokens.status_error),
                                        t(locale, TextKey::DeleteChatTip),
                                        tokens.status_error,
                                        scale,
                                        move |window, cx| delete(delete_id.clone(), window, cx),
                                    ))
                                    .relative()
                                    .with_animation(
                                        SharedString::from(format!(
                                            "session-menu-in-{}",
                                            meta.id.as_str()
                                        )),
                                        crate::motion::pop_in(),
                                        |el, p| {
                                            el.top(px(crate::motion::slide_down(p, 4.0)))
                                                .opacity(crate::motion::settle_opacity(p))
                                        },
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
                .id(SharedString::from(format!(
                    "session-dirty-wrap-{}",
                    meta.id.as_str()
                )))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .w_full()
                .p(px(8.0))
                .rounded(px(CARD_RADIUS))
                .bg(tokens.surface)
                .border_1()
                .border_color(tokens.status_error.opacity(0.36))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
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
                        .flex_wrap()
                        .gap_2()
                        .child(
                            Button::new("force-delete")
                                .label(t(locale, TextKey::ForceDelete))
                                .small()
                                .danger()
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    force(force_id.clone(), window, cx);
                                }),
                        )
                        .child(
                            Button::new("cancel-delete")
                                .label(t(locale, TextKey::Cancel))
                                .small()
                                .ghost()
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    cancel(window, cx);
                                }),
                        ),
                )
                .relative()
                .with_animation(
                    SharedString::from(format!("dirty-prompt-in-{}", meta.id.as_str())),
                    crate::motion::pop_in(),
                    |el, progress| {
                        el.top(px(crate::motion::slide_down(progress, 4.0)))
                            .opacity(crate::motion::settle_opacity(progress))
                    },
                ),
        );
    }

    let ctx_actions = actions.clone();
    let ctx_id = id.clone();
    let ctx_dir = session_dir;
    let icon_muted = tokens.text_secondary;
    let icon_accent = tokens.accent;
    let icon_danger = tokens.status_error;
    row.context_menu(move |menu, _window, _cx| {
        let start = ctx_actions.start_rename.clone();
        let start_id = ctx_id.clone();
        let pin_cb = ctx_actions.toggle_pin.clone();
        let pin_id = ctx_id.clone();
        let fork_cb = ctx_actions.fork.clone();
        let fork_id = ctx_id.clone();
        let open_folder = ctx_actions.open_folder.clone();
        let open_folder_dir = ctx_dir.clone();
        let open_editor = ctx_actions.open_in_editor.clone();
        let open_editor_dir = ctx_dir.clone();
        let open_term = ctx_actions.open_in_terminal.clone();
        let open_term_dir = ctx_dir.clone();
        let copy_path_str = ctx_dir.to_string_lossy().into_owned();
        let export_cb = ctx_actions.export_markdown.clone();
        let export_id = ctx_id.clone();
        let archive_cb = ctx_actions.toggle_archive.clone();
        let archive_id = ctx_id.clone();
        let delete_cb = ctx_actions.delete.clone();
        let delete_id = ctx_id.clone();

        menu.item(
            PopupMenuItem::new(t(locale, TextKey::RenameChatTip))
                .icon(Icons::pencil(13.0, icon_muted))
                .on_click(move |_, window, cx| start(start_id.clone(), window, cx)),
        )
        .item(
            PopupMenuItem::new(if pinned_now {
                rail_label(locale, "Unpin", "取消置顶", "取消釘選")
            } else {
                rail_label(locale, "Pin", "置顶会话", "釘選會話")
            })
            .icon(if pinned_now {
                Icons::pin_off(13.0, icon_accent)
            } else {
                Icons::pin(13.0, icon_muted)
            })
            .on_click(move |_, window, cx| pin_cb(pin_id.clone(), window, cx)),
        )
        .item(
            PopupMenuItem::new(t(locale, TextKey::ForkChatTip))
                .icon(Icons::branch_plus(13.0, icon_muted))
                .on_click(move |_, window, cx| fork_cb(fork_id.clone(), window, cx)),
        )
        .separator()
        .item(
            PopupMenuItem::new(rail_label(
                locale,
                "Open folder",
                "打开文件夹",
                "開啟資料夾",
            ))
            .icon(Icons::folder_open(13.0, icon_muted))
            .on_click(move |_, _, cx| open_folder(open_folder_dir.clone(), cx)),
        )
        .item(
            PopupMenuItem::new(rail_label(
                locale,
                "Open in editor",
                "在编辑器中打开",
                "在編輯器中開啟",
            ))
            .icon(Icons::external_link(13.0, icon_muted))
            .on_click(move |_, _, cx| open_editor(open_editor_dir.clone(), cx)),
        )
        .item(
            PopupMenuItem::new(rail_label(
                locale,
                "Open in terminal",
                "在终端中打开",
                "在終端機中開啟",
            ))
            .icon(Icons::terminal(13.0, icon_muted))
            .on_click(move |_, _, cx| open_term(open_term_dir.clone(), cx)),
        )
        .item(
            PopupMenuItem::new(rail_label(locale, "Copy path", "复制路径", "複製路徑"))
                .icon(Icons::copy(13.0, icon_muted))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(gpui_kit::gpui::ClipboardItem::new_string(
                        copy_path_str.clone(),
                    ));
                }),
        )
        .item(
            PopupMenuItem::new(rail_label(
                locale,
                "Export Markdown",
                "导出 Markdown",
                "匯出 Markdown",
            ))
            .icon(Icons::download(13.0, icon_muted))
            .on_click(move |_, window, cx| export_cb(export_id.clone(), window, cx)),
        )
        .separator()
        .item(
            PopupMenuItem::new(if archived_now {
                t(locale, TextKey::UnarchiveChatTip)
            } else {
                t(locale, TextKey::ArchiveChatTip)
            })
            .icon(Icons::layers(
                13.0,
                if archived_now {
                    icon_accent
                } else {
                    icon_muted
                },
            ))
            .on_click(move |_, window, cx| archive_cb(archive_id.clone(), window, cx)),
        )
        .item(
            PopupMenuItem::new(t(locale, TextKey::DeleteChatTip))
                .icon(Icons::trash(13.0, icon_danger))
                .on_click(move |_, window, cx| delete_cb(delete_id.clone(), window, cx)),
        )
    })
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
            .id("rail-orphan-list")
            .debug_selector(|| "rail-orphan-list".into())
            .max_h(px(176.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(4.))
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
                    .px(px(4.))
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
        .bg(tokens.tile)
        .border_1()
        .border_color(if force {
            tokens.status_error.opacity(0.36)
        } else {
            tokens.border_subtle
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
            .flex_wrap()
            .gap(px(4.))
            .child(
                Button::new(SharedString::from(format!("orphan-adopt-{short_id}")))
                    .label(t(locale, TextKey::OrphanRestore))
                    .small()
                    .ghost()
                    .tab_stop(true)
                    .on_click(move |_, window, cx| adopt(adopt_id.clone(), window, cx))
                    .keyboard_focus_ring(),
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
                    .tab_stop(true)
                    .on_click(move |_, window, cx| clean(clean_id.clone(), force, window, cx))
                    .keyboard_focus_ring(),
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

#[cfg(all(test, feature = "ui-test-support"))]
#[path = "sidebar_status_window_tests.rs"]
mod status_window_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::UiThemeMode;

    #[test]
    fn session_actions_fit_compact_sidebar_and_scale_for_text() {
        assert_eq!(session_menu_width(1.), 164.);
        assert_eq!(session_menu_width(0.8), 164.);
        assert_eq!(session_menu_width(1.5), 246.);
        assert_eq!(session_menu_width(2.), 248.);
    }

    pub(super) fn fixture_session(
        id: &str,
        project: &str,
        title: &str,
        updated: u64,
        archived: bool,
    ) -> SessionMeta {
        serde_json::from_value(serde_json::json!({
            "id":id,"title":title,"workspace":"checkout","primary_workspace":project,
            "model":"qa","created_at_ms":1,"updated_at_ms":updated,"last_user_message_at_ms":updated,
            "prompt_tokens":0,"completion_tokens":0,"archived":archived
        }))
        .unwrap()
    }

    #[test]
    fn projects_and_their_rows_sort_by_activity_without_duplicates() {
        let sessions = [
            fixture_session("old", "A", "Earlier", 5, false),
            fixture_session("latest", "B", "Most recent", 25, false),
            fixture_session("new", "A", "Later", 10, false),
        ];
        // Without last_user_message_at_ms set, fallback uses created_at_ms.
        let mut sessions = sessions;
        sessions[0].created_at_ms = 5;
        sessions[1].created_at_ms = 25;
        sessions[2].created_at_ms = 10;
        let groups = rail_projects(&[], &sessions, None, "", false);
        assert_eq!(
            groups.iter().map(|g| g.workspace).collect::<Vec<_>>(),
            [Path::new("B"), Path::new("A")]
        );
        assert_eq!(
            groups[1]
                .sessions
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            ["new", "old"]
        );
    }

    #[test]
    fn sidebar_sorts_by_latest_sent_not_latest_run() {
        // Session "older-send" finished running much later (updated_at_ms = 9999),
        // but user sent a newer message in "newer-send" (last_user_message_at_ms = 2000).
        let mut older_send = fixture_session("older-send", "A", "Ran later", 9999, false);
        older_send.last_user_message_at_ms = 1000;
        let mut newer_send = fixture_session("newer-send", "A", "Sent later", 2000, false);
        newer_send.last_user_message_at_ms = 2000;

        let mut other_proj_ran = fixture_session("other-ran", "B", "Project B ran", 12000, false);
        other_proj_ran.last_user_message_at_ms = 500;

        let sessions = [older_send, newer_send, other_proj_ran];
        let groups = rail_projects(&[], &sessions, None, "", false);
        assert_eq!(
            groups.iter().map(|g| g.workspace).collect::<Vec<_>>(),
            [Path::new("A"), Path::new("B")]
        );
        assert_eq!(
            groups[0]
                .sessions
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            ["newer-send", "older-send"]
        );
    }

    #[test]
    fn sidebar_workers_never_contribute_rows_order_or_ghost_projects() {
        let parent = fixture_session("main", "A", "Subagent notes", 1, false);
        let mut child = fixture_session("child", "A", "Plain conversation title", 50, true)
            .with_parent(&parent.id);
        child.pinned = true;
        let grandchild = fixture_session("deep", "orphan-project", "Deep task", 100, false)
            .with_parent(&child.id);
        let recent = fixture_session("recent", "B", "Newer project", 5, false);
        let registered = [ProjectRecord::new("empty", "Registered empty", "empty")];
        let sessions = [grandchild, child, recent, parent];
        for archived in [false, true] {
            let groups = rail_projects(&registered, &sessions, Some(&sessions[1].id), "", archived);
            let actual: Vec<_> = groups
                .iter()
                .map(|g| {
                    (
                        g.workspace,
                        g.sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
                    )
                })
                .collect();
            assert_eq!(
                actual,
                [
                    (Path::new("B"), vec!["recent"]),
                    (Path::new("A"), vec!["main"]),
                    (Path::new("empty"), vec![])
                ]
            );
            assert!(
                rail_projects(
                    &registered,
                    &sessions,
                    Some(&sessions[0].id),
                    "orphan-project",
                    archived
                )
                .is_empty()
            );
        }
    }

    #[test]
    fn project_search_allows_registry_names_and_paths_but_never_session_titles() {
        let projects = [ProjectRecord::new(
            "fixture",
            "Ångström Lab",
            "labs/angstrom",
        )];
        let sessions = [
            fixture_session("visible", "labs/angstrom", "Not a project name", 2, false),
            fixture_session("archived", "labs/angstrom", "Hidden", 4, true),
        ];
        assert!(rail_projects(&projects, &sessions, None, "not a project", false).is_empty());
        assert_eq!(
            rail_projects(&projects, &[], None, "ångström", false).len(),
            1
        );
        let groups = rail_projects(&projects, &sessions, None, "LABS\\ANGSTROM", false);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].sessions.len(), 1);
        let active = Some(&sessions[1].id);
        assert_eq!(
            rail_projects(&projects, &sessions, active, "", false)[0]
                .sessions
                .len(),
            2
        );
    }

    #[test]
    fn sidebar_primary_marks_only_signal_running_or_unread_without_hiding_diagnostics() {
        for (status, expected) in [
            (SidebarStatus::Idle, None),
            (SidebarStatus::Error, None),
            (SidebarStatus::Running, Some("正在运行")),
            (SidebarStatus::AwaitingApproval, Some("等待审批")),
            (SidebarStatus::Completed, Some("已完成")),
        ] {
            assert_eq!(
                session_indicator(Locale::ZhCn, status).map(|(_, _, text)| text),
                expected
            );
        }
        assert_ne!(
            sidebar_status_label(Locale::ZhCn, SidebarStatus::Error),
            "未运行"
        );
        assert_ne!(
            sidebar_status_label(Locale::ZhCn, SidebarStatus::AwaitingApproval),
            "正在运行"
        );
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

    #[test]
    fn rail_projects_orders_pinned_projects_and_pinned_sessions_first() {
        let mut older_pinned = ProjectRecord::new("p1", "Pinned", "labs/pinned");
        older_pinned.pinned = true;
        let newer_unpinned = ProjectRecord::new("p2", "Recent", "labs/recent");
        let projects = [newer_unpinned, older_pinned];

        let mut s_pinned = fixture_session("s-pinned", "labs/pinned", "Pinned chat", 1, false);
        s_pinned.pinned = true;
        let s_newer = fixture_session("s-newer", "labs/pinned", "Newer chat", 10, false);
        let s_other = fixture_session("s-other", "labs/recent", "Other chat", 100, false);
        let sessions = [s_newer, s_pinned, s_other];

        let groups = rail_projects(&projects, &sessions, None, "", false);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].workspace, Path::new("labs/pinned"));
        assert_eq!(groups[0].sessions[0].id.as_str(), "s-pinned");
        assert_eq!(groups[0].sessions[1].id.as_str(), "s-newer");
        assert_eq!(groups[1].workspace, Path::new("labs/recent"));
    }

    #[test]
    fn only_rows_near_the_viewport_are_mounted() {
        let visible = 0.0..100.0;
        assert_eq!(mounted_rows(0., 3, 39., &visible), 0..3);
        assert_eq!(mounted_rows(0., 1_000, 39., &visible), 0..3);
        assert_eq!(mounted_rows(500., 1_000, 39., &visible), 0..1);
        assert_eq!(mounted_rows(0., 1_000, 39., &(390.0..468.0)), 10..13);
        assert_eq!(mounted_rows(0., 5, 39., &(9_000.0..9_100.0)), 5..5);
        assert_eq!(mounted_rows(0., 0, 39., &visible), 0..0);
        // Skipped and mounted rows always add up to the untouched height.
        let (count, extent) = (40usize, 38.);
        for start in [0., 200., 900.] {
            let range = mounted_rows(0., count, extent + SESSION_ROW_GAP, &(start..start + 300.));
            let runs = [range.start, range.len(), count - range.end];
            let total: f32 = runs.iter().map(|&n| skipped_height(n, extent)).sum::<f32>()
                + SESSION_ROW_GAP * (runs.iter().filter(|&&n| n > 0).count() - 1) as f32;
            assert!((total - skipped_height(count, extent)).abs() < 0.01);
        }
    }

    #[test]
    fn unchanged_index_stamp_skips_the_history_walk_and_a_new_one_refreshes() {
        let mut wb = WorkbenchState::new("ws/0", "model");
        wb.sessions = (0..500)
            .map(|i| fixture_session(&format!("s-{i}"), "ws/0", &format!("T{i}"), i as u64, false))
            .collect();
        let mut cache = None;
        let stamp = Some(wb.index_stamp());
        let read = |cache: &mut Option<SidebarGroupCache>, stamp, wb: &WorkbenchState| {
            stamped_rail_projects(cache, stamp, &wb.projects, &wb.sessions, None, "", false)[0]
                .sessions[0]
                .id
                .clone()
        };
        assert_eq!(read(&mut cache, stamp, &wb).as_str(), "s-499");
        // An unannounced in-place edit is invisible, which proves the repaint did not re-hash.
        wb.sessions[0].pinned = true;
        assert_eq!(read(&mut cache, stamp, &wb).as_str(), "s-499");
        // The real path announces every edit through the revision.
        wb.index_revision += 1;
        let stamp = Some(wb.index_stamp());
        assert_eq!(read(&mut cache, stamp, &wb).as_str(), "s-0");
    }

    #[test]
    #[ignore = "opt-in CPU cost of one sidebar projection on a long history; prints timings only"]
    fn long_history_projection_cost() {
        let mut wb = WorkbenchState::new("ws/0", "model");
        wb.sessions = (0..5_000)
            .map(|i| {
                fixture_session(
                    &format!("s-{i}"),
                    &format!("C:/work/project-{}", i % 20),
                    &format!("Task {i}"),
                    i as u64,
                    false,
                )
            })
            .collect();
        let measure = |stamp| {
            let mut cache = None;
            let mut samples: Vec<_> = (0..400)
                .map(|_| {
                    let begin = std::time::Instant::now();
                    let groups = stamped_rail_projects(
                        &mut cache,
                        stamp,
                        &wb.projects,
                        &wb.sessions,
                        None,
                        "",
                        false,
                    );
                    std::hint::black_box(groups.len());
                    begin.elapsed()
                })
                .skip(20)
                .collect();
            samples.sort_unstable();
            (
                samples[samples.len() / 2],
                samples[samples.len() * 95 / 100],
            )
        };
        let (hash_mid, hash_p95) = measure(None);
        let (stamp_mid, stamp_p95) = measure(Some(wb.index_stamp()));
        let begin = std::time::Instant::now();
        for i in 0..20 {
            std::hint::black_box(Path::new(&format!("C:/work/project-{i}")).is_dir());
        }
        eprintln!(
            "5000 sessions: hashed median={hash_mid:?} p95={hash_p95:?}; \
             stamped median={stamp_mid:?} p95={stamp_p95:?}; 20 is_dir calls={:?}",
            begin.elapsed()
        );
    }

    #[test]
    fn cached_rail_projects_reuses_sorted_groups_and_invalidates_on_change() {
        let projects: Vec<ProjectRecord> = (0..20)
            .map(|i| ProjectRecord::new(format!("p{i}"), format!("Project {i}"), format!("ws/{i}")))
            .collect();
        let mut sessions: Vec<SessionMeta> = (0..500)
            .map(|i| {
                fixture_session(
                    &format!("s-{i:04}"),
                    &format!("ws/{}", i % 20),
                    &format!("Chat {i}"),
                    i as u64,
                    false,
                )
            })
            .collect();
        let mut cache = None;
        let first = cached_rail_projects(&mut cache, &projects, &sessions, None, "", false);
        assert_eq!(first.len(), 20);
        let first_top = first[0].sessions[0].id.clone();

        // Warm hit produces identical ordering without rebuilding.
        let second = cached_rail_projects(&mut cache, &projects, &sessions, None, "", false);
        assert_eq!(second.len(), 20);
        assert_eq!(second[0].sessions[0].id, first_top);

        // Filter change invalidates cleanly.
        let filtered =
            cached_rail_projects(&mut cache, &projects, &sessions, None, "Project 7", false);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].workspace, Path::new("ws/7"));

        // Pinning a session invalidates even when counts stay identical.
        sessions[0].pinned = true;
        let pinned_first = cached_rail_projects(&mut cache, &projects, &sessions, None, "", false);
        assert!(
            pinned_first
                .iter()
                .find(|g| g.workspace == Path::new("ws/0"))
                .unwrap()
                .sessions[0]
                .id
                .as_str()
                == "s-0000"
        );
    }
}
