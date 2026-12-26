//! Native skill catalog inspired by the public DSH Skills Manager layout.
//! Independently implemented with Quench's existing design controls.
use super::*;
use quench_core::SkillScope;

#[cfg(all(test, feature = "ui-test-support"))]
#[path = "settings_skills_window_tests.rs"]
mod window_tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SkillCatalogGroup {
    Quench,
    SharedAgent,
}
impl SkillCatalogGroup {
    pub(crate) const ALL: [Self; 2] = [Self::Quench, Self::SharedAgent];
    pub(crate) fn of(skill: &SkillSummary) -> Self {
        if skill.managed {
            Self::Quench
        } else {
            Self::SharedAgent
        }
    }
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Quench => 0,
            Self::SharedAgent => 1,
        }
    }
    fn key(self) -> &'static str {
        match self {
            Self::Quench => "quench",
            Self::SharedAgent => "public",
        }
    }
    fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Quench => "Quench",
            Self::SharedAgent => model_copy(locale, "Public & compatible", "公共兼容", "公共相容"),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum SkillCatalogFilter {
    #[default]
    All,
    Enabled,
    Disabled,
}
impl SkillCatalogFilter {
    fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
        }
    }
    fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::All => model_copy(locale, "All statuses", "全部状态", "全部狀態"),
            Self::Enabled => t(locale, TextKey::EnabledLabel),
            Self::Disabled => t(locale, TextKey::DisabledLabel),
        }
    }
    fn matches(self, enabled: bool) -> bool {
        match self {
            Self::All => true,
            Self::Enabled => enabled,
            Self::Disabled => !enabled,
        }
    }
}

fn create_label(scope: &SkillScope, locale: Locale) -> &'static str {
    match scope {
        SkillScope::Global => {
            model_copy(locale, "New global skill", "新建全局技能", "新增全域技能")
        }
        SkillScope::Workspace => {
            model_copy(locale, "New project skill", "新建项目技能", "新增專案技能")
        }
        SkillScope::Agent(_) => model_copy(
            locale,
            "New agent skill",
            "新建 Agent 专属技能",
            "新增 Agent 專屬技能",
        ),
    }
}
fn clipped_label(
    id: String,
    text: impl Into<SharedString>,
    size: f32,
    color: Hsla,
    weight: FontWeight,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let label_id = SharedString::from(format!("{id}-text"));
    div()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id.clone())
        .min_w_0()
        .flex_1()
        .overflow_hidden()
        .child(
            Label::new(text)
                .id(label_id)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .text_size(tokens.ui_text(size))
                .font_weight(weight)
                .text_color(color),
        )
}
fn description_tokens(skill: &SkillSummary) -> Option<usize> {
    let desc = skill.description.trim();
    (!desc.is_empty()).then(|| quench_core::acp::tokenize::default_count_tokens(desc))
}

