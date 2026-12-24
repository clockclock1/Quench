//! Exercise actual Settings / Skills controls with dummy records, not a real library.
use super::*;
use gpui_kit::{Render, TestAppContext, base::Root};
#[test]
fn skill_create_text_identifies_the_selected_scope() {
    assert_eq!(
        create_label(&SkillScope::Global, Locale::ZhCn),
        "新建全局技能"
    );
    assert_eq!(
        create_label(&SkillScope::Workspace, Locale::ZhCn),
        "新建项目技能"
    );
    assert_eq!(
        create_label(&SkillScope::Agent("main".into()), Locale::ZhCn),
        "新建 Agent 专属技能"
    );
}

struct Fixture {
    inputs: SettingsInputs,
    scope: SkillScope,
    managed: bool,
    log: Rc<RefCell<Vec<String>>>,
}
impl Render for Fixture {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let log = self.log.clone();
        let record = |ev: &'static str| -> ProfileHandler {
            let log = log.clone();
            Rc::new(move |id, _, _| log.borrow_mut().push(format!("{ev}:{id}")))
        };
        let weak = cx.weak_entity();
        let actions = Rc::new(SettingsActions {
            skill_scope: self.scope.clone(),
            set_skill_scope: Some(Rc::new(move |scope, _, cx| {
                let _ = weak.update(cx, |f, cx| {
                    f.scope = scope;
                    cx.notify();
                });
            })),
            edit_skill: Some(record("open")),
            delete_skill: Some(record("delete")),
            toggle_skill: Some(record("toggle")),
            ..Default::default()
        });
        let token = ThemeTokens::for_mode(crate::state::UiThemeMode::PiDark);
        div().w(px(580.)).child(render_skills_tab(
            Locale::En,
            &Default::default(),
            &[SkillSummary {
                id: "skill:fixture".into(),
                toggle_key: "skill:fixture".into(),
                origin: if self.managed {
                    crate::bridge::SkillOrigin::Quench
                } else {
                    crate::bridge::SkillOrigin::PublicAgent
                },
                origin_root: if self.managed {
                    "fixture/.quench/skills".into()
                } else {
                    "fixture/.agents/skills".into()
                },
                diagnostic: None,
                name: "Writing guide".into(),
                description: "Sample".into(),
                path: "fixture/SKILL.md".into(),
                source: quench_core::SkillSource::Workspace,
                managed: self.managed,
            }],
            None,
            "",
            false,
            &self.inputs,
            &actions,
            &token,
        ))
    }
}
#[gpui_kit::test]
fn skill_library_scope_and_row_actions_are_real_and_external_packages_are_read_only(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let log = Rc::new(RefCell::new(Vec::new()));
    let events = log.clone();
    let retained = Rc::new(RefCell::new(None));
    let output = retained.clone();
    let (_, cx) = cx.add_window_view(move |w, cx| {
        let form = cx.new(|cx| Fixture {
            inputs: SettingsInputs::new(Locale::En, w, cx),
            scope: SkillScope::Global,
            managed: true,
            log: events,
        });
        output.borrow_mut().replace(form.clone());
        Root::new(form, w, cx)
    });
    let view = retained.borrow_mut().take().unwrap();
    cx.update(|w, cx| w.draw(cx).clear(cx));
    for id in ["skill-open-0", "skill-toggle-0", "skill-more-0"] {
        let btn = cx.debug_bounds(id).unwrap();
        assert!(btn.size.height >= px(32.));
        cx.simulate_click(btn.center(), Default::default());
    }
    cx.update(|w, cx| w.draw(cx).clear(cx));
    let delete = cx.debug_bounds("skill-del-0").expect("managed menu delete");
    cx.simulate_click(delete.center(), Default::default());
    assert_eq!(
        &*log.borrow(),
        &[
            "open:skill:fixture",
            "toggle:skill:fixture",
            "delete:skill:fixture"
        ]
    );
    let project = cx.debug_bounds("skills-scope-1").unwrap();
    cx.simulate_click(project.center(), Default::default());
    cx.update(|w, cx| {
        assert_eq!(view.read(cx).scope, SkillScope::Workspace);
        view.update(cx, |f, cx| {
            f.managed = false;
            cx.notify()
        });
        w.draw(cx).clear(cx)
    });
    assert!(cx.debug_bounds("skills-agent-picker").is_some());
    assert!(cx.debug_bounds("skill-open-0").is_some());
    let more = cx.debug_bounds("skill-more-0").expect("external overflow");
    cx.simulate_click(more.center(), Default::default());
    cx.update(|w, cx| w.draw(cx).clear(cx));
    assert!(cx.debug_bounds("skill-path-copy-0").is_some());
    assert!(cx.debug_bounds("skill-del-0").is_none());
}

