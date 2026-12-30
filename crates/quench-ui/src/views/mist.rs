//! Pieces that only exist in the Mist style: the icon rail, progress rings, the checklist header
//! docked onto the composer and the optional progress panel.
//!
//! Frame contract: nothing in this module requests an animation frame. Rings are static paths that
//! change only when a checklist changes, so any number of running sessions costs no idle frames.

use std::rc::Rc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    PathBuilder, SharedString, StatefulInteractiveElement as _, Styled as _, Window, canvas, div,
    point, px,
};
use quench_core::{TodoItem, TodoStatus};

use crate::i18n::Locale;
use crate::icons::Icons;
use crate::state::{AppState, ChecklistContext, SidebarStatus, WorkDrawerTab};
use crate::theme::{TEXT_BODY_PX, TEXT_SMALL_PX, TEXT_UI_PX, ThemeTokens};

/// Width of the icon rail at the window's left edge.
pub(crate) const RAIL_WIDTH: f32 = 60.;
/// Height of the caption row drawn inside the top of every pane.
pub(crate) const CAPTION_HEIGHT: f32 = 52.;
/// Height of the "Quench" row above the session list.
pub(crate) const SIDEBAR_CAPTION: f32 = 56.;
/// Reading widths of the design: conversations are slightly wider than the home form.
pub(crate) const READING_WIDTH: f32 = 748.;
pub(crate) const HOME_WIDTH: f32 = 728.;
const RING_SIZE: f32 = 18.;
const CHECKLIST_MAX_HEIGHT: f32 = 230.;

pub(crate) fn copy(
    locale: Locale,
    zh: &'static str,
    tw: &'static str,
    en: &'static str,
) -> &'static str {
    match locale {
        Locale::ZhCn => zh,
        Locale::ZhTw => tw,
        _ => en,
    }
}

/// Space below the home composer. The form sits near the top like a page, not in the middle, and
/// keeps the same proportion on tall windows.
pub(crate) fn home_bottom_spacer(viewport: f32) -> f32 {
    let top = 240_f32.max(viewport * 0.267);
    (viewport - top - 131.).max(0.)
}

/// When something was last used, in calendar terms: minutes, hours, yesterday, weekday, date.
pub(crate) fn age_label(locale: Locale, now_ms: u64, then_ms: u64, past: bool) -> String {
    let (zh, tw) = (locale == Locale::ZhCn, locale == Locale::ZhTw);
    let days = crate::i18n::local_day_number(now_ms)
        .zip(crate::i18n::local_day_number(then_ms))
        .map(|(now, then)| (now - then, then));
    let minutes = now_ms.saturating_sub(then_ms) / 60_000;
    let ago = if past && (zh || tw) { " 前" } else { "" };
    let ago = ago.trim_start();
    match days {
        Some((1, _)) => copy(locale, "昨天", "昨天", "yesterday").to_owned(),
        Some((2..=6, day)) => {
            // 1970-01-01 was a Thursday.
            let index = (day + 3).rem_euclid(7) as usize;
            if zh {
                format!("周{}", ["一", "二", "三", "四", "五", "六", "日"][index])
            } else if tw {
                format!("週{}", ["一", "二", "三", "四", "五", "六", "日"][index])
            } else {
                ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"][index].to_owned()
            }
        }
        Some((days, _)) if days > 6 => match (zh, tw) {
            (true, _) => format!("{days} 天{ago}"),
            (_, true) => format!("{days} 天{ago}"),
            _ => format!("{days}d"),
        },
        _ if minutes == 0 => copy(locale, "刚刚", "剛剛", "now").to_owned(),
        _ if minutes < 60 => match (zh, tw) {
            (true, _) => format!("{minutes} 分钟{ago}"),
            (_, true) => format!("{minutes} 分鐘{ago}"),
            _ => format!("{minutes}m"),
        },
        _ => match (zh, tw) {
            (true, _) => format!("{} 小时{ago}", minutes / 60),
            (_, true) => format!("{} 小時{ago}", minutes / 60),
            _ => format!("{}h", minutes / 60),
        },
    }
}

