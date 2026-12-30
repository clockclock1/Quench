//! Disk state is a hint, never an execution grant. Only the trusted release API
//! or its verified manifest may supply the expected hash for a staged package.
use super::*;
const RECEIPT: &str = ".quench-update-handoff-v1.json";

/// Restored disk state for one exact asset of an independently checked release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CachedDownload {
    /// No reusable download has been found.
    Missing,
    /// Verified release identity, but these bytes have not passed final verification.
    Partial {
        /// Number of saved bytes; this can decrease after a rejected range.
        received: u64,
    },
    /// The full package was rehashed against the release's expected digest.
    Verified {
        /// The complete verified package available on disk.
        package: DownloadedUpdate,
        /// The same installation already handed off this package but has not confirmed success.
        retry_install: bool,
    },
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    schema: u8,
    version: String,
    asset: String,
    digest: String,
    size: u64,
    executable: PathBuf,
}

pub(super) fn identity(name: &str) -> Option<&str> {
    if !safe_asset_name(name) {
        return None;
    }
    let (_, suffix) = name
        .split_at_checked("quench-v".len())
        .filter(|(a, _)| *a == "quench-v")?;
    let (version, _) = suffix.split_once('-')?;
    let (a, b, c) = parse_semver_triple(version)?;
    (version == format!("{a}.{b}.{c}") && packaged_asset_name(name, &format!("quench-v{version}-")))
        .then_some(version)
}
fn read_receipt(dir: &Path) -> Option<Receipt> {
    let path = dir.join(RECEIPT);
    if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= 8192) {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(8193)
        .read_to_end(&mut bytes)
        .ok()?;
    let r: Receipt = serde_json::from_slice(&bytes).ok()?;
    (r.schema == 1
        && r.size > 0
        && r.size <= MAX_UPDATE_ASSET_BYTES
        && r.executable.is_absolute()
        && identity(&r.asset) == Some(r.version.as_str())
        && parse_sha256(&r.digest).ok().as_ref() == Some(&r.digest))
    .then_some(r)
}
#[cfg(any(windows, test))]
pub(super) fn record(dir: &Path, package: &DownloadedUpdate, exe: &Path) -> Result<(), CoreError> {
    use std::io::Write as _;
    let name = package
        .file_path
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or_else(|| update_error("invalid update filename"))?;
    let version = identity(name).ok_or_else(|| update_error("not a Quench release package"))?;
    if package.file_path != dir.join(name) || !exe.is_absolute() {
        return Err(update_error("unexpected installer location"));
    }
    let r = Receipt {
        schema: 1,
        version: version.into(),
        asset: name.into(),
        digest: parse_sha256(&package.sha256)?,
        size: package.bytes,
        executable: exe.to_owned(),
    };
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(io)?;
    file.write_all(&serde_json::to_vec(&r).map_err(|e| update_error(e.to_string()))?)
        .map_err(io)?;
    file.as_file().sync_all().map_err(io)?;
    file.persist(dir.join(RECEIPT)).map_err(|e| io(e.error))?;
    Ok(())
}
fn io(e: std::io::Error) -> CoreError {
    update_error(format!("update cache: {e}"))
}
fn regular(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
}
fn check_package(dir: &Path, name: &str, expected: &str, total: u64) -> Option<DownloadedUpdate> {
    let path = dir.join(name);
    if !regular(&path) {
        return None;
    }
    let pkg = DownloadedUpdate {
        file_path: path,
        sha256: expected.into(),
        bytes: total,
    };
    verify_cached_update(&pkg).ok()?;
    Some(pkg)
}
pub(super) async fn complete(
    dir: &Path,
    asset: &ReleaseAsset,
    expected: &str,
) -> Result<Option<DownloadedUpdate>, CoreError> {
    let (d, n, h, s) = (
        dir.to_owned(),
        asset.name.clone(),
        expected.to_owned(),
        asset.size_bytes,
    );
    tokio::task::spawn_blocking(move || check_package(&d, &n, &h, s))
        .await
        .map_err(|e| update_error(e.to_string()))
}
pub(super) async fn inspect_with_client(
    client: &Client,
    asset: &ReleaseAsset,
    dir: &Path,
) -> Result<CachedDownload, CoreError> {
    if !safe_asset_name(&asset.name) || !(1..=MAX_UPDATE_ASSET_BYTES).contains(&asset.size_bytes) {
        return Err(update_error("invalid release asset filename or size"));
    }
    if !dir.is_dir() {
        return Ok(CachedDownload::Missing);
    }
    let expected = expected_sha256(client, asset).await?;
    if let Some(pkg) = complete(dir, asset, &expected).await? {
        let retry_install = read_receipt(dir).is_some_and(|r| {
            r.asset == asset.name
                && r.digest == expected
                && r.size == asset.size_bytes
                && std::env::current_exe().ok().as_ref() == Some(&r.executable)
        });
        return Ok(CachedDownload::Verified {
            package: pkg,
            retry_install,
        });
    }
    let received = transfer::best_part(dir, &expected, None, asset.size_bytes)
        .await?
        .map_or(0, |(n, _)| n);
    Ok(if received > 0 {
        CachedDownload::Partial { received }
    } else {
        CachedDownload::Missing
    })
}
/// Recheck disk bytes against this release; this never downloads an installer, grants permission
/// to launch one, or changes a user's download/installation state.
pub async fn inspect_cached_release(
    asset: &ReleaseAsset,
    cache_dir: &Path,
    proxy: Option<&NetworkProxyConfig>,
) -> Result<CachedDownload, CoreError> {
    inspect_with_client(
        &update_http_client(proxy, Duration::from_secs(15))?,
        asset,
        cache_dir,
    )
    .await
}

