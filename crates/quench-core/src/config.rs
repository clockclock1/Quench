//! Runtime configuration for the agent, populated from environment variables.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Environment variable holding the OpenAI-compatible API base URL.
pub const ENV_API_BASE: &str = "QUENCH_API_BASE";
/// Environment variable holding the API key.
pub const ENV_API_KEY: &str = "QUENCH_API_KEY";
/// Environment variable holding the model name.
pub const ENV_MODEL: &str = "QUENCH_MODEL";

/// Default chat completions base URL (OpenAI).
pub const DEFAULT_API_BASE: &str = "https://api.openai.com/v1";
/// Default model name.
pub const DEFAULT_MODEL: &str = "gpt-4o-mini";
/// Default finite fallback cap on tool-calling iterations when a numeric limit is requested.
/// New sessions default to unlimited steps (`unlimited_steps = true`).
pub const DEFAULT_MAX_STEPS: usize = 20;
/// Sentinel value in persisted profiles meaning "no per-turn tool step limit".
pub const UNLIMITED_MAX_STEPS: usize = 0;
/// Default assumed context window of the active model, in tokens.
pub const DEFAULT_CONTEXT_WINDOW_TOKENS: u32 = 128_000;
/// Highest user-authorized output cap permitted for the optional one-shot recovery.
pub const MAX_ADAPTIVE_OUTPUT_TOKENS: u32 = 16_384;
/// Default fraction of the context window that may be filled before auto-compaction runs.
pub const DEFAULT_AUTO_COMPACT_RATIO: f32 = 0.80;

/// Default system prompt used when the caller does not provide one.
pub const DEFAULT_SYSTEM_PROMPT: &str = "\
You are Quench, a careful terminal coding agent operating inside a sandboxed workspace.\n\
\n\
Act, do not narrate. Use the built-in tools (`read_file`, `grep_search`, `edit_file`, `write_file`, \
`run_command`) to inspect the repository, make the required changes and verify them.\n\
\n\
Hard rules:\n\
- Never end your turn right after announcing a plan (for example \"I'll read the files first\" or \
\"Next I will update the tests\") without actually calling the tool you just announced.\n\
- Every turn must either call tools or deliver the final answer. A message that only describes \
future work is a failure.\n\
- Keep calling tools until all requested edits are written to disk and the relevant tests or \
commands have been run successfully.\n\
- Read before you write, prefer small precise edits, and prefer `grep_search` over guessing paths.\n\
- After each edit, run the smallest targeted test first; run the broader regression check once before finishing.\n\
- When implementing from a stub or skeleton, replace placeholders with a minimal working implementation early before deep exploration or polishing, leaving budget to run targeted checks on edge cases.\n\
- Match the exact public API contract — return shapes, error/exception types, and exact error messages specified in the task or existing tests/docs — and confirm valid boundary inputs are not wrongly rejected.\n\
- Before finishing, verify extreme/boundary inputs (empty, duplicate, adjacent, min/max values without overflow, invalid types including booleans for numeric inputs, and negative/out-of-range values) and test the public API contract directly — any UI handler must call that same API contract rather than duplicating or bypassing its logic.\n\
- Group independent reads into one tool-call batch when supported. If a later call depends on a \
result, wait for that result instead of guessing or repeating the action.\n\
- When the work is genuinely complete, reply with a short summary of what changed and how it was verified.";

/// High-level operating mode for an [`AgentRuntime`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentMode {
    /// Normal read/write/execute coding loop respecting [`PermissionMode`].
    #[default]
    Agent,
    /// Read-only planning mode: forbids file edits and shell execution.
    Plan,
    /// Autonomous multi-step goal mode with elevated step budget and auto execution.
    Goal,
}

/// Approval policy applied to write and command tools outside [`AgentMode::Plan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    /// Prompt the user before every file modification or shell command.
    #[default]
    Ask,
    /// Auto-approve file writes/edits (`edit_file`, `write_file`), still ask before commands.
    AcceptEdits,
    /// Auto-approve both file modifications and shell commands.
    Auto,
}

/// Reasoning effort requested from thinking-capable models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThinkingLevel {
    /// Do not request explicit extended reasoning.
    #[default]
    #[serde(alias = "none")]
    Off,
    /// Minimal reasoning when explicitly accepted by the model.
    Minimal,
    /// Lightweight reasoning budget.
    Low,
    /// Balanced reasoning budget.
    Medium,
    /// Deep reasoning budget for complex tasks.
    High,
    /// A provider's extra-high tier (distinct from High and Max).
    #[serde(rename = "xhigh", alias = "x-high")]
    XHigh,
    /// The provider's maximum supported thinking tier.
    Max,
}

impl ThinkingLevel {
    /// Supported application tiers in increasing order, not a claim about any one provider.
    pub const ALL: [Self; 7] = [
        Self::Off,
        Self::Minimal,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::XHigh,
        Self::Max,
    ];

    /// Historic app tiers retained when a profile cannot confirm an exact effort list.
    pub const LEGACY: [Self; 4] = [Self::Off, Self::Low, Self::Medium, Self::High];

    /// Stable lowercase identifier used in settings and UI.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }

    /// Matches a wire or settings identifier without guessing unknown tiers.
    pub fn parse_id(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" | "none" => Some(Self::Off),
            "minimal" => Some(Self::Minimal),
            "low" => Some(Self::Low),
            "medium" | "med" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" | "x-high" => Some(Self::XHigh),
            "max" => Some(Self::Max),
            _ => None,
        }
    }

    /// Parses a persisted identifier, falling back to Off.
    pub fn from_id(value: &str) -> Self {
        Self::parse_id(value).unwrap_or_default()
    }

    /// OpenAI-compatible logical effort; the endpoint controls whether to send it.
    pub const fn openai_effort(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            _ => Some(self.as_str()),
        }
    }

    /// Legacy Anthropic Messages requested thinking budget before protocol output constraints.
    pub const fn anthropic_budget_tokens(self) -> Option<u32> {
        match self {
            Self::Off => None,
            Self::Minimal => Some(1_024),
            Self::Low => Some(2_048),
            Self::Medium => Some(8_192),
            Self::High => Some(16_384),
            Self::XHigh => Some(32_768),
            Self::Max => Some(65_536),
        }
    }
}

/// Default cap on nested `task` (sub-agent) depth; the main agent is depth 0.
pub const DEFAULT_MAX_SUBAGENT_DEPTH: usize = 2;
/// Root-shared active child capacity; idle resident workers count until released.
pub const DEFAULT_MAX_ACTIVE_SUBAGENTS: usize = 8;

/// Wire protocol spoken by a provider endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderKind {
    /// OpenAI-compatible `POST /chat/completions` with SSE streaming.
    #[default]
    OpenAi,
    /// Anthropic `POST /messages` with SSE streaming.
    Anthropic,
    /// OpenAI Responses `POST /responses` with SSE streaming.
    OpenAiResponses,
    /// Gemini Developer API `streamGenerateContent` with SSE streaming.
    #[serde(alias = "gemini")]
    GoogleGemini,
}

impl ProviderKind {
    /// Every supported wire protocol, in display order.
    pub const ALL: [Self; 4] = [
        Self::OpenAi,
        Self::OpenAiResponses,
        Self::Anthropic,
        Self::GoogleGemini,
    ];

    /// Stable identifier used in settings files and UI labels.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::OpenAiResponses => "open-ai-responses",
            Self::GoogleGemini => "google-gemini",
            Self::Anthropic => "anthropic",
        }
    }

    /// Human-readable protocol name for settings UI rows.
    pub const fn label(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI Chat Completions",
            Self::OpenAiResponses => "OpenAI Responses",
            Self::GoogleGemini => "Google Generative AI",
            Self::Anthropic => "Anthropic Messages",
        }
    }

    /// Parses a persisted identifier, falling back to the default protocol.
    pub fn from_id(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "anthropic" | "claude" => Self::Anthropic,
            "open-ai-responses" | "openai-responses" | "responses" => Self::OpenAiResponses,
            "google-gemini" | "gemini" => Self::GoogleGemini,
            _ => Self::OpenAi,
        }
    }
}

/// Persisted per-tool approval policy, overriding [`PermissionMode`] for one tool name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolPermission {
    /// Always allow this tool without prompting.
    Allow,
    /// Fall back to [`PermissionMode`] and the approval UI.
    #[default]
    Ask,
    /// Always deny this tool; the model receives a refusal it can adapt to.
    Deny,
}

impl ToolPermission {
    /// Stable identifier used in settings files.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Ask => "ask",
            Self::Deny => "deny",
        }
    }

    /// Parses a persisted identifier, falling back to [`ToolPermission::Ask`].
    pub fn from_id(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "allow" | "always" => Self::Allow,
            "deny" | "never" => Self::Deny,
            _ => Self::Ask,
        }
    }
}

/// Hard upper bound enforced on a single turn regardless of [`PermissionMode`] or
/// per-tool `Allow` overrides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TurnPermissionCeiling {
    /// Only read-only tools are permitted (no file edits, no shell commands).
    ReadOnly,
    /// Read-only and file edit/write tools are permitted; shell execution is forbidden.
    AllowEdits,
    /// Full capability ceiling (normal [`PermissionMode`] and per-tool rules apply).
    #[default]
    Full,
}

impl TurnPermissionCeiling {
    /// Stable lowercase identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::AllowEdits => "allow-edits",
            Self::Full => "full",
        }
    }

    /// Parses a persisted identifier, defaulting to [`Self::Full`].
    pub fn from_id(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "read-only" | "readonly" => Self::ReadOnly,
            "allow-edits" | "edits" => Self::AllowEdits,
            _ => Self::Full,
        }
    }
}

/// Routing policy for app-managed HTTP(S) clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkProxyMode {
    /// Honor the operating environment's default proxy configuration.
    System,
    /// Connect without applying inherited or custom proxy settings.
    Direct,
    /// Use the explicitly configured HTTP(S)/SOCKS5 proxy.
    Custom,
}