/// `(done, total)` of a checklist; cancelled steps count towards neither.
pub(crate) fn progress(todos: &[TodoItem]) -> Option<(usize, usize)> {
    let mut done = 0;
    let mut total = 0;
    for item in todos {
        if item.status != TodoStatus::Cancelled {
            total += 1;
            done += usize::from(item.status == TodoStatus::Completed);
        }
    }
    (total > 0).then_some((done, total))
}

/// Static progress ring. `ratio` is clamped, and an empty ring still shows its track.
pub(crate) fn ring(ratio: f32, color: Hsla, track: Hsla) -> impl IntoElement {
    let ratio = ratio.clamp(0., 1.);
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            const STROKE: f32 = 2.6;
            let center = bounds.center();
            let radius = (f32::from(bounds.size.width) - STROKE) * 0.5;
            let at = |turn: f32| {
                let angle = turn * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                point(
                    center.x + px(radius * angle.cos()),
                    center.y + px(radius * angle.sin()),
                )
            };
            let radii = point(px(radius), px(radius));
            let mut arc = |span: f32, ink: Hsla| {
                let mut path = PathBuilder::stroke(px(STROKE));
                path.move_to(at(0.));
                // Two halves keep a full circle well defined.
                path.arc_to(radii, px(0.), false, true, at(span * 0.5));
                path.arc_to(radii, px(0.), false, true, at(span));
                if let Ok(path) = path.build() {
                    window.paint_path(path, ink);
                }
            };
            arc(1., track);
            if ratio > 0. {
                arc(ratio, color);
            }
        },
    )
    .flex_none()
    .size(px(RING_SIZE))
}

/// Leading mark of a session row.
pub(crate) fn session_mark(
    status: SidebarStatus,
    steps: Option<(usize, usize)>,
    untouched: bool,
    tokens: &ThemeTokens,
) -> AnyElement {
    let slot = || {
        div()
            .flex_none()
            .size(px(RING_SIZE))
            .flex()
            .items_center()
            .justify_center()
    };
    let ratio = steps.map(|(done, total)| done as f32 / total as f32);
    match (status, ratio) {
        (SidebarStatus::AwaitingApproval, Some(ratio)) => {
            ring(ratio, tokens.status_approval, tokens.border).into_any_element()
        }
        (SidebarStatus::AwaitingApproval, None) => slot()
            .child(div().size(px(9.)).rounded_full().bg(tokens.status_approval))
            .into_any_element(),
        (SidebarStatus::Running, ratio) => {
            // Without a checklist there is no progress to claim: show a dot, not an invented arc.
            match ratio {
                Some(ratio) => ring(ratio, tokens.status_running, tokens.border).into_any_element(),
                None => slot()
                    .child(div().size(px(9.)).rounded_full().bg(tokens.status_running))
                    .into_any_element(),
            }
        }
        (SidebarStatus::Error, _) => slot()
            .child(Icons::close(14., tokens.status_error))
            .into_any_element(),
        (SidebarStatus::Completed, _) => slot()
            .child(Icons::check(15., tokens.status_ok))
            .into_any_element(),
        (SidebarStatus::Idle, _) if untouched => slot()
            .child(
                div()
                    .size(px(6.))
                    .rounded_full()
                    .bg(tokens.text_muted.opacity(0.5)),
            )
            .into_any_element(),
        (SidebarStatus::Idle, _) => slot()
            .child(Icons::check(15., tokens.text_muted))
            .into_any_element(),
    }
}

/// Everything the icon rail reflects.
pub(crate) struct RailState {
    pub sidebar_collapsed: bool,
    pub attention: bool,
    pub tool: Option<WorkDrawerTab>,
    pub scheduled: bool,
    pub settings: bool,
    /// Tooltip and readiness of a verified update; `None` hides the icon altogether.
    pub update: Option<(String, bool)>,
}

/// Intents the icon rail reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RailAction {
    ToggleSidebar,
    NewTask,
    Chat,
    Tool(WorkDrawerTab),
    Scheduled,
    Settings,
    Update,
}

/// Receives every intent of the icon rail.
pub(crate) type RailCallback = Rc<dyn Fn(RailAction, &mut Window, &mut App)>;

