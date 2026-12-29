//! Built-in IDE-style integrated terminal panel inside the right Workspace drawer.
//!
//! Layout hierarchy:
//! - A 32px utility toolbar with a terminal view menu and independent new/external actions.
//! - `终端`: full-height recessed monospace console filling the entire drawer, compact multi-tab
//!   strip with expandable shell profile picker, syntax-tinted prompt/output lines, and a seamless
//!   bottom-docked command prompt bar (`运行` / `后台`).
//! - `后台`: full-height background process manager with quick-launch bar and generous live logs.
//! - `环境`: structured Host OS, active model PowerShell/shell version, clickable detected shells,
//!   CLI toolchain chips, and recent Agent `run_command` executions.

use super::controls::FocusVisibleButton as _;
use std::rc::Rc;

use gpui_kit::AnimationExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Entity, InteractiveElement as _, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px, rems,
};
use quench_core::{
    BackgroundTaskInfo, DetectedShell, HostEnvironment, ShellKind, TerminalSessionInfo,
};

use crate::i18n::Locale;
use crate::icons::Icons;
use crate::state::{TerminalSubTab, ToolCardStatus};
use crate::theme::{
    CARD_RADIUS, ITEM_RADIUS, PILL_RADIUS, TEXT_MICRO_PX, TEXT_MONO_PX, TEXT_SMALL_PX, TEXT_UI_PX,
    ThemeTokens,
};

type PlainHandler = Rc<dyn Fn(&mut Window, &mut App)>;
type StrHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;
type OptStrHandler = Rc<dyn Fn(Option<String>, &mut Window, &mut App)>;
type SubTabHandler = Rc<dyn Fn(TerminalSubTab, &mut Window, &mut App)>;

/// Summary of one `run_command` call recorded in the active session timeline.
#[derive(Debug, Clone)]
pub struct AgentCommandEntry {
    /// Raw command string invoked by the model.
    pub command: String,
    /// Current tool card status (pending / ok / error / cancelled).
    pub status: ToolCardStatus,
    /// Short trailing output or summary preview.
    pub output_preview: String,
}

/// Snapshot handed to [`render`] from [`crate::QuenchApp`].
pub struct TerminalPanelState<'a> {
    /// Auto-detected host OS, shells (with exact versions), and CLI tools.
    pub host_env: Option<&'a HostEnvironment>,
    /// Active sub-view (`Console` / `Background` / `Environment`).
    pub sub_tab: TerminalSubTab,
    /// Whether the compact inline shell profile picker is expanded.
    pub shell_picker_open: bool,
    /// Open interactive terminal tabs.
    pub sessions: &'a [TerminalSessionInfo],
    /// Currently selected interactive terminal tab id.
    pub active_id: Option<&'a str>,
    /// Shell id selected for newly created tabs or background commands.
    pub selected_shell_id: Option<&'a str>,
    /// Last error returned by a terminal command, if any.
    pub terminal_error: Option<&'a str>,
    /// Managed background shell tasks.
    pub background_tasks: &'a [BackgroundTaskInfo],
    /// Expanded background task id showing its live log output.
    pub expanded_bg_task: Option<&'a str>,
    /// Last error returned by a background task command, if any.
    pub bg_error: Option<&'a str>,
    /// Recent `run_command` invocations from the active conversation.
    pub agent_commands: &'a [AgentCommandEntry],
    /// Input entity for typing commands into the active terminal or background runner.
    pub command_input: Entity<InputState>,
    /// Active monospace font family from the GPUI theme.
    pub mono_font: SharedString,
}

/// Callbacks wired from [`crate::QuenchApp`] into the Terminal panel.
#[derive(Clone, Default)]
pub struct TerminalPanelActions {
    /// Switch between `Console` / `Background` / `Environment`.
    pub select_sub_tab: Option<SubTabHandler>,
    /// Toggle the inline shell profile picker bar in the Console sub-view.
    pub toggle_shell_picker: Option<PlainHandler>,
    /// Pick the active shell family (`pwsh`, `powershell`, `cmd`, `git-bash`, `zsh`, `bash`, ...).
    pub select_shell: Option<StrHandler>,
    /// Open a new built-in interactive terminal tab (optional shell id).
    pub new_terminal: Option<OptStrHandler>,
    /// Focus an existing terminal tab by id.
    pub select_terminal: Option<StrHandler>,
    /// Close and terminate a terminal tab by id.
    pub close_terminal: Option<StrHandler>,
    /// Stop and restart a terminal tab's shell process cleanly.
    pub restart_terminal: Option<StrHandler>,
    /// Clear the output transcript of a terminal tab.
    pub clear_terminal: Option<StrHandler>,
    /// Copy a terminal tab's output transcript to the clipboard.
    pub copy_output: Option<StrHandler>,
    /// Execute the typed command inside the active interactive terminal tab.
    pub run_command: Option<PlainHandler>,
    /// Launch the typed command as a managed background process.
    pub run_in_background: Option<PlainHandler>,
    /// Re-run an Agent command inside the active interactive terminal tab.
    pub replay_command: Option<StrHandler>,
    /// Expand or collapse a background task's live log output.
    pub toggle_bg_task: Option<StrHandler>,
    /// Terminate a running background process tree.
    pub stop_bg_task: Option<StrHandler>,
    /// Remove a finished background task entry.
    pub remove_bg_task: Option<StrHandler>,
    /// Explicitly open an external OS terminal window as an optional fallback.
    pub open_external_terminal: Option<PlainHandler>,
}

fn copy(
    locale: Locale,
    zh_cn: &'static str,
    zh_tw: &'static str,
    en: &'static str,
) -> &'static str {
    match locale {
        Locale::ZhCn => zh_cn,
        Locale::ZhTw => zh_tw,
        _ => en,
    }
}

fn short_shell_badge(shell: &DetectedShell) -> String {
    match (shell.kind, &shell.version) {
        (ShellKind::PowerShellCore | ShellKind::WindowsPowerShell, Some(v)) => {
            let short_v: String = v.split('.').take(2).collect::<Vec<_>>().join(".");
            format!("PS {short_v}")
        }
        (ShellKind::PowerShellCore, None) => "PS 7".to_string(),
        (ShellKind::WindowsPowerShell, None) => "PS 5.1".to_string(),
        (_, Some(v)) => {
            let short_v: String = v.split('.').take(2).collect::<Vec<_>>().join(".");
            format!("{} {short_v}", shell.kind.short_label())
        }
        (_, None) => shell.kind.short_label().to_string(),
    }
}

