//! Runtime configuration for the agent, populated from environment variables.

use std::path::PathBuf;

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
/// Default hard cap on tool-calling iterations inside a single turn.
pub const DEFAULT_MAX_STEPS: usize = 20;
/// Default assumed context window of the active model, in tokens.
pub const DEFAULT_CONTEXT_WINDOW_TOKENS: u32 = 128_000;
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
- When the work is genuinely complete, reply with a short summary of what changed and how it was verified.";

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
    /// Assumed context window of the model, in tokens.
    pub context_window_tokens: u32,
    /// Fraction of [`Self::context_window_tokens`] that triggers auto-compaction.
    pub auto_compact_ratio: f32,
    /// System prompt prepended to every conversation.
    pub system_prompt: String,
}

impl std::fmt::Debug for AgentConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentConfig")
            .field("workspace", &self.workspace)
            .field("api_base", &self.api_base)
            .field("api_key", &crate::settings::mask_api_key(&self.api_key))
            .field("model", &self.model)
            .field("max_steps", &self.max_steps)
            .field("context_window_tokens", &self.context_window_tokens)
            .field("auto_compact_ratio", &self.auto_compact_ratio)
            .field("system_prompt", &self.system_prompt)
            .finish()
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
            context_window_tokens: DEFAULT_CONTEXT_WINDOW_TOKENS,
            auto_compact_ratio: DEFAULT_AUTO_COMPACT_RATIO,
            system_prompt: DEFAULT_SYSTEM_PROMPT.to_string(),
        }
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
        self
    }

    /// Builder helper: overrides the context window budget, clamped to at least 1024 tokens.
    pub fn with_context_window_tokens(mut self, tokens: u32) -> Self {
        self.context_window_tokens = tokens.max(1024);
        self
    }

    /// Builder helper: overrides the auto-compaction threshold, clamped to `0.1..=0.98`.
    pub fn with_auto_compact_ratio(mut self, ratio: f32) -> Self {
        self.auto_compact_ratio = if ratio.is_finite() {
            ratio.clamp(0.1, 0.98)
        } else {
            DEFAULT_AUTO_COMPACT_RATIO
        };
        self
    }

    /// Builder helper: overrides the system prompt.
    pub fn with_system_prompt(mut self, prompt: impl Into<String>) -> Self {
        self.system_prompt = prompt.into();
        self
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
    use super::*;

    #[test]
    fn defaults_are_stable() {
        let config = AgentConfig::new(".");
        assert_eq!(config.api_base, DEFAULT_API_BASE);
        assert_eq!(config.model, DEFAULT_MODEL);
        assert_eq!(config.max_steps, DEFAULT_MAX_STEPS);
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
        assert_eq!(config.require_api_key().unwrap(), "sk-test");
        assert_eq!(config.system_prompt, "be terse");
    }
}