fn scope_header(
    locale: Locale,
    settings: &AppSettings,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> gpui_kit::AnyElement {
    let scope = &actions.skill_scope;
    let project_tab = *scope != SkillScope::Global;
    let mut tabs = segment_track(tokens).w_full();
    for (idx, (title, target, selected)) in [
        (
            model_copy(locale, "Global skills", "全局技能", "全域技能"),
            SkillScope::Global,
            !project_tab,
        ),
        (
            model_copy(locale, "Project skills", "项目技能", "專案技能"),
            SkillScope::Workspace,
            project_tab,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let action = actions.set_skill_scope.clone();
        tabs = tabs.child(
            segment_button(
                Button::new(("skills-scope", idx))
                    .debug_selector(move || format!("skills-scope-{idx}"))
                    .label(title)
                    .accessibility_label(title)
                    .tab_stop(true)
                    .flex_1(),
                selected,
                tokens,
            )
            .on_click(move |_, w, cx| {
                if !selected {
                    if let Some(cb) = &action {
                        cb(target.clone(), w, cx);
                    }
                }
            }),
        );
    }
    let mut header = div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .gap(px(8.))
        .child(tabs);
    if project_tab {
        let main = model_copy(locale, "Main agent", "主 Agent", "主 Agent");
        let mut roles = vec![("main".to_owned(), main.to_owned())];
        roles.extend(quench_core::delegation::BUILTIN_ROLES.iter().map(|r| {
            (
                format!("role:{}", r.id),
                model_copy(locale, r.name, r.zh, r.tw).to_owned(),
            )
        }));
        roles.extend(
            settings
                .custom_subagents
                .iter()
                .map(|r| (format!("role:{}", r.id), r.name.clone())),
        );
        let target = scope.clone();
        let current_path = actions.skill_workspace.display().to_string();
        let project_name = actions
            .skill_workspace
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&current_path);
        let project_label = model_copy(locale, "Current project", "当前项目", "目前專案");
        let label = match scope {
            SkillScope::Agent(id) => format!(
                "Agent · {}",
                roles
                    .iter()
                    .find(|(k, _)| k == id)
                    .map(|(_, n)| n.as_str())
                    .unwrap_or(id)
            ),
            _ => format!("{project_label} · {project_name}"),
        };
        let cb = actions.set_skill_scope.clone();
        header = header.child(
            crate::views::controls::form_action(
                Button::new("skills-agent-picker")
                    .debug_selector(|| "skills-agent-picker".into())
                    .outline()
                    .tab_stop(true)
                    .w_full()
                    .accessibility_label(SharedString::from(label.clone()))
                    .tooltip(SharedString::from(
                        if matches!(scope, SkillScope::Workspace) {
                            current_path
                        } else {
                            label.clone()
                        },
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .w_full()
                            .min_w_0()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(label),
                            )
                            .child(Icons::chevron_down(13., tokens.text_muted)),
                    ),
                tokens,
            )
            .dropdown_menu_with_anchor(
                gpui_kit::Anchor::TopRight,
                move |mut menu, _, _| {
                    let project_cb = cb.clone();
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| {
                            div()
                                .debug_selector(|| "skills-project-scope".into())
                                .child(project_label)
                        })
                        .checked(target == SkillScope::Workspace)
                        .on_click(move |_, w, cx| {
                            if let Some(cb) = &project_cb {
                                cb(SkillScope::Workspace, w, cx);
                            }
                        }),
                    );
                    menu = menu.separator();
                    for (id, name) in &roles {
                        let choice = SkillScope::Agent(id.clone());
                        let checked = target == choice;
                        let cb = cb.clone();
                        let id = id.clone();
                        let name = name.clone();
                        menu = menu.item(
                            PopupMenuItem::element(move |_, _| {
                                let key = id.clone();
                                div()
                                    .debug_selector(move || format!("skills-agent-option-{key}"))
                                    .child(name.clone())
                            })
                            .checked(checked)
                            .on_click(move |_, w, cx| {
                                if let Some(cb) = &cb {
                                    cb(choice.clone(), w, cx);
                                }
                            }),
                        );
                    }
                    menu
                },
            ),
        );
    }
    header.into_any_element()
}

fn stats_bar(
    locale: Locale,
    skills: &[SkillSummary],
    enabled_count: usize,
    tokens: &ThemeTokens,
) -> gpui_kit::AnyElement {
    let diagnostic_count = skills.iter().filter(|s| s.diagnostic.is_some()).count();
    let mut bar = div()
        .id("skills-stats")
        .debug_selector(|| "skills-stats".into())
        .flex()
        .flex_row()
        .flex_wrap()
        .w_full()
        .min_w_0()
        .rounded(px(ITEM_RADIUS))
        .border_1()
        .border_color(tokens.border_subtle)
        .bg(tokens.surface);
    for (key, title, value, ink) in [
        (
            "total",
            model_copy(locale, "Total", "总数", "總數"),
            skills.len(),
            tokens.text_primary,
        ),
        (
            "enabled",
            t(locale, TextKey::EnabledLabel),
            enabled_count,
            tokens.status_ok,
        ),
        (
            "disabled",
            t(locale, TextKey::DisabledLabel),
            skills.len().saturating_sub(enabled_count),
            tokens.text_secondary,
        ),
        (
            "diagnostic",
            model_copy(locale, "Diagnostics", "诊断异常", "診斷異常"),
            diagnostic_count,
            if diagnostic_count == 0 {
                tokens.text_secondary
            } else {
                tokens.status_error
            },
        ),
    ] {
        bar = bar.child(
            div()
                .id(SharedString::from(format!("skills-stat-{key}")))
                .debug_selector(move || format!("skills-stat-{key}"))
                .flex_1()
                .min_w(px(82. * tokens.ui_font_scale.max(1.)))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(5.))
                .py(px(7.))
                .px(px(6.))
                .child(
                    Label::new(title)
                        .id(SharedString::from(format!("skills-stat-{key}-label")))
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_muted),
                )
                .child(
                    Label::new(value.to_string())
                        .id(SharedString::from(format!("skills-stat-{key}-value")))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(tokens.ui_text(14.))
                        .text_color(ink),
                ),
        );
    }
    bar.into_any_element()
}

