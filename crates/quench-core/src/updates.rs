//! GitHub Release update checker, semantic version comparator, streaming installer download
//! with SHA-256 verification, and update launcher.
//!
//! Queries the GitHub Releases API over HTTPS using the app's proxy configuration.
//! Packages require either a GitHub-provided SHA-256 digest or a checksum manifest
//! from that same published release.

mod http;
mod routes;
#[cfg(windows)]
mod windows_proxy;
use http::{Client, update_http_client};
mod cache;
#[cfg(windows)]
mod installed;
#[cfg(windows)]
pub use installed::{
    ArmedUpdate, CommitReadyUpdate, PreparedUpdate, RelaunchTarget,
    confirm_installed_update_after_relaunch,
};
mod transfer;
#[cfg(test)]
use cache::inspect_with_client;
pub use cache::{CachedDownload, confirm_installed_update, inspect_cached_release};
#[cfg(test)]
mod transport_tests;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::Response;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use crate::config::NetworkProxyConfig;
use crate::error::CoreError;
use crate::llm::build_http_client_builder;

/// Default GitHub repository checked for Quench releases.
pub const DEFAULT_RELEASE_REPO: &str = "clockclock1/Quench";
/// Maximum wait after successfully launching Setup for the READY acknowledgement.
#[cfg(windows)]
pub const INSTALLER_READY_TIMEOUT: Duration = Duration::from_secs(60);
/// Maximum update download size accepted (512 MiB).
pub const MAX_UPDATE_ASSET_BYTES: u64 = 512 * 1024 * 1024;

const MANIFEST_NAME: &str = "SHA256SUMS.txt";
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_RELEASE_METADATA_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum ChecksumSource {
    Github(String),
    Manifest {
        url: String,
        size_bytes: u64,
        github_digest: Option<String>,
    },
    Unavailable,
}

/// One downloadable binary/installer asset attached to a GitHub release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    /// Filename (e.g. `quench-v0.3.0-windows-x64.zip`).
    pub name: String,
    /// Direct download URL (`browser_download_url`).
    download_url: String,
    /// Size in bytes.
    pub size_bytes: u64,
    checksum: ChecksumSource,
}

impl ReleaseAsset {
    /// Whether the release supplied a usable checksum source for this package.
    pub fn has_checksum_source(&self) -> bool {
        match &self.checksum {
            ChecksumSource::Github(digest) => parse_github_digest(digest).is_ok(),
            ChecksumSource::Manifest { github_digest, .. } => github_digest
                .as_deref()
                .is_none_or(|digest| parse_github_digest(digest).is_ok()),
            ChecksumSource::Unavailable => false,
        }
    }
}

/// Latest GitHub release metadata surfaced to Settings -> About & Updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseInfo {
    /// Only independently obtained official release metadata can authorize installer verification.
    #[serde(default)]
    pub verified_metadata: bool,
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
    /// Downloadable assets published on this release.
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
}

/// Verified downloaded release package stored inside `<install_root>/updates/`
/// (falling back to `<data_root>/updates/` only when the install root is read-only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadedUpdate {
    /// Path to the downloaded installer/archive on disk.
    pub file_path: PathBuf,
    /// Lowercase hex SHA-256 of the downloaded bytes.
    pub sha256: String,
    /// File size in bytes.
    pub bytes: u64,
}

fn update_error(message: impl Into<String>) -> CoreError {
    CoreError::Config(message.into())
}

fn safe_asset_name(name: &str) -> bool {
    let basename = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    !matches!(basename.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !(basename.len() == 4
            && (basename.starts_with("COM") || basename.starts_with("LPT"))
            && basename.as_bytes()[3].is_ascii_digit())
        && name.len() <= 200
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && !name.ends_with('.')
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.+".contains(&c))
}

fn parse_sha256(digest: &str) -> Result<String, CoreError> {
    if digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(digest.to_ascii_lowercase())
    } else {
        Err(update_error("invalid SHA-256 checksum in release metadata"))
    }
}

fn parse_github_digest(digest: &str) -> Result<String, CoreError> {
    parse_sha256(
        digest
            .strip_prefix("sha256:")
            .ok_or_else(|| update_error("release digest must use SHA-256"))?,
    )
}

fn parse_repository(repo: &str) -> Result<(&str, &str), CoreError> {
    let (owner, name) = repo
        .split_once('/')
        .ok_or_else(|| update_error("invalid GitHub release repository"))?;
    if !safe_asset_name(owner) || !safe_asset_name(name) {
        return Err(update_error("invalid GitHub release repository"));
    }
    Ok((owner, name))
}

fn release_asset_url(owner: &str, repo: &str, tag: &str, name: &str) -> String {
    // All four components are validated ASCII single path segments.
    format!("https://github.com/{owner}/{repo}/releases/download/{tag}/{name}")
}