fn short_version(ver: &str) -> String {
    ver.split('.').take(2).collect::<Vec<_>>().join(".")
}

fn prompt_glyph_for_shell(shell_id: &str, shell_name: &str) -> String {
    match shell_id {
        "pwsh" => {
            let ver = shell_name
                .split_whitespace()
                .nth(1)
                .map(short_version)
                .unwrap_or_else(|| "7".to_string());
            format!("PS {ver} ›")
        }
        "powershell" => "PS 5.1 ›".to_string(),
        "cmd" => "CMD ›".to_string(),
        "git-bash" | "bash" => "bash ›".to_string(),
        "zsh" => "zsh ›".to_string(),
        "wsl" => "WSL ›".to_string(),
        _ => "$ ›".to_string(),
    }
}

/// Renders the redesigned full-height IDE-style built-in Terminal workspace panel.
pub fn render(
    locale: Locale,
    state: &TerminalPanelState<'_>,
    actions: &Rc<TerminalPanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let active_session = state
        .active_id
        .and_then(|id| state.sessions.iter().find(|s| s.id == id))
        .or_else(|| state.sessions.first());

    let selected_shell_id = state.selected_shell_id.or_else(|| {
        state
            .host_env
            .and_then(|env| env.default_interactive_shell())
            .map(|s| s.id.as_str())
    });

    let running_bg = state.background_tasks.iter().filter(|t| t.running).count();
    let total_bg = state.background_tasks.len();

    // 1. Sleek top navigation strip: [ 终端 | 后台 (N) | 环境 ]   [ + ] [ 外部 ]
    let top_strip = render_top_strip(
        locale,
        state.sub_tab,
        state.sessions.iter().any(|s| s.running),
        running_bg,
        total_bg,
        selected_shell_id,
        actions,
        tokens,
    );

    // 2. Full-height active sub-view body with crisp VSync entrance animation.
    let body = match state.sub_tab {
        TerminalSubTab::Console => render_console_view(
            locale,
            state.host_env,
            state.sessions,
            active_session,
            selected_shell_id,
            state.shell_picker_open,
            state.terminal_error,
            state.command_input.clone(),
            &state.mono_font,
            actions,
            tokens,
        )
        .into_any_element(),
        TerminalSubTab::Background => render_background_view(
            locale,
            state.host_env,
            selected_shell_id,
            state.background_tasks,
            state.expanded_bg_task,
            state.bg_error,
            state.command_input.clone(),
            &state.mono_font,
            actions,
            tokens,
        )
        .into_any_element(),
        TerminalSubTab::Environment => render_environment_view(
            locale,
            state.host_env,
            state.agent_commands,
            &state.mono_font,
            actions,
            tokens,
        )
        .into_any_element(),
    };

    div()
        .id("terminal-panel-root")
        .flex_1()
        .size_full()
        .min_h(px(0.))
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(top_strip)
        .child(
            div()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .flex()
                .flex_col()
                .child(body)
                .relative()
                .with_animation(
                    ("terminal-subtab-in", state.sub_tab as usize),
                    crate::motion::pop_in(),
                    |el, p| {
                        el.top(px(crate::motion::slide_up(p, 5.0)))
                            .opacity(crate::motion::settle_opacity(p))
                    },
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_top_strip(
    locale: Locale,
    active_sub: TerminalSubTab,
    any_term_running: bool,
    running_bg: usize,
    total_bg: usize,
    selected_shell_id: Option<&str>,
    actions: &Rc<TerminalPanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let bg_label = if running_bg > 0 {
        format!("{} ({running_bg})", copy(locale, "后台", "背景", "Bg"))
    } else if total_bg > 0 {
        format!("{} ({total_bg})", copy(locale, "后台", "背景", "Bg"))
    } else {
        copy(locale, "后台", "背景", "Bg").to_string()
    };

    let tabs = [
        (
            TerminalSubTab::Console,
            "term-sub-console",
            copy(locale, "终端", "終端", "Console").to_string(),
            any_term_running,
        ),
        (
            TerminalSubTab::Background,
            "term-sub-bg",
            bg_label,
            running_bg > 0,
        ),
        (
            TerminalSubTab::Environment,
            "term-sub-env",
            copy(locale, "环境", "環境", "Env").to_string(),
            false,
        ),
    ];

    // The outer dock owns resource tabs. These are modes of one terminal
    // resource, so expose one checked native menu rather than a second tab bar.
    let current = tabs
        .iter()
        .find(|(tab, _, _, _)| *tab == active_sub)
        .expect("terminal view");
    let active_label = current.2.clone();
    let active_indicator = current.3;
    let select = actions.select_sub_tab.clone();
    let switcher = Button::new("terminal-view-switcher")
        .debug_selector(|| "terminal-view-switcher".into())
        .small()
        .ghost()
        .tab_stop(true)
        .h(px(27.))
        .px(px(8.))
        .rounded(px(if tokens.is_steel() { 8. } else { 7. }))
        .bg(if tokens.is_steel() {
            tokens.surface_deep
        } else {
            tokens.surface
        })
        .when(tokens.is_steel(), |b| {
            b.border_1().border_color(tokens.border)
        })
        .accessibility_label(active_label.clone())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(Icons::square_terminal(14., tokens.text_secondary))
                .when(active_indicator, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .size(px(5.))
                            .rounded_full()
                            .bg(tokens.status_ok),
                    )
                })
                .child(
                    div()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary)
                        .child(active_label),
                )
                .child(Icons::chevron_down(10., tokens.text_muted)),
        )
        .dropdown_menu_with_anchor(gpui_kit::Anchor::TopLeft, move |mut menu, _, _| {
            for (tab, _, label, _) in &tabs {
                let tab = *tab;
                let cb = select.clone();
                menu = menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(active_sub == tab)
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &cb {
                                cb(tab, window, cx);
                            }
                        }),
                );
            }
            menu
        });
    let new_cb = actions.new_terminal.clone();
    let new_shell = selected_shell_id.map(str::to_string);
    let ext_cb = actions.open_external_terminal.clone();

    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(6.))
        .h(px(36.))
        .px(px(4.))
        .border_b_1()
        .border_color(tokens.border_subtle)
        .child(switcher)
        .child(
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(3.))
                .child(
                    Button::new("terminal-header-new")
                        .debug_selector(|| "terminal-header-new".into())
                        .xsmall()
                        .tab_stop(true)
                        .accessibility_label(copy(locale, "新建终端", "新增終端機", "New terminal"))
                        .ghost()
                        .icon(Icons::plus(12.5, tokens.accent))
                        .tooltip(copy(
                            locale,
                            "新建内置终端",
                            "新增內建終端機",
                            "New terminal tab",
                        ))
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &new_cb {
                                cb(new_shell.clone(), window, cx);
                            }
                        }),
                )
                .child(
                    Button::new("terminal-header-external")
                        .debug_selector(|| "terminal-header-external".into())
                        .xsmall()
                        .tab_stop(true)
                        .accessibility_label(copy(
                            locale,
                            "打开外部终端",
                            "開啟外部終端機",
                            "Open external terminal",
                        ))
                        .ghost()
                        .icon(Icons::external_link(11.5, tokens.text_muted))
                        .tooltip(copy(
                            locale,
                            "在系统外部终端打开（可选）",
                            "在系統外部終端機開啟（可選）",
                            "Open in external system terminal (optional)",
                        ))
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &ext_cb {
                                cb(window, cx);
                            }
                        }),
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_console_view(
    locale: Locale,
    host_env: Option<&HostEnvironment>,
    sessions: &[TerminalSessionInfo],
    active_session: Option<&TerminalSessionInfo>,
    selected_shell_id: Option<&str>,
    shell_picker_open: bool,
    terminal_error: Option<&str>,
    command_input: Entity<InputState>,
    mono_font: &SharedString,
    actions: &Rc<TerminalPanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    // Compact tab bar + inline shell selector button.
    let mut tabs_left = div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(4.));

    for (idx, session) in sessions.iter().enumerate() {
        let is_active = active_session.is_some_and(|a| a.id == session.id);
        let sel_cb = actions.select_terminal.clone();
        let close_cb = actions.close_terminal.clone();
        let sid_sel = session.id.clone();
        let sid_close = session.id.clone();
        let dot_color = if session.running {
            tokens.status_ok
        } else {
            tokens.text_muted
        };
        let compact_title = match session.shell_id.as_str() {
            "pwsh" => {
                let ver = session
                    .shell_name
                    .split_whitespace()
                    .nth(1)
                    .map(short_version)
                    .unwrap_or_else(|| "7".to_string());
                format!("PS {ver} #{}", idx + 1)
            }
            "powershell" => format!("PS 5.1 #{}", idx + 1),
            _ => format!("{} #{}", session.title, idx + 1),
        };
        tabs_left = tabs_left.child(
            div()
                .relative()
                .overflow_hidden()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.))
                .pl(px(7.))
                .pr(px(2.))
                .py(px(2.))
                .rounded(px(7.))
                .bg(if is_active {
                    tokens.surface
                } else {
                    tokens.surface_deep
                })
                .border_1()
                .border_color(if is_active {
                    if tokens.is_steel() {
                        tokens.border
                    } else {
                        tokens.accent.opacity(0.5)
                    }
                } else {
                    tokens.border_subtle
                })
                .when(is_active && tokens.is_steel(), |el| {
                    el.child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top_0()
                            .h(px(2.))
                            .bg(tokens.border_focus),
                    )
                })
                .child(
                    div()
                        .id(("terminal-tab-select", idx))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.))
                        .cursor_pointer()
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &sel_cb {
                                cb(sid_sel.clone(), window, cx);
                            }
                        })
                        .child(div().size(px(6.)).rounded_full().bg(dot_color))
                        .child(
                            div()
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .text_color(if is_active {
                                    tokens.text_primary
                                } else {
                                    tokens.text_secondary
                                })
                                .whitespace_nowrap()
                                .child(compact_title),
                        ),
                )
                .child(
                    Button::new(("terminal-tab-close", idx))
                        .xsmall()
                        .ghost()
                        .w(px(17.))
                        .h(px(17.))
                        .icon(Icons::close(9.0, tokens.text_muted))
                        .tooltip(copy(locale, "关闭终端", "關閉終端機", "Close tab"))
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &close_cb {
                                cb(sid_close.clone(), window, cx);
                            }
                        }),
                ),
        );
    }

    let selected_shell_label = host_env
        .and_then(|env| {
            selected_shell_id
                .and_then(|id| env.find_shell(id))
                .or_else(|| env.default_interactive_shell())
        })
        .map(short_shell_badge)
        .unwrap_or_else(|| "Shell".to_string());
    let toggle_picker_cb = actions.toggle_shell_picker.clone();

    let tab_bar = div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(6.))
        .child(tabs_left)
        .child(
            div()
                .flex_none()
                .rounded(px(7.))
                .border_1()
                .border_color(if shell_picker_open {
                    if tokens.is_steel() {
                        tokens.border_focus
                    } else {
                        tokens.accent.opacity(0.55)
                    }
                } else if tokens.is_steel() {
                    tokens.border
                } else {
                    tokens.border_subtle
                })
                .bg(if shell_picker_open {
                    if tokens.is_steel() {
                        tokens.active
                    } else {
                        tokens.accent_tint
                    }
                } else if tokens.is_steel() {
                    tokens.surface_deep
                } else {
                    tokens.surface
                })
                .child(
                    Button::new("terminal-shell-picker-toggle")
                        .xsmall()
                        .ghost()
                        .label(SharedString::from(format!("{selected_shell_label} ▾")))
                        .tooltip(copy(
                            locale,
                            "选择新建终端或后台任务使用的 Shell",
                            "選擇新增終端機或背景任務使用的 Shell",
                            "Choose shell for new terminals & background commands",
                        ))
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &toggle_picker_cb {
                                cb(window, cx);
                            }
                        }),
                ),
        );

    // Optional collapsible inline shell picker bar (zero height when closed!).
    let shell_picker_bar = shell_picker_open.then(|| {
        let mut row = div()
            .flex_none()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(4.))
            .p(px(6.))
            .rounded(px(8.))
            .bg(if tokens.is_steel() {
                tokens.surface_deep
            } else {
                tokens.surface
            })
            .border_1()
            .border_color(if tokens.is_steel() {
                tokens.border
            } else {
                tokens.border_subtle
            });
        if let Some(env) = host_env {
            for (idx, shell) in env.shells.iter().enumerate() {
                let active = selected_shell_id == Some(shell.id.as_str());
                let new_cb = actions.new_terminal.clone();
                let sel_cb = actions.select_shell.clone();
                let sid = shell.id.clone();
                let badge = if shell.is_default_for_tools {
                    format!(
                        "{} · {}",
                        short_shell_badge(shell),
                        copy(locale, "默认", "預設", "Default")
                    )
                } else {
                    short_shell_badge(shell)
                };
                row = row.child(
                    div()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(if active {
                            if tokens.is_steel() {
                                tokens.border_focus
                            } else {
                                tokens.accent.opacity(0.55)
                            }
                        } else if tokens.is_steel() {
                            tokens.border
                        } else {
                            tokens.border_subtle
                        })
                        .bg(if active {
                            if tokens.is_steel() {
                                tokens.active
                            } else {
                                tokens.accent_tint
                            }
                        } else if tokens.is_steel() {
                            tokens.surface
                        } else {
                            tokens.surface_deep
                        })
                        .child(
                            Button::new(("terminal-shell-pick", idx))
                                .xsmall()
                                .ghost()
                                .selected(active)
                                .tooltip(SharedString::from(format!(
                                    "{} — {}",
                                    shell.name,
                                    copy(
                                        locale,
                                        "点击切换并开启新终端",
                                        "點擊切換並開啟新終端機",
                                        "Click to select & open tab"
                                    )
                                )))
                                .label(SharedString::from(badge))
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &sel_cb {
                                        cb(sid.clone(), window, cx);
                                    }
                                    if let Some(cb) = &new_cb {
                                        cb(Some(sid.clone()), window, cx);
                                    }
                                }),
                        ),
                );
            }
        }
        row.relative()
            .with_animation("shell-picker-in", crate::motion::pop_in(), |el, p| {
                el.top(px(crate::motion::slide_down(p, 5.0)))
                    .opacity(crate::motion::disclosure_opacity(p))
            })
    });

    // Unified full-height recessed terminal frame:
    // [ status header bar ] / [ flex_1 scrollable color-tinted console ] / [ bottom docked prompt ]
    let frame = match active_session {
        Some(session) => {
            let restart_cb = actions.restart_terminal.clone();
            let clear_cb = actions.clear_terminal.clone();
            let copy_cb = actions.copy_output.clone();
            let sid_r = session.id.clone();
            let sid_c = session.id.clone();
            let out_copy = session.output.clone();
            let prompt_prefix = prompt_glyph_for_shell(&session.shell_id, &session.shell_name);
            let cwd_label = session.cwd.display().to_string();

            let status_bar = div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .px(px(9.))
                .py(px(5.))
                .bg(tokens.surface)
                .border_b_1()
                .border_color(tokens.border_subtle)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .child(div().flex_none().size(px(6.5)).rounded_full().bg(
                            if session.running {
                                tokens.status_ok
                            } else {
                                tokens.status_error
                            },
                        ))
                        .child(
                            div()
                                .flex_none()
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .text_color(tokens.text_primary)
                                .whitespace_nowrap()
                                .child(session.shell_name.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted)
                                .child(cwd_label),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(2.))
                        .child(
                            Button::new("terminal-restart")
                                .xsmall()
                                .ghost()
                                .icon(Icons::refresh(11.0, tokens.text_secondary))
                                .tooltip(copy(
                                    locale,
                                    "中断并重启终端 (Ctrl+C / Reset)",
                                    "中斷並重啟終端機 (Ctrl+C / Reset)",
                                    "Interrupt & restart terminal",
                                ))
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &restart_cb {
                                        cb(sid_r.clone(), window, cx);
                                    }
                                }),
                        )
                        .child(
                            Button::new("terminal-clear")
                                .xsmall()
                                .ghost()
                                .label(copy(locale, "清屏", "清除", "Clear"))
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &clear_cb {
                                        cb(sid_c.clone(), window, cx);
                                    }
                                }),
                        )
                        .child(
                            Button::new("terminal-copy")
                                .xsmall()
                                .ghost()
                                .icon(Icons::copy(11.0, tokens.text_secondary))
                                .tooltip(copy(
                                    locale,
                                    "复制终端输出",
                                    "複製終端機輸出",
                                    "Copy output",
                                ))
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &copy_cb {
                                        cb(out_copy.clone(), window, cx);
                                    }
                                }),
                        ),
                );

            let console_lines = render_terminal_lines(&session.output, mono_font, tokens);
            let output_body = div()
                .id("terminal-console-output")
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_y_scroll()
                .p(px(10.))
                .bg(tokens.surface_deep)
                .child(console_lines);

            let prompt_bar = render_docked_prompt_bar(
                locale,
                &prompt_prefix,
                command_input,
                mono_font,
                actions,
                tokens,
            );

            div()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(CARD_RADIUS))
                .bg(tokens.surface_deep)
                .border_1()
                .border_color(tokens.border_subtle)
                .child(status_bar)
                .child(output_body)
                .child(prompt_bar)
                .into_any_element()
        }
        None => {
            let start_cb = actions.new_terminal.clone();
            let start_shell = selected_shell_id.map(str::to_string);
            let default_label = host_env
                .and_then(|e| e.default_tool_shell())
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "Shell".to_string());
            let prompt_bar =
                render_docked_prompt_bar(locale, "›", command_input, mono_font, actions, tokens);
            div()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(CARD_RADIUS))
                .bg(tokens.surface_deep)
                .border_1()
                .border_color(if tokens.is_steel() {
                    tokens.border
                } else {
                    tokens.border_subtle
                })
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(10.))
                        .px(px(16.))
                        .py(px(12.))
                        .child(
                            div()
                                .size(px(40.))
                                .rounded(px(10.))
                                .bg(if tokens.is_steel() {
                                    tokens.surface
                                } else {
                                    tokens.accent_tint
                                })
                                .when(tokens.is_steel(), |el| {
                                    el.border_1().border_color(tokens.border)
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(Icons::square_terminal(
                                    18.,
                                    if tokens.is_steel() {
                                        tokens.text_muted
                                    } else {
                                        tokens.accent
                                    },
                                )),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.text_secondary)
                                .child(format!(
                                    "{}{default_label}",
                                    copy(locale, "默认就绪：", "預設就緒：", "Ready with: ")
                                )),
                        )
                        .child(
                            Button::new("terminal-empty-launch")
                                .small()
                                .h(px(30.))
                                .rounded(px(6.))
                                .primary()
                                .label(copy(
                                    locale,
                                    "开启内置终端",
                                    "開啟內建終端機",
                                    "Start Terminal",
                                ))
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &start_cb {
                                        cb(start_shell.clone(), window, cx);
                                    }
                                })
                                .keyboard_focus_ring(),
                        ),
                )
                .child(prompt_bar)
                .into_any_element()
        }
    };

    div()
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(tab_bar)
        .children(shell_picker_bar)
        .children(terminal_error.map(|err| {
            div()
                .flex_none()
                .px(px(8.))
                .py(px(4.))
                .rounded(px(ITEM_RADIUS))
                .bg(tokens.status_error.opacity(0.10))
                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                .text_color(tokens.status_error)
                .child(SharedString::from(err.to_string()))
        }))
        .child(frame)
}

