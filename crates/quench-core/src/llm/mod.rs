//! LLM abstraction: request/response types and the provider trait.

use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use quench_tools::ToolSpec;

use crate::conversation::{Message, ToolCall};
use crate::error::LlmError;

pub mod anthropic;
pub mod gemini;
pub mod openai;
pub mod openai_responses;

pub use anthropic::{AnthropicEvent, AnthropicProvider, AnthropicStreamParser};
pub use openai::{
    OpenAiCompatibleProvider, OpenAiStreamParser, ParsedEvent, RetryPolicy, chat_completions_url,
    is_local_endpoint,
};

/// Builds a `reqwest::Client` honouring an optional [`crate::config::NetworkProxyConfig`].
pub fn build_http_client(
    proxy: Option<&crate::config::NetworkProxyConfig>,
    timeout: Option<std::time::Duration>,
) -> Result<reqwest::Client, LlmError> {
    build_http_client_with_tls(proxy, None, timeout)
}

/// Builds a `reqwest::Client` applying optional proxy, custom CA certificate PEM, and
/// mTLS client certificate identity (`ProviderTlsConfig`).
pub fn build_http_client_with_tls(
    proxy: Option<&crate::config::NetworkProxyConfig>,
    tls: Option<&crate::settings::ProviderTlsConfig>,
    timeout: Option<std::time::Duration>,
) -> Result<reqwest::Client, LlmError> {
    build_http_client_builder(proxy, tls, timeout)?
        .build()
        .map_err(|error| LlmError::Config(format!("failed to build http client: {error}")))
}

pub(crate) fn build_http_client_builder(
    proxy: Option<&crate::config::NetworkProxyConfig>,
    tls: Option<&crate::settings::ProviderTlsConfig>,
    timeout: Option<std::time::Duration>,
) -> Result<reqwest::ClientBuilder, LlmError> {
    let mut builder =
        reqwest::Client::builder().user_agent(concat!("quench/", env!("CARGO_PKG_VERSION")));
    if let Some(t) = timeout {
        builder = builder.timeout(t);
    }
    if let Some(tls_cfg) = tls {
        let ca_path = tls_cfg.ca_cert_path.trim();
        if !ca_path.is_empty() {
            let pem = std::fs::read(ca_path).map_err(|e| {
                LlmError::Config(format!("failed to read custom CA cert `{ca_path}`: {e}"))
            })?;
            let cert = reqwest::Certificate::from_pem(&pem)
                .map_err(|e| LlmError::Config(format!("invalid CA PEM `{ca_path}`: {e}")))?;
            builder = builder.add_root_certificate(cert);
        }
        let id_path = tls_cfg.client_identity_pem_path.trim();
        if !id_path.is_empty() {
            let pem = std::fs::read(id_path).map_err(|e| {
                LlmError::Config(format!(
                    "failed to read mTLS client identity `{id_path}`: {e}"
                ))
            })?;
            let identity = reqwest::Identity::from_pem(&pem)
                .map_err(|e| LlmError::Config(format!("invalid mTLS PEM `{id_path}`: {e}")))?;
            builder = builder.identity(identity);
        }
    }
    if proxy.is_some_and(|config| config.direct) {
        builder = builder.no_proxy();
    } else if let Some(cfg) = proxy
        && cfg.enabled
    {
        if cfg.url.trim().is_empty() {
            return Err(LlmError::Config("custom proxy requires a proxy URL".into()));
        }
        let mut req_proxy = reqwest::Proxy::all(cfg.url.trim())
            .map_err(|_| LlmError::Config("invalid custom proxy URL".into()))?;
        if !cfg.no_proxy.trim().is_empty() {
            req_proxy = req_proxy.no_proxy(reqwest::NoProxy::from_string(cfg.no_proxy.trim()));
        }
        builder = builder.proxy(req_proxy);
    }
    Ok(builder)
}

