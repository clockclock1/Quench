//! Optional evaluation-only experiment controls. Never change the product defaults
//! or assume that a compatible transport supports a particular reasoning option.

use std::sync::Arc;

use anyhow::{Context, bail};
use quench_core::{
    AgentConfig, AgentRuntime, LlmError, LlmProvider, LlmRequest, LlmStreamEvent, ThinkingLevel,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::action_nudge::ActionNudge;

const ACP_ENV: &str = "QUENCH_EVAL_ACP";
const THINKING_ENV: &str = "QUENCH_EVAL_THINKING_LEVEL";
const OUTPUT_ENV: &str = "QUENCH_EVAL_MAX_OUTPUT_TOKENS";
const ACTION_ENV: &str = "QUENCH_EVAL_ACTION_NUDGE";
const DYNAMIC_ENV: &str = "QUENCH_EVAL_DYNAMIC_OUTPUT_CAP";
const MAX_DYNAMIC_CAP: u32 = 16_384;
// Same finite input bound used by the model settings' token overrides.
const MAX_TOKEN_OVERRIDE: u32 = 16_000_000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct EvalControls {
    acp: Option<bool>,
    thinking_level: Option<ThinkingLevel>,
    max_output_tokens: Option<u32>,
    dynamic_output_cap: Option<u32>,
    action_nudge: bool,
}

fn optional_env(name: &str) -> anyhow::Result<Option<String>> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => bail!("{name} must be valid UTF-8"),
    }
}

impl EvalControls {
    pub(crate) fn from_env() -> anyhow::Result<Self> {
        let acp = optional_env(ACP_ENV)?;
        let thinking = optional_env(THINKING_ENV)?;
        let output = optional_env(OUTPUT_ENV)?;
        let action = optional_env(ACTION_ENV)?;
        let dynamic = optional_env(DYNAMIC_ENV)?;
        Self::parse_all(
            acp.as_deref(),
            thinking.as_deref(),
            output.as_deref(),
            action.as_deref(),
            dynamic.as_deref(),
        )
    }

    #[cfg(test)]
    fn parse(
        acp: Option<&str>,
        thinking: Option<&str>,
        output: Option<&str>,
    ) -> anyhow::Result<Self> {
        Self::parse_with_action(acp, thinking, output, None)
    }

    #[cfg(test)]
    fn parse_with_action(
        acp: Option<&str>,
        thinking: Option<&str>,
        output: Option<&str>,
        action: Option<&str>,
    ) -> anyhow::Result<Self> {
        Self::parse_all(acp, thinking, output, action, None)
    }