fn filter_button(
    locale: Locale,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let selected = actions.skill_filter;
    let cb = actions.set_skill_filter.clone();
    crate::views::controls::form_action(
        Button::new("skills-filter")
            .debug_selector(|| "skills-filter".into())
            .outline()
            .tab_stop(true)
            .label(selected.label(locale))
            .icon(Icons::chevron_down(12., tokens.text_muted))
            .accessibility_label(model_copy(
                locale,
                "Filter by status",
                "按状态筛选",
                "按狀態篩選",
            )),
        tokens,
    )
    .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |mut menu, _, _| {
        for filter in [
            SkillCatalogFilter::All,
            SkillCatalogFilter::Enabled,
            SkillCatalogFilter::Disabled,
        ] {
            let cb = cb.clone();
            menu = menu.item(
                PopupMenuItem::element(move |_, _| {
                    div()
                        .debug_selector(move || format!("skills-filter-{}", filter.key()))
                        .child(filter.label(locale))
                })
                .checked(filter == selected)
                .on_click(move |_, w, cx| {
                    if let Some(cb) = &cb {
                        cb(filter, w, cx);
                    }
                }),
            );
        }
        menu
    })
}
fn source_filter_button(
    locale: Locale,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let selected = actions.skill_source_filter;
    let cb = actions.set_skill_source_filter.clone();
    let all = model_copy(locale, "All sources", "全部来源", "全部來源");
    crate::views::controls::form_action(
        Button::new("skills-source-filter")
            .debug_selector(|| "skills-source-filter".into())
            .outline()
            .tab_stop(true)
            .label(selected.map_or(all, |g| g.label(locale)))
            .icon(Icons::chevron_down(12., tokens.text_muted))
            .accessibility_label(model_copy(
                locale,
                "Filter by source",
                "按来源筛选",
                "按來源篩選",
            )),
        tokens,
    )
    .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |mut menu, _, _| {
        for group in [
            None,
            Some(SkillCatalogGroup::Quench),
            Some(SkillCatalogGroup::SharedAgent),
        ] {
            let cb = cb.clone();
            menu = menu.item(
                PopupMenuItem::element(move |_, _| {
                    div()
                        .debug_selector(move || {
                            format!("skills-source-filter-{}", group.map_or("all", |g| g.key()))
                        })
                        .child(group.map_or(all, |g| g.label(locale)))
                })
                .checked(group == selected)
                .on_click(move |_, w, cx| {
                    if let Some(cb) = &cb {
                        cb(group, w, cx);
                    }
                }),
            );
        }
        menu
    })
}

fn skills_search(inputs: &SettingsInputs, tokens: &ThemeTokens) -> gpui_kit::Div {
    search_field("skills-search", &inputs.catalog_query[0], tokens).flex_1()
}
fn catalog_toolbar(
    locale: Locale,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> gpui_kit::AnyElement {
    let compact = tokens.column_width < 540. * tokens.ui_font_scale.max(1.);
    let refresh = actions.refresh_skills.clone();
    let new = catalog_form_button(
        "skills-toggle-editor",
        TextKey::CreateSkillTitle,
        false,
        locale,
        actions,
        tokens,
    )
    .label(model_copy(locale, "New", "新增", "新增"))
    .tooltip(create_label(&actions.skill_scope, locale))
    .accessibility_label(create_label(&actions.skill_scope, locale));
    let controls = div()
        .debug_selector(|| "local-catalog-toolbar".into())
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(source_filter_button(locale, actions, tokens))
        .child(filter_button(locale, actions, tokens))
        .when(!compact, |d| d.child(skills_search(inputs, tokens)))
        .child(
            crate::views::controls::form_action(
                Button::new("skills-refresh")
                    .debug_selector(|| "skills-refresh".into())
                    .outline()
                    .small()
                    .tab_stop(true)
                    .icon(Icons::refresh(14., tokens.text_secondary))
                    .tooltip(t(locale, TextKey::RefreshTip))
                    .accessibility_label(t(locale, TextKey::RefreshTip))
                    .on_click(move |_, w, cx| call(&refresh, w, cx)),
                tokens,
            )
            .px(px(6.)),
        )
        .child(
            div()
                .min_w_0()
                .when(compact, |d| d.flex_1())
                .when(!compact, |d| d.flex_none().w(px(0.)))
                .debug_selector(|| "local-catalog-spacer".into()),
        )
        .child(new);
    if compact {
        div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(7.))
            .child(skills_search(inputs, tokens))
            .child(controls.flex_wrap())
            .into_any_element()
    } else {
        controls.into_any_element()
    }
}

