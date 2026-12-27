//! Core error types: library failures (`CoreError`) and LLM transport failures (`LlmError`).

use thiserror::Error;

/// Failure of the agent runtime or its configuration.
#[derive(Debug, Error)]
pub enum CoreError {
    /// The agent workspace could not be opened.
    #[error("workspace error: {0}")]
    Workspace(#[from] quench_tools::ToolError),

    /// A required setting is missing or invalid.
    #[error("configuration error: {0}")]
    Config(String),

    /// The LLM provider failed.
    #[error("llm error: {0}")]
    Llm(#[from] LlmError),

    /// Persistent session storage failed.
    #[error("session store error: {0}")]
    Session(String),

    /// Worktree is dirty and requires explicit force removal.
    #[error("worktree `{path}` has uncommitted changes:\n{status}")]
    WorktreeDirty { path: String, status: String },

    /// Refused to merge because the main repository checkout has uncommitted changes.
    #[error("main repository `{path}` has uncommitted changes:\n{status}")]
    MainWorktreeDirty { path: String, status: String },

    /// Merging a worktree branch hit conflicts; the merge was aborted cleanly.
    #[error("merge conflict merging `{branch}` into `{base_branch}`: {}", conflicts.join(", "))]
    WorktreeMergeConflict {
        base_branch: String,
        branch: String,
        conflicts: Vec<String>,
    },

    /// An internal invariant was violated.
    #[error("agent error: {0}")]
    Agent(String),
}

/// Failure while talking to an OpenAI-compatible chat completion endpoint.
#[derive(Debug, Error)]
pub enum LlmError {
    /// Local protocol decoder rejected an incomplete tool batch before dispatch.
    /// Not a generic transport retry: only the checkpoint-aware interactive driver may repair it.
    #[error("{0}; no tools from this response were run")]
    InvalidToolBatch(String),
    /// The local decoder cannot identify one unambiguous complete call batch.
    /// Never permit executable regeneration from this rejected identity.
    #[error(
        "Provider returned ambiguous tool call identities; no tools from this response were run"
    )]
    AmbiguousToolIdentity,

    /// Explicit provider stop; never a transient transport failure.
    #[error("Provider content filter stopped the response; no tools were run")]
    ContentFiltered,
    /// The provider exhausted its output budget without a complete response.
    /// This is not a transport retry or permission to execute partial tools.
    #[error("Provider reached its output token limit without a complete response")]
    OutputLimit,
    /// The request could not be sent or the response could not be read at the transport layer.
    #[error("http error: {0}")]
    Http(String),

    /// The HTTP response body stream failed.
    #[error("stream error: {0}")]
    Stream(String),

    /// The server answered with a non-success status.
    #[error("api error: {0}")]
    Api(String),

    /// The provider is misconfigured (missing key, bad base url, ...).
    #[error("llm configuration error: {0}")]
    Config(String),

    /// The call was cancelled through its [`tokio_util::sync::CancellationToken`].
    #[error("llm call cancelled")]
    Cancelled,
}

impl LlmError {
    /// Returns `true` when the failure was caused by cancellation.
    pub fn is_cancelled(&self) -> bool {
        matches!(self, LlmError::Cancelled)
    }
}

