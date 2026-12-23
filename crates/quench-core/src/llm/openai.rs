//! OpenAI-compatible streaming client (works with OpenAI, DeepSeek, OpenRouter, ...).

use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::conversation::{Message, ToolCall};
use crate::error::LlmError;
use crate::llm::{LlmProvider, LlmRequest, LlmStreamEvent, ProviderUsage, token};

/// Joins a base URL with the chat-completions path, tolerating a trailing slash or a full endpoint.
pub fn chat_completions_url(api_base: &str) -> String {
    let trimmed = api_base.trim().trim_end_matches('/');
    if trimmed.ends_with("/chat/completions") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/chat/completions")
    }
}

/// Returns `true` when `url` points at a loopback endpoint (Ollama, a local gateway, ...).
pub fn is_local_endpoint(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    let host = lower
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(lower.as_str());
    let host = host.split(['/', '?', '#']).next().unwrap_or(host);
    let host = host.rsplit_once('@').map(|(_, host)| host).unwrap_or(host);
    let host = if let Some(stripped) = host.strip_prefix('[') {
        stripped
            .split_once(']')
            .map(|(inner, _)| inner)
            .unwrap_or(stripped)
    } else {
        host.rsplit_once(':').map(|(head, _)| head).unwrap_or(host)
    };
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]") || host.starts_with("127.")
}

/// Outcome of feeding one SSE line (or byte chunk) into [`OpenAiStreamParser`].
#[derive(Debug, Clone, PartialEq)]
pub enum ParsedEvent {
    /// First streamed tool argument fragment, without revealing or executing it.
    OutputStarted,
    /// Assistant text delta.
    Text(String),
    /// Hidden reasoning delta emitted by a thinking model (`delta.reasoning_content`).
    Reasoning(String),
    /// Fully assembled tool call.
    ToolCall(ToolCall),
    /// Final cumulative token accounting for this request.
    Usage(ProviderUsage),
    /// The server reported an error object.
    Error(String),
    /// The `[DONE]` sentinel, or the end of an unterminated stream.
    Done,
}

#[derive(Debug, Default)]
struct ToolCallBuilder {
    id: String,
    name: String,
    arguments: String,
}

/// Incremental decoder for OpenAI `text/event-stream` chat completion responses.
///
/// Text deltas are emitted as soon as they arrive; `delta.tool_calls` fragments are accumulated per
/// `index` and emitted as whole [`ToolCall`]s when the stream terminates.
#[derive(Debug, Default)]
pub struct OpenAiStreamParser {
    pending: Vec<u8>,
    tool_calls: BTreeMap<u64, ToolCallBuilder>,
    usage: ProviderUsage,
    output_started: bool,
    finish_reason: bool,
    truncated: bool,
    done: bool,
    failed: bool,
}

impl OpenAiStreamParser {
    /// Creates an empty parser.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether a `[DONE]` sentinel (or an error) already terminated the stream.
    pub fn is_done(&self) -> bool {
        self.done
    }

    /// Whether the server reported an error object.
    pub fn has_failed(&self) -> bool {
        self.failed
    }

    /// Feeds raw bytes, buffering incomplete lines.
    pub fn push_bytes(&mut self, bytes: &[u8]) -> Vec<ParsedEvent> {
        let mut events = Vec::new();
        if self.done {
            return events;
        }
        self.pending.extend_from_slice(bytes);
        while let Some(index) = self.pending.iter().position(|byte| *byte == b'\n') {
            let raw: Vec<u8> = self.pending.drain(..=index).collect();
            let line = String::from_utf8_lossy(&raw).into_owned();
            events.extend(self.push_line(&line));
            if self.done {
                break;
            }
        }
        events
    }

    /// Feeds one SSE line (with or without the trailing newline).
    pub fn push_line(&mut self, line: &str) -> Vec<ParsedEvent> {
        let mut events = Vec::new();
        if self.done {
            return events;
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() || line.starts_with(':') {
            return events;
        }
        let Some(raw) = line.strip_prefix("data:") else {
            return events;
        };
        let data = raw.trim();
        if data.is_empty() {
            return events;
        }
        if data == "[DONE]" {
            self.terminate(&mut events);
            return events;
        }

        let Ok(chunk) = serde_json::from_str::<Value>(data) else {
            return events;
        };

        if let Some(error) = chunk.get("error") {
            let message = crate::error::wire_error(error, "Unknown provider error", true);
            self.failed = true;
            self.done = true;
            events.push(ParsedEvent::Error(message));
            return events;
        }

        if let Some(choices) = chunk.get("choices").and_then(Value::as_array) {
            for choice in choices {
                let finish = choice.get("finish_reason").and_then(Value::as_str);
                self.finish_reason |= matches!(
                    finish,
                    Some("stop" | "tool_calls" | "function_call" | "length" | "content_filter")
                );
                self.truncated |= matches!(finish, Some("length" | "content_filter"));
                let Some(delta) = choice.get("delta") else {
                    continue;
                };
                if let Some(reasoning) = delta.get("reasoning_content").and_then(Value::as_str) {
                    if !reasoning.is_empty() {
                        self.output_started = true;
                        events.push(ParsedEvent::Reasoning(reasoning.to_string()));
                    }
                }
                if let Some(text) = delta.get("content").and_then(Value::as_str) {
                    if !text.is_empty() {
                        self.output_started = true;
                        events.push(ParsedEvent::Text(text.to_string()));
                    }
                }
                if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                    for call in calls {
                        if !self.output_started
                            && call
                                .pointer("/function/arguments")
                                .and_then(Value::as_str)
                                .is_some_and(|fragment| !fragment.is_empty())
                        {
                            self.output_started = true;
                            events.push(ParsedEvent::OutputStarted);
                        }
                        self.absorb_tool_call(call);
                    }
                }
            }
        }

        if let Some(usage) = chunk.get("usage").filter(|value| value.is_object()) {
            // Some compatible endpoints stream cumulative snapshots on multiple frames.
            // Merge by field and emit once, so partial frames never zero prior counts.
            self.usage.prompt_tokens = token(usage, "prompt_tokens").or(self.usage.prompt_tokens);
            self.usage.completion_tokens =
                token(usage, "completion_tokens").or(self.usage.completion_tokens);
            self.usage.cache_read_tokens = token(&usage["prompt_tokens_details"], "cached_tokens")
                .or_else(|| token(usage, "prompt_cache_hit_tokens")) // DeepSeek
                .or(self.usage.cache_read_tokens);
        }

        events
    }

