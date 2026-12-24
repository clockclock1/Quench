//! Network boundary for a user-supplied web target, not a general-purpose HTTP client.
//! A fresh, address-pinned transport is created per hop only after validating
//! its route and every DNS answer. No proxy may resolve a supplied destination.
//! URL parsing/validation never performs I/O.
#[path = "fetch_tunnel.rs"]
mod tunnel;
use crate::error::ToolError;
use reqwest::{Client, Response, Url};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs as _};
use std::time::Duration;

fn invalid(reason: &str) -> ToolError {
    ToolError::InvalidInput(reason.into())
}
fn error(reason: &str) -> ToolError {
    ToolError::Execution(reason.into())
}
pub(super) const RECOVERY: &str = "No direct fallback was attempted. Try the native browser only when it is separately available and authorized, or ask the user to review proxy settings (Direct only if their network permits it). Never infer facts from a failed read.";
fn route_error(code: &str, reason: &str) -> ToolError {
    error(&format!(
        "Public reader failed.\n{}",
        serde_json::json!({
            "kind": "web_fetch_error", "error_code": code, "message": reason, "recovery": RECOVERY,
        })
    ))
}
fn unverified_route() -> ToolError {
    route_error(
        "web_fetch_route_unverified",
        "The public reader could not establish a trustworthy system proxy route. PAC/WPAD and ambiguous settings are not bypassed.",
    )
}
use hyper_util::client::proxy::matcher::{Intercept, Matcher};

#[derive(Clone)]
pub(super) enum RoutePolicy {
    System,
    Direct,
    Custom { proxy: String, bypass: String },
}
enum Route {
    Direct,
    Proxy(Intercept),
}
pub(super) fn custom_route(proxy: &str, bypass: &str) -> Result<RoutePolicy, ToolError> {
    let parsed = Url::parse(proxy.trim()).map_err(|_| unverified_route())?;
    if parsed.host_str().is_none()
        || parsed.port() == Some(0)
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !matches!(parsed.path(), "" | "/")
        || !matches!(parsed.scheme(), "http" | "https" | "socks5")
    {
        return Err(route_error(
            "web_fetch_proxy_unsupported",
            "The configured proxy is invalid or requires remote DNS, which the public reader cannot safely pin.",
        ));
    }
    Ok(RoutePolicy::Custom {
        proxy: parsed.to_string(),
        bypass: bypass.to_owned(),
    })
}
fn proxy_route(proxy: Intercept) -> Result<Route, ToolError> {
    if !matches!(proxy.uri().scheme_str(), Some("http" | "https" | "socks5"))
        || proxy.uri().host().is_none()
        || proxy.uri().port_u16() == Some(0)
    {
        return Err(route_error(
            "web_fetch_proxy_unsupported",
            "This proxy protocol cannot safely pin the destination. Remote-DNS SOCKS variants are not supported.",
        ));
    }
    Ok(Route::Proxy(proxy))
}
const MAX_URL: usize = 8192;

