//! Network boundary for a user-supplied web target, not a general-purpose HTTP client.
//! A fresh, proxy-free, address-pinned transport is created per hop **only after**
//! the system route is verified direct. No pool, redirected request or retry can
//! select an unchecked host. URL parsing/validation never performs I/O.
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
const PROXY_ERROR: &str = "This public-URL reader cannot safely pin the destination through the configured or automatically detected proxy route. No direct fallback was attempted. Use a browser, or explicitly select Direct in network settings if your network permits direct access.";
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

fn ensure_direct(
    uri: &http::Uri,
    matcher: &hyper_util::client::proxy::matcher::Matcher,
    unverified: bool,
    has_env_proxy: bool,
    bypass: &str,
) -> Result<(), ToolError> {
    if matcher.intercept(uri).is_some() || unverified {
        return Err(error(PROXY_ERROR));
    }
    // Also fail closed for malformed/unsupported environment proxy URIs.
    if has_env_proxy
        && hyper_util::client::proxy::matcher::Matcher::builder()
            .all("http://policy.invalid")
            .no(bypass.to_owned())
            .build()
            .intercept(uri)
            .is_some()
    {
        return Err(error(PROXY_ERROR));
    }
    Ok(())
}
fn direct_route(url: &Url) -> Result<(), ToolError> {
    let uri = url
        .origin()
        .ascii_serialization()
        .parse::<http::Uri>()
        .map_err(|_| invalid("Invalid destination origin."))?;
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
    ensure_direct(
        &uri,
        &hyper_util::client::proxy::matcher::Matcher::from_system(),
        automatic_route_unknown(url.scheme())?,
        has,
        &bypass,
    )
}

#[cfg(windows)]
fn automatic_route_unknown(_scheme: &str) -> Result<bool, ToolError> {
    use windows_sys::Win32::{
        Foundation::GlobalFree,
        Networking::WinHttp::{
            WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WinHttpGetIEProxyConfigForCurrentUser,
        },
    };
    let mut state = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
    // Read local settings only. Never execute a PAC, issue WPAD requests, forward URL
    // queries to a PAC or quietly route around automatic enterprise configuration.
    if unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut state) } == 0 {
        return Err(error(PROXY_ERROR));
    }
    let unknown =
        state.fAutoDetect != 0 || !state.lpszAutoConfigUrl.is_null() || !state.lpszProxy.is_null();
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
    Ok(unknown)
}
#[cfg(target_os = "macos")]
fn automatic_route_unknown(scheme: &str) -> Result<bool, ToolError> {
    use system_configuration::{
        core_foundation::{base::TCFType, number::CFNumber, string::CFString},
        dynamic_store::SCDynamicStoreBuilder,
    };
    let store = SCDynamicStoreBuilder::new("Quench public web fetch")
        .build()
        .ok_or_else(|| error(PROXY_ERROR))?;
    let p = store.get_proxies().ok_or_else(|| error(PROXY_ERROR))?;
    Ok([
        "ProxyAutoConfigEnable",
        "ProxyAutoDiscoveryEnable",
        "SOCKSEnable",
        if scheme == "https" {
            "HTTPSEnable"
        } else {
            "HTTPEnable"
        },
    ]
    .iter()
    .any(|k| {
        p.find(CFString::new(k).as_concrete_TypeRef())
            .is_some_and(|v| {
                v.downcast::<CFNumber>()
                    .and_then(|n| n.to_i32())
                    .unwrap_or(1)
                    != 0
            })
    }))
}
#[cfg(not(any(windows, target_os = "macos")))]
fn automatic_route_unknown(_scheme: &str) -> Result<bool, ToolError> {
    Ok(["XDG_CURRENT_DESKTOP", "DESKTOP_SESSION"]
        .iter()
        .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty())))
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
pub(super) async fn public_get(url: Url, explicit_direct: bool) -> Result<Response, ToolError> {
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
    let addrs = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        if !explicit_direct {
            direct_route(&target)?;
        }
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
        Ok::<_, ToolError>(addrs)
    })
    .await
    .map_err(|_| error("Public resolver interrupted."))??;
    pinned_send(url, &addrs).await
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
        assert!(ensure_direct(&uri, &direct, false, false, "").is_ok());
        assert!(ensure_direct(&uri, &via_proxy, false, true, "").is_err());
        assert!(ensure_direct(&uri, &direct, true, false, "").is_err());
        assert!(ensure_direct(&uri, &direct, false, true, "").is_err());
        assert!(ensure_direct(&uri, &direct, false, true, "reader.example.com").is_ok());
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