fn synthetic_skills() -> Vec<SkillSummary> {
    (0..89)
        .map(|idx| {
            let name = match idx {
                0 => "Project release review with a deliberately long descriptive skill title".into(),
                1 => "External documentation helper".into(),
                88 => "Needle terminal entry".into(),
                _ => format!("Example workflow {idx:02}"),
            };
            let description = match idx % 5 {
                0 => "Review the proposed change, identify risks, and summarize the evidence. This sentence is intentionally long enough to wrap in a narrow layout.".into(),
                1 => "A compact summary of the external package.".into(),
                2 => String::new(),
                _ => format!("Synthetic fixture description {idx:02} for a managed local library."),
            };
            let managed = idx != 1 && (idx == 88 || idx % 5 != 4);
            let (origin, root) = if managed {
                (crate::bridge::SkillOrigin::Quench, "fixture/.quench/skills")
            } else {
                match idx % 3 {
                    0 => (crate::bridge::SkillOrigin::Codex, "fixture/.codex/skills"),
                    1 => (crate::bridge::SkillOrigin::PublicAgent, "fixture/.agents/skills"),
                    _ => (crate::bridge::SkillOrigin::Claude, "fixture/.claude/skills"),
                }
            };
            let id = if matches!(idx, 4 | 5) { "skill:same-display-id".to_owned() } else { format!("skill:synthetic-{idx:02}") };
            SkillSummary {
                toggle_key: format!("{id}|package:fixture-{idx:02}"),
                id,
                name,
                diagnostic: description.is_empty().then(|| "Synthetic missing description".into()),
                description,
                managed,
                source: quench_core::SkillSource::User,
                origin,
                origin_root: root.into(),
                path: format!("{root}/package-{idx:02}/SKILL.md").into(),
            }
        })
        .collect()
}

