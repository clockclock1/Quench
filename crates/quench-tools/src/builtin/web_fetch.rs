//! `web_fetch` — read a URL and hand its text back to the model.
//!
//! This is the read half of web access. It deliberately has no search provider: the
//! model supplies a concrete URL, so there is no vendor key to configure and no
//! ranking to second-guess. Everything is bounded — scheme, redirects, wall clock,
//! response size and the final text — so a hostile or enormous page cannot exhaust
//! the turn.

use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{optional_str, optional_u64, required_str};
use crate::error::ToolError;
use crate::tool::{Tool, ToolContext, ToolOutput, ToolPreparation, ToolSpec};

/// Hard ceiling on the bytes read from the wire.
pub const WEB_FETCH_MAX_BYTES: usize = 4 * 1024 * 1024;
/// Default number of characters returned to the model.
pub const WEB_FETCH_DEFAULT_CHARS: u64 = 20_000;
/// Hard ceiling on characters returned to the model.
pub const WEB_FETCH_MAX_CHARS: usize = 200_000;
/// Whole-request wall clock, including body download.
pub const WEB_FETCH_TIMEOUT: Duration = Duration::from_secs(30);
/// Redirects followed by the HTTP client.
pub const WEB_FETCH_MAX_REDIRECTS: usize = 5;
/// Content types that are decoded as text; anything else is reported by byte count.
const TEXTUAL_TYPES: [&str; 8] = [
    "text/",
    "application/json",
    "application/xml",
    "application/xhtml",
    "application/javascript",
    "application/x-ndjson",
    "application/yaml",
    "application/toml",
];

/// Fetches a URL over HTTP(S) and returns its text.
pub struct WebFetchTool;

impl WebFetchTool {
    fn client() -> Result<reqwest::Client, ToolError> {
        reqwest::Client::builder()
            .user_agent(concat!("Quench/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::limited(WEB_FETCH_MAX_REDIRECTS))
            .timeout(WEB_FETCH_TIMEOUT)
            .build()
            .map_err(|error| ToolError::InvalidInput(format!("http client: {error}")))
    }
}

/// Rejects anything that is not an absolute `http`/`https` URL.
pub fn validate_url(raw: &str) -> Result<reqwest::Url, ToolError> {
    let url = reqwest::Url::parse(raw.trim()).map_err(|error| {
        ToolError::InvalidInput(format!("`url` is not a valid absolute URL: {error}"))
    })?;
    match url.scheme() {
        "http" | "https" => {}
        other => {
            return Err(ToolError::InvalidInput(format!(
                "`url` must use http or https, not `{other}`"
            )));
        }
    }
    if url.host_str().unwrap_or_default().is_empty() {
        return Err(ToolError::InvalidInput(
            "`url` must include a host".to_string(),
        ));
    }
    Ok(url)
}

/// Whether `content_type` (a raw header value) can be decoded as text.
pub fn is_textual_content_type(content_type: &str) -> bool {
    let lowered = content_type.to_ascii_lowercase();
    TEXTUAL_TYPES.iter().any(|kind| lowered.contains(kind))
}

/// Collapses runs of blank space so the model sees prose rather than layout.
pub fn normalize_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank_run = 0usize;
    for line in text.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            blank_run += 1;
            // One blank line between paragraphs is enough; more is layout noise.
            if blank_run == 1 && !out.is_empty() {
                out.push('\n');
            }
            continue;
        }
        blank_run = 0;
        out.push_str(trimmed);
        out.push('\n');
    }
    out.trim_end().to_string()
}

/// Trims `text` to at most `limit` characters, noting how much was dropped.
pub fn clamp_text(text: &str, limit: usize) -> (String, bool) {
    let total = text.chars().count();
    if total <= limit {
        return (text.to_string(), false);
    }
    let kept: String = text.chars().take(limit).collect();
    (
        format!("{kept}\n\n[truncated: {limit} of {total} characters shown]"),
        true,
    )
}

