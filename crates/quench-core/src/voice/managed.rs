//! One explicitly managed, pinned Windows x64 CPU Whisper deployment.
//! Never overwrite or remove user-supplied model or runtime paths.
use crate::{config::NetworkProxyConfig, error::CoreError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

pub const MANAGED_DIR: &str = "voice-whisper-v1.8.3-tiny";
pub const DOWNLOAD_BYTES: u64 = 82_000_000;
pub const SUPPORTED: bool = cfg!(all(windows, target_arch = "x86_64"));
const RUNTIME: &str =
    "https://github.com/ggml-org/whisper.cpp/releases/download/v1.8.3/whisper-bin-x64.zip";
const RUNTIME_SHA: &str = "d824b1e37599f882b396e73f1ee0bfd5d0529f700314c48311dcbd00b803321d";
const MODEL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/fb5ed9369c26eaf08392504d8446da431e0fffb9/ggml-tiny.bin";
const MODEL_SHA: &str = "be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21";
const MODEL_BYTES: u64 = 77_691_713;
const MODEL_FILE: &str = "ggml-tiny.bin";
const CLI_FILE: &str = "whisper-cli.exe";
const MARKER: &str = "quench-install.json";

fn error(msg: impl Into<String>) -> CoreError {
    CoreError::Config(msg.into())
}
fn io(e: std::io::Error) -> CoreError {
    error(format!("Managed voice files: {e}"))
}

fn plain(path: &Path, directory: bool) -> Result<(), CoreError> {
    let m = fs::symlink_metadata(path).map_err(io)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return Err(error("Managed voice directory contains a reparse point"));
        }
    }
    if m.file_type().is_symlink() || if directory { !m.is_dir() } else { !m.is_file() } {
        return Err(error(
            "Managed voice path is not an ordinary file or directory",
        ));
    }
    Ok(())
}

pub fn location(root: &Path) -> PathBuf {
    root.join(MANAGED_DIR)
}

/// Default root directory for managed local Whisper deployments: the software install directory.
pub fn default_root() -> Result<PathBuf, CoreError> {
    crate::paths::install_root()
}

/// Resolves the root holding an existing managed deployment, preferring the software install
/// directory and falling back to the legacy `data_root()` location when already deployed there.
pub fn existing_root() -> Result<Option<PathBuf>, CoreError> {
    if let Ok(install) = crate::paths::install_root()
        && present(&install)
    {
        return Ok(Some(install));
    }
    if let Ok(legacy) = crate::paths::data_root()
        && present(&legacy)
    {
        return Ok(Some(legacy));
    }
    Ok(None)
}

fn hash_file(path: &Path) -> Result<String, CoreError> {
    plain(path, false)?;
    let mut f = fs::File::open(path).map_err(io)?;
    let mut hash = Sha256::new();
    let mut buf = [0; 64 * 1024];
    loop {
        let len = f.read(&mut buf).map_err(io)?;
        if len == 0 {
            break;
        }
        hash.update(&buf[..len]);
    }
    Ok(hex::encode(hash.finalize()))
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    schema: String,
    files: std::collections::BTreeMap<String, String>,
}
fn allowed(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
        && (name == MODEL_FILE || name == CLI_FILE || name.to_ascii_lowercase().ends_with(".dll"))
}

fn read_receipt(path: &Path) -> Result<Receipt, CoreError> {
    plain(path, true)?;
    let marker = path.join(MARKER);
    plain(&marker, false)?;
    if fs::metadata(&marker).map_err(io)?.len() > 16_384 {
        return Err(error("Invalid voice package receipt"));
    }
    let r: Receipt = serde_json::from_slice(&fs::read(marker).map_err(io)?)
        .map_err(|_| error("Invalid voice package receipt"))?;
    if r.schema != MANAGED_DIR
        || r.files.len() > 64
        || !r.files.contains_key(CLI_FILE)
        || !r.files.contains_key(MODEL_FILE)
        || !r.files.keys().all(|n| allowed(n))
    {
        return Err(error("Invalid voice package receipt"));
    }
    for e in fs::read_dir(path).map_err(io)? {
        let e = e.map_err(io)?;
        let name = e
            .file_name()
            .into_string()
            .map_err(|_| error("Unexpected managed voice entry"))?;
        if name != MARKER && !r.files.contains_key(&name) {
            return Err(error("Extra files in voice package: refusing to modify"));
        }
        plain(&e.path(), false)?;
    }
    for (name, expected) in &r.files {
        if hash_file(&path.join(name))? != *expected {
            return Err(error(
                "Managed voice package was modified: refusing to use or remove",
            ));
        }
    }
    Ok(r)
}