/// Renders the permanent left icon rail.
pub(crate) fn render_rail(
    locale: Locale,
    state: &RailState,
    keyboard: bool,
    on_action: RailCallback,
    tokens: &ThemeTokens,
) -> impl IntoElement + use<> {
    let item = |id: &'static str,
                label: &'static str,
                icon: fn(f32, Hsla) -> gpui_kit::component::Icon,
                selected: bool,
                badge: bool,
                action: RailAction| {
        let run = on_action.clone();
        let ink = if selected {
            tokens.text_primary
        } else {
            tokens.text_secondary
        };
        div()
            .relative()
            .flex_none()
            .rounded(px(10.))
            .when(selected, |tile| {
                tile.bg(tokens.canvas).shadow(tokens.shadow_pane())
            })
            .child(
                super::controls::action_button(keyboard, id)
                    .debug_selector(move || id.into())
                    .ghost()
                    .small()
                    .tab_stop(true)
                    .size(px(40.))
                    .rounded(px(10.))
                    .icon(icon(19., ink))
                    .tooltip(label)
                    .accessibility_label(label)
                    .on_click(move |_, window, cx| run(action, window, cx)),
            )
            .when(badge, |tile| {
                tile.child(
                    div()
                        .absolute()
                        .top(px(6.))
                        .right(px(6.))
                        .size(px(9.))
                        .rounded_full()
                        .bg(tokens.status_approval)
                        .border(px(1.5))
                        .border_color(tokens.canvas),
                )
            })
    };
    let tool = |id, label, icon, tab: WorkDrawerTab| {
        item(
            id,
            label,
            icon,
            state.tool == Some(tab),
            false,
            RailAction::Tool(tab),
        )
    };
    div()
        .id("mist-rail")
        .debug_selector(|| "mist-rail".into())
        .flex_none()
        .w(px(RAIL_WIDTH))
        .h_full()
        .py(px(12.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(6.))
        .bg(tokens.window_chrome())
        .when(state.sidebar_collapsed, |rail| {
            rail.child(item(
                "rail-sidebar",
                copy(locale, "展开会话栏", "展開會話欄", "Show sessions"),
                Icons::sidebar,
                false,
                false,
                RailAction::ToggleSidebar,
            ))
        })
        .child(item(
            "rail-chat",
            copy(locale, "对话", "對話", "Conversation"),
            Icons::chat,
            !state.scheduled,
            state.attention,
            RailAction::Chat,
        ))
        .when(state.sidebar_collapsed, |rail| {
            rail.child(item(
                "rail-new-task",
                super::sidebar::new_task_label(locale),
                Icons::plus,
                false,
                false,
                RailAction::NewTask,
            ))
        })
        .child(
            div()
                .flex_none()
                .my(px(6.))
                .w(px(24.))
                .h(px(1.))
                .bg(tokens.border),
        )
        .child(tool(
            "rail-review",
            copy(locale, "审阅改动", "檢閱變更", "Review changes"),
            Icons::pencil,
            WorkDrawerTab::Review,
        ))
        .child(tool(
            "rail-files",
            copy(locale, "文件", "檔案", "Files"),
            Icons::page,
            WorkDrawerTab::Files,
        ))
        .child(tool(
            "rail-terminal",
            copy(locale, "终端", "終端機", "Terminal"),
            Icons::square_terminal,
            WorkDrawerTab::Terminal,
        ))
        .child(tool(
            "rail-browser",
            copy(locale, "浏览器", "瀏覽器", "Browser"),
            Icons::globe,
            WorkDrawerTab::Browser,
        ))
        .child(tool(
            "rail-worktree",
            copy(locale, "工作树", "工作樹", "Worktree"),
            Icons::branch,
            WorkDrawerTab::Worktree,
        ))
        .child(tool(
            "rail-agents",
            copy(locale, "智能体", "智慧體", "Agents"),
            Icons::bot,
            WorkDrawerTab::Subagents,
        ))
        .child(div().flex_1())
        .children(state.update.as_ref().map(|(tip, ready)| {
            let run = on_action.clone();
            let tip = SharedString::from(tip.clone());
            let ink = if *ready {
                tokens.status_ok
            } else {
                tokens.status_running
            };
            super::controls::action_button(keyboard, "rail-update")
                .debug_selector(|| "rail-update".into())
                .ghost()
                .small()
                .tab_stop(true)
                .size(px(40.))
                .rounded(px(10.))
                .icon(Icons::download(19., ink))
                .tooltip(tip.clone())
                .accessibility_label(tip)
                .on_click(move |_, window, cx| run(RailAction::Update, window, cx))
        }))
        .child(item(
            "rail-scheduled",
            copy(locale, "定时任务", "定時任務", "Scheduled tasks"),
            Icons::clock,
            state.scheduled,
            false,
            RailAction::Scheduled,
        ))
        .child(item(
            "rail-settings",
            copy(locale, "设置", "設定", "Settings"),
            Icons::settings_2,
            state.settings,
            false,
            RailAction::Settings,
        ))
}

/// Receives the chosen project folder, or `None` to add another one.
pub(crate) type ProjectCallback = Rc<dyn Fn(Option<std::path::PathBuf>, &mut Window, &mut App)>;

/// Project picker inside the home form.
pub(crate) fn project_picker(
    locale: Locale,
    name: SharedString,
    current: std::path::PathBuf,
    projects: Vec<(SharedString, std::path::PathBuf)>,
    on_pick: ProjectCallback,
    tokens: &ThemeTokens,
) -> AnyElement {
    use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
    let label = copy(locale, "选择项目", "選擇專案", "Choose project");
    gpui_kit::component::button::Button::new("home-project-picker")
        .debug_selector(|| "home-project-picker".into())
        .ghost()
        .small()
        .tab_stop(true)
        .h(px(32.))
        .px(px(6.))
        .rounded(px(8.))
        .tooltip(label)
        .accessibility_label(label)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(Icons::folder(15., tokens.text_secondary))
                .child(
                    div()
                        .max_w(px(180.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(tokens.ui_text(12.5))
                        .text_color(tokens.text_secondary)
                        .child(name),
                )
                .child(Icons::chevron_down(12., tokens.text_secondary)),
        )
        .dropdown_menu_with_anchor(gpui_kit::Anchor::TopLeft, move |mut menu, _, _| {
            for (name, path) in &projects {
                let pick = on_pick.clone();
                let target = path.clone();
                menu = menu.item(
                    PopupMenuItem::new(name.clone())
                        .checked(*path == current)
                        .on_click(move |_, window, cx| pick(Some(target.clone()), window, cx)),
                );
            }
            if !projects.is_empty() {
                menu = menu.separator();
            }
            let add = on_pick.clone();
            menu.item(
                PopupMenuItem::new(copy(locale, "添加项目…", "新增專案…", "Add project…"))
                    .on_click(move |_, window, cx| add(None, window, cx)),
            )
        })
        .into_any_element()
}

/// One-line description of the tool that is running right now.
pub(crate) fn activity_label(locale: Locale, state: &AppState) -> Option<String> {
    let (tool, summary) = crate::state::live_activity(state)?.active_tool?;
    let verb = match tool.as_str() {
        "read_file" => copy(locale, "正在读取", "正在讀取", "Reading"),
        "edit_file" | "write_file" => copy(locale, "正在修改", "正在修改", "Editing"),
        "run_command" => copy(locale, "正在运行", "正在執行", "Running"),
        "grep_search" | "glob" | "web_search" => copy(locale, "正在搜索", "正在搜尋", "Searching"),
        _ => copy(locale, "正在执行", "正在執行", "Using"),
    };
    let detail = match tool.as_str() {
        "read_file" | "edit_file" | "write_file" => summary
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&summary)
            .to_owned(),
        _ => summary.split_whitespace().collect::<Vec<_>>().join(" "),
    };
    let detail: String = detail.chars().take(80).collect();
    Some(format!("{verb} {detail}"))
}

fn step_mark(status: TodoStatus, live: bool, tokens: &ThemeTokens) -> AnyElement {
    let disc = div()
        .flex_none()
        .size(px(RING_SIZE))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center();
    match status {
        TodoStatus::Completed => disc
            .bg(tokens.accent)
            .child(Icons::check(11., tokens.accent_fg)),
        TodoStatus::InProgress => disc.border(px(5.)).border_color(if live {
            tokens.status_running
        } else {
            tokens.text_muted
        }),
        TodoStatus::Blocked => disc.border(px(5.)).border_color(tokens.status_approval),
        TodoStatus::Cancelled => disc.child(Icons::close(12., tokens.text_muted)),
        TodoStatus::Pending => disc.border(px(1.5)).border_color(tokens.border),
    }
    .into_any_element()
}

/// Checklist rows shared by the composer header and the progress panel.
fn step_rows(
    locale: Locale,
    todos: &[TodoItem],
    live: bool,
    tokens: &ThemeTokens,
) -> impl IntoElement + use<> {
    let mut list = div().w_full().flex().flex_col();
    for item in todos {
        let current = item.status == TodoStatus::InProgress && live;
        let blocked = item.status == TodoStatus::Blocked;
        list = list.child(
            div()
                .w_full()
                .min_w_0()
                .min_h(px(34.))
                .flex()
                .items_center()
                .gap(px(10.))
                .child(step_mark(item.status, live, tokens))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(tokens.ui_text(TEXT_UI_PX + 0.5))
                        .when(current, |text| text.font_weight(FontWeight::SEMIBOLD))
                        .when(item.status == TodoStatus::Cancelled, |text| {
                            text.line_through()
                        })
                        .text_color(match item.status {
                            TodoStatus::InProgress if live => tokens.text_primary,
                            TodoStatus::Completed | TodoStatus::InProgress => tokens.text_secondary,
                            TodoStatus::Blocked => tokens.status_approval,
                            TodoStatus::Pending | TodoStatus::Cancelled => tokens.text_muted,
                        })
                        .child(SharedString::from(
                            item.content
                                .split_whitespace()
                                .collect::<Vec<_>>()
                                .join(" "),
                        )),
                )
                .when(blocked, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(tokens.status_approval)
                            .child(copy(locale, "受阻", "受阻", "Blocked")),
                    )
                }),
        );
    }
    list
}

