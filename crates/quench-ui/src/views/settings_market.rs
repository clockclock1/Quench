//! Phase 2B Settings Studio panels: Plugin / MCP / Skill Marketplaces, Plugin Consents,
//! Projects Manager + Git Clone, External Session Auto-Discovery + Markdown Export,
//! S3/R2 Cloud Sync + Data Directory Relocation, WebUI QR + Paired Devices, and Update Installer.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, InteractiveElement as _, IntoElement, ParentElement, SharedString, Styled, Window, div,
    img, px,
};
use quench_core::{
    AppSettings, DiscoveredExternalSession, MarketplaceCatalog, McpMarketEntry, PluginConsentScope,
    PluginMarketEntry, ProjectRecord, ReleaseInfo, SessionMeta, SkillMarketEntry, WebUiStatus,
    filter_marketplace, pick_platform_asset, render_pairing_badge_svg,
};

use crate::bridge::PluginSummary;
use crate::i18n::{Locale, TextKey, t};
use crate::icons::Icons;
use crate::theme::{
    CARD_RADIUS, ITEM_RADIUS, PILL_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, TEXT_UI_PX, ThemeTokens,
};
use crate::views::gpui_image_from_mime_bytes;
use crate::views::settings::{
    SettingsActions, SettingsInputs, field, settings_card, tool_choice_chip,
};

type Handler = Rc<dyn Fn(&mut Window, &mut App)>;

fn call(action: &Option<Handler>, window: &mut Window, cx: &mut App) {
    if let Some(action) = action {
        action(window, cx);
    }
}

fn monogram(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "P".to_string())
}

fn is_zh(locale: Locale) -> bool {
    matches!(locale, Locale::ZhCn | Locale::ZhTw)
}

fn status_banner(
    id: &'static str,
    feedback: Option<&(bool, String)>,
    tokens: &ThemeTokens,
) -> Option<impl IntoElement + use<>> {
    let (ok, msg) = feedback?;
    Some(
        Label::new(SharedString::from(msg.clone()))
            .id(id)
            .text_size(px(TEXT_MICRO_PX))
            .text_color(if *ok {
                tokens.status_ok
            } else {
                tokens.status_error
            }),
    )
}

/// Renders the PI-Desktop style Plugin Marketplace card grid + Plugin Consent scopes.
#[allow(clippy::too_many_arguments)]
pub fn render_plugin_marketplace(
    locale: Locale,
    catalog: &MarketplaceCatalog,
    query: &str,
    installed: &[PluginSummary],
    consents: &BTreeMap<String, BTreeSet<PluginConsentScope>>,
    feedback: Option<&(bool, String)>,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let filtered = filter_marketplace(catalog, query);
    let zh = is_zh(locale);
    let heading = if zh {
        format!("插件市场 ({})", filtered.plugins.len())
    } else {
        format!("Plugin Marketplace ({})", filtered.plugins.len())
    };

    let mut grid = div().flex().flex_row().flex_wrap().gap(px(10.0)).w_full();

    for (idx, entry) in filtered.plugins.iter().enumerate() {
        let already_installed = installed.iter().any(|p| {
            p.name.eq_ignore_ascii_case(&entry.id) || p.name.eq_ignore_ascii_case(&entry.name)
        });
        let install_entry: PluginMarketEntry = entry.clone();
        let uninstall_id = entry.id.clone();
        let a_inst = actions.clone();
        let a_uninst = actions.clone();

        let mut cap_pills = div().flex().flex_row().flex_wrap().gap(px(4.0));
        for (c_idx, cap) in entry.capabilities.iter().take(4).enumerate() {
            cap_pills = cap_pills.child(
                div()
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(PILL_RADIUS))
                    .bg(tokens.tile)
                    .child(
                        Label::new(SharedString::from(cap.clone()))
                            .id(SharedString::from(format!("pm-cap-{idx}-{c_idx}")))
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                    ),
            );
        }

        // Plugin permission consent chips (`PluginConsentScope`).
        let granted_set = consents.get(&entry.id);
        let mut consent_row = div().flex().flex_row().flex_wrap().gap(px(4.0));
        for (scope, lbl) in [
            (PluginConsentScope::Filesystem, "FS"),
            (PluginConsentScope::Network, "Net"),
            (PluginConsentScope::Service, "Svc"),
        ] {
            let is_granted = granted_set.is_some_and(|s| s.contains(&scope));
            let pid = entry.id.clone();
            let a_c = actions.clone();
            consent_row = consent_row.child(tool_choice_chip(
                SharedString::from(format!("pm-consent-{idx}-{lbl}")),
                SharedString::from(lbl),
                is_granted,
                tokens,
                move |window, cx| {
                    if let Some(cb) = &a_c.set_plugin_consent {
                        cb(pid.clone(), scope, !is_granted, window, cx);
                    }
                },
            ));
        }

        grid = grid.child(
            div()
                .id(SharedString::from(format!("pm-card-{idx}")))
                .flex()
                .flex_col()
                .justify_between()
                .gap(px(8.0))
                .w(px(340.0))
                .p(px(12.0))
                .rounded(px(CARD_RADIUS))
                .bg(tokens.surface_deep)
                .border_1()
                .border_color(tokens.border_subtle)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .justify_center()
                                        .w(px(30.0))
                                        .h(px(30.0))
                                        .rounded(px(ITEM_RADIUS))
                                        .bg(tokens.tile_deep)
                                        .child(
                                            Label::new(SharedString::from(monogram(&entry.name)))
                                                .id(SharedString::from(format!("pm-mono-{idx}")))
                                                .text_size(px(TEXT_SMALL_PX))
                                                .text_color(tokens.text_primary),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .min_w(px(0.0))
                                        .flex_1()
                                        .child(
                                            Label::new(SharedString::from(entry.name.clone()))
                                                .id(SharedString::from(format!("pm-name-{idx}")))
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .text_size(px(TEXT_UI_PX))
                                                .text_color(tokens.text_primary),
                                        )
                                        .child(
                                            Label::new(SharedString::from(format!(
                                                "{} · v{} · {}",
                                                entry.author, entry.version, entry.category
                                            )))
                                            .id(SharedString::from(format!("pm-meta-{idx}")))
                                            .text_size(px(TEXT_MICRO_PX))
                                            .text_color(tokens.text_muted),
                                        ),
                                ),
                        )
                        .child(
                            Label::new(SharedString::from(entry.description.clone()))
                                .id(SharedString::from(format!("pm-desc-{idx}")))
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(tokens.text_secondary),
                        )
                        .child(cap_pills),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .pt(px(4.0))
                        .child(consent_row)
                        .child(if already_installed {
                            Button::new(SharedString::from(format!("pm-uninst-{idx}")))
                                .label(if zh { "卸载" } else { "Uninstall" })
                                .xsmall()
                                .outline()
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &a_uninst.uninstall_market_plugin {
                                        cb(uninstall_id.clone(), window, cx);
                                    }
                                })
                        } else {
                            Button::new(SharedString::from(format!("pm-inst-{idx}")))
                                .label(if zh { "安装" } else { "Install" })
                                .xsmall()
                                .primary()
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &a_inst.install_market_plugin {
                                        cb(install_entry.clone(), window, cx);
                                    }
                                })
                        }),
                ),
        );
    }

    settings_card(tokens)
        .child(
            Label::new(SharedString::from(heading))
                .id("pm-market-heading")
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .children(status_banner("pm-market-fb", feedback, tokens))
        .child(grid)
}

