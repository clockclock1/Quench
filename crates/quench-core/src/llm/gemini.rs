//! Native Google Gemini Developer API. API-key auth, not Vertex AI or an OpenAI shim.
use std::time::Duration;

use async_trait::async_trait;
use reqwest::{Client, RequestBuilder, Url};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::{
    config::{AgentConfig, ThinkingLevel},
    conversation::{ProviderContinuation, Role, ToolCall},
    error::LlmError,
    settings::ModelRequestPolicy,
};

use super::{
    LlmProvider, LlmRequest, LlmStreamEvent, ProviderUsage, RetryPolicy, build_http_client_builder,
    is_local_endpoint,
    openai::{backoff_delay, is_retryable_error, is_retryable_status, parse_retry_after},
    token,
};

/// Default base of the Gemini Developer API.
pub const GEMINI_API_BASE: &str = "https://generativelanguage.googleapis.com/v1beta";
const PROTOCOL: &str = "google-gemini";
const MAX_SSE_EVENT: usize = 4 * 1024 * 1024;
const MAX_CALLS: usize = 128;

pub(crate) fn endpoint(api_base: &str) -> Result<Url, LlmError> {
    let mut url = Url::parse(api_base.trim()).map_err(|_| invalid_endpoint())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid_endpoint());
    }
    // A bare origin uses the documented version; explicitly supplied proxy prefixes
    // and versions are preserved, without repeating a trailing slash.
    let path = url.path().trim_end_matches('/');
    if path.is_empty() {
        url.set_path("/v1beta");
    } else {
        let path = path.to_owned();
        url.set_path(&path);
    }
    Ok(url)
}

fn invalid_endpoint() -> LlmError {
    LlmError::Config(
        "Gemini base URL must be an HTTP(S) API base, without credentials, query, or fragment"
            .into(),
    )
}

fn model_id(value: &str) -> Option<&str> {
    let value = value.trim();
    let name = value.strip_prefix("models/").unwrap_or(value);
    (!name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && !matches!(name, "." | ".."))
    .then_some(name)
}

pub(crate) fn models_url(base: &Url) -> Url {
    let mut url = base.clone();
    url.path_segments_mut()
        .expect("validated Gemini base")
        .push("models");
    url
}

fn generate_url(base: &Url, model: &str, stream: bool) -> Url {
    let mut url = models_url(base);
    let method = if stream {
        "streamGenerateContent"
    } else {
        "generateContent"
    };
    url.path_segments_mut()
        .expect("validated Gemini base")
        .push(&format!("{model}:{method}"));
    if stream {
        url.query_pairs_mut().append_pair("alt", "sse");
    }
    url
}

pub(crate) fn authenticate(
    mut req: RequestBuilder,
    key: &str,
    headers: &[(String, String)],
) -> RequestBuilder {
    req = super::apply_client_headers(req);
    if !key.trim().is_empty() {
        req = req.header("x-goog-api-key", key.trim());
    }
    for (name, value) in headers {
        // A second auth header would be ambiguous and send an unintended secret.
        if !name.eq_ignore_ascii_case("x-goog-api-key")
            && crate::settings::discovery_extra_header(name)
        {
            req = req.header(name, value);
        }
    }
    req
}

/// Native Gemini streaming transport.
pub struct GeminiProvider {
    base: Result<Url, LlmError>,
    client: Result<Client, LlmError>,
    api_key: String,
    headers: Vec<(String, String)>,
    model_policy: ModelRequestPolicy,
    idle_secs: u32,
    retry: RetryPolicy,
}

impl GeminiProvider {
    /// Builder helper: overrides the transient HTTP retry policy.
    pub fn with_retry_policy(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }
}

impl From<&AgentConfig> for GeminiProvider {
    fn from(config: &AgentConfig) -> Self {
        Self {
            base: endpoint(&config.api_base),
            client: build_http_client_builder(Some(&config.proxy), None).and_then(|builder| {
                builder
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .map_err(|_| LlmError::Config("failed to build Gemini HTTP client".into()))
            }),
            api_key: config.api_key.clone(),
            headers: config.headers.clone(),
            model_policy: config.model_request_policy.clone(),
            idle_secs: config.model_idle_timeout_secs,
            retry: RetryPolicy::default(),
        }
    }
}

fn add_content(contents: &mut Vec<Value>, role: &str, parts: Vec<Value>) {
    if parts.is_empty() {
        return;
    }
    if let Some(last) = contents.last_mut()
        && last.get("role").and_then(Value::as_str) == Some(role)
        && let Some(existing) = last.get_mut("parts").and_then(Value::as_array_mut)
    {
        existing.extend(parts);
        return;
    }
    contents.push(json!({"role": role, "parts": parts}));
}