/// Fast presence indicator; verified against the receipt before use/removal.
pub fn present(root: &Path) -> bool {
    let p = location(root);
    plain(&p, true).is_ok() && plain(&p.join(MARKER), false).is_ok()
}

pub fn paths(root: &Path) -> Result<(PathBuf, PathBuf), CoreError> {
    let p = location(root);
    let r = read_receipt(&p)?;
    if r.files.get(MODEL_FILE).map(String::as_str) != Some(MODEL_SHA) {
        return Err(error("Managed voice model hash mismatch"));
    }
    Ok((p.join(CLI_FILE), p.join(MODEL_FILE)))
}

fn write_receipt(path: &Path) -> Result<(), CoreError> {
    let mut files = std::collections::BTreeMap::new();
    for entry in fs::read_dir(path).map_err(io)? {
        let entry = entry.map_err(io)?;
        let n = entry
            .file_name()
            .into_string()
            .map_err(|_| error("Invalid voice package name"))?;
        if !allowed(&n) {
            return Err(error("Unexpected voice package file"));
        }
        files.insert(n, hash_file(&entry.path())?);
    }
    if !files.contains_key(CLI_FILE) || !files.contains_key(MODEL_FILE) {
        return Err(error("Voice package incomplete"));
    }
    let data = serde_json::to_vec(&Receipt {
        schema: MANAGED_DIR.into(),
        files,
    })
    .map_err(|_| error("Cannot build voice receipt"))?;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path.join(MARKER))
        .map_err(io)?
        .write_all(&data)
        .map_err(io)?;
    Ok(())
}

/// Remove only unchanged files the app installed. Extra entries and edited files block removal.
pub fn remove(root: &Path) -> Result<(), CoreError> {
    let path = location(root);
    let r = read_receipt(&path)?;
    for name in r.files.keys() {
        fs::remove_file(path.join(name)).map_err(io)?;
    }
    fs::remove_file(path.join(MARKER)).map_err(io)?;
    fs::remove_dir(&path).map_err(io)
}

// Keep the destination, pinned limits and digest, cancellation, and progress explicit at the download boundary.
#[allow(clippy::too_many_arguments)]
async fn fetch(
    client: &reqwest::Client,
    url: &str,
    dst: &Path,
    max: u64,
    exact: Option<u64>,
    sha: &str,
    base: u64,
    cancel: &CancellationToken,
    progress: &(impl Fn(u64) + Sync),
) -> Result<u64, CoreError> {
    let mut response = tokio::select! {
        _=cancel.cancelled()=>return Err(error("Voice deployment canceled")),
        r=client.get(url).send()=>r.map_err(|_|error("Voice package download failed"))?
    };
    if !response.status().is_success() {
        return Err(error(format!("Voice download HTTP {}", response.status())));
    }
    if response.content_length().is_some_and(|n| n > max) {
        return Err(error("Voice package exceeds size limit"));
    }
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)
        .map_err(io)?;
    let mut hash = Sha256::new();
    let mut bytes = 0;
    loop {
        let chunk = tokio::select! {
            _=cancel.cancelled()=>return Err(error("Voice deployment canceled")),
            r=response.chunk()=>r.map_err(|_|error("Voice package download interrupted"))?
        };
        let Some(chunk) = chunk else { break };
        bytes += chunk.len() as u64;
        if bytes > max {
            return Err(error("Voice download exceeds size limit"));
        }
        hash.update(&chunk);
        f.write_all(&chunk).map_err(io)?;
        progress(base + bytes);
    }
    if exact.is_some_and(|n| n != bytes) || hex::encode(hash.finalize()) != sha {
        return Err(error("Voice package SHA-256 or size mismatch"));
    }
    f.sync_all().map_err(io)?;
    Ok(bytes)
}

async fn extract_runtime(
    zip: &Path,
    destination: &Path,
    cancel: &CancellationToken,
) -> Result<(), CoreError> {
    if !SUPPORTED {
        return Err(error("Managed voice deployment requires Windows x64"));
    }
    let system = std::env::var_os("SystemRoot")
        .ok_or_else(|| error("Windows system directory unavailable"))?;
    let tar = PathBuf::from(system).join("System32").join("tar.exe");
    // Archive bytes have been matched to the published full SHA-256 before extraction.
    let mut cmd = tokio::process::Command::new(tar);
    cmd.kill_on_drop(true)
        .args(["-xf"])
        .arg(zip)
        .arg("-C")
        .arg(destination);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    let status = tokio::select! {
        _=cancel.cancelled()=>return Err(error("Voice deployment canceled")),
        r=tokio::time::timeout(Duration::from_secs(60),cmd.output())=>r.map_err(|_|error("Voice runtime extraction timed out"))?.map_err(io)?
    };
    if !status.status.success() {
        return Err(error(
            "Failed to extract verified voice runtime (Windows tar.exe required)",
        ));
    }
    Ok(())
}

