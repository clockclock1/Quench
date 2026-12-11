//! Region 6 — the settings panel.
//!
//! An overlay with one card per provider profile: name, API base, model, masked API key
//! (`InputState::masked`), max steps, context window and auto-compact ratio. The panel edits the
//! copy held by [`crate::state::WorkbenchState::settings`]; nothing is written to disk until the
//! user presses **Save**, which sends `BridgeCommand::SaveSettings` so the write happens on the
//! background runtime thread.
//!
//! The API key field is created masked and re-masked on every load, and the connection result is
//! rendered from the message the bridge already redacted with `mask_api_key`.

use std::rc::Rc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::theme::Theme;
use gpui_kit::{
    App, AppContext as _, Entity, InteractiveElement as _, IntoElement, ParentElement,
    SharedString, Styled, Window, div, px,
};

use crate::state::ConnectionTestState;
use quench_core::{
    AppSettings, DEFAULT_AUTO_COMPACT_RATIO, DEFAULT_CONTEXT_WINDOW_TOKENS, DEFAULT_MAX_STEPS,
    ProviderProfile,
};

/// The input entities the settings panel binds to the profile being edited.
#[derive(Debug, Clone)]
pub struct SettingsInputs {
    /// Provider display name.
    pub name: Entity<InputState>,
    /// OpenAI-compatible base URL.
    pub api_base: Entity<InputState>,
    /// Model identifier.
    pub model: Entity<InputState>,
    /// API key, always created masked.
    pub api_key: Entity<InputState>,
    /// Tool-loop step ceiling.
    pub max_steps: Entity<InputState>,
    /// Context window in tokens.
    pub context_window: Entity<InputState>,
    /// Auto-compaction ratio in percent (0–100).
    pub compact_ratio: Entity<InputState>,
    /// Optional external editor command (`code -g`, `hx {path}:{line}`, etc.).
    pub editor_command: Entity<InputState>,
}

impl SettingsInputs {
    /// Creates every field entity for the settings panel.
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self {
            name: cx.new(|cx| InputState::new(window, cx)),
            api_base: cx.new(|cx| InputState::new(window, cx)),
            model: cx.new(|cx| InputState::new(window, cx)),
            api_key: cx.new(|cx| InputState::new(window, cx).masked(true)),
            max_steps: cx.new(|cx| InputState::new(window, cx)),
            context_window: cx.new(|cx| InputState::new(window, cx)),
            compact_ratio: cx.new(|cx| InputState::new(window, cx)),
            editor_command: cx.new(|cx| InputState::new(window, cx)),
        }
    }

    /// Fills every field from `profile` and global `editor_command`; the key field is (re-)masked.
    pub fn load(
        &self,
        profile: &ProviderProfile,
        editor_command: Option<&str>,
        window: &mut Window,
        cx: &mut App,
    ) {
        set(&self.name, &profile.name, window, cx);
        set(&self.api_base, &profile.api_base, window, cx);
        set(&self.model, &profile.model, window, cx);
        set(&self.api_key, &profile.api_key, window, cx);
        set(&self.max_steps, &profile.max_steps.to_string(), window, cx);
        set(
            &self.context_window,
            &profile.context_window_tokens.to_string(),
            window,
            cx,
        );
        set(
            &self.compact_ratio,
            &format!("{:.0}", profile.auto_compact_ratio * 100.0),
            window,
            cx,
        );
        set(
            &self.editor_command,
            editor_command.unwrap_or_default(),
            window,
            cx,
        );
        self.api_key
            .update(cx, |state, cx| state.set_masked(true, window, cx));
    }

    /// Reads the panel fields back into `profile` and `editor_command`, keeping the stored key when blank.
    pub fn apply(
        &self,
        profile: &mut ProviderProfile,
        editor_command: &mut Option<String>,
        cx: &App,
    ) {
        profile.name = read(&self.name, cx).trim().to_string();
        profile.api_base = read(&self.api_base, cx).trim().to_string();
        profile.model = read(&self.model, cx).trim().to_string();
        let key = read(&self.api_key, cx).trim().to_string();
        if !key.is_empty() {
            profile.api_key = key;
        }
        profile.max_steps = read(&self.max_steps, cx)
            .trim()
            .parse()
            .unwrap_or(DEFAULT_MAX_STEPS);
        profile.context_window_tokens = read(&self.context_window, cx)
            .trim()
            .parse()
            .unwrap_or(DEFAULT_CONTEXT_WINDOW_TOKENS);
        profile.auto_compact_ratio = read(&self.compact_ratio, cx)
            .trim()
            .parse::<f32>()
            .map(|percent| (percent / 100.0).clamp(0.1, 0.95))
            .unwrap_or(DEFAULT_AUTO_COMPACT_RATIO);
        let editor = read(&self.editor_command, cx).trim().to_string();
        *editor_command = if editor.is_empty() {
            None
        } else {
            Some(editor)
        };
    }
}