/// Renders the MCP Marketplace cards (one-click add into `AppSettings::mcp_servers`).
pub fn render_mcp_marketplace(
    locale: Locale,
    settings: &AppSettings,
    catalog: &MarketplaceCatalog,
    query: &str,
    feedback: Option<&(bool, String)>,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let filtered = filter_marketplace(catalog, query);
    let zh = is_zh(locale);
    let mut rows = div().flex().flex_col().gap(px(8.0)).w_full();
    for (idx, entry) in filtered.mcp.iter().enumerate() {
        let installed = settings
            .mcp_servers
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case(&entry.id));
        let item: McpMarketEntry = entry.clone();
        let a_inst = actions.clone();
        rows = rows.child(
            div()
                .id(SharedString::from(format!("mcp-mkt-{idx}")))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(ITEM_RADIUS))
                .bg(tokens.surface_deep)
                .border_1()
                .border_color(tokens.border_subtle)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .min_w(px(0.0))
                        .flex_1()
                        .child(
                            Label::new(SharedString::from(format!(
                                "{} · {}",
                                entry.name, entry.category
                            )))
                            .id(SharedString::from(format!("mcp-mkt-name-{idx}")))
                            .text_size(px(TEXT_UI_PX))
                            .text_color(tokens.text_primary),
                        )
                        .child(
                            Label::new(SharedString::from(entry.description.clone()))
                                .id(SharedString::from(format!("mcp-mkt-desc-{idx}")))
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted),
                        ),
                )
                .child(
                    Button::new(SharedString::from(format!("mcp-mkt-add-{idx}")))
                        .label(if installed {
                            if zh { "已添加" } else { "Added" }
                        } else if zh {
                            "安装"
                        } else {
                            "Install"
                        })
                        .xsmall()
                        .outline()
                        .on_click(move |_, window, cx| {
                            if !installed && let Some(cb) = &a_inst.install_market_mcp {
                                cb(item.clone(), window, cx);
                            }
                        }),
                ),
        );
    }

    settings_card(tokens)
        .child(
            Label::new(SharedString::from(if zh {
                format!("MCP 市场 ({})", filtered.mcp.len())
            } else {
                format!("MCP Marketplace ({})", filtered.mcp.len())
            }))
            .id("mcp-mkt-heading")
            .text_size(px(TEXT_UI_PX))
            .text_color(tokens.text_primary),
        )
        .children(status_banner("mcp-mkt-fb", feedback, tokens))
        .child(rows)
}