fn render_terminal_lines(
    output: &str,
    mono_font: &SharedString,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let mut stack = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(1.5))
        .font_family(mono_font.clone())
        .text_size(px(TEXT_MONO_PX))
        .line_height(rems(1.42));

    if output.is_empty() {
        return stack.child(div().text_color(tokens.text_muted).child("Ready."));
    }

    // Bound rendered tail lines to keep high-Hz painting instant even with 256 KiB buffers.
    let all_lines: Vec<&str> = output.lines().collect();
    let start = all_lines.len().saturating_sub(400);
    for (i, line) in all_lines[start..].iter().enumerate() {
        if let Some(rest) = line
            .strip_prefix("PS> ")
            .or_else(|| line.strip_prefix("$ "))
            .or_else(|| line.strip_prefix("> "))
        {
            let prefix = if line.starts_with("PS> ") {
                "PS› "
            } else if line.starts_with("$ ") {
                "$ "
            } else {
                "› "
            };
            stack = stack.child(
                div()
                    .when(i > 0, |el| el.mt(px(5.)))
                    .flex()
                    .flex_row()
                    .gap(px(2.))
                    .child(div().flex_none().text_color(tokens.accent).child(prefix))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_color(tokens.text_primary)
                            .child(SharedString::from(rest.to_string())),
                    ),
            );
        } else if line.starts_with("[process exited with code 0]") {
            stack = stack.child(
                div()
                    .mt(px(4.))
                    .text_color(tokens.status_ok)
                    .child(SharedString::from((*line).to_string())),
            );
        } else if line.starts_with("[process exited") || line.starts_with("[process stopped]") {
            stack = stack.child(
                div()
                    .mt(px(4.))
                    .text_color(tokens.status_error)
                    .child(SharedString::from((*line).to_string())),
            );
        } else if (line.starts_with('[') && line.ends_with(']')) || line.starts_with("--- terminal")
        {
            stack = stack.child(
                div()
                    .text_color(tokens.text_muted)
                    .child(SharedString::from((*line).to_string())),
            );
        } else {
            stack = stack.child(div().text_color(tokens.text_primary.opacity(0.92)).child(
                SharedString::from(if line.is_empty() {
                    " ".to_string()
                } else {
                    (*line).to_string()
                }),
            ));
        }
    }

    stack
}