/// Metadata only: the receipt is not proof that this file is valid or executable.
pub(super) fn recorded_install_target(
    cache_dir: &Path,
    current_version: &str,
    executable: &Path,
) -> Option<DownloadedUpdate> {
    let r = read_receipt(cache_dir)?;
    (r.version == current_version && r.executable == executable).then(|| DownloadedUpdate {
        file_path: cache_dir.join(r.asset),
        sha256: r.digest,
        bytes: r.size,
    })
}

/// Called after the installed desktop actually opens. Remove only the exact cached
/// artifact of a handoff for this installation and this version, never an unrelated file.
pub fn confirm_installed_update(
    cache_dir: &Path,
    current_version: &str,
    executable: &Path,
) -> Result<bool, CoreError> {
    let Some(pkg) = recorded_install_target(cache_dir, current_version, executable) else {
        return Ok(false);
    };
    if pkg.file_path.try_exists().map_err(io)? {
        if !regular(&pkg.file_path) || verify_cached_update(&pkg).is_err() {
            return Ok(false);
        }
        std::fs::remove_file(&pkg.file_path).map_err(io)?;
    }
    // A previous interruption may have left same-digest temporary parts, never touch other releases.
    let prefix = format!(".quench-{}-", pkg.sha256);
    for entry in std::fs::read_dir(cache_dir).map_err(io)? {
        let entry = entry.map_err(io)?;
        let n = entry.file_name();
        let n = n.to_string_lossy();
        if n.starts_with(&prefix)
            && [".part", ".saved", ".etag"]
                .iter()
                .any(|suffix| n.ends_with(suffix))
            && entry.file_type().is_ok_and(|t| t.is_file())
        {
            std::fs::remove_file(entry.path()).map_err(io)?;
        }
    }
    std::fs::remove_file(cache_dir.join(RECEIPT)).map_err(io)?;
    // Remove the `updates` directory itself when nothing else remains inside it.
    let _ = std::fs::remove_dir(cache_dir);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(dir: &Path) -> DownloadedUpdate {
        let path = dir.join("quench-v2.0.0-windows-x86_64-setup.exe");
        std::fs::write(&path, b"not executable").unwrap();
        DownloadedUpdate {
            file_path: path,
            sha256: hex::encode(Sha256::digest(b"not executable")),
            bytes: 14,
        }
    }
    #[test]
    fn failed_handoff_is_durable_and_only_exact_running_target_cleans_it() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let p = fixture(d);
        let exe = d.join("installed").join("quench-ui.exe");
        record(d, &p, &exe).unwrap();
        let orphan = d.join(format!(".quench-{}-interrupted.part", p.sha256));
        let other = d.join(format!(".quench-{}-other.part", "0".repeat(64)));
        std::fs::write(&orphan, b"a").unwrap();
        std::fs::write(&other, b"b").unwrap();
        for (v, e) in [
            ("1.9.0", exe.clone()),
            ("2.0.0", d.join("other/quench-ui.exe")),
            ("2.1.0", exe.clone()),
        ] {
            assert!(!confirm_installed_update(d, v, &e).unwrap());
            assert!(p.file_path.is_file());
            assert!(orphan.is_file());
        }
        // The post-install process must not unlink unrecognized/tampered content.
        std::fs::write(&p.file_path, b"not legitimate").unwrap();
        assert!(!confirm_installed_update(d, "2.0.0", &exe).unwrap());
        std::fs::write(&p.file_path, b"not executable").unwrap();
        assert!(confirm_installed_update(d, "2.0.0", &exe).unwrap());
        assert!(!p.file_path.exists() && !orphan.exists() && !d.join(RECEIPT).exists());
        assert!(other.is_file());
        assert!(!confirm_installed_update(d, "2.0.0", &exe).unwrap());
    }
    #[test]
    fn confirming_only_install_removes_empty_updates_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("updates");
        std::fs::create_dir(&d).unwrap();
        let p = fixture(&d);
        let exe = tmp.path().join("quench-ui.exe");
        record(&d, &p, &exe).unwrap();
        let orphan = d.join(format!(".quench-{}-interrupted.part", p.sha256));
        std::fs::write(&orphan, b"a").unwrap();
        assert!(confirm_installed_update(&d, "2.0.0", &exe).unwrap());
        assert!(
            !d.exists(),
            "empty updates directory should be removed after update cleanup"
        );
    }
    #[test]
    fn untrusted_receipt_cannot_remove_any_path_outside_one_release() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let p = fixture(d);
        let exe = d.join("quench-ui.exe");
        record(d, &p, &exe).unwrap();
        let mut r = read_receipt(d).unwrap();
        r.asset = "../other.exe".into();
        std::fs::write(d.join(RECEIPT), serde_json::to_vec(&r).unwrap()).unwrap();
        assert!(!confirm_installed_update(d, "2.0.0", &exe).unwrap());
        assert!(p.file_path.is_file());
        for name in [
            "quench-v2.0.0-rc-linux-arm64.deb",
            "quench-v02.0.0-windows-x86_64-setup.exe",
            "quench-v2.0.0-windows-x86_64.bat",
            "unrelated.exe",
        ] {
            assert_eq!(identity(name), None);
        }
    }
}