/// Renders the Skill Marketplace cards (one-click install into `<workspace>/.quench/skills`).
pub fn render_skill_marketplace(
    locale: Locale,
    catalog: &MarketplaceCatalog,
    query: &str,
    feedback: Option<&(bool, String)>,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let filtered = filter_marketplace(catalog, query);
    let zh = is_zh(locale);
    let mut rows = div().flex().flex_col().gap(px(8.0)).w_full();
    for (idx, entry) in filtered.skills.iter().enumerate() {
        let item: SkillMarketEntry = entry.clone();
        let a_inst = actions.clone();
        rows = rows.child(
            div()
                .id(SharedString::from(format!("skill-mkt-{idx}")))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(ITEM_RADIUS))
                .bg(tokens.surface_deep)
                .border_1()
                .border_color(tokens.border_subtle)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .min_w(px(0.0))
                        .flex_1()
                        .child(
                            Label::new(SharedString::from(format!(
                                "{} · {}",
                                entry.name, entry.category
                            )))
                            .id(SharedString::from(format!("skill-mkt-name-{idx}")))
                            .text_size(px(TEXT_UI_PX))
                            .text_color(tokens.text_primary),
                        )
                        .child(
                            Label::new(SharedString::from(entry.description.clone()))
                                .id(SharedString::from(format!("skill-mkt-desc-{idx}")))
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted),
                        ),
                )
                .child(
                    Button::new(SharedString::from(format!("skill-mkt-add-{idx}")))
                        .label(if zh { "安装" } else { "Install" })
                        .xsmall()
                        .primary()
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &a_inst.install_market_skill {
                                cb(item.clone(), window, cx);
                            }
                        }),
                ),
        );
    }

    settings_card(tokens)
        .child(
            Label::new(SharedString::from(if zh {
                format!("技能市场 ({})", filtered.skills.len())
            } else {
                format!("Skill Marketplace ({})", filtered.skills.len())
            }))
            .id("skill-mkt-heading")
            .text_size(px(TEXT_UI_PX))
            .text_color(tokens.text_primary),
        )
        .children(status_banner("skill-mkt-fb", feedback, tokens))
        .child(rows)
}

fn project_section(project: &ProjectRecord) -> usize {
    if project.archived {
        2
    } else if project.pinned {
        0
    } else {
        1
    }
}

fn matching_projects<'a>(
    projects: &'a [ProjectRecord],
    query: &str,
    by_name: bool,
) -> Vec<&'a ProjectRecord> {
    let query = query.trim().to_lowercase();
    let mut matches: Vec<_> = projects
        .iter()
        .filter(|project| {
            query.is_empty()
                || project.name.to_lowercase().contains(&query)
                || project
                    .path
                    .to_string_lossy()
                    .to_lowercase()
                    .contains(&query)
        })
        .collect();
    if by_name {
        matches
            .sort_by_cached_key(|project| (project_section(project), project.name.to_lowercase()));
    } else {
        matches.sort_by_key(|project| {
            (
                project_section(project),
                std::cmp::Reverse(project.updated_at_ms),
            )
        });
    }
    matches
}

const PROJECT_CARD_SESSION_LIMIT: usize = 6;

fn recent_project_card_sessions<'a>(
    project: &ProjectRecord,
    sessions: &'a [SessionMeta],
) -> Vec<&'a SessionMeta> {
    let mut matches: Vec<_> = sessions
        .iter()
        .filter(|session| crate::state::project_card_contains_session(project, session))
        .collect();
    matches.sort_by_key(|session| {
        (
            std::cmp::Reverse(session.updated_at_ms),
            session.id.as_str(),
        )
    });
    matches
}

fn session_count_label(locale: Locale, count: usize) -> String {
    match locale {
        Locale::ZhCn => format!("{count} 个会话"),
        Locale::ZhTw => format!("{count} 個對話"),
        _ if count == 1 => "1 session".into(),
        _ => format!("{count} sessions"),
    }
}

fn project_card_summary(
    locale: Locale,
    project: &ProjectRecord,
    expanded: bool,
    menu_open: bool,
    count: usize,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let id = project.id.clone();
    let toggle = actions.toggle_project_card.clone();
    let title = project.name.clone();
    let count_label = session_count_label(locale, count);
    let action = match (locale, expanded) {
        (Locale::ZhCn, true) => "折叠项目",
        (Locale::ZhCn, false) => "展开项目",
        (Locale::ZhTw, true) => "收合專案",
        (Locale::ZhTw, false) => "展開專案",
        (_, true) => "Collapse project",
        (_, false) => "Expand project",
    };
    Button::new(SharedString::from(format!("proj-summary-{id}")))
        .ghost()
        .flex_1()
        .min_w(px(0.))
        .h(px(45.))
        .tab_stop(!menu_open)
        .disabled(menu_open)
        .accessibility_label(SharedString::from(format!(
            "{action}: {title}, {count_label}"
        )))
        .on_click(move |_, window, cx| {
            if let Some(cb) = &toggle {
                cb(id.clone(), window, cx);
            }
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .w_full()
                .min_w(px(0.))
                .child(if project.pinned {
                    Icons::pin(14., tokens.text_secondary)
                } else {
                    Icons::folder(14., tokens.text_secondary)
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.))
                        .child(
                            div()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(TEXT_UI_PX))
                                .text_color(tokens.text_primary)
                                .child(title),
                        )
                        .child(
                            div()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted)
                                .child(project.path.to_string_lossy().into_owned()),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted)
                        .child(count_label),
                )
                .child(if expanded {
                    Icons::chevron_down(12., tokens.text_secondary)
                } else {
                    Icons::chevron_right(12., tokens.text_secondary)
                }),
        )
}

