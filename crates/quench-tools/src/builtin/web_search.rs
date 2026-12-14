//! `web_search` — search the web using configurable providers (DuckDuckGo HTML,
//! SearXNG, Tavily, or Brave Search) and return compact, structured results to the model.
//!
//! Defaults to DuckDuckGo's no-key HTML lite endpoint so search works out of the box,
//! while allowing users to switch to a self-hosted SearXNG instance or an API-backed
//! provider (`Tavily`, `Brave`) in settings or environment variables.

use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{optional_str, optional_u64, required_str};
use crate::error::ToolError;
use crate::tool::{Tool, ToolContext, ToolOutput, ToolPreparation, ToolSpec};

/// Default number of search hits returned per query.
pub const WEB_SEARCH_DEFAULT_RESULTS: usize = 6;
/// Hard ceiling on search hits returned per query.
pub const WEB_SEARCH_MAX_RESULTS: usize = 15;
/// Whole-request wall clock timeout for web search queries.
pub const WEB_SEARCH_TIMEOUT: Duration = Duration::from_secs(20);
/// Maximum length of a single search query in characters.
pub const WEB_SEARCH_MAX_QUERY_CHARS: usize = 512;

/// Search backend used by [`WebSearchTool`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WebSearchBackend {
    /// Zero-configuration DuckDuckGo HTML endpoint (`https://html.duckduckgo.com/html/`).
    #[default]
    DuckDuckGo,
    /// Self-hosted SearXNG JSON search endpoint (`<base_url>/search?format=json`).
    Searxng {
        /// Base URL of the SearXNG instance (e.g. `http://127.0.0.1:8080`).
        base_url: String,
    },
    /// Tavily Search API (`https://api.tavily.com/search`).
    Tavily {
        /// Tavily API key (`tvly-...`).
        api_key: String,
    },
    /// Brave Search API (`https://api.search.brave.com/res/v1/web/search`).
    Brave {
        /// Brave Search subscription token.
        api_key: String,
    },
}

/// One normalized web search hit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSearchHit {
    /// Page title.
    pub title: String,
    /// Resolved target URL.
    pub url: String,
    /// Short excerpt / snippet returned by the search provider.
    pub snippet: String,
}

/// Built-in web search tool.
#[derive(Debug, Clone, Default)]
pub struct WebSearchTool {
    backend: WebSearchBackend,
}

impl WebSearchTool {
    /// Creates a tool using the default DuckDuckGo backend.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a tool configured with a specific search backend.
    pub fn with_backend(backend: WebSearchBackend) -> Self {
        Self { backend }
    }

    /// Active search backend.
    pub fn backend(&self) -> &WebSearchBackend {
        &self.backend
    }

    fn client() -> Result<reqwest::Client, ToolError> {
        reqwest::Client::builder()
            .user_agent(concat!(
                "Mozilla/5.0 (compatible; Quench/",
                env!("CARGO_PKG_VERSION"),
                "; +https://github.com/clockclock1/Quench)"
            ))
            .redirect(reqwest::redirect::Policy::limited(5))
            .timeout(WEB_SEARCH_TIMEOUT)
            .build()
            .map_err(|error| ToolError::InvalidInput(format!("http client: {error}")))
    }