fn set(input: &Entity<InputState>, value: &str, window: &mut Window, cx: &mut App) {
    input.update(cx, |state, cx| state.set_value(value, window, cx));
}

fn read(input: &Entity<InputState>, cx: &App) -> String {
    input.read(cx).value().to_string()
}

type Handler = Rc<dyn Fn(&mut Window, &mut App)>;
type ProfileHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;
type TemplateHandler = Rc<dyn Fn(ProviderProfile, &mut Window, &mut App)>;

/// What the settings panel reports back to the app.
#[derive(Clone, Default)]
pub struct SettingsActions {
    /// Closes the panel.
    pub close: Option<Handler>,
    /// Saves the edited settings through the bridge.
    pub save: Option<Handler>,
    /// Probes the profile on screen.
    pub test: Option<Handler>,
    /// Makes the edited profile the active one.
    pub activate: Option<Handler>,
    /// Selects a profile to edit.
    pub select_profile: Option<ProfileHandler>,
    /// Deletes the profile currently being edited.
    pub delete_profile: Option<Handler>,
    /// Adds a preset template as a new profile.
    pub add_template: Option<TemplateHandler>,
}

fn call(action: &Option<Handler>, window: &mut Window, cx: &mut App) {
    if let Some(action) = action {
        action(window, cx);
    }
}

/// The profile the panel currently edits, falling back to the active one.
pub fn editing_profile(settings: &AppSettings, id: Option<&str>) -> Option<ProviderProfile> {
    if let Some(id) = id {
        if let Some(profile) = settings.profiles.iter().find(|profile| profile.id == id) {
            return Some(profile.clone());
        }
    }
    settings.active_profile().cloned()
}

/// The connection-test line and its colour.
fn connection_line(connection: &ConnectionTestState, theme: &Theme) -> (String, gpui_kit::Hsla) {
    match connection {
        ConnectionTestState::Idle => (String::new(), theme.muted_foreground),
        ConnectionTestState::Testing => ("Testing…".to_string(), theme.warning),
        ConnectionTestState::Succeeded {
            message,
            latency_ms,
        } => (format!("{message} · {latency_ms} ms"), theme.success),
        ConnectionTestState::Failed { message } => (message.clone(), theme.danger),
    }
}