fn project_card_details(
    locale: Locale,
    project: &ProjectRecord,
    sessions: &[&SessionMeta],
    menu_open: bool,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let archived = project.archived;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_millis()).ok())
        .unwrap_or_default();
    let empty = match locale {
        Locale::ZhCn => "此项目暂无会话",
        Locale::ZhTw => "此專案沒有對話",
        _ => "No sessions for this project",
    };
    let archive_hint = match locale {
        Locale::ZhCn => "恢复项目后可打开会话",
        Locale::ZhTw => "還原專案後可開啟對話",
        _ => "Restore this project to open its sessions",
    };
    let hidden = sessions.len().saturating_sub(PROJECT_CARD_SESSION_LIMIT);
    let remaining = match locale {
        Locale::ZhCn => format!("另有 {hidden} 个会话"),
        Locale::ZhTw => format!("另有 {hidden} 個對話"),
        _ => format!("{hidden} more sessions"),
    };
    div()
        .id(SharedString::from(format!(
            "proj-session-list-{}",
            project.id
        )))
        .flex()
        .flex_col()
        .gap(px(4.))
        .w_full()
        .min_w(px(0.))
        .px(px(12.))
        .py(px(6.))
        .border_t_1()
        .border_color(tokens.border_subtle)
        .text_size(px(TEXT_SMALL_PX))
        .text_color(tokens.text_muted)
        .children(sessions.is_empty().then_some(empty))
        .children((archived && !sessions.is_empty()).then_some(archive_hint))
        .children(
            sessions
                .iter()
                .take(PROJECT_CARD_SESSION_LIMIT)
                .map(|session| {
                    let callback = actions.open_project_card_session.clone();
                    let owner = project.id.clone();
                    let id = session.id.clone();
                    let age = (session.updated_at_ms > 0 && now_ms > 0).then(|| {
                        let age = super::sidebar::relative_session_time(
                            locale,
                            now_ms,
                            session.updated_at_ms,
                        );
                        match locale {
                            Locale::ZhCn | Locale::ZhTw => format!("{age}前"),
                            _ => format!("{age} ago"),
                        }
                    });
                    let title = if session.title.trim().is_empty() {
                        t(locale, TextKey::NewChat).to_owned()
                    } else {
                        session.title.clone()
                    };
                    Button::new(SharedString::from(format!(
                        "proj-session-{owner}-{}",
                        id.as_str()
                    )))
                    .ghost()
                    .small()
                    .tab_stop(!archived && !menu_open)
                    .disabled(
                        menu_open || !crate::state::can_open_project_card_session(project, session),
                    )
                    .accessibility_label(SharedString::from(title.clone()))
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &callback {
                            cb(owner.clone(), id.clone(), window, cx);
                        }
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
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
                                    .child(title),
                            )
                            .children(age.map(|value| {
                                div()
                                    .flex_none()
                                    .text_size(px(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted)
                                    .child(value)
                            })),
                    )
                }),
        )
        .children((hidden > 0).then_some(remaining))
}

fn project_card_actions_menu(
    locale: Locale,
    project: &ProjectRecord,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let id = project.id.clone();
    let name = project.name.clone();
    let archived = project.archived;
    let pinned = project.pinned;
    let actions = actions.clone();
    let (action, start, pin, unpin, archive, restore, remove) = match locale {
        Locale::ZhCn => (
            "项目操作",
            "在此项目中新建任务",
            "置顶",
            "取消置顶",
            "归档",
            "恢复",
            "移出登记（保留文件）",
        ),
        Locale::ZhTw => (
            "專案操作",
            "在此專案中新增任務",
            "置頂",
            "取消置頂",
            "封存",
            "還原",
            "移出登記（保留檔案）",
        ),
        _ => (
            "Project actions",
            "New task in this project",
            "Pin",
            "Unpin",
            "Archive",
            "Restore",
            "Remove from registry (keep files)",
        ),
    };
    let label = SharedString::from(format!("{action}: {name}"));
    inputs.attach_project_actions(
        Button::new(SharedString::from(format!("proj-actions-{id}")))
            .tab_stop(true)
            .ghost()
            .small()
            .w(px(30.))
            .h(px(28.))
            .icon(Icons::ellipsis(14., tokens.text_secondary))
            .accessibility_label(label.clone())
            .tooltip(label),
        actions.notify_project_actions.clone(),
        move |mut menu, _, _| {
            if !archived {
                let open = actions.open_project_workspace.clone();
                let id = id.clone();
                menu = menu
                    .item(PopupMenuItem::new(start).on_click(move |_, window, cx| {
                        if let Some(cb) = &open {
                            cb(id.clone(), window, cx);
                        }
                    }))
                    .separator();
            }
            let pin_cb = actions.set_project_flags.clone();
            let archive_cb = actions.set_project_flags.clone();
            let delete_cb = actions.delete_project.clone();
            let pin_id = id.clone();
            let archive_id = id.clone();
            let remove_id = id.clone();
            menu.item(
                PopupMenuItem::new(if pinned { unpin } else { pin }).on_click(
                    move |_, window, cx| {
                        if let Some(cb) = &pin_cb {
                            cb(pin_id.clone(), None, Some(!pinned), window, cx);
                        }
                    },
                ),
            )
            .item(
                PopupMenuItem::new(if archived { restore } else { archive }).on_click(
                    move |_, window, cx| {
                        if let Some(cb) = &archive_cb {
                            cb(archive_id.clone(), Some(!archived), None, window, cx);
                        }
                    },
                ),
            )
            .separator()
            .item(PopupMenuItem::new(remove).on_click(move |_, window, cx| {
                if let Some(cb) = &delete_cb {
                    cb(remove_id.clone(), window, cx);
                }
            }))
        },
    )
}

