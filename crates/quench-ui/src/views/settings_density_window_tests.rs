// Isolated fixtures: no persisted preferences, provider connection or user desktop pixels.
#[derive(Clone, Copy)]
enum DensityPage {
    Mode,
    Prompt,
    Conversation,
    Editor,
    Skills,
    Mcp,
    Models,
}
struct DensityFixture {
    inputs: SettingsInputs,
    width: f32,
    height: f32,
    mode: UiThemeMode,
    page: DensityPage,
}
impl Render for DensityFixture {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut t = ThemeTokens::for_mode(self.mode);
        t.column_width = self.width - 32.;
        let actions = Rc::new(SettingsActions::default());
        let locale = Locale::ZhCn;
        let body = match self.page {
            DensityPage::Mode | DensityPage::Prompt => workspace_mode_editor(
                locale,
                &self.inputs,
                &actions,
                if matches!(self.page, DensityPage::Prompt) {
                    ModeEditorTab::Prompt
                } else {
                    ModeEditorTab::Mode
                },
                true,
                None,
                &t,
            )
            .into_any_element(),
            DensityPage::Conversation => {
                render_conversation(locale, &AppSettings::default(), false, &actions, &t)
                    .into_any_element()
            }
            DensityPage::Editor => {
                render_editor_tab(locale, &self.inputs, &actions, &t).into_any_element()
            }
            DensityPage::Skills => {
                let rows = [SkillSummary {
                    id: "skill:weekly-report".into(),
                    toggle_key: "skill:weekly-report".into(),
                    origin: crate::bridge::SkillOrigin::Quench,
                    origin_root: "fixture/.quench/skills".into(),
                    diagnostic: None,
                    name: "周报整理".into(),
                    description: "将项目进度整理为周报草稿。".into(),
                    managed: true,
                    source: quench_core::SkillSource::User,
                    path: "fixture/weekly-report/SKILL.md".into(),
                }];
                render_skills_tab(
                    locale,
                    &AppSettings::default(),
                    &rows,
                    None,
                    "",
                    false,
                    &self.inputs,
                    &actions,
                    &t,
                )
                .into_any_element()
            }
            DensityPage::Models => {
                if self.inputs.provider_catalog_base.is_empty() {
                    self.inputs.provider_catalog_base = "https://catalog.invalid".into();
                    self.inputs.provider_discovered_models =
                        (0..14).map(|i| format!("fixture-model-{i:02}")).collect();
                    let chosen = self.inputs.provider_discovered_models[0].clone();
                    self.inputs.provider_model_draft.push(chosen.clone());
                    self.inputs.provider_model_fields.insert(
                        chosen.clone(),
                        ProviderModelFields::new(locale, &Default::default(), window, cx),
                    );
                    self.inputs.provider_expanded_model = Some(chosen);
                }
                let owner = cx.weak_entity();
                let drawer = owner.clone();
                let actions = Rc::new(SettingsActions {
                    toggle_discovered_model: Some(Rc::new(move |id, _, cx| {
                        let _ = owner.update(cx, |f, cx| {
                            let list = &mut f.inputs.provider_model_draft;
                            if list.contains(&id) {
                                list.retain(|x| x != &id);
                            } else {
                                list.push(id);
                            }
                            cx.notify();
                        });
                    })),
                    toggle_model_advanced: Some(Rc::new(move |id, _, cx| {
                        let _ = drawer.update(cx, |f, cx| {
                            f.inputs.provider_expanded_model =
                                (f.inputs.provider_expanded_model.as_ref() != Some(&id))
                                    .then_some(id);
                            cx.notify();
                        });
                    })),
                    ..Default::default()
                });
                render_provider_model_panes(
                    self.width < 650.,
                    false,
                    self.height,
                    locale,
                    false,
                    None,
                    ProviderKind::OpenAi,
                    &self.inputs,
                    &actions,
                    &t,
                )
                .into_any_element()
            }
            DensityPage::Mcp => {
                let row_action: ProfileHandler = Rc::new(|_, _, _| {});
                let actions = Rc::new(SettingsActions {
                    edit_mcp_server: Some(row_action.clone()),
                    toggle_mcp_enabled: Some(row_action.clone()),
                    show_mcp_details: Some(row_action),
                    ..Default::default()
                });
                let mut server = quench_core::McpServerConfig::new(
                    "本地文档索引",
                    "fixture-never-run",
                    ["--demo"],
                );
                server.disabled = true;
                let settings = AppSettings {
                    mcp_servers: vec![server],
                    ..Default::default()
                };
                render_mcp_tab(
                    locale,
                    &settings,
                    0,
                    &[],
                    &Default::default(),
                    &Default::default(),
                    "",
                    false,
                    false,
                    None,
                    &self.inputs,
                    &actions,
                    &t,
                )
                .into_any_element()
            }
        };
        div()
            .id("settings-density-scene")
            .w(px(self.width))
            .h(px(self.height))
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .p(px(16.))
            .bg(t.canvas)
            .child(div().flex_none().w_full().child(body))
    }
}

