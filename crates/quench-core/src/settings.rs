//! Multi-provider settings store, API-key masking and provider connection checks.
//!
//! Settings live in a single `settings.json` file. API keys are persisted so a desktop
//! app keeps working across restarts, but every `Debug` implementation masks them.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use quench_tools::McpServerConfig;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::config::{
    AgentConfig, AgentMode, DEFAULT_MAX_SUBAGENT_DEPTH, PermissionMode, ProviderKind,
    ThinkingLevel, ToolPermission, UNLIMITED_MAX_STEPS,
};
use crate::error::{CoreError, LlmError};
use crate::llm::chat_completions_url;
use crate::llm::openai::is_local_endpoint;

/// Whether the settings editor can save or probe this explicit provider base.
pub fn valid_provider_setup_base(base: &str) -> bool {
    let authority = base
        .strip_prefix("https://")
        .or_else(|| base.strip_prefix("http://"))
        .and_then(|rest| rest.split(['/', '?', '#']).next());
    authority.is_some_and(|host| !host.is_empty() && !host.contains('@'))
        && !base.chars().any(char::is_whitespace)
        && !base.contains('\\')
        && reqwest::Url::parse(base).is_ok_and(|url| {
            url.has_host() && url.username().is_empty() && url.password().is_none()
        })
}

#[cfg(test)]
#[test]
fn provider_setup_base_requires_an_explicit_valid_http_authority() {
    for base in [
        "https://example.com/v1",
        "http://127.0.0.1:3000/v1",
        "http://[::1]:8080",
    ] {
        assert!(valid_provider_setup_base(base), "{base}");
    }
    for base in [
        "",
        "example.com",
        "ftp://example.com",
        "https:///v1",
        "https://a:b@example.com",
        "https://@example.com",
        "https://example.com:65536",
        "https://example.com /v1",
        "https://example.com\\other",
    ] {
        assert!(!valid_provider_setup_base(base), "{base}");
    }
}

/// Masks an API key so it can appear in logs without revealing the secret.
///
/// An empty key becomes `"(empty)"`, keys of four characters or fewer become `"***"`,
/// and longer keys keep at most their first three characters followed by `"***"`.
pub fn mask_api_key(key: &str) -> String {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return "(empty)".to_string();
    }
    if trimmed.chars().count() <= 4 {
        return "***".to_string();
    }
    let prefix: String = trimmed.chars().take(3).collect();
    format!("{prefix}***")
}

/// One configured LLM provider the user can activate.
///
/// `Debug` masks [`Self::api_key`]; `Serialize`/`Deserialize` keep the real key so the
/// settings file can be reloaded on the next launch.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderProfile {
    /// Stable identifier referenced by [`AppSettings::active_profile_id`].
    pub id: String,
    /// Human readable display name.
    pub name: String,
    /// Wire protocol this endpoint speaks.
    #[serde(default)]
    pub kind: ProviderKind,
    /// OpenAI-compatible API base URL (for example `https://api.openai.com/v1`).
    pub api_base: String,
    /// Model identifier sent with each request.
    pub model: String,
    /// API key; empty is allowed for local endpoints such as Ollama.
    pub api_key: String,
    /// Cached model identifiers discovered from `GET /models` or pinned by the user.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_models: Vec<String>,
}

fn default_true() -> bool {
    true
}

impl fmt::Debug for ProviderProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderProfile")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("api_base", &self.api_base)
            .field("model", &self.model)
            .field("api_key", &mask_api_key(&self.api_key))
            .field("kind", &self.kind)
            .finish()
    }
}

impl ProviderProfile {
    /// Builds a runtime configuration for `workspace` from this profile.
    pub fn to_agent_config(&self, workspace: impl Into<PathBuf>) -> AgentConfig {
        let mut config = AgentConfig::new(workspace)
            .with_api_base(self.api_base.as_str())
            .with_api_key(self.api_key.as_str())
            .with_model(self.model.as_str())
            .with_provider_kind(self.kind)
            .with_unlimited_steps(true);
        config.model_request_policy.catalog_api_base = Some(self.api_base.clone());
        config.context_window_tokens = config.effective_context_window_tokens();
        config
    }
}

/// Explicit metadata advertised by a provider for one exact model ID.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProviderModelMetadata {
    /// Advertised context window; absent when the endpoint does not disclose it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_tokens: Option<u32>,
    /// Advertised output limit, never inferred from context size alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    /// Whether the endpoint explicitly identifies the model as reasoning-capable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_reasoning: Option<bool>,
    /// Explicitly advertised tiers understood by Quench; unknown is not an empty list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_levels: Option<Vec<ThinkingLevel>>,
    /// Server default for an enabled reasoning mode, when it is explicitly disclosed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_level: Option<ThinkingLevel>,
    /// Whether the endpoint explicitly supports image inputs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_vision: Option<bool>,
    /// Whether an OpenAI-compatible endpoint accepts explicit reasoning_effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_reasoning_effort: Option<bool>,
}

impl ProviderModelMetadata {
    /// Fills missing valid fields with the pinned exact provider/model snapshot.
    ///
    /// A provider's explicit reasoning capability or tier list wins over the
    /// snapshot. The result is temporary; do not store it as live discovery.
    pub fn with_catalog_fallback(mut self, catalog: Option<Self>) -> Self {
        let Some(catalog) = catalog else {
            return self;
        };
        let live_window = self.context_window_tokens;
        let live_output = self.max_output_tokens;
        self.context_window_tokens =
            bounded_token_override(live_window, catalog.context_window_tokens, 1024);
        self.max_output_tokens = bounded_token_override(live_output, catalog.max_output_tokens, 1);
        self.supports_vision = self.supports_vision.or(catalog.supports_vision);

        // Off is always a valid choice; it doesn't claim provider reasoning support.
        let tier_support = self
            .reasoning_levels
            .as_ref()
            .map(|levels| levels.iter().any(|level| *level != ThinkingLevel::Off));
        let endpoint_disables =
            self.supports_reasoning == Some(false) || tier_support == Some(false);
        let endpoint_enables = self.supports_reasoning == Some(true) || tier_support == Some(true);
        let contradicts_catalog = endpoint_enables && catalog.supports_reasoning == Some(false);
        if endpoint_disables {
            self.supports_reasoning = Some(false);
            if let Some(levels) = &mut self.reasoning_levels {
                levels.retain(|level| *level == ThinkingLevel::Off);
            }
        } else if !contradicts_catalog {
            self.supports_reasoning = self
                .supports_reasoning
                .or(tier_support)
                .or(catalog.supports_reasoning);
            if self.supports_reasoning != Some(false) {
                self.reasoning_levels = self.reasoning_levels.or(catalog.reasoning_levels);
            }
            self.supports_reasoning_effort = self
                .supports_reasoning_effort
                .or(catalog.supports_reasoning_effort);
        } else {
            self.supports_reasoning = self.supports_reasoning.or(tier_support);
        }
        if !contradicts_catalog {
            self.default_reasoning_level = self
                .default_reasoning_level
                .or(catalog.default_reasoning_level);
        }
        self.retain_supported_default_reasoning();
        self
    }

    fn retain_supported_default_reasoning(&mut self) {
        self.default_reasoning_level = self.default_reasoning_level.filter(|level| {
            *level != ThinkingLevel::Off
                && self.supports_reasoning != Some(false)
                && self
                    .reasoning_levels
                    .as_ref()
                    .is_some_and(|levels| levels.contains(level))
        });
    }
}

/// User-owned settings for one exact model ID within one provider. This does not
/// rename the API model ID, and fetching the provider catalog does not modify it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProviderModelOverride {
    /// Custom display label; it is never sent as the model identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// Explicit context budget, replacing advertised or inferred values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_tokens: Option<u32>,
    /// Explicit completion cap, replacing advertised values and bounded by context size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    /// Optional lower starting cap for one bounded output-limit recovery.
    /// Requires an explicit larger max_output_tokens on this exact model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adaptive_output_base_tokens: Option<u32>,
    /// Restriction of selectable/requestable reasoning tiers. Empty disables them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_levels: Option<Vec<ThinkingLevel>>,
    /// Initial reasoning tier when no explicit session selection is present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_thinking_level: Option<ThinkingLevel>,
    /// Explicit image-input setting for this exact ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_vision: Option<bool>,
    /// OpenAI-compatible wire option, independent of logical reasoning tiers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_reasoning_effort: Option<bool>,
}

fn bounded_token_override(
    override_value: Option<u32>,
    advertised: Option<u32>,
    minimum: u32,
) -> Option<u32> {
    let valid = |value: &u32| (minimum..=16_000_000).contains(value);
    override_value
        .filter(valid)
        .or_else(|| advertised.filter(valid))
}

fn merge_model_metadata(
    automatic: Option<&ProviderModelMetadata>,
    manual: Option<&ProviderModelOverride>,
    live: Option<&ProviderModelMetadata>,
) -> ProviderModelMetadata {
    let mut result = automatic.cloned().unwrap_or_default();
    if let Some(manual) = manual {
        result.context_window_tokens = bounded_token_override(
            manual.context_window_tokens,
            result.context_window_tokens,
            1024,
        );
        result.max_output_tokens =
            bounded_token_override(manual.max_output_tokens, result.max_output_tokens, 1).map(
                |limit| {
                    result
                        .context_window_tokens
                        .map_or(limit, |window| limit.min(window - 1))
                },
            );
        if let Some(levels) = &manual.reasoning_levels {
            // An exact correction can replace the offline snapshot. An actual
            // endpoint's explicit limits remain authoritative.
            let constrained: Vec<_> = ThinkingLevel::ALL
                .into_iter()
                .filter(|level| {
                    levels.contains(level)
                        && live
                            .and_then(|record| record.reasoning_levels.as_ref())
                            .is_none_or(|advertised| advertised.contains(level))
                })
                .collect();
            result.supports_reasoning = Some(
                live.and_then(|record| record.supports_reasoning) != Some(false)
                    && constrained.iter().any(|level| *level != ThinkingLevel::Off),
            );
            result.reasoning_levels = Some(constrained);
        }
        result.supports_vision = manual.supports_vision.or(result.supports_vision);
        result.supports_reasoning_effort =
            match live.and_then(|facts| facts.supports_reasoning_effort) {
                Some(false) => Some(false),
                _ => manual
                    .supports_reasoning_effort
                    .or(result.supports_reasoning_effort),
            };
        result.retain_supported_default_reasoning();
    }
    result
}

/// A provider listing, preserving compatibility with endpoints that only return IDs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProviderModelCatalog {
    /// Sorted, deduplicated identifiers.
    pub models: Vec<String>,
    /// Only exact identifiers with explicitly advertised metadata.
    pub metadata: BTreeMap<String, ProviderModelMetadata>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct ModelRequestPolicy {
    pub advertised: BTreeMap<String, ProviderModelMetadata>,
    /// Endpoint-based identity used for a lazy lookup after a session switches models.
    pub catalog_api_base: Option<String>,
    pub overrides: BTreeMap<String, ProviderModelOverride>,
}

impl ModelRequestPolicy {
    pub(crate) fn context_window(&self, model: &str, fallback: u32) -> u32 {
        self.metadata(model)
            .context_window_tokens
            .filter(|n| *n >= 1024)
            .unwrap_or_else(|| {
                if self.catalog_api_base.is_some() {
                    crate::config::DEFAULT_CONTEXT_WINDOW_TOKENS
                } else {
                    fallback.max(1024)
                }
            })
    }

    pub(crate) fn output_limit(&self, model: &str) -> Option<u32> {
        let limit = self.metadata(model).max_output_tokens.filter(|n| *n > 0)?;
        Some(
            limit.min(
                self.context_window(model, crate::config::DEFAULT_CONTEXT_WINDOW_TOKENS)
                    .saturating_sub(1),
            ),
        )
    }

    /// An adaptive policy is opt-in for the exact user-owned override, never
    /// inferred from a catalog limit or inherited from a different model.
    pub(crate) fn adaptive_output_caps(&self, model: &str) -> Option<(u32, u32)> {
        let manual = self.overrides.get(model)?;
        let base = manual.adaptive_output_base_tokens?;
        let high = manual.max_output_tokens?;
        if base == 0
            || base >= high
            || high > crate::config::MAX_ADAPTIVE_OUTPUT_TOKENS
            || self.output_limit(model) != Some(high)
            || self
                .advertised
                .get(model)
                .and_then(|facts| facts.max_output_tokens)
                .filter(|limit| *limit > 0)
                .is_some_and(|limit| high > limit)
        {
            return None;
        }
        Some((base, high))
    }

    fn metadata(&self, model: &str) -> ProviderModelMetadata {
        let catalog = self
            .catalog_api_base
            .as_deref()
            .and_then(|api_base| crate::model_catalog::catalog_model_metadata(api_base, model));
        let automatic = self
            .advertised
            .get(model)
            .cloned()
            .unwrap_or_default()
            .with_catalog_fallback(catalog);
        merge_model_metadata(
            Some(&automatic),
            self.overrides.get(model),
            self.advertised.get(model),
        )
    }

    pub(crate) fn requested_default_thinking(&self, model: &str) -> Option<ThinkingLevel> {
        self.overrides
            .get(model)
            .and_then(|manual| manual.default_thinking_level)
    }

    pub(crate) fn supports_vision(&self, model: &str) -> Option<bool> {
        self.metadata(model).supports_vision
    }

    pub(crate) fn sends_reasoning_effort(&self, model: &str) -> bool {
        self.metadata(model).supports_reasoning_effort != Some(false)
    }

    pub(crate) fn thinking_level(&self, model: &str, requested: ThinkingLevel) -> ThinkingLevel {
        if requested == ThinkingLevel::Off {
            return requested;
        }
        let metadata = self.metadata(model);
        if metadata.supports_reasoning == Some(false)
            || metadata
                .reasoning_levels
                .as_ref()
                .is_some_and(|levels| !levels.contains(&requested))
            || (self.catalog_api_base.is_some()
                && metadata.reasoning_levels.is_none()
                && !ThinkingLevel::LEGACY.contains(&requested))
        {
            return ThinkingLevel::Off;
        }
        requested
    }
}

/// User-defined reusable subagent persona (role, prompt, model and fallback model).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomSubagent {
    /// Stable slug identifier (e.g. `reviewer`, `tester`).
    pub id: String,
    /// Display name shown in the UI.
    pub name: String,
    /// Short description of when to invoke this subagent.
    #[serde(default)]
    pub description: String,
    /// Extra system instructions appended when running this subagent.
    #[serde(default)]
    pub system_prompt: String,
    /// Optional preferred model override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional fallback model when the primary model fails or is unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_model: Option<String>,
}

fn read_new_session_permission_mode<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<PermissionMode, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    // Unknown/future values must neither grant authority nor hide unrelated settings.
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// Independent interface/reply type ramp compatible with PI-Desktop.
pub const TYPE_SCALE_MIN: f32 = 0.80;
pub const TYPE_SCALE_MAX: f32 = 1.50;
pub const TYPE_SCALE_STEP: f32 = 0.025;
pub const TYPE_SCALE_PRESETS: [f32; 4] = [0.85, 1.0, 1.15, 1.25];

/// Clamp and snap to the supported 2.5% grid. It is never used to reinterpret
/// the older string-based reading scale.
pub fn normalize_type_scale(value: f32) -> f32 {
    if !value.is_finite() {
        return 1.0;
    }
    (value.clamp(TYPE_SCALE_MIN, TYPE_SCALE_MAX) * 40.).round() / 40.
}

fn deserialize_optional_type_scale<'de, D>(deserializer: D) -> Result<Option<f32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_f64().map(|value| {
        normalize_type_scale(
            value.clamp(f64::from(TYPE_SCALE_MIN), f64::from(TYPE_SCALE_MAX)) as f32,
        )
    }))
}

/// Persisted per-session right workspace drawer state (open flag + proportional width).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SessionDrawerLayout {
    /// Whether the left session rail is collapsed; old layouts keep it expanded.
    #[serde(default)]
    pub sidebar_collapsed: bool,
    /// Whether the right workspace drawer is open for this session.
    pub open: bool,
    /// Proportional width of the right drawer relative to window width (`0.15..=0.85`).
    pub width_ratio: f32,
}