/// Renders the project archive and native folder/Git actions.
#[allow(clippy::too_many_arguments)]
pub fn render_projects_manager(
    locale: Locale,
    projects: &[ProjectRecord],
    sessions: &[SessionMeta],
    expanded_card: Option<&str>,
    query: &str,
    by_name: bool,
    add_open: bool,
    add_pending: bool,
    feedback: Option<&(bool, String)>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let menu_open = inputs.project_actions_are_open();
    let zh = is_zh(locale);
    let visible = matching_projects(projects, query, by_name);
    let sort = div()
        .flex()
        .items_center()
        .p(px(2.))
        .gap(px(2.))
        .rounded_full()
        .bg(tokens.tile)
        .children(
            [
                (
                    false,
                    "proj-sort-recent",
                    if zh { "最近" } else { "Recent" },
                ),
                (true, "proj-sort-name", if zh { "名称" } else { "Name" }),
            ]
            .into_iter()
            .map(|(value, id, label)| {
                let actions = actions.clone();
                Button::new(id)
                    .label(label)
                    .xsmall()
                    .ghost()
                    .rounded_full()
                    .selected(value == by_name)
                    .toggled(value == by_name)
                    .on_click(move |_, window, cx| {
                        if let Some(sort) = &actions.sort_projects_by_name {
                            sort(value, window, cx);
                        }
                    })
            }),
        );
    let toolbar = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .w_full()
        .child(sort)
        .child(super::settings::catalog_search(
            &inputs.project_query,
            tokens,
        ))
        .child(div().flex_1())
        .child(
            super::settings::catalog_form_button(
                "proj-add-toggle",
                TextKey::CatalogAddProject,
                add_open,
                locale,
                actions,
                tokens,
            )
            .disabled(add_pending),
        );
    let mut card = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .w_full()
        .child(toolbar)
        .children(status_banner("proj-mgr-fb", feedback, tokens));
    if visible.is_empty() {
        card = card.child(super::settings::catalog_empty(
            Icons::folder(16., tokens.text_muted),
            if projects.is_empty() {
                if zh {
                    "暂无项目"
                } else {
                    "No projects yet"
                }
            } else {
                t(locale, TextKey::NoMatchingResults)
            },
            (projects.is_empty() && !add_open).then(|| {
                super::settings::catalog_form_button(
                    "proj-add-empty",
                    TextKey::CatalogAddProject,
                    false,
                    locale,
                    actions,
                    tokens,
                )
                .into_any_element()
            }),
            tokens,
        ));
    } else {
        let mut counts = [0usize; 3];
        for project in &visible {
            counts[project_section(project)] += 1;
        }
        let headings = match locale {
            Locale::ZhCn => ["已置顶", "全部项目", "已归档"],
            Locale::ZhTw => ["已置頂", "全部專案", "已封存"],
            _ => ["Pinned", "All projects", "Archived"],
        };
        let mut last_section = None;
        for project in visible {
            let group = project_section(project);
            if last_section != Some(group) {
                last_section = Some(group);
                card = card.child(
                    div()
                        .id(("project-group-title", group))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_muted)
                        .child(headings[group])
                        .child(
                            div()
                                .px(px(6.))
                                .rounded_full()
                                .bg(tokens.tile)
                                .child(counts[group].to_string()),
                        ),
                );
            }
            let expanded = expanded_card == Some(project.id.as_str());
            let project_sessions = recent_project_card_sessions(project, sessions);
            card = card.child(
                div()
                    .id(SharedString::from(format!("proj-row-{}", project.id)))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(tokens.surface_deep)
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .child(project_card_summary(
                        locale,
                        project,
                        expanded,
                        menu_open,
                        project_sessions.len(),
                        actions,
                        tokens,
                    ))
                    .children(expanded.then(|| {
                        div().flex().justify_end().child(project_card_actions_menu(
                            locale, project, inputs, actions, tokens,
                        ))
                    }))
                    .children(expanded.then(|| {
                        project_card_details(
                            locale,
                            project,
                            &project_sessions,
                            menu_open,
                            actions,
                            tokens,
                        )
                    })),
            );
        }
    }

    let a_clone = actions.clone();
    let add = actions.clone();
    let add_form = settings_card(tokens)
        .child(
            div().flex().justify_end().child(
                Button::new("proj-add-folder")
                    .icon(Icons::folder(13., tokens.text_secondary))
                    .label(if zh {
                        "添加本地文件夹"
                    } else {
                        "Add local folder"
                    })
                    .small()
                    .outline()
                    .disabled(add_pending)
                    .on_click(move |_, window, cx| call(&add.add_project_folder, window, cx)),
            ),
        )
        .child(
            Label::new(if zh {
                "从 Git 克隆"
            } else {
                "Clone from Git"
            })
            .text_size(px(TEXT_UI_PX))
            .text_color(tokens.text_primary),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(super::settings::field_interactive(
                    "project_clone_url",
                    if zh { "Git 仓库地址" } else { "Git URL" },
                    &inputs.project_clone_url,
                    !add_pending,
                    tokens,
                ))
                .child(super::settings::field_interactive(
                    "project_clone_dest",
                    if zh {
                        "本地目标目录"
                    } else {
                        "Destination folder"
                    },
                    &inputs.project_clone_dest,
                    !add_pending,
                    tokens,
                )),
        )
        .child(
            div().flex().justify_end().child(
                Button::new("proj-clone-btn")
                    .disabled(add_pending)
                    .icon(Icons::branch_plus(12.0, tokens.accent_fg))
                    .label(if zh {
                        "克隆并添加项目"
                    } else {
                        "Clone & Register"
                    })
                    .small()
                    .primary()
                    .on_click(move |_, window, cx| call(&a_clone.clone_project_repo, window, cx)),
            ),
        );
    card.children(add_open.then_some(add_form))
}