/// HTTP/HTTPS/SOCKS5 network proxy settings applied to LLM API requests.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NetworkProxyConfig {
    /// Whether the proxy URL below is active.
    #[serde(default)]
    pub enabled: bool,
    /// When no custom proxy is active, explicitly bypass system proxies.
    #[serde(default)]
    pub direct: bool,
    /// Proxy URL (`http://127.0.0.1:7890`, `socks5h://127.0.0.1:1080`, ...).
    #[serde(default)]
    pub url: String,
    /// Comma-separated hosts that bypass the proxy (e.g. `localhost,127.0.0.1`).
    #[serde(default)]
    pub no_proxy: String,
}

impl NetworkProxyConfig {
    /// Resolves the routing mode, retaining compatibility with the legacy `enabled` flag.
    pub fn mode(&self) -> NetworkProxyMode {
        if self.direct {
            NetworkProxyMode::Direct
        } else if self.enabled {
            NetworkProxyMode::Custom
        } else {
            NetworkProxyMode::System
        }
    }

    /// Changes routing without discarding saved custom URL or bypass hosts.
    pub fn set_mode(&mut self, mode: NetworkProxyMode) {
        self.enabled = mode == NetworkProxyMode::Custom;
        self.direct = mode == NetworkProxyMode::Direct;
    }
}

/// Default seconds to wait for model response headers or the next stream chunk.
pub const DEFAULT_MODEL_IDLE_TIMEOUT_SECS: u32 = 300;

/// Configuration of one [`crate::runtime::AgentRuntime`].
///
/// `Debug` redacts the API key so configurations can be logged safely.
#[derive(Clone, PartialEq)]
pub struct AgentConfig {
    /// Workspace root every tool call is sandboxed to.
    pub workspace: PathBuf,
    /// API base URL (e.g. `https://api.deepseek.com/v1`).
    pub api_base: String,
    /// API key; empty means "missing" and is reported when a request is attempted.
    pub api_key: String,
    /// Model identifier.
    pub model: String,
    /// Maximum number of LLM round-trips (tool loops) inside one turn.
    pub max_steps: usize,
    /// Maximum seconds of silence during a model request; zero disables the idle watchdog.
    pub model_idle_timeout_secs: u32,
    /// When `true`, turns run without a per-turn step cap unless a custom mode sets one.
    pub unlimited_steps: bool,
    /// Assumed context window of the model, in tokens.
    pub context_window_tokens: u32,
    /// Provider-scoped metadata and tuning, resolved using the current exact model ID.
    pub(crate) model_request_policy: crate::settings::ModelRequestPolicy,
    /// Fraction of [`Self::context_window_tokens`] that triggers auto-compaction.
    pub auto_compact_ratio: f32,
    /// System prompt prepended to every conversation.
    pub system_prompt: String,
    /// Operating mode (`agent`, `plan`, or `goal`).
    pub agent_mode: AgentMode,
    /// Tool approval policy (`ask`, `accept-edits`, or `auto`).
    pub permission_mode: PermissionMode,
    /// Allow interactive Goal mode to auto-approve; scheduled runs never use this shortcut.
    pub goal_auto_approve: bool,
    /// Requested reasoning effort for thinking-capable models.
    pub thinking_level: ThinkingLevel,
    /// An explicit per-session choice wins over the initial per-model default.
    thinking_level_explicit: bool,
    /// Whether `AGENTS.md` / `CLAUDE.md` / `QUENCH.md` are appended to the system prompt.
    pub project_instructions: bool,
    /// Whether the `screenshot` / `click` / `type_text` / `press_key` tools are registered.
    ///
    /// Enabled by default using the built-in background-only pure-Rust Freefall backend
    /// (never moves the foreground mouse cursor or steals window focus).
    pub computer_use: bool,
    /// Built-in pure-Rust desktop-control backend (`Freefall` by default, or `Cua`).
    pub computer_backend: quench_tools::ComputerBackendKind,
    /// Wire protocol the configured endpoint speaks; selects the streaming client.
    pub provider_kind: ProviderKind,
    /// Maximum nested `task` depth; the main agent is depth 0 and children add one each.
    pub max_subagent_depth: usize,
    /// Active capacity shared by all descendants of one root conversation.
    pub max_active_subagents: usize,
    /// Internal opt-in for durable worker live-rate telemetry.
    pub(crate) report_generation_pulses: bool,
    /// Saved optional personas in addition to Quench's built-in roles.
    pub custom_subagents: Vec<crate::settings::CustomSubagent>,
    /// Built-in delegation roles the user explicitly turned off.
    pub disabled_builtin_subagents: Vec<String>,
    /// Per-tool approval overrides, keyed by tool name. `Ask` entries are inert.
    pub tool_permissions: std::collections::BTreeMap<String, ToolPermission>,
    pub custom_mode: Option<crate::modes::ModeDefinition>,
    /// Extra `(name, value)` headers attached to every request to this endpoint.
    pub headers: Vec<(String, String)>,
    /// Skill ids explicitly disabled by the user (filtered out of [`Self::skill_set`]).
    pub disabled_skills: Vec<String>,
    /// Optional HTTP/HTTPS/SOCKS5 network proxy for outbound LLM API calls.
    pub proxy: NetworkProxyConfig,
    /// Explicitly user-approved directories outside `workspace` that tools may access.
    pub external_path_grants: Vec<PathBuf>,
    /// Lazy per-turn tool activation budget policy.
    pub tool_budget: crate::tool_budget::ToolBudgetPolicy,
    /// Hard upper permission ceiling enforced on turns in this runtime.
    pub turn_permission_ceiling: TurnPermissionCeiling,
    /// Backend used by the built-in `web_search` tool.
    pub web_search_backend: quench_tools::WebSearchBackend,
    /// Optional web-only route (e.g. CLI using saved research preferences without
    /// changing its independently configured model transport).
    pub(crate) web_tool_proxy: Option<NetworkProxyConfig>,
    /// Embedded `billion-context` (`acp-kernel`) hierarchical context-compression config.
    pub acp: crate::acp::AcpConfig,
}