pub(super) fn public_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, c, d] = v.octets();
            !(matches!(a, 0 | 10 | 127 | 224..=255)
                || (a == 100 && (64..128).contains(&b))
                || (a == 169 && b == 254)
                || (a == 172 && (16..32).contains(&b))
                || (a == 192 && b == 168)
                || (a == 192
                    && ((b == 0 && matches!(c, 0 | 2))
                        || (b, c) == (31, 196)
                        || (b, c) == (52, 193)
                        || (b, c) == (88, 99)
                        || (b, c) == (175, 48)))
                || (a == 198 && (matches!(b, 18 | 19) || (b, c) == (51, 100)))
                || (a, b, c) == (203, 0, 113)
                || (a, b, c, d) == (168, 63, 129, 16))
        }
        IpAddr::V6(v) => {
            let s = v.segments();
            // Ordinary global unicast only; no loopback, NAT64, v4-mapped, scoped,
            // multicast, special-purpose, documentation or v4 tunneling ranges.
            (s[0] & 0xe000) == 0x2000
                && s[0] != 0x2002
                && s[0] != 0x3ffe
                && !(s[0] == 0x2001 && (s[1] <= 0x1ff || s[1] == 0xdb8))
                && !(s[0] == 0x3fff && (s[1] & 0xf000) == 0)
                && s[..3] != [0x2620, 0x4f, 0x8000]
                && !(matches!(s[4], 0 | 0x200) && s[5] == 0x5efe)
        }
    }
}
fn raw_ok(s: &str) -> Result<(), ToolError> {
    if s.is_empty()
        || s.len() > MAX_URL
        || s.contains('\\')
        || s.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(invalid(
            "Expected a bounded HTTP(S) URL without whitespace, control characters or backslashes.",
        ));
    }
    Ok(())
}
fn host(url: &Url) -> Result<&str, ToolError> {
    url.host_str()
        .map(|h| h.trim_start_matches('[').trim_end_matches(']'))
        .ok_or_else(|| invalid("URL must include a host."))
}
pub(super) fn validate_url(s: &str) -> Result<Url, ToolError> {
    raw_ok(s)?;
    let mut url = Url::parse(s).map_err(|_| invalid("Invalid absolute HTTP(S) URL."))?;
    if !matches!(url.scheme(), "http" | "https") || url.port_or_known_default() == Some(0) {
        return Err(invalid(
            "A public HTTP(S) URL and nonzero port are required.",
        ));
    }
    let authority = s
        .split_once("://")
        .ok_or_else(|| invalid("URL must include an explicit HTTP(S) authority."))?
        .1
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    if authority.is_empty()
        || authority.contains(['@', '%'])
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid(
            "Empty, encoded and credential-bearing URL authorities are not accepted.",
        ));
    }
    let h = host(&url)?;
    if let Ok(ip) = h.parse::<IpAddr>() {
        if !public_address(ip) {
            return Err(invalid(
                "This reader accepts only public Internet addresses.",
            ));
        }
        if ip.is_ipv4() && authority.split(':').next() != Some(h) {
            return Err(invalid("Use ordinary dotted-decimal IPv4 notation."));
        }
    } else {
        let h = h.strip_suffix('.').unwrap_or(h);
        if !h.contains('.')
            || h.split('.').any(|p| {
                p.is_empty()
                    || p.len() > 63
                    || p.starts_with('-')
                    || p.ends_with('-')
                    || !p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
            || h.len() > 253
            || [
                "localhost",
                "local",
                "internal",
                "lan",
                "home",
                "corp",
                "localdomain",
                "intranet",
                "arpa",
                "test",
                "invalid",
                "onion",
                "example",
            ]
            .iter()
            .any(|s| h.ends_with(&format!(".{s}")))
        {
            return Err(invalid(
                "Local, special-use and single-label hostnames are not accepted.",
            ));
        }
    }
    url.set_fragment(None);
    Ok(url)
}
pub(super) fn redirect(base: &Url, location: &str) -> Result<Url, ToolError> {
    raw_ok(location)?;
    let next = if location.starts_with("//") {
        validate_url(&format!("{}:{location}", base.scheme()))?
    } else if Url::parse(location).is_ok() {
        validate_url(location)?
    } else {
        let candidate = base
            .join(location)
            .map_err(|_| invalid("Invalid redirect destination."))?;
        validate_url(candidate.as_str())?
    };
    if base.scheme() == "https" && next.scheme() != "https" {
        return Err(invalid("HTTPS downgrades are not followed."));
    }
    if base.origin() != next.origin() {
        return Err(error(&format!(
            "Redirect to {} requires a separate web_fetch approval. The new origin was not contacted.",
            next.origin().ascii_serialization()
        )));
    }
    Ok(next)
}

fn choose_route(
    uri: &http::Uri,
    matcher: &Matcher,
    unverified: bool,
    has_proxy: bool,
    bypass: &str,
) -> Result<Route, ToolError> {
    // The application must never opportunistically bypass an unresolved PAC or
    // desktop policy. Only a verified explicit environment or custom route can
    // take precedence.
    if unverified {
        return Err(unverified_route());
    }
    if let Some(proxy) = matcher.intercept(uri) {
        return proxy_route(proxy);
    }
    if has_proxy
        && Matcher::builder()
            .all("http://policy.invalid")
            .no(bypass.to_owned())
            .build()
            .intercept(uri)
            .is_some()
    {
        return Err(unverified_route());
    }
    Ok(Route::Direct)
}

fn route(url: &Url, policy: &RoutePolicy) -> Result<Route, ToolError> {
    if matches!(policy, RoutePolicy::Direct) {
        return Ok(Route::Direct);
    }
    let uri = url
        .origin()
        .ascii_serialization()
        .parse::<http::Uri>()
        .map_err(|_| invalid("Invalid destination origin."))?;
    if let RoutePolicy::Custom { proxy, bypass } = policy {
        return choose_route(
            &uri,
            &Matcher::builder().all(proxy).no(bypass).build(),
            false,
            true,
            bypass,
        );
    }
    let vars = if url.scheme() == "https" {
        ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
    } else {
        ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
    };
    let has = vars
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty()));
    let bypass = std::env::var("NO_PROXY")
        .or_else(|_| std::env::var("no_proxy"))
        .unwrap_or_default();
    // Match the HTTP client's documented explicit environment precedence, while
    // refusing malformed routes or unverified system-direct fallbacks.
    if has {
        let env = Matcher::from_env();
        if let Some(proxy) = env.intercept(&uri) {
            return proxy_route(proxy);
        }
        if Matcher::builder()
            .all("http://policy.invalid")
            .no(bypass.clone())
            .build()
            .intercept(&uri)
            .is_some()
        {
            return Err(unverified_route());
        }
    }
    system_route(url, &uri, has, &bypass)
}