struct LongSkillFixture {
    inputs: SettingsInputs,
    settings: AppSettings,
    scope: SkillScope,
    workspace: std::path::PathBuf,
    rows: Vec<SkillSummary>,
    width: f32,
    height: f32,
    theme: crate::state::UiThemeMode,
    locale: Locale,
    scroll: gpui_kit::ScrollHandle,
    editor_open: bool,
    editing: bool,
    edit_id: Option<String>,
    source_filter: Option<SkillCatalogGroup>,
    filter: SkillCatalogFilter,
    collapsed: [bool; 2],
    read_only: bool,
    log: Rc<RefCell<Vec<String>>>,
    _query_subscription: gpui_kit::Subscription,
}
impl LongSkillFixture {
    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        width: f32,
        height: f32,
        theme: crate::state::UiThemeMode,
        locale: Locale,
        log: Rc<RefCell<Vec<String>>>,
    ) -> Self {
        let inputs = SettingsInputs::new(locale, window, cx);
        let query_subscription = cx.subscribe(
            &inputs.catalog_query[0],
            |_, _, _: &gpui_kit::component::input::InputEvent, cx| cx.notify(),
        );
        let mut settings = AppSettings::default();
        let scope = SkillScope::Global;
        let workspace = std::path::PathBuf::from("fixture-never-open/synthetic");
        scope.toggle_in(
            &workspace,
            &mut settings.disabled_skills,
            "skill:synthetic-01|package:fixture-01",
        );
        Self {
            inputs,
            settings,
            scope,
            workspace,
            rows: synthetic_skills(),
            width,
            height,
            theme,
            locale,
            scroll: gpui_kit::ScrollHandle::new(),
            editor_open: false,
            editing: false,
            edit_id: None,
            source_filter: None,
            filter: SkillCatalogFilter::All,
            collapsed: [false; 2],
            read_only: false,
            log,
            _query_subscription: query_subscription,
        }
    }
}
impl Render for LongSkillFixture {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut tokens = ThemeTokens::for_mode(self.theme);
        tokens.column_width = self.width - 24.;
        let weak = cx.weak_entity();
        let set_scope = weak.clone();
        let set_filter = weak.clone();
        let set_source = weak.clone();
        let set_collapsed = weak.clone();
        let set_group = weak.clone();
        let toggle = weak.clone();
        let open = weak.clone();
        let edit = weak.clone();
        let delete = self.log.clone();
        let refresh = self.log.clone();
        let save = self.log.clone();
        let actions = Rc::new(SettingsActions {
            skill_scope: self.scope.clone(),
            skill_workspace: self.workspace.clone(),
            skill_editing: self.editing,
            skill_edit_id: self.edit_id.clone(),
            skill_editor_ready: true,
            skill_filter: self.filter,
            skill_source_filter: self.source_filter,
            set_skill_source_filter: Some(Rc::new(move |source, _, cx| {
                let _ = set_source.update(cx, |f, cx| {
                    f.source_filter = source;
                    f.scroll.set_offset(Default::default());
                    cx.notify();
                });
            })),
            skill_group_collapsed: self.collapsed,
            set_skill_group_collapsed: Some(Rc::new(move |group, collapsed, _, cx| {
                let _ = set_collapsed.update(cx, |f, cx| {
                    f.collapsed[group.index()] = collapsed;
                    cx.notify();
                });
            })),
            set_skill_group_enabled: Some(Rc::new(move |group, enabled, _, cx| {
                let _ = set_group.update(cx, |f, cx| {
                    for row in f
                        .rows
                        .iter()
                        .filter(|row| SkillCatalogGroup::of(row) == group)
                    {
                        if f.scope.enabled_in(
                            &f.workspace,
                            &f.settings.disabled_skills,
                            &row.toggle_key,
                        ) != enabled
                        {
                            f.scope.toggle_in(
                                &f.workspace,
                                &mut f.settings.disabled_skills,
                                &row.toggle_key,
                            );
                        }
                    }
                    f.log
                        .borrow_mut()
                        .push(format!("group:{}:{enabled}", group.index()));
                    cx.notify();
                });
            })),
            set_skill_filter: Some(Rc::new(move |filter, _, cx| {
                let _ = set_filter.update(cx, |f, cx| {
                    f.filter = filter;
                    f.scroll.set_offset(Default::default());
                    cx.notify();
                });
            })),
            skill_read_only: self.read_only,
            set_skill_scope: Some(Rc::new(move |scope, _, cx| {
                let _ = set_scope.update(cx, |f, cx| {
                    f.scope = scope;
                    f.filter = SkillCatalogFilter::All;
                    f.source_filter = None;
                    f.edit_id = None;
                    f.editor_open = false;
                    f.editing = false;
                    f.read_only = false;
                    f.scroll.set_offset(Default::default());
                    cx.notify();
                });
            })),
            toggle_catalog_editor: Some(Rc::new(move |_, cx| {
                let _ = edit.update(cx, |f, cx| {
                    f.editor_open = !f.editor_open;
                    f.edit_id = None;
                    f.editing = false;
                    f.read_only = false;
                    f.scroll.set_offset(Default::default());
                    f.log.borrow_mut().push("new".into());
                    cx.notify();
                });
            })),
            edit_skill: Some(Rc::new(move |id, _, cx| {
                let _ = open.update(cx, |f, cx| {
                    f.read_only = f
                        .rows
                        .iter()
                        .find(|row| row.toggle_key == id || (row.managed && row.id == id))
                        .is_some_and(|row| !row.managed);
                    f.editing = true;
                    f.edit_id = Some(id.clone());
                    f.editor_open = true;
                    f.scroll.set_offset(Default::default());
                    f.log.borrow_mut().push(format!("open:{id}"));
                    cx.notify();
                });
            })),
            toggle_skill: Some(Rc::new(move |id, _, cx| {
                let _ = toggle.update(cx, |f, cx| {
                    f.scope
                        .toggle_in(&f.workspace, &mut f.settings.disabled_skills, &id);
                    f.log.borrow_mut().push(format!("toggle:{id}"));
                    cx.notify();
                });
            })),
            delete_skill: Some(Rc::new(move |id, _, _| {
                delete.borrow_mut().push(format!("delete:{id}"))
            })),
            save_skill: Some(Rc::new(move |_, _| save.borrow_mut().push("save".into()))),
            refresh_skills: Some(Rc::new(move |_, _| {
                refresh.borrow_mut().push("refresh".into())
            })),
            ..Default::default()
        });
        let query = self.inputs.catalog_query[0].read(cx).value().to_string();
        div()
            .id("synthetic-skill-viewport")
            .debug_selector(|| "synthetic-skill-viewport".into())
            .w(px(self.width))
            .h(px(self.height))
            .bg(tokens.canvas)
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p(px(12.))
            .child(div().w_full().flex_none().child(render_skills_tab(
                self.locale,
                &self.settings,
                &self.rows,
                None,
                &query,
                self.editor_open,
                &self.inputs,
                &actions,
                &tokens,
            )))
    }
}