fn render_docked_prompt_bar(
    locale: Locale,
    prompt_prefix: &str,
    command_input: Entity<InputState>,
    mono_font: &SharedString,
    actions: &Rc<TerminalPanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let run_cb = actions.run_command.clone();
    let bg_cb = actions.run_in_background.clone();
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .px(px(8.))
        .py(px(6.))
        .bg(if tokens.is_steel() {
            tokens.surface_deep
        } else {
            tokens.surface
        })
        .border_t_1()
        .border_color(if tokens.is_steel() {
            tokens.border
        } else {
            tokens.border_subtle
        })
        .child(
            div()
                .flex_none()
                .font_family(mono_font.clone())
                .text_size(px(TEXT_MICRO_PX))
                .text_color(tokens.accent)
                .whitespace_nowrap()
                .child(SharedString::from(prompt_prefix.to_string())),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .child(Input::new(&command_input).small()),
        )
        .child(
            Button::new("terminal-run-btn")
                .xsmall()
                .primary()
                .label(copy(locale, "运行", "執行", "Run"))
                .on_click(move |_, window, cx| {
                    if let Some(cb) = &run_cb {
                        cb(window, cx);
                    }
                }),
        )
        .child(
            Button::new("terminal-bg-btn")
                .xsmall()
                .outline()
                .label(copy(locale, "后台", "背景", "Bg"))
                .tooltip(copy(
                    locale,
                    "将此命令放入后台进程运行（开发服务、监听任务等）",
                    "將此指令放入背景程序執行（開發服務、監聽任務等）",
                    "Launch command as a managed background process",
                ))
                .on_click(move |_, window, cx| {
                    if let Some(cb) = &bg_cb {
                        cb(window, cx);
                    }
                }),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_background_view(
    locale: Locale,
    host_env: Option<&HostEnvironment>,
    selected_shell_id: Option<&str>,
    tasks: &[BackgroundTaskInfo],
    expanded_id: Option<&str>,
    bg_error: Option<&str>,
    command_input: Entity<InputState>,
    mono_font: &SharedString,
    actions: &Rc<TerminalPanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let bg_cb = actions.run_in_background.clone();
    let shell_label = host_env
        .and_then(|e| {
            selected_shell_id
                .and_then(|id| e.find_shell(id))
                .or_else(|| e.default_tool_shell())
        })
        .map(short_shell_badge)
        .unwrap_or_else(|| "Shell".to_string());

    let launcher = div()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(12.))
        .rounded(px(CARD_RADIUS))
        .bg(if tokens.is_steel() {
            tokens.surface_deep
        } else {
            tokens.surface
        })
        .border_1()
        .border_color(if tokens.is_steel() {
            tokens.border
        } else {
            tokens.border_subtle
        })
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary)
                        .child(copy(
                            locale,
                            "启动后台任务",
                            "啟動背景任務",
                            "Start Background Task",
                        )),
                )
                .child(
                    div()
                        .px(px(6.))
                        .py(px(1.5))
                        .rounded(px(PILL_RADIUS))
                        .bg(tokens.surface_deep)
                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted)
                        .child(shell_label),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(Input::new(&command_input).small()),
                )
                .child(
                    Button::new("terminal-bg-launch")
                        .small()
                        .primary()
                        .label(copy(locale, "后台启动", "背景啟動", "Start"))
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &bg_cb {
                                cb(window, cx);
                            }
                        }),
                ),
        );

    let mut list = div()
        .id("terminal-bg-list")
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.))
        .overflow_y_scroll();

    if let Some(err) = bg_error {
        list = list.child(
            div()
                .p(px(8.))
                .rounded(px(ITEM_RADIUS))
                .bg(tokens.status_error.opacity(0.10))
                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                .text_color(tokens.status_error)
                .child(SharedString::from(err.to_string())),
        );
    }

    if tasks.is_empty() {
        list = list.child(
            div()
                .flex_1()
                .min_h(px(160.))
                .rounded(px(CARD_RADIUS))
                .bg(tokens.surface_deep)
                .border_1()
                .border_color(if tokens.is_steel() {
                    tokens.border
                } else {
                    tokens.border_subtle
                })
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(if tokens.is_steel() { 10. } else { 6. }))
                .p(px(if tokens.is_steel() { 22. } else { 16. }))
                .child(
                    div()
                        .size(px(if tokens.is_steel() { 40. } else { 24. }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(tokens.is_steel(), |el| {
                            el.rounded(px(10.))
                                .bg(tokens.surface)
                                .border_1()
                                .border_color(tokens.border)
                        })
                        .child(Icons::square_terminal(18.0, tokens.text_muted)),
                )
                .child(
                    div()
                        .text_center()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_muted)
                        .child(copy(
                            locale,
                            "暂无后台进程。适合运行开发服务器、监听构建或长驻服务。",
                            "暫無背景程序。適合執行開發伺服器、監聽建置或常駐服務。",
                            "No background processes. Ideal for dev servers, watchers, or long builds.",
                        )),
                ),
        );
    }

    for (idx, task) in tasks.iter().enumerate() {
        let is_expanded = expanded_id == Some(task.id.as_str()) || tasks.len() == 1;
        let toggle_cb = actions.toggle_bg_task.clone();
        let stop_cb = actions.stop_bg_task.clone();
        let rem_cb = actions.remove_bg_task.clone();
        let tid_toggle = task.id.clone();
        let tid_stop = task.id.clone();
        let tid_rem = task.id.clone();
        let dot_color = if task.running {
            tokens.accent
        } else if task.exit_code == Some(0) {
            tokens.status_ok
        } else {
            tokens.status_error
        };
        let status_label = if task.running {
            copy(locale, "运行中", "執行中", "Running").to_string()
        } else if let Some(code) = task.exit_code {
            format!("exit {code}")
        } else {
            copy(locale, "已停止", "已停止", "Stopped").to_string()
        };

        let mut card = div()
            .flex_none()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(CARD_RADIUS))
            .bg(if tokens.is_steel() {
                tokens.surface_deep
            } else {
                tokens.surface
            })
            .border_1()
            .border_color(if tokens.is_steel() {
                tokens.border
            } else {
                tokens.border_subtle
            })
            .child(
                div()
                    .id(("terminal-bg-row", idx))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .px(px(9.))
                    .py(px(7.))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &toggle_cb {
                            cb(tid_toggle.clone(), window, cx);
                        }
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(div().size(px(7.)).rounded_full().bg(dot_color))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .font_family(mono_font.clone())
                                            .text_size(px(TEXT_MONO_PX))
                                            .text_color(tokens.text_primary)
                                            .child(task.command.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted)
                                    .child(format!(
                                        "{} · {} · {}",
                                        task.id,
                                        status_label,
                                        if task.shell_name.is_empty() {
                                            "Shell"
                                        } else {
                                            task.shell_name.as_str()
                                        }
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.))
                            .when(task.running, |btns| {
                                btns.child(
                                    Button::new(("terminal-bg-stop", idx))
                                        .xsmall()
                                        .ghost()
                                        .icon(Icons::stop(11.5, tokens.status_error))
                                        .label(copy(locale, "停止", "停止", "Stop"))
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            if let Some(cb) = &stop_cb {
                                                cb(tid_stop.clone(), window, cx);
                                            }
                                        }),
                                )
                            })
                            .when(!task.running, |btns| {
                                btns.child(
                                    Button::new(("terminal-bg-remove", idx))
                                        .xsmall()
                                        .ghost()
                                        .icon(Icons::close(11.0, tokens.text_muted))
                                        .tooltip(copy(locale, "移除记录", "移除紀錄", "Remove"))
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            if let Some(cb) = &rem_cb {
                                                cb(tid_rem.clone(), window, cx);
                                            }
                                        }),
                                )
                            }),
                    ),
            );

        if is_expanded {
            let anim_id = SharedString::from(format!("terminal-bg-log-in-{}", task.id));
            card = card.child(
                div()
                    .id(("terminal-bg-log", idx))
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .p(px(9.))
                    .border_t_1()
                    .border_color(if tokens.is_steel() {
                        tokens.border
                    } else {
                        tokens.border_subtle
                    })
                    .bg(if tokens.is_steel() {
                        tokens.surface
                    } else {
                        tokens.surface_deep
                    })
                    .font_family(mono_font.clone())
                    .text_size(px(TEXT_MONO_PX))
                    .line_height(rems(1.42))
                    .text_color(tokens.text_secondary)
                    .child(if task.logs.trim().is_empty() {
                        SharedString::from(copy(
                            locale,
                            "(暂无输出)",
                            "(尚無輸出)",
                            "(no output yet)",
                        ))
                    } else {
                        SharedString::from(task.logs.clone())
                    })
                    .relative()
                    .with_animation(anim_id, crate::motion::pop_in(), |el, p| {
                        el.top(px(crate::motion::slide_down(p, 5.0)))
                            .opacity(crate::motion::disclosure_opacity(p))
                    }),
            );
        }
        list = list.child(card);
    }

    div()
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(launcher)
        .child(list)
}

