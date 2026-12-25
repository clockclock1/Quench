//! Native OpenAI Responses transport. Tools run locally; no provider-side state is required.

use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::{Url, header};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::config::{AgentConfig, ThinkingLevel};
use crate::conversation::{ProviderContinuation, Role, ToolCall};
use crate::error::LlmError;
use crate::settings::ModelRequestPolicy;

use super::{
    LlmProvider, LlmRequest, LlmStreamEvent, ProviderUsage, RetryPolicy,
    openai::{
        backoff_delay, is_local_endpoint, is_retryable_error, is_retryable_status,
        parse_retry_after,
    },
    token,
};

const PROTOCOL: &str = "openai-responses";
const MAX_EVENT_BYTES: usize = 16 * 1024 * 1024;

/// Join an API root with /responses, accepting an already complete endpoint.
pub fn responses_url(base: &str) -> Result<Url, LlmError> {
    let invalid = || {
        LlmError::Config(
            "Responses needs an HTTP(S) API URL without credentials, query, or fragment".into(),
        )
    };
    let mut url = Url::parse(base.trim()).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    let suffix = url.path().trim_end_matches('/');
    let path = if suffix.ends_with("/responses") {
        suffix.to_owned()
    } else {
        format!("{suffix}/responses")
    };
    url.set_path(&path);
    Ok(url)
}

/// Provider for the native Responses API (API-key or local endpoint).
pub struct OpenAiResponsesProvider {
    transport: Result<(super::AdaptiveHttpClient, Url), LlmError>,
    key: String,
    headers: Vec<(String, String)>,
    policy: ModelRequestPolicy,
    idle_secs: u32,
    retry: RetryPolicy,
}

impl OpenAiResponsesProvider {
    /// Builder helper: overrides the transient HTTP retry policy.
    pub fn with_retry_policy(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }
}

impl From<&AgentConfig> for OpenAiResponsesProvider {
    fn from(config: &AgentConfig) -> Self {
        let transport = responses_url(&config.api_base).and_then(|endpoint| {
            super::AdaptiveHttpClient::new(
                Some(&config.proxy),
                None,
                Some(Duration::from_secs(15)),
                true,
            )
            .map(|client| (client, endpoint))
            .map_err(|_| LlmError::Config("Responses HTTP client could not be configured".into()))
        });
        Self {
            transport,
            key: config.api_key.clone(),
            headers: config.headers.clone(),
            policy: config.model_request_policy.clone(),
            idle_secs: config.model_idle_timeout_secs,
            retry: RetryPolicy::default(),
        }
    }
}

fn build_body(request: &LlmRequest, endpoint: &str, allow_effort: bool) -> Value {
    let mut input = Vec::new();
    for message in &request.messages {
        match message.role {
            Role::System => input.push(json!({
                "role": "system", "content": message.content
            })),
            Role::User => {
                let mut parts = Vec::new();
                if !message.content.is_empty() || message.images.is_empty() {
                    parts.push(json!({"type":"input_text","text":message.content}));
                }
                parts.extend(
                    message.images.iter().map(
                        |image| json!({"type":"input_image","image_url":image,"detail":"auto"}),
                    ),
                );
                input.push(json!({"role":"user","content":parts}));
            }
            Role::Assistant => {
                if let Some(state) = &message.provider_continuation
                    && state.provider == PROTOCOL
                    && state.endpoint == endpoint
                    && state.model == request.model
                    && !state.items.is_empty()
                {
                    input.extend(state.items.iter().cloned());
                } else {
                    if !message.content.is_empty() {
                        input.push(json!({"role":"assistant","content":message.content}));
                    }
                    input.extend(message.tool_calls.iter().map(|call| {
                        json!({
                            "type":"function_call","call_id":call.id,
                            "name":call.name,"arguments":call.arguments
                        })
                    }));
                }
            }
            Role::Tool => {
                if let Some(id) = &message.tool_call_id {
                    let output = if message.images.is_empty() {
                        json!(message.content)
                    } else {
                        let mut parts = vec![json!({"type":"input_text","text":message.content})];
                        parts.extend(message.images.iter().map(
                            |image| json!({"type":"input_image","image_url":image,"detail":"auto"}),
                        ));
                        json!(parts)
                    };
                    input.push(json!({
                        "type":"function_call_output","call_id":id,"output":output
                    }));
                }
            }
        }
    }
    let mut body = json!({"model":request.model,"input":input,"stream":true,"store":false});
    if let Some(limit) = request.max_output_tokens {
        body["max_output_tokens"] = json!(limit);
    }
    if allow_effort && let Some(effort) = responses_effort(request.thinking_level) {
        body["reasoning"] = json!({"effort":effort});
        body["include"] = json!(["reasoning.encrypted_content"]);
    }
    if !request.tools.is_empty() {
        body["tools"] = Value::Array(
            request
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "type":"function", "name":tool.name, "description":tool.description,
                        "parameters":tool.parameters_schema, "strict":false
                    })
                })
                .collect(),
        );
        body["tool_choice"] = json!("auto");
        // Let the provider choose whether it can emit a batch. Local scheduling still
        // serializes any dependency, mutation or unresolved approval in that batch.
    }
    body
}

