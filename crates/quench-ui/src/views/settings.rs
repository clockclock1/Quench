//! Centered modal Settings drawer (`Providers` / `Appearance` / `Editor`).
//!
//! Opens over a semi-transparent backdrop (click outside or press `Esc` to dismiss). Edits the
//! in-memory copy held by `WorkbenchState::settings` and persists via `BridgeCommand::SaveSettings`
//! on the background Tokio thread.

use std::collections::{BTreeMap, BTreeSet, HashMap};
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
use crate::state::{
    ConnectionTestState, SettingsGroup, SettingsTab, UiThemeMode, matching_settings_tabs,
};
use crate::theme::{
    CARD_RADIUS, FontScale, ITEM_RADIUS, PILL_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, TEXT_UI_PX,
    TOP_BAR_HEIGHT, ThemeTokens,
};

/// Width of the settings rail (clean 240px grouped studio navigation column).
pub const SETTINGS_NAV_WIDTH: f32 = 240.0;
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

/// Compact read-only snapshot for the Projects, Plugins, Modes, and Network & Sync settings tabs.
pub struct ExtendedSettingsView<'a> {
    pub instructions: &'a [(String, usize)],
    pub memory_feedback: Option<&'a (bool, String)>,
    pub plugins: &'a [PluginSummary],
    pub modes: &'a [ModeDefinition],
    pub active_custom_mode_id: Option<&'a str>,
    pub new_mode_read_only: bool,
    pub mode_feedback: Option<&'a (bool, String)>,
    pub sync_feedback: Option<&'a (bool, String)>,
    pub scheduled_tasks: &'a [ScheduledTask],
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
    pub project_feedback: Option<&'a (bool, String)>,
    pub discovered_external_sessions: &'a [DiscoveredExternalSession],
    pub external_scan_done: bool,
    pub export_feedback: Option<&'a (bool, String)>,
    pub s3_feedback: Option<&'a (bool, String)>,
    pub relocate_feedback: Option<&'a (bool, String)>,
    pub update_download_feedback: Option<&'a (bool, String)>,
}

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
            webui_port: cx.new(|cx| InputState::new(window, cx).placeholder("17890")),
            remote_name: cx.new(|cx| InputState::new(window, cx).placeholder("Build Server")),
            remote_host: cx.new(|cx| InputState::new(window, cx).placeholder("192.168.1.50")),
            remote_user: cx.new(|cx| InputState::new(window, cx).placeholder("ubuntu")),
            remote_port: cx.new(|cx| InputState::new(window, cx).placeholder("22")),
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
type ThinkingLevelHandler = Rc<dyn Fn(ThinkingLevel, &mut Window, &mut App)>;
type CeilingHandler = Rc<dyn Fn(TurnPermissionCeiling, &mut Window, &mut App)>;
type MarketPluginHandler = Rc<dyn Fn(PluginMarketEntry, &mut Window, &mut App)>;
type MarketMcpHandler = Rc<dyn Fn(McpMarketEntry, &mut Window, &mut App)>;
type MarketSkillHandler = Rc<dyn Fn(SkillMarketEntry, &mut Window, &mut App)>;
type PluginConsentHandler = Rc<dyn Fn(String, PluginConsentScope, bool, &mut Window, &mut App)>;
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
    /// Deletes a custom subagent persona by id.
    pub delete_subagent: Option<ProfileHandler>,
    /// Permanently clears all archived sessions and refreshes disk usage stats.
    pub clear_archived: Option<Handler>,
    /// Saves `.quench/MEMORY.md` for the active workspace.
    pub save_project_memory: Option<Handler>,
    /// Toggles whether a plugin name is enabled.
    pub toggle_plugin: Option<ProfileHandler>,
    /// Refreshes project instructions, plugins, and custom modes.
    pub refresh_project_context: Option<Handler>,
    /// Toggles the read-only flag in the new-mode form.
    pub toggle_new_mode_read_only: Option<Handler>,
    /// Saves a new workspace custom mode from the Modes tab form.
    pub save_workspace_mode: Option<Handler>,
    /// Deletes a workspace custom mode by id.
    pub delete_workspace_mode: Option<ProfileHandler>,
    /// Activates (or clears) a custom mode by id on the live session.
    pub activate_custom_mode: Option<ProfileHandler>,
    /// Toggles network proxy enabled state and persists it.
    pub toggle_proxy_enabled: Option<BoolHandler>,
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
    match tab {
        SettingsTab::Providers => Icons::cpu(size, color),
        SettingsTab::Mcp => Icons::layers(size, color),
        SettingsTab::Skills => Icons::book_open(size, color),
        SettingsTab::Subagents => Icons::bot(size, color),
        SettingsTab::Projects => Icons::folder(size, color),
        SettingsTab::Plugins => Icons::sparkles(size, color),
        SettingsTab::Modes => Icons::compass(size, color),
        SettingsTab::Network => Icons::globe(size, color),
        SettingsTab::Automation => Icons::clock(size, color),
        SettingsTab::Appearance => Icons::palette(size, color),
        SettingsTab::Editor => Icons::square_terminal(size, color),
        SettingsTab::Shortcuts => Icons::command(size, color),
        SettingsTab::Tools => Icons::settings_2(size, color),
        SettingsTab::Ai => Icons::zap(size, color),
        SettingsTab::Import => Icons::download(size, color),
    }
}

