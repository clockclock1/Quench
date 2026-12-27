//! LLM abstraction: request/response types and the provider trait.

use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use quench_tools::ToolSpec;

use crate::conversation::{Message, ToolCall};
use crate::error::LlmError;

pub mod anthropic;
pub mod dsml;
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

/// Canonical snapshot of the operating environment's current proxy configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemProxySnapshot {
    /// No system or environment proxy is active — connect strictly directly.
    Direct,
    /// Active system proxy endpoints with optional normalized comma-separated bypass rules.
    Proxied {
        http: Option<String>,
        https: Option<String>,
        all: Option<String>,
        no_proxy: String,
    },
}

/// Parses Windows `ProxyServer` registry strings (`127.0.0.1:7890`,
/// `http://127.0.0.1:7890`, `http=127.0.0.1:7890;https=127.0.0.1:7891;socks=127.0.0.1:7892`).
#[cfg(any(windows, test))]
pub(crate) fn parse_windows_proxy_server(
    raw: &str,
) -> (Option<String>, Option<String>, Option<String>) {
    let normalize = |value: &str, default_scheme: &str| -> Option<String> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.contains("://") {
            Some(trimmed.to_string())
        } else {
            Some(format!("{default_scheme}://{trimmed}"))
        }
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (None, None, None);
    }
    if !trimmed.contains('=') {
        return (None, None, normalize(trimmed, "http"));
    }
    let mut http = None;
    let mut https = None;
    let mut all = None;
    for entry in trimmed.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        let Some((scheme, addr)) = entry.split_once('=') else {
            continue;
        };
        let scheme = scheme.trim().to_ascii_lowercase();
        let addr = addr.trim();
        match scheme.as_str() {
            "http" => http = normalize(addr, "http"),
            "https" => https = normalize(addr, "http"),
            "socks" | "socks5" | "socks5h" if all.is_none() => {
                all = normalize(addr, "socks5h");
            }
            "socks4" | "socks4a" if all.is_none() => {
                all = normalize(addr, "socks4a");
            }
            _ => {}
        }
    }
    (http, https, all)
}

/// Normalizes a Windows `ProxyOverride` or `NO_PROXY` string into comma-separated hosts,
/// translating `<local>` to loopback hosts.
pub(crate) fn normalize_proxy_override(raw: &str) -> String {
    let mut out = Vec::new();
    for part in raw
        .split([';', ','])
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if part.eq_ignore_ascii_case("<local>") {
            for host in ["localhost", "127.0.0.1", "::1"] {
                if !out.iter().any(|h: &String| h.eq_ignore_ascii_case(host)) {
                    out.push(host.to_string());
                }
            }
        } else if !out.iter().any(|h: &String| h.eq_ignore_ascii_case(part)) {
            out.push(part.to_string());
        }
    }
    out.join(",")
}

fn env_var_non_empty(keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| std::env::var(key).ok())
        .map(|val| val.trim().to_string())
        .filter(|val| !val.is_empty())
}

