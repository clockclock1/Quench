//! Policy for device-local browser addresses remembered between launches.
//! It is not a guarantee that an arbitrary URL is free of secrets. Persist only
//! deliberately bounded, recognizable locations; live tabs may contain more.
use reqwest::Url;
use std::{net::IpAddr, path::Path};

const MAX_ADDRESS: usize = 2048;

/// Keep ordinary HTTP(S) pages. Never remember credential-bearing, authentication,
/// callback, or obvious local-network URLs. Unknown benign-looking query keys
/// are discarded rather than losing the whole normal page.
pub fn restorable_address(raw: &str) -> Option<String> {
    let mut url = parse_bounded(raw)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || !public_like_host(&url)
        || !safe_web_path(url.path())
    {
        return None;
    }
    sanitize_location(&mut url)?;
    Some(url.into())
}

/// Syntax-only validation when reading an archive without the owning session's
/// workspace. A file candidate must NEVER be navigated or treated as authorized
/// until `restorable_workspace_address` validates it for the actual owner.
/// This function performs no file access.
pub fn restorable_archive_address(raw: &str) -> Option<String> {
    let url = parse_bounded(raw)?;
    if url.scheme() != "file" {
        return restorable_address(raw);
    }
    if !crate::browser::is_safe_local_file_url(raw) {
        return None;
    }
    let path = url.to_file_path().ok()?;
    if !is_preview_file(&path) {
        return None;
    }
    let mut url = url;
    sanitize_location(&mut url)?;
    Some(url.into())
}

/// Capture/restore a previously committed address for an owning workspace.
/// Local previews require an existing canonical file strictly inside that
/// workspace (not an external grant, directory, remote share, or escaped link).
/// Re-run at cold restore; archive syntax alone is never authority.
pub fn restorable_workspace_address(raw: &str, workspace: Option<&Path>) -> Option<String> {
    let candidate = restorable_archive_address(raw)?;
    let url = Url::parse(&candidate).ok()?;
    if url.scheme() != "file" {
        return Some(candidate);
    }
    let root = quench_tools::WorkspaceRoot::new(workspace?).ok()?;
    let path = url.to_file_path().ok()?;
    let resolved = root.resolve_existing(&path).ok()?;
    if !resolved.is_file() || !is_preview_file(&resolved) {
        return None;
    }
    let mut canonical = Url::parse(&crate::browser::path_to_file_url(&resolved)?).ok()?;
    canonical.set_query(url.query());
    canonical.set_fragment(url.fragment());
    let canonical: String = canonical.into();
    (canonical.len() <= MAX_ADDRESS).then_some(canonical)
}

fn parse_bounded(raw: &str) -> Option<Url> {
    if raw.is_empty()
        || raw.len() > MAX_ADDRESS
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        || raw.contains(['\\', '"'])
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    (url.as_str().len() <= MAX_ADDRESS).then_some(url)
}

fn is_preview_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "html" | "htm" | "svg"))
}

fn public_like_host(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_end_matches('.').trim_matches(['[', ']']);
    if let Ok(ip) = host.parse::<IpAddr>() {
        // Conservative literal-address allowlist: exclude local, shared,
        // documentation, multicast and common special-purpose ranges. In
        // particular, IPv4-mapped/compatible IPv6 cannot evade an IPv4 check.
        return match ip {
            IpAddr::V4(ip) => {
                let [a, b, c, _] = ip.octets();
                !matches!(
                    (a, b, c),
                    (0 | 10 | 127 | 224..=255, _, _)
                        | (100, 64..=127, _)
                        | (169, 254, _)
                        | (172, 16..=31, _)
                        | (192, 0, 0 | 2)
                        | (192, 88, 99)
                        | (192, 168, _)
                        | (198, 18 | 19, _)
                        | (198, 51, 100)
                        | (203, 0, 113)
                )
            }
            IpAddr::V6(ip) => {
                let [a, b, ..] = ip.segments();
                // Accept only ordinary global-unicast space, excluding common
                // special assignments and translation/tunneling prefixes. This
                // also excludes site-local, ULA, mapped/compatible and loopback.
                a & 0xe000 == 0x2000
                    && !matches!((a, b), (0x2001, 0..=0x01ff | 0x0db8) | (0x2002 | 0x3fff, _))
            }
        };
    }
    // No DNS resolution is performed. Refuse obvious local hostnames; a
    // syntactically public-looking domain is not proof of a public endpoint.
    host.contains('.')
        && !host.ends_with(".localhost")
        && !host.ends_with(".local")
        && !host.ends_with(".internal")
        && !host.ends_with(".lan")
        && !host.split('.').next().is_some_and(|label| {
            matches!(
                label,
                "auth" | "login" | "signin" | "oauth" | "sso" | "accounts"
            )
        })
}