fn tab_label(locale: Locale, tab: SettingsTab) -> &'static str {
    match tab {
        SettingsTab::Providers => t(locale, TextKey::TabProviders),
        SettingsTab::Mcp => t(locale, TextKey::McpTab),
        SettingsTab::Skills => t(locale, TextKey::SkillsTab),
        SettingsTab::Subagents => t(locale, TextKey::SubagentsTab),
        SettingsTab::Projects => t(locale, TextKey::ProjectsTab),
        SettingsTab::Plugins => t(locale, TextKey::PluginsTab),
        SettingsTab::Modes => t(locale, TextKey::ModesTab),
        SettingsTab::Network => t(locale, TextKey::NetworkSyncTab),
        SettingsTab::Automation => t(locale, TextKey::AutomationRemoteTab),
        SettingsTab::Appearance => t(locale, TextKey::TabAppearance),
        SettingsTab::Editor => t(locale, TextKey::TabEditor),
        SettingsTab::Shortcuts => t(locale, TextKey::TabShortcuts),
        SettingsTab::Tools => t(locale, TextKey::TabTools),
        SettingsTab::Ai => t(locale, TextKey::TabAi),
        SettingsTab::Import => t(locale, TextKey::ImportSession),
    }
}

fn group_label(locale: Locale, group: SettingsGroup) -> &'static str {
    match group {
        SettingsGroup::Preferences => t(locale, TextKey::SettingsGroupPreferences),
        SettingsGroup::Agent => t(locale, TextKey::SettingsGroupAgent),
        SettingsGroup::Workspace => t(locale, TextKey::SettingsGroupWorkspace),
        SettingsGroup::System => t(locale, TextKey::SettingsGroupSystem),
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
    viewport_width: f32,
    locale: Locale,
    settings: &AppSettings,
    editing_profile_id: Option<&str>,
    onboarding: bool,
    active_tab: SettingsTab,
    theme_mode: UiThemeMode,
    language_setting: LanguageSetting,
    font_scale: FontScale,
    show_thinking: bool,
    computer_use: bool,
    connection: &ConnectionTestState,
    fetching_models: bool,
    fetched_models_error: Option<&str>,
    mcp_connected_tools: usize,
    mcp_failures: &[(String, String)],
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

    let matched_tabs = matching_settings_tabs(extended.settings_search, locale);
    let mut nav = div()
        .id("settings-nav-scroll")
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .px(px(10.0))
        .pb(px(16.0));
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
            Label::new(group_label(locale, group))
                .id(SharedString::from(format!("settings-grp-{group:?}")))
                .px(px(12.0))
                .pb(px(4.0))
                .text_size(px(TEXT_MICRO_PX))
                .text_color(tokens.text_muted),
        );
        for tab in group_tabs {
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
            section = section.child(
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
                mcp_raw_json_open,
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
        SettingsTab::Subagents => {
            render_subagents_tab(locale, settings, inputs, &actions, tokens).into_any_element()
        }
        SettingsTab::Projects => div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .w_full()
            .child(crate::views::settings_market::render_projects_manager(
                locale,
                extended.projects,
                extended.project_feedback,
                inputs,
                &actions,
                tokens,
            ))
            .child(render_projects_tab(
                locale,
                extended.instructions,
                extended.memory_feedback,
                inputs,
                &actions,
                tokens,
            ))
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
            .gap(px(14.0))
            .w_full()
            .child(render_network_tab(
                locale,
                settings,
                extended.sync_feedback,
                inputs,
                &actions,
                tokens,
            ))
            .child(crate::views::settings_market::render_s3_and_relocate(
                locale,
                extended.s3_feedback,
                extended.relocate_feedback,
                inputs,
                &actions,
                tokens,
            ))
            .into_any_element(),
        SettingsTab::Automation => render_automation_tab(
            locale,
            settings,
            extended.scheduled_tasks,
            extended.webui_status,
            extended.webui_error,
            extended.remote_probes,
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
            show_thinking,
            settings.close_to_tray,
            settings.keep_awake,
            &actions,
            tokens,
        )
        .into_any_element(),
        SettingsTab::Ai => {
            crate::views::settings_studio::render_ai_tab(locale, settings, inputs, &actions, tokens)
                .into_any_element()
        }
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
        SettingsTab::Tools => render_tools_tab(
            locale,
            computer_use,
            settings.desktop_notifications,
            &settings.tool_permissions,
            settings
                .max_subagent_depth
                .unwrap_or(quench_core::DEFAULT_MAX_SUBAGENT_DEPTH),
            settings.turn_permission_ceiling,
            &settings.external_path_grants,
            storage_stats,
            storage_cleanup_feedback,
            extended.latest_release,
            extended.update_check_error,
            extended.checking_updates,
            extended.update_download_feedback,
            inputs,
            &actions,
            tokens,
        )
        .into_any_element(),
    };

    // Full-window Settings Studio (aligned with PI-Desktop): sits seamlessly beneath the 40px
    // integrated window titlebar so minimize/maximize/close remain accessible and the settings
    // workspace has full breathing room instead of a cramped 920×660 modal.
    let back_actions = actions.clone();
    let back_hover = tokens.tile_hover;
    div()
        .id("settings-studio")
        .absolute()
        .top(px(TOP_BAR_HEIGHT))
        .left_0()
        .right_0()
        .bottom_0()
        .flex()
        .flex_row()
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
                .w(px(if viewport_width < 680. {
                    148.
                } else if viewport_width < 840. {
                    184.
                } else {
                    SETTINGS_NAV_WIDTH
                }))
                .h_full()
                .bg(tokens.sidebar)
                .border_r_1()
                .border_color(tokens.border_subtle)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .px(px(12.0))
                        .pt(px(12.0))
                        .pb(px(12.0))
                        .child(
                            div()
                                .id("settings-back-to-app")
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .h(px(32.0))
                                .px(px(8.0))
                                .rounded(px(ITEM_RADIUS))
                                .cursor_pointer()
                                .hover(move |s| s.bg(back_hover))
                                .on_click(move |_, window, cx| {
                                    call(&back_actions.close, window, cx)
                                })
                                .child(Icons::chevron_left(14.0, tokens.text_secondary))
                                .child(
                                    Label::new(t(locale, TextKey::BackToApp))
                                        .id("settings-back-lbl")
                                        .text_size(px(TEXT_UI_PX))
                                        .text_color(tokens.text_secondary),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .h(px(34.0))
                                .px(px(10.0))
                                .rounded(px(PILL_RADIUS))
                                .bg(tokens.tile)
                                .border_1()
                                .border_color(tokens.border_subtle)
                                .child(Icons::search(13.0, tokens.text_muted))
                                .child(
                                    div().flex_1().min_w(px(0.0)).child(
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
                        .px(px(if viewport_width < 720. {
                            12.
                        } else {
                            SETTINGS_CONTENT_PAD_LEFT
                        }))
                        .pt(px(28.0))
                        .pb(px(36.0))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(18.0))
                                .w_full()
                                .max_w(px(760.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(12.0))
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
                                .child(body),
                        )
                        .with_animation(
                            ("settings-tab-in", active_tab as usize),
                            crate::motion::surface_in(),
                            |el, p| el.opacity(p),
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
                                        if fail_msg.is_some() {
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
                    })),
            );
        }
    }

    let add_actions = actions.clone();
    let add_card = settings_card(tokens)
        .child(
            Label::new(t(locale, TextKey::AddMcpServer))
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
                        .icon(Icons::plus(12.0, tokens.accent_fg))
                        .label(t(locale, TextKey::AddMcpServer))
                        .small()
                        .primary()
                        .on_click(move |_, window, cx| {
                            call(&add_actions.add_mcp_server, window, cx)
                        }),
                ),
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
            settings_card(tokens)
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
            catalog =
                catalog.child(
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
                                        .children((skill.source == PluginSource::Workspace).then(
                                            || {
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
                                            },
                                        ))
                                        .children((skill.source == PluginSource::Workspace).then(
                                            || {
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
                                            },
                                        ))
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
                                            .on_click(move |_, window, cx| {
                                                if let Some(cb) = &toggle_actions.toggle_skill {
                                                    cb(toggle_id.clone(), window, cx);
                                                }
                                            }),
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
                ),
        );
    }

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
    sync_feedback: Option<&(bool, String)>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let proxy_enabled = settings.proxy.enabled;
    let proxy_toggle_actions = actions.clone();
    let proxy_save_actions = actions.clone();
    let proxy_card = settings_card(tokens)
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
                .child(
                    Button::new("net-proxy-toggle")
                        .label(if proxy_enabled {
                            t(locale, TextKey::EnabledLabel)
                        } else {
                            t(locale, TextKey::DisabledLabel)
                        })
                        .xsmall()
                        .outline()
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &proxy_toggle_actions.toggle_proxy_enabled {
                                cb(!proxy_enabled, window, cx);
                            }
                        }),
                ),
        )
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
            div().flex().flex_row().justify_end().child(
                Button::new("net-proxy-save")
                    .label(t(locale, TextKey::SaveProxy))
                    .small()
                    .primary()
                    .on_click(move |_, window, cx| {
                        call(&proxy_save_actions.save_proxy, window, cx)
                    }),
            ),
        );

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

    let push_actions = actions.clone();
    let pull_actions = actions.clone();
    let sync_card = settings_card(tokens)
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
        .child(field(
            "net_sync_pass",
            t(locale, TextKey::SyncPassphraseLabel),
            &inputs.sync_passphrase,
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
        );

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .child(proxy_card)
        .child(vault_card)
        .child(sync_card)
}

