// Isolated fixtures: no persisted preferences, provider connection or user desktop pixels.
#[derive(Clone, Copy)]
enum DensityPage {
    Mode,
    Prompt,
    Conversation,
    Editor,
    Skills,
    Mcp,
}
struct DensityFixture {
    inputs: SettingsInputs,
    width: f32,
    height: f32,
    mode: UiThemeMode,
    page: DensityPage,
}
impl Render for DensityFixture {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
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
