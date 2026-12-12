//! Centered modal Settings drawer (`Providers` / `Appearance` / `Editor`).
//!
//! Opens over a semi-transparent backdrop (click outside or press `Esc` to dismiss). Edits the
//! in-memory copy held by `WorkbenchState::settings` and persists via `BridgeCommand::SaveSettings`
//! on the background Tokio thread.

use std::rc::Rc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::{
    App, AppContext as _, Entity, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement, SharedString, StatefulInteractiveElement as _, Styled, Window, div, px,
};
use quench_core::{
    AppSettings, DEFAULT_AUTO_COMPACT_RATIO, DEFAULT_CONTEXT_WINDOW_TOKENS, DEFAULT_MAX_STEPS,
    ProviderProfile,
};

use crate::icons::Icons;
use crate::state::{ConnectionTestState, SettingsTab, UiThemeMode};
use crate::theme::{
    CARD_RADIUS, ITEM_RADIUS, MODAL_RADIUS, PILL_RADIUS, TEXT_BODY_PX, TEXT_MICRO_PX,
    TEXT_SMALL_PX, TEXT_UI_PX, ThemeTokens,
};

/// Input entities bound by the Settings modal.
#[derive(Debug, Clone)]
pub struct SettingsInputs {
    /// Provider display name.
    pub name: Entity<InputState>,
    /// OpenAI-compatible base URL.
    pub api_base: Entity<InputState>,
    /// Model identifier.
    pub model: Entity<InputState>,
    /// API key (created masked with `.mask_toggle()`).
    pub api_key: Entity<InputState>,
    /// Tool-loop step ceiling.
    pub max_steps: Entity<InputState>,
    /// Context window in tokens.
    pub context_window: Entity<InputState>,
    /// Auto-compaction ratio in percent (10–95).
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
            editor_command: cx
                .new(|cx| InputState::new(window, cx).placeholder("code -g {path}:{line}")),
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