    /// Finish at EOF. Release buffered tool calls only with a confirmed protocol finish.
    pub fn finish(&mut self) -> Vec<ParsedEvent> {
        let mut events = Vec::new();
        if !self.pending.is_empty() {
            let raw = std::mem::take(&mut self.pending);
            events.extend(self.push_line(&String::from_utf8_lossy(&raw)));
        }
        if self.done {
            return events;
        }
        if self.finish_reason {
            self.terminate(&mut events);
        } else {
            if let Some(usage) = self.usage.reported() {
                events.push(ParsedEvent::Usage(usage));
            }
            self.done = true;
            self.failed = true;
            events.push(ParsedEvent::Error(
                "Chat stream ended without a finish reason or [DONE]".into(),
            ));
        }
        events
    }

    fn terminate(&mut self, events: &mut Vec<ParsedEvent>) {
        if !self.tool_calls.is_empty()
            && (self.truncated
                || self.tool_calls.values().any(|c| {
                    c.name.is_empty()
                        || !serde_json::from_str::<Value>(&c.arguments).is_ok_and(|v| v.is_object())
                }))
        {
            self.failed = true;
            self.done = true;
            events.push(ParsedEvent::Error(
                "Provider returned a truncated or invalid tool call; no tool was run".into(),
            ));
            return;
        }
        events.extend(self.flush_tool_calls());
        if let Some(usage) = self.usage.reported() {
            events.push(ParsedEvent::Usage(usage));
        }
        self.done = true;
        events.push(ParsedEvent::Done);
    }

    fn absorb_tool_call(&mut self, call: &Value) {
        let index = call.get("index").and_then(Value::as_u64).unwrap_or(0);
        let entry = self.tool_calls.entry(index).or_default();
        if let Some(id) = call.get("id").and_then(Value::as_str) {
            if !id.is_empty() {
                entry.id = id.to_string();
            }
        }
        if let Some(function) = call.get("function") {
            if let Some(name) = function.get("name").and_then(Value::as_str) {
                if !name.is_empty() {
                    entry.name = name.to_string();
                }
            }
            match function.get("arguments") {
                Some(Value::String(arguments)) => entry.arguments.push_str(arguments),
                // Some gateways inline the arguments as a JSON object/array instead of a string
                // fragment; serialize it so downstream tool dispatch still sees one JSON document.
                Some(other) if !other.is_null() => entry.arguments.push_str(&other.to_string()),
                _ => {}
            }
        }
    }

    fn flush_tool_calls(&mut self) -> Vec<ParsedEvent> {
        let buffered = std::mem::take(&mut self.tool_calls);
        buffered
            .into_iter()
            .filter(|(_, builder)| !builder.name.is_empty())
            .map(|(index, builder)| {
                let id = if builder.id.is_empty() {
                    format!("call_{index}")
                } else {
                    builder.id
                };
                ParsedEvent::ToolCall(ToolCall::new(id, builder.name, builder.arguments))
            })
            .collect()
    }
}

/// Retry schedule applied to transient request-setup failures.
///
/// Only failures before the SSE body starts streaming are retried, so a partially
/// consumed completion is never replayed.
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    /// Maximum number of retries after the first attempt.
    pub max_retries: u32,
    /// Delay used for the first retry; doubled on every subsequent attempt.
    pub base_delay: Duration,
    /// Upper bound for computed exponential delays.
    pub max_delay: Duration,
    /// Upper bound for a server supplied `Retry-After` delay.
    pub max_retry_after: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 10,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(16),
            max_retry_after: Duration::from_secs(30),
        }
    }
}

/// Longest single stall tolerated between two SSE chunks.
///
/// Some gateways keep the connection open without forwarding keepalive comments,
/// so a silent stretch is treated as a dead stream and retried rather than
/// hanging the turn until the user cancels.
pub const STREAM_IDLE_TIMEOUT: Duration =
    Duration::from_secs(crate::config::DEFAULT_MODEL_IDLE_TIMEOUT_SECS as u64);

/// Chat-completions client for any OpenAI-compatible endpoint.
///
/// `Debug` masks the API key so providers can be logged safely.
#[derive(Clone)]
pub struct OpenAiCompatibleProvider {
    client: reqwest::Client,
    config_error: Option<String>,
    chat_url: String,
    api_key: String,
    idle_secs: u32,
    retry: RetryPolicy,
    headers: Vec<(String, String)>,
    model_policy: crate::settings::ModelRequestPolicy,
}