#[gpui_kit::test]
fn workspace_mode_editor_keeps_room_for_fields_actions_and_labels(cx: &mut TestAppContext) {
    use gpui_kit::AppContext as _;
    cx.update(gpui_kit::init);
    for (width, mode) in [(360., UiThemeMode::PiDark), (680., UiThemeMode::PureWhite)] {
        let (_, w) = cx.add_window_view(|window, cx| {
            let inputs = SettingsInputs::new(Locale::ZhCn, window, cx);
            let view = cx.new(|_| DensityFixture {
                inputs,
                width,
                height: 640.,
                mode,
                page: DensityPage::Mode,
            });
            Root::new(view, window, cx)
        });
        w.update(|window, cx| window.draw(cx).clear(cx));
        let mut bounds = |id: &'static str| w.debug_bounds(id).expect(id);
        let card = bounds("workspace-mode-editor");
        let first = bounds("settings-input-mode_new_name");
        let desc = bounds("settings-input-mode_new_desc");
        let label = bounds("settings-caption-mode_new_name");
        let top = bounds("mode-form-identity");
        let bottom = bounds("mode-form-limits");
        let save = bounds("mode-save-btn");
        let tab = bounds("mode-tab-metadata");
        assert!(first.size.height >= px(crate::theme::FORM_CONTROL_HEIGHT));
        assert!(save.size.height >= px(crate::theme::FORM_CONTROL_HEIGHT));
        assert!(tab.size.height >= px(32.));
        assert!(first.top() - label.bottom() >= px(FORM_LABEL_GAP - 1.));
        assert!(bottom.top() - top.bottom() >= px(FORM_ROW_GAP - 1.));
        assert!(save.bottom() + px(13.) <= card.bottom());
        assert!(card.left() + px(13.) <= first.left() && save.right() <= card.right() - px(13.));
        if width < 500. {
            assert!(desc.top() > first.bottom());
            assert!(save.top() >= bounds("mode-readonly-group").bottom() + px(8.));
        } else {
            assert_eq!(first.top(), desc.top());
        }
        println!(
            "workspace-mode {width}: input={} tab={} save={} label-gap={} row-gap={} bottom-inset={} card-height={}",
            f32::from(first.size.height),
            f32::from(tab.size.height),
            f32::from(save.size.height),
            f32::from(first.top() - label.bottom()),
            f32::from(bottom.top() - top.bottom()),
            f32::from(card.bottom() - save.bottom()),
            f32::from(card.size.height)
        );
    }
}

