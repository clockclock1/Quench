//! Only predefined, unauthenticated public endpoints. Mirrors transport bytes; they
//! are never a source of trust for installer hashes or clickable destinations.
use super::*;
use futures_util::stream::{FuturesUnordered, StreamExt};

use reqwest::{StatusCode, Url};

pub(super) const MIRRORS: [&str; 3] = ["gh-proxy.org", "gh-proxy.com", "ghproxy.net"];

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
        })?
        .to_owned();
    let has_update = is_newer_version(current, &tag);
    let body = if has_update {
        bounded_body(latest, MAX_RELEASE_METADATA_BYTES)
            .await
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(|html| extract_release_notes_from_html(&html))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let mut info = ReleaseInfo {
        verified_metadata: !has_update,
        tag_name: tag.clone(),
        name: tag.clone(),
        body,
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

/// Extracts plain Markdown-like release notes from the official GitHub release page HTML
/// (`data-test-selector="body-content"` / `class="markdown-body"`).
///
/// Returns an empty string when the response does not contain a release body container,
/// so plain test stubs and unexpected pages never inject bogus text.
pub(super) fn extract_release_notes_from_html(html: &str) -> String {
    let marker_pos = html
        .find("data-test-selector=\"body-content\"")
        .or_else(|| html.find("class=\"markdown-body"));
    let Some(marker) = marker_pos else {
        return String::new();
    };
    let Some(gt_rel) = html[marker..].find('>') else {
        return String::new();
    };
    let content_start = marker + gt_rel + 1;
    let rest = &html[content_start..];
    // Find matching closing </div> by tracking nested <div / </div> depth.
    let mut depth: usize = 1;
    let mut pos = 0;
    let mut end = rest.len();
    while pos < rest.len() {
        let Some(lt_rel) = rest[pos..].find('<') else {
            break;
        };
        let tag_start = pos + lt_rel;
        if rest[tag_start..].starts_with("</div") {
            let after = rest[tag_start + 5..].chars().next();
            if matches!(after, Some('>' | ' ' | '\t' | '\n' | '\r')) {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    end = tag_start;
                    break;
                }
            }
        } else if rest[tag_start..].starts_with("<div") {
            let after = rest[tag_start + 4..].chars().next();
            if matches!(after, Some('>' | ' ' | '\t' | '\n' | '\r' | '/')) {
                depth = depth.saturating_add(1);
            }
        }
        pos = tag_start + 1;
    }
    html_fragment_to_markdown(&rest[..end])
}

fn html_fragment_to_markdown(fragment: &str) -> String {
    let mut out = String::with_capacity(fragment.len().min(8192));
    let mut i = 0;
    let bytes = fragment.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let Some(gt_rel) = fragment[i + 1..].find('>') else {
                break;
            };
            let raw_tag = fragment[i + 1..i + 1 + gt_rel].trim();
            let lower = raw_tag.to_ascii_lowercase();
            let tag_name = lower
                .trim_start_matches('/')
                .split_whitespace()
                .next()
                .unwrap_or_default();
            if !lower.starts_with('/') {
                match tag_name {
                    "h1" => {
                        push_newline(&mut out);
                        out.push_str("# ");
                    }
                    "h2" => {
                        push_newline(&mut out);
                        out.push_str("## ");
                    }
                    "h3" => {
                        push_newline(&mut out);
                        out.push_str("### ");
                    }
                    "h4" | "h5" | "h6" => {
                        push_newline(&mut out);
                        out.push_str("#### ");
                    }
                    "li" => {
                        push_newline(&mut out);
                        out.push_str("- ");
                    }
                    "br" => out.push('\n'),
                    _ => {}
                }
            } else if matches!(
                tag_name,
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "li" | "p" | "ul" | "ol" | "div"
            ) {
                push_newline(&mut out);
            }
            i += gt_rel + 2;
        } else if bytes[i] == b'&'
            && let Some(semi_rel) = fragment[i + 1..].find(';')
            && semi_rel <= 12
        {
            let entity = &fragment[i + 1..i + 1 + semi_rel];
            if let Some(decoded) = decode_html_entity(entity) {
                out.push_str(&decoded);
                i += semi_rel + 2;
                continue;
            }
            out.push('&');
            i += 1;
        } else {
            let ch = fragment[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out.lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn push_newline(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

fn decode_html_entity(entity: &str) -> Option<String> {
    match entity {
        "amp" => Some("&".into()),
        "lt" => Some("<".into()),
        "gt" => Some(">".into()),
        "quot" => Some("\"".into()),
        "apos" | "#39" => Some("'".into()),
        "nbsp" => Some(" ".into()),
        s if s.starts_with("#x") || s.starts_with("#X") => u32::from_str_radix(&s[2..], 16)
            .ok()
            .and_then(char::from_u32)
            .map(String::from),
        s if s.starts_with('#') => s[1..]
            .parse::<u32>()
            .ok()
            .and_then(char::from_u32)
            .map(String::from),
        _ => None,
    }
}

/// Maximum probe slice size used to rank routes by real download throughput.
const PROBE_MAX_BYTES: u64 = 128 * 1024;
/// Maximum time spent probing each route before falling back to partial/unranked order.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Rank the configured routes by measured streaming throughput (falling back to TTFB when a
/// server only supplies a tiny slice). No probe downloads the whole package; a single-origin
/// source needs no probe.
pub(super) async fn ranked(client: &Client, urls: Vec<String>, total: u64) -> Vec<String> {
    if urls.len() <= 1 || total == 0 {
        return urls;
    }
    let probe_end = total
        .saturating_sub(1)
        .min(PROBE_MAX_BYTES.saturating_sub(1));
    let range_header = format!("bytes=0-{probe_end}");
    let expected_full = format!("bytes 0-{probe_end}/{total}");
    let expected_single = format!("bytes 0-0/{total}");
    let mut probes = FuturesUnordered::new();
    for (idx, url) in urls.iter().enumerate() {
        let range_header = range_header.clone();
        let expected_full = expected_full.clone();
        let expected_single = expected_single.clone();
        probes.push(async move {
            let started = std::time::Instant::now();
            let resp = client
                .fetch(url, Some(&range_header), false, PROBE_TIMEOUT)
                .await
                .ok()?;
            let status = resp.status();
            let ok = match status {
                StatusCode::PARTIAL_CONTENT => {
                    let cr = resp
                        .headers()
                        .get(reqwest::header::CONTENT_RANGE)
                        .and_then(|v| v.to_str().ok());
                    cr == Some(expected_full.as_str()) || cr == Some(expected_single.as_str())
                }
                StatusCode::OK => resp.content_length().is_none_or(|n| n == total),
                _ => false,
            };
            if !ok {
                return None;
            }
            let supports_range = status == StatusCode::PARTIAL_CONTENT;
            let mut resp = resp;
            let mut got: u64 = 0;
            let target = (probe_end + 1).min(PROBE_MAX_BYTES);
            let read_result = tokio::time::timeout(Duration::from_millis(2_200), async {
                while got < target {
                    match resp.chunk().await {
                        Ok(Some(chunk)) if !chunk.is_empty() => {
                            got = got.saturating_add(chunk.len() as u64);
                            if !supports_range {
                                break;
                            }
                        }
                        _ => break,
                    }
                }
            })
            .await;
            if got == 0 {
                return None;
            }
            let elapsed_ms = started.elapsed().as_millis().max(1) as u64;
            // Bytes per second (prefer Range-capable routes when throughput is comparable).
            let mut bps = got.saturating_mul(1_000) / elapsed_ms;
            if read_result.is_err() {
                bps /= 2;
            }
            Some((idx, supports_range, bps))
        });
    }
    let mut ranked_hits = Vec::new();
    while let Some(hit) = probes.next().await {
        if let Some(entry) = hit {
            ranked_hits.push(entry);
        }
    }
    ranked_hits.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
    let mut order: Vec<usize> = ranked_hits.into_iter().map(|(i, _, _)| i).collect();
    for i in 0..urls.len() {
        if !order.contains(&i) {
            order.push(i);
        }
    }
    order.into_iter().map(|i| urls[i].clone()).collect()
}