    async fn run_query(
        &self,
        query: &str,
        max_results: usize,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Vec<WebSearchHit>, ToolError> {
        let client = Self::client()?;
        let effective_backend = self.resolve_backend();
        let fut = async {
            match effective_backend {
                WebSearchBackend::DuckDuckGo => {
                    let resp = client
                        .get("https://html.duckduckgo.com/html/")
                        .query(&[("q", query)])
                        .send()
                        .await
                        .map_err(|e| ToolError::InvalidInput(format!("web_search request: {e}")))?;
                    let status = resp.status();
                    let body = resp
                        .text()
                        .await
                        .map_err(|e| ToolError::InvalidInput(format!("web_search body: {e}")))?;
                    if !status.is_success() {
                        return Err(ToolError::InvalidInput(format!(
                            "DuckDuckGo search returned HTTP {}",
                            status.as_u16()
                        )));
                    }
                    Ok(parse_duckduckgo_html(&body, max_results))
                }
                WebSearchBackend::Searxng { base_url } => {
                    let trimmed = base_url.trim().trim_end_matches('/');
                    let url = format!("{trimmed}/search");
                    let resp = client
                        .get(&url)
                        .query(&[("q", query), ("format", "json")])
                        .send()
                        .await
                        .map_err(|e| ToolError::InvalidInput(format!("searxng request: {e}")))?;
                    let status = resp.status();
                    let body = resp
                        .text()
                        .await
                        .map_err(|e| ToolError::InvalidInput(format!("searxng body: {e}")))?;
                    if !status.is_success() {
                        return Err(ToolError::InvalidInput(format!(
                            "SearXNG returned HTTP {}",
                            status.as_u16()
                        )));
                    }
                    parse_searxng_json(&body, max_results)
                }
                WebSearchBackend::Tavily { api_key } => {
                    let payload = json!({
                        "api_key": api_key,
                        "query": query,
                        "max_results": max_results,
                        "search_depth": "basic"
                    });
                    let resp = client
                        .post("https://api.tavily.com/search")
                        .json(&payload)
                        .send()
                        .await
                        .map_err(|e| ToolError::InvalidInput(format!("tavily request: {e}")))?;
                    let status = resp.status();
                    let body = resp
                        .text()
                        .await
                        .map_err(|e| ToolError::InvalidInput(format!("tavily body: {e}")))?;
                    if !status.is_success() {
                        return Err(ToolError::InvalidInput(format!(
                            "Tavily returned HTTP {}",
                            status.as_u16()
                        )));
                    }
                    parse_tavily_json(&body, max_results)
                }
                WebSearchBackend::Brave { api_key } => {
                    let resp = client
                        .get("https://api.search.brave.com/res/v1/web/search")
                        .header("X-Subscription-Token", api_key)
                        .header("Accept", "application/json")
                        .query(&[("q", query), ("count", &max_results.to_string())])
                        .send()
                        .await
                        .map_err(|e| ToolError::InvalidInput(format!("brave request: {e}")))?;
                    let status = resp.status();
                    let body = resp
                        .text()
                        .await
                        .map_err(|e| ToolError::InvalidInput(format!("brave body: {e}")))?;
                    if !status.is_success() {
                        return Err(ToolError::InvalidInput(format!(
                            "Brave Search returned HTTP {}",
                            status.as_u16()
                        )));
                    }
                    parse_brave_json(&body, max_results)
                }
            }
        };

        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(ToolError::Cancelled),
            res = fut => res,
        }
    }

    fn resolve_backend(&self) -> WebSearchBackend {
        if !matches!(self.backend, WebSearchBackend::DuckDuckGo) {
            return self.backend.clone();
        }
        if let Ok(key) = std::env::var("QUENCH_TAVILY_API_KEY")
            && !key.trim().is_empty()
        {
            return WebSearchBackend::Tavily {
                api_key: key.trim().to_string(),
            };
        }
        if let Ok(key) = std::env::var("QUENCH_BRAVE_API_KEY")
            && !key.trim().is_empty()
        {
            return WebSearchBackend::Brave {
                api_key: key.trim().to_string(),
            };
        }
        if let Ok(url) = std::env::var("QUENCH_SEARXNG_URL")
            && !url.trim().is_empty()
        {
            return WebSearchBackend::Searxng {
                base_url: url.trim().to_string(),
            };
        }
        WebSearchBackend::DuckDuckGo
    }
}

/// Validates and normalizes a search query (optionally scoped by domain).
pub fn build_effective_query(raw: &str, domain: Option<&str>) -> Result<String, ToolError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ToolError::InvalidInput(
            "`query` must not be empty".to_string(),
        ));
    }
    let combined = match domain.map(str::trim).filter(|d| !d.is_empty()) {
        Some(site) => {
            let clean = site
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .trim_end_matches('/');
            format!("site:{clean} {trimmed}")
        }
        None => trimmed.to_string(),
    };
    if combined.chars().count() > WEB_SEARCH_MAX_QUERY_CHARS {
        return Err(ToolError::InvalidInput(format!(
            "`query` exceeds {WEB_SEARCH_MAX_QUERY_CHARS} characters"
        )));
    }
    Ok(combined)
}

/// Formats search hits as a concise markdown list for the LLM.
pub fn format_search_hits(query: &str, hits: &[WebSearchHit]) -> String {
    if hits.is_empty() {
        return format!("No web search results found for `{query}`.");
    }
    let mut out = format!(
        "Web search results for `{query}` ({} results):\n\n",
        hits.len()
    );
    for (idx, hit) in hits.iter().enumerate() {
        out.push_str(&format!(
            "{}. **{}**\n   URL: {}\n",
            idx + 1,
            hit.title,
            hit.url
        ));
        if !hit.snippet.is_empty() {
            out.push_str(&format!("   {}\n", hit.snippet));
        }
        out.push('\n');
    }
    out.trim_end().to_string()
}