#[cfg(target_os = "windows")]
#[test]
#[ignore = "renders synthetic Settings views with the real Windows GPU into an explicit directory"]
fn capture_settings_density_gallery() {
    use gpui_kit::{AppContext as _, Bounds, WindowBounds, WindowOptions, point, size};
    let out = std::path::PathBuf::from(
        std::env::var_os("QUENCH_SETTINGS_CAPTURE")
            .expect("set output for synthetic Settings captures"),
    );
    std::fs::create_dir_all(&out).unwrap();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let mut scenes = Vec::new();
            for (file, width, height, mode, page) in [
                (
                    "models-expanded-dark",
                    840.,
                    740.,
                    UiThemeMode::PiDark,
                    DensityPage::Models,
                ),
                (
                    "models-narrow-light",
                    405.,
                    720.,
                    UiThemeMode::PureWhite,
                    DensityPage::Models,
                ),
                (
                    "mode-light",
                    680.,
                    400.,
                    UiThemeMode::PureWhite,
                    DensityPage::Mode,
                ),
                (
                    "mode-narrow-dark",
                    360.,
                    590.,
                    UiThemeMode::PiDark,
                    DensityPage::Mode,
                ),
                (
                    "prompt-dark",
                    600.,
                    420.,
                    UiThemeMode::PiDark,
                    DensityPage::Prompt,
                ),
                (
                    "conversation-light",
                    620.,
                    660.,
                    UiThemeMode::PureWhite,
                    DensityPage::Conversation,
                ),
                (
                    "editor-dark",
                    390.,
                    320.,
                    UiThemeMode::PiDark,
                    DensityPage::Editor,
                ),
                (
                    "skills-global-light",
                    660.,
                    560.,
                    UiThemeMode::PureWhite,
                    DensityPage::Skills,
                ),
                (
                    "mcp-narrow-dark",
                    390.,
                    580.,
                    UiThemeMode::PiDark,
                    DensityPage::Mcp,
                ),
            ] {
                crate::theme::apply_to_gpui(mode, cx);
                let handle = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds {
                                origin: point(px(-10000.), px(-10000.)),
                                size: size(px(width), px(height)),
                            })),
                            focus: false,
                            show: false,
                            ..Default::default()
                        },
                        |window, cx| {
                            let inputs = SettingsInputs::new(Locale::ZhCn, window, cx);
                            let view = cx.new(|_| DensityFixture {
                                inputs,
                                width,
                                height,
                                mode,
                                page,
                            });
                            cx.new(|cx| Root::new(view, window, cx))
                        },
                    )
                    .expect("open synthetic hidden window");
                cx.update_window(handle.into(), |_, w, _| {
                    w.resize(size(px(width), px(height)))
                })
                .unwrap();
                scenes.push((file, mode, handle));
            }
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                for (file, mode, handle) in scenes {
                    cx.update(|cx| crate::theme::apply_to_gpui(mode, cx));
                    let im = cx
                        .update_window(handle.into(), |_, w, cx| {
                            for _ in 0..3 {
                                w.draw(cx).clear(cx);
                            }
                            w.render_to_image().unwrap()
                        })
                        .unwrap();
                    assert!(im.pixels().any(|p| p != im.get_pixel(0, 0)), "blank {file}");
                    im.save(out.join(format!("{file}.png"))).unwrap();
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}

#[gpui_kit::test]
fn model_catalog_controls_keep_distinct_hit_targets_at_narrow_width(cx: &mut TestAppContext) {
    use gpui_kit::AppContext as _;
    struct ModelControls {
        field: Entity<InputState>,
    }
    impl Render for ModelControls {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let mut theme = ThemeTokens::for_mode(UiThemeMode::PureWhite);
            theme.column_width = 275.;
            div()
                .w(px(275.))
                .flex()
                .flex_col()
                .items_start()
                .gap(px(14.))
                .child(provider_pane_search(&self.field, &theme))
                .child(model_advanced_token_field(
                    "density-model-preset",
                    "Context window",
                    "fixture",
                    ModelAdvancedChange::ContextWindow,
                    &Rc::new(SettingsActions::default()),
                    &self.field,
                    &[("200k", 200_000), ("400k", 400_000)],
                    None,
                    Some(200_000),
                    Locale::ZhCn,
                    &theme,
                ))
        }
    }
    cx.update(gpui_kit::init);
    let (_, w) = cx.add_window_view(|window, cx| {
        let control = cx.new(|cx| ModelControls {
            field: cx.new(|cx| InputState::new(window, cx)),
        });
        Root::new(control, window, cx)
    });
    w.update(|window, cx| window.draw(cx).clear(cx));
    let search = w.debug_bounds("provider-pane-search-shell").unwrap();
    let first = w.debug_bounds("density-model-preset-choice-0").unwrap();
    let second = w.debug_bounds("density-model-preset-choice-1").unwrap();
    assert!(search.size.height >= px(38.));
    assert!(first.size.height >= px(32.) && first.size.width >= px(38.));
    assert!(second.left() >= first.right() + px(4.) || second.top() >= first.bottom() + px(4.));
}