/// Renders External Sessions Auto-Discovery (`discover_external_sessions`) + Markdown Export.
pub fn render_external_sessions_and_export(
    locale: Locale,
    discovered: &[DiscoveredExternalSession],
    scanned: bool,
    export_feedback: Option<&(bool, String)>,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let zh = is_zh(locale);
    let a_scan = actions.clone();
    let a_export = actions.clone();

    let mut scan_card = settings_card(tokens).child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                Label::new(if zh {
                    "自动发现外部 Agent 会话"
                } else {
                    "Auto-Discover External Sessions"
                })
                .id("ext-scan-heading")
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
            )
            .child(
                Button::new("ext-scan-btn")
                    .icon(Icons::refresh(12.0, tokens.text_secondary))
                    .label(if zh {
                        "扫描本机记录"
                    } else {
                        "Scan Machine"
                    })
                    .small()
                    .outline()
                    .on_click(move |_, window, cx| {
                        call(&a_scan.discover_external_sessions, window, cx)
                    }),
            ),
    );

    if !scanned {
        scan_card = scan_card.child(
            Label::new(if zh {
                "点击扫描本机 Claude Code / Codex / OpenCode / PI-Desktop 历史会话文件并一键导入。"
            } else {
                "Scan local Claude Code, Codex, OpenCode, and PI-Desktop transcripts for one-click import."
            })
            .id("ext-scan-hint")
            .text_size(px(TEXT_SMALL_PX))
            .text_color(tokens.text_muted),
        );
    } else if discovered.is_empty() {
        scan_card = scan_card.child(
            Label::new(if zh {
                "未在默认目录中发现外部会话文件。"
            } else {
                "No external session transcripts found in standard directories."
            })
            .id("ext-scan-empty")
            .text_size(px(TEXT_SMALL_PX))
            .text_color(tokens.text_muted),
        );
    } else {
        for (idx, item) in discovered.iter().take(15).enumerate() {
            let import_path = item.path.to_string_lossy().into_owned();
            let a_imp = actions.clone();
            scan_card = scan_card.child(
                div()
                    .id(SharedString::from(format!("ext-row-{idx}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(tokens.surface_deep)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(0.0))
                            .flex_1()
                            .child(
                                Label::new(SharedString::from(format!(
                                    "[{}] {}",
                                    item.source, item.title_hint
                                )))
                                .id(SharedString::from(format!("ext-title-{idx}")))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(tokens.text_primary),
                            )
                            .child(
                                Label::new(SharedString::from(format!(
                                    "{} · {} KB",
                                    import_path,
                                    (item.bytes / 1024).max(1)
                                )))
                                .id(SharedString::from(format!("ext-path-{idx}")))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted),
                            ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("ext-imp-{idx}")))
                            .label(if zh { "导入" } else { "Import" })
                            .xsmall()
                            .primary()
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &a_imp.import_external_path {
                                    cb(import_path.clone(), window, cx);
                                }
                            }),
                    ),
            );
        }
    }

    let export_card = settings_card(tokens)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    Label::new(if zh {
                        "导出当前会话为 Markdown"
                    } else {
                        "Export Active Session to Markdown"
                    })
                    .id("ext-export-heading")
                    .text_size(px(TEXT_UI_PX))
                    .text_color(tokens.text_primary),
                )
                .child(
                    Button::new("ext-export-md-btn")
                        .icon(Icons::download(12.0, tokens.text_primary))
                        .label(if zh { "导出 .md" } else { "Export .md" })
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| {
                            call(&a_export.export_active_markdown, window, cx)
                        }),
                ),
        )
        .children(status_banner("ext-export-fb", export_feedback, tokens));

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .child(scan_card)
        .child(export_card)
}