// WinHTTP supplies a single snapshot of the current user's route policy. The
// prefix in 'https=host:port' identifies the *destination* scheme, not the
// protocol spoken to the proxy. Avoid interpreting the prefix as proxy TLS.
#[cfg(any(windows, test))]
fn windows_static_route(uri: &http::Uri, config: &str, bypass: &str) -> Result<Route, ToolError> {
    if config.trim().is_empty() {
        return Ok(Route::Direct);
    }
    let requested = uri.scheme_str().unwrap_or_default();
    let host = uri
        .host()
        .unwrap_or_default()
        .trim_matches(['[', ']'])
        .trim_end_matches('.');
    let mut selected = None;
    let mut common = None;
    for entry in config.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        if let Some((scheme, address)) = entry.split_once('=') {
            if scheme.trim().eq_ignore_ascii_case(requested)
                && selected.replace(address.trim()).is_some()
            {
                return Err(unverified_route());
            }
        } else if common.replace(entry).is_some() {
            return Err(unverified_route());
        }
    }
    // Do not reinterpret arbitrary Windows wildcard/port entries as a liberal
    // NO_PROXY match. Only the supported precise forms authorize direct.
    for entry in bypass.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        if entry.eq_ignore_ascii_case("<local>") {
            continue;
        } // public URLs cannot be local names.
        if entry == "*" || entry.trim_end_matches('.').eq_ignore_ascii_case(host) {
            return Ok(Route::Direct);
        }
        if let Some(suffix) = entry.strip_prefix("*.") {
            if !suffix.is_empty() && !suffix.contains('*') {
                let suffix = format!(".{}", suffix.trim_end_matches('.').to_ascii_lowercase());
                if host.to_ascii_lowercase().ends_with(&suffix) {
                    return Ok(Route::Direct);
                }
                continue;
            }
        }
        // Other wildcard/protocol/port forms are not understood. Fail closed
        // instead of routing either around the proxy or against a user's bypass.
        if entry.contains(['*', ':', '/']) && entry.parse::<IpAddr>().is_err() {
            return Err(unverified_route());
        }
    }
    let value = selected.or(common).ok_or_else(unverified_route)?;
    if value.is_empty() {
        return Err(unverified_route());
    }
    let proxy = if value.contains("://") {
        value.to_owned()
    } else {
        format!("http://{value}")
    };
    let RoutePolicy::Custom { proxy, .. } = custom_route(&proxy, "")? else {
        unreachable!()
    };
    let matched = Matcher::builder()
        .all(proxy)
        .build()
        .intercept(uri)
        .ok_or_else(unverified_route)?;
    proxy_route(matched)
}

