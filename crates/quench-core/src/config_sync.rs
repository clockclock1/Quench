//! Pure-Rust S3-compatible encrypted configuration sync (AWS Signature Version 4) and
//! atomic data directory relocation (`relocate_data_directory`).
//!
//! Works with AWS S3, Cloudflare R2, MinIO, Aliyun OSS, and any S3-compatible object store
//! using `AWS4-HMAC-SHA256` with zero extra SDK dependencies. Settings are encrypted with
//! `quench-vault-v1` authenticated encryption before leaving the machine.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::NetworkProxyConfig;
use crate::error::CoreError;
use crate::llm::build_http_client;
use crate::settings::{AppSettings, mask_api_key};
use crate::vault::{decrypt_payload, encrypt_payload};

/// Selective domains that can be included or excluded during cloud sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SyncDomain {
    /// Provider profiles and active selection.
    Providers,
    /// MCP server configurations.
    Mcp,
    /// Disabled skills & plugin lists.
    Extensions,
    /// Keybindings, theme, language & appearance settings.
    Preferences,
    /// Remote hosts & automation preferences.
    Automation,
}

/// Configuration for S3-compatible encrypted backup sync (`Debug` masks secrets).
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3SyncConfig {
    /// S3 endpoint URL (e.g. `https://s3.us-east-1.amazonaws.com` or `https://<acct>.r2.cloudflarestorage.com`).
    #[serde(default)]
    pub endpoint: String,
    /// Region string (`us-east-1`, `auto`, ...).
    #[serde(default = "default_region")]
    pub region: String,
    /// Bucket name.
    #[serde(default)]
    pub bucket: String,
    /// Object key inside the bucket (default `quench/settings.vault.json`).
    #[serde(default = "default_object_key")]
    pub object_key: String,
    /// Access Key ID.
    #[serde(default)]
    pub access_key_id: String,
    /// Secret Access Key (never logged; masked in `Debug`).
    #[serde(default)]
    pub secret_access_key: String,
    /// Last synced encrypted-envelope SHA-256 baseline for conflict detection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_sha256: Option<String>,
}

fn default_region() -> String {
    "us-east-1".to_string()
}

fn default_object_key() -> String {
    "quench/settings.vault.json".to_string()
}

impl fmt::Debug for S3SyncConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3SyncConfig")
            .field("endpoint", &self.endpoint)
            .field("region", &self.region)
            .field("bucket", &self.bucket)
            .field("object_key", &self.object_key)
            .field("access_key_id", &mask_api_key(&self.access_key_id))
            .field("secret_access_key", &mask_api_key(&self.secret_access_key))
            .finish()
    }
}

/// Pure-Rust HMAC-SHA256 helper used by AWS Signature Version 4.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let digest = Sha256::digest(key);
        k_block[..32].copy_from_slice(&digest);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

/// Signed headers produced by [`sign_s3_request`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedS3Headers {
    /// `Authorization: AWS4-HMAC-SHA256 ...` header value.
    pub authorization: String,
    /// `x-amz-date` timestamp (`YYYYMMDDTHHMMSSZ`).
    pub amz_date: String,
    /// `x-amz-content-sha256` hex payload hash.
    pub payload_sha256: String,
    /// `Host` header value (`host` or `host:port`).
    pub host: String,
}

/// Computes AWS Signature Version 4 headers for an S3 `GET` or `PUT` request.
pub fn sign_s3_request(
    method: &str,
    url: &reqwest::Url,
    region: &str,
    access_key: &str,
    secret_key: &str,
    amz_date: &str,
    payload: &[u8],
) -> Result<SignedS3Headers, CoreError> {
    if amz_date.len() < 8 {
        return Err(CoreError::Config("invalid amz_date timestamp".into()));
    }
    let date_stamp = &amz_date[..8];
    let host = match (url.host_str(), url.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_string(),
        _ => return Err(CoreError::Config("S3 URL is missing host".into())),
    };
    let canonical_uri = if url.path().is_empty() {
        "/"
    } else {
        url.path()
    };
    let canonical_query = url.query().unwrap_or("");
    let payload_sha256 = hex::encode(Sha256::digest(payload));

    let canonical_headers =
        format!("host:{host}\nx-amz-content-sha256:{payload_sha256}\nx-amz-date:{amz_date}\n");
    let signed_headers = "host;x-amz-content-sha256;x-amz-date";
    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_sha256}"
    );
    let scope = format!("{date_stamp}/{region}/s3/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        hex::encode(Sha256::digest(canonical_request.as_bytes()))
    );

    let k_date = hmac_sha256(
        format!("AWS4{secret_key}").as_bytes(),
        date_stamp.as_bytes(),
    );
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, b"s3");
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes()));

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={access_key}/{scope}, SignedHeaders={signed_headers}, Signature={signature}"
    );
    Ok(SignedS3Headers {
        authorization,
        amz_date: amz_date.to_string(),
        payload_sha256,
        host,
    })
}