/// Renders the settings overlay.
#[allow(clippy::too_many_arguments)]
pub fn render(
    settings: &AppSettings,
    editing_profile_id: Option<&str>,
    onboarding: bool,
    connection: &ConnectionTestState,
    context_window_tokens: u32,
    auto_compact_ratio: f32,
    inputs: SettingsInputs,
    actions: SettingsActions,
    theme: &Theme,
) -> impl IntoElement {
    let theme = theme.clone();
    let actions = Rc::new(actions);
    let (connection_text, connection_color) = connection_line(connection, &theme);
    let active_id = settings.active_profile_id.clone();

    let mut list = div().flex().flex_col().gap_1().w_full();
    for profile in &settings.profiles {
        let is_active = active_id.as_ref() == Some(&profile.id);
        let is_selected = editing_profile_id == Some(profile.id.as_str());
        let marker = if is_active { "●" } else { "○" };
        let label = format!("{marker} {} ({})", profile.name, profile.model);
        let profile_id = profile.id.clone();
        let actions_ref = actions.clone();
        let btn = Button::new(SharedString::from(format!(
            "settings-profile-{}",
            profile.id
        )))
        .label(SharedString::from(label))
        .small();
        let btn = if is_selected {
            btn.outline()
        } else {
            btn.ghost()
        };
        list = list.child(btn.on_click(move |_, window, cx| {
            if let Some(action) = &actions_ref.select_profile {
                action(profile_id.clone(), window, cx);
            }
        }));
    }

    let mut presets = div().flex().flex_row().flex_wrap().gap_1().w_full();
    for template in AppSettings::preset_templates() {
        let actions_ref = actions.clone();
        let tpl = template.clone();
        presets = presets.child(
            Button::new(SharedString::from(format!("preset-{}", template.id)))
                .label(SharedString::from(format!("+ {}", template.name)))
                .small()
                .outline()
                .on_click(move |_, window, cx| {
                    if let Some(action) = &actions_ref.add_template {
                        action(tpl.clone(), window, cx);
                    }
                }),
        );
    }

    let compact_percent = format!("{:.0}", auto_compact_ratio * 100.0);
    let title = if onboarding {
        "Welcome to Quench — configure a provider"
    } else {
        "Settings"
    };
    let can_delete = settings.profiles.len() > 1 && editing_profile_id.is_some();

    div()
        .id("settings-overlay")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.overlay)
        .child(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .w(px(720.0))
                .max_h(px(680.0))
                .overflow_hidden()
                .p(px(16.0))
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(Label::new(title).text_lg())
                        .child({
                            let actions = actions.clone();
                            Button::new("settings-close")
                                .label("Close")
                                .small()
                                .ghost()
                                .on_click(move |_, window, cx| call(&actions.close, window, cx))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_3()
                        .flex_1()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .w(px(210.0))
                                .child(Label::new("Providers").text_xs())
                                .child(list)
                                .child(
                                    Label::new(SharedString::from(format!(
                                        "ctx {compact_percent}% · {context_window_tokens} tokens"
                                    )))
                                    .text_xs()
                                    .text_color(theme.muted_foreground),
                                )
                                .child(Label::new("Presets").text_xs())
                                .child(presets),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(field("Name", &inputs.name, &theme))
                                .child(field("API base", &inputs.api_base, &theme))
                                .child(field("Model", &inputs.model, &theme))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            Label::new("API key")
                                                .text_xs()
                                                .text_color(theme.muted_foreground),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap_2()
                                                .child(div().flex_1().min_w(px(0.0)).child(
                                                    Input::new(&inputs.api_key).mask_toggle(),
                                                ))
                                                .child({
                                                    let actions = actions.clone();
                                                    Button::new("settings-test")
                                                        .label("Test Connection")
                                                        .small()
                                                        .outline()
                                                        .on_click(move |_, window, cx| {
                                                            call(&actions.test, window, cx)
                                                        })
                                                }),
                                        )
                                        .child(
                                            Label::new(SharedString::from(connection_text))
                                                .text_xs()
                                                .text_color(connection_color),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap_2()
                                        .child(field("Max steps", &inputs.max_steps, &theme))
                                        .child(field(
                                            "Context window",
                                            &inputs.context_window,
                                            &theme,
                                        ))
                                        .child(field(
                                            "Auto-compact %",
                                            &inputs.compact_ratio,
                                            &theme,
                                        )),
                                )
                                .child(field(
                                    "External editor (optional, e.g. code -g or hx {path}:{line})",
                                    &inputs.editor_command,
                                    &theme,
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .children(can_delete.then(|| {
                            let actions = actions.clone();
                            Button::new("settings-delete")
                                .label("Delete")
                                .small()
                                .danger()
                                .on_click(move |_, window, cx| {
                                    call(&actions.delete_profile, window, cx)
                                })
                        }))
                        .child({
                            let actions = actions.clone();
                            Button::new("settings-activate")
                                .label("Use this profile")
                                .small()
                                .outline()
                                .on_click(move |_, window, cx| call(&actions.activate, window, cx))
                        })
                        .child({
                            let actions = actions.clone();
                            Button::new("settings-save")
                                .label("Save")
                                .small()
                                .primary()
                                .on_click(move |_, window, cx| call(&actions.save, window, cx))
                        }),
                ),
        )
}

fn field(label: &'static str, input: &Entity<InputState>, theme: &Theme) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .flex_1()
        .min_w(px(0.0))
        .child(
            Label::new(label)
                .text_xs()
                .text_color(theme.muted_foreground),
        )
        .child(Input::new(input))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(id: &str) -> ProviderProfile {
        ProviderProfile {
            id: id.to_string(),
            name: format!("P {id}"),
            api_base: "https://api.example.com/v1".to_string(),
            model: "test-model".to_string(),
            api_key: "sk-secret".to_string(),
            max_steps: 8,
            context_window_tokens: 32_768,
            auto_compact_ratio: 0.6,
        }
    }

    #[test]
    fn editing_profile_prefers_the_requested_id() {
        let settings = AppSettings {
            active_profile_id: Some("a".to_string()),
            profiles: vec![profile("a"), profile("b")],
            editor_command: None,
        };
        assert_eq!(
            editing_profile(&settings, Some("b")).map(|profile| profile.id),
            Some("b".to_string())
        );
        assert_eq!(
            editing_profile(&settings, Some("missing")).map(|profile| profile.id),
            Some("a".to_string())
        );
        assert_eq!(
            editing_profile(&settings, None).map(|profile| profile.id),
            Some("a".to_string())
        );
    }

    #[test]
    fn connection_line_reflects_state() {
        let theme = Theme::default();
        let (text, _) = connection_line(&ConnectionTestState::Idle, &theme);
        assert!(text.is_empty());

        let (text, _) = connection_line(&ConnectionTestState::Testing, &theme);
        assert!(text.contains("Testing"));

        let (text, _) = connection_line(
            &ConnectionTestState::Succeeded {
                message: "ok".to_string(),
                latency_ms: 42,
            },
            &theme,
        );
        assert!(text.contains("ok"));
        assert!(text.contains("42 ms"));

        let (text, _) = connection_line(
            &ConnectionTestState::Failed {
                message: "bad key".to_string(),
            },
            &theme,
        );
        assert_eq!(text, "bad key");
    }
}
