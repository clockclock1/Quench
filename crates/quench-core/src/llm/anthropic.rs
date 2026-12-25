//! Anthropic Messages API streaming client (`POST {base}/messages`).
//!
//! The Messages wire format differs from OpenAI's chat completions in ways that matter for
//! multi-turn tool use:
//!
//! * the system prompt is a single top-level `system` string instead of a message;
//! * `tool_use` / `tool_result` blocks live inside a message's `content` array;
//! * two adjacent messages with the same role are rejected, they must be coalesced;
//! * usage arrives in pieces (`message_start` + `message_delta`) instead of one trailer.

use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{ProviderUsage, token};
use crate::conversation::{Message, Role, ToolCall};
use crate::error::LlmError;
use crate::llm::openai::{RetryPolicy, is_local_endpoint, is_retryable_status};
use crate::llm::{LlmProvider, LlmRequest, LlmStreamEvent};

/// Value of the mandatory `anthropic-version` header.
const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Joins a base URL with the Messages path, tolerating a trailing slash or a full endpoint.
///
/// `https://api.anthropic.com/v1` → `https://api.anthropic.com/v1/messages`.
pub fn messages_url(api_base: &str) -> String {
    let trimmed = api_base.trim().trim_end_matches('/');
    if trimmed.ends_with("/messages") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/messages")
    }
}

/// Outcome of feeding one SSE line (or byte chunk) into [`AnthropicStreamParser`].
#[derive(Debug, Clone, PartialEq)]
pub enum AnthropicEvent {
    /// First streamed tool argument fragment; never an executable tool call.
    OutputStarted,
    /// Assistant text delta (`text_delta`).
    Text(String),
    /// Hidden reasoning delta (`thinking_delta`).
    Reasoning(String),
    /// Fully assembled `tool_use` block, emitted after a successful terminal message.
    ToolCall(ToolCall),
    /// Final normalized token accounting, emitted immediately before termination.
    Usage(ProviderUsage),
    /// Explicit max_tokens stop; no tool from the response may execute.
    OutputLimit,
    /// Explicit provider refusal.
    ContentFiltered,
    /// The server reported an `error` event.
    Error(String),
    /// The `message_stop` event, or the end of an unterminated stream.
    Done,
}

#[derive(Debug, Default)]
struct ToolUseBuilder {
    id: String,
    name: String,
    /// Concatenation of every `input_json_delta.partial_json` fragment.
    json: String,
    /// `input` seen on `content_block_start`, used when the block had no deltas.
    initial: Option<String>,
}

impl ToolUseBuilder {
    fn into_call(self, index: u64) -> Option<ToolCall> {
        let name = self.name.trim();
        if name.is_empty() {
            return None;
        }
        let raw_arguments = if self.json.trim().is_empty() {
            self.initial.unwrap_or_else(|| "{}".to_string())
        } else {
            self.json.trim().to_string()
        };
        let arguments = super::normalize_tool_arguments(&raw_arguments);
        let id = self.id.trim();
        let id = if id.is_empty() {
            format!("toolu_{index}")
        } else {
            id.to_string()
        };
        Some(ToolCall::new(id, name, arguments))
    }
}

/// Incremental decoder for Anthropic `text/event-stream` Messages responses.
///
/// Text and reasoning deltas are emitted as soon as they arrive; `tool_use` blocks are
/// buffered per content-block `index`. Closed blocks are held until a
/// successful `message_stop` so a later max_tokens/refusal cannot release calls.
#[derive(Debug, Default)]
pub struct AnthropicStreamParser {
    pending: Vec<u8>,
    /// One entry per content-block index; `Some` marks a `tool_use` block.
    blocks: BTreeMap<u64, Option<ToolUseBuilder>>,
    /// Complete calls in the order their blocks closed; not executable yet.
    completed_calls: Vec<ToolCall>,
    input: Option<u32>,
    cache_creation: Option<u32>,
    usage: ProviderUsage,
    output_started: bool,
    output_limited: bool,
    filtered: bool,
    done: bool,
    failed: bool,
}

impl AnthropicStreamParser {
    /// Creates an empty parser.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether a `message_stop` (or an error) already terminated the stream.
    pub fn is_done(&self) -> bool {
        self.done
    }

    /// Whether the server reported an `error` event.
    pub fn has_failed(&self) -> bool {
        self.failed
    }

