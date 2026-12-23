//! Persistent, content-addressed partial downloads. Each writer owns a fresh
//! temporary file. Older parts are only read, never appended to or truncated.
use super::*;
use reqwest::{StatusCode, header::CONTENT_RANGE};
use std::io::SeekFrom;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

#[derive(Debug)]
enum Failure {
    Network(CoreError),   // keep good prefix, try another route
    BadSource(CoreError), // invalid response headers/body; do not consume it
    RangeRejected,
    Disk(CoreError),
}
fn disk(err: std::io::Error) -> Failure {
    Failure::Disk(update_error(format!("update cache I/O failed: {err}")))
}
fn bad(text: &str) -> Failure {
    Failure::BadSource(update_error(text))
}
fn net(err: reqwest::Error) -> Failure {
    Failure::Network(update_error(format!(
        "update transfer interrupted: {}",
        err.without_url()
    )))
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Validator {
    route: String,
    origin: String,
    tag: String,
}
fn strong(tag: &str) -> bool {
    let b = tag.as_bytes();
    (2..=256).contains(&b.len())
        && b.first() == Some(&b'"')
        && b.last() == Some(&b'"')
        && b[1..b.len() - 1]
            .iter()
            .all(|c| matches!(c, 0x21 | 0x23..=0x7e))
}
fn stored(path: &Path) -> Option<Validator> {
    let m = std::fs::symlink_metadata(path).ok()?;
    if !m.is_file() || m.len() > 2048 {
        return None;
    }
    let mut b = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(2049)
        .read_to_end(&mut b)
        .ok()?;
    let v: Validator = serde_json::from_slice(&b).ok()?;
    strong(&v.tag).then_some(v)
}
fn save_tag(path: &Path, v: Option<&Validator>) -> Result<(), Failure> {
    use std::io::Write as _;
    let Some(v) = v else {
        if path.exists() {
            std::fs::remove_file(path).map_err(disk)?;
        }
        return Ok(());
    };
    let mut t =
        tempfile::NamedTempFile::new_in(path.parent().expect("stage parent")).map_err(disk)?;
    t.write_all(
        &serde_json::to_vec(v)
            .map_err(std::io::Error::other)
            .map_err(disk)?,
    )
    .map_err(disk)?;
    t.persist(path).map_err(|e| disk(e.error))?;
    Ok(())
}
async fn transfer(
    client: &Client,
    url: &str,
    validator_path: &Path,
    file: &mut tokio::fs::File,
    offset: &mut u64,
    total: u64,
    progress: &(impl Fn(u64, u64) + Send + Sync),
) -> Result<(), Failure> {
    let range = (*offset > 0).then(|| format!("bytes={offset}-"));
    let route = hex::encode(Sha256::digest(url.as_bytes()));
    let previous = stored(validator_path).filter(|v| v.route == route && *offset > 0);
    let mut resp = client
        .fetch_range(
            url,
            range.as_deref(),
            previous
                .as_ref()
                .map(|v| (v.origin.as_str(), v.tag.as_str())),
            Duration::from_secs(25 * 60),
        )
        .await
        .map_err(Failure::Network)?;
    let current = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .filter(|v| strong(v))
        .map(|tag| Validator {
            route,
            origin: resp.url().origin().ascii_serialization(),
            tag: tag.into(),
        });
    match resp.status() {
        StatusCode::OK => {
            if resp.content_length().is_some_and(|n| n != total) {
                return Err(bad(
                    "update download size differs from GitHub release metadata",
                ));
            }
            // A host can ignore Range. Only then restart instead of appending a full body.
            if *offset > 0 {
                file.set_len(0).await.map_err(disk)?;
                *offset = 0;
                progress(0, total);
            }
        }
        StatusCode::PARTIAL_CONTENT => {
            if let Some(old) = &previous
                && old.origin == resp.url().origin().ascii_serialization()
                && resp
                    .headers()
                    .get(reqwest::header::ETAG)
                    .is_some_and(|h| h.as_bytes() != old.tag.as_bytes())
            {
                return Err(Failure::RangeRejected);
            }
            let wanted = format!("bytes {}-{}/{}", *offset, total - 1, total);
            if resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|h| h.to_str().ok())
                != Some(wanted.as_str())
                || resp.content_length().is_some_and(|n| n != total - *offset)
            {
                return Err(bad("update server returned an inconsistent Content-Range"));
            }
        }
        StatusCode::RANGE_NOT_SATISFIABLE if *offset > 0 => return Err(Failure::RangeRejected),
        status
            if status.is_server_error()
                || matches!(
                    status,
                    StatusCode::TOO_MANY_REQUESTS | StatusCode::REQUEST_TIMEOUT
                ) =>
        {
            return Err(Failure::Network(update_error(format!(
                "update source unavailable: HTTP {status}"
            ))));
        }
        status => return Err(bad(&format!("update download returned HTTP {status}"))),
    }
    if resp.status() == StatusCode::OK || current.is_some() || previous.is_none() {
        save_tag(validator_path, current.as_ref())?;
    }
    file.seek(SeekFrom::Start(*offset)).await.map_err(disk)?;
    while let Some(chunk) = resp.chunk().await.map_err(net)? {
        if chunk.len() as u64 > total - *offset {
            return Err(bad("update download exceeds declared asset size"));
        }
        file.write_all(&chunk).await.map_err(disk)?;
        *offset += chunk.len() as u64;
        progress(*offset, total);
    }
    if *offset != total {
        return Err(Failure::Network(update_error("incomplete update download")));
    }
    Ok(())
}

