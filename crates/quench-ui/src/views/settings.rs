//! Centered modal Settings drawer (`Providers` / `Appearance` / `Editor`).
//!
//! Opens over a semi-transparent backdrop (click outside or press `Esc` to dismiss). Edits the
//! in-memory copy held by `WorkbenchState::settings` and persists via `BridgeCommand::SaveSettings`
//! on the background Tokio thread.

use std::rc::Rc;

use gpui_kit::AnimationExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::label::Label;
use gpui_kit::{
    App, AppContext as _, Entity, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement, SharedString, StatefulInteractiveElement as _, Styled, Window, div, px,
};
use quench_core::{
    AppSettings, DEFAULT_AUTO_COMPACT_RATIO, DEFAULT_CONTEXT_WINDOW_TOKENS, DEFAULT_MAX_STEPS,
    ProviderKind, ProviderProfile, ToolPermission,
};

use crate::i18n::{
    ALL_LOCALES, LanguageSetting, Locale, TextKey, detect_system_locale, fmt_active_budget,
    fmt_follow_system, t,
};
use crate::icons::Icons;
use crate::shortcuts::{SHORTCUT_GROUPS, effective_keystroke, pretty_keystroke, shortcuts_in};
use crate::state::{ConnectionTestState, SettingsTab, UiThemeMode};
use crate::theme::{
    CARD_RADIUS, FontScale, ITEM_RADIUS, PILL_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, TEXT_UI_PX,
    ThemeTokens,
};

/// Width of the settings rail (clean 216px icon+label navigation column).
pub const SETTINGS_NAV_WIDTH: f32 = 216.0;
/// Height of one settings rail row.
pub const SETTINGS_ROW_HEIGHT: f32 = 34.0;
/// Interior padding of the settings content column.
pub const SETTINGS_CONTENT_PAD_TOP: f32 = 24.0;
/// See [`SETTINGS_CONTENT_PAD_TOP`].
pub const SETTINGS_CONTENT_PAD_RIGHT: f32 = 32.0;
/// See [`SETTINGS_CONTENT_PAD_TOP`].
pub const SETTINGS_CONTENT_PAD_BOTTOM: f32 = 28.0;
/// See [`SETTINGS_CONTENT_PAD_TOP`].
pub const SETTINGS_CONTENT_PAD_LEFT: f32 = 32.0;
/// Section heading size inside the content pane.
pub const SETTINGS_TITLE_PX: f32 = 22.0;
/// Upper bound of the settings dialog (`min(100% - 56px, 920px)`).
pub const SETTINGS_MAX_WIDTH: f32 = 920.0;
/// Upper bound of the settings dialog (`min(100% - 56px, 660px)`).
pub const SETTINGS_MAX_HEIGHT: f32 = 660.0;
/// Corner radius of the settings dialog.
pub const SETTINGS_RADIUS: f32 = 16.0;

/// Input entities bound by the Settings modal.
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
    /// Extra request headers, one `Name: value` per line (multiline textarea).
    pub headers: Entity<TextareaState>,
    /// MCP servers as JSON, in the shape `parse_server_configs` accepts (multiline textarea).
    pub mcp_servers: Entity<TextareaState>,
    /// Command id of the shortcut currently being recorded, if any.
    pub recording_shortcut: Option<String>,
}

impl SettingsInputs {
    /// Fills only the global MCP server field, which is not part of a provider profile.
    pub fn load_mcp_servers(&self, settings: &AppSettings, window: &mut Window, cx: &mut App) {
        set_textarea(
            &self.mcp_servers,
            &quench_core::render_server_configs(&settings.mcp_servers),
            window,
            cx,
        );
    }

    /// Reads the MCP server JSON back, reporting a parse failure instead of saving garbage.
    pub fn apply_mcp_servers(&self, settings: &mut AppSettings, cx: &App) -> Result<(), String> {
        let text = read_textarea(&self.mcp_servers, cx);
        match quench_core::parse_server_configs(&text) {
            Ok(configs) => {
                settings.mcp_servers = configs;
                Ok(())
            }
            Err(error) => Err(error.to_string()),
        }
    }

    /// Whether the MCP field has been touched (used to skip work on unrelated saves).
    pub fn mcp_servers_text(&self, cx: &App) -> String {
        read_textarea(&self.mcp_servers, cx)
    }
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
            mcp_servers: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder("{\n  \"fs\": { \"command\": \"npx\", \"args\": [...] }\n}")
            }),
            headers: cx
                .new(|cx| TextareaState::new(window, cx).placeholder("X-Custom-Header: value")),
            recording_shortcut: None,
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
        set_textarea(&self.headers, &render_headers(&profile.headers), window, cx);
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
        profile.headers = parse_headers(&read_textarea(&self.headers, cx));
    }
}

fn set(input: &Entity<InputState>, value: &str, window: &mut Window, cx: &mut App) {
    input.update(cx, |state, cx| state.set_value(value, window, cx));
}

fn read(input: &Entity<InputState>, cx: &App) -> String {
    input.read(cx).value().to_string()
}

fn set_textarea(input: &Entity<TextareaState>, value: &str, window: &mut Window, cx: &mut App) {
    input.update(cx, |state, cx| state.set_value(value, window, cx));
}

fn read_textarea(input: &Entity<TextareaState>, cx: &App) -> String {
    input.read(cx).value().to_string()
}