fn current_amz_date() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let s = secs % 60;
    let m = (secs / 60) % 60;
    let h = (secs / 3_600) % 24;
    let days = (secs / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = if mo <= 2 { y + 1 } else { y };
    format!("{yr:04}{mo:02}{d:02}T{h:02}{m:02}{s:02}Z")
}

fn s3_object_url(cfg: &S3SyncConfig) -> Result<reqwest::Url, CoreError> {
    let ep = cfg.endpoint.trim().trim_end_matches('/');
    let bucket = cfg.bucket.trim().trim_matches('/');
    let key = cfg.object_key.trim().trim_start_matches('/');
    if ep.is_empty() || bucket.is_empty() || key.is_empty() {
        return Err(CoreError::Config(
            "S3 sync requires endpoint, bucket, and object_key".into(),
        ));
    }
    reqwest::Url::parse(&format!("{ep}/{bucket}/{key}"))
        .map_err(|e| CoreError::Config(format!("invalid S3 URL: {e}")))
}

/// Encrypts `settings` with `passphrase` and uploads it to S3 via AWS SigV4 `PUT`.
///
/// Returns the hex SHA-256 of the uploaded encrypted envelope (stored as baseline digest).
pub async fn s3_sync_push(
    cfg: &S3SyncConfig,
    settings: &AppSettings,
    passphrase: &str,
    proxy: Option<&NetworkProxyConfig>,
) -> Result<String, CoreError> {
    let url = s3_object_url(cfg)?;
    let plain = serde_json::to_vec_pretty(settings)
        .map_err(|e| CoreError::Config(format!("serialize settings: {e}")))?;
    let envelope = encrypt_payload(&plain, passphrase)?;
    let body = envelope.into_bytes();
    let digest = hex::encode(Sha256::digest(&body));

    let region = if cfg.region.trim().is_empty() {
        "us-east-1"
    } else {
        cfg.region.trim()
    };
    let amz_date = current_amz_date();
    let signed = sign_s3_request(
        "PUT",
        &url,
        region,
        cfg.access_key_id.trim(),
        cfg.secret_access_key.trim(),
        &amz_date,
        &body,
    )?;

    let client = build_http_client(proxy, Some(Duration::from_secs(30)))
        .map_err(|e| CoreError::Config(e.to_string()))?;
    let resp = client
        .put(url)
        .header("Host", signed.host)
        .header("x-amz-date", signed.amz_date)
        .header("x-amz-content-sha256", signed.payload_sha256)
        .header("Authorization", signed.authorization)
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await
        .map_err(|e| CoreError::Config(format!("S3 PUT failed: {e}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(CoreError::Config(format!(
            "S3 push rejected ({status}): {}",
            text.chars().take(200).collect::<String>()
        )));
    }
    Ok(digest)
}