async fn bounded_body(mut response: Response, limit: u64) -> Result<Vec<u8>, CoreError> {
    if response.content_length().is_some_and(|size| size > limit) {
        return Err(update_error("update metadata exceeds size limit"));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|err| {
        update_error(format!(
            "failed reading update metadata: {}",
            err.without_url()
        ))
    })? {
        if chunk.len() as u64 > limit - bytes.len() as u64 {
            return Err(update_error("update metadata exceeds size limit"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn manifest_checksum(bytes: &[u8], asset_name: &str) -> Result<String, CoreError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| update_error("release checksum manifest is not UTF-8"))?;
    let mut expected = None;
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let (digest, name) = line
            .get(..64)
            .zip(line.get(64..))
            .and_then(|(hash, rest)| {
                rest.strip_prefix("  ")
                    .or_else(|| rest.strip_prefix(" *"))
                    .map(|name| (hash, name))
            })
            .ok_or_else(|| update_error("malformed entry in release checksum manifest"))?;
        let digest = parse_sha256(digest)?;
        if !safe_asset_name(name) {
            return Err(update_error(
                "invalid filename in release checksum manifest",
            ));
        }
        if name == asset_name && expected.replace(digest).is_some() {
            return Err(update_error(
                "duplicate package in release checksum manifest",
            ));
        }
    }
    expected.ok_or_else(|| update_error("package is missing from release checksum manifest"))
}

/// Parses a `v?MAJOR.MINOR.PATCH` string into `(major, minor, patch)`, ignoring pre-release suffixes.
fn parse_semver_triple(version: &str) -> Option<(u64, u64, u64)> {
    let clean = version.trim();
    let clean = clean.strip_prefix(['v', 'V']).unwrap_or(clean);
    let core = clean.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    parts.next().is_none().then_some((major, minor, patch))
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

/// Picks the best release asset matching `target_os` (`"windows"`, `"macos"`, `"linux"`)
/// for the current binary's CPU architecture (`std::env::consts::ARCH`).
pub fn pick_platform_asset<'a>(
    assets: &'a [ReleaseAsset],
    target_os: &str,
) -> Option<&'a ReleaseAsset> {
    pick_platform_asset_for_arch(assets, target_os, std::env::consts::ARCH)
}

/// Picks the best release asset matching both `target_os` (`"windows"`, `"macos"`, `"linux"`)
/// and `target_arch` (`"x86_64"`, `"aarch64"`, `"arm64"`, etc.), preferring native installers
/// (`.exe`/`.msi`, `.dmg`, `.deb`/`.AppImage`/`.rpm`) over portable archives.
pub fn pick_platform_asset_for_arch<'a>(
    assets: &'a [ReleaseAsset],
    target_os: &str,
    target_arch: &str,
) -> Option<&'a ReleaseAsset> {
    let os = target_os.to_ascii_lowercase();
    let arch = target_arch.to_ascii_lowercase();
    let want_arm64 = arch == "aarch64" || arch == "arm64";
    let want_x64 = arch == "x86_64" || arch == "x64" || arch == "amd64";

    assets
        .iter()
        .filter_map(|asset| {
            let lower = asset.name.to_ascii_lowercase();
            let format_rank: u8 = match os.as_str() {
                "windows" => {
                    let os_ok = lower.contains("windows")
                        || lower.contains("win64")
                        || lower.contains("pc-windows");
                    if !os_ok {
                        return None;
                    }
                    if lower.ends_with(".exe") {
                        40
                    } else if lower.ends_with(".msi") {
                        30
                    } else if lower.ends_with(".zip") {
                        20
                    } else {
                        return None;
                    }
                }
                "macos" | "darwin" => {
                    let os_ok = lower.contains("macos")
                        || lower.contains("darwin")
                        || lower.contains("apple");
                    if !os_ok {
                        return None;
                    }
                    if lower.ends_with(".dmg") {
                        40
                    } else if lower.ends_with(".zip") {
                        25
                    } else if lower.ends_with(".tar.gz") {
                        20
                    } else {
                        return None;
                    }
                }
                _ => {
                    if !lower.contains("linux") {
                        return None;
                    }
                    if lower.ends_with(".appimage") {
                        40
                    } else if lower.ends_with(".deb") {
                        35
                    } else if lower.ends_with(".rpm") {
                        30
                    } else if lower.ends_with(".tar.gz") {
                        20
                    } else if lower.ends_with(".zip") {
                        15
                    } else {
                        return None;
                    }
                }
            };

            let has_arm64 = lower.contains("arm64") || lower.contains("aarch64");
            let has_x64 = lower.contains("x86_64")
                || lower.contains("x64")
                || lower.contains("amd64")
                || lower.contains("win64");
            let arch_rank: u8 = if want_arm64 {
                if has_arm64 {
                    100
                } else if has_x64 {
                    return None;
                } else {
                    50
                }
            } else if want_x64 {
                if has_x64 {
                    100
                } else if has_arm64 {
                    return None;
                } else {
                    50
                }
            } else {
                50
            };

            Some((arch_rank as u16 * 100 + format_rank as u16, asset))
        })
        .max_by_key(|(score, _)| *score)
        .map(|(_, asset)| asset)
}

/// Fetches the latest published GitHub Release for `repo` (e.g. `clockclock1/Quench`).
pub async fn check_latest_release(
    repo: &str,
    current_version: &str,
    proxy: Option<&NetworkProxyConfig>,
) -> Result<ReleaseInfo, CoreError> {
    let (owner, repo_name) = parse_repository(repo.trim())?;
    let client = update_http_client(proxy, Duration::from_secs(15))?;
    let url = format!("https://api.github.com/repos/{owner}/{repo_name}/releases/latest");
    routes::release(&client, &url, current_version, owner, repo_name).await
}

