//! Phase 2B Settings Studio panels: Plugin / MCP / Skill Marketplaces, Plugin Consents,
//! Projects Manager + Git Clone, External Session Auto-Discovery + Markdown Export,
//! S3/R2 Cloud Sync + Data Directory Relocation, WebUI QR + Paired Devices, and Update Installer.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::label::Label;
use gpui_kit::{
    App, InteractiveElement as _, IntoElement, ParentElement, SharedString, Styled, Window, div,
    img, px,
};
use quench_core::{
    AppSettings, DiscoveredExternalSession, MarketplaceCatalog, McpMarketEntry, PluginConsentScope,
    PluginMarketEntry, ProjectRecord, ReleaseInfo, SkillMarketEntry, WebUiStatus,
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

/// Renders the Projects Manager + Git Clone card (`ProjectStore` + `clone_git_repository`).
pub fn render_projects_manager(
    locale: Locale,
    projects: &[ProjectRecord],
    feedback: Option<&(bool, String)>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let zh = is_zh(locale);
    let mut card = settings_card(tokens)
        .child(
            Label::new(SharedString::from(if zh {
                format!("工作区项目与 Git 克隆 ({})", projects.len())
            } else {
                format!("Projects & Git Clone ({})", projects.len())
            }))
            .id("proj-mgr-heading")
            .text_size(px(TEXT_UI_PX))
            .text_color(tokens.text_primary),
        )
        .children(status_banner("proj-mgr-fb", feedback, tokens));

    if projects.is_empty() {
        card = card.child(
            Label::new(if zh {
                "尚未注册项目。可在下方直接输入本地路径或克隆 Git 仓库。"
            } else {
                "No registered projects yet. Add a local folder or clone a Git repository below."
            })
            .id("proj-mgr-empty")
            .text_size(px(TEXT_SMALL_PX))
            .text_color(tokens.text_muted),
        );
    } else {
        for (idx, project) in projects.iter().enumerate() {
            let del_id = project.id.clone();
            let a_del = actions.clone();
            let open_path = project.path.to_string_lossy().into_owned();
            let a_open = actions.clone();
            card = card.child(
                div()
                    .id(SharedString::from(format!("proj-row-{idx}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(10.0))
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
                                Label::new(SharedString::from(project.name.clone()))
                                    .id(SharedString::from(format!("proj-name-{idx}")))
                                    .text_size(px(TEXT_UI_PX))
                                    .text_color(tokens.text_primary),
                            )
                            .child(
                                Label::new(SharedString::from(open_path.clone()))
                                    .id(SharedString::from(format!("proj-path-{idx}")))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_size(px(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .flex_row()
                            .gap(px(4.0))
                            .child(
                                Button::new(SharedString::from(format!("proj-open-{idx}")))
                                    .label(if zh { "打开" } else { "Open" })
                                    .xsmall()
                                    .outline()
                                    .on_click(move |_, window, cx| {
                                        if let Some(cb) = &a_open.open_project_workspace {
                                            cb(open_path.clone(), window, cx);
                                        }
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("proj-del-{idx}")))
                                    .icon(Icons::trash(11.0, tokens.status_error))
                                    .xsmall()
                                    .ghost()
                                    .on_click(move |_, window, cx| {
                                        if let Some(cb) = &a_del.delete_project {
                                            cb(del_id.clone(), window, cx);
                                        }
                                    }),
                            ),
                    ),
            );
        }
    }

    let a_clone = actions.clone();
    card.child(
        div()
            .flex()
            .flex_row()
            .gap(px(10.0))
            .child(field(
                "project_clone_url",
                if zh { "Git 仓库地址" } else { "Git URL" },
                &inputs.project_clone_url,
                tokens,
            ))
            .child(field(
                "project_clone_dest",
                if zh {
                    "本地目标目录"
                } else {
                    "Destination folder"
                },
                &inputs.project_clone_dest,
                tokens,
            )),
    )
    .child(
        div().flex().justify_end().child(
            Button::new("proj-clone-btn")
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
    )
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

/// Renders S3/R2 Cloud Sync (`S3SyncConfig`) and Data Directory Relocation (`relocate_data_directory`).
pub fn render_s3_and_relocate(
    locale: Locale,
    s3_feedback: Option<&(bool, String)>,
    relocate_feedback: Option<&(bool, String)>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let zh = is_zh(locale);
    let a_push = actions.clone();
    let a_pull = actions.clone();
    let a_reloc = actions.clone();

    let s3_card = settings_card(tokens)
        .child(
            Label::new(if zh {
                "S3 / Cloudflare R2 加密云同步"
            } else {
                "S3 / Cloudflare R2 Encrypted Cloud Sync"
            })
            .id("s3-sync-heading")
            .text_size(px(TEXT_UI_PX))
            .text_color(tokens.text_primary),
        )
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
        .children(status_banner("s3-sync-fb", s3_feedback, tokens))
        .child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(8.0))
                .child(
                    Button::new("s3-pull-btn")
                        .label(if zh {
                            "从云端拉取"
                        } else {
                            "Pull from S3"
                        })
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| call(&a_pull.s3_sync_pull, window, cx)),
                )
                .child(
                    Button::new("s3-push-btn")
                        .label(if zh {
                            "加密推送到云端"
                        } else {
                            "Push to S3"
                        })
                        .small()
                        .primary()
                        .on_click(move |_, window, cx| call(&a_push.s3_sync_push, window, cx)),
                ),
        );

    let reloc_card = settings_card(tokens)
        .child(
            Label::new(if zh {
                "数据目录迁移"
            } else {
                "Relocate Data Directory"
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
                    Button::new("reloc-run-btn")
                        .label(if zh { "迁移数据" } else { "Relocate" })
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| {
                            call(&a_reloc.relocate_data_dir, window, cx)
                        }),
                ),
        )
        .children(status_banner("reloc-fb", relocate_feedback, tokens));

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .child(s3_card)
        .child(reloc_card)
}

/// Renders the WebUI pairing QR badge SVG + 6-digit pairing code + paired devices table.
pub fn render_webui_qr_and_devices(
    locale: Locale,
    status: &WebUiStatus,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let zh = is_zh(locale);
    let svg = render_pairing_badge_svg(&status.url);
    let qr_img = gpui_image_from_mime_bytes("image/svg+xml", svg.into_bytes());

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
                .w(px(92.0))
                .h(px(92.0))
                .p(px(4.0))
                .rounded(px(ITEM_RADIUS))
                .bg(tokens.text_primary)
                .child(img(handle).w(px(84.0)).h(px(84.0)))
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
        .and_then(|rel| pick_platform_asset(&rel.assets, std::env::consts::OS))
        .cloned();
    let a_dl = actions.clone();
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .children(asset.map(|target| {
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
        }))
        .children(status_banner("settings-dl-update-fb", feedback, tokens))
}

#[allow(dead_code)]
fn _keep_i18n_import(_locale: Locale) -> &'static str {
    t(_locale, TextKey::Settings)
}