    fn parse_all(
        acp: Option<&str>,
        thinking: Option<&str>,
        output: Option<&str>,
        action: Option<&str>,
        dynamic: Option<&str>,
    ) -> anyhow::Result<Self> {
        let action_nudge = match action {
            None | Some("off") => false,
            Some("on") => true,
            Some(_) => bail!("{ACTION_ENV} must be on or off"),
        };
        let acp = match acp {
            None => None,
            Some("on") => Some(true),
            Some("off") => Some(false),
            Some(_) => bail!("{ACP_ENV} must be on or off"),
        };
        let thinking_level = thinking
            .map(|value| {
                ThinkingLevel::parse_id(value).with_context(|| {
                    format!("{THINKING_ENV} must be off, minimal, low, medium, high, xhigh or max")
                })
            })
            .transpose()?;
        let max_output_tokens = output
            .map(|value| -> anyhow::Result<u32> {
                if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                    bail!("{OUTPUT_ENV} must be a positive integer no greater than {MAX_TOKEN_OVERRIDE}");
                }
                let tokens = value.parse::<u32>().ok().filter(|value| (1..=MAX_TOKEN_OVERRIDE).contains(value));
                tokens.with_context(|| format!("{OUTPUT_ENV} must be a positive integer no greater than {MAX_TOKEN_OVERRIDE}"))
            })
            .transpose()?;
        let dynamic_output_cap = dynamic
            .map(|value| -> anyhow::Result<u32> {
                let base = max_output_tokens.with_context(|| {
                    format!("{DYNAMIC_ENV} requires explicit {OUTPUT_ENV}")
                })?;
                let high = value.parse::<u32>().ok().filter(|high| {
                    !value.is_empty()
                        && value.bytes().all(|byte| byte.is_ascii_digit())
                        && *high > base
                        && *high <= MAX_DYNAMIC_CAP
                });
                high.with_context(|| {
                    format!("{DYNAMIC_ENV} must be an integer greater than {OUTPUT_ENV} and no greater than {MAX_DYNAMIC_CAP}")
                })
            })
            .transpose()?;
        Ok(Self {
            acp,
            thinking_level,
            max_output_tokens,
            dynamic_output_cap,
            action_nudge,
        })
    }

    pub(crate) fn apply_config(self, mut config: AgentConfig) -> anyhow::Result<AgentConfig> {
        if let Some(enabled) = self.acp {
            config.acp.enabled = enabled;
        }
        if let Some(level) = self.thinking_level {
            config = config.with_thinking_level(level);
            // Preserve native model policy; never turn a known unsupported tier into
            // a misleading successful experiment with a different effective effort.
            if config.effective_thinking_level() != level {
                bail!("{THINKING_ENV} is not supported by the configured model policy");
            }
        }
        if let Some(high) = self.dynamic_output_cap {
            let ceiling = config
                .effective_context_window_tokens()
                .saturating_sub(1)
                .min(config.effective_max_output_tokens().unwrap_or(u32::MAX));
            if high > ceiling {
                bail!("{DYNAMIC_ENV} exceeds the configured model/context ceiling");
            }
        }
        Ok(config)
    }

    pub(crate) fn configure_runtime(self, runtime: AgentRuntime) -> anyhow::Result<AgentRuntime> {
        match (self.max_output_tokens, self.dynamic_output_cap) {
            (Some(base), Some(high)) => Ok(runtime.with_dynamic_output_cap(base, high)?),
            _ => Ok(runtime),
        }
    }

    pub(crate) fn wrap_provider(
        self,
        provider: Arc<dyn LlmProvider>,
        config: &AgentConfig,
        task_prompt: &str,
    ) -> Arc<dyn LlmProvider> {
        let action_enabled = self.action_nudge
            && !config.is_read_only()
            && config.turn_permission_ceiling != quench_core::TurnPermissionCeiling::ReadOnly;
        if self.max_output_tokens.is_none() && !action_enabled {
            // Leave unset experiments on the exact original provider path.
            return provider;
        }
        let limit = self.max_output_tokens.map(|requested| {
            requested
                .min(config.effective_context_window_tokens().saturating_sub(1))
                .min(config.effective_max_output_tokens().unwrap_or(u32::MAX))
        });
        let action = action_enabled.then(|| ActionNudge::new(task_prompt, &config.system_prompt));
        Arc::new(EvalProvider {
            provider,
            limit,
            recovery_limit: self.dynamic_output_cap,
            action,
        })
    }
}

/// Optional evaluation-only interventions retain native serialization, cancellation,
/// retry scopes, tools and permissions. The real provider still applies model-specific
/// policy before serializing; neither the wrapper nor a setting guarantees that a
/// server actually honors the requested output limit.
struct EvalProvider {
    provider: Arc<dyn LlmProvider>,
    limit: Option<u32>,
    recovery_limit: Option<u32>,
    action: Option<ActionNudge>,
}