fn responses_effort(level: ThinkingLevel) -> Option<&'static str> {
    match level {
        // Off leaves the default alone for older models/routes that reject effort:none.
        ThinkingLevel::Off | ThinkingLevel::Max => None,
        other => other.openai_effort(),
    }
}

#[derive(Default)]
struct Events {
    pending: Vec<u8>,
    data: String,
}

impl Events {
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<Value>, LlmError> {
        let mut frames = Vec::new();
        for chunk in bytes.split_inclusive(|b| *b == b'\n') {
            if self.pending.len() + self.data.len() + chunk.len() > MAX_EVENT_BYTES {
                return Err(LlmError::Stream(
                    "Responses event exceeded its size limit".into(),
                ));
            }
            self.pending.extend_from_slice(chunk);
            if self.pending.last() != Some(&b'\n') {
                continue;
            }
            let line = std::mem::take(&mut self.pending);
            let line = std::str::from_utf8(&line)
                .map_err(|_| LlmError::Stream("invalid UTF-8 in Responses event".into()))?
                .trim_end_matches(['\r', '\n']);
            if line.is_empty() && !self.data.is_empty() {
                let raw = std::mem::take(&mut self.data);
                let trimmed = raw.trim();
                if trimmed == "[DONE]" || super::is_ignorable_sse_noise(trimmed) {
                    continue;
                }
                let parsed: Value = serde_json::from_str(trimmed)
                    .map_err(|_| LlmError::Stream("invalid Responses event JSON".into()))?;
                if super::is_ignorable_sse_json(&parsed) {
                    continue;
                }
                frames.push(parsed);
            } else if let Some(data) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(data.strip_prefix(' ').unwrap_or(data));
            }
        }
        Ok(frames)
    }
}

fn response_usage(usage: &Value) -> Option<ProviderUsage> {
    ProviderUsage {
        prompt_tokens: token(usage, "input_tokens"),
        completion_tokens: token(usage, "output_tokens"),
        cache_read_tokens: token(&usage["input_tokens_details"], "cached_tokens"),
    }
    .reported()
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.is_empty())
}