#[gpui_kit::test]
fn skill_library_89_rows_are_compact_and_scrolling_reaches_the_last_action(
    cx: &mut TestAppContext,
) {
    use crate::state::UiThemeMode;
    cx.update(gpui_kit::init);
    for (width, theme) in [
        (940., UiThemeMode::PiDark),
        (580., UiThemeMode::PureWhite),
        (420., UiThemeMode::PiDark),
        (320., UiThemeMode::PureWhite),
    ] {
        let retain = Rc::new(RefCell::new(None));
        let out = retain.clone();
        let log = Rc::new(RefCell::new(Vec::new()));
        let events = log.clone();
        let (_, v) = cx.add_window_view(move |w, cx| {
            let view =
                cx.new(|cx| LongSkillFixture::new(w, cx, width, 660., theme, Locale::En, events));
            out.borrow_mut().replace(view.clone());
            Root::new(view, w, cx)
        });
        let view = retain.borrow_mut().take().unwrap();
        v.simulate_resize(gpui_kit::size(px(width), px(660.)));
        v.update(|w, cx| w.draw(cx).clear(cx));
        let stats = v.debug_bounds("skills-stats").expect("catalog statistics");
        for id in [
            "skills-stat-total",
            "skills-stat-enabled",
            "skills-stat-disabled",
            "skills-stat-diagnostic",
        ] {
            let b = v.debug_bounds(id).expect(id);
            assert!(
                b.left() >= stats.left()
                    && b.right() <= stats.right() + px(1.)
                    && b.top() >= stats.top()
                    && b.bottom() <= stats.bottom() + px(1.),
                "{width}: statistic outside bar"
            );
        }
        let row = v
            .debug_bounds("local-skill-0")
            .expect("first synthetic skill");
        let viewport = v.debug_bounds("synthetic-skill-viewport").unwrap();
        let title = v.debug_bounds("skill-title-0").expect("title");
        let summary = v.debug_bounds("skill-summary-0").expect("summary");
        assert!(
            row.left() >= viewport.left() && row.right() <= viewport.right(),
            "{width}: row outside viewport"
        );
        assert!(
            f32::from(row.size.height) >= 40.
                && f32::from(row.size.height) <= if width >= 580. { 116. } else { 180. },
            "{width}: row is not compact: {:?}",
            row.size.height
        );
        for part in [title, summary] {
            assert!(
                part.left() >= row.left()
                    && part.right() <= row.right()
                    && part.top() >= row.top()
                    && part.bottom() <= row.bottom(),
                "{width}: text outside row"
            );
        }
        assert!(
            summary.top() >= title.bottom() - px(1.),
            "{width}: text overlap"
        );
        let acts = ["skill-open-0", "skill-toggle-0", "skill-more-0"];
        let bounds: Vec<_> = acts.iter().map(|id| v.debug_bounds(id).unwrap()).collect();
        for (i, b) in bounds.iter().enumerate() {
            assert!(
                f32::from(b.size.height) >= 28.,
                "{width}: undersized target {i}"
            );
            assert!(
                b.left() >= row.left()
                    && b.right() <= row.right()
                    && b.top() >= row.top()
                    && b.bottom() <= row.bottom(),
                "{width}: target outside row"
            );
            for other in &bounds[..i] {
                assert!(
                    b.right() <= other.left()
                        || b.left() >= other.right()
                        || b.bottom() <= other.top()
                        || b.top() >= other.bottom(),
                    "{width}: overlapping targets"
                );
            }
        }
        let max = view.update(v, |f, _| f.scroll.max_offset().y);
        assert!(
            max > px(2000.),
            "{width}: not a real long scrollable catalog"
        );
        view.update(v, |f, cx| {
            f.scroll.set_offset(gpui_kit::point(px(0.), -max));
            cx.notify();
        });
        v.update(|w, cx| w.draw(cx).clear(cx));
        // Grouping changes the order; find the final fully visible row at the actual end.
        let viewport = v.debug_bounds("synthetic-skill-viewport").unwrap();
        let (last_idx, last) = (0..89)
            .filter_map(|idx| {
                let row =
                    v.debug_bounds(Box::leak(format!("local-skill-{idx}").into_boxed_str()))?;
                (row.top() >= viewport.top() && row.bottom() <= viewport.bottom() + px(2.))
                    .then_some((idx, row))
            })
            .max_by(|a, b| a.1.bottom().partial_cmp(&b.1.bottom()).unwrap())
            .expect("fully visible row at scroll end");
        let last_open = v
            .debug_bounds(Box::leak(format!("skill-open-{last_idx}").into_boxed_str()))
            .expect("last skill action");

        assert!(
            last.top() >= viewport.top() && last.bottom() <= viewport.bottom() + px(2.),
            "{width}: last row not reachable"
        );
        assert!(
            last_open.bottom() <= viewport.bottom(),
            "{width}: last action clipped"
        );
        let expected = view.update(v, |f, _| {
            let row = &f.rows[last_idx];
            format!("open:{}", &row.toggle_key)
        });
        v.simulate_click(last_open.center(), Default::default());
        assert!(
            log.borrow().iter().any(|s| s == &expected),
            "{width}: last action failed"
        );
        println!(
            "skills width={width} row-height={} scroll-max={}",
            f32::from(row.size.height),
            f32::from(max)
        );
    }
}

