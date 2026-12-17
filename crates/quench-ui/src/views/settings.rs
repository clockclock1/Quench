//! Centered modal Settings drawer (`Providers` / `Appearance` / `Editor`).
//!
//! Opens over a semi-transparent backdrop (click outside or press `Esc` to dismiss). Edits the
//! in-memory copy held by `WorkbenchState::settings` and persists via `BridgeCommand::SaveSettings`
//! on the background Tokio thread.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use gpui_kit::AnimationExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, AppContext as _, Context, DismissEvent, Entity, Hsla, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement, SharedString, StatefulInteractiveElement as _, Styled,
    WeakEntity, Window, div, px,
};
use quench_core::{
    AgentMode, AppSettings, DEFAULT_AUTO_COMPACT_RATIO, DEFAULT_CONTEXT_WINDOW_TOKENS,
    DEFAULT_MAX_STEPS, DiscoveredExternalSession, MarketplaceCatalog, McpMarketEntry,
    ModeDefinition, ModeSource, ModelTuningConfig, PluginConsentScope, PluginMarketEntry,
    PluginSource, ProjectRecord, ProviderKind, ProviderProfile, ProviderTlsConfig, ReleaseAsset,
    ReleaseInfo, RemoteProbeResult, S3SyncConfig, ScheduledTask, SkillMarketEntry, StorageStats,
    ThinkingLevel, ToolPermission, TurnPermissionCeiling, WebSearchBackend, WebUiStatus,
};

use crate::bridge::{PluginSummary, SkillSummary};

use crate::i18n::{
    ALL_LOCALES, LanguageSetting, Locale, TextKey, detect_system_locale, fmt_active_budget,
    fmt_follow_system, t,
};
use crate::icons::Icons;
use crate::shortcuts::{SHORTCUT_GROUPS, effective_keystroke, pretty_keystroke, shortcuts_in};
use crate::state::{ConnectionTestState, SettingsGroup, SettingsTab, UiThemeMode};
use crate::theme::{
    CARD_RADIUS, FontScale, ITEM_RADIUS, PILL_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, TEXT_UI_PX,
    TOP_BAR_HEIGHT, ThemeTokens,
};

/// Width of the settings rail at the regular breakpoint.
pub const SETTINGS_NAV_WIDTH: f32 = 275.0;
/// Height of one settings rail row.
pub const SETTINGS_ROW_HEIGHT: f32 = 32.0;
/// Interior padding of the settings content column.
pub const SETTINGS_CONTENT_PAD_TOP: f32 = 28.0;
/// See SETTINGS_CONTENT_PAD_TOP.
pub const SETTINGS_CONTENT_PAD_RIGHT: f32 = 48.0;
/// See SETTINGS_CONTENT_PAD_TOP.
pub const SETTINGS_CONTENT_PAD_BOTTOM: f32 = 48.0;
/// See SETTINGS_CONTENT_PAD_TOP.
pub const SETTINGS_CONTENT_PAD_LEFT: f32 = 40.0;
/// Section heading size inside the content pane.
pub const SETTINGS_TITLE_PX: f32 = 22.0;
/// Maximum settings dialog width.
pub const SETTINGS_MAX_WIDTH: f32 = 1080.0;
/// Maximum settings dialog height.
pub const SETTINGS_MAX_HEIGHT: f32 = 760.0;
/// Corner radius of the settings dialog.
pub const SETTINGS_RADIUS: f32 = 16.0;

/// Compact read-only snapshot for the Projects, Plugins, Modes, and Network & Sync settings tabs.
pub struct ExtendedSettingsView<'a> {
    pub instructions: &'a [(String, usize)],
    pub memory_feedback: Option<&'a (bool, String)>,
    pub plugins: &'a [PluginSummary],
    pub modes: &'a [ModeDefinition],
    pub active_custom_mode_id: Option<&'a str>,
    pub new_mode_read_only: bool,
    pub mode_feedback: Option<&'a (bool, String)>,
    pub mcp_editor_id: Option<&'a str>,
    pub mcp_test_status: &'a HashMap<String, Option<Result<usize, String>>>,
    pub sync_feedback: Option<&'a (bool, String)>,
    pub scheduled_tasks: &'a [ScheduledTask],
    pub scheduled_runs: &'a [quench_core::ScheduledRunRecord],
    pub webui_status: Option<&'a WebUiStatus>,
    pub webui_error: Option<&'a str>,
    pub remote_probes: &'a HashMap<String, RemoteProbeResult>,
    pub latest_release: Option<&'a ReleaseInfo>,
    pub update_check_error: Option<&'a str>,
    pub checking_updates: bool,
    pub settings_search: &'a str,
    pub provider_editor_open: bool,
    pub marketplace_catalog: &'a MarketplaceCatalog,
    pub market_search: &'a str,
    pub market_feedback: Option<&'a (bool, String)>,
    pub plugin_consents: &'a BTreeMap<String, BTreeSet<PluginConsentScope>>,
    pub projects: &'a [ProjectRecord],
    pub project_query: &'a str,
    pub project_feedback: Option<&'a (bool, String)>,
    pub discovered_external_sessions: &'a [DiscoveredExternalSession],
    pub external_scan_done: bool,
    pub export_feedback: Option<&'a (bool, String)>,
    pub s3_feedback: Option<&'a (bool, String)>,
    pub relocate_feedback: Option<&'a (bool, String)>,
    pub relocate_destination: Option<&'a std::path::Path>,
    pub update_download_feedback: Option<&'a (bool, String)>,
}

/// Tracks a native picker without extending its lifetime past its trigger.
#[derive(Default)]
struct AppearancePicker {
    state: Rc<RefCell<AppearancePickerState>>,
}

#[derive(Default)]
struct AppearancePickerState {
    open: bool,
    menu: Option<WeakEntity<PopupMenu>>,
}