/// Decode one URL-escaped path/fragment component, rejecting malformed bytes.
/// Do not interpret '+' as space in path or fragment components.
fn decode_component(value: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(value.len());
    let mut i = 0;
    let raw = value.as_bytes();
    while i < raw.len() {
        if raw[i] == b'%' {
            let high = (*raw.get(i + 1)? as char).to_digit(16)?;
            let low = (*raw.get(i + 2)? as char).to_digit(16)?;
            bytes.push((high * 16 + low) as u8);
            i += 3;
        } else {
            bytes.push(raw[i]);
            i += 1;
        }
    }
    String::from_utf8(bytes).ok()
}

fn secret_key(key: &str) -> bool {
    let compact: String = key
        .to_ascii_lowercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    matches!(
        compact.as_str(),
        "key"
            | "code"
            | "state"
            | "ticket"
            | "assertion"
            | "nonce"
            | "jwt"
            | "sso"
            | "saml"
            | "otp"
            | "pin"
            | "auth"
            | "oauth"
            | "redirect"
            | "redirecturi"
            | "returnurl"
            | "next"
            | "continue"
            | "sig"
            | "hash"
            | "challenge"
            | "verifier"
    ) || [
        "token",
        "password",
        "passwd",
        "secret",
        "credential",
        "session",
        "signature",
        "apikey",
        "accesskey",
        "authorization",
        "csrf",
        "oauth",
        "saml",
        "xamz",
        "xgoog",
    ]
    .iter()
    .any(|part| compact.contains(part))
}