/// Only a recognized interruption is safe to retry; never treat an arbitrary API or
/// validation error as a transport failure. Returned labels are safe to journal.
impl LlmError {
    pub(crate) fn retry_label(&self) -> Option<String> {
        let raw = match self {
            Self::Api(s) | Self::Stream(s) | Self::Http(s) => s,
            _ => return None,
        };
        let lower = raw.trim().to_ascii_lowercase();
        if let Some(c) = http_status(&lower) {
            return (matches!(c, 408 | 409 | 425 | 429) || (500..600).contains(&c))
                .then(|| format!("HTTP {c}"));
        }
        if permanent(&lower) {
            return None;
        }
        if lower == "受控账号服务器响应中断" {
            return Some(raw.trim().to_owned());
        }
        if lower == "unexpected eof" {
            return Some("unexpected EOF".into());
        }
        if let Some(seconds) = lower
            .strip_prefix("the provider sent nothing for ")
            .and_then(|s| s.strip_suffix('s'))
            .and_then(|s| s.parse::<u32>().ok())
        {
            return Some(format!("Provider idle for {seconds}s"));
        }
        if [
            "malformed sse data frame",
            "invalid responses event json",
            "invalid gemini sse payload",
            "invalid utf-8 in responses event",
        ]
        .iter()
        .any(|x| lower.contains(x))
        {
            return Some("Malformed SSE stream frame".into());
        }
        if [
            "stream ended without",
            "chat stream ended without",
            "anthropic stream ended without",
        ]
        .iter()
        .any(|x| lower.contains(x))
        {
            return Some("Stream ended prematurely".into());
        }
        if [
            "unexpected eof",
            "premature eof",
            "early eof",
            "stream interrupted",
            "stream was interrupted",
            "stream disconnected",
            "connection refused",
            "connection reset",
            "connection closed",
            "connection aborted",
            "broken pipe",
            "incomplete message",
            "timed out",
            "timeout",
            "upstream timeout",
            "read timeout",
            "connect timeout",
            "rate limit",
            "rate limited",
            "too many requests",
            "temporarily unavailable",
            "temporarily",
            "server is overloaded",
            "server is busy",
            "overloaded",
            "bad gateway",
            "service unavailable",
            "gateway timeout",
            "resource exhausted",
            "deadline exceeded",
            "try again",
            "tls",
            "handshake",
            "dns",
            "socket",
            "proxy",
            "channel closed",
            "服务过载",
            "服务繁忙",
            "服务暂时不可用",
            "请稍后重试",
            "response interrupted",
            "服务器响应中断",
            "上游响应中断",
            "连接超时",
            "请求超时",
            "连接重置",
            "连接中断",
            "连接被关闭",
            "网络错误",
            "网关超时",
            "error decoding response body",
            "error reading gemini response",
            "transport interrupted",
            "eof",
        ]
        .iter()
        .any(|x| lower.contains(x))
            || matches!(
                lower.as_str(),
                "server_error"
                    | "api_error"
                    | "overloaded_error"
                    | "rate_limit_error"
                    | "service_unavailable"
                    | "bad_gateway"
                    | "gateway_timeout"
                    | "timeout"
                    | "internal"
                    | "unavailable"
                    | "deadline_exceeded"
                    | "resource_exhausted"
                    | "provider temporarily unavailable"
                    | "busy"
            )
        {
            return Some("Temporary provider interruption".into());
        }
        // Gateways frequently use unclassified HTTP-200 error objects. An unknown model
        // transport/API failure gets the same finite budget; recognized permanent faults do not.
        Some("Provider request failed".into())
    }
}
fn permanent(lower: &str) -> bool {
    (lower.contains("model") && (lower.contains("not found") || lower.contains("not supported")))
        || [
            "context length",
            "context_length",
            "invalid request",
            "invalid_request",
            "invalid api key",
            "incorrect_api_key",
            "api key not valid",
            "invalid credential",
            "credential_error",
            "authorization denied",
            "auth_error",
            "bad_request",
            "modelnotfound",
            "invalid_api_key",
            "unauthorized",
            "forbidden",
            "permission",
            "access denied",
            "access_denied",
            "insufficient_quota",
            "billing",
            "model_not_found",
            "content_filter",
            "unauthenticated",
            "invalid_argument",
            "not_found",
            "content limit",
            "content policy",
            "invalid tool call",
            "invalid function call",
            "tool call lacks",
            "duplicate gemini",
            "duplicate function",
            "truncated or invalid",
            "not an object",
            "exceeds 4 mib",
            "exceeded its size limit",
            "too many gemini",
            "completed without its output",
            "not return an event stream",
            "maximum output token",
            "provider content filter",
            "blocked the prompt",
            "without a safe complete result",
            "llm task failed",
            "unsupported model",
            "model not available",
            "incorrect api key",
            "missing api key",
            "账号无权",
            "账户禁用",
            "密钥无效",
            "无效的密钥",
            "模型不存在",
            "不支持的模型",
            "余额不足",
            "invalid model",
            "model not found",
            "does not exist",
            "exceeded your current quota",
            "credit balance",
            "not authorized",
            "authentication",
            "额度不足",
            "无权限",
            "无权访问",
            "禁止访问",
            "鉴权失败",
            "上下文长度",
            "payload too large",
            "request entity too large",
            "entity too large",
            "request too large",
            "body too large",
            "request body too large",
            "file too large",
            "image too large",
            "image size exceeds",
            "too many images",
            "maximum number of images",
            "image limit exceeded",
            "exceeds image limit",
            "max images",
            "unsupported image",
            "invalid image",
            "does not support image",
            "vision not supported",
            "multimodal not supported",
            "请求体过大",
            "负载过大",
            "图片过大",
            "图像过大",
            "图片数量超出",
            "图片数量超过",
            "图片数量过多",
            "不支持图片",
            "不支持图像",
            "无法解析图片",
            "图片格式不支持",
        ]
        .iter()
        .any(|x| lower.contains(x))
}
fn http_status(s: &str) -> Option<u16> {
    // Only an adapter's actual status prefix, never an arbitrary number inside a body.
    let rest = s
        .strip_prefix("http ")
        .or_else(|| s.strip_prefix("api error: http "))
        .or_else(|| s.strip_prefix("responses endpoint returned http "))
        .or_else(|| s.strip_prefix("upstream returned http "))
        .or_else(|| s.strip_prefix("status "))?;
    let c = rest.split(|c: char| !c.is_ascii_digit()).next()?;
    if c.len() == 3 { c.parse().ok() } else { None }
}