/// Renders profile headers as one `Name: value` line each, for the settings textarea.
pub fn render_headers(headers: &std::collections::BTreeMap<String, String>) -> String {
    headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Parses `Name: value` lines into a header map.
///
/// Blank lines and lines without a colon are skipped; names are trimmed and the value keeps
/// everything after the first colon so `Authorization: Bearer a:b` survives intact.
pub fn parse_headers(text: &str) -> std::collections::BTreeMap<String, String> {
    let mut headers = std::collections::BTreeMap::new();
    for line in text.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() || value.is_empty() {
            continue;
        }
        headers.insert(name.to_string(), value.to_string());
    }
    headers
}
type Handler = Rc<dyn Fn(&mut Window, &mut App)>;
type ProfileHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;
type TemplateHandler = Rc<dyn Fn(ProviderProfile, &mut Window, &mut App)>;
type TabHandler = Rc<dyn Fn(SettingsTab, &mut Window, &mut App)>;
type ThemeHandler = Rc<dyn Fn(UiThemeMode, &mut Window, &mut App)>;
type LanguageHandler = Rc<dyn Fn(LanguageSetting, &mut Window, &mut App)>;
type FontScaleHandler = Rc<dyn Fn(FontScale, &mut Window, &mut App)>;
type BoolHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type ToolPermissionHandler = Rc<dyn Fn(&str, ToolPermission, &mut Window, &mut App)>;
type DepthHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;
type ProviderKindHandler = Rc<dyn Fn(ProviderKind, &mut Window, &mut App)>;
type ShortcutHandler = Rc<dyn Fn(&'static str, &mut Window, &mut App)>;
type ShortcutRecordHandler = Rc<dyn Fn(&'static str, Option<String>, &mut Window, &mut App)>;

/// Scroll target for a setting reached through the command palette.
#[derive(Clone, Default)]
pub(crate) struct SettingsFocus {
    pub(crate) key: Option<TextKey>,
    pub(crate) advanced: bool,
    scroll: gpui_kit::ScrollHandle,
    anchor: Option<gpui_kit::ScrollAnchor>,
}
impl SettingsFocus {
    pub(crate) fn reveal(&mut self, key: TextKey, window: &mut Window, _cx: &mut App) {
        self.key = Some(key);
        self.advanced |= matches!(
            key,
            TextKey::MaxStepsLabel
                | TextKey::ContextWindowLabel
                | TextKey::AutoCompactPctLabel
                | TextKey::ProviderHeadersLabel
                | TextKey::McpServersLabel
        );
        let anchor = gpui_kit::ScrollAnchor::for_handle(self.scroll.clone());
        self.anchor = Some(anchor.clone());
        window.on_next_frame(move |window, cx| {
            anchor.scroll_to(window, cx);
            window.on_next_frame(|window, _| window.refresh());
        });
    }
    fn mark(
        &self,
        card: gpui_kit::Div,
        keys: &[TextKey],
        tokens: &ThemeTokens,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let card = card.id(("setting-anchor", keys[0] as usize));
        if self.key.is_some_and(|k| keys.contains(&k)) {
            card.anchor_scroll(self.anchor.clone())
                .border_1()
                .border_color(tokens.accent)
        } else {
            card
        }
    }
}

/// Intents emitted by the Settings modal.
#[derive(Clone, Default)]
pub struct SettingsActions {
    pub(crate) focus: SettingsFocus,
    pub(crate) toggle_advanced: Option<Handler>,
    /// Closes the modal.
    pub close: Option<Handler>,
    /// Switches the active Settings tab (`Providers` / `Appearance` / `Editor`).
    pub select_tab: Option<TabHandler>,
    /// Switches theme mode (`WarmDark` / `WarmLight`) immediately.
    pub set_theme: Option<ThemeHandler>,
    /// Switches UI display language (`Auto` or explicit locale).
    pub set_language: Option<LanguageHandler>,
    /// Switches timeline reading text scale (`Compact` / `Default` / `Comfortable`).
    pub set_font_scale: Option<FontScaleHandler>,
    /// Toggles the opt-in screen-control tools.
    pub set_computer_use: Option<BoolHandler>,
    /// Sets the per-tool permission (`allow` / `ask` / `deny`) for one built-in tool.
    pub set_tool_permission: Option<ToolPermissionHandler>,
    /// Sets how many levels of `task` subagents may nest (1–4).
    pub set_subagent_depth: Option<DepthHandler>,
    /// Switches the wire protocol (`OpenAI` / `Anthropic`) of the profile being edited.
    pub set_provider_kind: Option<ProviderKindHandler>,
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
    /// Starts recording a new keystroke for one shortcut command.
    pub record_shortcut: Option<ShortcutHandler>,
    /// Stores (or with `None` clears) the recorded keystroke of one shortcut command.
    pub set_shortcut: Option<ShortcutRecordHandler>,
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

fn tab_icon(tab: SettingsTab, size: f32, color: Hsla) -> gpui_kit::component::Icon {
    match tab {
        SettingsTab::Providers => Icons::cpu(size, color),
        SettingsTab::Appearance => Icons::palette(size, color),
        SettingsTab::Editor => Icons::square_terminal(size, color),
        SettingsTab::Shortcuts => Icons::command(size, color),
        SettingsTab::Tools => Icons::settings_2(size, color),
    }
}

fn tab_label(locale: Locale, tab: SettingsTab) -> &'static str {
    match tab {
        SettingsTab::Providers => t(locale, TextKey::TabProviders),
        SettingsTab::Appearance => t(locale, TextKey::TabAppearance),
        SettingsTab::Editor => t(locale, TextKey::TabEditor),
        SettingsTab::Shortcuts => t(locale, TextKey::TabShortcuts),
        SettingsTab::Tools => t(locale, TextKey::TabTools),
    }
}

fn connection_line(
    locale: Locale,
    connection: &ConnectionTestState,
    tokens: &ThemeTokens,
) -> (String, Hsla) {
    match connection {
        ConnectionTestState::Idle => (String::new(), tokens.text_muted),
        ConnectionTestState::Testing => (
            t(locale, TextKey::TestingConnection).to_string(),
            tokens.status_approval,
        ),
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
    locale: Locale,
    settings: &AppSettings,
    editing_profile_id: Option<&str>,
    onboarding: bool,
    active_tab: SettingsTab,
    theme_mode: UiThemeMode,
    language_setting: LanguageSetting,
    font_scale: FontScale,
    computer_use: bool,
    connection: &ConnectionTestState,
    context_window_tokens: u32,
    auto_compact_ratio: f32,
    inputs: &SettingsInputs,
    actions: SettingsActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let actions = Rc::new(actions);
    let title = if onboarding {
        t(locale, TextKey::WelcomeConfigureProvider)
    } else {
        t(locale, TextKey::Settings)
    };

    let nav_tabs = [
        SettingsTab::Providers,
        SettingsTab::Appearance,
        SettingsTab::Editor,
        SettingsTab::Shortcuts,
        SettingsTab::Tools,
    ];
    let mut nav = div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .w_full()
        .px(px(10.0))
        .pb(px(12.0));
    for tab in nav_tabs {
        let selected = tab == active_tab;
        let actions_ref = actions.clone();
        let tab_bg = if selected {
            tokens.tile_deep
        } else {
            tokens.sidebar
        };
        let hover_bg = if selected {
            tokens.tile_deep
        } else {
            tokens.tile_hover
        };
        let tab_fg = if selected {
            tokens.text_primary
        } else {
            tokens.text_secondary
        };
        let icon_fg = if selected {
            tokens.text_primary
        } else {
            tokens.text_muted
        };
        nav = nav.child(
            div()
                .id(SharedString::from(format!("settings-tab-{:?}", tab)))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .w_full()
                .h(px(SETTINGS_ROW_HEIGHT))
                .px(px(12.0))
                .rounded(px(10.0))
                .bg(tab_bg)
                .hover(move |s| s.bg(hover_bg))
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    if let Some(action) = &actions_ref.select_tab {
                        action(tab, window, cx);
                    }
                })
                .child(tab_icon(tab, 15.0, icon_fg))
                .child(
                    Label::new(tab_label(locale, tab))
                        .id(SharedString::from(format!("settings-tab-lbl-{tab:?}")))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(TEXT_UI_PX))
                        .text_color(tab_fg),
                ),
        );
    }

    let section_title = if onboarding && active_tab == SettingsTab::Providers {
        title
    } else {
        tab_label(locale, active_tab)
    };

    let (connection_text, connection_color) = connection_line(locale, connection, tokens);
    let body = match active_tab {
        SettingsTab::Providers => render_providers_tab(
            locale,
            settings,
            editing_profile_id,
            onboarding,
            context_window_tokens,
            auto_compact_ratio,
            inputs,
            &actions,
            tokens,
        )
        .into_any_element(),
        SettingsTab::Appearance => render_appearance_tab(
            locale,
            theme_mode,
            language_setting,
            font_scale,
            &actions,
            tokens,
        )
        .into_any_element(),
        SettingsTab::Editor => {
            render_editor_tab(locale, inputs, &actions, tokens).into_any_element()
        }
        SettingsTab::Shortcuts => {
            render_shortcuts_tab(locale, settings, inputs, &actions, tokens).into_any_element()
        }
        SettingsTab::Tools => render_tools_tab(
            locale,
            computer_use,
            &settings.tool_permissions,
            settings
                .max_subagent_depth
                .unwrap_or(quench_core::DEFAULT_MAX_SUBAGENT_DEPTH),
            &actions,
            tokens,
        )
        .into_any_element(),
    };

    div()
        .id("settings-overlay")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .p(px(28.0))
        .bg(tokens.scrim)
        .on_click({
            let actions = actions.clone();
            move |_, window, cx| call(&actions.close, window, cx)
        })
        .child(
            div()
                .flex()
                .flex_1()
                .size_full()
                .justify_center()
                .items_center()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .with_animation(
                    "settings-surface-in",
                    crate::motion::surface_in(),
                    |el, delta| {
                        el.opacity(crate::motion::fade(delta))
                            .pt(px(crate::motion::slide_up(
                                delta,
                                crate::motion::SURFACE_ENTER_OFFSET,
                            )))
                    },
                )
                .child(
                    div()
                        .id("settings-modal")
                        .flex()
                        .flex_row()
                        .w_full()
                        .max_w(px(SETTINGS_MAX_WIDTH))
                        .h_full()
                        .max_h(px(SETTINGS_MAX_HEIGHT))
                        .overflow_hidden()
                        .rounded(px(SETTINGS_RADIUS))
                        .bg(tokens.canvas)
                        .border_1()
                        .border_color(tokens.border_subtle)
                        .shadow(tokens.shadow_dialog())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(|_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_none()
                                .w(px(SETTINGS_NAV_WIDTH))
                                .h_full()
                                .bg(tokens.sidebar)
                                .border_r_1()
                                .border_color(tokens.border_subtle)
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.0))
                                        .h(px(52.0))
                                        .px(px(18.0))
                                        .child(Icons::settings(15.0, tokens.text_muted))
                                        .child(
                                            Label::new(t(locale, TextKey::Settings))
                                                .id("settings-title")
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .text_size(px(TEXT_UI_PX))
                                                .text_color(tokens.text_secondary),
                                        ),
                                )
                                .child(div().flex_1().min_h(px(0.0)).child(nav)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w(px(0.0))
                                .min_h(px(0.0))
                                .h_full()
                                .bg(tokens.canvas)
                                .child(
                                    div()
                                        .flex_none()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(12.0))
                                        .px(px(SETTINGS_CONTENT_PAD_LEFT))
                                        .pt(px(20.0))
                                        .pb(px(14.0))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(12.0))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_none()
                                                        .items_center()
                                                        .justify_center()
                                                        .w(px(34.0))
                                                        .h(px(34.0))
                                                        .rounded(px(10.0))
                                                        .bg(tokens.tile_deep)
                                                        .child(tab_icon(
                                                            active_tab,
                                                            16.0,
                                                            tokens.text_primary,
                                                        )),
                                                )
                                                .child(
                                                    Label::new(section_title)
                                                        .id("settings-section-title")
                                                        .whitespace_nowrap()
                                                        .overflow_hidden()
                                                        .text_ellipsis()
                                                        .text_size(px(SETTINGS_TITLE_PX))
                                                        .text_color(tokens.text_primary),
                                                ),
                                        )
                                        .child({
                                            let actions = actions.clone();
                                            Button::new("settings-close")
                                                .icon(Icons::close(15.0, tokens.text_secondary))
                                                .small()
                                                .ghost()
                                                .w(px(30.0))
                                                .h(px(30.0))
                                                .rounded(px(ITEM_RADIUS))
                                                .tooltip(t(locale, TextKey::CloseTip))
                                                .on_click(move |_, window, cx| {
                                                    call(&actions.close, window, cx)
                                                })
                                        }),
                                )
                                .child(
                                    div()
                                        .id(("settings-body-scroll", active_tab as usize))
                                        .track_scroll(&actions.focus.scroll)
                                        .flex()
                                        .flex_col()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .min_h(px(0.0))
                                        .overflow_y_scroll()
                                        .px(px(SETTINGS_CONTENT_PAD_LEFT))
                                        .pb(px(SETTINGS_CONTENT_PAD_BOTTOM))
                                        .child(body)
                                        .with_animation(
                                            ("settings-tab-in", active_tab as usize),
                                            crate::motion::surface_in(),
                                            |el, p| el.opacity(p),
                                        ),
                                )
                                .children((active_tab == SettingsTab::Providers).then(|| {
                                    let can_delete =
                                        settings.profiles.len() > 1 && editing_profile_id.is_some();
                                    div()
                                        .flex_none()
                                        .w_full()
                                        .py(px(10.))
                                        .px(px(SETTINGS_CONTENT_PAD_LEFT))
                                        .border_t_1()
                                        .border_color(tokens.border_subtle)
                                        .children((!connection_text.is_empty()).then(|| {
                                            div()
                                                .id("connection-status-scroll")
                                                .max_h(px(52.))
                                                .overflow_y_scroll()
                                                .child(
                                                    Label::new(SharedString::from(connection_text))
                                                        .id("settings-connection-status")
                                                        .text_size(px(TEXT_SMALL_PX))
                                                        .text_color(connection_color),
                                                )
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .flex_wrap()
                                                .justify_end()
                                                .gap(px(8.0))
                                                .pt(px(2.0))
                                                .child({
                                                    let actions = actions.clone();
                                                    Button::new("settings-test")
                                                        .label(t(locale, TextKey::TestConnection))
                                                        .small()
                                                        .outline()
                                                        .on_click(move |_, window, cx| {
                                                            call(&actions.test, window, cx)
                                                        })
                                                })
                                                .children(can_delete.then(|| {
                                                    let actions = actions.clone();
                                                    Button::new("settings-delete")
                                                        .label(t(locale, TextKey::Delete))
                                                        .small()
                                                        .ghost()
                                                        .on_click(move |_, window, cx| {
                                                            call(
                                                                &actions.delete_profile,
                                                                window,
                                                                cx,
                                                            )
                                                        })
                                                }))
                                                .child({
                                                    let actions = actions.clone();
                                                    Button::new("settings-activate")
                                                        .label(t(locale, TextKey::UseThisProfile))
                                                        .small()
                                                        .outline()
                                                        .on_click(move |_, window, cx| {
                                                            call(&actions.activate, window, cx)
                                                        })
                                                })
                                                .child({
                                                    let actions = actions.clone();
                                                    Button::new("settings-save")
                                                        .label(t(locale, TextKey::SaveAndApply))
                                                        .small()
                                                        .primary()
                                                        .on_click(move |_, window, cx| {
                                                            call(&actions.save, window, cx)
                                                        })
                                                }),
                                        )
                                })),
                        ),
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_providers_tab(
    locale: Locale,
    settings: &AppSettings,
    editing_profile_id: Option<&str>,
    onboarding: bool,
    context_window_tokens: u32,
    auto_compact_ratio: f32,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let expanded = !onboarding || actions.focus.advanced;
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

    // Wire protocol of the profile on screen: OpenAI-compatible chat completions or Anthropic Messages.
    let current_kind = editing_profile(settings, editing_profile_id)
        .map(|profile| profile.kind)
        .unwrap_or_default();
    let mut kind_chips = div().flex().flex_row().gap(px(6.0));
    for (kind, label) in [
        (ProviderKind::OpenAi, "OpenAI 兼容"),
        (ProviderKind::Anthropic, "Anthropic Messages"),
    ] {
        let actions_ref = actions.clone();
        kind_chips = kind_chips.child(tool_choice_chip(
            SharedString::from(format!("settings-provider-kind-{}", kind.as_str())),
            SharedString::from(label),
            kind == current_kind,
            tokens,
            move |window, cx| {
                if let Some(cb) = &actions_ref.set_provider_kind {
                    cb(kind, window, cx);
                }
            },
        ));
    }

    let compact_percent = (auto_compact_ratio.clamp(0.0, 1.0) * 100.0).round() as u32;

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .child(
            actions
                .focus
                .mark(settings_card(tokens), &[TextKey::SavedProfiles], tokens)
                .child(
                    Label::new(t(locale, TextKey::SavedProfiles))
                        .id("settings-saved-profiles")
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary),
                )
                .child(profile_chips)
                .child(presets)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .pt(px(4.0))
                        .child(kind_chips),
                ),
        )
        .child(
            actions
                .focus
                .mark(
                    settings_card(tokens),
                    &[
                        TextKey::DisplayName,
                        TextKey::ModelLabel,
                        TextKey::ApiBaseUrlLabel,
                        TextKey::ApiKeyLabel,
                        TextKey::TestConnection,
                    ],
                    tokens,
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(10.0))
                        .child(field(
                            "display_name",
                            t(locale, TextKey::DisplayName),
                            &inputs.name,
                            tokens,
                        ))
                        .child(field(
                            "model",
                            t(locale, TextKey::ModelLabel),
                            &inputs.model,
                            tokens,
                        )),
                )
                .child(div().flex().flex_row().w_full().child(field(
                    "api_base",
                    t(locale, TextKey::ApiBaseUrlLabel),
                    &inputs.api_base,
                    tokens,
                )))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            Label::new(t(locale, TextKey::ApiKeyLabel))
                                .id("settings-api-key-label")
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(tokens.text_secondary),
                        )
                        .child(
                            div().flex().flex_row().items_center().gap(px(8.0)).child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .child(Input::new(&inputs.api_key).mask_toggle()),
                            ),
                        ),
                ),
        )
        .children(onboarding.then(|| {
            let actions = actions.clone();
            Button::new("toggle-provider-advanced")
                .ghost()
                .small()
                .icon(if expanded {
                    Icons::chevron_down(12., tokens.text_muted)
                } else {
                    Icons::chevron_right(12., tokens.text_muted)
                })
                .label(t(locale, TextKey::SectionAdvanced))
                .on_click(move |_, window, cx| call(&actions.toggle_advanced, window, cx))
        }))
        .children(expanded.then(|| {
            div()
                .flex()
                .flex_col()
                .w_full()
                .gap(px(14.))
                .child(
                    actions
                        .focus
                        .mark(
                            settings_card(tokens),
                            &[
                                TextKey::MaxStepsLabel,
                                TextKey::ContextWindowLabel,
                                TextKey::AutoCompactPctLabel,
                            ],
                            tokens,
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap(px(10.0))
                                .child(field(
                                    "max_steps",
                                    t(locale, TextKey::MaxStepsLabel),
                                    &inputs.max_steps,
                                    tokens,
                                ))
                                .child(field(
                                    "context_window",
                                    t(locale, TextKey::ContextWindowLabel),
                                    &inputs.context_window,
                                    tokens,
                                ))
                                .child(field(
                                    "compact_ratio",
                                    t(locale, TextKey::AutoCompactPctLabel),
                                    &inputs.compact_ratio,
                                    tokens,
                                )),
                        )
                        .child(
                            Label::new(SharedString::from(fmt_active_budget(
                                locale,
                                compact_percent,
                                context_window_tokens,
                            )))
                            .id("settings-active-budget")
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                        ),
                )
                .child(
                    actions
                        .focus
                        .mark(
                            settings_card(tokens),
                            &[TextKey::ProviderHeadersLabel, TextKey::McpServersLabel],
                            tokens,
                        )
                        .child(
                            Label::new(t(locale, TextKey::SectionAdvanced))
                                .id("settings-advanced-heading")
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(tokens.text_primary),
                        )
                        .child(textarea_field(
                            "provider_headers",
                            t(locale, TextKey::ProviderHeadersLabel),
                            &inputs.headers,
                            64.0,
                            tokens,
                        ))
                        .child(textarea_field(
                            "mcp_servers",
                            t(locale, TextKey::McpServersLabel),
                            &inputs.mcp_servers,
                            110.0,
                            tokens,
                        )),
                )
        }))
}