#[cfg(windows)]
fn system_route(
    _url: &Url,
    uri: &http::Uri,
    has: bool,
    env_bypass: &str,
) -> Result<Route, ToolError> {
    use windows_sys::Win32::{
        Foundation::GlobalFree,
        Networking::WinHttp::{
            WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WinHttpGetIEProxyConfigForCurrentUser,
        },
    };
    let mut state = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
    // No PAC execution or WPAD network access. Copy local static strings while
    // owning their buffers; a single snapshot avoids races between route reads.
    if unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut state) } == 0 {
        return Err(unverified_route());
    }
    fn copy_wide(p: *const u16) -> Option<String> {
        if p.is_null() {
            return Some(String::new());
        }
        // The OS provides NUL-terminated UTF-16. Limit size for malformed policy.
        let len = (0..32768).find(|i| unsafe { *p.add(*i) == 0 })?;
        String::from_utf16(unsafe { std::slice::from_raw_parts(p, len) }).ok()
    }
    let unknown = state.fAutoDetect != 0 || !state.lpszAutoConfigUrl.is_null();
    let proxy = copy_wide(state.lpszProxy);
    let bypass = copy_wide(state.lpszProxyBypass);
    for p in [
        state.lpszProxy,
        state.lpszProxyBypass,
        state.lpszAutoConfigUrl,
    ] {
        if !p.is_null() {
            unsafe {
                GlobalFree(p.cast());
            }
        }
    }
    if unknown {
        return Err(unverified_route());
    }
    // An explicitly configured environment proxy and matching NO_PROXY rule
    // take precedence over static system settings, just as the general client.
    if has
        && Matcher::builder()
            .all("http://policy.invalid")
            .no(env_bypass.to_owned())
            .build()
            .intercept(uri)
            .is_none()
    {
        return Ok(Route::Direct);
    }
    windows_static_route(
        uri,
        &proxy.ok_or_else(unverified_route)?,
        &bypass.ok_or_else(unverified_route)?,
    )
}

#[cfg(not(windows))]
fn system_route(url: &Url, uri: &http::Uri, has: bool, bypass: &str) -> Result<Route, ToolError> {
    let (unknown, configured) = system_route_state(url.scheme())?;
    choose_route(
        uri,
        &Matcher::from_system(),
        unknown,
        has || configured,
        bypass,
    )
}

#[cfg(target_os = "macos")]
fn system_route_state(scheme: &str) -> Result<(bool, bool), ToolError> {
    use system_configuration::{
        core_foundation::{base::TCFType, number::CFNumber, string::CFString},
        dynamic_store::SCDynamicStoreBuilder,
    };
    let store = SCDynamicStoreBuilder::new("Quench public web fetch")
        .build()
        .ok_or_else(|| unverified_route())?;
    let p = store.get_proxies().ok_or_else(|| unverified_route())?;
    let enabled = |k: &str| {
        p.find(CFString::new(k).as_concrete_TypeRef())
            .is_some_and(|v| {
                v.downcast::<CFNumber>()
                    .and_then(|n| n.to_i32())
                    .unwrap_or(1)
                    != 0
            })
    };
    Ok((
        enabled("ProxyAutoConfigEnable")
            || enabled("ProxyAutoDiscoveryEnable")
            || enabled("SOCKSEnable"),
        enabled(if scheme == "https" {
            "HTTPSEnable"
        } else {
            "HTTPEnable"
        }),
    ))
}
#[cfg(not(any(windows, target_os = "macos")))]
fn system_route_state(_scheme: &str) -> Result<(bool, bool), ToolError> {
    Ok((
        ["XDG_CURRENT_DESKTOP", "DESKTOP_SESSION"]
            .iter()
            .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty())),
        false,
    ))
}