/// Parses DuckDuckGo's HTML endpoint output into normalized search hits.
pub fn parse_duckduckgo_html(html: &str, max_results: usize) -> Vec<WebSearchHit> {
    let mut hits = Vec::new();
    let mut cursor = 0usize;
    while hits.len() < max_results {
        let Some(anchor_rel) = html[cursor..].find("result__a") else {
            break;
        };
        let anchor_pos = cursor + anchor_rel;
        let tag_start = html[..anchor_pos].rfind('<').unwrap_or(anchor_pos);
        let Some(tag_end_rel) = html[anchor_pos..].find('>') else {
            break;
        };
        let tag_end = anchor_pos + tag_end_rel;
        let open_tag = &html[tag_start..=tag_end];
        let href = extract_attr(open_tag, "href").unwrap_or_default();
        let resolved_url = decode_duckduckgo_redirect(&href);

        let content_start = tag_end + 1;
        let Some(close_rel) = html[content_start..].find("</a>") else {
            break;
        };
        let raw_title = &html[content_start..content_start + close_rel];
        let title = collapse_inline_whitespace(&decode_html_entities(&strip_html_tags(raw_title)));

        let next_cursor = content_start + close_rel + 4;
        // Look ahead for the next `result__snippet` before the next `result__a`.
        let next_anchor = html[next_cursor..]
            .find("result__a")
            .map(|rel| next_cursor + rel)
            .unwrap_or(html.len());
        let block = &html[next_cursor..next_anchor];
        let snippet = extract_ddg_snippet(block);

        cursor = next_cursor;
        if !title.is_empty() && !resolved_url.is_empty() {
            hits.push(WebSearchHit {
                title,
                url: resolved_url,
                snippet,
            });
        }
    }
    hits
}

fn extract_ddg_snippet(block: &str) -> String {
    let Some(pos) = block.find("result__snippet") else {
        return String::new();
    };
    let Some(gt) = block[pos..].find('>') else {
        return String::new();
    };
    let start = pos + gt + 1;
    let end = block[start..]
        .find("</a>")
        .or_else(|| block[start..].find("</div>"))
        .or_else(|| block[start..].find("</span>"))
        .map(|rel| start + rel)
        .unwrap_or(block.len());
    collapse_inline_whitespace(&decode_html_entities(&strip_html_tags(&block[start..end])))
}

/// Decodes DuckDuckGo redirect links (`//duckduckgo.com/l/?uddg=...`) into target URLs.
pub fn decode_duckduckgo_redirect(href: &str) -> String {
    let decoded_entities = decode_html_entities(href.trim());
    let normalized = if decoded_entities.starts_with("//") {
        format!("https:{decoded_entities}")
    } else {
        decoded_entities
    };
    if let Ok(parsed) = reqwest::Url::parse(&normalized) {
        for (key, value) in parsed.query_pairs() {
            if key == "uddg" && !value.trim().is_empty() {
                return value.into_owned();
            }
        }
    }
    normalized
}

/// Parses SearXNG JSON search response.
pub fn parse_searxng_json(raw: &str, max_results: usize) -> Result<Vec<WebSearchHit>, ToolError> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|e| ToolError::InvalidInput(format!("invalid SearXNG JSON: {e}")))?;
    let mut hits = Vec::new();
    if let Some(items) = value.get("results").and_then(Value::as_array) {
        for item in items.iter().take(max_results) {
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let url = item
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let snippet = item
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            if !title.is_empty() && !url.is_empty() {
                hits.push(WebSearchHit {
                    title,
                    url,
                    snippet: collapse_inline_whitespace(&snippet),
                });
            }
        }
    }
    Ok(hits)
}

/// Parses Tavily JSON search response.
pub fn parse_tavily_json(raw: &str, max_results: usize) -> Result<Vec<WebSearchHit>, ToolError> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|e| ToolError::InvalidInput(format!("invalid Tavily JSON: {e}")))?;
    let mut hits = Vec::new();
    if let Some(items) = value.get("results").and_then(Value::as_array) {
        for item in items.iter().take(max_results) {
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let url = item
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let snippet = item
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            if !title.is_empty() && !url.is_empty() {
                hits.push(WebSearchHit {
                    title,
                    url,
                    snippet: collapse_inline_whitespace(&snippet),
                });
            }
        }
    }
    Ok(hits)
}

/// Parses Brave Search JSON response.
pub fn parse_brave_json(raw: &str, max_results: usize) -> Result<Vec<WebSearchHit>, ToolError> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|e| ToolError::InvalidInput(format!("invalid Brave JSON: {e}")))?;
    let mut hits = Vec::new();
    if let Some(items) = value
        .get("web")
        .and_then(|w| w.get("results"))
        .and_then(Value::as_array)
    {
        for item in items.iter().take(max_results) {
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let url = item
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let snippet = item
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            if !title.is_empty() && !url.is_empty() {
                hits.push(WebSearchHit {
                    title,
                    url,
                    snippet: collapse_inline_whitespace(&snippet),
                });
            }
        }
    }
    Ok(hits)
}