/// Downloads and decrypts `AppSettings` from S3 via AWS SigV4 `GET`, returning
/// `(settings, envelope_sha256, remote_changed_since_baseline)`.
pub async fn s3_sync_pull(
    cfg: &S3SyncConfig,
    passphrase: &str,
    proxy: Option<&NetworkProxyConfig>,
) -> Result<(AppSettings, String, bool), CoreError> {
    let url = s3_object_url(cfg)?;
    let region = if cfg.region.trim().is_empty() {
        "us-east-1"
    } else {
        cfg.region.trim()
    };
    let amz_date = current_amz_date();
    let signed = sign_s3_request(
        "GET",
        &url,
        region,
        cfg.access_key_id.trim(),
        cfg.secret_access_key.trim(),
        &amz_date,
        b"",
    )?;

    let client = build_http_client(proxy, Some(Duration::from_secs(30)))
        .map_err(|e| CoreError::Config(e.to_string()))?;
    let resp = client
        .get(url)
        .header("Host", signed.host)
        .header("x-amz-date", signed.amz_date)
        .header("x-amz-content-sha256", signed.payload_sha256)
        .header("Authorization", signed.authorization)
        .send()
        .await
        .map_err(|e| CoreError::Config(format!("S3 GET failed: {e}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(CoreError::Config(format!(
            "S3 pull rejected ({status}): {}",
            text.chars().take(200).collect::<String>()
        )));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| CoreError::Config(format!("S3 read body failed: {e}")))?;
    let digest = hex::encode(Sha256::digest(&bytes));
    let changed = cfg.last_synced_sha256.as_deref() != Some(digest.as_str());
    let envelope = std::str::from_utf8(&bytes)
        .map_err(|e| CoreError::Config(format!("invalid UTF-8 S3 encrypted envelope: {e}")))?;
    let plain = decrypt_payload(envelope, passphrase)?;
    let settings: AppSettings = serde_json::from_slice(&plain)
        .map_err(|e| CoreError::Config(format!("invalid synced settings JSON: {e}")))?;
    Ok((settings, digest, changed))
}

/// Summary of relocating Quench's data directory to a new target path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelocationReport {
    /// Source directory.
    pub source: PathBuf,
    /// Destination directory.
    pub destination: PathBuf,
    /// Number of files copied.
    pub files_copied: usize,
    /// Total bytes copied.
    pub bytes_copied: u64,
}

/// Copies Quench's persistent state (`settings.json`, `sessions/`, `snapshots/`, `projects.json`,
/// `scheduled_tasks.json`, `vault.json`) safely into `destination` under a backup lockfile.
pub fn relocate_data_directory(
    source: &Path,
    destination: &Path,
) -> Result<RelocationReport, CoreError> {
    let source = std::fs::canonicalize(source)
        .map_err(|err| CoreError::Config(format!("invalid source directory: {err}")))?;
    if !source.is_dir() || !destination.is_absolute() {
        return Err(CoreError::Config(
            "choose an absolute destination directory".into(),
        ));
    }
    let destination = match std::fs::canonicalize(destination) {
        Ok(path) => path,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let parent = destination
                .parent()
                .ok_or_else(|| CoreError::Config("missing destination parent".into()))?;
            let name = destination
                .file_name()
                .ok_or_else(|| CoreError::Config("missing destination folder name".into()))?;
            std::fs::canonicalize(parent)
                .map_err(|err| CoreError::Config(format!("invalid destination parent: {err}")))?
                .join(name)
        }
        Err(err) => {
            return Err(CoreError::Config(format!(
                "invalid destination directory: {err}"
            )));
        }
    };
    if destination.starts_with(&source) || source.starts_with(&destination) {
        return Err(CoreError::Config(
            "source and destination directories must not overlap".into(),
        ));
    }
    if !destination.exists() {
        std::fs::create_dir(&destination)
            .map_err(|err| CoreError::Config(format!("failed to create destination: {err}")))?;
    }
    let is_empty = std::fs::read_dir(&destination)
        .map_err(|err| CoreError::Config(format!("failed to inspect destination: {err}")))?
        .next()
        .is_none();
    if !is_empty {
        return Err(CoreError::Config(
            "destination directory must be empty".into(),
        ));
    }
    let lock_path = destination.join(".relocation.lock");
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock_path)
        .map_err(|err| CoreError::Config(format!("failed to acquire relocation lock: {err}")))?;

    let mut files_copied = 0usize;
    let mut bytes_copied = 0u64;
    let copy_res = copy_dir_recursive(&source, &destination, &mut files_copied, &mut bytes_copied);
    drop(lock);
    let _ = std::fs::remove_file(&lock_path);
    copy_res?;

    Ok(RelocationReport {
        source,
        destination,
        files_copied,
        bytes_copied,
    })
}