/// Map structured protocol errors before a gateway's description loses the distinction
/// between an overloaded host and rejected authentication/context. Never copy arbitrary
/// protected adapter body text into cross-provider labels.
pub(crate) fn wire_error(err: &serde_json::Value, fallback: &str, public_message: bool) -> String {
    let codes = ["code", "type", "status"].map(|k| err.get(k).and_then(|v| v.as_str()));
    let msg = err
        .get("message")
        .and_then(|v| v.as_str())
        .or_else(|| err.as_str())
        .unwrap_or(fallback);
    if codes
        .iter()
        .flatten()
        .any(|v| permanent(&v.to_ascii_lowercase()))
    {
        return if public_message {
            format!(
                "invalid request: {}",
                msg.chars().take(400).collect::<String>()
            )
        } else {
            format!("{fallback}: invalid request")
        };
    }
    if permanent(&msg.to_ascii_lowercase()) {
        return if public_message {
            msg.chars().take(400).collect()
        } else {
            format!("{fallback}: invalid request")
        };
    }
    if let Some(code) = http_status(&msg.to_ascii_lowercase()) {
        return format!("HTTP {code}");
    }
    if let Some(code) = err
        .get("code")
        .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
        .filter(|n| (400..600).contains(n))
    {
        return format!("HTTP {code}");
    }
    let label = LlmError::Api(msg.chars().take(400).collect()).retry_label();
    if public_message || label.as_deref() == Some("受控账号服务器响应中断") {
        msg.chars().take(400).collect()
    } else {
        fallback.into()
    }
}

#[cfg(test)]
mod retry_tests {
    use super::*;
    #[test]
    fn transient_allowlist_does_not_reinterpret_permanent_errors_or_leak_proxy_details() {
        for text in [
            "HTTP 401 from host: 受控账号服务器响应中断",
            "HTTP 403 from host: 当前请求无权访问模型服务",
            "当前请求无权访问模型服务",
            "access denied: upstream gateway error 200114",
            "authentication_error: upstream timeout",
            "invalid_request_error: timeout",
            "context_length_exceeded: stream interrupted",
            "invalid_argument: connection reset",
            "insufficient_quota",
            "Model `foo` not found",
            "Responses reached the maximum output token limit",
            "Gemini blocked the prompt",
            "request entity too large",
            "too many images in request",
            "payload too large: timeout",
            "unsupported image format",
            "请求体过大，请减少图片数量",
        ] {
            assert!(LlmError::Api(text.into()).retry_label().is_none(), "{text}");
        }
        for text in [
            "unclassified gateway failure",
            "HTTP 408",
            "HTTP 429",
            "HTTP 503 from mock",
            "受控账号服务器响应中断",
            "connection reset by peer",
            "stream interrupted at https://private.example/?key=sentinel",
        ] {
            assert!(
                LlmError::Api(text.into())
                    .retry_label()
                    .is_some_and(|s| !s.contains("private.example")),
                "{text}"
            );
        }
        let issue =
            serde_json::json!({"type":"overloaded_error","message":"credit balance exhausted"});
        assert!(
            LlmError::Api(wire_error(&issue, "protected adapter", false))
                .retry_label()
                .is_none()
        );
        assert_eq!(
            LlmError::Api("malformed SSE data frame from provider: junk".into())
                .retry_label()
                .as_deref(),
            Some("Malformed SSE stream frame")
        );
        assert_eq!(
            LlmError::Api("Chat stream ended without a finish reason or [DONE]".into())
                .retry_label()
                .as_deref(),
            Some("Stream ended prematurely")
        );
        for text in [
            "HTTP 520 Cloudflare",
            "HTTP 524 timeout",
            "api error: HTTP 502 bad gateway",
            "upstream returned HTTP 503",
            "status 429 too many requests",
            "server is busy, please try again",
            "TLS handshake eof",
            "服务繁忙，请稍后重试",
            "网关超时",
        ] {
            assert!(
                LlmError::Stream(text.into()).retry_label().is_some(),
                "expected retryable: {text}"
            );
        }
    }
}