/// Header docked onto the composer. Returns `None` when there is no unfinished work to show, so
/// the composer falls back to its plain capsule.
pub(crate) fn docked_progress(
    locale: Locale,
    state: &AppState,
    toggle: impl Fn(&mut Window, &mut App) + 'static,
    tokens: &ThemeTokens,
    window: &Window,
) -> Option<AnyElement> {
    let (done, total) = progress(&state.todos)?;
    let context = state.checklist_context();
    let live = matches!(context, ChecklistContext::Live);
    if done == total && !live {
        return None;
    }
    let focus = state
        .todos
        .iter()
        .find(|item| item.status == TodoStatus::InProgress)
        .or_else(|| {
            state
                .todos
                .iter()
                .find(|item| item.status == TodoStatus::Blocked)
        })
        .or_else(|| {
            state
                .todos
                .iter()
                .find(|item| item.status == TodoStatus::Pending)
        });
    let title = focus.map_or_else(
        || copy(locale, "全部完成", "全部完成", "All steps done").to_owned(),
        |item| {
            item.content
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        },
    );
    let blocked = focus.is_some_and(|item| item.status == TodoStatus::Blocked);
    let note = match context {
        ChecklistContext::Live => activity_label(locale, state),
        ChecklistContext::Waiting => {
            Some(copy(locale, "等你处理", "等你處理", "Needs you").to_owned())
        }
        ChecklistContext::Retrying => {
            Some(copy(locale, "正在重试", "正在重試", "Retrying").to_owned())
        }
        ChecklistContext::Failed => Some(
            copy(
                locale,
                "本轮出错，尚未完成",
                "本輪出錯，尚未完成",
                "Failed, unfinished",
            )
            .to_owned(),
        ),
        ChecklistContext::Stopped => Some(
            copy(
                locale,
                "已停止，尚未完成",
                "已停止，尚未完成",
                "Stopped, unfinished",
            )
            .to_owned(),
        ),
        ChecklistContext::Completed | ChecklistContext::Idle => {
            Some(copy(locale, "尚未完成", "尚未完成", "Unfinished").to_owned())
        }
    };
    let ink = if blocked || matches!(context, ChecklistContext::Waiting) {
        tokens.status_approval
    } else if live {
        tokens.status_running
    } else {
        tokens.text_muted
    };
    let expanded = state.todos_expanded;
    let label = SharedString::from(format!("{title}, {done}/{total}"));
    let header =
        super::controls::action_button(window.last_input_was_keyboard(), "mist-progress-header")
            .debug_selector(|| "mist-progress-header".into())
            .ghost()
            .small()
            .tab_stop(true)
            .aria_expanded(expanded)
            .accessibility_label(label)
            .w_full()
            .h(px(44.))
            .px(px(16.))
            .rounded(px(0.))
            .on_click(move |_, window, cx| toggle(window, cx))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(ring(done as f32 / total as f32, ink, tokens.border))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(tokens.ui_text(TEXT_UI_PX + 0.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.text_primary)
                            .child(SharedString::from(title)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(if matches!(context, ChecklistContext::Waiting) {
                                tokens.status_approval
                            } else {
                                tokens.text_muted
                            })
                            .child(SharedString::from(note.unwrap_or_default())),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(tokens.text_secondary)
                            .child(format!("{done}/{total}")),
                    )
                    .child(if expanded {
                        Icons::chevron_down(14., tokens.text_muted)
                    } else {
                        Icons::arrow_up(14., tokens.text_muted)
                    }),
            );
    Some(
        div()
            .w_full()
            .flex()
            .flex_col()
            .rounded_t(px(crate::theme::MIST_COMPOSER_RADIUS - 1.))
            .overflow_hidden()
            .bg(tokens.surface_deep.opacity(0.6))
            .border_b_1()
            .border_color(tokens.border_subtle)
            .child(header)
            .when(expanded, |dock| {
                dock.child(
                    div()
                        .id("mist-progress-steps")
                        .debug_selector(|| "mist-progress-steps".into())
                        .w_full()
                        .max_h(px(CHECKLIST_MAX_HEIGHT))
                        .overflow_y_scroll()
                        .px(px(16.))
                        .py(px(6.))
                        .bg(tokens.canvas)
                        .border_t_1()
                        .border_color(tokens.border_subtle)
                        .child(step_rows(locale, &state.todos, live, tokens)),
                )
            })
            .into_any_element(),
    )
}