/// Only a plain, function-only response is eligible here. Output containing a refusal,
/// reasoning, hosted actions or opaque continuation state is never repaired by this path.
fn plain_function_output(response: &Value) -> bool {
    response["output"].as_array().is_some_and(|items| {
        !items.is_empty() && items.iter().all(|item| item["type"] == "function_call")
    })
}
fn completed(
    frame: &Value,
    endpoint: &str,
    model: &str,
    streamed_text: bool,
    sink: &mpsc::UnboundedSender<LlmStreamEvent>,
) -> Result<(), LlmError> {
    let response = &frame["response"];
    let output = response["output"]
        .as_array()
        .ok_or_else(|| LlmError::Stream("Responses completed without its output list".into()))?;
    if plain_function_output(response) {
        // Validate all plain function identities before examining any arguments:
        // a later ambiguous id must not be masked by an earlier broken argument.
        let mut ids = std::collections::BTreeSet::new();
        if output.iter().any(|item| {
            nonempty(&item["name"]).is_none()
                || nonempty(&item["call_id"]).is_none_or(|id| !ids.insert(id))
        }) {
            return Err(LlmError::AmbiguousToolIdentity);
        }
    }
    let mut items = Vec::new();
    let mut calls = Vec::new();
    let mut fallback = Vec::new();
    let mut ids = std::collections::BTreeSet::new();
    for item in output {
        match item["type"].as_str() {
            Some("function_call") => {
                if item["status"]
                    .as_str()
                    .is_some_and(|status| status != "completed")
                {
                    return Err(if plain_function_output(response) {
                        LlmError::InvalidToolBatch("Incomplete Responses tool batch".into())
                    } else {
                        LlmError::Api("Responses returned an invalid function call".into())
                    });
                }
                let invalid = || {
                    if plain_function_output(response) {
                        LlmError::InvalidToolBatch("Invalid Responses tool batch".into())
                    } else {
                        LlmError::Api("Responses returned an invalid function call".into())
                    }
                };
                let id = nonempty(&item["call_id"])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(invalid)?;
                let name = nonempty(&item["name"])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(invalid)?;
                let raw_args = match item.get("arguments") {
                    None | Some(Value::Null) => "{}".to_owned(),
                    Some(Value::String(s)) => s.clone(),
                    Some(other) if other.is_object() => other.to_string(),
                    _ => return Err(invalid()),
                };
                let args = super::normalize_tool_arguments(&raw_args);
                if !ids.insert(id)
                    || !serde_json::from_str::<Value>(&args).is_ok_and(|v| v.is_object())
                {
                    return Err(invalid());
                }
                calls.push(ToolCall::new(id, name, args.clone()));
                items.push(
                    json!({"type":"function_call","call_id":id,"name":name,"arguments":args}),
                );
            }
            Some("message") if item["role"] == "assistant" => {
                if !streamed_text && let Some(parts) = item["content"].as_array() {
                    fallback.extend(parts.iter().filter_map(|part| match part["type"].as_str() {
                        Some("output_text") => nonempty(&part["text"]),
                        Some("refusal") => nonempty(&part["refusal"]),
                        _ => None,
                    }));
                }
                items.push(item.clone());
            }
            Some("reasoning") if nonempty(&item["encrypted_content"]).is_some() => {
                items.push(item.clone());
            }
            _ => {}
        }
    }
    for text in fallback {
        let _ = sink.send(LlmStreamEvent::BufferedText(text.into()));
    }
    if let Some(usage) = response_usage(&response["usage"]) {
        let _ = sink.send(LlmStreamEvent::UsageSnapshot(usage));
    }
    if !items.is_empty() {
        let _ = sink.send(LlmStreamEvent::ProviderContinuation(ProviderContinuation {
            provider: PROTOCOL.into(),
            model: model.into(),
            endpoint: endpoint.into(),
            items,
        }));
    }
    for call in calls {
        let _ = sink.send(LlmStreamEvent::ToolCall(call));
    }
    let _ = sink.send(LlmStreamEvent::Done);
    Ok(())
}