/// How the transcript presents process details. These preferences never alter retained data or agent behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DialogueDisplay {
    pub expand_running: bool,
    /// When enabled, active streaming thinking blocks auto-expand while live,
    /// then auto-collapse smoothly as soon as each finishes. Tool calls stay collapsed.
    pub follow_live_items: bool,
    pub tool_durations: bool,
    pub changed_files: bool,
    pub turn_stats: bool,
}
impl Default for DialogueDisplay {
    fn default() -> Self {
        Self {
            expand_running: true,
            follow_live_items: true,
            tool_durations: true,
            changed_files: true,
            turn_stats: true,
        }
    }
}

/// Persisted user settings: provider profiles, UI preferences and agent defaults.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSettings {
    /// Identifier of the profile used for new sessions, if the user picked one.
    #[serde(default)]
    pub active_profile_id: Option<String>,
    /// All configured provider profiles.
    #[serde(default)]
    pub profiles: Vec<ProviderProfile>,
    /// Optional external editor command used by the desktop shell.
    #[serde(default)]
    pub editor_command: Option<String>,
    /// UI language setting (`None` or `"auto"` follows OS locale; otherwise e.g. `"zh-CN"`, `"en"`).
    #[serde(default)]
    pub language: Option<String>,
    /// Preferred color theme (`"dark"` or `"light"`).
    #[serde(default)]
    pub theme: Option<String>,
    /// Preferred interactive TUI color theme slug (e.g. `"tempered-steel"`, `"tokyo-night"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tui_theme: Option<String>,
    /// Preferred workbench UI style (`"classic"` or `"tempered-steel"`).
    /// `None` defaults to `"tempered-steel"` on fresh installs and `"classic"` when a legacy theme key is already saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_style: Option<String>,
    /// Preferred reading typography scale (`"compact"`, `"default"`, `"comfortable"`).
    #[serde(default)]
    pub font_scale: Option<String>,
    /// Independent interface typography. Absent is 100%; never inherit the legacy reading preset.
    #[serde(
        default,
        deserialize_with = "deserialize_optional_type_scale",
        skip_serializing_if = "Option::is_none"
    )]
    pub ui_font_scale: Option<f32>,
    /// Independent reply typography. Absent keeps legacy reply/prompt defaults before inheriting the interface.
    #[serde(
        default,
        deserialize_with = "deserialize_optional_type_scale",
        skip_serializing_if = "Option::is_none"
    )]
    pub reply_font_scale_factor: Option<f32>,
    /// Preferred conversation and input column width, in logical pixels.
    #[serde(default)]
    pub reading_width: Option<u16>,
    /// Last-used proportional width of the right workspace drawer (`0.15..=0.85` of window width).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawer_width_ratio: Option<f32>,
    /// Per-session remembered right workspace drawer open state & width ratio, keyed by session ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub session_drawer_layouts: BTreeMap<String, SessionDrawerLayout>,
    /// Workspace headers collapsed in the session list.
    #[serde(default)]
    pub collapsed_projects: Vec<std::path::PathBuf>,
    /// Explicit workspace ordering after a sidebar drag.
    #[serde(default)]
    pub project_order: Vec<std::path::PathBuf>,
    /// Default agent operating mode (`agent`, `plan`, `goal`).
    #[serde(default)]
    pub agent_mode: AgentMode,
    /// Workbench-wide execution step limit. Zero means unlimited; independent of all provider settings.
    #[serde(default)]
    pub behavior_max_steps: usize,
    /// Model response idle timeout in seconds: missing uses five minutes, zero is unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_idle_timeout_secs: Option<u32>,
    /// Legacy/global tool permission policy. Never implies consent for a new desktop chat.
    #[serde(default)]
    pub permission_mode: PermissionMode,
    /// Explicit default for newly created interactive desktop conversations only.
    /// Do not infer this from legacy permission_mode; old installations always start at Ask.
    #[serde(default, deserialize_with = "read_new_session_permission_mode")]
    pub new_session_permission_mode: PermissionMode,
    /// Inactive top-level sessions are archived on launch after this many days; `None` is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_auto_archive_days: Option<u16>,
    /// User-authored text added to the agent prompt across workspaces.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub global_instructions: String,
    /// Default reasoning effort level (`off`, `low`, `medium`, `high`).
    #[serde(default)]
    pub thinking_level: ThinkingLevel,
    /// Whether assistant reasoning / thinking blocks are shown in the timeline (`None` = true).
    #[serde(default)]
    pub show_thinking: Option<bool>,
    /// Detail shown in the transcript, independent of what is recorded in session history.
    #[serde(default)]
    pub dialogue_display: DialogueDisplay,
    /// Whether completed reasoning blocks collapse automatically (legacy default: true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_collapse_thinking: Option<bool>,
    /// Display recorded shell commands as standalone rows within each turn's process.
    /// This is presentation only; false preserves the fully folded layout.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub transcript_command_first: bool,
    /// Whether the composer displays its context usage meter (legacy default: true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_context_usage: Option<bool>,
    /// Explicitly show used or remaining tokens (older saved profiles default to used).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage_remaining: Option<bool>,
    /// Whether Enter sends instead of inserting a newline (legacy default: true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter_to_send: Option<bool>,
    /// Route clicked transcript web links into the embedded Windows browser.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_links_embedded: Option<bool>,
    /// Whether the sidebar running status icon spins (a static mark remains when off).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_running_indicators: Option<bool>,
    /// Whether sidebar session rows display the last update date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_session_timestamps: Option<bool>,
    /// An optional count badge for running sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_running_badge: Option<bool>,
    /// First page size for each recent session group (absent uses 10).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_recent_page_size: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_sort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_show_archived: Option<bool>,
    /// User overrides; missing recognized sidebar modules are visible by default.
    #[serde(
        default,
        deserialize_with = "deserialize_sidebar_modules",
        skip_serializing_if = "std::collections::BTreeMap::is_empty"
    )]
    pub sidebar_modules: std::collections::BTreeMap<String, bool>,
    /// Visibility of the Import session footer shortcut (legacy default: true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_import: Option<bool>,
    /// Optional assistant reply scale, separate from the interface text size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_font_scale: Option<String>,
    /// Skill ids explicitly disabled by the user in Settings -> Skills.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_skills: Vec<String>,
    /// Outbound HTTP/HTTPS/SOCKS5 network proxy for LLM requests.
    #[serde(default)]
    pub proxy: crate::config::NetworkProxyConfig,
    /// When `true`, API keys are sealed in the encrypted local credential vault (`$VAULT:<id>`).
    #[serde(default)]
    pub use_credential_vault: bool,
    /// Optional local/cloud-synced file path for encrypted settings backup & sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_path: Option<String>,
    /// MCP servers started with every session.
    #[serde(default)]
    pub mcp_servers: Vec<McpServerConfig>,
    /// Whether agents may drive this desktop (screenshot, click, type) instead of only files.
    /// Enabled by default (using the built-in background-only Freefall engine).
    #[serde(default = "default_true")]
    pub computer_use: bool,
    /// Built-in pure-Rust desktop-control backend (`Freefall` by default, or `Cua`).
    #[serde(default)]
    pub computer_backend: quench_tools::ComputerBackendKind,
    /// Maximum nested sub-agent depth for `task` calls; `None` uses the built-in default.
    #[serde(default)]
    pub max_subagent_depth: Option<usize>,
    /// Maximum simultaneously occupied subagent slots per root tree.
    #[serde(default)]
    pub max_active_subagents: Option<usize>,
    /// Per-tool approval overrides persisted across launches; `ask` entries are inert.
    #[serde(default)]
    pub tool_permissions: std::collections::BTreeMap<String, ToolPermission>,
    /// User overrides for built-in shortcuts, keyed by command id, valued by keystroke.
    #[serde(default)]
    pub keybindings: std::collections::BTreeMap<String, String>,
    /// Commands explicitly disabled by the user; absent commands keep their defaults.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub unbound_keybindings: std::collections::BTreeSet<String>,
    /// User-defined subagent personas configurable in Settings -> Subagents.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_subagents: Vec<CustomSubagent>,
    /// Stable IDs of disabled built-in roles. Absence means enabled; built-ins are
    /// derived from the catalog, never copied into the custom persona collection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_builtin_subagents: Vec<String>,
    /// Configured SSH remote development hosts (Settings -> Automation & Remote).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_hosts: Vec<crate::remote::RemoteHost>,
    /// Preferred TCP port for the WebUI HTTP server (`None` = `17890`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webui_port: Option<u16>,
    /// Whether the WebUI HTTP server accepts connections from the local network (`0.0.0.0`).
    /// Defaults to `false` (loopback-only `127.0.0.1`).
    #[serde(default)]
    pub webui_allow_lan: bool,
    /// Optional salted SHA-256 hash of a user-configured fixed WebUI password.
    /// Never stores or logs plaintext passwords.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webui_password_hash: Option<String>,
    /// Whether native OS desktop notifications fire on background approvals / turn completions.
    #[serde(default = "default_true")]
    pub desktop_notifications: bool,
    /// Configured web search provider backend (`duckduckgo` / `searxng` / `tavily` / `brave`).
    #[serde(default)]
    pub web_search_backend: quench_tools::WebSearchBackend,
    /// Lazy per-turn tool activation budget policy.
    #[serde(default)]
    pub tool_budget: crate::tool_budget::ToolBudgetPolicy,
    /// Explicitly approved directories outside the workspace root.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_path_grants: Vec<PathBuf>,
    /// Global turn-level permission ceiling (`full`, `allow-edits`, `read-only`).
    #[serde(default)]
    pub turn_permission_ceiling: crate::config::TurnPermissionCeiling,
    /// Dedicated image generation settings (model, size, quality, optional profile).
    #[serde(default)]
    pub image_gen: crate::media::ImageGenConfig,
    /// Dedicated video generation settings (model, resolution, duration, optional profile).
    #[serde(default)]
    pub video_gen: crate::media::VideoGenConfig,
    /// Speech-to-text & live-voice settings (remote STT model or local whisper.cpp).
    #[serde(default)]
    pub voice: crate::voice::VoiceConfig,
    /// Exact provider profile ID and model ID to last accepted advertised metadata.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_model_metadata: BTreeMap<String, BTreeMap<String, ProviderModelMetadata>>,
    /// User overrides are separate from advertisements, keyed by exact provider and model IDs.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_model_overrides: BTreeMap<String, BTreeMap<String, ProviderModelOverride>>,
    /// S3-compatible encrypted cloud sync configuration.
    #[serde(default)]
    pub s3_sync: crate::config_sync::S3SyncConfig,
    /// Optional custom UI font family name (e.g. `Inter`, `Segoe UI`, `JetBrains Mono`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_font_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_font_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_font_family: Option<String>,
    /// Whether closing the main window hides Quench into the persistent system tray.
    #[serde(default)]
    pub close_to_tray: bool,
    /// Whether to keep the machine awake while an agent turn is actively running.
    #[serde(default = "default_true")]
    pub keep_awake: bool,
    /// Prevent idle system sleep throughout the life of the Windows desktop app.
    #[serde(default)]
    pub keep_awake_while_app_running: bool,
    /// Independently prevent idle display sleep while the Windows desktop app runs.
    #[serde(default)]
    pub prevent_screen_sleep: bool,
    /// Enable embedded Billion-Context (`acp-kernel`) 3-tier context compression (`None` = true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_enabled: Option<bool>,
    /// Enable opt-in CCR lossless offload of oversized tool outputs (`acp_retrieve`).
    #[serde(default)]
    pub acp_ccr_enabled: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            active_profile_id: None,
            profiles: Vec::new(),
            editor_command: None,
            language: None,
            theme: None,
            tui_theme: None,
            ui_style: None,
            font_scale: None,
            ui_font_scale: None,
            reply_font_scale_factor: None,
            reading_width: None,
            drawer_width_ratio: None,
            session_drawer_layouts: BTreeMap::new(),
            collapsed_projects: Vec::new(),
            project_order: Vec::new(),
            agent_mode: AgentMode::default(),
            behavior_max_steps: 0,
            model_idle_timeout_secs: None,
            permission_mode: PermissionMode::default(),
            new_session_permission_mode: PermissionMode::default(),
            session_auto_archive_days: None,
            global_instructions: String::new(),
            thinking_level: ThinkingLevel::default(),
            show_thinking: None,
            dialogue_display: DialogueDisplay::default(),
            auto_collapse_thinking: None,
            transcript_command_first: false,
            show_context_usage: None,
            context_usage_remaining: None,
            enter_to_send: None,
            transcript_links_embedded: None,
            sidebar_running_indicators: None,
            sidebar_session_timestamps: None,
            sidebar_running_badge: None,
            sidebar_recent_page_size: None,
            sidebar_sort: None,
            sidebar_show_archived: None,
            sidebar_modules: BTreeMap::new(),
            sidebar_import: None,
            reply_font_scale: None,
            disabled_skills: Vec::new(),
            proxy: crate::config::NetworkProxyConfig::default(),
            use_credential_vault: false,
            sync_path: None,
            mcp_servers: Vec::new(),
            computer_use: true,
            computer_backend: quench_tools::ComputerBackendKind::default(),
            max_subagent_depth: None,
            max_active_subagents: None,
            tool_permissions: BTreeMap::new(),
            keybindings: BTreeMap::new(),
            unbound_keybindings: std::collections::BTreeSet::new(),
            custom_subagents: Vec::new(),
            disabled_builtin_subagents: Vec::new(),
            remote_hosts: Vec::new(),
            webui_port: None,
            webui_allow_lan: false,
            webui_password_hash: None,
            desktop_notifications: false,
            web_search_backend: quench_tools::WebSearchBackend::default(),
            tool_budget: crate::tool_budget::ToolBudgetPolicy::default(),
            external_path_grants: Vec::new(),
            turn_permission_ceiling: crate::config::TurnPermissionCeiling::default(),
            image_gen: crate::media::ImageGenConfig::default(),
            video_gen: crate::media::VideoGenConfig::default(),
            voice: crate::voice::VoiceConfig::default(),
            provider_model_metadata: BTreeMap::new(),
            provider_model_overrides: BTreeMap::new(),
            s3_sync: crate::config_sync::S3SyncConfig::default(),
            ui_font_family: None,
            reply_font_family: None,
            code_font_family: None,
            close_to_tray: false,
            keep_awake: false,
            keep_awake_while_app_running: false,
            prevent_screen_sleep: false,
            acp_enabled: None,
            acp_ccr_enabled: false,
        }
    }
}

impl fmt::Debug for AppSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppSettings")
            .field("active_profile_id", &self.active_profile_id)
            .field("profiles", &self.profiles)
            .field("editor_command", &self.editor_command)
            .field("language", &self.language)
            .field("theme", &self.theme)
            .field("ui_font_scale", &self.ui_font_scale)
            .field("reply_font_scale_factor", &self.reply_font_scale_factor)
            .field("font_scale", &self.font_scale)
            .field("agent_mode", &self.agent_mode)
            .field("permission_mode", &self.permission_mode)
            .field(
                "new_session_permission_mode",
                &self.new_session_permission_mode,
            )
            .field("thinking_level", &self.thinking_level)
            .field("show_thinking", &self.show_thinking)
            .field("disabled_skills", &self.disabled_skills)
            .field("proxy_enabled", &self.proxy.enabled)
            .field("use_credential_vault", &self.use_credential_vault)
            .field("sync_path", &self.sync_path)
            .field("mcp_servers", &self.mcp_servers)
            .field("computer_use", &self.computer_use)
            .field("computer_backend", &self.computer_backend)
            .field("max_subagent_depth", &self.max_subagent_depth)
            .field("max_active_subagents", &self.max_active_subagents)
            .field("tool_permissions", &self.tool_permissions)
            .field("keybindings", &self.keybindings)
            .field("unbound_keybindings", &self.unbound_keybindings)
            .field("custom_subagents", &self.custom_subagents)
            .field("remote_hosts", &self.remote_hosts)
            .field("webui_port", &self.webui_port)
            .field("webui_allow_lan", &self.webui_allow_lan)
            .field(
                "webui_password_hash",
                &self.webui_password_hash.as_ref().map(|_| "[set]"),
            )
            .field("desktop_notifications", &self.desktop_notifications)
            .field("tool_budget", &self.tool_budget)
            .field("external_path_grants", &self.external_path_grants)
            .field("turn_permission_ceiling", &self.turn_permission_ceiling)
            .field("image_gen", &self.image_gen)
            .field("video_gen", &self.video_gen)
            .field("voice", &self.voice)
            .field("s3_sync", &self.s3_sync)
            .field("ui_font_family", &self.ui_font_family)
            .field("close_to_tray", &self.close_to_tray)
            .field("keep_awake", &self.keep_awake)
            .field(
                "keep_awake_while_app_running",
                &self.keep_awake_while_app_running,
            )
            .field("prevent_screen_sleep", &self.prevent_screen_sleep)
            .field("acp_enabled", &self.acp_enabled)
            .field("acp_ccr_enabled", &self.acp_ccr_enabled)
            .finish()
    }
}