fn copy_dir_recursive(
    src: &Path,
    dst: &Path,
    files_copied: &mut usize,
    bytes_copied: &mut u64,
) -> Result<(), CoreError> {
    let entries = match std::fs::read_dir(src) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(CoreError::Config(format!(
                "failed to read `{}`: {e}",
                src.display()
            )));
        }
    };
    for entry in entries {
        let entry = entry
            .map_err(|err| CoreError::Config(format!("failed reading source directory: {err}")))?;
        let name = entry.file_name();
        if name == ".relocation.lock" || name == ".running.lock" {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let file_type = entry
            .file_type()
            .map_err(|err| CoreError::Config(format!("failed reading source metadata: {err}")))?;
        if file_type.is_symlink() {
            return Err(CoreError::Config(
                "cannot copy a data directory containing symbolic links".into(),
            ));
        }
        if file_type.is_dir() {
            std::fs::create_dir(&dst_path).map_err(|e| {
                CoreError::Config(format!("failed to create `{}`: {e}", dst_path.display()))
            })?;
            copy_dir_recursive(&src_path, &dst_path, files_copied, bytes_copied)?;
        } else if file_type.is_file() {
            let copied = std::fs::copy(&src_path, &dst_path).map_err(|e| {
                CoreError::Config(format!(
                    "failed to copy `{}` to `{}`: {e}",
                    src_path.display(),
                    dst_path.display()
                ))
            })?;
            *files_copied += 1;
            *bytes_copied += copied;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn sigv4_produces_deterministic_authorization_header() {
        let url = reqwest::Url::parse("https://s3.us-east-1.amazonaws.com/my-bucket/quench.json")
            .unwrap();
        let signed = sign_s3_request(
            "PUT",
            &url,
            "us-east-1",
            "AKIAIOSFODNN7EXAMPLE",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            "20260105T120000Z",
            b"hello",
        )
        .unwrap();
        assert!(signed.authorization.starts_with(
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20260105/us-east-1/s3/aws4_request"
        ));
        assert_eq!(signed.amz_date, "20260105T120000Z");
    }

    #[tokio::test]
    async fn s3_encrypted_push_and_pull_round_trip_against_local_mock_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let stored = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let stored_srv = stored.clone();

        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 64 * 1024];
                let n = sock.read(&mut buf).await.unwrap();
                let raw = &buf[..n];
                if raw.starts_with(b"PUT ") {
                    let body_pos = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                    *stored_srv.lock().unwrap() = raw[body_pos..].to_vec();
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                } else {
                    let data = stored_srv.lock().unwrap().clone();
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        data.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(&data).await;
                }
            }
        });

        let cfg = S3SyncConfig {
            endpoint: format!("http://{addr}"),
            region: "us-east-1".into(),
            bucket: "quench-backup".into(),
            object_key: "settings.vault.json".into(),
            access_key_id: "AKIA_TEST".into(),
            secret_access_key: "SECRET_TEST".into(),
            last_synced_sha256: None,
        };
        let settings = AppSettings {
            editor_command: Some("code -g".into()),
            ..AppSettings::default()
        };
        let sha = s3_sync_push(&cfg, &settings, "my-passphrase", None)
            .await
            .unwrap();
        assert_eq!(sha.len(), 64);

        let (pulled, pulled_sha, changed) =
            s3_sync_pull(&cfg, "my-passphrase", None).await.unwrap();
        assert_eq!(pulled_sha, sha);
        assert!(changed);
        assert_eq!(pulled.editor_command.as_deref(), Some("code -g"));
        server.await.unwrap();
    }

    #[test]
    fn data_copy_rejects_nested_and_nonempty_destinations() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("source");
        let dst = dir.path().join("destination");
        std::fs::create_dir(&src).unwrap();
        std::fs::create_dir(&dst).unwrap();
        std::fs::write(src.join("settings.json"), "settings").unwrap();
        std::fs::write(dst.join("keep.txt"), "keep").unwrap();
        let nested = src.join("nested");
        assert!(relocate_data_directory(&src, &nested).is_err());
        assert!(!nested.exists());
        assert!(relocate_data_directory(&src, &dst).is_err());
        assert!(!dst.join("settings.json").exists());
        assert_eq!(
            std::fs::read_to_string(dst.join("keep.txt")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn data_directory_relocation_copies_nested_state_cleanly() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(src.path().join("sessions")).unwrap();
        std::fs::write(src.path().join("settings.json"), "{}").unwrap();
        std::fs::write(src.path().join("sessions/s1.jsonl"), "{\"ok\":true}\n").unwrap();

        let report = relocate_data_directory(src.path(), dst.path()).unwrap();
        assert_eq!(report.files_copied, 2);
        assert!(dst.path().join("settings.json").is_file());
        assert!(dst.path().join("sessions/s1.jsonl").is_file());
        assert!(!dst.path().join(".relocation.lock").exists());
    }
}
