//! Only predefined, unauthenticated public endpoints. Mirrors transport bytes; they
//! are never a source of trust for installer hashes or clickable destinations.
use super::*;
use futures_util::stream::{FuturesUnordered, StreamExt};

use reqwest::{StatusCode, Url};

const MIRRORS: [&str; 2] = ["gh-proxy.com", "gh-proxy.org"];

pub(super) fn redirect_allowed(from: &Url, to: &Url) -> bool {
    let target = to.host_str().unwrap_or_default();
    to.scheme() == "https"
        && to.port().is_none()
        && to.username().is_empty()
        && to.password().is_none()
        && (matches!(
            target,
            "github.com"
                | "api.github.com"
                | "release-assets.githubusercontent.com"
                | "objects.githubusercontent.com"
        ) || (MIRRORS.contains(&from.host_str().unwrap_or_default())
            && MIRRORS.contains(&target)))
}

pub(super) fn sources(official: &str) -> Vec<String> {
    let mut sources = vec![official.to_owned()];
    // Never send configured private repo names, queries or signed URLs to third parties.
    if official == format!("https://api.github.com/repos/{DEFAULT_RELEASE_REPO}/releases/latest")
        || (official.starts_with(&format!(
            "https://github.com/{DEFAULT_RELEASE_REPO}/releases/download/"
        )) && !official.contains(['?', '#']))
    {
        sources.extend(
            MIRRORS
                .iter()
                .map(|host| format!("https://{host}/{official}")),
        );
    }
    sources
}

pub(super) async fn release(
    client: &Client,
    url: &str,
    current: &str,
    owner: &str,
    repo: &str,
) -> Result<ReleaseInfo, CoreError> {
    let web = (format!("{owner}/{repo}") == DEFAULT_RELEASE_REPO)
        .then_some("https://github.com/clockclock1/Quench/releases");
    release_from(client, sources(url), current, owner, repo, web).await
}