#[gpui_kit::test]
fn populated_provider_catalog_edits_one_model_without_losing_the_other(cx: &mut TestAppContext) {
    use gpui_kit::AppContext as _;
    cx.update(gpui_kit::init);
    let state = Rc::new(RefCell::new(None));
    let save = state.clone();
    let (_, v) = cx.add_window_view(move |w, cx| {
        let inputs = SettingsInputs::new(Locale::ZhCn, w, cx);
        let view = cx.new(|_| DensityFixture {
            inputs,
            width: 840.,
            height: 740.,
            mode: UiThemeMode::PiDark,
            page: DensityPage::Models,
        });
        save.borrow_mut().replace(view.clone());
        Root::new(view, w, cx)
    });
    let view = state.borrow_mut().take().unwrap();
    v.simulate_resize(gpui_kit::size(px(840.), px(740.)));
    v.update(|w, cx| w.draw(cx).clear(cx));
    let available = v.debug_bounds("available-model-choice-1").unwrap();
    v.simulate_click(available.center(), Default::default());
    v.update(|w, cx| {
        w.draw(cx).clear(cx);
        assert_eq!(
            view.read(cx).inputs.provider_model_draft,
            ["fixture-model-00", "fixture-model-01"]
        );
    });
    let drawer = v.debug_bounds("model-advanced-0").unwrap();
    v.simulate_click(drawer.center(), Default::default());
    v.update(|_, cx| assert!(view.read(cx).inputs.provider_expanded_model.is_none()));
}

