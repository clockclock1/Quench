//! Centered modal Settings drawer (`Providers` / `Appearance` / `Editor`).
//!
//! Opens over a semi-transparent backdrop (click outside or press `Esc` to dismiss). Edits the
//! in-memory copy held by `WorkbenchState::settings` and persists via `BridgeCommand::SaveSettings`
//! on the background Tokio thread.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use super::settings_controls::{
    field_chrome, search_field, segment_button, segment_track, slider_track, value_badge,
};
use gpui_kit::AnimationExt as _;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::base::slider::{Slider, SliderEvent, SliderState, SliderValue};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, AppContext as _, Context, DismissEvent, ElementId, Entity, FocusHandle, Focusable as _,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, MouseButton, ParentElement, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled, Subscription, WeakEntity, Window, div,
    px, rgb,
};
use quench_core::settings::SidebarModule;
use quench_core::{
    AgentMode, AppSettings, DiscoveredExternalSession, ModeDefinition, ModeSource, PermissionMode,
    ProjectRecord, ProviderKind, ProviderProfile, ReleaseAsset, ReleaseInfo, ScheduledTask,
    StorageStats, ThinkingLevel, ToolPermission, TurnPermissionCeiling, WebSearchBackend,
    WebUiStatus,
};

use super::settings_controls::AnimatedSwitch;
use crate::bridge::SkillSummary;

use crate::i18n::{
    ALL_LOCALES, LanguageSetting, Locale, TextKey, detect_system_locale, fmt_follow_system, t,
};
use crate::icons::Icons;
use crate::shortcuts::{
    EMERGENCY_STOP_ID, SHORTCUT_GROUPS, configured_keystroke, pretty_keystroke, shortcuts_in,
};
use crate::state::{ConnectionTestState, SettingsGroup, SettingsTab, UiStyle, UiThemeMode};
use crate::theme::{
    AppearanceTypography, CARD_RADIUS, FORM_CARD_PADDING, FORM_LABEL_GAP, FORM_ROW_GAP, FontScale,
    ITEM_RADIUS, PILL_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, TEXT_UI_PX, ThemeTokens,
};

/// Width of the settings rail at the regular breakpoint.
pub const SETTINGS_NAV_WIDTH: f32 = 212.0;
/// Height of one settings rail row (compact so all 17 destinations fit without clipping).
pub const SETTINGS_ROW_HEIGHT: f32 = 30.0;
/// Interior padding of the settings content column.
pub const SETTINGS_CONTENT_PAD_TOP: f32 = 20.0;
/// See SETTINGS_CONTENT_PAD_TOP.
pub const SETTINGS_CONTENT_PAD_RIGHT: f32 = 28.0;
/// See SETTINGS_CONTENT_PAD_TOP.
pub const SETTINGS_CONTENT_PAD_BOTTOM: f32 = 28.0;
/// See SETTINGS_CONTENT_PAD_TOP.
pub const SETTINGS_CONTENT_PAD_LEFT: f32 = 28.0;
/// Section heading size inside the content pane.
pub const SETTINGS_TITLE_PX: f32 = 20.0;
/// Maximum settings dialog width.
pub const SETTINGS_MAX_WIDTH: f32 = 1080.0;
/// Maximum settings dialog height.
pub const SETTINGS_MAX_HEIGHT: f32 = 760.0;
/// Corner radius of the settings dialog.
pub const SETTINGS_RADIUS: f32 = 16.0;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum ModeEditorTab {
    #[default]
    Mode,
    Prompt,
}

/// Compact read-only snapshot for the Projects, Modes, and Network & Sync settings tabs.
pub struct ExtendedSettingsView<'a> {
    pub instructions: &'a [(String, usize)],
    pub memory_feedback: Option<&'a (bool, String)>,
    pub modes: &'a [ModeDefinition],
    pub active_custom_mode_id: Option<&'a str>,
    pub active_custom_mode_matches: bool,
    pub can_select_custom_mode: bool,
    pub new_mode_read_only: bool,
    pub mode_editor_tab: ModeEditorTab,
    pub mode_feedback: Option<&'a (bool, String)>,
    pub mcp_editor_id: Option<&'a str>,
    pub mcp_editor_http: bool,
    pub mcp_editor_saving: bool,
    pub mcp_test_status: &'a HashMap<String, Option<Result<usize, String>>>,
    pub scheduled_tasks: &'a [ScheduledTask],
    pub scheduled_runs: &'a [quench_core::ScheduledRunRecord],
    pub webui_status: Option<&'a WebUiStatus>,
    pub webui_error: Option<&'a str>,
    pub latest_release: Option<&'a ReleaseInfo>,
    pub update_check_error: Option<&'a str>,
    pub checking_updates: bool,
    pub settings_search: &'a str,
    pub provider_editor_open: bool,
    pub projects: &'a [ProjectRecord],
    pub project_sessions: &'a [quench_core::SessionMeta],
    pub expanded_project_card: Option<&'a str>,
    pub project_query: &'a str,
    pub catalog_queries: &'a [String; 3],
    pub catalog_editor: Option<SettingsTab>,
    pub projects_sort_by_name: bool,
    pub project_add_pending: bool,
    pub project_feedback: Option<&'a (bool, String)>,
    pub discovered_external_sessions: &'a [DiscoveredExternalSession],
    pub external_scan_done: bool,
    pub export_feedback: Option<&'a (bool, String)>,
    pub relocate_feedback: Option<&'a (bool, String)>,
    pub relocate_destination: Option<&'a std::path::Path>,
    pub update_download_feedback: Option<&'a (bool, String)>,
    pub staged_update_asset: Option<&'a quench_core::ReleaseAsset>,
    /// Last local install did not complete; retained package must still match this release.
    pub update_install_failed: bool,
    pub update_handoff_status: Option<String>,
    /// Mirrors the workbench exit guard. Downloading remains possible during work.
    pub update_work_busy: bool,
    /// One confirmed, process-local installation is waiting for idle.
    pub update_queued: bool,
    /// True only for this installed application and its supported installer type.
    pub update_silent_supported: bool,
    pub downloading_update: bool,
    pub update_download_bytes: Option<(u64, u64)>,
    pub update_download_speed: Option<u64>,
}

/// Tracks a native picker without extending its lifetime past its trigger.
#[derive(Default)]
struct AppearancePicker {
    state: Rc<RefCell<AppearancePickerState>>,
}

#[derive(Default)]
struct AppearancePickerState {
    open: bool,
    epoch: usize,
    menu: Option<WeakEntity<PopupMenu>>,
}

impl AppearancePicker {
    fn attach(
        &self,
        trigger: Button,
        build: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> impl IntoElement {
        AnimatedSettingsPicker {
            trigger,
            state: self.state.clone(),
            build: Rc::new(build),
        }
    }

    fn dismiss(&self, cx: &mut App) -> bool {
        let menu = {
            let mut state = self.state.borrow_mut();
            if !state.open {
                return false;
            }
            state.open = false;
            state.menu.as_ref().and_then(WeakEntity::upgrade)
        };
        if let Some(menu) = menu {
            menu.update(cx, |_, cx| cx.emit(DismissEvent));
            true
        } else {
            false
        }
    }
}

type PickerBuilder = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

/// Uses the native PopupMenu (keyboard selection, accessibility, and dismiss events) inside
/// a GPUI Popover. Only the anchored visual entrance is customized.
#[derive(IntoElement)]
struct AnimatedSettingsPicker {
    trigger: Button,
    state: Rc<RefCell<AppearancePickerState>>,
    build: PickerBuilder,
}

impl RenderOnce for AnimatedSettingsPicker {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use gpui_kit::component::FocusableExt as _;
        // Preserve the native Popover trigger; gate only the visible focus ink.
        let focus_ring = self.trigger.is_focus_ring_enabled() && window.last_input_was_keyboard();
        self.trigger = self.trigger.focus_ring(focus_ring);
        let trigger_id = self
            .trigger
            .interactivity()
            .element_id
            .clone()
            .unwrap_or(0.into());
        let menu_slot = window.use_keyed_state(
            ElementId::NamedChild(trigger_id.clone().into(), "settings-picker-menu".into()),
            cx,
            |_, _| None::<Entity<PopupMenu>>,
        );
        let close_slot = menu_slot.clone();
        let open_state = self.state.clone();
        let focus_state = self.state;
        let builder = self.build;

        Popover::new(ElementId::NamedChild(
            trigger_id.into(),
            "settings-picker".into(),
        ))
        .appearance(false)
        .overlay_closable(false)
        .anchor(gpui_kit::Anchor::TopRight)
        .trigger(self.trigger)
        .on_open_change(move |open, _, cx| {
            let mut state = open_state.borrow_mut();
            state.open = *open;
            if *open {
                state.epoch = state.epoch.wrapping_add(1);
            } else {
                state.menu = None;
                close_slot.update(cx, |menu, _| *menu = None);
            }
        })
        .content(move |_, window, cx| {
            let existing = menu_slot.read(cx).clone();
            let menu = existing.unwrap_or_else(|| {
                let builder = builder.clone();
                let menu = PopupMenu::build(window, cx, move |menu, window, cx| {
                    builder(menu, window, cx)
                });
                menu_slot.update(cx, |slot, _| *slot = Some(menu.clone()));
                focus_state.borrow_mut().menu = Some(menu.downgrade());
                let popover = cx.entity().downgrade();
                window
                    .subscribe(&menu, cx, move |_, _: &DismissEvent, window, cx| {
                        if let Some(popover) = popover.upgrade() {
                            popover.update(cx, |state, cx| state.dismiss(window, cx));
                        }
                    })
                    .detach();
                // Defer once: prepaint must not report two focused accessibility nodes.
                let menu_focus = menu.focus_handle(cx);
                let popover = cx.entity().downgrade();
                window.defer(cx, move |window, cx| {
                    if popover
                        .upgrade()
                        .is_some_and(|entity| entity.read(cx).is_open())
                    {
                        menu_focus.focus(window, cx);
                    }
                });
                menu
            });
            div().relative().child(menu).with_animation(
                ("settings-picker-open", focus_state.borrow().epoch),
                crate::motion::enter(crate::motion::FAST_MS),
                |surface, p| surface.top(px(-4. * (1. - p))).opacity(0.8 + 0.2 * p),
            )
        })
    }
}

#[derive(Default)]
struct AppearancePickers {
    theme: AppearancePicker,
    language: AppearancePicker,
    ui_font_family: AppearancePicker,
    reply_font_family: AppearancePicker,
    prompt_message_size: AppearancePicker,
    code_font_family: AppearancePicker,
    voice_provider: AppearancePicker,
    sidebar_count: AppearancePicker,
}

#[derive(Clone, Copy)]
pub(crate) enum ModelAdvancedChange {
    ToggleThinking(ThinkingLevel),
    DefaultThinking(Option<ThinkingLevel>),
    Vision(Option<bool>),
    ReasoningEffort(Option<bool>),
    ContextWindow(Option<u32>),
    MaxOutput(Option<u32>),
}

type ModelAdvancedHandler = Rc<dyn Fn(String, ModelAdvancedChange, &mut Window, &mut App)>;

pub(crate) struct ProviderModelFields {
    alias: Entity<InputState>,
    context: Entity<InputState>,
    output: Entity<InputState>,
    adaptive_base: Entity<InputState>,
    pub(crate) subscriptions: Vec<Subscription>,
}

fn model_advanced_limit(value: &str, min: u32) -> Result<Option<u32>, ()> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    let text = value.trim().to_ascii_lowercase();
    let (digits, scale) = [
        ("mi", 1_048_576_u64),
        ("ki", 1024),
        ("m", 1_000_000),
        ("k", 1000),
    ]
    .into_iter()
    .find_map(|(unit, scale)| text.strip_suffix(unit).map(|n| (n.trim(), scale)))
    .unwrap_or((text.as_str(), 1));
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit())
        || fraction.len() > 6
        || (digits.contains('.') && (fraction.is_empty() || scale == 1))
    {
        return Err(());
    }
    let whole: u32 = whole.parse().map_err(|_| ())?;
    let denominator = 10_u64.pow(fraction.len() as u32);
    let decimal = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<u64>().map_err(|_| ())?
    };
    let numerator = decimal * scale;
    if numerator % denominator != 0 {
        return Err(());
    }
    let tokens = u64::from(whole) * scale + numerator / denominator;
    u32::try_from(tokens)
        .ok()
        .filter(|n| (min..=16_000_000).contains(n))
        .map(Some)
        .ok_or(())
}

/// Optional exact-model adaptive output base. No value means the existing fixed/native cap.
fn adaptive_output_base(
    value: &str,
    max: Option<u32>,
    context: Option<u32>,
) -> Result<Option<u32>, ()> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    let base: u32 = value.parse().map_err(|_| ())?;
    let max = max.ok_or(())?;
    if base == 0
        || base >= max
        || max > quench_core::config::MAX_ADAPTIVE_OUTPUT_TOKENS
        || context.is_some_and(|c| max >= c)
    {
        return Err(());
    }
    Ok(Some(base))
}

impl ProviderModelFields {
    pub(crate) fn new(
        locale: Locale,
        config: &quench_core::ProviderModelOverride,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let make = |placeholder: SharedString, value: String, window: &mut Window, cx: &mut App| {
            let field = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            field.update(cx, |input, cx| input.set_value(value, window, cx));
            field
        };
        let automatic = || SharedString::from(model_copy(locale, "Auto", "自动", "自動"));
        Self {
            alias: make(
                model_copy(locale, "Model alias", "模型别名", "模型別名").into(),
                config.alias.clone().unwrap_or_default(),
                window,
                cx,
            ),
            context: make(
                automatic(),
                config
                    .context_window_tokens
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
                window,
                cx,
            ),
            output: make(
                automatic(),
                config
                    .max_output_tokens
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
                window,
                cx,
            ),
            adaptive_base: make(
                model_copy(locale, "Off (optional)", "关闭（可选）", "關閉（選填）").into(),
                config
                    .adaptive_output_base_tokens
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
                window,
                cx,
            ),
            subscriptions: Vec::new(),
        }
    }

    pub(crate) fn inputs(&self) -> [Entity<InputState>; 4] {
        [
            self.alias.clone(),
            self.context.clone(),
            self.output.clone(),
            self.adaptive_base.clone(),
        ]
    }

    pub(crate) fn read_into(
        &self,
        draft: &mut quench_core::ProviderModelOverride,
        cx: &App,
    ) -> Result<(), ()> {
        let alias = read(&self.alias, cx);
        let alias = alias.trim();
        if alias.chars().count() > 100 || alias.chars().any(char::is_control) {
            return Err(());
        }
        draft.alias = (!alias.is_empty()).then(|| alias.to_owned());
        draft.context_window_tokens = model_advanced_limit(&read(&self.context, cx), 1024)?;
        draft.max_output_tokens = model_advanced_limit(&read(&self.output, cx), 1)?;
        draft.adaptive_output_base_tokens = adaptive_output_base(
            &read(&self.adaptive_base, cx),
            draft.max_output_tokens,
            draft.context_window_tokens,
        )?;
        if matches!((draft.context_window_tokens, draft.max_output_tokens), (Some(context), Some(output)) if output > context)
        {
            return Err(());
        }
        Ok(())
    }
}

pub(crate) fn service_permits_thinking_level(
    live: Option<&quench_core::ProviderModelMetadata>,
    level: ThinkingLevel,
) -> bool {
    level == ThinkingLevel::Off
        || !live.is_some_and(|metadata| {
            metadata.supports_reasoning == Some(false)
                || metadata
                    .reasoning_levels
                    .as_ref()
                    .is_some_and(|levels| !levels.contains(&level))
        })
}

pub(crate) fn provider_model_draft_thinking(
    manual: Option<&quench_core::ProviderModelOverride>,
    published: Option<&quench_core::ProviderModelMetadata>,
) -> Vec<ThinkingLevel> {
    if let Some(levels) = manual.and_then(|m| m.reasoning_levels.as_ref()) {
        return levels.clone();
    }
    if let Some(published) = published {
        if published.supports_reasoning == Some(false) {
            return vec![];
        }
        if let Some(levels) = &published.reasoning_levels {
            return levels.clone();
        }
    }
    vec![]
}

/// Input entities bound by the Settings modal.
pub struct SettingsInputs {
    pub agent_guide_open: bool,
    pub guide_note: Option<String>,
    settings_scope: FocusHandle,
    rail_scroll: gpui_kit::ScrollHandle,
    rail_wheel: Rc<RefCell<crate::motion::SmoothWheelState>>,
    body_wheel: Rc<RefCell<crate::motion::SmoothWheelState>>,
    catalog_wheel: Rc<RefCell<crate::motion::SmoothWheelState>>,
    configured_wheel: Rc<RefCell<crate::motion::SmoothWheelState>>,
    rail_focus: [FocusHandle; SettingsTab::ALL.len()],
    rail_last_reveal: Cell<Option<(usize, f32)>>,
    provider_scope: FocusHandle,
    pub(crate) provider_form_scroll: gpui_kit::ScrollHandle,
    mcp_scope: FocusHandle,
    appearance_pickers: AppearancePickers,
    project_actions_menu: AppearancePicker,
    ui_scale_slider: Entity<AppearanceScaleSlider>,
    reply_scale_slider: Entity<AppearanceScaleSlider>,
    installed_fonts: Rc<[String]>,
    /// Provider display name.
    pub name: Entity<InputState>,
    /// OpenAI-compatible base URL.
    pub api_base: Entity<InputState>,
    /// Model identifier.
    pub model: Entity<InputState>,
    /// API key (created masked with `.mask_toggle()`).
    pub api_key: Entity<InputState>,
    /// Provider protocol, identity and model enrollment are local until Save.
    pub(crate) provider_kind_draft: Option<ProviderKind>,
    pub(crate) provider_preset_draft: Option<ProviderProfile>,
    pub(crate) provider_model_draft: Vec<String>,
    pub(crate) provider_discovered_models: Vec<String>,
    pub(crate) provider_editor_default_model: String,
    pub(crate) provider_discovered_metadata: BTreeMap<String, quench_core::ProviderModelMetadata>,
    pub(crate) provider_enrolled_metadata: BTreeMap<String, quench_core::ProviderModelMetadata>,
    // Exact draft route for the offline lookup, never a persisted endpoint fact.
    pub(crate) provider_catalog_base: String,
    pub(crate) provider_initial_models: BTreeSet<String>,
    pub(crate) provider_touched_thinking_defaults: BTreeSet<String>,
    pub(crate) provider_model_overrides: BTreeMap<String, quench_core::ProviderModelOverride>,
    pub(crate) provider_model_fields: BTreeMap<String, ProviderModelFields>,
    pub(crate) provider_expanded_model: Option<String>,
    pub(crate) provider_default_picker_open: bool,
    pub(crate) provider_connection_open: bool,
    pub(crate) provider_manual_entry_open: bool,
    pub(crate) provider_model_filter: String,
    pub(crate) provider_model_search: Entity<InputState>,
    pub(crate) provider_chosen_search: Entity<InputState>,
    pub(crate) provider_chosen_query: String,
    pub(crate) provider_preset_search: Entity<InputState>,
    pub(crate) provider_preset_query: String,
    pub(crate) provider_catalog_scroll: gpui_kit::ScrollHandle,
    pub(crate) provider_configured_scroll: gpui_kit::ScrollHandle,
    pub(crate) provider_manual_model: Entity<InputState>,
    /// Optional external editor command (`code -g`, `hx {path}:{line}`, etc.).
    pub editor_command: Entity<InputState>,
    /// MCP servers as JSON, in the shape `parse_server_configs` accepts (multiline textarea).
    pub mcp_servers: Entity<TextareaState>,
    /// Visual MCP form: new server name.
    pub mcp_name: Entity<InputState>,
    /// Visual MCP form: stdio command or HTTP URL.
    pub mcp_target: Entity<InputState>,
    pub mcp_url: Entity<InputState>,
    pub mcp_editor_trigger: FocusHandle,
    pub mcp_secret_map: Entity<InputState>,
    /// Visual MCP form: space-separated arguments for stdio servers.
    pub mcp_args: Entity<InputState>,
    /// Skills tab creator: skill display name.
    pub skill_name: Entity<InputState>,
    /// Skills tab creator: short one-line description.
    pub skill_desc: Entity<InputState>,
    /// Skills tab creator: Markdown instruction body.
    pub skill_body: Entity<TextareaState>,
    /// Subagents tab creator: persona display name.
    pub subagent_name: Entity<InputState>,
    /// Subagents tab creator: short description.
    pub subagent_desc: Entity<InputState>,
    /// Subagents tab creator: optional preferred model override.
    pub subagent_model: Entity<InputState>,
    /// Subagents tab creator: optional fallback model.
    pub subagent_fallback: Entity<InputState>,
    /// Subagents tab creator: persona system prompt.
    pub subagent_prompt: Entity<TextareaState>,
    /// Projects & Memory tab: `.quench/MEMORY.md` Markdown editor.
    pub project_memory: Entity<TextareaState>,
    /// User-level instructions stored in local settings, separate from project files.
    pub global_instructions: Entity<TextareaState>,
    /// Modes tab creator: mode display name.
    pub mode_name: Entity<InputState>,
    /// Modes tab creator: one-line description.
    pub mode_desc: Entity<InputState>,
    /// Modes tab creator: optional step ceiling.
    pub mode_steps: Entity<InputState>,
    /// Modes tab creator: optional comma-separated allowed tools.
    pub mode_tools: Entity<InputState>,
    /// Modes tab creator: Markdown system prompt body.
    pub mode_body: Entity<TextareaState>,
    /// Network tab: proxy URL (`http://...` or `socks5h://...`).
    pub proxy_url: Entity<InputState>,
    /// Network tab: `NO_PROXY` bypass host list.
    pub proxy_no_proxy: Entity<InputState>,
    /// Automation tab: scheduled task name.
    pub sched_name: Entity<InputState>,
    /// Automation tab: interval in minutes.
    pub sched_interval: Entity<InputState>,
    /// Automation tab: prompt sent when task fires.
    pub sched_prompt: Entity<InputState>,
    /// Optional scheduled model override.
    pub sched_model: Entity<InputState>,
    /// Optional operating mode override.
    pub sched_mode: Entity<InputState>,
    /// Optional permission override.
    pub sched_permission: Entity<InputState>,
    /// Automation tab: LAN WebUI TCP port.
    pub webui_port: Entity<InputState>,
    pub webui_password: Entity<InputState>,
    /// Command id of the shortcut currently being recorded, if any.
    pub recording_shortcut: Option<String>,
    /// Global settings search filter input.
    pub settings_search: Entity<InputState>,
    /// Web search backend endpoint URL or API key.
    pub web_search_arg: Entity<InputState>,
    /// Max directly activated tools when tool budget is enabled.
    pub tool_budget_max: Entity<InputState>,
    /// Draft model idle timeout, measured in seconds (zero disables the watchdog).
    pub model_idle_timeout: Entity<InputState>,
    /// Dedicated image generation model name.
    pub image_gen_model: Entity<InputState>,
    /// Dedicated image generation output size.
    pub image_gen_size: Entity<InputState>,
    /// Dedicated image generation quality preset.
    pub image_gen_quality: Entity<InputState>,
    /// Dedicated video generation model name (`""` = auto-detect).
    pub video_gen_model: Entity<InputState>,
    /// Dedicated video generation resolution (e.g. `1280x720`).
    pub video_gen_size: Entity<InputState>,
    /// Dedicated video generation duration in seconds (optional).
    pub video_gen_duration: Entity<InputState>,
    /// Remote speech-to-text model name.
    pub voice_stt_model: Entity<InputState>,
    /// Voice language hint (`zh`, `en`, ...).
    pub voice_language: Entity<InputState>,
    /// Local whisper-cli binary path.
    pub voice_local_bin: Entity<InputState>,
    /// Local whisper gguf/bin model file path.
    pub voice_local_model: Entity<InputState>,
    /// External path grant directory input.
    pub external_grant_path: Entity<InputState>,
    /// Projects tab: Git repository URL to clone.
    pub project_clone_url: Entity<InputState>,
    /// Search within the project archive, independent of Settings navigation search.
    pub project_query: Entity<InputState>,
    pub catalog_query: [Entity<InputState>; 3],
    /// Projects tab: local destination folder for git clone.
    pub project_clone_dest: Entity<InputState>,
    /// Network tab: destination directory for data relocation.
    pub relocate_dest: Entity<InputState>,
}

impl SettingsInputs {
    pub(crate) fn new_model_default_thinking(
        &self,
        model: &str,
        published: Option<&quench_core::ProviderModelMetadata>,
    ) -> Option<ThinkingLevel> {
        if self.provider_initial_models.contains(model)
            || self.provider_touched_thinking_defaults.contains(model)
        {
            return None;
        }
        let published = published?;
        // Only use a disclosed effort menu; a capability bit alone is not a tier.
        let levels = published.reasoning_levels.as_ref()?;
        if published.supports_reasoning == Some(false) {
            return None;
        }
        let allowed = self
            .provider_model_overrides
            .get(model)
            .and_then(|draft| draft.reasoning_levels.as_ref());
        let can_use = |level: &ThinkingLevel| {
            levels.contains(level) && allowed.is_none_or(|levels| levels.contains(level))
        };
        if let Some(default) = published.default_reasoning_level.filter(can_use) {
            Some(default)
        } else if can_use(&ThinkingLevel::Medium) {
            Some(ThinkingLevel::Medium)
        } else {
            ThinkingLevel::ALL.into_iter().find(can_use)
        }
    }

    pub(crate) fn automatic_model_facts(
        &self,
        model: &str,
        enrolled: bool,
    ) -> (Option<quench_core::ProviderModelMetadata>, bool) {
        let catalog =
            quench_core::model_catalog::catalog_model_metadata(&self.provider_catalog_base, model);
        let live = if enrolled {
            self.provider_enrolled_metadata.get(model)
        } else {
            self.provider_discovered_metadata.get(model)
        }
        .cloned()
        .unwrap_or_default();
        let merged = live.clone().with_catalog_fallback(catalog);
        let catalog_used = live != merged;
        (
            (merged != Default::default()).then_some(merged),
            catalog_used,
        )
    }
}

impl SettingsInputs {
    /// Gives the active dropdown first refusal before the parent Settings dialog closes.
    pub(crate) fn dismiss_appearance_picker(&self, cx: &mut App) -> bool {
        let pickers = &self.appearance_pickers;
        [
            &pickers.theme,
            &pickers.language,
            &pickers.prompt_message_size,
            &pickers.ui_font_family,
            &pickers.reply_font_family,
            &pickers.code_font_family,
            &pickers.voice_provider,
            &pickers.sidebar_count,
        ]
        .into_iter()
        .any(|picker| picker.dismiss(cx))
    }

    pub(super) fn attach_project_actions(
        &self,
        trigger: Button,
        notify: Option<Handler>,
        build: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> impl IntoElement {
        let menu_state = self.project_actions_menu.state.clone();
        let open_state = menu_state.clone();
        trigger
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |menu, window, cx| {
                menu_state.borrow_mut().menu = Some(cx.weak_entity());
                build(menu, window, cx)
            })
            .on_open_change(move |open, window, cx| {
                open_state.borrow_mut().open = *open;
                call(&notify, window, cx);
            })
    }

    pub(crate) fn project_actions_are_open(&self) -> bool {
        self.project_actions_menu.state.borrow().open
    }

    pub(crate) fn dismiss_project_actions(&self, cx: &mut App) -> bool {
        self.project_actions_menu.dismiss(cx)
    }

    /// The import scratchpad never displays saved configuration, including HTTP credentials.
    pub fn load_mcp_servers(&self, _settings: &AppSettings, window: &mut Window, cx: &mut App) {
        set_textarea(&self.mcp_servers, "", window, cx);
    }

    pub fn mcp_servers_text(&self, cx: &App) -> String {
        read_textarea(&self.mcp_servers, cx)
    }
}

impl SettingsInputs {
    /// Creates every field entity for the settings panel.
    pub fn new(locale: Locale, window: &mut Window, cx: &mut App) -> Self {
        Self {
            settings_scope: cx.focus_handle(),
            rail_scroll: gpui_kit::ScrollHandle::new(),
            rail_wheel: Default::default(),
            body_wheel: Default::default(),
            catalog_wheel: Default::default(),
            configured_wheel: Default::default(),
            rail_focus: std::array::from_fn(|_| cx.focus_handle()),
            rail_last_reveal: Cell::new(None),
            provider_scope: cx.focus_handle(),
            provider_form_scroll: gpui_kit::ScrollHandle::new(),
            mcp_scope: cx.focus_handle(),
            appearance_pickers: AppearancePickers::default(),
            project_actions_menu: AppearancePicker::default(),
            ui_scale_slider: cx.new(|cx| AppearanceScaleSlider::new(window, cx)),
            reply_scale_slider: cx.new(|cx| AppearanceScaleSlider::new(window, cx)),
            installed_fonts: Rc::from(cx.text_system().all_font_names().into_boxed_slice()),
            name: cx.new(|cx| {
                InputState::new(window, cx).placeholder(model_copy(
                    locale,
                    "e.g. My AI service",
                    "例如：我的 AI 服务",
                    "例如：我的 AI 服務",
                ))
            }),
            api_base: cx
                .new(|cx| InputState::new(window, cx).placeholder("https://api.example.com/v1")),
            model: cx.new(|cx| InputState::new(window, cx)),
            api_key: cx.new(|cx| InputState::new(window, cx).masked(true)),
            provider_kind_draft: None,
            provider_preset_draft: None,
            provider_model_draft: Vec::new(),
            provider_discovered_models: Vec::new(),
            provider_editor_default_model: String::new(),
            provider_discovered_metadata: BTreeMap::new(),
            provider_enrolled_metadata: BTreeMap::new(),
            provider_catalog_base: String::new(),
            provider_initial_models: BTreeSet::new(),
            provider_touched_thinking_defaults: BTreeSet::new(),
            provider_model_overrides: BTreeMap::new(),
            provider_model_fields: BTreeMap::new(),
            provider_expanded_model: None,
            provider_default_picker_open: false,
            provider_connection_open: false,
            provider_manual_entry_open: false,
            provider_model_filter: String::new(),
            provider_catalog_scroll: gpui_kit::ScrollHandle::new(),
            provider_configured_scroll: gpui_kit::ScrollHandle::new(),
            provider_chosen_query: String::new(),
            provider_preset_query: String::new(),
            provider_chosen_search: cx.new(|cx| {
                InputState::new(window, cx).placeholder(model_copy(
                    locale,
                    "Search configured models",
                    "搜索已选模型",
                    "搜尋已選模型",
                ))
            }),
            provider_preset_search: cx.new(|cx| {
                InputState::new(window, cx).placeholder(model_copy(
                    locale,
                    "Search services",
                    "搜索服务",
                    "搜尋服務",
                ))
            }),
            provider_model_search: cx.new(|cx| {
                InputState::new(window, cx).placeholder(model_copy(
                    locale,
                    "Search model IDs",
                    "搜索模型 ID",
                    "搜尋模型 ID",
                ))
            }),
            provider_manual_model: cx.new(|cx| InputState::new(window, cx).placeholder("model-id")),
            editor_command: cx
                .new(|cx| InputState::new(window, cx).placeholder("code -g {path}:{line}")),
            mcp_servers: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder(r#"{"mcpServers":{"docs":{"command":"my-server"}}}"#)
            }),
            mcp_name: cx.new(|cx| InputState::new(window, cx).placeholder("filesystem")),
            mcp_target: cx.new(|cx| InputState::new(window, cx).placeholder("npx")),
            mcp_url: cx
                .new(|cx| InputState::new(window, cx).placeholder("https://mcp.example.com/mcp")),
            mcp_editor_trigger: cx.focus_handle(),
            mcp_secret_map: cx
                .new(|cx| InputState::new(window, cx).masked(true).placeholder("{…}")),
            mcp_args: cx
                .new(|cx| InputState::new(window, cx).placeholder("-y @modelcontextprotocol/...")),
            skill_name: cx.new(|cx| {
                InputState::new(window, cx).placeholder(model_copy(
                    locale,
                    "Code Review",
                    "例如：代码审查",
                    "例如：程式碼審查",
                ))
            }),
            skill_desc: cx.new(|cx| {
                InputState::new(window, cx).placeholder(model_copy(
                    locale,
                    "Checklist for reviewing changes",
                    "例如：变更审查清单与风险检查",
                    "例如：變更審查清單與風險檢查",
                ))
            }),
            skill_body: cx.new(|cx| {
                TextareaState::new(window, cx).placeholder(model_copy(
                    locale,
                    "Write reusable Markdown instructions...",
                    "填写可复用的 Markdown 技能说明…",
                    "填寫可重複使用的 Markdown 技能說明…",
                ))
            }),
            subagent_name: cx.new(|cx| {
                InputState::new(window, cx).placeholder(model_copy(
                    locale,
                    "Code Reviewer",
                    "例如：代码审查官",
                    "例如：程式碼審查員",
                ))
            }),
            subagent_desc: cx.new(|cx| {
                InputState::new(window, cx).placeholder(model_copy(
                    locale,
                    "Audits diffs for regressions & edge cases",
                    "例如：审查 diff 中的回归风险与边界情况",
                    "例如：審查 diff 中的回歸風險與邊界情況",
                ))
            }),
            subagent_model: cx.new(|cx| {
                InputState::new(window, cx).placeholder(model_copy(
                    locale,
                    "claude-sonnet-4 (optional)",
                    "claude-sonnet-4（可选）",
                    "claude-sonnet-4（選填）",
                ))
            }),
            subagent_fallback: cx.new(|cx| {
                InputState::new(window, cx).placeholder(model_copy(
                    locale,
                    "gpt-4o-mini (optional)",
                    "gpt-4o-mini（可选）",
                    "gpt-4o-mini（選填）",
                ))
            }),
            subagent_prompt: cx.new(|cx| {
                TextareaState::new(window, cx).placeholder(model_copy(
                    locale,
                    "System instructions for this subagent persona...",
                    "填写此子智能体角色的系统提示词…",
                    "填寫此子智慧體角色的系統提示詞…",
                ))
            }),
            global_instructions: cx.new(|cx| TextareaState::new(window, cx)),
            project_memory: cx.new(|cx| {
                TextareaState::new(window, cx).placeholder(if locale == Locale::ZhCn {
                    "项目长期约定、事实与常用命令…"
                } else {
                    "Persistent project facts, conventions, commands..."
                })
            }),
            mode_name: cx.new(|cx| {
                InputState::new(window, cx).placeholder(model_copy(
                    locale,
                    "Security Auditor",
                    "例如：安全审计员",
                    "例如：安全稽核員",
                ))
            }),
            mode_desc: cx.new(|cx| {
                InputState::new(window, cx).placeholder(model_copy(
                    locale,
                    "Read-only vulnerability check",
                    "例如：只读漏洞与风险检查",
                    "例如：唯讀漏洞與風險檢查",
                ))
            }),
            mode_steps: cx.new(|cx| InputState::new(window, cx).placeholder("15")),
            mode_tools: cx
                .new(|cx| InputState::new(window, cx).placeholder("read_file, grep_search")),
            mode_body: cx.new(|cx| {
                TextareaState::new(window, cx).placeholder(model_copy(
                    locale,
                    "Write mode-specific system instructions...",
                    "填写此模式专用的系统提示词…",
                    "填寫此模式專用的系統提示詞…",
                ))
            }),
            proxy_url: cx
                .new(|cx| InputState::new(window, cx).placeholder("http://127.0.0.1:7890")),
            proxy_no_proxy: cx
                .new(|cx| InputState::new(window, cx).placeholder("localhost,127.0.0.1")),
            sched_name: cx.new(|cx| {
                InputState::new(window, cx).placeholder(model_copy(
                    locale,
                    "Nightly Test Check",
                    "例如：每日依赖与测试检查",
                    "例如：每日相依與測試檢查",
                ))
            }),
            sched_interval: cx.new(|cx| InputState::new(window, cx).placeholder("60")),
            sched_prompt: cx.new(|cx| {
                InputState::new(window, cx).placeholder(model_copy(
                    locale,
                    "Run cargo test and summarize failures",
                    "例如：运行 cargo test 并总结失败项",
                    "例如：執行 cargo test 並總結失敗項",
                ))
            }),
            sched_model: cx.new(|cx| InputState::new(window, cx).placeholder("")),
            sched_mode: cx.new(|cx| InputState::new(window, cx).placeholder("agent / plan / goal")),
            sched_permission: cx
                .new(|cx| InputState::new(window, cx).placeholder("ask / accept-edits / auto")),
            webui_port: cx.new(|cx| InputState::new(window, cx).placeholder("17890")),
            webui_password: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("abc123!@#")
            }),
            agent_guide_open: false,
            guide_note: None,
            recording_shortcut: None,
            settings_search: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t(locale, TextKey::SettingsSearchPlaceholder))
            }),
            web_search_arg: cx.new(|cx| {
                InputState::new(window, cx).placeholder(model_copy(
                    locale,
                    "https://... or API key",
                    "https://… 或 API 密钥",
                    "https://… 或 API 金鑰",
                ))
            }),
            tool_budget_max: cx.new(|cx| InputState::new(window, cx).placeholder("18")),
            model_idle_timeout: cx.new(|cx| InputState::new(window, cx).placeholder("300")),
            image_gen_model: cx.new(|cx| {
                InputState::new(window, cx).placeholder(model_copy(
                    locale,
                    "auto (e.g. gpt-image-1)",
                    "auto（例如 gpt-image-1）",
                    "auto（例如 gpt-image-1）",
                ))
            }),
            image_gen_size: cx.new(|cx| InputState::new(window, cx).placeholder("1024x1024")),
            image_gen_quality: cx
                .new(|cx| InputState::new(window, cx).placeholder("standard / hd")),
            video_gen_model: cx.new(|cx| {
                InputState::new(window, cx).placeholder(model_copy(
                    locale,
                    "auto (e.g. kling-v2 / sora-2)",
                    "auto（例如 kling-v2 / sora-2）",
                    "auto（例如 kling-v2 / sora-2）",
                ))
            }),
            video_gen_size: cx.new(|cx| InputState::new(window, cx).placeholder("1280x720")),
            video_gen_duration: cx.new(|cx| InputState::new(window, cx).placeholder("5")),
            voice_stt_model: cx.new(|cx| InputState::new(window, cx).placeholder("whisper-1")),
            voice_language: cx.new(|cx| InputState::new(window, cx).placeholder("zh / en")),
            voice_local_bin: cx.new(|cx| InputState::new(window, cx).placeholder("whisper-cli")),
            voice_local_model: cx
                .new(|cx| InputState::new(window, cx).placeholder("ggml-base.bin")),
            external_grant_path: cx
                .new(|cx| InputState::new(window, cx).placeholder("D:/shared-lib")),
            catalog_query: [
                TextKey::CatalogSearchSkills,
                TextKey::CatalogSearchMcp,
                TextKey::CatalogSearchSubagents,
            ]
            .map(|key| cx.new(|cx| InputState::new(window, cx).placeholder(t(locale, key)))),
            project_query: cx.new(|cx| {
                InputState::new(window, cx).placeholder(if locale == Locale::ZhCn {
                    "搜索项目…"
                } else {
                    "Search projects…"
                })
            }),
            project_clone_url: cx.new(|cx| {
                InputState::new(window, cx).placeholder("https://github.com/org/repo.git")
            }),
            project_clone_dest: cx
                .new(|cx| InputState::new(window, cx).placeholder("D:/code/repo")),
            relocate_dest: cx.new(|cx| InputState::new(window, cx).placeholder("D:/QuenchData")),
        }
    }

    /// A change of operator starts with an empty input and a fresh undo history.
    pub(crate) fn switch_search_backend(
        &mut self,
        current: &WebSearchBackend,
        kind: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<WebSearchBackend> {
        let next = match kind {
            "searxng" => WebSearchBackend::Searxng {
                base_url: String::new(),
            },
            "tavily" => WebSearchBackend::Tavily {
                api_key: String::new(),
            },
            "brave" => WebSearchBackend::Brave {
                api_key: String::new(),
            },
            "duckduckgo" => WebSearchBackend::DuckDuckGo,
            _ => return None,
        };
        if std::mem::discriminant(current) == std::mem::discriminant(&next) {
            return None;
        }
        let keyed = matches!(
            next,
            WebSearchBackend::Tavily { .. } | WebSearchBackend::Brave { .. }
        );
        self.web_search_arg = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(keyed)
                .placeholder(if keyed { "API key" } else { "https://..." })
        });
        Some(next)
    }

    /// Populates the app-wide search, image-generation and voice inputs.
    pub fn load_studio(&self, settings: &AppSettings, window: &mut Window, cx: &mut App) {
        set(
            &self.model_idle_timeout,
            &settings.effective_model_idle_timeout_secs().to_string(),
            window,
            cx,
        );
        let ws_arg = match &settings.web_search_backend {
            WebSearchBackend::DuckDuckGo => String::new(),
            WebSearchBackend::Searxng { base_url } => base_url.clone(),
            WebSearchBackend::Tavily { api_key } | WebSearchBackend::Brave { api_key } => {
                api_key.clone()
            }
        };
        set(&self.web_search_arg, &ws_arg, window, cx);
        self.web_search_arg.update(cx, |state, cx| {
            state.set_masked(
                matches!(
                    settings.web_search_backend,
                    WebSearchBackend::Tavily { .. } | WebSearchBackend::Brave { .. }
                ),
                window,
                cx,
            );
        });
        set(
            &self.tool_budget_max,
            &settings.tool_budget.max_direct_tools.to_string(),
            window,
            cx,
        );
        set(&self.image_gen_model, &settings.image_gen.model, window, cx);
        set(&self.image_gen_size, &settings.image_gen.size, window, cx);
        set(
            &self.image_gen_quality,
            &settings.image_gen.quality,
            window,
            cx,
        );
        set(&self.video_gen_model, &settings.video_gen.model, window, cx);
        set(&self.video_gen_size, &settings.video_gen.size, window, cx);
        let dur = settings
            .video_gen
            .duration_secs
            .map(|s| s.to_string())
            .unwrap_or_default();
        set(&self.video_gen_duration, &dur, window, cx);
        set(&self.voice_stt_model, &settings.voice.stt_model, window, cx);
        set(&self.voice_language, &settings.voice.language, window, cx);
        set(
            &self.voice_local_bin,
            &settings.voice.local_whisper_bin,
            window,
            cx,
        );
        set(
            &self.voice_local_model,
            &settings.voice.local_model_path,
            window,
            cx,
        );
    }

    /// Reads AI & Capabilities tab inputs into `settings`.
    pub fn apply_ai_studio(&self, settings: &mut AppSettings, cx: &App) {
        let arg = read(&self.web_search_arg, cx).trim().to_string();
        settings.web_search_backend = match &settings.web_search_backend {
            WebSearchBackend::DuckDuckGo => WebSearchBackend::DuckDuckGo,
            WebSearchBackend::Searxng { .. } => WebSearchBackend::Searxng { base_url: arg },
            WebSearchBackend::Tavily { .. } => WebSearchBackend::Tavily { api_key: arg },
            WebSearchBackend::Brave { .. } => WebSearchBackend::Brave { api_key: arg },
        };
        if let Ok(max_tools) = read(&self.tool_budget_max, cx).trim().parse::<usize>()
            && max_tools >= 4
        {
            settings.tool_budget.max_direct_tools = max_tools;
        }
        settings.image_gen.model = read(&self.image_gen_model, cx).trim().to_string();
        if settings.image_gen.model.is_empty() {
            settings.image_gen.profile_id = None;
        }
        let img_size = read(&self.image_gen_size, cx).trim().to_string();
        if !img_size.is_empty() {
            settings.image_gen.size = img_size;
        }
        settings.image_gen.quality = read(&self.image_gen_quality, cx).trim().to_string();

        settings.video_gen.model = read(&self.video_gen_model, cx).trim().to_string();
        if settings.video_gen.model.is_empty() {
            settings.video_gen.profile_id = None;
        }
        let vid_size = read(&self.video_gen_size, cx).trim().to_string();
        if !vid_size.is_empty() {
            settings.video_gen.size = vid_size;
        }
        let dur_raw = read(&self.video_gen_duration, cx).trim().to_string();
        settings.video_gen.duration_secs = dur_raw
            .parse::<u32>()
            .ok()
            .filter(|&s| (1..=60).contains(&s));

        let stt = read(&self.voice_stt_model, cx).trim().to_string();
        if !stt.is_empty() {
            settings.voice.stt_model = stt;
        }
        settings.voice.language = read(&self.voice_language, cx).trim().to_string();
        settings.voice.local_whisper_bin = read(&self.voice_local_bin, cx).trim().to_string();
        settings.voice.local_model_path = read(&self.voice_local_model, cx).trim().to_string();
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
        set(
            &self.editor_command,
            editor_command.unwrap_or_default(),
            window,
            cx,
        );
        self.api_key
            .update(cx, |state, cx| state.set_masked(true, window, cx));
    }

    /// Merge visible service fields and per-model choices into a copy of saved settings.
    pub(crate) fn service_settings(
        &self,
        saved: &AppSettings,
        profile: &ProviderProfile,
        activate: bool,
        cx: &App,
    ) -> Result<AppSettings, String> {
        let mut settings = saved.clone();
        match settings
            .profiles
            .iter()
            .position(|known| known.id == profile.id)
        {
            Some(index) => settings.profiles[index] = profile.clone(),
            None => settings.profiles.push(profile.clone()),
        }
        let mut metadata = self.provider_enrolled_metadata.clone();
        if let Some(detail) = self.provider_discovered_metadata.get(&profile.model) {
            metadata.insert(profile.model.clone(), detail.clone());
        }
        metadata.retain(|id, _| profile.available_models.contains(id));
        if metadata.is_empty() {
            settings.provider_model_metadata.remove(&profile.id);
        } else {
            settings
                .provider_model_metadata
                .insert(profile.id.clone(), metadata);
        }
        let mut overrides = self.provider_model_overrides.clone();
        for (id, fields) in &self.provider_model_fields {
            if !profile.available_models.contains(id) {
                continue;
            }
            if fields
                .read_into(overrides.entry(id.clone()).or_default(), cx)
                .is_err()
            {
                return Err(id.clone());
            }
        }
        for model in &profile.available_models {
            let published = self.automatic_model_facts(model, true).0;
            if let Some(override_) = overrides.get(model)
                && let Some(base) = override_.adaptive_output_base_tokens
            {
                let context = override_
                    .context_window_tokens
                    .or_else(|| published.as_ref().and_then(|p| p.context_window_tokens));
                // Keep the production contract explicit. If no context is advertised, the
                // editor requires a manual context rather than silently enabling a no-op.
                let live_max = self
                    .provider_enrolled_metadata
                    .get(model)
                    .or_else(|| self.provider_discovered_metadata.get(model))
                    .and_then(|facts| facts.max_output_tokens)
                    .filter(|limit| *limit > 0);
                if context.is_none()
                    || adaptive_output_base(&base.to_string(), override_.max_output_tokens, context)
                        .is_err()
                    || live_max
                        .zip(override_.max_output_tokens)
                        .is_some_and(|(limit, max)| max > limit)
                {
                    return Err(model.clone());
                }
            }
            if let Some(level) = self.new_model_default_thinking(model, published.as_ref()) {
                overrides
                    .entry(model.clone())
                    .or_default()
                    .default_thinking_level
                    .get_or_insert(level);
            }
        }
        overrides.retain(|id, value| {
            profile.available_models.contains(id) && *value != Default::default()
        });
        if overrides.is_empty() {
            settings.provider_model_overrides.remove(&profile.id);
        } else {
            settings
                .provider_model_overrides
                .insert(profile.id.clone(), overrides);
        }
        if activate || settings.active_profile_id.is_none() {
            settings.active_profile_id = Some(profile.id.clone());
        }
        Ok(settings)
    }

    /// Reads only the editable identity and connection fields; leave other profile values intact.
    pub fn apply(
        &self,
        profile: &mut ProviderProfile,
        editor_command: &mut Option<String>,
        cx: &App,
    ) {
        profile.name = read(&self.name, cx).trim().to_string();
        profile.api_base = read(&self.api_base, cx).trim().to_string();
        profile.model = read(&self.model, cx).trim().to_string();
        profile.api_key = read(&self.api_key, cx).trim().to_string();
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

fn set_textarea(input: &Entity<TextareaState>, value: &str, window: &mut Window, cx: &mut App) {
    input.update(cx, |state, cx| state.set_value(value, window, cx));
}

fn read_textarea(input: &Entity<TextareaState>, cx: &App) -> String {
    input.read(cx).value().to_string()
}

type Handler = Rc<dyn Fn(&mut Window, &mut App)>;
type BuiltinRoleHandler = Rc<dyn Fn(&'static str, bool, &mut Window, &mut App)>;
type PageSizeHandler = Rc<dyn Fn(u8, &mut Window, &mut App)>;
type PreferenceHandler = Rc<dyn Fn(Preference, bool, &mut Window, &mut App)>;
type ProfileHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;
type MediaTargetHandler = Rc<dyn Fn(Option<String>, String, &mut Window, &mut App)>;
type TemplateHandler = Rc<dyn Fn(ProviderProfile, &mut Window, &mut App)>;
type TabHandler = Rc<dyn Fn(SettingsTab, &mut Window, &mut App)>;
type UiStyleHandler = Rc<dyn Fn(UiStyle, &mut Window, &mut App)>;
type ThemeHandler = Rc<dyn Fn(UiThemeMode, &mut Window, &mut App)>;
type LanguageHandler = Rc<dyn Fn(LanguageSetting, &mut Window, &mut App)>;
type FontScaleHandler = Rc<dyn Fn(FontScale, &mut Window, &mut App)>;
type NumericFontScaleHandler = Rc<dyn Fn(f32, &mut Window, &mut App)>;
type BoolHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type ComputerBackendHandler = Rc<dyn Fn(quench_core::ComputerBackendKind, &mut Window, &mut App)>;
type ProjectSessionHandler = Rc<dyn Fn(String, quench_core::SessionId, &mut Window, &mut App)>;
type ToolPermissionHandler = Rc<dyn Fn(&str, ToolPermission, &mut Window, &mut App)>;
type DepthHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;
type ProviderKindHandler = Rc<dyn Fn(ProviderKind, &mut Window, &mut App)>;
type ShortcutHandler = Rc<dyn Fn(&'static str, &mut Window, &mut App)>;
type ShortcutRecordHandler = Rc<dyn Fn(&'static str, Option<String>, &mut Window, &mut App)>;
type MoveProfileHandler = Rc<dyn Fn(String, isize, &mut Window, &mut App)>;
type CustomModeHandler = Rc<dyn Fn(Option<String>, &mut Window, &mut App)>;
type AgentModeHandler = Rc<dyn Fn(AgentMode, &mut Window, &mut App)>;
type PermissionModeHandler = Rc<dyn Fn(PermissionMode, &mut Window, &mut App)>;
type ArchiveDaysHandler = Rc<dyn Fn(Option<u16>, &mut Window, &mut App)>;
type ThinkingLevelHandler = Rc<dyn Fn(ThinkingLevel, &mut Window, &mut App)>;
type CeilingHandler = Rc<dyn Fn(TurnPermissionCeiling, &mut Window, &mut App)>;
type ProxyModeHandler = Rc<dyn Fn(quench_core::config::NetworkProxyMode, &mut Window, &mut App)>;
type ProjectFlagsHandler = Rc<dyn Fn(String, Option<bool>, Option<bool>, &mut Window, &mut App)>;
type UpdateAssetHandler = Rc<dyn Fn(ReleaseAsset, &mut Window, &mut App)>;

/// Scroll target for a setting reached through the command palette.
#[derive(Clone, Default)]
pub(crate) struct SettingsFocus {
    pub(crate) key: Option<TextKey>,
    scroll: gpui_kit::ScrollHandle,
    anchor: Option<gpui_kit::ScrollAnchor>,
}
impl SettingsFocus {
    pub(crate) fn scroll_offset(&self) -> gpui_kit::Point<gpui_kit::Pixels> {
        self.scroll.offset()
    }
    pub(crate) fn set_scroll_offset(&self, offset: gpui_kit::Point<gpui_kit::Pixels>) {
        self.scroll.set_offset(offset);
    }
    pub(crate) fn reveal(&mut self, key: TextKey, window: &mut Window, _cx: &mut App) {
        self.key = Some(key);
        let anchor = gpui_kit::ScrollAnchor::for_handle(self.scroll.clone());
        self.anchor = Some(anchor.clone());
        window.on_next_frame(move |window, cx| {
            anchor.scroll_to(window, cx);
            window.on_next_frame(|window, _| window.refresh());
        });
    }
    pub(crate) fn mark(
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

#[derive(Clone, Copy)]
pub(crate) enum Preference {
    EnterToSend,
    AutoCollapseThinking,
    ContextUsage,
    ContextRemaining,
    TranscriptCommandFirst,
    RunningProcess,
    FollowLiveItems,
    ToolDurations,
    ChangedFiles,
    TurnStats,
    TranscriptEmbeddedLinks,
    SidebarRunningIndicators,
    SidebarSessionTimestamps,
    SidebarModule(SidebarModule),
    Microphone,
}

/// Intents emitted by the Settings modal.
pub type SkillScopeHandler = Rc<dyn Fn(quench_core::SkillScope, &mut Window, &mut App)>;
type ProviderDefaultModelAction = Rc<dyn Fn(String, String, &mut Window, &mut App)>;
type SkillGroupAction = Rc<dyn Fn(SkillCatalogGroup, bool, &mut Window, &mut App)>;
type SkillFilterAction = Rc<dyn Fn(SkillCatalogFilter, &mut Window, &mut App)>;
type SkillSourceFilterAction = Rc<dyn Fn(Option<SkillCatalogGroup>, &mut Window, &mut App)>;

#[derive(Clone, Default)]
pub struct SettingsActions {
    pub(crate) toggle_guide: Option<Handler>,
    pub(crate) copy_guide_instruction: Option<Handler>,
    pub(crate) review_preference: Option<Handler>,
    pub(crate) focus: SettingsFocus,
    pub toggle_catalog_editor: Option<Handler>,
    pub sort_projects_by_name: Option<BoolHandler>,
    pub(crate) set_preference: Option<PreferenceHandler>,
    pub(crate) set_sidebar_page_size: Option<PageSizeHandler>,
    pub(crate) reset_shortcuts: Option<Handler>,
    pub(crate) reset_sidebar_modules: Option<Handler>,
    pub(crate) set_voice_provider: Option<ProfileHandler>,
    pub(crate) set_ui_font: Option<ProfileHandler>,
    pub(crate) set_reply_font_family: Option<ProfileHandler>,
    pub(crate) set_code_font_family: Option<ProfileHandler>,
    pub(crate) set_ui_type_scale: Option<NumericFontScaleHandler>,
    pub(crate) set_reply_type_scale: Option<NumericFontScaleHandler>,
    pub(crate) inherit_prompt_scale: Option<Handler>,
    pub(crate) save_error: Option<String>,
    /// Closes the modal.
    pub close: Option<Handler>,
    /// Switches the active Settings tab (`Providers` / `Appearance` / `Editor`).
    pub select_tab: Option<TabHandler>,
    /// Switches the top-level UI style (`Classic` vs `TemperedSteel`) immediately.
    pub set_ui_style: Option<UiStyleHandler>,
    /// Switches theme mode (`WarmDark` / `WarmLight`) immediately.
    pub set_theme: Option<ThemeHandler>,
    /// Switches UI display language (`Auto` or explicit locale).
    pub set_language: Option<LanguageHandler>,
    /// Switches timeline reading text scale (`Compact` / `Default` / `Comfortable`).
    pub set_font_scale: Option<FontScaleHandler>,
    /// Toggles the opt-in screen-control tools.
    pub set_computer_use: Option<BoolHandler>,
    /// Switches the built-in pure-Rust desktop-control backend (`Freefall` default / `Cua`).
    pub set_computer_backend: Option<ComputerBackendHandler>,
    /// Sets the per-tool permission (`allow` / `ask` / `deny`) for one built-in tool.
    pub set_tool_permission: Option<ToolPermissionHandler>,
    /// Sets how many levels of `task` subagents may nest (1–4).
    pub set_subagent_depth: Option<DepthHandler>,
    /// Maximum occupied child slots in the current delegation tree.
    pub set_max_active_subagents: Option<DepthHandler>,
    /// Switches the wire protocol (`OpenAI` / `Anthropic`) of the profile being edited.
    pub set_provider_kind: Option<ProviderKindHandler>,
    /// Saves the edited settings through the bridge.
    pub save: Option<Handler>,
    /// Probes the profile on screen.
    pub test: Option<Handler>,
    /// Fetches live model IDs from `GET <api_base>/models`.
    pub fetch_models: Option<Handler>,
    pub select_visible_provider_models: Option<Handler>,
    pub change_provider_service: Option<Handler>,
    pub toggle_discovered_model: Option<ProfileHandler>,
    pub pick_fetched_model: Option<ProfileHandler>,
    pub(crate) toggle_model_advanced: Option<ProfileHandler>,
    pub(crate) change_model_advanced: Option<ModelAdvancedHandler>,
    pub choose_provider_default_model: Option<ProfileHandler>,
    pub add_provider_manual_model: Option<Handler>,
    pub cancel_provider_editor: Option<Handler>,
    pub toggle_provider_connection: Option<Handler>,
    pub toggle_provider_manual_entry: Option<Handler>,
    pub toggle_default_provider_model: Option<Handler>,
    pub set_default_provider_model: Option<ProviderDefaultModelAction>,
    /// Toggles showing collapsible thinking blocks in the timeline.
    pub set_show_thinking: Option<BoolHandler>,
    /// Adds one MCP server from the visual MCP form.
    pub add_mcp_server: Option<Handler>,
    /// Removes one MCP server by name.
    pub remove_mcp_server: Option<ProfileHandler>,
    pub show_mcp_details: Option<ProfileHandler>,
    pub mcp_admin_busy: bool,
    pub mcp_details: Option<String>,
    pub mcp_confirm_delete: Option<String>,
    pub cancel_mcp_delete: Option<Handler>,
    /// Load one saved server into the visual editor.
    pub edit_mcp_server: Option<ProfileHandler>,
    /// Discard the current visual form draft.
    pub reset_mcp_form: Option<Handler>,
    pub set_mcp_editor_http: Option<BoolHandler>,
    /// Change whether the server is loaded into new agent sessions.
    pub toggle_mcp_enabled: Option<ProfileHandler>,
    /// Probe a server on demand even when it is disabled for sessions.
    pub test_mcp_server: Option<ProfileHandler>,
    /// Start browser OAuth sign-in for an HTTP server.
    pub start_mcp_oauth: Option<ProfileHandler>,
    /// Cancel browser sign-in or discard a volatile grant.
    pub disconnect_mcp_oauth: Option<ProfileHandler>,
    /// Imports MCP server configs from Claude Code / Cursor / workspace `.mcp.json`.
    pub import_external_mcp: Option<Handler>,
    /// Pick a JSON file for preview.
    pub pick_mcp_file: Option<Handler>,
    /// Start a new conversation with saved, enabled tools; no running session is interrupted.
    pub new_mcp_session: Option<Handler>,
    /// Confirm the pending preview; absent when no new entries are eligible.
    pub confirm_mcp_import: Option<Handler>,
    /// Discard the preview without saving anything.
    pub dismiss_mcp_import: Option<Handler>,
    /// Toggles the raw JSON disclosure inside the MCP tab.
    pub toggle_mcp_raw_json: Option<Handler>,
    pub(crate) skill_group_collapsed: [bool; 2],
    pub(crate) set_skill_group_collapsed: Option<SkillGroupAction>,
    pub(crate) set_skill_group_enabled: Option<SkillGroupAction>,
    pub(crate) skill_filter: SkillCatalogFilter,
    pub(crate) set_skill_filter: Option<SkillFilterAction>,
    pub(crate) skill_source_filter: Option<SkillCatalogGroup>,
    pub(crate) set_skill_source_filter: Option<SkillSourceFilterAction>,
    pub(crate) skill_edit_id: Option<String>,
    pub(crate) skill_editor_ready: bool,
    pub(crate) skill_preferences_pending: bool,
    pub skill_scope: quench_core::SkillScope,
    pub skill_workspace: std::path::PathBuf,
    pub set_skill_scope: Option<SkillScopeHandler>,
    pub skill_editing: bool,
    pub skill_read_only: bool,
    /// Toggles whether a skill id is enabled.
    pub toggle_skill: Option<ProfileHandler>,
    /// Loads a skill into the editor form for updating.
    pub edit_skill: Option<ProfileHandler>,
    /// Deletes a workspace-local skill file.
    pub delete_skill: Option<ProfileHandler>,
    /// Saves a new workspace skill from the Skills tab form.
    pub save_skill: Option<Handler>,
    /// Reloads discovered skills from disk.
    pub refresh_skills: Option<Handler>,
    /// Saves or updates a custom subagent persona from the Subagents tab form.
    pub save_subagent: Option<Handler>,
    /// Load a saved custom role into the configuration form.
    pub edit_subagent: Option<ProfileHandler>,
    /// Enable a registered built-in role for future turns.
    pub set_builtin_role: Option<BuiltinRoleHandler>,
    /// Deletes a custom subagent persona by id.
    pub delete_subagent: Option<ProfileHandler>,
    /// Permanently clears all archived sessions and refreshes disk usage stats.
    pub clear_archived: Option<Handler>,
    /// Saves `.quench/MEMORY.md` for the active workspace.
    pub save_project_memory: Option<Handler>,
    /// Persist and apply user-level instruction text.
    pub save_global_instructions: Option<Handler>,
    /// Open one project instruction file in the external editor.
    pub open_project_instruction: Option<ProfileHandler>,
    /// Refreshes project instructions and custom modes.
    pub refresh_project_context: Option<Handler>,
    /// Toggles the read-only flag in the new-mode form.
    pub toggle_new_mode_read_only: Option<Handler>,
    pub mode_editor_metadata: Option<Handler>,
    pub mode_editor_prompt: Option<Handler>,
    /// Saves a new workspace custom mode from the Modes tab form.
    pub save_workspace_mode: Option<Handler>,
    /// Opens a project mode in the form without changing its identity.
    pub edit_workspace_mode: Option<ProfileHandler>,
    /// Loads a new unsaved project copy of a mode.
    pub duplicate_workspace_mode: Option<ProfileHandler>,
    /// Deletes a workspace custom mode by id.
    pub delete_workspace_mode: Option<ProfileHandler>,
    /// Activates (or clears) a custom mode by id on the live session.
    pub activate_custom_mode: Option<CustomModeHandler>,
    /// Toggles network proxy enabled state and persists it.
    pub set_proxy_mode: Option<ProxyModeHandler>,
    /// Saves proxy URL & bypass hosts.
    pub save_proxy: Option<Handler>,
    /// Toggles encrypted local credential vault mode (`$VAULT:<id>`).
    pub toggle_credential_vault: Option<BoolHandler>,
    /// Adds a recurring scheduled task from the Automation tab form.
    pub add_scheduled_task: Option<Handler>,
    /// Triggers one scheduled task immediately by id.
    pub run_scheduled_task: Option<ProfileHandler>,
    /// Opens the transcript associated with one run history entry.
    pub open_scheduled_run: Option<ProfileHandler>,
    /// Deletes a scheduled task by id.
    pub delete_scheduled_task: Option<ProfileHandler>,
    /// Starts the WebUI HTTP server.
    pub start_webui: Option<Handler>,
    /// Stops the WebUI HTTP server.
    pub stop_webui: Option<Handler>,
    /// Toggles LAN exposure (`0.0.0.0` vs loopback `127.0.0.1`) for the WebUI server.
    pub toggle_webui_allow_lan: Option<BoolHandler>,
    /// Rotates the 6-digit WebUI pairing code.
    pub rotate_webui_code: Option<Handler>,
    /// Saves the fixed WebUI password from `SettingsInputs::webui_password`.
    pub save_webui_password: Option<Handler>,
    /// Clears the configured fixed WebUI password.
    pub clear_webui_password: Option<Handler>,
    /// Toggles tool-approval permission for one paired WebUI device.
    pub toggle_webui_device_approve:
        Option<crate::views::settings_management::DeviceApproveHandler>,
    /// Revokes one paired WebUI device.
    pub revoke_webui_device: Option<ProfileHandler>,
    /// Opens the WebUI URL in the default browser.
    pub open_webui_url: Option<ProfileHandler>,
    /// Copies the WebUI pairing URL to the clipboard.
    pub copy_webui_url: Option<ProfileHandler>,
    /// Toggles desktop / system-tray notifications.
    pub toggle_notifications: Option<BoolHandler>,
    /// Sends a test native desktop notification.
    pub test_notification: Option<Handler>,
    /// Queries GitHub Releases for updates.
    pub check_updates: Option<Handler>,
    /// Opens the latest release URL in the browser.
    pub open_release_url: Option<ProfileHandler>,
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
    /// Explicitly unbinds one non-emergency shortcut without restoring its default.
    pub unbind_shortcut: Option<ShortcutHandler>,
    /// Toggles the provider profile editor card in Providers Studio.

    /// Sets the given profile id as the active default profile immediately.
    pub activate_profile_id: Option<ProfileHandler>,
    /// Reorders a profile by `(profile_id, delta)`.
    pub move_profile: Option<MoveProfileHandler>,
    /// Deletes a profile by id directly from the service card.
    pub delete_profile_by_id: Option<ProfileHandler>,
    /// Sets the default AgentMode persisted in settings.
    pub set_default_agent_mode: Option<AgentModeHandler>,
    /// Saves the approval policy for newly created desktop sessions, not the active session.
    pub set_default_permission_mode: Option<PermissionModeHandler>,
    /// Sets the number of inactive days before startup archival.
    pub set_session_archive_days: Option<ArchiveDaysHandler>,
    /// Sets the default ThinkingLevel persisted in settings.
    pub set_default_thinking_level: Option<ThinkingLevelHandler>,
    /// Sets the global Behavior limit on per-turn tool steps.
    pub set_max_steps: Option<DepthHandler>,
    /// Applies a custom model inactivity limit or zero for unlimited.
    pub set_model_idle_timeout: Option<ProfileHandler>,
    /// Switches the active WebSearchBackend variant (`duckduckgo` / `searxng` / `tavily` / `brave`).
    pub select_web_search_backend: Option<ProfileHandler>,
    /// Toggles dynamic tool budget policy.
    pub toggle_tool_budget: Option<BoolHandler>,
    /// Toggles embedded Billion-Context (`acp-kernel`) 3-tier context compression.
    pub toggle_acp_enabled: Option<BoolHandler>,
    /// Toggles opt-in CCR lossless offload of oversized tool outputs (`acp_retrieve`).
    pub toggle_acp_ccr: Option<BoolHandler>,
    /// Toggles local whisper-cli preference.
    pub toggle_local_whisper: Option<BoolHandler>,
    pub voice_deploy_busy: bool,
    pub voice_deploy_bytes: u64,
    pub voice_deploy_error: Option<String>,
    pub voice_remove_confirm: bool,
    pub voice_capture_busy: bool,
    pub deploy_voice: Option<Handler>,
    pub remove_voice: Option<Handler>,
    pub cancel_voice_deploy: Option<Handler>,
    pub use_managed_voice: Option<Handler>,
    pub use_manual_voice: Option<Handler>,
    pub voice_test_busy: bool,
    pub voice_test_result: Option<Result<(), String>>,
    pub test_voice: Option<Handler>,
    /// Saves AI & Capabilities form fields (web search arg, tool budget, image/video gen, voice).
    pub save_ai_settings: Option<Handler>,
    /// Pins `(profile_id, model)` for image generation (`None, ""` = auto-detect).
    pub set_image_gen_target: Option<MediaTargetHandler>,
    /// Pins `(profile_id, model)` for video generation (`None, ""` = auto-detect).
    pub set_video_gen_target: Option<MediaTargetHandler>,
    /// Toggles close-to-tray behavior.
    pub set_close_to_tray: Option<BoolHandler>,
    /// Toggles keep-awake while busy.
    pub set_keep_awake: Option<BoolHandler>,
    /// Keep the Windows system awake while the app runs, independently of active turns.
    pub set_app_keep_awake: Option<BoolHandler>,
    /// Keep the display awake while the Windows app runs.
    pub set_prevent_screen_sleep: Option<BoolHandler>,
    /// Sets global turn permission ceiling.
    pub set_turn_ceiling: Option<CeilingHandler>,
    /// Appends an external path grant from the Tools tab form.
    pub add_external_grant: Option<Handler>,
    /// Removes an external path grant by string path.
    pub remove_external_grant: Option<ProfileHandler>,
    /// Opens the session import flow from Settings → Import.
    pub open_import_dialog: Option<Handler>,
    /// Opens a registered project directory as the active workspace.
    pub open_project_workspace: Option<ProfileHandler>,
    pub notify_project_actions: Option<Handler>,
    /// Expands a project card without loading its transcript or filesystem.
    pub toggle_project_card: Option<ProfileHandler>,
    /// Selects an already existing indexed session from its owning project.
    pub open_project_card_session: Option<ProjectSessionHandler>,
    /// Removes a project record by id.
    pub delete_project: Option<ProfileHandler>,
    /// Clones a Git repository and registers it as a project.
    pub clone_project_repo: Option<Handler>,
    /// Opens the native picker to register a local project without starting a session.
    pub add_project_folder: Option<Handler>,
    /// Changes only a project's pin/archive flags.
    pub set_project_flags: Option<ProjectFlagsHandler>,
    /// Scans standard directories for external agent sessions.
    pub discover_external_sessions: Option<Handler>,
    /// Imports a discovered external session file by path.
    pub import_external_path: Option<ProfileHandler>,
    /// Exports the active session transcript to a Markdown file.
    pub export_active_markdown: Option<Handler>,
    /// Copies Quench's data directory to a new destination.
    pub relocate_data_dir: Option<Handler>,
    /// Pick the destination directory without initiating a copy.
    pub choose_relocate_dir: Option<Handler>,
    /// Commit or dismiss the visible data-copy confirmation.
    pub confirm_relocate_dir: Option<BoolHandler>,
    /// Downloads, verifies SHA-256, and launches a platform release update.
    pub download_install_update: Option<UpdateAssetHandler>,
    /// Force-closes active tasks, terminals and draft waits to install a verified update immediately.
    pub force_install_update: Option<UpdateAssetHandler>,
    /// Opens only the verified package folder, never another installer process.
    pub reveal_cached_update: Option<UpdateAssetHandler>,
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
    use gpui_kit::assets::IconName;
    let icon = match tab {
        SettingsTab::Appearance => IconName::Palette,
        SettingsTab::Conversation => IconName::MessageSquare,
        SettingsTab::Shortcuts => IconName::Keyboard,
        SettingsTab::Voice => IconName::Mic,
        SettingsTab::Ai => IconName::SlidersHorizontal,
        SettingsTab::Providers => IconName::Bot,
        SettingsTab::Instructions => IconName::FileText,
        SettingsTab::Skills => IconName::BookOpen,
        SettingsTab::Mcp => IconName::Server,
        SettingsTab::Subagents => IconName::Sparkles,
        SettingsTab::Modes => IconName::Compass,
        SettingsTab::Projects => IconName::Archive,
        SettingsTab::Network => IconName::Monitor,
        SettingsTab::Info => IconName::Info,
        SettingsTab::Automation => IconName::Clock,
        SettingsTab::Import => IconName::Download,
        SettingsTab::Editor => IconName::SquareTerminal,
    };
    gpui_kit::component::Icon::new(icon)
        .size(px(size))
        .text_color(color)
}

fn tab_label(locale: Locale, tab: SettingsTab) -> &'static str {
    t(locale, tab.text_key())
}

/// The reference settings pages pair a mode title with a concise explanation.
fn settings_description(locale: Locale, tab: SettingsTab) -> Option<&'static str> {
    let (zh, en) = match tab {
        SettingsTab::Appearance => (
            "主题、语言、字体，以及对话周围的界面元素。",
            "Theme, language, fonts, and the interface around your conversation.",
        ),
        SettingsTab::Conversation => (
            "转录如何呈现，以及输入框如何处理你输入的内容。",
            "How the transcript looks and how the input box handles what you type.",
        ),
        SettingsTab::Shortcuts => (
            "查看并自定义键盘快捷键。",
            "View and customize keyboard shortcuts.",
        ),
        SettingsTab::Voice => (
            "设置麦克风、语音转录和语音服务。",
            "Configure the microphone, transcription, and speech providers.",
        ),
        SettingsTab::Ai => (
            "配置新会话与工具的默认行为。",
            "Set defaults for new conversations and tools.",
        ),
        SettingsTab::Providers => (
            "管理提供商、模型和连接。",
            "Manage providers, models, and connections.",
        ),
        SettingsTab::Instructions => (
            "设置适用于项目与新会话的指令。",
            "Set instructions for workspaces and new conversations.",
        ),
        SettingsTab::Skills => (
            "管理智能体可用的技能。",
            "Manage skills available to the agent.",
        ),
        SettingsTab::Mcp => ("连接并管理 MCP 服务器。", "Connect and manage MCP servers."),
        SettingsTab::Subagents => (
            "管理可在会话中调用的子智能体。",
            "Manage subagents available to conversations.",
        ),
        SettingsTab::Modes => (
            "定义智能体工作模式和权限。",
            "Define agent modes and permissions.",
        ),
        SettingsTab::Projects => (
            "添加、整理和归档本地项目。",
            "Add, organize, and archive local projects.",
        ),
        SettingsTab::Network => (
            "管理网络、存储、电源和通知。",
            "Manage network, storage, power, and notifications.",
        ),
        SettingsTab::Info => (
            "查看应用版本、更新和反馈入口。",
            "View the application version, updates, and feedback links.",
        ),
        SettingsTab::Automation => ("查看和管理计划运行。", "View and manage scheduled runs."),
        SettingsTab::Import => (
            "导入或导出 Quench 会话。",
            "Import or export Quench sessions.",
        ),
        SettingsTab::Editor => (
            "设置打开项目文件的编辑器。",
            "Choose the editor used to open project files.",
        ),
    };
    match locale {
        Locale::ZhCn => Some(zh),
        Locale::En => Some(en),
        _ => None,
    }
}

/// Pair the current destination with its group; one pictogram is enough for
/// the whole page. Unlike a banner this header never consumes a fixed height.
fn settings_page_heading(
    locale: Locale,
    tab: SettingsTab,
    title: &'static str,
    onboarding: bool,
    compact_nav: bool,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    div()
        .debug_selector(|| "settings-page-heading".into())
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(12.))
        .pr(px(if compact_nav { 0. } else { 24. }))
        .pb(px(14.))
        .border_b_1()
        .border_color(tokens.border_subtle.opacity(0.65))
        .child(
            div()
                .flex_none()
                .size(tokens.ui_text(34.))
                .rounded(px(9.))
                .bg(if tokens.is_steel() {
                    tokens.surface_deep
                } else {
                    tokens.accent_tint
                })
                .border_1()
                .border_color(if tokens.is_steel() {
                    tokens.border
                } else {
                    tokens.accent.opacity(0.18)
                })
                .flex()
                .items_center()
                .justify_center()
                .child(tab_icon(
                    tab,
                    17.,
                    if tokens.is_steel() {
                        tokens.text_secondary
                    } else {
                        tokens.accent
                    },
                )),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            Label::new(title)
                                .id("settings-section-title")
                                .line_height(tokens.ui_text(24.))
                                .text_size(tokens.ui_text(SETTINGS_TITLE_PX))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.text_primary),
                        )
                        .child(
                            div()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(999.))
                                .bg(tokens.tile)
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(tokens.text_muted)
                                .child(t(locale, tab.group().text_key())),
                        ),
                )
                .children(
                    (!onboarding)
                        .then(|| settings_description(locale, tab))
                        .flatten()
                        .map(|description| {
                            div()
                                .debug_selector(|| "settings-section-description".into())
                                .min_w_0()
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .line_height(tokens.ui_text(17.))
                                .text_color(tokens.text_secondary)
                                .child(description)
                        }),
                ),
        )
}

/// Related decisions share one quiet surface instead of one tile per switch.
/// In Tempered Steel mode, matches prototype `.setmain`: flat rows directly on modal surface
/// separated by crisp hairlines rather than nested boxes.
pub(super) fn settings_section(tokens: &ThemeTokens) -> gpui_kit::Div {
    if tokens.is_steel() {
        return div()
            .flex_none()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .px(px(2.))
            .py(px(6.));
    }
    div()
        .flex_none()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .px(px(if tokens.column_width < 400. {
            12.
        } else {
            FORM_CARD_PADDING
        }))
        .py(px(10.))
        .rounded(px(10.))
        .border_1()
        .border_color(tokens.border_subtle.opacity(0.75))
        .bg(tokens.surface)
}

fn dialog_size(width: f32, height: f32) -> (f32, f32, f32) {
    let compact = width < 760.;
    let margins = if compact { 24. } else { 48. };
    (
        (width - margins).clamp(0., SETTINGS_MAX_WIDTH),
        (height - 48.).clamp(0., SETTINGS_MAX_HEIGHT),
        if compact { 176. } else { SETTINGS_NAV_WIDTH },
    )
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

/// Keep the keyboard outline inside the rail, not just the button's layout box.
fn settings_rail_reveal_offset(
    viewport: gpui_kit::Bounds<gpui_kit::Pixels>,
    row: gpui_kit::Bounds<gpui_kit::Pixels>,
    current: gpui_kit::Pixels,
) -> gpui_kit::Pixels {
    let guard = px(5.);
    let top = viewport.top() + guard;
    let bottom = viewport.bottom() - guard;
    if row.top() + current < top {
        (top - row.top()).min(px(0.))
    } else if row.bottom() + current > bottom {
        bottom - row.bottom()
    } else {
        current
    }
}

#[allow(clippy::too_many_arguments)]
fn render_settings_rail(
    locale: Locale,
    active_tab: SettingsTab,
    matched_tabs: &[SettingsTab],
    modal_height: f32,
    rail_fill: Hsla,
    focused: Option<FocusHandle>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let mut nav = div()
        .id("settings-nav-scroll")
        .flex()
        .flex_col()
        .gap(px(1.))
        .track_scroll(&inputs.rail_scroll)
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .pt(px(6.))
        .px(px(8.))
        .pb(px(14.));
    if matched_tabs.is_empty() {
        nav = nav.child(
            div()
                .px(px(10.))
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .text_color(tokens.text_muted)
                .child(t(locale, TextKey::NoMatchingResults)),
        );
    }
    // Headers and rows are direct scroll children so an individual tab (rather
    // than its possibly oversized group) can be revealed on a focus change.
    let mut index = 0;
    let mut reveal = None;
    for group in SettingsGroup::ALL {
        let group_tabs: Vec<SettingsTab> = matched_tabs
            .iter()
            .copied()
            .filter(|tab| tab.group() == group)
            .collect();
        if group_tabs.is_empty() {
            continue;
        }
        nav = nav.child(
            div()
                .flex_none()
                .pt(px(if index == 0 {
                    2.
                } else if tokens.is_steel() {
                    7.
                } else {
                    10.
                }))
                .child(
                    Label::new(t(locale, group.text_key()))
                        .id(SharedString::from(format!("settings-grp-{group:?}")))
                        .px(px(9.0))
                        .pb(px(if tokens.is_steel() { 2.0 } else { 3.0 }))
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted.opacity(0.85)),
                ),
        );
        index += 1;
        for tab in group_tabs {
            let focus = &inputs.rail_focus[tab as usize];
            if focused.as_ref() == Some(focus) {
                reveal = Some((index, modal_height));
            }
            index += 1;
            let selected = tab == active_tab;
            let actions_ref = actions.clone();
            let row_h = if tokens.is_steel() {
                26.0
            } else {
                SETTINGS_ROW_HEIGHT
            };
            let bg = if selected {
                if tokens.is_steel() {
                    tokens.active
                } else {
                    tokens.accent_tint
                }
            } else {
                rail_fill
            };
            let fg = if selected {
                tokens.text_primary
            } else {
                tokens.text_secondary
            };
            let tab_button = Button::new(SharedString::from(format!("settings-tab-{tab:?}")))
                .debug_selector(move || format!("settings-rail-hit-{tab:?}"))
                .ghost()
                .track_focus(focus)
                .tab_stop(true)
                .flex_none()
                .accessibility_label(tab_label(locale, tab))
                .relative()
                .rounded(px(if tokens.is_steel() { 9. } else { 7. }))
                .h(px(row_h))
                .tooltip(tab_label(locale, tab))
                .w_full()
                .px(px(8.))
                .bg(bg)
                .child(super::nav_motion::RowMark {
                    key: format!("settings-mark-{tab:?}").into(),
                    selected,
                    color: tokens.accent,
                    center_y: row_h * 0.5,
                })
                .on_click(move |_, window, cx| {
                    if let Some(action) = &actions_ref.select_tab {
                        action(tab, window, cx);
                    }
                })
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .pl(px(7.))
                        .gap(px(7.))
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(18.))
                                .child(tab_icon(
                                    tab,
                                    14.,
                                    if selected { tokens.accent } else { fg },
                                )),
                        )
                        .child(
                            Label::new(tab_label(locale, tab))
                                .flex_1()
                                .min_w(px(0.))
                                .id(SharedString::from(format!("settings-tab-lbl-{tab:?}")))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(tokens.ui_text(TEXT_UI_PX))
                                .text_color(fg)
                                .when(selected, |label| label.font_weight(FontWeight::MEDIUM)),
                        ),
                );
            nav = nav.child(super::nav_motion::HoverFill {
                button: tab_button,
                idle: bg,
                hover: if selected {
                    if tokens.is_steel() {
                        tokens.active
                    } else {
                        tokens.accent_tint
                    }
                } else {
                    tokens.tile_hover
                },
            });
        }
    }
    if inputs.rail_last_reveal.replace(reveal) != reveal
        && let Some((index, _)) = reveal
    {
        let scroll = &inputs.rail_scroll;
        if let Some(row) = scroll.bounds_for_item(index) {
            let mut offset = scroll.offset();
            offset.y = settings_rail_reveal_offset(scroll.bounds(), row, offset.y);
            scroll.set_offset(offset);
        } else {
            scroll.scroll_to_item(index);
        }
    }

    // The short rail cannot show every destination at once. Keep the remaining
    // extent visible, and provide a drag target instead of relying on wheel input.
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(nav)
        .child(crate::motion::smooth_wheel_canvas(
            inputs.rail_wheel.clone(),
            &inputs.rail_scroll,
            None,
        ))
        .child(
            gpui_kit::base::Scrollbar::vertical(&inputs.rail_scroll)
                .id("settings-navigation-scrollbar")
                .mode(gpui_kit::base::ScrollbarMode::Scrolling)
                .styles(|s| {
                    s.thumb(|el| el.bg(tokens.text_muted.opacity(0.36)))
                        .thumb_hover(|el| el.bg(tokens.text_secondary.opacity(0.72)))
                        .thumb_active(|el| el.bg(tokens.accent))
                }),
        )
}

/// Renders the centered Settings modal overlay.
#[allow(clippy::too_many_arguments)]
pub fn render(
    viewport_width: f32,
    viewport_height: f32,
    locale: Locale,
    settings: &AppSettings,
    editing_profile_id: Option<&str>,
    onboarding: bool,
    active_tab: SettingsTab,
    theme_mode: UiThemeMode,
    language_setting: LanguageSetting,
    font_scale: FontScale,
    show_thinking: bool,
    connection: &ConnectionTestState,
    fetching_models: bool,
    fetched_models_error: Option<&str>,
    mcp_connected_tools: usize,
    mcp_failures: &[(String, String)],
    mcp_oauth_status: &std::collections::HashMap<String, crate::bridge::McpOAuthStatus>,
    mcp_raw_json_open: bool,
    external_import_feedback: Option<&str>,
    discovered_skills: &[SkillSummary],
    skill_save_feedback: Option<&(bool, String)>,
    storage_stats: Option<&StorageStats>,
    storage_cleanup_feedback: Option<&str>,
    extended: ExtendedSettingsView<'_>,
    focused: Option<FocusHandle>,
    inputs: &SettingsInputs,
    actions: SettingsActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let actions = Rc::new(actions);
    let title = if onboarding {
        t(locale, TextKey::WelcomeConfigureModel)
    } else {
        t(locale, TextKey::Settings)
    };

    let matched_tabs =
        super::search_modal::matching_settings_destinations(extended.settings_search, locale);
    let (modal_width, modal_height, rail_width) = dialog_size(viewport_width, viewport_height);
    let compact = viewport_width < 760.;
    let left_pad = if compact {
        20.
    } else {
        SETTINGS_CONTENT_PAD_LEFT
    };
    let right_pad = if compact {
        24.
    } else {
        SETTINGS_CONTENT_PAD_RIGHT
    };
    // On a phone-sized window one column belongs to the form, not a permanent
    // list of seventeen pages. The same search limits the native destination menu.
    let top_navigation = modal_width < 580.;
    let rail_width = if top_navigation {
        0.
    } else {
        rail_width.min((modal_width - 180.).max(100.))
    };
    let rail_fill = tokens.workbench_rail();
    // Keep shared row helpers responsive to this Settings content column,
    // without changing the workbench/composer width.
    let mut pane_tokens = (*tokens).clone();
    pane_tokens.column_width = (modal_width - rail_width - left_pad - right_pad).max(0.);
    let tokens = &pane_tokens;
    let nav = render_settings_rail(
        locale,
        active_tab,
        &matched_tabs,
        modal_height,
        rail_fill,
        focused,
        inputs,
        &actions,
        tokens,
    );

    let catalog_page = matches!(
        active_tab,
        SettingsTab::Providers
            | SettingsTab::Mcp
            | SettingsTab::Skills
            | SettingsTab::Subagents
            | SettingsTab::Projects
    );
    let provider_chooser_open = active_tab == SettingsTab::Providers
        && extended.catalog_editor == Some(SettingsTab::Providers);
    // Only an existing, incomplete profile uses the legacy inline recovery flow.
    // A fresh profile starts at the service list and uses the same add dialog as
    // a later service; there is no implicitly selected provider.
    let inline_provider_recovery = onboarding && !settings.profiles.is_empty();
    let provider_dialog_open = active_tab == SettingsTab::Providers
        && !inline_provider_recovery
        && (provider_chooser_open
            || provider_editor_visible(false, extended.provider_editor_open, actions.focus.key));
    let section_title = if onboarding && active_tab == SettingsTab::Providers {
        title
    } else {
        match active_tab {
            SettingsTab::Providers => t(locale, TextKey::SettingsModelsHeading),
            SettingsTab::Mcp => t(locale, TextKey::SettingsMcpHeading),
            SettingsTab::Projects => t(locale, TextKey::SettingsProjectsHeading),
            _ => tab_label(locale, active_tab),
        }
    };
    let (connection_text, connection_color) = connection_line(locale, connection, tokens);
    let body = match active_tab {
        SettingsTab::Providers if inline_provider_recovery && provider_chooser_open => {
            render_provider_service_chooser(locale, inputs, &actions, tokens).into_any_element()
        }
        SettingsTab::Providers => render_providers_tab(
            locale,
            settings,
            editing_profile_id,
            inline_provider_recovery,
            inline_provider_recovery,
            false,
            fetching_models,
            fetched_models_error,
            viewport_width < 900.,
            viewport_height,
            inputs,
            &actions,
            tokens,
        )
        .into_any_element(),
        SettingsTab::Mcp => render_mcp_tab(
            locale,
            settings,
            mcp_connected_tools,
            mcp_failures,
            mcp_oauth_status,
            extended.mcp_test_status,
            &extended.catalog_queries[1],
            extended.catalog_editor == Some(SettingsTab::Mcp),
            mcp_raw_json_open || actions.focus.key == Some(TextKey::McpServersLabel),
            external_import_feedback,
            inputs,
            &actions,
            tokens,
        )
        .into_any_element(),
        SettingsTab::Skills => render_skills_tab(
            locale,
            settings,
            discovered_skills,
            skill_save_feedback,
            &extended.catalog_queries[0],
            extended.catalog_editor == Some(SettingsTab::Skills),
            inputs,
            &actions,
            tokens,
        )
        .into_any_element(),
        SettingsTab::Subagents => render_subagents_tab(
            locale,
            settings,
            &extended.catalog_queries[2],
            extended.catalog_editor == Some(SettingsTab::Subagents)
                || matches!(
                    actions.focus.key,
                    Some(TextKey::SubagentModelLabel | TextKey::SubagentFallbackLabel)
                ),
            inputs,
            &actions,
            tokens,
        )
        .into_any_element(),
        SettingsTab::Projects => crate::views::settings_management::render_projects_manager(
            locale,
            extended.projects,
            extended.project_sessions,
            extended.expanded_project_card,
            extended.project_query,
            extended.projects_sort_by_name,
            extended.catalog_editor == Some(SettingsTab::Projects),
            extended.project_add_pending,
            extended.project_feedback,
            inputs,
            &actions,
            tokens,
        )
        .into_any_element(),
        SettingsTab::Instructions => render_projects_tab(
            locale,
            extended.instructions,
            extended.memory_feedback,
            inputs,
            &actions,
            tokens,
        )
        .into_any_element(),
        SettingsTab::Modes => render_modes_tab(
            locale,
            extended.modes,
            extended.active_custom_mode_id,
            extended.active_custom_mode_matches,
            extended.can_select_custom_mode,
            extended.new_mode_read_only,
            extended.mode_editor_tab,
            extended.mode_feedback,
            inputs,
            &actions,
            tokens,
        )
        .into_any_element(),
        SettingsTab::Network => div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .w_full()
            .child(render_network_tab(
                locale, settings, inputs, &actions, tokens,
            ))
            .child(render_lan_webui(
                locale,
                settings,
                extended.webui_status,
                extended.webui_error,
                inputs,
                &actions,
                tokens,
            ))
            .child(super::settings_system::storage_header(
                locale,
                storage_stats,
                tokens,
            ))
            .child(render_storage_cleanup(
                locale,
                storage_stats,
                storage_cleanup_feedback,
                &actions,
                tokens,
            ))
            .child(crate::views::settings_management::render_data_relocation(
                locale,
                extended.relocate_feedback,
                extended.relocate_destination,
                inputs,
                &actions,
                tokens,
            ))
            .child(super::settings_system::power_and_close(
                locale, settings, &actions, tokens,
            ))
            .child(render_notifications(
                locale,
                settings.desktop_notifications,
                &actions,
                tokens,
            ))
            .into_any_element(),
        SettingsTab::Info => div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .w_full()
            .child(super::settings_system::about_hero(locale, tokens))
            .child(render_agent_guide(locale, inputs, &actions, tokens))
            .child(render_info(
                locale,
                UpdateView {
                    release: extended.latest_release,
                    error: extended.update_check_error,
                    checking: extended.checking_updates,
                    downloading: extended.downloading_update,
                    bytes: extended.update_download_bytes,
                    speed_bps: extended.update_download_speed,
                    feedback: extended.update_download_feedback,
                    staged_asset: extended.staged_update_asset,
                    install_failed: extended.update_install_failed,
                    work_busy: extended.update_work_busy,
                    queued: extended.update_queued,
                    handoff_status: extended.update_handoff_status.as_deref(),
                    silent_supported: extended.update_silent_supported,
                },
                &actions,
                tokens,
            ))
            .child(super::settings_system::about_links(
                locale, &actions, tokens,
            ))
            .into_any_element(),
        SettingsTab::Automation => render_scheduled_tasks(
            locale,
            extended.scheduled_tasks,
            extended.scheduled_runs,
            Some(inputs),
            &actions,
            tokens,
        )
        .into_any_element(),
        SettingsTab::Appearance => render_appearance_tab(
            locale,
            (theme_mode, language_setting, font_scale),
            settings,
            inputs,
            &actions,
            tokens,
        )
        .into_any_element(),
        SettingsTab::Conversation => {
            render_conversation(locale, settings, show_thinking, &actions, tokens)
                .into_any_element()
        }
        SettingsTab::Voice => div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(render_voice_preferences(
                locale, settings, inputs, &actions, tokens,
            ))
            .child(crate::views::settings_studio::render_voice(
                locale, settings, inputs, &actions, tokens,
            ))
            .into_any_element(),
        SettingsTab::Ai => div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .w_full()
            .child(crate::views::settings_studio::render_ai_tab(
                locale, settings, inputs, &actions, tokens,
            ))
            .child(render_execution(locale, settings, inputs, &actions, tokens))
            .into_any_element(),
        SettingsTab::Import => div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .w_full()
            .child(crate::views::settings_studio::render_import_tab(
                locale, &actions, tokens,
            ))
            .child(
                crate::views::settings_management::render_external_sessions_and_export(
                    locale,
                    extended.discovered_external_sessions,
                    extended.external_scan_done,
                    extended.export_feedback,
                    &actions,
                    tokens,
                ),
            )
            .into_any_element(),
        SettingsTab::Editor => {
            render_editor_tab(locale, inputs, &actions, tokens).into_any_element()
        }
        SettingsTab::Shortcuts => {
            render_shortcuts_tab(locale, settings, inputs, &actions, tokens).into_any_element()
        }
    };

    let close_scrim = actions.clone();
    let close_button = actions.clone();
    let mcp_dialog_open =
        active_tab == SettingsTab::Mcp && extended.catalog_editor == Some(SettingsTab::Mcp);
    let modal = div()
        .id("settings-studio")
        .relative()
        .flex()
        .when(top_navigation, |el| el.flex_col())
        .when(!top_navigation, |el| el.flex_row())
        .w(px(modal_width))
        .h(px(modal_height))
        .overflow_hidden()
        .rounded(px(SETTINGS_RADIUS))
        .border_1()
        .border_color(tokens.border_subtle)
        .shadow(tokens.shadow_popover())
        .bg(tokens.canvas)
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_click(|_, _, cx| {
            cx.stop_propagation();
        })
        .when(top_navigation, |el| {
            let filtered = matched_tabs.clone();
            let select = actions.select_tab.clone();
            let menu_label = if filtered.is_empty() {
                t(locale, TextKey::NoMatchingResults)
            } else {
                tab_label(locale, active_tab)
            };
            el.child(
                div()
                    .debug_selector(|| "settings-compact-nav".into())
                    .flex_none()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .pl(px(12.))
                    .pr(px(48.))
                    .py(px(8.))
                    .bg(rail_fill)
                    .rounded_t(px(SETTINGS_RADIUS - 1.))
                    .border_b_1()
                    .border_color(tokens.border_subtle)
                    .child(
                        search_field("settings-rail-search", &inputs.settings_search, tokens)
                            .flex_1(),
                    )
                    .child(
                        field_chrome(Button::new("settings-compact-destinations").ghost(), tokens)
                            .debug_selector(|| "settings-compact-destinations".into())
                            .tab_stop(true)
                            .track_focus(&inputs.rail_focus[active_tab as usize])
                            .disabled(filtered.is_empty())
                            .label(menu_label)
                            .accessibility_label(t(locale, TextKey::Settings))
                            .icon(Icons::chevron_down(12., tokens.text_secondary))
                            .dropdown_menu_with_anchor(
                                gpui_kit::Anchor::TopRight,
                                move |mut menu, _, _| {
                                    let mut previous_group = None;
                                    for tab in filtered.iter().copied() {
                                        if previous_group.is_some_and(|group| group != tab.group())
                                        {
                                            menu = menu.separator();
                                        }
                                        previous_group = Some(tab.group());
                                        let action = select.clone();
                                        menu = menu.item(
                                            PopupMenuItem::new(tab_label(locale, tab))
                                                .checked(tab == active_tab)
                                                .on_click(move |_, w, cx| {
                                                    if let Some(f) = &action {
                                                        f(tab, w, cx);
                                                    }
                                                }),
                                        );
                                    }
                                    menu
                                },
                            ),
                    ),
            )
        })
        .when(!top_navigation, |el| {
            el.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .w(px(rail_width))
                    .h_full()
                    .bg(rail_fill)
                    // Clipping is rectangular, so each half rounds its own outer corners.
                    .rounded_l(px(SETTINGS_RADIUS - 1.))
                    .border_r_1()
                    .border_color(if tokens.is_steel() {
                        tokens.border
                    } else {
                        tokens.border_subtle
                    })
                    .child(
                        div()
                            .px(px(14.))
                            .pt(px(14.))
                            .pb(px(8.))
                            .text_size(tokens.ui_text(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.text_primary)
                            .child(t(locale, TextKey::Settings)),
                    )
                    .child(
                        div().px(px(10.)).pb(px(4.)).child(
                            search_field("settings-rail-search", &inputs.settings_search, tokens)
                                .w_full(),
                        ),
                    )
                    .child(nav),
            )
        })
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .h_full()
                .bg(if tokens.is_steel() {
                    tokens.surface
                } else {
                    tokens.canvas
                })
                .when(top_navigation, |pane| {
                    pane.rounded_b(px(SETTINGS_RADIUS - 1.))
                })
                .when(!top_navigation, |pane| {
                    pane.rounded_r(px(SETTINGS_RADIUS - 1.))
                })
                .child(crate::motion::smooth_wheel_canvas(
                    inputs.body_wheel.clone(),
                    &actions.focus.scroll,
                    Some(inputs.provider_catalog_scroll.clone()),
                ))
                .when(tokens.is_steel() && !top_navigation, |pane| {
                    let close_steel = actions.close.clone();
                    pane.child(
                        div()
                            .flex_none()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .pl(px(left_pad))
                            .pr(px(16.))
                            .py(px(13.))
                            .border_b_1()
                            .border_color(tokens.border)
                            .child(div().flex_1().min_w_0().child(settings_page_heading(
                                locale,
                                active_tab,
                                section_title,
                                onboarding,
                                top_navigation,
                                tokens,
                            )))
                            .child(
                                Button::new("settings-close")
                                    .icon(Icons::close(13., tokens.text_secondary))
                                    .small()
                                    .size(px(28.))
                                    .rounded(px(8.))
                                    .ghost()
                                    .tab_stop(true)
                                    .accessibility_label(t(locale, TextKey::CloseSettings))
                                    .tooltip(t(locale, TextKey::CloseSettings))
                                    .on_click(move |_, window, cx| call(&close_steel, window, cx)),
                            ),
                    )
                })
                .child(
                    div()
                        .id(("settings-body-scroll", active_tab as usize))
                        .debug_selector(|| "settings-body-viewport".into())
                        .track_scroll(&actions.focus.scroll)
                        .flex()
                        .flex_col()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .overflow_y_scroll()
                        .pl(px(left_pad))
                        .pr(px(if catalog_page && !compact {
                            right_pad - 6.
                        } else {
                            right_pad
                        }))
                        .pt(px(if top_navigation || tokens.is_steel() {
                            16.
                        } else {
                            SETTINGS_CONTENT_PAD_TOP
                        }))
                        .pb(px(if compact {
                            32.
                        } else {
                            SETTINGS_CONTENT_PAD_BOTTOM
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(if compact { 16. } else { 22. }))
                                .flex_none()
                                .w_full()
                                .when(!(tokens.is_steel() && !top_navigation), |col| {
                                    col.child(settings_page_heading(
                                        locale,
                                        active_tab,
                                        section_title,
                                        onboarding,
                                        top_navigation,
                                        tokens,
                                    ))
                                })
                                .child(body)
                                .relative()
                                .with_animation(
                                    ("settings-tab-in", active_tab as usize),
                                    crate::motion::enter(180),
                                    |el, p| {
                                        el.top(px(crate::motion::slide_up(p, 6.0)))
                                            .opacity(crate::motion::settle_opacity(p))
                                    },
                                ),
                        ),
                )
                .children(
                    actions
                        .save_error
                        .clone()
                        .filter(|_| !mcp_dialog_open && !provider_dialog_open)
                        .map(|error| {
                            div()
                                .flex_none()
                                .w_full()
                                .px(px(16.))
                                .py(px(8.))
                                .bg(tokens.status_error.opacity(0.10))
                                .text_color(tokens.status_error)
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .child(error)
                                .relative()
                                .with_animation(
                                    "settings-save-error-in",
                                    crate::motion::pop_in(),
                                    |el, p| {
                                        el.top(px(crate::motion::slide_up(p, 4.0)))
                                            .opacity(crate::motion::settle_opacity(p))
                                    },
                                )
                        }),
                )
                .children(
                    (active_tab == SettingsTab::Providers && inline_provider_recovery).then(|| {
                        let can_delete = settings.profiles.len() > 1
                            && editing_profile_id.is_some_and(|id| {
                                settings.profiles.iter().any(|profile| profile.id == id)
                            });
                        div()
                            .flex_none()
                            .flex()
                            .justify_center()
                            .w_full()
                            .py(px(12.0))
                            .px(px(if viewport_width < 720. {
                                12.
                            } else {
                                SETTINGS_CONTENT_PAD_LEFT
                            }))
                            .border_t_1()
                            .border_color(tokens.border_subtle)
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .w_full()
                                    .max_w(px(760.0))
                                    .children((!connection_text.is_empty()).then(|| {
                                        div()
                                            .id("connection-status-scroll")
                                            .max_h(px(52.))
                                            .overflow_y_scroll()
                                            .child(
                                                Label::new(SharedString::from(
                                                    connection_text.clone(),
                                                ))
                                                .id("settings-connection-status")
                                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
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
                                            .child({
                                                let actions = actions.clone();
                                                super::controls::form_action(
                                                    Button::new("settings-setup-cancel"),
                                                    tokens,
                                                )
                                                .label(t(locale, TextKey::Cancel))
                                                .small()
                                                .ghost()
                                                .tab_stop(true)
                                                .on_click(move |_, window, cx| {
                                                    call(
                                                        &actions.cancel_provider_editor,
                                                        window,
                                                        cx,
                                                    )
                                                })
                                            })
                                            .children(
                                                (!provider_chooser_open
                                                    && (onboarding
                                                        || inputs.provider_connection_open
                                                        || inputs.provider_preset_draft.is_some()
                                                        || actions.focus.key
                                                            == Some(TextKey::TestConnection)))
                                                .then(|| {
                                                    let actions = actions.clone();
                                                    super::controls::form_action(
                                                        Button::new("settings-test"),
                                                        tokens,
                                                    )
                                                    .label(t(
                                                        locale,
                                                        if matches!(
                                                            connection,
                                                            ConnectionTestState::Testing
                                                        ) {
                                                            TextKey::TestingConnection
                                                        } else {
                                                            TextKey::TestConnection
                                                        },
                                                    ))
                                                    .small()
                                                    .outline()
                                                    .tab_stop(true)
                                                    .disabled(matches!(
                                                        connection,
                                                        ConnectionTestState::Testing
                                                    ))
                                                    .on_click(move |_, window, cx| {
                                                        call(&actions.test, window, cx)
                                                    })
                                                }),
                                            )
                                            .children(
                                                (can_delete && inputs.provider_connection_open)
                                                    .then(|| {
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
                                                    }),
                                            )
                                            .children((!onboarding).then(|| {
                                                let actions = actions.clone();
                                                Button::new("settings-activate")
                                                    .label(t(locale, TextKey::UseThisProfile))
                                                    .small()
                                                    .outline()
                                                    .on_click(move |_, window, cx| {
                                                        call(&actions.activate, window, cx)
                                                    })
                                            }))
                                            .children((!provider_chooser_open).then(|| {
                                                let actions = actions.clone();
                                                super::controls::form_action(
                                                    Button::new("settings-save"),
                                                    tokens,
                                                )
                                                .label(t(
                                                    locale,
                                                    if onboarding {
                                                        TextKey::ProviderSetupSave
                                                    } else {
                                                        TextKey::SaveAndApply
                                                    },
                                                ))
                                                .small()
                                                .primary()
                                                .tab_stop(true)
                                                .on_click(move |_, window, cx| {
                                                    call(&actions.save, window, cx)
                                                })
                                            })),
                                    ),
                            )
                    }),
                ),
        )
        .when(!(tokens.is_steel() && !top_navigation), |m| {
            m.child(
                div().absolute().top(px(12.)).right(px(16.)).child(
                    Button::new("settings-close")
                        .icon(Icons::close(12., tokens.text_secondary))
                        .small()
                        .size(px(24.))
                        .ghost()
                        .tab_stop(true)
                        .accessibility_label(t(locale, TextKey::CloseSettings))
                        .tooltip(t(locale, TextKey::CloseSettings))
                        .on_click(move |_, window, cx| call(&close_button.close, window, cx)),
                ),
            )
        })
        .relative()
        .focus_trap("settings-studio-focus", &inputs.settings_scope)
        .with_animation("settings-modal-in", crate::motion::surface_in(), |el, p| {
            el.top(px(crate::motion::slide_up(p, 8.0)))
                .opacity(crate::motion::settle_opacity(p))
        });

    let scrim_color = tokens.scrim;
    div()
        .id("settings-overlay")
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .occlude()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| call(&close_scrim.close, window, cx))
        .child(modal)
        .children(provider_dialog_open.then(|| {
            render_service_dialog(
                viewport_width,
                viewport_height,
                locale,
                settings,
                editing_profile_id,
                provider_chooser_open,
                fetching_models,
                fetched_models_error,
                connection,
                inputs,
                &actions,
                tokens,
            )
        }))
        .children(mcp_dialog_open.then(|| {
            render_mcp_editor_dialog(
                locale,
                McpEditorState {
                    editing: extended.mcp_editor_id.is_some(),
                    http: extended.mcp_editor_http,
                    saving: extended.mcp_editor_saving,
                },
                (viewport_width, viewport_height),
                inputs,
                &actions,
                tokens,
            )
        }))
        .with_animation(
            "settings-scrim-in",
            crate::motion::pop_in(),
            move |el, p| el.bg(scrim_color.opacity(crate::motion::fade(p))),
        )
}

struct McpEditorState {
    editing: bool,
    http: bool,
    saving: bool,
}

fn render_mcp_editor_dialog(
    locale: Locale,
    McpEditorState {
        editing,
        http,
        saving,
    }: McpEditorState,
    (width, height): (f32, f32),
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let heading = t(
        locale,
        if editing {
            TextKey::EditLabel
        } else {
            TextKey::AddMcpServer
        },
    );
    let labels = match locale {
        Locale::ZhCn => [
            "连接方式",
            "本地程序",
            "HTTP 地址",
            "命令",
            "服务地址",
            "全局配置 · 新服务保存后默认停用",
        ],
        Locale::ZhTw => [
            "連線方式",
            "本機程式",
            "HTTP 位址",
            "命令",
            "服務位址",
            "全域設定 · 新服務儲存後預設停用",
        ],
        _ => [
            "Transport",
            "Local program",
            "HTTP address",
            "Command",
            "Server URL",
            "Global configuration · New servers start disabled",
        ],
    };
    let close_scrim = actions.clone();
    let close_button = actions.clone();
    let cancel = actions.clone();
    let save = actions.clone();
    div()
        .id("mcp-editor-overlay")
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .occlude()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .flex()
        .items_center()
        .justify_center()
        .bg(tokens.scrim)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            call(&close_scrim.reset_mcp_form, window, cx);
        })
        .child(
            div()
                .id("mcp-editor-dialog")
                .occlude()
                .w(px(520.0_f32.min((width - 24.).max(0.))))
                .max_h(px((height - 30.).max(0.)))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(13.))
                .p(px(20.))
                .rounded(px(18.))
                .bg(tokens.surface)
                .border_1()
                .border_color(tokens.border_subtle)
                .shadow(tokens.shadow_dialog())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_color(tokens.text_primary).child(heading))
                        .child(
                            Button::new("mcp-editor-x")
                                .icon(Icons::close(12., tokens.text_secondary))
                                .small()
                                .ghost()
                                .tab_stop(true)
                                .disabled(saving)
                                .accessibility_label(t(locale, TextKey::PromptCancel))
                                .on_click(move |_, window, cx| {
                                    call(&close_button.reset_mcp_form, window, cx)
                                }),
                        ),
                )
                .child(
                    div()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary)
                        .child(labels[0]),
                )
                .child(
                    div().flex().gap(px(8.)).children(
                        [(false, labels[1]), (true, labels[2])].into_iter().map(
                            |(choice, label)| {
                                let select = actions.set_mcp_editor_http.clone();
                                Button::new(("mcp-transport", choice as usize))
                                    .label(label)
                                    .ghost()
                                    .tab_stop(true)
                                    .flex_1()
                                    .h(px(40.))
                                    .bg(tokens.tile)
                                    .selected(choice == http)
                                    .toggled(choice == http)
                                    .disabled(saving)
                                    .icon(if choice {
                                        Icons::layers(14., tokens.text_secondary)
                                    } else {
                                        Icons::terminal(14., tokens.text_secondary)
                                    })
                                    .on_click(move |_, window, cx| {
                                        if let Some(select) = &select {
                                            select(choice, window, cx);
                                        }
                                    })
                            },
                        ),
                    ),
                )
                .child(field_interactive(
                    "mcp_new_name",
                    t(locale, TextKey::McpNameLabel),
                    &inputs.mcp_name,
                    !saving,
                    tokens,
                ))
                .child(if http {
                    field_interactive("mcp_new_url", labels[4], &inputs.mcp_url, !saving, tokens)
                        .into_any_element()
                } else {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(field_interactive(
                            "mcp_new_command",
                            labels[3],
                            &inputs.mcp_target,
                            !saving,
                            tokens,
                        ))
                        .child(field_interactive(
                            "mcp_new_args",
                            t(locale, TextKey::McpArgsLabel),
                            &inputs.mcp_args,
                            !saving,
                            tokens,
                        ))
                        .into_any_element()
                })
                .child(field_interactive(
                    "mcp_credentials",
                    if http { model_copy(locale,"HTTP headers · JSON","HTTP 请求头 · JSON","HTTP 請求標頭 · JSON") } else {model_copy(locale,"Environment variables · JSON","环境变量 · JSON","環境變數 · JSON")},
                    &inputs.mcp_secret_map, !saving, tokens,
                ))
                .child(div().whitespace_normal().text_size(tokens.ui_text(TEXT_SMALL_PX)).text_color(tokens.text_secondary).child(model_copy(locale,
                    "Saved values stay hidden. Leave blank to keep them for this connection; enter a JSON object to replace, or {} to clear.",
                    "已保存的值不会显示。同一连接留空保留原值；填写 JSON 对象可替换，填 {} 可清空。",
                    "已儲存的值不會顯示。同一連線留空保留原值；填寫 JSON 物件可取代，填 {} 可清空。")))
                .child(
                    div()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_muted)
                        .child(labels[5]),
                )
                .children(actions.save_error.clone().map(|error| {
                    div()
                        .text_color(tokens.status_error)
                        .whitespace_normal()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .child(error)
                }))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            Button::new("mcp-cancel-edit")
                                .label(t(locale, TextKey::PromptCancel))
                                .small()
                                .ghost()
                                .tab_stop(true)
                                .disabled(saving)
                                .on_click(move |_, window, cx| {
                                    call(&cancel.reset_mcp_form, window, cx)
                                }),
                        )
                        .child(
                            super::controls::form_action(Button::new("mcp-add-submit"), tokens)
                                .label(t(locale, TextKey::SaveAndApply))
                                .small()
                                .primary()
                                .tab_stop(true)
                                .disabled(saving)
                                .on_click(move |_, window, cx| {
                                    call(&save.add_mcp_server, window, cx)
                                }),
                        ),
                )
                .relative()
                .focus_trap("mcp-editor-focus", &inputs.mcp_scope)
                .with_animation("mcp-editor-in", crate::motion::surface_in(), |el, p| {
                    el.top(px(crate::motion::slide_up(p, 8.0)))
                        .opacity(crate::motion::settle_opacity(p))
                }),
        )
        .with_animation("mcp-editor-scrim-in", crate::motion::pop_in(), {
            let scrim = tokens.scrim;
            move |el, p| el.bg(scrim.opacity(crate::motion::fade(p)))
        })
}

/// A service editor has connection and model controls; advanced overrides belong to each model.
#[allow(clippy::too_many_arguments)]
fn render_service_dialog(
    viewport_width: f32,
    viewport_height: f32,
    locale: Locale,
    settings: &AppSettings,
    editing_profile_id: Option<&str>,
    chooser: bool,
    fetching_models: bool,
    fetched_models_error: Option<&str>,
    connection: &ConnectionTestState,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement + use<> {
    let cancel = actions.clone();
    let save = actions.clone();
    let test = actions.clone();
    let usable_width = (viewport_width - 48.).clamp(280., 1040.);

    let editing = inputs.provider_preset_draft.is_none()
        && !chooser
        && editing_profile_id
            .is_some_and(|id| settings.profiles.iter().any(|profile| profile.id == id));
    let title = if editing {
        t(locale, TextKey::EditServiceTitle)
    } else {
        model_copy(locale, "Add AI service", "添加 AI 服务", "新增 AI 服務")
    };
    let (connection_text, connection_color) = connection_line(locale, connection, tokens);
    let compact_setup = usable_width < 810.;
    let outer_scroll = chooser || compact_setup;
    let content = if chooser {
        render_provider_service_chooser(locale, inputs, actions, tokens).into_any_element()
    } else {
        render_providers_tab(
            locale,
            settings,
            editing_profile_id,
            false,
            true,
            false,
            fetching_models,
            fetched_models_error,
            compact_setup,
            viewport_height,
            inputs,
            actions,
            tokens,
        )
        .into_any_element()
    };
    let scrim_color = tokens.scrim;
    div()
        .id("provider-setup-overlay")
        .absolute()
        .inset_0()
        .occlude()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .id("provider-setup-dialog")
                .w(px(usable_width))
                .h(px((viewport_height - 48.).clamp(320., 860.)))
                .flex()
                .flex_col()
                .gap(px(10.))
                .p(px(if usable_width < 730. { 14. } else { 18. }))
                .rounded(px(16.))
                .border_1()
                .border_color(tokens.border_subtle)
                .bg(tokens.surface)
                .shadow(tokens.shadow_popover())
                .overflow_hidden()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(10.))
                        .pb(px(11.))
                        .border_b_1()
                        .border_color(tokens.border_subtle)
                        .child(
                            div()
                                .min_w(px(0.))
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(
                                    div()
                                        .flex_none()
                                        .size(px(32.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(9.))
                                        .bg(tokens.tile_hover)
                                        .child(Icons::layers(16., tokens.text_secondary)),
                                )
                                .child(
                                    div()
                                        .text_size(tokens.ui_text(18.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(tokens.text_primary)
                                        .child(title),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.))
                                .debug_selector(|| "service-header-actions".into())
                                .children(editing.then(|| {
                                    super::controls::form_action(
                                        Button::new("pi-provider-test"),
                                        tokens,
                                    )
                                    .debug_selector(|| "service-test".into())
                                    .ghost()
                                    .small()
                                    .tab_stop(true)
                                    .disabled(matches!(connection, ConnectionTestState::Testing))
                                    .label(t(
                                        locale,
                                        if matches!(connection, ConnectionTestState::Testing) {
                                            TextKey::TestingConnection
                                        } else {
                                            TextKey::TestConnection
                                        },
                                    ))
                                    .on_click(move |_, window, cx| call(&test.test, window, cx))
                                }))
                                .child(
                                    Button::new("pi-provider-cancel")
                                        .debug_selector(|| "service-cancel".into())
                                        .ghost()
                                        .small()
                                        .tab_stop(true)
                                        .label(t(locale, TextKey::Cancel))
                                        .on_click(move |_, window, cx| {
                                            call(&cancel.cancel_provider_editor, window, cx)
                                        }),
                                )
                                .children((!chooser).then(|| {
                                    super::controls::form_action(
                                        Button::new("pi-provider-save"),
                                        tokens,
                                    )
                                    .debug_selector(|| "service-save".into())
                                    .primary()
                                    .small()
                                    .tab_stop(true)
                                    .disabled(inputs.provider_model_draft.is_empty())
                                    .label(model_copy(
                                        locale,
                                        "Save service",
                                        "保存服务",
                                        "儲存服務",
                                    ))
                                    .on_click(move |_, window, cx| call(&save.save, window, cx))
                                })),
                        ),
                )
                .children(actions.save_error.clone().map(|message| {
                    div()
                        .relative()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.status_error)
                        .rounded(px(8.))
                        .px(px(10.))
                        .py(px(5.))
                        .bg(tokens.status_error.opacity(0.08))
                        .child(message)
                        .with_animation("provider-save-err-in", crate::motion::pop_in(), |el, p| {
                            el.top(px(crate::motion::slide_up(p, 4.0)))
                                .opacity(crate::motion::settle_opacity(p))
                        })
                }))
                .children((!connection_text.is_empty() && !chooser).then(|| {
                    div()
                        .relative()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(connection_color)
                        .child(connection_text.clone())
                        .with_animation(
                            "provider-conn-status-in",
                            crate::motion::pop_in(),
                            |el, p| {
                                el.top(px(crate::motion::slide_up(p, 3.0)))
                                    .opacity(crate::motion::settle_opacity(p))
                            },
                        )
                }))
                .child(
                    div()
                        .relative()
                        .w_full()
                        .flex_1()
                        .min_h(px(0.))
                        .child(
                            div()
                                .id("provider-setup-body")
                                .size_full()
                                .min_h(px(0.))
                                .flex()
                                .flex_col()
                                .when(outer_scroll, |el| {
                                    el.pr(px(9.))
                                        .overflow_y_scroll()
                                        .track_scroll(&inputs.provider_form_scroll)
                                })
                                .when(!outer_scroll, |el| el.overflow_hidden())
                                .child(content),
                        )
                        .children(outer_scroll.then(|| {
                            model_pane_scrollbar(
                                "provider-setup-visible-scroll",
                                &inputs.provider_form_scroll,
                                tokens,
                            )
                        })),
                )
                .relative()
                .focus_trap("provider-setup-focus", &inputs.provider_scope)
                .with_animation("provider-setup-in", crate::motion::surface_in(), |el, p| {
                    el.top(px(crate::motion::slide_up(p, 8.0)))
                        .opacity(crate::motion::settle_opacity(p))
                }),
        )
        .with_animation(
            "provider-setup-scrim-in",
            crate::motion::pop_in(),
            move |el, p| el.bg(scrim_color.opacity(crate::motion::fade(p))),
        )
}

fn provider_editor_visible(
    onboarding: bool,
    explicitly_open: bool,
    focus: Option<TextKey>,
) -> bool {
    onboarding || explicitly_open || focus.is_some_and(|key| key != TextKey::SettingsModels)
}

#[allow(clippy::too_many_arguments)]
fn render_providers_tab(
    locale: Locale,
    settings: &AppSettings,
    editing_profile_id: Option<&str>,
    onboarding: bool,
    provider_editor_open: bool,
    show_presets: bool,
    fetching_models: bool,
    fetched_models_error: Option<&str>,
    compact_setup: bool,
    viewport_height: f32,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let edited = inputs
        .provider_preset_draft
        .clone()
        .or_else(|| editing_profile(settings, editing_profile_id));
    let current_kind = inputs
        .provider_kind_draft
        .or_else(|| edited.as_ref().map(|profile| profile.kind))
        .unwrap_or_default();
    let kind_actions = actions.clone();
    let kind_chips = field_chrome(Button::new("pi-provider-api-format").outline(), tokens)
        .w_full()
        .tab_stop(true)
        .accessibility_label(SharedString::from(current_kind.label()))
        .child(
            div()
                .flex()
                .items_center()
                .w_full()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(current_kind.label()),
                )
                .child(Icons::chevron_down(13., tokens.text_muted)),
        )
        .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |mut menu, _, _| {
            for kind in ProviderKind::ALL {
                let label = kind.label();
                let callback = kind_actions.clone();
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .checked(kind == current_kind)
                        .on_click(move |_, window, cx| {
                            if let Some(action) = &callback.set_provider_kind {
                                action(kind, window, cx);
                            }
                        }),
                );
            }
            menu
        });

    let show_editor = onboarding || provider_editor_open;
    let services = || {
        crate::views::settings_studio::render_providers_studio_header_and_cards(
            locale,
            settings,
            editing_profile_id,
            show_editor,
            onboarding,
            show_presets,
            inputs.provider_default_picker_open,
            actions,
            tokens,
        )
    };

    let change = actions.clone();
    let service_name = edited
        .as_ref()
        .map(|profile| profile.name.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| model_copy(locale, "Custom endpoint", "自定义端点", "自訂端點"))
        .to_owned();
    let field_label = |label: &'static str| {
        div()
            .text_size(tokens.ui_text(TEXT_SMALL_PX))
            .text_color(tokens.text_secondary)
            .child(label)
    };
    let connection = || {
        actions
            .focus
            .mark(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(9.))
                    .w_full()
                    .p(px(11.))
                    .rounded(px(12.))
                    .bg(tokens.tile)
                    .border_1()
                    .border_color(tokens.border_subtle),
                &[
                    TextKey::DisplayName,
                    TextKey::ApiBaseUrlLabel,
                    TextKey::ApiKeyLabel,
                    TextKey::TestConnection,
                ],
                tokens,
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(field_label(model_copy(locale, "Service", "服务", "服務")))
                    .child(
                        Button::new("provider-change-service")
                            .ghost()
                            .small()
                            .rounded(px(8.))
                            .bg(tokens.tile_hover)
                            .h(px(tokens.form_control_height()))
                            .w_full()
                            .tab_stop(true)
                            .accessibility_label(SharedString::from(format!(
                                "{} {service_name}",
                                model_copy(locale, "Change service", "更改服务", "變更服務")
                            )))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .w_full()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .min_w(px(0.))
                                            .child(Icons::layers(14., tokens.text_secondary))
                                            .child(
                                                div()
                                                    .min_w(px(0.))
                                                    .text_ellipsis()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child(service_name),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.))
                                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                            .text_color(tokens.text_secondary)
                                            .child(model_copy(locale, "Change", "更换", "更換"))
                                            .child(Icons::chevron_down(12., tokens.text_secondary)),
                                    ),
                            )
                            .on_click(move |_, window, cx| {
                                call(&change.change_provider_service, window, cx)
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .when(compact_setup, |el| el.flex_col())
                    .w_full()
                    .child(provider_connection_field(
                        t(locale, TextKey::DisplayName),
                        &inputs.name,
                        Some(0.40),
                        compact_setup,
                        tokens,
                    ))
                    .child(provider_connection_field(
                        t(locale, TextKey::ApiBaseUrlLabel),
                        &inputs.api_base,
                        None,
                        compact_setup,
                        tokens,
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .when(compact_setup, |el| el.flex_col())
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .when(compact_setup, |el| el.w_full())
                            .when(!compact_setup, |el| el.flex_1())
                            .min_w(px(0.))
                            .gap(px(4.))
                            .child(field_label(t(locale, TextKey::ApiKeyLabel)))
                            .child(
                                field_chrome(Input::new(&inputs.api_key).mask_toggle(), tokens)
                                    .w_full(),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .when(compact_setup, |el| el.w_full())
                            .when(!compact_setup, |el| el.flex_1())
                            .min_w(px(0.))
                            .gap(px(4.))
                            .child(field_label(model_copy(
                                locale,
                                "API format",
                                "接口格式",
                                "介面格式",
                            )))
                            .child(kind_chips),
                    ),
            )
    };
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .w_full()
        .when(show_editor && !compact_setup, |el| {
            el.flex_1().min_h(px(0.))
        })
        .children((!show_editor).then(services))
        .children(show_editor.then(connection))
        .children((onboarding && show_editor).then(|| {
            actions.focus.mark(
                div()
                    .flex_none()
                    .w_full()
                    .rounded(px(12.))
                    .bg(tokens.surface_deep)
                    .p(px(9.))
                    .child(render_provider_manual_model(
                        locale, inputs, actions, tokens,
                    )),
                &[TextKey::ModelLabel],
                tokens,
            )
        }))
        .children(show_editor.then(|| {
            let panes = render_provider_model_panes(
                compact_setup,
                !onboarding,
                viewport_height,
                locale,
                fetching_models,
                fetched_models_error,
                current_kind,
                inputs,
                actions,
                tokens,
            );
            if onboarding {
                panes.into_any_element()
            } else {
                actions
                    .focus
                    .mark(panes, &[TextKey::ModelLabel], tokens)
                    .into_any_element()
            }
        }))
}

pub(crate) fn model_copy(
    locale: Locale,
    en: &'static str,
    zh: &'static str,
    tw: &'static str,
) -> &'static str {
    match locale {
        Locale::ZhCn => zh,
        Locale::ZhTw => tw,
        _ => en,
    }
}

fn render_provider_service_chooser(
    locale: Locale,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let query = inputs.provider_preset_query.trim().to_lowercase();
    let mut presets = AppSettings::preset_templates();
    // Public service IDs and endpoint URLs aligned with the PI Desktop 7f2d236
    // catalog. Only formats supported by Quench are offered here.
    let endpoints = [
        (
            "anthropic",
            "Anthropic",
            "https://api.anthropic.com",
            ProviderKind::Anthropic,
        ),
        (
            "openrouter",
            "OpenRouter",
            "https://openrouter.ai/api/v1",
            ProviderKind::OpenAi,
        ),
        (
            "groq",
            "Groq",
            "https://api.groq.com/openai/v1",
            ProviderKind::OpenAi,
        ),
        ("xai", "xAI", "https://api.x.ai/v1", ProviderKind::OpenAi),
        (
            "mistral",
            "Mistral",
            "https://api.mistral.ai/v1",
            ProviderKind::OpenAi,
        ),
        (
            "togetherai",
            "Together AI",
            "https://api.together.xyz/v1",
            ProviderKind::OpenAi,
        ),
        (
            "fireworks-ai",
            "Fireworks",
            "https://api.fireworks.ai/inference/v1",
            ProviderKind::OpenAi,
        ),
        (
            "zai",
            "Z.AI",
            "https://api.z.ai/api/paas/v4",
            ProviderKind::OpenAi,
        ),
        (
            "zai-coding-plan",
            "Z.AI Coding Plan",
            "https://api.z.ai/api/coding/paas/v4",
            ProviderKind::OpenAi,
        ),
        (
            "openai-responses",
            "OpenAI Responses",
            "https://api.openai.com/v1",
            ProviderKind::OpenAiResponses,
        ),
        (
            "gemini",
            "Google Gemini API",
            quench_core::llm::gemini::GEMINI_API_BASE,
            ProviderKind::GoogleGemini,
        ),
        (
            "deepseek",
            "DeepSeek",
            "https://api.deepseek.com",
            ProviderKind::OpenAi,
        ),
        (
            "alibaba-cn",
            "Alibaba (China)",
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            ProviderKind::OpenAi,
        ),
        (
            "moonshotai-cn",
            "Moonshot AI (China)",
            "https://api.moonshot.cn/v1",
            ProviderKind::OpenAi,
        ),
        (
            "zhipuai",
            "Zhipu AI",
            "https://open.bigmodel.cn/api/paas/v4",
            ProviderKind::OpenAi,
        ),
        (
            "zhipuai-coding-plan",
            "Zhipu AI Coding Plan",
            "https://open.bigmodel.cn/api/coding/paas/v4",
            ProviderKind::OpenAi,
        ),
        (
            "siliconflow-cn",
            "SiliconFlow (China)",
            "https://api.siliconflow.cn/v1",
            ProviderKind::OpenAi,
        ),
        (
            "volcengine",
            "Volcengine Ark",
            "https://ark.cn-beijing.volces.com/api/v3",
            ProviderKind::OpenAi,
        ),
        (
            "minimax-cn",
            "MiniMax",
            "https://api.minimaxi.com/anthropic/v1",
            ProviderKind::Anthropic,
        ),
        (
            "minimax-cn-openai",
            "MiniMax (OpenAI)",
            "https://api.minimaxi.com/v1",
            ProviderKind::OpenAi,
        ),
        (
            "xiaomi",
            "Xiaomi",
            "https://api.xiaomimimo.com/v1",
            ProviderKind::OpenAi,
        ),
        (
            "kimi-for-coding",
            "Kimi For Coding",
            "https://api.kimi.com/coding/v1",
            ProviderKind::Anthropic,
        ),
        (
            "ant-ling",
            "Ant Ling",
            "https://api.ant-ling.com/v1",
            ProviderKind::OpenAi,
        ),
        (
            "baseten",
            "Baseten",
            "https://inference.baseten.co/v1",
            ProviderKind::OpenAi,
        ),
        (
            "cerebras",
            "Cerebras",
            "https://api.cerebras.ai/v1",
            ProviderKind::OpenAi,
        ),
        (
            "huggingface",
            "Hugging Face",
            "https://router.huggingface.co/v1",
            ProviderKind::OpenAi,
        ),
        (
            "minimax",
            "MiniMax (International)",
            "https://api.minimax.io/anthropic/v1",
            ProviderKind::Anthropic,
        ),
        (
            "moonshotai",
            "Moonshot AI (International)",
            "https://api.moonshot.ai/v1",
            ProviderKind::OpenAi,
        ),
        (
            "nvidia",
            "NVIDIA",
            "https://integrate.api.nvidia.com/v1",
            ProviderKind::OpenAi,
        ),
        (
            "opencode",
            "OpenCode Zen",
            "https://opencode.ai/zen/v1",
            ProviderKind::OpenAi,
        ),
        (
            "vercel",
            "Vercel AI Gateway",
            "https://ai-gateway.vercel.sh/v1",
            ProviderKind::OpenAi,
        ),
        (
            "alibaba-token-plan",
            "Qwen Token Plan",
            "https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1",
            ProviderKind::OpenAi,
        ),
        (
            "alibaba-token-plan-cn",
            "Qwen Token Plan (China)",
            "https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1",
            ProviderKind::OpenAi,
        ),
        (
            "xiaomi-token-plan-cn",
            "Xiaomi Token Plan (China)",
            "https://token-plan-cn.xiaomimimo.com/v1",
            ProviderKind::OpenAi,
        ),
        (
            "xiaomi-token-plan-ams",
            "Xiaomi Token Plan (Europe)",
            "https://token-plan-ams.xiaomimimo.com/v1",
            ProviderKind::OpenAi,
        ),
        (
            "xiaomi-token-plan-sgp",
            "Xiaomi Token Plan (Singapore)",
            "https://token-plan-sgp.xiaomimimo.com/v1",
            ProviderKind::OpenAi,
        ),
    ];
    if let Some(baseline) = presets.first().cloned() {
        for (id, name, base, kind) in endpoints {
            if presets.iter().any(|p| {
                p.id == id
                    || (p.api_base.trim_end_matches('/') == base.trim_end_matches('/')
                        && p.kind == kind)
            }) {
                continue;
            }
            let mut preset = baseline.clone();
            preset.id = id.to_owned();
            preset.name = name.to_owned();
            preset.api_base = base.to_owned();
            preset.kind = kind;
            preset.api_key.clear();
            preset.model.clear();
            preset.available_models.clear();
            presets.push(preset);
        }
    }
    if let Some(mut profile) = presets.first().cloned() {
        profile.id = "custom".into();
        profile.name.clear();
        profile.api_base.clear();
        profile.api_key.clear();
        profile.model.clear();
        profile.available_models.clear();
        presets.insert(0, profile);
    }
    let mut cards = div().flex().flex_wrap().gap(px(8.)).w_full();
    let mut matched = false;
    for preset in presets {
        let name = if preset.id == "custom" {
            model_copy(locale, "Custom endpoint", "自定义端点", "自訂端點").to_owned()
        } else {
            preset.name.clone()
        };
        if !format!("{} {} {}", name, preset.id, preset.api_base)
            .to_lowercase()
            .contains(&query)
        {
            continue;
        }
        matched = true;
        let host = preset.api_base.clone();
        let add = actions.clone();
        cards = cards.child(
            Button::new(SharedString::from(format!("pi-service-{}", preset.id)))
                .outline()
                .tab_stop(true)
                .h(px(56.))
                .min_w(px(200.))
                .flex_1()
                .when(tokens.is_steel(), |b| {
                    b.rounded(px(12.))
                        .bg(tokens.surface_deep)
                        .border_color(tokens.border)
                })
                .accessibility_label(SharedString::from(name.clone()))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .w_full()
                        .min_w(px(0.))
                        .child(Icons::layers(18., tokens.text_secondary))
                        .child(
                            div()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .items_start()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_color(tokens.text_primary)
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .overflow_hidden()
                                        .text_color(tokens.text_muted)
                                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                        .child(if host.is_empty() {
                                            model_copy(
                                                locale,
                                                "Choose the API protocol for your endpoint",
                                                "为端点选择 API 协议",
                                                "為端點選擇 API 協定",
                                            )
                                            .to_owned()
                                        } else {
                                            host
                                        }),
                                ),
                        ),
                )
                .on_click(move |_, window, cx| {
                    if let Some(action) = &add.add_template {
                        action(preset.clone(), window, cx);
                    }
                }),
        );
    }
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .w_full()
        .child(
            div()
                .flex()
                .w_full()
                .child(catalog_search(&inputs.provider_preset_search, tokens)),
        )
        .child(
            div()
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .text_color(tokens.text_secondary)
                .child(model_copy(
                    locale,
                    "Available services",
                    "可用服务",
                    "可用服務",
                )),
        )
        .child(cards)
        .children((!matched).then(|| {
            div().text_color(tokens.text_muted).child(model_copy(
                locale,
                "No matching services",
                "没有匹配的服务",
                "沒有符合的服務",
            ))
        }))
}

fn show_model_facts_source(
    locale: Locale,
    detail: Option<SharedString>,
    catalog_used: bool,
) -> Option<SharedString> {
    if catalog_used {
        return detail.map(|detail| {
            format!(
                "{detail} · {}",
                model_copy(locale, "Built-in catalog", "内置目录", "內建目錄")
            )
            .into()
        });
    }
    detail
}

fn provider_model_detail(
    locale: Locale,
    metadata: Option<&quench_core::ProviderModelMetadata>,
) -> Option<SharedString> {
    let data = metadata?;
    let mut facts = Vec::new();
    if let Some(context) = data.context_window_tokens {
        facts.push(format!(
            "{} {context}",
            model_copy(locale, "Context", "上下文", "上下文")
        ));
    }
    if let Some(output) = data.max_output_tokens {
        facts.push(format!(
            "{} {output}",
            model_copy(locale, "Max output", "最大输出", "最大輸出")
        ));
    }
    let reasoning = if data.supports_reasoning == Some(false) {
        Some(
            model_copy(
                locale,
                "Reasoning not supported",
                "不支持思考",
                "不支援思考",
            )
            .to_owned(),
        )
    } else {
        let tiers: Vec<_> = data
            .reasoning_levels
            .iter()
            .flatten()
            .filter(|level| **level != ThinkingLevel::Off)
            .map(|level| t(locale, crate::i18n::thinking_level_key(*level)))
            .collect();
        if !tiers.is_empty() {
            Some(format!(
                "{} {}",
                model_copy(locale, "Reasoning", "思考", "思考"),
                tiers.join(" / ")
            ))
        } else if data.supports_reasoning == Some(true) {
            Some(model_copy(locale, "Reasoning supported", "支持思考", "支援思考").to_owned())
        } else {
            None
        }
    };
    facts.extend(reasoning);
    (!facts.is_empty()).then(|| facts.join("  ·  ").into())
}

fn model_row_name(
    model: String,
    detail: Option<SharedString>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .items_start()
        .flex_1()
        .min_w(px(0.))
        .gap(px(2.))
        .child(
            div()
                .max_w_full()
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .text_color(tokens.text_primary)
                .font_weight(FontWeight::MEDIUM)
                .text_ellipsis()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(model),
        )
        .children(detail.map(|detail| {
            div()
                .max_w_full()
                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                .text_color(tokens.text_secondary)
                .text_ellipsis()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(detail)
        }))
}

fn model_status_pill(
    label: &'static str,
    highlighted: bool,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    div()
        .flex_none()
        .rounded(px(5.))
        .px(px(7.))
        .py(px(2.))
        .bg(if highlighted {
            if tokens.is_steel() {
                tokens.accent
            } else {
                tokens.accent.opacity(0.14)
            }
        } else {
            tokens.hover
        })
        .text_color(if highlighted {
            if tokens.is_steel() {
                tokens.accent_fg
            } else {
                tokens.accent
            }
        } else {
            tokens.text_secondary
        })
        .when(highlighted && tokens.is_steel(), |el| {
            el.font_weight(FontWeight::BOLD)
        })
        .text_size(tokens.ui_text(TEXT_MICRO_PX))
        .whitespace_nowrap()
        .child(label)
}

fn provider_connection_field(
    label: &'static str,
    input: &Entity<InputState>,
    ratio: Option<f32>,
    compact: bool,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .min_w(px(0.))
        .when(compact, |el| el.w_full())
        .when(!compact && ratio.is_some(), |el| {
            el.w(gpui_kit::relative(ratio.unwrap_or(0.4)))
        })
        .when(!compact && ratio.is_none(), |el| el.flex_1())
        .child(
            div()
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .text_color(tokens.text_secondary)
                .child(label),
        )
        .child(field_chrome(Input::new(input), tokens).w_full())
}

fn provider_pane_search(input: &Entity<InputState>, tokens: &ThemeTokens) -> impl IntoElement {
    search_field("provider-pane-search-shell", input, tokens)
        .flex_none()
        .w(px(216. * tokens.ui_font_scale.max(1.)))
        .max_w_full()
}

fn model_limit_text(tokens: Option<u32>) -> String {
    match tokens {
        None => "—".into(),
        Some(n) if n >= 1_000_000 => format!("{:.2}M", n as f64 / 1_000_000.),
        Some(n) if n >= 1000 && n % 1000 == 0 => format!("{}k", n / 1000),
        Some(n) if n >= 1000 => format!("{:.1}k", n as f64 / 1000.),
        Some(n) => n.to_string(),
    }
}

fn model_thinking_label(locale: Locale, level: ThinkingLevel) -> &'static str {
    t(locale, crate::i18n::thinking_level_key(level))
}

fn model_advanced_label(label: &'static str, tokens: &ThemeTokens) -> impl IntoElement {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(tokens.ui_text(TEXT_MICRO_PX))
        .text_color(tokens.text_primary)
        .child(label)
}

fn model_parameter_panel(tokens: &ThemeTokens) -> gpui_kit::Div {
    div()
        .min_w(px(0.))
        .rounded(px(10.))
        .border_1()
        .border_color(tokens.border_subtle)
        .bg(tokens.tile)
}

fn model_parameter_badge(
    label: &'static str,
    highlight: bool,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    value_badge(label, highlight, tokens)
}

fn model_parameter_number(value: u32) -> String {
    let digits = value.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.bytes().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(char::from(digit));
    }
    grouped
}

#[allow(clippy::too_many_arguments)]
fn model_advanced_token_field(
    id: &'static str,
    caption: &'static str,
    model: &str,
    change: fn(Option<u32>) -> ModelAdvancedChange,
    actions: &Rc<SettingsActions>,
    field: &Entity<InputState>,
    presets: &[(&'static str, u32)],
    manual: Option<u32>,
    automatic: Option<u32>,
    locale: Locale,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let effective = manual.or(automatic);
    let label = if manual.is_some() {
        model_copy(locale, "Manual", "手动", "手動")
    } else if automatic.is_some() {
        model_copy(locale, "Auto", "自动", "自動")
    } else {
        model_copy(locale, "Unknown", "未公布", "未公布")
    };
    let mut chips = div().flex().flex_wrap().gap(px(5.)).min_w(px(0.));
    for (index, &(label, value)) in presets.iter().enumerate() {
        let field = field.clone();
        let model = model.to_owned();
        let actions = actions.clone();
        let selected = effective == Some(value);
        chips = chips.child(
            Button::new((id, index))
                .ghost()
                .xsmall()
                .tab_stop(true)
                .debug_selector(move || format!("{}-choice-{}", id, index))
                .selected(selected)
                .h(px(32. * tokens.ui_font_scale.max(1.)))
                .min_w(px(38.))
                .px(px(8.))
                .rounded(px(7.))
                .relative()
                .overflow_hidden()
                .bg(if selected {
                    if tokens.is_steel() {
                        tokens.active
                    } else {
                        tokens.accent_tint
                    }
                } else {
                    tokens.inset_control_surface()
                })
                .when(selected && tokens.is_steel(), |b| {
                    b.child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(px(2.))
                            .bg(tokens.accent),
                    )
                })
                .label(label)
                .accessibility_label(SharedString::from(format!("{caption} · {label}")))
                .on_click(move |_, window, cx| {
                    field.update(cx, |input, cx| {
                        input.set_value(value.to_string(), window, cx)
                    });
                    if let Some(action) = &actions.change_model_advanced {
                        action(model.clone(), change(Some(value)), window, cx);
                    }
                }),
        );
    }
    let restore_name = model_copy(locale, "Restore automatic", "恢复自动", "恢復自動");
    let restore_target = field.clone();
    let restore_model = model.to_owned();
    let restore_actions = actions.clone();
    let input = field_chrome(Input::new(field).small(), tokens)
        .when_some(automatic.filter(|_| manual.is_none()), |input, value| {
            input.suffix(
                div()
                    .flex_none()
                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tokens.text_primary)
                    .child(model_parameter_number(value)),
            )
        })
        .when(manual.is_some(), |input| {
            input.suffix(
                Button::new((id, 100_usize))
                    .ghost()
                    .xsmall()
                    .tab_stop(true)
                    .h(px(32. * tokens.ui_font_scale.max(1.)))
                    .icon(Icons::rotate_cw(12., tokens.text_secondary))
                    .tooltip(restore_name)
                    .accessibility_label(SharedString::from(format!("{restore_name} · {caption}")))
                    .on_click(move |_, window, cx| {
                        restore_target.update(cx, |input, cx| input.set_value("", window, cx));
                        if let Some(action) = &restore_actions.change_model_advanced {
                            action(restore_model.clone(), change(None), window, cx);
                        }
                    }),
            )
        });
    model_parameter_panel(tokens)
        .flex()
        .when(
            tokens.column_width < 650. * tokens.ui_font_scale.max(1.),
            |panel| panel.flex_none().w_full(),
        )
        .when(
            tokens.column_width >= 650. * tokens.ui_font_scale.max(1.),
            |panel| panel.flex_1(),
        )
        .flex_col()
        .gap(px(9.))
        .p(px(12.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .min_w(px(0.))
                .gap(px(4.))
                .child(model_advanced_label(caption, tokens))
                .child(model_parameter_badge(
                    label,
                    manual.is_none() && automatic.is_some(),
                    tokens,
                )),
        )
        .child(input)
        .child(chips)
}

#[allow(clippy::too_many_arguments)]
fn model_advanced_select<T: Copy + Eq + 'static>(
    id: (&'static str, usize),
    model: &str,
    caption: &'static str,
    value: T,
    choices: Vec<(T, &'static str)>,
    change: fn(T) -> ModelAdvancedChange,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let label = choices
        .iter()
        .find(|(option, _)| *option == value)
        .map(|(_, label)| *label)
        .unwrap_or("—");
    let model = model.to_owned();
    let actions = actions.clone();
    div()
        .min_w(px(0.))
        .flex_1()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(model_advanced_label(caption, tokens))
        .child(
            field_chrome(Button::new(id).ghost().small(), tokens)
                .w_full()
                .tab_stop(true)
                .label(label)
                .accessibility_label(SharedString::from(format!("{caption}: {label}")))
                .icon(Icons::chevron_down(11., tokens.text_muted))
                .dropdown_menu_with_anchor(gpui_kit::Anchor::TopLeft, move |mut menu, _, _| {
                    for &(option, label) in &choices {
                        let model = model.clone();
                        let actions = actions.clone();
                        menu =
                            menu.item(PopupMenuItem::new(label).checked(option == value).on_click(
                                move |_, window, cx| {
                                    if let Some(action) = &actions.change_model_advanced {
                                        action(model.clone(), change(option), window, cx);
                                    }
                                },
                            ));
                    }
                    menu
                }),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_model_advanced(
    model: &str,
    index: usize,
    fields: &ProviderModelFields,
    manual: Option<&quench_core::ProviderModelOverride>,
    published: Option<&quench_core::ProviderModelMetadata>,
    live: Option<&quench_core::ProviderModelMetadata>,
    catalog_used: bool,
    initial_thinking: Option<ThinkingLevel>,
    locale: Locale,
    protocol: Option<ProviderKind>,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let caption = model_copy(locale, "Thinking levels", "思考等级", "思考等級");
    let enabled = provider_model_draft_thinking(manual, published)
        .into_iter()
        .filter(|level| service_permits_thinking_level(live, *level))
        .collect::<Vec<_>>();
    let mut thinking = div()
        .flex()
        .flex_wrap()
        .gap(px(5.))
        .p(px(3.))
        .rounded(px(8.))
        .bg(tokens.surface_deep);
    for (level_index, level) in ThinkingLevel::ALL.into_iter().enumerate() {
        let model = model.to_owned();
        let actions = actions.clone();
        let label = model_thinking_label(locale, level);
        let rejected_by_service = !service_permits_thinking_level(live, level);
        let selected = enabled.contains(&level) && !rejected_by_service;
        let tip = if rejected_by_service {
            model_copy(
                locale,
                "This service does not report this level.",
                "该服务未公布支持此档。",
                "此服務未公布支援此檔。",
            )
        } else {
            level.as_str()
        };
        thinking = thinking.child(
            Button::new(("model-thinking-chip", level_index))
                .ghost()
                .xsmall()
                .tab_stop(true)
                .selected(selected)
                .toggled(selected)
                .disabled(rejected_by_service)
                .tooltip(tip)
                .flex_1()
                .h(px(32. * tokens.ui_font_scale.max(1.)))
                .px(px(7.))
                .rounded(px(6.))
                .label(label)
                .accessibility_label(SharedString::from(format!("{caption} · {label}")))
                .on_click(move |_, window, cx| {
                    if let Some(action) = &actions.change_model_advanced {
                        action(
                            model.clone(),
                            ModelAdvancedChange::ToggleThinking(level),
                            window,
                            cx,
                        );
                    }
                }),
        );
    }
    let auto = model_copy(locale, "Auto", "自动", "自動");
    let tri_state = || {
        vec![
            (None, auto),
            (Some(true), model_copy(locale, "Enabled", "启用", "啟用")),
            (Some(false), model_copy(locale, "Disabled", "禁用", "停用")),
        ]
    };
    let mut options = div().flex().gap(px(8.)).min_w(px(0.));
    if !enabled.is_empty() {
        let mut choices = vec![(None, auto)];
        choices.extend(
            ThinkingLevel::ALL
                .into_iter()
                .filter(|level| *level == ThinkingLevel::Off || enabled.contains(level))
                .map(|level| (Some(level), model_thinking_label(locale, level))),
        );
        options = options.child(model_advanced_select(
            ("model-default-thinking", index),
            model,
            model_copy(
                locale,
                "Default thinking level",
                "默认思考级别",
                "預設思考級別",
            ),
            manual
                .and_then(|m| m.default_thinking_level)
                .or(initial_thinking),
            choices,
            ModelAdvancedChange::DefaultThinking,
            actions,
            tokens,
        ));
    }
    let standard = model_copy(locale, "Standard", "标准", "標準");
    let protocol_caption = model_copy(locale, "Thinking protocol", "思考协议", "思考協議");
    options = options.child(
        div()
            .min_w(px(0.))
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(model_advanced_label(protocol_caption, tokens))
            .child(
                Button::new(("model-thinking-protocol", index))
                    .outline()
                    .small()
                    .h(px(tokens.form_control_height()))
                    .w_full()
                    .label(standard)
                    .disabled(true)
                    .tooltip(model_copy(
                        locale,
                        "The current Quench protocol only supports Standard thinking here.",
                        "当前 Quench 接口仅支持标准思考协议。",
                        "目前 Quench 介面僅支援標準思考協議。",
                    )),
            ),
    );
    if protocol != Some(ProviderKind::Anthropic) {
        options = options.child(model_advanced_select(
            ("model-wire-effort", index),
            model,
            model_copy(
                locale,
                "Reasoning effort parameter",
                "思考强度参数",
                "思考強度參數",
            ),
            manual.and_then(|m| m.supports_reasoning_effort),
            vec![
                (None, auto),
                (Some(true), model_copy(locale, "Send", "发送", "傳送")),
                (Some(false), model_copy(locale, "Omit", "省略", "省略")),
            ],
            ModelAdvancedChange::ReasoningEffort,
            actions,
            tokens,
        ));
    }
    let section = || {
        model_parameter_panel(tokens)
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(9.))
    };
    div()
        .id(("model-advanced-inline", index))
        .relative()
        .flex()
        .flex_col()
        .flex_none()
        .px(px(9.))
        .pt(px(8.))
        .pb(px(10.))
        .gap(px(8.))
        .min_w(px(0.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(Icons::settings_2(13., tokens.text_secondary))
                        .child(model_advanced_label(
                            model_copy(locale, "Model parameters", "模型参数", "模型參數"),
                            tokens,
                        )),
                )
                .children(catalog_used.then(|| {
                    model_parameter_badge(
                        model_copy(locale, "Built-in catalog", "内置目录", "內建目錄"),
                        true,
                        tokens,
                    )
                })),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .pt(px(1.))
                .child(div().w(px(45.)).flex_none().child(model_advanced_label(
                    model_copy(locale, "Alias", "别名", "別名"),
                    tokens,
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(field_chrome(Input::new(&fields.alias).small(), tokens)),
                ),
        )
        .child(
            div()
                .flex()
                .when(
                    tokens.column_width < 650. * tokens.ui_font_scale.max(1.),
                    |el| el.flex_col(),
                )
                .gap(px(12.))
                .child(model_advanced_token_field(
                    "model-context-preset",
                    model_copy(locale, "Context window", "上下文窗口", "上下文視窗"),
                    model,
                    ModelAdvancedChange::ContextWindow,
                    actions,
                    &fields.context,
                    &[
                        ("200k", 200_000),
                        ("400k", 400_000),
                        ("1M", 1_000_000),
                        ("1Mi", 1_048_576),
                        ("1.05M", 1_050_000),
                    ],
                    manual.and_then(|m| m.context_window_tokens),
                    published.and_then(|m| m.context_window_tokens),
                    locale,
                    tokens,
                ))
                .child(model_advanced_token_field(
                    "model-output-preset",
                    model_copy(locale, "Max output", "最大输出", "最大輸出"),
                    model,
                    ModelAdvancedChange::MaxOutput,
                    actions,
                    &fields.output,
                    &[
                        ("8Ki", 8192),
                        ("64k", 64_000),
                        ("64Ki", 65536),
                        ("128k", 128_000),
                        ("384Ki", 393216),
                    ],
                    manual.and_then(|m| m.max_output_tokens),
                    published.and_then(|m| m.max_output_tokens),
                    locale,
                    tokens,
                )),
        )
        .child(
            section()
                .child(model_advanced_label(model_copy(locale, "Adaptive output base (optional)", "自适应输出起始上限（可选）", "自適應輸出起始上限（選填）"), tokens))
                .child(div().debug_selector(|| "model-adaptive-output-base".to_owned()).child(field_chrome(Input::new(&fields.adaptive_base).small(), tokens)))
                .child(div().text_size(tokens.ui_text(TEXT_UI_PX)).text_color(tokens.text_secondary).child(model_copy(locale,
                    "Off when blank. Set a positive whole number below the manual Max output (at most 16384) and keep Max output below the model context window. Only this model may increase its per-request cap, up to that hard maximum, when recovering truncated responses.",
                    "留空即关闭。填写小于手动「最大输出」的正整数；最大输出不超过 16384 且小于模型上下文窗口。仅此模型在截断恢复时按需提高单次输出上限，不超过已设置的硬上限。",
                    "留白即關閉。填入小於手動「最大輸出」的正整數；最大輸出不超過 16384 且小於模型上下文視窗。僅此模型在截斷恢復時按需提高單次輸出上限，不超過設定的硬上限。"))),
        )
        .child(
            section()
                .child(model_advanced_label(caption, tokens))
                .child(thinking)
                .child(options),
        )
        .child(
            section()
                .child(model_advanced_label(
                    model_copy(locale, "Model capabilities", "模型能力", "模型能力"),
                    tokens,
                ))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(model_advanced_select(
                            ("model-vision", index),
                            model,
                            model_copy(locale, "Image input", "图片输入", "圖片輸入"),
                            manual.and_then(|m| m.supports_vision),
                            tri_state(),
                            ModelAdvancedChange::Vision,
                            actions,
                            tokens,
                        ))
                        .child(div().flex_1()),
                ),
        )
        .with_animation(
            ElementId::Name(format!("model-adv-in-{index}").into()),
            crate::motion::pop_in(),
            |el, p| {
                el.top(px(crate::motion::slide_down(p, 5.0)))
                    .opacity(crate::motion::disclosure_opacity(p))
            },
        )
}

fn model_pane_scrollbar(
    id: &'static str,
    handle: &gpui_kit::ScrollHandle,
    tokens: &ThemeTokens,
) -> gpui_kit::base::Scrollbar {
    // An always-present thumb must be visible in both palettes without hover.
    // Use the palette's existing text contrast instead of the generic faint rail.
    gpui_kit::base::Scrollbar::vertical(handle)
        .id(id)
        .mode(gpui_kit::base::ScrollbarMode::Always)
        .styles(|styles| {
            styles
                .thumb(|thumb| thumb.bg(tokens.text_secondary.opacity(0.72)))
                .thumb_hover(|thumb| thumb.bg(tokens.text_primary.opacity(0.80)))
                .thumb_active(|thumb| thumb.bg(tokens.accent))
        })
}

#[allow(clippy::too_many_arguments)]
fn render_provider_model_panes(
    compact: bool,
    show_manual: bool,
    viewport_height: f32,
    locale: Locale,
    fetching: bool,
    error: Option<&str>,
    kind: ProviderKind,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> gpui_kit::Div {
    let configured = &inputs.provider_model_draft;
    let discovered = &inputs.provider_discovered_models;
    let query = inputs.provider_model_filter.trim().to_lowercase();
    let unknown = model_copy(
        locale,
        "Capabilities not published",
        "能力信息未公布",
        "能力資訊未公布",
    );
    let enrolled_label = model_copy(locale, "Added", "已添加", "已新增");
    let active_label = model_copy(locale, "Default", "默认", "預設");
    let missing_endpoint = inputs.provider_catalog_base.is_empty();
    let fetch_actions = actions.clone();
    let bulk_actions = actions.clone();
    let pane_height = if compact {
        302.
    } else {
        (viewport_height - 412.).clamp(220., 415.)
    };
    let mut list = div()
        .id("settings-fetched-models")
        .track_scroll(&inputs.provider_catalog_scroll)
        .flex()
        .flex_col()
        .min_w(px(0.))
        .when(compact, |el| el.h(px(pane_height - 60.)))
        .when(!compact, |el| el.absolute().inset_0())
        .rounded(px(7.))
        .bg(tokens.surface_deep)
        .overflow_y_scroll()
        .p(px(4.))
        .pr(px(10.))
        .gap(px(3.));
    let mut matched = 0;
    let mut has_detail = false;
    let mut missing_detail = false;
    for (index, model) in discovered.iter().enumerate() {
        if !query.is_empty() && !model.to_lowercase().contains(&query) {
            continue;
        }
        matched += 1;
        if matched > 200 {
            continue;
        }
        let enrolled = configured.contains(model);
        let selected = enrolled;
        let (automatic, catalog_used) = inputs.automatic_model_facts(model, false);
        let detail = show_model_facts_source(
            locale,
            provider_model_detail(locale, automatic.as_ref()),
            catalog_used,
        );
        has_detail |= detail.is_some();
        missing_detail |= detail.is_none();
        let a11y = SharedString::from(format!(
            "{model}. {}{}",
            detail.as_deref().unwrap_or(unknown),
            if enrolled {
                format!(" · {enrolled_label}")
            } else {
                String::new()
            }
        ));
        let toggle = actions.clone();
        let id = model.clone();
        let checkbox = div()
            .size(px(17.))
            .flex_none()
            .rounded(px(4.))
            .border_1()
            .border_color(if selected {
                tokens.accent
            } else {
                tokens.border
            })
            .bg(if selected {
                tokens.accent.opacity(0.18)
            } else {
                tokens.surface_deep
            })
            .flex()
            .items_center()
            .justify_center()
            .children((selected || enrolled).then(|| {
                Icons::check(
                    12.,
                    if selected {
                        tokens.accent
                    } else {
                        tokens.text_secondary
                    },
                )
            }));
        list = list.child(
            Button::new(("available-provider-model", index))
                .debug_selector(move || format!("available-model-choice-{index}"))
                .ghost()
                .tab_stop(true)
                .toggled(selected || enrolled)
                .disabled(fetching)
                .selected(selected)
                .w_full()
                .min_w(px(0.))
                .h(tokens.ui_text(if detail.is_some() { 45. } else { 35. }))
                .px(px(8.))
                .accessibility_label(a11y.clone())
                .tooltip(a11y)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .w_full()
                        .min_w(px(0.))
                        .gap(px(9.))
                        .child(checkbox)
                        .child(model_row_name(model.clone(), detail, tokens))
                        .children(
                            enrolled.then(|| model_status_pill(enrolled_label, false, tokens)),
                        ),
                )
                .on_click(move |_, window, cx| {
                    if let Some(action) = &toggle.toggle_discovered_model {
                        action(id.clone(), window, cx);
                    }
                }),
        );
    }
    if matched == 0 {
        let empty = if fetching {
            t(locale, TextKey::FetchingModels)
        } else if missing_endpoint {
            model_copy(
                locale,
                "Enter the API address to fetch models.",
                "填写接口地址后即可获取模型列表。",
                "填寫介面位址後即可取得模型清單。",
            )
        } else if discovered.is_empty() {
            model_copy(
                locale,
                "Models fetch automatically once API URL & key are filled (or local endpoint is set).",
                "填好接口地址与 API Key（本地服务无需 Key）后会自动拉取模型，也可手动刷新或按 ID 添加。",
                "填好介面位址與 API Key（本機服務無需 Key）後會自動拉取模型，也可手動重新整理或依 ID 新增。",
            )
        } else {
            model_copy(
                locale,
                "No models match this search.",
                "没有匹配的模型。",
                "沒有符合的模型。",
            )
        };
        list = list.child(
            div()
                .when(compact, |el| el.h(px(pane_height - 64.)))
                .when(!compact, |el| el.size_full())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .px(px(12.))
                .text_center()
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .text_color(tokens.text_secondary)
                .child(Icons::cpu(17., tokens.text_secondary))
                .child(empty),
        );
    }
    let mut chosen = div()
        .id("settings-configured-model-list")
        .track_scroll(&inputs.provider_configured_scroll)
        .flex()
        .flex_col()
        .gap(px(5.))
        .min_w(px(0.))
        .debug_selector(|| "configured-model-viewport".into())
        .when(compact, |el| el.h(px(pane_height - 112.)))
        .when(!compact, |el| el.absolute().inset_0())
        .rounded(px(8.))
        .bg(tokens.surface_deep)
        .p(px(4.))
        .pr(px(9.))
        .overflow_y_scroll();
    let default_model = &inputs.provider_editor_default_model;
    let chosen_query = inputs.provider_chosen_query.trim().to_lowercase();
    let mut chosen_matches = 0;
    for (index, model) in configured.iter().enumerate() {
        let manual = inputs.provider_model_overrides.get(model);
        let alias = manual.and_then(|config| config.alias.as_deref());
        if !chosen_query.is_empty()
            && !model.to_lowercase().contains(&chosen_query)
            && !alias.is_some_and(|name| name.to_lowercase().contains(&chosen_query))
        {
            continue;
        }
        chosen_matches += 1;
        let (automatic, catalog_used) = inputs.automatic_model_facts(model, true);
        let published = automatic.as_ref();
        let expanded = inputs.provider_expanded_model.as_deref() == Some(model);
        let detail = show_model_facts_source(
            locale,
            provider_model_detail(locale, published),
            catalog_used,
        );
        let limits: SharedString = format!(
            "{} · {}",
            model_limit_text(
                manual
                    .and_then(|m| m.context_window_tokens)
                    .or_else(|| published.and_then(|m| m.context_window_tokens))
            ),
            model_limit_text(
                manual
                    .and_then(|m| m.max_output_tokens)
                    .or_else(|| published.and_then(|m| m.max_output_tokens))
            ),
        )
        .into();
        let advanced = model_copy(locale, "Advanced", "高级", "進階");
        let advanced_actions = actions.clone();
        let toggle_model = model.clone();
        let active = model == default_model;
        let use_model = model.clone();
        let remove_model = model.clone();
        let use_actions = actions.clone();
        let remove_actions = actions.clone();
        let a11y = SharedString::from(format!(
            "{model}. {}{}",
            detail.as_deref().unwrap_or(unknown),
            if active {
                format!(" · {active_label}")
            } else {
                String::new()
            }
        ));
        chosen = chosen.child(
            div()
                .id(("configured-model-card", index))
                .flex_none()
                .min_w(px(0.))
                .rounded(px(9.))
                .border_1()
                .border_color(if expanded {
                    tokens.accent.opacity(0.27)
                } else {
                    tokens.border_subtle
                })
                .bg(tokens.surface)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .min_w(px(0.))
                        .gap(px(4.))
                        .pr(px(4.))
                        .when(expanded, |head| {
                            head.border_b_1()
                                .border_color(tokens.border_subtle)
                                .bg(tokens.accent.opacity(0.055))
                        })
                        .child(
                            Button::new(("configured-provider-model", index))
                                .ghost()
                                .tab_stop(true)
                                .min_w(px(0.))
                                .flex_1()
                                .h(px(if alias.is_some() { 42. } else { 34. }))
                                .px(px(7.))
                                .accessibility_label(a11y)
                                .tooltip(t(locale, TextKey::SetAsDefault))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .w_full()
                                        .min_w(px(0.))
                                        .child(
                                            div()
                                                .flex_none()
                                                .size(px(22.))
                                                .rounded(px(6.))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .bg(tokens.accent.opacity(0.10))
                                                .child(Icons::cpu(13., tokens.accent)),
                                        )
                                        .child(model_row_name(
                                            model.clone(),
                                            alias.map(SharedString::from),
                                            tokens,
                                        ))
                                        .children(active.then(|| {
                                            model_status_pill(active_label, true, tokens)
                                        })),
                                )
                                .on_click(move |_, window, cx| {
                                    if let Some(action) = &use_actions.choose_provider_default_model
                                    {
                                        action(use_model.clone(), window, cx);
                                    }
                                }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted)
                                .child(limits),
                        )
                        .child(
                            Button::new(("advanced-configured-provider-model", index))
                                .debug_selector(|| format!("model-advanced-{index}"))
                                .ghost()
                                .xsmall()
                                .tab_stop(true)
                                .toggled(expanded)
                                .selected(expanded)
                                .rounded(px(6.))
                                .px(px(7.))
                                .bg(if expanded {
                                    tokens.accent.opacity(0.13)
                                } else {
                                    tokens.hover
                                })
                                .label(advanced)
                                .icon(if expanded {
                                    Icons::chevron_up(10., tokens.accent)
                                } else {
                                    Icons::chevron_down(10., tokens.text_muted)
                                })
                                .accessibility_label(SharedString::from(format!(
                                    "{advanced} · {model}"
                                )))
                                .on_click(move |_, window, cx| {
                                    if let Some(action) = &advanced_actions.toggle_model_advanced {
                                        action(toggle_model.clone(), window, cx);
                                    }
                                }),
                        )
                        .child(
                            Button::new(("remove-configured-provider-model", index))
                                .ghost()
                                .xsmall()
                                .tab_stop(true)
                                .icon(Icons::close(13., tokens.text_muted))
                                .accessibility_label(SharedString::from(format!(
                                    "{} {model}",
                                    t(locale, TextKey::Delete)
                                )))
                                .tooltip(t(locale, TextKey::Delete))
                                .on_click(move |_, window, cx| {
                                    if let Some(action) = &remove_actions.pick_fetched_model {
                                        action(remove_model.clone(), window, cx);
                                    }
                                }),
                        ),
                )
                .children(
                    expanded
                        .then(|| inputs.provider_model_fields.get(model))
                        .flatten()
                        .map(|fields| {
                            render_model_advanced(
                                model,
                                index,
                                fields,
                                manual,
                                published,
                                inputs.provider_enrolled_metadata.get(model),
                                catalog_used,
                                inputs.new_model_default_thinking(model, published),
                                locale,
                                Some(kind),
                                actions,
                                tokens,
                            )
                        }),
                ),
        );
    }
    if chosen_matches == 0 {
        chosen = chosen.child(
            div()
                .when(compact, |el| el.h(px(pane_height - 111.)))
                .when(!compact, |el| el.size_full())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .px(px(8.))
                .text_center()
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .text_color(tokens.text_secondary)
                .child(Icons::layers(17., tokens.text_secondary))
                .child(model_copy(
                    locale,
                    "No models added yet.",
                    "未选择模型。",
                    "尚未選取模型。",
                )),
        );
    }
    let label_text = |label: SharedString| {
        div()
            .text_size(tokens.ui_text(TEXT_SMALL_PX))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(tokens.text_primary)
            .child(label)
    };
    let all_selected = matched > 0
        && discovered
            .iter()
            .filter(|id| query.is_empty() || id.to_lowercase().contains(&query))
            .all(|id| configured.contains(id));
    let catalog_help = if matched > 200 {
        Some(model_copy(
            locale,
            "Refine your search to see more models.",
            "缩小搜索范围查看更多模型。",
            "縮小搜尋範圍以查看更多模型。",
        ))
    } else if missing_detail && !has_detail {
        Some(unknown)
    } else {
        None
    };
    let pane = || {
        div()
            .flex()
            .flex_col()
            .when(compact, |pane| pane.flex_none().w_full())
            .when(!compact, |pane| {
                pane.flex_1().min_h(px(0.)).overflow_hidden()
            })
            .min_w(px(0.))
            .gap(px(10.))
            .p(px(12.))
            .border_1()
            .border_color(tokens.border_subtle)
            .bg(tokens.tile)
            .rounded(px(12.))
    };
    div()
        .flex()
        .when(compact, |el| el.flex_col())
        .when(!compact, |el| el.flex_1().min_h(px(0.)))
        .items_stretch()
        .w_full()
        .gap(px(12.))
        .min_w(px(0.))
        .child(
            pane()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_between()
                        .items_center()
                        .gap(px(5.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .children((matched > 0).then(|| {
                                    Button::new("settings-toggle-visible-models")
                                        .ghost()
                                        .xsmall()
                                        .tab_stop(true)
                                        .toggled(all_selected)
                                        .disabled(fetching)
                                        .w(px(32.))
                                        .h(px(32.))
                                        .accessibility_label(model_copy(
                                            locale,
                                            "Select or clear matching models",
                                            "全选或清除匹配的模型",
                                            "全選或清除符合的模型",
                                        ))
                                        .child(
                                            div()
                                                .w(px(13.))
                                                .h(px(13.))
                                                .rounded(px(3.))
                                                .border_1()
                                                .border_color(tokens.border)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .children(
                                                    all_selected
                                                        .then(|| Icons::check(10., tokens.accent)),
                                                ),
                                        )
                                        .on_click(move |_, window, cx| {
                                            call(
                                                &bulk_actions.select_visible_provider_models,
                                                window,
                                                cx,
                                            )
                                        })
                                }))
                                .child(label_text(
                                    model_copy(
                                        locale,
                                        "Service models",
                                        "该服务的模型",
                                        "該服務的模型",
                                    )
                                    .into(),
                                ))
                                .children((!discovered.is_empty()).then(|| {
                                    div()
                                        .rounded(px(5.))
                                        .px(px(6.))
                                        .py(px(1.))
                                        .bg(tokens.tile_deep)
                                        .text_color(tokens.text_secondary)
                                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                        .child(discovered.len().to_string())
                                })),
                        )
                        .child(
                            Button::new("settings-fetch-models")
                                .small()
                                .ghost()
                                .tab_stop(true)
                                .disabled(fetching || missing_endpoint)
                                .icon(Icons::refresh(13., tokens.text_secondary))
                                .label(if fetching {
                                    t(locale, TextKey::FetchingModels)
                                } else if !discovered.is_empty() {
                                    model_copy(locale, "Refresh", "刷新", "重新整理")
                                } else {
                                    t(locale, TextKey::FetchModels)
                                })
                                .on_click(move |_, window, cx| {
                                    call(&fetch_actions.fetch_models, window, cx)
                                }),
                        )
                        .child(provider_pane_search(&inputs.provider_model_search, tokens)),
                )
                .children(error.map(|message| {
                    div()
                        .relative()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.status_error)
                        .child(message.to_owned())
                        .with_animation(
                            "provider-fetch-err-in",
                            crate::motion::pop_in(),
                            |el, p| {
                                el.top(px(crate::motion::slide_up(p, 3.0)))
                                    .opacity(crate::motion::settle_opacity(p))
                            },
                        )
                }))
                .children(catalog_help.map(|help| {
                    div()
                        .px(px(5.))
                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted)
                        .child(help)
                }))
                .child(
                    div()
                        .relative()
                        .min_w(px(0.))
                        .when(!compact, |el| el.flex_1().min_h(px(180.)))
                        .child(
                            gpui_kit::base::ScrollBounce::new(
                                "provider-catalog-wheel",
                                &inputs.provider_catalog_scroll,
                                list,
                            )
                            .enabled(false),
                        )
                        .child(crate::motion::smooth_wheel_canvas(
                            inputs.catalog_wheel.clone(),
                            &inputs.provider_catalog_scroll,
                            None,
                        ))
                        .child(model_pane_scrollbar(
                            "provider-catalog-visible-scroll",
                            &inputs.provider_catalog_scroll,
                            tokens,
                        )),
                ),
        )
        .child(
            pane()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_between()
                        .items_center()
                        .gap(px(5.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(Icons::layers(14., tokens.text_secondary))
                                .child(label_text(
                                    model_copy(
                                        locale,
                                        "Model configurations",
                                        "模型设置",
                                        "模型設定",
                                    )
                                    .into(),
                                ))
                                .child(
                                    div()
                                        .rounded(px(5.))
                                        .px(px(6.))
                                        .py(px(1.))
                                        .bg(tokens.tile_deep)
                                        .text_color(tokens.text_secondary)
                                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                        .child(configured.len().to_string()),
                                ),
                        )
                        .child(provider_pane_search(&inputs.provider_chosen_search, tokens)),
                )
                .child(
                    div()
                        .relative()
                        .min_w(px(0.))
                        .when(!compact, |el| el.flex_1().min_h(px(180.)))
                        .child(
                            gpui_kit::base::ScrollBounce::new(
                                "provider-configured-wheel",
                                &inputs.provider_configured_scroll,
                                chosen,
                            )
                            .enabled(false),
                        )
                        .child(crate::motion::smooth_wheel_canvas(
                            inputs.configured_wheel.clone(),
                            &inputs.provider_configured_scroll,
                            None,
                        ))
                        .child(model_pane_scrollbar(
                            "provider-configured-visible-scroll",
                            &inputs.provider_configured_scroll,
                            tokens,
                        )),
                )
                .children(show_manual.then(|| {
                    render_provider_manual_model(locale, inputs, actions, tokens)
                        .pt(px(6.))
                        .border_t_1()
                        .border_color(tokens.border_subtle)
                })),
        )
}

/// During onboarding this row sits above the model lists, not below them where the
/// fixed Test/Save footer can cover it. The regular nested editor keeps it in the right pane.
fn render_provider_manual_model(
    locale: Locale,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> gpui_kit::Div {
    let add = actions.add_provider_manual_model.clone();
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tokens.text_primary)
                .child(model_copy(locale, "Custom", "自定义", "自訂")),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .min_w(px(0.))
                .child(div().flex_1().min_w(px(112.)).child(field_chrome(
                    Input::new(&inputs.provider_manual_model).small(),
                    tokens,
                )))
                .child(
                    super::controls::form_action(Button::new("settings-manual-model-add"), tokens)
                        .small()
                        .ghost()
                        .tab_stop(true)
                        .icon(Icons::plus(12., tokens.text_secondary))
                        .label(model_copy(
                            locale,
                            "Add custom model",
                            "添加自定义模型",
                            "新增自訂模型",
                        ))
                        .on_click(move |_, window, cx| call(&add, window, cx)),
                ),
        )
}

pub(super) fn catalog_search(input: &Entity<InputState>, tokens: &ThemeTokens) -> impl IntoElement {
    search_field("catalog-search", input, tokens)
        .flex_1()
        .min_w(px(0.))
}

pub(super) fn catalog_empty(
    icon: gpui_kit::component::Icon,
    message: &'static str,
    action: Option<gpui_kit::AnyElement>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    catalog_empty_described(icon, message, None, action, tokens)
}

/// An empty catalogue is a next step; an empty search is a compact status row.
/// They should not look like disabled records.
pub(super) fn catalog_empty_described(
    icon: gpui_kit::component::Icon,
    message: &'static str,
    description: Option<&'static str>,
    action: Option<gpui_kit::AnyElement>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let onboarding = action.is_some();
    let marker = div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(if onboarding { 40. } else { 28. }))
        .rounded(px(8.))
        .bg(if onboarding {
            tokens.accent_tint
        } else {
            tokens.tile
        })
        .child(icon);
    div()
        .debug_selector(|| "settings-catalog-empty".into())
        .flex()
        .w_full()
        .min_w_0()
        .items_center()
        .when(onboarding, |d| {
            d.flex_col().justify_center().gap(px(10.)).py(px(28.))
        })
        .when(!onboarding, |d| d.gap(px(10.)).py(px(10.)))
        .px(px(16.))
        .rounded(px(8.))
        .border_1()
        .border_color(tokens.border_subtle)
        .bg(tokens.surface)
        .child(marker)
        .child(
            div()
                .min_w_0()
                .text_size(tokens.ui_text(if onboarding { 15. } else { TEXT_SMALL_PX }))
                .text_color(if onboarding {
                    tokens.text_primary
                } else {
                    tokens.text_secondary
                })
                .when(onboarding, |d| {
                    d.font_weight(FontWeight::SEMIBOLD).text_center()
                })
                .child(message),
        )
        .children(description.map(|text| {
            div()
                .min_w_0()
                .max_w(px(360.))
                .text_center()
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .line_height(tokens.ui_text(18.))
                .text_color(tokens.text_secondary)
                .child(text)
        }))
        .children(action.map(|button| div().pt(px(4.)).max_w_full().child(button)))
}

fn catalog_match(query: &str, fields: &[&str]) -> bool {
    fields
        .iter()
        .any(|field| field.to_lowercase().contains(query))
}

/// Skills and MCP manage local resources: search, then add/edit; there is no
/// gallery-specific route or second toolbar action.
fn local_catalog_toolbar(
    input: &Entity<InputState>,
    action: impl IntoElement + 'static,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let compact = tokens.column_width < 340. * tokens.ui_font_scale.max(1.);
    div()
        .debug_selector(|| "local-catalog-toolbar".into())
        .flex()
        .w_full()
        .min_w_0()
        .gap(px(8.))
        .when(compact, |d| d.flex_col().items_end())
        .when(!compact, |d| d.items_center())
        .child(
            search_field("catalog-search", input, tokens)
                .when(compact, |d| d.w_full().flex_none())
                .when(!compact, |d| d.flex_1()),
        )
        .child(
            div()
                .w(px(0.))
                .flex_none()
                .debug_selector(|| "local-catalog-spacer".into()),
        )
        .child(action)
}

pub(super) fn catalog_form_button(
    id: &'static str,
    label: TextKey,
    open: bool,
    locale: Locale,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> Button {
    let actions = actions.clone();
    Button::new(id)
        .debug_selector(|| id.to_owned())
        .label(t(locale, if open { TextKey::PromptCancel } else { label }))
        .icon(if open {
            Icons::close(12., tokens.accent_fg)
        } else {
            Icons::plus(12., tokens.accent_fg)
        })
        .small()
        .h(px(tokens.form_control_height()))
        .primary()
        .on_click(move |_, window, cx| call(&actions.toggle_catalog_editor, window, cx))
}

#[path = "settings_mcp_cards.rs"]
mod mcp_cards;

#[allow(clippy::too_many_arguments)]
fn render_mcp_tab(
    locale: Locale,
    settings: &AppSettings,
    connected_tools: usize,
    failures: &[(String, String)],
    oauth_status: &std::collections::HashMap<String, crate::bridge::McpOAuthStatus>,
    test_status: &HashMap<String, Option<Result<usize, String>>>,
    query: &str,
    editor_open: bool,
    raw_json_open: bool,
    import_feedback: Option<&str>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let query = query.trim().to_lowercase();
    let matches = |server: &quench_core::McpServerConfig| {
        catalog_match(
            &query,
            &[
                &server.name,
                &server.management_target(),
                if server.is_http() { "HTTP" } else { "stdio" },
                if server.disabled {
                    model_copy(locale, "disabled", "已停用", "已停用")
                } else {
                    model_copy(locale, "enabled", "已启用", "已啟用")
                },
            ],
        )
    };
    let matched_count = settings
        .mcp_servers
        .iter()
        .filter(|item| matches(item))
        .count();
    let toolbar = local_catalog_toolbar(
        &inputs.catalog_query[1],
        actions.focus.mark(
            div().child(
                catalog_form_button(
                    "mcp-toggle-editor",
                    TextKey::AddMcpServer,
                    editor_open,
                    locale,
                    actions,
                    tokens,
                )
                .track_focus(&inputs.mcp_editor_trigger)
                .disabled(actions.mcp_admin_busy)
                .tab_stop(true),
            ),
            &[TextKey::McpCommandOrUrlLabel],
            tokens,
        ),
        tokens,
    );
    let mut server_list = settings_card(tokens).child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                Label::new(t(locale, TextKey::McpTab))
                    .id("mcp-list-heading")
                    .text_size(px(TEXT_UI_PX))
                    .text_color(tokens.text_primary),
            )
            .child(
                Label::new(SharedString::from(match locale {
                    Locale::ZhCn => format!(
                        "{} 项服务 · {connected_tools} 个工具",
                        settings.mcp_servers.len()
                    ),
                    Locale::ZhTw => format!(
                        "{} 個服務 · {connected_tools} 個工具",
                        settings.mcp_servers.len()
                    ),
                    _ => format!(
                        "{} servers · {connected_tools} tools",
                        settings.mcp_servers.len()
                    ),
                }))
                .id("mcp-tools-badge")
                .text_size(px(TEXT_MICRO_PX))
                .text_color(if connected_tools > 0 {
                    tokens.status_ok
                } else {
                    tokens.text_muted
                }),
            ),
    );

    if matched_count == 0 {
        server_list = server_list.child(catalog_empty(
            Icons::layers(18., tokens.text_muted),
            t(
                locale,
                if settings.mcp_servers.is_empty() {
                    TextKey::McpEmptyState
                } else {
                    TextKey::NoMatchingResults
                },
            ),
            None,
            tokens,
        ));
    } else {
        for (idx, server) in settings
            .mcp_servers
            .iter()
            .enumerate()
            .filter(|(_, item)| matches(item))
        {
            server_list = server_list.child(mcp_cards::server_card(
                locale,
                idx,
                server,
                failures
                    .iter()
                    .find(|(n, _)| n == &server.name)
                    .map(|(_, e)| e.as_str()),
                oauth_status.get(&server.name),
                test_status.get(&server.name),
                actions,
                tokens,
            ));
        }
    }

    let raw_toggle_actions = actions.clone();
    let raw_save_actions = actions.clone();
    let import_actions = actions.clone();
    let file_actions = actions.clone();
    let confirm_actions = actions.clone();
    let dismiss_actions = actions.clone();
    let import_bar = div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(
                    super::controls::form_action(Button::new("mcp-pick-import"), tokens)
                        .debug_selector(|| "mcp-pick-import".into())
                        .small()
                        .outline()
                        .icon(Icons::download(12., tokens.accent))
                        .label(model_copy(
                            locale,
                            "Import JSON file",
                            "导入 JSON 文件",
                            "匯入 JSON 檔案",
                        ))
                        .on_click(move |_, w, c| call(&file_actions.pick_mcp_file, w, c)),
                )
                .child(
                    super::controls::form_action(Button::new("mcp-import-external"), tokens)
                        .small()
                        .outline()
                        .label(model_copy(
                            locale,
                            "Find local MCP configs",
                            "扫描本机配置",
                            "掃描本機設定",
                        ))
                        .on_click(move |_, w, c| call(&import_actions.import_external_mcp, w, c)),
                )
                .child(
                    super::controls::form_action(Button::new("mcp-toggle-raw-json"), tokens)
                        .debug_selector(|| "mcp-toggle-raw-json".into())
                        .ghost()
                        .small()
                        .icon(if raw_json_open {
                            Icons::chevron_down(12.0, tokens.text_muted)
                        } else {
                            Icons::chevron_right(12.0, tokens.text_muted)
                        })
                        .label(t(locale, TextKey::McpRawJsonToggle))
                        .on_click(move |_, window, cx| {
                            call(&raw_toggle_actions.toggle_mcp_raw_json, window, cx)
                        }),
                ),
        )
        .children(import_feedback.map(|msg| {
            div()
                .id("mcp-import-feedback")
                .relative()
                .flex()
                .flex_col()
                .gap(px(4.))
                .children(msg.lines().map(|line| {
                    div()
                        .w_full()
                        .min_w(px(0.))
                        .child(SharedString::from(line.to_owned()))
                        .whitespace_normal()
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_secondary)
                }))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(8.))
                        .children(actions.confirm_mcp_import.is_some().then(|| {
                            super::controls::form_action(Button::new("mcp-import-confirm"), tokens)
                                .small()
                                .primary()
                                .label(model_copy(
                                    locale,
                                    "Import shown servers (disabled)",
                                    "导入以上服务（停用）",
                                    "匯入上述服務（停用）",
                                ))
                                .on_click(move |_, w, c| {
                                    call(&confirm_actions.confirm_mcp_import, w, c)
                                })
                        }))
                        .child(
                            super::controls::form_action(Button::new("mcp-import-dismiss"), tokens)
                                .small()
                                .ghost()
                                .label(model_copy(locale, "Dismiss", "关闭预览", "關閉預覽"))
                                .on_click(move |_, w, c| {
                                    call(&dismiss_actions.dismiss_mcp_import, w, c)
                                }),
                        ),
                )
                .with_animation("mcp-import-fb-in", crate::motion::pop_in(), |el, p| {
                    el.top(px(crate::motion::slide_down(p, 5.0)))
                        .opacity(crate::motion::settle_opacity(p))
                })
        }));
    let new_session_actions = actions.clone();
    let scope = div()
        .w_full()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .items_start()
        .gap(px(8.))
        .px(px(12.))
        .py(px(10.))
        .rounded(px(ITEM_RADIUS))
        .bg(tokens.inset_control_surface())
        .border_1()
        .border_color(tokens.border_subtle)
        .child(
            div()
                .debug_selector(|| "mcp-scope-help".into())
                .w_full()
                .min_w(px(0.))
                .whitespace_normal()
                .line_height(tokens.ui_text(18.))
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .text_color(tokens.text_secondary)
                .child(model_copy(
                    locale,
                    "Disabling or removing blocks calls in open sessions. Newly enabled or edited tools are available in a new session.",
                    "停用或删除后，现有会话也不能再调用该服务。新启用、编辑后的工具在新会话中可用。",
                    "停用或刪除後，現有會話也不能再呼叫該服務。新啟用、編輯後的工具在新會話中可用。",
                )),
        )
        .child(
            super::controls::form_action(Button::new("mcp-new-session"), tokens)
                .debug_selector(|| "mcp-new-session".into())
                .flex_none()
                .small()
                .outline()
                .label(model_copy(locale, "Start new session", "新建会话", "新增會話"))
                .on_click(move |_, w, c| call(&new_session_actions.new_mcp_session, w, c)),
        );
    let mut raw_section = div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .w_full()
        .child(scope)
        .child(import_bar);
    if raw_json_open {
        raw_section = raw_section.child(
            actions
                .focus
                .mark(settings_card(tokens), &[TextKey::McpServersLabel], tokens)
                .relative()
                .child(div().w_full().min_w(px(0.)).whitespace_normal().line_height(tokens.ui_text(18.))
                    .text_size(tokens.ui_text(TEXT_SMALL_PX)).text_color(tokens.text_secondary).child(model_copy(locale,
                    "Paste a server map or Quench array for review. Imported servers start disabled and never replace saved entries.",
                    "粘贴服务配置或 Quench 数组以预览导入。新服务默认停用，不会替换现有配置。",
                    "貼上服務設定或 Quench 陣列以預覽匯入。新服務預設停用，不會取代現有設定。"
                )))
                .child(textarea_field(
                    "mcp_servers_raw",
                    t(locale, TextKey::McpServersLabel),
                    &inputs.mcp_servers,
                    120.0,
                    tokens,
                ))
                .child(
                    div().flex().flex_row().justify_end().child(
                        super::controls::form_action(Button::new("mcp-save-raw"), tokens)
                            .label(model_copy(locale,"Preview import","预览导入","預覽匯入"))
                            .small()
                            .primary()
                            .on_click(move |_, window, cx| {
                                call(&raw_save_actions.save, window, cx)
                            }),
                    ),
                )
                .with_animation("mcp-raw-json-in", crate::motion::pop_in(), |el, p| {
                    el.top(px(crate::motion::slide_down(p, 6.0)))
                        .opacity(crate::motion::disclosure_opacity(p))
                }),
        );
    }

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .child(toolbar)
        .child(server_list)
        .child(raw_section)
}

#[path = "settings_skills.rs"]
mod skills_page;
use skills_page::render_skills_tab;
pub(crate) use skills_page::{SkillCatalogFilter, SkillCatalogGroup};

fn render_subagents_tab(
    locale: Locale,
    settings: &AppSettings,
    query: &str,
    editor_open: bool,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let query = query.trim().to_lowercase();
    let inherited = model_copy(locale, "Session model", "会话模型", "對話模型");
    let matches = |sub: &quench_core::CustomSubagent| {
        catalog_match(
            &query,
            &[
                &sub.name,
                &sub.description,
                &sub.id,
                sub.model.as_deref().unwrap_or(""),
                sub.fallback_model.as_deref().unwrap_or(""),
            ],
        )
    };
    let matched_count = settings
        .custom_subagents
        .iter()
        .filter(|sub| matches(sub))
        .count();
    let toolbar = local_catalog_toolbar(
        &inputs.catalog_query[2],
        catalog_form_button(
            "subagents-toggle-editor",
            TextKey::CatalogNewSubagent,
            editor_open,
            locale,
            actions,
            tokens,
        ),
        tokens,
    );
    let available = quench_core::delegation::BUILTIN_ROLES;
    let enabled = available
        .iter()
        .filter(|r| settings.builtin_subagent_enabled(r.id))
        .count();
    let mut native_card = settings_card(tokens)
        .gap(px(8.))
        .id("builtin-role-list")
        .debug_selector(|| "builtin-role-list".into())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    Label::new(model_copy(locale, "Built-in roles", "内置角色", "內建角色"))
                        .text_color(tokens.text_primary),
                )
                .child(
                    Label::new(SharedString::from(format!(
                        "{} {enabled}/{}",
                        t(locale, TextKey::EnabledLabel),
                        available.len()
                    )))
                    .text_size(px(TEXT_SMALL_PX))
                    .text_color(tokens.text_secondary),
                ),
        )
        .child(
            Label::new(model_copy(
                locale,
                "Uses the current chat’s model. Switches apply from the next turn.",
                "委派时沿用当前会话的模型。开关从下一轮对话生效。",
                "委派時沿用目前對話的模型。開關從下一輪對話生效。",
            ))
            .whitespace_normal()
            .text_size(px(TEXT_SMALL_PX))
            .text_color(tokens.text_secondary),
        );
    if ["task", "spawn_worker_session"].iter().all(|name| {
        settings.tool_permissions.get(*name) == Some(&quench_core::ToolPermission::Deny)
    }) {
        native_card = native_card.child(
            Label::new(model_copy(
                locale,
                "Both delegation tools are disabled in tool permissions.",
                "工具权限已禁用两种委派工具。",
                "工具權限已停用兩種委派工具。",
            ))
            .text_color(tokens.status_approval)
            .text_size(px(TEXT_SMALL_PX)),
        );
    }
    let mut results = 0;
    for role in available {
        let name = model_copy(locale, role.name, role.zh, role.tw);
        let description = model_copy(
            locale,
            role.description,
            role.description_zh,
            role.description_tw,
        );
        let scope = if role.inspect_only {
            model_copy(locale, "Read only", "只读", "唯讀")
        } else {
            model_copy(locale, "Scoped edits", "受限写入", "受限寫入")
        };
        if !catalog_match(
            &query,
            &[
                role.id,
                role.name,
                role.zh,
                role.tw,
                description,
                role.description,
                scope,
            ],
        ) {
            continue;
        }
        results += 1;
        let enabled = settings.builtin_subagent_enabled(role.id);
        let id = role.id;
        let change = actions.set_builtin_role.clone();
        let icon = match id {
            "builtin:explorer" => Icons::compass(15., tokens.accent),
            "builtin:planner" => Icons::layers(15., tokens.accent),
            "builtin:worker" => Icons::code(15., tokens.accent),
            "builtin:reviewer" => Icons::shield_check(15., tokens.accent),
            "builtin:tester" => Icons::circle_check(15., tokens.accent),
            "builtin:documenter" => Icons::book_open(15., tokens.accent),
            "builtin:researcher" => Icons::search(15., tokens.accent),
            _ => Icons::bot(15., tokens.accent),
        };
        native_card = native_card.child(
            div()
                .id(SharedString::from(format!("role-row-{id}")))
                .debug_selector(|| format!("role-row-{id}"))
                .w_full()
                .min_w_0()
                .min_h(px(60.))
                .flex()
                .items_center()
                .gap(px(10.))
                .py(px(9.))
                .border_t_1()
                .border_color(tokens.border_subtle)
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .size(px(32.))
                        .items_center()
                        .justify_center()
                        .rounded(px(8.))
                        .bg(tokens.surface_deep)
                        .child(icon),
                )
                .child(
                    div()
                        .debug_selector(|| format!("role-text-{id}"))
                        .min_w(px(0.))
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(7.))
                                .child(
                                    Label::new(name)
                                        .id(SharedString::from(format!("role-name-{id}")))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_size(tokens.ui_text(TEXT_UI_PX))
                                        .text_color(tokens.text_primary),
                                )
                                .child(value_badge(scope, false, tokens)),
                        )
                        .child(
                            Label::new(description)
                                .id(SharedString::from(format!("role-description-{id}")))
                                .whitespace_normal()
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.text_secondary),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| format!("role-switch-{id}"))
                        .flex_none()
                        .child(
                            AnimatedSwitch::new(SharedString::from(format!("enable-{id}")))
                                .checked(enabled)
                                .accessibility_label(SharedString::from(format!(
                                    "{} · {name}",
                                    t(locale, TextKey::EnabledLabel)
                                )))
                                .on_change(move |checked, win, cx| {
                                    if let Some(cb) = &change {
                                        cb(id, *checked, win, cx);
                                    }
                                }),
                        ),
                ),
        );
    }
    if results == 0 {
        native_card = native_card.child(
            Label::new(t(locale, TextKey::NoMatchingResults))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_muted),
        );
    }
    let mut list_card = settings_card(tokens)
        .gap(px(10.))
        .id("custom-role-list")
        .debug_selector(|| "custom-role-list".into())
        .child(
            Label::new(SharedString::from(format!(
                "{} ({})",
                model_copy(locale, "Custom roles", "自定义角色", "自訂角色"),
                settings.custom_subagents.len()
            )))
            .id("subagents-list-heading")
            .text_size(px(TEXT_UI_PX))
            .text_color(tokens.text_primary),
        );
    if matched_count == 0 {
        list_card = list_card.child(
            Label::new(if settings.custom_subagents.is_empty() {
                model_copy(
                    locale,
                    "Add a role to specify its instructions, model or fallback.",
                    "需要单独的指令、模型或备用模型时，点击「新建」。",
                    "需要獨立指令、模型或備用模型時，請點選「新增」。",
                )
            } else {
                t(locale, TextKey::NoMatchingResults)
            })
            .whitespace_normal()
            .text_size(px(TEXT_SMALL_PX))
            .text_color(tokens.text_secondary),
        );
    } else {
        for (idx, sub) in settings
            .custom_subagents
            .iter()
            .enumerate()
            .filter(|(_, sub)| matches(sub))
        {
            let del_actions = actions.clone();
            let del_id = sub.id.clone();
            let edit_id = sub.id.clone();
            let edit_actions = actions.clone();
            let model_summary = match (&sub.model, &sub.fallback_model) {
                (Some(m), Some(f)) => format!("{m} → {f}"),
                (Some(m), None) => m.clone(),
                (None, Some(f)) => format!("{} → {f}", inherited),
                (None, None) => inherited.to_owned(),
            };
            list_card = list_card.child(
                div()
                    .id(SharedString::from(format!("subagent-card-{idx}")))
                    .debug_selector(|| format!("custom-role-{idx}"))
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .p(px(12.))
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
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .min_w(px(0.))
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(Icons::bot(13.0, tokens.accent))
                                    .child(
                                        Label::new(SharedString::from(sub.name.clone()))
                                            .id(SharedString::from(format!("subagent-name-{idx}")))
                                            .text_size(px(TEXT_UI_PX))
                                            .text_color(tokens.text_primary),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.0))
                                            .py(px(1.0))
                                            .rounded(px(PILL_RADIUS))
                                            .bg(tokens.tile)
                                            .child(
                                                Label::new(SharedString::from(model_summary))
                                                    .text_size(px(TEXT_MICRO_PX))
                                                    .text_color(tokens.text_muted),
                                            ),
                                    ),
                            )
                            .child(
                                super::controls::form_action(
                                    Button::new(SharedString::from(format!("subagent-edit-{idx}"))),
                                    tokens,
                                )
                                .debug_selector(|| format!("custom-role-edit-{idx}"))
                                .label(t(locale, TextKey::EditLabel))
                                .ghost()
                                .tab_stop(true)
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &edit_actions.edit_subagent {
                                        cb(edit_id.clone(), window, cx);
                                    }
                                }),
                            )
                            .child(
                                super::controls::form_action(
                                    Button::new(SharedString::from(format!("subagent-del-{idx}"))),
                                    tokens,
                                )
                                .debug_selector(|| format!("custom-role-delete-{idx}"))
                                .icon(Icons::trash(12.0, tokens.status_error))
                                .ghost()
                                .tab_stop(true)
                                .tooltip(t(locale, TextKey::DeleteLabel))
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &del_actions.delete_subagent {
                                        cb(del_id.clone(), window, cx);
                                    }
                                }),
                            ),
                    )
                    .children((!sub.description.is_empty()).then(|| {
                        Label::new(SharedString::from(sub.description.clone()))
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(tokens.text_secondary)
                    })),
            );
        }
    }

    let save_actions = actions.clone();
    let create_card = settings_card(tokens)
        .child(
            Label::new(model_copy(locale, "Role details", "角色设置", "角色設定"))
                .id("subagent-add-heading")
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(
            settings_form_pair(tokens)
                .child(field(
                    "subagent_new_name",
                    t(locale, TextKey::DisplayName),
                    &inputs.subagent_name,
                    tokens,
                ))
                .child(field(
                    "subagent_new_desc",
                    t(locale, TextKey::SkillDescLabel),
                    &inputs.subagent_desc,
                    tokens,
                )),
        )
        .child(
            settings_form_pair(tokens)
                .child(field(
                    "subagent_new_model",
                    t(locale, TextKey::SubagentModelLabel),
                    &inputs.subagent_model,
                    tokens,
                ))
                .child(field(
                    "subagent_new_fallback",
                    t(locale, TextKey::SubagentFallbackLabel),
                    &inputs.subagent_fallback,
                    tokens,
                )),
        )
        .child(textarea_field(
            "subagent_new_prompt",
            t(locale, TextKey::SkillBodyLabel),
            &inputs.subagent_prompt,
            90.0,
            tokens,
        ))
        .child(
            div().flex().flex_row().justify_end().child(
                super::controls::form_action(Button::new("subagent-save-btn"), tokens)
                    .debug_selector(|| "role-save".into())
                    .label(model_copy(locale, "Save role", "保存角色", "儲存角色"))
                    .small()
                    .primary()
                    .on_click(move |_, window, cx| call(&save_actions.save_subagent, window, cx)),
            ),
        );

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .child(toolbar)
        .children(editor_open.then_some(create_card))
        .child(render_subagent_depth(
            locale,
            settings
                .max_subagent_depth
                .unwrap_or(quench_core::DEFAULT_MAX_SUBAGENT_DEPTH)
                .clamp(0, 4),
            settings
                .max_active_subagents
                .unwrap_or(quench_core::DEFAULT_MAX_ACTIVE_SUBAGENTS)
                .clamp(1, 32),
            actions,
            tokens,
        ))
        .child(native_card)
        .child(list_card)
}

fn render_projects_tab(
    locale: Locale,
    instructions: &[(String, usize)],
    memory_feedback: Option<&(bool, String)>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let refresh_actions = actions.clone();
    let mut inst_card = settings_card(tokens).child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                Label::new(SharedString::from(format!(
                    "{} ({})",
                    t(locale, TextKey::ProjectInstructionsTitle),
                    instructions.len()
                )))
                .id("projects-inst-heading")
                .text_size(tokens.ui_text(TEXT_UI_PX))
                .text_color(tokens.text_primary),
            )
            .child(
                super::controls::form_action(Button::new("projects-refresh"), tokens)
                    .icon(Icons::refresh(12.0, tokens.text_secondary))
                    .xsmall()
                    .ghost()
                    .on_click(move |_, window, cx| {
                        call(&refresh_actions.refresh_project_context, window, cx)
                    }),
            ),
    );
    for (idx, (path, bytes)) in instructions.iter().enumerate() {
        let open_actions = actions.clone();
        let display_path = path.clone();
        inst_card = inst_card.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .px(px(8.0))
                .py(px(5.0))
                .rounded(px(ITEM_RADIUS))
                .bg(tokens.surface_deep)
                .child(
                    Label::new(SharedString::from(path.clone()))
                        .id(SharedString::from(format!("inst-path-{idx}")))
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_primary),
                )
                .child(
                    Label::new(SharedString::from(format!("{bytes} B")))
                        .id(SharedString::from(format!("inst-size-{idx}")))
                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted),
                )
                .child(
                    Button::new(SharedString::from(format!(
                        "open-project-instruction-{idx}"
                    )))
                    .label(t(locale, TextKey::EditLabel))
                    .xsmall()
                    .ghost()
                    .on_click(move |_, window, cx| {
                        if let Some(action) = &open_actions.open_project_instruction {
                            action(display_path.clone(), window, cx);
                        }
                    }),
                ),
        );
    }

    let global_save_actions = actions.clone();
    let global_card = actions
        .focus
        .mark(
            settings_card(tokens),
            &[TextKey::GlobalInstructionsLabel],
            tokens,
        )
        .child(textarea_field(
            "global_instructions",
            t(locale, TextKey::GlobalInstructionsLabel),
            &inputs.global_instructions,
            170.,
            tokens,
        ))
        .child(
            Label::new(t(locale, TextKey::GlobalInstructionsHelp))
                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                .text_color(tokens.text_muted),
        )
        .child(
            div().flex().justify_end().child(
                super::controls::form_action(Button::new("save-global-instructions"), tokens)
                    .label(t(locale, TextKey::SaveAndApply))
                    .small()
                    .primary()
                    .on_click(move |_, window, cx| {
                        call(&global_save_actions.save_global_instructions, window, cx)
                    }),
            ),
        );
    let save_actions = actions.clone();
    let mut mem_card = settings_card(tokens)
        .child(textarea_field(
            "project_memory_md",
            t(locale, TextKey::ProjectMemoryTitle),
            &inputs.project_memory,
            180.0,
            tokens,
        ))
        .children(memory_feedback.map(|(ok, msg)| {
            Label::new(SharedString::from(msg.clone()))
                .id("project-memory-fb")
                .relative()
                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                .text_color(if *ok {
                    tokens.status_ok
                } else {
                    tokens.status_error
                })
                .with_animation("project-memory-fb-in", crate::motion::pop_in(), |el, p| {
                    el.top(px(crate::motion::slide_up(p, 3.0)))
                        .opacity(crate::motion::settle_opacity(p))
                })
        }));
    mem_card = mem_card.child(
        div().flex().flex_row().justify_end().child(
            super::controls::form_action(Button::new("project-memory-save"), tokens)
                .label(t(locale, TextKey::SaveMemory))
                .small()
                .primary()
                .on_click(move |_, window, cx| call(&save_actions.save_project_memory, window, cx)),
        ),
    );

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .child(global_card)
        .child(inst_card)
        .child(mem_card)
}

#[allow(clippy::too_many_arguments)]
fn render_modes_tab(
    locale: Locale,
    modes: &[ModeDefinition],
    active_custom_mode_id: Option<&str>,
    active_custom_mode_matches: bool,
    can_select_custom_mode: bool,
    new_mode_read_only: bool,
    editor_tab: ModeEditorTab,
    feedback: Option<&(bool, String)>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let mut list_card = settings_card(tokens).child(
        Label::new(SharedString::from(format!(
            "{} ({})",
            t(locale, TextKey::ModesTab),
            modes.len()
        )))
        .id("modes-list-heading")
        .text_size(tokens.ui_text(TEXT_UI_PX))
        .text_color(tokens.text_primary),
    );
    // Keep an explicit way back to built-in behavior if the chosen file disappeared,
    // or its definition changed since it was approved for this conversation.
    if let Some(id) = active_custom_mode_id {
        let id = id.to_owned();
        let label = match locale {
            Locale::ZhCn => "此会话停用自定义模式",
            Locale::ZhTw => "此對話停用自訂模式",
            _ => "Clear this conversation’s custom mode",
        };
        if !active_custom_mode_matches {
            list_card=list_card.child(div().text_size(tokens.ui_text(TEXT_SMALL_PX)).text_color(tokens.text_secondary).child(match locale{
                Locale::ZhCn=>"保存的自定义模式已更改或不可用。请重新选择，或停用后使用内置模式。",
                Locale::ZhTw=>"儲存的自訂模式已變更或無法使用。請重新選取，或停用後使用內建模式。",
                _=>"The saved mode changed or is unavailable. Select it again or clear it to use the built-in mode.",
            }));
        }
        let act = actions.activate_custom_mode.clone();
        list_card = list_card.child(
            Button::new("clear-session-custom-mode")
                .small()
                .outline()
                .label(label)
                .tooltip(SharedString::from(format!("{label}: {id}")))
                .disabled(!can_select_custom_mode)
                .accessibility_label(label)
                .on_click(move |_, w, cx| {
                    if let Some(cb) = &act {
                        cb(None, w, cx);
                    }
                }),
        );
    }
    if modes.is_empty() {
        list_card = list_card.child(
            Label::new(t(locale, TextKey::ModesEmptyState))
                .id("modes-empty")
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .text_color(tokens.text_muted),
        );
    } else {
        for (source, title) in [
            (ModeSource::Workspace, TextKey::ModeGroupWorkspace),
            (ModeSource::User, TextKey::ModeGroupUser),
        ] {
            if !modes.iter().any(|mode| mode.source == source) {
                continue;
            }
            list_card = list_card.child(settings_heading(locale, title, tokens));
            for (idx, mode) in modes
                .iter()
                .enumerate()
                .filter(|(_, mode)| mode.source == source)
            {
                let is_active =
                    active_custom_mode_matches && active_custom_mode_id == Some(mode.id.as_str());
                let act_actions = actions.clone();
                let act_id = mode.id.clone();
                let del_actions = actions.clone();
                let del_id = mode.id.clone();
                let edit_id = mode.id.clone();
                let copy_id = mode.id.clone();
                let edit_actions = actions.clone();
                let copy_actions = actions.clone();
                let meta = format!(
                    "{}{}{}",
                    mode.source.as_str(),
                    if mode.read_only { " · read-only" } else { "" },
                    mode.max_steps
                        .map(|s| format!(" · {s} steps"))
                        .unwrap_or_default()
                );
                list_card = list_card.child(
                    div()
                        .id(SharedString::from(format!("mode-row-{idx}")))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .p(px(10.0))
                        .rounded(px(ITEM_RADIUS))
                        .bg(tokens.surface_deep)
                        .border_1()
                        .border_color(if is_active {
                            tokens.accent
                        } else {
                            tokens.border_subtle
                        })
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(Icons::compass(13.0, tokens.accent))
                                        .child(
                                            Label::new(SharedString::from(mode.name.clone()))
                                                .id(SharedString::from(format!("mode-name-{idx}")))
                                                .text_size(tokens.ui_text(TEXT_UI_PX))
                                                .text_color(tokens.text_primary),
                                        )
                                        .child(
                                            Label::new(SharedString::from(meta))
                                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                                .text_color(tokens.text_muted),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(4.0))
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "mode-use-{idx}"
                                            )))
                                            .disabled(!can_select_custom_mode)
                                            .label(if is_active {
                                                t(locale, TextKey::ActiveBadge)
                                            } else {
                                                t(locale, TextKey::ActivateMode)
                                            })
                                            .xsmall()
                                            .outline()
                                            .on_click(move |_, window, cx| {
                                                if let Some(cb) = &act_actions.activate_custom_mode
                                                {
                                                    cb(
                                                        (!is_active).then(|| act_id.clone()),
                                                        window,
                                                        cx,
                                                    );
                                                }
                                            }),
                                        )
                                        .children((mode.source == ModeSource::Workspace).then(
                                            || {
                                                Button::new(SharedString::from(format!(
                                                    "mode-edit-{idx}"
                                                )))
                                                .label(t(locale, TextKey::EditLabel))
                                                .xsmall()
                                                .ghost()
                                                .on_click(move |_, window, cx| {
                                                    if let Some(cb) =
                                                        &edit_actions.edit_workspace_mode
                                                    {
                                                        cb(edit_id.clone(), window, cx);
                                                    }
                                                })
                                            },
                                        ))
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "mode-copy-{idx}"
                                            )))
                                            .label(match locale {
                                                Locale::ZhCn | Locale::ZhTw => "复制为新模式",
                                                _ => "Duplicate",
                                            })
                                            .xsmall()
                                            .ghost()
                                            .on_click(move |_, window, cx| {
                                                if let Some(cb) =
                                                    &copy_actions.duplicate_workspace_mode
                                                {
                                                    cb(copy_id.clone(), window, cx);
                                                }
                                            }),
                                        )
                                        .children((mode.source == ModeSource::Workspace).then(
                                            || {
                                                Button::new(SharedString::from(format!(
                                                    "mode-del-{idx}"
                                                )))
                                                .icon(Icons::trash(11.0, tokens.status_error))
                                                .xsmall()
                                                .ghost()
                                                .on_click(move |_, window, cx| {
                                                    if let Some(cb) =
                                                        &del_actions.delete_workspace_mode
                                                    {
                                                        cb(del_id.clone(), window, cx);
                                                    }
                                                })
                                            },
                                        )),
                                ),
                        )
                        .children((!mode.description.is_empty()).then(|| {
                            Label::new(SharedString::from(mode.description.clone()))
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.text_secondary)
                        })),
                );
            }
        }
    }

    let create_card = workspace_mode_editor(
        locale,
        inputs,
        actions,
        editor_tab,
        new_mode_read_only,
        feedback,
        tokens,
    );

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    Label::new(t(locale, TextKey::ModeGroupBuiltIn))
                        .id("mode-built-in-group-title")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(tokens.ui_text(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .rounded(px(CARD_RADIUS))
                        .bg(tokens.surface)
                        .children(quench_core::DEFAULT_MODES.iter().map(
                            |(id, name, description)| {
                                let (name, description) = match *id {
                                    "agent" => (
                                        t(locale, TextKey::ModeAgent),
                                        t(locale, TextKey::ModeAgentDesc),
                                    ),
                                    "plan" => (
                                        t(locale, TextKey::ModePlan),
                                        t(locale, TextKey::ModePlanDesc),
                                    ),
                                    "goal" => (
                                        t(locale, TextKey::ModeGoal),
                                        t(locale, TextKey::ModeGoalDesc),
                                    ),
                                    _ => (*name, *description),
                                };
                                div()
                                    .id(SharedString::from(format!("mode-built-in-{id}")))
                                    .flex()
                                    .items_center()
                                    .min_h(px(46.0))
                                    .px(px(12.0))
                                    .gap(px(10.0))
                                    .child(
                                        Label::new(name)
                                            .id("mode-name")
                                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                            .text_color(tokens.text_primary),
                                    )
                                    .child(
                                        Label::new(description)
                                            .id("mode-summary")
                                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                            .text_color(tokens.text_muted),
                                    )
                            },
                        )),
                ),
        )
        .child(list_card)
        .child(create_card)
}

// This card must retain its natural height when the pane scrolls. Short/narrow
// windows stack the paired fields instead of squeezing the controls or labels.
pub(super) fn settings_form_pair(tokens: &ThemeTokens) -> gpui_kit::Div {
    let pair = div()
        .flex_none()
        .flex()
        .w_full()
        .min_w_0()
        .gap(px(FORM_ROW_GAP));
    if tokens.column_width < 500. * tokens.ui_font_scale.max(1.) {
        pair.flex_col()
    } else {
        pair.flex_row()
    }
}

fn workspace_mode_editor(
    locale: Locale,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    editor_tab: ModeEditorTab,
    read_only: bool,
    feedback: Option<&(bool, String)>,
    tokens: &ThemeTokens,
) -> gpui_kit::Div {
    let pair = |id: &'static str| settings_form_pair(tokens).debug_selector(move || id.into());
    let mut sections = segment_track(tokens).flex_none();
    for (tab, id, key, action) in [
        (
            ModeEditorTab::Mode,
            "mode-tab-metadata",
            TextKey::ModeEditorMetadata,
            actions.mode_editor_metadata.clone(),
        ),
        (
            ModeEditorTab::Prompt,
            "mode-tab-prompt",
            TextKey::ModeEditorPrompt,
            actions.mode_editor_prompt.clone(),
        ),
    ] {
        let selected = editor_tab == tab;
        sections = sections.child(
            segment_button(
                Button::new(id)
                    .tab_stop(true)
                    .selected(selected)
                    .label(t(locale, key)),
                selected,
                tokens,
            )
            .px(px(12.))
            .debug_selector(move || id.into())
            .on_click(move |_, window, cx| call(&action, window, cx)),
        );
    }
    let toggle = actions.toggle_new_mode_read_only.clone();
    let save = actions.save_workspace_mode.clone();
    let save = super::controls::form_action(
        Button::new("mode-save-btn")
            .primary()
            .tab_stop(true)
            .label(t(locale, TextKey::SaveMode)),
        tokens,
    )
    .debug_selector(|| "mode-save-btn".into())
    .on_click(move |_, window, cx| call(&save, window, cx));
    settings_card(tokens)
        .debug_selector(|| "workspace-mode-editor".into())
        .child(
            div()
                .flex_none()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .w_full()
                .child(
                    Label::new(t(locale, TextKey::CreateModeTitle))
                        .id("modes-create-heading")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(tokens.ui_text(15.))
                        .text_color(tokens.text_primary),
                )
                .child(sections),
        )
        .when(editor_tab == ModeEditorTab::Mode, |card| {
            card.child(
                pair("mode-form-identity")
                    .child(field(
                        "mode_new_name",
                        t(locale, TextKey::DisplayName),
                        &inputs.mode_name,
                        tokens,
                    ))
                    .child(field(
                        "mode_new_desc",
                        t(locale, TextKey::SkillDescLabel),
                        &inputs.mode_desc,
                        tokens,
                    )),
            )
            .child(
                pair("mode-form-limits")
                    .child(field(
                        "mode_new_steps",
                        t(locale, TextKey::MaxStepsLabel),
                        &inputs.mode_steps,
                        tokens,
                    ))
                    .child(field(
                        "mode_new_tools",
                        t(locale, TextKey::ModeToolsLabel),
                        &inputs.mode_tools,
                        tokens,
                    )),
            )
        })
        .when(editor_tab == ModeEditorTab::Prompt, |card| {
            card.child(textarea_field(
                "mode_new_body",
                t(locale, TextKey::ModeEditorPrompt),
                &inputs.mode_body,
                160.,
                tokens,
            ))
        })
        .child(
            div()
                .w_full()
                .flex_none()
                .flex()
                .flex_wrap()
                .gap(px(10.))
                .items_center()
                .justify_end()
                .border_t_1()
                .border_color(tokens.border_subtle)
                .pt(px(12.))
                .when(editor_tab == ModeEditorTab::Mode, |row| {
                    row.child(
                        div()
                            .debug_selector(|| "mode-readonly-group".into())
                            .flex_1()
                            .min_w_0()
                            .when(
                                tokens.column_width < 500. * tokens.ui_font_scale.max(1.),
                                |group| group.flex_none().w_full(),
                            )
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                AnimatedSwitch::new("mode-toggle-ro")
                                    .checked(read_only)
                                    .accessibility_label(t(locale, TextKey::ModeReadOnlyLabel))
                                    .on_change(move |_, window, cx| call(&toggle, window, cx)),
                            )
                            .child(
                                Label::new(t(locale, TextKey::ModeReadOnlyLabel))
                                    .id("mode-readonly-caption")
                                    .text_size(tokens.ui_text(TEXT_UI_PX))
                                    .text_color(tokens.text_secondary),
                            ),
                    )
                })
                .child(save),
        )
        .children(feedback.map(|(ok, msg)| {
            Label::new(SharedString::from(msg.clone()))
                .id("mode-save-feedback")
                .relative()
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .text_color(if *ok {
                    tokens.status_ok
                } else {
                    tokens.status_error
                })
                .with_animation("mode-save-fb-in", crate::motion::pop_in(), |el, p| {
                    el.top(px(crate::motion::slide_up(p, 3.0)))
                        .opacity(crate::motion::settle_opacity(p))
                })
        }))
}

fn render_network_tab(
    locale: Locale,
    settings: &AppSettings,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    use quench_core::config::NetworkProxyMode;
    let mode = settings.proxy.mode();
    let proxy_save_actions = actions.clone();
    let zh = super::settings_system::zh(locale);
    let mut routing_controls = if tokens.is_steel() {
        super::settings_controls::segment_track(tokens)
    } else {
        div().flex().items_center().gap(px(4.))
    };
    for (key, name, candidate) in [
        (
            "system",
            if zh { "系统" } else { "System" },
            NetworkProxyMode::System,
        ),
        (
            "direct",
            if zh { "直连" } else { "Direct" },
            NetworkProxyMode::Direct,
        ),
        (
            "custom",
            if zh { "自定义" } else { "Custom" },
            NetworkProxyMode::Custom,
        ),
    ] {
        let control = actions.set_proxy_mode.clone();
        routing_controls = routing_controls.child(tool_choice_chip(
            format!("net-routing-{key}").into(),
            name.into(),
            mode == candidate,
            tokens,
            move |window, cx| {
                if let Some(cb) = &control {
                    cb(candidate, window, cx);
                }
            },
        ));
    }
    let proxy_card = actions
        .focus
        .mark(settings_card(tokens), &[TextKey::NetworkProxyTitle], tokens)
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(10.))
                .items_center()
                .justify_between()
                .child(
                    Label::new(t(locale, TextKey::NetworkProxyTitle))
                        .id("net-proxy-heading")
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(tokens.ui_text(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
                .child(routing_controls),
        )
        .child(div().w_full().min_w_0().whitespace_normal().text_size(tokens.ui_text(TEXT_SMALL_PX)).text_color(tokens.text_secondary).child(match locale {
            Locale::ZhCn => "网页读取遵循本设置：支持可验证的 HTTP(S) CONNECT 与本地 DNS 的 SOCKS5。PAC/WPAD 或远程 DNS 线路无法安全验证时不会自动改为直连；独立浏览器线路需要另行确认。",
            Locale::ZhTw => "網頁讀取遵循此設定：支援可驗證的 HTTP(S) CONNECT 與本地 DNS 的 SOCKS5。PAC/WPAD 或遠端 DNS 路由無法安全驗證時不會自動直連；獨立瀏覽器路由需要另行確認。",
            _ => "The public reader follows this setting: verified HTTP(S) CONNECT and local-DNS SOCKS5 are supported. Unverified PAC/WPAD or remote-DNS routes never fall back to Direct; independent browser routing requires separate review.",
        }))
        .children((mode == NetworkProxyMode::Custom).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(field(
                    "net_proxy_url",
                    t(locale, TextKey::ProxyUrlLabel),
                    &inputs.proxy_url,
                    tokens,
                ))
                .child(field(
                    "net_proxy_bypass",
                    t(locale, TextKey::ProxyBypassLabel),
                    &inputs.proxy_no_proxy,
                    tokens,
                ))
                .child(
                    div().flex().justify_end().child(
                        super::controls::form_action(Button::new("net-proxy-save"), tokens)
                            .label(t(locale, TextKey::SaveProxy))
                            .small()
                            .primary()
                            .on_click(move |_, window, cx| {
                                call(&proxy_save_actions.save_proxy, window, cx)
                            }),
                    ),
                )
        }));

    let vault_enabled = settings.use_credential_vault;
    let vault_actions = actions.clone();
    let vault_card = settings_section(tokens).child(form_row(
        t(locale, TextKey::CredentialVaultTitle),
        Some(t(locale, TextKey::CredentialVaultDesc).into()),
        div()
            .debug_selector(|| "net-vault-toggle".into())
            .flex_none()
            .child(
                AnimatedSwitch::new("net-vault-toggle")
                    .accessibility_label(t(locale, TextKey::CredentialVaultTitle))
                    .checked(vault_enabled)
                    .on_change(move |checked, window, cx| {
                        if let Some(cb) = &vault_actions.toggle_credential_vault {
                            cb(*checked, window, cx);
                        }
                    }),
            ),
        tokens,
        true,
    ));
    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .child(proxy_card)
        .child(vault_card)
}

fn render_scheduled_tasks(
    locale: Locale,
    scheduled_tasks: &[ScheduledTask],
    scheduled_runs: &[quench_core::ScheduledRunRecord],
    inputs: Option<&SettingsInputs>,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    // 1. Scheduled Tasks
    let mut sched_card = settings_card(tokens).child(
        Label::new(SharedString::from(format!(
            "{} ({})",
            t(locale, TextKey::ScheduledTasksTitle),
            scheduled_tasks.len()
        )))
        .id("auto-sched-heading")
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(tokens.ui_text(TEXT_UI_PX))
        .text_color(tokens.text_primary),
    );
    if scheduled_tasks.is_empty() {
        sched_card = sched_card.child(
            Label::new(t(locale, TextKey::ScheduledEmptyState))
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .text_color(tokens.text_muted),
        );
    } else {
        for (idx, task) in scheduled_tasks.iter().enumerate() {
            let run_actions = actions.clone();
            let run_id = task.id.clone();
            let del_actions = actions.clone();
            let del_id = task.id.clone();
            sched_card = sched_card.child(
                div()
                    .id(SharedString::from(format!("sched-row-{idx}")))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .p(px(10.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(tokens.inset_control_surface())
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .when(
                                tokens.column_width < 440. * tokens.ui_font_scale.max(1.),
                                |el| el.flex_col().items_start(),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(Icons::clock(
                                        16.0,
                                        if task.enabled {
                                            tokens.accent
                                        } else {
                                            tokens.text_muted
                                        },
                                    ))
                                    .child(
                                        Label::new(SharedString::from(format!(
                                            "{} · {}m",
                                            task.name, task.interval_minutes
                                        )))
                                        .id(SharedString::from(format!("sched-name-{idx}")))
                                        .text_size(tokens.ui_text(TEXT_UI_PX))
                                        .text_color(tokens.text_primary),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        Button::new(SharedString::from(format!("sched-run-{idx}")))
                                            .debug_selector(move || {
                                                format!("scheduled-run-now-{idx}")
                                            })
                                            .label(t(locale, TextKey::RunNowLabel))
                                            .xsmall()
                                            .outline()
                                            .on_click(move |_, window, cx| {
                                                if let Some(cb) = &run_actions.run_scheduled_task {
                                                    cb(run_id.clone(), window, cx);
                                                }
                                            }),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!("sched-del-{idx}")))
                                            .icon(Icons::trash(11.0, tokens.status_error))
                                            .accessibility_label(t(locale, TextKey::Delete))
                                            .tooltip(t(locale, TextKey::Delete))
                                            .xsmall()
                                            .ghost()
                                            .on_click(move |_, window, cx| {
                                                if let Some(cb) = &del_actions.delete_scheduled_task
                                                {
                                                    cb(del_id.clone(), window, cx);
                                                }
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        Label::new(SharedString::from(task.prompt.clone()))
                            .id(("scheduled-prompt", idx))
                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                            .text_color(tokens.text_secondary),
                    ),
            );
        }
    }
    let chinese = matches!(locale, Locale::ZhCn | Locale::ZhTw);
    if let Some(inputs) = inputs {
        sched_card = sched_card.child(scheduled_task_form(locale, inputs, actions, tokens));
    }
    if !scheduled_runs.is_empty() {
        sched_card = sched_card.child(
            Label::new(if chinese {
                "运行历史"
            } else {
                "Run history"
            })
            .text_size(tokens.ui_text(TEXT_UI_PX))
            .text_color(tokens.text_primary),
        );
    }
    for run in scheduled_runs.iter().take(12) {
        let status = match (chinese, run.status.as_str()) {
            (true, "running") => "运行中",
            (true, "completed") => "已完成",
            (true, "failed") => "失败",
            (true, "cancelled") => "已取消",
            (true, "interrupted") => "已中断",
            (_, status) => status,
        };
        let ink = match run.status.as_str() {
            "completed" => tokens.status_ok,
            "failed" => tokens.status_error,
            "interrupted" | "running" => tokens.status_approval,
            _ => tokens.text_secondary,
        };
        let mut line = div()
            .min_w_0()
            .w_full()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(8.))
            .border_b_1()
            .border_color(tokens.border_subtle)
            .py(px(6.))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .px(px(7.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .bg(ink.opacity(0.09))
                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                    .text_color(ink)
                    .child(div().size(px(5.)).rounded_full().bg(ink))
                    .child(status.to_owned()),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(tokens.text_primary)
                            .child(format!(
                                "{}  ·  {}",
                                run.task_name,
                                crate::i18n::format_hms(run.duration_ms / 1000)
                            )),
                    )
                    .children((!run.summary.is_empty()).then(|| {
                        div()
                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                            .text_color(tokens.text_secondary)
                            .child(run.summary.clone())
                    })),
            );
        if let Some(id) = run.session_id.clone() {
            let actions = actions.clone();
            line = line.child(
                Button::new(SharedString::from(format!("sched-open-{}", run.id)))
                    .label(if chinese {
                        "打开会话"
                    } else {
                        "Open session"
                    })
                    .xsmall()
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &actions.open_scheduled_run {
                            cb(id.clone(), window, cx);
                        }
                    }),
            );
        }
        sched_card = sched_card.child(line);
    }

    sched_card
}

fn scheduled_task_form(
    locale: Locale,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let add_sched_actions = actions.clone();
    let form = settings_card(tokens)
        .child(
            settings_form_pair(tokens)
                .child(field(
                    "sched_new_name",
                    t(locale, TextKey::DisplayName),
                    &inputs.sched_name,
                    tokens,
                ))
                .child(field(
                    "sched_new_interval",
                    t(locale, TextKey::IntervalMinutesLabel),
                    &inputs.sched_interval,
                    tokens,
                )),
        )
        .child(field(
            "sched_new_prompt",
            t(locale, TextKey::TaskPromptLabel),
            &inputs.sched_prompt,
            tokens,
        ));

    let chinese = matches!(locale, Locale::ZhCn | Locale::ZhTw);
    form.child(
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(field(
                "sched_model",
                if chinese {
                    "模型（留空继承）"
                } else {
                    "Model (blank to inherit)"
                },
                &inputs.sched_model,
                tokens,
            ))
            .child(field(
                "sched_mode",
                if chinese {
                    "模式（留空继承）"
                } else {
                    "Mode (blank to inherit)"
                },
                &inputs.sched_mode,
                tokens,
            ))
            .child(field(
                "sched_permission",
                if chinese {
                    "审批权限（留空继承）"
                } else {
                    "Permission (blank to inherit)"
                },
                &inputs.sched_permission,
                tokens,
            )),
    )
    .child(
        div().w_full().flex().justify_end().pt(px(6.)).child(
            super::controls::form_action(Button::new("sched-add-btn"), tokens)
                .debug_selector(|| "scheduled-form-submit".into())
                .label(t(locale, TextKey::AddScheduledTask))
                .small()
                .primary()
                .when(
                    tokens.column_width < 440. * tokens.ui_font_scale.max(1.),
                    |b| b.w_full(),
                )
                .on_click(move |_, window, cx| {
                    call(&add_sched_actions.add_scheduled_task, window, cx)
                }),
        ),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_scheduled_page(
    locale: Locale,
    tasks: &[ScheduledTask],
    runs: &[quench_core::ScheduledRunRecord],
    create_open: bool,
    error: Option<&str>,
    toggle: Handler,
    inputs: &SettingsInputs,
    actions: SettingsActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let actions = Rc::new(actions);
    let description = match locale {
        Locale::ZhCn => "应用运行时，按计划自动执行 Agent 任务。",
        Locale::ZhTw => "應用程式執行時，按排程自動執行 Agent 任務。",
        _ => "Runs scheduled agent tasks while the app is open.",
    };
    let create = toggle.clone();
    div()
        .id("scheduled-page")
        .relative()
        .size_full()
        .child(
            div()
                .id("scheduled-page-body")
                .size_full()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(14.))
                .pl(px(28.))
                .pr(px(33.))
                .pt(px(12.))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(
                                    div()
                                        .text_size(tokens.ui_text(28.))
                                        .font_weight(FontWeight::BOLD)
                                        .child(t(locale, TextKey::ScheduledPageTitle)),
                                )
                                .child(
                                    div()
                                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                        .text_color(tokens.text_muted)
                                        .child(description),
                                ),
                        )
                        .child(
                            super::controls::form_action(
                                Button::new("scheduled-page-create"),
                                tokens,
                            )
                            .label(t(locale, TextKey::ScheduledPageCreate))
                            .small()
                            .primary()
                            .on_click(move |_, window, cx| create(window, cx)),
                        ),
                )
                .children((tasks.is_empty() && runs.is_empty()).then(|| {
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(7.))
                        .min_h(px(209.))
                        .w_full()
                        .rounded(px(18.))
                        .bg(tokens.tile)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(44.))
                                .rounded_full()
                                .mb(px(5.))
                                .bg(tokens.tile)
                                .child(Icons::clock(19., tokens.text_muted)),
                        )
                        .child(
                            Label::new(t(locale, TextKey::ScheduledPageEmpty))
                                .id("schedule-empty-label")
                                .text_size(tokens.ui_text(TEXT_UI_PX))
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(
                            div()
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.text_muted)
                                .child(description),
                        )
                }))
                .children(
                    (!tasks.is_empty() || !runs.is_empty()).then(|| {
                        render_scheduled_tasks(locale, tasks, runs, None, &actions, tokens)
                    }),
                )
                .relative()
                .pt(px(12.))
                .with_animation("scheduled-page-in", crate::motion::surface_in(), |el, p| {
                    el.top(px(crate::motion::slide_up(p, 6.0)))
                        .opacity(crate::motion::settle_opacity(p))
                }),
        )
        .children(create_open.then(|| {
            let close = toggle.clone();
            let dismiss = toggle.clone();
            let scrim = tokens.scrim;
            div()
                .id("scheduled-create-overlay")
                .absolute()
                .inset_0()
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                .flex()
                .items_center()
                .justify_center()
                .px(px(16.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| dismiss(window, cx))
                .child(
                    div()
                        .id("scheduled-create-sheet")
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .w_full()
                        .max_w(px(570.))
                        .p(px(14.))
                        .rounded(px(16.))
                        .bg(tokens.surface)
                        .shadow(tokens.shadow_popover())
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(tokens.ui_text(18.))
                                        .font_weight(FontWeight::BOLD)
                                        .child(t(locale, TextKey::ScheduledPageCreate)),
                                )
                                .child(
                                    Button::new("scheduled-create-close")
                                        .icon(Icons::close(14., tokens.text_secondary))
                                        .small()
                                        .ghost()
                                        .accessibility_label(t(locale, TextKey::PromptCancel))
                                        .on_click(move |_, window, cx| close(window, cx)),
                                ),
                        )
                        .children(error.map(|message| {
                            div()
                                .relative()
                                .text_color(tokens.status_error)
                                .child(message.to_owned())
                                .with_animation(
                                    "scheduled-create-err-in",
                                    crate::motion::pop_in(),
                                    |el, p| {
                                        el.top(px(crate::motion::slide_up(p, 3.0)))
                                            .opacity(crate::motion::settle_opacity(p))
                                    },
                                )
                        }))
                        .child(scheduled_task_form(locale, inputs, &actions, tokens))
                        .relative()
                        .with_animation(
                            "scheduled-create-sheet-in",
                            crate::motion::surface_in(),
                            |el, p| {
                                el.top(px(crate::motion::slide_up(p, 8.0)))
                                    .opacity(crate::motion::settle_opacity(p))
                            },
                        ),
                )
                .with_animation(
                    "scheduled-create-scrim-in",
                    crate::motion::pop_in(),
                    move |el, p| el.bg(scrim.opacity(crate::motion::fade(p))),
                )
        }))
}

fn render_lan_webui(
    locale: Locale,
    settings: &AppSettings,
    webui_status: Option<&WebUiStatus>,
    webui_error: Option<&str>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let allow_lan = settings.webui_allow_lan;
    let password_enabled = settings.webui_password_hash.is_some();
    let start_actions = actions.clone();
    let stop_actions = actions.clone();
    let lan_actions = actions.clone();
    let save_pw_actions = actions.clone();
    let clear_pw_actions = actions.clone();
    let copy_url_actions = actions.clone();
    let open_url_actions = actions.clone();
    let rotate_actions = actions.clone();
    let approve_actions = actions.clone();
    let revoke_actions = actions.clone();
    let mut webui_card = settings_card(tokens)
        .child(
            Label::new(t(locale, TextKey::LanWebUiTitle))
                .id("auto-webui-heading")
                .text_size(tokens.ui_text(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(form_row(
            t(locale, TextKey::WebUiAllowLan),
            Some(t(locale, TextKey::WebUiAllowLanHint).into()),
            div()
                .debug_selector(|| "webui-allow-lan-toggle".into())
                .flex_none()
                .child(
                    AnimatedSwitch::new("webui-allow-lan-toggle")
                        .accessibility_label(t(locale, TextKey::WebUiAllowLan))
                        .checked(allow_lan)
                        .on_change(move |checked, window, cx| {
                            if let Some(cb) = &lan_actions.toggle_webui_allow_lan {
                                cb(*checked, window, cx);
                            }
                        }),
                ),
            tokens,
            true,
        ))
        .child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(px(10.0))
                .child(field(
                    "auto_webui_port",
                    t(locale, TextKey::WebUiPortLabel),
                    &inputs.webui_port,
                    tokens,
                ))
                .child(if webui_status.is_some() {
                    super::controls::form_action(Button::new("webui-stop-btn"), tokens)
                        .debug_selector(|| "webui-stop-btn".into())
                        .label(t(locale, TextKey::StopWebUi))
                        .outline()
                        .on_click(move |_, window, cx| call(&stop_actions.stop_webui, window, cx))
                } else {
                    super::controls::form_action(Button::new("webui-start-btn"), tokens)
                        .debug_selector(|| "webui-start-btn".into())
                        .label(t(locale, TextKey::StartWebUi))
                        .primary()
                        .on_click(move |_, window, cx| call(&start_actions.start_webui, window, cx))
                }),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_end()
                        .gap(px(10.0))
                        .child(field(
                            "auto_webui_password",
                            t(locale, TextKey::WebUiPasswordLabel),
                            &inputs.webui_password,
                            tokens,
                        ))
                        .child(
                            super::controls::form_action(
                                Button::new("webui-save-password-btn"),
                                tokens,
                            )
                            .debug_selector(|| "webui-save-password-btn".into())
                            .label(t(locale, TextKey::WebUiPasswordSave))
                            .outline()
                            .on_click(move |_, window, cx| {
                                call(&save_pw_actions.save_webui_password, window, cx)
                            }),
                        )
                        .when(password_enabled, |row| {
                            row.child(
                                super::controls::form_action(
                                    Button::new("webui-clear-password-btn"),
                                    tokens,
                                )
                                .debug_selector(|| "webui-clear-password-btn".into())
                                .label(t(locale, TextKey::WebUiPasswordClear))
                                .ghost()
                                .on_click(move |_, window, cx| {
                                    call(&clear_pw_actions.clear_webui_password, window, cx)
                                }),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            Label::new(t(locale, TextKey::WebUiPasswordHint))
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted),
                        )
                        .when(password_enabled, |el| {
                            el.child(
                                Label::new(t(locale, TextKey::WebUiPasswordSetBadge))
                                    .id("webui-password-set-badge")
                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                    .text_color(tokens.status_ok),
                            )
                        }),
                ),
        );
    if let Some(status) = webui_status {
        let url_copy = status.url.clone();
        let url_open = status.url.clone();
        let on_rotate = rotate_actions.rotate_webui_code.clone().map(|cb| {
            Rc::new(move |window: &mut Window, cx: &mut App| cb(window, cx))
                as crate::views::settings_management::RotateCodeHandler
        });
        let on_toggle_approve = approve_actions.toggle_webui_device_approve.clone();
        let on_revoke = revoke_actions.revoke_webui_device.clone();
        webui_card = webui_card.child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .p(px(8.0))
                .rounded(px(ITEM_RADIUS))
                .bg(tokens.surface_deep)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id("webui-pairing-url")
                                .flex_1()
                                .min_w_0()
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .text_color(tokens.status_ok)
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(status.url.clone()),
                        )
                        .child(
                            super::controls::form_action(Button::new("webui-open-url"), tokens)
                                .label(t(locale, TextKey::WebUiOpenLocal))
                                .outline()
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &open_url_actions.open_webui_url {
                                        cb(url_open.clone(), window, cx);
                                    }
                                }),
                        )
                        .child(
                            super::controls::form_action(Button::new("webui-copy-url"), tokens)
                                .label(t(locale, TextKey::CopyPairingUrl))
                                .outline()
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &copy_url_actions.copy_webui_url {
                                        cb(url_copy.clone(), window, cx);
                                    }
                                }),
                        ),
                )
                .child(
                    crate::views::settings_management::render_webui_qr_and_devices(
                        locale,
                        status,
                        on_rotate,
                        on_toggle_approve,
                        on_revoke,
                        tokens,
                    ),
                ),
        );
    }
    if let Some(err) = webui_error {
        webui_card = webui_card.child(
            Label::new(SharedString::from(err.to_string()))
                .id("webui-feedback-error")
                .relative()
                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                .text_color(tokens.status_error)
                .with_animation("webui-err-in", crate::motion::pop_in(), |el, p| {
                    el.top(px(crate::motion::slide_up(p, 3.0)))
                        .opacity(crate::motion::settle_opacity(p))
                }),
        );
    }

    webui_card
}

fn appearance_control(
    id: &'static str,
    caption: &str,
    selected: impl Into<SharedString>,
    tokens: &ThemeTokens,
) -> Button {
    let selected = selected.into();
    let button = Button::new(id)
        .small()
        .ghost()
        .tab_stop(true)
        .accessibility_label(SharedString::from(format!("{caption}: {selected}")))
        .min_w(px(78.))
        .max_w(px((tokens.column_width - 24.).clamp(80., 224.)));
    field_chrome(button, tokens).child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .min_w(px(0.))
            .gap(px(7.))
            .child(
                div()
                    .min_w(px(0.))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(selected),
            )
            .child(Icons::chevron_down(11., tokens.text_muted)),
    )
}

fn interface_row(
    label: &'static str,
    control: impl IntoElement,
    tokens: &ThemeTokens,
) -> gpui_kit::Div {
    form_row_at(label, None, control, tokens, 350.)
}

fn type_scale_preset_label(locale: Locale, index: usize) -> &'static str {
    match locale {
        Locale::ZhCn => ["紧凑", "标准", "舒适", "特大"][index],
        Locale::ZhTw => ["緊湊", "標準", "舒適", "特大"][index],
        _ => [
            t(locale, TextKey::FontCompact),
            t(locale, TextKey::FontDefault),
            t(locale, TextKey::FontComfortable),
            "XL",
        ][index],
    }
}

fn legacy_font_size_label(locale: Locale, scale: FontScale) -> &'static str {
    t(
        locale,
        match scale {
            FontScale::Compact => TextKey::FontCompact,
            FontScale::Default => TextKey::FontDefault,
            FontScale::Comfortable => TextKey::FontComfortable,
        },
    )
}

/// Settings-owned native slider state; persistence keeps using the existing
/// handlers for each setting. The control never changes the UI-wide font.
struct AppearanceScaleSlider {
    slider: Entity<SliderState>,
    focus: FocusHandle,
    persisted_scale: Option<f32>,
    action: Option<NumericFontScaleHandler>,
    _subscription: Subscription,
}

impl AppearanceScaleSlider {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let slider = cx.new(|_| {
            SliderState::new()
                .min(quench_core::settings::TYPE_SCALE_MIN)
                .max(quench_core::settings::TYPE_SCALE_MAX)
                .step(quench_core::settings::TYPE_SCALE_STEP)
        });
        let subscription = cx.subscribe_in(
            &slider,
            window,
            |this: &mut Self, _, event: &SliderEvent, window, cx| {
                if let SliderEvent::Release(SliderValue::Single(value)) = event
                    && value.is_finite()
                    && let Some(callback) = &this.action
                {
                    callback(
                        quench_core::settings::normalize_type_scale(*value),
                        window,
                        cx,
                    );
                }
            },
        );
        Self {
            slider,
            focus: cx.focus_handle(),
            persisted_scale: None,
            action: None,
            _subscription: subscription,
        }
    }
}

#[derive(IntoElement)]
struct FontScaleControl {
    id: &'static str,
    caption: &'static str,
    locale: Locale,
    selected: f32,
    state: Entity<AppearanceScaleSlider>,
    action: Option<NumericFontScaleHandler>,
    tokens: ThemeTokens,
}

impl RenderOnce for FontScaleControl {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            caption,
            locale,
            selected,
            state,
            action,
            tokens,
        } = self;
        let (slider, focus) = state.update(cx, |state, cx| {
            state.action = action.clone();
            if state.persisted_scale != Some(selected) {
                state.persisted_scale = Some(selected);
                state
                    .slider
                    .update(cx, |slider, cx| slider.set_value(selected, window, cx));
            }
            (state.slider.clone(), state.focus.clone())
        });

        let position = slider.read(cx).percentage().end;
        let muted = tokens.text_secondary;
        let presets = segment_track(&tokens).w_full().children(
            quench_core::settings::TYPE_SCALE_PRESETS
                .into_iter()
                .enumerate()
                .map(|(index, scale)| {
                    let active = (scale - selected).abs() < 0.0001;
                    let label = type_scale_preset_label(locale, index);
                    let callback = action.clone();
                    segment_button(
                        Button::new(SharedString::from(format!("{id}-{index}"))),
                        active,
                        &tokens,
                    )
                    .tab_stop(true)
                    .tooltip(label)
                    .px(px(4.))
                    .flex_1()
                    .min_w_0()
                    .accessibility_label(SharedString::from(format!("{caption}：{label}")))
                    .child(
                        div()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(if active { tokens.text_primary } else { muted })
                            .child(label),
                    )
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &callback {
                            cb(scale, window, cx);
                        }
                    })
                }),
        );

        div()
            .w(px(
                (264. * tokens.ui_font_scale.max(1.)).min((tokens.column_width - 48.).max(80.))
            ))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(presets)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .h(px(tokens.form_control_height()))
                    .child(
                        div().flex_1().min_w(px(0.)).child(
                            Slider::new(&slider)
                                .horizontal()
                                .track_focus(&focus)
                                .accessibility_label(caption)
                                .w_full()
                                .child(slider_track(&slider, position, &tokens)),
                        ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(32. * tokens.ui_font_scale.max(1.)))
                            .text_right()
                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                            .text_color(muted)
                            .child(format!("{}%", (selected * 100.).round() as u32)),
                    ),
            )
    }
}

fn theme_label(locale: Locale, mode: UiThemeMode) -> &'static str {
    match mode {
        UiThemeMode::TemperedSteelDark => t(locale, TextKey::TemperedSteelDarkName),
        UiThemeMode::TemperedSteelLight => t(locale, TextKey::TemperedSteelLightName),
        UiThemeMode::PureBlack => t(locale, TextKey::PureBlackName),
        UiThemeMode::PureWhite => t(locale, TextKey::PureWhiteName),
        UiThemeMode::MistLight => match locale {
            Locale::ZhCn => "雾白",
            Locale::ZhTw => "霧白",
            _ => mode.label(),
        },
        UiThemeMode::MistDark => match locale {
            Locale::ZhCn => "夜雾",
            Locale::ZhTw => "夜霧",
            _ => mode.label(),
        },
        _ => mode.label(),
    }
}

fn steel_theme_label(locale: Locale, mode: UiThemeMode) -> &'static str {
    match (locale, mode) {
        (Locale::ZhCn | Locale::ZhTw, UiThemeMode::TemperedSteelDark) => "Quench深色",
        (Locale::ZhCn | Locale::ZhTw, UiThemeMode::TemperedSteelLight) => "Quench浅色",
        (Locale::ZhCn, UiThemeMode::PureBlack) => "纯黑",
        (Locale::ZhTw, UiThemeMode::PureBlack) => "純黑",
        (Locale::ZhCn | Locale::ZhTw, UiThemeMode::WarmDark) => "暖炭黑",
        (Locale::ZhCn, UiThemeMode::PureWhite) => "纯白",
        (Locale::ZhTw, UiThemeMode::PureWhite) => "純白",
        (_, UiThemeMode::TemperedSteelDark) => "Quench Dark",
        (_, UiThemeMode::TemperedSteelLight) => "Quench Light",
        (_, UiThemeMode::WarmDark) => "Warm Charcoal",
        (_, UiThemeMode::OneDark) => "One Dark",
        _ => theme_label(locale, mode),
    }
}

fn steel_theme_desc(locale: Locale, mode: UiThemeMode) -> &'static str {
    match (locale, mode) {
        (Locale::ZhCn | Locale::ZhTw, UiThemeMode::TemperedSteelDark) => {
            "淬钢 · 热橙只给运行与审批，钢蓝作焦点"
        }
        (Locale::ZhCn | Locale::ZhTw, UiThemeMode::TemperedSteelLight) => {
            "宣纸钢蓝 · 日光下不刺眼的浅色"
        }
        (Locale::ZhCn | Locale::ZhTw, UiThemeMode::TokyoNight) => "霓虹夜蓝 · 冷光与粉紫的平衡",
        (Locale::ZhCn | Locale::ZhTw, UiThemeMode::Nord) => "北欧霜 · 低饱和的极地冷灰",
        (Locale::ZhCn | Locale::ZhTw, UiThemeMode::CatppuccinMocha) => "奶咖紫 · 柔和的薰衣草夜色",
        (Locale::ZhCn | Locale::ZhTw, UiThemeMode::PureBlack) => "OLED 纯黑 · 极致对比与留白",
        (Locale::ZhCn | Locale::ZhTw, UiThemeMode::WarmDark) => "陶土暖灰 · 炉火旁的纸与炭",
        (Locale::ZhCn | Locale::ZhTw, UiThemeMode::GruvboxDark) => "暖炉灰 · 复古终端的琥珀光",
        (Locale::ZhCn | Locale::ZhTw, UiThemeMode::EverforestDark) => "森野 · 苔绿与雾的低对比",
        (Locale::ZhCn | Locale::ZhTw, UiThemeMode::OneDark) => "原子蓝灰 · 经典编辑器夜色",
        (Locale::ZhCn | Locale::ZhTw, UiThemeMode::CatppuccinLatte) => "奶咖浅 · 薰衣草味的白天",
        (Locale::ZhCn | Locale::ZhTw, UiThemeMode::PureWhite) => "极简白 · 只剩内容与留白",
        _ => mode.description(),
    }
}

fn mini_theme_mockup(
    palette: crate::theme::PaletteHex,
    steel: bool,
    height: f32,
) -> impl IntoElement {
    div()
        .flex()
        .w_full()
        .h(px(height))
        .rounded(px(10.))
        .overflow_hidden()
        .border_1()
        .border_color(rgb(palette.border))
        .child(
            div()
                .h_full()
                .w(gpui_kit::relative(0.32))
                .flex_none()
                .bg(rgb(palette.sidebar))
                .border_r_1()
                .border_color(rgb(palette.border))
                .flex()
                .flex_col()
                .gap(px(5.))
                .px(px(7.))
                .py(px(8.))
                .child(
                    div()
                        .w(gpui_kit::relative(0.84))
                        .h(px(if steel { 8. } else { 5. }))
                        .rounded(px(if steel { 3. } else { 999. }))
                        .bg(rgb(palette.accent)),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .when(steel, |r| {
                            r.child(
                                div()
                                    .flex_none()
                                    .w(px(2.5))
                                    .h(px(7.))
                                    .rounded_full()
                                    .bg(rgb(palette.accent)),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .h(px(5.))
                                .rounded_full()
                                .bg(rgb(palette.active)),
                        ),
                )
                .child(
                    div()
                        .w(gpui_kit::relative(0.86))
                        .h(px(5.))
                        .rounded_full()
                        .bg(rgb(palette.hover)),
                )
                .child(
                    div()
                        .w(gpui_kit::relative(0.62))
                        .h(px(5.))
                        .rounded_full()
                        .bg(rgb(palette.hover)),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(rgb(palette.canvas))
                .flex()
                .flex_col()
                .gap(px(6.))
                .p(px(8.))
                .child(
                    div()
                        .self_end()
                        .w(gpui_kit::relative(0.58))
                        .h(px(13.))
                        .rounded(px(6.))
                        .when(steel, |b| b.rounded_br(px(2.)))
                        .bg(rgb(palette.user_bubble))
                        .border_1()
                        .border_color(rgb(palette.border)),
                )
                .child(
                    div()
                        .w(gpui_kit::relative(0.86))
                        .h(px(5.))
                        .rounded_full()
                        .bg(rgb(palette.text_secondary)),
                )
                .when(steel, |main| {
                    main.child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .h(px(18.))
                            .px(px(5.))
                            .rounded(px(6.))
                            .bg(rgb(palette.surface))
                            .border(px(1.5))
                            .border_color(rgb(palette.accent))
                            .child(
                                div()
                                    .flex_1()
                                    .h(px(4.5))
                                    .rounded_full()
                                    .bg(rgb(palette.text_muted)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(22.))
                                    .h(px(9.))
                                    .rounded(px(3.5))
                                    .bg(rgb(palette.accent)),
                            ),
                    )
                    .child(
                        div()
                            .mt_auto()
                            .w(gpui_kit::relative(0.50))
                            .h(px(5.))
                            .rounded_full()
                            .bg(rgb(palette.diff_add_fg)),
                    )
                })
                .when(!steel, |main| {
                    main.child(
                        div()
                            .w(gpui_kit::relative(0.60))
                            .h(px(5.))
                            .rounded_full()
                            .bg(rgb(palette.border)),
                    )
                    .child(
                        div()
                            .mt_auto()
                            .w_full()
                            .h(px(13.))
                            .flex()
                            .items_center()
                            .justify_end()
                            .pr(px(4.))
                            .rounded(px(999.))
                            .bg(rgb(palette.surface))
                            .border_1()
                            .border_color(rgb(palette.border))
                            .child(div().size(px(6.)).rounded_full().bg(rgb(palette.accent))),
                    )
                }),
        )
}

fn render_appearance_tab(
    locale: Locale,
    (theme_mode, language_setting, font_scale): (UiThemeMode, LanguageSetting, FontScale),
    settings: &AppSettings,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let pickers = &inputs.appearance_pickers;
    let theme_action = actions.set_theme.clone();
    let theme_caption = t(locale, TextKey::ThemePaletteSection);
    let active_style = tokens.style;
    let active_modes: &[UiThemeMode] = if active_style.is_steel() {
        &UiThemeMode::STEEL_ALL
    } else if active_style.is_mist() {
        &UiThemeMode::MIST_ALL
    } else {
        &UiThemeMode::CLASSIC_ALL
    };
    let active_theme_label = if active_style.is_steel() {
        steel_theme_label(locale, theme_mode)
    } else {
        theme_label(locale, theme_mode)
    };
    let theme = pickers.theme.attach(
        appearance_control(
            "settings-theme-select",
            theme_caption,
            active_theme_label,
            tokens,
        ),
        move |mut menu, _, _| {
            for &mode in active_modes {
                let callback = theme_action.clone();
                let label = if active_style.is_steel() {
                    steel_theme_label(locale, mode)
                } else {
                    theme_label(locale, mode)
                };
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .checked(mode == theme_mode)
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &callback {
                                cb(mode, window, cx);
                            }
                        }),
                );
            }
            menu
        },
    );

    let language_action = actions.set_language.clone();
    let detected = detect_system_locale();
    let language_caption = t(locale, TextKey::LanguageSection);
    let language_value = match language_setting {
        LanguageSetting::Auto => fmt_follow_system(locale, detected),
        LanguageSetting::Fixed(selected) => selected.native_name().to_owned(),
    };
    let language = pickers.language.attach(
        appearance_control(
            "settings-language-select",
            language_caption,
            language_value,
            tokens,
        ),
        move |mut menu, _, _| {
            let set_auto = language_action.clone();
            menu = menu
                .item(
                    PopupMenuItem::new(fmt_follow_system(locale, detected))
                        .checked(language_setting == LanguageSetting::Auto)
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &set_auto {
                                cb(LanguageSetting::Auto, window, cx);
                            }
                        }),
                )
                .separator();
            for loc in ALL_LOCALES {
                let callback = language_action.clone();
                menu = menu.item(
                    PopupMenuItem::new(loc.native_name())
                        .checked(language_setting == LanguageSetting::Fixed(loc))
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &callback {
                                cb(LanguageSetting::Fixed(loc), window, cx);
                            }
                        }),
                );
            }
            menu
        },
    );

    let scale = AppearanceTypography::from_settings(settings);
    let ui_caption = t(locale, TextKey::SettingsInterfaceTextSize);
    let ui_control = FontScaleControl {
        id: "settings-ui-size",
        caption: ui_caption,
        locale,
        selected: scale.interface,
        state: inputs.ui_scale_slider.clone(),
        action: actions.set_ui_type_scale.clone(),
        tokens: tokens.clone(),
    };
    let reply_caption = t(locale, TextKey::SettingsReplySize);
    let reply = FontScaleControl {
        id: "settings-reply-size",
        caption: reply_caption,
        locale,
        selected: scale.reply,
        state: inputs.reply_scale_slider.clone(),
        action: actions.set_reply_type_scale.clone(),
        tokens: tokens.clone(),
    };
    // Keep the old independent Quench prompt setting, rather than silently
    // migrating its value into a global interface change.
    let prompt_caption = t(locale, TextKey::SettingsPromptTextSize);
    let prompt_inherit = match locale {
        Locale::ZhCn => "跟随回复字号",
        Locale::ZhTw => "跟隨回覆字級",
        _ => "Follow reply size",
    };
    let prompt_explicit = settings.font_scale.is_some();
    let set_prompt = actions.set_font_scale.clone();
    let clear_prompt = actions.inherit_prompt_scale.clone();
    let prompt_picker = pickers.prompt_message_size.attach(
        appearance_control(
            "settings-legacy-prompt-size",
            prompt_caption,
            if prompt_explicit {
                legacy_font_size_label(locale, font_scale)
            } else {
                prompt_inherit
            },
            tokens,
        ),
        move |menu, _, _| {
            let clear_prompt = clear_prompt.clone();
            let mut menu = menu.item(
                PopupMenuItem::new(prompt_inherit)
                    .checked(!prompt_explicit)
                    .on_click(move |_, window, cx| call(&clear_prompt, window, cx)),
            );
            for choice in [
                FontScale::Compact,
                FontScale::Default,
                FontScale::Comfortable,
            ] {
                let change = set_prompt.clone();
                menu = menu.item(
                    PopupMenuItem::new(legacy_font_size_label(locale, choice))
                        .checked(prompt_explicit && choice == font_scale)
                        .on_click(move |_, window, cx| {
                            if let Some(callback) = &change {
                                callback(choice, window, cx);
                            }
                        }),
                );
            }
            menu
        },
    );
    let family_picker = |picker: &AppearancePicker,
                         id,
                         label,
                         selected: Option<String>,
                         action: Option<ProfileHandler>| {
        let caption = t(locale, label);
        let default_font = t(locale, TextKey::FontDefault);
        let selected = selected.unwrap_or_default();
        let fonts = inputs.installed_fonts.clone();
        let control = picker.attach(
            appearance_control(
                id,
                caption,
                if selected.is_empty() {
                    default_font.to_owned()
                } else {
                    selected.clone()
                },
                tokens,
            ),
            move |mut menu, _, _| {
                for family in std::iter::once("").chain(fonts.iter().map(String::as_str)) {
                    let value = family.to_owned();
                    let cb = action.clone();
                    menu = menu.item(
                        PopupMenuItem::new(if family.is_empty() {
                            default_font.to_owned()
                        } else {
                            value.clone()
                        })
                        .checked(selected == value)
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &cb {
                                cb(value.clone(), window, cx);
                            }
                        }),
                    );
                }
                menu
            },
        );
        actions
            .focus
            .mark(interface_row(caption, control, tokens), &[label], tokens)
    };
    let current_count = settings.recent_session_page_size();
    let recent_caption = t(locale, TextKey::SettingsSidebarRecentCount);
    let change_count = actions.set_sidebar_page_size.clone();
    let recent_picker = pickers.sidebar_count.attach(
        appearance_control(
            "settings-sidebar-page-size",
            recent_caption,
            current_count.to_string(),
            tokens,
        ),
        move |mut menu, _, _| {
            for count in [5_u8, 10, 15, 20, 30, 50] {
                let change = change_count.clone();
                menu = menu.item(
                    PopupMenuItem::new(count.to_string())
                        .checked(usize::from(count) == current_count)
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &change {
                                cb(count, window, cx);
                            }
                        }),
                );
            }
            menu
        },
    );
    // Top-level interface style switcher: Claude Code shell (18 themes) vs Tempered Steel v5 shell (12 prototype themes).
    let style_heading = match locale {
        Locale::ZhCn => "界面风格",
        Locale::ZhTw => "介面風格",
        _ => "Interface style",
    };
    let classic_title = match locale {
        Locale::ZhCn => "Claude Code 风格",
        Locale::ZhTw => "Claude Code 風格",
        _ => "Claude Code Style",
    };
    let classic_desc = match locale {
        Locale::ZhCn => "原始布局 · 18 套经典配色",
        Locale::ZhTw => "原始佈局 · 18 套經典配色",
        _ => "Original layout · 18 classic palettes",
    };
    let steel_title = match locale {
        Locale::ZhCn => "淬钢原型风格",
        Locale::ZhTw => "淬鋼原型風格",
        _ => "Tempered Steel Style",
    };
    let steel_desc = match locale {
        Locale::ZhCn => "原型 v5 独立界面 · 12 套主题",
        Locale::ZhTw => "原型 v5 獨立介面 · 12 套主題",
        _ => "Prototype v5 shell · 12 themes",
    };
    let mist_title = match locale {
        Locale::ZhCn => "雾白风格",
        Locale::ZhTw => "霧白風格",
        _ => "Mist Style",
    };
    let mist_desc = match locale {
        Locale::ZhCn => "悬浮面板 · 浅色与深色",
        Locale::ZhTw => "懸浮面板 · 淺色與深色",
        _ => "Floating panes · light and dark",
    };
    let style_card = |style: UiStyle,
                      title: &'static str,
                      desc: &'static str,
                      preview_hex: crate::theme::PaletteHex,
                      id: &'static str| {
        let selected = active_style == style;
        let cb = actions.set_ui_style.clone();
        Button::new(id)
            .ghost()
            .tab_stop(true)
            .flex_1()
            .min_w_0()
            .h_auto()
            .p(px(10.))
            .rounded(px(12.))
            .border(px(if selected { 1.5 } else { 1.0 }))
            .border_color(if selected {
                tokens.accent
            } else {
                tokens.border
            })
            .bg(if selected && !tokens.is_steel() {
                tokens.accent_tint
            } else {
                tokens.surface_deep
            })
            .selected(selected)
            .accessibility_label(title)
            .debug_selector(move || id.into())
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    // Stacked cards drop the preview so the palettes stay reachable without scrolling.
                    .when(tokens.column_width >= 430., |card| {
                        card.child(mini_theme_mockup(preview_hex, style.is_steel(), 84.))
                    })
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .items_start()
                                    .gap(px(1.))
                                    .child(
                                        div()
                                            .text_size(tokens.ui_text(TEXT_UI_PX))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(tokens.text_primary)
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                            .text_color(tokens.text_muted)
                                            .child(desc),
                                    ),
                            )
                            .when(selected, |row| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .size(px(18.))
                                        .rounded_full()
                                        .bg(tokens.accent)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(Icons::check(11., tokens.accent_fg)),
                                )
                            }),
                    ),
            )
            .on_click(move |_, window, cx| {
                if let Some(cb) = &cb {
                    cb(style, window, cx);
                }
            })
    };
    let ui_style_card = div()
        .flex()
        .flex_col()
        .w_full()
        .gap(px(8.))
        .px(px(6.))
        .py(px(7.))
        .child(
            div()
                .text_size(tokens.ui_text(TEXT_UI_PX))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tokens.text_primary)
                .child(style_heading),
        )
        .child(
            div()
                .w_full()
                .flex()
                .when(tokens.column_width < 430., |row| row.flex_col())
                .gap(px(10.))
                .child(style_card(
                    UiStyle::Classic,
                    classic_title,
                    classic_desc,
                    crate::theme::palette_hex(UiThemeMode::PiDark),
                    "settings-ui-style-classic",
                ))
                .child(style_card(
                    UiStyle::TemperedSteel,
                    steel_title,
                    steel_desc,
                    crate::theme::steel_palette_hex(UiThemeMode::TemperedSteelDark),
                    "settings-ui-style-steel",
                ))
                .child(style_card(
                    UiStyle::Mist,
                    mist_title,
                    mist_desc,
                    crate::theme::palette_hex(UiThemeMode::MistLight),
                    "settings-ui-style-mist",
                )),
        )
        .border_b_1()
        .border_color(if tokens.is_steel() {
            tokens.border
        } else {
            tokens.border_subtle
        });

    // A real palette sample shows the rail, transcript and accent together.
    // The picker retains native keyboard access even on a narrow layout.
    let palette = crate::theme::palette_hex_for_style(active_style, theme_mode);
    let sample = div()
        .flex()
        .flex_none()
        .w(px(104.))
        .h(px(58.))
        .child(mini_theme_mockup(palette, false, 58.));
    let theme_swatches = if active_style.is_steel() {
        // Prototype v5 full theme mockup cards (12 dedicated themes).
        // Use the Settings pane width (not `tokens.column_width` which tracks the chat column).
        let cols = if tokens.column_width >= 480. { 3 } else { 2 };
        let mut grid = div()
            .debug_selector(|| "settings-palette-tray".into())
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(10.));
        let mut row = div().w_full().min_w_0().flex().gap(px(10.));
        let mut count_in_row = 0usize;
        for (idx, mode) in UiThemeMode::STEEL_ALL.into_iter().enumerate() {
            let chosen = mode == theme_mode;
            let ink = crate::theme::steel_palette_hex(mode);
            let cb = actions.set_theme.clone();
            let caption = steel_theme_label(locale, mode);
            let desc = steel_theme_desc(locale, mode);
            if count_in_row == cols {
                grid = grid.child(row);
                row = div().w_full().min_w_0().flex().gap(px(10.));
                count_in_row = 0;
            }
            count_in_row += 1;
            row = row.child(
                Button::new(("settings-steel-card", idx))
                    .ghost()
                    .tab_stop(true)
                    .selected(chosen)
                    .accessibility_label(caption)
                    .debug_selector(move || format!("settings-theme-choice-{idx}"))
                    .flex_1()
                    .min_w_0()
                    .h_auto()
                    .p(px(11.))
                    .rounded(px(14.))
                    .border(px(if chosen { 2.0 } else { 1.0 }))
                    .border_color(if chosen { tokens.accent } else { tokens.border })
                    .bg(tokens.surface_deep)
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(7.))
                            .child(mini_theme_mockup(ink, true, 96.))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(tokens.text_primary)
                                            .child(caption),
                                    )
                                    .when(chosen, |r| r.child(Icons::check(12., tokens.accent))),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted)
                                    .child(desc),
                            ),
                    )
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &cb {
                            cb(mode, window, cx);
                        }
                    }),
            );
        }
        while count_in_row < cols {
            row = row.child(div().flex_1().min_w_0());
            count_in_row += 1;
        }
        grid.child(row)
    } else {
        // Symmetrical rows: 18 Claude Code themes pack cleanly into 9x2, 6x3, 3x6, 2x9, or 1x18.
        let tile_width = 34. * tokens.ui_font_scale.max(1.);
        let outer = if tokens.column_width < 400. {
            12.
        } else {
            FORM_CARD_PADDING
        };
        let usable_width = (tokens.column_width - 2. * outer - 16.).max(0.);
        let columns = [9, 6, 3, 2, 1]
            .into_iter()
            .find(|&n| tile_width * n as f32 + 6. * (n - 1) as f32 <= usable_width)
            .unwrap_or(1);
        let mut theme_swatches = div()
            .debug_selector(|| "settings-palette-tray".into())
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(6.));
        let palette_row = || div().w_full().min_w_0().flex().gap(px(6.));
        let mut row = palette_row();
        for (idx, mode) in active_modes.iter().copied().enumerate() {
            let chosen = mode == theme_mode;
            let ink = crate::theme::palette_hex(mode);
            let cb = actions.set_theme.clone();
            let caption = theme_label(locale, mode);
            if idx > 0 && idx % columns == 0 {
                theme_swatches = theme_swatches.child(row);
                row = palette_row();
            }
            row = row.child(
                Button::new(("settings-theme-swatch", idx))
                    .ghost()
                    .xsmall()
                    .tab_stop(true)
                    .selected(chosen)
                    .accessibility_label(caption)
                    .debug_selector(move || format!("settings-theme-choice-{idx}"))
                    .tooltip(caption)
                    .w(px(34. * tokens.ui_font_scale.max(1.)))
                    .h(px(32. * tokens.ui_font_scale.max(1.)))
                    .p(px(2.5))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if chosen {
                        tokens.accent
                    } else {
                        tokens.border_subtle.opacity(0.85)
                    })
                    .bg(if chosen {
                        tokens.accent_tint
                    } else {
                        tokens.surface
                    })
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .w(px(26. * tokens.ui_font_scale.max(1.)))
                            .h(px(24. * tokens.ui_font_scale.max(1.)))
                            .rounded(px(5.))
                            .overflow_hidden()
                            .bg(rgb(ink.canvas))
                            .border_1()
                            .border_color(rgb(ink.border))
                            .child(div().w(px(8.)).h_full().bg(rgb(ink.sidebar)))
                            .child(
                                div()
                                    .flex_1()
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        div()
                                            .size(px(11.))
                                            .rounded_full()
                                            .bg(rgb(ink.accent))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .when(chosen, |dot| {
                                                dot.child(Icons::check(
                                                    8.,
                                                    rgb(ink.accent_fg).into(),
                                                ))
                                            }),
                                    ),
                            ),
                    )
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &cb {
                            cb(mode, window, cx);
                        }
                    }),
            );
        }
        theme_swatches.child(row)
    };
    let theme_card = div()
        .flex()
        .flex_col()
        .w_full()
        .gap(px(8.))
        .px(px(6.))
        .py(px(7.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .when(
                    tokens.column_width > 395. && !active_style.is_steel(),
                    |row| row.child(sample),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_size(tokens.ui_text(TEXT_UI_PX))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary)
                        .child(theme_caption),
                )
                .child(theme),
        )
        .child(theme_swatches)
        .border_b_1()
        .border_color(if tokens.is_steel() {
            tokens.border
        } else {
            tokens.border_subtle
        });
    div()
        .flex()
        .flex_col()
        .gap(px(16.))
        .child(
            settings_section(tokens)
                .child(settings_heading(locale, TextKey::SettingsInterface, tokens))
                .child(ui_style_card)
                .child(
                    actions
                        .focus
                        .mark(theme_card, &[TextKey::ThemePaletteSection], tokens),
                )
                .child(actions.focus.mark(
                    interface_row(language_caption, language, tokens),
                    &[TextKey::LanguageSection],
                    tokens,
                ))
                .child(family_picker(
                    &pickers.ui_font_family,
                    "settings-ui-font-family",
                    TextKey::SettingsInterfaceFont,
                    settings.ui_font_family.clone(),
                    actions.set_ui_font.clone(),
                ))
                .child(family_picker(
                    &pickers.reply_font_family,
                    "settings-reply-font-family",
                    TextKey::SettingsReplyFontFamily,
                    settings.reply_font_family.clone(),
                    actions.set_reply_font_family.clone(),
                ))
                .child(family_picker(
                    &pickers.code_font_family,
                    "settings-code-font-family",
                    TextKey::SettingsCodeFontFamily,
                    settings.code_font_family.clone(),
                    actions.set_code_font_family.clone(),
                ))
                .child(actions.focus.mark(
                    settings_row(ui_caption, None, ui_control, tokens).min_h(px(
                        if tokens.column_width < 500. {
                            105.
                        } else {
                            84.
                        },
                    )),
                    &[TextKey::SettingsInterfaceTextSize, TextKey::FontSizeSection],
                    tokens,
                ))
                .child(actions.focus.mark(
                    settings_row(reply_caption, None, reply, tokens).min_h(px(
                        if tokens.column_width < 500. {
                            105.
                        } else {
                            84.
                        },
                    )),
                    &[TextKey::SettingsReplySize],
                    tokens,
                )),
        )
        .child(
            settings_section(tokens)
                .child(settings_heading(locale, TextKey::SettingsSidebar, tokens))
                .child(preference_row(
                    locale,
                    TextKey::SettingsSidebarIndicators,
                    None,
                    settings.sidebar_running_indicators.unwrap_or(true),
                    Preference::SidebarRunningIndicators,
                    actions,
                    tokens,
                ))
                .child(preference_row(
                    locale,
                    TextKey::SettingsSidebarTimestamps,
                    None,
                    settings.sidebar_session_timestamps.unwrap_or(false),
                    Preference::SidebarSessionTimestamps,
                    actions,
                    tokens,
                ))
                .child(actions.focus.mark(
                    settings_row(recent_caption, None, recent_picker, tokens),
                    &[TextKey::SettingsSidebarRecentCount],
                    tokens,
                )),
        )
        .child(
            settings_section(tokens)
                .child(settings_heading(
                    locale,
                    TextKey::SettingsSidebarModules,
                    tokens,
                ))
                .child(preference_row(
                    locale,
                    sidebar_module_label(SidebarModule::Version),
                    None,
                    settings.sidebar_module_enabled(SidebarModule::Version),
                    Preference::SidebarModule(SidebarModule::Version),
                    actions,
                    tokens,
                ))
                .child(
                    actions.focus.mark(
                        div().child(
                            Button::new("settings-reset-sidebar-modules")
                                .small()
                                .ghost()
                                .tab_stop(true)
                                .label(t(locale, TextKey::SettingsSidebarModuleReset))
                                .on_click({
                                    let reset = actions.reset_sidebar_modules.clone();
                                    move |_, window, cx| {
                                        if let Some(reset) = &reset {
                                            reset(window, cx);
                                        }
                                    }
                                }),
                        ),
                        &[TextKey::SettingsSidebarModuleReset],
                        tokens,
                    ),
                ),
        )
        .child(
            settings_section(tokens)
                .child(
                    div()
                        .mb(px(4.))
                        .line_height(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(tokens.ui_text(TEXT_UI_PX))
                        .text_color(tokens.text_primary)
                        .child("Quench"),
                )
                .child(actions.focus.mark(
                    interface_row(prompt_caption, prompt_picker, tokens),
                    &[TextKey::SettingsPromptTextSize],
                    tokens,
                )),
        )
}

fn sidebar_module_label(module: SidebarModule) -> TextKey {
    match module {
        SidebarModule::NewTask => TextKey::SettingsSidebarModuleNewTask,
        SidebarModule::Scheduled => TextKey::SettingsSidebarModuleScheduled,
        SidebarModule::Pinned => TextKey::SettingsSidebarModulePinned,
        SidebarModule::Recent => TextKey::SettingsSidebarModuleRecent,
        SidebarModule::RecentSort => TextKey::SettingsSidebarModuleRecentSort,
        SidebarModule::RecentNew => TextKey::SettingsSidebarModuleRecentNew,
        SidebarModule::Projects => TextKey::SettingsSidebarModuleProjects,
        SidebarModule::ProjectsAdd => TextKey::SettingsSidebarModuleProjectsAdd,
        SidebarModule::ProjectNew => TextKey::SettingsSidebarModuleProjectNew,
        SidebarModule::Version => TextKey::SettingsSidebarModuleVersion,
    }
}

fn conversation_choice_row(
    locale: Locale,
    label: (TextKey, Option<TextKey>),
    choices: [(TextKey, bool); 2],
    state: (bool, bool),
    setting: Preference,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    use gpui_kit::component::Selectable as _;
    let (title, help) = label;

    let mut control = segment_track(tokens).flex_none();
    for (label, value) in choices {
        let change = actions.set_preference.clone();
        let selected = state.0 == value;
        control = control.child(
            segment_button(
                Button::new(("conversation-choice", label as usize)).small(),
                selected,
                tokens,
            )
            .tab_stop(true)
            .label(t(locale, label))
            .selected(selected)
            .toggled(selected)
            .disabled(state.1)
            .on_click(move |_, window, cx| {
                if let Some(cb) = &change {
                    cb(setting, value, window, cx);
                }
            }),
        );
    }
    actions.focus.mark(
        settings_row(
            t(locale, title),
            help.map(|key| t(locale, key).into()),
            control,
            tokens,
        ),
        &[title],
        tokens,
    )
}

fn nested_preference_row(
    locale: Locale,
    label: TextKey,
    state: (bool, bool),
    preference: Preference,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let title = t(locale, label);
    let change = actions.set_preference.clone();
    actions.focus.mark(
        div().pl(px(20.)).child(form_row(
            title,
            None,
            AnimatedSwitch::new(("settings-preference", label as usize))
                .accessibility_label(title)
                .checked(state.0)
                .disabled(state.1)
                .on_change(move |value, window, cx| {
                    if let Some(cb) = &change {
                        cb(preference, *value, window, cx);
                    }
                }),
            tokens,
            true,
        )),
        &[label],
        tokens,
    )
}

pub(crate) fn preference_row(
    locale: Locale,
    label: TextKey,
    hint: Option<TextKey>,
    checked: bool,
    preference: Preference,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let title = t(locale, label);
    let change = actions.set_preference.clone();
    actions.focus.mark(
        form_row(
            title,
            hint.map(|key| t(locale, key).into()),
            div()
                .flex_none()
                .debug_selector(|| format!("settings-pref-{label:?}"))
                .child(
                    AnimatedSwitch::new(("settings-preference", label as usize))
                        .accessibility_label(title)
                        .checked(checked)
                        .on_change(move |value, window, cx| {
                            if let Some(cb) = &change {
                                cb(preference, *value, window, cx);
                            }
                        }),
                ),
            tokens,
            true,
        ),
        &[label],
        tokens,
    )
}

fn settings_heading(locale: Locale, heading: TextKey, tokens: &ThemeTokens) -> gpui_kit::Div {
    div()
        .flex_none()
        .min_h(tokens.ui_text(28.))
        .px(px(4.))
        .pb(px(6.))
        .line_height(tokens.ui_text(20.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(tokens.ui_text(15.))
        .text_color(tokens.text_primary)
        .child(t(locale, heading))
}

fn conversation_heading(locale: Locale, tokens: &ThemeTokens) -> gpui_kit::Div {
    let caption = match locale {
        Locale::ZhCn => Some("只影响呈现方式，不改变模型的行为。"),
        Locale::En => Some("Changes how things are displayed, not how the model behaves."),
        _ => None,
    };
    div()
        .flex()
        .flex_col()
        .mb(px(5.))
        .child(settings_heading(locale, TextKey::SettingsDisplay, tokens).mb(px(0.)))
        .children(caption.map(|text| {
            Label::new(text)
                .id("settings-conversation-display-subtitle")
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .text_color(tokens.text_secondary)
                .line_height(px(20.))
        }))
}

fn render_conversation(
    locale: Locale,
    settings: &AppSettings,
    show_thinking: bool,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let change = actions.set_show_thinking.clone();
    let thinking_label = t(locale, TextKey::ShowThinkingLabel);
    let thinking = AnimatedSwitch::new("settings-toggle-show-thinking")
        .accessibility_label(thinking_label)
        .checked(show_thinking)
        .on_change(move |enabled, window, cx| {
            if let Some(cb) = &change {
                cb(*enabled, window, cx);
            }
        });
    div()
        .flex()
        .flex_col()
        .gap(px(16.))
        .child(
            settings_section(tokens)
                .child(conversation_heading(locale, tokens))
                .child(actions.focus.mark(
                    settings_row(
                        thinking_label,
                        Some(t(locale, TextKey::ShowThinkingDesc).into()),
                        thinking,
                        tokens,
                    ),
                    if show_thinking {
                        &[TextKey::ShowThinkingLabel]
                    } else {
                        // A search hit for the hidden child should reveal the setting
                        // that makes it available, without turning it on automatically.
                        &[
                            TextKey::ShowThinkingLabel,
                            TextKey::SettingsAutoCollapseThinking,
                        ]
                    },
                    tokens,
                ))
                .children(show_thinking.then(|| {
                    nested_preference_row(
                        locale,
                        TextKey::SettingsAutoCollapseThinking,
                        (settings.auto_collapse_thinking.unwrap_or(true), false),
                        Preference::AutoCollapseThinking,
                        actions,
                        tokens,
                    )
                }))
                .child(preference_row(
                    locale,
                    TextKey::DialogueRunningProcess,
                    Some(TextKey::DialogueRunningProcessHelp),
                    settings.dialogue_display.expand_running,
                    Preference::RunningProcess,
                    actions,
                    tokens,
                ))
                .child(preference_row(
                    locale,
                    TextKey::DialogueFollowLiveItems,
                    Some(TextKey::DialogueFollowLiveItemsHelp),
                    settings.dialogue_display.follow_live_items,
                    Preference::FollowLiveItems,
                    actions,
                    tokens,
                ))
                .child(preference_row(
                    locale,
                    TextKey::DialogueToolDurations,
                    Some(TextKey::DialogueToolDurationsHelp),
                    settings.dialogue_display.tool_durations,
                    Preference::ToolDurations,
                    actions,
                    tokens,
                ))
                .child(preference_row(
                    locale,
                    TextKey::DialogueChangedFiles,
                    Some(TextKey::DialogueChangedFilesHelp),
                    settings.dialogue_display.changed_files,
                    Preference::ChangedFiles,
                    actions,
                    tokens,
                ))
                .child(preference_row(
                    locale,
                    TextKey::DialogueTurnStats,
                    Some(TextKey::DialogueTurnStatsHelp),
                    settings.dialogue_display.turn_stats,
                    Preference::TurnStats,
                    actions,
                    tokens,
                ))
                .child(conversation_choice_row(
                    locale,
                    (
                        TextKey::SettingsTranscriptDisplay,
                        Some(TextKey::SettingsTranscriptDisplayHelp),
                    ),
                    [
                        (TextKey::SettingsTranscriptCommandFirst, true),
                        (TextKey::SettingsTranscriptFullyFolded, false),
                    ],
                    (settings.transcript_command_first, false),
                    Preference::TranscriptCommandFirst,
                    actions,
                    tokens,
                ))
                .child(preference_row(
                    locale,
                    TextKey::SettingsContextUsage,
                    None,
                    settings.show_context_usage.unwrap_or(true),
                    Preference::ContextUsage,
                    actions,
                    tokens,
                ))
                .child(conversation_choice_row(
                    locale,
                    (TextKey::SettingsContextDisplay, None),
                    [
                        (TextKey::ContextRemainingSuffix, true),
                        (TextKey::ContextUsedSuffix, false),
                    ],
                    (
                        settings.context_usage_remaining.unwrap_or(false),
                        !settings.show_context_usage.unwrap_or(true),
                    ),
                    Preference::ContextRemaining,
                    actions,
                    tokens,
                )),
        )
        .child(
            settings_section(tokens)
                .child(settings_heading(locale, TextKey::SettingsInput, tokens))
                .child(preference_row(
                    locale,
                    TextKey::SettingsEnterToSend,
                    Some(TextKey::SettingsEnterToSendHelp),
                    settings.enter_to_send.unwrap_or(true),
                    Preference::EnterToSend,
                    actions,
                    tokens,
                ))
                .when(cfg!(windows), |section| {
                    section.child(conversation_choice_row(
                        locale,
                        (TextKey::SettingsTranscriptLinkTarget, None),
                        [
                            (TextKey::SettingsTranscriptLinkEmbedded, true),
                            (TextKey::SettingsTranscriptLinkExternal, false),
                        ],
                        (settings.transcript_links_embedded.unwrap_or(false), false),
                        Preference::TranscriptEmbeddedLinks,
                        actions,
                        tokens,
                    ))
                }),
        )
}

fn render_voice_preferences(
    locale: Locale,
    settings: &AppSettings,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let caption = t(locale, TextKey::SettingsVoiceProvider);
    let default = t(locale, TextKey::SettingsVoiceActiveProvider);
    let profiles: Vec<_> = settings
        .profiles
        .iter()
        .filter(|p| p.kind == ProviderKind::OpenAi)
        .map(|p| (p.id.clone(), p.name.clone()))
        .collect();
    let current = settings
        .voice
        .provider_profile_id
        .clone()
        .unwrap_or_default();
    let current_label = profiles
        .iter()
        .find(|(id, _)| id == &current)
        .map(|(_, name)| name.as_str())
        .unwrap_or_else(|| {
            if current.is_empty() {
                default
            } else {
                t(locale, TextKey::SettingsVoiceMissingProvider)
            }
        });
    let select = actions.set_voice_provider.clone();
    let picker = inputs.appearance_pickers.voice_provider.attach(
        appearance_control(
            "settings-voice-provider",
            caption,
            current_label.to_string(),
            tokens,
        ),
        move |mut menu, _, _| {
            for (id, name) in std::iter::once((String::new(), default.to_string()))
                .chain(profiles.iter().cloned())
            {
                let select = select.clone();
                menu = menu.item(PopupMenuItem::new(name).checked(id == current).on_click(
                    move |_, window, cx| {
                        if let Some(cb) = &select {
                            cb(id.clone(), window, cx);
                        }
                    },
                ));
            }
            menu
        },
    );
    settings_section(tokens)
        .child(settings_heading(locale, TextKey::SettingsVoice, tokens))
        .child(preference_row(
            locale,
            TextKey::SettingsVoiceMicrophone,
            Some(TextKey::SettingsVoiceMicrophoneHelp),
            settings.voice.microphone_enabled,
            Preference::Microphone,
            actions,
            tokens,
        ))
        .child(actions.focus.mark(
            settings_row(caption, None, picker, tokens),
            &[TextKey::SettingsVoiceProvider],
            tokens,
        ))
}

fn render_editor_tab(
    locale: Locale,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let on_save = actions.clone();
    // Commands often contain paths and placeholders. Give the editor the
    // whole available line rather than squeezing it into the value column.
    actions.focus.mark(
        settings_section(tokens)
            .gap(px(8.))
            .child(settings_heading(
                locale,
                TextKey::EditorCommandLabel,
                tokens,
            ))
            .child(
                div()
                    .min_w_0()
                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                    .line_height(tokens.ui_text(18.))
                    .text_color(tokens.text_secondary)
                    .child(t(locale, TextKey::EditorHint)),
            )
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .w_full()
                    .gap(px(8.))
                    .pt(px(4.))
                    .when(
                        tokens.column_width < 340. * tokens.ui_font_scale.max(1.),
                        |row| row.flex_col().items_start(),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            field_chrome(
                                Input::new(&inputs.editor_command)
                                    .prefix(Icons::terminal(15., tokens.text_muted)),
                                tokens,
                            )
                            .w_full(),
                        ),
                    )
                    .child(
                        super::controls::form_action(Button::new("settings-editor-save"), tokens)
                            .label(t(locale, TextKey::SaveEditor))
                            .small()
                            .primary()
                            .on_click(move |_, window, cx| call(&on_save.save, window, cx)),
                    ),
            ),
        &[TextKey::EditorCommandLabel],
        tokens,
    )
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
    use gpui_kit::assets::IconName;
    use gpui_kit::component::{Icon, Selectable as _};

    let overrides = &settings.keybindings;
    let recording = inputs.recording_shortcut.clone();

    let mut list = settings_section(tokens);
    for group in SHORTCUT_GROUPS {
        list = list.child(
            div().px(px(4.)).pt(px(12.)).pb(px(4.)).child(
                // `Label` defaults its id to the call site, so every label built on
                // this line would share one id once the loop runs more than once.
                Label::new(t(locale, group.label_key()))
                    .id(SharedString::from(format!("shortcut-group-{group:?}")))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                    .text_color(tokens.text_muted),
            ),
        );
        for shortcut in shortcuts_in(group) {
            let id = shortcut.id;
            let title = t(locale, shortcut.label_key);
            let keystroke =
                configured_keystroke(shortcut, overrides, &settings.unbound_keybindings);
            let is_custom = overrides.contains_key(id) || keystroke.is_none();
            let is_recording = recording.as_deref() == Some(id);
            let record_action = actions.record_shortcut.clone();
            let clear_action = actions.set_shortcut.clone();
            let unbind_action = actions.unbind_shortcut.clone();
            let pill_text = if is_recording {
                t(locale, TextKey::ShortcutRecording).to_string()
            } else if let Some(key) = keystroke.as_ref() {
                pretty_keystroke(key)
            } else {
                t(locale, TextKey::ShortcutUnbound).to_string()
            };
            let mut keycaps = div()
                .w_full()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(4.));
            if is_recording || keystroke.is_none() {
                keycaps = keycaps.child(
                    div()
                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                        .text_color(tokens.text_secondary)
                        .child(pill_text.clone()),
                );
            } else {
                for (i, part) in pill_text.split('+').enumerate() {
                    if i > 0 {
                        keycaps = keycaps.child(
                            div()
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted)
                                .child("+"),
                        );
                    }
                    keycaps = keycaps.child(
                        div()
                            .min_w(tokens.ui_text(24.))
                            .h(tokens.ui_text(22.))
                            .px(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.))
                            .bg(tokens.inset_control_surface())
                            .border_1()
                            .border_color(tokens.border_subtle)
                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                            .text_color(tokens.text_primary)
                            .font_family(SharedString::from(if cfg!(windows) {
                                "Consolas"
                            } else if cfg!(target_os = "macos") {
                                "Menlo"
                            } else {
                                "monospace"
                            }))
                            .child(part.to_owned()),
                    );
                }
            }
            let can_unbind = id != EMERGENCY_STOP_ID && keystroke.is_some();
            let unbind_label =
                SharedString::from(format!("{}: {title}", t(locale, TextKey::ShortcutUnbind)));
            let reset_label =
                SharedString::from(format!("{}: {title}", t(locale, TextKey::ShortcutReset)));
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .flex_wrap()
                    .min_h(tokens.ui_text(52.))
                    .px(px(4.))
                    .py(px(8.))
                    .border_b_1()
                    .border_color(tokens.border_subtle)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                Label::new(title)
                                    .id(SharedString::from(format!("shortcut-label-{id}")))
                                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                    .text_color(tokens.text_primary),
                            )
                            .children((id == EMERGENCY_STOP_ID).then(|| {
                                Label::new(t(locale, TextKey::ShortcutEscapeAlways))
                                    .id("shortcut-emergency-hint")
                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted)
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(6.))
                            .flex_wrap()
                            .child(
                                Button::new(SharedString::from(format!("shortcut-keys-{id}")))
                                    .small()
                                    .outline()
                                    .w(px(164.))
                                    .h(px(tokens.form_control_height()))
                                    .tab_stop(true)
                                    .selected(is_recording)
                                    .accessibility_label(SharedString::from(format!(
                                        "{title}: {pill_text}"
                                    )))
                                    .child(keycaps)
                                    .on_click(move |_, window, cx| {
                                        if let Some(action) = &record_action {
                                            action(id, window, cx);
                                        }
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("shortcut-unbind-{id}")))
                                    .small()
                                    .ghost()
                                    .w(px(tokens.form_control_height()))
                                    .h(px(tokens.form_control_height()))
                                    .tab_stop(true)
                                    .icon(
                                        Icon::new(IconName::Power)
                                            .size(px(13.))
                                            .text_color(tokens.text_muted),
                                    )
                                    .disabled(!can_unbind)
                                    .accessibility_label(unbind_label.clone())
                                    .tooltip(unbind_label)
                                    .on_click(move |_, window, cx| {
                                        if let Some(action) = &unbind_action {
                                            action(id, window, cx);
                                        }
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("shortcut-reset-{id}")))
                                    .small()
                                    .ghost()
                                    .w(px(tokens.form_control_height()))
                                    .h(px(tokens.form_control_height()))
                                    .tab_stop(true)
                                    .icon(Icons::rotate_cw(13., tokens.text_muted))
                                    .disabled(!is_custom)
                                    .accessibility_label(reset_label.clone())
                                    .tooltip(reset_label)
                                    .on_click(move |_, window, cx| {
                                        if let Some(action) = &clear_action {
                                            action(id, None, window, cx);
                                        }
                                    }),
                            ),
                    ),
            );
        }
    }

    let reset = actions.clone();
    let has_overrides =
        !settings.keybindings.is_empty() || !settings.unbound_keybindings.is_empty();
    actions
        .focus
        .mark(div(), &[TextKey::ShortcutsTitle], tokens)
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .flex_wrap()
                .child(
                    Label::new(t(locale, TextKey::ShortcutsTitle))
                        .id("settings-shortcuts-heading")
                        .text_size(tokens.ui_text(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
                .child(
                    actions.focus.mark(
                        div().child(
                            Button::new("settings-shortcuts-reset-all")
                                .icon(Icons::rotate_cw(13., tokens.text_muted))
                                .label(t(locale, TextKey::SettingsResetAllShortcuts))
                                .small()
                                .ghost()
                                .tab_stop(true)
                                .disabled(!has_overrides)
                                .on_click(move |_, window, cx| {
                                    call(&reset.reset_shortcuts, window, cx)
                                }),
                        ),
                        &[TextKey::SettingsResetAllShortcuts],
                        tokens,
                    ),
                ),
        )
        .child(list)
}

fn render_execution(
    locale: Locale,
    settings: &AppSettings,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let mut chips = segment_track(tokens);
    for (enabled, key) in [
        (true, TextKey::ComputerUseOn),
        (false, TextKey::ComputerUseOff),
    ] {
        let cb = actions.set_computer_use.clone();
        let selected = enabled == settings.computer_use;
        chips = chips.child(
            segment_button(
                Button::new(SharedString::from(format!("settings-computer-{enabled}")))
                    .tab_stop(true)
                    .label(t(locale, key)),
                selected,
                tokens,
            )
            .on_click(move |_, w, cx| {
                if let Some(cb) = &cb {
                    cb(enabled, w, cx);
                }
            }),
        );
    }

    // One row per built-in tool: its name on the left, the three policies on the right.
    let mut permission_rows = div().flex().flex_col().w_full().min_w_0();
    for name in quench_core::builtin_tool_names() {
        let current = settings
            .tool_permissions
            .get(&name)
            .copied()
            .unwrap_or(ToolPermission::Ask);
        let mut choices = segment_track(tokens)
            .h_auto()
            .min_h(px(tokens.form_control_height()))
            .flex_wrap();
        for (choice, key) in [
            (ToolPermission::Allow, TextKey::Allow),
            (ToolPermission::Ask, TextKey::PermissionAsk),
            (ToolPermission::Deny, TextKey::Deny),
        ] {
            let actions_ref = actions.clone();
            let tool = name.clone();
            choices = choices.child(
                segment_button(
                    Button::new(SharedString::from(format!(
                        "settings-tool-{}-{}",
                        name,
                        choice.as_str()
                    )))
                    .tab_stop(true)
                    .label(t(locale, key)),
                    choice == current,
                    tokens,
                )
                .on_click(move |_, w, cx| {
                    if let Some(cb) = &actions_ref.set_tool_permission {
                        cb(&tool, choice, w, cx);
                    }
                }),
            );
        }
        permission_rows = permission_rows.child(settings_row(
            SharedString::from(name),
            None,
            choices,
            tokens,
        ));
    }

    let mut backend_chips = segment_track(tokens);
    for (backend, label) in [
        (
            quench_core::ComputerBackendKind::Freefall,
            if matches!(locale, Locale::ZhCn | Locale::ZhTw) {
                "Freefall（默认）"
            } else {
                "Freefall (Default)"
            },
        ),
        (quench_core::ComputerBackendKind::Cua, "Cua (Rust)"),
    ] {
        let cb = actions.set_computer_backend.clone();
        let selected = backend == settings.computer_backend;
        backend_chips = backend_chips.child(
            segment_button(
                Button::new(SharedString::from(format!(
                    "settings-computer-backend-{}",
                    backend.as_str()
                )))
                .tab_stop(true)
                .label(label),
                selected,
                tokens,
            )
            .on_click(move |_, w, cx| {
                if let Some(cb) = &cb {
                    cb(backend, w, cx);
                }
            }),
        );
    }

    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(actions.focus.mark(
            settings_section(tokens)
                .child(settings_row(
                    t(locale, TextKey::ComputerUseLabel),
                    None,
                    chips,
                    tokens,
                ))
                .child(settings_row(
                    if matches!(locale, Locale::ZhCn | Locale::ZhTw) {
                        "桌面操控引擎"
                    } else {
                        "Control backend"
                    },
                    Some(SharedString::from(if matches!(
                        locale,
                        Locale::ZhCn | Locale::ZhTw
                    ) {
                        "均已内置为纯 Rust 后台模式，不会移动前台鼠标或抢夺焦点。"
                    } else {
                        "Both are built-in pure-Rust background drivers; never move the foreground mouse or steal focus."
                    })),
                    backend_chips,
                    tokens,
                )),
            &[TextKey::ComputerUseLabel],
            tokens,
        ))
        .child(
            Label::new({
                let active = settings.computer_backend.label();
                if cfg!(windows) {
                    match locale {
                        Locale::ZhCn => format!(
                            "内置纯 Rust 引擎就绪（当前：{active} · 仅后台窗口消息，不影响前台鼠标）· 可直接对话调用，或输入 /freefall、/cua、/computer 手动调用（开关变更对新会话生效）"
                        ),
                        Locale::ZhTw => format!(
                            "內建純 Rust 引擎就緒（目前：{active} · 僅背景視窗訊息，不影響前景滑鼠）· 可直接對話呼叫，或輸入 /freefall、/cua、/computer 手動呼叫（開關變更對新對話生效）"
                        ),
                        _ => format!(
                            "Built-in pure-Rust backend ready (active: {active} · background-only, never affects foreground mouse) · Invoke via chat or /freefall, /cua, /computer (toggle applies to new sessions)"
                        ),
                    }
                } else {
                    use quench_core::CuaDriverSource::*;
                    let index = match quench_core::cua_driver_source() {
                        Bundled => 0,
                        Configured => 1,
                        Path => 2,
                        Missing => 3,
                    };
                    let names = [
                        "Bundled driver available",
                        "Configured driver detected",
                        "Driver detected on PATH",
                        "Driver not installed",
                    ];
                    format!("{} · {}", names[index], t(locale, TextKey::ComputerUseHint))
                }
            })
            .id("settings-computer-use-hint")
            .text_size(px(TEXT_SMALL_PX))
            .text_color(tokens.text_muted),
        )
        .child(
            actions
                .focus
                .mark(
                    settings_section(tokens),
                    &[TextKey::ToolsPermissionsTitle],
                    tokens,
                )
                .gap(px(6.))
                .child(
                    Label::new(t(locale, TextKey::ToolsPermissionsTitle))
                        .id("settings-tool-permissions-title")
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_primary),
                )
                .child(permission_rows),
        )
        .child(
            crate::views::settings_studio::render_safety_ceiling_and_grants(
                locale,
                settings.turn_permission_ceiling,
                &settings.external_path_grants,
                inputs,
                actions,
                tokens,
            ),
        )
}

fn render_subagent_depth(
    locale: Locale,
    subagent_depth: usize,
    max_active: usize,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let mut depth_chips = segment_track(tokens)
        .h_auto()
        .min_h(px(tokens.form_control_height()))
        .flex_wrap();
    for depth in 0..=4usize {
        let cb = actions.set_subagent_depth.clone();
        depth_chips = depth_chips.child(
            segment_button(
                Button::new(("settings-subagent-depth", depth))
                    .label(depth.to_string())
                    .tab_stop(true),
                depth == subagent_depth,
                tokens,
            )
            .min_w(px(32.))
            .debug_selector(move || format!("role-depth-{depth}"))
            .on_click(move |_, w, cx| {
                if let Some(cb) = &cb {
                    cb(depth, w, cx);
                }
            }),
        );
    }
    let depth_hint = model_copy(
        locale,
        "0 disables delegation; 1 permits direct children; 2 permits one further level.",
        "0 禁用委派，1 允许直接子智能体，2 允许再委派一层。",
        "0 停用委派，1 允許直接子智慧體，2 允許再委派一層。",
    );
    let cap_title = model_copy(
        locale,
        "Concurrent subagent limit",
        "并行子智能体上限",
        "並行子智慧體上限",
    );
    let cap_hint = model_copy(
        locale,
        "Shared across the delegation tree. Resident workers keep their slots; decreases do not stop existing workers.",
        "整个委派树共享上限。常驻工作智能体占用名额；降低上限不会停止已有任务。",
        "整個委派樹共用上限。常駐工作智慧體佔用名額；降低上限不會停止既有任務。",
    );
    let select = actions.set_max_active_subagents.clone();
    let cap = field_chrome(
        Button::new("settings-subagent-active-cap")
            .outline()
            .tab_stop(true),
        tokens,
    )
    .min_w(px(84.))
    .child(
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(max_active.to_string())
            .child(Icons::chevron_down(13., tokens.text_muted)),
    )
    .debug_selector(|| "role-active-cap".into())
    .accessibility_label(format!("{cap_title}: {max_active}"))
    .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |mut menu, _, _| {
        for n in 1..=32usize {
            let cb = select.clone();
            menu = menu.item(
                PopupMenuItem::element(move |_, _| {
                    div()
                        .debug_selector(move || format!("role-active-cap-{n}"))
                        .child(n.to_string())
                })
                .checked(n == max_active)
                .on_click(move |_, w, cx| {
                    if let Some(cb) = &cb {
                        cb(n, w, cx);
                    }
                }),
            );
        }
        menu
    });
    settings_section(tokens)
        .child(actions.focus.mark(
            settings_row(
                t(locale, TextKey::ToolsSubagentDepthTitle),
                Some(depth_hint.into()),
                depth_chips,
                tokens,
            ),
            &[TextKey::ToolsSubagentDepthTitle],
            tokens,
        ))
        .child(settings_row(cap_title, Some(cap_hint.into()), cap, tokens))
}

fn render_storage_cleanup(
    locale: Locale,
    storage_stats: Option<&StorageStats>,
    storage_cleanup_feedback: Option<&str>,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let clear_actions = actions.clone();
    let stats_line = match storage_stats {
        Some(s) => {
            let size = if s.total_bytes >= 1024 * 1024 {
                format!("{:.1} MB", s.total_bytes as f64 / (1024.0 * 1024.0))
            } else {
                format!("{:.1} KB", s.total_bytes as f64 / 1024.0)
            };
            if locale == Locale::ZhCn {
                format!(
                    "{} 个会话（{} 个已归档）· {size}",
                    s.session_count, s.archived_count
                )
            } else {
                format!(
                    "{} sessions ({} archived) · {size}",
                    s.session_count, s.archived_count
                )
            }
        }
        None => "—".to_string(),
    };
    let archived_count = storage_stats.map_or(0, |s| s.archived_count);
    let can_clear = archived_count > 0 || storage_stats.is_none();
    let detail = match storage_cleanup_feedback {
        Some(feedback) => format!("{stats_line} · {feedback}"),
        None => stats_line,
    };
    settings_section(tokens).child(settings_row(
        t(locale, TextKey::StorageCleanupTitle),
        Some(detail.into()),
        super::controls::form_action(Button::new("settings-clear-archived"), tokens)
            .debug_selector(|| "settings-clear-archived".into())
            .label(t(locale, TextKey::ClearArchivedButton))
            .outline()
            .disabled(!can_clear)
            .on_click(move |_, window, cx| {
                if can_clear {
                    call(&clear_actions.clear_archived, window, cx);
                }
            }),
        tokens,
    ))
}
fn render_notifications(
    locale: Locale,
    desktop_notifications: bool,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let notif_toggle = actions.clone();
    let notif_test = actions.clone();
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .p(px(12.0))
        .rounded(px(CARD_RADIUS))
        .bg(tokens.surface_deep)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    Label::new(t(locale, TextKey::NotificationsTitle))
                        .id("settings-notif-title")
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_primary),
                )
                .child(
                    Label::new(t(locale, TextKey::NotificationsDesc))
                        .id("settings-notif-desc")
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(
                    super::controls::form_action(Button::new("settings-notif-test"), tokens)
                        .label(t(locale, TextKey::TestNotificationBtn))
                        .xsmall()
                        .ghost()
                        .on_click(move |_, window, cx| {
                            call(&notif_test.test_notification, window, cx)
                        }),
                )
                .child(
                    AnimatedSwitch::new("settings-notif-toggle")
                        .accessibility_label(t(locale, TextKey::NotificationsTitle))
                        .checked(desktop_notifications)
                        .on_change(move |next, window, cx| {
                            if let Some(cb) = &notif_toggle.toggle_notifications {
                                cb(*next, window, cx);
                            }
                        }),
                ),
        )
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ReleaseNoteLine {
    Heading(String),
    Item(String),
}

fn contains_cjk(text: &str) -> bool {
    text.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

fn clean_release_note_line(raw: &str) -> Option<String> {
    let line = raw.trim().trim_start_matches(['-', '*', '>']).trim();
    let normalized = line.trim_matches('*').to_ascii_lowercase();
    if line.is_empty()
        || line.starts_with('<')
        || normalized.starts_with("build artifacts from ")
        || normalized.starts_with("full changelog")
        || normalized.starts_with("macos arm64 packages are built separately")
        || normalized.starts_with("unavailable windows/linux targets:")
    {
        return None;
    }
    let mut plain = String::new();
    let mut rest = line;
    while let Some(start) = rest.find('[') {
        let Some((caption, dest)) = rest[start + 1..].split_once("](") else {
            break;
        };
        let Some((_, after)) = dest.split_once(')') else {
            break;
        };
        plain.push_str(&rest[..start]);
        plain.push_str(caption);
        rest = after;
    }
    plain.push_str(rest);
    let plain = plain
        .split_whitespace()
        .filter(|w| !w.contains("://"))
        .collect::<Vec<_>>()
        .join(" ")
        .replace("**", "")
        .replace('`', "");
    let plain = plain.trim().trim_end_matches(':').trim();
    (!plain.is_empty()).then(|| plain.to_string())
}

/// Parses full, untruncated release notes from the release body and selects the section(s)
/// matching `locale` (falling back to the available language when only one is published).
/// CI boilerplate and the trailing `## Build and downloads` section are omitted.
fn release_notes_for_locale(body: &str, locale: Locale) -> Vec<ReleaseNoteLine> {
    struct Section {
        heading: Option<String>,
        items: Vec<String>,
        is_zh: bool,
    }

    let mut sections: Vec<Section> = Vec::new();
    let mut current: Option<Section> = None;
    let mut in_fence = false;

    for raw in body.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if trimmed.starts_with('#') {
            let heading = trimmed.trim_start_matches('#').trim();
            let lower = heading.to_ascii_lowercase();
            if lower.starts_with("build and downloads")
                || lower.starts_with("what's changed")
                    && sections.iter().any(|s| !s.items.is_empty())
                || lower.starts_with("full changelog")
            {
                break;
            }
            if let Some(sec) = current.take()
                && !sec.items.is_empty()
            {
                sections.push(sec);
            }
            let cleaned = clean_release_note_line(heading);
            current = Some(Section {
                is_zh: cleaned.as_deref().is_some_and(contains_cjk),
                heading: cleaned,
                items: Vec::new(),
            });
            continue;
        }
        let Some(item) = clean_release_note_line(trimmed) else {
            continue;
        };
        let sec = current.get_or_insert_with(|| Section {
            heading: None,
            items: Vec::new(),
            is_zh: false,
        });
        sec.items.push(item);
    }
    if let Some(sec) = current.take()
        && !sec.items.is_empty()
    {
        sections.push(sec);
    }

    // Classify unheaded sections (or English-headed sections containing Chinese items) by content.
    for sec in &mut sections {
        if !sec.is_zh {
            let cjk_count = sec
                .items
                .iter()
                .flat_map(|s| s.chars())
                .filter(|c| ('\u{4E00}'..='\u{9FFF}').contains(c))
                .count();
            let latin_count = sec
                .items
                .iter()
                .flat_map(|s| s.chars())
                .filter(|c| c.is_ascii_alphabetic())
                .count();
            if cjk_count > 0 && cjk_count * 2 >= latin_count {
                sec.is_zh = true;
            }
        }
    }

    let prefer_zh = matches!(locale, Locale::ZhCn | Locale::ZhTw);
    let has_preferred = sections.iter().any(|s| s.is_zh == prefer_zh);
    let mut out = Vec::new();
    for sec in sections {
        if has_preferred && sec.is_zh != prefer_zh {
            continue;
        }
        if let Some(heading) = sec.heading {
            out.push(ReleaseNoteLine::Heading(heading));
        }
        for item in sec.items {
            out.push(ReleaseNoteLine::Item(item));
        }
    }
    out
}

struct UpdateView<'a> {
    silent_supported: bool,
    install_failed: bool,
    work_busy: bool,
    queued: bool,
    handoff_status: Option<&'a str>,
    staged_asset: Option<&'a quench_core::ReleaseAsset>,
    release: Option<&'a ReleaseInfo>,
    error: Option<&'a str>,
    checking: bool,
    downloading: bool,
    bytes: Option<(u64, u64)>,
    speed_bps: Option<u64>,
    feedback: Option<&'a (bool, String)>,
}

fn render_agent_guide(
    locale: Locale,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let open = inputs.agent_guide_open;
    let toggle = actions.clone();
    let copy = actions.clone();
    let review = actions.clone();
    let mut card = actions
        .focus
        .mark(
            settings_card(tokens),
            &[TextKey::AgentGuideTitle, TextKey::AgentGuideReview],
            tokens,
        )
        .child(
            Label::new(t(locale, TextKey::AgentGuideTitle))
                .text_color(tokens.text_primary)
                .font_weight(FontWeight::SEMIBOLD),
        )
        .child(
            div()
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_secondary)
                .child(t(locale, TextKey::AgentGuideHint)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .debug_selector(|| "agent-guide-open".to_owned())
                        .child(
                            Button::new("agent-guide-open")
                                .small()
                                .outline()
                                .label(format!(
                                    "{} {}",
                                    if open { "▴" } else { "▾" },
                                    t(locale, TextKey::AgentGuideOpen)
                                ))
                                .accessibility_label(t(locale, TextKey::AgentGuideTitle))
                                .tooltip(t(locale, TextKey::AgentGuideTitle))
                                .on_click(move |_, w, cx| call(&toggle.toggle_guide, w, cx)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .debug_selector(|| "agent-guide-copy".to_owned())
                        .child(
                            Button::new("agent-guide-copy")
                                .small()
                                .outline()
                                .label(t(locale, TextKey::AgentGuideCopy))
                                .on_click(move |_, w, cx| {
                                    call(&copy.copy_guide_instruction, w, cx)
                                }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .debug_selector(|| "agent-guide-review".to_owned())
                        .child(
                            Button::new("agent-guide-review")
                                .small()
                                .outline()
                                .label(t(locale, TextKey::AgentGuideReview))
                                .on_click(move |_, w, cx| call(&review.review_preference, w, cx)),
                        ),
                ),
        );
    if let Some(note) = &inputs.guide_note {
        card = card.child(
            div()
                .text_color(tokens.text_secondary)
                .text_size(px(TEXT_SMALL_PX))
                .child(note.clone()),
        );
    }
    if open {
        card = card.child(
            div()
                .id("agent-guide-document")
                .debug_selector(|| "agent-guide-document".to_owned())
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(
                    quench_core::agent_guide::GUIDE
                        .lines()
                        .filter(|line| !line.trim().is_empty())
                        .map(|line| {
                            let heading = line.starts_with('#');
                            div()
                                .text_size(px(if heading { TEXT_UI_PX } else { TEXT_SMALL_PX }))
                                .text_color(if heading {
                                    tokens.text_primary
                                } else {
                                    tokens.text_secondary
                                })
                                .child(line.trim_start_matches('#').trim_start())
                        }),
                ),
        );
    }
    card
}

fn render_info(
    locale: Locale,
    view: UpdateView<'_>,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let check = actions.clone();
    let busy = view.checking || view.downloading;
    let stack = tokens.column_width < 480.;
    let mut header = div().flex().min_w(px(0.)).gap(px(10.));
    header = if stack {
        header.flex_col().items_start()
    } else {
        header.items_center().justify_between()
    };
    let mut card = actions
        .focus
        .mark(settings_card(tokens), &[TextKey::UpdatesTitle], tokens)
        .child(
            header
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w(px(0.))
                        .gap(px(4.))
                        .child(
                            Label::new(t(locale, TextKey::UpdatesTitle))
                                .id("settings-updates-title")
                                .text_size(tokens.ui_text(TEXT_UI_PX))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.text_primary),
                        )
                        .child(
                            div()
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.text_muted)
                                .child(t(locale, TextKey::UpdateAutoHint)),
                        ),
                )
                .child(
                    super::controls::form_action(Button::new("settings-check-updates"), tokens)
                        .icon(Icons::refresh(14., tokens.text_secondary))
                        .label(t(
                            locale,
                            if view.checking {
                                TextKey::UpdateChecking
                            } else {
                                TextKey::CheckUpdatesBtn
                            },
                        ))
                        .small()
                        .outline()
                        .tab_stop(true)
                        .disabled(busy)
                        .on_click(move |_, window, cx| {
                            if !busy {
                                call(&check.check_updates, window, cx);
                            }
                        }),
                ),
        );
    if view.error.is_some() && !view.checking {
        card = card.child(
            div()
                .relative()
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .text_color(tokens.status_error)
                .child(t(locale, TextKey::UpdateCheckFailed))
                .with_animation("update-check-err-in", crate::motion::pop_in(), |el, p| {
                    el.top(px(crate::motion::slide_up(p, 3.0)))
                        .opacity(crate::motion::settle_opacity(p))
                }),
        );
    }
    if let Some(release) = view.release {
        let (key, tone) = if !release.verified_metadata {
            (TextKey::UpdateMirrorOnly, tokens.status_approval)
        } else if release.has_update {
            (TextKey::UpdateAvailableBadge, tokens.accent)
        } else {
            (TextKey::UpToDateBadge, tokens.status_ok)
        };
        // After a failed refresh a previously cached release is not proof of freshness.
        if view.error.is_none() || release.has_update || !release.verified_metadata {
            card = card.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(PILL_RADIUS))
                            .bg(tokens.tile_deep)
                            .text_color(tone)
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .child(release.tag_name.clone()),
                    )
                    .child(
                        Label::new(t(locale, key))
                            .id("settings-update-badge")
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(tone),
                    ),
            );
        }
    }
    card = card.child(crate::views::settings_management::render_update_installer(
        locale,
        view.release,
        view.feedback,
        view.handoff_status,
        view.staged_asset,
        view.install_failed,
        view.work_busy,
        view.queued,
        view.silent_supported,
        view.checking,
        view.downloading,
        view.bytes,
        view.speed_bps,
        actions,
        tokens,
    ));
    if let Some(release) = view.release {
        let url = release.html_url.clone();
        let open = actions.open_release_url.clone();
        let notes = if release.verified_metadata && release.has_update {
            release_notes_for_locale(&release.body, locale)
        } else {
            Vec::new()
        };
        if !notes.is_empty() || !url.is_empty() {
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.))
                    .gap(px(6.))
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(tokens.border_subtle)
                    .children(notes.into_iter().map(|entry| {
                        match entry {
                            ReleaseNoteLine::Heading(heading) => div()
                                .w_full()
                                .min_w(px(0.))
                                .pt(px(2.))
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.text_primary)
                                .whitespace_normal()
                                .child(heading),
                            ReleaseNoteLine::Item(line) => div()
                                .w_full()
                                .min_w(px(0.))
                                .flex()
                                .flex_row()
                                .items_start()
                                .gap(px(6.))
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .line_height(tokens.ui_text(18.))
                                .text_color(tokens.text_secondary)
                                .child(div().flex_none().text_color(tokens.text_muted).child("•"))
                                .child(
                                    div().flex_1().min_w(px(0.)).whitespace_normal().child(line),
                                ),
                        }
                    }))
                    .children((!url.is_empty()).then(|| {
                        div().flex().child(
                            Button::new("settings-open-release")
                                .small()
                                .ghost()
                                .tab_stop(true)
                                .icon(Icons::external_link(13., tokens.text_secondary))
                                .label(t(locale, TextKey::OpenReleasePageBtn))
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &open {
                                        cb(url.clone(), window, cx);
                                    }
                                }),
                        )
                    })),
            );
        }
    }
    card
}

#[cfg(test)]
mod update_info_tests {
    use super::*;
    #[test]
    fn release_preview_hides_workflow_plumbing_and_keeps_actual_notes() {
        let body = "Build artifacts from https://github.com/x/actions/runs/1.\n\nmacOS ARM64 packages are built separately and added here when available.\n**Full Changelog**: https://github.com/x/compare/v1...v2";
        assert!(release_notes_for_locale(body, Locale::ZhCn).is_empty());
        let body = "# 修复\n- **改进** [下载](https://example.org/docs) 的重试\n- `Quench` 自恢复\n- 更多\n\n## Build and downloads\nBuild artifacts from https://github.com/x/actions/runs/2.";
        assert_eq!(
            release_notes_for_locale(body, Locale::ZhCn),
            [
                ReleaseNoteLine::Heading("修复".into()),
                ReleaseNoteLine::Item("改进 下载 的重试".into()),
                ReleaseNoteLine::Item("Quench 自恢复".into()),
                ReleaseNoteLine::Item("更多".into()),
            ]
        );
    }

    #[test]
    fn release_notes_select_matching_language_without_truncating() {
        let long_zh = "详".repeat(220);
        let body = format!(
            "### Added\n- English addition one\n- English addition two\n\n### 中文摘要\n- {long_zh}\n- 第二项\n- 第三项\n- 第四项\n\n## Build and downloads\nBuild artifacts from https://github.com/x/actions/runs/3."
        );
        let zh = release_notes_for_locale(&body, Locale::ZhCn);
        assert_eq!(
            zh,
            [
                ReleaseNoteLine::Heading("中文摘要".into()),
                ReleaseNoteLine::Item(long_zh.clone()),
                ReleaseNoteLine::Item("第二项".into()),
                ReleaseNoteLine::Item("第三项".into()),
                ReleaseNoteLine::Item("第四项".into()),
            ]
        );
        assert_eq!(release_notes_for_locale(&body, Locale::ZhTw), zh);
        let en = release_notes_for_locale(&body, Locale::En);
        assert_eq!(
            en,
            [
                ReleaseNoteLine::Heading("Added".into()),
                ReleaseNoteLine::Item("English addition one".into()),
                ReleaseNoteLine::Item("English addition two".into()),
            ]
        );
        // Single-language fallback: never leave the user with blank release notes.
        let en_only = "### Fixed\n- Only English fix";
        assert_eq!(
            release_notes_for_locale(en_only, Locale::ZhCn),
            [
                ReleaseNoteLine::Heading("Fixed".into()),
                ReleaseNoteLine::Item("Only English fix".into()),
            ]
        );
        // Exact v0.21.1 GitHub HTML-extracted Markdown keeps full localized sections.
        let v0211 = "### Added\n- Send headers\n- Add diagnostics\n### Changed\n- Consolidate log\n### Fixed\n- Stop false ambiguity\n### 中文摘要\n- 所有模型请求统一附带标识\n- 合并单行工作日志\n- 修复 SSE 假性冲突\n## Build and downloads\nBuild artifacts from https://github.com/clockclock1/Quench/actions/runs/51746046951";
        let zh_v0211 = release_notes_for_locale(v0211, Locale::ZhCn);
        assert_eq!(zh_v0211.len(), 4, "{zh_v0211:?}");
        assert!(matches!(&zh_v0211[0], ReleaseNoteLine::Heading(h) if h == "中文摘要"));
        let en_v0211 = release_notes_for_locale(v0211, Locale::En);
        assert_eq!(en_v0211.len(), 7, "{en_v0211:?}");
    }
}

/// One pill-shaped choice in the Tools tab, mirroring the computer-use chips.
pub(crate) fn tool_choice_chip(
    id: SharedString,
    label: SharedString,
    selected: bool,
    tokens: &ThemeTokens,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> Button {
    use gpui_kit::component::Selectable as _;

    Button::new(id)
        .relative()
        .overflow_hidden()
        .small()
        .outline()
        .selected(selected)
        .tab_stop(true)
        .label(label)
        .h(px(tokens.form_control_height()))
        .px(px(12.))
        .rounded(px(if tokens.is_steel() { 7. } else { PILL_RADIUS }))
        .bg(if selected {
            tokens.active
        } else {
            tokens.surface_deep
        })
        .border_color(if selected && !tokens.is_steel() {
            tokens.accent
        } else {
            tokens.border
        })
        .when(selected && tokens.is_steel(), |b| {
            b.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(2.))
                    .bg(tokens.accent),
            )
        })
        .on_click(move |_, window, cx| on_click(window, cx))
}

pub(crate) fn settings_card(tokens: &ThemeTokens) -> gpui_kit::Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(FORM_ROW_GAP))
        .w_full()
        .min_w_0()
        .px(px(if tokens.column_width < 400. {
            14.
        } else {
            FORM_CARD_PADDING
        }))
        .py(px(if tokens.is_steel() {
            14.
        } else {
            FORM_CARD_PADDING
        }))
        .rounded(px(if tokens.is_steel() { 12. } else { 8. }))
        .border_1()
        .border_color(if tokens.is_steel() {
            tokens.border
        } else {
            tokens.border_subtle
        })
        .bg(if tokens.is_steel() {
            tokens.surface_deep
        } else {
            tokens.surface
        })
}

/// One settings decision: name and optional help on the left, control on the right.
pub(crate) fn settings_row(
    title: impl Into<SharedString>,
    hint: Option<SharedString>,
    control: impl IntoElement,
    tokens: &ThemeTokens,
) -> gpui_kit::Div {
    form_row(title, hint, control, tokens, false)
}

fn form_row(
    title: impl Into<SharedString>,
    hint: Option<SharedString>,
    control: impl IntoElement,
    tokens: &ThemeTokens,
    switch_only: bool,
) -> gpui_kit::Div {
    form_row_at(
        title,
        hint,
        control,
        tokens,
        if switch_only { 220. } else { 500. },
    )
}

fn form_row_at(
    title: impl Into<SharedString>,
    hint: Option<SharedString>,
    control: impl IntoElement,
    tokens: &ThemeTokens,
    stack_below: f32,
) -> gpui_kit::Div {
    let title = title.into();
    let stacked = tokens.column_width < stack_below * tokens.ui_font_scale.max(1.);
    let mut row = div()
        .flex()
        .w_full()
        .min_w(px(0.))
        .debug_selector(|| format!("form-row-{title}"))
        .flex_none()
        .min_h(tokens.ui_text(if stacked { 82. } else { 56. }))
        .px(px(4.))
        .py(px(9.))
        .border_b_1()
        .border_color(if tokens.is_steel() {
            tokens.border
        } else {
            tokens.border_subtle
        });
    row = if stacked {
        row.flex_col().items_start().gap(px(FORM_LABEL_GAP))
    } else {
        row.items_center().justify_between().gap(px(12.))
    };
    row.child(
        div()
            .flex()
            .flex_col()
            .items_start()
            .min_w_0()
            .when(!stacked, |el| el.flex_1())
            .when(stacked, |el| el.w_full())
            .gap(px(4.))
            .child(
                Label::new(title.clone())
                    .id(SharedString::from(format!("settings-row-title-{title}")))
                    .text_size(tokens.ui_text(TEXT_UI_PX))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tokens.text_primary),
            )
            .children(hint.map(|hint| {
                div()
                    .debug_selector(|| format!("settings-row-hint-{title}"))
                    .min_w_0()
                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                    .line_height(tokens.ui_text(17.))
                    .text_color(tokens.text_secondary)
                    .child(hint)
            })),
    )
    .child(
        div()
            .flex()
            .min_w(px(0.))
            .items_center()
            .max_w_full()
            .flex_shrink_0()
            .when(stacked, |el| el.w_full().flex_wrap())
            .child(control),
    )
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
        .gap(px(FORM_LABEL_GAP))
        .w_full()
        .min_w(px(0.0))
        .child(
            Label::new(label)
                .id(SharedString::from(format!("settings-field-{key}")))
                .text_size(tokens.ui_text(TEXT_UI_PX))
                .font_weight(FontWeight::MEDIUM)
                .text_color(tokens.text_primary),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .rounded(px(ITEM_RADIUS))
                .bg(tokens.inset_control_surface())
                .border_1()
                .border_color(tokens.border)
                .px(px(10.))
                .py(px(8.))
                .child(
                    Textarea::new(input)
                        .w_full()
                        .h(px(height_px))
                        .appearance(false)
                        .bordered(false),
                ),
        )
}

pub(crate) fn field(
    key: &'static str,
    label: &'static str,
    input: &Entity<InputState>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    field_interactive(key, label, input, true, tokens)
}

pub(super) fn field_interactive(
    key: &'static str,
    label: &'static str,
    input: &Entity<InputState>,
    enabled: bool,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(FORM_LABEL_GAP))
        .min_h(tokens.ui_text(18.) + px(FORM_LABEL_GAP + tokens.form_control_height()))
        .flex_1()
        .min_w(px(0.0))
        .child(
            div()
                .debug_selector(|| format!("settings-caption-{key}"))
                .flex_none()
                .line_height(tokens.ui_text(18.))
                .child(
                    Label::new(label)
                        .id(SharedString::from(format!("settings-field-{key}")))
                        .text_size(tokens.ui_text(TEXT_UI_PX))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tokens.text_primary),
                ),
        )
        .child(
            div()
                .debug_selector(|| format!("settings-input-{key}"))
                .h(px(tokens.form_control_height()))
                .w_full()
                .child(field_chrome(
                    Input::new(input).w_full().disabled(!enabled).when(
                        matches!(key, "mcp_new_url" | "mcp_new_args" | "mcp_credentials"),
                        |field| field.mask_toggle(),
                    ),
                    tokens,
                )),
        )
}

#[cfg(test)]
mod tests {

    #[test]
    fn context_budget_accepts_the_same_units_as_the_presets() {
        for (text, value) in [
            ("1050000", 1_050_000),
            ("1.05M", 1_050_000),
            (" 1Mi ", 1_048_576),
            ("64 Ki", 65_536),
        ] {
            assert_eq!(super::model_advanced_limit(text, 1024), Ok(Some(value)));
        }
        assert_eq!(super::model_advanced_limit("", 1024), Ok(None));
        for invalid in ["-1M", "NaN", "1e6", "1.05", "1.0000001m", "500M", "0.001ki"] {
            assert!(super::model_advanced_limit(invalid, 1024).is_err());
        }
    }

    #[test]
    fn adaptive_output_base_is_opt_in_and_respects_explicit_hard_cap() {
        assert_eq!(super::adaptive_output_base("", None, None), Ok(None));
        assert_eq!(
            super::adaptive_output_base("8192", Some(16384), Some(65536)),
            Ok(Some(8192))
        );
        for (value, max, context) in [
            ("8192", None, Some(65536)),
            ("8192", Some(8192), Some(65536)),
            ("8192", Some(16385), Some(65536)),
            ("8192", Some(16384), Some(16384)),
            ("0", Some(16384), Some(65536)),
            ("8k", Some(16384), Some(65536)),
        ] {
            assert!(super::adaptive_output_base(value, max, context).is_err());
        }
    }

    #[test]
    fn rail_reveal_leaves_room_for_the_outline_in_both_directions() {
        let rect = |y, h| {
            gpui_kit::Bounds::new(
                gpui_kit::point(px(0.), px(y)),
                gpui_kit::size(px(150.), px(h)),
            )
        };
        let viewport = rect(100., 200.);
        assert_eq!(
            settings_rail_reveal_offset(viewport, rect(280., 30.), px(0.)),
            px(-15.),
        );
        assert_eq!(
            settings_rail_reveal_offset(viewport, rect(140., 30.), px(-50.)),
            px(-35.),
        );
        assert_eq!(
            settings_rail_reveal_offset(viewport, rect(200., 30.), px(-25.)),
            px(-25.),
        );
    }

    use super::*;

    #[test]
    fn model_detail_distinguishes_published_limits_from_unknown() {
        assert!(provider_model_detail(Locale::En, None).is_none());
        let advertised = quench_core::ProviderModelMetadata {
            context_window_tokens: Some(65_536),
            max_output_tokens: Some(4_096),
            supports_reasoning: Some(false),
            ..Default::default()
        };
        let label = provider_model_detail(Locale::En, Some(&advertised)).unwrap();
        assert!(label.contains("65536"));
        assert!(label.contains("4096"));
        assert!(label.contains("Reasoning not supported"));
    }

    pub(super) fn profile(id: &str) -> ProviderProfile {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": format!("P {id}"), "kind": "open-ai",
            "api_base": "https://api.example.com/v1", "model": "test-model",
            "api_key": "sk-secret",
        }))
        .unwrap()
    }

    #[test]
    fn modal_geometry_caps_the_surface_and_reduces_margins_at_the_compact_breakpoint() {
        assert_eq!(dialog_size(1160., 780.), (1080., 732., SETTINGS_NAV_WIDTH));
        assert_eq!(dialog_size(798., 635.), (750., 587., SETTINGS_NAV_WIDTH));
        assert_eq!(dialog_size(1500., 1000.), (1080., 760., SETTINGS_NAV_WIDTH));
        assert_eq!(dialog_size(898., 658.), (850., 610., SETTINGS_NAV_WIDTH));
        assert_eq!(dialog_size(700., 600.), (676., 552., 176.));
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

#[cfg(all(test, feature = "ui-test-support"))]
mod rail_keyboard_integration {
    use super::*;
    use gpui_kit::base::Root;
    use gpui_kit::{Render, TestAppContext};

    #[gpui_kit::test]
    fn switching_search_services_never_reuses_another_services_key(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.add_empty_window().update(|w, cx| {
            let mut inputs = SettingsInputs::new(Locale::ZhCn, w, cx);
            let mut settings = AppSettings {
                web_search_backend: WebSearchBackend::Brave {
                    api_key: "fixture-key".into(),
                },
                ..AppSettings::default()
            };
            inputs.load_studio(&settings, w, cx);
            assert!(inputs.web_search_arg.read(cx).presentation().is_masked());
            assert!(
                inputs
                    .switch_search_backend(&settings.web_search_backend, "brave", w, cx)
                    .is_none()
            );
            assert_eq!(read(&inputs.web_search_arg, cx), "fixture-key");
            for kind in ["tavily", "searxng", "brave"] {
                settings.web_search_backend = inputs
                    .switch_search_backend(&settings.web_search_backend, kind, w, cx)
                    .unwrap();
                inputs.apply_ai_studio(&mut settings, cx);
                assert!(!settings.web_search_backend.is_configured());
                assert_eq!(
                    inputs.web_search_arg.read(cx).presentation().is_masked(),
                    kind != "searxng"
                );
                assert!(read(&inputs.web_search_arg, cx).is_empty());
                set(&inputs.web_search_arg, "previous-field", w, cx);
            }
        });
    }

    struct ServiceForm {
        inputs: SettingsInputs,
        saved: AppSettings,
    }
    impl Render for ServiceForm {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .w(px(1000.))
                .h(px(740.))
                .child(render_service_dialog(
                    1000.,
                    740.,
                    Locale::En,
                    &self.saved,
                    Some("original"),
                    false,
                    false,
                    None,
                    &ConnectionTestState::Idle,
                    &self.inputs,
                    &Rc::new(SettingsActions::default()),
                    &ThemeTokens::for_mode(UiThemeMode::PiDark),
                ))
        }
    }

    #[gpui_kit::test]
    fn retired_service_panel_keeps_model_editor_and_saves_only_service_basics(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::AppContext as _;
        let mut service = super::tests::profile("original");
        service.available_models = vec![service.model.clone()];
        let mut saved = AppSettings {
            active_profile_id: Some(service.id.clone()),
            profiles: vec![service.clone()],
            ..Default::default()
        };
        saved
            .provider_model_overrides
            .entry(service.id.clone())
            .or_default()
            .insert(
                service.model.clone(),
                quench_core::ProviderModelOverride {
                    alias: Some("fixture alias".into()),
                    max_output_tokens: Some(6_317),
                    context_window_tokens: Some(1_050_000),
                    supports_vision: Some(false),
                    default_thinking_level: Some(quench_core::ThinkingLevel::High),
                    ..Default::default()
                },
            );
        let mut encoded = serde_json::to_value(saved).unwrap();
        let mut expected = encoded.clone();
        expected["profiles"][0]["name"] = "Renamed".into();
        // A real edit must not revive obsolete service defaults, including malformed
        // values. Exact model overrides and basic service fields must survive.
        for key in [
            "supports_vision",
            "supports_tools",
            "supports_reasoning",
            "headers",
            "max_steps",
            "context_window_tokens",
            "auto_compact_ratio",
        ] {
            encoded["profiles"][0][key] = serde_json::json!({"stale": true});
        }
        for key in ["provider_tls", "provider_tuning", "vendor_accounts"] {
            encoded[key] = serde_json::json!("obsolete");
        }
        let saved: AppSettings = serde_json::from_value(encoded).unwrap();
        cx.update(gpui_kit::init);
        let keep = Rc::new(RefCell::new(None));
        let retained = keep.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| {
                let mut inputs = SettingsInputs::new(Locale::En, window, cx);
                inputs.provider_model_draft = service.available_models.clone();
                inputs.provider_model_overrides =
                    saved.provider_model_overrides[&service.id].clone();
                inputs.load(&service, None, window, cx);
                ServiceForm { inputs, saved }
            });
            retained.borrow_mut().replace(view.clone());
            Root::new(view, window, cx)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        // Real rendered header consists of exactly test, cancel, and save. An extra
        // service-wide Advanced button on either end or in any gap fails this check.
        let header = cx
            .debug_bounds("service-header-actions")
            .expect("service header");
        let test = cx.debug_bounds("service-test").expect("test connection");
        let cancel = cx.debug_bounds("service-cancel").expect("cancel");
        let save = cx.debug_bounds("service-save").expect("save");
        assert!((header.left() - test.left()).abs() <= px(1.));
        assert!((cancel.left() - test.right() - px(6.)).abs() <= px(1.));
        assert!((save.left() - cancel.right() - px(6.)).abs() <= px(1.));
        assert!((header.right() - save.right()).abs() <= px(1.));
        assert!(
            cx.debug_bounds("model-advanced-0").is_some(),
            "per-model advanced editor still available"
        );
        let form = keep.borrow_mut().take().unwrap();
        let after = cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                set(&form.inputs.name, "Renamed", window, cx);
                let mut profile = form.saved.profiles[0].clone();
                form.inputs.apply(&mut profile, &mut None, cx);
                form.inputs
                    .service_settings(&form.saved, &profile, false, cx)
                    .unwrap()
            })
        });
        assert_eq!(serde_json::to_value(after).unwrap(), expected);
    }

    struct RolesFixture {
        inputs: SettingsInputs,
        settings: AppSettings,
        query: String,
        editor: bool,
        events: Rc<RefCell<Vec<String>>>,
    }
    impl Render for RolesFixture {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = cx.weak_entity();
            let set = view.clone();
            let depth = view.clone();
            let cap = view.clone();
            let edit = view.clone();
            let save = view.clone();
            let del = self.events.clone();
            let actions = Rc::new(SettingsActions {
                toggle_catalog_editor: Some(Rc::new(move |_, cx| {
                    let _ = view.update(cx, |f, cx| {
                        f.editor = !f.editor;
                        cx.notify()
                    });
                })),
                set_builtin_role: Some(Rc::new(move |id, enabled, _, cx| {
                    let _ = set.update(cx, |f, cx| {
                        f.settings.set_builtin_subagent_enabled(id, enabled);
                        cx.notify()
                    });
                })),
                set_subagent_depth: Some(Rc::new(move |d, _, cx| {
                    let _ = depth.update(cx, |f, cx| {
                        f.settings.max_subagent_depth = Some(d);
                        cx.notify()
                    });
                })),
                set_max_active_subagents: Some(Rc::new(move |limit, _, cx| {
                    let _ = cap.update(cx, |f, cx| {
                        f.settings.max_active_subagents = Some(limit);
                        cx.notify();
                    });
                })),
                edit_subagent: Some(Rc::new(move |id, _, cx| {
                    let _ = edit.update(cx, |f, cx| {
                        f.editor = true;
                        f.events.borrow_mut().push(id);
                        cx.notify()
                    });
                })),
                save_subagent: Some(Rc::new(move |_, cx| {
                    let _ = save.update(cx, |f, cx| {
                        f.editor = false;
                        f.events.borrow_mut().push("save".into());
                        cx.notify()
                    });
                })),
                delete_subagent: Some(Rc::new(move |id, _, _| {
                    del.borrow_mut().push(format!("delete:{id}"));
                })),
                ..Default::default()
            });
            let mut tokens = ThemeTokens::for_mode(UiThemeMode::PiDark);
            tokens.column_width = 332.;
            div().w(px(332.)).child(render_subagents_tab(
                Locale::ZhCn,
                &self.settings,
                &self.query,
                self.editor,
                &self.inputs,
                &actions,
                &tokens,
            ))
        }
    }

    #[gpui_kit::test]
    fn builtin_role_settings_filter_toggle_depth_and_custom_controls_at_332px(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::AppContext as _;
        cx.update(gpui_kit::init);
        let keep = Rc::new(RefCell::new(None));
        let retained = keep.clone();
        let events = Rc::new(RefCell::new(Vec::new()));
        let logs = events.clone();
        let (_, cx) = cx.add_window_view(move |w, cx| {
            let view = cx.new(|cx| RolesFixture {
                inputs: SettingsInputs::new(Locale::ZhCn, w, cx),
                settings: AppSettings::default(),
                query: String::new(),
                editor: false,
                events,
            });
            retained.borrow_mut().replace(view.clone());
            Root::new(view, w, cx)
        });
        let form = keep.borrow_mut().take().unwrap();
        cx.update(|w, cx| w.draw(cx).clear(cx));
        assert!(cx.debug_bounds("builtin-role-list").is_some());
        let empty = cx.debug_bounds("custom-role-list").unwrap();
        assert!(
            empty.size.height < px(110.),
            "custom empty state is a line, not a full-page placeholder"
        );
        let full = cx.debug_bounds("role-row-builtin:explorer").unwrap();
        let label = cx.debug_bounds("role-text-builtin:explorer").unwrap();
        let switch = cx.debug_bounds("role-switch-builtin:explorer").unwrap();
        assert!(
            label.right() <= switch.left()
                && switch.right() <= full.right()
                && full.right() <= px(333.)
        );
        cx.simulate_click(switch.center(), Default::default());
        cx.update(|_, cx| {
            let state = &form.read(cx).settings;
            assert!(!state.builtin_subagent_enabled("builtin:explorer"));
            assert!(state.builtin_subagent_enabled("builtin:reviewer"));
        });
        let depth = cx
            .debug_bounds("role-depth-4")
            .expect("all runtime depths selectable");
        cx.simulate_click(depth.center(), Default::default());
        assert_eq!(
            cx.update(|_, cx| form.read(cx).settings.max_subagent_depth),
            Some(4)
        );
        cx.update(|w, cx| w.draw(cx).clear(cx));
        let zero = cx.debug_bounds("role-depth-0").unwrap();
        cx.simulate_click(zero.center(), Default::default());
        assert_eq!(
            cx.update(|_, cx| form.read(cx).settings.max_subagent_depth),
            Some(0)
        );
        cx.update(|w, cx| w.draw(cx).clear(cx));
        let cap = cx.debug_bounds("role-active-cap").unwrap();
        cx.simulate_click(cap.center(), Default::default());
        cx.update(|w, cx| w.draw(cx).clear(cx));
        let option = cx.debug_bounds("role-active-cap-2").expect("cap option");
        cx.simulate_click(option.center(), Default::default());
        cx.update(|w, cx| w.draw(cx).clear(cx));
        assert_eq!(
            cx.update(|_, cx| form.read(cx).settings.max_active_subagents),
            Some(2)
        );
        // Search the published description rather than the name/ID.
        let reviewer = quench_core::delegation::BUILTIN_ROLES
            .iter()
            .find(|r| r.id == "builtin:reviewer")
            .unwrap();
        cx.update(|w, cx| {
            form.update(cx, |f, cx| {
                f.query = reviewer.description_zh.into();
                cx.notify()
            });
            w.draw(cx).clear(cx)
        });
        assert!(cx.debug_bounds("role-row-builtin:reviewer").is_some());
        assert!(cx.debug_bounds("role-row-builtin:explorer").is_none());
        cx.update(|w, cx| {
            form.update(cx, |f, cx| {
                f.query = "team-model".into();
                f.settings
                    .custom_subagents
                    .push(quench_core::CustomSubagent {
                        id: "team".into(),
                        name: "My assistant".into(),
                        description: "local".into(),
                        system_prompt: "custom instructions".into(),
                        model: Some("team-model".into()),
                        fallback_model: None,
                    });
                cx.notify()
            });
            w.draw(cx).clear(cx)
        });
        assert!(cx.debug_bounds("custom-role-0").is_some());
        for key in [
            "subagents-toggle-editor",
            "role-save",
            "custom-role-edit-0",
            "role-save",
            "custom-role-delete-0",
        ] {
            let b = cx.debug_bounds(key).expect("custom role control");
            cx.simulate_click(b.center(), Default::default());
            cx.update(|w, cx| w.draw(cx).clear(cx));
        }
        assert_eq!(&*logs.borrow(), &["save", "team", "save", "delete:team"]);
    }

    struct DialogueHarness(Rc<RefCell<Vec<(usize, bool)>>>);
    impl Render for DialogueHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let events = self.0.clone();
            let actions = Rc::new(SettingsActions {
                set_preference: Some(Rc::new(move |pref, value, _, _| {
                    let index = match pref {
                        Preference::RunningProcess => 0,
                        Preference::ToolDurations => 1,
                        Preference::ChangedFiles => 2,
                        Preference::TurnStats => 3,
                        _ => panic!("unrelated preference changed"),
                    };
                    events.borrow_mut().push((index, value));
                })),
                ..Default::default()
            });
            div().w(px(600.)).child(render_conversation(
                Locale::En,
                &AppSettings::default(),
                true,
                &actions,
                &ThemeTokens::for_mode(UiThemeMode::PureWhite),
            ))
        }
    }

    #[gpui_kit::test]
    fn dialogue_display_settings_switches_dispatch_and_are_searchable(cx: &mut TestAppContext) {
        use gpui_kit::AppContext as _;
        cx.update(gpui_kit::init);
        let changes = Rc::new(RefCell::new(vec![]));
        let events = changes.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|_| DialogueHarness(events));
            Root::new(view, window, cx)
        });
        cx.update(|w, cx| w.draw(cx).clear(cx));
        for selector in [
            "settings-pref-DialogueRunningProcess",
            "settings-pref-DialogueToolDurations",
            "settings-pref-DialogueChangedFiles",
            "settings-pref-DialogueTurnStats",
        ] {
            let bounds = cx
                .debug_bounds(selector)
                .expect("the conversation setting must be rendered");
            cx.simulate_click(bounds.center(), Default::default());
        }
        assert_eq!(
            changes.borrow().as_slice(),
            &[(0, false), (1, false), (2, false), (3, false)]
        );
        for keyword in [
            "tool durations",
            "modified files",
            "turn stats",
            "running process",
        ] {
            assert!(
                SettingsTab::matching_tabs(keyword, Locale::En)
                    .contains(&SettingsTab::Conversation)
            );
        }
        assert!(SettingsTab::matching_tabs("plugin", Locale::En).is_empty());
        assert!(SettingsTab::matching_tabs("插件", Locale::ZhCn).is_empty());
    }

    struct LocalCatalogForm {
        tab: SettingsTab,
        query: String,
        inputs: SettingsInputs,
        events: Rc<RefCell<Vec<String>>>,
    }

    impl Render for LocalCatalogForm {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let tokens = ThemeTokens::for_mode(UiThemeMode::PiDark);
            let action = |id: &'static str| -> Handler {
                let events = self.events.clone();
                Rc::new(move |_, _| events.borrow_mut().push(id.into()))
            };
            let actions = Rc::new(SettingsActions {
                toggle_catalog_editor: Some(action("add")),
                pick_mcp_file: Some(action("file")),
                toggle_mcp_raw_json: Some(action("paste")),
                ..Default::default()
            });
            let settings = AppSettings {
                mcp_servers: vec![
                    serde_json::from_value(serde_json::json!({
                        "name":"local-docs", "command":"unused-test-fixture"
                    }))
                    .unwrap(),
                ],
                ..Default::default()
            };
            let element = match self.tab {
                SettingsTab::Skills => render_skills_tab(
                    Locale::ZhCn,
                    &settings,
                    &[SkillSummary {
                        name: "Project notes".into(),
                        id: "team/project-notes".into(),
                        toggle_key: "team/project-notes".into(),
                        origin: crate::bridge::SkillOrigin::Quench,
                        origin_root: "fixture/project/.quench/skills".into(),
                        diagnostic: None,
                        managed: true,
                        description: "test fixture".into(),
                        path: "project/skills/project-notes.md".into(),
                        source: quench_core::SkillSource::Workspace,
                    }],
                    None,
                    &self.query,
                    false,
                    &self.inputs,
                    &actions,
                    &tokens,
                )
                .into_any_element(),
                SettingsTab::Mcp => render_mcp_tab(
                    Locale::ZhCn,
                    &settings,
                    0,
                    &[],
                    &Default::default(),
                    &Default::default(),
                    &self.query,
                    false,
                    false,
                    None,
                    &self.inputs,
                    &actions,
                    &tokens,
                )
                .into_any_element(),
                _ => unreachable!(),
            };
            div().w(px(640.)).h(px(850.)).child(element)
        }
    }

    #[gpui_kit::test]
    fn local_catalog_pages_only_offer_local_actions(cx: &mut TestAppContext) {
        use gpui_kit::AppContext as _;
        cx.update(gpui_kit::init);
        let log = Rc::new(RefCell::new(Vec::<String>::new()));
        let events = log.clone();
        let keep = Rc::new(RefCell::new(None));
        let retained = keep.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| LocalCatalogForm {
                tab: SettingsTab::Skills,
                query: String::new(),
                inputs: SettingsInputs::new(Locale::ZhCn, window, cx),
                events,
            });
            retained.borrow_mut().replace(view.clone());
            Root::new(view, window, cx)
        });
        let form = keep.borrow_mut().take().unwrap();
        for (tab, button, row) in [
            (SettingsTab::Skills, "skills-toggle-editor", "local-skill-0"),
            (SettingsTab::Mcp, "mcp-toggle-editor", "local-mcp-0"),
        ] {
            cx.update(|w, cx| {
                form.update(cx, |f, cx| {
                    f.tab = tab;
                    f.query.clear();
                    cx.notify()
                });
                w.draw(cx).clear(cx)
            });
            let add = cx
                .debug_bounds(button)
                .expect("manual local resource creation");
            if tab == SettingsTab::Mcp {
                let toolbar = cx.debug_bounds("local-catalog-toolbar").unwrap();
                let space = cx.debug_bounds("local-catalog-spacer").unwrap();
                // MCP retains its local-only single-toolbar layout.
                assert!((add.left() - space.right() - px(8.)).abs() <= px(1.));
                assert!((toolbar.right() - add.right()).abs() <= px(1.));
            } else {
                let search = cx
                    .debug_bounds("skills-search")
                    .expect("local skills search");
                assert!(
                    search.right() <= add.left()
                        || search.bottom() <= add.top()
                        || add.right() <= search.left()
                        || add.bottom() <= search.top(),
                    "skill search overlaps local creation"
                );
                assert!(add.size.height >= px(28.));
            }
            assert!(
                cx.debug_bounds(row).is_some(),
                "actual configured item is listed"
            );
            cx.simulate_click(add.center(), Default::default());
            if tab == SettingsTab::Mcp {
                for name in ["mcp-pick-import", "mcp-toggle-raw-json"] {
                    let control = cx.debug_bounds(name).expect("manual import");
                    cx.simulate_click(control.center(), Default::default());
                }
            }
            cx.update(|w, cx| {
                form.update(cx, |f, cx| {
                    f.query = "unmatched".into();
                    cx.notify()
                });
                w.draw(cx).clear(cx)
            });
            assert!(cx.debug_bounds(row).is_none(), "search filters local rows");
        }
        assert_eq!(&*log.borrow(), &["add", "add", "file", "paste"]);
    }

    struct GuideHarness {
        inputs: SettingsInputs,
        called: Rc<Cell<u8>>,
    }
    impl Render for GuideHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let weak = cx.weak_entity();
            let copy = self.called.clone();
            let review = self.called.clone();
            let actions = Rc::new(SettingsActions {
                toggle_guide: Some(Rc::new(move |_, cx| {
                    let _ = weak.update(cx, |v, cx| {
                        v.inputs.agent_guide_open = !v.inputs.agent_guide_open;
                        cx.notify();
                    });
                })),
                copy_guide_instruction: Some(Rc::new(move |_, _| copy.set(copy.get() | 1))),
                review_preference: Some(Rc::new(move |_, _| review.set(review.get() | 2))),
                ..Default::default()
            });
            render_agent_guide(
                Locale::ZhCn,
                &self.inputs,
                &actions,
                &ThemeTokens::for_mode(UiThemeMode::PureWhite),
            )
            .into_any_element()
        }
    }
    #[gpui_kit::test]
    fn operations_guide_real_settings_buttons_dispatch_only_after_click(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let called = Rc::new(Cell::new(0));
        let marker = called.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let v = cx.new(|cx| GuideHarness {
                inputs: SettingsInputs::new(Locale::ZhCn, window, cx),
                called: marker,
            });
            Root::new(v, window, cx)
        });
        cx.update(|w, cx| w.draw(cx).clear(cx));
        assert_eq!(called.get(), 0);
        assert!(cx.debug_bounds("agent-guide-document").is_none());
        for id in ["agent-guide-copy", "agent-guide-review", "agent-guide-open"] {
            let b = cx.debug_bounds(id).expect("visible action in Info");
            cx.simulate_click(b.center(), Default::default());
            cx.update(|w, cx| w.draw(cx).clear(cx));
        }
        assert_eq!(called.get(), 3);
        assert!(cx.debug_bounds("agent-guide-document").is_some());
    }

    #[gpui_kit::test]
    fn form_rows_keep_switches_inline_and_wide_pickers_readable_at_both_densities(
        cx: &mut TestAppContext,
    ) {
        struct FormDemo {
            width: f32,
            mode: UiThemeMode,
        }
        impl Render for FormDemo {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let mut t = ThemeTokens::for_mode(self.mode);
                t.column_width = self.width;
                let control = |name: &'static str, width: f32| {
                    div()
                        .debug_selector(move || format!("sample-{name}"))
                        .w(px(width))
                        .h(px(28.))
                };
                div()
                    .w(px(self.width))
                    .flex()
                    .flex_col()
                    .child(form_row("Toggle", None, control("toggle", 36.), &t, true))
                    .child(form_row(
                        "Explained",
                        Some("Visible without hovering.".into()),
                        control("explained", 36.),
                        &t,
                        true,
                    ))
                    .child(settings_row("Choice", None, control("choice", 155.), &t))
                    .child(catalog_empty(
                        Icons::folder(16., t.text_secondary),
                        "No entries yet",
                        None,
                        &t,
                    ))
            }
        }
        cx.update(gpui_kit::init);
        for (mode, width) in [(UiThemeMode::PureWhite, 332.), (UiThemeMode::PiDark, 620.)] {
            let (_, w) = cx.add_window_view(move |_, _| FormDemo { width, mode });
            w.update(|w, cx| w.draw(cx).clear(cx));
            let toggle = w.debug_bounds("form-row-Toggle").unwrap();
            let choice = w.debug_bounds("form-row-Choice").unwrap();
            let handle = w.debug_bounds("sample-toggle").unwrap();
            let field = w.debug_bounds("sample-choice").unwrap();
            let empty = w.debug_bounds("settings-catalog-empty").unwrap();
            let explained = w.debug_bounds("form-row-Explained").unwrap();
            let help = w.debug_bounds("settings-row-hint-Explained").unwrap();
            let action = w.debug_bounds("sample-explained").unwrap();
            assert!(explained.contains(&help.center()) && help.right() <= action.left());
            assert_eq!(toggle.size.height, px(56.));
            assert!(handle.right() <= toggle.right() && handle.left() > toggle.center().x);
            assert!(field.right() <= choice.right());
            if width < 432. {
                assert!(choice.size.height >= px(82.) && field.left() < choice.center().x);
            } else {
                assert_eq!(choice.size.height, px(56.));
                assert!(field.left() > choice.center().x);
            }
            assert!(empty.size.height >= px(44.) && empty.size.height < px(100.));
        }
    }

    include!("settings_density_window_tests.rs");
    include!("settings_rail_hover_window_tests.rs");

    struct RailHarness {
        theme: UiThemeMode,
        rail_width: f32,
        inputs: SettingsInputs,
        background: FocusHandle,
        background_focuses: Rc<Cell<usize>>,
        _subscription: Subscription,
    }

    impl Render for RailHarness {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let tokens = ThemeTokens::for_mode(self.theme);
            div()
                .flex()
                .flex_col()
                .size_full()
                .child(
                    div()
                        .id("behind-settings")
                        .track_focus(&self.background)
                        .tab_index(0)
                        .h(px(12.)),
                )
                .child(
                    div()
                        .id("settings-test-modal")
                        .flex()
                        .flex_col()
                        .w(px(self.rail_width))
                        .h(px(180.))
                        .child(render_settings_rail(
                            Locale::En,
                            SettingsTab::Appearance,
                            &SettingsTab::ALL,
                            180.,
                            tokens.sidebar,
                            window.focused(cx),
                            &self.inputs,
                            &Rc::new(SettingsActions::default()),
                            &tokens,
                        ))
                        .focus_trap("settings-test-focus", &self.inputs.settings_scope),
                )
        }
    }

    #[gpui_kit::test]
    fn reverse_tab_wraps_inside_settings_and_reveals_the_offscreen_editor(cx: &mut TestAppContext) {
        exercise_rail_focus(cx, UiThemeMode::PureWhite, 245.);
    }

    #[gpui_kit::test]
    fn narrow_dark_settings_rail_preserves_keyboard_focus_and_minimum_row_height(
        cx: &mut TestAppContext,
    ) {
        exercise_rail_focus(cx, UiThemeMode::PiDark, 168.);
    }

    fn exercise_rail_focus(cx: &mut TestAppContext, theme: UiThemeMode, rail_width: f32) {
        cx.update(gpui_kit::init);
        let (send, receive) = std::sync::mpsc::channel();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| {
                let inputs = SettingsInputs::new(Locale::En, window, cx);
                let background = cx.focus_handle().tab_stop(true);
                let count = Rc::new(Cell::new(0));
                let subscription =
                    cx.on_focus(&background, window, |view: &mut RailHarness, _, _| {
                        view.background_focuses
                            .set(view.background_focuses.get() + 1);
                    });
                RailHarness {
                    theme,
                    rail_width,
                    inputs,
                    background,
                    background_focuses: count,
                    _subscription: subscription,
                }
            });
            send.send(view.clone()).expect("send isolated rail view");
            Root::new(view, window, cx)
        });
        let view = receive.recv().expect("receive isolated rail view");
        cx.update(|window, _| window.activate_window());
        cx.executor().run_until_parked();

        let (first, last, modal, scroll) = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            (
                view.inputs.rail_focus[SettingsTab::Appearance as usize].clone(),
                view.inputs.rail_focus[SettingsTab::Editor as usize].clone(),
                view.inputs.settings_scope.clone(),
                view.inputs.rail_scroll.clone(),
            )
        });
        // The same mounted control remains a native tab stop after a
        // pointer click; only the input modality decides whether to paint a ring.
        let target = cx.debug_bounds("settings-rail-hit-Appearance").unwrap();
        cx.simulate_mouse_move(target.center(), None, Default::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(!window.last_input_was_keyboard());
        });
        cx.simulate_click(target.center(), Default::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(!window.last_input_was_keyboard());
        });
        assert_eq!(
            target,
            cx.debug_bounds("settings-rail-hit-Appearance").unwrap()
        );
        cx.update(|window, cx| {
            first.focus(window, cx);
            window.draw(cx).clear(cx);
            assert!(first.is_focused(window));
            assert_eq!(scroll.offset().y, px(0.));
        });
        cx.simulate_keystrokes("shift-tab");
        let bottom_offset = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(last.is_focused(window));
            assert!(window.last_input_was_keyboard());
            assert!(modal.contains_focused(window, cx));
            let last_row = scroll
                .bounds_for_item(scroll.children_count() - 1)
                .expect("editor is the last rail child");
            assert!(last_row.bottom() + scroll.offset().y <= scroll.bounds().bottom() - px(5.));
            assert!(scroll.offset().y < px(0.));
            scroll.offset().y
        });
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(first.is_focused(window));
            assert!(modal.contains_focused(window, cx));
            let first_row = scroll
                .bounds_for_item(1)
                .expect("first row follows the heading");
            assert!(first_row.size.height >= px(SETTINGS_ROW_HEIGHT));
            assert!(first_row.top() + scroll.offset().y >= scroll.bounds().top() + px(5.));
            assert!(scroll.offset().y > bottom_offset);
            assert_eq!(view.read(cx).background_focuses.get(), 0);
        });
    }
}