fn build_request(request: &LlmRequest, endpoint: &str, model: &str) -> Result<Value, LlmError> {
    let mut contents = Vec::new();
    let mut system = Vec::new();
    // Only provider-assigned IDs are returned on the wire. Local fallback IDs
    // connect tool events to transcript rows but are never sent to Google.
    let mut native_ids = std::collections::HashMap::<&str, String>::new();
    for m in &request.messages {
        match m.role {
            Role::System => {
                if !m.content.is_empty() {
                    system.push(json!({"text": m.content}));
                }
            }
            Role::User => {
                let mut parts = Vec::new();
                if !m.content.is_empty() {
                    parts.push(json!({"text": m.content}));
                }
                for image in &m.images {
                    let Some((mime, bytes)) = image
                        .strip_prefix("data:")
                        .and_then(|s| s.split_once(";base64,"))
                    else {
                        return Err(LlmError::Config(
                            "Gemini images must be base64 data URLs".into(),
                        ));
                    };
                    if !matches!(
                        mime,
                        "image/png" | "image/jpeg" | "image/webp" | "image/heic" | "image/heif"
                    ) {
                        return Err(LlmError::Config(
                            "image format not supported by the Gemini transport".into(),
                        ));
                    }
                    parts.push(json!({"inlineData": {"mimeType": mime, "data": bytes}}));
                }
                add_content(&mut contents, "user", parts);
            }
            Role::Assistant => {
                // Exact original Part objects are preserved on the same backend
                // because Gemini signs particular parts, not our flattened text.
                if let Some(saved) = &m.provider_continuation
                    && saved.provider == PROTOCOL
                    && saved.model == model
                    && saved.endpoint == endpoint
                    && !saved.items.is_empty()
                {
                    let provider_calls = saved.items.iter().filter_map(|p| p.get("functionCall"));
                    for (call, saved) in m.tool_calls.iter().zip(provider_calls) {
                        if let Some(id) = saved.get("id").and_then(Value::as_str) {
                            native_ids.insert(call.id.as_str(), id.to_owned());
                        }
                    }
                    add_content(&mut contents, "model", saved.items.clone());
                } else {
                    let mut parts = Vec::new();
                    if !m.content.is_empty() {
                        parts.push(json!({"text": m.content}));
                    }
                    // Unsigned calls from old/cross-provider history are ordinary
                    // context, never a reason to forge a Google signature.
                    parts.extend(m.tool_calls.iter().map(|call| {
                        json!({
                            "functionCall": {"name": call.name, "args": call.arguments_value()}
                        })
                    }));
                    add_content(&mut contents, "model", parts);
                }
            }
            Role::Tool => {
                let Some(name) = m.name.as_deref().filter(|name| !name.is_empty()) else {
                    return Err(LlmError::Config(
                        "Gemini tool response is missing its function name".into(),
                    ));
                };
                let mut reply = json!({"name": name, "response": {"output": m.content}});
                if let Some(id) = m
                    .tool_call_id
                    .as_deref()
                    .and_then(|id| native_ids.remove(id))
                {
                    reply["id"] = json!(id);
                }
                add_content(
                    &mut contents,
                    "user",
                    vec![json!({"functionResponse": reply})],
                );
            }
        }
    }
    let mut body = json!({"contents": contents});
    if !system.is_empty() {
        body["systemInstruction"] = json!({"parts": system});
    }
    if !request.tools.is_empty() {
        body["tools"] = json!([{"functionDeclarations": request.tools.iter().map(|tool| {
            json!({"name": tool.name, "description": tool.description,
                "parametersJsonSchema": tool.parameters_schema})
        }).collect::<Vec<_>>()}]);
    }
    let mut generation = serde_json::Map::new();
    if let Some(limit) = request.max_output_tokens.filter(|n| *n > 0) {
        generation.insert("maxOutputTokens".into(), json!(limit));
    }
    // Unknown model tiers and Off omit the override: Google retains its own default.
    if let Some(config) =
        gemini_thinking_config(model, request.thinking_level, request.max_output_tokens)
    {
        generation.insert("thinkingConfig".into(), config);
    }
    if !generation.is_empty() {
        body["generationConfig"] = Value::Object(generation);
    }
    Ok(body)
}

fn gemini_wire_levels(model: &str) -> Option<&'static [ThinkingLevel]> {
    use ThinkingLevel::{High, Low, Medium, Minimal, XHigh};
    if model.starts_with("gemini-3.1-flash-lite-image") {
        return Some(&[Minimal, High]);
    }
    if model.starts_with("gemini-3-pro") {
        return Some(&[Low, High]);
    }
    if model.starts_with("gemini-3-flash")
        || model.starts_with("gemini-3.1-flash-lite")
        || model.starts_with("gemini-3.5-flash-lite")
        || model.starts_with("gemini-3.6-flash")
    {
        return Some(&[Minimal, Low, Medium, High]);
    }
    if model.starts_with("gemini-3.1-pro")
        || model.starts_with("gemini-3.8-flash")
        || model.starts_with("gemini-4-carbon")
        || model.starts_with("gemini-2.5-flash")
        || model.starts_with("gemini-2.5-pro")
    {
        return Some(&[Low, Medium, High]);
    }
    if model.starts_with("gemini-4-neon") || model.starts_with("gemini-4-hydrogen") {
        return Some(&[Low, Medium, High, XHigh]);
    }
    if model.starts_with("gemini-helium") {
        return Some(&[Minimal, Low, Medium, High, XHigh]);
    }
    None
}

fn gemini_thinking_config(model: &str, level: ThinkingLevel, limit: Option<u32>) -> Option<Value> {
    if !gemini_wire_levels(model)?.contains(&level) {
        return None;
    }
    if model.starts_with("gemini-2.5") {
        let budget = match level {
            ThinkingLevel::Low => 1024,
            ThinkingLevel::Medium => 4096,
            ThinkingLevel::High => 8192,
            _ => return None,
        };
        return limit
            .is_none_or(|limit| budget < limit)
            .then(|| json!({"thinkingBudget": budget}));
    }
    Some(json!({"thinkingLevel": level.as_str().to_ascii_uppercase()}))
}

#[derive(Default)]
struct GeminiStream {
    pending: Vec<u8>,
    data: Vec<u8>,
    parts: Vec<Value>,
    parts_bytes: usize,
    calls: Vec<ToolCall>,
    ids: std::collections::HashSet<String>,
    usage: ProviderUsage,
    output_started: bool,
    candidates_tokens: Option<u32>,
    thoughts_tokens: Option<u32>,
    finished: bool,
    output_limited: bool,
}