#[async_trait::async_trait]
impl LlmProvider for EvalProvider {
    async fn stream(
        &self,
        mut request: LlmRequest,
        cancel: CancellationToken,
        sink: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        // Only the parent's leased recovery request may use the higher cap.
        // All other streams, including children and compaction, retain the base ceiling.
        let limit = if AgentRuntime::dynamic_output_recovery_active() {
            self.recovery_limit.or(self.limit)
        } else {
            self.limit
        };
        if let Some(limit) = limit {
            let limit = request
                .max_output_tokens
                .filter(|native| *native > 0)
                .map_or(limit, |native| native.min(limit));
            request = request.with_max_output_tokens(Some(limit));
        }
        if let Some(action) = &self.action {
            action.apply(&mut request);
        }
        self.provider.stream(request, cancel, sink).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quench_core::Message;
    use std::sync::Mutex;

    #[test]
    fn controls_are_optional_and_strictly_validated() {
        assert_eq!(
            EvalControls::parse(None, None, None).unwrap(),
            EvalControls::default()
        );
        let explicit = EvalControls::parse(Some("off"), Some("low"), Some("8192")).unwrap();
        assert_eq!(explicit.acp, Some(false));
        assert_eq!(explicit.thinking_level, Some(ThinkingLevel::Low));
        assert_eq!(explicit.max_output_tokens, Some(8192));
        for invalid in ["", "true", "false", "ON"] {
            assert!(EvalControls::parse(Some(invalid), None, None).is_err());
        }
        for invalid in ["", "auto", "extreme", "unknown"] {
            assert!(EvalControls::parse(None, Some(invalid), None).is_err());
        }
        for invalid in [
            "",
            "0",
            "-1",
            "+1",
            "1.5",
            "8192 ",
            "16000001",
            "999999999999999999999",
        ] {
            assert!(EvalControls::parse(None, None, Some(invalid)).is_err());
        }
        for level in ThinkingLevel::ALL {
            assert_eq!(
                EvalControls::parse(None, Some(level.as_str()), None)
                    .unwrap()
                    .thinking_level,
                Some(level)
            );
        }
        assert_eq!(
            EvalControls::parse(None, None, Some("16000000"))
                .unwrap()
                .max_output_tokens,
            Some(MAX_TOKEN_OVERRIDE)
        );
    }

    #[test]
    fn dynamic_cap_requires_explicit_base_and_respects_known_ceiling() {
        for value in ["", "off", "0", "8192", "16385", "+16384", "16384 ", "1.0"] {
            assert!(EvalControls::parse_all(None, None, Some("8192"), None, Some(value)).is_err());
        }
        assert!(EvalControls::parse_all(None, None, None, None, Some("16384")).is_err());
        let controls =
            EvalControls::parse_all(None, None, Some("8192"), None, Some("16384")).unwrap();
        assert_eq!(controls.dynamic_output_cap, Some(16384));
        assert!(
            controls
                .apply_config(AgentConfig::new(".").with_context_window_tokens(16384))
                .is_err()
        );
        assert!(
            controls
                .apply_config(AgentConfig::new(".").with_context_window_tokens(32768))
                .is_ok()
        );
        assert!(!AgentRuntime::dynamic_output_recovery_active());
    }

    #[test]
    fn action_default_off_and_read_only_modes_keep_original_provider() {
        let native: Arc<dyn LlmProvider> = Arc::new(Recorder::default());
        let config = AgentConfig::new(".");
        for flag in [None, Some("off")] {
            let controls = EvalControls::parse_with_action(None, None, None, flag).unwrap();
            assert!(!controls.action_nudge);
            assert!(Arc::ptr_eq(
                &controls.wrap_provider(native.clone(), &config, "Implement a fix"),
                &native
            ));
        }
        for flag in ["", "1", "true", "ON"] {
            assert!(EvalControls::parse_with_action(None, None, None, Some(flag)).is_err());
        }
        let on = EvalControls::parse_with_action(None, None, None, Some("on")).unwrap();
        assert!(on.action_nudge);
        assert!(!Arc::ptr_eq(
            &on.wrap_provider(native.clone(), &config, "Implement a fix"),
            &native
        ));
        let read_only =
            config.with_turn_permission_ceiling(quench_core::TurnPermissionCeiling::ReadOnly);
        assert!(Arc::ptr_eq(
            &on.wrap_provider(native.clone(), &read_only, "Implement a fix"),
            &native
        ));
    }

    #[derive(Default)]
    struct Recorder(Mutex<Vec<LlmRequest>>);

    #[async_trait::async_trait]
    impl LlmProvider for Recorder {
        async fn stream(
            &self,
            request: LlmRequest,
            _cancel: CancellationToken,
            _sink: mpsc::UnboundedSender<LlmStreamEvent>,
        ) -> Result<(), LlmError> {
            self.0.lock().unwrap().push(request);
            Ok(())
        }
    }

    #[tokio::test]
    async fn default_forwarding_is_unchanged_and_explicit_cap_only_tightens() {
        let native = Arc::new(Recorder::default());
        let provider: Arc<dyn LlmProvider> = native.clone();
        let config = AgentConfig::new(".").with_context_window_tokens(20_000);
        let original_acp = config.acp.enabled;
        let original_effort = config.effective_thinking_level();
        let default = EvalControls::default();
        let untouched = default.apply_config(config.clone()).unwrap();
        assert_eq!(untouched.acp.enabled, original_acp);
        assert_eq!(untouched.effective_thinking_level(), original_effort);
        assert!(Arc::ptr_eq(
            &default.wrap_provider(provider.clone(), &config, ""),
            &provider
        ));

        let explicit = EvalControls::parse(Some("on"), Some("high"), Some("8192")).unwrap();
        let adjusted = explicit.apply_config(config.clone()).unwrap();
        assert!(adjusted.acp.enabled);
        assert_eq!(adjusted.effective_thinking_level(), ThinkingLevel::High);
        let capped = explicit.wrap_provider(provider.clone(), &adjusted, "");
        for current in [None, Some(0), Some(1024), Some(16384)] {
            let mut request = LlmRequest::new("fixture", vec![Message::user("keep")], Vec::new())
                .with_thinking_level(ThinkingLevel::High);
            request.max_output_tokens = current;
            let (sink, _) = mpsc::unbounded_channel();
            capped
                .stream(request, CancellationToken::new(), sink)
                .await
                .unwrap();
        }
        {
            let caps = native.0.lock().unwrap();
            assert_eq!(
                caps.iter()
                    .map(|request| request.max_output_tokens)
                    .collect::<Vec<_>>(),
                vec![Some(8192), Some(8192), Some(1024), Some(8192)]
            );
            assert!(
                caps.iter()
                    .all(|request| request.thinking_level == ThinkingLevel::High
                        && request.messages == vec![Message::user("keep")]
                        && request.tools.is_empty())
            );
        }

        let context_limited = EvalControls::parse(None, None, Some("50000"))
            .unwrap()
            .wrap_provider(provider, &config, "");
        let (sink, _) = mpsc::unbounded_channel();
        context_limited
            .stream(
                LlmRequest::new("fixture", Vec::new(), Vec::new()),
                CancellationToken::new(),
                sink,
            )
            .await
            .unwrap();
        assert_eq!(
            native.0.lock().unwrap().last().unwrap().max_output_tokens,
            Some(19_999)
        );
    }

    #[tokio::test]
    async fn controls_preserve_explicit_native_model_ceiling_and_effort_rejection() {
        use quench_core::{AppSettings, ProviderKind, ProviderModelMetadata, ProviderProfile};
        use std::collections::BTreeMap;

        let mut settings = AppSettings {
            profiles: vec![ProviderProfile {
                id: "fixture".into(),
                name: "Fixture".into(),
                kind: ProviderKind::OpenAi,
                api_base: "http://127.0.0.1:9999/v1".into(),
                model: "fixture-model".into(),
                api_key: String::new(),
                available_models: Vec::new(),
            }],
            active_profile_id: Some("fixture".into()),
            ..AppSettings::default()
        };
        settings.provider_model_metadata.insert(
            "fixture".into(),
            BTreeMap::from([(
                "fixture-model".into(),
                ProviderModelMetadata {
                    context_window_tokens: Some(8192),
                    max_output_tokens: Some(512),
                    supports_reasoning: Some(true),
                    reasoning_levels: Some(vec![ThinkingLevel::Low]),
                    ..ProviderModelMetadata::default()
                },
            )]),
        );
        let config = settings.to_agent_config(".");
        assert_eq!(config.effective_max_output_tokens(), Some(512));
        let unsupported = EvalControls::parse(None, Some("high"), None).unwrap();
        assert!(unsupported.apply_config(config.clone()).is_err());
        let control = EvalControls::parse(None, Some("low"), Some("4096")).unwrap();
        let adjusted = control.apply_config(config).unwrap();
        assert_eq!(adjusted.effective_thinking_level(), ThinkingLevel::Low);
        let native = Arc::new(Recorder::default());
        let capped = control.wrap_provider(native.clone(), &adjusted, "");
        let (sink, _) = mpsc::unbounded_channel();
        capped
            .stream(
                LlmRequest::new("fixture-model", Vec::new(), Vec::new()),
                CancellationToken::new(),
                sink,
            )
            .await
            .unwrap();
        assert_eq!(native.0.lock().unwrap()[0].max_output_tokens, Some(512));
    }
}