impl AppearancePicker {
    fn attach(
        &self,
        trigger: Button,
        build: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> impl IntoElement {
        let build_state = self.state.clone();
        let open_state = self.state.clone();
        trigger
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |menu, window, cx| {
                build_state.borrow_mut().menu = Some(cx.weak_entity());
                build(menu, window, cx)
            })
            .on_open_change(move |open, _, _| open_state.borrow_mut().open = *open)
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

#[derive(Default)]
struct AppearancePickers {
    theme: AppearancePicker,
    language: AppearancePicker,
    font: AppearancePicker,
    reply_font_scale: AppearancePicker,
    ui_font_family: AppearancePicker,
    voice_provider: AppearancePicker,
    sidebar_count: AppearancePicker,
}

/// Input entities bound by the Settings modal.
pub struct SettingsInputs {
    appearance_pickers: AppearancePickers,
    installed_fonts: Rc<[String]>,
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
    /// Visual MCP form: new server name.
    pub mcp_name: Entity<InputState>,
    /// Visual MCP form: stdio command or HTTP URL.
    pub mcp_target: Entity<InputState>,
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
    /// Network & Sync tab: encrypted sync vault path.
    pub sync_path: Entity<InputState>,
    /// Network & Sync tab: encryption passphrase (masked).
    pub sync_passphrase: Entity<InputState>,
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
    /// Automation tab: remote SSH host name.
    pub remote_name: Entity<InputState>,
    /// Automation tab: remote SSH host/IP.
    pub remote_host: Entity<InputState>,
    /// Automation tab: remote SSH username.
    pub remote_user: Entity<InputState>,
    /// Automation tab: remote SSH port.
    pub remote_port: Entity<InputState>,
    /// Optional absolute POSIX workspace root used by the saved SSH connection.
    pub remote_workspace: Entity<InputState>,
    /// Command id of the shortcut currently being recorded, if any.
    pub recording_shortcut: Option<String>,
    /// Global settings search filter input.
    pub settings_search: Entity<InputState>,
    /// Per-provider max output tokens tuning field.
    pub tuning_max_output: Entity<InputState>,
    /// Per-provider temperature tuning field.
    pub tuning_temperature: Entity<InputState>,
    /// Per-provider custom CA certificate PEM path.
    pub tls_ca_cert: Entity<InputState>,
    /// Per-provider mTLS client PEM bundle path.
    pub tls_client_pem: Entity<InputState>,
    /// Per-provider mTLS PKCS#12 path.
    pub tls_client_pfx: Entity<InputState>,
    /// New vendor account vendor slug (`openai`, `anthropic`, ...).
    pub vendor_name: Entity<InputState>,
    /// New vendor account display label/email.
    pub vendor_label: Entity<InputState>,
    /// New vendor account OAuth/access token (masked).
    pub vendor_token: Entity<InputState>,
    /// Web search backend endpoint URL or API key.
    pub web_search_arg: Entity<InputState>,
    /// Max directly activated tools when tool budget is enabled.
    pub tool_budget_max: Entity<InputState>,
    /// Dedicated image generation model name.
    pub image_gen_model: Entity<InputState>,
    /// Dedicated image generation output size.
    pub image_gen_size: Entity<InputState>,
    /// Dedicated image generation quality preset.
    pub image_gen_quality: Entity<InputState>,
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
    /// Projects tab: local destination folder for git clone.
    pub project_clone_dest: Entity<InputState>,
    /// Network tab: S3/R2 endpoint URL.
    pub s3_endpoint: Entity<InputState>,
    /// Network tab: S3/R2 region.
    pub s3_region: Entity<InputState>,
    /// Network tab: S3/R2 bucket name.
    pub s3_bucket: Entity<InputState>,
    /// Network tab: S3/R2 object key.
    pub s3_object_key: Entity<InputState>,
    /// Network tab: S3/R2 access key id.
    pub s3_access_key: Entity<InputState>,
    /// Network tab: S3/R2 secret access key (masked).
    pub s3_secret_key: Entity<InputState>,
    /// Network tab: destination directory for data relocation.
    pub relocate_dest: Entity<InputState>,
}

impl SettingsInputs {
    /// Gives the active dropdown first refusal before the parent Settings dialog closes.
    pub(crate) fn dismiss_appearance_picker(&self, cx: &mut App) -> bool {
        let pickers = &self.appearance_pickers;
        [
            &pickers.theme,
            &pickers.language,
            &pickers.font,
            &pickers.reply_font_scale,
            &pickers.ui_font_family,
            &pickers.voice_provider,
            &pickers.sidebar_count,
        ]
        .into_iter()
        .any(|picker| picker.dismiss(cx))
    }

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
    pub fn new(locale: Locale, window: &mut Window, cx: &mut App) -> Self {
        Self {
            appearance_pickers: AppearancePickers::default(),
            installed_fonts: Rc::from(cx.text_system().all_font_names().into_boxed_slice()),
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
            mcp_name: cx.new(|cx| InputState::new(window, cx).placeholder("filesystem")),
            mcp_target: cx.new(|cx| InputState::new(window, cx).placeholder("npx or https://...")),
            mcp_args: cx
                .new(|cx| InputState::new(window, cx).placeholder("-y @modelcontextprotocol/...")),
            skill_name: cx.new(|cx| InputState::new(window, cx).placeholder("Code Review")),
            skill_desc: cx.new(|cx| {
                InputState::new(window, cx).placeholder("Checklist for reviewing changes")
            }),
            skill_body: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder("Write reusable Markdown instructions...")
            }),
            subagent_name: cx.new(|cx| InputState::new(window, cx).placeholder("Code Reviewer")),
            subagent_desc: cx.new(|cx| {
                InputState::new(window, cx).placeholder("Audits diffs for regressions & edge cases")
            }),
            subagent_model: cx
                .new(|cx| InputState::new(window, cx).placeholder("claude-sonnet-4 (optional)")),
            subagent_fallback: cx
                .new(|cx| InputState::new(window, cx).placeholder("gpt-4o-mini (optional)")),
            subagent_prompt: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder("System instructions for this subagent persona...")
            }),
            global_instructions: cx.new(|cx| TextareaState::new(window, cx)),
            project_memory: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder("Persistent project facts, conventions, commands...")
            }),
            mode_name: cx.new(|cx| InputState::new(window, cx).placeholder("Security Auditor")),
            mode_desc: cx
                .new(|cx| InputState::new(window, cx).placeholder("Read-only vulnerability check")),
            mode_steps: cx.new(|cx| InputState::new(window, cx).placeholder("15")),
            mode_tools: cx
                .new(|cx| InputState::new(window, cx).placeholder("read_file, grep_search")),
            mode_body: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder("Write mode-specific system instructions...")
            }),
            proxy_url: cx
                .new(|cx| InputState::new(window, cx).placeholder("http://127.0.0.1:7890")),
            proxy_no_proxy: cx
                .new(|cx| InputState::new(window, cx).placeholder("localhost,127.0.0.1")),
            sync_path: cx
                .new(|cx| InputState::new(window, cx).placeholder("D:/Sync/quench.vault.json")),
            sync_passphrase: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("Passphrase")
            }),
            sched_name: cx.new(|cx| InputState::new(window, cx).placeholder("Nightly Test Check")),
            sched_interval: cx.new(|cx| InputState::new(window, cx).placeholder("60")),
            sched_prompt: cx.new(|cx| {
                InputState::new(window, cx).placeholder("Run cargo test and summarize failures")
            }),
            sched_model: cx.new(|cx| InputState::new(window, cx).placeholder("")),
            sched_mode: cx.new(|cx| InputState::new(window, cx).placeholder("agent / plan / goal")),
            sched_permission: cx
                .new(|cx| InputState::new(window, cx).placeholder("ask / accept-edits / auto")),
            webui_port: cx.new(|cx| InputState::new(window, cx).placeholder("17890")),
            remote_name: cx.new(|cx| InputState::new(window, cx).placeholder("Build Server")),
            remote_host: cx.new(|cx| InputState::new(window, cx).placeholder("192.168.1.50")),
            remote_user: cx.new(|cx| InputState::new(window, cx).placeholder("ubuntu")),
            remote_port: cx.new(|cx| InputState::new(window, cx).placeholder("22")),
            remote_workspace: cx
                .new(|cx| InputState::new(window, cx).placeholder("/srv/workspace")),
            recording_shortcut: None,
            settings_search: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t(locale, TextKey::SettingsSearchPlaceholder))
            }),
            tuning_max_output: cx.new(|cx| InputState::new(window, cx).placeholder("8192")),
            tuning_temperature: cx.new(|cx| InputState::new(window, cx).placeholder("0.7")),
            tls_ca_cert: cx.new(|cx| InputState::new(window, cx).placeholder("/path/to/ca.pem")),
            tls_client_pem: cx
                .new(|cx| InputState::new(window, cx).placeholder("/path/to/client.pem")),
            tls_client_pfx: cx
                .new(|cx| InputState::new(window, cx).placeholder("/path/to/client.p12")),
            vendor_name: cx.new(|cx| InputState::new(window, cx).placeholder("openai / anthropic")),
            vendor_label: cx.new(|cx| InputState::new(window, cx).placeholder("Work account")),
            vendor_token: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("Token")
            }),
            web_search_arg: cx
                .new(|cx| InputState::new(window, cx).placeholder("https://... or API key")),
            tool_budget_max: cx.new(|cx| InputState::new(window, cx).placeholder("18")),
            image_gen_model: cx.new(|cx| InputState::new(window, cx).placeholder("gpt-image-1")),
            image_gen_size: cx.new(|cx| InputState::new(window, cx).placeholder("1024x1024")),
            image_gen_quality: cx
                .new(|cx| InputState::new(window, cx).placeholder("standard / hd")),
            voice_stt_model: cx.new(|cx| InputState::new(window, cx).placeholder("whisper-1")),
            voice_language: cx.new(|cx| InputState::new(window, cx).placeholder("zh / en")),
            voice_local_bin: cx.new(|cx| InputState::new(window, cx).placeholder("whisper-cli")),
            voice_local_model: cx
                .new(|cx| InputState::new(window, cx).placeholder("ggml-base.bin")),
            external_grant_path: cx
                .new(|cx| InputState::new(window, cx).placeholder("D:/shared-lib")),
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
            s3_endpoint: cx.new(|cx| {
                InputState::new(window, cx).placeholder("https://s3.us-east-1.amazonaws.com")
            }),
            s3_region: cx.new(|cx| InputState::new(window, cx).placeholder("us-east-1")),
            s3_bucket: cx.new(|cx| InputState::new(window, cx).placeholder("my-quench-sync")),
            s3_object_key: cx
                .new(|cx| InputState::new(window, cx).placeholder("quench/settings.vault.json")),
            s3_access_key: cx.new(|cx| InputState::new(window, cx).placeholder("AKIA...")),
            s3_secret_key: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("Secret")
            }),
            relocate_dest: cx.new(|cx| InputState::new(window, cx).placeholder("D:/QuenchData")),
        }
    }

    /// Populates the Studio inputs (TLS, tuning, AI capabilities) from `settings` and `profile_id`.
    pub fn load_studio(
        &self,
        settings: &AppSettings,
        profile_id: Option<&str>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let tuning = profile_id
            .and_then(|id| settings.provider_tuning.get(id))
            .cloned()
            .unwrap_or_default();
        set(
            &self.tuning_max_output,
            &tuning
                .max_output_tokens
                .map(|v| v.to_string())
                .unwrap_or_default(),
            window,
            cx,
        );
        set(
            &self.tuning_temperature,
            &tuning
                .temperature
                .map(|v| format!("{v:.2}"))
                .unwrap_or_default(),
            window,
            cx,
        );
        let tls = profile_id
            .and_then(|id| settings.provider_tls.get(id))
            .cloned()
            .unwrap_or_default();
        set(&self.tls_ca_cert, &tls.ca_cert_path, window, cx);
        set(
            &self.tls_client_pem,
            &tls.client_identity_pem_path,
            window,
            cx,
        );
        set(&self.tls_client_pfx, &tls.client_pfx_path, window, cx);

        let ws_arg = match &settings.web_search_backend {
            WebSearchBackend::DuckDuckGo => String::new(),
            WebSearchBackend::Searxng { base_url } => base_url.clone(),
            WebSearchBackend::Tavily { api_key } | WebSearchBackend::Brave { api_key } => {
                api_key.clone()
            }
        };
        set(&self.web_search_arg, &ws_arg, window, cx);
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
        set(&self.s3_endpoint, &settings.s3_sync.endpoint, window, cx);
        set(&self.s3_region, &settings.s3_sync.region, window, cx);
        set(&self.s3_bucket, &settings.s3_sync.bucket, window, cx);
        set(
            &self.s3_object_key,
            &settings.s3_sync.object_key,
            window,
            cx,
        );
        set(
            &self.s3_access_key,
            &settings.s3_sync.access_key_id,
            window,
            cx,
        );
        set(
            &self.s3_secret_key,
            &settings.s3_sync.secret_access_key,
            window,
            cx,
        );
    }

    /// Reads S3/R2 sync fields from the Network tab inputs.
    pub fn read_s3_config(&self, existing: &S3SyncConfig, cx: &App) -> S3SyncConfig {
        let mut cfg = existing.clone();
        cfg.endpoint = read(&self.s3_endpoint, cx).trim().to_string();
        let region = read(&self.s3_region, cx).trim().to_string();
        cfg.region = if region.is_empty() {
            "us-east-1".to_string()
        } else {
            region
        };
        cfg.bucket = read(&self.s3_bucket, cx).trim().to_string();
        let key = read(&self.s3_object_key, cx).trim().to_string();
        cfg.object_key = if key.is_empty() {
            "quench/settings.vault.json".to_string()
        } else {
            key
        };
        cfg.access_key_id = read(&self.s3_access_key, cx).trim().to_string();
        let secret = read(&self.s3_secret_key, cx).trim().to_string();
        if !secret.is_empty() {
            cfg.secret_access_key = secret;
        }
        cfg
    }

    /// Reads per-provider TLS & tuning inputs into `settings` for `profile_id`.
    pub fn apply_provider_studio(&self, settings: &mut AppSettings, profile_id: &str, cx: &App) {
        let tuning = ModelTuningConfig {
            max_output_tokens: read(&self.tuning_max_output, cx).trim().parse::<u32>().ok(),
            temperature: read(&self.tuning_temperature, cx)
                .trim()
                .parse::<f32>()
                .ok()
                .map(|v| v.clamp(0.0, 2.0)),
            default_thinking: settings
                .provider_tuning
                .get(profile_id)
                .and_then(|t| t.default_thinking),
        };
        if tuning.max_output_tokens.is_some()
            || tuning.temperature.is_some()
            || tuning.default_thinking.is_some()
        {
            settings
                .provider_tuning
                .insert(profile_id.to_string(), tuning);
        } else {
            settings.provider_tuning.remove(profile_id);
        }

        let tls = ProviderTlsConfig {
            ca_cert_path: read(&self.tls_ca_cert, cx).trim().to_string(),
            client_identity_pem_path: read(&self.tls_client_pem, cx).trim().to_string(),
            client_pfx_path: read(&self.tls_client_pfx, cx).trim().to_string(),
        };
        if !tls.ca_cert_path.is_empty()
            || !tls.client_identity_pem_path.is_empty()
            || !tls.client_pfx_path.is_empty()
        {
            settings.provider_tls.insert(profile_id.to_string(), tls);
        } else {
            settings.provider_tls.remove(profile_id);
        }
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
        let img_model = read(&self.image_gen_model, cx).trim().to_string();
        if !img_model.is_empty() {
            settings.image_gen.model = img_model;
        }
        let img_size = read(&self.image_gen_size, cx).trim().to_string();
        if !img_size.is_empty() {
            settings.image_gen.size = img_size;
        }
        settings.image_gen.quality = read(&self.image_gen_quality, cx).trim().to_string();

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
type PageSizeHandler = Rc<dyn Fn(u8, &mut Window, &mut App)>;
type PreferenceHandler = Rc<dyn Fn(Preference, bool, &mut Window, &mut App)>;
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
type MoveProfileHandler = Rc<dyn Fn(String, isize, &mut Window, &mut App)>;
type CapabilityHandler = Rc<dyn Fn(String, bool, &mut Window, &mut App)>;
type AgentModeHandler = Rc<dyn Fn(AgentMode, &mut Window, &mut App)>;
type DefaultPermissionHandler = Rc<dyn Fn(quench_core::PermissionMode, &mut Window, &mut App)>;
type ArchiveDaysHandler = Rc<dyn Fn(Option<u16>, &mut Window, &mut App)>;
type ThinkingLevelHandler = Rc<dyn Fn(ThinkingLevel, &mut Window, &mut App)>;
type CeilingHandler = Rc<dyn Fn(TurnPermissionCeiling, &mut Window, &mut App)>;
type MarketPluginHandler = Rc<dyn Fn(PluginMarketEntry, &mut Window, &mut App)>;
type MarketMcpHandler = Rc<dyn Fn(McpMarketEntry, &mut Window, &mut App)>;
type MarketSkillHandler = Rc<dyn Fn(SkillMarketEntry, &mut Window, &mut App)>;
type PluginConsentHandler = Rc<dyn Fn(String, PluginConsentScope, bool, &mut Window, &mut App)>;
type ProxyModeHandler = Rc<dyn Fn(quench_core::config::NetworkProxyMode, &mut Window, &mut App)>;
type ProjectFlagsHandler = Rc<dyn Fn(String, Option<bool>, Option<bool>, &mut Window, &mut App)>;
type UpdateAssetHandler = Rc<dyn Fn(ReleaseAsset, &mut Window, &mut App)>;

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
    SidebarRunningIndicators,
    SidebarSessionTimestamps,
    SidebarRunningBadge,
    SidebarPlugins,
    SidebarImport,
    Microphone,
}