/// Optional right pane: checklist, files touched in this session and context usage.
pub(crate) fn progress_panel(
    locale: Locale,
    state: Option<&AppState>,
    tokens: &ThemeTokens,
) -> impl IntoElement + use<> {
    let heading = |text: &'static str, note: Option<String>| {
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(tokens.ui_text(TEXT_BODY_PX))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tokens.text_primary)
                    .child(text),
            )
            .children(note.map(|note| {
                div()
                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                    .text_color(tokens.text_muted)
                    .child(note)
            }))
    };
    let quiet = |text: &'static str| {
        div()
            .pt(px(6.))
            .text_size(tokens.ui_text(TEXT_UI_PX))
            .text_color(tokens.text_muted)
            .child(text)
    };
    let rule = || {
        div()
            .w_full()
            .h(px(1.))
            .my(px(16.))
            .bg(tokens.border_subtle)
    };
    let todos = state.map_or(&[][..], |state| state.todos.as_slice());
    let steps = progress(todos);
    let live = state.is_some_and(|s| matches!(s.checklist_context(), ChecklistContext::Live));
    let files: Vec<SharedString> = state
        .map(|state| {
            state
                .items
                .touched_files()
                .iter()
                .take(12)
                .map(|file| SharedString::from(file.path.clone()))
                .collect()
        })
        .unwrap_or_default();
    let context = state.map(|state| (state.context_tokens_used(), state.context_window_tokens));
    div()
        .id("mist-progress-panel")
        .debug_selector(|| "mist-progress-panel".into())
        .size_full()
        .overflow_y_scroll()
        .px(px(6.))
        .flex()
        .flex_col()
        .child(heading(
            copy(locale, "进度", "進度", "Progress"),
            steps.map(|(done, total)| format!("{done}/{total}")),
        ))
        .when(steps.is_some(), |panel| {
            panel.child(
                div()
                    .pt(px(6.))
                    .child(step_rows(locale, todos, live, tokens)),
            )
        })
        .when(steps.is_none(), |panel| {
            panel.child(quiet(copy(
                locale,
                "任务较复杂时，这里会显示步骤",
                "任務較複雜時，這裡會顯示步驟",
                "Steps appear here for larger tasks",
            )))
        })
        .child(rule())
        .child(heading(
            copy(locale, "看过和改过的文件", "看過和改過的檔案", "Files used"),
            None,
        ))
        .when(files.is_empty(), |panel| {
            panel.child(quiet(copy(locale, "还没有", "還沒有", "None yet")))
        })
        .children(files.into_iter().map(|path| {
            div()
                .w_full()
                .min_h(px(28.))
                .flex()
                .items_center()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(tokens.ui_text(TEXT_UI_PX - 0.5))
                .text_color(tokens.text_secondary)
                .child(path)
        }))
        .children(
            context
                .filter(|(_, window)| *window > 0)
                .map(|(used, window)| {
                    let ratio = (used as f32 / window as f32).clamp(0., 1.);
                    div()
                        .w_full()
                        .child(rule())
                        .child(heading(
                            copy(locale, "上下文", "上下文", "Context"),
                            Some(crate::views::top_bar::context_percent_label(ratio)),
                        ))
                        .child(
                            div()
                                .mt(px(10.))
                                .w_full()
                                .h(px(5.))
                                .rounded_full()
                                .overflow_hidden()
                                .bg(tokens.user_bubble)
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui_kit::relative(ratio))
                                        .rounded_full()
                                        .bg(tokens.accent),
                                ),
                        )
                }),
        )
}