fn check_resolved(addrs: &[SocketAddr]) -> Result<(), ToolError> {
    if addrs.is_empty() || addrs.len() > 64 || addrs.iter().any(|s| !public_address(s.ip())) {
        return Err(error(
            "DNS did not yield an exclusively public, bounded address set.",
        ));
    }
    Ok(())
}
/// A connector lookup can return only the already-authorized socket addresses.
/// Unlike a host override with a default resolver behind it, no spelling, port,
/// or unexpected second name can trigger another system DNS query.
struct PinOnly {
    host: String,
    addrs: Vec<SocketAddr>,
}
impl reqwest::dns::Resolve for PinOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let matches = name
            .as_str()
            .trim_end_matches('.')
            .eq_ignore_ascii_case(self.host.trim_end_matches('.'));
        let addrs = self.addrs.clone();
        Box::pin(async move {
            if !matches {
                return Err(std::io::Error::other("Unapproved DNS lookup").into());
            }
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}
async fn pinned_send(url: Url, addrs: &[SocketAddr]) -> Result<Response, ToolError> {
    let client = Client::builder()
        .no_proxy()
        .referer(false)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(8))
        .retry(reqwest::retry::never())
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .dns_resolver(std::sync::Arc::new(PinOnly {
            host: host(&url)?.to_owned(),
            addrs: addrs.to_vec(),
        }))
        .user_agent(concat!("Quench-public-reader/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| error("Unable to create the public reader."))?;
    let r = client
        .get(url)
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|_| {
            error("Connection, TLS or HTTP request to the approved public origin failed.")
        })?;
    if !r
        .remote_addr()
        .is_some_and(|remote| addrs.contains(&remote))
    {
        return Err(error(
            "The connected peer did not match the pinned destination.",
        ));
    }
    Ok(r)
}
pub(super) async fn public_get(url: Url, policy: RoutePolicy) -> Result<Response, ToolError> {
    // DNS and PAC configuration APIs can block in the OS. Cancellation stops the HTTP
    // operation immediately; a lingering resolver, which cannot connect, retains its permit.
    static RESOLVERS: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    let slot = RESOLVERS
        .get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(4)))
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| error("Resolver unavailable."))?;
    let target = url.clone();
    let (route, addrs) = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        let route = route(&target, &policy)?;
        let h = host(&target)?;
        let port = target
            .port_or_known_default()
            .ok_or_else(|| invalid("Missing HTTP port."))?;
        let addrs = if let Ok(ip) = h.parse::<IpAddr>() {
            vec![SocketAddr::new(ip, port)]
        } else {
            let fqdn = format!("{}.", h.trim_end_matches('.'));
            (fqdn.as_str(), port)
                .to_socket_addrs()
                .map_err(|_| error("Public DNS lookup failed."))?
                .take(65)
                .collect()
        };
        check_resolved(&addrs)?;
        Ok::<_, ToolError>((route, addrs))
    })
    .await
    .map_err(|_| error("Public resolver interrupted."))??;
    match route {
        Route::Direct => pinned_send(url, &addrs).await,
        Route::Proxy(proxy) => tunnel::send(url, &addrs, proxy).await,
    }
}

