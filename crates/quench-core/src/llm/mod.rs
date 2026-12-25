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

/// Dedicated client identifier header sent with every LLM API request.
pub const CLIENT_ID_HEADER: &str = "x-quench-client";
/// Dedicated client version header sent with every LLM API request.
pub const CLIENT_VERSION_HEADER: &str = "x-quench-version";
/// Per-request unique identifier header sent with every LLM API request attempt.
pub const REQUEST_ID_HEADER: &str = "x-request-id";
/// Canonical client identifier value for Quench.
pub const CLIENT_ID_VALUE: &str = "quench";

static REQUEST_ID_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Generates a fresh UUIDv4-formatted identifier for `x-request-id`.
pub fn new_request_id() -> String {
    use sha2::{Digest as _, Sha256};
    use std::collections::hash_map::RandomState;
    use std::hash::BuildHasher as _;

    let seq = REQUEST_ID_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let s1 = RandomState::new().hash_one((seq, now));
    let s2 = RandomState::new().hash_one((now, seq.wrapping_add(0x9e37_79b9_7f4a_7c15)));
    let mut hasher = Sha256::new();
    hasher.update(s1.to_le_bytes());
    hasher.update(s2.to_le_bytes());
    hasher.update(seq.to_le_bytes());
    hasher.update(now.to_le_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    // RFC 4122 version 4, variant 10xx.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{}-{}-{}-{}-{}",
        hex::encode(&bytes[0..4]),
        hex::encode(&bytes[4..6]),
        hex::encode(&bytes[6..8]),
        hex::encode(&bytes[8..10]),
        hex::encode(&bytes[10..16]),
    )
}

/// Attaches Quench's dedicated client identity and a fresh per-attempt request ID.
pub(crate) fn apply_client_headers(req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    req.header(CLIENT_ID_HEADER, CLIENT_ID_VALUE)
        .header(CLIENT_VERSION_HEADER, env!("CARGO_PKG_VERSION"))
        .header(REQUEST_ID_HEADER, new_request_id())
}

/// Builds a `reqwest::Client` honouring an optional [`crate::config::NetworkProxyConfig`].
pub fn build_http_client(
    proxy: Option<&crate::config::NetworkProxyConfig>,
    timeout: Option<std::time::Duration>,
) -> Result<reqwest::Client, LlmError> {
    build_http_client_builder(proxy, timeout)?
        .build()
        .map_err(|error| LlmError::Config(format!("failed to build http client: {error}")))
}

/// Race one model I/O operation against the inactivity limit, not a whole generation.
pub(crate) async fn model_io<F: std::future::Future>(
    seconds: u32,
    io: F,
) -> Result<F::Output, LlmError> {
    if seconds == 0 {
        return Ok(io.await);
    }
    tokio::time::timeout(std::time::Duration::from_secs(seconds.into()), io)
        .await
        .map_err(|_| LlmError::Stream(format!("the provider sent nothing for {seconds}s")))
}