/// Heuristic defense against encoded bearer material in otherwise benign fields.
/// Bound compact strings and common credential formats; never claim arbitrary
/// identifiers or a human search query are guaranteed non-sensitive.
fn opaque(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    if lower.contains("bearer ") || lower.contains("password:") || lower.contains("token:") {
        return true;
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_' | '.'))
        .any(|word| {
            let n = word.len();
            ["eyj", "sk-", "ghp_", "github_pat_", "akia"]
                .iter()
                .any(|prefix| word.starts_with(prefix))
                || (n >= 24
                    && word.bytes().all(|b| b.is_ascii_hexdigit())
                    && !word.bytes().all(|b| b.is_ascii_digit()))
                || (n >= 32 && word.bytes().any(|b| b.is_ascii_alphabetic()))
        })
}

fn safe_web_path(path: &str) -> bool {
    path.split('/').all(|raw| {
        let Some(segment) = decode_component(raw) else {
            return false;
        };
        let lower = segment.to_ascii_lowercase().replace('_', "-");
        let stem = lower.split('.').next().unwrap_or("");
        let compact: String = stem.chars().filter(char::is_ascii_alphanumeric).collect();
        let auth_prefix = [
            "login-",
            "signin-",
            "sign-in-",
            "oauth-",
            "auth-",
            "callback-",
            "token-",
            "reset-password-",
            "magic-link-",
            "invite-",
            "session-",
        ]
        .iter()
        .any(|prefix| stem.starts_with(prefix));
        segment.len() <= 160
            && !auth_prefix
            && !segment.chars().any(|c| {
                c.is_control() || matches!(c, '=' | '&' | '@' | '#' | '?' | '/' | '\\' | '%')
            })
            && !opaque(&segment)
            && !matches!(
                compact.as_str(),
                "login"
                    | "signin"
                    | "signon"
                    | "logout"
                    | "signout"
                    | "oauth"
                    | "oauth2"
                    | "auth"
                    | "authorize"
                    | "authorization"
                    | "callback"
                    | "token"
                    | "tokens"
                    | "session"
                    | "sessions"
                    | "sso"
                    | "saml"
                    | "passwordreset"
                    | "resetpassword"
                    | "magiclink"
                    | "verification"
                    | "verify"
                    | "invite"
                    | "invitation"
                    | "credential"
                    | "credentials"
                    | "apikey"
            )
    })
}

fn benign_query(key: &str, value: &str) -> bool {
    if value.len() > 256
        || opaque(value)
        || value.chars().any(|c| {
            c.is_control() || matches!(c, '=' | '&' | '@' | '#' | '?' | '/' | '\\' | '%' | '"')
        })
    {
        return false;
    }
    match key.to_ascii_lowercase().as_str() {
        "q" | "query" | "search" | "keyword" | "keywords" | "filter" | "filters" | "tag"
        | "category" => true,
        "page" | "p" | "offset" | "limit" | "size" | "pagesize" | "perpage" | "jobid" => {
            !value.is_empty() && value.len() <= 20 && value.bytes().all(|b| b.is_ascii_digit())
        }
        "lang" | "hl" | "locale" | "sort" | "order" | "view" | "tab" | "section" | "version"
        | "id" | "documentid" | "docid" | "articleid" | "pagesource" | "type" | "status" => {
            !value.is_empty()
                && value.len() <= 64
                && value
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        }
        _ => false,
    }
}

/// Keep bytes of all accepted query pairs, including percent encoding and order.
/// On unknown/unsupported pairs, discard the entire query (some filters interact)
/// and keep just the safe base. Explicit secret/callback indicators reject the
/// location entirely. OAuth-like fragments must never be reduced to a heading.
fn sanitize_location(url: &mut Url) -> Option<()> {
    if let Some(raw) = url.fragment() {
        let fragment = decode_component(raw)?;
        if fragment.len() > 80
            || opaque(&fragment)
            || secret_key(&fragment)
            || !fragment
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        {
            return None;
        }
    }
    // URL query_pairs is lossy on invalid UTF-8. Never persist a query with
    // malformed percent escapes or bytes solely because its lossy form looks benign.
    let mut discard_query = url
        .query()
        .is_some_and(|raw| decode_component(raw).is_none());
    for (count, (key, value)) in url.query_pairs().enumerate() {
        if count >= 64 || secret_key(&key) {
            return None;
        }
        if !benign_query(&key, &value) {
            discard_query = true;
        }
    }
    if discard_query {
        url.set_query(None);
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognized_jobs_docs_search_filters_are_preserved_exactly() {
        for url in [
            "https://www.nowcoder.com/jobs/detail?jobId=123456789&pageSource=jobList",
            "https://www.nowcoder.com/jobs/detail?jobId=342653&pageSource=5011",
            "https://docs.test/guide?docId=install-guide&version=v1.2#intro",
            "https://docs.test/search?q=webview%20test&filter=examples&page=2&sort=recent",
            "https://docs.test/list?offset=10&limit=20&lang=zh-CN&category=frontend",
        ] {
            assert_eq!(restorable_address(url).as_deref(), Some(url));
        }
    }

    #[test]
    fn literal_non_public_ranges_cannot_be_restored() {
        for url in [
            "http://0.1.2.3/",
            "http://100.64.0.1/",
            "http://100.127.255.254/",
            "http://192.0.0.9/",
            "http://192.0.2.1/",
            "http://198.18.0.1/",
            "http://198.51.100.1/",
            "http://203.0.113.1/",
            "http://240.1.2.3/",
            "http://[::ffff:100.64.0.1]/",
            "http://[::100.64.0.1]/",
            "http://[fec0::1]/",
            "http://[fc00::1]/",
            "http://[fe80::1]/",
            "http://[2001:db8::1]/",
            "http://[2002:6440:1::1]/",
        ] {
            assert!(
                restorable_address(url).is_none(),
                "special-use literal was retained"
            );
        }
        // These checks are purely syntactic; no request or DNS resolution.
        for url in ["https://8.8.8.8/page", "https://[2606:4700::1111]/page"] {
            assert_eq!(restorable_address(url).as_deref(), Some(url));
        }
    }

    #[test]
    fn unknown_or_opaque_query_preserves_only_safe_base() {
        for url in [
            "https://docs.test/page?foo=ordinary&jobId=123#intro",
            "https://docs.test/page?id=eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9#intro",
            "https://docs.test/page?q=secret%40example.test#intro",
            "https://docs.test/page?unrecognized=arbitrary%2Fopaque%3Dvalue#intro",
            "https://docs.test/page?q=%FF#intro",
            "https://docs.test/page?id=abcdefghijklmnopqrstuvwxyz0123456789#intro",
        ] {
            assert_eq!(
                restorable_address(url).as_deref(),
                Some("https://docs.test/page#intro")
            );
        }
    }

    #[test]
    fn sensitive_credentials_callbacks_and_ephemeral_addresses_are_not_stored() {
        for url in [
            "https://u:password@docs.test/page",
            "https://docs.test/callback?unknown=value",
            "https://docs.test/%6cogin",
            "https://docs.test/callback.html",
            "https://docs.test/auth-callback",
            "https://docs.test/login_callback",
            "https://docs.test/sign_in_callback",
            "https://docs.test/oauth%5fcallback",
            "https://auth.example.test/",
            "https://docs.test/oauth2/authorize",
            "https://docs.test/page?access_token=x",
            "https://docs.test/page?%74oken=x",
            "https://docs.test/page?sessionId=x",
            "https://docs.test/page?api-key=x",
            "https://docs.test/page?X-Amz-Signature=x",
            "https://docs.test/page?code=x",
            "https://docs.test/page?state=x",
            "https://docs.test/page#access_token=x",
            "https://docs.test/page#eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9",
            "https://docs.test/eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9",
            "https://docs.test/safe%2Fcallback",
            "http://127.1/page",
            "http://[::1]:80/page",
            "http://[::ffff:127.0.0.1]/page",
            "http://localhost:1234/page",
            "http://10.1.2.3/page",
            "http://dev.internal/page",
            "file:///tmp/preview.html",
            "about:blank",
        ] {
            assert!(restorable_address(url).is_none(), "{url}");
        }
    }

    #[test]
    fn local_preview_requires_own_existing_canonical_workspace_at_capture_and_restore() {
        let workspace = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let file = workspace.path().join("页面 100% #1.html");
        let outside = other.path().join("outside.html");
        let nonpreview = workspace.path().join("notes.txt");
        std::fs::write(&file, "<!doctype html>").unwrap();
        std::fs::write(&outside, "<!doctype html>").unwrap();
        std::fs::write(&nonpreview, "fixture").unwrap();
        let url = format!(
            "{}?page=2#intro",
            crate::browser::path_to_file_url(&file).unwrap()
        );
        let captured = restorable_workspace_address(&url, Some(workspace.path())).unwrap();
        assert_eq!(
            restorable_archive_address(&captured),
            Some(captured.clone())
        );
        assert_eq!(
            restorable_workspace_address(&captured, Some(workspace.path())),
            Some(captured.clone())
        );
        assert!(restorable_workspace_address(&captured, Some(other.path())).is_none());
        assert!(restorable_workspace_address(&captured, None).is_none());
        assert!(
            restorable_workspace_address(
                &crate::browser::path_to_file_url(&outside).unwrap(),
                Some(workspace.path())
            )
            .is_none()
        );
        assert!(
            restorable_workspace_address(
                &crate::browser::path_to_file_url(&nonpreview).unwrap(),
                Some(workspace.path())
            )
            .is_none()
        );
        assert!(
            restorable_archive_address(&format!(
                "{}?page=2&token=x#intro",
                crate::browser::path_to_file_url(&file).unwrap()
            ))
            .is_none()
        );
        assert!(restorable_archive_address("file:///C:/%ZZ.html").is_none());
        assert!(restorable_archive_address("file://remote/share/index.html").is_none());
        std::fs::remove_file(file).unwrap();
        assert!(restorable_archive_address(&captured).is_some());
        assert!(restorable_workspace_address(&captured, Some(workspace.path())).is_none());
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn symlink_escape_is_not_a_workspace_preview() {
        let workspace = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let outside = other.path().join("outside.html");
        std::fs::write(&outside, "fixture").unwrap();
        let link = workspace.path().join("link.html");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        #[cfg(windows)]
        if let Err(error) = std::os::windows::fs::symlink_file(&outside, &link) {
            // Ordinary Windows accounts may lack SeCreateSymbolicLinkPrivilege.
            if error.raw_os_error() == Some(1314)
                || error.kind() == std::io::ErrorKind::PermissionDenied
            {
                eprintln!("symlink fixture unavailable: Windows symbolic-link privilege");
                return;
            }
            panic!("symlink fixture creation failed: {}", error.kind());
        }
        let url = crate::browser::path_to_file_url(&link).unwrap();
        assert!(restorable_archive_address(&url).is_some());
        assert!(restorable_workspace_address(&url, Some(workspace.path())).is_none());
    }
}