#[gpui_kit::test]
fn synthetic_skill_search_scope_and_editor_actions_are_interactive(cx: &mut TestAppContext) {
    use crate::state::UiThemeMode;
    cx.update(gpui_kit::init);
    let log = Rc::new(RefCell::new(Vec::new()));
    let out = log.clone();
    let retained = Rc::new(RefCell::new(None));
    let hold = retained.clone();
    let (_, v) = cx.add_window_view(move |w, cx| {
        let f = cx.new(|cx| {
            LongSkillFixture::new(w, cx, 580., 760., UiThemeMode::PiDark, Locale::En, out)
        });
        hold.borrow_mut().replace(f.clone());
        Root::new(f, w, cx)
    });
    v.simulate_resize(gpui_kit::size(px(580.), px(760.)));
    let f = retained.borrow_mut().take().unwrap();
    v.update(|w, cx| w.draw(cx).clear(cx));
    // The group-specific creation entry opens only the managed editor.
    let add = v
        .debug_bounds("skills-group-add-quench")
        .expect("Quench group creation");
    v.simulate_click(add.center(), Default::default());
    v.update(|w, cx| w.draw(cx).clear(cx));
    f.update(v, |f, _| {
        assert!(f.editor_open && !f.read_only && !f.editing)
    });
    let back = v.debug_bounds("skills-toggle-editor").unwrap();
    v.simulate_click(back.center(), Default::default());
    v.update(|w, cx| w.draw(cx).clear(cx));

    // Group-level action affects the complete selected group, not the visible subset.
    let bulk = v
        .debug_bounds("skills-group-toggle-quench")
        .expect("Quench group toggle");
    v.simulate_click(
        gpui_kit::point(bulk.right() - px(20.), bulk.center().y),
        Default::default(),
    );
    v.update(|w, cx| w.draw(cx).clear(cx));
    f.update(v, |fixture, _| {
        assert!(
            fixture
                .rows
                .iter()
                .filter(|r| r.managed)
                .all(|row| !fixture.scope.enabled_in(
                    &fixture.workspace,
                    &fixture.settings.disabled_skills,
                    &row.toggle_key
                ))
        );
        assert!(
            fixture
                .rows
                .iter()
                .filter(|r| !r.managed && r.id != "skill:synthetic-01")
                .all(|row| fixture.scope.enabled_in(
                    &fixture.workspace,
                    &fixture.settings.disabled_skills,
                    &row.toggle_key
                ))
        );
    });
    let bulk = v.debug_bounds("skills-group-toggle-quench").unwrap();
    v.simulate_click(
        gpui_kit::point(bulk.right() - px(20.), bulk.center().y),
        Default::default(),
    );
    v.update(|w, cx| w.draw(cx).clear(cx));
    f.update(v, |fixture, _| {
        assert!(
            fixture
                .rows
                .iter()
                .filter(|r| r.managed)
                .all(|row| fixture.scope.enabled_in(
                    &fixture.workspace,
                    &fixture.settings.disabled_skills,
                    &row.toggle_key
                ))
        );
        let external = &fixture.rows[1];
        assert!(!fixture.scope.enabled_in(
            &fixture.workspace,
            &fixture.settings.disabled_skills,
            &external.toggle_key
        ));
    });
    let collapse = v
        .debug_bounds("skills-group-fold-quench")
        .expect("Quench group header");
    v.simulate_click(collapse.center(), Default::default());
    v.update(|w, cx| w.draw(cx).clear(cx));
    f.update(v, |fixture, _| assert!(fixture.collapsed[0]));
    assert!(v.debug_bounds("local-skill-0").is_none());
    assert!(v.debug_bounds("local-skill-1").is_some());
    let expand = v.debug_bounds("skills-group-fold-quench").unwrap();
    v.simulate_click(expand.center(), Default::default());
    v.update(|w, cx| w.draw(cx).clear(cx));
    f.update(v, |fixture, _| assert!(!fixture.collapsed[0]));

    // Source filtering keeps public packages distinct from Quench-managed packages.
    for (item, expected, row, absent) in [
        (
            "skills-source-filter-public",
            Some(SkillCatalogGroup::SharedAgent),
            "local-skill-1",
            Some("local-skill-0"),
        ),
        (
            "skills-source-filter-quench",
            Some(SkillCatalogGroup::Quench),
            "local-skill-0",
            Some("local-skill-1"),
        ),
        ("skills-source-filter-all", None, "local-skill-0", None),
    ] {
        let trigger = v.debug_bounds("skills-source-filter").unwrap();
        v.simulate_click(trigger.center(), Default::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
        let option = v.debug_bounds(item).expect(item);
        v.simulate_click(option.center(), Default::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
        f.update(v, |f, _| assert_eq!(f.source_filter, expected));
        assert!(v.debug_bounds(row).is_some());
        if let Some(absent) = absent {
            assert!(v.debug_bounds(absent).is_none());
        }
    }

    // The real status menu, scoped disable action and external overflow.
    for (filter, id, wanted) in [
        (
            SkillCatalogFilter::Disabled,
            "skills-filter-disabled",
            Some(1usize),
        ),
        (SkillCatalogFilter::All, "skills-filter-all", Some(0usize)),
    ] {
        let button = v
            .debug_bounds("skills-filter")
            .expect("status filter trigger");
        v.simulate_click(button.center(), Default::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
        let item = v.debug_bounds(id).expect(id);
        v.simulate_click(item.center(), Default::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
        f.update(v, |f, _| assert_eq!(f.filter, filter));
        if let Some(index) = wanted {
            assert!(
                v.debug_bounds(Box::leak(format!("local-skill-{index}").into_boxed_str()))
                    .is_some()
            );
        }
        if filter == SkillCatalogFilter::Disabled {
            assert!(v.debug_bounds("local-skill-0").is_none());
            let more = v.debug_bounds("skill-more-1").unwrap();
            v.simulate_click(more.center(), Default::default());
            v.update(|w, cx| w.draw(cx).clear(cx));
            assert!(v.debug_bounds("skill-path-copy-1").is_some());
            assert!(v.debug_bounds("skill-del-1").is_none());
            v.simulate_keystrokes("escape");
            v.update(|w, cx| w.draw(cx).clear(cx));
            let toggle = v.debug_bounds("skill-toggle-1").unwrap();
            v.simulate_click(toggle.center(), Default::default());
            v.update(|w, cx| w.draw(cx).clear(cx));
            assert!(
                v.debug_bounds("local-skill-1").is_none(),
                "enabled skill remains in disabled filter"
            );
            assert!(
                log.borrow()
                    .contains(&"toggle:skill:synthetic-01|package:fixture-01".to_owned())
            );
        }
    }
    let create = v.debug_bounds("skills-toggle-editor").unwrap();
    v.simulate_click(create.center(), Default::default());
    v.update(|w, cx| w.draw(cx).clear(cx));
    f.update(v, |f, _| {
        assert!(f.editor_open && !f.editing && !f.read_only)
    });
    assert!(v.debug_bounds("skill-save-btn").is_some());
    let back = v.debug_bounds("skills-toggle-editor").unwrap();
    v.simulate_click(back.center(), Default::default());
    v.update(|w, cx| w.draw(cx).clear(cx));
    let project = v.debug_bounds("skills-scope-1").unwrap();
    v.simulate_click(project.center(), Default::default());
    v.update(|w, cx| w.draw(cx).clear(cx));
    f.update(v, |f, _| assert_eq!(f.scope, SkillScope::Workspace));
    let picker = v
        .debug_bounds("skills-agent-picker")
        .expect("project Agent library selector");
    v.simulate_click(picker.center(), Default::default());
    v.update(|w, cx| w.draw(cx).clear(cx));
    let main = v
        .debug_bounds("skills-agent-option-main")
        .expect("main Agent library option");
    v.simulate_click(main.center(), Default::default());
    v.update(|w, cx| w.draw(cx).clear(cx));
    f.update(v, |f, _| {
        assert_eq!(f.scope, SkillScope::Agent("main".into()))
    });
    let global = v.debug_bounds("skills-scope-0").unwrap();
    v.simulate_click(global.center(), Default::default());
    v.update(|w, cx| w.draw(cx).clear(cx));

    let search = v
        .debug_bounds("skills-search")
        .expect("real search control");
    v.simulate_click(search.center(), Default::default());
    v.simulate_keystrokes("n e e d l e");
    v.update(|w, cx| w.draw(cx).clear(cx));
    f.update(v, |f, cx| {
        assert_eq!(
            f.inputs.catalog_query[0].read(cx).value().as_str(),
            "needle"
        )
    });
    assert!(
        v.debug_bounds("local-skill-0").is_none(),
        "search kept an unrelated row"
    );
    assert!(
        v.debug_bounds("local-skill-88").is_some(),
        "search lost the matching row"
    );
    let open = v.debug_bounds("skill-open-88").unwrap();
    v.simulate_click(open.center(), Default::default());
    v.update(|w, cx| w.draw(cx).clear(cx));
    f.update(v, |f, _| assert!(f.editing && !f.read_only));
    assert!(
        v.debug_bounds("skill-save-btn").is_some(),
        "managed editor lacks save"
    );
    assert!(
        log.borrow()
            .iter()
            .any(|s| s == "open:skill:synthetic-88|package:fixture-88")
    );
}

#[cfg(windows)]
#[test]
#[ignore = "renders only synthetic skill catalog scenes to an explicitly requested output directory"]
fn capture_synthetic_skill_catalog_gallery() {
    use crate::state::UiThemeMode;
    use gpui_kit::{AppContext as _, Bounds, WindowBounds, WindowOptions, point, size};
    let out = std::path::PathBuf::from(
        std::env::var_os("QUENCH_SKILL_CAPTURE").expect("set synthetic capture output"),
    );
    std::fs::create_dir_all(&out).unwrap();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let mut scenes = Vec::new();
            for (name, width, height, theme, locale) in [
                (
                    "skills-wide-dark",
                    940.,
                    680.,
                    UiThemeMode::PiDark,
                    Locale::ZhCn,
                ),
                (
                    "skills-medium-light",
                    580.,
                    680.,
                    UiThemeMode::PureWhite,
                    Locale::En,
                ),
                (
                    "skills-narrow-dark",
                    420.,
                    680.,
                    UiThemeMode::PiDark,
                    Locale::ZhCn,
                ),
                (
                    "skills-compact-light",
                    320.,
                    680.,
                    UiThemeMode::PureWhite,
                    Locale::En,
                ),
            ] {
                crate::theme::apply_to_gpui(theme, cx);
                let collected = Rc::new(RefCell::new(None));
                let out_view = collected.clone();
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
                            let view = cx.new(|cx| {
                                LongSkillFixture::new(
                                    window,
                                    cx,
                                    width,
                                    height,
                                    theme,
                                    locale,
                                    Rc::new(RefCell::new(Vec::new())),
                                )
                            });
                            out_view.replace(Some(view.clone()));
                            cx.new(|cx| Root::new(view, window, cx))
                        },
                    )
                    .expect("open hidden synthetic skill fixture");
                cx.update_window(handle.into(), |_, w, _| {
                    w.resize(size(px(width), px(height)))
                })
                .unwrap();
                scenes.push((name, theme, handle, collected.take().unwrap()));
            }
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                for (name, theme, handle, fixture) in scenes {
                    cx.update(|cx| crate::theme::apply_to_gpui(theme, cx));
                    let im = cx
                        .update_window(handle.into(), |_, w, cx| {
                            for _ in 0..3 {
                                w.draw(cx).clear(cx);
                            }
                            w.render_to_image().unwrap()
                        })
                        .unwrap();
                    assert!(
                        im.pixels().any(|p| p != im.get_pixel(0, 0)),
                        "blank screenshot {name}"
                    );
                    im.save(out.join(format!("{name}.png"))).unwrap();
                    if name == "skills-wide-dark" {
                        let im = cx
                            .update_window(handle.into(), |_, w, cx| {
                                fixture.update(cx, |f, cx| {
                                    f.scroll.set_offset(point(px(0.), -f.scroll.max_offset().y));
                                    cx.notify();
                                });
                                for _ in 0..3 {
                                    w.draw(cx).clear(cx);
                                }
                                w.render_to_image().unwrap()
                            })
                            .unwrap();
                        im.save(out.join("skills-last-dark.png")).unwrap();
                        let im = cx
                            .update_window(handle.into(), |_, w, cx| {
                                fixture.update(cx, |f, cx| {
                                    f.collapsed[0] = true;
                                    f.scroll.set_offset(Default::default());
                                    cx.notify();
                                });
                                for _ in 0..3 {
                                    w.draw(cx).clear(cx);
                                }
                                w.render_to_image().unwrap()
                            })
                            .unwrap();
                        im.save(out.join("skills-public-dark.png")).unwrap();
                    }
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}