/// Builds the provider that `config` describes, so the runtime never hard-codes one wire
/// protocol.
pub fn provider_for(config: &crate::config::AgentConfig) -> std::sync::Arc<dyn LlmProvider> {
    match config.provider_kind {
        crate::config::ProviderKind::OpenAi => {
            std::sync::Arc::new(OpenAiCompatibleProvider::from(config))
        }
        crate::config::ProviderKind::OpenAiResponses => {
            std::sync::Arc::new(openai_responses::OpenAiResponsesProvider::from(config))
        }
        crate::config::ProviderKind::GoogleGemini => {
            std::sync::Arc::new(gemini::GeminiProvider::from(config))
        }
        crate::config::ProviderKind::Anthropic => {
            std::sync::Arc::new(AnthropicProvider::from(config))
        }
    }
}

/// One chat-completions request.
#[derive(Debug, Clone)]
pub struct LlmRequest {
    /// Model identifier.
    pub model: String,
    /// Full transcript including the system prompt.
    pub messages: Vec<Message>,
    /// Tools advertised to the model.
    pub tools: Vec<ToolSpec>,
    /// Requested reasoning effort for thinking-capable models.
    pub thinking_level: crate::config::ThinkingLevel,
    /// Optional explicit hard ceiling for generated tokens.
    pub max_output_tokens: Option<u32>,
}

impl LlmRequest {
    /// Builds a request.
    pub fn new(model: impl Into<String>, messages: Vec<Message>, tools: Vec<ToolSpec>) -> Self {
        Self {
            model: model.into(),
            messages,
            tools,
            thinking_level: crate::config::ThinkingLevel::Off,
            max_output_tokens: None,
        }
    }

    /// Applies an explicit output ceiling if it is positive.
    pub fn with_max_output_tokens(mut self, limit: Option<u32>) -> Self {
        self.max_output_tokens = limit.filter(|tokens| *tokens > 0);
        self
    }

    /// Builder helper: sets the requested reasoning effort.
    pub fn with_thinking_level(mut self, level: crate::config::ThinkingLevel) -> Self {
        self.thinking_level = level;
        self
    }
    pub(crate) fn apply_model_policy(&mut self, policy: &crate::settings::ModelRequestPolicy) {
        let limit = policy.output_limit(&self.model);
        self.max_output_tokens = match (self.max_output_tokens, limit) {
            (Some(a), Some(b)) => Some(a.min(b)),
            _ => self.max_output_tokens.or(limit),
        };
        self.thinking_level = policy.thinking_level(&self.model, self.thinking_level);
        if policy.supports_vision(&self.model) == Some(false) {
            self.omit_image_parts();
        }
    }

    /// Omit historical image bytes for a text-only model without mutating stored history.
    pub(crate) fn omit_image_parts(&mut self) {
        for message in &mut self.messages {
            if !message.images.is_empty() {
                message.images.clear();
                if message.content.trim().is_empty() {
                    message.content = "[Image attachment unavailable for this model]".into();
                }
            }
        }
    }
}

/// Provider-reported cumulative counters for a single generation, not estimates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProviderUsage {
    /// Total input, including read-from-cache and written-to-cache tokens.
    pub prompt_tokens: Option<u32>,
    /// Total output, including reasoning where the provider counts it separately.
    pub completion_tokens: Option<u32>,
    /// The subset of input served from cache; absence is not a zero hit rate.
    pub cache_read_tokens: Option<u32>,
}

impl ProviderUsage {
    /// Ignore an impossible cache count rather than publishing a misleading hit rate.
    fn reported(mut self) -> Option<Self> {
        if let (Some(read), Some(input)) = (self.cache_read_tokens, self.prompt_tokens)
            && read > input
        {
            self.cache_read_tokens = None;
        }
        (self != Self::default()).then_some(self)
    }
}

/// Accept nonnegative integer counters only; never silently truncate a gateway's value.
fn token(value: &serde_json::Value, key: &str) -> Option<u32> {
    value.get(key)?.as_u64()?.try_into().ok()
}