#[allow(clippy::too_many_arguments)]
fn render_automation_tab(
    locale: Locale,
    settings: &AppSettings,
    scheduled_tasks: &[ScheduledTask],
    webui_status: Option<&WebUiStatus>,
    webui_error: Option<&str>,
    remote_probes: &HashMap<String, RemoteProbeResult>,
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

    // 2. LAN WebUI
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
                .text_size(px(TEXT_MICRO_PX))
                .text_color(tokens.status_error),
        );
    }

    // 3. Remote SSH Hosts
    let mut remote_card = settings_card(tokens).child(
        Label::new(SharedString::from(format!(
            "{} ({})",
            t(locale, TextKey::RemoteHostsTitle),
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
    remote_card = remote_card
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
                .child(
                    Button::new("remote-add-btn")
                        .label(t(locale, TextKey::AddRemoteHost))
                        .small()
                        .primary()
                        .on_click(move |_, window, cx| {
                            call(&add_remote_actions.add_remote_host, window, cx)
                        }),
                ),
        );

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .child(sched_card)
        .child(webui_card)
        .child(remote_card)
}

#[allow(clippy::too_many_arguments)]
fn render_appearance_tab(
    locale: Locale,
    theme_mode: UiThemeMode,
    language_setting: LanguageSetting,
    font_scale: FontScale,
    show_thinking: bool,
    close_to_tray: bool,
    keep_awake: bool,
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
        .child({
            let toggle_actions = actions.clone();
            let next = !show_thinking;
            settings_card(tokens).child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .flex_1()
                            .min_w(px(0.0))
                            .child(
                                Label::new(t(locale, TextKey::ShowThinkingLabel))
                                    .id("settings-show-thinking-label")
                                    .text_size(px(TEXT_UI_PX))
                                    .text_color(tokens.text_primary),
                            )
                            .child(
                                Label::new(t(locale, TextKey::ShowThinkingDesc))
                                    .id("settings-show-thinking-desc")
                                    .text_size(px(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted),
                            ),
                    )
                    .child(
                        Button::new("settings-toggle-show-thinking")
                            .label(if show_thinking {
                                t(locale, TextKey::EnabledLabel)
                            } else {
                                t(locale, TextKey::DisabledLabel)
                            })
                            .small()
                            .outline()
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &toggle_actions.set_show_thinking {
                                    cb(next, window, cx);
                                }
                            }),
                    ),
            )
        })
        .child(
            crate::views::settings_studio::render_desktop_behavior_cards(
                locale,
                close_to_tray,
                keep_awake,
                actions,
                tokens,
            ),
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

#[allow(clippy::too_many_arguments)]
fn render_tools_tab(
    locale: Locale,
    computer_use: bool,
    desktop_notifications: bool,
    tool_permissions: &std::collections::BTreeMap<String, ToolPermission>,
    subagent_depth: usize,
    turn_ceiling: TurnPermissionCeiling,
    external_grants: &[std::path::PathBuf],
    storage_stats: Option<&StorageStats>,
    storage_cleanup_feedback: Option<&str>,
    latest_release: Option<&ReleaseInfo>,
    update_check_error: Option<&str>,
    checking_updates: bool,
    update_download_feedback: Option<&(bool, String)>,
    inputs: &SettingsInputs,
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
        .child(
            crate::views::settings_studio::render_safety_ceiling_and_grants(
                locale,
                turn_ceiling,
                external_grants,
                inputs,
                actions,
                tokens,
            ),
        )
        .child({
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
        })
        .child({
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
        })
        .child({
            let check_actions = actions.clone();
            let open_actions = actions.clone();
            let current_ver = env!("CARGO_PKG_VERSION");
            let mut card = div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .p(px(12.0))
                .rounded(px(CARD_RADIUS))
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
                                    Label::new(SharedString::from(format!(
                                        "Quench v{current_ver}"
                                    )))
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
        })
}

/// One pill-shaped choice in the Tools tab, mirroring the computer-use chips.
pub(crate) fn tool_choice_chip(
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

pub(crate) fn settings_card(tokens: &ThemeTokens) -> gpui_kit::Div {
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