fn extract_attr(tag: &str, name: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let needle = format!("{name}={quote}");
        if let Some(pos) = tag.find(&needle) {
            let start = pos + needle.len();
            if let Some(end) = tag[start..].find(quote) {
                return Some(tag[start..start + end].to_string());
            }
        }
    }
    None
}

fn strip_html_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn decode_html_entities(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&nbsp;", " ")
}

fn collapse_inline_whitespace(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[async_trait]
impl Tool for WebSearchTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "web_search".to_string(),
            description: "Search the public web for up-to-date documentation, APIs, issues, or \
                          facts. Returns ranked titles, URLs, and snippets. Follow up with \
                          `web_fetch` when you need the full text of a specific URL."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Search query keywords."
                    },
                    "max_results": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": WEB_SEARCH_MAX_RESULTS,
                        "description": "Maximum results to return (default 6, max 15)."
                    },
                    "domain": {
                        "type": "string",
                        "description": "Optional domain to restrict search results (e.g. `docs.rs`)."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let query = required_str(input, "query")?;
        let domain = optional_str(input, "domain")?;
        let _ = build_effective_query(query, domain)?;
        if let Some(limit) = optional_u64(input, "max_results")?
            && (limit == 0 || limit as usize > WEB_SEARCH_MAX_RESULTS)
        {
            return Err(ToolError::InvalidInput(format!(
                "`max_results` must be between 1 and {WEB_SEARCH_MAX_RESULTS}"
            )));
        }
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let raw_query = required_str(&input, "query")?;
        let domain = optional_str(&input, "domain")?;
        let query = build_effective_query(raw_query, domain)?;
        let max_results = optional_u64(&input, "max_results")?
            .map(|n| (n as usize).clamp(1, WEB_SEARCH_MAX_RESULTS))
            .unwrap_or(WEB_SEARCH_DEFAULT_RESULTS);

        let hits = self.run_query(&query, max_results, &ctx.cancel).await?;
        let count = hits.len();
        Ok(ToolOutput {
            content: format_search_hits(&query, &hits),
            is_error: false,
            metadata: Some(json!({
                "query": query,
                "count": count,
            })),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_domain_scoped_query() {
        let q = build_effective_query("rust gpui list", Some("https://docs.rs/")).unwrap();
        assert_eq!(q, "site:docs.rs rust gpui list");
        assert!(build_effective_query("   ", None).is_err());
    }

    #[test]
    fn decodes_duckduckgo_redirect_and_html_results() {
        let html = r##"
            <div class="result">
              <a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fdocs.rs%2Ftokio%2F&amp;rut=1">
                <b>Tokio</b> &amp; Async Rust
              </a>
              <a class="result__snippet" href="#">An asynchronous runtime for <b>Rust</b>.</a>
            </div>
            <div class="result">
              <a class="result__a" href="https://example.org/guide">Example Guide</a>
              <div class="result__snippet">Second   snippet   here.</div>
            </div>
        "##;
        let hits = parse_duckduckgo_html(html, 5);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "Tokio & Async Rust");
        assert_eq!(hits[0].url, "https://docs.rs/tokio/");
        assert_eq!(hits[0].snippet, "An asynchronous runtime for Rust.");
        assert_eq!(hits[1].url, "https://example.org/guide");
        assert_eq!(hits[1].snippet, "Second snippet here.");
    }

    #[test]
    fn parses_searxng_tavily_and_brave_json() {
        let searx = r#"{"results":[{"title":"Rust","url":"https://rust-lang.org","content":"Fast  safe"}]}"#;
        let hits = parse_searxng_json(searx, 5).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].snippet, "Fast safe");

        let tavily =
            r#"{"results":[{"title":"Docs","url":"https://docs.rs","content":"Crate docs"}]}"#;
        let hits = parse_tavily_json(tavily, 5).unwrap();
        assert_eq!(hits[0].url, "https://docs.rs");

        let brave = r#"{"web":{"results":[{"title":"Brave Hit","url":"https://brave.com","description":"Private search"}]}}"#;
        let hits = parse_brave_json(brave, 5).unwrap();
        assert_eq!(hits[0].title, "Brave Hit");
        assert_eq!(hits[0].snippet, "Private search");
    }

    #[test]
    fn formats_hits_cleanly() {
        let formatted = format_search_hits(
            "quench",
            &[WebSearchHit {
                title: "Quench".into(),
                url: "https://example.com".into(),
                snippet: "Native Rust agent".into(),
            }],
        );
        assert!(formatted.contains("1. **Quench**"));
        assert!(formatted.contains("URL: https://example.com"));
        assert!(formatted.contains("Native Rust agent"));
    }
}