    /// Reads the panel fields back into `profile` and `editor_command`.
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
type TabHandler = Rc<dyn Fn(SettingsTab, &mut Window, &mut App)>;
type ThemeHandler = Rc<dyn Fn(UiThemeMode, &mut Window, &mut App)>;

/// Intents emitted by the Settings modal.
#[derive(Clone, Default)]
pub struct SettingsActions {
    /// Closes the modal.
    pub close: Option<Handler>,
    /// Switches the active Settings tab (`Providers` / `Appearance` / `Editor`).
    pub select_tab: Option<TabHandler>,
    /// Switches theme mode (`WarmDark` / `WarmLight`) immediately.
    pub set_theme: Option<ThemeHandler>,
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
    if let Some(id) = id
        && let Some(profile) = settings.profiles.iter().find(|profile| profile.id == id)
    {
        return Some(profile.clone());
    }
    settings.active_profile().cloned()
}

fn connection_line(connection: &ConnectionTestState, tokens: &ThemeTokens) -> (String, Hsla) {
    match connection {
        ConnectionTestState::Idle => (String::new(), tokens.text_muted),
        ConnectionTestState::Testing => ("Testing connection…".to_string(), tokens.status_approval),
        ConnectionTestState::Succeeded {
            message,
            latency_ms,
        } => {
            let text = if message.contains(" ms") {
                message.clone()
            } else {
                format!("{message} · {latency_ms} ms")
            };
            (text, tokens.status_ok)
        }
        ConnectionTestState::Failed { message } => (message.clone(), tokens.status_error),
    }
}

/// Renders the centered Settings modal overlay.
#[allow(clippy::too_many_arguments)]
pub fn render(
    settings: &AppSettings,
    editing_profile_id: Option<&str>,
    onboarding: bool,
    active_tab: SettingsTab,
    theme_mode: UiThemeMode,
    connection: &ConnectionTestState,
    context_window_tokens: u32,
    auto_compact_ratio: f32,
    inputs: SettingsInputs,
    actions: SettingsActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let actions = Rc::new(actions);
    let title = if onboarding {
        "Welcome to Quench — configure a provider"
    } else {
        "Settings"
    };

    let nav_tabs = [
        SettingsTab::Providers,
        SettingsTab::Appearance,
        SettingsTab::Editor,
        SettingsTab::Shortcuts,
    ];
    let mut nav = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .w(px(140.0))
        .flex_none();
    for tab in nav_tabs {
        let selected = tab == active_tab;
        let actions_ref = actions.clone();
        let tab_bg = if selected {
            tokens.hover
        } else {
            tokens.surface
        };
        let tab_fg = if selected {
            tokens.text_primary
        } else {
            tokens.text_secondary
        };
        let btn = Button::new(SharedString::from(format!("settings-tab-{:?}", tab)))
            .label(tab.label())
            .small()
            .ghost()
            .w_full()
            .rounded(px(ITEM_RADIUS))
            .text_color(tab_fg)
            .on_click(move |_, window, cx| {
                if let Some(action) = &actions_ref.select_tab {
                    action(tab, window, cx);
                }
            });
        nav = nav.child(
            div()
                .w_full()
                .rounded(px(ITEM_RADIUS))
                .bg(tab_bg)
                .child(btn),
        );
    }

    let body = match active_tab {
        SettingsTab::Providers => render_providers_tab(
            settings,
            editing_profile_id,
            connection,
            context_window_tokens,
            auto_compact_ratio,
            &inputs,
            &actions,
            tokens,
        )
        .into_any_element(),
        SettingsTab::Appearance => {
            render_appearance_tab(theme_mode, &actions, tokens).into_any_element()
        }
        SettingsTab::Editor => render_editor_tab(&inputs, &actions, tokens).into_any_element(),
        SettingsTab::Shortcuts => render_shortcuts_tab(tokens).into_any_element(),
    };

    div()
        .id("settings-overlay")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(tokens.scrim)
        .on_click({
            let actions = actions.clone();
            move |_, window, cx| call(&actions.close, window, cx)
        })
        .child(
            div()
                .id("settings-modal")
                .flex()
                .flex_col()
                .gap(px(14.0))
                .w(px(660.0))
                .h(px(548.0))
                .overflow_hidden()
                .p(px(20.0))
                .rounded(px(MODAL_RADIUS))
                .bg(tokens.surface)
                .border_1()
                .border_color(tokens.border)
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_click(|_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .pb(px(10.0))
                        .border_b_1()
                        .border_color(tokens.border.opacity(0.6))
                        .child(
                            Label::new(title)
                                .text_size(px(16.0))
                                .text_color(tokens.text_primary),
                        )
                        .child({
                            let actions = actions.clone();
                            Button::new("settings-close")
                                .icon(Icons::close(14.0, tokens.text_secondary))
                                .small()
                                .ghost()
                                .tooltip("Close (Esc)")
                                .on_click(move |_, window, cx| call(&actions.close, window, cx))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(18.0))
                        .flex_1()
                        .min_h(px(0.0))
                        .child(nav)
                        .child(
                            div()
                                .id("settings-body-scroll")
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w(px(0.0))
                                .min_h(px(0.0))
                                .overflow_y_scroll()
                                .child(body),
                        ),
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_providers_tab(
    settings: &AppSettings,
    editing_profile_id: Option<&str>,
    connection: &ConnectionTestState,
    context_window_tokens: u32,
    auto_compact_ratio: f32,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let (connection_text, connection_color) = connection_line(connection, tokens);
    let active_id = settings.active_profile_id.clone();

    let mut profile_chips = div().flex().flex_row().flex_wrap().gap(px(6.0)).w_full();
    for profile in &settings.profiles {
        let is_active = active_id.as_ref() == Some(&profile.id);
        let is_selected = editing_profile_id == Some(profile.id.as_str());
        let marker = if is_active { "●" } else { "○" };
        let label = format!("{marker} {} · {}", profile.name, profile.model);
        let profile_id = profile.id.clone();
        let actions_ref = actions.clone();
        let btn = Button::new(SharedString::from(format!(
            "settings-profile-{}",
            profile.id
        )))
        .label(SharedString::from(label))
        .small()
        .rounded(px(PILL_RADIUS));
        let btn = if is_selected {
            btn.secondary()
        } else {
            btn.ghost()
        };
        profile_chips = profile_chips.child(btn.on_click(move |_, window, cx| {
            if let Some(action) = &actions_ref.select_profile {
                action(profile_id.clone(), window, cx);
            }
        }));
    }

    let mut presets = div().flex().flex_row().flex_wrap().gap(px(6.0)).w_full();
    for template in AppSettings::preset_templates() {
        let actions_ref = actions.clone();
        let tpl = template.clone();
        presets = presets.child(
            Button::new(SharedString::from(format!("preset-{}", template.id)))
                .label(SharedString::from(format!("+ {}", template.name)))
                .small()
                .outline()
                .rounded(px(PILL_RADIUS))
                .on_click(move |_, window, cx| {
                    if let Some(action) = &actions_ref.add_template {
                        action(tpl.clone(), window, cx);
                    }
                }),
        );
    }

    let compact_percent = format!("{:.0}", auto_compact_ratio * 100.0);
    let can_delete = settings.profiles.len() > 1 && editing_profile_id.is_some();

    div()
        .id("settings-providers-scroll")
        .flex()
        .flex_col()
        .gap(px(10.0))
        .flex_1()
        .overflow_y_scroll()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    Label::new("Saved profiles")
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary),
                )
                .child(profile_chips)
                .child(presets)
                .child(
                    Label::new(SharedString::from(format!(
                        "Active budget: auto-compact at {compact_percent}% of {context_window_tokens} tokens"
                    )))
                    .text_size(px(11.0))
                    .text_color(tokens.text_muted),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(field("Display name", &inputs.name, tokens))
                .child(field("Model", &inputs.model, tokens)),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .w_full()
                .child(field("OpenAI-compatible API base URL", &inputs.api_base, tokens)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    Label::new("API key")
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(Input::new(&inputs.api_key).mask_toggle()),
                        )
                        .child({
                            let actions = actions.clone();
                            Button::new("settings-test")
                                .label("Test Connection")
                                .small()
                                .outline()
                                .on_click(move |_, window, cx| call(&actions.test, window, cx))
                        }),
                )
                .children((!connection_text.is_empty()).then(|| {
                    Label::new(SharedString::from(connection_text))
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(connection_color)
                })),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(field("Max steps", &inputs.max_steps, tokens))
                .child(field("Context window", &inputs.context_window, tokens))
                .child(field("Auto-compact %", &inputs.compact_ratio, tokens)),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(8.0))
                .pt(px(6.0))
                .children(can_delete.then(|| {
                    let actions = actions.clone();
                    Button::new("settings-delete")
                        .label("Delete")
                        .small()
                        .ghost()
                        .on_click(move |_, window, cx| call(&actions.delete_profile, window, cx))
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
                        .label("Save & Apply")
                        .small()
                        .primary()
                        .on_click(move |_, window, cx| call(&actions.save, window, cx))
                }),
        )
}

fn render_appearance_tab(
    theme_mode: UiThemeMode,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let modes = [UiThemeMode::WarmDark, UiThemeMode::WarmLight];
    let mut cards = div()
        .flex()
        .flex_row()
        .gap(px(12.0))
        .w_full()
        .min_w(px(0.0));
    for mode in modes {
        let selected = mode == theme_mode;
        let preview = ThemeTokens::for_mode(mode);
        let swatch_bg: Hsla = preview.canvas;
        let swatch_sidebar: Hsla = preview.sidebar;
        let swatch_bubble: Hsla = preview.user_bubble;
        let swatch_accent: Hsla = preview.accent;
        let border_col = if selected {
            tokens.accent
        } else {
            tokens.border
        };
        let caption = match mode {
            UiThemeMode::WarmDark => "Charcoal #262624 · Terracotta",
            UiThemeMode::WarmLight => "Parchment #FAF9F5 · Terracotta",
        };
        let actions_ref = actions.clone();

        cards =
            cards.child(
                div()
                    .id(SharedString::from(format!("theme-card-{:?}", mode)))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .p(px(14.0))
                    .rounded(px(CARD_RADIUS))
                    .bg(tokens.surface_deep)
                    .border_1()
                    .border_color(border_col)
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        if let Some(action) = &actions_ref.set_theme {
                            action(mode, window, cx);
                        }
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .h(px(64.0))
                            .w_full()
                            .overflow_hidden()
                            .rounded(px(ITEM_RADIUS))
                            .border_1()
                            .border_color(tokens.border)
                            .child(div().w(px(34.0)).h_full().bg(swatch_sidebar))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .h_full()
                                    .p(px(8.0))
                                    .bg(swatch_bg)
                                    .flex()
                                    .flex_col()
                                    .justify_between()
                                    .child(
                                        div()
                                            .w(px(72.0))
                                            .h(px(10.0))
                                            .rounded_full()
                                            .bg(swatch_bubble),
                                    )
                                    .child(div().flex().flex_row().justify_end().child(
                                        div().size(px(12.0)).rounded_full().bg(swatch_accent),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .min_w(px(0.0))
                            .child(
                                Label::new(mode.label())
                                    .id(SharedString::from(format!("theme-mode-title-{mode:?}")))
                                    .text_size(px(TEXT_BODY_PX))
                                    .text_color(tokens.text_primary),
                            )
                            .children(selected.then(|| {
                                Label::new("Active")
                                    .id(SharedString::from(format!("theme-mode-active-{mode:?}")))
                                    .text_size(px(TEXT_SMALL_PX))
                                    .text_color(tokens.accent)
                            })),
                    )
                    .child(
                        div().w_full().min_w(px(0.0)).overflow_hidden().child(
                            Label::new(caption)
                                .id(SharedString::from(format!("theme-mode-caption-{mode:?}")))
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(tokens.text_secondary),
                        ),
                    ),
            );
    }

    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .w_full()
        .min_w(px(0.0))
        .child(
            Label::new("Theme palette")
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(cards)
}

fn render_editor_tab(
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(field(
            "External editor command (used by Open in Editor)",
            &inputs.editor_command,
            tokens,
        ))
        .child(
            Label::new(
                "Supports `{path}` and `{line}` placeholders (for example `hx {path}:{line}`). Leave blank to try VS Code (`code -g`) and fall back to your OS opener.",
            )
            .text_size(px(TEXT_SMALL_PX))
            .text_color(tokens.text_muted),
        )
        .child(
            div().flex().flex_row().justify_end().pt(px(6.0)).child({
                let actions = actions.clone();
                Button::new("settings-editor-save")
                    .label("Save Editor Setting")
                    .small()
                    .primary()
                    .on_click(move |_, window, cx| call(&actions.save, window, cx))
            }),
        )
}

fn render_shortcuts_tab(tokens: &ThemeTokens) -> impl IntoElement {
    let items = [
        ("Send message", "Enter"),
        ("Insert newline", "Shift+Enter"),
        ("Search & Command Palette", "Ctrl+K"),
        ("New chat", "Ctrl+N"),
        ("Toggle sidebar", "Ctrl+B"),
        ("Open Settings", "Ctrl+,"),
        ("Stop active turn / Dismiss modal", "Esc"),
        ("Slash commands in composer", "/"),
    ];

    let mut list = div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(12.0))
        .rounded(px(CARD_RADIUS))
        .bg(tokens.surface_deep);
    for (idx, (label, keys)) in items.into_iter().enumerate() {
        list = list.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .py(px(4.0))
                .child(
                    Label::new(label)
                        .id(SharedString::from(format!("shortcut-label-{idx}")))
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_primary),
                )
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .bg(tokens.surface)
                        .border_1()
                        .border_color(tokens.border)
                        .child(
                            Label::new(keys)
                                .id(SharedString::from(format!("shortcut-keys-{idx}")))
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_secondary),
                        ),
                ),
        );
    }

    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(
            Label::new("Keyboard shortcuts & slash commands")
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(list)
}

fn field(
    label: &'static str,
    input: &Entity<InputState>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .flex_1()
        .min_w(px(0.0))
        .child(
            Label::new(label)
                .id(SharedString::from(format!("settings-field-{label}")))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_secondary),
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
        let tokens = ThemeTokens::for_mode(UiThemeMode::WarmDark);
        let (text, _) = connection_line(&ConnectionTestState::Idle, &tokens);
        assert!(text.is_empty());

        let (text, _) = connection_line(&ConnectionTestState::Testing, &tokens);
        assert!(text.contains("Testing"));

        let (text, _) = connection_line(
            &ConnectionTestState::Succeeded {
                message: "ok".to_string(),
                latency_ms: 42,
            },
            &tokens,
        );
        assert!(text.contains("ok"));
        assert!(text.contains("42 ms"));

        let (text, _) = connection_line(
            &ConnectionTestState::Failed {
                message: "bad key".to_string(),
            },
            &tokens,
        );
        assert_eq!(text, "bad key");
    }
}