pub(super) async fn best_part(
    cache: &Path,
    expected: &str,
    staged: Option<&Path>,
    total: u64,
) -> Result<Option<(u64, PathBuf)>, CoreError> {
    let prefix = format!(".quench-{expected}-");
    let mut entries = tokio::fs::read_dir(cache)
        .await
        .map_err(|e| update_error(e.to_string()))?;
    let mut best: Option<(u64, PathBuf)> = None;
    while let Some(entry) = entries
        .next_entry()
        .await
        .map_err(|e| update_error(e.to_string()))?
    {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if Some(entry.path().as_path()) == staged
            || !name.starts_with(&prefix)
            || !(name.ends_with(".part") || name.ends_with(".saved"))
        {
            continue;
        }
        if !entry.file_type().await.is_ok_and(|t| t.is_file()) {
            continue;
        }
        if let Ok(m) = entry.metadata().await {
            let n = m.len();
            if n > 0 && n <= total && best.as_ref().is_none_or(|(size, _)| n > *size) {
                // A crashed writer may leave a full-length but invalid part. Never
                // let its size displace real progress or advertise 100% on restart.
                // Other processes can own these paths, so ignore rather than delete.
                if n == total {
                    let Ok(mut candidate) = tokio::fs::File::open(entry.path()).await else {
                        continue;
                    };
                    if !verified(&mut candidate, expected, total)
                        .await
                        .unwrap_or(false)
                    {
                        continue;
                    }
                }
                best = Some((n, entry.path()));
            }
        }
    }
    Ok(best)
}

async fn recover(
    cache: &Path,
    expected: &str,
    staged: &Path,
    total: u64,
    file: &mut tokio::fs::File,
) -> Result<(u64, Option<PathBuf>), CoreError> {
    let Some((n, src)) = best_part(cache, expected, Some(staged), total).await? else {
        return Ok((0, None));
    };
    // We never modify the previous part. Its partial filename contains the exact
    // release digest, and only a full digest check can authorize the staged copy.
    let Ok(srcfile) = tokio::fs::File::open(&src).await else {
        return Ok((0, None));
    };
    let bytes = tokio::io::copy(&mut srcfile.take(n), file)
        .await
        .map_err(|e| update_error(format!("failed reading saved update: {e}")))?;
    Ok((bytes, Some(src)))
}