/// Intents emitted by the Settings modal.
#[derive(Clone, Default)]
pub struct SettingsActions {
    pub(crate) focus: SettingsFocus,
    pub(crate) set_preference: Option<PreferenceHandler>,
    pub(crate) set_sidebar_page_size: Option<PageSizeHandler>,
    pub(crate) reset_shortcuts: Option<Handler>,
    pub(crate) set_voice_provider: Option<ProfileHandler>,
    pub(crate) set_ui_font: Option<ProfileHandler>,
    pub(crate) set_reply_font_scale: Option<FontScaleHandler>,
    pub(crate) save_error: Option<String>,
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
    /// Fetches live model IDs from `GET <api_base>/models`.
    pub fetch_models: Option<Handler>,
    /// Applies one fetched model ID to the current model input & profile.
    pub pick_fetched_model: Option<ProfileHandler>,
    /// Toggles showing collapsible thinking blocks in the timeline.
    pub set_show_thinking: Option<BoolHandler>,
    /// Adds one MCP server from the visual MCP form.
    pub add_mcp_server: Option<Handler>,
    /// Removes one MCP server by name.
    pub remove_mcp_server: Option<ProfileHandler>,
    /// Load one saved server into the visual editor.
    pub edit_mcp_server: Option<ProfileHandler>,
    /// Discard the current visual form draft.
    pub reset_mcp_form: Option<Handler>,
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
    /// Toggles the raw JSON disclosure inside the MCP tab.
    pub toggle_mcp_raw_json: Option<Handler>,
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
    /// Toggles whether a plugin name is enabled.
    pub toggle_plugin: Option<ProfileHandler>,
    /// Refreshes project instructions, plugins, and custom modes.
    pub refresh_project_context: Option<Handler>,
    /// Toggles the read-only flag in the new-mode form.
    pub toggle_new_mode_read_only: Option<Handler>,
    /// Saves a new workspace custom mode from the Modes tab form.
    pub save_workspace_mode: Option<Handler>,
    /// Opens a project mode in the form without changing its identity.
    pub edit_workspace_mode: Option<ProfileHandler>,
    /// Loads a new unsaved project copy of a mode.
    pub duplicate_workspace_mode: Option<ProfileHandler>,
    /// Deletes a workspace custom mode by id.
    pub delete_workspace_mode: Option<ProfileHandler>,
    /// Activates (or clears) a custom mode by id on the live session.
    pub activate_custom_mode: Option<ProfileHandler>,
    /// Toggles network proxy enabled state and persists it.
    pub set_proxy_mode: Option<ProxyModeHandler>,
    /// Saves proxy URL & bypass hosts.
    pub save_proxy: Option<Handler>,
    /// Toggles encrypted local credential vault mode (`$VAULT:<id>`).
    pub toggle_credential_vault: Option<BoolHandler>,
    /// Pushes encrypted settings bundle to `sync_path`.
    pub sync_push: Option<Handler>,
    /// Pulls and restores settings from `sync_path`.
    pub sync_pull: Option<Handler>,
    /// Adds a recurring scheduled task from the Automation tab form.
    pub add_scheduled_task: Option<Handler>,
    /// Triggers one scheduled task immediately by id.
    pub run_scheduled_task: Option<ProfileHandler>,
    /// Opens the transcript associated with one run history entry.
    pub open_scheduled_run: Option<ProfileHandler>,
    /// Deletes a scheduled task by id.
    pub delete_scheduled_task: Option<ProfileHandler>,
    /// Starts the LAN WebUI HTTP server.
    pub start_webui: Option<Handler>,
    /// Stops the LAN WebUI HTTP server.
    pub stop_webui: Option<Handler>,
    /// Copies the LAN WebUI pairing URL to the clipboard.
    pub copy_webui_url: Option<ProfileHandler>,
    /// Adds a remote SSH host from the Automation tab form.
    pub add_remote_host: Option<Handler>,
    /// Probes SSH connectivity to a remote host by id.
    pub probe_remote_host: Option<ProfileHandler>,
    /// Deletes a remote SSH host by id.
    pub delete_remote_host: Option<ProfileHandler>,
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
    /// Toggles the provider profile editor card in Providers Studio.
    pub toggle_provider_editor: Option<Handler>,
    /// Sets the given profile id as the active default profile immediately.
    pub activate_profile_id: Option<ProfileHandler>,
    /// Reorders a profile by `(profile_id, delta)`.
    pub move_profile: Option<MoveProfileHandler>,
    /// Deletes a profile by id directly from the service card.
    pub delete_profile_by_id: Option<ProfileHandler>,
    /// Toggles a capability flag (`vision` / `tools` / `reasoning`) on the edited profile.
    pub toggle_profile_capability: Option<CapabilityHandler>,
    /// Adds a new vendor account from the Vendor Accounts form.
    pub add_vendor_account: Option<Handler>,
    /// Removes a vendor account by id.
    pub remove_vendor_account: Option<ProfileHandler>,
    /// Sets the default AgentMode persisted in settings.
    pub set_default_agent_mode: Option<AgentModeHandler>,
    /// Sets the permission policy for newly opened sessions.
    pub set_default_permission_mode: Option<DefaultPermissionHandler>,
    /// Sets the number of inactive days before startup archival.
    pub set_session_archive_days: Option<ArchiveDaysHandler>,
    /// Sets the default ThinkingLevel persisted in settings.
    pub set_default_thinking_level: Option<ThinkingLevelHandler>,
    /// Switches the active WebSearchBackend variant (`duckduckgo` / `searxng` / `tavily` / `brave`).
    pub select_web_search_backend: Option<ProfileHandler>,
    /// Toggles dynamic tool budget policy.
    pub toggle_tool_budget: Option<BoolHandler>,
    /// Toggles local whisper-cli preference.
    pub toggle_local_whisper: Option<BoolHandler>,
    /// Saves AI & Capabilities form fields (web search arg, tool budget, image gen, voice).
    pub save_ai_settings: Option<Handler>,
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
    /// Installs a marketplace plugin bundle.
    pub install_market_plugin: Option<MarketPluginHandler>,
    /// Uninstalls a user plugin by id.
    pub uninstall_market_plugin: Option<ProfileHandler>,
    /// Installs a marketplace MCP server into `AppSettings::mcp_servers`.
    pub install_market_mcp: Option<MarketMcpHandler>,
    /// Installs a marketplace skill into the workspace.
    pub install_market_skill: Option<MarketSkillHandler>,
    /// Grants or revokes one plugin permission consent scope.
    pub set_plugin_consent: Option<PluginConsentHandler>,
    /// Opens a registered project directory as the active workspace.
    pub open_project_workspace: Option<ProfileHandler>,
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
    /// Encrypts and pushes settings to S3/R2 storage.
    pub s3_sync_push: Option<Handler>,
    /// Pulls and decrypts settings from S3/R2 storage.
    pub s3_sync_pull: Option<Handler>,
    /// Copies Quench's data directory to a new destination.
    pub relocate_data_dir: Option<Handler>,
    /// Pick the destination directory without initiating a copy.
    pub choose_relocate_dir: Option<Handler>,
    /// Commit or dismiss the visible data-copy confirmation.
    pub confirm_relocate_dir: Option<BoolHandler>,
    /// Downloads, verifies SHA-256, and launches a platform release update.
    pub download_install_update: Option<UpdateAssetHandler>,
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
        SettingsTab::CloudSync => IconName::CloudDownload,
        SettingsTab::RemoteHosts => IconName::Globe,
        SettingsTab::Info => IconName::Info,
        SettingsTab::Plugins => IconName::Puzzle,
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

fn experimental(tab: SettingsTab) -> bool {
    matches!(tab, SettingsTab::CloudSync | SettingsTab::RemoteHosts)
}

fn experimental_badge(locale: Locale, tokens: &ThemeTokens) -> impl IntoElement {
    div()
        .flex_none()
        .rounded(px(PILL_RADIUS))
        .px(px(6.))
        .text_size(px(TEXT_MICRO_PX))
        .text_color(tokens.accent)
        .bg(tokens.accent.opacity(0.11))
        .child(t(locale, TextKey::SettingsExperimental))
}

fn dialog_size(width: f32, height: f32) -> (f32, f32, f32) {
    let compact = width < 760.;
    let margins = if compact { 24. } else { 48. };
    (
        (width - margins).clamp(0., SETTINGS_MAX_WIDTH),
        (height - TOP_BAR_HEIGHT - margins).clamp(0., SETTINGS_MAX_HEIGHT),
        if compact { 200. } else { SETTINGS_NAV_WIDTH },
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

    let matched_tabs =
        super::search_modal::matching_settings_destinations(extended.settings_search, locale);
    let (modal_width, modal_height, rail_width) = dialog_size(viewport_width, viewport_height);
    let compact = viewport_width < 760.;
    let mut nav = div()
        .id("settings-nav-scroll")
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .pt(px(14.))
        .px(px(10.))
        .pb(px(24.));
    if matched_tabs.is_empty() {
        nav = nav.child(
            div()
                .px(px(10.))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_muted)
                .child(t(locale, TextKey::NoMatchingResults)),
        );
    }
    for group in SettingsGroup::ALL {
        let group_tabs: Vec<SettingsTab> = matched_tabs
            .iter()
            .copied()
            .filter(|tab| tab.group() == group)
            .collect();
        if group_tabs.is_empty() {
            continue;
        }
        let mut section = div().flex().flex_col().gap(px(2.0)).w_full().child(
            Label::new(t(locale, group.text_key()))
                .id(SharedString::from(format!("settings-grp-{group:?}")))
                .px(px(12.0))
                .pb(px(4.0))
                .text_size(px(TEXT_MICRO_PX))
                .text_color(tokens.text_muted),
        );
        for tab in group_tabs {
            let selected = tab == active_tab;
            let actions_ref = actions.clone();
            let bg = if selected {
                tokens.accent.opacity(0.13)
            } else {
                tokens.sidebar
            };
            let fg = if selected {
                tokens.accent
            } else {
                tokens.text_secondary
            };
            section = section.child(
                Button::new(SharedString::from(format!("settings-tab-{tab:?}")))
                    .ghost()
                    .tab_stop(true)
                    .accessibility_label(tab_label(locale, tab))
                    .rounded(px(12.))
                    .h(px(SETTINGS_ROW_HEIGHT))
                    .w_full()
                    .px(px(10.))
                    .bg(bg)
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
                            .gap(px(10.))
                            .child(tab_icon(tab, 16., fg))
                            .child(
                                Label::new(tab_label(locale, tab))
                                    .id(SharedString::from(format!("settings-tab-lbl-{tab:?}")))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_size(px(TEXT_UI_PX))
                                    .text_color(fg),
                            )
                            .children(
                                (experimental(tab) && viewport_width >= 760.)
                                    .then(|| experimental_badge(locale, tokens)),
                            ),
                    ),
            );
        }
        nav = nav.child(section);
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
            extended.provider_editor_open,
            fetching_models,
            fetched_models_error,
            context_window_tokens,
            auto_compact_ratio,
            inputs,
            &actions,
            tokens,
        )
        .into_any_element(),
        SettingsTab::Mcp => div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .w_full()
            .child(render_mcp_tab(
                locale,
                settings,
                mcp_connected_tools,
                mcp_failures,
                mcp_oauth_status,
                extended.mcp_editor_id,
                extended.mcp_test_status,
                mcp_raw_json_open || actions.focus.key == Some(TextKey::McpServersLabel),
                external_import_feedback,
                inputs,
                &actions,
                tokens,
            ))
            .child(crate::views::settings_market::render_mcp_marketplace(
                locale,
                settings,
                extended.marketplace_catalog,
                extended.market_search,
                extended.market_feedback,
                &actions,
                tokens,
            ))
            .into_any_element(),
        SettingsTab::Skills => div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .w_full()
            .child(render_skills_tab(
                locale,
                settings,
                discovered_skills,
                skill_save_feedback,
                inputs,
                &actions,
                tokens,
            ))
            .child(crate::views::settings_market::render_skill_marketplace(
                locale,
                extended.marketplace_catalog,
                extended.market_search,
                extended.market_feedback,
                &actions,
                tokens,
            ))
            .into_any_element(),
        SettingsTab::Subagents => div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .w_full()
            .child(render_subagents_tab(
                locale, settings, inputs, &actions, tokens,
            ))
            .child(render_subagent_depth(
                locale,
                settings
                    .max_subagent_depth
                    .unwrap_or(quench_core::DEFAULT_MAX_SUBAGENT_DEPTH),
                &actions,
                tokens,
            ))
            .into_any_element(),
        SettingsTab::Projects => crate::views::settings_market::render_projects_manager(
            locale,
            extended.projects,
            extended.project_query,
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
        SettingsTab::Plugins => div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .w_full()
            .child(render_plugins_tab(
                locale,
                settings,
                extended.plugins,
                &actions,
                tokens,
            ))
            .child(crate::views::settings_market::render_plugin_marketplace(
                locale,
                extended.marketplace_catalog,
                extended.market_search,
                extended.plugins,
                extended.plugin_consents,
                extended.market_feedback,
                &actions,
                tokens,
            ))
            .into_any_element(),
        SettingsTab::Modes => render_modes_tab(
            locale,
            extended.modes,
            extended.active_custom_mode_id,
            extended.new_mode_read_only,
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
            .child(crate::views::settings_market::render_data_relocation(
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
        SettingsTab::CloudSync => div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .w_full()
            .child(
                actions.focus.mark(
                    settings_card(tokens)
                        .child(super::settings_system::heading(
                            if super::settings_system::zh(locale) {
                                "备份加密"
                            } else {
                                "Backup encryption"
                            },
                            tokens,
                        ))
                        .child(field(
                            "net_sync_pass",
                            t(locale, TextKey::SyncPassphraseLabel),
                            &inputs.sync_passphrase,
                            tokens,
                        )),
                    &[TextKey::EncryptedSyncTitle],
                    tokens,
                ),
            )
            .child(crate::views::settings_market::render_cloud_sync(
                locale,
                extended.s3_feedback,
                inputs,
                &actions,
                tokens,
            ))
            .child(render_encrypted_backup(
                locale,
                extended.sync_feedback,
                inputs,
                &actions,
                tokens,
            ))
            .into_any_element(),
        SettingsTab::RemoteHosts => render_remote_hosts(
            locale,
            settings,
            extended.remote_probes,
            inputs,
            &actions,
            tokens,
        )
        .into_any_element(),
        SettingsTab::Info => div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .w_full()
            .child(super::settings_system::about_hero(locale, tokens))
            .child(render_info(
                locale,
                extended.latest_release,
                extended.update_check_error,
                extended.checking_updates,
                extended.update_download_feedback,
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
            inputs,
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
                crate::views::settings_market::render_external_sessions_and_export(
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
    let modal = div()
        .id("settings-studio")
        .relative()
        .flex()
        .flex_row()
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
        .child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .w(px(rail_width.min((modal_width - 180.).max(100.))))
                .h_full()
                .bg(tokens.sidebar)
                .child(
                    div().px(px(14.)).pt(px(12.)).pb(px(6.)).child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .h(px(32.))
                            .px(px(10.))
                            .rounded(px(PILL_RADIUS))
                            .bg(tokens.tile)
                            .child(Icons::search(14., tokens.text_muted))
                            .child(
                                div().flex_1().min_w(px(0.)).child(
                                    Input::new(&inputs.settings_search)
                                        .appearance(false)
                                        .bordered(false),
                                ),
                            ),
                    ),
                )
                .child(nav),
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
                        .id(("settings-body-scroll", active_tab as usize))
                        .track_scroll(&actions.focus.scroll)
                        .flex()
                        .flex_col()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .overflow_y_scroll()
                        .pl(px(if compact {
                            20.
                        } else {
                            SETTINGS_CONTENT_PAD_LEFT
                        }))
                        .pr(px(if compact {
                            20.
                        } else {
                            SETTINGS_CONTENT_PAD_RIGHT
                        }))
                        .pt(px(if compact {
                            24.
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
                                .gap(px(22.))
                                .w_full()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(14.))
                                        .pr(px(30.))
                                        .child(
                                            div()
                                                .flex_none()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .size(px(38.))
                                                .rounded(px(12.))
                                                .bg(tokens.accent.opacity(0.12))
                                                .child(tab_icon(active_tab, 20., tokens.accent)),
                                        )
                                        .child(
                                            Label::new(section_title)
                                                .id("settings-section-title")
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .text_size(px(SETTINGS_TITLE_PX))
                                                .text_color(tokens.text_primary),
                                        )
                                        .children(
                                            experimental(active_tab)
                                                .then(|| experimental_badge(locale, tokens)),
                                        ),
                                )
                                .child(body)
                                .with_animation(
                                    ("settings-tab-in", active_tab as usize),
                                    crate::motion::surface_in(),
                                    |el, p| el.opacity(p),
                                ),
                        ),
                )
                .children(actions.save_error.clone().map(|error| {
                    div()
                        .flex_none()
                        .w_full()
                        .px(px(16.))
                        .py(px(8.))
                        .bg(tokens.status_error.opacity(0.10))
                        .text_color(tokens.status_error)
                        .text_size(px(TEXT_SMALL_PX))
                        .child(error)
                }))
                .children((active_tab == SettingsTab::Providers).then(|| {
                    let can_delete = settings.profiles.len() > 1 && editing_profile_id.is_some();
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
                                                    call(&actions.delete_profile, window, cx)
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
                                ),
                        )
                })),
        )
        .child(
            div().absolute().top(px(12.)).right(px(12.)).child(
                Button::new("settings-close")
                    .icon(Icons::close(14., tokens.text_secondary))
                    .small()
                    .ghost()
                    .tab_stop(true)
                    .accessibility_label(t(locale, TextKey::CloseSettings))
                    .tooltip(t(locale, TextKey::CloseSettings))
                    .on_click(move |_, window, cx| call(&close_button.close, window, cx)),
            ),
        );

    div()
        .id("settings-overlay")
        .absolute()
        .top(px(TOP_BAR_HEIGHT))
        .left_0()
        .right_0()
        .bottom_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(tokens.scrim)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| call(&close_scrim.close, window, cx))
        .child(modal)
}

#[allow(clippy::too_many_arguments)]
fn render_providers_tab(
    locale: Locale,
    settings: &AppSettings,
    editing_profile_id: Option<&str>,
    onboarding: bool,
    provider_editor_open: bool,
    fetching_models: bool,
    fetched_models_error: Option<&str>,
    context_window_tokens: u32,
    auto_compact_ratio: f32,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let expanded = !onboarding || actions.focus.advanced;
    let edited = editing_profile(settings, editing_profile_id);
    let current_kind = edited
        .as_ref()
        .map(|profile| profile.kind)
        .unwrap_or_default();
    let mut kind_chips = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .min_w(px(0.))
        .gap(px(6.0));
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
    let show_editor = provider_editor_open || onboarding || settings.profiles.len() <= 1;

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .child(
            crate::views::settings_studio::render_providers_studio_header_and_cards(
                locale,
                settings,
                editing_profile_id,
                show_editor,
                actions,
                tokens,
            ),
        )
        .children(show_editor.then(|| {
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
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            Label::new(t(locale, TextKey::EditServiceTitle))
                                .id("studio-edit-service-heading")
                                .text_size(px(TEXT_UI_PX))
                                .text_color(tokens.text_primary),
                        )
                        .child(kind_chips),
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
                .child({
                    let fetched_models = editing_profile(settings, editing_profile_id)
                        .map(|p| p.available_models)
                        .unwrap_or_default();
                    let fetch_actions = actions.clone();
                    let mut models_box = div().flex().flex_col().gap(px(6.0)).w_full().child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                Label::new(t(locale, TextKey::ProviderModelsLabel))
                                    .id("settings-models-heading")
                                    .text_size(px(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted),
                            )
                            .child(
                                Button::new("settings-fetch-models")
                                    .icon(Icons::refresh(11.0, tokens.text_secondary))
                                    .label(if fetching_models {
                                        t(locale, TextKey::FetchingModels)
                                    } else {
                                        t(locale, TextKey::FetchModels)
                                    })
                                    .xsmall()
                                    .outline()
                                    .on_click(move |_, window, cx| {
                                        call(&fetch_actions.fetch_models, window, cx)
                                    }),
                            ),
                    );
                    if let Some(err) = fetched_models_error {
                        models_box = models_box.child(
                            Label::new(SharedString::from(err.to_string()))
                                .id("settings-fetch-models-err")
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.status_error),
                        );
                    }
                    if !fetched_models.is_empty() {
                        let current_model = editing_profile(settings, editing_profile_id)
                            .map(|p| p.model)
                            .unwrap_or_default();
                        let mut chips = div()
                            .id("settings-fetched-models")
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .max_h(px(110.0))
                            .overflow_y_scroll();
                        for (idx, model_id) in fetched_models.iter().take(40).enumerate() {
                            let is_active = model_id == &current_model;
                            let picked = model_id.clone();
                            let pick_actions = actions.clone();
                            let hover_bg = tokens.tile_hover;
                            chips = chips.child(
                                div()
                                    .id(SharedString::from(format!("fetched-model-{idx}")))
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(PILL_RADIUS))
                                    .bg(if is_active {
                                        tokens.active
                                    } else {
                                        tokens.surface_deep
                                    })
                                    .border_1()
                                    .border_color(if is_active {
                                        tokens.accent
                                    } else {
                                        tokens.border_subtle
                                    })
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(move |_, window, cx| {
                                        if let Some(cb) = &pick_actions.pick_fetched_model {
                                            cb(picked.clone(), window, cx);
                                        }
                                    })
                                    .child(
                                        Label::new(SharedString::from(model_id.clone()))
                                            .id(SharedString::from(format!("fetched-m-lbl-{idx}")))
                                            .text_size(px(TEXT_MICRO_PX))
                                            .text_color(if is_active {
                                                tokens.text_primary
                                            } else {
                                                tokens.text_secondary
                                            }),
                                    ),
                            );
                        }
                        models_box = models_box.child(chips);
                    }
                    models_box
                })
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
                )
        }))
        .child(
            crate::views::settings_studio::render_provider_advanced_and_accounts(
                locale,
                settings,
                edited.as_ref(),
                inputs,
                actions,
                tokens,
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

#[allow(clippy::too_many_arguments)]
fn render_mcp_tab(
    locale: Locale,
    settings: &AppSettings,
    connected_tools: usize,
    failures: &[(String, String)],
    oauth_status: &std::collections::HashMap<String, crate::bridge::McpOAuthStatus>,
    editing_id: Option<&str>,
    test_status: &HashMap<String, Option<Result<usize, String>>>,
    raw_json_open: bool,
    import_feedback: Option<&str>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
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
                Label::new(SharedString::from(format!(
                    "{} · {} tools",
                    settings.mcp_servers.len(),
                    connected_tools
                )))
                .id("mcp-tools-badge")
                .text_size(px(TEXT_MICRO_PX))
                .text_color(if connected_tools > 0 {
                    tokens.status_ok
                } else {
                    tokens.text_muted
                }),
            ),
    );

    if settings.mcp_servers.is_empty() {
        server_list = server_list.child(
            Label::new(t(locale, TextKey::McpEmptyState))
                .id("mcp-empty-label")
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_muted),
        );
    } else {
        for (idx, server) in settings.mcp_servers.iter().enumerate() {
            let name = server.name.clone();
            let transport_badge = if server.url.is_some() {
                "HTTP"
            } else {
                "stdio"
            };
            let target_summary = server.url.clone().unwrap_or_else(|| {
                if server.args.is_empty() {
                    server.command.clone()
                } else {
                    format!("{} {}", server.command, server.args.join(" "))
                }
            });
            let fail_msg = failures
                .iter()
                .find(|(n, _)| n == &server.name)
                .map(|(_, err)| err.clone());
            let remove_actions = actions.clone();
            let remove_name = name.clone();
            let oauth_actions = actions.clone();
            let oauth_name = name.clone();
            let oauth = oauth_status.get(&name);
            let probe = test_status.get(&name);
            let row_actions = actions.clone();
            let row_name = name.clone();
            let disabled = server.disabled;
            server_list = server_list.child(
                div()
                    .id(SharedString::from(format!("mcp-server-card-{idx}")))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .p(px(10.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(tokens.surface_deep)
                    .border_1()
                    .border_color(if fail_msg.is_some() {
                        tokens.status_error.opacity(0.6)
                    } else {
                        tokens.border_subtle
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .child(div().size(px(7.0)).rounded_full().bg(
                                        if disabled {
                                            tokens.text_muted
                                        } else if fail_msg.is_some() {
                                            tokens.status_error
                                        } else {
                                            tokens.status_ok
                                        },
                                    ))
                                    .child(
                                        Label::new(SharedString::from(name))
                                            .id(SharedString::from(format!("mcp-name-{idx}")))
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
                                                Label::new(transport_badge)
                                                    .text_size(px(TEXT_MICRO_PX))
                                                    .text_color(tokens.text_muted),
                                            ),
                                    ),
                            )
                            .when(server.is_http() && !disabled, |row| {
                                use crate::bridge::McpOAuthStatus;
                                let pending = matches!(oauth, Some(McpOAuthStatus::Pending));
                                let signed_in = matches!(oauth, Some(McpOAuthStatus::SignedIn));
                                let text = match (locale, pending, signed_in) {
                                    (Locale::ZhCn, true, _) => "取消登录",
                                    (Locale::ZhCn, _, true) => "退出 OAuth",
                                    (Locale::ZhCn, _, _) => "OAuth 登录",
                                    (Locale::ZhTw, true, _) => "取消登入",
                                    (Locale::ZhTw, _, true) => "登出 OAuth",
                                    (Locale::ZhTw, _, _) => "OAuth 登入",
                                    (_, true, _) => "Cancel sign-in",
                                    (_, _, true) => "Disconnect OAuth",
                                    _ => "Sign in with OAuth",
                                };
                                row.child(
                                    Button::new(SharedString::from(format!("mcp-oauth-{idx}")))
                                        .label(text)
                                        .xsmall()
                                        .on_click(move |_, window, cx| {
                                            let callback = if pending || signed_in {
                                                &oauth_actions.disconnect_mcp_oauth
                                            } else {
                                                &oauth_actions.start_mcp_oauth
                                            };
                                            if let Some(callback) = callback {
                                                callback(oauth_name.clone(), window, cx);
                                            }
                                        }),
                                )
                            })
                            .child(
                                Button::new(SharedString::from(format!("mcp-del-{idx}")))
                                    .icon(Icons::trash(12.0, tokens.status_error))
                                    .xsmall()
                                    .ghost()
                                    .tooltip(t(locale, TextKey::Delete))
                                    .on_click(move |_, window, cx| {
                                        if let Some(cb) = &remove_actions.remove_mcp_server {
                                            cb(remove_name.clone(), window, cx);
                                        }
                                    }),
                            ),
                    )
                    .when(matches!(oauth, Some(crate::bridge::McpOAuthStatus::Pending)), |card| {
                        let message = match locale {
                            Locale::ZhCn => "正在准备 OAuth 登录，请在系统浏览器中完成授权。",
                            Locale::ZhTw => "正在準備 OAuth 登入，請在系統瀏覽器中完成授權。",
                            _ => "Preparing OAuth sign-in. Complete authorization in your browser.",
                        };
                        card.child(Label::new(message).text_size(px(TEXT_MICRO_PX)).text_color(tokens.text_muted))
                    })
                    .when(matches!(oauth, Some(crate::bridge::McpOAuthStatus::SignedIn)), |card| {
                        let message = match locale {
                            Locale::ZhCn => "已授权。本次应用运行期间有效；新打开的会话可用。",
                            Locale::ZhTw => "已授權。本次應用程式執行期間有效；新開的會話可用。",
                            _ => "Authorized for this app run. Available to newly opened sessions.",
                        };
                        card.child(Label::new(message).text_size(px(TEXT_MICRO_PX)).text_color(tokens.text_muted))
                    })
                    .when_some(match oauth {
                        Some(crate::bridge::McpOAuthStatus::Failed(message)) => Some(message.clone()),
                        _ => None,
                    }, |card, message| {
                        card.child(Label::new(SharedString::from(message)).text_size(px(TEXT_MICRO_PX)).text_color(tokens.status_error))
                    })
                    .child(
                        Label::new(SharedString::from(target_summary))
                            .id(SharedString::from(format!("mcp-cmd-{idx}")))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_secondary),
                    )
                    .children(fail_msg.map(|err| {
                        Label::new(SharedString::from(err))
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.status_error)
                    }))
                    .child({
                        let testing = matches!(probe, Some(None));
                        let row_buttons: [(_, _, Option<ProfileHandler>); 3] = [
                            ("edit", t(locale, TextKey::EditLabel), row_actions.edit_mcp_server.clone()),
                            ("test", t(locale, TextKey::TestConnection), if testing { None } else { row_actions.test_mcp_server.clone() }),
                            ("toggle", match (locale, disabled) {
                                (Locale::ZhCn | Locale::ZhTw, true) => "为新会话启用",
                                (Locale::ZhCn | Locale::ZhTw, false) => "为新会话停用",
                                (_, true) => "Enable for new sessions",
                                (_, false) => "Disable for new sessions",
                            }, row_actions.toggle_mcp_enabled.clone()),
                        ];
                        div().flex().flex_row().flex_wrap().gap(px(4.)).children(row_buttons.into_iter().map(|(id, title, action)| {
                            let name = row_name.clone();
                            Button::new(SharedString::from(format!("mcp-{id}-{idx}"))).label(title)
                                .xsmall().ghost().disabled(action.is_none())
                                .on_click(move |_, window, cx| {
                                    if let Some(action) = &action {
                                        action(name.clone(), window, cx);
                                    }
                                })
                        }))
                    })
                    .children(probe.map(|status| {
                        let (text, color) = match status {
                            None => (t(locale, TextKey::TestingConnection).to_owned(), tokens.text_muted),
                            Some(Err(message)) => (message.clone(), tokens.status_error),
                            Some(Ok(count)) => (match locale {
                                Locale::ZhCn | Locale::ZhTw => format!("连接成功：发现 {count} 个工具"),
                                _ => format!("Connected: {count} tools"),
                            }, tokens.status_ok),
                        };
                        Label::new(SharedString::from(text)).text_size(px(TEXT_MICRO_PX)).text_color(color)
                    })),
            );
        }
    }

    let add_actions = actions.clone();
    let reset_actions = actions.clone();
    let add_card = settings_card(tokens)
        .child(
            Label::new(if editing_id.is_some() {
                t(locale, TextKey::EditLabel)
            } else {
                t(locale, TextKey::AddMcpServer)
            })
            .id("mcp-add-heading")
            .text_size(px(TEXT_UI_PX))
            .text_color(tokens.text_primary),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(field(
                    "mcp_new_name",
                    t(locale, TextKey::McpNameLabel),
                    &inputs.mcp_name,
                    tokens,
                ))
                .child(field(
                    "mcp_new_target",
                    t(locale, TextKey::McpCommandOrUrlLabel),
                    &inputs.mcp_target,
                    tokens,
                )),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(px(10.0))
                .child(field(
                    "mcp_new_args",
                    t(locale, TextKey::McpArgsLabel),
                    &inputs.mcp_args,
                    tokens,
                ))
                .child(
                    Button::new("mcp-add-submit")
                        .label(if editing_id.is_some() {
                            t(locale, TextKey::SaveAndApply)
                        } else {
                            t(locale, TextKey::AddMcpServer)
                        })
                        .small()
                        .primary()
                        .on_click(move |_, window, cx| {
                            call(&add_actions.add_mcp_server, window, cx)
                        }),
                )
                .children(editing_id.is_some().then(|| {
                    Button::new("mcp-cancel-edit")
                        .label(t(locale, TextKey::PromptCancel))
                        .small()
                        .ghost()
                        .on_click(move |_, window, cx| {
                            call(&reset_actions.reset_mcp_form, window, cx)
                        })
                })),
        );

    let raw_toggle_actions = actions.clone();
    let raw_save_actions = actions.clone();
    let import_actions = actions.clone();
    let import_bar = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            Button::new("mcp-import-external")
                .icon(Icons::download(12.0, tokens.accent))
                .label(t(locale, TextKey::ImportExternalMcp))
                .small()
                .outline()
                .on_click(move |_, window, cx| {
                    call(&import_actions.import_external_mcp, window, cx)
                }),
        )
        .children(import_feedback.map(|msg| {
            Label::new(SharedString::from(msg.to_string()))
                .id("mcp-import-feedback")
                .text_size(px(TEXT_MICRO_PX))
                .text_color(tokens.text_secondary)
        }));
    let mut raw_section = div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .w_full()
        .child(import_bar)
        .child(
            Button::new("mcp-toggle-raw-json")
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
        );
    if raw_json_open {
        raw_section = raw_section.child(
            actions
                .focus
                .mark(settings_card(tokens), &[TextKey::McpServersLabel], tokens)
                .child(textarea_field(
                    "mcp_servers_raw",
                    t(locale, TextKey::McpServersLabel),
                    &inputs.mcp_servers,
                    120.0,
                    tokens,
                ))
                .child(
                    div().flex().flex_row().justify_end().child(
                        Button::new("mcp-save-raw")
                            .label(t(locale, TextKey::SaveAndApply))
                            .small()
                            .primary()
                            .on_click(move |_, window, cx| {
                                call(&raw_save_actions.save, window, cx)
                            }),
                    ),
                ),
        );
    }

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .child(server_list)
        .child(add_card)
        .child(raw_section)
}