fn parse_release(
    bytes: &[u8],
    current_version: &str,
    owner: &str,
    repo_name: &str,
    verified_metadata: bool,
) -> Result<(ReleaseInfo, Vec<ReleaseAsset>), CoreError> {
    let payload: Value = serde_json::from_slice(bytes)
        .map_err(|err| update_error(format!("invalid release JSON: {err}")))?;
    let tag_name = payload
        .get("tag_name")
        .and_then(Value::as_str)
        .filter(|tag| safe_asset_name(tag) && parse_semver_triple(tag).is_some())
        .ok_or_else(|| update_error("invalid release tag in GitHub metadata"))?
        .to_string();
    let name = if verified_metadata {
        payload
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&tag_name)
    } else {
        &tag_name
    }
    .to_owned();
    let body = if verified_metadata {
        payload
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
    } else {
        ""
    }
    .to_owned();
    let html_url = format!("https://github.com/{owner}/{repo_name}/releases/tag/{tag_name}");
    let published_at = if verified_metadata {
        payload
            .get("published_at")
            .and_then(Value::as_str)
            .unwrap_or_default()
    } else {
        ""
    }
    .to_owned();
    let has_update = is_stable_update(&payload, current_version, &tag_name);
    let mut assets = if has_update {
        github_release_assets(&payload, owner, repo_name, &tag_name)
    } else {
        Vec::new()
    };
    // Mirror candidates supply only names/sizes; never use their checksums or manifests.
    let mirror_assets = if verified_metadata {
        Vec::new()
    } else {
        for asset in &mut assets {
            asset.checksum = ChecksumSource::Unavailable;
        }
        std::mem::take(&mut assets)
    };
    Ok((
        ReleaseInfo {
            verified_metadata,
            tag_name,
            name,
            body,
            html_url,
            published_at,
            has_update,
            assets,
        },
        mirror_assets,
    ))
}

fn is_stable_update(payload: &Value, current_version: &str, tag: &str) -> bool {
    let is_false_flag = |flag| match payload.get(flag) {
        None => true,
        Some(value) => value.as_bool() == Some(false),
    };
    is_false_flag("draft")
        && is_false_flag("prerelease")
        && !tag.split('+').next().is_some_and(|tag| tag.contains('-'))
        && is_newer_version(current_version, tag)
}

fn packaged_asset_name(name: &str, prefix: &str) -> bool {
    // Keep this table in step with the release workflow's published artifacts.
    let Some(target) = name.strip_prefix(prefix) else {
        return false;
    };
    for arch in ["x86_64", "arm64"] {
        let windows = format!("windows-{arch}");
        let linux = format!("linux-{arch}");
        if target
            .strip_prefix(&windows)
            .is_some_and(|ext| matches!(ext, "-setup.exe" | ".msi" | ".zip"))
            || target
                .strip_prefix(&linux)
                .is_some_and(|ext| matches!(ext, ".deb" | ".rpm" | ".tar.gz"))
        {
            return true;
        }
    }
    matches!(target, "macos-arm64.dmg" | "macos-arm64.tar.gz")
}

fn github_digest(item: &Value) -> Option<String> {
    item.get("digest")
        .filter(|value| !value.is_null())
        .map(|value| value.as_str().unwrap_or_default().to_string())
}

fn github_release_assets(payload: &Value, owner: &str, repo: &str, tag: &str) -> Vec<ReleaseAsset> {
    let Some(items) = payload.get("assets").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut manifests = items
        .iter()
        .filter(|item| item.get("name").and_then(Value::as_str) == Some(MANIFEST_NAME));
    let manifest = match (manifests.next(), manifests.next()) {
        (Some(item), None) => item
            .get("size")
            .and_then(Value::as_u64)
            .filter(|size| *size > 0 && *size <= MAX_MANIFEST_BYTES)
            .map(|size_bytes| ChecksumSource::Manifest {
                url: release_asset_url(owner, repo, tag, MANIFEST_NAME),
                size_bytes,
                github_digest: github_digest(item),
            }),
        _ => None,
    };
    let mut counts = std::collections::HashMap::<&str, usize>::new();
    for item in items {
        if let Some(name) = item.get("name").and_then(Value::as_str) {
            *counts.entry(name).or_default() += 1;
        }
    }
    let prefix = format!("quench-{tag}-");
    items
        .iter()
        .filter_map(|item| {
            let name = item.get("name")?.as_str()?;
            if !safe_asset_name(name) || !packaged_asset_name(name, &prefix) || counts[name] != 1 {
                return None;
            }
            let size_bytes = item.get("size").and_then(Value::as_u64)?;
            if size_bytes == 0 || size_bytes > MAX_UPDATE_ASSET_BYTES {
                return None;
            }
            let checksum = github_digest(item)
                .map(ChecksumSource::Github)
                .or_else(|| manifest.clone())
                .unwrap_or(ChecksumSource::Unavailable);
            Some(ReleaseAsset {
                name: name.to_string(),
                download_url: release_asset_url(owner, repo, tag, name),
                size_bytes,
                checksum,
            })
        })
        .collect()
}

/// Downloads the package into `cache_dir` after resolving a trusted release SHA-256.
/// Missing, malformed, conflicting or mismatched metadata prevents staging a final package.
pub async fn download_and_verify_release(
    asset: &ReleaseAsset,
    cache_dir: &Path,
    proxy: Option<&NetworkProxyConfig>,
    cancel: &CancellationToken,
) -> Result<DownloadedUpdate, CoreError> {
    download_and_verify_release_with_progress(asset, cache_dir, proxy, cancel, |_, _| {}).await
}