#[cfg(test)]
pub(super) async fn fixture_get(url: Url, peer: SocketAddr) -> Result<Response, ToolError> {
    pinned_send(url, &[peer]).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn pinned_connector_never_resolves_another_name() {
        use reqwest::dns::Resolve;
        let peer: SocketAddr = "8.8.8.8:443".parse().unwrap();
        let resolver = PinOnly {
            host: "reader.example.com.".to_owned(),
            addrs: vec![peer],
        };
        assert_eq!(
            resolver
                .resolve("reader.example.com".parse().unwrap())
                .await
                .unwrap()
                .collect::<Vec<_>>(),
            vec![peer]
        );
        assert!(
            resolver
                .resolve("different.example.com".parse().unwrap())
                .await
                .is_err()
        );
    }
    #[test]
    fn unverifiable_routes_are_not_silently_bypassed() {
        use hyper_util::client::proxy::matcher::Matcher;
        let uri = "https://reader.example.com".parse().unwrap();
        let direct = Matcher::builder().build();
        let via_proxy = Matcher::builder()
            .https("http://proxy.invalid:8080")
            .build();
        assert!(matches!(
            choose_route(&uri, &direct, false, false, ""),
            Ok(Route::Direct)
        ));
        assert!(matches!(
            choose_route(&uri, &via_proxy, false, true, ""),
            Ok(Route::Proxy(_))
        ));
        assert!(choose_route(&uri, &direct, true, false, "").is_err());
        assert!(choose_route(&uri, &direct, false, true, "").is_err());
        assert!(choose_route(&uri, &direct, false, true, "reader.example.com").is_ok());
    }
    #[tokio::test]
    async fn numeric_ipv6_tunnel_uses_original_sni_and_rejects_untrusted_certificate() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // Test-only isolated self-signed certificate/key. Its SAN exactly
        // matches our fixture name; only trust-chain rejection causes failure.
        const FIXTURE_CERT: &str = "MIIBUjCB+aADAgECAggw25z+V06dwDAKBggqhkjOPQQDAjAdMRswGQYDVQQDExJyZWFkZXIuZXhhbXBsZS5jb20wIBcNMjAwMTAxMDAwMDAwWhgPMjEyMDAxMDEwMDAwMDBaMB0xGzAZBgNVBAMTEnJlYWRlci5leGFtcGxlLmNvbTBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABJz0IQO4vzqfZkXgW4Zy1CpVfqQabAw/cT7nWoDGvQ+FHJIS6TLdvuDFbM0AU0oB0e4gf0w2sym/2Up+mvSg17KjITAfMB0GA1UdEQQWMBSCEnJlYWRlci5leGFtcGxlLmNvbTAKBggqhkjOPQQDAgNIADBFAiEA1C46wk7RKRIV3FCwRpVBaSf4gPD2tPkATlNIjbkzB5sCIGKy+L9Nupp0/r9o9QC2WISQ8K0VlzHKi2u5x/ZEW9vz";
        const FIXTURE_KEY: &str = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg+c7D31ekziUp47Ds1IY8DwKQDo1XDIi7aXEgRwpAstKhRANCAASc9CEDuL86n2ZF4FuGctQqVX6kGmwMP3E+51qAxr0PhRySEuky3b7gxWzNAFNKAdHuIH9MNrMpv9lKfpr0oNey";
        let server = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = server.local_addr().unwrap();
        let fixture = tokio::spawn(async move {
            let (mut peer, _) = server.accept().await.unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                assert!(headers.len() < 16384);
                headers.push(peer.read_u8().await.unwrap());
            }
            assert!(headers.starts_with(b"CONNECT [2606:4700:4700::1111]:443 HTTP/1.1\r\n"));
            peer.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .unwrap();
            let hello =
                tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), peer)
                    .await
                    .unwrap();
            assert_eq!(
                hello.client_hello().server_name(),
                Some("reader.example.com")
            );
            // Exercise the same Ring TLS provider as the reader.
            #[allow(deprecated)]
            let config = rustls::ServerConfig::builder_with_provider(std::sync::Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(STANDARD.decode(FIXTURE_CERT).unwrap())],
                PrivatePkcs8KeyDer::from(STANDARD.decode(FIXTURE_KEY).unwrap()).into(),
            )
            .unwrap();
            assert!(
                hello
                    .into_stream(std::sync::Arc::new(config))
                    .await
                    .is_err(),
                "untrusted server completed TLS"
            );
            assert!(
                tokio::time::timeout(Duration::from_millis(150), server.accept())
                    .await
                    .is_err()
            );
        });
        let url = validate_url("https://reader.example.com/page").unwrap();
        let proxy = Matcher::builder()
            .all(format!("http://{addr}"))
            .build()
            .intercept(&url.origin().ascii_serialization().parse().unwrap())
            .unwrap();
        let err = tunnel::send(url, &["[2606:4700:4700::1111]:443".parse().unwrap()], proxy)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("web_fetch_proxy_tls"), "{err}");
        tokio::time::timeout(Duration::from_secs(3), fixture)
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn windows_manual_proxy_route_preserves_target_scheme_and_exact_bypass() {
        let base: http::Uri = "https://reader.example.com".parse().unwrap();
        let config = "http=127.0.0.1:8000;https=127.0.0.1:8443";
        let Route::Proxy(p) = windows_static_route(&base, config, "").unwrap() else {
            panic!("expected proxy")
        };
        assert_eq!(p.uri().to_string(), "http://127.0.0.1:8443/");
        assert!(matches!(
            windows_static_route(&base, config, "*.example.com;<local>"),
            Ok(Route::Direct)
        ));
        let bare = "https://example.com".parse().unwrap();
        assert!(matches!(
            windows_static_route(&bare, config, "*.example.com"),
            Ok(Route::Proxy(_))
        ));
        assert!(windows_static_route(&base, config, "*reader*").is_err());
        assert!(windows_static_route(&base, "http=127.0.0.1:8000", "").is_err());
        assert!(matches!(
            windows_static_route(&base, "127.0.0.1:8080", ""),
            Ok(Route::Proxy(_))
        ));
    }
    #[test]
    fn rejects_special_or_ambiguous_destinations_before_request() {
        for s in [
            "http://localhost",
            "http://127.0.0.1",
            "http://10.1.2.3",
            "http://[::1]",
            "http://[::ffff:8.8.8.8]",
            "http://169.254.169.254",
            "http://service.internal",
            "http://a.home.arpa",
            "http://machine",
            "file:///fixture",
            "https://user:secret@example.com",
            "http://@example.com",
            "http://192.0.2.1",
            "http://224.0.0.1",
            "http://0x08080808",
            "http://134744072",
            "https://%65xample.com",
            "https://example.com\\x",
            "http://[2002::1]",
        ] {
            assert!(validate_url(s).is_err(), "{s}");
        }
        for s in [
            "https://example.com",
            "http://8.8.8.8",
            "https://[2606:4700:4700::1111]",
        ] {
            assert!(validate_url(s).is_ok(), "{s}");
        }
    }
    #[test]
    fn all_dns_answers_must_pass_policy_and_each_redirect_is_checked() {
        assert!(
            check_resolved(&[
                "8.8.8.8:443".parse().unwrap(),
                "127.0.0.1:443".parse().unwrap()
            ])
            .is_err()
        );
        assert!(check_resolved(&["8.8.8.8:443".parse().unwrap()]).is_ok());
        let base = validate_url("https://example.com/page").unwrap();
        assert!(redirect(&base, "/next").is_ok());
        for s in [
            "//host.internal/",
            "http://example.com/",
            "//user@other.com/p",
            "file:///fixture",
            "//127.0.0.1/",
        ] {
            assert!(redirect(&base, s).is_err())
        }
    }
}