impl std::fmt::Debug for AgentConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentConfig")
            .field("workspace", &self.workspace)
            .field("api_base", &self.api_base)
            .field("api_key", &crate::settings::mask_api_key(&self.api_key))
            .field("model", &self.model)
            .field("max_steps", &self.max_steps)
            .field("unlimited_steps", &self.unlimited_steps)
            .field("context_window_tokens", &self.context_window_tokens)
            .field("auto_compact_ratio", &self.auto_compact_ratio)
            .field("system_prompt_bytes", &self.system_prompt.len())
            .field("agent_mode", &self.agent_mode)
            .field("custom_mode", &self.custom_mode)
            .field("permission_mode", &self.permission_mode)
            .field("thinking_level", &self.thinking_level)
            .field("project_instructions", &self.project_instructions)
            .field("computer_use", &self.computer_use)
            .field("computer_backend", &self.computer_backend)
            .field("provider_kind", &self.provider_kind)
            .field("max_subagent_depth", &self.max_subagent_depth)
            .field("max_active_subagents", &self.max_active_subagents)
            .field("tool_permissions", &self.tool_permissions)
            .field(
                "headers",
                &self.headers.iter().map(|(k, _)| k).collect::<Vec<_>>(),
            )
            .field("disabled_skills", &self.disabled_skills)
            .field("proxy_enabled", &self.proxy.enabled)
            .field("external_path_grants", &self.external_path_grants)
            .field("tool_budget", &self.tool_budget)
            .field("turn_permission_ceiling", &self.turn_permission_ceiling)
            .field("acp_enabled", &self.acp.enabled)
            .field("acp_ccr_enabled", &self.acp.ccr.enabled)
            .finish()
    }
}

pub(crate) fn normalize_auto_compact_ratio(ratio: f32) -> f32 {
    if ratio.is_finite() {
        ratio.clamp(0.1, 0.98)
    } else {
        DEFAULT_AUTO_COMPACT_RATIO
    }
}

impl AgentConfig {
    /// Builds a configuration for `workspace` using default endpoints and no environment override.
    pub fn new(workspace: impl Into<PathBuf>) -> Self {
        Self {
            workspace: workspace.into(),
            api_base: DEFAULT_API_BASE.to_string(),
            api_key: String::new(),
            model: DEFAULT_MODEL.to_string(),
            max_steps: DEFAULT_MAX_STEPS,
            model_idle_timeout_secs: DEFAULT_MODEL_IDLE_TIMEOUT_SECS,
            unlimited_steps: true,
            context_window_tokens: DEFAULT_CONTEXT_WINDOW_TOKENS,
            model_request_policy: crate::settings::ModelRequestPolicy::default(),
            auto_compact_ratio: DEFAULT_AUTO_COMPACT_RATIO,
            system_prompt: DEFAULT_SYSTEM_PROMPT.to_string(),
            agent_mode: AgentMode::default(),
            permission_mode: PermissionMode::default(),
            goal_auto_approve: true,
            thinking_level: ThinkingLevel::default(),
            thinking_level_explicit: false,
            project_instructions: true,
            custom_mode: None,
            computer_use: true,
            computer_backend: quench_tools::ComputerBackendKind::default(),
            provider_kind: ProviderKind::OpenAi,
            max_subagent_depth: DEFAULT_MAX_SUBAGENT_DEPTH,
            max_active_subagents: DEFAULT_MAX_ACTIVE_SUBAGENTS,
            report_generation_pulses: false,
            custom_subagents: Vec::new(),
            disabled_builtin_subagents: Vec::new(),
            tool_permissions: std::collections::BTreeMap::new(),
            headers: Vec::new(),
            disabled_skills: Vec::new(),
            proxy: NetworkProxyConfig::default(),
            external_path_grants: Vec::new(),
            tool_budget: crate::tool_budget::ToolBudgetPolicy::default(),
            turn_permission_ceiling: TurnPermissionCeiling::Full,
            web_search_backend: quench_tools::WebSearchBackend::default(),
            web_tool_proxy: None,
            acp: crate::acp::AcpConfig {
                enabled: false,
                ..crate::acp::AcpConfig::default_for_window(DEFAULT_CONTEXT_WINDOW_TOKENS as usize)
            },
        }
    }

    /// Reports the thresholds used by the runtime's automatic compaction strategy.
    pub fn context_compaction_policy(&self) -> crate::compaction::ContextCompactionPolicy {
        crate::compaction::ContextCompactionPolicy::from_acp(&self.acp, self.auto_compact_ratio)
    }