pub(super) async fn release_from(
    client: &Client,
    routes: Vec<String>,
    current: &str,
    owner: &str,
    repo: &str,
    official_web: Option<&str>,
) -> Result<ReleaseInfo, CoreError> {
    let mut pending = FuturesUnordered::new();
    for (index, url) in routes.into_iter().enumerate() {
        pending.push(async move {
            let official = index == 0;
            if !official {
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
            let mut last = update_error("update check did not complete");
            for attempt in 0..2 {
                if attempt > 0 {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                let response = match client.fetch(&url, None, true, Duration::from_secs(7)).await {
                    Ok(r) => r,
                    Err(err) => {
                        last = err;
                        continue;
                    }
                };
                let status = response.status();
                if official && status == StatusCode::NOT_FOUND {
                    return (
                        official,
                        Ok((
                            ReleaseInfo {
                                verified_metadata: true,
                                tag_name: format!("v{current}"),
                                name: format!("Quench v{current}"),
                                body: String::new(),
                                html_url: format!("https://github.com/{owner}/{repo}/releases"),
                                published_at: String::new(),
                                has_update: false,
                                assets: Vec::new(),
                            },
                            Vec::new(),
                        )),
                    );
                }
                if status != StatusCode::OK {
                    last = update_error(format!("update check failed with HTTP {status}"));
                    if !status.is_server_error()
                        && !matches!(
                            status,
                            StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
                        )
                    {
                        break;
                    }
                    continue;
                }
                match bounded_body(response, MAX_RELEASE_METADATA_BYTES)
                    .await
                    .and_then(|bytes| parse_release(&bytes, current, owner, repo, official))
                {
                    Ok(info) => return (official, Ok(info)),
                    Err(e) => last = e,
                }
            }
            (official, Err(last))
        });
    }
    let mut mirrors = Vec::new();
    let mut error = update_error("could not reach the official GitHub release service");
    while let Some((official, result)) = pending.next().await {
        match result {
            Ok((info, _)) if official => return Ok(info),
            Ok((info, assets)) if info.has_update => mirrors.push((info, assets)),
            Err(e) if official => error = e,
            _ => (),
        }
    }
    if let Some(web) = official_web
        && let Ok(info) = confirm_at_official_website(client, web, current, &mirrors).await
    {
        return Ok(info);
    }
    // Mirrored metadata may be stale or invented. Never report a definitive
    // up-to-date result or offer an install if the authority was unreachable.
    mirrors
        .into_iter()
        .map(|(info, _)| info)
        .max_by_key(|info| parse_semver_triple(&info.tag_name))
        .ok_or(error)
}

async fn confirm_at_official_website(
    client: &Client,
    releases_url: &str,
    current: &str,
    mirrors: &[(ReleaseInfo, Vec<ReleaseAsset>)],
) -> Result<ReleaseInfo, CoreError> {
    let latest = client
        .fetch(
            &format!("{releases_url}/latest"),
            None,
            false,
            Duration::from_secs(7),
        )
        .await?;
    if latest.status() != StatusCode::OK {
        return Err(update_error("official GitHub release page unreachable"));
    }
    let prefix = format!("{releases_url}/tag/");
    let tag = latest
        .url()
        .as_str()
        .strip_prefix(&prefix)
        .filter(|tag| {
            safe_asset_name(tag)
                && parse_semver_triple(tag).is_some()
                && !tag.split('+').next().is_some_and(|tag| tag.contains('-'))
        })
        .ok_or_else(|| {
            update_error("official GitHub release page did not resolve to a stable tag")
        })?;
    let has_update = is_newer_version(current, tag);
    let mut info = ReleaseInfo {
        verified_metadata: !has_update,
        tag_name: tag.to_owned(),
        name: tag.to_owned(),
        body: String::new(),
        html_url: format!("{prefix}{tag}"),
        published_at: String::new(),
        has_update,
        assets: Vec::new(),
    };
    if !has_update {
        return Ok(info);
    }
    // A mirror can report names and package sizes, but may never authorize bytes.
    // Only assets from the tag just confirmed by the official website qualify.
    let mut candidates = std::collections::BTreeMap::<String, Option<ReleaseAsset>>::new();
    for (_, assets) in mirrors.iter().filter(|(hint, _)| hint.tag_name == tag) {
        for asset in assets {
            let slot = candidates
                .entry(asset.name.clone())
                .or_insert_with(|| Some(asset.clone()));
            if slot
                .as_ref()
                .is_some_and(|old| old.size_bytes != asset.size_bytes)
            {
                *slot = None;
            }
        }
    }
    if candidates.values().all(Option::is_none) {
        return Ok(info);
    }
    let manifest_url = format!("{releases_url}/download/{tag}/{MANIFEST_NAME}");
    // No mirror fallback for a checksum manifest whose own digest is not already trusted.
    let manifest = async {
        let r = client
            .fetch(&manifest_url, None, false, Duration::from_secs(10))
            .await?;
        if r.status() != StatusCode::OK {
            return Err(update_error("official GitHub manifest unavailable"));
        }
        bounded_body(r, MAX_MANIFEST_BYTES).await
    }
    .await;
    if let Ok(bytes) = manifest {
        info.assets = candidates
            .into_values()
            .flatten()
            .filter_map(|mut asset| {
                let digest = manifest_checksum(&bytes, &asset.name).ok()?;
                asset.checksum = ChecksumSource::Github(format!("sha256:{digest}"));
                Some(asset)
            })
            .collect();
        info.verified_metadata = !info.assets.is_empty();
    }
    Ok(info)
}

/// Rank the configured routes by time to first usable byte. No probe needs to
/// download the whole package; a direct-only or loopback origin needs no probe.
pub(super) async fn ranked(client: &Client, urls: Vec<String>, total: u64) -> Vec<String> {
    if urls.len() <= 1 {
        return urls;
    }
    let mut probes = FuturesUnordered::new();
    for (idx, url) in urls.iter().enumerate() {
        probes.push(async move {
            let r = client
                .fetch(url, Some("bytes=0-0"), false, Duration::from_secs(3))
                .await
                .ok()?;
            let ok = match r.status() {
                StatusCode::PARTIAL_CONTENT => {
                    r.headers()
                        .get(reqwest::header::CONTENT_RANGE)
                        .and_then(|v| v.to_str().ok())
                        == Some(&format!("bytes 0-0/{total}"))
                }
                StatusCode::OK => r.content_length().is_none_or(|n| n == total),
                _ => false,
            };
            if !ok {
                return None;
            }
            let mut r = r;
            r.chunk()
                .await
                .ok()
                .flatten()
                .filter(|bytes| !bytes.is_empty())
                .map(|_| idx)
        });
    }
    let mut order = Vec::new();
    while let Some(idx) = probes.next().await {
        if let Some(i) = idx {
            order.push(i);
        }
    }
    for i in 0..urls.len() {
        if !order.contains(&i) {
            order.push(i);
        }
    }
    order.into_iter().map(|i| urls[i].clone()).collect()
}