impl fmt::Debug for OpenAiCompatibleProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatibleProvider")
            .field("chat_url", &self.chat_url)
            .field("api_key", &crate::settings::mask_api_key(&self.api_key))
            .field("retry", &self.retry)
            .field(
                "headers",
                &self.headers.iter().map(|(k, _)| k).collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl OpenAiCompatibleProvider {
    /// Builds a provider for `api_base` (e.g. `https://api.deepseek.com/v1`).
    pub fn new(api_base: impl Into<String>, api_key: impl Into<String>) -> Result<Self, LlmError> {
        let api_base = api_base.into();
        if api_base.trim().is_empty() {
            return Err(LlmError::Config("api base url is empty".into()));
        }
        let client = reqwest::Client::builder()
            .user_agent(concat!("quench/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| LlmError::Config(format!("failed to build http client: {error}")))?;
        Ok(Self {
            client,
            chat_url: chat_completions_url(&api_base),
            api_key: api_key.into(),
            retry: RetryPolicy::default(),
            headers: Vec::new(),
            idle_secs: crate::config::DEFAULT_MODEL_IDLE_TIMEOUT_SECS,
            config_error: None,
            model_policy: crate::settings::ModelRequestPolicy::default(),
        })
    }

    /// Builder helper: replaces the underlying HTTP client (e.g. to apply a proxy).
    pub fn with_proxy(
        mut self,
        proxy: &crate::config::NetworkProxyConfig,
    ) -> Result<Self, LlmError> {
        if proxy.direct || proxy.enabled {
            self.client = crate::llm::build_http_client(Some(proxy), None)?;
        }
        Ok(self)
    }

    /// Builder helper: attaches extra `(name, value)` request headers.
    pub fn with_headers(mut self, headers: Vec<(String, String)>) -> Self {
        self.headers = headers;
        self
    }

    /// Overrides the retry schedule used for transient request-setup failures.
    pub fn with_retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    /// Resolved chat-completions endpoint.
    pub fn chat_url(&self) -> &str {
        &self.chat_url
    }

    /// Sends the streaming request, retrying transient request-setup failures.
    ///
    /// Only the request send and the response status are retried: once the SSE body
    /// has started streaming, a failure is surfaced instead of replayed.
    async fn send_with_retry(
        &self,
        body: &Value,
        cancel: &CancellationToken,
        sink: &mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<reqwest::Response, LlmError> {
        let mut attempt: u32 = 0;
        loop {
            let mut request = self
                .client
                .post(&self.chat_url)
                .bearer_auth(&self.api_key)
                .header("accept", "text/event-stream");
            // Extra headers come last so a profile can override the defaults above.
            for (name, value) in &self.headers {
                request = request.header(name.as_str(), value.as_str());
            }
            let send = request.json(body).send();

            let exposure = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(LlmError::Cancelled),
                result = super::model_io(self.idle_secs, send) => result?,
            };

            let (delay, reason) = match exposure {
                Ok(response) => {
                    let status = response.status();
                    if status.is_success() {
                        return Ok(response);
                    }
                    let retryable = is_retryable_status(status);
                    if !retryable || attempt >= super::retry_budget(self.retry.max_retries) {
                        let text = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => return Err(LlmError::Cancelled),
                            result = super::model_io(self.idle_secs, response.text()) =>
                                result.ok().and_then(Result::ok).unwrap_or_default(),
                        };
                        let snippet: String = text.chars().take(400).collect();
                        return Err(LlmError::Api(format!(
                            "HTTP {} from {}: {}",
                            status.as_u16(),
                            self.chat_url,
                            snippet.trim()
                        )));
                    }
                    let delay = parse_retry_after(response.headers(), self.retry.max_retry_after)
                        .unwrap_or_else(|| backoff_delay(&self.retry, attempt));
                    (delay, format!("HTTP {}", status.as_u16()))
                }
                Err(error) => {
                    if is_retryable_error(&error)
                        && attempt >= super::retry_budget(self.retry.max_retries)
                    {
                        return Err(LlmError::Http(
                            "transport interrupted: provider request could not be sent".into(),
                        ));
                    }
                    if !is_retryable_error(&error) {
                        return Err(LlmError::Http(error.to_string()));
                    }
                    (
                        backoff_delay(&self.retry, attempt),
                        format!("transport error: {error}"),
                    )
                }
            };

            let _ = sink.send(LlmStreamEvent::Retrying {
                attempt: attempt + 1,
                max_attempts: super::retry_budget(self.retry.max_retries).saturating_add(1),
                delay_ms: delay.as_millis() as u64,
                reason,
            });
            tracing::debug!(
                attempt,
                delay_ms = delay.as_millis(),
                "retrying llm request"
            );
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(LlmError::Cancelled),
                _ = tokio::time::sleep(delay) => {}
            }
            attempt += 1;
        }
    }
}

impl From<&crate::config::AgentConfig> for OpenAiCompatibleProvider {
    fn from(config: &crate::config::AgentConfig) -> Self {
        Self::new(config.api_base.clone(), config.api_key.clone())
            .and_then(|provider| provider.with_proxy(&config.proxy))
            .map(|provider| {
                let mut provider = provider.with_headers(config.headers.clone());
                provider.idle_secs = config.model_idle_timeout_secs;
                provider.model_policy = config.model_request_policy.clone();
                provider
            })
            .unwrap_or_else(|_| Self {
                client: reqwest::Client::new(),
                chat_url: chat_completions_url(&config.api_base),
                idle_secs: config.model_idle_timeout_secs,
                api_key: config.api_key.clone(),
                retry: RetryPolicy::default(),
                headers: config.headers.clone(),
                model_policy: config.model_request_policy.clone(),
                config_error: Some(
                    "HTTP client configuration failed; check the network/proxy settings".into(),
                ),
            })
    }
}

/// Builds the JSON request body for a streaming chat completion.
pub fn build_body(request: &LlmRequest) -> Value {
    let messages: Vec<Value> = request.messages.iter().map(Message::to_openai).collect();
    let mut body = json!({
        "model": request.model,
        "messages": messages,
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    if let Some(limit) = request.max_output_tokens.filter(|tokens| *tokens > 0) {
        body["max_tokens"] = json!(limit);
    }
    if let Some(effort) = request.thinking_level.openai_effort() {
        body["reasoning_effort"] = Value::String(effort.to_string());
    }
    if !request.tools.is_empty() {
        let tools: Vec<Value> = request
            .tools
            .iter()
            .map(|spec| {
                json!({
                    "type": "function",
                    "function": {
                        "name": spec.name,
                        "description": spec.description,
                        "parameters": spec.parameters_schema,
                    },
                })
            })
            .collect();
        body["tools"] = Value::Array(tools);
        body["tool_choice"] = json!("auto");
    }
    body
}

/// The native OpenAI hostname uses the modern completion limit; compatible
/// gateways retain the widely implemented Chat Completions max_tokens spelling.
fn build_provider_body(request: &LlmRequest, chat_url: &str) -> Value {
    let mut body = build_body(request);
    let endpoint = reqwest::Url::parse(chat_url).ok();
    if endpoint
        .as_ref()
        .is_some_and(|url| url.scheme() == "https" && url.host_str() == Some("api.openai.com"))
        && let Some(limit) = body
            .as_object_mut()
            .and_then(|obj| obj.remove("max_tokens"))
    {
        body["max_completion_tokens"] = limit;
    }
    // DeepSeek's first-party Chat API enables thinking by default. Its explicit
    // opt-out is a protocol extension, not valid for arbitrary compatible relays.
    if request.thinking_level == crate::config::ThinkingLevel::Off
        && endpoint.as_ref().is_some_and(|url| {
            url.scheme() == "https"
                && url.host_str() == Some("api.deepseek.com")
                && url.port().is_none()
                && url.username().is_empty()
                && url.password().is_none()
                && matches!(
                    url.path().trim_end_matches('/'),
                    "/chat/completions" | "/v1/chat/completions"
                )
        })
    {
        body["thinking"] = json!({ "type": "disabled" });
    }
    body
}

fn build_provider_body_with_policy(
    request: &LlmRequest,
    chat_url: &str,
    policy: &crate::settings::ModelRequestPolicy,
) -> Value {
    let mut body = build_provider_body(request, chat_url);
    if !policy.sends_reasoning_effort(&request.model)
        && let Some(object) = body.as_object_mut()
    {
        object.remove("reasoning_effort");
    }
    body
}

fn forward(
    sink: &mpsc::UnboundedSender<LlmStreamEvent>,
    event: ParsedEvent,
) -> Result<(), LlmError> {
    match event {
        ParsedEvent::OutputStarted => {
            let _ = sink.send(LlmStreamEvent::OutputStarted);
        }
        ParsedEvent::Text(text) => {
            let _ = sink.send(LlmStreamEvent::TextDelta(text));
        }
        ParsedEvent::Reasoning(reasoning) => {
            let _ = sink.send(LlmStreamEvent::ReasoningDelta(reasoning));
        }
        ParsedEvent::ToolCall(call) => {
            let _ = sink.send(LlmStreamEvent::ToolCall(call));
        }
        ParsedEvent::Usage(usage) => {
            let _ = sink.send(LlmStreamEvent::UsageSnapshot(usage));
        }
        ParsedEvent::Done => {
            let _ = sink.send(LlmStreamEvent::Done);
        }
        ParsedEvent::Error(message) => return Err(LlmError::Api(message)),
    }
    Ok(())
}

/// HTTP statuses worth retrying: throttling, timeouts and server-side faults.
///
/// `409` is included because OpenAI-compatible providers return it for transient
/// container / resource contention, and `529` is the "overloaded" status some
/// gateways use. Everything else (notably `400`, `401`, `403`, `404`, `422`) is a
/// permanent client error and must not be retried.
pub fn is_retryable_status(status: reqwest::StatusCode) -> bool {
    match status.as_u16() {
        408 | 409 | 425 | 429 | 529 => true,
        code => (500..600).contains(&code),
    }
}

/// Transport-level errors worth retrying (never an HTTP status error).
pub(crate) fn is_retryable_error(error: &reqwest::Error) -> bool {
    error.is_timeout() || error.is_connect() || error.is_request() || error.is_body()
}

/// Parses a `Retry-After` header, clamped to `max`.
///
/// Both wire formats are accepted: delay-seconds and an HTTP-date.
pub(crate) fn parse_retry_after(
    headers: &reqwest::header::HeaderMap,
    max: Duration,
) -> Option<Duration> {
    let raw = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    if let Ok(seconds) = raw.parse::<u64>() {
        return Some(Duration::from_secs(seconds).min(max));
    }
    let when = httpdate::parse_http_date(raw).ok()?;
    let wait = when.duration_since(SystemTime::now()).unwrap_or_default();
    Some(wait.min(max))
}

/// Exponential backoff for `attempt` (0-based) with bounded deterministic jitter.
pub(crate) fn backoff_delay(policy: &RetryPolicy, attempt: u32) -> Duration {
    let factor = 1u32.checked_shl(attempt.min(16)).unwrap_or(u32::MAX);
    let base = policy
        .base_delay
        .saturating_mul(factor)
        .min(policy.max_delay);
    let millis = base.as_millis() as u64;
    // +-20% jitter derived from the wall clock: no extra crate, bounded spread.
    let spread = millis / 5;
    let jitter = if spread == 0 {
        0
    } else {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos() as u64 % (spread * 2 + 1))
            .unwrap_or(0)
    };
    let adjusted = millis.saturating_sub(spread).saturating_add(jitter);
    Duration::from_millis(adjusted).min(policy.max_delay)
}

#[async_trait]
impl LlmProvider for OpenAiCompatibleProvider {
    async fn stream(
        &self,
        mut request: LlmRequest,
        cancel: CancellationToken,
        sink: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        if let Some(message) = &self.config_error {
            return Err(LlmError::Config(message.clone()));
        }
        if self.api_key.trim().is_empty() && !is_local_endpoint(&self.chat_url) {
            return Err(LlmError::Config(
                "QUENCH_API_KEY is not set; export it before starting Quench".into(),
            ));
        }
        request.apply_model_policy(&self.model_policy);
        let body = build_provider_body_with_policy(&request, &self.chat_url, &self.model_policy);
        let response = self.send_with_retry(&body, &cancel, &sink).await?;

        let mut stream = response.bytes_stream();
        let mut parser = OpenAiStreamParser::new();
        loop {
            let next = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(LlmError::Cancelled),
                chunk = super::model_io(self.idle_secs, stream.next()) => chunk?,
            };
            match next {
                None => break,
                Some(Err(error)) => return Err(LlmError::Stream(error.to_string())),
                Some(Ok(bytes)) => {
                    for event in parser.push_bytes(&bytes) {
                        forward(&sink, event)?;
                    }
                    if parser.is_done() {
                        return Ok(());
                    }
                }
            }
        }
        for event in parser.finish() {
            forward(&sink, event)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_openai_wire_preserves_each_enabled_effort() {
        use crate::config::ThinkingLevel::{High, Low, Max, Medium, Minimal, Off, XHigh};
        use crate::settings::ModelRequestPolicy;
        let endpoint = "https://relay.example/v1/chat/completions";
        let policy = ModelRequestPolicy::default();
        for (level, wire) in [
            (Minimal, "minimal"),
            (Low, "low"),
            (Medium, "medium"),
            (High, "high"),
            (XHigh, "xhigh"),
            (Max, "max"),
        ] {
            let request =
                LlmRequest::new("fixture", Vec::new(), Vec::new()).with_thinking_level(level);
            let body = build_provider_body_with_policy(&request, endpoint, &policy);
            assert_eq!(body["reasoning_effort"], wire);
            assert!(body.get("thinking").is_none());
        }
        let off = LlmRequest::new("fixture", Vec::new(), Vec::new()).with_thinking_level(Off);
        let body = build_provider_body_with_policy(&off, endpoint, &policy);
        assert!(body.get("reasoning_effort").is_none());
        assert!(body.get("thinking").is_none());
    }

    #[test]
    fn deepseek_off_is_only_sent_to_the_direct_chat_endpoint() {
        use crate::config::ThinkingLevel::{Max, Off};
        let off = LlmRequest::new("fixture", Vec::new(), Vec::new()).with_thinking_level(Off);
        for endpoint in [
            "https://api.deepseek.com/chat/completions",
            "https://api.deepseek.com/v1/chat/completions",
            "https://api.deepseek.com:443/v1/chat/completions",
        ] {
            let body = build_provider_body(&off, endpoint);
            assert_eq!(body["thinking"], json!({"type": "disabled"}), "{endpoint}");
            assert!(body.get("reasoning_effort").is_none());
        }
        for endpoint in [
            "https://relay.example/v1/chat/completions",
            "https://api.deepseek.com.example/v1/chat/completions",
            "https://api.deepseek.com@example.test/v1/chat/completions",
            "http://api.deepseek.com/v1/chat/completions",
            "https://api.deepseek.com:8443/v1/chat/completions",
            "https://api.deepseek.com/custom/v1/chat/completions",
        ] {
            let body = build_provider_body(&off, endpoint);
            assert!(body.get("thinking").is_none(), "{endpoint}");
        }
        let body = build_provider_body(
            &off.with_thinking_level(Max),
            "https://api.deepseek.com/chat/completions",
        );
        assert_eq!(body["reasoning_effort"], "max");
        assert!(body.get("thinking").is_none());
    }

    #[test]
    fn model_override_wire_reasoning_effort_is_independent_of_logical_tier() {
        use crate::config::ThinkingLevel;
        use crate::settings::{ModelRequestPolicy, ProviderModelOverride};
        let policy = ModelRequestPolicy {
            overrides: std::collections::BTreeMap::from([(
                "fixture".into(),
                ProviderModelOverride {
                    supports_reasoning_effort: Some(false),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        let mut request = LlmRequest::new("fixture", vec![Message::user("hi")], Vec::new())
            .with_thinking_level(ThinkingLevel::High);
        request.apply_model_policy(&policy);
        assert_eq!(request.thinking_level, ThinkingLevel::High);
        let body = build_provider_body_with_policy(
            &request,
            "http://127.0.0.1/v1/chat/completions",
            &policy,
        );
        assert!(body.get("reasoning_effort").is_none());
        request.model = "different-exact-model".into();
        let body = build_provider_body_with_policy(
            &request,
            "http://127.0.0.1/v1/chat/completions",
            &policy,
        );
        assert_eq!(body["reasoning_effort"], "high");
        let body = crate::llm::anthropic::build_request_body(
            &request.with_thinking_level(ThinkingLevel::Low),
            4096,
        );
        assert_eq!(body["thinking"]["budget_tokens"], 2048);
    }

    #[test]
    fn model_discovery_openai_caps_are_explicit_and_protocol_appropriate() {
        use crate::config::ThinkingLevel;
        let request = LlmRequest::new("fixture", vec![Message::user("hi")], Vec::new())
            .with_thinking_level(ThinkingLevel::Low);
        let no_cap = build_provider_body(&request, "http://127.0.0.1:9090/v1/chat/completions");
        assert!(no_cap.get("max_tokens").is_none());
        assert!(no_cap.get("max_completion_tokens").is_none());
        let request = request.with_max_output_tokens(Some(1550));
        let mock = build_provider_body(&request, "http://127.0.0.1:9090/v1/chat/completions");
        assert_eq!(mock["max_tokens"], 1550);
        assert_eq!(mock["reasoning_effort"], "low");
        assert!(mock.get("max_completion_tokens").is_none());
        let native = build_provider_body(&request, "https://api.openai.com/v1/chat/completions");
        assert_eq!(native["max_completion_tokens"], 1550);
        assert!(native.get("max_tokens").is_none());
    }
    use quench_tools::ToolSpec;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn spec(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.to_string(),
            description: "test tool".to_string(),
            parameters_schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        }
    }

    #[test]
    fn cumulative_usage_is_merged_once_and_omitted_fields_stay_unknown() {
        let mut parser = OpenAiStreamParser::new();
        for usage in [
            json!(null),
            json!({"prompt_tokens":12,"completion_tokens":1,"prompt_tokens_details":{"cached_tokens":8}}),
            json!({"completion_tokens":4}),
            json!({"completion_tokens":4}),
        ] {
            assert!(
                parser
                    .push_line(&format!("data: {}", json!({"usage":usage})))
                    .is_empty()
            );
        }
        assert_eq!(
            parser.push_line("data: [DONE]"),
            vec![
                ParsedEvent::Usage(ProviderUsage {
                    prompt_tokens: Some(12),
                    completion_tokens: Some(4),
                    cache_read_tokens: Some(8)
                }),
                ParsedEvent::Done,
            ]
        );
        for (raw, expected) in [
            (
                json!({"prompt_tokens":4, "prompt_cache_hit_tokens":0}),
                Some(0),
            ),
            (
                json!({"prompt_tokens":4, "prompt_cache_hit_tokens":3}),
                Some(3),
            ),
            (
                json!({"prompt_tokens":4, "prompt_tokens_details":{"cached_tokens":5}}),
                None,
            ),
            (
                json!({"prompt_tokens":4,"prompt_tokens_details":{"cached_tokens":-1}}),
                None,
            ),
        ] {
            let mut parser = OpenAiStreamParser::new();
            parser.push_line(&format!("data: {}", json!({"usage":raw})));
            assert_eq!(
                parser.push_line("data: [DONE]")[0],
                ParsedEvent::Usage(ProviderUsage {
                    prompt_tokens: Some(4),
                    completion_tokens: None,
                    cache_read_tokens: expected,
                })
            );
        }
        let mut parser = OpenAiStreamParser::new();
        parser.push_line(r#"data: {"usage":{"total_tokens":"n/a","junk":0}}"#);
        assert_eq!(parser.push_line("data: [DONE]"), vec![ParsedEvent::Done]);
    }

    #[test]
    fn assembles_fragmented_tool_calls_and_usage() {
        let mut parser = OpenAiStreamParser::new();
        let first = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",",
            "\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"pa\"}}]}}]}\n"
        );
        let second = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":",
            "{\"arguments\":\"th\\\":\\\"a.txt\\\"}\"}}]}}]}\n",
            "\n"
        );
        let third = "event: ping\n";

        let mut events = parser.push_line(first);
        assert_eq!(
            events,
            vec![ParsedEvent::OutputStarted],
            "the fragment only reports first-output timing, not an executable call"
        );
        events = parser.push_line(second);
        assert!(events.is_empty());
        assert!(parser.push_line(third).is_empty());
        let usage = concat!(
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}],",
            "\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":7}}\n"
        );
        assert!(parser.push_line(usage).is_empty());

        let done = parser.push_line("data: [DONE]\n");
        assert_eq!(done.len(), 3, "one tool call then usage then the sentinel");
        match &done[0] {
            ParsedEvent::ToolCall(call) => {
                assert_eq!(call.id, "call_1");
                assert_eq!(call.name, "read_file");
                assert_eq!(call.arguments, r#"{"path":"a.txt"}"#);
            }
            other => panic!("expected a tool call, got {other:?}"),
        }
        assert_eq!(
            done[1],
            ParsedEvent::Usage(ProviderUsage {
                prompt_tokens: Some(12),
                completion_tokens: Some(7),
                cache_read_tokens: None,
            })
        );
        assert_eq!(done[2], ParsedEvent::Done);
        assert!(parser.is_done());
        assert!(
            parser.push_line("data: [DONE]\n").is_empty(),
            "done is terminal"
        );
        assert!(parser.finish().is_empty());
    }

    #[test]
    fn assembles_two_parallel_tool_calls_in_index_order() {
        let mut parser = OpenAiStreamParser::new();
        parser.push_line(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"b\",\"function\":{\"name\":\"grep_search\",\"arguments\":\"{}\"}},{\"index\":0,\"id\":\"a\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\"}}]}}]}\n",
        );
        parser.push_line(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"}\"}}]}}]}\n",
        );
        let events = parser.push_line("data: [DONE]");
        let calls: Vec<&ToolCall> = events
            .iter()
            .filter_map(|event| match event {
                ParsedEvent::ToolCall(call) => Some(call),
                _ => None,
            })
            .collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments, "{}");
        assert_eq!(calls[1].name, "grep_search");
        assert_eq!(calls[1].id, "b");
    }

    #[test]
    fn streams_text_and_usage_across_split_byte_chunks() {
        let mut parser = OpenAiStreamParser::new();
        let payload = "data: {\"choices\":[{\"delta\":{\"content\":\"héllo\"}}]}\n";
        let (head, tail) = payload.split_at(20);
        assert!(parser.push_bytes(head.as_bytes()).is_empty());
        let mut events = parser.push_bytes(tail.as_bytes());
        assert!(events.contains(&ParsedEvent::Text("héllo".to_string())));

        let second = "data: {\"choices\":[{\"delta\":{\"content\":\" 世界\"}}],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":2}}\n";
        let bytes = second.as_bytes();
        let split = second.find('世').expect("payload contains the character") + 1;
        assert!(
            parser.push_bytes(&bytes[..split]).is_empty(),
            "a chunk ending inside a code point must not emit a lossy line"
        );
        events = parser.push_bytes(&bytes[split..]);
        assert!(events.contains(&ParsedEvent::Text(" 世界".to_string())));
        assert!(
            parser
                .push_line("data: [DONE]")
                .contains(&ParsedEvent::Usage(ProviderUsage {
                    prompt_tokens: Some(1),
                    completion_tokens: Some(2),
                    cache_read_tokens: None,
                }))
        );
    }

    #[test]
    fn eof_without_a_terminal_marker_never_promotes_buffered_arguments_to_calls() {
        let mut parser = OpenAiStreamParser::new();
        parser.push_line(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c0\",\"function\":{\"name\":\"run_command\",\"arguments\":\"{\\\"command\\\":\\\"dir\\\"}\"}}]}}]}\n",
        );
        let events = parser.finish();
        assert!(matches!(events.as_slice(),[ParsedEvent::Error(s)] if s.contains("ended without")));
    }

    #[test]
    fn error_objects_surface_as_parsed_errors() {
        let mut parser = OpenAiStreamParser::new();
        let events = parser.push_line("data: {\"error\":{\"message\":\"rate limited\"}}\n");
        assert_eq!(events, vec![ParsedEvent::Error("rate limited".to_string())]);
        assert!(parser.has_failed());
        assert!(parser.is_done());
    }

    #[test]
    fn malformed_lines_are_ignored() {
        let mut parser = OpenAiStreamParser::new();
        assert!(parser.push_line("data: not-json").is_empty());
        assert!(parser.push_line(": keep-alive comment").is_empty());
        assert!(parser.push_line("event: message").is_empty());
        assert!(!parser.is_done());
    }

    #[test]
    fn chat_url_joining_is_idempotent() {
        assert_eq!(
            chat_completions_url("https://api.openai.com/v1"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            chat_completions_url("https://api.deepseek.com/v1/"),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            chat_completions_url("https://openrouter.ai/api/v1/chat/completions"),
            "https://openrouter.ai/api/v1/chat/completions"
        );
    }

    #[test]
    fn body_requests_streaming_with_usage_and_tools() {
        let request = LlmRequest::new(
            "deepseek-chat",
            vec![Message::system("sys"), Message::user("hi")],
            vec![spec("read_file")],
        );
        let body = build_body(&request);
        assert_eq!(body["model"], json!("deepseek-chat"));
        assert_eq!(body["stream"], json!(true));
        assert_eq!(body["stream_options"]["include_usage"], json!(true));
        assert_eq!(body["tools"][0]["type"], json!("function"));
        assert_eq!(body["tools"][0]["function"]["name"], json!("read_file"));
        assert_eq!(body["tool_choice"], json!("auto"));
        assert_eq!(body["messages"][1]["role"], json!("user"));

        let empty = build_body(&LlmRequest::new("m", vec![Message::user("hi")], Vec::new()));
        assert!(empty.get("tools").is_none());
    }

    #[test]
    fn provider_without_key_fails_before_the_request_is_sent() {
        let provider =
            OpenAiCompatibleProvider::new("https://example.invalid/v1", "").expect("client");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let (tx, _rx) = mpsc::unbounded_channel();
        let request = LlmRequest::new("m", vec![Message::user("hi")], Vec::new());
        let result = runtime.block_on(provider.stream(request, CancellationToken::new(), tx));
        assert!(matches!(result, Err(LlmError::Config(_))));
    }

    #[test]
    fn reasoning_content_deltas_surface_as_parsed_reasoning() {
        let mut parser = OpenAiStreamParser::new();
        let reasoning = "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Let me check the tests\"}}]}\n";
        assert_eq!(
            parser.push_line(reasoning),
            vec![ParsedEvent::Reasoning("Let me check the tests".to_string())]
        );

        let mixed =
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"\",\"content\":\"hi\"}}]}\n";
        assert_eq!(
            parser.push_line(mixed),
            vec![ParsedEvent::Text("hi".to_string())],
            "empty reasoning deltas must not produce events"
        );
    }

    #[test]
    fn json_object_tool_arguments_are_serialized_into_the_arguments_string() {
        let mut parser = OpenAiStreamParser::new();
        let line = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_9\",",
            "\"type\":\"function\",\"function\":{\"name\":\"read_file\",",
            "\"arguments\":{\"path\":\"a.txt\",\"limit\":10}}}]}}]}\n"
        );
        assert!(parser.push_line(line).is_empty());

        let events = parser.push_line("data: [DONE]\n");
        let call = events
            .iter()
            .find_map(|event| match event {
                ParsedEvent::ToolCall(call) => Some(call),
                _ => None,
            })
            .expect("the buffered tool call must be flushed");
        assert_eq!(call.id, "call_9");
        assert_eq!(call.name, "read_file");
        assert_eq!(
            serde_json::from_str::<Value>(&call.arguments).expect("arguments must be valid JSON"),
            json!({"path": "a.txt", "limit": 10})
        );
    }

    /// Minimal HTTP server replaying scripted responses, one per connection.
    struct MockServer {
        base_url: String,
        hits: Arc<AtomicUsize>,
    }

    async fn spawn_server(responses: Vec<(u16, String, String)>) -> MockServer {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let address = listener.local_addr().expect("mock server address");
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&hits);
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let index = counter.fetch_add(1, Ordering::SeqCst);
                let Some((status, headers, body)) = responses.get(index).cloned() else {
                    let _ = socket.shutdown().await;
                    continue;
                };
                let mut buffer = vec![0u8; 8192];
                let _ = socket.read(&mut buffer).await;
                let head = format!(
                    "HTTP/1.1 {status} Scripted\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n",
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(body.as_bytes()).await;
                let _ = socket.flush().await;
                let _ = socket.shutdown().await;
            }
        });
        MockServer {
            base_url: format!("http://{address}/v1"),
            hits,
        }
    }

    /// Server that captures the first request head and answers with a single SSE chunk.
    async fn spawn_header_echo() -> (String, tokio::sync::oneshot::Receiver<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind header echo");
        let address = listener.local_addr().expect("header echo address");
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buffer = vec![0u8; 16384];
            let read = socket.read(&mut buffer).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buffer[..read]).to_string();
            let _ = tx.send(head);
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.flush().await;
            let _ = socket.shutdown().await;
        });
        (format!("http://{address}/v1"), rx)
    }

    #[tokio::test]
    async fn extra_profile_headers_reach_the_wire() {
        let (base_url, captured) = spawn_header_echo().await;
        let provider = OpenAiCompatibleProvider::new(base_url.clone(), "sk-test")
            .expect("provider")
            .with_headers(vec![
                ("x-quench-route".to_string(), "fast".to_string()),
                (
                    "http-referer".to_string(),
                    "https://quench.local".to_string(),
                ),
            ]);
        let request = LlmRequest::new("test-model", vec![Message::user("hi")], Vec::new());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let result = provider.stream(request, cancel, tx).await;
        assert!(result.is_ok(), "stream failed: {result:?}");
        while rx.try_recv().is_ok() {}

        let head = captured.await.expect("captured request head");
        let lower = head.to_ascii_lowercase();
        assert!(
            lower.contains("x-quench-route: fast"),
            "custom header missing from request head:\n{head}"
        );
        assert!(
            lower.contains("http-referer: https://quench.local"),
            "second custom header missing:\n{head}"
        );
        assert!(
            lower.contains("authorization: bearer sk-test"),
            "the bearer token must still be sent:\n{head}"
        );
    }

    fn collect(rx: &mut mpsc::UnboundedReceiver<LlmStreamEvent>) -> Vec<LlmStreamEvent> {
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        events
    }

    #[test]
    fn retries_transient_failures_and_then_streams() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let sse = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            let server = spawn_server(vec![
                (429, "retry-after: 0\r\n".to_string(), "{}".to_string()),
                (503, String::new(), "{}".to_string()),
                (
                    200,
                    "content-type: text/event-stream\r\n".to_string(),
                    sse.to_string(),
                ),
            ])
            .await;
            let provider = OpenAiCompatibleProvider::new(server.base_url.clone(), "sk-test")
                .expect("provider");
            let (tx, mut rx) = mpsc::unbounded_channel();
            let request = LlmRequest::new("m", vec![Message::user("hi")], Vec::new());
            provider
                .stream(request, CancellationToken::new(), tx)
                .await
                .expect("stream must succeed after retries");

            let events = collect(&mut rx);
            let retries: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    LlmStreamEvent::Retrying {
                        attempt,
                        max_attempts,
                        ..
                    } => Some((*attempt, *max_attempts)),
                    _ => None,
                })
                .collect();
            let max_attempts = RetryPolicy::default().max_retries + 1;
            assert_eq!(retries, vec![(1, max_attempts), (2, max_attempts)]);
            let text: String = events
                .iter()
                .filter_map(|event| match event {
                    LlmStreamEvent::TextDelta(delta) => Some(delta.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(text, "ok");
            assert_eq!(server.hits.load(Ordering::SeqCst), 3);
        });
    }

    #[test]
    fn client_errors_are_not_retried() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let server = spawn_server(vec![
                (401, String::new(), "{\"error\":\"nope\"}".to_string()),
                (200, String::new(), "unused".to_string()),
            ])
            .await;
            let provider = OpenAiCompatibleProvider::new(server.base_url.clone(), "sk-test")
                .expect("provider");
            let (tx, _rx) = mpsc::unbounded_channel();
            let request = LlmRequest::new("m", vec![Message::user("hi")], Vec::new());
            let result = provider.stream(request, CancellationToken::new(), tx).await;
            assert!(matches!(result, Err(LlmError::Api(_))), "got {result:?}");
            assert_eq!(server.hits.load(Ordering::SeqCst), 1, "401 must not retry");
        });
    }

    #[test]
    fn retry_sleep_is_cancellable() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let server = spawn_server(vec![(
                429,
                "retry-after: 30\r\n".to_string(),
                "{}".to_string(),
            )])
            .await;
            let provider = OpenAiCompatibleProvider::new(server.base_url.clone(), "sk-test")
                .expect("provider");
            let (tx, _rx) = mpsc::unbounded_channel();
            let cancel = CancellationToken::new();
            let request = LlmRequest::new("m", vec![Message::user("hi")], Vec::new());
            let task_cancel = cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                task_cancel.cancel();
            });
            let started = std::time::Instant::now();
            let result = provider.stream(request, cancel, tx).await;
            assert!(matches!(result, Err(LlmError::Cancelled)), "got {result:?}");
            assert!(
                started.elapsed() < Duration::from_millis(500),
                "cancellation must interrupt the backoff sleep"
            );
        });
    }

    #[test]
    fn retryable_statuses_cover_transient_conditions_only() {
        for code in [408, 409, 425, 429, 529, 500, 502, 503, 504] {
            let status = reqwest::StatusCode::from_u16(code).expect("status");
            assert!(is_retryable_status(status), "{code} must be retried");
        }
        for code in [400, 401, 403, 404, 422] {
            let status = reqwest::StatusCode::from_u16(code).expect("status");
            assert!(!is_retryable_status(status), "{code} must not be retried");
        }
    }

    #[test]
    fn retry_after_accepts_seconds_and_http_dates() {
        let ceiling = Duration::from_secs(30);

        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(reqwest::header::RETRY_AFTER, "5".parse().expect("value"));
        assert_eq!(
            parse_retry_after(&headers, ceiling),
            Some(Duration::from_secs(5))
        );

        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(reqwest::header::RETRY_AFTER, "900".parse().expect("value"));
        assert_eq!(
            parse_retry_after(&headers, ceiling),
            Some(ceiling),
            "a long delay must clamp to the ceiling"
        );

        // An HTTP-date in the future: gateways such as Azure send this form.
        let soon = SystemTime::now() + Duration::from_secs(60);
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::RETRY_AFTER,
            httpdate::fmt_http_date(soon).parse().expect("value"),
        );
        let parsed =
            parse_retry_after(&headers, Duration::from_secs(3600)).expect("a date must parse");
        assert!(
            parsed >= Duration::from_secs(30) && parsed <= Duration::from_secs(60),
            "unexpected wait {parsed:?}"
        );

        // A date in the past means `retry immediately`, not `never retry`.
        let past = SystemTime::now() - Duration::from_secs(60);
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::RETRY_AFTER,
            httpdate::fmt_http_date(past).parse().expect("value"),
        );
        assert_eq!(parse_retry_after(&headers, ceiling), Some(Duration::ZERO));

        assert_eq!(
            parse_retry_after(&reqwest::header::HeaderMap::new(), ceiling),
            None
        );
    }

    #[tokio::test]
    async fn reported_progress_is_delivered_before_a_paused_loopback_stream_finishes() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (resume, gate) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 8192];
            let _ = socket.read(&mut buf).await.unwrap();
            socket.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n").await.unwrap();
            let frame = |delta| format!("data: {}\n\n", json!({"choices":[{"delta":delta}]}));
            socket
                .write_all(frame(json!({"reasoning_content":"fixture progress"})).as_bytes())
                .await
                .unwrap();
            socket.flush().await.unwrap();
            gate.await.unwrap(); // do not finish or emit a second token until the client asks
            socket
                .write_all(frame(json!({"content":"fixture answer"})).as_bytes())
                .await
                .unwrap();
            socket.write_all(b"data: [DONE]\n\n").await.unwrap();
            socket.shutdown().await.unwrap();
        });
        let provider = OpenAiCompatibleProvider::new(format!("http://{address}/v1"), "").unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let generation = tokio::spawn(async move {
            provider
                .stream(
                    LlmRequest::new("fixture", vec![Message::user("fixture")], vec![]),
                    CancellationToken::new(),
                    tx,
                )
                .await
                .unwrap();
        });
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .unwrap(),
            Some(LlmStreamEvent::ReasoningDelta("fixture progress".into()))
        );
        assert!(!generation.is_finished());
        assert!(
            rx.try_recv().is_err(),
            "no artificial events during a provider pause"
        );
        resume.send(()).unwrap();
        assert_eq!(
            rx.recv().await,
            Some(LlmStreamEvent::TextDelta("fixture answer".into()))
        );
        assert_eq!(rx.recv().await, Some(LlmStreamEvent::Done));
        generation.await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_stream_is_aborted_by_the_idle_watchdog() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let address = listener.local_addr().expect("mock server address");
        tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buffer = vec![0u8; 8192];
            let _ = socket.read(&mut buffer).await;
            let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n";
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.flush().await;
            // Hold the connection open and never send a body chunk: without the
            // watchdog the client would wait forever on a half-open gateway.
            std::future::pending::<()>().await;
        });
        let provider = OpenAiCompatibleProvider::new(format!("http://{address}/v1"), "sk-test")
            .expect("provider");
        let (tx, _rx) = mpsc::unbounded_channel();
        let request = LlmRequest::new("m", vec![Message::user("hi")], Vec::new());
        let error = provider
            .stream(request, CancellationToken::new(), tx)
            .await
            .expect_err("a silent provider must not hang forever");
        match error {
            LlmError::Stream(message) => {
                assert!(message.contains("nothing"), "unexpected message: {message}");
                assert!(
                    message.contains(&STREAM_IDLE_TIMEOUT.as_secs().to_string()),
                    "the message must name the timeout: {message}"
                );
            }
            other => panic!("expected a stream error, got {other:?}"),
        }
    }
}