impl GeminiStream {
    fn push(
        &mut self,
        bytes: &[u8],
        sink: &mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        for segment in bytes.split_inclusive(|b| *b == b'\n') {
            if self.pending.len().saturating_add(segment.len()) > MAX_SSE_EVENT {
                return Err(LlmError::Stream("Gemini SSE line exceeds 4 MiB".into()));
            }
            self.pending.extend_from_slice(segment);
            if self.pending.ends_with(b"\n") {
                let line = std::mem::take(&mut self.pending);
                self.line(&line, sink)?;
            }
        }
        Ok(())
    }
    fn line(
        &mut self,
        line: &[u8],
        sink: &mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            self.flush(sink)?;
        } else if let Some(data) = line.strip_prefix(b"data:") {
            if self.data.len().saturating_add(data.len()).saturating_add(1) > MAX_SSE_EVENT {
                return Err(LlmError::Stream("Gemini SSE event exceeds 4 MiB".into()));
            }
            if !self.data.is_empty() {
                self.data.push(b'\n');
            }
            self.data
                .extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
        }
        Ok(())
    }
    fn flush(&mut self, sink: &mpsc::UnboundedSender<LlmStreamEvent>) -> Result<(), LlmError> {
        if self.data.is_empty() {
            return Ok(());
        }
        let data = std::mem::take(&mut self.data);
        let text = String::from_utf8_lossy(&data);
        let trimmed = text.trim();
        if trimmed == "[DONE]" || super::is_ignorable_sse_noise(trimmed) {
            return Ok(());
        }
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|_| LlmError::Stream("invalid Gemini SSE payload".into()))?;
        if super::is_ignorable_sse_json(&value) {
            return Ok(());
        }
        if value.get("error").is_some() {
            return Err(LlmError::Api(crate::error::wire_error(
                &value["error"],
                "Gemini reported a stream error",
                false,
            )));
        }
        if let Some(reason) = value
            .pointer("/promptFeedback/blockReason")
            .and_then(Value::as_str)
            && reason != "BLOCK_REASON_UNSPECIFIED"
        {
            return Err(LlmError::Api("Gemini blocked the prompt".into()));
        }
        if let Some(usage) = value.get("usageMetadata") {
            // These counters are cumulative. Keep separately reported thought tokens
            // across partial frames instead of adding them to every text delta.
            self.usage.prompt_tokens =
                token(usage, "promptTokenCount").or(self.usage.prompt_tokens);
            self.usage.cache_read_tokens =
                token(usage, "cachedContentTokenCount").or(self.usage.cache_read_tokens);
            self.candidates_tokens =
                token(usage, "candidatesTokenCount").or(self.candidates_tokens);
            self.thoughts_tokens = token(usage, "thoughtsTokenCount").or(self.thoughts_tokens);
            self.usage.completion_tokens = self
                .candidates_tokens
                .and_then(|candidates| candidates.checked_add(self.thoughts_tokens.unwrap_or(0)));
        }
        let Some(candidate) = value
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row.get("index").and_then(Value::as_u64).unwrap_or(0) == 0)
            })
        else {
            return Ok(());
        };
        if let Some(parts) = candidate
            .pointer("/content/parts")
            .and_then(Value::as_array)
        {
            for part in parts {
                let is_thought = part.get("thought").and_then(Value::as_bool) == Some(true);
                if let Some(text) = part
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    if !is_thought {
                        let _ = sink.send(LlmStreamEvent::TextDelta(text.to_owned()));
                    } else if !self.output_started {
                        // Only signal timing; thought content remains private.
                        let _ = sink.send(LlmStreamEvent::OutputStarted);
                    }
                    self.output_started = true;
                }
                if let Some(call) = part.get("functionCall") {
                    if self.calls.len() >= MAX_CALLS {
                        return Err(LlmError::Stream("too many Gemini tool calls".into()));
                    }
                    let name = call
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| LlmError::Stream("Gemini tool call lacks a name".into()))?;
                    let args = match call.get("args") {
                        None | Some(Value::Null) => json!({}),
                        Some(Value::String(s)) => {
                            let norm = super::normalize_tool_arguments(s);
                            serde_json::from_str::<Value>(&norm)
                                .unwrap_or_else(|_| Value::String(s.clone()))
                        }
                        Some(other) => other.clone(),
                    };
                    if !args.is_object() {
                        return Err(LlmError::Stream(
                            "Gemini tool arguments are not an object".into(),
                        ));
                    }
                    let provider_id = call
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty());
                    if let Some(provider_id) = provider_id
                        && !self.ids.insert(provider_id.to_owned())
                    {
                        return Err(LlmError::Stream("duplicate Gemini tool call ID".into()));
                    }
                    // Our transcripts may include several providers and turns; a local ID
                    // avoids colliding with an opaque server ID reused on another round.
                    let id = format!("gemini-call-{}", crate::SessionId::generate());
                    self.calls.push(ToolCall::new(id, name, args.to_string()));
                }
                if part.get("functionCall").is_some()
                    || part.get("thoughtSignature").is_some()
                    || (!is_thought && part.get("text").is_some())
                {
                    self.parts_bytes = self.parts_bytes.saturating_add(part.to_string().len());
                    if self.parts_bytes > MAX_SSE_EVENT {
                        return Err(LlmError::Stream(
                            "Gemini transcript continuation exceeds 4 MiB".into(),
                        ));
                    }
                    self.parts.push(part.clone());
                }
            }
        }
        if let Some(reason) = candidate.get("finishReason").and_then(Value::as_str) {
            match reason {
                "STOP" => self.finished = true,
                "MAX_TOKENS"
                    if !candidate["safetyRatings"]
                        .as_array()
                        .is_some_and(|rs| rs.iter().any(|r| r["blocked"] == true)) =>
                {
                    self.output_limited = true;
                    self.finished = true;
                }
                "MALFORMED_FUNCTION_CALL"
                    if !self
                        .parts
                        .iter()
                        .any(|p| p.get("thoughtSignature").is_some())
                        && !candidate["safetyRatings"]
                            .as_array()
                            .is_some_and(|rs| rs.iter().any(|r| r["blocked"] == true)) =>
                {
                    if let Some(usage) = self.usage.reported() {
                        let _ = sink.send(LlmStreamEvent::UsageSnapshot(usage));
                    }
                    return Err(LlmError::InvalidToolBatch(
                        "Incomplete Gemini tool batch".into(),
                    ));
                }
                "FINISH_REASON_UNSPECIFIED" => {}
                _ => {
                    return Err(LlmError::Api(
                        "Gemini stopped without a safe complete result".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    fn finish(
        mut self,
        endpoint: &str,
        model: &str,
        sink: &mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        let tail = std::mem::take(&mut self.pending);
        self.line(&tail, sink)?;
        self.flush(sink)?;
        if !self.finished {
            return Err(LlmError::Stream(
                "Gemini stream ended without finishReason".into(),
            ));
        }
        if self.output_limited {
            if let Some(usage) = self.usage.reported() {
                let _ = sink.send(LlmStreamEvent::UsageSnapshot(usage));
            }
            return Err(LlmError::OutputLimit);
        }
        if !self.calls.is_empty()
            || self
                .parts
                .iter()
                .any(|p| p.get("thoughtSignature").is_some())
        {
            let _ = sink.send(LlmStreamEvent::ProviderContinuation(ProviderContinuation {
                provider: PROTOCOL.into(),
                model: model.into(),
                endpoint: endpoint.into(),
                items: self.parts,
            }));
        }
        for call in self.calls {
            let _ = sink.send(LlmStreamEvent::ToolCall(call));
        }
        if let Some(usage) = self.usage.reported() {
            let _ = sink.send(LlmStreamEvent::UsageSnapshot(usage));
        }
        let _ = sink.send(LlmStreamEvent::Done);
        Ok(())
    }
}

#[async_trait]
impl LlmProvider for GeminiProvider {
    async fn stream(
        &self,
        mut request: LlmRequest,
        cancel: CancellationToken,
        sink: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        request.apply_model_policy(&self.model_policy);
        let base = self.base.as_ref().map_err(|_| invalid_endpoint())?;
        if self.api_key.trim().is_empty() && !is_local_endpoint(base.as_str()) {
            return Err(LlmError::Config(
                "Gemini API key is required for remote endpoints".into(),
            ));
        }
        let client = self
            .client
            .as_ref()
            .map_err(|_| LlmError::Config("Gemini HTTP client configuration failed".into()))?;
        let model = model_id(&request.model)
            .ok_or_else(|| LlmError::Config("invalid Gemini model name".into()))?;
        let body = build_request(&request, base.as_str(), model)?;
        let url = generate_url(base, model, true);
        let mut attempt: u32 = 0;
        let mut res = loop {
            let req = authenticate(
                client.post(url.clone()).json(&body),
                &self.api_key,
                &self.headers,
            );
            let outcome = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(LlmError::Cancelled),
                result = super::model_io(self.idle_secs, req.send()) => result?,
            };
            let (delay, reason) = match outcome {
                Ok(response) => {
                    let status = response.status();
                    if status.is_success() {
                        break response;
                    }
                    if !is_retryable_status(status)
                        || attempt >= super::retry_budget(self.retry.max_retries)
                    {
                        return Err(LlmError::Api(format!(
                            "HTTP {} from Gemini",
                            status.as_u16()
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
                        return Err(LlmError::Http("Gemini request failed".into()));
                    }
                    (
                        backoff_delay(&self.retry, attempt),
                        "transport error".to_string(),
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
                "retrying gemini request"
            );
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(LlmError::Cancelled),
                _ = tokio::time::sleep(delay) => {}
            }
            attempt += 1;
        };
        let mut parser = GeminiStream::default();
        loop {
            let chunk = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(LlmError::Cancelled),
                result = super::model_io(self.idle_secs, res.chunk()) => result?.map_err(|_| LlmError::Stream("error reading Gemini response".into()))?,
            };
            let Some(chunk) = chunk else { break };
            parser.push(&chunk, &sink)?;
        }
        parser.finish(base.as_str(), model, &sink)
    }
}

fn discovery_client(profile: &crate::settings::ProviderProfile) -> Result<(Client, Url), LlmError> {
    let base = endpoint(&profile.api_base)?;
    if profile.api_key.trim().is_empty() && !is_local_endpoint(base.as_str()) {
        return Err(LlmError::Config(
            "Gemini API key is required for remote endpoints".into(),
        ));
    }
    let client = Client::builder()
        .timeout(Duration::from_secs(12))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| LlmError::Config("failed to build Gemini discovery client".into()))?;
    Ok((client, base))
}

async fn discovery_json(
    req: RequestBuilder,
    cancel: &CancellationToken,
) -> Result<Value, LlmError> {
    let mut response = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(LlmError::Cancelled),
        result = req.send() => result.map_err(|_| LlmError::Http("Gemini discovery request failed".into()))?,
    };
    if !response.status().is_success() {
        return Err(LlmError::Api(format!(
            "HTTP {} from Gemini model discovery",
            response.status().as_u16()
        )));
    }
    let mut body = Vec::new();
    loop {
        let chunk = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(LlmError::Cancelled),
            result = response.chunk() => result.map_err(|_| LlmError::Http("Gemini model discovery response interrupted".into()))?,
        };
        let Some(chunk) = chunk else { break };
        if body.len().saturating_add(chunk.len()) > MAX_SSE_EVENT {
            return Err(LlmError::Api(
                "Gemini model discovery response exceeds 4 MiB".into(),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body)
        .map_err(|_| LlmError::Api("invalid Gemini model discovery response".into()))
}

fn generative_model(model: &Value) -> bool {
    model
        .get("supportedGenerationMethods")
        .and_then(Value::as_array)
        .is_some_and(|methods| {
            methods
                .iter()
                .any(|method| method.as_str() == Some("generateContent"))
        })
}

pub(crate) async fn test_connection(
    profile: &crate::settings::ProviderProfile,
    cancel: CancellationToken,
) -> Result<crate::settings::ConnectionTestResult, LlmError> {
    if profile.model.trim().is_empty() {
        let started = std::time::Instant::now();
        if fetch_models(profile, cancel).await?.models.is_empty() {
            return Err(LlmError::Api(
                "Gemini did not list any generateContent models".into(),
            ));
        }
        let latency_ms = started.elapsed().as_millis() as u64;
        return Ok(crate::settings::ConnectionTestResult {
            latency_ms,
            message: format!("Connected ({latency_ms} ms)"),
        });
    }
    let (client, base) = discovery_client(profile)?;
    let model = model_id(&profile.model)
        .ok_or_else(|| LlmError::Config("invalid Gemini model name".into()))?;
    let mut url = models_url(&base);
    url.path_segments_mut()
        .expect("validated Gemini base")
        .push(model);
    let started = std::time::Instant::now();
    let record = discovery_json(
        authenticate(client.get(url), &profile.api_key, &[]),
        &cancel,
    )
    .await?;
    if record
        .get("name")
        .and_then(Value::as_str)
        .and_then(model_id)
        != Some(model)
        || !generative_model(&record)
    {
        return Err(LlmError::Api(
            "selected Gemini model does not advertise generateContent".into(),
        ));
    }
    let latency_ms = started.elapsed().as_millis() as u64;
    Ok(crate::settings::ConnectionTestResult {
        latency_ms,
        message: format!("Connected ({latency_ms} ms)"),
    })
}

pub(crate) async fn fetch_models(
    profile: &crate::settings::ProviderProfile,
    cancel: CancellationToken,
) -> Result<crate::settings::ProviderModelCatalog, LlmError> {
    use crate::settings::{MAX_FETCHED_MODELS, ProviderModelCatalog, ProviderModelMetadata};
    let (client, base) = discovery_client(profile)?;
    let url = models_url(&base);
    let mut parsed = std::collections::BTreeMap::new();
    let mut page_token: Option<String> = None;
    let mut seen_pages = std::collections::HashSet::new();
    for _ in 0..8 {
        let mut page_url = url.clone();
        page_url.query_pairs_mut().append_pair("pageSize", "100");
        if let Some(token) = page_token.as_deref() {
            page_url.query_pairs_mut().append_pair("pageToken", token);
        }
        let payload = discovery_json(
            authenticate(client.get(page_url), &profile.api_key, &[]),
            &cancel,
        )
        .await?;
        let rows = payload
            .get("models")
            .and_then(Value::as_array)
            .ok_or_else(|| LlmError::Api("Gemini model list is missing models".into()))?;
        for row in rows.iter().filter(|row| generative_model(row)) {
            let Some(name) = row.get("name").and_then(Value::as_str).and_then(model_id) else {
                continue;
            };
            let context = token(row, "inputTokenLimit").filter(|t| (1024..=16_000_000).contains(t));
            let output = token(row, "outputTokenLimit").filter(|t| (1..=16_000_000).contains(t));
            let thinking = row.get("thinking").and_then(Value::as_bool);
            parsed
                .entry(name.to_owned())
                .or_insert(ProviderModelMetadata {
                    context_window_tokens: context,
                    max_output_tokens: output,
                    supports_reasoning: thinking,
                    reasoning_levels: if thinking == Some(false) {
                        Some(vec![])
                    } else {
                        gemini_wire_levels(name).map(<[_]>::to_vec)
                    },
                    ..Default::default()
                });
        }
        if parsed.len() >= MAX_FETCHED_MODELS {
            break;
        }
        page_token = payload
            .get("nextPageToken")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() < 2048 && seen_pages.insert(s.to_string()))
            .map(str::to_owned);
        if page_token.is_none() {
            break;
        }
    }
    let mut result = ProviderModelCatalog::default();
    for (name, metadata) in parsed.into_iter().take(MAX_FETCHED_MODELS) {
        result.models.push(name.clone());
        if metadata != ProviderModelMetadata::default() {
            result.metadata.insert(name, metadata);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Message, ProviderKind, settings::AppSettings};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn hidden_thought_fragments_report_only_first_output_timing() {
        let (sink, mut events) = mpsc::unbounded_channel();
        let mut parser = GeminiStream::default();
        for text in ["", "a", "b"] {
            let frame =
                json!({"candidates":[{"content":{"parts":[{"thought":true,"text":text}]}}]});
            parser
                .push(format!("data: {frame}\n\n").as_bytes(), &sink)
                .unwrap();
        }
        assert_eq!(events.try_recv().unwrap(), LlmStreamEvent::OutputStarted);
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn usage_merges_partial_gemini_frames_including_thought_tokens_once() {
        let (sink, mut received) = mpsc::unbounded_channel();
        let mut parser = GeminiStream::default();
        for usage in [
            json!({"promptTokenCount":13,"cachedContentTokenCount":8,"thoughtsTokenCount":3,"candidatesTokenCount":1}),
            json!({"candidatesTokenCount":4}),
            json!({"candidatesTokenCount":4}),
        ] {
            let frame = json!({"usageMetadata":usage, "candidates":[{"finishReason":"STOP"}]});
            parser
                .push(format!("data: {frame}\n\n").as_bytes(), &sink)
                .unwrap();
        }
        parser.finish("local", "fixture", &sink).unwrap();
        assert_eq!(
            received.try_recv().unwrap(),
            LlmStreamEvent::UsageSnapshot(ProviderUsage {
                prompt_tokens: Some(13),
                completion_tokens: Some(7),
                cache_read_tokens: Some(8),
            })
        );
        assert_eq!(received.try_recv().unwrap(), LlmStreamEvent::Done);
        assert!(received.try_recv().is_err());
    }

    async fn fixture(
        responses: Vec<(&'static str, &'static str)>,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let mut captured = Vec::new();
            for (media, response) in responses {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buffer = Vec::new();
                let mut bytes = [0; 2048];
                loop {
                    let n = sock.read(&mut bytes).await.unwrap();
                    assert!(n > 0);
                    buffer.extend_from_slice(&bytes[..n]);
                    let text = String::from_utf8_lossy(&buffer);
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let size = head
                            .lines()
                            .filter_map(|line| line.split_once(':'))
                            .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                            .map(|(_, v)| v.trim().parse::<usize>().unwrap())
                            .unwrap_or(0);
                        if body.len() >= size {
                            break;
                        }
                    }
                }
                captured.push(String::from_utf8(buffer).unwrap());
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: {media}\r\nConnection: close\r\n\r\n",
                    response.len()
                );
                sock.write_all(head.as_bytes()).await.unwrap();
                // Cross network read boundaries, including raw UTF-8.
                for segment in response.as_bytes().chunks(37) {
                    sock.write_all(segment).await.unwrap();
                }
                sock.shutdown().await.unwrap();
            }
            captured
        });
        (format!("http://{address}/v1beta"), task)
    }

    #[tokio::test]
    async fn quench_task_uses_gemini_wire_and_inherits_the_current_turn_after_switch() {
        use quench_tools::{Tool, ToolContext, ToolPreparation, ToolRegistry, WorkspaceRoot};
        let reply = (
            "text/event-stream",
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"fixture OK\"}]},\"finishReason\":\"STOP\"}]}\n\n",
        );
        let (base, captured) = fixture(vec![reply, reply]).await;
        let dir = tempfile::tempdir().unwrap();
        let mut config = AgentConfig::new(dir.path())
            .with_api_base(&base)
            .with_api_key("fixture-only-key")
            .with_model("fixture-first")
            .with_provider_kind(ProviderKind::GoogleGemini);
        config
            .proxy
            .set_mode(crate::config::NetworkProxyMode::Direct);
        let tool = crate::SubagentTool::from_config(&config, ToolRegistry::with_builtin());
        let ctx = ToolContext {
            call_id: "fixture".into(),
            workspace: WorkspaceRoot::new(dir.path()).unwrap(),
            cancel: CancellationToken::new(),
            output_tx: None,
        };
        let args = json!({"role":"builtin:reviewer","prompt":"Review fixture","timeout_seconds":5});
        let result = tool
            .execute(args.clone(), ToolPreparation::Ready, &ctx)
            .await
            .unwrap();
        assert!(!result.is_error, "{}", result.content);
        config.model = "fixture-second".into();
        let parent = (
            std::sync::Arc::new(config.clone()),
            super::super::provider_for(&config),
        );
        let result = crate::delegation::PARENT_TURN
            .scope(parent, tool.execute(args, ToolPreparation::Ready, &ctx))
            .await
            .unwrap();
        assert!(!result.is_error, "{}", result.content);
        let requests = captured.await.unwrap();
        for (i, model) in ["fixture-first", "fixture-second"].iter().enumerate() {
            let (headers, body) = requests[i].split_once("\r\n\r\n").unwrap();
            assert!(
                headers
                    .lines()
                    .next()
                    .unwrap()
                    .contains(&format!("/models/{model}:streamGenerateContent"))
            );
            assert!(body.contains("Review the workspace without making changes"));
            assert!(!body.contains("write_file") && !body.contains("run_command"));
        }
    }

    #[tokio::test]
    async fn native_wire_streams_text_usage_and_replays_signed_call_and_id() {
        let (base, capture) = fixture(vec![
            ("text/event-stream", concat!(
                "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"合成\"},{\"text\":\"private-fixture\",\"thought\":true},{\"functionCall\":{\"id\":\"google-id\",\"name\":\"fixture_echo\",\"args\":{\"x\":2}},\"thoughtSignature\":\"opaque-test-signature\"}]}}]}\r\n\r\n",
                "data: {\"candidates\":[{\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":12,\"candidatesTokenCount\":4,\"thoughtsTokenCount\":3}}\n\n",
            )),
            ("text/event-stream", "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"done\"}]},\"finishReason\":\"STOP\"}]}\n\n"),
        ]).await;
        let config = AgentConfig::new(".")
            .with_api_base(&base)
            .with_api_key("fixture-only-key")
            .with_provider_kind(ProviderKind::GoogleGemini);
        let model = "gemini-3-flash-test";
        let mut messages = vec![Message::system("safe fixture"), Message::user("ping")];
        messages[1].images.push("data:image/png;base64,YQ==".into());
        let tools = vec![quench_tools::ToolSpec {
            name: "fixture_echo".into(),
            description: "Return a fixed result".into(),
            parameters_schema: json!({"type":"object","properties":{"x":{"type":"integer"}}}),
        }];
        let req = LlmRequest::new(model, messages.clone(), tools.clone())
            .with_thinking_level(ThinkingLevel::Low)
            .with_max_output_tokens(Some(64));
        let provider = super::super::provider_for(&config);
        let (tx, mut rx) = mpsc::unbounded_channel();
        provider
            .stream(req, CancellationToken::new(), tx)
            .await
            .unwrap();
        assert_eq!(
            rx.try_recv().unwrap(),
            LlmStreamEvent::TextDelta("合成".into())
        );
        let LlmStreamEvent::ProviderContinuation(saved) = rx.try_recv().unwrap() else {
            panic!("missing continuation")
        };
        let LlmStreamEvent::ToolCall(call) = rx.try_recv().unwrap() else {
            panic!("missing tool call")
        };
        assert!(call.id.starts_with("gemini-call-"));
        assert_eq!(call.arguments_value(), json!({"x":2}));
        assert_eq!(
            rx.try_recv().unwrap(),
            LlmStreamEvent::UsageSnapshot(ProviderUsage {
                prompt_tokens: Some(12),
                completion_tokens: Some(7),
                cache_read_tokens: None,
            })
        );
        assert_eq!(rx.try_recv().unwrap(), LlmStreamEvent::Done);
        let mut generated = Message::assistant("合成", vec![call.clone()]);
        generated.provider_continuation = Some(saved);
        messages.push(generated);
        messages.push(Message::tool(&call, "fixture result"));
        let follow = LlmRequest::new(model, messages, tools);
        let different = build_request(&follow, "http://127.0.0.1:1/v1beta", model)
            .unwrap()
            .to_string();
        assert!(!different.contains("opaque-test-signature"));
        let (tx, mut rx) = mpsc::unbounded_channel();
        provider
            .stream(follow, CancellationToken::new(), tx)
            .await
            .unwrap();
        assert_eq!(
            rx.try_recv().unwrap(),
            LlmStreamEvent::TextDelta("done".into())
        );
        let wires = capture.await.unwrap();
        let (head, body) = wires[0].split_once("\r\n\r\n").unwrap();
        assert!(
            head.starts_with(
                "POST /v1beta/models/gemini-3-flash-test:streamGenerateContent?alt=sse "
            )
        );
        assert!(
            head.to_ascii_lowercase()
                .contains("x-goog-api-key: fixture-only-key")
        );
        assert!(!head.lines().next().unwrap().contains("fixture-only-key"));
        let body: Value = serde_json::from_str(body).unwrap();
        assert_eq!(
            body["contents"][0]["parts"][1]["inlineData"]["mimeType"],
            "image/png"
        );
        assert_eq!(
            body["systemInstruction"]["parts"][0]["text"],
            "safe fixture"
        );
        assert_eq!(
            body["tools"][0]["functionDeclarations"][0]["parametersJsonSchema"]["type"],
            "object"
        );
        assert_eq!(
            body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "LOW"
        );
        assert_eq!(body["generationConfig"]["maxOutputTokens"], 64);
        assert!(!wires[1].contains("private-fixture"));
        let follow: Value =
            serde_json::from_str(wires[1].split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(
            follow["contents"][1]["parts"][1]["thoughtSignature"],
            "opaque-test-signature"
        );
        assert_eq!(
            follow["contents"][2]["parts"][0]["functionResponse"]["id"],
            "google-id"
        );
        assert_eq!(
            follow["contents"][2]["parts"][0]["functionResponse"]["response"]["output"],
            "fixture result"
        );
    }

    #[tokio::test]
    async fn native_catalog_pages_and_selected_model_probe_never_send_a_prompt() {
        let (base, capture) = fixture(vec![
            ("application/json", r#"{"name":"models/gemini-3-flash-test","supportedGenerationMethods":["generateContent"]}"#),
            ("application/json", r#"{"models":[{"name":"models/embed-test","supportedGenerationMethods":["embedContent"]},{"name":"models/gemini-3-flash-test","supportedGenerationMethods":["generateContent"],"inputTokenLimit":65536,"outputTokenLimit":8192,"thinking":true}],"nextPageToken":"next test"}"#),
            ("application/json", r#"{"models":[{"name":"models/gemini-2.5-test","supportedGenerationMethods":["generateContent"],"thinking":false}]}"#),
        ]).await;
        let mut profile = AppSettings::preset_templates().remove(0);
        profile.kind = ProviderKind::GoogleGemini;
        profile.api_base = base;
        profile.api_key = "fixture-only-key".into();
        profile.model = "models/gemini-3-flash-test".into();
        crate::settings::test_provider_connection(&profile, CancellationToken::new())
            .await
            .unwrap();
        let list =
            crate::settings::fetch_provider_model_catalog(&profile, CancellationToken::new())
                .await
                .unwrap();
        assert_eq!(list.models, ["gemini-2.5-test", "gemini-3-flash-test"]);
        assert_eq!(
            list.metadata["gemini-3-flash-test"].context_window_tokens,
            Some(65536)
        );
        assert_eq!(
            list.metadata["gemini-2.5-test"].reasoning_levels,
            Some(vec![])
        );
        let requests = capture.await.unwrap();
        assert!(requests[0].starts_with("GET /v1beta/models/gemini-3-flash-test "));
        assert!(requests[1].starts_with("GET /v1beta/models?pageSize=100 "));
        assert!(requests[2].starts_with("GET /v1beta/models?pageSize=100&pageToken=next+test "));
        assert!(requests.iter().all(|req| {
            req.to_ascii_lowercase()
                .contains("x-goog-api-key: fixture-only-key")
        }));
    }

    #[test]
    fn incomplete_or_blocked_stream_never_emits_a_tool_call() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut parser = GeminiStream::default();
        parser.push(b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"echo\"}}]}}]}\n\n", &tx).unwrap();
        assert!(parser.finish("fixture", "gemini-fixture", &tx).is_err());
        assert!(rx.try_recv().is_err());
        let mut parser = GeminiStream::default();
        assert!(
            parser
                .push(
                    b"data: {\"promptFeedback\":{\"blockReason\":\"SAFETY\"}}\n\n",
                    &tx
                )
                .is_err()
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn max_tokens_without_calls_preserves_usage_but_never_completes() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut parser = GeminiStream::default();
        parser.push(b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"thinking\",\"thought\":true}]},\"finishReason\":\"MAX_TOKENS\"}]}\n\n", &tx).unwrap();
        parser.push(b"data: {\"usageMetadata\":{\"promptTokenCount\":12,\"candidatesTokenCount\":0,\"thoughtsTokenCount\":8}}\n\n", &tx).unwrap();
        assert!(matches!(
            parser.finish("fixture", "gemini-fixture", &tx),
            Err(LlmError::OutputLimit)
        ));
        assert_eq!(rx.try_recv().unwrap(), LlmStreamEvent::OutputStarted);
        assert_eq!(
            rx.try_recv().unwrap(),
            LlmStreamEvent::UsageSnapshot(ProviderUsage {
                prompt_tokens: Some(12),
                completion_tokens: Some(8),
                cache_read_tokens: None,
            })
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn max_tokens_with_buffered_call_reports_usage_without_dispatch() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut parser = GeminiStream::default();
        parser.push(b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"echo\",\"args\":{}}}]}}]}\n\n", &tx).unwrap();
        parser.push(b"data: {\"candidates\":[{\"finishReason\":\"MAX_TOKENS\"}],\"usageMetadata\":{\"promptTokenCount\":12,\"candidatesTokenCount\":8}}\n\n", &tx).unwrap();
        assert!(matches!(
            parser.finish("fixture", "gemini-fixture", &tx),
            Err(LlmError::OutputLimit)
        ));
        assert_eq!(
            rx.try_recv().unwrap(),
            LlmStreamEvent::UsageSnapshot(ProviderUsage {
                prompt_tokens: Some(12),
                completion_tokens: Some(8),
                cache_read_tokens: None,
            })
        );
        assert!(rx.try_recv().is_err(), "no ToolCall, continuation or Done");
    }

    #[test]
    fn explicit_malformed_function_finish_is_not_a_safety_refusal() {
        let (tx, _) = mpsc::unbounded_channel();
        let mut p = GeminiStream::default();
        assert!(matches!(
            p.push(
                b"data: {\"candidates\":[{\"finishReason\":\"MALFORMED_FUNCTION_CALL\"}]}\n\n",
                &tx
            ),
            Err(LlmError::InvalidToolBatch(_))
        ));
        let mut p = GeminiStream::default();
        assert!(!matches!(
            p.push(
                b"data: {\"candidates\":[{\"finishReason\":\"SAFETY\"}]}\n\n",
                &tx
            ),
            Err(LlmError::InvalidToolBatch(_))
        ));
    }
    #[test]
    fn endpoint_rejects_credentials_and_non_model_paths() {
        assert!(endpoint("https://user:secret@example.com/v1beta").is_err());
        assert!(endpoint("https://example.com/?key=secret").is_err());
        assert!(model_id("../other").is_none());
        assert_eq!(
            endpoint("https://example.com/").unwrap().as_str(),
            "https://example.com/v1beta"
        );
    }

    #[tokio::test]
    async fn retries_transient_503_and_emits_retrying_event() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = socket.read(&mut buf).await;
            socket
                .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbusy")
                .await
                .unwrap();
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = socket.read(&mut buf).await;
            let sse = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\"}]}\n\n";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                sse.len(),
                sse
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
        });
        let mut cfg = AgentConfig::new(".")
            .with_api_base(format!("http://{addr}/v1beta"))
            .with_api_key("fixture-key");
        cfg.proxy.set_mode(crate::config::NetworkProxyMode::Direct);
        let provider = GeminiProvider::from(&cfg).with_retry_policy(RetryPolicy {
            max_retries: 2,
            base_delay: Duration::from_millis(10),
            max_delay: Duration::from_millis(20),
            max_retry_after: Duration::from_millis(20),
        });
        let (tx, mut rx) = mpsc::unbounded_channel();
        provider
            .stream(
                LlmRequest::new("gemini-2.5-flash", vec![Message::user("hi")], vec![]),
                CancellationToken::new(),
                tx,
            )
            .await
            .unwrap();
        let mut saw_retry = false;
        let mut text = String::new();
        while let Ok(event) = rx.try_recv() {
            match event {
                LlmStreamEvent::Retrying {
                    attempt: 1, reason, ..
                } if reason == "HTTP 503" => saw_retry = true,
                LlmStreamEvent::TextDelta(delta) => text.push_str(&delta),
                _ => {}
            }
        }
        assert!(saw_retry);
        assert_eq!(text, "ok");
        server.await.unwrap();
    }
}