    /// Feeds raw bytes, buffering incomplete lines.
    pub fn push_bytes(&mut self, bytes: &[u8]) -> Vec<AnthropicEvent> {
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
    ///
    /// `event:` lines are ignored: the Anthropic payload repeats the event name in its `type`
    /// field, so the decoder only needs the `data:` payloads.
    pub fn push_line(&mut self, line: &str) -> Vec<AnthropicEvent> {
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
        if data.is_empty() || data == "[DONE]" || super::is_ignorable_sse_noise(data) {
            return events;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(data) else {
            let preview: String = data.chars().take(120).collect();
            tracing::warn!(preview = %preview, "ignoring malformed Anthropic SSE data frame");
            return events;
        };
        if super::is_ignorable_sse_json(&chunk) {
            return events;
        }
        self.absorb(&chunk, &mut events);
        events
    }

    /// On EOF preserve an explicitly known incomplete cause; otherwise report interruption.
    /// Never finalize buffered tool calls without a successful message_stop.
    pub fn finish(&mut self) -> Vec<AnthropicEvent> {
        let mut events = Vec::new();
        if !self.pending.is_empty() {
            let raw = std::mem::take(&mut self.pending);
            events.extend(self.push_line(&String::from_utf8_lossy(&raw)));
        }
        if self.done {
            return events;
        }
        if self.filtered || self.output_limited {
            // The provider already disclosed an explicit terminal reason. This
            // path only emits the error/usage and discards all buffered calls.
            self.terminate(&mut events);
            return events;
        }
        self.done = true;
        self.failed = true;
        if let Some(usage) = self.usage.reported() {
            events.push(AnthropicEvent::Usage(usage));
        }
        events.push(AnthropicEvent::Error(
            "Anthropic stream ended without message_stop".into(),
        ));
        events
    }

    fn absorb(&mut self, chunk: &Value, events: &mut Vec<AnthropicEvent>) {
        let kind = chunk
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "message_start" => {
                if let Some(usage) = chunk
                    .get("message")
                    .and_then(|message| message.get("usage"))
                {
                    self.absorb_usage(usage);
                }
            }
            "content_block_start" => {
                let index = block_index(chunk);
                let block = chunk.get("content_block");
                let tool = block
                    .filter(|block| is_block(block, "tool_use"))
                    .map(|block| ToolUseBuilder {
                        id: block
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        name: block
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        json: String::new(),
                        // A block that never streams deltas carries its whole input up front.
                        initial: block
                            .get("input")
                            .filter(|input| {
                                input.as_object().is_some_and(|object| !object.is_empty())
                            })
                            .map(Value::to_string),
                    });
                self.blocks.insert(index, tool);
            }
            "content_block_delta" => {
                let Some(delta) = chunk.get("delta") else {
                    return;
                };
                match delta
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                {
                    "text_delta" => {
                        if let Some(text) = delta.get("text").and_then(Value::as_str) {
                            if !text.is_empty() {
                                self.output_started = true;
                                events.push(AnthropicEvent::Text(text.to_string()));
                            }
                        }
                    }
                    "thinking_delta" => {
                        if let Some(thinking) = delta.get("thinking").and_then(Value::as_str) {
                            if !thinking.is_empty() {
                                self.output_started = true;
                                events.push(AnthropicEvent::Reasoning(thinking.to_string()));
                            }
                        }
                    }
                    "input_json_delta" => {
                        if let Some(partial) = delta.get("partial_json").and_then(Value::as_str) {
                            let index = block_index(chunk);
                            if let Some(Some(tool)) = self.blocks.get_mut(&index) {
                                if !self.output_started && !partial.is_empty() {
                                    self.output_started = true;
                                    events.push(AnthropicEvent::OutputStarted);
                                }
                                tool.json.push_str(partial);
                            }
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let index = block_index(chunk);
                if let Some(Some(tool)) = self.blocks.remove(&index) {
                    if let Some(call) = tool.into_call(index) {
                        self.completed_calls.push(call);
                    }
                }
            }
            "message_delta" => {
                let reason = chunk.pointer("/delta/stop_reason").and_then(Value::as_str);
                self.output_limited |= reason == Some("max_tokens");
                self.filtered |= reason == Some("refusal");
                if let Some(usage) = chunk.get("usage").filter(|usage| !usage.is_null()) {
                    self.absorb_usage(usage);
                }
            }
            "message_stop" => self.terminate(events),
            "error" => {
                let message =
                    crate::error::wire_error(&chunk["error"], "Anthropic stream error", true);
                self.failed = true;
                self.done = true;
                events.push(AnthropicEvent::Error(message));
            }
            _ => {}
        }
    }

    fn absorb_usage(&mut self, usage: &Value) {
        // Anthropic input_tokens excludes *both* cache reads and cache writes.
        // The fields in message_delta are cumulative and may update just output.
        self.input = token(usage, "input_tokens").or(self.input);
        self.cache_creation = token(usage, "cache_creation_input_tokens").or(self.cache_creation);
        self.usage.cache_read_tokens =
            token(usage, "cache_read_input_tokens").or(self.usage.cache_read_tokens);
        self.usage.completion_tokens =
            token(usage, "output_tokens").or(self.usage.completion_tokens);
        self.usage.prompt_tokens = self.input.and_then(|input| {
            input
                .checked_add(self.cache_creation.unwrap_or(0))?
                .checked_add(self.usage.cache_read_tokens.unwrap_or(0))
        });
    }

    /// Flushes open blocks only after a non-truncated terminal response.
    fn terminate(&mut self, events: &mut Vec<AnthropicEvent>) {
        if self.filtered || self.output_limited {
            self.blocks.clear();
            self.completed_calls.clear();
            self.failed = true;
            self.done = true;
            if let Some(usage) = self.usage.reported() {
                events.push(AnthropicEvent::Usage(usage));
            }
            events.push(if self.filtered {
                AnthropicEvent::ContentFiltered
            } else {
                AnthropicEvent::OutputLimit
            });
            return;
        }
        for call in std::mem::take(&mut self.completed_calls) {
            events.push(AnthropicEvent::ToolCall(call));
        }
        let open = std::mem::take(&mut self.blocks);
        for (index, block) in open {
            if let Some(tool) = block {
                if let Some(call) = tool.into_call(index) {
                    events.push(AnthropicEvent::ToolCall(call));
                }
            }
        }
        if let Some(usage) = self.usage.reported() {
            events.push(AnthropicEvent::Usage(usage));
        }
        self.done = true;
        events.push(AnthropicEvent::Done);
    }
}

fn block_index(chunk: &Value) -> u64 {
    chunk.get("index").and_then(Value::as_u64).unwrap_or(0)
}

fn is_block(block: &Value, kind: &str) -> bool {
    block.get("type").and_then(Value::as_str) == Some(kind)
}

/// Returns `true` when `block` is a `tool_result` block.
fn is_tool_result(block: &Value) -> bool {
    is_block(block, "tool_result")
}

/// Messages client for the Anthropic Messages API.
///
/// `Debug` masks the API key so providers can be logged safely.
#[derive(Clone)]
pub struct AnthropicProvider {
    client: reqwest::Client,
    config_error: Option<String>,
    messages_url: String,
    api_key: String,
    max_tokens: u32,
    catalog_max_tokens: bool,
    model_policy: crate::settings::ModelRequestPolicy,
    headers: Vec<(String, String)>,
    idle_secs: u32,
    retry: RetryPolicy,
}

impl fmt::Debug for AnthropicProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnthropicProvider")
            .field("messages_url", &self.messages_url)
            .field("api_key", &crate::settings::mask_api_key(&self.api_key))
            .field("max_tokens", &self.max_tokens)
            .field("retry", &self.retry)
            .field(
                "headers",
                &self.headers.iter().map(|(k, _)| k).collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl AnthropicProvider {
    /// Builds a provider for `api_base` (e.g. `https://api.anthropic.com/v1`).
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
            messages_url: messages_url(&api_base),
            api_key: api_key.into(),
            max_tokens: crate::models::DEFAULT_CAPABILITIES.max_output_tokens,
            catalog_max_tokens: false,
            idle_secs: crate::config::DEFAULT_MODEL_IDLE_TIMEOUT_SECS,
            model_policy: crate::settings::ModelRequestPolicy::default(),
            headers: Vec::new(),
            config_error: None,
            retry: RetryPolicy::default(),
        })
    }

    /// Builder helper: applies an optional outbound proxy to the HTTP client.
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

    /// Overrides the `max_tokens` sent with every request.
    ///
    /// `0` is rejected by the API, so the value is clamped to at least one token.
    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = max_tokens.max(1);
        self.catalog_max_tokens = false;
        self
    }

    /// Resolved Messages endpoint.
    pub fn messages_url(&self) -> &str {
        &self.messages_url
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
        let payload = body.to_string();
        let mut attempt: u32 = 0;
        loop {
            if cancel.is_cancelled() {
                return Err(LlmError::Cancelled);
            }
            let mut request = super::apply_client_headers(
                self.client
                    .post(&self.messages_url)
                    .header("x-api-key", self.api_key.as_str())
                    .header("anthropic-version", ANTHROPIC_VERSION)
                    // The body is pre-serialised so `content-type` is set exactly once.
                    .header("content-type", "application/json")
                    .header("accept", "text/event-stream"),
            );
            // Extra headers come last so a profile can override the defaults above.
            for (name, value) in &self.headers {
                request = request.header(name.as_str(), value.as_str());
            }
            let send = request.body(payload.clone()).send();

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
                    if !is_retryable_status(status)
                        || attempt >= super::retry_budget(self.retry.max_retries)
                    {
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
                            self.messages_url,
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
                "retrying anthropic request"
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

impl From<&crate::config::AgentConfig> for AnthropicProvider {
    fn from(config: &crate::config::AgentConfig) -> Self {
        match Self::new(config.api_base.clone(), config.api_key.clone())
            .and_then(|provider| provider.with_proxy(&config.proxy))
        {
            Ok(provider) => {
                let mut provider = provider.with_headers(config.headers.clone());
                provider.catalog_max_tokens = true;
                provider.idle_secs = config.model_idle_timeout_secs;
                provider.model_policy = config.model_request_policy.clone();
                provider
            }
            Err(_) => Self {
                client: reqwest::Client::new(),
                messages_url: messages_url(&config.api_base),
                api_key: config.api_key.clone(),
                max_tokens: crate::models::DEFAULT_CAPABILITIES.max_output_tokens,
                catalog_max_tokens: true,
                idle_secs: config.model_idle_timeout_secs,
                model_policy: config.model_request_policy.clone(),
                headers: config.headers.clone(),
                config_error: Some(
                    "HTTP client configuration failed; check the network/proxy settings".into(),
                ),
                retry: RetryPolicy::default(),
            },
        }
    }
}

/// Builds the JSON request body for a streaming Messages call.
///
/// The whole transcript is folded into a top-level `system` string plus a `messages` array
/// whose entries alternate between `user` and `assistant`.
pub fn build_request_body(request: &LlmRequest, max_tokens: u32) -> Value {
    const MIN_THINKING_TOKENS: u32 = 1_024;
    const PREFERRED_REPLY_ROOM: u32 = 1_024;
    let effective_max_tokens = request
        .max_output_tokens
        .filter(|tokens| *tokens > 0)
        .unwrap_or(max_tokens.max(1));
    // This is manual Extended Thinking for Messages providers that accept it,
    // not adaptive effort. Never raise the configured/model output ceiling.
    // Leave room for the answer; with a tiny ceiling keep a valid minimal budget
    // only if at least one response token fits.
    let reply_room = effective_max_tokens
        .saturating_sub(MIN_THINKING_TOKENS)
        .clamp(1, PREFERRED_REPLY_ROOM);
    let budget_ceiling = effective_max_tokens.saturating_sub(reply_room);
    let thinking_budget = request
        .thinking_level
        .anthropic_budget_tokens()
        .map(|budget| budget.min(budget_ceiling))
        .filter(|budget| *budget >= MIN_THINKING_TOKENS);
    let mut body = json!({
        "model": request.model,
        "max_tokens": effective_max_tokens,
        "stream": true,
        "messages": convert_messages(&request.messages),
    });
    if let Some(budget) = thinking_budget {
        body["thinking"] = json!({
            "type": "enabled",
            "budget_tokens": budget,
        });
    }
    let system = system_prompt(&request.messages);
    if !system.is_empty() {
        body["system"] = Value::String(system);
    }
    if !request.tools.is_empty() {
        // Anthropic uses a flat `{name, description, input_schema}` shape, not OpenAI's
        // `{type: "function", function: {...}}` envelope.
        let tools: Vec<Value> = request
            .tools
            .iter()
            .map(|spec| {
                json!({
                    "name": spec.name,
                    "description": spec.description,
                    "input_schema": spec.parameters_schema,
                })
            })
            .collect();
        body["tools"] = Value::Array(tools);
    }
    body
}

/// Concatenation of every system message, joined by a blank line.
fn system_prompt(messages: &[Message]) -> String {
    let parts: Vec<&str> = messages
        .iter()
        .filter(|message| message.role == Role::System)
        .map(|message| message.content.trim())
        .filter(|content| !content.is_empty())
        .collect();
    parts.join("\n\n")
}

/// Projects the transcript into `[{role, content: [blocks]}]`, merging adjacent same-role turns.
fn convert_messages(messages: &[Message]) -> Vec<Value> {
    let mut turns: Vec<(&'static str, Vec<Value>)> = Vec::new();
    for message in messages {
        let (role, blocks) = match message.role {
            Role::System => continue,
            Role::User => ("user", user_blocks(message)),
            Role::Assistant => ("assistant", assistant_blocks(message)),
            // A tool result always travels as a user turn holding a `tool_result` block.
            Role::Tool => ("user", tool_result_blocks(message)),
        };
        if blocks.is_empty() {
            // The API rejects empty content arrays, so an empty message is dropped instead.
            continue;
        }
        if let Some((last_role, last_blocks)) = turns.last_mut() {
            if *last_role == role {
                merge_blocks(role, last_blocks, blocks);
                continue;
            }
        }
        turns.push((role, blocks));
    }
    turns
        .into_iter()
        .map(|(role, content)| json!({ "role": role, "content": content }))
        .collect()
}

/// Appends `incoming` blocks to a merged turn.
///
/// Anthropic requires `tool_result` blocks to open the user turn, so results are moved in
/// front of a text preamble instead of being appended after it.
fn merge_blocks(role: &str, existing: &mut Vec<Value>, incoming: Vec<Value>) {
    let results_lead = role == "user"
        && incoming.iter().all(is_tool_result)
        && existing.iter().any(|block| !is_tool_result(block));
    if results_lead {
        let tail = std::mem::replace(existing, incoming);
        existing.extend(tail);
    } else {
        existing.extend(incoming);
    }
}

fn user_blocks(message: &Message) -> Vec<Value> {
    let mut blocks = Vec::new();
    if !message.content.is_empty() {
        blocks.push(json!({ "type": "text", "text": message.content }));
    }
    for image in &message.images {
        if let Some(block) = image_block(image) {
            blocks.push(block);
        }
    }
    blocks
}

/// Converts a `data:` URL into an Anthropic base64 image block, ignoring other URL forms.
fn image_block(url: &str) -> Option<Value> {
    let rest = url.trim().strip_prefix("data:")?;
    let (media_type, payload) = rest.split_once(";base64,")?;
    if media_type.is_empty() || payload.is_empty() {
        return None;
    }
    Some(json!({
        "type": "image",
        "source": { "type": "base64", "media_type": media_type, "data": payload },
    }))
}

fn assistant_blocks(message: &Message) -> Vec<Value> {
    let mut blocks = Vec::new();
    if !message.content.is_empty() {
        blocks.push(json!({ "type": "text", "text": message.content }));
    }
    // Hidden reasoning (`reasoning_content`) is dropped: Anthropic thinking blocks need a
    // signature that only the provider can issue, so they cannot be replayed.
    for call in &message.tool_calls {
        blocks.push(json!({
            "type": "tool_use",
            "id": call.id,
            "name": call.name,
            "input": tool_input(&call.arguments),
        }));
    }
    blocks
}

/// Parses a tool-call argument string into a JSON object, falling back to `{}`.
fn tool_input(arguments: &str) -> Value {
    match serde_json::from_str::<Value>(arguments) {
        Ok(value) if value.is_object() => value,
        _ => json!({}),
    }
}

fn tool_result_blocks(message: &Message) -> Vec<Value> {
    let Some(id) = message.tool_call_id.as_deref().filter(|id| !id.is_empty()) else {
        return Vec::new();
    };
    let content = if message.images.is_empty() {
        json!(message.content)
    } else {
        let mut blocks = vec![json!({"type":"text","text":message.content})];
        blocks.extend(message.images.iter().filter_map(|image| image_block(image)));
        json!(blocks)
    };
    vec![json!({
        "type": "tool_result",
        "tool_use_id": id,
        "content": content,
    })]
}

fn forward(
    sink: &mpsc::UnboundedSender<LlmStreamEvent>,
    event: AnthropicEvent,
) -> Result<(), LlmError> {
    match event {
        AnthropicEvent::OutputStarted => {
            let _ = sink.send(LlmStreamEvent::OutputStarted);
        }
        AnthropicEvent::Text(text) => {
            let _ = sink.send(LlmStreamEvent::TextDelta(text));
        }
        AnthropicEvent::Reasoning(reasoning) => {
            let _ = sink.send(LlmStreamEvent::ReasoningDelta(reasoning));
        }
        AnthropicEvent::ToolCall(call) => {
            if !serde_json::from_str::<Value>(&call.arguments).is_ok_and(|v| v.is_object()) {
                return Err(LlmError::Api(
                    "Provider returned an invalid tool call; no tool was run".into(),
                ));
            }
            let _ = sink.send(LlmStreamEvent::ToolCall(call));
        }
        AnthropicEvent::Usage(usage) => {
            let _ = sink.send(LlmStreamEvent::UsageSnapshot(usage));
        }
        AnthropicEvent::Done => {
            let _ = sink.send(LlmStreamEvent::Done);
        }
        AnthropicEvent::OutputLimit => return Err(LlmError::OutputLimit),
        AnthropicEvent::ContentFiltered => return Err(LlmError::ContentFiltered),
        AnthropicEvent::Error(message) => return Err(LlmError::Api(message)),
    }
    Ok(())
}

/// Transport-level errors worth retrying (never an HTTP status error).
///
/// `openai.rs` keeps the equivalent helpers private, so this module carries its own copy
/// instead of widening that module's public surface.
fn is_retryable_error(error: &reqwest::Error) -> bool {
    error.is_timeout() || error.is_connect() || error.is_request() || error.is_body()
}

/// Parses a `Retry-After` header, clamped to `max`.
///
/// Both wire formats are accepted: delay-seconds and an HTTP-date. Duplicated from
/// `openai.rs`, whose version is private.
fn parse_retry_after(headers: &reqwest::header::HeaderMap, max: Duration) -> Option<Duration> {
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
///
/// Duplicated from `openai.rs`, whose version is private.
fn backoff_delay(policy: &RetryPolicy, attempt: u32) -> Duration {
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
impl LlmProvider for AnthropicProvider {
    async fn stream(
        &self,
        mut request: LlmRequest,
        cancel: CancellationToken,
        sink: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        if let Some(message) = &self.config_error {
            return Err(LlmError::Config(message.clone()));
        }
        if self.api_key.trim().is_empty() && !is_local_endpoint(&self.messages_url) {
            return Err(LlmError::Config(
                "QUENCH_API_KEY is not set; export it before starting Quench".into(),
            ));
        }
        request.apply_model_policy(&self.model_policy);
        let default_max_tokens = if self.catalog_max_tokens {
            crate::models::resolve(&request.model).max_output_tokens
        } else {
            self.max_tokens
        };
        let body = build_request_body(&request, default_max_tokens);
        let response = self.send_with_retry(&body, &cancel, &sink).await?;

        let mut stream = response.bytes_stream();
        let mut parser = AnthropicStreamParser::new();
        loop {
            if cancel.is_cancelled() {
                return Err(LlmError::Cancelled);
            }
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
    fn native_screenshot_is_a_tool_result_image_not_a_user_message() {
        let call = crate::ToolCall::new("shot", "browser_screenshot", "{}");
        let mut result = crate::Message::tool(&call, "saved screenshot");
        result.images.push("data:image/png;base64,YQ==".into());
        let blocks = tool_result_blocks(&result);
        assert_eq!(blocks[0]["type"], "tool_result");
        assert_eq!(blocks[0]["tool_use_id"], "shot");
        assert_eq!(blocks[0]["content"][1]["type"], "image");
        assert_eq!(blocks[0]["content"][1]["source"]["data"], "YQ==");
    }

    #[test]
    fn usage_distinguishes_cache_creation_from_reads_across_partial_snapshots() {
        let mut parser = AnthropicStreamParser::new();
        parser.push_line(r#"data: {"type":"message_start","message":{"usage":{"input_tokens":5,"cache_creation_input_tokens":3,"cache_read_input_tokens":8,"output_tokens":1}}}"#);
        for _ in 0..2 {
            parser.push_line(r#"data: {"type":"message_delta","usage":{"output_tokens":4}}"#);
        }
        assert_eq!(
            parser.push_line(r#"data: {"type":"message_stop"}"#),
            vec![
                AnthropicEvent::Usage(ProviderUsage {
                    prompt_tokens: Some(16),
                    completion_tokens: Some(4),
                    cache_read_tokens: Some(8),
                }),
                AnthropicEvent::Done
            ]
        );
        let mut unknown = AnthropicStreamParser::new();
        unknown.push_line(r#"data: {"type":"message_start","message":{"usage":{}}}"#);
        assert_eq!(
            unknown.push_line(r#"data: {"type":"message_stop"}"#),
            vec![AnthropicEvent::Done]
        );
    }

    #[test]
    fn explicit_max_tokens_stop_never_finishes_normally_or_flushes_open_tool() {
        for (with_tool, closed) in [(false, false), (true, false), (true, true)] {
            let mut parser = AnthropicStreamParser::new();
            if with_tool {
                parser.push_line(r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call_a","name":"read_file","input":{}}}"#);
                if closed {
                    assert!(
                        parser
                            .push_line(r#"data: {"type":"content_block_stop","index":0}"#)
                            .is_empty(),
                        "closed tool waits for terminal stop reason"
                    );
                } else {
                    parser.push_line(r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{"}}"#);
                }
            } else {
                parser.push_line(r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"thinking"}}"#);
            }
            assert!(parser.push_line(r#"data: {"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":8}}"#).is_empty());
            let events = parser.push_line(r#"data: {"type":"message_stop"}"#);
            assert!(parser.has_failed());
            assert!(parser.is_done());
            assert!(matches!(events.first(), Some(AnthropicEvent::Usage(_))));
            assert_eq!(events.last().cloned(), Some(AnthropicEvent::OutputLimit));
            assert!(
                !events.iter().any(|event| matches!(
                    event,
                    AnthropicEvent::ToolCall(_) | AnthropicEvent::Done
                ))
            );
            let (sink, mut rx) = mpsc::unbounded_channel();
            let mut result = Ok(());
            for event in events {
                result = forward(&sink, event);
            }
            assert!(matches!(result, Err(LlmError::OutputLimit)));
            assert!(matches!(
                rx.try_recv(),
                Ok(LlmStreamEvent::UsageSnapshot(_))
            ));
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn eof_preserves_known_limit_and_never_releases_closed_tool_blocks() {
        let mut parser = AnthropicStreamParser::new();
        parser.push_line(r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call_a","name":"read_file","input":{"path":"fixture"}}}"#);
        assert!(
            parser
                .push_line(r#"data: {"type":"content_block_stop","index":0}"#)
                .is_empty()
        );
        let events = parser.finish();
        assert!(matches!(events.as_slice(), [AnthropicEvent::Error(_)]));
        assert!(parser.has_failed());
        assert!(
            parser
                .push_line(r#"data: {"type":"message_stop"}"#)
                .is_empty()
        );

        let mut parser = AnthropicStreamParser::new();
        parser.push_line(r#"data: {"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":8}}"#);
        let events = parser.finish();
        assert!(matches!(
            events.as_slice(),
            [AnthropicEvent::Usage(_), AnthropicEvent::OutputLimit]
        ));
        assert!(parser.has_failed());
        assert!(parser.finish().is_empty());
    }

    #[test]
    fn model_discovery_anthropic_reasoning_never_expands_explicit_output_ceiling() {
        use crate::config::ThinkingLevel;
        let request = LlmRequest::new("fixture", vec![Message::user("hi")], Vec::new())
            .with_thinking_level(ThinkingLevel::High)
            .with_max_output_tokens(Some(4_096));
        let body = build_request_body(&request, 22_000);
        assert_eq!(body["max_tokens"], 4_096);
        assert_eq!(body["thinking"]["budget_tokens"], 3_072);
        let request = request.with_thinking_level(ThinkingLevel::Low);
        let body = build_request_body(&request, 22_000);
        assert_eq!(body["max_tokens"], 4_096);
        assert_eq!(body["thinking"]["budget_tokens"], 2_048);
    }
    #[test]
    fn manual_thinking_budgets_are_distinct_with_room_and_bounded_under_tight_caps() {
        use crate::config::ThinkingLevel::{High, Low, Max, Medium, Minimal, Off, XHigh};
        let request = LlmRequest::new("fixture", Vec::new(), Vec::new());
        let mut previous = 0;
        for level in [Minimal, Low, Medium, High, XHigh, Max] {
            let request = request.clone().with_thinking_level(level);
            let body = build_request_body(&request, 128_000);
            let budget = body["thinking"]["budget_tokens"]
                .as_u64()
                .expect("thinking");
            assert_eq!(body["max_tokens"], 128_000);
            assert_eq!(body["thinking"]["type"], "enabled");
            assert!(
                budget >= 1_024 && budget > previous && budget < 128_000,
                "{level:?}: {budget}"
            );
            previous = budget;

            let tight = build_request_body(&request, 2_048);
            assert_eq!(tight["max_tokens"], 2_048);
            assert_eq!(tight["thinking"]["budget_tokens"], 1_024);
            let too_small = build_request_body(&request, 1_024);
            assert!(too_small.get("thinking").is_none());
        }
        let off = build_request_body(&request.with_thinking_level(Off), 128_000);
        assert!(off.get("thinking").is_none());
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

    /// A Messages stream carrying two text deltas, one thinking delta and usage.
    const TEXT_STREAM: &str = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"usage\":",
        "{\"input_tokens\":11,\"output_tokens\":1}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":",
        "{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: ping\n",
        "data: {\"type\":\"ping\"}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":",
        "{\"type\":\"text_delta\",\"text\":\"Hello \"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":",
        "{\"type\":\"thinking_delta\",\"thinking\":\"let me think\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":",
        "{\"type\":\"text_delta\",\"text\":\"there\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},",
        "\"usage\":{\"output_tokens\":5}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );

    /// A Messages stream whose `tool_use` input arrives as two `input_json_delta` fragments.
    const TOOL_STREAM: &str = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"usage\":",
        "{\"input_tokens\":20,\"output_tokens\":1}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":",
        "{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read_file\",\"input\":{}}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":",
        "{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"pa\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":",
        "{\"type\":\"input_json_delta\",\"partial_json\":\"th\\\":\\\"a.txt\\\"}\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},",
        "\"usage\":{\"output_tokens\":9}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );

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

    /// Reads one whole HTTP request (head plus `content-length` bytes of body).
    async fn read_http_request(socket: &mut tokio::net::TcpStream) -> String {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let read = socket.read(&mut chunk).await.unwrap_or(0);
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
            let text = String::from_utf8_lossy(&buffer).into_owned();
            let Some(head_end) = text.find("\r\n\r\n") else {
                continue;
            };
            let content_length = text[..head_end].lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.eq_ignore_ascii_case("content-length") {
                    value.trim().parse::<usize>().ok()
                } else {
                    None
                }
            });
            match content_length {
                Some(length) => {
                    if buffer.len() >= head_end + 4 + length {
                        break;
                    }
                }
                None => break,
            }
        }
        String::from_utf8_lossy(&buffer).into_owned()
    }

    /// Server that captures the full request and answers with `body` over 200.
    async fn spawn_capture(body: &'static str) -> (String, tokio::sync::oneshot::Receiver<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind capture server");
        let address = listener.local_addr().expect("capture server address");
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let request = read_http_request(&mut socket).await;
            let _ = tx.send(request);
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(body.as_bytes()).await;
            let _ = socket.flush().await;
            let _ = socket.shutdown().await;
        });
        (format!("http://{address}/v1"), rx)
    }

    fn request_body(request: &str) -> Value {
        let (_, body) = request
            .split_once("\r\n\r\n")
            .expect("request must carry a body");
        serde_json::from_str(body).expect("request body must be JSON")
    }

    fn collect(rx: &mut mpsc::UnboundedReceiver<LlmStreamEvent>) -> Vec<LlmStreamEvent> {
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        events
    }

    fn stream_of(
        events: &[LlmStreamEvent],
        matcher: fn(&LlmStreamEvent) -> bool,
    ) -> Vec<&LlmStreamEvent> {
        events.iter().filter(|event| matcher(event)).collect()
    }

    #[tokio::test]
    async fn streams_text_and_thinking_then_usage_before_done() {
        let (base_url, captured) = spawn_capture(TEXT_STREAM).await;
        let provider = AnthropicProvider::new(base_url, "sk-ant-test").expect("provider");
        let request = LlmRequest::new(
            "claude-sonnet-4",
            vec![Message::system("sys"), Message::user("hi")],
            Vec::new(),
        );
        let (tx, mut rx) = mpsc::unbounded_channel();
        provider
            .stream(request, CancellationToken::new(), tx)
            .await
            .expect("stream must succeed");
        let events = collect(&mut rx);

        let text: String = events
            .iter()
            .filter_map(|event| match event {
                LlmStreamEvent::TextDelta(delta) => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Hello there");
        let reasoning: String = events
            .iter()
            .filter_map(|event| match event {
                LlmStreamEvent::ReasoningDelta(delta) => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            reasoning, "let me think",
            "thinking deltas must be kept apart"
        );
        assert_eq!(
            events.last(),
            Some(&LlmStreamEvent::Done),
            "the stream must end with Done: {events:?}"
        );

        let usage_index = events
            .iter()
            .position(|event| matches!(event, LlmStreamEvent::UsageSnapshot(_)))
            .expect("usage must be reported");
        assert_eq!(
            events[usage_index],
            LlmStreamEvent::UsageSnapshot(ProviderUsage {
                prompt_tokens: Some(11),
                completion_tokens: Some(5),
                cache_read_tokens: None,
            }),
            "message_start input tokens plus the cumulative output tokens"
        );
        assert_eq!(
            usage_index,
            events.len() - 2,
            "Usage must be emitted immediately before Done"
        );

        let head = captured.await.expect("captured request");
        let lower = head.to_ascii_lowercase();
        assert!(
            head.starts_with("POST /v1/messages"),
            "unexpected request line:\n{head}"
        );
        assert!(
            lower.contains("x-api-key: sk-ant-test"),
            "the api key must travel in x-api-key:\n{head}"
        );
        assert!(
            lower.contains("anthropic-version: 2023-06-01"),
            "the version header is mandatory:\n{head}"
        );
        assert!(
            lower.contains("accept: text/event-stream"),
            "streaming must be requested:\n{head}"
        );
        let body = request_body(&head);
        assert_eq!(body["stream"], json!(true));
        assert_eq!(body["system"], json!("sys"), "the system prompt is lifted");
        assert!(
            body["messages"][0].get("role") != Some(&json!("system")),
            "no system message may survive inside messages"
        );
    }

    #[tokio::test]
    async fn assembles_fragmented_tool_input_into_one_tool_call() {
        let (base_url, _captured) = spawn_capture(TOOL_STREAM).await;
        let provider = AnthropicProvider::new(base_url, "sk-ant-test").expect("provider");
        let request = LlmRequest::new(
            "claude-sonnet-4",
            vec![Message::user("read a.txt")],
            vec![spec("read_file")],
        );
        let (tx, mut rx) = mpsc::unbounded_channel();
        provider
            .stream(request, CancellationToken::new(), tx)
            .await
            .expect("stream must succeed");
        let events = collect(&mut rx);

        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, LlmStreamEvent::OutputStarted))
                .count(),
            1
        );
        let calls = stream_of(&events, |event| {
            matches!(event, LlmStreamEvent::ToolCall(_))
        });
        assert_eq!(calls.len(), 1, "one tool_use block, one call: {events:?}");
        match calls[0] {
            LlmStreamEvent::ToolCall(call) => {
                assert_eq!(call.id, "toolu_1");
                assert_eq!(call.name, "read_file");
                assert_eq!(
                    serde_json::from_str::<Value>(&call.arguments).expect("valid JSON arguments"),
                    json!({ "path": "a.txt" }),
                    "the input_json_delta fragments must be concatenated"
                );
            }
            other => panic!("expected a tool call, got {other:?}"),
        }

        let call_index = events
            .iter()
            .position(|event| matches!(event, LlmStreamEvent::ToolCall(_)))
            .expect("tool call position");
        let done_index = events.len() - 1;
        assert!(
            call_index < done_index,
            "the tool call must precede Done: {events:?}"
        );
        assert_eq!(
            events[done_index],
            LlmStreamEvent::Done,
            "the stream must terminate"
        );
    }

    #[test]
    fn request_body_lifts_system_and_maps_tool_results() {
        let call = ToolCall::new("toolu_9", "read_file", r#"{"path":"a.txt"}"#);
        let broken = ToolCall::new("toolu_10", "grep_search", "not json");
        let messages = vec![
            Message::system("sys one"),
            Message::system("sys two"),
            Message::user("hello"),
            Message::assistant("", vec![call.clone(), broken]),
            // An empty assistant turn must not add a message (the API rejects empty content).
            Message::assistant("", Vec::new()),
            Message::tool(&call, "file body"),
            Message::user("thanks"),
            Message::user("and more"),
        ];
        let request = LlmRequest::new("claude-sonnet-4", messages, vec![spec("read_file")]);
        let body = build_request_body(&request, 2048);

        assert_eq!(body["system"], json!("sys one\n\nsys two"));
        assert_eq!(body["max_tokens"], json!(2048));
        assert_eq!(body["stream"], json!(true));

        let wire = body["messages"].as_array().expect("messages array");
        assert_eq!(
            wire.len(),
            3,
            "user, assistant tool_use, and one merged user turn: {wire:?}"
        );

        assert_eq!(wire[0]["role"], json!("user"));
        assert_eq!(wire[0]["content"][0]["type"], json!("text"));
        assert_eq!(wire[0]["content"][0]["text"], json!("hello"));

        assert_eq!(wire[1]["role"], json!("assistant"));
        assert_eq!(
            wire[1]["content"].as_array().map(Vec::len),
            Some(2),
            "an empty assistant body must not add a text block: {wire:?}"
        );
        assert_eq!(wire[1]["content"][0]["type"], json!("tool_use"));
        assert_eq!(wire[1]["content"][0]["id"], json!("toolu_9"));
        assert_eq!(wire[1]["content"][0]["name"], json!("read_file"));
        assert_eq!(wire[1]["content"][0]["input"], json!({ "path": "a.txt" }));
        assert_eq!(
            wire[1]["content"][1]["input"],
            json!({}),
            "unparseable arguments must degrade to an empty object"
        );

        assert_eq!(
            wire[2]["role"],
            json!("user"),
            "tool results are user turns"
        );
        assert_eq!(
            wire[2]["content"][0]["type"],
            json!("tool_result"),
            "the tool_result block must open the turn: {wire:?}"
        );
        assert_eq!(wire[2]["content"][0]["tool_use_id"], json!("toolu_9"));
        assert_eq!(wire[2]["content"][0]["content"], json!("file body"));
        assert_eq!(
            wire[2]["content"][1]["text"],
            json!("thanks"),
            "adjacent same-role messages must be merged into one: {wire:?}"
        );
        assert_eq!(
            wire[2]["content"][2]["text"],
            json!("and more"),
            "three consecutive user messages collapse into one turn"
        );

        assert_eq!(body["tools"][0]["name"], json!("read_file"));
        assert_eq!(body["tools"][0]["input_schema"]["type"], json!("object"));
        assert!(
            body["tools"][0].get("function").is_none(),
            "Anthropic tools are flat, not OpenAI function envelopes"
        );
    }

    #[tokio::test]
    async fn retries_529_and_then_streams() {
        let server = spawn_server(vec![
            (
                529,
                String::new(),
                "{\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\"}}".to_string(),
            ),
            (
                200,
                "content-type: text/event-stream\r\n".to_string(),
                TEXT_STREAM.to_string(),
            ),
        ])
        .await;
        let provider = AnthropicProvider::new(server.base_url.clone(), "sk-ant-test")
            .expect("provider")
            .with_retry_policy(RetryPolicy {
                max_retries: 2,
                base_delay: Duration::from_millis(1),
                max_delay: Duration::from_millis(5),
                max_retry_after: Duration::from_secs(1),
            });
        let request = LlmRequest::new("claude-sonnet-4", vec![Message::user("hi")], Vec::new());
        let (tx, mut rx) = mpsc::unbounded_channel();
        provider
            .stream(request, CancellationToken::new(), tx)
            .await
            .expect("the retry must succeed");

        let events = collect(&mut rx);
        let retries: Vec<(u32, u32, String)> = events
            .iter()
            .filter_map(|event| match event {
                LlmStreamEvent::Retrying {
                    attempt,
                    max_attempts,
                    reason,
                    ..
                } => Some((*attempt, *max_attempts, reason.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(retries.len(), 1, "exactly one retry: {events:?}");
        assert_eq!(retries[0].0, 1, "the retry attempt is one-based");
        assert_eq!(
            retries[0].1, 3,
            "two retries allowed plus the first attempt"
        );
        assert!(
            retries[0].2.contains("529"),
            "the reason must name the status: {}",
            retries[0].2
        );
        assert_eq!(events.last(), Some(&LlmStreamEvent::Done));
        assert_eq!(server.hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn error_events_surface_as_api_errors() {
        let body = concat!(
            "event: error\n",
            "data: {\"type\":\"error\",\"error\":{\"type\":\"invalid_request_error\",",
            "\"message\":\"max_tokens: too large\"}}\n\n",
        );
        let (base_url, _captured) = spawn_capture(body).await;
        let provider = AnthropicProvider::new(base_url, "sk-ant-test").expect("provider");
        let request = LlmRequest::new("claude-sonnet-4", vec![Message::user("hi")], Vec::new());
        let (tx, _rx) = mpsc::unbounded_channel();
        let error = provider
            .stream(request, CancellationToken::new(), tx)
            .await
            .expect_err("an error event must fail the stream");
        match error {
            LlmError::Api(message) => assert!(
                message.contains("too large"),
                "unexpected message: {message}"
            ),
            other => panic!("expected an api error, got {other:?}"),
        }
    }

    #[test]
    fn messages_url_joining_is_idempotent() {
        assert_eq!(
            messages_url("https://api.anthropic.com/v1"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            messages_url("https://api.anthropic.com/v1/"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            messages_url("http://127.0.0.1:8080/v1/messages"),
            "http://127.0.0.1:8080/v1/messages"
        );
    }

    #[test]
    fn client_errors_are_not_retried() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let server = spawn_server(vec![
                (400, String::new(), "{\"error\":\"nope\"}".to_string()),
                (200, String::new(), "unused".to_string()),
            ])
            .await;
            let provider =
                AnthropicProvider::new(server.base_url.clone(), "sk-ant").expect("provider");
            let (tx, _rx) = mpsc::unbounded_channel();
            let request = LlmRequest::new("m", vec![Message::user("hi")], Vec::new());
            let result = provider.stream(request, CancellationToken::new(), tx).await;
            assert!(matches!(result, Err(LlmError::Api(_))), "got {result:?}");
            assert_eq!(server.hits.load(Ordering::SeqCst), 1, "400 must not retry");
        });
    }

    #[test]
    fn provider_without_key_fails_before_the_request_is_sent() {
        let provider = AnthropicProvider::new("https://example.invalid/v1", "").expect("client");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let (tx, _rx) = mpsc::unbounded_channel();
        let request = LlmRequest::new("m", vec![Message::user("hi")], Vec::new());
        let result = runtime.block_on(provider.stream(request, CancellationToken::new(), tx));
        assert!(matches!(result, Err(LlmError::Config(_))));
    }
}