/// Downloads a checksummed installer, notifying the caller of persisted and completed bytes.
/// After a corrupt part or a server ignoring Range the received count may restart at zero.
pub async fn download_and_verify_release_with_progress(
    asset: &ReleaseAsset,
    cache_dir: &Path,
    proxy: Option<&NetworkProxyConfig>,
    cancel: &CancellationToken,
    progress: impl Fn(u64, u64) + Send + Sync,
) -> Result<DownloadedUpdate, CoreError> {
    let client = update_http_client(proxy, Duration::from_secs(25 * 60))?;
    download_with_progress(&client, asset, cache_dir, cancel, &progress).await
}

async fn checked_response(client: &Client, url: &str) -> Result<Response, CoreError> {
    let response = client
        .fetch(url, None, false, Duration::from_secs(10))
        .await?;
    if !response.status().is_success() {
        return Err(update_error(format!(
            "update download returned HTTP {}",
            response.status()
        )));
    }
    Ok(response)
}

async fn expected_sha256(client: &Client, asset: &ReleaseAsset) -> Result<String, CoreError> {
    match &asset.checksum {
        ChecksumSource::Github(digest) => parse_github_digest(digest),
        ChecksumSource::Manifest {
            url,
            size_bytes,
            github_digest,
        } => {
            let expected = github_digest
                .as_deref()
                .map(parse_github_digest)
                .transpose()?;
            let candidates = if expected.is_some() {
                routes::sources(url)
            } else {
                vec![url.clone()]
            };
            let mut last = update_error("release checksum manifest unavailable");
            for attempt in 0..candidates.len() * 2 {
                if attempt >= candidates.len() {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                let candidate = &candidates[attempt % candidates.len()];
                let result = async {
                    let bytes = bounded_body(
                        checked_response(client, candidate).await?,
                        MAX_MANIFEST_BYTES,
                    )
                    .await?;
                    if bytes.len() as u64 != *size_bytes {
                        return Err(update_error("release checksum manifest size mismatch"));
                    }
                    if expected
                        .as_ref()
                        .is_some_and(|digest| hex::encode(Sha256::digest(&bytes)) != *digest)
                    {
                        return Err(update_error("release checksum manifest digest mismatch"));
                    }
                    manifest_checksum(&bytes, &asset.name)
                }
                .await;
                match result {
                    Ok(digest) => return Ok(digest),
                    Err(e) => last = e,
                }
            }
            Err(last)
        }
        ChecksumSource::Unavailable => Err(update_error(
            "no trusted SHA-256 checksum published for this update; use the GitHub release page",
        )),
    }
}

#[cfg(test)]
async fn download_verified(
    client: &Client,
    asset: &ReleaseAsset,
    cache_dir: &Path,
    cancel: &CancellationToken,
) -> Result<DownloadedUpdate, CoreError> {
    if !safe_asset_name(&asset.name) {
        return Err(update_error("invalid release asset filename"));
    }
    if asset.size_bytes == 0 || asset.size_bytes > MAX_UPDATE_ASSET_BYTES {
        return Err(update_error("invalid release asset size"));
    }

    download_with_progress(client, asset, cache_dir, cancel, &|_, _| {}).await
}

async fn download_with_progress(
    client: &Client,
    asset: &ReleaseAsset,
    cache_dir: &Path,
    cancel: &CancellationToken,
    progress: &(impl Fn(u64, u64) + Send + Sync),
) -> Result<DownloadedUpdate, CoreError> {
    if !safe_asset_name(&asset.name)
        || asset.size_bytes == 0
        || asset.size_bytes > MAX_UPDATE_ASSET_BYTES
    {
        return Err(update_error("invalid release asset filename or size"));
    }
    let expected = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(update_error("update download cancelled")),
        result = expected_sha256(client,asset) => result?,
    };
    transfer::download(
        client,
        asset,
        cache_dir,
        cancel,
        progress,
        &expected,
        routes::sources(&asset.download_url),
    )
    .await
}

fn verify_cached_update(update: &DownloadedUpdate) -> Result<std::fs::File, CoreError> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // The handle is retained through launch. No other handle can replace or
        // write this installer while we hash and start it.
        // Pin the directory entry itself rather than following a replaceable link.
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options
            .share_mode(1)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT); // FILE_SHARE_READ
    }
    let mut file = {
        #[cfg(windows)]
        {
            retry_sharing(|| options.open(&update.file_path))
        }
        #[cfg(not(windows))]
        {
            options.open(&update.file_path)
        }
    }
    .map_err(|err| update_error(format!("failed to reopen verified update: {err}")))?;
    let metadata = file
        .metadata()
        .map_err(|err| update_error(format!("failed inspecting verified update: {err}")))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(update_error("update package must not be a reparse point"));
        }
    }
    if !metadata.is_file()
        || update.bytes == 0
        || metadata.len() != update.bytes
        || update.bytes > MAX_UPDATE_ASSET_BYTES
    {
        return Err(update_error(
            "verified update file no longer matches its expected size",
        ));
    }
    let mut remaining = update.bytes;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let size = file
            .read(&mut buffer)
            .map_err(|err| update_error(format!("failed reading verified update: {err}")))?;
        if size == 0 {
            break;
        }
        remaining = remaining
            .checked_sub(size as u64)
            .ok_or_else(|| update_error("verified update grew on disk"))?;
        hasher.update(&buffer[..size]);
    }
    if remaining != 0 || hex::encode(hasher.finalize()) != parse_sha256(&update.sha256)? {
        return Err(update_error(
            "verified update file no longer matches its SHA-256",
        ));
    }
    Ok(file)
}