fn render_appearance_tab(
    locale: Locale,
    theme_mode: UiThemeMode,
    language_setting: LanguageSetting,
    font_scale: FontScale,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let detected = detect_system_locale();
    let auto_selected = language_setting == LanguageSetting::Auto;
    let mut lang_chips = div().flex().flex_row().flex_wrap().gap(px(6.0)).w_full();
    {
        let actions_ref = actions.clone();
        let hover_bg = tokens.hover;
        let bg = if auto_selected {
            tokens.active
        } else {
            tokens.surface_deep
        };
        let border = if auto_selected {
            tokens.accent
        } else {
            tokens.border
        };
        lang_chips = lang_chips.child(
            div()
                .id("settings-lang-auto")
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .h(px(30.0))
                .px(px(10.0))
                .rounded(px(PILL_RADIUS))
                .bg(bg)
                .border_1()
                .border_color(border)
                .hover(move |s| s.bg(hover_bg))
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    if let Some(cb) = &actions_ref.set_language {
                        cb(LanguageSetting::Auto, window, cx);
                    }
                })
                .child(Icons::globe(
                    12.0,
                    if auto_selected {
                        tokens.accent
                    } else {
                        tokens.text_secondary
                    },
                ))
                .child(
                    Label::new(SharedString::from(fmt_follow_system(locale, detected)))
                        .id("settings-lang-auto-label")
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_primary),
                ),
        );
    }

    for loc in ALL_LOCALES {
        let selected = language_setting == LanguageSetting::Fixed(loc);
        let actions_ref = actions.clone();
        let hover_bg = tokens.hover;
        let bg = if selected {
            tokens.active
        } else {
            tokens.surface_deep
        };
        let border = if selected {
            tokens.accent
        } else {
            tokens.border
        };
        lang_chips = lang_chips.child(
            div()
                .id(SharedString::from(format!("settings-lang-{}", loc.code())))
                .flex()
                .flex_row()
                .items_center()
                .h(px(30.0))
                .px(px(10.0))
                .rounded(px(PILL_RADIUS))
                .bg(bg)
                .border_1()
                .border_color(border)
                .hover(move |s| s.bg(hover_bg))
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    if let Some(cb) = &actions_ref.set_language {
                        cb(LanguageSetting::Fixed(loc), window, cx);
                    }
                })
                .child(
                    Label::new(loc.native_name())
                        .id(SharedString::from(format!(
                            "settings-lang-label-{}",
                            loc.code()
                        )))
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(if selected {
                            tokens.text_primary
                        } else {
                            tokens.text_secondary
                        }),
                ),
        );
    }

    let render_theme_card =
        |mode: UiThemeMode| {
            let selected = mode == theme_mode;
            let preview = ThemeTokens::for_mode(mode);
            let swatch_bg: Hsla = preview.canvas;
            let swatch_sidebar: Hsla = preview.sidebar;
            let swatch_bubble: Hsla = preview.user_bubble;
            let swatch_accent: Hsla = preview.accent;
            let border_col = if selected {
                tokens.accent
            } else {
                tokens.border_subtle
            };
            let title_label = match mode {
                UiThemeMode::PiDark => t(locale, TextKey::PiDarkName),
                UiThemeMode::PiLight => t(locale, TextKey::PiLightName),
                UiThemeMode::WarmDark => t(locale, TextKey::WarmDarkName),
                UiThemeMode::WarmLight => t(locale, TextKey::WarmLightName),
            };
            let caption = match mode {
                UiThemeMode::PiDark => "#181818 · Monochrome",
                UiThemeMode::PiLight => "#FFFFFF · Monochrome",
                UiThemeMode::WarmDark => "#262624 · Terracotta",
                UiThemeMode::WarmLight => "#FAF9F5 · Terracotta",
            };
            let actions_ref = actions.clone();

            div()
                .id(SharedString::from(format!("theme-card-{:?}", mode)))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .p(px(12.0))
                .rounded(px(CARD_RADIUS))
                .bg(tokens.surface)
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
                        .h(px(54.0))
                        .w_full()
                        .overflow_hidden()
                        .rounded(px(ITEM_RADIUS))
                        .border_1()
                        .border_color(tokens.border_subtle)
                        .child(div().w(px(30.0)).h_full().bg(swatch_sidebar))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .h_full()
                                .p(px(7.0))
                                .bg(swatch_bg)
                                .flex()
                                .flex_col()
                                .justify_between()
                                .child(
                                    div()
                                        .w(px(64.0))
                                        .h(px(9.0))
                                        .rounded_full()
                                        .bg(swatch_bubble),
                                )
                                .child(
                                    div().flex().flex_row().justify_end().child(
                                        div().size(px(11.0)).rounded_full().bg(swatch_accent),
                                    ),
                                ),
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
                            Label::new(title_label)
                                .id(SharedString::from(format!("theme-mode-title-{mode:?}")))
                                .text_size(px(TEXT_UI_PX))
                                .text_color(tokens.text_primary),
                        )
                        .children(selected.then(|| {
                            Label::new(t(locale, TextKey::ActiveBadge))
                                .id(SharedString::from(format!("theme-mode-active-{mode:?}")))
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.accent)
                        })),
                )
                .child(
                    div().w_full().min_w(px(0.0)).overflow_hidden().child(
                        Label::new(caption)
                            .id(SharedString::from(format!("theme-mode-caption-{mode:?}")))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                    ),
                )
        };

    let cards = div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .w_full()
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .w_full()
                .child(render_theme_card(UiThemeMode::PiDark))
                .child(render_theme_card(UiThemeMode::PiLight)),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .w_full()
                .child(render_theme_card(UiThemeMode::WarmDark))
                .child(render_theme_card(UiThemeMode::WarmLight)),
        );

    let font_options = [
        (FontScale::Compact, TextKey::FontCompact),
        (FontScale::Default, TextKey::FontDefault),
        (FontScale::Comfortable, TextKey::FontComfortable),
    ];
    let mut font_chips = div().flex().flex_row().gap(px(8.0)).w_full();
    for (scale, label_key) in font_options {
        let selected = font_scale == scale;
        let actions_ref = actions.clone();
        let hover_bg = tokens.hover;
        let bg = if selected {
            tokens.active
        } else {
            tokens.surface_deep
        };
        let border = if selected {
            tokens.accent
        } else {
            tokens.border
        };
        font_chips = font_chips.child(
            div()
                .id(SharedString::from(format!("settings-font-{scale:?}")))
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .h(px(32.0))
                .px(px(10.0))
                .rounded(px(ITEM_RADIUS))
                .bg(bg)
                .border_1()
                .border_color(border)
                .hover(move |s| s.bg(hover_bg))
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    if let Some(cb) = &actions_ref.set_font_scale {
                        cb(scale, window, cx);
                    }
                })
                .child(
                    Label::new(SharedString::from(format!(
                        "{} ({:.0}px)",
                        t(locale, label_key),
                        scale.body_px()
                    )))
                    .id(SharedString::from(format!("settings-font-lbl-{scale:?}")))
                    .text_size(px(TEXT_SMALL_PX))
                    .text_color(if selected {
                        tokens.text_primary
                    } else {
                        tokens.text_secondary
                    }),
                ),
        );
    }

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .min_w(px(0.0))
        .child(
            actions
                .focus
                .mark(
                    settings_card(tokens),
                    &[TextKey::ThemePaletteSection],
                    tokens,
                )
                .child(
                    Label::new(t(locale, TextKey::ThemePaletteSection))
                        .id("settings-theme-heading")
                        .text_size(px(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
                .child(cards),
        )
        .child(
            actions
                .focus
                .mark(settings_card(tokens), &[TextKey::LanguageSection], tokens)
                .child(
                    Label::new(t(locale, TextKey::LanguageSection))
                        .id("settings-lang-heading")
                        .text_size(px(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
                .child(lang_chips),
        )
        .child(
            actions
                .focus
                .mark(settings_card(tokens), &[TextKey::FontSizeSection], tokens)
                .child(
                    Label::new(t(locale, TextKey::FontSizeSection))
                        .id("settings-font-heading")
                        .text_size(px(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
                .child(font_chips),
        )
}

fn render_editor_tab(
    locale: Locale,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    actions
        .focus
        .mark(
            settings_card(tokens),
            &[TextKey::EditorCommandLabel],
            tokens,
        )
        .child(field(
            "editor_command",
            t(locale, TextKey::EditorCommandLabel),
            &inputs.editor_command,
            tokens,
        ))
        .child(
            Label::new(t(locale, TextKey::EditorHint))
                .id("settings-editor-hint")
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_muted),
        )
        .child(div().flex().flex_row().justify_end().pt(px(4.0)).child({
            let actions = actions.clone();
            Button::new("settings-editor-save")
                .label(t(locale, TextKey::SaveEditor))
                .small()
                .primary()
                .on_click(move |_, window, cx| call(&actions.save, window, cx))
        }))
}

///
/// Clicking a row starts recording; the next non-Escape keystroke replaces it, Escape or a
/// click on the "restore default" button clears the override. The recording write is handled
/// by `QuenchApp::record_shortcut`, so this function only emits intent.
fn render_shortcuts_tab(
    locale: Locale,
    settings: &AppSettings,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let overrides = &settings.keybindings;
    let recording = inputs.recording_shortcut.clone();

    let mut list = div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .p(px(12.0))
        .rounded(px(CARD_RADIUS))
        .bg(tokens.surface_deep);
    for group in SHORTCUT_GROUPS {
        list = list.child(
            div().px(px(4.0)).pt(px(6.0)).pb(px(2.0)).child(
                // `Label` defaults its id to the call site, so every label built on
                // this line would share one id once the loop runs more than once.
                Label::new(t(locale, group.label_key()))
                    .id(SharedString::from(format!("shortcut-group-{group:?}")))
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted),
            ),
        );
        for shortcut in shortcuts_in(group) {
            let keystroke = effective_keystroke(shortcut, overrides);
            let is_custom = overrides.contains_key(shortcut.id);
            let is_recording = recording.as_deref() == Some(shortcut.id);
            let id = shortcut.id;

            let record_action = actions.record_shortcut.clone();
            let clear_action = actions.set_shortcut.clone();
            let pill_id = SharedString::from(format!("shortcut-keys-{id}"));
            let pill_bg = if is_recording {
                tokens.surface
            } else {
                tokens.surface_deep
            };
            // `pretty_keystroke` allocates per frame, so the label owns its own copy.
            let pill_text = if is_recording {
                SharedString::from(t(locale, TextKey::ShortcutRecording))
            } else {
                SharedString::from(pretty_keystroke(&keystroke))
            };
            let mut pill = div()
                .id(pill_id)
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(ITEM_RADIUS))
                .bg(pill_bg)
                .border_1()
                .border_color(if is_recording {
                    tokens.accent
                } else {
                    tokens.border
                })
                .child(
                    Label::new(pill_text)
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(if is_recording {
                            tokens.accent
                        } else {
                            tokens.text_secondary
                        }),
                );
            if !is_recording && let Some(action) = record_action {
                pill = pill.on_click(move |_, window, cx| action(id, window, cx));
            }
            list = list.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .py(px(3.0))
                    .child(
                        Label::new(t(locale, shortcut.label_key))
                            .id(SharedString::from(format!("shortcut-label-{}", id)))
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(tokens.text_primary),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(if is_custom {
                                div()
                                    .id(SharedString::from(format!("shortcut-reset-{}", id)))
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(ITEM_RADIUS))
                                    .child(
                                        Label::new(t(locale, TextKey::ShortcutReset))
                                            .text_size(px(TEXT_MICRO_PX))
                                            .text_color(tokens.text_muted),
                                    )
                                    .on_click(move |_, window, cx| {
                                        if let Some(action) = &clear_action {
                                            action(id, None, window, cx);
                                        }
                                    })
                                    .into_any_element()
                            } else {
                                div().into_any_element()
                            })
                            .child(pill),
                    ),
            );
        }
    }

    actions
        .focus
        .mark(div(), &[TextKey::ShortcutsTitle], tokens)
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(
            Label::new(t(locale, TextKey::ShortcutsTitle))
                .id("settings-shortcuts-heading")
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(
            Label::new(t(locale, TextKey::ShortcutsEditableHint))
                .id("settings-shortcuts-hint")
                .text_size(px(TEXT_MICRO_PX))
                .text_color(tokens.text_muted),
        )
        .child(list)
}

fn render_tools_tab(
    locale: Locale,
    computer_use: bool,
    tool_permissions: &std::collections::BTreeMap<String, ToolPermission>,
    subagent_depth: usize,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let mut chips = div().flex().flex_row().gap(px(6.0));
    for (enabled, key) in [
        (true, TextKey::ComputerUseOn),
        (false, TextKey::ComputerUseOff),
    ] {
        let selected = enabled == computer_use;
        let actions_ref = actions.clone();
        let hover_bg = tokens.hover;
        let bg = if selected {
            tokens.active
        } else {
            tokens.surface_deep
        };
        let border = if selected {
            tokens.accent
        } else {
            tokens.border
        };
        chips = chips.child(
            div()
                .id(SharedString::from(format!("settings-computer-{enabled}")))
                .flex()
                .items_center()
                .h(px(30.0))
                .px(px(12.0))
                .rounded(px(PILL_RADIUS))
                .bg(bg)
                .border_1()
                .border_color(border)
                .hover(move |s| s.bg(hover_bg))
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    if let Some(cb) = &actions_ref.set_computer_use {
                        cb(enabled, window, cx);
                    }
                })
                .child(
                    Label::new(t(locale, key))
                        .id(SharedString::from(format!(
                            "settings-computer-label-{enabled}"
                        )))
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(if selected {
                            tokens.text_primary
                        } else {
                            tokens.text_secondary
                        }),
                ),
        );
    }

    // One row per built-in tool: its name on the left, the three policies on the right.
    let mut permission_rows = div().flex().flex_col().gap(px(6.0)).w_full();
    for name in quench_core::builtin_tool_names() {
        let current = tool_permissions
            .get(&name)
            .copied()
            .unwrap_or(ToolPermission::Ask);
        let mut choices = div().flex().flex_row().flex_wrap().gap(px(6.0));
        for (choice, key) in [
            (ToolPermission::Allow, TextKey::Allow),
            (ToolPermission::Ask, TextKey::PermissionAsk),
            (ToolPermission::Deny, TextKey::Deny),
        ] {
            let actions_ref = actions.clone();
            let tool = name.clone();
            choices = choices.child(tool_choice_chip(
                SharedString::from(format!("settings-tool-{}-{}", name, choice.as_str())),
                SharedString::from(t(locale, key)),
                choice == current,
                tokens,
                move |window, cx| {
                    if let Some(cb) = &actions_ref.set_tool_permission {
                        cb(&tool, choice, window, cx);
                    }
                },
            ));
        }
        permission_rows = permission_rows.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    Label::new(SharedString::from(name.clone()))
                        .id(SharedString::from(format!("settings-tool-name-{name}")))
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary),
                )
                .child(choices),
        );
    }

    let mut depth_chips = div().flex().flex_row().gap(px(6.0));
    for depth in 1..=3usize {
        let actions_ref = actions.clone();
        depth_chips = depth_chips.child(tool_choice_chip(
            SharedString::from(format!("settings-subagent-depth-{depth}")),
            SharedString::from(depth.to_string()),
            depth == subagent_depth,
            tokens,
            move |window, cx| {
                if let Some(cb) = &actions_ref.set_subagent_depth {
                    cb(depth, window, cx);
                }
            },
        ));
    }

    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(
            actions
                .focus
                .mark(div(), &[TextKey::ComputerUseLabel], tokens)
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .p(px(12.0))
                .rounded(px(CARD_RADIUS))
                .bg(tokens.surface_deep)
                .child(
                    Label::new(t(locale, TextKey::ComputerUseLabel))
                        .id("settings-computer-use-label")
                        .text_size(px(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
                .child(chips),
        )
        .child(
            Label::new(t(locale, TextKey::ComputerUseHint))
                .id("settings-computer-use-hint")
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_muted),
        )
        .child(
            actions
                .focus
                .mark(div(), &[TextKey::ToolsPermissionsTitle], tokens)
                .flex()
                .flex_col()
                .gap(px(8.0))
                .p(px(12.0))
                .rounded(px(CARD_RADIUS))
                .bg(tokens.surface_deep)
                .child(
                    Label::new(t(locale, TextKey::ToolsPermissionsTitle))
                        .id("settings-tool-permissions-title")
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_primary),
                )
                .child(permission_rows),
        )
        .child(
            actions
                .focus
                .mark(div(), &[TextKey::ToolsSubagentDepthTitle], tokens)
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .p(px(12.0))
                .rounded(px(CARD_RADIUS))
                .bg(tokens.surface_deep)
                .child(
                    Label::new(t(locale, TextKey::ToolsSubagentDepthTitle))
                        .id("settings-subagent-depth-title")
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_primary),
                )
                .child(depth_chips),
        )
}