async fn verified(
    file: &mut tokio::fs::File,
    expected: &str,
    total: u64,
) -> Result<bool, CoreError> {
    file.flush()
        .await
        .map_err(|e| update_error(e.to_string()))?;
    file.seek(SeekFrom::Start(0))
        .await
        .map_err(|e| update_error(e.to_string()))?;
    let mut hash = Sha256::new();
    let mut size = 0u64;
    let mut buf = vec![0; 128 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .await
            .map_err(|e| update_error(e.to_string()))?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > total {
            return Ok(false);
        }
        hash.update(&buf[..n]);
    }
    Ok(size == total && hex::encode(hash.finalize()) == expected)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn download(
    client: &Client,
    asset: &ReleaseAsset,
    cache_dir: &Path,
    cancel: &CancellationToken,
    progress: &(impl Fn(u64, u64) + Send + Sync),
    expected: &str,
    urls: Vec<String>,
) -> Result<DownloadedUpdate, CoreError> {
    if cancel.is_cancelled() {
        return Err(update_error("update download cancelled"));
    }
    let total = asset.size_bytes;
    tokio::fs::create_dir_all(cache_dir)
        .await
        .map_err(|e| update_error(format!("failed to create update cache: {e}")))?;
    // Reuse the final package even after restarting the app or a failed installation.
    if let Some(pkg) = tokio::select! {biased;_=cancel.cancelled()=>return Err(update_error("update download cancelled")), r=cache::complete(cache_dir,asset,expected)=>r?}
    {
        progress(total, total);
        return Ok(pkg);
    }
    let prefix = format!(".quench-{expected}-");
    let mut staged = tempfile::Builder::new()
        .prefix(&prefix)
        .suffix(".part")
        .tempfile_in(cache_dir)
        .map_err(|e| update_error(format!("failed to stage update: {e}")))?;
    // A normal GUI shutdown may simply drop this future. Leave the actual bytes
    // on disk just as on a hard process exit; only explicit terminal paths discard bad data.
    staged.disable_cleanup(true);
    let mut file =
        tokio::fs::File::from_std(staged.reopen().map_err(|e| update_error(e.to_string()))?);
    let (mut offset, old) = recover(cache_dir, expected, staged.path(), total, &mut file).await?;
    let validator = staged.path().with_extension("etag");
    if let Some(old_tag) = old.as_ref().and_then(|p| stored(&p.with_extension("etag"))) {
        save_tag(&validator, Some(&old_tag))
            .map_err(|_| update_error("cannot persist update range validator"))?;
    }
    progress(offset, total);
    // Do not start probes if a previous run already finished downloading.
    let mut ready = offset == total && verified(&mut file, expected, total).await?;
    if offset == total && !ready {
        file.set_len(0)
            .await
            .map_err(|e| update_error(e.to_string()))?;
        offset = 0;
        progress(0, total);
    }
    let mut last = update_error("update download cancelled");
    let mut save = true;
    if !ready {
        let ranked = tokio::select! { _=cancel.cancelled()=>Vec::new(), v=routes::ranked(client,urls,total)=>v};
        let attempts = ranked.len() * 2;
        let mut rejected_range = false;
        for i in 0..attempts {
            if cancel.is_cancelled() {
                break;
            }
            if i == ranked.len() && rejected_range && offset > 0 {
                file.set_len(0)
                    .await
                    .map_err(|e| update_error(e.to_string()))?;
                offset = 0;
                progress(0, total);
            }
            if i >= ranked.len() {
                tokio::select! {_=cancel.cancelled()=>break,_=tokio::time::sleep(Duration::from_millis(350))=>()}
            }
            let prior_offset = offset;
            let used_partial = offset > 0;
            let r = tokio::select! {biased;_=cancel.cancelled()=>break,
            r=transfer(client,&ranked[i%ranked.len()],&validator,&mut file,&mut offset,total,progress)=>r};
            match r {
                Ok(()) => {
                    if verified(&mut file, expected, total).await? {
                        ready = true;
                        break;
                    }
                    last = update_error("update checksum mismatch; installer not staged");
                    file.set_len(0)
                        .await
                        .map_err(|e| update_error(e.to_string()))?;
                    offset = 0;
                    progress(0, total);
                    if ranked.len() == 1 && !used_partial {
                        save = false;
                        break;
                    }
                }
                Err(Failure::RangeRejected) => {
                    rejected_range = true;
                    last = update_error("update source rejected the saved resume position");
                }
                Err(Failure::Disk(e)) => return Err(e),
                Err(Failure::BadSource(e)) => {
                    last = e;
                    // Bad response/range headers do not invalidate a saved prefix.
                    // Do not count any additional bytes of a rejected body as progress.
                    offset = offset.min(prior_offset);
                    file.set_len(offset)
                        .await
                        .map_err(|e| update_error(e.to_string()))?;
                    if ranked.len() == 1 {
                        save = offset > 0;
                        break;
                    }
                }
                Err(Failure::Network(e)) => {
                    last = e;
                }
            }
        }
    }
    file.sync_all()
        .await
        .map_err(|e| update_error(format!("failed flushing staged update: {e}")))?;
    drop(file);
    if cancel.is_cancelled() {
        last = update_error("update download cancelled");
        ready = false;
    }
    if !ready {
        if save && offset > 0 {
            let saved = staged.path().with_extension("saved");
            staged
                .persist(&saved)
                .map_err(|e| update_error(format!("failed saving partial update: {}", e.error)))?;
            if let Some(path) = old
                .as_ref()
                .filter(|p| p.extension().is_some_and(|ext| ext == "saved"))
            {
                // A source may ignore Range then fail early. Keep the better old prefix.
                if tokio::fs::metadata(path)
                    .await
                    .is_ok_and(|m| m.len() <= offset)
                {
                    let _ = tokio::fs::remove_file(path.with_extension("etag")).await;
                    let _ = tokio::fs::remove_file(path).await;
                }
            }
        } else {
            let _ = staged.close();
            let _ = tokio::fs::remove_file(&validator).await;
        }
        return Err(last);
    }
    let dest = cache_dir.join(&asset.name);
    staged
        .persist(&dest)
        .map_err(|e| update_error(format!("failed finalizing verified update: {}", e.error)))?;
    if let Some(path) = old.filter(|p| p.extension().is_some_and(|ext| ext == "saved")) {
        let _ = tokio::fs::remove_file(path.with_extension("etag")).await;
        let _ = tokio::fs::remove_file(path).await;
    }
    let _ = tokio::fs::remove_file(&validator).await;
    Ok(DownloadedUpdate {
        file_path: dest,
        sha256: expected.into(),
        bytes: total,
    })
}