fn deserialize_sidebar_modules<'de, D>(
    deserializer: D,
) -> Result<std::collections::BTreeMap<String, bool>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = <serde_json::Value as serde::Deserialize>::deserialize(deserializer)?;
    Ok(match raw {
        serde_json::Value::Object(fields) => fields
            .into_iter()
            // Drop only the retired shortcut; keep unrelated and forward-compatible overrides.
            .filter(|(key, _)| key != "pluginMarket")
            .filter_map(|(key, value)| value.as_bool().map(|visible| (key, visible)))
            .collect(),
        _ => Default::default(),
    })
}

/// User-hideable modules in rail order. Settings is always reachable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarModule {
    NewTask,
    Scheduled,
    Pinned,
    Recent,
    RecentSort,
    RecentNew,
    Projects,
    ProjectsAdd,
    ProjectNew,
    Version,
}
impl SidebarModule {
    pub const ALL: [Self; 10] = [
        Self::NewTask,
        Self::Scheduled,
        Self::Pinned,
        Self::Recent,
        Self::RecentSort,
        Self::RecentNew,
        Self::Projects,
        Self::ProjectsAdd,
        Self::ProjectNew,
        Self::Version,
    ];
    pub fn parent(self) -> Option<Self> {
        match self {
            Self::RecentSort | Self::RecentNew => Some(Self::Recent),
            Self::ProjectsAdd | Self::ProjectNew => Some(Self::Projects),
            _ => None,
        }
    }
    fn key(self) -> &'static str {
        match self {
            Self::NewTask => "newTask",
            Self::Scheduled => "scheduled",
            Self::Pinned => "pinnedSessions",
            Self::Recent => "sessions",
            Self::RecentSort => "sessionSort",
            Self::RecentNew => "newSession",
            Self::Projects => "projects",
            Self::ProjectsAdd => "newProject",
            Self::ProjectNew => "projectNewTask",
            Self::Version => "buildVersion",
        }
    }
}

impl AppSettings {
    /// Initial desktop execution controls, not a runtime fallback on reopen or fork.
    pub fn new_desktop_session_modes(&self) -> (AgentMode, PermissionMode) {
        let mode = if self.agent_mode == AgentMode::Plan {
            AgentMode::Plan
        } else {
            AgentMode::Agent // Goal must still be chosen for the individual conversation.
        };
        (mode, self.new_session_permission_mode)
    }

    /// True for a registered built-in role unless the user explicitly disabled it.
    pub fn builtin_subagent_enabled(&self, id: &str) -> bool {
        crate::delegation::BUILTIN_ROLES.iter().any(|r| r.id == id)
            && !self.disabled_builtin_subagents.iter().any(|s| s == id)
    }

    /// Toggle one known built-in role, leaving custom personas and unrecognized
    /// future-version settings untouched. Calling this twice is idempotent.
    pub fn set_builtin_subagent_enabled(&mut self, id: &str, enabled: bool) {
        if !crate::delegation::BUILTIN_ROLES.iter().any(|r| r.id == id) {
            return;
        }
        self.disabled_builtin_subagents.retain(|s| s != id);
        if !enabled {
            self.disabled_builtin_subagents.push(id.to_string());
        }
    }

    /// Defaults for new Desktop profiles only; an existing file with these
    /// fields absent keeps its previous display behavior.
    pub fn apply_fresh_desktop_display_defaults(&mut self) {
        self.context_usage_remaining.get_or_insert(false);
        self.sidebar_running_indicators.get_or_insert(true);
        self.transcript_links_embedded.get_or_insert(cfg!(windows));
    }
    pub fn sidebar_module_enabled(&self, module: SidebarModule) -> bool {
        self.sidebar_modules
            .get(module.key())
            .copied()
            .unwrap_or(true)
    }

    pub fn sidebar_module_visible(&self, module: SidebarModule) -> bool {
        self.sidebar_module_enabled(module)
            && module
                .parent()
                .is_none_or(|parent| self.sidebar_module_enabled(parent))
    }

    pub fn set_sidebar_module(&mut self, module: SidebarModule, enabled: bool) {
        self.sidebar_modules.insert(module.key().into(), enabled);
    }

    pub fn reset_sidebar_modules(&mut self) {
        for module in SidebarModule::ALL {
            self.sidebar_modules.remove(module.key());
        }
        self.sidebar_import = None;
    }

    /// Whether embedded Billion-Context (`acp-kernel`) hierarchical context compression is active.
    pub fn is_acp_enabled(&self) -> bool {
        self.acp_enabled.unwrap_or(true)
    }

    fn acp_config_for_window(&self, window: usize) -> crate::acp::AcpConfig {
        let mut acp = crate::acp::AcpConfig::default_for_window(window);
        acp.enabled = self.is_acp_enabled();
        acp.ccr.enabled = self.acp_ccr_enabled;
        acp
    }

    /// Effective compaction thresholds for the selected profile, already-resolved window and ACP preference.
    pub fn context_compaction_policy_for_window(
        &self,
        window: u32,
    ) -> crate::compaction::ContextCompactionPolicy {
        crate::compaction::ContextCompactionPolicy::from_acp(
            &self.acp_config_for_window(window as usize),
            crate::DEFAULT_AUTO_COMPACT_RATIO,
        )
    }

    /// Limits each recent-session page to an accessible, validated size.
    pub fn recent_session_page_size(&self) -> usize {
        self.sidebar_recent_page_size
            .filter(|size| (3..=50).contains(size))
            .map_or(5, usize::from)
    }

    /// Resolves the persisted idle limit without confusing a legacy missing field with unlimited.
    pub fn effective_model_idle_timeout_secs(&self) -> u32 {
        self.model_idle_timeout_secs
            .unwrap_or(crate::config::DEFAULT_MODEL_IDLE_TIMEOUT_SECS)
    }

    /// Builds the runtime configuration for `workspace`: the active provider profile with the
    /// app-wide policy (subagent nesting depth, per-tool permissions) layered on top.
    ///
    /// With no profile configured this still returns the defaults with the same policy applied,
    /// so a half-configured install honours saved tool permissions.
    pub fn to_agent_config(&self, workspace: impl Into<PathBuf>) -> AgentConfig {
        let max_depth = self
            .max_subagent_depth
            .unwrap_or(DEFAULT_MAX_SUBAGENT_DEPTH);
        let mut config = match self.active_profile() {
            Some(profile) => {
                let mut config = profile.to_agent_config(workspace);
                config.model_request_policy = self.model_request_policy(profile);
                config.context_window_tokens = config.effective_context_window_tokens();
                config
            }
            None => AgentConfig::new(workspace),
        };
        config.model_idle_timeout_secs = self.effective_model_idle_timeout_secs();
        config = if self.behavior_max_steps == UNLIMITED_MAX_STEPS {
            config.with_unlimited_steps(true)
        } else {
            config.with_max_steps(self.behavior_max_steps)
        };
        let text = self.global_instructions.trim();
        let mut end = text.len().min(crate::instructions::MAX_INSTRUCTION_BYTES);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        if end > 0 {
            config.system_prompt.push_str("\n\n[User Instructions]\n");
            config.system_prompt.push_str(&text[..end]);
        }
        // This is the app-wide fallback. An explicit session selection goes through
        // AgentConfig::with_thinking_level and can intentionally select Off.
        config.thinking_level = self.thinking_level;
        config.computer_use = self.computer_use;
        config.computer_backend = self.computer_backend;
        config.custom_subagents = self.custom_subagents.clone();
        config.disabled_builtin_subagents = self.disabled_builtin_subagents.clone();
        let acp = self.acp_config_for_window(config.effective_context_window_tokens() as usize);
        config
            .with_max_subagent_depth(max_depth)
            .with_max_active_subagents(
                self.max_active_subagents
                    .unwrap_or(crate::config::DEFAULT_MAX_ACTIVE_SUBAGENTS),
            )
            .with_tool_permissions(self.tool_permissions.clone())
            .with_disabled_skills(self.disabled_skills.clone())
            .with_proxy(self.proxy.clone())
            .with_external_path_grants(self.external_path_grants.clone())
            .with_tool_budget(self.tool_budget.clone())
            .with_turn_permission_ceiling(self.turn_permission_ceiling)
            .with_web_search_backend(self.web_search_backend.clone())
            .with_acp(acp)
    }

    pub(crate) fn model_request_policy(&self, profile: &ProviderProfile) -> ModelRequestPolicy {
        ModelRequestPolicy {
            catalog_api_base: Some(profile.api_base.clone()),
            advertised: self
                .provider_model_metadata
                .get(&profile.id)
                .cloned()
                .unwrap_or_default(),
            overrides: self
                .provider_model_overrides
                .get(&profile.id)
                .cloned()
                .unwrap_or_default(),
        }
    }

    /// Raw user override, independent of provider discovery.
    pub fn provider_model_override(
        &self,
        profile_id: &str,
        model: &str,
    ) -> Option<&ProviderModelOverride> {
        self.provider_model_overrides.get(profile_id)?.get(model)
    }

    /// Resolves available automatic facts for an exact model without per-model overrides.
    ///
    /// Live provider facts win field by field. An unsaved endpoint change never
    /// inherits the saved provider's discovery.
    pub fn automatic_model_metadata(
        &self,
        profile: &ProviderProfile,
        model: &str,
    ) -> ProviderModelMetadata {
        let stored = self
            .profiles
            .iter()
            .find(|candidate| candidate.id == profile.id);
        let same_endpoint = stored.is_some_and(|candidate| {
            candidate.kind == profile.kind
                && candidate.api_base.trim().trim_end_matches('/')
                    == profile.api_base.trim().trim_end_matches('/')
        });
        let live = same_endpoint
            .then(|| self.provider_model_metadata.get(&profile.id))
            .flatten()
            .and_then(|models| models.get(model))
            .cloned()
            .unwrap_or_default();
        live.with_catalog_fallback(crate::model_catalog::catalog_model_metadata(
            &profile.api_base,
            model,
        ))
    }

    /// Applies exact model overrides on top of live/snapshot facts.
    pub fn effective_model_metadata(&self, profile_id: &str, model: &str) -> ProviderModelMetadata {
        let automatic = self
            .profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .map(|profile| self.automatic_model_metadata(profile, model))
            .or_else(|| {
                self.provider_model_metadata
                    .get(profile_id)
                    .and_then(|models| models.get(model))
                    .cloned()
            });
        merge_model_metadata(
            automatic.as_ref(),
            self.provider_model_override(profile_id, model),
            self.provider_model_metadata
                .get(profile_id)
                .and_then(|models| models.get(model)),
        )
    }

    /// Initial thinking tier for one model, with the same validation as runtime requests.
    pub fn resolved_model_default_thinking(
        &self,
        profile: &ProviderProfile,
        model: &str,
    ) -> ThinkingLevel {
        let policy = self.model_request_policy(profile);
        policy.thinking_level(
            model,
            policy
                .requested_default_thinking(model)
                .unwrap_or(self.thinking_level),
        )
    }

    /// Apply exact-model disclosure/overrides. An unspecified capability does not prohibit images.
    pub fn resolved_model_supports_vision(&self, profile: &ProviderProfile, model: &str) -> bool {
        self.effective_model_metadata(&profile.id, model)
            .supports_vision
            .unwrap_or(true)
    }

    /// Effective explicit output limit matching the wire request, including context constraints.
    pub fn resolved_model_output_limit(
        &self,
        profile: &ProviderProfile,
        model: &str,
    ) -> Option<u32> {
        self.model_request_policy(profile).output_limit(model)
    }

    /// Effective context capacity for this profile's exact model, matching the runtime.
    pub fn resolved_model_context_window(&self, profile: &ProviderProfile, model: &str) -> u32 {
        self.model_request_policy(profile)
            .context_window(model, crate::DEFAULT_CONTEXT_WINDOW_TOKENS)
    }

    /// Returns the active profile when [`Self::active_profile_id`] resolves to one.
    pub fn active_profile(&self) -> Option<&ProviderProfile> {
        let id = self.active_profile_id.as_deref()?;
        self.profiles.iter().find(|profile| profile.id == id)
    }

    /// Reorders provider profile `id` by `delta` (`-1` up, `+1` down) for Provider Studio drag/sort.
    pub fn move_profile(&mut self, id: &str, delta: isize) -> bool {
        let Some(pos) = self.profiles.iter().position(|p| p.id == id) else {
            return false;
        };
        let target = pos as isize + delta;
        if target < 0 || target >= self.profiles.len() as isize {
            return false;
        }
        self.profiles.swap(pos, target as usize);
        true
    }

    /// Reorders `model` inside `profile_id.available_models` by `delta`.
    pub fn move_model(&mut self, profile_id: &str, model: &str, delta: isize) -> bool {
        let Some(profile) = self.profiles.iter_mut().find(|p| p.id == profile_id) else {
            return false;
        };
        let Some(pos) = profile.available_models.iter().position(|m| m == model) else {
            return false;
        };
        let target = pos as isize + delta;
        if target < 0 || target >= profile.available_models.len() as isize {
            return false;
        }
        profile.available_models.swap(pos, target as usize);
        true
    }

    /// Returns `true` when the desktop shell should show the onboarding flow.
    ///
    /// That is the case when no profile is active, or when the active profile has no API
    /// key while pointing at a remote endpoint.
    pub fn needs_onboarding(&self) -> bool {
        match self.active_profile() {
            None => true,
            Some(profile) => {
                profile.api_key.trim().is_empty() && !is_local_endpoint(&profile.api_base)
            }
        }
    }

    /// Builds a default profile from `QUENCH_API_KEY`, `QUENCH_API_BASE` or `QUENCH_MODEL`
    /// when at least one of those variables is set and non-empty.
    pub fn seed_from_env() -> Option<Self> {
        let names = [
            crate::config::ENV_API_KEY,
            crate::config::ENV_API_BASE,
            crate::config::ENV_MODEL,
        ];
        let has_env = names.iter().any(|name| {
            std::env::var(name)
                .map(|value| !value.trim().is_empty())
                .unwrap_or(false)
        });
        if !has_env {
            return None;
        }
        let config = AgentConfig::from_env();
        let profile = ProviderProfile {
            kind: ProviderKind::OpenAi,
            id: "default".to_string(),
            name: "Default".to_string(),
            api_base: config.api_base,
            model: config.model,
            api_key: config.api_key,
            available_models: Vec::new(),
        };
        Some(Self {
            active_profile_id: Some(profile.id.clone()),
            profiles: vec![profile],
            ..Self::default()
        })
    }