#[cfg(windows)]
fn retry_sharing<T>(mut operation: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    // Only retry definite sharing/lock violations before an operation succeeds.
    // Never retry a started installer, a checksum mismatch, permissions or UAC cancellation.
    const DELAYS: &[u64] = &[100, 250, 500, 1000];
    for delay in DELAYS {
        match operation() {
            Err(error) if matches!(error.raw_os_error(), Some(32 | 33 | 1224)) => {
                std::thread::sleep(Duration::from_millis(*delay))
            }
            result => return result,
        }
    }
    operation()
}

#[cfg(windows)]
fn system_directory() -> Result<PathBuf, CoreError> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buffer = [0u16; 32768];
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if len == 0 || len >= buffer.len() {
        return Err(update_error(
            "failed to locate the Windows system directory",
        ));
    }
    Ok(std::ffi::OsString::from_wide(&buffer[..len]).into())
}

/// Whether this executable belongs to one registered Inno Setup installation.
pub fn supports_silent_in_place() -> bool {
    #[cfg(windows)]
    {
        installed::supported()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Whether silent in-place updates will trigger a Windows UAC elevation prompt.
///
/// Returns `true` only for per-machine (`HKLM` / `Program Files`) installations.
/// Per-user (`HKCU` / `%LOCALAPPDATA%\Programs\Quench`) installations update silently without UAC.
pub fn install_requires_elevation() -> bool {
    #[cfg(windows)]
    {
        installed::requires_elevation()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Returns `true` when a sibling `quench.exe` (CLI/TUI) from the same registered
/// Windows Inno Setup installation directory is currently running or holds a file lock.
pub fn sibling_cli_in_use() -> bool {
    #[cfg(windows)]
    {
        installed::sibling_cli_in_use()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Returns `true` when the running `quench.exe` belongs to a registered non-portable
/// Windows Inno Setup installation (co-located with `quench-ui.exe`).
pub fn cli_in_registered_install() -> bool {
    #[cfg(windows)]
    {
        installed::cli_in_registered_install()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Returns `true` when the running `quench.exe` lives in a per-machine (`HKLM`)
/// registered Windows Inno Setup installation that requires UAC elevation to update.
pub fn cli_requires_elevation() -> bool {
    #[cfg(windows)]
    {
        installed::cli_requires_elevation()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Returns `true` when a sibling `quench-ui.exe` (desktop) from the same registered
/// Windows Inno Setup installation directory is currently running or holds a file lock.
pub fn sibling_ui_in_use() -> bool {
    #[cfg(windows)]
    {
        installed::sibling_ui_in_use()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Arms and commits a silent two-phase Windows Setup handoff for the running `quench.exe`.
/// Caller must exit promptly after `Ok(())` so Setup can replace both `quench.exe` and
/// `quench-ui.exe` and relaunch according to `relaunch`.
#[cfg(windows)]
pub fn launch_cli_silent_update(
    update: &DownloadedUpdate,
    relaunch: RelaunchTarget,
) -> Result<(), CoreError> {
    installed::prepare_cli(update, relaunch)?.start()?.commit()
}

/// Verifies a cached package and opens the interactive installer (Windows `.exe`/`.msi`)
/// without silent `/QUENCHWAITPID` flags, or reveals the file in the OS file manager on
/// other platforms. Safe to call from the CLI/TUI before exiting to release file locks.
pub fn launch_interactive_installer(update: &DownloadedUpdate) -> Result<(), CoreError> {
    let _pin = verify_cached_update(update)?;
    #[cfg(windows)]
    {
        let ext = update
            .file_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        if ext.eq_ignore_ascii_case("exe") {
            return std::process::Command::new(&update.file_path)
                .spawn()
                .map(|_| ())
                .map_err(|e| update_error(format!("failed to start installer: {e}")));
        }
        reveal_downloaded_update(update)
    }
    #[cfg(not(windows))]
    {
        reveal_downloaded_update(update)
    }
}

/// Reveals a verified package in its folder; never runs it or quits the application.
pub fn reveal_downloaded_update(update: &DownloadedUpdate) -> Result<(), CoreError> {
    let _pin = verify_cached_update(update)?;
    #[cfg(windows)]
    let launched = {
        let sys = system_directory()?;
        let explorer = sys
            .parent()
            .ok_or_else(|| update_error("invalid system directory"))?
            .join("explorer.exe");
        std::process::Command::new(explorer)
            .arg(format!("/select,{}", update.file_path.display()))
            .spawn()
    };
    #[cfg(target_os = "macos")]
    let launched = {
        std::process::Command::new("/usr/bin/open")
            .arg("-R")
            .arg(&update.file_path)
            .spawn()
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let launched = {
        std::process::Command::new("xdg-open")
            .arg(update.file_path.parent().unwrap_or(&update.file_path))
            .spawn()
    };
    launched
        .map(|_| ())
        .map_err(|e| update_error(format!("failed to reveal update package: {e}")))
}

/// Verify and pin the official update while the desktop is running.
/// Preparing a token does not grant permission to exit or modify anything.
#[cfg(windows)]
pub fn prepare_downloaded_update(update: &DownloadedUpdate) -> Result<PreparedUpdate, CoreError> {
    installed::prepare(update)
}

/// Starts silent Setup only for an exact, confirmed, compatible Windows installation.
/// Other platforms never execute an installer automatically.
pub fn launch_downloaded_update(update: &DownloadedUpdate) -> Result<(), CoreError> {
    #[cfg(windows)]
    {
        installed::apply(update)
    }
    #[cfg(not(windows))]
    {
        reveal_downloaded_update(update)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const TEST_PACKAGE: &str = "quench-v0.6.0-windows-x86_64.zip";

    fn loopback_client() -> Client {
        reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap()
            .into()
    }

    fn fixture_asset(url: String, size_bytes: u64, checksum: ChecksumSource) -> ReleaseAsset {
        ReleaseAsset {
            name: TEST_PACKAGE.into(),
            download_url: url,
            size_bytes,
            checksum,
        }
    }

    async fn fixture_server(responses: Vec<Vec<u8>>) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for response in responses {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = [0; 1024];
                let mut filled = 0;
                while !request[..filled]
                    .windows(4)
                    .any(|window| window == b"\r\n\r\n")
                {
                    let added = stream.read(&mut request[filled..]).await.unwrap();
                    assert!(added > 0, "fixture received an incomplete HTTP request");
                    filled += added;
                }
                stream.write_all(&response).await.unwrap();
            }
        });
        (url, server)
    }

    fn http_body(body: &[u8]) -> Vec<u8> {
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        response
    }

    #[test]
    fn semver_comparison_handles_v_prefix_and_prereleases() {
        assert!(is_newer_version("0.2.0", "v0.3.0"));
        assert!(is_newer_version("0.2.0", "0.2.1"));
        assert!(is_newer_version("0.2.0", "v1.0.0-beta.1"));
        assert!(!is_newer_version("0.2.0", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "v0.1.9"));
        assert!(!is_newer_version("0.2.0", "not-a-version"));
    }

    #[test]
    fn validates_exact_manifest_entries_and_ignores_untrusted_asset_url() {
        let digest = "A".repeat(64);
        let valid = format!("{digest}  {TEST_PACKAGE}\r\n");
        assert_eq!(
            manifest_checksum(valid.as_bytes(), TEST_PACKAGE).unwrap(),
            "a".repeat(64)
        );
        for bad in [
            format!("{digest}  wrong-{TEST_PACKAGE}\n"),
            format!("{digest}  ../{TEST_PACKAGE}\n"),
            format!("{valid}{valid}"),
            format!("invalid  {TEST_PACKAGE}\n"),
            format!("{digest}  {TEST_PACKAGE}:stream\n"),
        ] {
            assert!(
                manifest_checksum(bad.as_bytes(), TEST_PACKAGE).is_err(),
                "{bad}"
            );
        }
        let payload = serde_json::json!({"assets": [
            {"name": TEST_PACKAGE, "size": 20, "browser_download_url": "http://untrusted.invalid/x"},
            {"name": "quench-v0.5.0-windows-x86_64.zip", "size": 30},
            {"name": "quench-v0.6.0-../windows-x86_64.zip", "size": 30},
            {"name": "quench-v0.6.0-windows-x86_64-experimental.exe", "size": 30},
            {"name": MANIFEST_NAME, "size": 200}
        ]});
        let assets = github_release_assets(&payload, "clockclock1", "Quench", "v0.6.0");
        assert_eq!(assets.len(), 1);
        assert!(assets[0].has_checksum_source());
        assert_eq!(
            assets[0].download_url,
            format!(
                "https://github.com/clockclock1/Quench/releases/download/v0.6.0/{TEST_PACKAGE}"
            )
        );
    }

    #[cfg(windows)]
    #[test]
    fn inert_setup_failure_then_retry_keeps_same_bytes_until_target_application_opens() {
        // Use rustc (already required to build this test) for a tiny fixture: no
        // installed Quench, third-party installer, shell or UAC prompt is touched.
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("fixture.rs");
        std::fs::write(
            &src,
            r#"#![windows_subsystem = "windows"]
fn main() {
    let exe = std::env::current_exe().unwrap();
    let flags: Vec<_> = std::env::args().skip(1).collect();
    assert!(flags.iter().any(|v|v=="/VERYSILENT") && flags.iter().any(|v|v.starts_with("/QUENCHWAITPID=")));
    let failed=exe.with_extension("failed");
    if !failed.exists(){std::fs::write(failed,b"attempt one").unwrap();std::process::exit(7)}
    std::fs::write(exe.with_extension("started"),b"fixture installed").unwrap();
}"#,
        )
        .unwrap();
        let exe = dir.path().join("quench-v9.1.0-windows-x86_64-setup.exe");
        let status =
            std::process::Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
                .current_dir(dir.path())
                .arg("--crate-name")
                .arg("quench_update_fixture")
                .arg("-Cdebuginfo=0")
                .arg(&src)
                .arg("-o")
                .arg(&exe)
                .status()
                .unwrap();
        assert!(status.success());
        let payload = std::fs::read(&exe).unwrap();
        let package = DownloadedUpdate {
            file_path: exe.clone(),
            bytes: payload.len() as u64,
            sha256: hex::encode(Sha256::digest(payload)),
        };
        let marker = exe.with_extension("started");
        assert!(!marker.exists());
        // The production entry refuses unknown/portable installations. A scoped test
        // entry runs the identical verified, pinned process spawn with fixed silent arguments.
        assert!(launch_downloaded_update(&package).is_err());
        let desktop = dir.path().join("installation/quench-ui.exe");
        cache::record(dir.path(), &package, &desktop).unwrap();
        installed::fixture_launch(&package).unwrap();
        let mut deadline = std::time::Instant::now() + Duration::from_secs(8);
        while !exe.with_extension("failed").is_file() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(exe.with_extension("failed").is_file() && !marker.exists());
        assert!(!confirm_installed_update(dir.path(), "9.0.0", &desktop).unwrap());
        verify_cached_update(&package).unwrap(); // the same cached package, no network
        installed::fixture_launch(&package).unwrap();
        deadline = std::time::Instant::now() + Duration::from_secs(8);
        while !marker.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(std::fs::read(marker).unwrap(), b"fixture installed");
        // Allow the inert child to release its own image after it wrote the marker.
        deadline = std::time::Instant::now() + Duration::from_secs(8);
        loop {
            if confirm_installed_update(dir.path(), "9.1.0", &desktop).unwrap_or(false) {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!package.file_path.exists());
    }

    #[cfg(windows)]
    #[test]
    fn update_handoff_pins_verified_file_and_does_not_launch_tampered_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("synthetic setup.exe");
        let bytes = b"this is an inert synthetic fixture";
        std::fs::write(&file_path, bytes).unwrap();
        let update = DownloadedUpdate {
            file_path: file_path.clone(),
            bytes: bytes.len() as u64,
            sha256: hex::encode(Sha256::digest(bytes)),
        };
        let guard = verify_cached_update(&update).unwrap();
        assert!(
            std::fs::OpenOptions::new()
                .write(true)
                .open(&file_path)
                .is_err()
        );
        let renamed = dir.path().join("other.exe");
        assert!(std::fs::rename(&file_path, &renamed).is_err());
        drop(guard);
        let mut changed = bytes.to_vec();
        changed[0] ^= 1;
        std::fs::write(&file_path, changed).unwrap();
        let error = launch_downloaded_update(&update).unwrap_err().to_string();
        assert!(error.contains("SHA-256"), "{error}");
    }

    #[cfg(windows)]
    #[test]
    fn update_handoff_retries_transient_locks_but_not_permissions_or_duplicate_launches() {
        let mut attempts = 0;
        let result = retry_sharing(|| {
            attempts += 1;
            if attempts == 1 {
                Err(std::io::Error::from_raw_os_error(32))
            } else {
                Ok("started")
            }
        });
        assert_eq!(result.unwrap(), "started");
        assert_eq!(attempts, 2);
        for code in [5, 740, 1223] {
            let mut attempts = 0;
            let result = retry_sharing(|| {
                attempts += 1;
                Err::<(), _>(std::io::Error::from_raw_os_error(code))
            });
            assert_eq!(attempts, 1);
            assert_eq!(result.unwrap_err().raw_os_error(), Some(code));
        }
        assert!(system_directory().unwrap().join("msiexec.exe").is_file());
    }

    #[test]
    fn offers_only_newer_stable_release_tags() {
        let release = serde_json::json!({"draft": false, "prerelease": false});
        assert!(is_stable_update(&release, "0.5.0+1", "v0.6.0"));
        assert!(!is_stable_update(&release, "0.5.0+1", "v0.5.0"));
        assert!(!is_stable_update(&release, "0.5.0+1", "v0.4.0"));
        assert!(!is_stable_update(&release, "0.5.0+1", "v0.6.0-rc.1"));
        assert!(!is_stable_update(
            &serde_json::json!({"prerelease": true}),
            "0.5.0",
            "v0.6.0"
        ));
    }

    #[tokio::test]
    async fn verifies_asset_digest_and_rejects_mismatch_without_overwriting_cache() {
        let payload = b"quench-binary-payload";
        let digest = hex::encode(Sha256::digest(payload));
        let (url, server) = fixture_server(vec![http_body(payload), http_body(payload)]).await;
        let mut asset = fixture_asset(
            format!("{url}/package"),
            payload.len() as u64,
            ChecksumSource::Github(format!("sha256:{digest}")),
        );
        let cache = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let client = loopback_client();
        let update = download_verified(&client, &asset, cache.path(), &cancel)
            .await
            .unwrap();
        assert_eq!(update.sha256, digest);
        assert_eq!(std::fs::read(&update.file_path).unwrap(), payload);
        verify_cached_update(&update).unwrap();

        asset.checksum = ChecksumSource::Github(format!("sha256:{}", "0".repeat(64)));
        let failure = download_verified(&client, &asset, cache.path(), &cancel)
            .await
            .unwrap_err();
        assert!(failure.to_string().contains("checksum mismatch"));
        assert_eq!(std::fs::read_dir(cache.path()).unwrap().count(), 1);
        assert_eq!(std::fs::read(&update.file_path).unwrap(), payload);
        std::fs::write(&update.file_path, vec![0; payload.len()]).unwrap();
        assert!(
            launch_downloaded_update(&update)
                .unwrap_err()
                .to_string()
                .contains("no longer matches")
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn downloads_manifest_before_the_package_and_verifies_it() {
        let payload = b"package with a published manifest";
        let digest = hex::encode(Sha256::digest(payload));
        let manifest = format!("{digest} *{TEST_PACKAGE}\n");
        let (url, server) =
            fixture_server(vec![http_body(manifest.as_bytes()), http_body(payload)]).await;
        let asset = fixture_asset(
            format!("{url}/package"),
            payload.len() as u64,
            ChecksumSource::Manifest {
                url: format!("{url}/{MANIFEST_NAME}"),
                size_bytes: manifest.len() as u64,
                github_digest: Some(format!(
                    "sha256:{}",
                    hex::encode(Sha256::digest(manifest.as_bytes()))
                )),
            },
        );
        let cache = tempfile::tempdir().unwrap();
        let update = download_verified(
            &loopback_client(),
            &asset,
            cache.path(),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(update.sha256, digest);
        assert_eq!(std::fs::read(update.file_path).unwrap(), payload);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn missing_or_malformed_checksum_fails_closed_before_fetching() {
        let cache = tempfile::tempdir().unwrap();
        let client = loopback_client();
        let cancel = CancellationToken::new();
        for source in [
            ChecksumSource::Unavailable,
            ChecksumSource::Github("md5:1234".into()),
            ChecksumSource::Github("sha256:short".into()),
        ] {
            let asset = fixture_asset("not a URL".into(), 5, source);
            assert!(!asset.has_checksum_source());
            let error = download_verified(&client, &asset, cache.path(), &cancel)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("SHA-256"));
        }
        assert_eq!(std::fs::read_dir(cache.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn oversize_chunked_update_does_not_leave_a_package() {
        let response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n4\r\nabcd\r\n0\r\n\r\n".to_vec();
        let (url, server) = fixture_server(vec![response]).await;
        let asset = fixture_asset(
            url,
            3,
            ChecksumSource::Github(format!("sha256:{}", hex::encode(Sha256::digest(b"abcd")))),
        );
        let cache = tempfile::tempdir().unwrap();
        let error = download_verified(
            &loopback_client(),
            &asset,
            cache.path(),
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("exceeds declared asset size"));
        assert_eq!(std::fs::read_dir(cache.path()).unwrap().count(), 0);
        server.await.unwrap();
    }

    #[test]
    fn picks_matching_platform_asset() {
        let assets = vec![
            ReleaseAsset {
                name: "quench-v0.5.0-linux-arm64.deb".into(),
                download_url: "https://example.com/linux-arm64-deb".into(),
                size_bytes: 100,
                checksum: ChecksumSource::Unavailable,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-linux-arm64.tar.gz".into(),
                download_url: "https://example.com/linux-arm64-tar".into(),
                size_bytes: 100,
                checksum: ChecksumSource::Unavailable,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-linux-x86_64.rpm".into(),
                download_url: "https://example.com/linux-x64-rpm".into(),
                size_bytes: 100,
                checksum: ChecksumSource::Unavailable,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-linux-x86_64.deb".into(),
                download_url: "https://example.com/linux-x64-deb".into(),
                size_bytes: 100,
                checksum: ChecksumSource::Unavailable,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-linux-x86_64.tar.gz".into(),
                download_url: "https://example.com/linux-x64-tar".into(),
                size_bytes: 100,
                checksum: ChecksumSource::Unavailable,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-macos-arm64.tar.gz".into(),
                download_url: "https://example.com/mac-tar".into(),
                size_bytes: 150,
                checksum: ChecksumSource::Unavailable,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-macos-arm64.dmg".into(),
                download_url: "https://example.com/mac-dmg".into(),
                size_bytes: 160,
                checksum: ChecksumSource::Unavailable,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-windows-arm64-setup.exe".into(),
                download_url: "https://example.com/win-arm64-exe".into(),
                size_bytes: 200,
                checksum: ChecksumSource::Unavailable,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-windows-arm64.msi".into(),
                download_url: "https://example.com/win-arm64-msi".into(),
                size_bytes: 200,
                checksum: ChecksumSource::Unavailable,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-windows-x86_64.zip".into(),
                download_url: "https://example.com/win-x64-zip".into(),
                size_bytes: 200,
                checksum: ChecksumSource::Unavailable,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-windows-x86_64.msi".into(),
                download_url: "https://example.com/win-x64-msi".into(),
                size_bytes: 200,
                checksum: ChecksumSource::Unavailable,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-windows-x86_64-setup.exe".into(),
                download_url: "https://example.com/win-x64-exe".into(),
                size_bytes: 200,
                checksum: ChecksumSource::Unavailable,
            },
        ];
        // Alphabetically arm64 comes before x86_64; arch matching must not cross architectures,
        // and native installers must rank ahead of portable archives.
        assert_eq!(
            pick_platform_asset_for_arch(&assets, "windows", "x86_64")
                .unwrap()
                .name,
            "quench-v0.5.0-windows-x86_64-setup.exe"
        );
        assert_eq!(
            pick_platform_asset_for_arch(&assets, "windows", "aarch64")
                .unwrap()
                .name,
            "quench-v0.5.0-windows-arm64-setup.exe"
        );
        assert_eq!(
            pick_platform_asset_for_arch(&assets, "linux", "x86_64")
                .unwrap()
                .name,
            "quench-v0.5.0-linux-x86_64.deb"
        );
        assert_eq!(
            pick_platform_asset_for_arch(&assets, "linux", "aarch64")
                .unwrap()
                .name,
            "quench-v0.5.0-linux-arm64.deb"
        );
        assert_eq!(
            pick_platform_asset_for_arch(&assets, "macos", "aarch64")
                .unwrap()
                .name,
            "quench-v0.5.0-macos-arm64.dmg"
        );
        // Opposing architecture must never be offered.
        assert!(pick_platform_asset_for_arch(&assets, "macos", "x86_64").is_none());
        // Host-arch convenience wrapper finds a valid asset for the running CI runner.
        assert!(pick_platform_asset(&assets, "windows").is_some());
        assert!(pick_platform_asset(&assets, "linux").is_some());
    }
}