fn skill_row(
    idx: usize,
    s: &SkillSummary,
    enabled: bool,
    locale: Locale,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> gpui_kit::AnyElement {
    let compact = tokens.column_width < 470. * tokens.ui_font_scale.max(1.);
    let name = s.name.clone();
    let desc = if s.description.trim().is_empty() {
        model_copy(locale, "No description", "暂无简介", "暫無簡介").to_owned()
    } else {
        s.description.clone()
    };
    let path = s.path.display().to_string();
    let source = s.origin.label();
    let key = s.toggle_key.clone();
    let cb = actions.edit_skill.clone();
    let tooltip = format!(
        "{name}\n{desc}\n{source} · {path}{}",
        s.diagnostic
            .as_ref()
            .map_or(String::new(), |d| format!("\n{d}"))
    );
    let mut title = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .min_w_0()
        .child(clipped_label(
            format!("skill-title-{idx}"),
            name.clone(),
            14.,
            tokens.text_primary,
            FontWeight::SEMIBOLD,
            tokens,
        ));
    if !compact {
        title = title.child(
            div()
                .flex_none()
                .debug_selector(move || format!("skill-source-{idx}"))
                .child(value_badge(source, false, tokens)),
        );
    }
    let mut summary = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .min_w_0()
        .child(clipped_label(
            format!("skill-summary-{idx}"),
            desc,
            12.,
            tokens.text_secondary,
            FontWeight::NORMAL,
            tokens,
        ));
    if !compact {
        if let Some(n) = description_tokens(s) {
            summary = summary.child(
                Label::new(format!("≈{n}"))
                    .id(("skill-estimated-tokens", idx))
                    .text_size(tokens.ui_text(11.))
                    .text_color(tokens.text_muted),
            );
        }
    }
    let mut text = div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .flex_1()
        .min_w_0()
        .child(title)
        .child(summary);
    if compact {
        text = text.child(
            div()
                .flex()
                .items_center()
                .min_w_0()
                .gap(px(5.))
                .debug_selector(move || format!("skill-source-{idx}"))
                .child(value_badge(source, false, tokens))
                .when_some(description_tokens(s), |d, n| {
                    d.child(
                        Label::new(format!("≈{n}"))
                            .id(("skill-estimated-tokens", idx))
                            .text_size(tokens.ui_text(11.))
                            .text_color(tokens.text_muted),
                    )
                }),
        );
    }
    if let Some(diagnostic) = &s.diagnostic {
        text = text.child(clipped_label(
            format!("skill-diagnostic-{idx}"),
            diagnostic.clone(),
            11.,
            tokens.status_error,
            FontWeight::NORMAL,
            tokens,
        ));
    }
    let open = Button::new(("skill-open", idx))
        .debug_selector(move || format!("skill-open-{idx}"))
        .ghost()
        .h_auto()
        .min_h(px(48.))
        .min_w_0()
        .flex_1()
        .px(px(5.))
        .py(px(4.))
        .tab_stop(true)
        .accessibility_label(format!(
            "{} {name}",
            model_copy(locale, "View", "查看", "檢視")
        ))
        .tooltip(tooltip)
        .child(
            div()
                .flex()
                .items_center()
                .min_w_0()
                .w_full()
                .gap(px(9.))
                .child(
                    div()
                        .flex_none()
                        .size(px(30.))
                        .rounded(px(8.))
                        .bg(if s.diagnostic.is_some() {
                            tokens.status_approval.opacity(0.12)
                        } else if enabled {
                            tokens.accent_tint
                        } else {
                            tokens.tile
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(if s.diagnostic.is_some() {
                            Icons::alert(16., tokens.status_approval)
                        } else {
                            Icons::book_open(
                                16.,
                                if enabled {
                                    tokens.accent
                                } else {
                                    tokens.text_muted
                                },
                            )
                        }),
                )
                .child(text),
        )
        .on_click(move |_, w, cx| {
            if let Some(cb) = &cb {
                cb(key.clone(), w, cx);
            }
        });
    let switch_cb = actions.toggle_skill.clone();
    let switch_key = s.toggle_key.clone();
    let switch = AnimatedSwitch::new(SharedString::from(format!("skill-enable-{switch_key}")))
        .checked(enabled)
        .disabled(switch_cb.is_none() || actions.skill_preferences_pending)
        .accessibility_label(format!(
            "{name} · {}",
            if enabled {
                t(locale, TextKey::EnabledLabel)
            } else {
                t(locale, TextKey::DisabledLabel)
            }
        ))
        .on_change(move |_, w, cx| {
            if let Some(cb) = &switch_cb {
                cb(switch_key.clone(), w, cx);
            }
        });
    let del = actions.delete_skill.clone();
    let del_key = s.toggle_key.clone();
    let managed = s.managed;
    let menu = crate::views::controls::form_action(
        Button::new(("skill-more", idx))
            .debug_selector(move || format!("skill-more-{idx}"))
            .ghost()
            .tab_stop(true)
            .icon(Icons::ellipsis(16., tokens.text_muted))
            .accessibility_label(model_copy(locale, "Skill actions", "技能操作", "技能操作")),
        tokens,
    )
    .px(px(6.))
    .flex_none()
    .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |mut menu, _, _| {
        let path = path.clone();
        menu = menu.item(
            PopupMenuItem::element(move |_, _| {
                div()
                    .debug_selector(move || format!("skill-path-copy-{idx}"))
                    .child(t(locale, TextKey::GuideCopyPath))
            })
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(gpui_kit::gpui::ClipboardItem::new_string(path.clone()))
            }),
        );
        if managed {
            let cb = del.clone();
            let key = del_key.clone();
            menu = menu.separator().item(
                PopupMenuItem::element(move |_, _| {
                    div()
                        .debug_selector(move || format!("skill-del-{idx}"))
                        .child(t(locale, TextKey::DeleteLabel))
                })
                .on_click(move |_, w, cx| {
                    if let Some(cb) = &cb {
                        cb(key.clone(), w, cx);
                    }
                }),
            );
        }
        menu
    });
    div()
        .id(("skill-row", idx))
        .debug_selector(move || format!("local-skill-{idx}"))
        .w_full()
        .flex_none()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(5.))
        .min_h(px(60.))
        .px(px(if compact { 5. } else { 10. }))
        .py(px(5.))
        .child(open)
        .child(
            div()
                .debug_selector(move || format!("skill-toggle-{idx}"))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(switch),
        )
        .child(menu)
        .into_any_element()
}