#[cfg(windows)]
fn read_windows_system_proxy() -> Option<SystemProxySnapshot> {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, REG_SZ, RegCloseKey, RegOpenKeyExW,
        RegQueryValueExW,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let subkey = wide(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
        let status = RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey);
        if status != 0 {
            return None;
        }
        let read_dword = |name: &str| -> Option<u32> {
            let name_w = wide(name);
            let mut val: u32 = 0;
            let mut len = std::mem::size_of::<u32>() as u32;
            let mut kind: u32 = 0;
            let res = RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                std::ptr::null(),
                &mut kind,
                (&mut val as *mut u32).cast::<u8>(),
                &mut len,
            );
            (res == 0 && kind == REG_DWORD && len == 4).then_some(val)
        };
        let read_string = |name: &str| -> Option<String> {
            let name_w = wide(name);
            let mut len: u32 = 0;
            let mut kind: u32 = 0;
            let probe = RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                std::ptr::null(),
                &mut kind,
                std::ptr::null_mut(),
                &mut len,
            );
            if probe != 0 || kind != REG_SZ || len == 0 || len > 16 * 1024 {
                return None;
            }
            let units = (len as usize).div_ceil(2);
            let mut buf = vec![0u16; units];
            let res = RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                std::ptr::null(),
                &mut kind,
                buf.as_mut_ptr().cast::<u8>(),
                &mut len,
            );
            if res != 0 {
                return None;
            }
            let trimmed = buf
                .iter()
                .position(|&c| c == 0)
                .map_or(&buf[..], |end| &buf[..end]);
            Some(String::from_utf16_lossy(trimmed).trim().to_string())
        };

        let enabled = read_dword("ProxyEnable").unwrap_or(0) != 0;
        let server = if enabled {
            read_string("ProxyServer")
        } else {
            None
        };
        let override_raw = if enabled {
            read_string("ProxyOverride").unwrap_or_default()
        } else {
            String::new()
        };
        RegCloseKey(hkey);

        if !enabled {
            return Some(SystemProxySnapshot::Direct);
        }
        let Some(server) = server.filter(|s| !s.is_empty()) else {
            return Some(SystemProxySnapshot::Direct);
        };
        let (http, https, all) = parse_windows_proxy_server(&server);
        if http.is_none() && https.is_none() && all.is_none() {
            return Some(SystemProxySnapshot::Direct);
        }
        Some(SystemProxySnapshot::Proxied {
            http,
            https,
            all,
            no_proxy: normalize_proxy_override(&override_raw),
        })
    }
}

/// Reads the live OS/environment proxy state without caching stale startup snapshots.
pub fn current_system_proxy() -> SystemProxySnapshot {
    let http = env_var_non_empty(&["HTTP_PROXY", "http_proxy"]);
    let https = env_var_non_empty(&["HTTPS_PROXY", "https_proxy"]);
    let all = env_var_non_empty(&["ALL_PROXY", "all_proxy"]);
    if http.is_some() || https.is_some() || all.is_some() {
        let no_proxy = env_var_non_empty(&["NO_PROXY", "no_proxy"])
            .map(|raw| normalize_proxy_override(&raw))
            .unwrap_or_default();
        return SystemProxySnapshot::Proxied {
            http,
            https,
            all,
            no_proxy,
        };
    }
    #[cfg(windows)]
    if let Some(snapshot) = read_windows_system_proxy() {
        return snapshot;
    }
    SystemProxySnapshot::Direct
}

fn apply_proxy_snapshot(
    mut builder: reqwest::ClientBuilder,
    snapshot: &SystemProxySnapshot,
) -> Result<reqwest::ClientBuilder, LlmError> {
    match snapshot {
        SystemProxySnapshot::Direct => {
            builder = builder.no_proxy();
        }
        SystemProxySnapshot::Proxied {
            http,
            https,
            all,
            no_proxy,
        } => {
            // Clear reqwest's startup-cached system proxy so we apply the exact live snapshot.
            builder = builder.no_proxy();
            let attach_no_proxy = |proxy: reqwest::Proxy| {
                if no_proxy.trim().is_empty() {
                    proxy
                } else {
                    proxy.no_proxy(reqwest::NoProxy::from_string(no_proxy.trim()))
                }
            };
            if let Some(url) = all {
                let p = reqwest::Proxy::all(url)
                    .map_err(|_| LlmError::Config("invalid system ALL_PROXY URL".into()))?;
                builder = builder.proxy(attach_no_proxy(p));
            }
            if let Some(url) = http {
                let p = reqwest::Proxy::http(url)
                    .map_err(|_| LlmError::Config("invalid system HTTP_PROXY URL".into()))?;
                builder = builder.proxy(attach_no_proxy(p));
            }
            if let Some(url) = https {
                let p = reqwest::Proxy::https(url)
                    .map_err(|_| LlmError::Config("invalid system HTTPS_PROXY URL".into()))?;
                builder = builder.proxy(attach_no_proxy(p));
            }
        }
    }
    Ok(builder)
}