struct AllSettingsFixture {
    inputs: SettingsInputs,
    settings: AppSettings,
    width: f32,
    height: f32,
    tab: SettingsTab,
    mode: UiThemeMode,
    scale: f32,
    focus: SettingsFocus,
    last_run_requested: Option<String>,
}
impl AllSettingsFixture {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut settings = AppSettings::default();
        settings.custom_subagents.push(quench_core::CustomSubagent {
            id: "synthetic-role".into(),
            name: "项目审阅助手".into(),
            description: "检查测试结果与变更说明。".into(),
            system_prompt: "Synthetic fixture instructions".into(),
            model: Some("fixture-model".into()),
            fallback_model: None,
        });
        let mut mcp = quench_core::McpServerConfig::new(
            "测试文档工具",
            "fixture-never-execute",
            ["--sample"],
        );
        mcp.disabled = true;
        settings.mcp_servers.push(mcp);
        Self {
            inputs: SettingsInputs::new(Locale::ZhCn, window, cx),
            settings,
            width: 1024.,
            height: 760.,
            tab: SettingsTab::Subagents,
            mode: UiThemeMode::PiDark,
            scale: 1.,
            focus: Default::default(),
            last_run_requested: None,
        }
    }
}
impl Render for AllSettingsFixture {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut tokens = ThemeTokens::for_mode(self.mode);
        tokens.ui_font_scale = self.scale;
        let queries = [String::new(), String::new(), String::new()];
        let tests = HashMap::new();
        let oauth = HashMap::new();
        let projects = [ProjectRecord::new(
            "fixture-project",
            "设计工作室",
            "fixture/project",
        )];
        let skills = [SkillSummary {
            id: "skill:fixture".into(),
            toggle_key: "skill:fixture".into(),
            name: "示例周报".into(),
            description: "仅用于视觉测试的技能简介。".into(),
            managed: true,
            source: quench_core::SkillSource::User,
            path: "fixture/.quench/skills/sample/SKILL.md".into(),
            origin: crate::bridge::SkillOrigin::Quench,
            origin_root: "fixture/.quench/skills".into(),
            diagnostic: None,
        }];
        let scheduled = [serde_json::from_value(serde_json::json!({
            "id":"fixture-nightly", "name":"夜间测试与回归报告", "workspace":"fixture/workspace",
            "prompt":"运行测试并报告结果。", "interval_minutes":60,
        }))
        .unwrap()];
        let history = ["completed", "failed"].map(|status| quench_core::ScheduledRunRecord {
            id: format!("fixture-{status}"),
            task_id: "fixture-nightly".into(),
            task_name: "夜间测试".into(),
            started_at_ms: 0,
            duration_ms: 3200,
            status: status.into(),
            session_id: None,
            summary: if status == "failed" {
                "示例：测试未通过"
            } else {
                "示例：测试通过"
            }
            .into(),
        });
        let extended = ExtendedSettingsView {
            instructions: &[],
            memory_feedback: None,
            modes: &[],
            active_custom_mode_id: None,
            active_custom_mode_matches: false,
            can_select_custom_mode: true,
            new_mode_read_only: false,
            mode_editor_tab: ModeEditorTab::Mode,
            mode_feedback: None,
            mcp_editor_id: None,
            mcp_editor_http: false,
            mcp_editor_saving: false,
            mcp_test_status: &tests,
            scheduled_tasks: &scheduled,
            scheduled_runs: &history,
            webui_status: None,
            webui_error: None,
            latest_release: None,
            update_check_error: None,
            checking_updates: false,
            settings_search: "",
            provider_editor_open: false,
            projects: &projects,
            project_sessions: &[],
            expanded_project_card: None,
            project_query: "",
            catalog_queries: &queries,
            catalog_editor: None,
            projects_sort_by_name: false,
            project_add_pending: false,
            project_feedback: None,
            discovered_external_sessions: &[],
            external_scan_done: false,
            export_feedback: None,
            relocate_feedback: None,
            relocate_destination: None,
            update_download_feedback: None,
            staged_update_asset: None,
            update_install_failed: false,
            update_handoff_status: None,
            update_work_busy: false,
            update_queued: false,
            update_silent_supported: false,
            downloading_update: false,
            update_download_bytes: None,
            update_download_speed: None,
        };
        let this = cx.weak_entity();
        let picker = this.clone();
        let schedule = this.clone();
        let add = this.clone();
        div().size_full().bg(tokens.canvas).child(render(
            self.width,
            self.height,
            Locale::ZhCn,
            &self.settings,
            None,
            false,
            self.tab,
            self.mode,
            LanguageSetting::Fixed(Locale::ZhCn),
            FontScale::Default,
            true,
            &ConnectionTestState::Idle,
            false,
            None,
            0,
            &[],
            &oauth,
            false,
            None,
            &skills,
            None,
            None,
            None,
            extended,
            None,
            &self.inputs,
            SettingsActions {
                add_scheduled_task: Some(Rc::new(move |_, cx| {
                    let _ = add.update(cx, |f, cx| {
                        f.last_run_requested = Some("fixture-submit".into());
                        cx.notify();
                    });
                })),
                run_scheduled_task: Some(Rc::new(move |id, _, cx| {
                    let _ = schedule.update(cx, |f, cx| {
                        f.last_run_requested = Some(id);
                        cx.notify();
                    });
                })),
                select_tab: Some(Rc::new(move |tab, _, cx| {
                    let _ = this.update(cx, |f, cx| {
                        f.tab = tab;
                        cx.notify();
                    });
                })),
                set_theme: Some(Rc::new(move |mode, _, cx| {
                    let _ = picker.update(cx, |f, cx| {
                        f.mode = mode;
                        cx.notify();
                    });
                })),
                focus: self.focus.clone(),
                ..Default::default()
            },
            &tokens,
        ))
    }
}