#[async_trait]
impl LlmProvider for OpenAiResponsesProvider {
    async fn stream(
        &self,
        mut request: LlmRequest,
        cancel: CancellationToken,
        sink: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        let (adaptive, endpoint) = self
            .transport
            .as_ref()
            .map_err(|err| LlmError::Config(err.to_string()))?;
        if self.key.trim().is_empty() && !is_local_endpoint(endpoint.as_str()) {
            return Err(LlmError::Config(
                "Responses provider API key is missing".into(),
            ));
        }
        request.apply_model_policy(&self.policy);
        let mut validated_headers = Vec::with_capacity(self.headers.len());
        for (name, value) in &self.headers {
            // Always keep the configured route and selected authentication authoritative.
            let name = header::HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| LlmError::Config("invalid Responses request header name".into()))?;
            if !matches!(
                name,
                header::AUTHORIZATION
                    | header::HOST
                    | header::CONTENT_LENGTH
                    | header::CONTENT_TYPE
                    | header::ACCEPT
                    | header::TRANSFER_ENCODING
            ) {
                validated_headers.push((name, value.as_str()));
            }
        }
        let body = build_body(
            &request,
            endpoint.as_str(),
            self.policy.sends_reasoning_effort(&request.model),
        );
        let mut attempt: u32 = 0;
        let reply = loop {
            let client = adaptive.client()?;
            let mut http = super::apply_client_headers(
                client
                    .post(endpoint.clone())
                    .header(header::ACCEPT, "text/event-stream"),
            );
            if !self.key.trim().is_empty() {
                http = http.bearer_auth(&self.key);
            }
            for (name, value) in &validated_headers {
                http = http.header(name.clone(), *value);
            }
            let outcome = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(LlmError::Cancelled),
                result = super::model_io(self.idle_secs, http.json(&body).send()) => result?,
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
                            "Responses endpoint returned HTTP {}",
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
                        return Err(LlmError::Http(
                            "Responses request could not reach the configured API".into(),
                        ));
                    }
                    let _ = adaptive.refresh();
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
                "retrying responses request"
            );
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(LlmError::Cancelled),
                _ = tokio::time::sleep(delay) => {}
            }
            attempt += 1;
        };
        if !reply
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .is_some_and(|v| {
                v.split(';')
                    .next()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case("text/event-stream"))
            })
        {
            return Err(LlmError::Stream(
                "Responses endpoint did not return an event stream".into(),
            ));
        }
        let mut stream = reply.bytes_stream();
        let mut frames = Events::default();
        let mut streamed_text = false;
        let mut saw_refusal = false;
        let mut output_started = false;
        loop {
            let chunk = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(LlmError::Cancelled),
                result = super::model_io(self.idle_secs, stream.next()) => result.map_err(|e|if saw_refusal{LlmError::ContentFiltered}else{e})?,
            };
            let Some(chunk) = chunk else {
                if saw_refusal {
                    return Err(LlmError::ContentFiltered);
                }
                return Err(LlmError::Stream(
                    "Responses stream ended without response.completed".into(),
                ));
            };
            let chunk = chunk.map_err(|_| {
                if saw_refusal {
                    LlmError::ContentFiltered
                } else {
                    LlmError::Stream("Responses stream interrupted".into())
                }
            })?;
            for frame in frames.push(&chunk).map_err(|e| {
                if saw_refusal {
                    LlmError::ContentFiltered
                } else {
                    e
                }
            })? {
                match frame["type"].as_str() {
                    Some("response.output_text.delta" | "response.refusal.delta") => {
                        saw_refusal |= frame["type"] == "response.refusal.delta";
                        if let Some(delta) = nonempty(&frame["delta"]) {
                            streamed_text = true;
                            output_started = true;
                            let _ = sink.send(LlmStreamEvent::TextDelta(delta.into()));
                        }
                    }
                    Some("response.reasoning_summary_text.delta") => {
                        if let Some(delta) = nonempty(&frame["delta"]) {
                            output_started = true;
                            let _ = sink.send(LlmStreamEvent::ReasoningDelta(delta.into()));
                        }
                    }
                    Some("response.function_call_arguments.delta")
                        if !output_started && nonempty(&frame["delta"]).is_some() =>
                    {
                        output_started = true;
                        let _ = sink.send(LlmStreamEvent::OutputStarted);
                    }
                    Some("response.completed") => {
                        let output = frame["response"]["output"].as_array();
                        if output.is_some_and(|items| {
                            items.iter().any(|i| i["type"] == "function_call")
                                && (saw_refusal
                                    || items
                                        .iter()
                                        .filter_map(|i| i["content"].as_array())
                                        .flatten()
                                        .any(|part| part["type"] == "refusal"))
                        }) {
                            return Err(LlmError::ContentFiltered);
                        }
                        let result = completed(
                            &frame,
                            endpoint.as_str(),
                            &request.model,
                            streamed_text,
                            &sink,
                        );
                        return result.map_err(|e| {
                            if saw_refusal {
                                LlmError::ContentFiltered
                            } else {
                                e
                            }
                        });
                    }
                    Some("response.incomplete") => {
                        if let Some(usage) = response_usage(&frame["response"]["usage"]) {
                            let _ = sink.send(LlmStreamEvent::UsageSnapshot(usage));
                        }
                        if saw_refusal
                            || frame["response"]["incomplete_details"]["reason"] == "content_filter"
                        {
                            return Err(LlmError::ContentFiltered);
                        }
                        if frame["response"]["incomplete_details"]["reason"] == "max_output_tokens"
                        {
                            return Err(LlmError::OutputLimit);
                        }
                        return Err(LlmError::Api(
                            "Responses provider ended the generation before completion".into(),
                        ));
                    }
                    Some("response.failed" | "error") => {
                        if saw_refusal {
                            return Err(LlmError::ContentFiltered);
                        }
                        let issue = frame
                            .pointer("/response/error")
                            .or_else(|| frame.get("error"))
                            .unwrap_or(&frame);
                        return Err(LlmError::Api(crate::error::wire_error(
                            issue,
                            "Responses provider reported an unsuccessful generation",
                            false,
                        )));
                    }
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responses_native_screenshot_is_function_output_content() {
        let call = crate::ToolCall::new("shot", "browser_screenshot", "{}");
        let mut result = crate::Message::tool(&call, "saved screenshot");
        result.images.push("data:image/png;base64,YQ==".into());
        let request = crate::LlmRequest::new("fixture", vec![result], vec![]);
        let body = build_body(&request, "http://fixture", false);
        assert_eq!(body["input"][0]["type"], "function_call_output");
        assert_eq!(body["input"][0]["call_id"], "shot");
        assert_eq!(body["input"][0]["output"][1]["type"], "input_image");
        assert_eq!(
            body["input"][0]["output"][1]["image_url"],
            "data:image/png;base64,YQ=="
        );
    }
    use crate::conversation::Message;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    #[test]
    fn responses_usage_uses_reported_counts_without_double_counting_details() {
        assert_eq!(
            response_usage(&json!({
                "input_tokens":32, "input_tokens_details":{"cached_tokens":12, "cache_write_tokens":3},
                "output_tokens":8, "output_tokens_details":{"reasoning_tokens":2}
            })),
            Some(ProviderUsage {
                prompt_tokens: Some(32),
                completion_tokens: Some(8),
                cache_read_tokens: Some(12)
            })
        );
        assert_eq!(
            response_usage(&json!({"input_tokens":0})),
            Some(ProviderUsage {
                prompt_tokens: Some(0),
                ..Default::default()
            })
        );
        assert_eq!(
            response_usage(&json!({"input_tokens":4294967296_u64, "output_tokens":"3"})),
            None
        );
        assert_eq!(response_usage(&json!({"total_tokens":200})), None);
    }

    #[test]
    fn completed_text_without_deltas_is_not_a_timed_token() {
        let (sink, mut events) = mpsc::unbounded_channel();
        let frame = json!({"response":{"output":[{"type":"message","role":"assistant",
            "content":[{"type":"output_text","text":"buffered"}]}]}});
        completed(&frame, "local", "model", false, &sink).unwrap();
        assert_eq!(
            events.try_recv().unwrap(),
            LlmStreamEvent::BufferedText("buffered".into())
        );
    }

    #[test]
    fn accepts_exact_and_base_routes_and_refuses_ambiguous_targets() {
        for base in [
            "http://127.0.0.1:4123/v1/",
            "http://127.0.0.1:4123/v1/responses/",
        ] {
            assert_eq!(
                responses_url(base).unwrap().as_str(),
                "http://127.0.0.1:4123/v1/responses"
            );
        }
        for invalid in [
            "https://example.com/v1?api_key=example",
            "https://u:p@example.com/v1",
            "https://example.com/v1#fragment",
            "file:///v1",
        ] {
            assert!(responses_url(invalid).is_err());
        }
    }

    #[test]
    fn projections_use_native_fields_and_only_replay_matching_routes() {
        let continuation = ProviderContinuation {
            provider: PROTOCOL.into(),
            model: "fixture".into(),
            endpoint: "route-a".into(),
            items: vec![
                json!({"type":"reasoning","id":"rs_mock","summary":[],"encrypted_content":"mock-opaque"}),
            ],
        };
        let call = ToolCall::new("call_f", "read_fixture", "{}");
        let req = LlmRequest::new(
            "fixture",
            vec![
                Message::system("system"),
                Message::user_with_images("picture", vec!["data:image/png;base64,fixture".into()]),
                Message::assistant("prior", vec![call.clone()])
                    .with_provider_continuation(Some(continuation)),
                Message::tool(&call, "42"),
            ],
            vec![quench_tools::ToolSpec {
                name: "read_fixture".into(),
                description: "read a fixture".into(),
                parameters_schema: json!({"type":"object","properties":{}}),
            }],
        )
        .with_thinking_level(ThinkingLevel::High)
        .with_max_output_tokens(Some(512));

        let body = build_body(&req, "route-a", true);
        assert!(body.get("messages").is_none());
        assert_eq!(body["store"], false);
        assert_eq!(body["input"][1]["content"][1]["type"], "input_image");
        assert_eq!(body["input"][2]["encrypted_content"], "mock-opaque");
        assert_eq!(body["input"][3]["type"], "function_call_output");
        assert_eq!(body["tools"][0]["strict"], false);
        assert!(body.get("parallel_tool_calls").is_none());
        assert_eq!(body["reasoning"]["effort"], "high");
        assert_eq!(body["max_output_tokens"], 512);
        let other_route = build_body(&req, "route-b", false);
        assert!(!other_route.to_string().contains("mock-opaque"));
        assert_eq!(other_route["input"][3]["type"], "function_call");
        assert!(other_route.get("reasoning").is_none());
        assert!(
            !serde_json::to_string(&req.messages)
                .unwrap()
                .contains("mock-opaque")
        );
    }

    #[test]
    fn repair_requires_a_plain_terminal_function_batch() {
        let function =
            json!({"type":"function_call","call_id":"c","name":"fixture","arguments":"{"});
        let bad = json!({"response":{"output":[function]}});
        let (tx, mut rx) = mpsc::unbounded_channel();
        assert!(matches!(
            completed(&bad, "local", "fixture", false, &tx),
            Err(LlmError::InvalidToolBatch(_))
        ));
        assert!(rx.try_recv().is_err());
        let opaque = json!({"response":{"output":[{"type":"reasoning","encrypted_content":"fixture"},function]}});
        assert!(!matches!(
            completed(&opaque, "local", "fixture", false, &tx),
            Err(LlmError::InvalidToolBatch(_))
        ));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn completed_response_delivers_ordered_tool_batch_once_or_none_on_invalid_ids() {
        let item = |id: &str| json!({"type":"function_call","call_id":id,"name":"read_file","arguments":"{}","status":"completed"});
        for (ids, valid) in [(["first", "next"], true), (["same", "same"], false)] {
            let frame = json!({"response":{"output":ids.map(item)}});
            let (sink, mut rx) = mpsc::unbounded_channel();
            assert_eq!(
                completed(&frame, "fixture", "model", false, &sink).is_ok(),
                valid
            );
            let mut got = Vec::new();
            while let Ok(event) = rx.try_recv() {
                if let LlmStreamEvent::ToolCall(call) = event {
                    got.push(call.id);
                }
            }
            if valid {
                assert_eq!(got, ids);
            } else {
                assert!(got.is_empty());
            }
        }
    }

    #[test]
    fn ambiguous_plain_response_identity_precedes_bad_arguments() {
        for (id, name) in [("same", "read_file"), ("", "read_file"), ("other", "")] {
            let first =
                json!({"type":"function_call","call_id":"same","name":"read_file","arguments":"{"});
            let second = json!({"type":"function_call","call_id":id,"name":name,"arguments":"{}"});
            for output in [
                json!([first.clone(), second.clone()]),
                json!([second.clone(), first.clone()]),
            ] {
                let (sink, mut rx) = mpsc::unbounded_channel();
                let frame = json!({"response":{"output":output}});
                assert!(matches!(
                    completed(&frame, "local", "fixture", false, &sink),
                    Err(LlmError::AmbiguousToolIdentity)
                ));
                assert!(rx.try_recv().is_err());
            }
        }
    }

    #[test]
    fn stream_frames_support_fragmented_utf8_and_multiline_sse() {
        let raw = ": ping\r\nevent: response.output_text.delta\r\ndata: {\"type\":\"response.output_text.delta\",\r\ndata: \"delta\":\"好\"}\r\n\r\n";
        let mut frames = Events::default();
        let mut all = Vec::new();
        for byte in raw.as_bytes() {
            all.extend(frames.push(std::slice::from_ref(byte)).unwrap());
        }
        assert_eq!(
            all,
            vec![json!({"type":"response.output_text.delta","delta":"好"})]
        );
    }

    async fn read_wire(socket: &mut TcpStream) -> (String, Value) {
        let mut bytes = Vec::new();
        loop {
            let mut buf = [0; 4096];
            let length = socket.read(&mut buf).await.unwrap();
            assert!(length > 0 && bytes.len() < 64 * 1024);
            bytes.extend_from_slice(&buf[..length]);
            let Some(start) = bytes.windows(4).position(|p| p == b"\r\n\r\n") else {
                continue;
            };
            let header = String::from_utf8(bytes[..start].to_vec()).unwrap();
            let body_size: usize = header
                .lines()
                .find_map(|line| {
                    let (name, val) = line.split_once(':')?;
                    if name.eq_ignore_ascii_case("content-length") {
                        val.trim().parse().ok()
                    } else {
                        None
                    }
                })
                .unwrap();
            if bytes.len() >= start + 4 + body_size {
                return (
                    header,
                    serde_json::from_slice(&bytes[start + 4..start + 4 + body_size]).unwrap(),
                );
            }
        }
    }

    async fn reply_wire(socket: &mut TcpStream, events: &[Value]) {
        let body = events
            .iter()
            .map(|e| format!("data: {e}\r\n\r\n"))
            .collect::<String>();
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn actual_wire_tools_and_usage_and_truncated_stream() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let (head, body) = read_wire(&mut socket).await;
                assert!(head.starts_with("POST /v1/responses HTTP/1.1"));
                assert!(head.to_ascii_lowercase().contains("authorization: bearer local-fixture"));
                assert_eq!(body["input"][0]["content"][0]["text"], "hello");
                reply_wire(&mut socket, &[
                    json!({"type":"response.function_call_arguments.delta","delta":"{"}),
                    json!({"type":"response.function_call_arguments.delta","delta":"}"}),
                    json!({"type":"response.reasoning_summary_text.delta","delta":"planning"}),
                    json!({"type":"response.output_text.delta","delta":"checking"}),
                    json!({"type":"response.completed","response":{
                        "output":[
                            {"type":"reasoning","id":"rs_mock","summary":[],"encrypted_content":"opaque fixture"},
                            {"type":"function_call","id":"fc_mock","call_id":"call_f","name":"read_fixture","arguments":"{}","status":"completed"}
                        ],
                        "usage":{"input_tokens":32,"output_tokens":6}
                    }}),
                ]).await;
                let (mut socket, _) = listener.accept().await.unwrap();
                let (_, body) = read_wire(&mut socket).await;
                assert_eq!(body["input"][1]["encrypted_content"], "opaque fixture");
                assert_eq!(body["input"][2]["call_id"], "call_f");
                assert_eq!(body["input"][3]["output"], "fixture answer");
                reply_wire(&mut socket, &[
                    json!({"type":"response.output_item.done","item":{"type":"function_call","name":"must_not_run","call_id":"bad","arguments":"{}"}}),
                ]).await;
            });
            let mut cfg=AgentConfig::new(".").with_api_base(format!("http://{addr}/v1")).with_api_key("local-fixture");
            cfg.proxy.set_mode(crate::config::NetworkProxyMode::Direct);
            let provider = OpenAiResponsesProvider::from(&cfg);
            let (tx, mut rx) = mpsc::unbounded_channel();
            let prompt = Message::user("hello");
            provider.stream(
                LlmRequest::new("fixture", vec![prompt.clone()], vec![]).with_thinking_level(ThinkingLevel::High),
                CancellationToken::new(),tx
            ).await.unwrap();
            let mut state=None;
            let mut call=None;
            let mut done=false;
            let mut started=0;
            let mut usage=false;
            let mut text=false;
            while let Ok(event) = rx.try_recv() {
                match event {
                    LlmStreamEvent::ProviderContinuation(value) => state=Some(value),
                    LlmStreamEvent::ToolCall(value) => call=Some(value),
                    LlmStreamEvent::Done => done=true,
                    LlmStreamEvent::OutputStarted => started+=1,
                    LlmStreamEvent::UsageSnapshot(ProviderUsage { prompt_tokens:Some(32), completion_tokens:Some(6), cache_read_tokens:None }) => usage=true,
                    LlmStreamEvent::TextDelta(value) if value=="checking" => text=true,
                    _ => {}
                }
            }
            assert!(text && done && usage);
            assert_eq!(started, 1);
            let call=call.unwrap();
            let messages = vec![prompt, Message::assistant("checking",vec![call.clone()])
                .with_provider_continuation(state), Message::tool(&call,"fixture answer")];
            let (tx, mut rx) = mpsc::unbounded_channel();
            let result = provider.stream(LlmRequest::new("fixture",messages,vec![]),CancellationToken::new(),tx).await;
            assert!(matches!(result, Err(LlmError::Stream(_))));
            assert!(rx.try_recv().is_err());
            server.await.unwrap();
        }).await.unwrap();
    }

    #[tokio::test]
    async fn retries_transient_429_and_emits_retrying_event() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let _ = read_wire(&mut socket).await;
                socket
                    .write_all(b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbusy")
                    .await
                    .unwrap();
                let (mut socket, _) = listener.accept().await.unwrap();
                let _ = read_wire(&mut socket).await;
                reply_wire(
                    &mut socket,
                    &[
                        json!({"type":"response.output_text.delta","delta":"recovered"}),
                        json!({"type":"response.completed","response":{"output":[]}}),
                    ],
                )
                .await;
            });
            let mut cfg = AgentConfig::new(".")
                .with_api_base(format!("http://{addr}/v1"))
                .with_api_key("local-fixture");
            cfg.proxy.set_mode(crate::config::NetworkProxyMode::Direct);
            let provider = OpenAiResponsesProvider::from(&cfg).with_retry_policy(RetryPolicy {
                max_retries: 2,
                base_delay: Duration::from_millis(10),
                max_delay: Duration::from_millis(20),
                max_retry_after: Duration::from_millis(20),
            });
            let (tx, mut rx) = mpsc::unbounded_channel();
            provider
                .stream(
                    LlmRequest::new("fixture", vec![Message::user("hi")], vec![]),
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
                        attempt: 1,
                        reason,
                        ..
                    } if reason == "HTTP 429" => saw_retry = true,
                    LlmStreamEvent::TextDelta(delta) => text.push_str(&delta),
                    _ => {}
                }
            }
            assert!(saw_retry);
            assert_eq!(text, "recovered");
            server.await.unwrap();
        })
        .await
        .unwrap();
    }
}