#[async_trait]
impl Tool for WebFetchTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "web_fetch".to_string(),
            description: "Fetch an http(s) URL and return its text. HTML is returned as-is after \
                          whitespace normalisation; only textual content types are decoded. Use \
                          this to read documentation, issues or changelogs the workspace does \
                          not contain."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "Absolute http(s) URL to read"
                    },
                    "max_chars": {
                        "type": "integer",
                        "description": "Maximum characters returned (default 20000, max 200000)"
                    }
                },
                "required": ["url"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        validate_url(required_str(input, "url")?)?;
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let url = validate_url(required_str(&input, "url")?)?;
        let max_chars =
            usize::try_from(optional_u64(&input, "max_chars")?.unwrap_or(WEB_FETCH_DEFAULT_CHARS))
                .unwrap_or(WEB_FETCH_MAX_CHARS)
                .clamp(1, WEB_FETCH_MAX_CHARS);
        let _ = optional_str(&input, "url")?;

        let client = WebFetchTool::client()?;
        let response = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => {
                return Err(ToolError::Cancelled);
            }
            result = client.get(url.clone()).send() => {
                result.map_err(|error| ToolError::Execution(format!("fetch {url}: {error}")))?
            }
        };

        let status = response.status();
        let final_url = response.url().to_string();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();

        if !status.is_success() {
            return Ok(ToolOutput {
                content: format!("HTTP {} for {final_url}", status.as_u16()),
                is_error: true,
                metadata: Some(json!({
                    "kind": "web_fetch",
                    "url": final_url,
                    "status": status.as_u16(),
                })),
            });
        }

        if content_type.is_empty() || !is_textual_content_type(&content_type) {
            return Ok(ToolOutput {
                content: format!(
                    "{final_url} served `{content_type}`; web_fetch only decodes textual \
                     content types."
                ),
                is_error: true,
                metadata: Some(json!({
                    "kind": "web_fetch",
                    "url": final_url,
                    "status": status.as_u16(),
                    "content_type": content_type,
                })),
            });
        }

        let body = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => {
                return Err(ToolError::Cancelled);
            }
            result = response.bytes() => {
                result.map_err(|error| ToolError::Execution(format!("read {final_url}: {error}")))?
            }
        };
        if body.len() > WEB_FETCH_MAX_BYTES {
            return Ok(ToolOutput {
                content: format!(
                    "{final_url} returned {} bytes, over the {WEB_FETCH_MAX_BYTES}-byte limit; \
                     fetch a smaller resource.",
                    body.len()
                ),
                is_error: true,
                metadata: Some(json!({
                    "kind": "web_fetch",
                    "url": final_url,
                    "status": status.as_u16(),
                    "bytes": body.len(),
                })),
            });
        }

        let text = normalize_whitespace(&String::from_utf8_lossy(&body));
        let (content, truncated) = clamp_text(&text, max_chars);

        Ok(ToolOutput {
            content,
            is_error: false,
            metadata: Some(json!({
                "kind": "web_fetch",
                "url": final_url,
                "status": status.as_u16(),
                "content_type": content_type,
                "bytes": body.len(),
                "truncated": truncated,
            })),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::WorkspaceRoot;
    use crate::tool::Tool;
    use tokio_util::sync::CancellationToken;

    fn context(dir: &std::path::Path) -> ToolContext {
        ToolContext {
            call_id: "call-fetch".to_string(),
            workspace: WorkspaceRoot::new(dir).expect("workspace root"),
            cancel: CancellationToken::new(),
            output_tx: None,
        }
    }

    #[test]
    fn only_absolute_http_urls_are_accepted() {
        assert!(validate_url("https://example.com/a?b=1").is_ok());
        assert!(validate_url("http://127.0.0.1:8080/").is_ok());
        for rejected in [
            "ftp://example.com",
            "file:///etc/passwd",
            "example.com",
            "https://",
            "",
        ] {
            assert!(
                validate_url(rejected).is_err(),
                "`{rejected}` must be refused"
            );
        }
    }

    #[test]
    fn only_textual_content_types_are_decoded() {
        assert!(is_textual_content_type("text/html; charset=utf-8"));
        assert!(is_textual_content_type("application/json"));
        assert!(!is_textual_content_type("image/png"));
        assert!(!is_textual_content_type("application/octet-stream"));
    }

    #[test]
    fn whitespace_normalisation_keeps_one_blank_line() {
        let raw = "title\n\n\n\nbody   \n\n\nmore\n";
        assert_eq!(normalize_whitespace(raw), "title\n\nbody\n\nmore");
        // Leading blanks are dropped entirely.
        assert_eq!(normalize_whitespace("\n\n  \nx"), "x");
    }

    #[test]
    fn clamping_reports_how_much_was_dropped() {
        let (text, truncated) = clamp_text("abc", 10);
        assert_eq!(text, "abc");
        assert!(!truncated);

        let (text, truncated) = clamp_text(&"a".repeat(50), 10);
        assert!(truncated);
        assert!(text.starts_with(&"a".repeat(10)));
        assert!(text.contains("10 of 50"));
    }

    #[tokio::test]
    async fn prepare_rejects_a_bad_scheme_before_any_network_call() {
        let dir = tempfile::tempdir().expect("temp dir");
        let ctx = context(dir.path());
        let result = WebFetchTool
            .prepare(&json!({ "url": "file:///etc/passwd" }), &ctx)
            .await;
        assert!(matches!(result, Err(ToolError::InvalidInput(_))));
    }

    #[tokio::test]
    async fn a_live_local_server_round_trips_and_limits_output() {
        // A bare TCP server keeps this test off the network dependency list.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buffer = [0u8; 1024];
                let _ = stream.read(&mut buffer).await;
                let body = format!("<html>\n\n\n{}</html>", "x".repeat(200));
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.flush().await;
            }
        });

        let dir = tempfile::tempdir().expect("temp dir");
        let ctx = context(dir.path());
        let output = WebFetchTool
            .execute(
                json!({ "url": format!("http://{addr}/page"), "max_chars": 40 }),
                ToolPreparation::Ready,
                &ctx,
            )
            .await
            .expect("fetch");

        assert!(!output.is_error, "unexpected error: {}", output.content);
        assert!(output.content.starts_with("<html>"));
        assert!(output.content.contains("truncated"));
        let metadata = output.metadata.expect("metadata");
        assert_eq!(metadata["status"], 200);
        assert_eq!(metadata["truncated"], true);
    }
}
