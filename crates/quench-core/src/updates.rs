//! GitHub Release update checker, semantic version comparator, streaming installer download
//! with SHA-256 verification, and update launcher.
//!
//! Queries `https://api.github.com/repos/<owner>/<repo>/releases/latest` using
//! [`crate::llm::build_http_client`] so configured HTTP/SOCKS5 proxies apply automatically.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::config::NetworkProxyConfig;
use crate::error::CoreError;
use crate::llm::build_http_client;

/// Default GitHub repository checked for Quench releases.
pub const DEFAULT_RELEASE_REPO: &str = "clockclock1/Quench";
/// Maximum update download size accepted (512 MiB).
pub const MAX_UPDATE_ASSET_BYTES: u64 = 512 * 1024 * 1024;

/// One downloadable binary/installer asset attached to a GitHub release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    /// Filename (e.g. `quench-v0.3.0-windows-x64.zip`).
    pub name: String,
    /// Direct download URL (`browser_download_url`).
    pub download_url: String,
    /// Size in bytes.
    pub size_bytes: u64,
}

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
    /// Downloadable assets published on this release.
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
}

/// Verified downloaded release package stored inside `<data_root>/updates/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadedUpdate {
    /// Path to the downloaded installer/archive on disk.
    pub file_path: PathBuf,
    /// Lowercase hex SHA-256 of the downloaded bytes.
    pub sha256: String,
    /// File size in bytes.
    pub bytes: u64,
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
            assets: Vec::new(),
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
    let assets = payload
        .get("assets")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let name = item.get("name")?.as_str()?.to_string();
                    let download_url = item.get("browser_download_url")?.as_str()?.to_string();
                    let size_bytes = item.get("size").and_then(Value::as_u64).unwrap_or(0);
                    Some(ReleaseAsset {
                        name,
                        download_url,
                        size_bytes,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let has_update = is_newer_version(current_version, &tag_name);
    Ok(ReleaseInfo {
        tag_name,
        name,
        body,
        html_url,
        published_at,
        has_update,
        assets,
    })
}

/// Downloads `asset` into `cache_dir`, computes SHA-256, verifies against `expected_sha256`
/// when provided, and writes the verified file atomically.
pub async fn download_and_verify_release(
    asset: &ReleaseAsset,
    cache_dir: &Path,
    expected_sha256: Option<&str>,
    proxy: Option<&NetworkProxyConfig>,
    cancel: &CancellationToken,
) -> Result<DownloadedUpdate, CoreError> {
    let safe_name = Path::new(&asset.name)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| CoreError::Config(format!("invalid release asset name `{}`", asset.name)))?;

    let client = build_http_client(proxy, Some(Duration::from_secs(180)))
        .map_err(|e| CoreError::Config(e.to_string()))?;

    let bytes = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(CoreError::Config("update download cancelled".into())),
        res = async {
            let resp = client
                .get(&asset.download_url)
                .send()
                .await
                .map_err(|e| CoreError::Config(format!("update download failed: {e}")))?;
            if !resp.status().is_success() {
                return Err(CoreError::Config(format!(
                    "update download returned HTTP {}",
                    resp.status()
                )));
            }
            if let Some(len) = resp.content_length()
                && len > MAX_UPDATE_ASSET_BYTES
            {
                return Err(CoreError::Config(format!(
                    "update asset exceeds safety ceiling ({len} bytes)"
                )));
            }
            resp.bytes()
                .await
                .map_err(|e| CoreError::Config(format!("failed reading update body: {e}")))
        } => res?,
    };

    let sha256 = hex::encode(Sha256::digest(&bytes));
    if let Some(expected) = expected_sha256.map(str::trim).filter(|s| !s.is_empty())
        && !sha256.eq_ignore_ascii_case(expected)
    {
        return Err(CoreError::Config(format!(
            "update checksum mismatch: expected {expected}, got {sha256}"
        )));
    }

    std::fs::create_dir_all(cache_dir).map_err(|e| {
        CoreError::Config(format!(
            "failed to create update cache `{}`: {e}",
            cache_dir.display()
        ))
    })?;
    let dest = cache_dir.join(safe_name);
    let tmp = cache_dir.join(format!("{safe_name}.part"));
    std::fs::write(&tmp, &bytes)
        .map_err(|e| CoreError::Config(format!("failed to write `{}`: {e}", tmp.display())))?;
    #[cfg(windows)]
    if dest.exists() {
        let _ = std::fs::remove_file(&dest);
    }
    std::fs::rename(&tmp, &dest)
        .map_err(|e| CoreError::Config(format!("failed to finalize `{}`: {e}", dest.display())))?;

    Ok(DownloadedUpdate {
        file_path: dest,
        sha256,
        bytes: bytes.len() as u64,
    })
}