    /// Returns the built-in provider templates offered during onboarding.
    pub fn preset_templates() -> Vec<ProviderProfile> {
        vec![
            ProviderProfile {
                kind: ProviderKind::OpenAi,
                id: "openai".to_string(),
                name: "OpenAI".to_string(),
                api_base: "https://api.openai.com/v1".to_string(),
                model: "gpt-4o-mini".to_string(),
                api_key: String::new(),
                available_models: Vec::new(),
            },
            ProviderProfile {
                kind: ProviderKind::OpenAi,
                id: "deepseek".to_string(),
                name: "DeepSeek".to_string(),
                api_base: "https://api.deepseek.com/v1".to_string(),
                model: "deepseek-chat".to_string(),
                api_key: String::new(),
                available_models: Vec::new(),
            },
            ProviderProfile {
                kind: ProviderKind::OpenAi,
                id: "openrouter".to_string(),
                name: "OpenRouter".to_string(),
                api_base: "https://openrouter.ai/api/v1".to_string(),
                model: "anthropic/claude-sonnet-4".to_string(),
                api_key: String::new(),
                available_models: Vec::new(),
            },
            ProviderProfile {
                kind: ProviderKind::OpenAi,
                id: "ollama".to_string(),
                name: "Ollama (local)".to_string(),
                api_base: "http://127.0.0.1:11434/v1".to_string(),
                model: "qwen2.5-coder:14b".to_string(),
                api_key: "ollama".to_string(),
                available_models: Vec::new(),
            },
        ]
    }
}

/// Persistence backend for [`AppSettings`].
pub trait SettingsStore: Send + Sync {
    /// Loads the stored settings, or `None` when nothing has been saved yet.
    fn load_settings(&self) -> Result<Option<AppSettings>, CoreError>;
    /// Atomically replaces the stored settings.
    fn save_settings(&self, settings: &AppSettings) -> Result<(), CoreError>;
}

/// File-backed [`SettingsStore`] writing `<root>/settings.json`.
pub struct FileSettingsStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl FileSettingsStore {
    /// Opens the store rooted at `root` (the file is `<root>/settings.json`).
    pub fn open(root: impl Into<PathBuf>) -> Self {
        Self {
            path: root.into().join("settings.json"),
            lock: Mutex::new(()),
        }
    }

    /// Opens the store in Quench's data directory (see [`crate::paths::data_root`]).
    pub fn default_location() -> Result<Self, CoreError> {
        Ok(Self::open(crate::paths::data_root()?))
    }

    /// Load the model idle timeout, web-tool routing, backend and permission settings for
    /// the terminal. Does not hydrate credentials for unrelated model profiles, read
    /// transcripts, change the caller's model transport, or write the settings file.
    pub fn apply_cli_web_preferences(&self, config: &mut AgentConfig) -> Result<(), CoreError> {
        #[derive(Default, serde::Deserialize)]
        #[serde(default)]
        struct WebPrefs {
            model_idle_timeout_secs: Option<u32>,
            web_search_backend: quench_tools::WebSearchBackend,
            proxy: crate::config::NetworkProxyConfig,
            tool_permissions: std::collections::BTreeMap<String, ToolPermission>,
        }
        let file = match std::fs::File::open(&self.path) {
            Ok(f) => f,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => {
                return Err(CoreError::Config(
                    "Could not read saved web tool permissions".into(),
                ));
            }
        };
        let prefs: WebPrefs = serde_json::from_reader(std::io::BufReader::new(file))
            .map_err(|_| CoreError::Config("Could not parse saved web tool permissions".into()))?;
        if let Some(seconds) = prefs.model_idle_timeout_secs {
            config.model_idle_timeout_secs = seconds;
        }
        config.web_search_backend = prefs.web_search_backend;
        config.web_tool_proxy = Some(prefs.proxy);
        for name in ["web_search", "web_fetch"] {
            if let Some(&p) = prefs.tool_permissions.get(name) {
                config.tool_permissions.insert(name.into(), p);
            }
        }
        Ok(())
    }

    /// Returns the settings file path.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl SettingsStore for FileSettingsStore {
    fn load_settings(&self) -> Result<Option<AppSettings>, CoreError> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(CoreError::Config(format!(
                    "failed to read settings from {}: {error}",
                    self.path.display()
                )));
            }
        };
        let mut settings = serde_json::from_slice::<AppSettings>(&bytes).map_err(|error| {
            CoreError::Config(format!(
                "failed to parse settings in {}: {error}",
                self.path.display()
            ))
        })?;
        if let Some(parent) = self.path.parent() {
            let vault = crate::vault::CredentialVault::open(parent);
            let _ = vault.hydrate_settings(&mut settings);
        }
        Ok(Some(settings))
    }

    fn save_settings(&self, settings: &AppSettings) -> Result<(), CoreError> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                CoreError::Config(format!(
                    "failed to create settings directory {}: {error}",
                    parent.display()
                ))
            })?;
        }
        let mut to_persist = settings.clone();
        if to_persist.use_credential_vault
            && let Some(parent) = self.path.parent()
        {
            let vault = crate::vault::CredentialVault::open(parent);
            vault.seal_settings(&mut to_persist)?;
        }
        let mut json = serde_json::to_string_pretty(&to_persist)
            .map_err(|error| CoreError::Config(format!("failed to serialize settings: {error}")))?;
        json.push('\n');

        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|error| {
            CoreError::Config(format!(
                "failed to create temporary settings file in {}: {error}",
                parent.display()
            ))
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o600)).map_err(
                |error| {
                    CoreError::Config(format!(
                        "failed to restrict permissions on {}: {error}",
                        temp.path().display()
                    ))
                },
            )?;
        }
        {
            use std::io::Write;
            temp.write_all(json.as_bytes()).map_err(|error| {
                CoreError::Config(format!(
                    "failed to write temporary settings {}: {error}",
                    temp.path().display()
                ))
            })?;
            temp.as_file().sync_all().map_err(|error| {
                CoreError::Config(format!(
                    "failed to flush temporary settings {}: {error}",
                    temp.path().display()
                ))
            })?;
        }
        temp.persist(&self.path).map_err(|error| {
            CoreError::Config(format!(
                "failed to atomically replace settings {}: {}",
                self.path.display(),
                error.error
            ))
        })?;
        Ok(())
    }
}

/// Outcome of a successful [`test_provider_connection`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionTestResult {
    /// Round-trip latency of the successful request, in milliseconds.
    pub latency_ms: u64,
    /// Human readable status message safe to show in the UI.
    pub message: String,
}

/// Probes a provider endpoint to verify the base URL and credentials.
///
/// Tries `GET <api_base>/models` first and falls back to a one-token
/// `POST <api_base>/chat/completions` when the gateway does not implement `/models`.
/// The API key is never included in an error message.
pub async fn test_provider_connection(
    profile: &ProviderProfile,
    cancel: CancellationToken,
) -> Result<ConnectionTestResult, LlmError> {
    if profile.kind == ProviderKind::GoogleGemini {
        return crate::llm::gemini::test_connection(profile, cancel).await;
    }
    if profile.kind == ProviderKind::OpenAiResponses {
        return test_responses_connection(profile, cancel).await;
    }
    let base = profile.api_base.trim().trim_end_matches('/').to_string();
    if base.is_empty() {
        return Err(LlmError::Config("api base url is empty".to_string()));
    }
    if profile.api_key.trim().is_empty() && !is_local_endpoint(&base) {
        return Err(LlmError::Config(
            "api key is not set for a remote provider endpoint".to_string(),
        ));
    }
    let client = crate::llm::build_http_client(None, Some(Duration::from_secs(10)))?;

    let models_url = format!("{base}/models");
    let started = Instant::now();
    let probe = async {
        let mut request = client.get(&models_url);
        if !profile.api_key.trim().is_empty() {
            request = request.bearer_auth(profile.api_key.trim());
        }
        request.send().await
    };
    let response = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(LlmError::Cancelled),
        result = probe => result.map_err(|error| LlmError::Api(format!("request to {models_url} failed: {error}")))?,
    };
    let status = response.status();
    if status.is_success() {
        return Ok(ConnectionTestResult {
            latency_ms: started.elapsed().as_millis() as u64,
            message: format!("Connected ({} ms)", started.elapsed().as_millis()),
        });
    }
    if status.as_u16() != 404 && status.as_u16() != 405 {
        return Err(LlmError::Api(format!(
            "HTTP {} from {models_url}",
            status.as_u16()
        )));
    }

    let chat_url = chat_completions_url(&base);
    let body = serde_json::json!({
        "model": profile.model,
        "messages": [{"role": "user", "content": "ping"}],
        "max_tokens": 1,
        "stream": false,
    });
    let started_fallback = Instant::now();
    let fallback = async {
        let mut request = client.post(&chat_url).json(&body);
        if !profile.api_key.trim().is_empty() {
            request = request.bearer_auth(profile.api_key.trim());
        }
        request.send().await
    };
    let response = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(LlmError::Cancelled),
        result = fallback => result.map_err(|error| LlmError::Api(format!("request to {chat_url} failed: {error}")))?,
    };
    let status = response.status();
    if status.is_success() {
        let latency_ms = started_fallback.elapsed().as_millis() as u64;
        return Ok(ConnectionTestResult {
            latency_ms,
            message: format!("Connected ({latency_ms} ms)"),
        });
    }
    Err(LlmError::Api(format!(
        "HTTP {} from {chat_url}",
        status.as_u16()
    )))
}

pub(crate) fn discovery_extra_header(name: &str) -> bool {
    ![
        "authorization",
        "host",
        "content-length",
        "content-type",
        "accept",
        "transfer-encoding",
    ]
    .iter()
    .any(|reserved| name.eq_ignore_ascii_case(reserved))
}

async fn test_responses_connection(
    profile: &ProviderProfile,
    cancel: CancellationToken,
) -> Result<ConnectionTestResult, LlmError> {
    let mut url = crate::llm::openai_responses::responses_url(&profile.api_base)?;
    url.path_segments_mut()
        .map_err(|_| LlmError::Config("bad Responses API URL".into()))?
        .pop()
        .push("models");
    let key = profile.api_key.trim();
    if key.is_empty() && !is_local_endpoint(url.as_str()) {
        return Err(LlmError::Config(
            "api key is not set for a remote provider endpoint".into(),
        ));
    }
    let client = crate::llm::build_http_client_builder(None, Some(Duration::from_secs(10)))?
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| LlmError::Config("failed to build Responses test client".into()))?;
    let started = Instant::now();
    let mut req = client.get(url);
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }
    let res = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(LlmError::Cancelled),
        result = req.send() => result.map_err(|_| LlmError::Http("Responses connection test failed".into()))?,
    };
    if !res.status().is_success() {
        return Err(LlmError::Api(format!(
            "HTTP {} from Responses provider model discovery",
            res.status().as_u16()
        )));
    }
    let latency_ms = started.elapsed().as_millis() as u64;
    Ok(ConnectionTestResult {
        latency_ms,
        message: format!("Connected ({latency_ms} ms)"),
    })
}

/// Maximum number of model identifiers returned by [`fetch_provider_models`].
pub const MAX_FETCHED_MODELS: usize = 200;

/// Fetches available model IDs from `GET <api_base>/models`.
///
/// Supports standard OpenAI (`{ "data": [{ "id": "..." }] }`), Anthropic (`x-api-key` +
/// `anthropic-version`), and Ollama (`{ "models": [{ "name": "..." }] }`) responses.
/// API keys are never included in returned errors.
pub async fn fetch_provider_models(
    profile: &ProviderProfile,
    cancel: CancellationToken,
) -> Result<Vec<String>, LlmError> {
    Ok(fetch_provider_model_catalog(profile, cancel).await?.models)
}

/// Fetches available model identifiers and explicitly disclosed metadata from `GET /models`.
pub async fn fetch_provider_model_catalog(
    profile: &ProviderProfile,
    cancel: CancellationToken,
) -> Result<ProviderModelCatalog, LlmError> {
    if profile.kind == ProviderKind::GoogleGemini {
        return crate::llm::gemini::fetch_models(profile, cancel).await;
    }
    let base = profile.api_base.trim().trim_end_matches('/').to_string();
    if base.is_empty() {
        return Err(LlmError::Config("api base url is empty".to_string()));
    }
    if profile.api_key.trim().is_empty() && !is_local_endpoint(&base) {
        return Err(LlmError::Config(
            "api key is not set for a remote provider endpoint".to_string(),
        ));
    }
    let mut builder = crate::llm::build_http_client_builder(None, Some(Duration::from_secs(12)))?;
    if profile.kind == ProviderKind::OpenAiResponses {
        builder = builder.redirect(reqwest::redirect::Policy::none());
    }
    let client = builder
        .build()
        .map_err(|error| LlmError::Config(format!("failed to build http client: {error}")))?;

    let models_url = if profile.kind == ProviderKind::OpenAiResponses {
        let mut url = crate::llm::openai_responses::responses_url(&base)?;
        url.path_segments_mut()
            .map_err(|_| LlmError::Config("bad Responses API URL".into()))?
            .pop()
            .push("models");
        url.to_string()
    } else {
        format!("{base}/models")
    };
    let fetch = async {
        let mut request = crate::llm::apply_client_headers(client.get(&models_url));
        let key = profile.api_key.trim();
        if !key.is_empty() {
            match profile.kind {
                ProviderKind::OpenAi | ProviderKind::OpenAiResponses => {
                    request = request.bearer_auth(key)
                }
                ProviderKind::GoogleGemini => unreachable!("Gemini model listing is handled above"),
                ProviderKind::Anthropic => {
                    request = request
                        .header("x-api-key", key)
                        .header("anthropic-version", "2023-06-01");
                }
            }
        }
        request.send().await
    };
    let mut response = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(LlmError::Cancelled),
        result = fetch => result.map_err(|error| LlmError::Api(format!("request to {models_url} failed: {error}")))?,
    };
    let status = response.status();
    if !status.is_success() {
        return Err(LlmError::Api(format!(
            "HTTP {} from {models_url}",
            status.as_u16()
        )));
    }
    // Catalog responses are untrusted; bound memory while streaming, before parsing.
    const MAX_CATALOG_BYTES: usize = 4 * 1024 * 1024;
    let mut body = Vec::new();
    loop {
        let chunk = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(LlmError::Cancelled),
            result = response.chunk() => result.map_err(|error| LlmError::Api(format!("failed reading {models_url}: {error}")))?,
        };
        let Some(chunk) = chunk else {
            break;
        };
        if body.len().saturating_add(chunk.len()) > MAX_CATALOG_BYTES {
            return Err(LlmError::Api("provider model catalog exceeds 4 MiB".into()));
        }
        body.extend_from_slice(&chunk);
    }
    std::str::from_utf8(&body)
        .ok()
        .and_then(parse_provider_model_catalog)
        .ok_or_else(|| LlmError::Api(format!("unexpected JSON payload from {models_url}")))
}

/// Extracts sorted, deduplicated model IDs from an OpenAI / Anthropic / Ollama listing.
pub fn parse_model_list(raw: &str) -> Option<Vec<String>> {
    Some(parse_provider_model_catalog(raw)?.models)
}

/// Parses model identities and explicitly labelled limits/capabilities. Missing,
/// malformed, and unrecognized metadata never imply a capability.
pub fn parse_provider_model_catalog(raw: &str) -> Option<ProviderModelCatalog> {
    use serde_json::Value;
    let value: Value = serde_json::from_str(raw).ok()?;
    let (items, allow_name) = match value.get("data").and_then(Value::as_array) {
        Some(data) => (data, false),
        None => (value.get("models").and_then(Value::as_array)?, true),
    };
    let mut parsed = BTreeMap::new();
    for item in items {
        let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .or_else(|| {
                allow_name
                    .then(|| item.get("name").and_then(Value::as_str))
                    .flatten()
            })
            .map(str::trim)
            .filter(|id| !id.is_empty() && id.len() <= 1024 && !id.chars().any(char::is_control))
        else {
            continue;
        };
        // Prefer the first row for repeated exact IDs instead of blending contradictory
        // properties from separate providers that happen to advertise the same ID.
        parsed
            .entry(id.to_owned())
            .or_insert_with(|| parse_model_metadata(item));
    }
    let mut result = ProviderModelCatalog::default();
    for (id, metadata) in parsed.into_iter().take(MAX_FETCHED_MODELS) {
        if metadata != ProviderModelMetadata::default() {
            result.metadata.insert(id.clone(), metadata);
        }
        result.models.push(id);
    }
    Some(result)
}