#[gpui_kit::test]
fn full_settings_shared_search_and_page_heading_are_aligned_on_every_destination(
    cx: &mut TestAppContext,
) {
    use gpui_kit::AppContext as _;
    cx.update(gpui_kit::init);
    let retained = Rc::new(RefCell::new(None));
    let slot = retained.clone();
    let (_, v) = cx.add_window_view(move |w, cx| {
        let fixture = cx.new(|cx| AllSettingsFixture::new(w, cx));
        slot.borrow_mut().replace(fixture.clone());
        Root::new(fixture, w, cx)
    });
    let fixture = retained.borrow_mut().take().unwrap();
    for (width, mode, scale) in [
        (1024., UiThemeMode::PiDark, 1.),
        (680., UiThemeMode::PureWhite, 1.),
        (480., UiThemeMode::PiDark, 1.),
        (1000., UiThemeMode::PureWhite, 1.5),
    ] {
        v.simulate_resize(gpui_kit::size(px(width), px(760.)));
        for tab in SettingsTab::ALL {
            v.update(|w, cx| {
                fixture.update(cx, |f, cx| {
                    f.tab = tab;
                    f.width = width;
                    f.mode = mode;
                    f.scale = scale;
                    f.focus = Default::default();
                    cx.notify();
                });
                w.draw(cx).clear(cx);
            });
            let search = v.debug_bounds("settings-rail-search").unwrap();
            let icon = v.debug_bounds("settings-rail-search-icon").unwrap();
            let pane = v.debug_bounds("settings-body-viewport").unwrap();
            let heading = v.debug_bounds("settings-page-heading").unwrap();
            assert!(
                search.size.height >= px(if scale > 1. { 48. } else { 38. }) - px(1.),
                "{tab:?} {width}: {search:?}"
            );
            assert!(
                icon.left() - search.left() >= px(10.),
                "{tab:?}: icon against border: {icon:?} {search:?}"
            );
            assert!(
                (icon.center().y - search.center().y).abs() <= px(2.),
                "{tab:?}: search icon misaligned"
            );
            assert!(
                (if width < 600. {
                    v.debug_bounds("settings-compact-destinations").is_some()
                        && search.bottom() <= pane.top()
                        && pane.size.width >= px(width - 32.)
                } else {
                    search.right() < pane.left()
                        && v.debug_bounds("settings-compact-destinations").is_none()
                }) && heading.left() >= pane.left()
                    && heading.right() <= pane.right() + px(1.),
                "{tab:?}: rail/body overlap"
            );
            if tab == SettingsTab::Appearance {
                const CHOICES: [&str; 18] = [
                    "settings-theme-choice-0",
                    "settings-theme-choice-1",
                    "settings-theme-choice-2",
                    "settings-theme-choice-3",
                    "settings-theme-choice-4",
                    "settings-theme-choice-5",
                    "settings-theme-choice-6",
                    "settings-theme-choice-7",
                    "settings-theme-choice-8",
                    "settings-theme-choice-9",
                    "settings-theme-choice-10",
                    "settings-theme-choice-11",
                    "settings-theme-choice-12",
                    "settings-theme-choice-13",
                    "settings-theme-choice-14",
                    "settings-theme-choice-15",
                    "settings-theme-choice-16",
                    "settings-theme-choice-17",
                ];
                let first = v.debug_bounds(CHOICES[0]).unwrap();
                let last = v.debug_bounds(CHOICES[17]).unwrap();
                let tiles: Vec<_> = CHOICES
                    .into_iter()
                    .map(|id| v.debug_bounds(id).unwrap())
                    .collect();
                let cols = tiles.iter().take_while(|b| b.top() == first.top()).count();
                assert!(
                    cols > 0 && 18 % cols == 0 && last.right() == tiles[cols - 1].right(),
                    "unaligned palette at {width}/{scale} (cols={cols}): {first:?} {last:?}"
                );
                for row in tiles.chunks(cols) {
                    let row_top = row[0].top();
                    assert!(
                        row.iter().all(|b| b.top() == row_top),
                        "misaligned palette row at {width}/{scale}: {row:?}"
                    );
                }
            }
            if tab == SettingsTab::Network {
                for id in [
                    "net-vault-toggle",
                    "webui-allow-lan-toggle",
                    "webui-start-btn",
                    "settings-clear-archived",
                ] {
                    let control = v.debug_bounds(id).expect(id);
                    assert!(
                        control.right() <= pane.right() + px(1.)
                            && control.left() >= pane.left()
                            && control.size.height
                                >= px(if scale > 1.
                                    && id != "net-vault-toggle"
                                    && id != "webui-allow-lan-toggle"
                                {
                                    48.
                                } else {
                                    38.
                                }) - px(1.),
                        "{width} {scale} {id}: {control:?} outside or undersized in {pane:?}"
                    );
                }
            }
        }
    }
    // Click the leading icon, not just the text region: the actual editor owns keyboard focus.
    v.update(|w, cx| {
        fixture.update(cx, |f, cx| {
            f.tab = SettingsTab::Subagents;
            f.width = 1024.;
            f.scale = 1.;
            f.mode = UiThemeMode::PiDark;
            cx.notify();
        });
        w.draw(cx).clear(cx);
    });
    let icon = v.debug_bounds("catalog-search-icon").unwrap();
    let before = v.debug_bounds("catalog-search").unwrap();
    v.simulate_click(icon.center(), Default::default());
    v.simulate_keystrokes("f i x");
    v.update(|w, cx| {
        w.draw(cx).clear(cx);
        assert_eq!(
            fixture.read(cx).inputs.catalog_query[2]
                .read(cx)
                .value()
                .as_str(),
            "fix"
        );
    });
    assert_eq!(
        before,
        v.debug_bounds("catalog-search").unwrap(),
        "search focus or typing moves the hitbox"
    );
}

