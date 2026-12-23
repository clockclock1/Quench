//! User-facing Behavior selector: exercise the real dropdown and localized current value.
use super::{
    settings::{SettingsActions, SettingsInputs},
    settings_studio::render_ai_tab,
};
use crate::{i18n::Locale, state::UiThemeMode, theme::ThemeTokens};
use gpui_kit::{
    AppContext as _, Context, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext,
    Window, div, px,
};
use quench_core::{AppSettings, FileSettingsStore, PermissionMode, SettingsStore};
use std::{path::PathBuf, rc::Rc};

struct Behavior {
    inputs: SettingsInputs,
    locale: Locale,
    settings: AppSettings,
    root: PathBuf,
}

impl Render for Behavior {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        let actions = Rc::new(SettingsActions {
            set_default_permission_mode: Some(Rc::new(move |mode, _, cx| {
                view.update(cx, |this, cx| {
                    this.settings.new_session_permission_mode = mode;
                    FileSettingsStore::open(&this.root)
                        .save_settings(&this.settings)
                        .unwrap();
                    cx.notify();
                })
                .unwrap();
            })),
            ..Default::default()
        });
        div().w(px(680.)).child(render_ai_tab(
            self.locale,
            &self.settings,
            &self.inputs,
            &actions,
            &ThemeTokens::for_mode(UiThemeMode::PiDark),
        ))
    }
}

#[gpui_kit::test]
fn desktop_permission_default_dropdown_can_change_and_display_a_reopened_choice(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let data = tempfile::tempdir().unwrap();
    for (index, (locale, initial)) in [
        (Locale::ZhCn, "studio-ai-default-permission-value-每次询问"),
        (
            Locale::En,
            "studio-ai-default-permission-value-Accept Edits",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let root = data.path().to_path_buf();
        let (_, w) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| Behavior {
                inputs: SettingsInputs::new(locale, window, cx),
                locale,
                settings: FileSettingsStore::open(&root)
                    .load_settings()
                    .unwrap()
                    .unwrap_or_default(),
                root,
            });
            gpui_kit::base::Root::new(view, window, cx)
        });
        w.update(|w, cx| w.draw(cx).clear(cx));
        assert!(
            w.debug_bounds(initial).is_some(),
            "loaded value must be on the rendered trigger"
        );
        assert_eq!(
            w.debug_bounds("new-session-permission-caution-AcceptEdits")
                .is_some(),
            index == 1
        );
        let bounds = w
            .debug_bounds("studio-ai-default-permission")
            .expect("clickable settings control");
        w.simulate_click(bounds.center(), Default::default());
        w.update(|w, cx| w.draw(cx).clear(cx));
        if index == 0 {
            // Keyboard navigation in the standard popup; first Down picks the first row.
            w.simulate_keystrokes("down down enter");
        } else {
            w.simulate_keystrokes("down down down enter");
        }
        w.update(|w, cx| w.draw(cx).clear(cx));
        let (key, expected) = if index == 0 {
            (
                "studio-ai-default-permission-value-允许编辑",
                PermissionMode::AcceptEdits,
            )
        } else {
            (
                "studio-ai-default-permission-value-Auto",
                PermissionMode::Auto,
            )
        };
        assert!(
            w.debug_bounds(key).is_some(),
            "changed value must update the visible label"
        );
        let saved = FileSettingsStore::open(data.path())
            .load_settings()
            .unwrap()
            .unwrap();
        assert_eq!(saved.new_session_permission_mode, expected);
    }
}