/// One pill-shaped choice in the Tools tab, mirroring the computer-use chips.
fn tool_choice_chip(
    id: SharedString,
    label: SharedString,
    selected: bool,
    tokens: &ThemeTokens,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let hover_bg = tokens.hover;
    let bg = if selected {
        tokens.active
    } else {
        tokens.surface_deep
    };
    let border = if selected {
        tokens.accent
    } else {
        tokens.border
    };
    let text_color = if selected {
        tokens.text_primary
    } else {
        tokens.text_secondary
    };
    div()
        .id(id.clone())
        .flex()
        .items_center()
        .h(px(30.0))
        .px(px(12.0))
        .rounded(px(PILL_RADIUS))
        .bg(bg)
        .border_1()
        .border_color(border)
        .hover(move |s| s.bg(hover_bg))
        .cursor_pointer()
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(
            Label::new(label)
                .id(id)
                .text_size(px(TEXT_SMALL_PX))
                .text_color(text_color),
        )
}

fn settings_card(tokens: &ThemeTokens) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .w_full()
        .p(px(16.0))
        .rounded(px(CARD_RADIUS))
        .bg(tokens.tile)
}

fn textarea_field(
    key: &'static str,
    label: &'static str,
    input: &Entity<TextareaState>,
    height_px: f32,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .w_full()
        .min_w(px(0.0))
        .child(
            Label::new(label)
                .id(SharedString::from(format!("settings-field-{key}")))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_secondary),
        )
        .child(
            div()
                .w_full()
                .rounded(px(ITEM_RADIUS))
                .bg(tokens.surface)
                .border_1()
                .border_color(tokens.border_subtle)
                .px(px(8.0))
                .py(px(6.0))
                .child(
                    Textarea::new(input)
                        .h(px(height_px))
                        .appearance(false)
                        .bordered(false),
                ),
        )
}