/// Renders encrypted S3/R2 Cloud Sync.
pub fn render_cloud_sync(
    locale: Locale,
    s3_feedback: Option<&(bool, String)>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let zh = is_zh(locale);
    let a_push = actions.clone();
    let a_pull = actions.clone();

    settings_card(tokens)
        .child(
            Label::new(if zh {
                "S3 / Cloudflare R2 连接"
            } else {
                "S3 / Cloudflare R2 connection"
            })
            .id("s3-sync-heading")
            .text_size(px(TEXT_UI_PX))
            .text_color(tokens.text_primary),
        )
        .child(Label::new(if zh {
            "手动上传或恢复一份加密设置备份，不同步源代码或会话。恢复会替换本机匹配的设置；没有后台同步。"
        } else {
            "Manually upload or restore an encrypted settings backup. No source files or conversations are shared. Restore applies the saved settings locally; there is no background sync."
        })
            .text_size(px(TEXT_SMALL_PX))
            .text_color(tokens.text_muted))
        .children(status_banner("s3-sync-fb", s3_feedback, tokens))
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(field(
                    "s3_endpoint",
                    "Endpoint URL",
                    &inputs.s3_endpoint,
                    tokens,
                ))
                .child(field("s3_region", "Region", &inputs.s3_region, tokens)),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(field("s3_bucket", "Bucket", &inputs.s3_bucket, tokens))
                .child(field("s3_key", "Object Key", &inputs.s3_object_key, tokens)),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(field(
                    "s3_access",
                    "Access Key ID",
                    &inputs.s3_access_key,
                    tokens,
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            Label::new("Secret Access Key")
                                .id("s3-secret-lbl")
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(tokens.text_secondary),
                        )
                        .child(Input::new(&inputs.s3_secret_key).mask_toggle()),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(8.0))
                .child(
                    Button::new("s3-pull-btn")
                        .label(if zh {
                            "恢复云端备份"
                        } else {
                            "Restore from S3"
                        })
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| call(&a_pull.s3_sync_pull, window, cx)),
                )
                .child(
                    Button::new("s3-push-btn")
                        .label(if zh {
                            "上传加密备份"
                        } else {
                            "Upload encrypted backup"
                        })
                        .small()
                        .primary()
                        .on_click(move |_, window, cx| call(&a_push.s3_sync_push, window, cx)),
                ),
        )
}

/// Renders the local installation's data directory relocation controls.
pub fn render_data_relocation(
    locale: Locale,
    relocate_feedback: Option<&(bool, String)>,
    destination: Option<&std::path::Path>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let zh = is_zh(locale);
    let a_reloc = actions.clone();
    let choose = actions.clone();
    let confirm = actions.clone();
    let cancel = actions.clone();
    settings_card(tokens)
        .child(
            Label::new(if zh {
                "复制应用数据"
            } else {
                "Copy application data"
            })
            .id("reloc-heading")
            .text_size(px(TEXT_UI_PX))
            .text_color(tokens.text_primary),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(px(10.0))
                .child(field(
                    "relocate_dest",
                    if zh {
                        "目标数据目录"
                    } else {
                        "Destination directory"
                    },
                    &inputs.relocate_dest,
                    tokens,
                ))
                .child(
                    Button::new("reloc-choose-btn")
                        .label(if zh {
                            "选择目录…"
                        } else {
                            "Choose folder…"
                        })
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| {
                            call(&choose.choose_relocate_dir, window, cx)
                        }),
                )
                .child(
                    Button::new("reloc-run-btn")
                        .label(if zh { "下一步" } else { "Continue" })
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| {
                            call(&a_reloc.relocate_data_dir, window, cx)
                        }),
                ),
        )
        .children(destination.map(|path| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .w_full()
                .child(
                    Label::new(if zh {
                        format!("复制到 {}。源目录和当前数据位置保持不变。", path.display())
                    } else {
                        format!(
                            "Copy into {}. The source and active data location stay unchanged.",
                            path.display()
                        )
                    })
                    .id("reloc-confirm-destination"),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            Button::new("reloc-cancel")
                                .label(if zh { "取消" } else { "Cancel" })
                                .small()
                                .outline()
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &cancel.confirm_relocate_dir {
                                        cb(false, window, cx);
                                    }
                                }),
                        )
                        .child(
                            Button::new("reloc-confirm")
                                .label(if zh { "确认复制" } else { "Copy data" })
                                .small()
                                .primary()
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &confirm.confirm_relocate_dir {
                                        cb(true, window, cx);
                                    }
                                }),
                        ),
                )
        }))
        .children(status_banner("reloc-fb", relocate_feedback, tokens))
}

/// Renders the WebUI pairing QR badge SVG + 6-digit pairing code + paired devices table.
pub fn render_webui_qr_and_devices(
    locale: Locale,
    status: &WebUiStatus,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let zh = is_zh(locale);
    let pairing_link = format!("{}#code={}", status.url, status.pairing_code);
    let qr_img = render_pairing_badge_svg(&pairing_link)
        .and_then(|svg| gpui_image_from_mime_bytes("image/svg+xml", svg.into_bytes()));

    let mut devices = div().flex().flex_col().gap(px(4.0)).flex_1().min_w(px(0.0));
    devices = devices.child(
        Label::new(SharedString::from(format!(
            "{}: {}",
            if zh { "6 位配对码" } else { "Pairing code" },
            status.pairing_code
        )))
        .id("webui-pair-code")
        .text_size(px(TEXT_UI_PX))
        .text_color(tokens.accent),
    );
    if status.paired_devices.is_empty() {
        devices = devices.child(
            Label::new(if zh {
                "尚无已配对移动设备。"
            } else {
                "No paired mobile devices yet."
            })
            .id("webui-devices-empty")
            .text_size(px(TEXT_MICRO_PX))
            .text_color(tokens.text_muted),
        );
    } else {
        for (idx, dev) in status.paired_devices.iter().enumerate() {
            devices = devices.child(
                Label::new(SharedString::from(format!(
                    "• {} ({})",
                    dev.name,
                    if dev.can_approve { "Approve" } else { "Read" }
                )))
                .id(SharedString::from(format!("webui-dev-{idx}")))
                .text_size(px(TEXT_MICRO_PX))
                .text_color(tokens.text_secondary),
            );
        }
    }

    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .pt(px(6.0))
        .children(qr_img.map(|handle| {
            div()
                .flex_none()
                .w(px(144.0))
                .h(px(144.0))
                .child(img(handle).w(px(144.0)).h(px(144.0)))
        }))
        .child(devices)
}