/// Incremental event produced while a completion streams in.
#[derive(Debug, Clone, PartialEq)]
pub enum LlmStreamEvent {
    /// A chunk of assistant text.
    TextDelta(String),
    /// Text recovered from a completed response, not a timed streaming delta.
    BufferedText(String),
    /// A first real model-output fragment with no displayable payload (e.g. tool arguments).
    OutputStarted,
    /// A chunk of the model's hidden reasoning (thinking models such as DeepSeek reasoner).
    ///
    /// Reasoning is never shown as answer text, but it must be echoed back with the assistant
    /// message that carries tool calls so multi-turn tool use stays valid.
    ReasoningDelta(String),
    /// Opaque provider-issued continuation, never part of user-visible output.
    ProviderContinuation(crate::conversation::ProviderContinuation),
    /// A fully assembled tool call.
    ToolCall(ToolCall),
    /// Token accounting reported at the end of the stream.
    Usage {
        /// Prompt tokens.
        prompt_tokens: u32,
        /// Completion tokens.
        completion_tokens: u32,
    },
    /// Final usage snapshot from a native adapter. Missing fields were not reported.
    UsageSnapshot(ProviderUsage),
    /// Provider is waiting before retrying a transient request-setup failure.
    Retrying {
        /// One-based retry attempt that is about to be made.
        attempt: u32,
        /// Total number of retries allowed by the retry policy.
        max_attempts: u32,
        /// Backoff delay before the retry, in milliseconds.
        delay_ms: u64,
        /// Short reason string safe to display.
        reason: String,
    },
    /// The stream finished normally.
    Done,
}

/// Streaming chat-completions backend.
///
/// Implementations push [`LlmStreamEvent`]s into `sink` and return only once the stream ended,
/// failed, or was cancelled.
#[async_trait]
pub trait LlmProvider: Send + Sync {
    /// Streams one completion.
    async fn stream(
        &self,
        request: LlmRequest,
        cancel: CancellationToken,
        sink: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError>;
}

#[cfg(test)]
mod network_tests {
    use super::*;
    use crate::config::{NetworkProxyConfig, NetworkProxyMode};

    #[test]
    fn proxy_modes_keep_legacy_values_and_preserve_saved_connection() {
        let mut proxy: NetworkProxyConfig = serde_json::from_str(
            r#"{"enabled":true,"url":"http://127.0.0.1:7890","no_proxy":"localhost"}"#,
        )
        .unwrap();
        assert_eq!(proxy.mode(), NetworkProxyMode::Custom);
        proxy.set_mode(NetworkProxyMode::Direct);
        assert_eq!(proxy.mode(), NetworkProxyMode::Direct);
        assert!(!proxy.enabled && proxy.direct);
        proxy.set_mode(NetworkProxyMode::System);
        assert_eq!(proxy.mode(), NetworkProxyMode::System);
        proxy.set_mode(NetworkProxyMode::Custom);
        assert_eq!(proxy.url, "http://127.0.0.1:7890");
        assert_eq!(proxy.no_proxy, "localhost");
    }

    #[tokio::test]
    async fn invalid_custom_proxy_does_not_attempt_either_provider_request() {
        let mut config = crate::config::AgentConfig::new(".");
        config.api_base = "http://127.0.0.1:9".into();
        config.proxy.set_mode(NetworkProxyMode::Custom);
        for kind in [
            crate::config::ProviderKind::OpenAi,
            crate::config::ProviderKind::Anthropic,
        ] {
            config.provider_kind = kind;
            let provider = provider_for(&config);
            let (tx, _) = mpsc::unbounded_channel();
            let result = provider
                .stream(
                    LlmRequest::new("fixture", Vec::new(), Vec::new()),
                    CancellationToken::new(),
                    tx,
                )
                .await;
            assert!(
                matches!(result, Err(LlmError::Config(message)) if message.contains("network/proxy"))
            );
        }
    }
}