fn redact_proxy_snapshot_for_log(snapshot: &SystemProxySnapshot) -> &'static str {
    match snapshot {
        SystemProxySnapshot::Direct => "direct",
        SystemProxySnapshot::Proxied { .. } => "proxied",
    }
}

/// Thread-safe, self-healing HTTP client wrapper that detects live OS system proxy changes
/// (ON → OFF, OFF → ON, or port updates) and rebuilds the underlying `reqwest::Client`
/// transparently without dropping the active session.
#[derive(Clone)]
pub(crate) struct AdaptiveHttpClient {
    proxy: Option<crate::config::NetworkProxyConfig>,
    timeout: Option<std::time::Duration>,
    connect_timeout: Option<std::time::Duration>,
    no_redirects: bool,
    snapshot_fn: std::sync::Arc<dyn Fn() -> SystemProxySnapshot + Send + Sync>,
    state: std::sync::Arc<std::sync::RwLock<(SystemProxySnapshot, reqwest::Client)>>,
}

impl AdaptiveHttpClient {
    pub(crate) fn new(
        proxy: Option<&crate::config::NetworkProxyConfig>,
        timeout: Option<std::time::Duration>,
        connect_timeout: Option<std::time::Duration>,
        no_redirects: bool,
    ) -> Result<Self, LlmError> {
        Self::with_snapshot_source(
            proxy,
            timeout,
            connect_timeout,
            no_redirects,
            std::sync::Arc::new(current_system_proxy),
        )
    }

    pub(crate) fn with_snapshot_source(
        proxy: Option<&crate::config::NetworkProxyConfig>,
        timeout: Option<std::time::Duration>,
        connect_timeout: Option<std::time::Duration>,
        no_redirects: bool,
        snapshot_fn: std::sync::Arc<dyn Fn() -> SystemProxySnapshot + Send + Sync>,
    ) -> Result<Self, LlmError> {
        let proxy_owned = proxy.cloned();
        let initial_snapshot = if matches!(
            proxy_owned.as_ref().map(|p| p.mode()),
            None | Some(crate::config::NetworkProxyMode::System)
        ) {
            snapshot_fn()
        } else {
            SystemProxySnapshot::Direct
        };
        let client = Self::build_client(
            proxy_owned.as_ref(),
            &initial_snapshot,
            timeout,
            connect_timeout,
            no_redirects,
        )?;
        Ok(Self {
            proxy: proxy_owned,
            timeout,
            connect_timeout,
            no_redirects,
            snapshot_fn,
            state: std::sync::Arc::new(std::sync::RwLock::new((initial_snapshot, client))),
        })
    }

    pub(crate) fn fallback_error(proxy: Option<&crate::config::NetworkProxyConfig>) -> Self {
        Self {
            proxy: proxy.cloned(),
            timeout: None,
            connect_timeout: Some(std::time::Duration::from_secs(15)),
            no_redirects: false,
            snapshot_fn: std::sync::Arc::new(current_system_proxy),
            state: std::sync::Arc::new(std::sync::RwLock::new((
                SystemProxySnapshot::Direct,
                reqwest::Client::new(),
            ))),
        }
    }

    fn is_system_mode(&self) -> bool {
        matches!(
            self.proxy.as_ref().map(|p| p.mode()),
            None | Some(crate::config::NetworkProxyMode::System)
        )
    }