#[gpui_kit::test]
fn compact_settings_picker_and_palette_tiles_apply_real_actions(cx: &mut TestAppContext) {
    use gpui_kit::AppContext as _;
    cx.update(gpui_kit::init);
    let state = Rc::new(RefCell::new(None));
    let save = state.clone();
    let (_, v) = cx.add_window_view(move |w, cx| {
        let entity = cx.new(|cx| {
            let mut f = AllSettingsFixture::new(w, cx);
            f.width = 480.;
            f.tab = SettingsTab::Appearance;
            f
        });
        save.borrow_mut().replace(entity.clone());
        Root::new(entity, w, cx)
    });
    let entity = state.borrow_mut().take().unwrap();
    v.simulate_resize(gpui_kit::size(px(480.), px(760.)));
    v.update(|w, cx| w.draw(cx).clear(cx));
    let tile = v.debug_bounds("settings-theme-choice-3").unwrap();
    assert!(tile.size.width >= px(32.) && tile.size.height >= px(32.));
    v.simulate_click(tile.center(), Default::default());
    v.update(|w, cx| {
        w.draw(cx).clear(cx);
        assert_eq!(entity.read(cx).mode, UiThemeMode::CLASSIC_ALL[3]);
    });
    let picker = v.debug_bounds("settings-compact-destinations").unwrap();
    v.simulate_click(picker.center(), Default::default());
    v.simulate_keystrokes("down down enter");
    v.update(|w, cx| {
        w.draw(cx).clear(cx);
        assert_ne!(entity.read(cx).tab, SettingsTab::Appearance);
    });
}

#[gpui_kit::test]
fn populated_automation_stays_actionable_at_large_type(cx: &mut TestAppContext) {
    use gpui_kit::AppContext as _;
    cx.update(gpui_kit::init);
    let state = Rc::new(RefCell::new(None));
    let save = state.clone();
    let (_, v) = cx.add_window_view(move |w, cx| {
        let entity = cx.new(|cx| {
            let mut f = AllSettingsFixture::new(w, cx);
            f.width = 480.;
            f.scale = 1.5;
            f.tab = SettingsTab::Automation;
            f
        });
        save.borrow_mut().replace(entity.clone());
        Root::new(entity, w, cx)
    });
    let entity = state.borrow_mut().take().unwrap();
    v.simulate_resize(gpui_kit::size(px(480.), px(760.)));
    v.update(|w, cx| w.draw(cx).clear(cx));
    let target = v.debug_bounds("scheduled-run-now-0").unwrap();
    assert!(
        v.debug_bounds("settings-body-viewport")
            .unwrap()
            .contains(&target.center())
    );
    v.simulate_click(target.center(), Default::default());
    v.update(|_, cx| {
        assert_eq!(
            entity.read(cx).last_run_requested.as_deref(),
            Some("fixture-nightly")
        )
    });
    v.update(|w, cx| {
        let scroll = entity.read(cx).focus.scroll.clone();
        scroll.set_offset(gpui_kit::point(px(0.), -scroll.max_offset().y));
        w.draw(cx).clear(cx);
    });
    let submit = v.debug_bounds("scheduled-form-submit").unwrap();
    let last = v.debug_bounds("settings-caption-sched_permission").unwrap();
    assert!(
        submit.top() > last.bottom()
            && v.debug_bounds("settings-body-viewport")
                .unwrap()
                .contains(&submit.center())
    );
    v.simulate_click(submit.center(), Default::default());
    v.update(|_, cx| {
        assert_eq!(
            entity.read(cx).last_run_requested.as_deref(),
            Some("fixture-submit")
        )
    });
}