fn render_skills_tab(
    locale: Locale,
    settings: &AppSettings,
    skills: &[SkillSummary],
    feedback: Option<&(bool, String)>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let refresh_actions = actions.clone();
    let mut catalog = settings_card(tokens).child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                Label::new(SharedString::from(format!(
                    "{} ({})",
                    t(locale, TextKey::SkillsTab),
                    skills.len()
                )))
                .id("skills-list-heading")
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
            )
            .child(
                Button::new("skills-refresh")
                    .icon(Icons::refresh(12.0, tokens.text_secondary))
                    .xsmall()
                    .ghost()
                    .tooltip(t(locale, TextKey::RefreshTip))
                    .on_click(move |_, window, cx| {
                        call(&refresh_actions.refresh_skills, window, cx)
                    }),
            ),
    );

    if skills.is_empty() {
        catalog = catalog.child(
            Label::new(t(locale, TextKey::SkillsEmptyState))
                .id("skills-empty-label")
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_muted),
        );
    } else {
        for (idx, skill) in skills.iter().enumerate() {
            let enabled = !settings.disabled_skills.iter().any(|id| id == &skill.id);
            let toggle_actions = actions.clone();
            let toggle_id = skill.id.clone();
            let source_label = skill.source.as_str();
            catalog = catalog.child(
                div()
                    .id(SharedString::from(format!("skill-card-{idx}")))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .p(px(10.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(tokens.surface_deep)
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .opacity(if enabled { 1.0 } else { 0.6 })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .child(Icons::book_open(13.0, tokens.accent))
                                    .child(
                                        Label::new(SharedString::from(skill.name.clone()))
                                            .id(SharedString::from(format!("skill-name-{idx}")))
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
                                                Label::new(SharedString::from(format!(
                                                    "{source_label} · {}",
                                                    skill.plugin
                                                )))
                                                .text_size(px(TEXT_MICRO_PX))
                                                .text_color(tokens.text_muted),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .children(
                                        (skill.source == PluginSource::Workspace
                                            && skill.plugin == quench_core::LOCAL_SKILLS_PLUGIN)
                                            .then(|| {
                                                let edit_actions = actions.clone();
                                                let edit_id = skill.id.clone();
                                                Button::new(SharedString::from(format!(
                                                    "skill-edit-{idx}"
                                                )))
                                                .label(t(locale, TextKey::EditLabel))
                                                .xsmall()
                                                .ghost()
                                                .on_click(move |_, window, cx| {
                                                    if let Some(cb) = &edit_actions.edit_skill {
                                                        cb(edit_id.clone(), window, cx);
                                                    }
                                                })
                                            }),
                                    )
                                    .children(
                                        (skill.source == PluginSource::Workspace
                                            && skill.plugin == quench_core::LOCAL_SKILLS_PLUGIN)
                                            .then(|| {
                                                let del_actions = actions.clone();
                                                let del_id = skill.id.clone();
                                                Button::new(SharedString::from(format!(
                                                    "skill-del-{idx}"
                                                )))
                                                .icon(Icons::trash(11.0, tokens.status_error))
                                                .xsmall()
                                                .ghost()
                                                .tooltip(t(locale, TextKey::DeleteLabel))
                                                .on_click(move |_, window, cx| {
                                                    if let Some(cb) = &del_actions.delete_skill {
                                                        cb(del_id.clone(), window, cx);
                                                    }
                                                })
                                            }),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "skill-toggle-{idx}"
                                        )))
                                        .label(if enabled {
                                            t(locale, TextKey::EnabledLabel)
                                        } else {
                                            t(locale, TextKey::DisabledLabel)
                                        })
                                        .xsmall()
                                        .outline()
                                        .on_click(
                                            move |_, window, cx| {
                                                if let Some(cb) = &toggle_actions.toggle_skill {
                                                    cb(toggle_id.clone(), window, cx);
                                                }
                                            },
                                        ),
                                    ),
                            ),
                    )
                    .children((!skill.description.is_empty()).then(|| {
                        Label::new(SharedString::from(skill.description.clone()))
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(tokens.text_secondary)
                    })),
            );
        }
    }

    let save_actions = actions.clone();
    let mut create_card = settings_card(tokens)
        .child(
            Label::new(t(locale, TextKey::CreateSkillTitle))
                .id("skills-create-heading")
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(field(
                    "skill_new_name",
                    t(locale, TextKey::SkillNameLabel),
                    &inputs.skill_name,
                    tokens,
                ))
                .child(field(
                    "skill_new_desc",
                    t(locale, TextKey::SkillDescLabel),
                    &inputs.skill_desc,
                    tokens,
                )),
        )
        .child(textarea_field(
            "skill_new_body",
            t(locale, TextKey::SkillBodyLabel),
            &inputs.skill_body,
            100.0,
            tokens,
        ));
    if let Some((ok, msg)) = feedback {
        create_card = create_card.child(
            Label::new(SharedString::from(msg.clone()))
                .id("skill-save-feedback")
                .text_size(px(TEXT_MICRO_PX))
                .text_color(if *ok {
                    tokens.status_ok
                } else {
                    tokens.status_error
                }),
        );
    }
    create_card = create_card.child(
        div().flex().flex_row().justify_end().child(
            Button::new("skill-save-btn")
                .label(t(locale, TextKey::SaveSkill))
                .small()
                .primary()
                .on_click(move |_, window, cx| call(&save_actions.save_skill, window, cx)),
        ),
    );

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .child(catalog)
        .child(create_card)
}