    fn build_client(
        proxy: Option<&crate::config::NetworkProxyConfig>,
        snapshot: &SystemProxySnapshot,
        timeout: Option<std::time::Duration>,
        connect_timeout: Option<std::time::Duration>,
        no_redirects: bool,
    ) -> Result<reqwest::Client, LlmError> {
        let mut builder =
            reqwest::Client::builder().user_agent(concat!("quench/", env!("CARGO_PKG_VERSION")));
        builder = builder
            .tcp_keepalive(std::time::Duration::from_secs(30))
            .pool_idle_timeout(std::time::Duration::from_secs(45));
        if let Some(ct) = connect_timeout {
            builder = builder.connect_timeout(ct);
        } else {
            builder = builder.connect_timeout(std::time::Duration::from_secs(15));
        }
        if let Some(t) = timeout {
            builder = builder.timeout(t);
        }
        if no_redirects {
            builder = builder.redirect(reqwest::redirect::Policy::none());
        }
        match proxy.map(|c| c.mode()) {
            Some(crate::config::NetworkProxyMode::Direct) => {
                builder = builder.no_proxy();
            }
            Some(crate::config::NetworkProxyMode::Custom) => {
                let cfg = proxy.expect("custom mode implies Some");
                let mut req_proxy = validate_custom_proxy_url(&cfg.url)?;
                if !cfg.no_proxy.trim().is_empty() {
                    req_proxy =
                        req_proxy.no_proxy(reqwest::NoProxy::from_string(cfg.no_proxy.trim()));
                }
                builder = builder.proxy(req_proxy);
            }
            None | Some(crate::config::NetworkProxyMode::System) => {
                builder = apply_proxy_snapshot(builder, snapshot)?;
            }
        }
        builder
            .build()
            .map_err(|error| LlmError::Config(format!("failed to build http client: {error}")))
    }

    /// Returns a `reqwest::Client` reflecting the latest OS system proxy state.
    pub(crate) fn client(&self) -> Result<reqwest::Client, LlmError> {
        if !self.is_system_mode() {
            let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
            return Ok(guard.1.clone());
        }
        let current = (self.snapshot_fn)();
        {
            let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
            if guard.0 == current {
                return Ok(guard.1.clone());
            }
        }
        let new_client = Self::build_client(
            self.proxy.as_ref(),
            &current,
            self.timeout,
            self.connect_timeout,
            self.no_redirects,
        )?;
        let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
        if guard.0 != current {
            tracing::info!(
                from = redact_proxy_snapshot_for_log(&guard.0),
                to = redact_proxy_snapshot_for_log(&current),
                "system proxy changed; switched HTTP client cleanly"
            );
            guard.0 = current;
            guard.1 = new_client.clone();
            return Ok(new_client);
        }
        Ok(guard.1.clone())
    }

    /// Forces a fresh client rebuild (clearing dead keep-alive sockets after a transport error
    /// and picking up any concurrent OS proxy toggle).
    pub(crate) fn refresh(&self) -> Result<reqwest::Client, LlmError> {
        let current = if self.is_system_mode() {
            (self.snapshot_fn)()
        } else {
            SystemProxySnapshot::Direct
        };
        let new_client = Self::build_client(
            self.proxy.as_ref(),
            &current,
            self.timeout,
            self.connect_timeout,
            self.no_redirects,
        )?;
        let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
        tracing::debug!(
            route = redact_proxy_snapshot_for_log(&current),
            "refreshed HTTP client after transport interruption"
        );
        guard.0 = current;
        guard.1 = new_client.clone();
        Ok(new_client)
    }
}

fn validate_custom_proxy_url(raw: &str) -> Result<reqwest::Proxy, LlmError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(LlmError::Config("custom proxy requires a proxy URL".into()));
    }
    let url = reqwest::Url::parse(trimmed)
        .map_err(|_| LlmError::Config("invalid custom proxy URL".into()))?;
    if url.host_str().is_none()
        || !matches!(
            url.scheme(),
            "http" | "https" | "socks5" | "socks5h" | "socks4" | "socks4a"
        )
    {
        return Err(LlmError::Config(
            "invalid custom proxy URL scheme or host".into(),
        ));
    }
    reqwest::Proxy::all(url).map_err(|_| LlmError::Config("invalid custom proxy URL".into()))
}