fn parse_model_metadata(item: &serde_json::Value) -> ProviderModelMetadata {
    use serde_json::Value;
    fn token_value(value: &Value, minimum: u32) -> Option<u32> {
        let tokens = u32::try_from(value.as_u64()?).ok()?;
        (minimum..=16_000_000).contains(&tokens).then_some(tokens)
    }
    let limits = item.get("limits");
    let top = item.get("top_provider");
    let capabilities = item.get("capabilities");
    let context_window_tokens =
        [Some(item), limits, top]
            .into_iter()
            .flatten()
            .find_map(|record| {
                ["context_window_tokens", "context_window", "context_length"]
                    .iter()
                    .find_map(|key| record.get(key).and_then(|value| token_value(value, 1024)))
            });
    let max_output_tokens = [Some(item), limits, top]
        .into_iter()
        .flatten()
        .find_map(|record| {
            ["max_output_tokens", "max_completion_tokens"]
                .iter()
                .find_map(|key| record.get(key).and_then(|value| token_value(value, 1)))
        })
        .filter(|tokens| context_window_tokens.is_none_or(|window| *tokens <= window));
    let supports_reasoning = [Some(item), capabilities]
        .into_iter()
        .flatten()
        .find_map(|record| {
            ["supports_reasoning", "reasoning"]
                .iter()
                .find_map(|key| record.get(key).and_then(Value::as_bool))
        });
    fn effort_levels(list: &Value) -> Option<Vec<ThinkingLevel>> {
        let values = list.as_array()?;
        // Mixed values or whitespace-only entries do not form a valid disclosure.
        let values = values
            .iter()
            .map(|value| value.as_str().map(str::trim))
            .collect::<Option<Vec<_>>>()?;
        if values.iter().any(|value| value.is_empty()) {
            return None;
        }
        // A valid explicit list is authoritative even if we implement none of its
        // tiers: never replace unknown provider choices with catalog guesses.
        Some(
            ThinkingLevel::ALL
                .into_iter()
                .filter(|level| {
                    values
                        .iter()
                        .any(|candidate| ThinkingLevel::parse_id(candidate) == Some(*level))
                })
                .collect(),
        )
    }
    let nested_effort = [Some(item), capabilities]
        .into_iter()
        .flatten()
        .filter_map(|object| object.get("effort"))
        .find_map(|record| {
            let supported = effort_levels(record.get("supported_levels")?)?;
            let default = record
                .get("default_level")
                .and_then(Value::as_str)
                .and_then(ThinkingLevel::parse_id)
                .filter(|level| *level != ThinkingLevel::Off && supported.contains(level));
            Some((supported, default))
        });
    let flat_levels = [Some(item), capabilities]
        .into_iter()
        .flatten()
        .find_map(|record| {
            [
                "reasoning_levels",
                "supported_reasoning_levels",
                "reasoning_effort_levels",
            ]
            .iter()
            .find_map(|key| effort_levels(record.get(key)?))
        });
    // If a gateway discloses both its accepted effort values and the
    // upstream model's list, only use choices accepted by both.
    let reasoning_levels = match (flat_levels, nested_effort.as_ref()) {
        (Some(mut flat), Some((nested, _))) => {
            flat.retain(|level| nested.contains(level));
            Some(flat)
        }
        (Some(flat), None) => Some(flat),
        (None, Some((nested, _))) => Some(nested.clone()),
        (None, None) => None,
    };
    let default_reasoning_level = nested_effort
        .and_then(|(_, default)| default)
        .filter(|level| {
            supports_reasoning != Some(false)
                && reasoning_levels
                    .as_ref()
                    .is_some_and(|levels| levels.contains(level))
        });
    let explicit_flag = |key: &str| {
        [Some(item), capabilities]
            .into_iter()
            .flatten()
            .find_map(|record| record.get(key).and_then(Value::as_bool))
    };
    ProviderModelMetadata {
        context_window_tokens,
        max_output_tokens,
        supports_reasoning,
        reasoning_levels,
        default_reasoning_level,
        supports_vision: explicit_flag("supports_vision"),
        supports_reasoning_effort: explicit_flag("supports_reasoning_effort"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn model_idle_timeout_resolves_legacy_custom_and_unlimited_preferences() {
        for (extra, expected) in [(None, 300), (Some(17), 17), (Some(0), 0)] {
            let mut json = serde_json::to_value(AppSettings::default()).unwrap();
            assert!(json.get("model_idle_timeout_secs").is_none());
            if let Some(seconds) = extra {
                json["model_idle_timeout_secs"] = serde_json::json!(seconds);
            }
            let settings: AppSettings = serde_json::from_value(json).unwrap();
            assert_eq!(
                settings.to_agent_config(".").model_idle_timeout_secs,
                expected
            );
            let temp = tempfile::tempdir().unwrap();
            let store = FileSettingsStore::open(temp.path());
            store.save_settings(&settings).unwrap();
            assert_eq!(
                store
                    .load_settings()
                    .unwrap()
                    .unwrap()
                    .model_idle_timeout_secs,
                extra
            );
            let mut cli = AgentConfig::new(".");
            store.apply_cli_web_preferences(&mut cli).unwrap();
            assert_eq!(cli.model_idle_timeout_secs, expected);
        }
    }

    #[test]
    fn numeric_appearance_typography_is_bounded_and_leaves_legacy_values_intact() {
        assert_eq!(TYPE_SCALE_PRESETS, [0.85, 1., 1.15, 1.25]);
        assert_eq!(normalize_type_scale(1.119), 1.125);
        assert_eq!(normalize_type_scale(0.2), TYPE_SCALE_MIN);
        assert_eq!(normalize_type_scale(4.0), TYPE_SCALE_MAX);
        assert_eq!(normalize_type_scale(f32::NAN), 1.);
        let old = serde_json::from_str::<AppSettings>(
            r#"{"font_scale":"compact","reply_font_scale":"comfortable"}"#,
        )
        .unwrap();
        assert_eq!(old.ui_font_scale, None);
        assert_eq!(old.reply_font_scale_factor, None);
        assert_eq!(old.font_scale.as_deref(), Some("compact"));
        assert_eq!(old.reply_font_scale.as_deref(), Some("comfortable"));
        let existing = serde_json::to_value(&old).unwrap();
        assert!(existing.get("ui_font_scale").is_none());
        assert!(existing.get("reply_font_scale_factor").is_none());

        let new = serde_json::from_str::<AppSettings>(
            r#"{"ui_font_scale":0.15,"reply_font_scale_factor":1.13,"font_scale":"comfortable"}"#,
        )
        .unwrap();
        assert_eq!(new.ui_font_scale, Some(0.8));
        assert_eq!(new.reply_font_scale_factor, Some(1.125));
        assert_eq!(new.font_scale.as_deref(), Some("comfortable"));
        let reopened: AppSettings =
            serde_json::from_str(&serde_json::to_string(&new).unwrap()).unwrap();
        assert_eq!(reopened.reply_font_scale_factor, Some(1.125));
        let malformed: AppSettings =
            serde_json::from_str(r#"{"ui_font_scale":"abc","reply_font_scale_factor":null}"#)
                .unwrap();
        assert_eq!(malformed.ui_font_scale, None);
        assert_eq!(malformed.reply_font_scale_factor, None);
    }

    use super::*;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn profile_with_key(key: &str) -> ProviderProfile {
        ProviderProfile {
            kind: ProviderKind::OpenAi,
            id: "test".to_string(),
            name: "Test".to_string(),
            api_base: "https://api.example.com/v1".to_string(),
            model: "test-model".to_string(),
            api_key: key.to_string(),
            available_models: Vec::new(),
        }
    }

    #[test]
    fn explicit_shortcut_unbinding_preserves_old_overrides_and_round_trips() {
        let mut settings: AppSettings = serde_json::from_value(serde_json::json!({
            "keybindings": { "toggle_search": "ctrl-shift-k" }
        }))
        .unwrap();
        assert!(settings.unbound_keybindings.is_empty());
        settings.unbound_keybindings.insert("toggle_sidebar".into());
        let back: AppSettings =
            serde_json::from_value(serde_json::to_value(settings).unwrap()).unwrap();
        assert_eq!(
            back.keybindings.get("toggle_search").map(String::as_str),
            Some("ctrl-shift-k")
        );
        assert!(back.unbound_keybindings.contains("toggle_sidebar"));
    }

    #[test]
    fn retired_extension_settings_are_inert_and_not_written_back() {
        let value = serde_json::json!({"disabled_plugins":["legacy"],"plugins":true,"plugin_consents":{"legacy":true},"disabled_skills":["skill:keep"],"mcp_servers":[{"name":"local","command":"unused","disabled":true}]});
        let settings: AppSettings = serde_json::from_value(value).unwrap();
        assert_eq!(settings.disabled_skills, ["skill:keep"]);
        assert_eq!(settings.mcp_servers.len(), 1);
        let saved = serde_json::to_value(settings).unwrap();
        for key in ["disabled_plugins", "plugins", "plugin_consents"] {
            assert!(saved.get(key).is_none());
        }
    }

    #[test]
    fn sidebar_module_defaults_migration_and_reset_are_scoped() {
        let mut settings: AppSettings = serde_json::from_str(
            r#"{"sidebar_plugins":false,"sidebar_running_badge":true,"show_thinking":false,"sidebar_modules":{"pluginMarket":true,"futureWidget":false,"sessionSort":"invalid"}}"#,
        ).unwrap();
        assert!(
            SidebarModule::ALL
                .into_iter()
                .all(|module| AppSettings::default().sidebar_module_visible(module))
        );
        assert!(!settings.sidebar_modules.contains_key("pluginMarket"));
        assert!(
            serde_json::to_value(&settings)
                .unwrap()
                .get("sidebar_plugins")
                .is_none()
        );
        assert!(settings.sidebar_module_visible(SidebarModule::RecentSort));
        settings.set_sidebar_module(SidebarModule::RecentSort, false);
        settings.set_sidebar_module(SidebarModule::Recent, false);
        assert!(settings.sidebar_module_enabled(SidebarModule::RecentNew));
        assert!(!settings.sidebar_module_visible(SidebarModule::RecentNew));
        let mut settings: AppSettings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        settings.set_sidebar_module(SidebarModule::Recent, true);
        assert!(!settings.sidebar_module_visible(SidebarModule::RecentSort));
        assert!(settings.sidebar_module_visible(SidebarModule::RecentNew));
        settings.reset_sidebar_modules();
        assert!(
            SidebarModule::ALL
                .into_iter()
                .all(|module| settings.sidebar_module_visible(module))
        );
        assert_eq!(settings.sidebar_running_badge, Some(true));
        assert_eq!(settings.show_thinking, Some(false));
        assert_eq!(settings.sidebar_modules.get("futureWidget"), Some(&false));
        assert_eq!(settings.context_usage_remaining, None);
        assert_eq!(settings.sidebar_running_indicators, None);
        settings.apply_fresh_desktop_display_defaults();
        assert_eq!(settings.context_usage_remaining, Some(false));
        assert_eq!(settings.sidebar_running_indicators, Some(true));
        settings.sidebar_running_indicators = Some(false);
        settings.context_usage_remaining = Some(true);
        settings.apply_fresh_desktop_display_defaults();
        assert_eq!(settings.context_usage_remaining, Some(true));
        assert_eq!(settings.sidebar_running_indicators, Some(false));
    }

    #[test]
    fn new_desktop_session_defaults_are_explicit_and_fail_closed() {
        use serde_json::json;
        for old in [json!("auto"), json!("accept-edits"), json!("ask")] {
            let cfg: AppSettings =
                serde_json::from_value(json!({"permission_mode":old, "agent_mode":"goal"}))
                    .unwrap();
            assert_eq!(
                cfg.new_desktop_session_modes(),
                (AgentMode::Agent, PermissionMode::Ask)
            );
        }
        for bad in [
            json!(null),
            json!(true),
            json!("future-policy"),
            json!({"permission":"auto"}),
        ] {
            let cfg: AppSettings = serde_json::from_value(
                json!({"new_session_permission_mode":bad,"agent_mode":"plan"}),
            )
            .unwrap();
            assert_eq!(
                cfg.new_desktop_session_modes(),
                (AgentMode::Plan, PermissionMode::Ask)
            );
        }
        for permission in [
            PermissionMode::Ask,
            PermissionMode::AcceptEdits,
            PermissionMode::Auto,
        ] {
            let cfg = AppSettings {
                new_session_permission_mode: permission,
                ..Default::default()
            };
            let roundtrip: AppSettings =
                serde_json::from_value(serde_json::to_value(&cfg).unwrap()).unwrap();
            assert_eq!(
                roundtrip.new_desktop_session_modes(),
                (AgentMode::Agent, permission)
            );
            assert_eq!(roundtrip.permission_mode, PermissionMode::Ask);
        }
    }

    #[test]
    fn desktop_preferences_roundtrip_and_read_legacy_defaults() {
        let legacy: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(legacy.enter_to_send.unwrap_or(true));
        assert!(legacy.auto_collapse_thinking.unwrap_or(true));
        assert!(!legacy.transcript_command_first);
        assert_eq!(legacy.transcript_links_embedded, None);
        assert!(!legacy.voice.microphone_enabled);
        assert_eq!(legacy.recent_session_page_size(), 5);

        let mut preferences = AppSettings {
            enter_to_send: Some(false),
            auto_collapse_thinking: Some(false),
            show_context_usage: Some(false),
            transcript_command_first: true,
            transcript_links_embedded: Some(true),
            sidebar_recent_page_size: Some(15),
            reply_font_scale: Some("comfortable".into()),
            ..legacy
        };
        preferences.voice.microphone_enabled = true;
        preferences.voice.provider_profile_id = Some("speech".into());
        let loaded: AppSettings =
            serde_json::from_str(&serde_json::to_string(&preferences).unwrap()).unwrap();
        assert_eq!(loaded, preferences);
        assert_eq!(loaded.recent_session_page_size(), 15);
        preferences.sidebar_recent_page_size = Some(99);
        assert_eq!(preferences.recent_session_page_size(), 5);
    }

    #[tokio::test]
    async fn misconfigured_local_whisper_does_not_fall_back_to_cloud() {
        let cfg = crate::voice::VoiceConfig {
            use_local_whisper: true,
            ..Default::default()
        };
        let result = crate::transcribe_audio_with_config(
            &profile_with_key("fake"),
            None,
            Vec::new(),
            "clip.wav",
            &cfg,
        )
        .await;
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("audio was not uploaded")
        );
    }

    #[test]
    fn mask_api_key_never_reveals_the_body() {
        assert_eq!(mask_api_key(""), "(empty)");
        assert_eq!(mask_api_key("   "), "(empty)");
        assert_eq!(mask_api_key("abcd"), "***");
        assert_eq!(mask_api_key("sk-123456"), "sk-***");
        assert!(!mask_api_key("sk-secret-123456").contains("secret"));
    }

    #[test]
    fn debug_redacts_api_key() {
        let profile = profile_with_key("sk-secret-123456");
        let profile_debug = format!("{profile:?}");
        assert!(
            !profile_debug.contains("sk-secret-123456"),
            "{profile_debug}"
        );
        assert!(profile_debug.contains("sk-***"), "{profile_debug}");

        let settings = AppSettings {
            active_profile_id: Some(profile.id.clone()),
            profiles: vec![profile.clone()],
            editor_command: Some("code".to_string()),
            ..AppSettings::default()
        };
        let settings_debug = format!("{settings:?}");
        assert!(
            !settings_debug.contains("sk-secret-123456"),
            "{settings_debug}"
        );
        assert!(settings_debug.contains("sk-***"), "{settings_debug}");

        let config = profile.to_agent_config(".");
        let config_debug = format!("{config:?}");
        assert!(!config_debug.contains("sk-secret-123456"), "{config_debug}");
        assert!(config_debug.contains("sk-***"), "{config_debug}");

        let provider = crate::llm::OpenAiCompatibleProvider::new(
            profile.api_base.as_str(),
            profile.api_key.as_str(),
        )
        .expect("provider");
        let provider_debug = format!("{provider:?}");
        assert!(
            !provider_debug.contains("sk-secret-123456"),
            "{provider_debug}"
        );
        assert!(provider_debug.contains("sk-***"), "{provider_debug}");
    }

    #[test]
    fn global_instructions_extend_default_prompt_without_leaking_in_debug() {
        let mut settings = AppSettings::default();
        let previous = settings.to_agent_config(".").system_prompt;
        settings.global_instructions = "Keep changes narrow.".to_owned();
        let config = settings.to_agent_config(".");
        assert_eq!(
            config.system_prompt,
            format!("{previous}\n\n[User Instructions]\nKeep changes narrow.")
        );
        assert!(!format!("{config:?}").contains("Keep changes narrow."));
        settings.global_instructions = "界".repeat(crate::instructions::MAX_INSTRUCTION_BYTES);
        let config = settings.to_agent_config(".");
        let text = config
            .system_prompt
            .split_once("[User Instructions]\n")
            .unwrap()
            .1;
        assert!(text.len() <= crate::instructions::MAX_INSTRUCTION_BYTES);
        assert!(text.ends_with('界'));
    }

    #[test]
    fn file_settings_store_roundtrips_atomically() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FileSettingsStore::open(dir.path());
        assert_eq!(store.load_settings().expect("empty load"), None);

        let settings = AppSettings {
            active_profile_id: Some("openai".to_string()),
            profiles: AppSettings::preset_templates(),
            editor_command: Some("code --wait".to_string()),
            language: Some("zh-CN".to_string()),
            theme: Some("dark".to_string()),
            font_scale: Some("default".to_string()),
            reading_width: Some(960),
            collapsed_projects: vec!["work/a".into()],
            project_order: vec!["work/b".into(), "work/a".into()],
            agent_mode: AgentMode::Plan,
            permission_mode: PermissionMode::AcceptEdits,
            session_auto_archive_days: Some(30),
            global_instructions: "Prefer small, focused changes.".to_owned(),
            thinking_level: ThinkingLevel::Medium,
            show_thinking: Some(true),
            disabled_skills: vec!["local/draft".to_string()],
            proxy: crate::config::NetworkProxyConfig {
                enabled: false,
                direct: false,
                url: "http://127.0.0.1:7890".to_string(),
                no_proxy: "localhost,127.0.0.1".to_string(),
            },
            use_credential_vault: false,
            sync_path: Some("sync/quench.vault.json".to_string()),
            mcp_servers: vec![McpServerConfig::new("docs", "npx", ["-y", "docs-server"])],
            computer_use: true,
            computer_backend: quench_tools::ComputerBackendKind::Freefall,
            max_subagent_depth: Some(3),
            tool_permissions: std::collections::BTreeMap::from([(
                "run_command".to_string(),
                ToolPermission::Deny,
            )]),
            keybindings: std::collections::BTreeMap::from([(
                "search".to_string(),
                "ctrl+f".to_string(),
            )]),
            disabled_builtin_subagents: vec!["builtin:planner".into()],
            custom_subagents: vec![CustomSubagent {
                id: "reviewer".to_string(),
                name: "Code Reviewer".to_string(),
                description: "Audits diffs for regressions".to_string(),
                system_prompt: "Focus on edge cases and tests.".to_string(),
                model: Some("claude-sonnet-4".to_string()),
                fallback_model: Some("gpt-4o-mini".to_string()),
            }],
            remote_hosts: vec![crate::remote::RemoteHost {
                id: "devbox".to_string(),
                name: "Dev Box".to_string(),
                host: "192.168.1.50".to_string(),
                port: 22,
                user: "dev".to_string(),
                remote_path: "/home/dev/app".to_string(),
            }],
            webui_port: Some(17890),
            webui_allow_lan: true,
            webui_password_hash: None,
            desktop_notifications: true,
            web_search_backend: quench_tools::WebSearchBackend::DuckDuckGo,
            tool_budget: crate::tool_budget::ToolBudgetPolicy::default(),
            external_path_grants: Vec::new(),
            turn_permission_ceiling: crate::config::TurnPermissionCeiling::Full,
            image_gen: crate::media::ImageGenConfig::default(),
            video_gen: crate::media::VideoGenConfig::default(),
            voice: crate::voice::VoiceConfig::default(),
            provider_model_metadata: BTreeMap::new(),
            provider_model_overrides: BTreeMap::new(),
            s3_sync: crate::config_sync::S3SyncConfig::default(),
            ui_font_family: None,
            reply_font_family: Some("Arial".into()),
            code_font_family: Some("Consolas".into()),
            context_usage_remaining: Some(true),
            close_to_tray: false,
            keep_awake: true,
            keep_awake_while_app_running: false,
            prevent_screen_sleep: false,
            ..AppSettings::default()
        };
        store.save_settings(&settings).expect("save");
        assert!(store.path().exists());
        assert!(!store.path().with_extension("json.tmp").exists());

        let reused = FileSettingsStore::open(dir.path());
        let loaded = reused
            .load_settings()
            .expect("load")
            .expect("settings present");
        assert_eq!(loaded, settings);
        assert_eq!(
            loaded.active_profile().map(|p| p.id.as_str()),
            Some("openai")
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(store.path())
                .expect("metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "settings must not be world readable");
        }
    }

    #[test]
    fn seed_from_env_and_onboarding_rules() {
        static ENV_LOCK: Mutex<()> = Mutex::new(());
        let _guard = ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let names = [
            crate::config::ENV_API_KEY,
            crate::config::ENV_API_BASE,
            crate::config::ENV_MODEL,
        ];

        let saved: Vec<Option<String>> =
            names.iter().map(|name| std::env::var(name).ok()).collect();
        for name in names {
            unsafe { std::env::remove_var(name) };
        }
        assert!(AppSettings::seed_from_env().is_none());

        unsafe {
            std::env::set_var(crate::config::ENV_API_KEY, "sk-seeded");
            std::env::set_var(crate::config::ENV_API_BASE, "http://127.0.0.1:11434/v1");
            std::env::set_var(crate::config::ENV_MODEL, "seeded-model");
        }
        let seeded = AppSettings::seed_from_env().expect("seeded settings");
        assert_eq!(seeded.active_profile_id.as_deref(), Some("default"));
        let profile = seeded.active_profile().expect("active profile");
        assert_eq!(profile.api_key, "sk-seeded");
        assert_eq!(profile.model, "seeded-model");
        assert_eq!(profile.api_base, "http://127.0.0.1:11434/v1");
        assert!(!seeded.needs_onboarding(), "seeded profile has a key");

        for (name, value) in names.iter().zip(saved) {
            match value {
                Some(value) => unsafe { std::env::set_var(name, value) },
                None => unsafe { std::env::remove_var(name) },
            }
        }

        assert!(AppSettings::default().needs_onboarding());
        let remote_without_key = AppSettings {
            active_profile_id: Some("test".to_string()),
            profiles: vec![profile_with_key("")],
            ..AppSettings::default()
        };
        assert!(remote_without_key.active_profile().is_some());
        assert!(remote_without_key.needs_onboarding());

        let mut local_without_key = remote_without_key.clone();
        local_without_key.profiles[0].api_base = "http://localhost:8080/v1".to_string();
        assert!(!local_without_key.needs_onboarding());
    }

    #[test]
    fn preset_templates_are_valid() {
        let presets = AppSettings::preset_templates();
        assert_eq!(presets.len(), 4);
        let mut ids: Vec<&str> = presets.iter().map(|p| p.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), presets.len(), "profile ids must be unique");
        for preset in &presets {
            assert!(!preset.id.trim().is_empty());
            assert!(!preset.name.trim().is_empty());
            assert!(!preset.model.trim().is_empty());
            assert!(preset.api_base.starts_with("http"), "{}", preset.api_base);
            assert!(
                preset
                    .to_agent_config(".")
                    .effective_context_window_tokens()
                    >= 1024
            );
        }
        let ollama = presets
            .iter()
            .find(|p| p.id == "ollama")
            .expect("ollama preset");
        assert!(is_local_endpoint(&ollama.api_base));
        assert_eq!(ollama.api_key, "ollama");
    }

    struct ScriptedServer {
        base_url: String,
        requests: Arc<Mutex<Vec<String>>>,
    }

    async fn read_request(stream: &mut tokio::net::TcpStream) -> String {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 2048];
        loop {
            match stream.read(&mut chunk).await {
                Ok(0) => break,
                Ok(count) => {
                    buffer.extend_from_slice(&chunk[..count]);
                    if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        String::from_utf8_lossy(&buffer).to_string()
    }

    async fn write_response(stream: &mut tokio::net::TcpStream, status: u16, body: &str) {
        let reason = match status {
            200 => "OK",
            401 => "Unauthorized",
            404 => "Not Found",
            _ => "Status",
        };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.flush().await;
    }

    async fn scripted_server(script: Vec<(u16, &'static str)>) -> ScriptedServer {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let address = listener.local_addr().expect("local addr");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&requests);
        tokio::spawn(async move {
            for (status, body) in script {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let request = read_request(&mut stream).await;
                captured
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(request);
                write_response(&mut stream, status, body).await;
            }
        });
        ScriptedServer {
            base_url: format!("http://{address}/v1"),
            requests,
        }
    }

    /// Starts a server that accepts one connection and never answers, for cancellation tests.
    async fn stalled_server() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stalled server");
        let address = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                tokio::time::sleep(Duration::from_secs(30)).await;
                drop(stream);
            }
        });
        format!("http://{address}/v1")
    }

    #[tokio::test]
    async fn connection_test_reports_success_for_2xx() {
        let server = scripted_server(vec![(200, "{\"data\":[]}")]).await;
        let mut profile = profile_with_key("sk-test-key");
        profile.api_base = server.base_url.clone();
        let result = test_provider_connection(&profile, CancellationToken::new())
            .await
            .expect("connection succeeds");
        assert!(
            result.message.starts_with("Connected"),
            "{}",
            result.message
        );
        assert!(!result.message.contains("sk-test-key"));
        let requests = server.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].starts_with("GET /v1/models"), "{}", requests[0]);
    }

    #[tokio::test]
    async fn connection_test_falls_back_to_chat_completions_on_404() {
        let server = scripted_server(vec![(404, "{}"), (200, "{\"choices\":[]}")]).await;
        let mut profile = profile_with_key("sk-test-key");
        profile.api_base = server.base_url.clone();
        let result = test_provider_connection(&profile, CancellationToken::new())
            .await
            .expect("fallback succeeds");
        assert!(result.message.starts_with("Connected"));
        let requests = server.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].starts_with("GET /v1/models"), "{}", requests[0]);
        assert!(
            requests[1].starts_with("POST /v1/chat/completions"),
            "{}",
            requests[1]
        );
    }

    #[tokio::test]
    async fn connection_test_fails_without_leaking_the_key_on_401() {
        let server = scripted_server(vec![(401, "{\"error\":\"invalid\"}")]).await;
        let mut profile = profile_with_key("sk-secret-123456");
        profile.api_base = server.base_url.clone();
        let error = test_provider_connection(&profile, CancellationToken::new())
            .await
            .expect_err("401 fails");
        let rendered = format!("{error}");
        assert!(rendered.contains("401"), "{rendered}");
        assert!(!rendered.contains("sk-secret-123456"), "{rendered}");
        let requests = server.requests.lock().unwrap();
        assert_eq!(requests.len(), 1, "401 must not be retried");
    }

    #[tokio::test]
    async fn connection_test_can_be_cancelled() {
        let base_url = stalled_server().await;
        let mut profile = profile_with_key("sk-test-key");
        profile.api_base = base_url;
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            token.cancel();
        });
        let started = Instant::now();
        let error = test_provider_connection(&profile, cancel)
            .await
            .expect_err("cancelled");
        assert!(matches!(error, LlmError::Cancelled), "{error:?}");
        assert!(started.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn missing_api_key_is_rejected_for_remote_endpoints() {
        let profile = ProviderProfile {
            kind: ProviderKind::OpenAi,
            api_key: String::new(),
            ..profile_with_key("")
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let error = runtime
            .block_on(test_provider_connection(&profile, CancellationToken::new()))
            .expect_err("missing key rejected");
        assert!(matches!(error, LlmError::Config(_)), "{error:?}");
    }

    #[test]
    fn legacy_settings_json_without_new_fields_deserializes() {
        let raw = r#"{
            "active_profile_id": "default",
            "profiles": [],
            "editor_command": "code"
        }"#;
        let parsed: AppSettings = serde_json::from_str(raw).expect("parse legacy settings");
        assert_eq!(parsed.active_profile_id.as_deref(), Some("default"));
        assert_eq!(parsed.language, None);
        assert_eq!(parsed.agent_mode, AgentMode::Agent);
        assert_eq!(parsed.permission_mode, PermissionMode::Ask);
        assert_eq!(parsed.thinking_level, ThinkingLevel::Off);
        assert_eq!(parsed.show_thinking, None);
    }

    #[test]
    fn parse_model_list_handles_openai_ollama_and_deduplicates() {
        let openai = r#"{"data":[{"id":"gpt-4o"},{"id":"o3-mini"},{"id":"gpt-4o"},{"id":"  "}]}"#;
        assert_eq!(
            parse_model_list(openai),
            Some(vec!["gpt-4o".to_string(), "o3-mini".to_string()])
        );
        let ollama = r#"{"models":[{"name":"qwen2.5-coder:14b"},{"name":"llama3.3"}]}"#;
        assert_eq!(
            parse_model_list(ollama),
            Some(vec![
                "llama3.3".to_string(),
                "qwen2.5-coder:14b".to_string()
            ])
        );
        assert_eq!(parse_model_list(r#"{"unexpected":true}"#), None);
    }

    #[test]
    fn model_discovery_distinguishes_no_unsupported_and_unrecognized_metadata() {
        let raw = r#"{
            "data": [
                {"id":"z-legacy"}, {"id":"exact-v1","context_length":256000,
                    "top_provider":{"max_completion_tokens":48000},
                    "capabilities":{"supports_reasoning":true,"reasoning_levels":["high","low","xhigh","high"]}},
                {"id":"explicit-no","context_window_tokens":8192,"max_output_tokens":4096,
                    "supports_reasoning":false,"reasoning_levels":[]},
                {"id":"unknown-only","reasoning_levels":["ultra"]},
                {"id":"bad","context_window":0,"max_output_tokens":"1024","supports_reasoning":"false"},
                {"id":"bad-cap","context_window_tokens":1024,"max_output_tokens":2048},
                {"id":"exact-v1","context_length":1},
                {"id":" \n "},
                {"id":"embedded\nline"}
            ]}"#;
        let parsed = parse_provider_model_catalog(raw).unwrap();
        assert_eq!(
            parsed.models,
            vec![
                "bad",
                "bad-cap",
                "exact-v1",
                "explicit-no",
                "unknown-only",
                "z-legacy"
            ]
        );
        assert!(!parsed.metadata.contains_key("z-legacy"));
        assert_eq!(
            parsed.metadata["unknown-only"].reasoning_levels,
            Some(Vec::new())
        );
        assert!(!parsed.metadata.contains_key("bad"));
        assert_eq!(parsed.metadata["bad-cap"].max_output_tokens, None);
        assert_eq!(
            parsed.metadata["exact-v1"],
            ProviderModelMetadata {
                context_window_tokens: Some(256_000),
                max_output_tokens: Some(48_000),
                supports_reasoning: Some(true),
                reasoning_levels: Some(vec![
                    ThinkingLevel::Low,
                    ThinkingLevel::High,
                    ThinkingLevel::XHigh
                ]),
                ..ProviderModelMetadata::default()
            }
        );
        assert_eq!(
            parsed.metadata["explicit-no"].supports_reasoning,
            Some(false)
        );
        assert_eq!(
            parsed.metadata["explicit-no"].reasoning_levels,
            Some(Vec::new())
        );
        assert_eq!(parse_model_list(raw).unwrap(), parsed.models);

        let ollama = parse_provider_model_catalog(
            r#"{"models":[{"name":"case:tag","limits":{"context_window":16384}}]}"#,
        )
        .unwrap();
        assert_eq!(
            ollama.metadata["case:tag"].context_window_tokens,
            Some(16_384)
        );
    }

    #[test]
    fn reasoning_tiers_model_discovery_accepts_only_disclosed_deepseek_effort() {
        let response = r#"{
            "data": [
                {"id":"deepseek-flash", "effort":{"supported_levels":["low","high","max"],"default_level":"high"}},
                {"id":"future", "effort":{"supported_levels":["ultra"],"default_level":"ultra"}},
                {"id":"exact", "effort":{"supported_levels":["minimal","xhigh","max"],"default_level":"xhigh"}},
                {"id":"bad-default", "effort":{"supported_levels":["high"],"default_level":"max"}},
                {"id":"gateway", "reasoning_levels":["low","xhigh","max"],
                    "effort":{"supported_levels":["high","max"],"default_level":"high"}}
            ]}"#;
        let listing = parse_provider_model_catalog(response).unwrap();
        let flash = &listing.metadata["deepseek-flash"];
        assert_eq!(
            flash.reasoning_levels,
            Some(vec![
                ThinkingLevel::Low,
                ThinkingLevel::High,
                ThinkingLevel::Max
            ])
        );
        assert_eq!(flash.default_reasoning_level, Some(ThinkingLevel::High));
        assert_eq!(
            listing.metadata["future"].reasoning_levels,
            Some(Vec::new())
        );
        assert_eq!(
            listing.metadata["exact"].default_reasoning_level,
            Some(ThinkingLevel::XHigh)
        );
        assert_eq!(
            listing.metadata["bad-default"].default_reasoning_level,
            None
        );
        assert_eq!(
            listing.metadata["gateway"].reasoning_levels,
            Some(vec![ThinkingLevel::Max])
        );
        assert_eq!(listing.metadata["gateway"].default_reasoning_level, None);

        let bundled = ProviderModelMetadata {
            reasoning_levels: Some(vec![
                ThinkingLevel::Minimal,
                ThinkingLevel::Medium,
                ThinkingLevel::XHigh,
            ]),
            ..Default::default()
        };
        let automatic = flash.clone().with_catalog_fallback(Some(bundled));
        assert_eq!(automatic.reasoning_levels, flash.reasoning_levels);
        let manual = ProviderModelOverride {
            reasoning_levels: Some(vec![ThinkingLevel::XHigh, ThinkingLevel::Max]),
            supports_reasoning_effort: Some(true),
            ..Default::default()
        };
        let explicit_live = ProviderModelMetadata {
            supports_reasoning_effort: Some(false),
            ..flash.clone()
        };
        let effective = merge_model_metadata(Some(&automatic), Some(&manual), Some(&explicit_live));
        assert_eq!(effective.reasoning_levels, Some(vec![ThinkingLevel::Max]));
        assert_eq!(effective.default_reasoning_level, None);
        assert_eq!(effective.supports_reasoning_effort, Some(false));
    }

    #[test]
    fn reasoning_tiers_unknown_profiles_keep_legacy_without_blocking_explicit_overrides() {
        let model = "unlisted-test-model";
        let mut policy = ModelRequestPolicy {
            catalog_api_base: Some("http://127.0.0.1:13000/v1".into()),
            ..Default::default()
        };
        assert_eq!(
            policy.thinking_level(model, ThinkingLevel::High),
            ThinkingLevel::High
        );
        for expanded in [
            ThinkingLevel::Minimal,
            ThinkingLevel::XHigh,
            ThinkingLevel::Max,
        ] {
            assert_eq!(policy.thinking_level(model, expanded), ThinkingLevel::Off);
            assert_eq!(
                ModelRequestPolicy::default().thinking_level(model, expanded),
                expanded
            );
        }
        policy.overrides.insert(
            model.into(),
            ProviderModelOverride {
                reasoning_levels: Some(vec![ThinkingLevel::Max]),
                ..Default::default()
            },
        );
        assert_eq!(
            policy.thinking_level(model, ThinkingLevel::Max),
            ThinkingLevel::Max
        );
        policy.advertised.insert(
            model.into(),
            ProviderModelMetadata {
                reasoning_levels: Some(vec![ThinkingLevel::High]),
                ..Default::default()
            },
        );
        assert_eq!(
            policy.thinking_level(model, ThinkingLevel::Max),
            ThinkingLevel::Off
        );
    }

    #[tokio::test]
    async fn model_discovery_preserves_auth_header_and_path_on_loopback() {
        let server = scripted_server(vec![
            (200, r#"{"data":[{"id":"one","context_length":256000}]}"#),
            (200, r#"{"data":[{"id":"two","supports_reasoning":false}]}"#),
        ])
        .await;
        let mut profile = profile_with_key("fixture-only");
        profile.api_base = server.base_url.clone();
        // Stale service header values in an old file must never reach model discovery.
        let mut old = serde_json::to_value(&profile).unwrap();
        old["headers"] = serde_json::json!({"x-mock-routing":"fixture"});
        profile = serde_json::from_value(old).unwrap();
        let found = fetch_provider_model_catalog(&profile, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(found.metadata["one"].context_window_tokens, Some(256_000));
        profile.kind = ProviderKind::Anthropic;
        let found = fetch_provider_model_catalog(&profile, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(found.metadata["two"].supports_reasoning, Some(false));
        let requests = server.requests.lock().unwrap();
        assert!(requests.iter().all(|r| r.starts_with("GET /v1/models")));
        assert!(
            requests
                .iter()
                .all(|r| !r.to_ascii_lowercase().contains("x-mock-routing:"))
        );
        assert!(
            requests[0]
                .to_ascii_lowercase()
                .contains("authorization: bearer fixture-only")
        );
        assert!(
            requests[1]
                .to_ascii_lowercase()
                .contains("x-api-key: fixture-only")
        );
        assert!(
            requests[1]
                .to_ascii_lowercase()
                .contains("anthropic-version: 2023-06-01")
        );
    }

    #[test]
    fn model_discovery_resolved_runtime_uses_active_profile_model_and_manual_ceilings() {
        let mut profile = profile_with_key("");
        profile.model = "large-fixture".into();
        let profile_id = profile.id.clone();
        let mut settings = AppSettings {
            thinking_level: ThinkingLevel::High,
            active_profile_id: Some(profile_id.clone()),
            profiles: vec![profile],
            ..AppSettings::default()
        };
        let models = BTreeMap::from([
            (
                "large-fixture".into(),
                ProviderModelMetadata {
                    context_window_tokens: Some(240_000),
                    max_output_tokens: Some(22_000),
                    supports_reasoning: Some(true),
                    reasoning_levels: Some(vec![ThinkingLevel::Low]),
                    ..ProviderModelMetadata::default()
                },
            ),
            (
                "small-fixture".into(),
                ProviderModelMetadata {
                    context_window_tokens: Some(8_192),
                    max_output_tokens: Some(512),
                    supports_reasoning: Some(false),
                    reasoning_levels: None,
                    ..ProviderModelMetadata::default()
                },
            ),
        ]);
        settings
            .provider_model_metadata
            .insert(profile_id.clone(), models);
        let mut config = settings.to_agent_config(".");
        assert_eq!(config.effective_context_window_tokens(), 240_000);
        assert_eq!(config.effective_max_output_tokens(), Some(22_000));
        assert_eq!(config.effective_thinking_level(), ThinkingLevel::Off);
        config.thinking_level = ThinkingLevel::Low;
        assert_eq!(config.effective_thinking_level(), ThinkingLevel::Low);
        config.model = "small-fixture".into();
        assert_eq!(config.effective_context_window_tokens(), 8_192);
        assert_eq!(config.effective_max_output_tokens(), Some(512));
        assert_eq!(config.effective_thinking_level(), ThinkingLevel::Off);
        config.model = "unlisted-fixture".into();
        assert_eq!(
            config.effective_context_window_tokens(),
            crate::config::DEFAULT_CONTEXT_WINDOW_TOKENS
        );
        assert_eq!(config.effective_max_output_tokens(), None);
        assert_eq!(config.effective_thinking_level(), ThinkingLevel::Low);

        settings
            .provider_model_overrides
            .entry(profile_id)
            .or_default()
            .insert(
                "large-fixture".into(),
                ProviderModelOverride {
                    context_window_tokens: Some(32_768),
                    max_output_tokens: Some(2_048),
                    ..Default::default()
                },
            );
        let saved = serde_json::to_vec(&settings).unwrap();
        let loaded: AppSettings = serde_json::from_slice(&saved).unwrap();
        let config = loaded.to_agent_config(".");
        assert_eq!(config.effective_context_window_tokens(), 32_768);
        assert_eq!(config.effective_max_output_tokens(), Some(2_048));
        assert_eq!(
            loaded.resolved_model_context_window(&loaded.profiles[0], "small-fixture"),
            8_192
        );
        assert!(
            serde_json::from_str::<AppSettings>("{}")
                .unwrap()
                .provider_model_metadata
                .is_empty()
        );
    }

    #[test]
    fn configured_large_window_survives_reload_discovery_and_model_switch() {
        let mut profile = profile_with_key("");
        profile.api_base = "https://fixture.invalid/v1".into();
        profile.model = "private-large".into();
        let mut settings = AppSettings {
            active_profile_id: Some(profile.id.clone()),
            profiles: vec![profile.clone()],
            ..Default::default()
        };
        settings
            .provider_model_overrides
            .entry(profile.id.clone())
            .or_default()
            .insert(
                "private-large".into(),
                ProviderModelOverride {
                    context_window_tokens: Some(1_050_000),
                    ..Default::default()
                },
            );
        settings
            .provider_model_metadata
            .entry(profile.id.clone())
            .or_default()
            .insert(
                "server-limited".into(),
                ProviderModelMetadata {
                    context_window_tokens: Some(65_536),
                    ..Default::default()
                },
            );
        settings
            .provider_model_metadata
            .entry(profile.id.clone())
            .or_default()
            .insert(
                "manual".into(),
                ProviderModelMetadata {
                    context_window_tokens: Some(65_536),
                    ..Default::default()
                },
            );
        settings
            .provider_model_overrides
            .entry(profile.id.clone())
            .or_default()
            .insert(
                "manual".into(),
                ProviderModelOverride {
                    context_window_tokens: Some(1_050_000),
                    ..Default::default()
                },
            );
        let restored: AppSettings =
            serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        let mut runtime = restored.to_agent_config(".");
        for (model, expected) in [
            ("private-large", 1_050_000),
            ("manual", 1_050_000),
            ("server-limited", 65_536),
        ] {
            runtime.model = model.into();
            assert_eq!(runtime.effective_context_window_tokens(), expected);
            assert_eq!(
                restored.resolved_model_context_window(&restored.profiles[0], model),
                expected
            );
        }
    }

    #[test]
    fn automatic_model_catalog_endpoint_metadata_wins_without_contradictory_reasoning() {
        let offline = ProviderModelMetadata {
            context_window_tokens: Some(400_000),
            max_output_tokens: Some(48_000),
            supports_reasoning: Some(true),
            reasoning_levels: Some(vec![ThinkingLevel::Low, ThinkingLevel::High]),
            default_reasoning_level: None,
            supports_vision: Some(true),
            supports_reasoning_effort: Some(true),
        };
        let live = ProviderModelMetadata {
            context_window_tokens: Some(210_000),
            supports_reasoning: Some(false),
            supports_vision: Some(false),
            ..Default::default()
        };
        let combined = live.with_catalog_fallback(Some(offline.clone()));
        assert_eq!(combined.context_window_tokens, Some(210_000));
        assert_eq!(combined.max_output_tokens, Some(48_000));
        assert_eq!(combined.supports_reasoning, Some(false));
        assert_eq!(combined.reasoning_levels, None);
        assert_eq!(combined.supports_vision, Some(false));
        assert_eq!(combined.supports_reasoning_effort, None);

        let explicit_level = ProviderModelMetadata {
            reasoning_levels: Some(vec![ThinkingLevel::Medium]),
            ..Default::default()
        };
        let combined = explicit_level.with_catalog_fallback(Some(offline.clone()));
        assert_eq!(combined.reasoning_levels, Some(vec![ThinkingLevel::Medium]));
        let combined = ProviderModelMetadata {
            reasoning_levels: Some(Vec::new()),
            ..Default::default()
        }
        .with_catalog_fallback(Some(offline));
        assert_eq!(combined.reasoning_levels, Some(Vec::new()));
        assert_eq!(combined.supports_reasoning, Some(false));

        let combined = ProviderModelMetadata {
            supports_reasoning: Some(true),
            ..Default::default()
        }
        .with_catalog_fallback(Some(ProviderModelMetadata {
            supports_reasoning: Some(false),
            supports_reasoning_effort: Some(false),
            ..Default::default()
        }));
        assert_eq!(combined.supports_reasoning, Some(true));
        assert_eq!(combined.reasoning_levels, None);
        assert_eq!(combined.supports_reasoning_effort, None);
    }

    #[test]
    fn automatic_model_catalog_manual_reasoning_can_correct_snapshot_not_live_capability() {
        let snapshot = ProviderModelMetadata {
            supports_reasoning: Some(false),
            ..Default::default()
        };
        let manual = ProviderModelOverride {
            reasoning_levels: Some(vec![ThinkingLevel::High]),
            ..Default::default()
        };
        let combined = merge_model_metadata(Some(&snapshot), Some(&manual), None);
        assert_eq!(combined.supports_reasoning, Some(true));
        assert_eq!(combined.reasoning_levels, Some(vec![ThinkingLevel::High]));
        let combined = merge_model_metadata(Some(&snapshot), Some(&manual), Some(&snapshot));
        assert_eq!(combined.supports_reasoning, Some(false));
        let live = ProviderModelMetadata {
            reasoning_levels: Some(vec![ThinkingLevel::Low]),
            ..Default::default()
        };
        let combined = merge_model_metadata(Some(&snapshot), Some(&manual), Some(&live));
        assert_eq!(combined.supports_reasoning, Some(false));
        assert_eq!(combined.reasoning_levels, Some(Vec::new()));
    }

    #[test]
    fn automatic_model_catalog_offline_runtime_and_ceiling_respect_saved_endpoint_and_model() {
        let mut profile = profile_with_key("");
        profile.api_base = "https://api.openai.com/v1".into();
        profile.model = "gpt-5.2".into();
        let mut settings = AppSettings {
            active_profile_id: Some(profile.id.clone()),
            profiles: vec![profile.clone()],
            ..Default::default()
        };
        let facts = settings.automatic_model_metadata(&profile, &profile.model);
        assert!(
            facts.context_window_tokens.unwrap() > crate::config::DEFAULT_CONTEXT_WINDOW_TOKENS
        );
        assert!(facts.max_output_tokens.is_some_and(|tokens| tokens > 1000));
        assert_eq!(facts.supports_reasoning, Some(true));
        let config = settings.to_agent_config(".");
        assert_eq!(
            config.effective_context_window_tokens(),
            facts.context_window_tokens.unwrap()
        );
        assert_eq!(
            config.effective_max_output_tokens(),
            facts.max_output_tokens
        );
        assert_eq!(config.effective_thinking_level(), ThinkingLevel::Off);
        // Models picked after an existing configuration is built use their own exact row.
        let unknown = config.clone().with_model("gpt-5.2-other-not-in-snapshot");
        assert_eq!(unknown.effective_max_output_tokens(), None);

        settings
            .provider_model_overrides
            .entry(profile.id.clone())
            .or_default()
            .insert(
                profile.model.clone(),
                ProviderModelOverride {
                    context_window_tokens: Some(48_000),
                    max_output_tokens: Some(2_400),
                    default_thinking_level: Some(ThinkingLevel::Low),
                    ..Default::default()
                },
            );
        let config = settings.to_agent_config(".");
        assert_eq!(config.effective_context_window_tokens(), 48_000);
        assert_eq!(config.effective_max_output_tokens(), Some(2_400));
        assert_eq!(config.effective_thinking_level(), ThinkingLevel::Low);
        assert_eq!(
            config
                .clone()
                .with_thinking_level(ThinkingLevel::Off)
                .effective_thinking_level(),
            ThinkingLevel::Off
        );

        settings.provider_model_metadata.insert(
            profile.id.clone(),
            BTreeMap::from([(
                profile.model.clone(),
                ProviderModelMetadata {
                    context_window_tokens: Some(24_000),
                    supports_reasoning: Some(false),
                    ..Default::default()
                },
            )]),
        );
        let cfg = settings.to_agent_config(".");
        assert_eq!(cfg.effective_context_window_tokens(), 48_000);
        assert_eq!(cfg.effective_max_output_tokens(), Some(2_400));
        assert_eq!(cfg.effective_thinking_level(), ThinkingLevel::Off);
        assert_eq!(
            settings
                .automatic_model_metadata(&profile, &profile.model)
                .max_output_tokens,
            facts.max_output_tokens
        );
        let mut new_endpoint = profile.clone();
        new_endpoint.api_base = "https://catalog-fixture.invalid/v1".into();
        assert_eq!(
            settings.automatic_model_metadata(&new_endpoint, &profile.model),
            ProviderModelMetadata::default()
        );

        // A user's exact manual correction still overrides both automatic sources.
        settings
            .provider_model_overrides
            .entry(profile.id.clone())
            .or_default()
            .insert(
                profile.model.clone(),
                ProviderModelOverride {
                    context_window_tokens: Some(50_000),
                    max_output_tokens: Some(3_200),
                    ..Default::default()
                },
            );
        let cfg = settings.to_agent_config(".");
        assert_eq!(cfg.effective_context_window_tokens(), 50_000);
        assert_eq!(cfg.effective_max_output_tokens(), Some(3_200));
        assert_eq!(
            settings
                .automatic_model_metadata(&profile, &profile.model)
                .context_window_tokens,
            Some(24_000)
        );
    }

    #[test]
    fn model_override_resolves_each_exact_provider_and_model_and_roundtrips() {
        let mut first = profile_with_key("");
        first.model = "fixture-a".into();
        let mut second = first.clone();
        second.id = "secondary".into();
        let id = first.id.clone();
        let mut settings = AppSettings {
            active_profile_id: Some(id.clone()),
            profiles: vec![first, second],
            thinking_level: ThinkingLevel::High,
            ..AppSettings::default()
        };
        settings.provider_model_metadata.insert(
            id.clone(),
            BTreeMap::from([(
                "fixture-a".into(),
                ProviderModelMetadata {
                    context_window_tokens: Some(64_000),
                    max_output_tokens: Some(16_000),
                    supports_reasoning: Some(true),
                    reasoning_levels: Some(vec![ThinkingLevel::Low, ThinkingLevel::High]),
                    ..Default::default()
                },
            )]),
        );
        settings.provider_model_overrides.insert(
            id.clone(),
            BTreeMap::from([(
                "fixture-a".into(),
                ProviderModelOverride {
                    alias: Some("Human-only alias".into()),
                    context_window_tokens: Some(40_000),
                    max_output_tokens: Some(3_000),
                    adaptive_output_base_tokens: None,
                    reasoning_levels: Some(vec![ThinkingLevel::Low, ThinkingLevel::Medium]),
                    default_thinking_level: Some(ThinkingLevel::Low),
                    supports_vision: Some(false),
                    supports_reasoning_effort: Some(false),
                },
            )]),
        );
        let saved = serde_json::to_vec(&settings).unwrap();
        let settings: AppSettings = serde_json::from_slice(&saved).unwrap();
        assert_eq!(
            settings
                .provider_model_override(&id, "fixture-a")
                .unwrap()
                .alias
                .as_deref(),
            Some("Human-only alias")
        );
        let cfg = settings.to_agent_config(".");
        assert_eq!(cfg.model, "fixture-a");
        assert_eq!(cfg.effective_context_window_tokens(), 40_000);
        assert_eq!(cfg.effective_max_output_tokens(), Some(3_000));
        assert_eq!(cfg.effective_thinking_level(), ThinkingLevel::Low);
        assert!(!cfg.allows_model_image_input());
        assert_eq!(
            cfg.clone()
                .with_thinking_level(ThinkingLevel::Off)
                .effective_thinking_level(),
            ThinkingLevel::Off
        );
        assert_eq!(
            cfg.clone()
                .with_thinking_level(ThinkingLevel::Medium)
                .effective_thinking_level(),
            ThinkingLevel::Off
        );
        assert_eq!(
            settings
                .effective_model_metadata(&id, "fixture-a")
                .reasoning_levels,
            Some(vec![ThinkingLevel::Low])
        );
        assert!(!settings.resolved_model_supports_vision(&settings.profiles[0], "fixture-a"));
        let different_model = cfg.clone().with_model("Fixture-A");
        assert_eq!(
            different_model.effective_context_window_tokens(),
            crate::DEFAULT_CONTEXT_WINDOW_TOKENS
        );
        assert_eq!(different_model.effective_max_output_tokens(), None);
        assert_eq!(
            different_model.effective_thinking_level(),
            ThinkingLevel::High
        );
        assert!(different_model.allows_model_image_input());
        assert_eq!(
            settings.effective_model_metadata("secondary", "fixture-a"),
            ProviderModelMetadata::default()
        );

        let mut changed = settings;
        let manual = changed
            .provider_model_overrides
            .get_mut(&id)
            .unwrap()
            .get_mut("fixture-a")
            .unwrap();
        manual.context_window_tokens = Some(128_000);
        manual.max_output_tokens = Some(170_000);
        let corrected = changed.to_agent_config(".");
        assert_eq!(corrected.effective_context_window_tokens(), 128_000);
        assert_eq!(corrected.effective_max_output_tokens(), Some(127_999));
        assert_eq!(
            changed.resolved_model_output_limit(&changed.profiles[0], "fixture-a"),
            Some(127_999)
        );
        assert!(
            serde_json::from_str::<AppSettings>("{}")
                .unwrap()
                .provider_model_overrides
                .is_empty()
        );
    }

    #[test]
    fn thinking_level_maps_to_provider_request_bodies() {
        use crate::conversation::Message;
        use crate::llm::{LlmRequest, anthropic, openai};

        let off = LlmRequest::new("m", vec![Message::user("hi")], Vec::new());
        assert!(openai::build_body(&off).get("reasoning_effort").is_none());
        assert!(
            anthropic::build_request_body(&off, 4096)
                .get("thinking")
                .is_none()
        );

        let high = off.with_thinking_level(ThinkingLevel::High);
        assert_eq!(openai::build_body(&high)["reasoning_effort"], "high");
        let ant = anthropic::build_request_body(&high, 4096);
        assert_eq!(ant["thinking"]["type"], "enabled");
        assert_eq!(ant["thinking"]["budget_tokens"], 3_072);
        assert_eq!(ant["max_tokens"], 4_096);

        let ant = anthropic::build_request_body(&high, 24_576);
        assert_eq!(ant["thinking"]["budget_tokens"], 16_384);
        assert_eq!(ant["max_tokens"], 24_576);
    }

    #[test]
    fn dialogue_display_defaults_and_partial_preferences_roundtrip() {
        let old: AppSettings = serde_json::from_str("{}").unwrap();
        let on = DialogueDisplay {
            expand_running: true,
            follow_live_items: true,
            tool_durations: true,
            changed_files: true,
            turn_stats: true,
        };
        assert_eq!(old.dialogue_display, on);
        let saved: AppSettings = serde_json::from_value(
            serde_json::json!({"dialogue_display":{"expand_running":false,"tool_durations":false}}),
        )
        .unwrap();
        let mixed = DialogueDisplay {
            expand_running: false,
            tool_durations: false,
            ..on
        };
        assert_eq!(saved.dialogue_display, mixed);
        let dir = tempfile::tempdir().unwrap();
        FileSettingsStore::open(dir.path())
            .save_settings(&saved)
            .unwrap();
        let reloaded = FileSettingsStore::open(dir.path())
            .load_settings()
            .unwrap()
            .unwrap();
        assert_eq!(reloaded.dialogue_display, mixed);
    }

    #[test]
    fn adaptive_output_policy_is_exact_model_explicit_persisted_and_bounded() {
        let raw = serde_json::json!({
            "active_profile_id": "p",
            "profiles": [
                {"id":"p","name":"P","api_base":"http://127.0.0.1:9999/v1","api_key":"fixture","model":"one","available_models":["one","two"]},
                {"id":"q","name":"Q","api_base":"http://127.0.0.1:9998/v1","api_key":"fixture","model":"one","available_models":["one"]}
            ],
            "provider_model_metadata":{"p":{"one":{"context_window_tokens":65536,"max_output_tokens":16384},"two":{"context_window_tokens":65536,"max_output_tokens":16384}}},
            "provider_model_overrides":{"p":{"one":{"context_window_tokens":65536,"max_output_tokens":16384,"adaptive_output_base_tokens":8192}}}
        });
        let settings: AppSettings = serde_json::from_value(raw).unwrap();
        let encoded = serde_json::to_vec(&settings).unwrap();
        let restored: AppSettings = serde_json::from_slice(&encoded).unwrap();
        let cfg = restored.to_agent_config(".");
        assert_eq!(cfg.effective_dynamic_output_caps(), Some((8192, 16384)));
        assert_eq!(cfg.effective_max_output_tokens(), Some(16384));
        assert_eq!(
            cfg.clone()
                .with_model("two")
                .effective_dynamic_output_caps(),
            None
        );
        let mut other = restored.clone();
        other.active_profile_id = Some("q".into());
        assert_eq!(
            other.to_agent_config(".").effective_dynamic_output_caps(),
            None
        );

        for (base, high, context) in [
            (None, Some(16384), Some(65536)),
            (Some(8192), None, Some(65536)),
            (Some(0), Some(16384), Some(65536)),
            (Some(8192), Some(8192), Some(65536)),
            (Some(16384), Some(8192), Some(65536)),
            (Some(8192), Some(32768), Some(65536)),
            (Some(8192), Some(16384), Some(16384)),
        ] {
            let mut invalid = restored.clone();
            let manual = invalid
                .provider_model_overrides
                .get_mut("p")
                .unwrap()
                .get_mut("one")
                .unwrap();
            manual.adaptive_output_base_tokens = base;
            manual.max_output_tokens = high;
            manual.context_window_tokens = context;
            assert_eq!(
                invalid.to_agent_config(".").effective_dynamic_output_caps(),
                None
            );
        }
        let mut lower = restored.clone();
        lower
            .provider_model_metadata
            .get_mut("p")
            .unwrap()
            .get_mut("one")
            .unwrap()
            .max_output_tokens = Some(8192);
        assert_eq!(
            lower.to_agent_config(".").effective_dynamic_output_caps(),
            None
        );
        let mut old = restored.clone();
        old.provider_model_overrides
            .get_mut("p")
            .unwrap()
            .get_mut("one")
            .unwrap()
            .adaptive_output_base_tokens = None;
        let old_json = serde_json::to_value(&old).unwrap();
        assert!(
            old_json["provider_model_overrides"]["p"]["one"]
                .get("adaptive_output_base_tokens")
                .is_none()
        );
        assert_eq!(
            old.to_agent_config(".").effective_dynamic_output_caps(),
            None
        );
        assert_eq!(
            old.to_agent_config(".").effective_max_output_tokens(),
            Some(16384)
        );
    }

    #[test]
    fn retired_service_data_is_ignored_without_migration_or_fallback() {
        // Deliberately invalid types would fail deserialization if these fields still existed.
        // The other obsolete values are valid, but must have no effect whatsoever.
        let stale = serde_json::json!({
            "active_profile_id":"p",
            "profiles":[{"id":"p","name":"Proxy","api_base":"https://fixture.invalid/v1","api_key":"fixture","model":"one",
                "available_models":["one","two"],"max_steps":"broken","context_window_tokens":2048,
                "auto_compact_ratio":0.1,"headers":{"x-stale":"MUST-NOT-SEND"},
                "supports_vision":false,"supports_tools":false,"supports_reasoning":"broken"}],
            "provider_tuning":{"p":{"max_output_tokens":2,"default_thinking":"high","temperature":1.5}},
            "provider_tls":"malformed","vendor_accounts":"malformed",
            "provider_model_overrides":{"p":{"one":{"context_window_tokens":1050000,"max_output_tokens":8192,"reasoning_levels":["low","high"],"default_thinking_level":"high","supports_vision":false}}}
        });
        let settings: AppSettings = serde_json::from_value(stale).unwrap();
        let config = settings.to_agent_config(".");
        assert_eq!(config.effective_step_limit(), None);
        assert_eq!(config.auto_compact_ratio, crate::DEFAULT_AUTO_COMPACT_RATIO);
        assert!(config.headers.is_empty());
        assert_eq!(config.effective_context_window_tokens(), 1_050_000);
        assert_eq!(config.effective_max_output_tokens(), Some(8192));
        assert_eq!(config.effective_thinking_level(), ThinkingLevel::High);
        assert!(!config.allows_model_image_input());
        let other = config.with_model("two");
        assert_eq!(
            other.effective_context_window_tokens(),
            crate::DEFAULT_CONTEXT_WINDOW_TOKENS
        );
        assert_eq!(other.effective_max_output_tokens(), None);
        assert_eq!(other.effective_thinking_level(), ThinkingLevel::Off);
        assert!(other.allows_model_image_input());
        let encoded = serde_json::to_value(&settings).unwrap();
        for key in ["provider_tls", "provider_tuning", "vendor_accounts"] {
            assert!(encoded.get(key).is_none(), "{key}");
        }
        for key in [
            "max_steps",
            "context_window_tokens",
            "auto_compact_ratio",
            "headers",
            "supports_vision",
            "supports_tools",
            "supports_reasoning",
        ] {
            assert!(encoded["profiles"][0].get(key).is_none(), "{key}");
        }
        // Similar model names are not evidence; neither a sibling nor a retired service should impose a ceiling.
        let unknown = other.with_model("gpt-4-not-a-real-catalog-row");
        assert_eq!(
            unknown.effective_context_window_tokens(),
            crate::DEFAULT_CONTEXT_WINDOW_TOKENS
        );
        assert_eq!(unknown.effective_max_output_tokens(), None);
        let mut global: AppSettings = serde_json::from_value(encoded).unwrap();
        global.behavior_max_steps = 7;
        assert_eq!(global.to_agent_config(".").effective_step_limit(), Some(7));
    }

    #[test]
    fn profiles_default_to_unlimited_steps() {
        let profile: ProviderProfile = serde_json::from_str(
            r#"{"id":"p1","name":"P1","api_base":"https://api.example.com/v1","model":"m","api_key":"k"}"#,
        )
        .unwrap();
        let config = profile.to_agent_config(".");
        assert!(config.unlimited_steps);
        assert_eq!(config.effective_step_limit(), None);

        for template in AppSettings::preset_templates() {
            assert_eq!(
                template.to_agent_config(".").effective_step_limit(),
                None,
                "preset `{}` should default to unlimited steps",
                template.id
            );
        }
    }

    #[test]
    fn to_agent_config_propagates_computer_use_and_backend() {
        let mut settings = AppSettings::default();
        assert!(settings.computer_use);
        assert_eq!(
            settings.computer_backend,
            quench_tools::ComputerBackendKind::Freefall
        );

        let default_cfg = settings.to_agent_config(".");
        assert!(default_cfg.computer_use);
        assert_eq!(
            default_cfg.computer_backend,
            quench_tools::ComputerBackendKind::Freefall
        );

        settings.computer_use = false;
        settings.computer_backend = quench_tools::ComputerBackendKind::Cua;
        let disabled_cfg = settings.to_agent_config(".");
        assert!(!disabled_cfg.computer_use);
        assert_eq!(
            disabled_cfg.computer_backend,
            quench_tools::ComputerBackendKind::Cua
        );

        let legacy: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(legacy.computer_use);
        assert!(legacy.to_agent_config(".").computer_use);
    }
}