fn render_subagents_tab(
    locale: Locale,
    settings: &AppSettings,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let mut list_card = settings_card(tokens).child(
        Label::new(SharedString::from(format!(
            "{} ({})",
            t(locale, TextKey::SubagentsTab),
            settings.custom_subagents.len()
        )))
        .id("subagents-list-heading")
        .text_size(px(TEXT_UI_PX))
        .text_color(tokens.text_primary),
    );
    if settings.custom_subagents.is_empty() {
        list_card = list_card.child(
            Label::new(t(locale, TextKey::SubagentEmptyState))
                .id("subagents-empty")
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_muted),
        );
    } else {
        for (idx, sub) in settings.custom_subagents.iter().enumerate() {
            let del_actions = actions.clone();
            let del_id = sub.id.clone();
            let edit_id = sub.id.clone();
            let edit_actions = actions.clone();
            let model_summary = match (&sub.model, &sub.fallback_model) {
                (Some(m), Some(f)) => format!("{m} → {f}"),
                (Some(m), None) => m.clone(),
                (None, Some(f)) => format!("default → {f}"),
                (None, None) => "inherit".to_string(),
            };
            list_card = list_card.child(
                div()
                    .id(SharedString::from(format!("subagent-card-{idx}")))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .p(px(10.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(tokens.surface_deep)
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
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
                                Button::new(SharedString::from(format!("subagent-edit-{idx}")))
                                    .label(t(locale, TextKey::EditLabel))
                                    .xsmall()
                                    .ghost()
                                    .on_click(move |_, window, cx| {
                                        if let Some(cb) = &edit_actions.edit_subagent {
                                            cb(edit_id.clone(), window, cx);
                                        }
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("subagent-del-{idx}")))
                                    .icon(Icons::trash(12.0, tokens.status_error))
                                    .xsmall()
                                    .ghost()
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
            Label::new(t(locale, TextKey::AddSubagent))
                .id("subagent-add-heading")
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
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
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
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
                Button::new("subagent-save-btn")
                    .label(t(locale, TextKey::AddSubagent))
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
        .child(list_card)
        .child(create_card)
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
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
            )
            .child(
                Button::new("projects-refresh")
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
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_primary),
                )
                .child(
                    Label::new(SharedString::from(format!("{bytes} B")))
                        .id(SharedString::from(format!("inst-size-{idx}")))
                        .text_size(px(TEXT_MICRO_PX))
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
                .text_size(px(TEXT_MICRO_PX))
                .text_color(tokens.text_muted),
        )
        .child(
            div().flex().justify_end().child(
                Button::new("save-global-instructions")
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
                .text_size(px(TEXT_MICRO_PX))
                .text_color(if *ok {
                    tokens.status_ok
                } else {
                    tokens.status_error
                })
        }));
    mem_card = mem_card.child(
        div().flex().flex_row().justify_end().child(
            Button::new("project-memory-save")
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

fn render_plugins_tab(
    locale: Locale,
    settings: &AppSettings,
    plugins: &[PluginSummary],
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let refresh_actions = actions.clone();
    let mut card = settings_card(tokens).child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                Label::new(SharedString::from(format!(
                    "{} ({})",
                    t(locale, TextKey::PluginsTab),
                    plugins.len()
                )))
                .id("plugins-heading")
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
            )
            .child(
                Button::new("plugins-refresh")
                    .icon(Icons::refresh(12.0, tokens.text_secondary))
                    .xsmall()
                    .ghost()
                    .on_click(move |_, window, cx| {
                        call(&refresh_actions.refresh_project_context, window, cx)
                    }),
            ),
    );
    if plugins.is_empty() {
        card = card.child(
            Label::new(t(locale, TextKey::PluginsEmptyState))
                .id("plugins-empty")
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_muted),
        );
    } else {
        for (idx, plugin) in plugins.iter().enumerate() {
            let enabled = !settings.disabled_plugins.iter().any(|n| n == &plugin.name);
            let toggle_actions = actions.clone();
            let toggle_name = plugin.name.clone();
            let ver = if plugin.version.is_empty() {
                String::new()
            } else {
                format!(" v{}", plugin.version)
            };
            card = card.child(
                div()
                    .id(SharedString::from(format!("plugin-row-{idx}")))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .p(px(10.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(tokens.surface_deep)
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .opacity(if enabled { 1.0 } else { 0.6 })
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
                                    .child(Icons::sparkles(13.0, tokens.accent))
                                    .child(
                                        Label::new(SharedString::from(format!(
                                            "{}{ver}",
                                            plugin.name
                                        )))
                                        .id(SharedString::from(format!("plugin-name-{idx}")))
                                        .text_size(px(TEXT_UI_PX))
                                        .text_color(tokens.text_primary),
                                    )
                                    .child(
                                        Label::new(SharedString::from(format!(
                                            "{} · {} skills · {} MCP · {} modes",
                                            plugin.source.as_str(),
                                            plugin.skills_count,
                                            plugin.mcp_count,
                                            plugin.modes_count
                                        )))
                                        .text_size(px(TEXT_MICRO_PX))
                                        .text_color(tokens.text_muted),
                                    ),
                            )
                            .child(
                                Button::new(SharedString::from(format!("plugin-toggle-{idx}")))
                                    .label(if enabled {
                                        t(locale, TextKey::EnabledLabel)
                                    } else {
                                        t(locale, TextKey::DisabledLabel)
                                    })
                                    .xsmall()
                                    .outline()
                                    .on_click(move |_, window, cx| {
                                        if let Some(cb) = &toggle_actions.toggle_plugin {
                                            cb(toggle_name.clone(), window, cx);
                                        }
                                    }),
                            ),
                    )
                    .children((!plugin.description.is_empty()).then(|| {
                        Label::new(SharedString::from(plugin.description.clone()))
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(tokens.text_secondary)
                    })),
            );
        }
    }
    div().flex().flex_col().gap(px(14.0)).w_full().child(card)
}

#[allow(clippy::too_many_arguments)]
fn render_modes_tab(
    locale: Locale,
    modes: &[ModeDefinition],
    active_custom_mode_id: Option<&str>,
    new_mode_read_only: bool,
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
        .text_size(px(TEXT_UI_PX))
        .text_color(tokens.text_primary),
    );
    if modes.is_empty() {
        list_card = list_card.child(
            Label::new(t(locale, TextKey::ModesEmptyState))
                .id("modes-empty")
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_muted),
        );
    } else {
        for (idx, mode) in modes.iter().enumerate() {
            let is_active = active_custom_mode_id == Some(mode.id.as_str());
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
                                            .text_size(px(TEXT_UI_PX))
                                            .text_color(tokens.text_primary),
                                    )
                                    .child(
                                        Label::new(SharedString::from(meta))
                                            .text_size(px(TEXT_MICRO_PX))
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
                                        Button::new(SharedString::from(format!("mode-use-{idx}")))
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
                                                    cb(act_id.clone(), window, cx);
                                                }
                                            }),
                                    )
                                    .children((mode.source == ModeSource::Workspace).then(|| {
                                        Button::new(SharedString::from(format!("mode-edit-{idx}")))
                                            .label(t(locale, TextKey::EditLabel))
                                            .xsmall()
                                            .ghost()
                                            .on_click(move |_, window, cx| {
                                                if let Some(cb) = &edit_actions.edit_workspace_mode
                                                {
                                                    cb(edit_id.clone(), window, cx);
                                                }
                                            })
                                    }))
                                    .child(
                                        Button::new(SharedString::from(format!("mode-copy-{idx}")))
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
                                    .children((mode.source == ModeSource::Workspace).then(|| {
                                        Button::new(SharedString::from(format!("mode-del-{idx}")))
                                            .icon(Icons::trash(11.0, tokens.status_error))
                                            .xsmall()
                                            .ghost()
                                            .on_click(move |_, window, cx| {
                                                if let Some(cb) = &del_actions.delete_workspace_mode
                                                {
                                                    cb(del_id.clone(), window, cx);
                                                }
                                            })
                                    })),
                            ),
                    )
                    .children((!mode.description.is_empty()).then(|| {
                        Label::new(SharedString::from(mode.description.clone()))
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(tokens.text_secondary)
                    })),
            );
        }
    }

    let ro_actions = actions.clone();
    let save_actions = actions.clone();
    let create_card = settings_card(tokens)
        .child(
            Label::new(t(locale, TextKey::CreateModeTitle))
                .id("modes-create-heading")
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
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
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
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
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    Label::new(t(locale, TextKey::ModeReadOnlyLabel))
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary),
                )
                .child(
                    Button::new("mode-toggle-ro")
                        .label(if new_mode_read_only {
                            t(locale, TextKey::EnabledLabel)
                        } else {
                            t(locale, TextKey::DisabledLabel)
                        })
                        .xsmall()
                        .outline()
                        .on_click(move |_, window, cx| {
                            call(&ro_actions.toggle_new_mode_read_only, window, cx)
                        }),
                ),
        )
        .child(textarea_field(
            "mode_new_body",
            t(locale, TextKey::SkillBodyLabel),
            &inputs.mode_body,
            90.0,
            tokens,
        ))
        .children(feedback.map(|(ok, msg)| {
            Label::new(SharedString::from(msg.clone()))
                .id("mode-save-feedback")
                .text_size(px(TEXT_MICRO_PX))
                .text_color(if *ok {
                    tokens.status_ok
                } else {
                    tokens.status_error
                })
        }))
        .child(
            div().flex().flex_row().justify_end().child(
                Button::new("mode-save-btn")
                    .label(t(locale, TextKey::SaveMode))
                    .small()
                    .primary()
                    .on_click(move |_, window, cx| {
                        call(&save_actions.save_workspace_mode, window, cx)
                    }),
            ),
        );

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .child(list_card)
        .child(create_card)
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
    let mut routing_controls = div().flex().items_center().gap(px(4.));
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
                .items_center()
                .justify_between()
                .child(
                    Label::new(t(locale, TextKey::NetworkProxyTitle))
                        .id("net-proxy-heading")
                        .text_size(px(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
                .child(routing_controls),
        )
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
                        Button::new("net-proxy-save")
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
    let vault_card = settings_card(tokens).child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        Label::new(t(locale, TextKey::CredentialVaultTitle))
                            .id("net-vault-heading")
                            .text_size(px(TEXT_UI_PX))
                            .text_color(tokens.text_primary),
                    )
                    .child(
                        Label::new(t(locale, TextKey::CredentialVaultDesc))
                            .id("net-vault-desc")
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                    ),
            )
            .child(
                Button::new("net-vault-toggle")
                    .label(if vault_enabled {
                        t(locale, TextKey::EnabledLabel)
                    } else {
                        t(locale, TextKey::DisabledLabel)
                    })
                    .xsmall()
                    .outline()
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &vault_actions.toggle_credential_vault {
                            cb(!vault_enabled, window, cx);
                        }
                    }),
            ),
    );

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .child(proxy_card)
        .child(vault_card)
}