fn field(
    key: &'static str,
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
                .id(SharedString::from(format!("settings-field-{key}")))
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
            kind: quench_core::ProviderKind::OpenAi,
            api_base: "https://api.example.com/v1".to_string(),
            model: "test-model".to_string(),
            api_key: "sk-secret".to_string(),
            max_steps: 8,
            context_window_tokens: 32_768,
            auto_compact_ratio: 0.6,
            headers: Default::default(),
            supports_vision: true,
            supports_tools: true,
            supports_reasoning: false,
        }
    }

    #[test]
    fn header_text_round_trips_through_the_panel_format() {
        let mut headers = std::collections::BTreeMap::new();
        headers.insert("X-Team".to_string(), "core".to_string());
        headers.insert("Authorization".to_string(), "Bearer a:b".to_string());

        let text = render_headers(&headers);
        assert_eq!(parse_headers(&text), headers);
    }

    #[test]
    fn header_parsing_skips_blank_and_malformed_lines() {
        let parsed =
            parse_headers("\n   \nX-A: 1\nno-colon-here\n: orphan\nX-B:\nX-C:  spaced  \n");

        let mut expected = std::collections::BTreeMap::new();
        expected.insert("X-A".to_string(), "1".to_string());
        expected.insert("X-C".to_string(), "spaced".to_string());
        assert_eq!(parsed, expected);
    }

    #[test]
    fn empty_header_text_clears_every_header() {
        assert!(parse_headers("").is_empty());
        assert!(parse_headers("   \n\n").is_empty());
        assert!(render_headers(&std::collections::BTreeMap::new()).is_empty());
    }

    #[test]
    fn editing_profile_prefers_the_requested_id() {
        let settings = AppSettings {
            active_profile_id: Some("a".to_string()),
            profiles: vec![profile("a"), profile("b")],
            editor_command: None,
            ..AppSettings::default()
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
        let (text, _) = connection_line(Locale::En, &ConnectionTestState::Idle, &tokens);
        assert!(text.is_empty());

        let (text, _) = connection_line(Locale::En, &ConnectionTestState::Testing, &tokens);
        assert!(text.contains("Testing"));

        let (text, _) = connection_line(
            Locale::En,
            &ConnectionTestState::Succeeded {
                message: "ok".to_string(),
                latency_ms: 42,
            },
            &tokens,
        );
        assert!(text.contains("ok"));
        assert!(text.contains("42 ms"));

        let (text, _) = connection_line(
            Locale::En,
            &ConnectionTestState::Failed {
                message: "bad key".to_string(),
            },
            &tokens,
        );
        assert_eq!(text, "bad key");

        // The probing line follows the UI language.
        let (en, _) = connection_line(Locale::En, &ConnectionTestState::Testing, &tokens);
        let (zh, _) = connection_line(Locale::ZhCn, &ConnectionTestState::Testing, &tokens);
        assert_ne!(en, zh);
        assert_eq!(zh, t(Locale::ZhCn, TextKey::TestingConnection));
    }
}
