//! Policy for browser addresses remembered on this device between launches.
//! Live tabs can hold more than this intentionally conservative disk format.
use reqwest::Url;
use std::net::IpAddr;

/// Keep normal documentation/search locations, but never login callbacks, bearer links,
/// arbitrary fragments, local files or short-lived loopback previews.
pub fn restorable_address(raw: &str) -> Option<String> {
    if raw.len() > 2048
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        || raw.contains(['\\', '"'])
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let host = url
        .host_str()?
        .trim_end_matches('.')
        .trim_matches(['[', ']']);
    if host == "localhost"
        || host.ends_with(".localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
    {
        return None;
    }
    // A fragment representing a document heading is useful. A URL or key/value
    // payload (common for OAuth) is not a document heading.
    if let Some(f) = url.fragment()
        && (f.len() > 80
            || !f
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_')))
    {
        return None;
    }
    for (key, value) in url.query_pairs() {
        if !matches!(
            key.to_ascii_lowercase().as_str(),
            "q" | "query"
                | "search"
                | "page"
                | "p"
                | "lang"
                | "hl"
                | "locale"
                | "sort"
                | "order"
                | "view"
                | "tab"
                | "section"
                | "version"
                | "id"
        ) || value.len() > 256
            || value
                .chars()
                .any(|c| c.is_control() || matches!(c, '=' | '&' | '@' | '#' | '?' | '/' | '\\'))
        {
            return None;
        }
    }
    Some(url.to_string())
}