#[cfg(target_os = "windows")]
#[test]
#[ignore = "synthetic native GPU capture of all 17 actual Settings destinations, no user preferences"]
fn capture_all_settings_destinations() {
    use gpui_kit::{AppContext as _, Bounds, WindowBounds, WindowOptions, point, size};
    let out = std::path::PathBuf::from(
        std::env::var_os("QUENCH_SETTINGS_ALL_CAPTURE").expect("set output folder"),
    );
    std::fs::create_dir_all(&out).unwrap();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            let slot = Rc::new(RefCell::new(None));
            let retained = slot.clone();
            let handle = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds {
                            origin: point(px(-10000.), px(-10000.)),
                            size: size(px(1024.), px(760.)),
                        })),
                        focus: false,
                        show: false,
                        ..Default::default()
                    },
                    move |w, cx| {
                        let f = cx.new(|cx| AllSettingsFixture::new(w, cx));
                        retained.borrow_mut().replace(f.clone());
                        cx.new(|cx| Root::new(f, w, cx))
                    },
                )
                .expect("open hidden isolated settings fixture");
            let f = slot.borrow_mut().take().unwrap();
            cx.update_window(handle.into(), |_, w, _| w.resize(size(px(1024.), px(760.))))
                .unwrap();
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                for (width, mode, label) in [
                    (1024., UiThemeMode::PiDark, "dark"),
                    (680., UiThemeMode::PureWhite, "light-narrow"),
                    (480., UiThemeMode::PiDark, "dark-compact"),
                ] {
                    cx.update(|cx| crate::theme::apply_to_gpui(mode, cx));
                    cx.update_window(handle.into(), |_, w, _| w.resize(size(px(width), px(760.))))
                        .unwrap();
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(180))
                        .await;
                    for tab in SettingsTab::ALL {
                        let path = out.join(format!("{tab:?}-{label}.png"));
                        cx.update_window(handle.into(), |_, w, cx| {
                            f.update(cx, |f, cx| {
                                f.tab = tab;
                                f.width = width;
                                f.mode = mode;
                                f.focus = Default::default();
                                cx.notify();
                            });
                            w.refresh();
                            w.draw(cx).clear(cx);
                        })
                        .unwrap();
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(55))
                            .await;
                        let mut im = cx
                            .update_window(handle.into(), |_, w, cx| {
                                w.refresh();
                                for _ in 0..3 {
                                    w.draw(cx).clear(cx);
                                }
                                w.render_to_image().expect("GPU output")
                            })
                            .unwrap();
                        // Native hidden surfaces may take an extra compositor frame after a resize.
                        // Never accept a blank readback as successful visual evidence.
                        for _ in 0..2 {
                            if im.pixels().any(|p| p != im.get_pixel(0, 0)) {
                                break;
                            }
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(160))
                                .await;
                            im = cx
                                .update_window(handle.into(), |_, w, cx| {
                                    w.refresh();
                                    w.draw(cx).clear(cx);
                                    w.draw(cx).clear(cx);
                                    w.render_to_image().expect("GPU output")
                                })
                                .unwrap();
                        }
                        assert!(
                            im.pixels().any(|p| p != im.get_pixel(0, 0)),
                            "blank {tab:?}"
                        );
                        im.save(path).unwrap();
                    }
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}