fn render_encrypted_backup(
    locale: Locale,
    sync_feedback: Option<&(bool, String)>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let push_actions = actions.clone();
    let pull_actions = actions.clone();
    settings_card(tokens)
        .child(
            Label::new(t(locale, TextKey::EncryptedSyncTitle))
                .id("net-sync-heading")
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(field(
            "net_sync_path",
            t(locale, TextKey::SyncPathLabel),
            &inputs.sync_path,
            tokens,
        ))
        .children(sync_feedback.map(|(ok, msg)| {
            Label::new(SharedString::from(msg.clone()))
                .id("net-sync-feedback")
                .text_size(px(TEXT_MICRO_PX))
                .text_color(if *ok {
                    tokens.status_ok
                } else {
                    tokens.status_error
                })
        }))
        .child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(8.0))
                .child(
                    Button::new("net-sync-pull")
                        .label(t(locale, TextKey::SyncPullButton))
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| call(&pull_actions.sync_pull, window, cx)),
                )
                .child(
                    Button::new("net-sync-push")
                        .label(t(locale, TextKey::SyncPushButton))
                        .small()
                        .primary()
                        .on_click(move |_, window, cx| call(&push_actions.sync_push, window, cx)),
                ),
        )
}

fn render_scheduled_tasks(
    locale: Locale,
    scheduled_tasks: &[ScheduledTask],
    scheduled_runs: &[quench_core::ScheduledRunRecord],
    inputs: &SettingsInputs,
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
        .text_size(px(TEXT_UI_PX))
        .text_color(tokens.text_primary),
    );
    if scheduled_tasks.is_empty() {
        sched_card = sched_card.child(
            Label::new(t(locale, TextKey::ScheduledEmptyState))
                .text_size(px(TEXT_SMALL_PX))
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
                    .bg(tokens.surface_deep)
                    .border_1()
                    .border_color(tokens.border_subtle)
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
                                    .child(Icons::clock(12.0, tokens.accent))
                                    .child(
                                        Label::new(SharedString::from(format!(
                                            "{} · {}m",
                                            task.name, task.interval_minutes
                                        )))
                                        .id(SharedString::from(format!("sched-name-{idx}")))
                                        .text_size(px(TEXT_UI_PX))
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
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_secondary),
                    ),
            );
        }
    }
    let add_sched_actions = actions.clone();
    sched_card = sched_card
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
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
        .child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(px(10.0))
                .child(field(
                    "sched_new_prompt",
                    t(locale, TextKey::TaskPromptLabel),
                    &inputs.sched_prompt,
                    tokens,
                ))
                .child(
                    Button::new("sched-add-btn")
                        .label(t(locale, TextKey::AddScheduledTask))
                        .small()
                        .primary()
                        .on_click(move |_, window, cx| {
                            call(&add_sched_actions.add_scheduled_task, window, cx)
                        }),
                ),
        );

    let chinese = matches!(locale, Locale::ZhCn | Locale::ZhTw);
    sched_card = sched_card.child(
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
    );
    if !scheduled_runs.is_empty() {
        sched_card = sched_card.child(
            Label::new(if chinese {
                "运行历史"
            } else {
                "Run history"
            })
            .text_size(px(TEXT_UI_PX))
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
        let mut line = div().flex().items_center().gap(px(8.0)).child(
            Label::new(SharedString::from(format!(
                "{} · {} · {:.1}s{}",
                run.task_name,
                status,
                run.duration_ms as f64 / 1000.0,
                if run.summary.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", run.summary)
                },
            )))
            .text_size(px(TEXT_SMALL_PX))
            .text_color(tokens.text_secondary),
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

fn render_lan_webui(
    locale: Locale,
    webui_status: Option<&WebUiStatus>,
    webui_error: Option<&str>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let start_actions = actions.clone();
    let stop_actions = actions.clone();
    let copy_url_actions = actions.clone();
    let mut webui_card = settings_card(tokens)
        .child(
            Label::new(t(locale, TextKey::LanWebUiTitle))
                .id("auto-webui-heading")
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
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
                    Button::new("webui-stop-btn")
                        .label(t(locale, TextKey::StopWebUi))
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| call(&stop_actions.stop_webui, window, cx))
                } else {
                    Button::new("webui-start-btn")
                        .label(t(locale, TextKey::StartWebUi))
                        .small()
                        .primary()
                        .on_click(move |_, window, cx| call(&start_actions.start_webui, window, cx))
                }),
        );
    if let Some(status) = webui_status {
        let url_copy = status.url.clone();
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
                            Label::new(SharedString::from(status.url.clone()))
                                .id("webui-pairing-url")
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.status_ok),
                        )
                        .child(
                            Button::new("webui-copy-url")
                                .label(t(locale, TextKey::CopyPairingUrl))
                                .xsmall()
                                .outline()
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &copy_url_actions.copy_webui_url {
                                        cb(url_copy.clone(), window, cx);
                                    }
                                }),
                        ),
                )
                .child(crate::views::settings_market::render_webui_qr_and_devices(
                    locale, status, tokens,
                )),
        );
    }
    if let Some(err) = webui_error {
        webui_card = webui_card.child(
            Label::new(SharedString::from(err.to_string()))
                .id("webui-feedback-error")
                .text_size(px(TEXT_MICRO_PX))
                .text_color(tokens.status_error),
        );
    }

    webui_card
}