type SkillRow<'a> = (usize, &'a SkillSummary, bool);
fn group_panel(
    group: SkillCatalogGroup,
    rows: &[SkillRow<'_>],
    visible: &[SkillRow<'_>],
    locale: Locale,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> gpui_kit::AnyElement {
    let key = group.key();
    let group_rows: Vec<_> = rows
        .iter()
        .copied()
        .filter(|(_, s, _)| SkillCatalogGroup::of(s) == group)
        .collect();
    let active = group_rows.iter().filter(|r| r.2).count();
    let count = group_rows.len();
    let roots: std::collections::BTreeSet<_> = group_rows
        .iter()
        .map(|(_, s, _)| s.origin_root.display().to_string())
        .collect();
    let path = if roots.len() == 1 {
        roots.iter().next().unwrap().clone()
    } else if roots.is_empty() {
        String::new()
    } else {
        format!(
            "{} {}",
            roots.len(),
            model_copy(locale, "source folders", "个来源目录", "個來源目錄")
        )
    };
    let paths = roots.into_iter().collect::<Vec<_>>().join("\n");
    let collapsed = actions.skill_group_collapsed[group.index()];
    let fold = actions.set_skill_group_collapsed.clone();
    let compact = tokens.column_width < 570. * tokens.ui_font_scale.max(1.);
    let heading = Button::new(("skills-group-fold", group.index()))
        .debug_selector(move || format!("skills-group-fold-{key}"))
        .ghost()
        .h_auto()
        .min_h(px(37.))
        .flex_1()
        .min_w_0()
        .tab_stop(true)
        .aria_expanded(!collapsed)
        .px(px(4.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .min_w_0()
                .w_full()
                .child(if collapsed {
                    Icons::chevron_right(13., tokens.text_muted)
                } else {
                    Icons::chevron_down(13., tokens.text_muted)
                })
                .child(Icons::folder(15., tokens.text_secondary))
                .child(clipped_label(
                    format!("skills-group-name-{key}"),
                    group.label(locale),
                    14.,
                    tokens.text_primary,
                    FontWeight::SEMIBOLD,
                    tokens,
                ))
                .child(value_badge(count.to_string(), false, tokens)),
        )
        .on_click(move |_, w, cx| {
            if let Some(cb) = &fold {
                cb(group, !collapsed, w, cx);
            }
        });
    let mut header = div()
        .flex()
        .items_center()
        .gap(px(7.))
        .w_full()
        .min_w_0()
        .child(heading);
    if !compact && !path.is_empty() {
        let copy_paths = paths.clone();
        header = header.child(
            div()
                .max_w(gpui_kit::relative(0.36))
                .min_w_0()
                .flex_1()
                .overflow_hidden()
                .child(
                    Button::new(("skill-group-path", group.index()))
                        .ghost()
                        .min_w_0()
                        .w_full()
                        .child(clipped_label(
                            format!("skills-group-path-{key}"),
                            path.clone(),
                            11.,
                            tokens.text_muted,
                            FontWeight::NORMAL,
                            tokens,
                        ))
                        .tooltip(paths.clone())
                        .accessibility_label(t(locale, TextKey::GuideCopyPath))
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(gpui_kit::gpui::ClipboardItem::new_string(
                                copy_paths.clone(),
                            ))
                        }),
                ),
        );
    }
    if group == SkillCatalogGroup::Quench {
        let add = actions.toggle_catalog_editor.clone();
        header = header.child(
            crate::views::controls::form_action(
                Button::new("skills-group-add-quench")
                    .debug_selector(|| "skills-group-add-quench".into())
                    .ghost()
                    .tab_stop(true)
                    .icon(Icons::plus(14., tokens.text_secondary))
                    .tooltip(create_label(&actions.skill_scope, locale))
                    .accessibility_label(create_label(&actions.skill_scope, locale))
                    .on_click(move |_, w, cx| call(&add, w, cx)),
                tokens,
            )
            .px(px(6.))
            .flex_none(),
        );
    }
    if actions.skill_scope == SkillScope::Global {
        let cb = actions.set_skill_group_enabled.clone();
        let all_enabled = count > 0 && active == count;
        header = header.child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .debug_selector(move || format!("skills-group-toggle-{key}"))
                .child(
                    Label::new(format!("{active}/{count}"))
                        .id(("skills-group-active-count", group.index()))
                        .text_size(tokens.ui_text(11.))
                        .text_color(tokens.text_muted),
                )
                .child(
                    AnimatedSwitch::new(SharedString::from(format!("skills-group-enable-{key}")))
                        .checked(all_enabled)
                        .disabled(count == 0 || cb.is_none() || actions.skill_preferences_pending)
                        .accessibility_label(format!("{} · {active}/{count}", group.label(locale)))
                        .on_change(move |_, w, cx| {
                            if let Some(cb) = &cb {
                                cb(group, !all_enabled, w, cx);
                            }
                        }),
                ),
        );
    }
    let mut panel = div()
        .id(("skill-group", group.index()))
        .debug_selector(move || format!("skills-group-{key}"))
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .flex_none()
        .rounded(px(ITEM_RADIUS))
        .border_1()
        .border_color(tokens.border_subtle)
        .bg(tokens.surface)
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .w_full()
                .gap(px(3.))
                .px(px(8.))
                .py(px(4.))
                .bg(tokens.surface_deep)
                .child(header)
                .when(compact && !path.is_empty(), |d| {
                    let copy_paths = paths.clone();
                    d.child(
                        Button::new(("skill-group-path-compact", group.index()))
                            .ghost()
                            .min_w_0()
                            .w_full()
                            .h_auto()
                            .px(px(4.))
                            .child(clipped_label(
                                format!("skills-group-path-{key}"),
                                path,
                                11.,
                                tokens.text_muted,
                                FontWeight::NORMAL,
                                tokens,
                            ))
                            .tooltip(paths)
                            .accessibility_label(t(locale, TextKey::GuideCopyPath))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(gpui_kit::gpui::ClipboardItem::new_string(
                                    copy_paths.clone(),
                                ))
                            }),
                    )
                }),
        );
    if !collapsed {
        let mut group_body = div().relative().flex().flex_col().w_full().min_w_0();
        let mut matched = 0;
        for (idx, s, enabled) in visible
            .iter()
            .copied()
            .filter(|(_, s, _)| SkillCatalogGroup::of(s) == group)
        {
            matched += 1;
            group_body = group_body.child(
                div()
                    .border_t_1()
                    .border_color(tokens.border_subtle)
                    .w_full()
                    .min_w_0()
                    .child(skill_row(idx, s, enabled, locale, actions, tokens)),
            );
        }
        if matched == 0 {
            group_body = group_body.child(
                div()
                    .border_t_1()
                    .border_color(tokens.border_subtle)
                    .p(px(14.))
                    .text_size(tokens.ui_text(12.))
                    .text_color(tokens.text_muted)
                    .child(if count == 0 {
                        model_copy(
                            locale,
                            "No skills in this source",
                            "此来源暂无技能",
                            "此來源暫無技能",
                        )
                    } else {
                        model_copy(
                            locale,
                            "No matching skills",
                            "没有匹配的技能",
                            "沒有符合的技能",
                        )
                    }),
            );
        }
        panel = panel.child(group_body.with_animation(
            ElementId::Name(format!("skills-group-body-{key}").into()),
            crate::motion::pop_in(),
            |el, p| {
                el.top(px(crate::motion::slide_down(p, 6.0)))
                    .opacity(crate::motion::disclosure_opacity(p))
            },
        ));
    }
    panel.into_any_element()
}

