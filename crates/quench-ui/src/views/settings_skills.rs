//! Local skill libraries: explicit ownership above the search and catalog.
use super::*;
use quench_core::SkillScope;
#[cfg(all(test, feature = "ui-test-support"))]
#[path = "settings_skills_window_tests.rs"]
mod window_tests;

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
    let tr = |en, cn, tw| model_copy(locale, en, cn, tw);
    let scope = &actions.skill_scope;
    let check_enabled = scope.enabled_checker(&actions.skill_workspace, &settings.disabled_skills);
    let global = tr("Global", "全局", "全域");
    let project = tr("Project", "当前项目", "目前專案");
    let agent = tr("Agent", "指定 Agent", "指定 Agent");
    let main = tr("Main agent", "主 Agent", "主 Agent");
    let mut roles = vec![("main".to_owned(), main.to_owned())];
    roles.extend(
        quench_core::delegation::BUILTIN_ROLES
            .iter()
            .map(|r| (format!("role:{}", r.id), tr(r.name, r.zh, r.tw).to_owned())),
    );
    roles.extend(
        settings
            .custom_subagents
            .iter()
            .map(|r| (format!("role:{}", r.id), r.name.clone())),
    );
    let current_role = if let SkillScope::Agent(id) = scope {
        Some(id.clone())
    } else {
        None
    };
    let role_label = current_role
        .as_ref()
        .and_then(|id| {
            roles
                .iter()
                .find(|(role, _)| role == id)
                .map(|(_, name)| name.clone())
        })
        .unwrap_or_else(|| main.to_owned());
    let mut tabs = div().flex().flex_row().flex_wrap().gap(px(8.));
    for (n, (target, text, selected)) in [
        (SkillScope::Global, global, *scope == SkillScope::Global),
        (
            SkillScope::Workspace,
            project,
            *scope == SkillScope::Workspace,
        ),
        (
            SkillScope::Agent(current_role.clone().unwrap_or_else(|| "main".into())),
            agent,
            current_role.is_some(),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let cb = actions.set_skill_scope.clone();
        let b = crate::views::controls::form_action(
            Button::new(SharedString::from(format!("skills-scope-{n}")))
                .debug_selector(move || format!("skills-scope-{n}"))
                .label(text),
            tokens,
        );
        tabs = tabs.child((if selected { b.primary() } else { b.outline() }).on_click(
            move |_, w, cx| {
                if let Some(cb) = &cb {
                    cb(target.clone(), w, cx)
                }
            },
        ));
    }
    let mut scope_card = settings_card(tokens)
        .child(
            Label::new(tr("Skill library", "技能库", "技能庫"))
                .text_size(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tokens.text_primary),
        )
        .child(tabs);
    if let Some(current) = current_role {
        let cb = actions.set_skill_scope.clone();
        let picker = Button::new("skills-agent-picker")
            .debug_selector(|| "skills-agent-picker".into())
            .outline()
            .w_full()
            .h(px(tokens.form_control_height()))
            .tab_stop(true)
            .accessibility_label(SharedString::from(role_label.clone()))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(role_label)
                    .child(Icons::chevron_down(14., tokens.text_secondary)),
            )
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |mut menu, _, _| {
                for (id, name) in &roles {
                    let cb = cb.clone();
                    let target = SkillScope::Agent(id.clone());
                    menu = menu.item(
                        PopupMenuItem::new(SharedString::from(name.clone()))
                            .checked(id == &current)
                            .on_click(move |_, w, cx| {
                                if let Some(cb) = &cb {
                                    cb(target.clone(), w, cx)
                                }
                            }),
                    );
                }
                menu
            });
        scope_card = scope_card.child(picker);
    }
    scope_card = scope_card.child(
        Label::new(match scope {
            SkillScope::Global => tr(
                "Shared by all projects and agents.",
                "所有项目和 Agent 都可使用。",
                "所有專案與 Agent 都可使用。",
            ),
            SkillScope::Workspace => tr(
                "Shared by agents in this project only.",
                "仅本项目中的 Agent 可使用。",
                "僅此專案中的 Agent 可使用。",
            ),
            SkillScope::Agent(_) => tr(
                "Available only to the selected agent, across projects.",
                "仅所选 Agent 可使用，跨项目生效。",
                "僅所選 Agent 可使用，跨專案生效。",
            ),
        })
        .text_size(px(TEXT_SMALL_PX))
        .text_color(tokens.text_secondary),
    );

    let q = query.trim().to_lowercase();
    let matches = |s: &SkillSummary| {
        catalog_match(
            &q,
            &[&s.name, &s.id, &s.description, &s.path.to_string_lossy()],
        )
    };
    let count = skills.iter().filter(|s| matches(s)).count();
    let toolbar = local_catalog_toolbar(
        &inputs.catalog_query[0],
        catalog_form_button(
            "skills-toggle-editor",
            TextKey::CreateSkillTitle,
            editor_open,
            locale,
            actions,
            tokens,
        )
        .label(if editor_open {
            t(locale, TextKey::PromptCancel)
        } else {
            create_label(scope, locale)
        }),
        tokens,
    );
    let refresh = actions.clone();
    let mut catalog = settings_card(tokens).child(
        div()
            .flex()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(
                Label::new(SharedString::from(format!(
                    "{} · {count}",
                    t(locale, TextKey::SkillsTab)
                )))
                .id("skills-list-heading")
                .text_color(tokens.text_primary),
            )
            .child(
                crate::views::controls::form_action(Button::new("skills-refresh"), tokens)
                    .outline()
                    .icon(Icons::refresh(14., tokens.text_secondary))
                    .tooltip(t(locale, TextKey::RefreshTip))
                    .on_click(move |_, w, cx| call(&refresh.refresh_skills, w, cx)),
            ),
    );
    if count == 0 {
        catalog = catalog.child(catalog_empty(
            Icons::book_open(18., tokens.text_muted),
            if skills.is_empty() {
                tr(
                    "No skills in this library yet.",
                    "此技能库暂无技能。",
                    "此技能庫尚無技能。",
                )
            } else {
                t(locale, TextKey::NoMatchingResults)
            },
            None,
            tokens,
        ));
    }
    for (idx, s) in skills.iter().enumerate().filter(|(_, s)| matches(s)) {
        let enabled = check_enabled(&s.id);
        let caption = if s.managed {
            tr("Managed by Quench", "Quench 管理", "Quench 管理")
        } else {
            tr("External · read only", "外部来源 · 只读", "外部來源 · 唯讀")
        };
        let mut row = div()
            .id(SharedString::from(format!("skill-card-{idx}")))
            .debug_selector(move || format!("local-skill-{idx}"))
            .w_full()
            .flex_none()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(16.))
            .rounded(px(ITEM_RADIUS))
            .bg(tokens.surface_deep)
            .border_1()
            .border_color(tokens.border_subtle)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.))
                    .child(Icons::book_open(16., tokens.text_secondary))
                    .child(
                        Label::new(SharedString::from(s.name.clone()))
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.text_primary),
                    )
                    .child(
                        Label::new(caption)
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(tokens.text_muted),
                    ),
            );
        if !s.description.is_empty() {
            row = row.child(
                div()
                    .text_size(px(TEXT_UI_PX))
                    .text_color(tokens.text_secondary)
                    .child(s.description.clone()),
            );
        }
        let path = s.path.display().to_string();
        let mut buttons = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(8.));
        for (key, label, cb) in [
            (
                "open",
                if s.managed {
                    tr("View / edit", "查看 / 编辑", "檢視 / 編輯")
                } else {
                    tr("View", "查看", "檢視")
                },
                actions.edit_skill.clone(),
            ),
            (
                "toggle",
                if enabled {
                    tr("Disable", "禁用", "停用")
                } else {
                    tr("Enable", "启用", "啟用")
                },
                actions.toggle_skill.clone(),
            ),
        ] {
            let id = s.id.clone();
            buttons = buttons.child(
                crate::views::controls::form_action(
                    Button::new(SharedString::from(format!("skill-{key}-{idx}")))
                        .debug_selector(move || format!("skill-{key}-{idx}"))
                        .label(label),
                    tokens,
                )
                .outline()
                .on_click(move |_, w, cx| {
                    if let Some(cb) = &cb {
                        cb(id.clone(), w, cx)
                    }
                }),
            );
        }
        buttons = buttons.child(
            crate::views::controls::form_action(
                Button::new(SharedString::from(format!("skill-path-copy-{idx}"))),
                tokens,
            )
            .ghost()
            .icon(Icons::copy(14., tokens.text_secondary))
            .tooltip(t(locale, TextKey::GuideCopyPath))
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(gpui_kit::gpui::ClipboardItem::new_string(path.clone()))
            }),
        );
        if s.managed {
            let cb = actions.delete_skill.clone();
            let id = s.id.clone();
            buttons = buttons.child(
                crate::views::controls::form_action(
                    Button::new(SharedString::from(format!("skill-del-{idx}")))
                        .debug_selector(move || format!("skill-del-{idx}")),
                    tokens,
                )
                .ghost()
                .icon(Icons::trash(14., tokens.status_error))
                .tooltip(t(locale, TextKey::DeleteLabel))
                .on_click(move |_, w, cx| {
                    if let Some(cb) = &cb {
                        cb(id.clone(), w, cx)
                    }
                }),
            );
        }
        let status = t(
            locale,
            if enabled {
                TextKey::EnabledLabel
            } else {
                TextKey::DisabledLabel
            },
        );
        catalog = catalog.child(
            row.child(
                div()
                    .min_w(px(0.))
                    .text_size(px(TEXT_SMALL_PX))
                    .text_color(tokens.text_muted)
                    .child(format!("{status}  ·  {}", s.id)),
            )
            .child(buttons),
        );
    }
    let mut page = div()
        .flex()
        .flex_col()
        .gap(px(16.))
        .w_full()
        .child(scope_card)
        .child(toolbar);
    if editor_open {
        let ro = actions.skill_read_only;
        let title = if ro {
            tr(
                "Skill details · read only",
                "技能详情 · 只读",
                "技能詳情 · 唯讀",
            )
        } else if actions.skill_editing {
            tr("Edit skill", "编辑技能", "編輯技能")
        } else {
            create_label(scope, locale)
        };
        let mut editor = settings_card(tokens)
            .child(
                Label::new(title)
                    .id("skills-create-heading")
                    .text_size(px(16.))
                    .text_color(tokens.text_primary),
            )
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
                        Label::new(t(locale, TextKey::SkillBodyLabel))
                            .text_color(tokens.text_secondary),
                    )
                    .child(Textarea::new(&inputs.skill_body).h(px(152.)).disabled(ro)),
            );
        if !ro {
            let save = actions.clone();
            editor = editor.child(
                div().flex().justify_end().child(
                    crate::views::controls::form_action(Button::new("skill-save-btn"), tokens)
                        .primary()
                        .label(t(locale, TextKey::SaveSkill))
                        .on_click(move |_, w, cx| call(&save.save_skill, w, cx)),
                ),
            );
        }
        page = page.child(editor);
    }
    if let Some((ok, msg)) = feedback {
        page = page.child(
            div()
                .id("skill-save-feedback")
                .p(px(12.))
                .text_size(px(TEXT_UI_PX))
                .text_color(if *ok {
                    tokens.status_ok
                } else {
                    tokens.status_error
                })
                .child(msg.clone()),
        );
    }
    page.child(catalog)
}