pub(crate) fn build_http_client_builder(
    proxy: Option<&crate::config::NetworkProxyConfig>,
    timeout: Option<std::time::Duration>,
) -> Result<reqwest::ClientBuilder, LlmError> {
    let mut builder =
        reqwest::Client::builder().user_agent(concat!("quench/", env!("CARGO_PKG_VERSION")));
    if let Some(t) = timeout {
        builder = builder.timeout(t);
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

// One combined retry allowance for HTTP setup + later SSE interruption. Direct provider
// callers retain their configured transport policy outside a supervised runtime step.
tokio::task_local! {pub(crate) static REMAINING_RETRIES:u32;}
pub(crate) const MAX_STEP_RETRIES: u32 = 12;
/// Only retries after already-visible output need a comparison buffer. Never retain
/// an unbounded extra candidate for a stalled or divergent generation.
pub(crate) const MAX_REPLAY_BYTES: usize = 512 * 1024;

/// Charge candidate-owned payloads, including opaque continuations, without cloning them.
pub(crate) fn charge_replay(event: &LlmStreamEvent, remaining: &mut usize) -> bool {
    let bytes = match event {
        LlmStreamEvent::TextDelta(s)
        | LlmStreamEvent::BufferedText(s)
        | LlmStreamEvent::ReasoningDelta(s) => s.len(),
        LlmStreamEvent::ToolCall(c) => c
            .arguments
            .len()
            .saturating_add(c.id.len())
            .saturating_add(c.name.len())
            .saturating_add(64),
        LlmStreamEvent::ProviderContinuation(c) => {
            struct Counter<'a>(&'a mut usize);
            impl std::io::Write for Counter<'_> {
                fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                    *self.0 = self
                        .0
                        .checked_sub(b.len())
                        .ok_or_else(|| std::io::Error::other("replay limit"))?;
                    Ok(b.len())
                }
                fn flush(&mut self) -> std::io::Result<()> {
                    Ok(())
                }
            }
            if serde_json::to_writer(Counter(remaining), &c.items).is_err() {
                return false;
            }
            c.provider
                .len()
                .saturating_add(c.model.len())
                .saturating_add(c.endpoint.len())
        }
        _ => 0,
    };
    if let Some(rest) = remaining.checked_sub(bytes) {
        *remaining = rest;
        true
    } else {
        false
    }
}
pub(crate) struct ReplayPrefix {
    pub answer: String,
    pub reasoning: String,
    pub cause: String,
}
impl ReplayPrefix {
    pub(crate) fn suffixes<'a>(
        &self,
        answer: &'a str,
        reasoning: &'a str,
    ) -> Option<(&'a str, &'a str)> {
        Some((
            answer.strip_prefix(&self.answer)?,
            reasoning.strip_prefix(&self.reasoning)?,
        ))
    }
}
pub(crate) fn step_backoff_ms(number: u32) -> u64 {
    (500u64 << number.saturating_sub(1).min(4)).min(5000)
}
pub(crate) fn retry_budget(configured: u32) -> u32 {
    REMAINING_RETRIES
        .try_with(|n| configured.min(*n))
        .unwrap_or(configured)
}

/// Returns `true` for exact known non-payload SSE keepalive/heartbeat frames that
/// OpenAI-compatible proxies occasionally emit inline on `data:` lines.
///
/// Genuinely malformed payloads (e.g. `{broken`, `not-json`) return `false` so
/// stream-integrity checks still catch corrupted tool-argument bytes.
pub(crate) fn is_ignorable_sse_noise(data: &str) -> bool {
    let trimmed = data.trim().trim_start_matches('\u{feff}');
    trimmed.is_empty()
        || trimmed == "{}"
        || matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "ping" | "keepalive" | "keep-alive" | "heartbeat" | "ok" | "null"
        )
}

/// Returns `true` for parsed JSON heartbeat/empty frames that carry no completion payload.
pub(crate) fn is_ignorable_sse_json(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => true,
        serde_json::Value::Object(map) if map.is_empty() => true,
        serde_json::Value::Object(map) => {
            let has_payload = [
                "choices",
                "error",
                "content",
                "delta",
                "candidates",
                "usage",
            ]
            .iter()
            .any(|k| map.contains_key(*k));
            !has_payload
                && map
                    .get("type")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|t| {
                        matches!(
                            t.trim().to_ascii_lowercase().as_str(),
                            "ping" | "keepalive" | "keep-alive" | "heartbeat"
                        )
                    })
        }
        _ => false,
    }
}

/// Unwraps a single outer Markdown code fence (e.g. ```` ```json\n{...}\n``` ````).
fn strip_markdown_fence(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let rest = trimmed.strip_prefix("```")?;
    let body = rest.strip_suffix("```")?;
    let first_nl = body.find('\n')?;
    let lang = body[..first_nl].trim();
    // Only strip when the fence header is empty or a simple language identifier.
    if !lang.is_empty()
        && !lang
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return None;
    }
    Some(body[first_nl + 1..].trim())
}