/// Renders an in-app Download, SHA-256 Verify & Install button when a platform asset is available.
pub fn render_update_installer(
    locale: Locale,
    release: Option<&ReleaseInfo>,
    feedback: Option<&(bool, String)>,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let zh = is_zh(locale);
    let asset = release
        .filter(|rel| rel.has_update)
        .and_then(|rel| pick_platform_asset(&rel.assets, std::env::consts::OS))
        .cloned();
    let missing_checksum = asset
        .as_ref()
        .is_some_and(|item| !item.has_checksum_source());
    let a_dl = actions.clone();
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .children(
            asset
                .filter(|item| item.has_checksum_source())
                .map(|target| {
                    let name = target.name.clone();
                    Button::new("settings-download-update")
                        .icon(Icons::download(12.0, tokens.accent_fg))
                        .label(SharedString::from(if zh {
                            format!("下载校验并安装 ({name})")
                        } else {
                            format!("Download, Verify & Install ({name})")
                        }))
                        .xsmall()
                        .primary()
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &a_dl.download_install_update {
                                cb(target.clone(), window, cx);
                            }
                        })
                }),
        )
        .when(missing_checksum, |this| {
            this.child(
                Label::new(if zh {
                    "此更新未提供可用的 SHA-256 校验信息，请查看 GitHub 发布页。"
                } else {
                    "This update has no usable SHA-256 checksum. See the GitHub release page."
                })
                .text_size(px(TEXT_MICRO_PX))
                .text_color(tokens.text_muted),
            )
        })
        .children(status_banner("settings-dl-update-fb", feedback, tokens))
}

#[allow(dead_code)]
fn _keep_i18n_import(_locale: Locale) -> &'static str {
    t(_locale, TextKey::Settings)
}

#[cfg(test)]
mod project_group_tests {
    use super::*;

    #[test]
    fn project_cards_scope_count_and_rows_to_exact_primary_workspace() {
        use quench_core::SessionId;
        use std::path::PathBuf;

        let mut project = ProjectRecord::new("fixture", "Fixture", PathBuf::from("C:/qa/a"));
        let build = |id: &str, workspace: &str, timestamp| {
            let mut session =
                SessionMeta::new(SessionId::from(id), "Shared title", workspace, "mock");
            session.updated_at_ms = timestamp;
            session
        };
        let same_base_worktree = {
            let mut session = build("worktree", "C:/qa/a", 10);
            session.workspace = PathBuf::from("C:/qa/worktrees/a");
            session
        };
        let worker = build("worker", "C:/qa/a", 20).with_parent(&SessionId::from("parent"));
        let mut archived_session = build("archived", "C:/qa/a", 30);
        archived_session.archived = true;
        let rows = [
            build("target", "C:/qa/a", 1),
            build("other", "C:/different/a", 90),
            build("prefix-only", "C:/qa/a/other", 80),
            same_base_worktree,
            worker,
            archived_session,
        ];
        let matched = recent_project_card_sessions(&project, &rows);
        assert_eq!(
            matched.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["worktree", "target"]
        );
        assert!(crate::state::can_open_project_card_session(
            &project, &rows[0]
        ));
        for row in [&rows[1], &rows[2], &rows[4], &rows[5]] {
            assert!(!crate::state::can_open_project_card_session(&project, row));
        }
        project.archived = true;
        assert_eq!(recent_project_card_sessions(&project, &rows).len(), 2);
        assert!(!crate::state::can_open_project_card_session(
            &project, &rows[0]
        ));
        let empty = ProjectRecord::new("empty", "Empty", PathBuf::from("C:/qa/empty"));
        assert!(recent_project_card_sessions(&empty, &rows).is_empty());
    }

    #[test]
    fn pinned_current_and_archived_projects_stay_in_order_under_either_sort() {
        let project = |name: &str, pinned, archived, updated_at_ms| {
            let mut row = ProjectRecord::new(name, name, std::path::PathBuf::from(name));
            row.pinned = pinned;
            row.archived = archived;
            row.updated_at_ms = updated_at_ms;
            row
        };
        let rows = [
            project("Archive", true, true, 100),
            project("Zoo", false, false, 50),
            project("Pinned", true, false, 3),
            project("Aardvark", false, false, 2),
        ];
        let sorted = |by_name| {
            matching_projects(&rows, "", by_name)
                .into_iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(sorted(false), ["Pinned", "Zoo", "Aardvark", "Archive"]);
        assert_eq!(sorted(true), ["Pinned", "Aardvark", "Zoo", "Archive"]);
        assert_eq!(
            matching_projects(&rows, "archive", false)[0].name,
            "Archive"
        );
    }
}
