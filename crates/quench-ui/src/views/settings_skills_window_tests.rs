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
    for id in ["skill-open-0", "skill-toggle-0", "skill-del-0"] {
        let btn = cx.debug_bounds(id).unwrap();
        assert!(btn.size.height >= px(36.));
        cx.simulate_click(btn.center(), Default::default());
    }
    assert_eq!(
        &*log.borrow(),
        &[
            "open:skill:fixture",
            "toggle:skill:fixture",
            "delete:skill:fixture"
        ]
    );
    let agent = cx.debug_bounds("skills-scope-2").unwrap();
    cx.simulate_click(agent.center(), Default::default());
    cx.update(|w, cx| {
        assert_eq!(view.read(cx).scope, SkillScope::Agent("main".into()));
        view.update(cx, |f, cx| {
            f.managed = false;
            cx.notify()
        });
        w.draw(cx).clear(cx)
    });
    assert!(cx.debug_bounds("skills-agent-picker").is_some());
    assert!(cx.debug_bounds("skill-open-0").is_some());
    assert!(cx.debug_bounds("skill-del-0").is_none());
}