fn feedback_panel(
    feedback: Option<&(bool, String)>,
    tokens: &ThemeTokens,
) -> Option<gpui_kit::AnyElement> {
    feedback.map(|(ok, msg)| {
        div()
            .id("skill-save-feedback")
            .relative()
            .w_full()
            .min_w_0()
            .p(px(10.))
            .rounded(px(ITEM_RADIUS))
            .border_1()
            .border_color(tokens.border_subtle)
            .text_size(tokens.ui_text(TEXT_UI_PX))
            .text_color(if *ok {
                tokens.status_ok
            } else {
                tokens.status_error
            })
            .child(msg.clone())
            .with_animation("skill-save-fb-in", crate::motion::pop_in(), |el, p| {
                el.top(px(crate::motion::slide_up(p, 4.0)))
                    .opacity(crate::motion::settle_opacity(p))
            })
            .into_any_element()
    })
}
fn render_editor(
    locale: Locale,
    skills: &[SkillSummary],
    feedback: Option<&(bool, String)>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> gpui_kit::AnyElement {
    let ro = actions.skill_read_only;
    let editing = actions.skill_editing;
    let ready = !editing || actions.skill_editor_ready;
    let skill = actions
        .skill_edit_id
        .as_ref()
        .and_then(|key| skills.iter().find(|s| s.toggle_key == *key));
    let title = if ro {
        model_copy(
            locale,
            "Skill details · read only",
            "技能详情 · 只读",
            "技能詳情 · 唯讀",
        )
    } else if editing {
        model_copy(locale, "Edit skill", "编辑技能", "編輯技能")
    } else {
        create_label(&actions.skill_scope, locale)
    };
    let back = catalog_form_button(
        "skills-toggle-editor",
        TextKey::CreateSkillTitle,
        true,
        locale,
        actions,
        tokens,
    )
    .label(model_copy(locale, "Back", "返回", "返回"))
    .accessibility_label(model_copy(
        locale,
        "Back to skill list",
        "返回技能列表",
        "返回技能列表",
    ));
    let mut editor = settings_card(tokens)
        .id("skills-editor")
        .debug_selector(|| "skills-editor".into())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(9.))
                .w_full()
                .min_w_0()
                .child(back)
                .child(
                    div().flex_1().min_w_0().child(
                        Label::new(title)
                            .id("skills-create-heading")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(tokens.ui_text(16.))
                            .text_color(tokens.text_primary),
                    ),
                ),
        );
    if let Some(s) = skill {
        let path = s.path.display().to_string();
        let copy = path.clone();
        editor = editor.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(value_badge(s.origin.label(), false, tokens))
                        .when(ro, |d| {
                            d.child(value_badge(
                                model_copy(locale, "Read only", "只读", "唯讀"),
                                false,
                                tokens,
                            ))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .min_w_0()
                        .gap(px(7.))
                        .child(
                            Button::new("skill-detail-path")
                                .ghost()
                                .min_w_0()
                                .flex_1()
                                .child(clipped_label(
                                    "skill-detail-path-text".into(),
                                    path.clone(),
                                    12.,
                                    tokens.text_muted,
                                    FontWeight::NORMAL,
                                    tokens,
                                ))
                                .tooltip(path.clone())
                                .accessibility_label(t(locale, TextKey::GuideCopyPath))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(
                                        gpui_kit::gpui::ClipboardItem::new_string(path.clone()),
                                    )
                                }),
                        )
                        .child(crate::views::controls::form_action(
                            Button::new("skill-detail-copy-path")
                                .ghost()
                                .icon(Icons::copy(14., tokens.text_secondary))
                                .tooltip(t(locale, TextKey::GuideCopyPath))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(
                                        gpui_kit::gpui::ClipboardItem::new_string(copy.clone()),
                                    )
                                }),
                            tokens,
                        )),
                )
                .when_some(s.diagnostic.clone(), |d, msg| {
                    d.child(
                        div()
                            .text_size(tokens.ui_text(12.))
                            .text_color(tokens.status_error)
                            .child(msg),
                    )
                }),
        );
    }
    if ready {
        let body = inputs.skill_body.clone();
        editor = editor
            .child(field_interactive(
                "skill_new_name",
                t(locale, TextKey::SkillNameLabel),
                &inputs.skill_name,
                !ro,
                tokens,
            ))
            .child(field_interactive(
                "skill_new_desc",
                t(locale, TextKey::SkillDescLabel),
                &inputs.skill_desc,
                !ro,
                tokens,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                Label::new(t(locale, TextKey::SkillBodyLabel))
                                    .id("skill-body-field-label")
                                    .text_color(tokens.text_secondary),
                            )
                            .child(crate::views::controls::form_action(
                                Button::new("skill-copy-body")
                                    .ghost()
                                    .icon(Icons::copy(14., tokens.text_secondary))
                                    .tooltip(model_copy(
                                        locale,
                                        "Copy skill body",
                                        "复制技能正文",
                                        "複製技能正文",
                                    ))
                                    .on_click(move |_, _, cx| {
                                        let value = body.read(cx).value().to_string();
                                        cx.write_to_clipboard(
                                            gpui_kit::gpui::ClipboardItem::new_string(value),
                                        );
                                    }),
                                tokens,
                            )),
                    )
                    .child(Textarea::new(&inputs.skill_body).h(px(260.)).readonly(ro)),
            );
        if !ro {
            let save = actions.clone();
            editor = editor.child(
                div().flex().justify_end().child(
                    crate::views::controls::form_action(
                        Button::new("skill-save-btn").debug_selector(|| "skill-save-btn".into()),
                        tokens,
                    )
                    .primary()
                    .label(t(locale, TextKey::SaveSkill))
                    .on_click(move |_, w, cx| call(&save.save_skill, w, cx)),
                ),
            );
        }
    } else {
        editor = editor.child(
            div()
                .p(px(14.))
                .text_color(tokens.text_muted)
                .child(model_copy(
                    locale,
                    "Loading skill details…",
                    "正在加载技能详情…",
                    "正在載入技能詳情…",
                )),
        );
    }
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .w_full()
        .child(editor)
        .children(feedback_panel(feedback, tokens))
        .relative()
        .with_animation("skills-editor-in", crate::motion::pop_in(), |el, p| {
            el.top(px(crate::motion::slide_up(p, 5.0)))
                .opacity(crate::motion::settle_opacity(p))
        })
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_skills_tab(
    locale: Locale,
    settings: &AppSettings,
    skills: &[SkillSummary],
    feedback: Option<&(bool, String)>,
    query: &str,
    editor_open: bool,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    if editor_open {
        return render_editor(locale, skills, feedback, inputs, actions, tokens);
    }
    let check_enabled = actions
        .skill_scope
        .enabled_checker(&actions.skill_workspace, &settings.disabled_skills);
    let rows: Vec<SkillRow<'_>> = skills
        .iter()
        .enumerate()
        .map(|(i, s)| (i, s, check_enabled(&s.toggle_key)))
        .collect();
    let enabled_count = rows.iter().filter(|r| r.2).count();
    let estimated: usize = rows
        .iter()
        .filter(|r| r.2)
        .filter_map(|(_, s, _)| description_tokens(s))
        .sum();
    let query = query.trim().to_lowercase();
    let visible: Vec<_> = rows
        .iter()
        .copied()
        .filter(|(_, s, enabled)| {
            actions.skill_filter.matches(*enabled)
                && actions
                    .skill_source_filter
                    .is_none_or(|g| g == SkillCatalogGroup::of(s))
                && (query.is_empty()
                    || [
                        s.name.as_str(),
                        s.id.as_str(),
                        s.description.as_str(),
                        s.origin.label(),
                        &s.path.to_string_lossy(),
                    ]
                    .iter()
                    .any(|v| v.to_lowercase().contains(&query)))
        })
        .collect();
    let estimate_label = model_copy(
        locale,
        "Estimated enabled description tokens",
        "启用简介 Token 估算",
        "啟用簡介 Token 估算",
    );
    let mut catalog = div()
        .id("skills-list")
        .debug_selector(|| "skills-list".into())
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .gap(px(10.));
    for group in SkillCatalogGroup::ALL {
        if actions.skill_source_filter.is_some_and(|g| g != group) {
            continue;
        }
        if matches!(actions.skill_scope, SkillScope::Agent(_))
            && group == SkillCatalogGroup::SharedAgent
            && rows.iter().all(|(_, s, _)| s.managed)
        {
            continue;
        }
        catalog = catalog.child(group_panel(group, &rows, &visible, locale, actions, tokens));
    }
    div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .gap(px(11.))
        .child(scope_header(locale, settings, actions, tokens))
        .child(stats_bar(locale, skills, enabled_count, tokens))
        .child(
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap(px(8.))
                .min_w_0()
                .child(
                    Label::new(format!("{estimate_label}: ≈{estimated}"))
                        .id("skills-total-token-estimate")
                        .text_size(tokens.ui_text(12.))
                        .text_color(tokens.text_muted),
                )
                .child(div().flex_1().min_w_0())
                .child(
                    Label::new(format!("{} / {}", visible.len(), rows.len()))
                        .id("skills-filter-count")
                        .text_size(tokens.ui_text(12.))
                        .text_color(tokens.text_muted),
                ),
        )
        .child(catalog_toolbar(locale, inputs, actions, tokens))
        .children(feedback_panel(feedback, tokens))
        .child(catalog)
        .relative()
        .with_animation("skills-catalog-in", crate::motion::pop_in(), |el, p| {
            el.top(px(crate::motion::slide_up(p, 5.0)))
                .opacity(crate::motion::settle_opacity(p))
        })
        .into_any_element()
}