/// Removes trailing commas immediately before `}` or `]` outside double-quoted JSON strings.
/// Returns `Some(cleaned)` only when at least one trailing comma was removed.
fn strip_trailing_commas(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut changed = false;
    let mut i = 0;
    while i < bytes.len() {
        let ch = raw[i..].chars().next()?;
        let len = ch.len_utf8();
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
        } else if ch == '"' {
            in_string = true;
            out.push(ch);
        } else if ch == ',' {
            let next_non_ws = raw[i + len..].chars().find(|c| !c.is_whitespace());
            if matches!(next_non_ws, Some('}' | ']')) {
                changed = true;
            } else {
                out.push(ch);
            }
        } else {
            out.push(ch);
        }
        i += len;
    }
    changed.then_some(out)
}

/// Safely normalizes minor AI/relay formatting quirks in tool-call argument strings
/// without ever fabricating fields or coercing genuinely truncated JSON.
///
/// Handles:
/// - Empty/whitespace/`"null"` → `"{}"`
/// - Double-encoded JSON strings (`"\"{\\\"a\\\":1}\""`)
/// - Outer Markdown code fences (```` ```json { ... } ``` ````)
/// - Trailing commas before `}` / `]`
///
/// Returns the original string unchanged when it cannot be cleanly parsed as a JSON object.
pub(crate) fn normalize_tool_arguments(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches('\u{feff}');
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("null") {
        return "{}".to_string();
    }
    if serde_json::from_str::<serde_json::Value>(trimmed).is_ok_and(|v| v.is_object()) {
        return trimmed.to_string();
    }
    let mut candidate = trimmed.to_string();
    for _ in 0..2 {
        // 1. Unwrap double-encoded JSON string once.
        if candidate.starts_with('"')
            && let Ok(unwrapped) = serde_json::from_str::<String>(&candidate)
        {
            let inner = unwrapped.trim().trim_start_matches('\u{feff}');
            if inner.is_empty() || inner.eq_ignore_ascii_case("null") {
                return "{}".to_string();
            }
            if serde_json::from_str::<serde_json::Value>(inner).is_ok_and(|v| v.is_object()) {
                return inner.to_string();
            }
            candidate = inner.to_string();
            continue;
        }
        // 2. Unwrap an outer Markdown code fence.
        if let Some(inner) = strip_markdown_fence(&candidate) {
            if serde_json::from_str::<serde_json::Value>(inner).is_ok_and(|v| v.is_object()) {
                return inner.to_string();
            }
            candidate = inner.to_string();
            continue;
        }
        // 3. Strip trailing commas outside string literals.
        if let Some(cleaned) = strip_trailing_commas(&candidate)
            && serde_json::from_str::<serde_json::Value>(&cleaned).is_ok_and(|v| v.is_object())
        {
            return cleaned;
        }
        break;
    }
    raw.to_string()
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
        /// Total attempts including the initial request.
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

#[cfg(test)]
mod idle_timer_tests {
    use super::model_io;
    use std::time::Duration;

    #[tokio::test(start_paused = true)]
    async fn unlimited_watchdog_allows_reads_beyond_the_default_timeout() {
        let (release, wait) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(model_io(0, wait));
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(3600)).await;
        assert!(!task.is_finished());
        release.send(()).unwrap();
        assert!(task.await.unwrap().unwrap().is_ok());
    }
}

#[cfg(test)]
mod client_header_tests {
    use super::*;

