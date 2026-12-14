//! LLM abstraction: request/response types and the provider trait.

use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use quench_tools::ToolSpec;

use crate::conversation::{Message, ToolCall};
use crate::error::LlmError;

pub mod anthropic;
pub mod openai;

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
    if let Some(cfg) = proxy
        && cfg.enabled
        && !cfg.url.trim().is_empty()
    {
        let mut req_proxy = reqwest::Proxy::all(cfg.url.trim())
            .map_err(|err| LlmError::Config(format!("invalid proxy URL `{}`: {err}", cfg.url)))?;
        if !cfg.no_proxy.trim().is_empty() {
            req_proxy = req_proxy.no_proxy(reqwest::NoProxy::from_string(cfg.no_proxy.trim()));
        }
        builder = builder.proxy(req_proxy);
    }
    builder
        .build()
        .map_err(|error| LlmError::Config(format!("failed to build http client: {error}")))
}

/// Builds the provider that `config` describes, so the runtime never hard-codes one wire
/// protocol.
pub fn provider_for(config: &crate::config::AgentConfig) -> std::sync::Arc<dyn LlmProvider> {
    match config.provider_kind {
        crate::config::ProviderKind::OpenAi => {
            std::sync::Arc::new(OpenAiCompatibleProvider::from(config))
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
}

impl LlmRequest {
    /// Builds a request.
    pub fn new(model: impl Into<String>, messages: Vec<Message>, tools: Vec<ToolSpec>) -> Self {
        Self {
            model: model.into(),
            messages,
            tools,
            thinking_level: crate::config::ThinkingLevel::Off,
        }
    }

    /// Builder helper: sets the requested reasoning effort.
    pub fn with_thinking_level(mut self, level: crate::config::ThinkingLevel) -> Self {
        self.thinking_level = level;
        self
    }
}

/// Incremental event produced while a completion streams in.
#[derive(Debug, Clone, PartialEq)]
pub enum LlmStreamEvent {
    /// A chunk of assistant text.
    TextDelta(String),
    /// A chunk of the model's hidden reasoning (thinking models such as DeepSeek reasoner).
    ///
    /// Reasoning is never shown as answer text, but it must be echoed back with the assistant
    /// message that carries tool calls so multi-turn tool use stays valid.
    ReasoningDelta(String),
    /// A fully assembled tool call.
    ToolCall(ToolCall),
    /// Token accounting reported at the end of the stream.
    Usage {
        /// Prompt tokens.
        prompt_tokens: u32,
        /// Completion tokens.
        completion_tokens: u32,
    },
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
