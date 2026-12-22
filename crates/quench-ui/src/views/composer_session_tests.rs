use super::*;
use crate::bridge::{BridgeCommand, BridgeEvent};
use crate::state::{UiThemeMode, WorkbenchState};
use gpui_kit::{AppContext as _, Render, TestAppContext};
use quench_core::session::{FileSessionStore, SessionExecution, SessionStore};
use quench_core::{SessionId, SessionMeta};
use std::path::{Path, PathBuf};

/// Run the actual composer, with its click handlers bound to a disposable on-disk session
/// store rather than a provider or the user's desktop data.
struct Fixture {
    wb: WorkbenchState,
    root: PathBuf,
    textarea: Entity<TextareaState>,
    search: Entity<InputState>,
    slider: Entity<SliderState>,
}
impl Fixture {
    fn restore(root: &Path, id: &SessionId) -> WorkbenchState {
        let disk = FileSessionStore::open(root).unwrap();
        let mut wb = WorkbenchState::new(root, "fixture-model");
        let settings:AppSettings=serde_json::from_value(serde_json::json!({
            "active_profile_id":"p",
            "profiles":[{"id":"p","name":"Test","model":"fixture-model","available_models":["other"],"api_base":"http://localhost/v1","api_key":""}],
            "provider_model_metadata":{"p":{"other":{"supports_reasoning":true,"reasoning_levels":["low","high"]}}}
        })).unwrap();
        wb.apply_bridge_event(BridgeEvent::SettingsLoaded {
            settings,
            needs_onboarding: false,
        });
        wb.apply_bridge_event(BridgeEvent::SessionsLoaded {
            sessions: disk.list_sessions().unwrap(),
        });
        wb.select_session(id).unwrap();
        wb
    }
    fn set_model(&mut self, profile: &str, model: &str, level: Option<ThinkingLevel>) {
        let choice = quench_core::session_model::SessionModel::pick(
            &self.wb.settings,
            profile,
            model,
            level,
        )
        .unwrap();
        let saved = FileSessionStore::open(&self.root)
            .unwrap()
            .set_model_selection(self.wb.active_session_id.as_ref().unwrap(), choice)
            .unwrap();
        self.wb
            .apply_bridge_event(BridgeEvent::SessionUpdated { meta: saved });
    }
    fn apply(&mut self, command: Option<BridgeCommand>) {
        let Some(BridgeCommand::UpdateSessionModes {
            session_id,
            workspace,
            expected_revision,
            agent_mode,
            permission_mode,
        }) = command
        else {
            panic!("picker must issue an explicit save");
        };
        // The capsule must not project an unconfirmed privilege while saving.
        assert!(self.wb.execution_save_pending());
        let disk = FileSessionStore::open(&self.root).unwrap();
        let meta = disk.load_meta(&session_id).unwrap().unwrap();
        assert_eq!(meta.workspace, workspace);
        let mut e = SessionExecution::bind(&meta).unwrap();
        e.agent_mode = agent_mode;
        e.permission_mode = permission_mode;
        let meta = disk
            .set_execution(&session_id, expected_revision, e)
            .unwrap();
        self.wb
            .apply_bridge_event(BridgeEvent::SessionExecutionSaved { meta });
    }
}
impl Render for Fixture {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let v = cx.weak_entity();
        let m = v.clone();
        let p = v.clone();
        let sm = v.clone();
        let toggle = v.clone();
        let model = v.clone();
        let effort = v.clone();
        let acts = ComposerActions {
            toggle_model_menu: Some(Rc::new(move |_, cx| {
                toggle
                    .update(cx, |f, cx| {
                        f.wb.toggle_model_menu();
                        cx.notify()
                    })
                    .unwrap();
            })),
            select_model: Some(Rc::new(move |choice, _, cx| {
                model
                    .update(cx, |f, cx| {
                        f.set_model(&choice.profile_id, &choice.model, None);
                        cx.notify();
                    })
                    .unwrap();
            })),
            select_thinking_level: Some(Rc::new(move |level, _, cx| {
                effort
                    .update(cx, |f, cx| {
                        let profile = f.wb.composer_settings().active_profile().unwrap().clone();
                        f.set_model(&profile.id, &profile.model, Some(level));
                        cx.notify();
                    })
                    .unwrap();
            })),
            toggle_mode_menu: Some(Rc::new(move |_, cx| {
                m.update(cx, |f, cx| {
                    f.wb.toggle_mode_menu();
                    cx.notify()
                })
                .unwrap();
            })),
            toggle_permission_menu: Some(Rc::new(move |_, cx| {
                p.update(cx, |f, cx| {
                    f.wb.toggle_permission_menu();
                    cx.notify()
                })
                .unwrap();
            })),
            select_agent_mode: Some(Rc::new(move |mode, _, cx| {
                sm.update(cx, |f, cx| {
                    let cmd = f.wb.set_agent_mode(mode);
                    f.apply(cmd);
                    cx.notify()
                })
                .unwrap();
            })),
            select_permission_mode: Some(Rc::new(move |mode, _, cx| {
                v.update(cx, |f, cx| {
                    let cmd = f.wb.set_permission_mode(mode);
                    f.apply(cmd);
                    cx.notify()
                })
                .unwrap();
            })),
            ..Default::default()
        };
        let mut tokens = ThemeTokens::for_mode(UiThemeMode::PureWhite);
        tokens.column_width = 420.;
        let focus = cx.focus_handle();
        let props = ComposerProps {
            locale: Locale::ZhCn,
            textarea: self.textarea.clone(),
            draft_text: "",
            busy: false,
            session_preview_pending: false,
            selections_locked: self.wb.active_meta().is_none(),
            execution_save_pending: self.wb.execution_save_pending(),
            focused: false,
            viewport_height: 580.,
            viewport_width: 420.,
            model_name: &self.wb.composer_settings().active_profile().unwrap().model,
            needs_model_setup: false,
            settings: self.wb.composer_settings(),
            agent_mode: self.wb.agent_mode,
            permission_mode: self.wb.permission_mode,
            thinking_level: self.wb.thinking_level,
            mode_menu_open: self.wb.mode_menu_open,
            permission_menu_open: self.wb.permission_menu_open,
            model_menu_open: self.wb.model_menu_open,
            model_search_input: self.search.clone(),
            model_query: "",
            model_highlight: None,
            model_scroll: Default::default(),
            reasoning_slider: self.slider.clone(),
            reasoning_preview: 0,
            reasoning_focus: focus.clone(),
            model_source: None,
            model_recents: &[],
            model_save_pending: false,
            refreshing_models: false,
            model_picker_focus: focus.clone(),
            mode_picker_focus: focus.clone(),
            mode_row_focus: std::array::from_fn(|_| cx.focus_handle()),
            permission_picker_focus: focus,
            permission_row_focus: std::array::from_fn(|_| cx.focus_handle()),
            image_bytes: 0,
            image_preview_url: None,
            attachments: &[],
            image_count: 0,
            queued_prompts: &[],
            mention_query: None,
            mention_candidates: &[],
            mention_selected: 0,
            slash_selected: 0,
            show_context_pill: false,
            context_ratio: 0.,
            context_compaction_policy: self.wb.active_context_compaction_policy(),
            retrying: None,
            completion_dismissed: false,
            compact_toolbar: true,
            voice_enabled: false,
            voice_recording: false,
        };
        div()
            .w(px(420.))
            .h(px(580.))
            .flex()
            .flex_col()
            .justify_end()
            .child(super::render(props, acts, &tokens, w, cx))
    }
}
#[gpui_kit::test]
fn narrow_composer_clicks_persist_without_sending_and_restore_after_reopen(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let root = tempfile::tempdir().unwrap();
    let disk = FileSessionStore::open(root.path()).unwrap();
    let a = SessionMeta::new(SessionId::generate(), "A", root.path(), "fixture-model");
    let b = SessionMeta::new(SessionId::generate(), "B", root.path(), "fixture-model");
    disk.save_meta(&a).unwrap();
    disk.save_meta(&b).unwrap();
    let keep = Rc::new(std::cell::RefCell::new(None));
    let keep_view = keep.clone();
    let (_, v) = cx.add_window_view(|w, cx| {
        let f = cx.new(|cx| Fixture {
            wb: Fixture::restore(root.path(), &a.id),
            root: root.path().into(),
            textarea: cx.new(|cx| TextareaState::new(w, cx)),
            search: cx.new(|cx| InputState::new(w, cx)),
            slider: cx.new(|_| SliderState::new().min(0.).max(3.).step(1.)),
        });
        keep_view.replace(Some(f.clone()));
        gpui_kit::base::Root::new(f, w, cx)
    });
    let f = keep.borrow_mut().take().unwrap();
    v.simulate_resize(gpui_kit::size(px(420.), px(580.)));
    v.run_until_parked();
    v.update(|w, cx| w.draw(cx).clear(cx));
    for id in [
        "composer-mode-trigger",
        "composer-choose-mode-1",
        "composer-permission-trigger",
        "composer-choose-permission-2",
        "composer-model-trigger",
        "composer-choose-model-1",
        "composer-choose-effort-2",
    ] {
        let bounds = v.debug_bounds(id).unwrap_or_else(|| panic!("missing {id}"));
        assert!(
            bounds.left() >= px(0.) && bounds.right() <= px(420.),
            "{id}: {bounds:?}"
        );
        v.simulate_click(bounds.center(), Default::default());
        v.update(|w, cx| w.draw(cx).clear(cx));
    }
    for (id, want) in [
        (&b.id, (AgentMode::Agent, PermissionMode::Ask)),
        (&a.id, (AgentMode::Plan, PermissionMode::Auto)),
    ] {
        f.update(v, |f, cx| {
            f.wb = Fixture::restore(root.path(), id);
            assert_eq!((f.wb.agent_mode, f.wb.permission_mode), want);
            let (saved_model, saved_effort) = if *id == a.id {
                ("other", ThinkingLevel::High)
            } else {
                ("fixture-model", ThinkingLevel::Off)
            };
            assert_eq!(
                f.wb.composer_settings().active_profile().unwrap().model,
                saved_model
            );
            assert_eq!(f.wb.thinking_level, saved_effort);
            cx.notify()
        });
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert!(v.debug_bounds("composer-permission-trigger").is_some());
    }
    assert_eq!(disk.load_records(&a.id).unwrap().len(), 0);
}