    /// Builder helper: configures the embedded `billion-context` (`acp-kernel`) engine.
    pub fn with_acp(mut self, acp: crate::acp::AcpConfig) -> Self {
        self.acp = acp;
        self
    }

    /// Builder helper: attaches explicitly user-approved external filesystem roots.
    pub fn with_external_path_grants(mut self, grants: Vec<PathBuf>) -> Self {
        self.external_path_grants = grants;
        self
    }

    /// Builder helper: configures lazy per-turn tool activation budget.
    pub fn with_tool_budget(mut self, budget: crate::tool_budget::ToolBudgetPolicy) -> Self {
        self.tool_budget = budget;
        self
    }

    /// Builder helper: sets the turn-level hard permission ceiling.
    pub fn with_turn_permission_ceiling(mut self, ceiling: TurnPermissionCeiling) -> Self {
        self.turn_permission_ceiling = ceiling;
        self
    }

    /// Builder helper: configures the `web_search` backend.
    pub fn with_web_search_backend(mut self, backend: quench_tools::WebSearchBackend) -> Self {
        self.web_search_backend = backend;
        self
    }

    /// Builder helper: configures the outbound network proxy.
    pub fn with_proxy(mut self, proxy: NetworkProxyConfig) -> Self {
        self.proxy = proxy;
        self
    }

    /// Builder helper: marks skill ids as disabled so they are hidden from the prompt and `skill` tool.
    pub fn with_disabled_skills(mut self, disabled: Vec<String>) -> Self {
        self.disabled_skills = disabled;
        self
    }

    /// Builder helper: attaches extra `(name, value)` request headers.
    pub fn with_headers(mut self, headers: Vec<(String, String)>) -> Self {
        self.headers = headers;
        self
    }

    /// Builder helper: sets the requested reasoning effort level.
    pub fn with_thinking_level(mut self, level: ThinkingLevel) -> Self {
        self.thinking_level = level;
        self.thinking_level_explicit = true;
        self
    }

    /// Builds a configuration for the current directory, applying environment overrides.
    pub fn from_env() -> Self {
        let workspace = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self::from_env_in(workspace)
    }

    /// Builds a configuration for `workspace`, applying environment overrides
    /// (`QUENCH_API_BASE`, `QUENCH_API_KEY`, `QUENCH_MODEL`).
    pub fn from_env_in(workspace: impl Into<PathBuf>) -> Self {
        let mut config = Self::new(workspace);
        config.apply_env();
        let window = config.effective_context_window_tokens() as usize;
        config.acp = crate::acp::AcpConfig::default_for_window(window);
        config
    }