pub(crate) fn build_http_client_builder(
    proxy: Option<&crate::config::NetworkProxyConfig>,
    timeout: Option<std::time::Duration>,
) -> Result<reqwest::ClientBuilder, LlmError> {
    let mut builder = reqwest::Client::builder()
        .user_agent(concat!("quench/", env!("CARGO_PKG_VERSION")))
        .tcp_keepalive(std::time::Duration::from_secs(30))
        .pool_idle_timeout(std::time::Duration::from_secs(45))
        .connect_timeout(std::time::Duration::from_secs(15));
    if let Some(t) = timeout {
        builder = builder.timeout(t);
    }
    match proxy.map(|config| config.mode()) {
        Some(crate::config::NetworkProxyMode::Direct) => {
            builder = builder.no_proxy();
        }
        Some(crate::config::NetworkProxyMode::Custom) => {
            let cfg = proxy.expect("custom mode implies Some");
            let mut req_proxy = validate_custom_proxy_url(&cfg.url)?;
            if !cfg.no_proxy.trim().is_empty() {
                req_proxy = req_proxy.no_proxy(reqwest::NoProxy::from_string(cfg.no_proxy.trim()));
            }
            builder = builder.proxy(req_proxy);
        }
        None | Some(crate::config::NetworkProxyMode::System) => {
            let snapshot = current_system_proxy();
            builder = apply_proxy_snapshot(builder, &snapshot)?;
        }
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

    #[test]
    fn windows_proxy_server_and_override_parse_all_common_formats() {
        assert_eq!(
            super::parse_windows_proxy_server("127.0.0.1:7890"),
            (None, None, Some("http://127.0.0.1:7890".into()))
        );
        assert_eq!(
            super::parse_windows_proxy_server("socks5h://127.0.0.1:1080"),
            (None, None, Some("socks5h://127.0.0.1:1080".into()))
        );
        assert_eq!(
            super::parse_windows_proxy_server(
                "http=127.0.0.1:7890;https=127.0.0.1:7891;socks=127.0.0.1:7892"
            ),
            (
                Some("http://127.0.0.1:7890".into()),
                Some("http://127.0.0.1:7891".into()),
                Some("socks5h://127.0.0.1:7892".into()),
            )
        );
        assert_eq!(super::parse_windows_proxy_server("   "), (None, None, None));
        assert_eq!(
            super::normalize_proxy_override("localhost;10.*;<local>"),
            "localhost,10.*,127.0.0.1,::1"
        );
    }

    #[test]
    fn adaptive_http_client_tracks_live_system_proxy_changes() {
        use std::sync::{
            Arc,
            atomic::{AtomicU8, Ordering},
        };
        let state = Arc::new(AtomicU8::new(0));
        let flag = state.clone();
        let adaptive = super::AdaptiveHttpClient::with_snapshot_source(
            None,
            None,
            Some(std::time::Duration::from_secs(5)),
            false,
            Arc::new(move || match flag.load(Ordering::SeqCst) {
                0 => super::SystemProxySnapshot::Direct,
                1 => super::SystemProxySnapshot::Proxied {
                    http: None,
                    https: None,
                    all: Some("http://127.0.0.1:7890".into()),
                    no_proxy: "localhost,127.0.0.1".into(),
                },
                _ => super::SystemProxySnapshot::Proxied {
                    http: None,
                    https: None,
                    all: Some("http://127.0.0.1:10809".into()),
                    no_proxy: "localhost".into(),
                },
            }),
        )
        .unwrap();

        let _direct = adaptive.client().unwrap();
        assert_eq!(
            adaptive.state.read().unwrap().0,
            super::SystemProxySnapshot::Direct
        );

        // User turns system proxy ON while app is running.
        state.store(1, Ordering::SeqCst);
        let _proxied = adaptive.client().unwrap();
        assert!(matches!(
            adaptive.state.read().unwrap().0,
            super::SystemProxySnapshot::Proxied { .. }
        ));

        // User switches proxy port while running.
        state.store(2, Ordering::SeqCst);
        let _switched = adaptive.client().unwrap();
        assert!(matches!(
            &adaptive.state.read().unwrap().0,
            super::SystemProxySnapshot::Proxied { all: Some(url), .. } if url.ends_with(":10809")
        ));

        // User turns system proxy OFF while running -> automatically back to Direct.
        state.store(0, Ordering::SeqCst);
        let _back_to_direct = adaptive.client().unwrap();
        assert_eq!(
            adaptive.state.read().unwrap().0,
            super::SystemProxySnapshot::Direct
        );

        // Explicit refresh after transport failure succeeds cleanly.
        let _refreshed = adaptive.refresh().unwrap();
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
