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

async fn transfer(
    client: &Client,
    url: &str,
    file: &mut tokio::fs::File,
    offset: &mut u64,
    total: u64,
    progress: &(impl Fn(u64, u64) + Send + Sync),
) -> Result<(), Failure> {
    let range = (*offset > 0).then(|| format!("bytes={offset}-"));
    let mut resp = client
        .fetch(url, range.as_deref(), false, Duration::from_secs(25 * 60))
        .await
        .map_err(Failure::Network)?;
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

async fn recover(
    cache: &Path,
    prefix: &str,
    staged: &Path,
    total: u64,
    file: &mut tokio::fs::File,
) -> Result<(u64, Option<PathBuf>), CoreError> {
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
        if entry.path() == staged
            || !name.starts_with(prefix)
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
                best = Some((n, entry.path()));
            }
        }
    }
    let Some((n, src)) = best else {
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
    let prefix = format!(".quench-{expected}-");
    let staged = tempfile::Builder::new()
        .prefix(&prefix)
        .suffix(".part")
        .tempfile_in(cache_dir)
        .map_err(|e| update_error(format!("failed to stage update: {e}")))?;
    let mut file =
        tokio::fs::File::from_std(staged.reopen().map_err(|e| update_error(e.to_string()))?);
    let (mut offset, old) = recover(cache_dir, &prefix, staged.path(), total, &mut file).await?;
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
            let used_partial = offset > 0;
            let r = tokio::select! {biased;_=cancel.cancelled()=>break,
            r=transfer(client,&ranked[i%ranked.len()],&mut file,&mut offset,total,progress)=>r};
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
                    if ranked.len() == 1 {
                        save = false;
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
                let _ = tokio::fs::remove_file(path).await;
            }
        }
        return Err(last);
    }
    let dest = cache_dir.join(&asset.name);
    staged
        .persist(&dest)
        .map_err(|e| update_error(format!("failed finalizing verified update: {}", e.error)))?;
    if let Some(path) = old.filter(|p| p.extension().is_some_and(|ext| ext == "saved")) {
        let _ = tokio::fs::remove_file(path).await;
    }
    Ok(DownloadedUpdate {
        file_path: dest,
        sha256: expected.into(),
        bytes: total,
    })
}