fn render_environment_view(
    locale: Locale,
    host_env: Option<&HostEnvironment>,
    agent_commands: &[AgentCommandEntry],
    mono_font: &SharedString,
    actions: &Rc<TerminalPanelActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let mut scroll = div()
        .id("terminal-env-scroll")
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .flex()
        .flex_col()
        .gap(px(12.))
        .overflow_y_scroll();

    if host_env.is_none() {
        scroll = scroll.child(
            div()
                .debug_selector(|| "terminal-env-pending".into())
                .flex_none()
                .w_full()
                .flex()
                .items_center()
                .gap(px(8.))
                .p(px(12.))
                .rounded(px(CARD_RADIUS))
                .bg(if tokens.is_steel() {
                    tokens.surface_deep
                } else {
                    tokens.surface
                })
                .when(tokens.is_steel(), |el| {
                    el.border_1().border_color(tokens.border)
                })
                .child(Icons::square_terminal(15., tokens.text_secondary))
                .child(
                    div()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary)
                        .child(copy(
                            locale,
                            "暂时没有可显示的环境信息。",
                            "暫時沒有可顯示的環境資訊。",
                            "No environment information available yet.",
                        )),
                ),
        );
    }

    // Card 1: Host OS & Model Default Shell.
    if let Some(env) = host_env {
        let mut overview = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(9.))
            .px(px(12.))
            .py(px(crate::theme::FORM_ROW_GAP))
            .rounded(px(CARD_RADIUS))
            .bg(if tokens.is_steel() {
                tokens.surface_deep
            } else {
                tokens.surface
            })
            .border_1()
            .border_color(if tokens.is_steel() {
                tokens.border
            } else {
                tokens.border_subtle
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(tokens.ui_text(TEXT_UI_PX))
                            .text_color(tokens.text_primary)
                            .child(copy(
                                locale,
                                "本机与模型默认环境",
                                "本機與模型預設環境",
                                "Host & Model Default Shell",
                            )),
                    )
                    .child(
                        div()
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(px(PILL_RADIUS))
                            .bg(tokens.surface_deep)
                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                            .text_color(tokens.text_secondary)
                            .child(env.os_label.clone()),
                    ),
            );

        if let Some(def) = env.default_tool_shell() {
            let chain_badge = if def.supports_logical_chaining {
                copy(locale, "支持 && / ||", "支援 && / ||", "supports && / ||")
            } else {
                copy(
                    locale,
                    "不支持 &&（已提醒模型）",
                    "不支援 &&（已提醒模型）",
                    "no && (model notified)",
                )
            };
            overview = overview.child(
                div()
                    .p(px(8.))
                    .rounded(px(ITEM_RADIUS))
                    .bg(if tokens.is_steel() {
                        tokens.surface
                    } else {
                        tokens.accent_tint
                    })
                    .border_1()
                    .border_color(if tokens.is_steel() {
                        tokens.border
                    } else {
                        tokens.accent.opacity(0.32)
                    })
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(tokens.text_primary)
                            .child(format!(
                                "{}{}",
                                copy(
                                    locale,
                                    "模型默认调用：",
                                    "模型預設呼叫：",
                                    "Active tool shell: "
                                ),
                                def.name
                            )),
                    )
                    .child(
                        div()
                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                            .text_color(tokens.text_secondary)
                            .child(format!(
                                "{chain_badge} · {}",
                                copy(
                                    locale,
                                    "已自动注入系统提示词 · 隐藏运行零弹窗",
                                    "已自動注入系統提示詞 · 隱藏執行零彈窗",
                                    "Injected into system prompt · zero console popup"
                                )
                            )),
                    ),
            );
        }
        scroll = scroll.child(overview);

        // Card 2: All detected shells with 1-click launch.
        if !env.shells.is_empty() {
            let mut shells_card = div()
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(9.))
                .px(px(12.))
                .py(px(crate::theme::FORM_ROW_GAP))
                .rounded(px(CARD_RADIUS))
                .bg(if tokens.is_steel() {
                    tokens.surface_deep
                } else {
                    tokens.surface
                })
                .border_1()
                .border_color(if tokens.is_steel() {
                    tokens.border
                } else {
                    tokens.border_subtle
                })
                .child(
                    div()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary)
                        .child(format!(
                            "{} ({})",
                            copy(locale, "已探测 Shell", "已偵測 Shell", "Detected Shells"),
                            env.shells.len()
                        )),
                );

            for (idx, shell) in env.shells.iter().enumerate() {
                let new_cb = actions.new_terminal.clone();
                let sel_cb = actions.select_shell.clone();
                let sub_cb = actions.select_sub_tab.clone();
                let sid = shell.id.clone();
                shells_card = shells_card.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(ITEM_RADIUS))
                        .bg(if tokens.is_steel() {
                            tokens.surface
                        } else {
                            tokens.surface_deep
                        })
                        .border_1()
                        .border_color(if shell.is_default_for_tools {
                            if tokens.is_steel() {
                                tokens.border_focus
                            } else {
                                tokens.accent.opacity(0.35)
                            }
                        } else if tokens.is_steel() {
                            tokens.border
                        } else {
                            tokens.border_subtle
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(px(1.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(5.))
                                        .child(
                                            div()
                                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                                .text_color(tokens.text_primary)
                                                .child(shell.name.clone()),
                                        )
                                        .when(shell.is_default_for_tools, |row| {
                                            row.child(
                                                div()
                                                    .px(px(5.))
                                                    .py(px(0.5))
                                                    .rounded(px(4.))
                                                    .bg(tokens.accent_tint)
                                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                                    .text_color(tokens.accent)
                                                    .child(copy(locale, "默认", "預設", "Default")),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .font_family(mono_font.clone())
                                        .text_size(px(TEXT_MICRO_PX))
                                        .text_color(tokens.text_muted)
                                        .child(shell.program.display().to_string()),
                                ),
                        )
                        .child(
                            Button::new(("terminal-env-open-shell", idx))
                                .xsmall()
                                .outline()
                                .label(copy(locale, "开启", "開啟", "Open"))
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &sel_cb {
                                        cb(sid.clone(), window, cx);
                                    }
                                    if let Some(cb) = &new_cb {
                                        cb(Some(sid.clone()), window, cx);
                                    }
                                    if let Some(cb) = &sub_cb {
                                        cb(TerminalSubTab::Console, window, cx);
                                    }
                                }),
                        ),
                );
            }
            scroll = scroll.child(shells_card);
        }

        // Card 3: Detected CLI dev tools.
        if !env.tools.is_empty() {
            let mut chips = div().flex().flex_row().flex_wrap().gap(px(5.));
            for tool in &env.tools {
                let text = match &tool.version {
                    Some(v) => format!("{} {}", tool.name, short_version(v)),
                    None => tool.name.clone(),
                };
                chips = chips.child(
                    div()
                        .px(px(7.))
                        .py(px(3.))
                        .rounded(px(6.))
                        .bg(if tokens.is_steel() {
                            tokens.surface
                        } else {
                            tokens.surface_deep
                        })
                        .border_1()
                        .border_color(if tokens.is_steel() {
                            tokens.border
                        } else {
                            tokens.border_subtle
                        })
                        .font_family(mono_font.clone())
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_secondary)
                        .child(text),
                );
            }
            scroll = scroll.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(9.))
                    .px(px(12.))
                    .py(px(crate::theme::FORM_ROW_GAP))
                    .rounded(px(CARD_RADIUS))
                    .bg(if tokens.is_steel() {
                        tokens.surface_deep
                    } else {
                        tokens.surface
                    })
                    .border_1()
                    .border_color(if tokens.is_steel() {
                        tokens.border
                    } else {
                        tokens.border_subtle
                    })
                    .child(
                        div()
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(tokens.text_secondary)
                            .child(format!(
                                "{} ({})",
                                copy(
                                    locale,
                                    "已探测开发工具",
                                    "已偵測開發工具",
                                    "Detected CLI Tools"
                                ),
                                env.tools.len()
                            )),
                    )
                    .child(chips),
            );
        }
    }

    // Card 4: Recent Agent `run_command` executions.
    if !agent_commands.is_empty() {
        let mut agent_card = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(9.))
            .px(px(12.))
            .py(px(crate::theme::FORM_ROW_GAP))
            .rounded(px(CARD_RADIUS))
            .bg(if tokens.is_steel() {
                tokens.surface_deep
            } else {
                tokens.surface
            })
            .border_1()
            .border_color(if tokens.is_steel() {
                tokens.border
            } else {
                tokens.border_subtle
            })
            .child(
                div()
                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                    .text_color(tokens.text_secondary)
                    .child(format!(
                        "{} ({})",
                        copy(
                            locale,
                            "最近 Agent 命令",
                            "最近 Agent 指令",
                            "Recent Agent Commands"
                        ),
                        agent_commands.len()
                    )),
            );

        for (idx, item) in agent_commands.iter().enumerate() {
            let replay_cb = actions.replay_command.clone();
            let sub_cb = actions.select_sub_tab.clone();
            let cmd_text = item.command.clone();
            let dot_color = tokens.tool_status_color(item.status);
            agent_card = agent_card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(ITEM_RADIUS))
                    .bg(if tokens.is_steel() {
                        tokens.surface
                    } else {
                        tokens.surface_deep
                    })
                    .border_1()
                    .border_color(if tokens.is_steel() {
                        tokens.border
                    } else {
                        tokens.border_subtle
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(div().size(px(6.)).rounded_full().bg(dot_color))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .font_family(mono_font.clone())
                                            .text_size(px(TEXT_MONO_PX))
                                            .text_color(tokens.text_primary)
                                            .child(item.command.clone()),
                                    ),
                            )
                            .child(
                                Button::new(("terminal-agent-replay", idx))
                                    .xsmall()
                                    .ghost()
                                    .label(copy(locale, "在终端重跑", "在終端重跑", "Run"))
                                    .on_click(move |_, window, cx| {
                                        if let Some(cb) = &sub_cb {
                                            cb(TerminalSubTab::Console, window, cx);
                                        }
                                        if let Some(cb) = &replay_cb {
                                            cb(cmd_text.clone(), window, cx);
                                        }
                                    }),
                            ),
                    )
                    .when(!item.output_preview.is_empty(), |box_el| {
                        box_el.child(
                            div()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .font_family(mono_font.clone())
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted)
                                .child(item.output_preview.clone()),
                        )
                    }),
            );
        }
        scroll = scroll.child(agent_card);
    }

    scroll
}