fn render_remote_hosts(
    locale: Locale,
    settings: &AppSettings,
    remote_probes: &HashMap<String, RemoteProbeResult>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let zh = super::settings_system::zh(locale);
    let mut remote_card = settings_card(tokens).child(
        Label::new(SharedString::from(format!(
            "{} ({})",
            if zh {
                "已登记主机"
            } else {
                "Registered hosts"
            },
            settings.remote_hosts.len()
        )))
        .id("auto-remote-heading")
        .text_size(px(TEXT_UI_PX))
        .text_color(tokens.text_primary),
    );
    if settings.remote_hosts.is_empty() {
        remote_card = remote_card.child(
            Label::new(t(locale, TextKey::RemoteEmptyState))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_muted),
        );
    } else {
        for (idx, host) in settings.remote_hosts.iter().enumerate() {
            let probe_actions = actions.clone();
            let probe_id = host.id.clone();
            let del_actions = actions.clone();
            let del_id = host.id.clone();
            let probe_res = remote_probes.get(&host.id);
            remote_card =
                remote_card.child(
                    div()
                        .id(SharedString::from(format!("remote-row-{idx}")))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .p(px(10.0))
                        .rounded(px(ITEM_RADIUS))
                        .bg(tokens.surface_deep)
                        .border_1()
                        .border_color(tokens.border_subtle)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    Label::new(SharedString::from(format!(
                                        "{} · {}:{}",
                                        host.name,
                                        host.destination(),
                                        host.port
                                    )))
                                    .id(SharedString::from(format!("remote-lbl-{idx}")))
                                    .text_size(px(TEXT_SMALL_PX))
                                    .text_color(tokens.text_primary),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(4.0))
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "remote-test-{idx}"
                                            )))
                                            .label(t(locale, TextKey::TestSshLabel))
                                            .xsmall()
                                            .outline()
                                            .on_click(move |_, window, cx| {
                                                if let Some(cb) = &probe_actions.probe_remote_host {
                                                    cb(probe_id.clone(), window, cx);
                                                }
                                            }),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "remote-del-{idx}"
                                            )))
                                            .icon(Icons::trash(11.0, tokens.status_error))
                                            .xsmall()
                                            .ghost()
                                            .on_click(move |_, window, cx| {
                                                if let Some(cb) = &del_actions.delete_remote_host {
                                                    cb(del_id.clone(), window, cx);
                                                }
                                            }),
                                        ),
                                ),
                        )
                        .children((!host.remote_path.is_empty()).then(|| {
                            Label::new(SharedString::from(host.remote_path.clone()))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted)
                        }))
                        .children(probe_res.map(|res| {
                            Label::new(SharedString::from(res.message.clone()))
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(if res.ok {
                                    tokens.status_ok
                                } else {
                                    tokens.status_error
                                })
                        })),
                );
        }
    }
    let add_remote_actions = actions.clone();
    let add_card = actions.focus.mark(settings_card(tokens), &[TextKey::RemoteHostsTitle], tokens)
        .child(super::settings_system::heading(if zh { "新增远程主机" } else { "Add remote host" }, tokens))
        .child(Label::new(if zh {
            "登记现有 SSH 主机。连接使用本机 OpenSSH 配置和已可信的主机密钥；登记不会立即连接。"
        } else {
            "Register an existing SSH host. Connections use local OpenSSH authentication and trusted host keys. Registering does not connect."
        }).text_size(px(TEXT_SMALL_PX)).text_color(tokens.text_muted))
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(field(
                    "remote_new_name",
                    t(locale, TextKey::DisplayName),
                    &inputs.remote_name,
                    tokens,
                ))
                .child(field(
                    "remote_new_host",
                    t(locale, TextKey::RemoteHostLabel),
                    &inputs.remote_host,
                    tokens,
                )),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(px(10.0))
                .child(field(
                    "remote_new_user",
                    t(locale, TextKey::RemoteUserLabel),
                    &inputs.remote_user,
                    tokens,
                ))
                .child(field(
                    "remote_new_port",
                    t(locale, TextKey::RemotePortLabel),
                    &inputs.remote_port,
                    tokens,
                ))
        )
        .child(field(
            "remote_new_workspace",
            if zh { "远程工作目录（可选）" } else { "Remote workspace directory (optional)" },
            &inputs.remote_workspace, tokens,
        ))
        .child(div().flex().justify_end().child(
            Button::new("remote-add-btn")
                .label(t(locale, TextKey::AddRemoteHost))
                .small()
                .primary()
                .on_click(move |_, window, cx| call(&add_remote_actions.add_remote_host, window, cx)),
        ));
    div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .w_full()
        .child(add_card)
        .child(remote_card)
}

fn appearance_control(
    id: &'static str,
    caption: &str,
    selected: impl Into<SharedString>,
    tokens: &ThemeTokens,
) -> Button {
    let selected = selected.into();
    Button::new(id)
        .small()
        .outline()
        .tab_stop(true)
        .accessibility_label(SharedString::from(format!("{caption}: {selected}")))
        .label(selected)
        .icon(Icons::chevron_down(12., tokens.text_muted))
        .rounded(px(PILL_RADIUS))
}

fn interface_row(
    label: &'static str,
    control: impl IntoElement,
    tokens: &ThemeTokens,
) -> gpui_kit::Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .p(px(10.))
        .rounded(px(14.))
        .bg(tokens.surface_deep)
        .child(
            div()
                .min_w(px(0.))
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary)
                .child(label),
        )
        .child(control)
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
    let theme = pickers.theme.attach(
        appearance_control(
            "settings-theme-select",
            theme_caption,
            theme_mode.label(),
            tokens,
        ),
        move |mut menu, _, _| {
            for mode in UiThemeMode::ALL {
                let callback = theme_action.clone();
                menu = menu.item(
                    PopupMenuItem::new(mode.label())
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

    let font_action = actions.set_font_scale.clone();
    let font_caption = t(locale, TextKey::SettingsPromptTextSize);
    let font_key = |scale| match scale {
        FontScale::Compact => TextKey::FontCompact,
        FontScale::Default => TextKey::FontDefault,
        FontScale::Comfortable => TextKey::FontComfortable,
    };
    let font_value = move |scale: FontScale, locale| {
        let percent = (scale.body_px() / FontScale::Default.body_px() * 100.).round();
        format!("{} ({percent:.0}%)", t(locale, font_key(scale)))
    };
    let font = pickers.font.attach(
        appearance_control(
            "settings-font-select",
            font_caption,
            font_value(font_scale, locale),
            tokens,
        ),
        move |mut menu, _, _| {
            for scale in [
                FontScale::Compact,
                FontScale::Default,
                FontScale::Comfortable,
            ] {
                let callback = font_action.clone();
                menu = menu.item(
                    PopupMenuItem::new(font_value(scale, locale))
                        .checked(font_scale == scale)
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &callback {
                                cb(scale, window, cx);
                            }
                        }),
                );
            }
            menu
        },
    );

    let reply_size = FontScale::from_setting(
        settings
            .reply_font_scale
            .as_deref()
            .or(settings.font_scale.as_deref()),
    );
    let reply_caption = t(locale, TextKey::SettingsReplySize);
    let reply_action = actions.set_reply_font_scale.clone();
    let reply = pickers.reply_font_scale.attach(
        appearance_control(
            "settings-reply-size",
            reply_caption,
            font_value(reply_size, locale),
            tokens,
        ),
        move |mut menu, _, _| {
            for scale in [
                FontScale::Compact,
                FontScale::Default,
                FontScale::Comfortable,
            ] {
                let callback = reply_action.clone();
                menu = menu.item(
                    PopupMenuItem::new(font_value(scale, locale))
                        .checked(reply_size == scale)
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &callback {
                                cb(scale, window, cx);
                            }
                        }),
                );
            }
            menu
        },
    );
    let font_family_caption = t(locale, TextKey::SettingsInterfaceFont);
    let default_font = t(locale, TextKey::FontDefault);
    let current_family = settings.ui_font_family.clone().unwrap_or_default();
    let fonts = inputs.installed_fonts.clone();
    let select_family = actions.set_ui_font.clone();
    let family_picker = pickers.ui_font_family.attach(
        appearance_control(
            "settings-ui-font-family",
            font_family_caption,
            if current_family.is_empty() {
                default_font.to_string()
            } else {
                current_family.clone()
            },
            tokens,
        ),
        move |mut menu, _, _| {
            for family in std::iter::once("").chain(fonts.iter().map(String::as_str)) {
                let selected = family.to_owned();
                let cb = select_family.clone();
                menu = menu.item(
                    PopupMenuItem::new(if family.is_empty() {
                        default_font.to_owned()
                    } else {
                        selected.clone()
                    })
                    .checked(current_family == selected)
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &cb {
                            cb(selected.clone(), window, cx);
                        }
                    }),
                );
            }
            menu
        },
    );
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
    div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .child(
            settings_card(tokens)
                .child(settings_heading(locale, TextKey::SettingsInterface, tokens))
                .child(actions.focus.mark(
                    interface_row(theme_caption, theme, tokens),
                    &[TextKey::ThemePaletteSection],
                    tokens,
                ))
                .child(actions.focus.mark(
                    interface_row(language_caption, language, tokens),
                    &[TextKey::LanguageSection],
                    tokens,
                ))
                .child(actions.focus.mark(
                    interface_row(font_family_caption, family_picker, tokens),
                    &[TextKey::SettingsInterfaceFont],
                    tokens,
                ))
                .child(actions.focus.mark(
                    interface_row(font_caption, font, tokens),
                    &[TextKey::FontSizeSection, TextKey::SettingsPromptTextSize],
                    tokens,
                ))
                .child(actions.focus.mark(
                    interface_row(reply_caption, reply, tokens),
                    &[TextKey::SettingsReplySize],
                    tokens,
                )),
        )
        .child(
            settings_card(tokens)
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
                .children(
                    settings
                        .sidebar_running_indicators
                        .unwrap_or(true)
                        .then(|| {
                            preference_row(
                                locale,
                                TextKey::SettingsSidebarRunningBadge,
                                None,
                                settings.sidebar_running_badge.unwrap_or(false),
                                Preference::SidebarRunningBadge,
                                actions,
                                tokens,
                            )
                        }),
                )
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
            settings_card(tokens)
                .child(settings_heading(
                    locale,
                    TextKey::SettingsSidebarModules,
                    tokens,
                ))
                .child(preference_row(
                    locale,
                    TextKey::PluginsTab,
                    None,
                    settings.sidebar_plugins.unwrap_or(true),
                    Preference::SidebarPlugins,
                    actions,
                    tokens,
                ))
                .child(preference_row(
                    locale,
                    TextKey::ImportSession,
                    None,
                    settings.sidebar_import.unwrap_or(true),
                    Preference::SidebarImport,
                    actions,
                    tokens,
                )),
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
        settings_row(
            title,
            hint.map(|key| t(locale, key).into()),
            Switch::new(("settings-preference", label as usize))
                .accessibility_label(title)
                .checked(checked)
                .on_change(move |value, window, cx| {
                    if let Some(cb) = &change {
                        cb(preference, *value, window, cx);
                    }
                }),
            tokens,
        ),
        &[label],
        tokens,
    )
}