fn find_cli(path: &Path, depth: usize) -> Result<Option<PathBuf>, CoreError> {
    if depth > 4 {
        return Err(error("Unexpected voice runtime archive layout"));
    }
    plain(path, true)?;
    for e in fs::read_dir(path).map_err(io)? {
        let e = e.map_err(io)?;
        let p = e.path();
        let ty = e.file_type().map_err(io)?;
        if ty.is_dir() {
            if let Some(found) = find_cli(&p, depth + 1)? {
                return Ok(Some(found));
            }
        } else {
            plain(&p, false)?;
            if e.file_name() == CLI_FILE {
                return Ok(Some(p));
            }
        }
    }
    Ok(None)
}

#[derive(Clone, Copy)]
struct Package<'a> {
    runtime: &'a str,
    runtime_sha: &'a str,
    model: &'a str,
    model_sha: &'a str,
    model_bytes: u64,
}
pub async fn deploy(
    root: &Path,
    proxy: Option<&NetworkProxyConfig>,
    cancel: CancellationToken,
    progress: impl Fn(u64) + Sync,
) -> Result<(), CoreError> {
    if !SUPPORTED {
        return Err(error(
            "One-click local Whisper deployment requires Windows x64; use a manual whisper-cli elsewhere",
        ));
    }
    let client = crate::llm::build_http_client_builder(proxy, Some(Duration::from_secs(900)))
        .map_err(|e| error(e.to_string()))?
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 || attempt.url().scheme() != "https" {
                attempt.error("unsafe voice download redirect")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|_| error("Cannot configure voice package download"))?;
    deploy_package(
        root,
        &client,
        Package {
            runtime: RUNTIME,
            runtime_sha: RUNTIME_SHA,
            model: MODEL,
            model_sha: MODEL_SHA,
            model_bytes: MODEL_BYTES,
        },
        cancel,
        progress,
    )
    .await
}
async fn deploy_package(
    root: &Path,
    client: &reqwest::Client,
    pkg: Package<'_>,
    cancel: CancellationToken,
    progress: impl Fn(u64) + Sync,
) -> Result<(), CoreError> {
    fs::create_dir_all(root).map_err(io)?;
    plain(root, true)?;
    let target = location(root);
    if fs::symlink_metadata(&target).is_ok() {
        return Err(error(
            "Managed voice directory already exists; no files overwritten",
        ));
    }
    let temp = tempfile::tempdir_in(root).map_err(io)?;
    let archive = temp.path().join("runtime.zip");
    let unpacked = temp.path().join("runtime");
    fs::create_dir(&unpacked).map_err(io)?;
    let stage = temp.path().join("install");
    fs::create_dir(&stage).map_err(io)?;
    let base = fetch(
        client,
        pkg.runtime,
        &archive,
        5 * 1024 * 1024,
        None,
        pkg.runtime_sha,
        0,
        &cancel,
        &progress,
    )
    .await?;
    extract_runtime(&archive, &unpacked, &cancel).await?;
    let cli =
        find_cli(&unpacked, 0)?.ok_or_else(|| error("Verified archive lacks whisper-cli.exe"))?;
    let dir = cli
        .parent()
        .ok_or_else(|| error("Invalid voice runtime path"))?;
    for e in fs::read_dir(dir).map_err(io)? {
        let e = e.map_err(io)?;
        let Some(n) = e.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if allowed(&n) && n != MODEL_FILE {
            plain(&e.path(), false)?;
            fs::copy(e.path(), stage.join(n)).map_err(io)?;
        }
    }
    fetch(
        client,
        pkg.model,
        &stage.join(MODEL_FILE),
        pkg.model_bytes,
        Some(pkg.model_bytes),
        pkg.model_sha,
        base,
        &cancel,
        &progress,
    )
    .await?;
    if cancel.is_cancelled() {
        return Err(error("Voice deployment canceled"));
    }
    write_receipt(&stage)?;
    // Same-volume atomic move on Windows without replacing an existing directory.
    fs::rename(&stage, &target).map_err(io)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn package_download_checks_fixture_bytes_and_cancel() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut buf = [0; 1024];
                let _ = stream.read(&mut buf).unwrap();
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nConnection: close\r\n\r\nfixture data").unwrap();
            }
        });
        let temp = tempfile::tempdir().unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();
        let sha = hex::encode(Sha256::digest(b"fixture data"));
        let dst = temp.path().join("good");
        assert_eq!(
            fetch(
                &client,
                &endpoint,
                &dst,
                12,
                Some(12),
                &sha,
                0,
                &cancel,
                &|_| {}
            )
            .await
            .unwrap(),
            12
        );
        assert_eq!(fs::read(&dst).unwrap(), b"fixture data");
        let bad = temp.path().join("bad");
        assert!(
            fetch(
                &client,
                &endpoint,
                &bad,
                12,
                Some(12),
                "bad hash",
                0,
                &cancel,
                &|_| {}
            )
            .await
            .is_err()
        );
        server.join().unwrap();
        cancel.cancel();
        let canceled = temp.path().join("canceled");
        assert!(
            fetch(
                &client,
                &endpoint,
                &canceled,
                12,
                None,
                &sha,
                0,
                &cancel,
                &|_| {}
            )
            .await
            .is_err()
        );
        assert!(!canceled.exists());
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[tokio::test]
    async fn deploy_fixture_then_remove_same_managed_package() {
        use std::io::{Read, Write};
        let fixture = tempfile::tempdir().unwrap();
        let payload = fixture.path().join("Release");
        fs::create_dir(&payload).unwrap();
        fs::write(payload.join(CLI_FILE), b"not executed").unwrap();
        fs::write(payload.join("whisper.dll"), b"fixture DLL").unwrap();
        let archive = fixture.path().join("fixture.zip");
        let tar = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join("tar.exe");
        let status = std::process::Command::new(tar)
            .args(["-a", "-cf"])
            .arg(&archive)
            .arg("-C")
            .arg(fixture.path())
            .arg("Release")
            .status()
            .unwrap();
        assert!(status.success());
        let archive = fs::read(&archive).unwrap();
        let model = b"fixture model".to_vec();
        let runtime_sha = hex::encode(Sha256::digest(&archive));
        let model_sha = hex::encode(Sha256::digest(&model));
        let model_bytes = model.len() as u64;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for bytes in [archive.clone(), model.clone(), archive, model] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                    assert!(request.len() < 8192);
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len()
                )
                .unwrap();
                stream.write_all(&bytes).unwrap();
            }
        });
        let root = fixture.path().join("appdata");
        let runtime = format!("http://{addr}/runtime");
        let model = format!("http://{addr}/model");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let package = Package {
            runtime: &runtime,
            runtime_sha: &runtime_sha,
            model: &model,
            model_sha: &model_sha,
            model_bytes,
        };
        assert!(
            deploy_package(
                &root,
                &client,
                Package {
                    model_sha: "wrong",
                    ..package
                },
                CancellationToken::new(),
                |_| {}
            )
            .await
            .is_err()
        );
        assert!(!location(&root).exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        deploy_package(&root, &client, package, CancellationToken::new(), |_| {})
            .await
            .unwrap();
        assert!(present(&root));
        assert_eq!(
            fs::read(location(&root).join(CLI_FILE)).unwrap(),
            b"not executed"
        );
        assert_eq!(
            fs::read(location(&root).join(MODEL_FILE)).unwrap(),
            b"fixture model"
        );
        assert!(
            deploy_package(&root, &client, package, CancellationToken::new(), |_| {})
                .await
                .is_err()
        );
        remove(&root).unwrap();
        assert!(!location(&root).exists());
        server.join().unwrap();
    }

    #[test]
    fn managed_receipt_owns_only_verified_files() {
        let root = tempfile::tempdir().unwrap();
        let p = location(root.path());
        fs::create_dir(&p).unwrap();
        fs::write(p.join(CLI_FILE), b"fixture cli").unwrap();
        fs::write(p.join(MODEL_FILE), b"fixture model").unwrap();
        fs::write(p.join("whisper.dll"), b"fixture dll").unwrap();
        write_receipt(&p).unwrap();
        assert!(present(root.path()));
        assert!(paths(root.path()).is_err()); // fixture is not the real pinned model
        fs::write(p.join("user.txt"), b"do not remove").unwrap();
        assert!(remove(root.path()).is_err());
        assert!(p.join(CLI_FILE).exists());
        fs::remove_file(p.join("user.txt")).unwrap();
        fs::write(p.join(MODEL_FILE), b"changed").unwrap();
        assert!(remove(root.path()).is_err());
        fs::write(p.join(MODEL_FILE), b"fixture model").unwrap();
        remove(root.path()).unwrap();
        assert!(!p.exists());
    }
}