#[cfg(all(test, feature = "ui-test-support"))]
mod compact_workspace_chrome_tests {
    use super::*;
    use gpui_kit::{AppContext as _, Context, Render, TestAppContext};
    struct Scene {
        mode: UiThemeMode,
        width: f32,
        tab: TerminalSubTab,
    }
    use crate::state::UiThemeMode;
    impl Render for Scene {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let weak = cx.weak_entity();
            let actions = Rc::new(TerminalPanelActions {
                select_sub_tab: Some(Rc::new(move |tab, _, cx| {
                    let _ = weak.update(cx, |v, cx| {
                        v.tab = tab;
                        cx.notify()
                    });
                })),
                ..Default::default()
            });
            div().w(px(self.width)).child(render_top_strip(
                Locale::ZhCn,
                self.tab,
                false,
                0,
                0,
                None,
                &actions,
                &ThemeTokens::for_mode(self.mode),
            ))
        }
    }
    #[gpui_kit::test]
    fn compact_terminal_tabs_stay_aligned_and_switch_without_running_commands(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        for (width, mode) in [(256., UiThemeMode::PiDark), (540., UiThemeMode::PureWhite)] {
            let (send, receive) = std::sync::mpsc::sync_channel(1);
            let (_, w) = cx.add_window_view(move |window, cx| {
                let scene = cx.new(|_| Scene {
                    width,
                    mode,
                    tab: TerminalSubTab::Console,
                });
                send.send(scene.clone()).unwrap();
                gpui_kit::base::Root::new(scene, window, cx)
            });
            let view = receive.recv().unwrap();
            w.update(|w, cx| w.draw(cx).clear(cx));
            let trigger = w.debug_bounds("terminal-view-switcher").unwrap();
            let new_button = w.debug_bounds("terminal-header-new").unwrap();
            let external = w.debug_bounds("terminal-header-external").unwrap();
            assert!(trigger.right() <= new_button.left() && external.right() <= px(width));
            assert_eq!(trigger.size.height, px(27.));
            w.simulate_click(trigger.center(), Default::default());
            w.run_until_parked();
            w.update(|w, cx| w.draw(cx).clear(cx));
            assert_eq!(
                view.read_with(w, |scene, _| scene.tab),
                TerminalSubTab::Console
            );
            w.simulate_keystrokes("down down enter");
            w.run_until_parked();
            w.update(|w, cx| w.draw(cx).clear(cx));
            assert_ne!(
                view.read_with(w, |scene, _| scene.tab),
                TerminalSubTab::Console
            );
        }
    }
}