    #[test]
    fn request_ids_are_unique_uuid_v4_strings() {
        let a = new_request_id();
        let b = new_request_id();
        assert_ne!(a, b);
        for id in [&a, &b] {
            let parts: Vec<_> = id.split('-').collect();
            assert_eq!(
                parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
                vec![8, 4, 4, 4, 12],
                "unexpected request id shape: {id}"
            );
            assert!(
                parts[2].starts_with('4'),
                "expected UUIDv4 version nibble: {id}"
            );
            assert!(
                matches!(parts[3].chars().next(), Some('8' | '9' | 'a' | 'b')),
                "expected RFC 4122 variant nibble: {id}"
            );
            assert!(
                parts
                    .iter()
                    .all(|p| p.chars().all(|c| c.is_ascii_hexdigit()))
            );
        }
    }
}

#[cfg(test)]
mod fuzzy_parse_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ignorable_sse_noise_accepts_only_known_heartbeats_and_empty_frames() {
        for noise in [
            "",
            "   ",
            "ping",
            "PING",
            "keepalive",
            "keep-alive",
            "heartbeat",
            "ok",
            "null",
            "{}",
            "\u{feff}ping",
        ] {
            assert!(is_ignorable_sse_noise(noise), "expected noise: {noise:?}");
        }
        for bad in ["not-json", "{broken", "[1,2", "{\"choices\":[]}"] {
            assert!(!is_ignorable_sse_noise(bad), "must not ignore: {bad:?}");
        }
        assert!(is_ignorable_sse_json(&json!(null)));
        assert!(is_ignorable_sse_json(&json!({})));
        assert!(is_ignorable_sse_json(&json!({"type": "ping"})));
        assert!(is_ignorable_sse_json(&json!({"type": "keep-alive"})));
        assert!(!is_ignorable_sse_json(
            &json!({"type": "ping", "error": {"message": "boom"}})
        ));
        assert!(!is_ignorable_sse_json(&json!({"choices": []})));
    }

    #[test]
    fn normalize_tool_arguments_repairs_safe_wrappers_and_keeps_broken_json() {
        assert_eq!(normalize_tool_arguments(""), "{}");
        assert_eq!(normalize_tool_arguments("   \n\t "), "{}");
        assert_eq!(normalize_tool_arguments("null"), "{}");
        assert_eq!(normalize_tool_arguments("NULL"), "{}");
        assert_eq!(
            normalize_tool_arguments(r#"{"path":"a.rs"}"#),
            r#"{"path":"a.rs"}"#
        );
        // Double-encoded JSON string.
        assert_eq!(
            normalize_tool_arguments(r#""{\"path\":\"a.rs\"}""#),
            r#"{"path":"a.rs"}"#
        );
        // Markdown code fence.
        assert_eq!(
            normalize_tool_arguments("```json\n{\"path\":\"a.rs\"}\n```"),
            r#"{"path":"a.rs"}"#
        );
        // Trailing comma outside string literal while keeping commas inside strings.
        assert_eq!(
            normalize_tool_arguments("{\"msg\":\"a,}\",\"items\":[1,2,],}"),
            "{\"msg\":\"a,}\",\"items\":[1,2]}"
        );
        // Combined fence + trailing comma.
        assert_eq!(
            normalize_tool_arguments("```JSON\n{\"path\":\"a.rs\",}\n```"),
            r#"{"path":"a.rs"}"#
        );
        // Genuinely broken / truncated / non-object payloads stay unchanged.
        for bad in ["{", "{\"path\":", "[1,2,3]", "\"plain text\"", "not json"] {
            assert_eq!(normalize_tool_arguments(bad), bad, "must not coerce: {bad}");
        }
    }

    #[test]
    fn step_backoff_scales_and_caps_at_five_seconds() {
        assert_eq!(step_backoff_ms(1), 500);
        assert_eq!(step_backoff_ms(2), 1000);
        assert_eq!(step_backoff_ms(3), 2000);
        assert_eq!(step_backoff_ms(4), 4000);
        assert_eq!(step_backoff_ms(5), 5000);
        assert_eq!(step_backoff_ms(12), 5000);
    }
}