/// Whether `draft` can stay on the single-line capsule. The decision only depends on the text and
/// the available width, never on the measured wrap, so the layout cannot oscillate between forms.
pub(crate) fn fits_one_line(draft: &str, available: f32, font_scale: f32) -> bool {
    if draft.contains('\n') {
        return false;
    }
    let mut width = 0.;
    for ch in draft.chars() {
        width += if ch.is_ascii() { 7.8 } else { 14.6 } * font_scale;
        if width > available {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(status: TodoStatus) -> TodoItem {
        TodoItem {
            content: "step".into(),
            status,
        }
    }

    #[test]
    fn ages_follow_the_local_calendar() {
        // Local noon keeps the arithmetic clear of midnight in every timezone.
        let day = 86_400_000u64;
        let now = 1_798_600_000_000u64;
        let label = |then| age_label(Locale::ZhCn, now, then, false);
        assert_eq!(label(now), "刚刚");
        assert_eq!(label(now - 5 * 60_000), "5 分钟");
        assert_eq!(
            age_label(Locale::ZhCn, now, now - 5 * 60_000, true),
            "5 分钟前"
        );
        assert_eq!(label(now - day), "昨天");
        assert!(label(now - 3 * day).starts_with('周'));
        assert_eq!(label(now - 9 * day), "9 天");
        let today = crate::i18n::local_day_number(now).unwrap();
        assert_eq!(
            crate::i18n::local_day_number(now - 400 * day),
            Some(today - 400)
        );
    }

    #[test]
    fn home_form_keeps_its_place_as_the_window_grows() {
        assert_eq!(home_bottom_spacer(900.), 900. - 240.3 - 131.);
        assert!(home_bottom_spacer(1200.) > home_bottom_spacer(900.));
        assert_eq!(home_bottom_spacer(300.), 0.);
    }

    #[test]
    fn cancelled_steps_never_count_as_progress() {
        assert_eq!(progress(&[]), None);
        assert_eq!(progress(&[step(TodoStatus::Cancelled)]), None);
        assert_eq!(
            progress(&[
                step(TodoStatus::Completed),
                step(TodoStatus::Cancelled),
                step(TodoStatus::Blocked),
                step(TodoStatus::InProgress),
            ]),
            Some((1, 3))
        );
    }

    #[test]
    fn a_long_or_multiline_draft_leaves_the_single_line_capsule() {
        assert!(fits_one_line("", 300., 1.));
        assert!(fits_one_line("修复登录", 300., 1.));
        assert!(!fits_one_line("a\nb", 300., 1.));
        assert!(!fits_one_line(&"长".repeat(40), 300., 1.));
        assert!(!fits_one_line(&"长".repeat(16), 300., 1.5));
    }
}