fn settings_heading(locale: Locale, heading: TextKey, tokens: &ThemeTokens) -> impl IntoElement {
    div()
        .text_size(px(TEXT_UI_PX))
        .text_color(tokens.text_primary)
        .child(t(locale, heading))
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
    let thinking = Switch::new("settings-toggle-show-thinking")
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
        .gap(px(14.))
        .child(
            settings_card(tokens)
                .child(settings_heading(locale, TextKey::SettingsDisplay, tokens))
                .child(actions.focus.mark(
                    settings_row(
                        thinking_label,
                        Some(t(locale, TextKey::ShowThinkingDesc).into()),
                        thinking,
                        tokens,
                    ),
                    &[TextKey::ShowThinkingLabel],
                    tokens,
                ))
                .child(preference_row(
                    locale,
                    TextKey::SettingsAutoCollapseThinking,
                    None,
                    settings.auto_collapse_thinking.unwrap_or(true),
                    Preference::AutoCollapseThinking,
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
                )),
        )
        .child(
            settings_card(tokens)
                .child(settings_heading(locale, TextKey::SettingsInput, tokens))
                .child(preference_row(
                    locale,
                    TextKey::SettingsEnterToSend,
                    Some(TextKey::SettingsEnterToSendHelp),
                    settings.enter_to_send.unwrap_or(true),
                    Preference::EnterToSend,
                    actions,
                    tokens,
                )),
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
    settings_card(tokens)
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
    actions.focus.mark(
        settings_row(
            t(locale, TextKey::EditorCommandLabel),
            Some(t(locale, TextKey::EditorHint).into()),
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().w(px(180.)).child(Input::new(&inputs.editor_command)))
                .child(
                    Button::new("settings-editor-save")
                        .label(t(locale, TextKey::SaveEditor))
                        .small()
                        .primary()
                        .on_click(move |_, window, cx| call(&on_save.save, window, cx)),
                ),
            tokens,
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
        .when(!settings.keybindings.is_empty(), |view| {
            let reset = actions.clone();
            view.child(
                actions.focus.mark(
                    div().flex().justify_end().child(
                        Button::new("settings-shortcuts-reset-all")
                            .label(t(locale, TextKey::SettingsResetAllShortcuts))
                            .small()
                            .outline()
                            .tab_stop(true)
                            .on_click(move |_, window, cx| {
                                call(&reset.reset_shortcuts, window, cx)
                            }),
                    ),
                    &[TextKey::SettingsResetAllShortcuts],
                    tokens,
                ),
            )
        })
}

fn render_execution(
    locale: Locale,
    settings: &AppSettings,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let mut chips = div().flex().flex_row().gap(px(6.0));
    for (enabled, key) in [
        (true, TextKey::ComputerUseOn),
        (false, TextKey::ComputerUseOff),
    ] {
        let selected = enabled == settings.computer_use;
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
        let current = settings
            .tool_permissions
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
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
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
        .child(depth_chips)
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
            format!(
                "{} sessions ({} archived) · {size}",
                s.session_count, s.archived_count
            )
        }
        None => "—".to_string(),
    };
    let archived_count = storage_stats.map_or(0, |s| s.archived_count);
    let can_clear = archived_count > 0 || storage_stats.is_none();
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
                    Label::new(t(locale, TextKey::StorageCleanupTitle))
                        .id("settings-storage-title")
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_primary),
                )
                .child(
                    Label::new(SharedString::from(match storage_cleanup_feedback {
                        Some(fb) => format!("{stats_line} · {fb}"),
                        None => stats_line,
                    }))
                    .id("settings-storage-stats")
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted),
                ),
        )
        .child(
            Button::new("settings-clear-archived")
                .label(t(locale, TextKey::ClearArchivedButton))
                .small()
                .outline()
                .on_click(move |_, window, cx| {
                    if can_clear {
                        call(&clear_actions.clear_archived, window, cx);
                    }
                }),
        )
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
                    Button::new("settings-notif-test")
                        .label(t(locale, TextKey::TestNotificationBtn))
                        .xsmall()
                        .ghost()
                        .on_click(move |_, window, cx| {
                            call(&notif_test.test_notification, window, cx)
                        }),
                )
                .child(
                    Button::new("settings-notif-toggle")
                        .label(if desktop_notifications {
                            t(locale, TextKey::EnabledLabel)
                        } else {
                            t(locale, TextKey::DisabledLabel)
                        })
                        .xsmall()
                        .outline()
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &notif_toggle.toggle_notifications {
                                cb(!desktop_notifications, window, cx);
                            }
                        }),
                ),
        )
}

fn render_info(
    locale: Locale,
    latest_release: Option<&ReleaseInfo>,
    update_check_error: Option<&str>,
    checking_updates: bool,
    update_download_feedback: Option<&(bool, String)>,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let check_actions = actions.clone();
    let open_actions = actions.clone();
    let current_ver = env!("CARGO_PKG_VERSION");
    let mut card = actions
        .focus
        .mark(settings_card(tokens), &[TextKey::UpdatesTitle], tokens)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            Label::new(t(locale, TextKey::UpdatesTitle))
                                .id("settings-updates-title")
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(tokens.text_primary),
                        )
                        .child(
                            Label::new(SharedString::from(format!("Quench v{current_ver}")))
                                .text_size(px(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted),
                        ),
                )
                .child(
                    Button::new("settings-check-updates")
                        .label(if checking_updates {
                            "..."
                        } else {
                            t(locale, TextKey::CheckUpdatesBtn)
                        })
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| {
                            call(&check_actions.check_updates, window, cx)
                        }),
                ),
        );
    if let Some(rel) = latest_release {
        let badge = if rel.has_update {
            format!(
                "{} ({})",
                t(locale, TextKey::UpdateAvailableBadge),
                rel.tag_name
            )
        } else {
            format!("{} ({})", t(locale, TextKey::UpToDateBadge), rel.tag_name)
        };
        let url = rel.html_url.clone();
        card = card
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        Label::new(SharedString::from(badge))
                            .id("settings-update-badge")
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(if rel.has_update {
                                tokens.accent
                            } else {
                                tokens.status_ok
                            }),
                    )
                    .children((!url.is_empty()).then(|| {
                        Button::new("settings-open-release")
                            .label(t(locale, TextKey::OpenReleasePageBtn))
                            .xsmall()
                            .ghost()
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &open_actions.open_release_url {
                                    cb(url.clone(), window, cx);
                                }
                            })
                    })),
            )
            .children((!rel.body.trim().is_empty()).then(|| {
                Label::new(SharedString::from(
                    rel.body.chars().take(280).collect::<String>(),
                ))
                .text_size(px(TEXT_MICRO_PX))
                .text_color(tokens.text_secondary)
            }))
            .child(crate::views::settings_market::render_update_installer(
                locale,
                latest_release,
                update_download_feedback,
                actions,
                tokens,
            ));
    }
    if let Some(err) = update_check_error {
        card = card.child(
            Label::new(SharedString::from(err.to_string()))
                .text_size(px(TEXT_MICRO_PX))
                .text_color(tokens.status_error),
        );
    }
    card
}

/// One pill-shaped choice in the Tools tab, mirroring the computer-use chips.
pub(crate) fn tool_choice_chip(
    id: SharedString,
    label: SharedString,
    selected: bool,
    tokens: &ThemeTokens,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    use gpui_kit::component::Selectable as _;

    Button::new(id)
        .small()
        .outline()
        .selected(selected)
        .tab_stop(true)
        .label(label)
        .h(px(30.))
        .px(px(12.))
        .rounded(px(PILL_RADIUS))
        .bg(if selected {
            tokens.active
        } else {
            tokens.surface_deep
        })
        .border_color(if selected {
            tokens.accent
        } else {
            tokens.border
        })
        .on_click(move |_, window, cx| on_click(window, cx))
}

pub(crate) fn settings_card(tokens: &ThemeTokens) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .w_full()
        .p(px(16.0))
        .rounded(px(16.))
        .bg(tokens.tile)
}

/// One settings decision: name and optional help on the left, control on the right.
pub(crate) fn settings_row(
    title: impl Into<SharedString>,
    hint: Option<SharedString>,
    control: impl IntoElement,
    tokens: &ThemeTokens,
) -> gpui_kit::Div {
    let title = title.into();
    let help = hint.map(|hint| {
        Button::new(SharedString::from(format!("settings-help-{title}")))
            .ghost()
            .xsmall()
            .accessibility_label(hint.clone())
            .tooltip(hint)
            .icon(
                gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Info)
                    .size(px(14.))
                    .text_color(tokens.text_muted),
            )
    });
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .w_full()
        .min_h(px(44.))
        .px(px(12.))
        .py(px(7.))
        .rounded(px(14.))
        .bg(tokens.surface_deep)
        .child(
            div()
                .flex()
                .items_center()
                .min_w(px(0.))
                .gap(px(5.))
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary)
                .child(
                    Label::new(title.clone())
                        .id(SharedString::from(format!("settings-row-title-{title}")))
                        .text_size(px(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
                .children(help),
        )
        .child(div().flex().items_center().flex_shrink_0().child(control))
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

pub(crate) fn field(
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
            available_models: Vec::new(),
        }
    }

    #[test]
    fn modal_geometry_caps_the_surface_and_reduces_margins_at_the_compact_breakpoint() {
        assert_eq!(dialog_size(1500., 1000.), (1080., 760., 275.));
        assert_eq!(
            dialog_size(898., 658.),
            (850., 658. - TOP_BAR_HEIGHT - 48., 275.)
        );
        assert_eq!(
            dialog_size(700., 600.),
            (676., 600. - TOP_BAR_HEIGHT - 24., 200.)
        );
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
