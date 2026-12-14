//! GitHub Release update checker and semantic version comparator.
//!
//! Queries `https://api.github.com/repos/<owner>/<repo>/releases/latest` using
//! [`crate::llm::build_http_client`] so configured HTTP/SOCKS5 proxies apply automatically.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::NetworkProxyConfig;
use crate::error::CoreError;
use crate::llm::build_http_client;

/// Default GitHub repository checked for Quench releases.
pub const DEFAULT_RELEASE_REPO: &str = "clockclock1/Quench";

/// Latest GitHub release metadata surfaced to Settings -> About & Updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseInfo {
    /// Git tag (e.g. `v0.3.0`).
    pub tag_name: String,
    /// Release title.
    pub name: String,
    /// Markdown release notes body.
    pub body: String,
    /// Browser URL to download the release assets.
    pub html_url: String,
    /// ISO-8601 publish timestamp, if present.
    pub published_at: String,
    /// `true` when `tag_name` is strictly newer than the running binary version.
    pub has_update: bool,
}

/// Parses a `v?MAJOR.MINOR.PATCH` string into `(major, minor, patch)`, ignoring pre-release suffixes.
fn parse_semver_triple(version: &str) -> Option<(u64, u64, u64)> {
    let clean = version.trim().trim_start_matches(['v', 'V']);
    let core = clean.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    Some((major, minor, patch))
}

/// Returns `true` when `candidate` is strictly newer than `current`.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let Some(cur) = parse_semver_triple(current) else {
        return false;
    };
    let Some(cand) = parse_semver_triple(candidate) else {
        return false;
    };
    cand > cur
}

/// Fetches the latest published GitHub Release for `repo` (e.g. `clockclock1/Quench`).
pub async fn check_latest_release(
    repo: &str,
    current_version: &str,
    proxy: Option<&NetworkProxyConfig>,
) -> Result<ReleaseInfo, CoreError> {
    let client = build_http_client(proxy, Some(Duration::from_secs(15)))
        .map_err(|err| CoreError::Config(err.to_string()))?;
    let url = format!(
        "https://api.github.com/repos/{}/releases/latest",
        repo.trim()
    );
    let resp = client
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|err| CoreError::Config(format!("update check failed: {err}")))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(ReleaseInfo {
            tag_name: format!("v{current_version}"),
            name: format!("Quench v{current_version}"),
            body: "No published GitHub releases yet.".to_string(),
            html_url: format!("https://github.com/{}/releases", repo.trim()),
            published_at: String::new(),
            has_update: false,
        });
    }
    if !resp.status().is_success() {
        return Err(CoreError::Config(format!(
            "update check failed with HTTP {}",
            resp.status()
        )));
    }
    let payload: Value = resp
        .json()
        .await
        .map_err(|err| CoreError::Config(format!("invalid release JSON: {err}")))?;
    let tag_name = payload
        .get("tag_name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&tag_name)
        .to_string();
    let body = payload
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let html_url = payload
        .get("html_url")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let published_at = payload
        .get("published_at")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let has_update = is_newer_version(current_version, &tag_name);
    Ok(ReleaseInfo {
        tag_name,
        name,
        body,
        html_url,
        published_at,
        has_update,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_and_prereleases() {
        assert!(is_newer_version("0.2.0", "v0.3.0"));
        assert!(is_newer_version("0.2.0", "0.2.1"));
        assert!(is_newer_version("0.2.0", "v1.0.0-beta.1"));
        assert!(!is_newer_version("0.2.0", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "v0.1.9"));
        assert!(!is_newer_version("0.2.0", "not-a-version"));
    }
}