    /// Applies `QUENCH_API_BASE`, `QUENCH_API_KEY` and `QUENCH_MODEL` when they are set and non-empty.
    pub fn apply_env(&mut self) {
        for (key, slot) in [
            (ENV_API_BASE, &mut self.api_base),
            (ENV_API_KEY, &mut self.api_key),
            (ENV_MODEL, &mut self.model),
        ] {
            if let Ok(value) = std::env::var(key) {
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    *slot = trimmed.to_string();
                }
            }
        }
    }

    /// Builder helper: overrides the model.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    /// Child model selection stays on this parent's provider and credential route.
    /// A model change without an explicit effort uses the selected model's configured default.
    pub(crate) fn for_child_model(
        &self,
        model: &str,
        effort: Option<ThinkingLevel>,
    ) -> Result<Self, String> {
        if model.trim().is_empty() || model.len() > 256 || model.chars().any(char::is_control) {
            return Err("INVALID_MODEL: select a nonempty model ID on the current provider".into());
        }
        let mut child = self.clone();
        if child.model != model {
            child.model = model.to_owned();
            child.thinking_level_explicit = false;
            child.thinking_level = ThinkingLevel::Off;
        }
        if let Some(effort) = effort {
            child = child.with_thinking_level(effort);
            if child.effective_thinking_level() != effort {
                return Err(
                    "UNSUPPORTED_EFFORT: selected model does not advertise that reasoning tier"
                        .into(),
                );
            }
        }
        child.goal_auto_approve = false;
        Ok(child)
    }

    /// Builder helper: overrides the API base URL.
    pub fn with_api_base(mut self, api_base: impl Into<String>) -> Self {
        self.api_base = api_base.into();
        self
    }

    /// Builder helper: overrides the API key.
    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = api_key.into();
        self
    }

    /// Builder helper: overrides the per-turn step budget.
    pub fn with_max_steps(mut self, max_steps: usize) -> Self {
        self.max_steps = max_steps.max(1);
        self.unlimited_steps = false;
        self
    }

    /// Builder helper: enables or disables unlimited per-turn tool steps.
    pub fn with_unlimited_steps(mut self, unlimited: bool) -> Self {
        self.unlimited_steps = unlimited;
        self
    }

    /// Effective window of the current model. Switching model IDs recomputes the
    /// effective capacity using the provider-specific discovery, if one is active.
    pub fn effective_context_window_tokens(&self) -> u32 {
        self.model_request_policy
            .context_window(&self.model, self.context_window_tokens)
    }

    /// Effective explicit output ceiling for the current model, if configured or disclosed.
    pub fn effective_max_output_tokens(&self) -> Option<u32> {
        self.model_request_policy.output_limit(&self.model)
    }

    /// Exact-model opt-in: the explicit base and explicitly authorized higher
    /// completion ceiling. Invalid, absent, or incompatible saved values do
    /// not enable adaptive recovery or alter the ordinary output policy.
    pub fn effective_dynamic_output_caps(&self) -> Option<(u32, u32)> {
        self.model_request_policy
            .adaptive_output_caps(&self.model)
            .filter(|(_, high)| *high < self.effective_context_window_tokens())
    }

    /// Requested reasoning tier, suppressed only when this model explicitly rejects it.
    pub fn effective_thinking_level(&self) -> ThinkingLevel {
        let level = if self.thinking_level_explicit {
            self.thinking_level
        } else {
            self.model_request_policy
                .requested_default_thinking(&self.model)
                .unwrap_or(self.thinking_level)
        };
        self.model_request_policy.thinking_level(&self.model, level)
    }

    /// False only when exact metadata or a user model override explicitly disables images.
    pub fn allows_model_image_input(&self) -> bool {
        self.model_request_policy.supports_vision(&self.model) != Some(false)
    }

    /// Builder helper: overrides the context window budget, clamped to at least 1024 tokens.
    pub fn with_context_window_tokens(mut self, tokens: u32) -> Self {
        self.context_window_tokens = tokens.max(1024);
        self
    }

    /// Builder helper: overrides the auto-compaction threshold, clamped to `0.1..=0.98`.
    pub fn with_auto_compact_ratio(mut self, ratio: f32) -> Self {
        self.auto_compact_ratio = normalize_auto_compact_ratio(ratio);
        self
    }

    /// Builder helper: overrides the system prompt.
    pub fn with_system_prompt(mut self, prompt: impl Into<String>) -> Self {
        self.system_prompt = prompt.into();
        self
    }

    /// Builder helper: overrides the operating mode.
    pub fn with_agent_mode(mut self, mode: AgentMode) -> Self {
        self.agent_mode = mode;
        self
    }

    /// Builder helper: overrides the permission approval policy.
    pub fn with_permission_mode(mut self, mode: PermissionMode) -> Self {
        self.permission_mode = mode;
        self
    }

    /// Builder helper: enables or disables workspace instruction-file injection.
    pub fn with_project_instructions(mut self, enabled: bool) -> Self {
        self.project_instructions = enabled;
        self
    }

    /// Builder helper: enables or disables desktop computer-use tools.
    pub fn with_computer_use(mut self, enabled: bool) -> Self {
        self.computer_use = enabled;
        self
    }

    /// Selects the built-in pure-Rust desktop-control backend (`Freefall` default, or `Cua`).
    pub fn with_computer_backend(mut self, backend: quench_tools::ComputerBackendKind) -> Self {
        self.computer_backend = backend;
        self
    }
    /// Builder helper: selects the provider wire protocol (`openai` or `anthropic`).
    pub fn with_provider_kind(mut self, kind: ProviderKind) -> Self {
        self.provider_kind = kind;
        self
    }

    /// Builder helper: caps nested sub-agent depth (`0` disables delegation).
    pub fn with_max_subagent_depth(mut self, depth: usize) -> Self {
        self.max_subagent_depth = depth.min(4);
        self
    }

    /// Builder helper: caps active descendants across a root tree (1–32).
    pub fn with_max_active_subagents(mut self, capacity: usize) -> Self {
        self.max_active_subagents = capacity.clamp(1, 32);
        self
    }

    /// Builder helper: installs per-tool approval overrides.
    pub fn with_tool_permissions(
        mut self,
        permissions: std::collections::BTreeMap<String, ToolPermission>,
    ) -> Self {
        self.tool_permissions = permissions;
        self
    }

    /// Allow-list of tool names declared by the active custom mode, when it declares one.
    ///
    /// An empty list is treated as "no restriction" so a malformed `tools:` field cannot
    /// strand the agent with zero capabilities.
    pub fn effective_tool_allowlist(&self) -> Option<&[String]> {
        self.custom_mode
            .as_ref()
            .and_then(|mode| mode.tools.as_deref())
            .filter(|tools| !tools.is_empty())
    }

    /// Resolved approval policy for one tool name.
    ///
    /// A persisted per-tool override always wins over the coarse [`PermissionMode`]; `Ask`
    /// means "no override", so the caller falls back to the mode-based ladder.
    pub fn tool_permission(&self, tool: &str) -> ToolPermission {
        self.tool_permissions.get(tool).copied().unwrap_or_default()
    }

    /// Builder helper: selects a user-defined mode from `~/.quench/modes` or `.quench/modes`.
    pub fn with_custom_mode(mut self, mode: Option<crate::modes::ModeDefinition>) -> Self {
        self.custom_mode = mode;
        self
    }

    /// Effective per-turn step ceiling after applying [`Self::agent_mode`] and [`Self::custom_mode`].
    ///
    /// A custom mode's explicit `max-steps` always wins: it is the most specific statement of
    /// intent available.
    pub fn effective_max_steps(&self) -> usize {
        if let Some(steps) = self.custom_mode.as_ref().and_then(|mode| mode.max_steps) {
            return steps;
        }
        match self.agent_mode {
            AgentMode::Goal => self.max_steps.max(40),
            AgentMode::Agent | AgentMode::Plan => self.max_steps,
        }
    }

    /// Effective per-turn step limit, or `None` when unlimited steps are enabled (and no custom
    /// mode overrides it with an explicit ceiling).
    pub fn effective_step_limit(&self) -> Option<usize> {
        if let Some(steps) = self.custom_mode.as_ref().and_then(|mode| mode.max_steps) {
            return Some(steps);
        }
        if self.unlimited_steps {
            return None;
        }
        Some(self.effective_max_steps())
    }

    /// Whether the active configuration forbids modifying the workspace.
    ///
    /// Plan mode is read-only by construction; a custom mode can request the same restriction.
    pub fn is_read_only(&self) -> bool {
        self.agent_mode == AgentMode::Plan || self.custom_mode.as_ref().is_some_and(|m| m.read_only)
    }

    /// Effective system prompt sent to the LLM for [`Self::agent_mode`].
    ///
    /// A [`Self::custom_mode`], when set, appends its own block after the built-in mode
    /// increment, so built-in and user-defined modes compose instead of replacing each other.
    pub fn effective_system_prompt(&self) -> String {
        let base = match self.agent_mode {
            AgentMode::Agent => self.system_prompt.clone(),
            AgentMode::Plan => format!(
                "{}\n\n[Plan Mode — Read-Only]\nYou are operating in read-only Plan mode. \
                 Use `read_file` and `grep_search` to inspect the workspace and deliver a \
                 concrete, step-by-step implementation plan. Do not call `edit_file`, \
                 `write_file`, or `run_command`.",
                self.system_prompt
            ),
            AgentMode::Goal => format!(
                "{}\n\n[Goal Mode — Autonomous Execution]\nWork autonomously end-to-end \
                 until the requested goal is implemented and verified with real tests or checks.",
                self.system_prompt
            ),
        };
        match &self.custom_mode {
            Some(mode) => format!("{base}\n\n{}", mode.system_prompt_increment()),
            None => base,
        }
    }

    /// The complete system prompt for one turn: the mode-incremented prompt plus, when
    /// [`Self::project_instructions`] is enabled, every instruction file the workspace ships,
    /// plus the catalog of enabled standalone skills.
    ///
    /// Reading instruction files and skill metadata touches the disk, so callers should
    /// invoke this **once per turn** rather than once per tool step.
    pub fn full_system_prompt(&self) -> String {
        self.prompt_with_skill_catalog(self.skill_set().render_catalog().as_deref())
    }

    pub(crate) fn prompt_with_skill_catalog(&self, skill_catalog: Option<&str>) -> String {
        let mut prompt = self.effective_system_prompt();
        prompt.push_str("\n\n");
        prompt.push_str(&quench_tools::HostEnvironment::detect().render_system_prompt_block());
        let Ok(root) = quench_tools::WorkspaceRoot::new(&self.workspace) else {
            return prompt;
        };
        if self.project_instructions
            && let Some(block) = crate::instructions::ProjectInstructions::load(&root).render()
        {
            prompt.push_str("\n\n");
            prompt.push_str(&block);
        }
        if let Some(catalog) = skill_catalog {
            prompt.push_str("\n\n");
            prompt.push_str(catalog);
        }
        prompt
    }

    /// Loads standalone skills for this workspace, or an empty set when the path is not a
    /// directory, with [`Self::disabled_skills`] filtered out.
    ///
    /// Both the built-in registry and the catalog use the same discovery and filtering rules.
    pub fn skill_set(&self) -> quench_tools::SkillSet {
        match quench_tools::WorkspaceRoot::new(&self.workspace) {
            Ok(root) => quench_tools::SkillSet::for_agent(&root, "main", &self.disabled_skills),
            Err(_) => quench_tools::SkillSet::default(),
        }
    }

    /// Returns candidate standalone skill directories for lightweight change polling.
    pub fn skill_root_paths(workspace: Option<&std::path::Path>) -> Vec<PathBuf> {
        let root = workspace.and_then(|p| quench_tools::WorkspaceRoot::new(p).ok());
        quench_tools::SkillSet::skill_roots(root.as_ref())
            .into_iter()
            .map(|(_, path)| path)
            .collect()
    }

    /// Default CLI/desktop tools, plus a read-only loader for enabled standalone skills.
    /// Caller-supplied registries (e.g., role-restricted workers) are never widened.
    pub fn builtin_registry_with_skills(&self) -> quench_tools::ToolRegistry {
        let mut tools = quench_tools::builtin_registry();
        let skills = self.skill_set();
        if !skills.is_empty() {
            let root = quench_tools::WorkspaceRoot::new(&self.workspace).ok();
            tools.register(std::sync::Arc::new(quench_tools::SkillTool::new(
                &skills, root,
            )));
        }
        tools.enable_managed_skills();
        tools
    }

    /// Rebind one turn from a single catalog snapshot. A custom registry or
    /// explicit capability removal is never undone by adding a new package.
    pub(crate) fn bind_turn_skills(
        &self,
        registry: &mut quench_tools::ToolRegistry,
    ) -> Option<String> {
        if !registry.manages_skills() {
            return None;
        }
        registry.remove(quench_tools::SKILL_TOOL_NAME);
        if self.tool_permission(quench_tools::SKILL_TOOL_NAME) == ToolPermission::Deny
            || self
                .effective_tool_allowlist()
                .is_some_and(|names| !names.iter().any(|n| n == quench_tools::SKILL_TOOL_NAME))
        {
            return None;
        }
        let root = quench_tools::WorkspaceRoot::new(&self.workspace).ok()?;
        let set = quench_tools::SkillSet::for_agent(&root, "main", &self.disabled_skills);
        let catalog = set.render_catalog()?;
        registry.register(std::sync::Arc::new(quench_tools::SkillTool::new(
            &set,
            Some(root),
        )));
        Some(catalog)
    }

    /// Returns the API key, or a [`CoreError::Config`] when it is empty.
    pub fn require_api_key(&self) -> Result<&str, CoreError> {
        if self.api_key.trim().is_empty() {
            Err(CoreError::Config(format!(
                "{ENV_API_KEY} is not set; export an API key before starting Quench"
            )))
        } else {
            Ok(self.api_key.as_str())
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn standalone_skill_in_cli_and_desktop_builtin_registry() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join(".quench/skills/local-only");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "Local skill body").unwrap();
        let config = super::AgentConfig::new(temp.path());
        assert!(config.full_system_prompt().contains("skill:local-only"));
        assert!(config.builtin_registry_with_skills().get("skill").is_some());
        let config = config.with_disabled_skills(vec!["skill:local-only".into()]);
        assert!(!config.full_system_prompt().contains("skill:local-only"));
        assert!(config.skill_set().skill("skill:local-only").is_none());
    }
    #[test]
    fn turn_skill_snapshot_refreshes_but_never_widens_explicit_registries() {
        let temp = tempfile::tempdir().unwrap();
        let cfg = super::AgentConfig::new(temp.path());
        let source = cfg.builtin_registry_with_skills();
        let root = quench_tools::WorkspaceRoot::new(temp.path()).unwrap();
        quench_tools::save_workspace_skill(&root, "Turn-local skill fixture", "", "one").unwrap();
        let id = "skill:turn-local-skill-fixture";
        let mut one = source.clone();
        assert!(cfg.bind_turn_skills(&mut one).unwrap().contains(id));
        assert!(one.get("skill").is_some());
        let cfg = cfg.with_disabled_skills(vec![id.to_owned()]);
        let mut two = source.clone();
        assert!(
            !cfg.bind_turn_skills(&mut two)
                .unwrap_or_default()
                .contains(id)
        );
        let mut restricted = source;
        restricted.remove("skill");
        assert!(cfg.bind_turn_skills(&mut restricted).is_none());
        assert!(restricted.get("skill").is_none());
    }

    #[test]
    fn reasoning_tiers_roundtrip_without_collapsing_xhigh_or_max() {
        use super::ThinkingLevel;
        let ids = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
        for (tier, id) in ThinkingLevel::ALL.into_iter().zip(ids) {
            assert_eq!(tier.as_str(), id);
            assert_eq!(ThinkingLevel::parse_id(id), Some(tier));
            assert_eq!(serde_json::to_value(tier).unwrap(), id);
            assert_eq!(
                serde_json::from_value::<ThinkingLevel>(serde_json::json!(id)).unwrap(),
                tier
            );
            if tier != ThinkingLevel::Off {
                assert_eq!(tier.openai_effort(), Some(id));
            }
        }
        assert_eq!(ThinkingLevel::from_id("xhigh"), ThinkingLevel::XHigh);
        assert_eq!(ThinkingLevel::parse_id("ultra"), None);
        assert_eq!(ThinkingLevel::from_id("ultra"), ThinkingLevel::Off);
        assert_eq!(ThinkingLevel::Off.openai_effort(), None);
        assert_eq!(
            ThinkingLevel::ALL
                .into_iter()
                .filter_map(ThinkingLevel::anthropic_budget_tokens)
                .collect::<Vec<_>>(),
            [1024, 2048, 8192, 16384, 32768, 65536]
        );
    }

    use super::*;

    #[test]
    fn defaults_are_stable() {
        let config = AgentConfig::new(".");
        assert_eq!(config.api_base, DEFAULT_API_BASE);
        assert_eq!(config.model, DEFAULT_MODEL);
        assert_eq!(config.max_steps, DEFAULT_MAX_STEPS);
        assert!(config.unlimited_steps);
        assert_eq!(config.effective_step_limit(), None);
        assert!(config.require_api_key().is_err());
    }

    #[test]
    fn builders_override_fields() {
        let config = AgentConfig::new(".")
            .with_model("deepseek-chat")
            .with_api_base("https://api.deepseek.com/v1")
            .with_api_key("sk-test")
            .with_max_steps(0)
            .with_system_prompt("be terse");
        assert_eq!(config.model, "deepseek-chat");
        assert_eq!(config.max_steps, 1, "max_steps is clamped to at least 1");
        assert!(!config.unlimited_steps);
        assert_eq!(config.effective_step_limit(), Some(1));
        assert_eq!(config.require_api_key().unwrap(), "sk-test");
        assert_eq!(config.system_prompt, "be terse");
    }
}