/// Launches a downloaded installer or opens a downloaded release archive cleanly.
pub fn launch_downloaded_update(file_path: &Path) -> Result<(), CoreError> {
    if !file_path.is_file() {
        return Err(CoreError::Config(format!(
            "update file `{}` does not exist",
            file_path.display()
        )));
    }
    #[cfg(windows)]
    {
        let ext = file_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext == "exe" || ext == "msi" {
            std::process::Command::new(file_path)
                .spawn()
                .map_err(|e| CoreError::Config(format!("failed to start installer: {e}")))?;
        } else {
            std::process::Command::new("explorer.exe")
                .arg(format!("/select,{}", file_path.display()))
                .spawn()
                .map_err(|e| CoreError::Config(format!("failed to reveal update archive: {e}")))?;
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(file_path)
            .spawn()
            .map_err(|e| CoreError::Config(format!("failed to open update: {e}")))?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(file_path.parent().unwrap_or(file_path))
            .spawn()
            .map_err(|e| CoreError::Config(format!("failed to open update dir: {e}")))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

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
    fn picks_matching_platform_asset() {
        let assets = vec![
            ReleaseAsset {
                name: "quench-v0.5.0-linux-arm64.deb".into(),
                download_url: "https://example.com/linux-arm64-deb".into(),
                size_bytes: 100,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-linux-arm64.tar.gz".into(),
                download_url: "https://example.com/linux-arm64-tar".into(),
                size_bytes: 100,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-linux-x86_64.rpm".into(),
                download_url: "https://example.com/linux-x64-rpm".into(),
                size_bytes: 100,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-linux-x86_64.deb".into(),
                download_url: "https://example.com/linux-x64-deb".into(),
                size_bytes: 100,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-linux-x86_64.tar.gz".into(),
                download_url: "https://example.com/linux-x64-tar".into(),
                size_bytes: 100,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-macos-arm64.tar.gz".into(),
                download_url: "https://example.com/mac-tar".into(),
                size_bytes: 150,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-macos-arm64.dmg".into(),
                download_url: "https://example.com/mac-dmg".into(),
                size_bytes: 160,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-windows-arm64-setup.exe".into(),
                download_url: "https://example.com/win-arm64-exe".into(),
                size_bytes: 200,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-windows-arm64.msi".into(),
                download_url: "https://example.com/win-arm64-msi".into(),
                size_bytes: 200,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-windows-x86_64.zip".into(),
                download_url: "https://example.com/win-x64-zip".into(),
                size_bytes: 200,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-windows-x86_64.msi".into(),
                download_url: "https://example.com/win-x64-msi".into(),
                size_bytes: 200,
            },
            ReleaseAsset {
                name: "quench-v0.5.0-windows-x86_64-setup.exe".into(),
                download_url: "https://example.com/win-x64-exe".into(),
                size_bytes: 200,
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

    #[tokio::test]
    async fn downloads_and_verifies_sha256_or_rejects_mismatch() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let payload = b"quench-binary-payload-v0.3.0";
        let expected = hex::encode(Sha256::digest(payload));

        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut req = [0u8; 1024];
                let _ = sock.read(&mut req).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.write_all(payload).await;
            }
        });

        let asset = ReleaseAsset {
            name: "quench-v0.3.0-windows-x64.zip".into(),
            download_url: format!("http://{addr}/quench.zip"),
            size_bytes: payload.len() as u64,
        };
        let cache = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let ok = download_and_verify_release(&asset, cache.path(), Some(&expected), None, &cancel)
            .await
            .unwrap();
        assert_eq!(ok.sha256, expected);
        assert!(ok.file_path.is_file());

        let bad = download_and_verify_release(
            &asset,
            cache.path(),
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
            None,
            &cancel,
        )
        .await;
        assert!(bad.is_err());
        srv.await.unwrap();
    }
}
