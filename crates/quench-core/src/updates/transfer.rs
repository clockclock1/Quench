//! Persistent, content-addressed partial downloads. Each writer owns a fresh
//! temporary file. Older parts are only read, never appended to or truncated.
use super::*;
use futures_util::stream::{FuturesUnordered, StreamExt};
use reqwest::{StatusCode, header::CONTENT_RANGE};
use std::collections::{BTreeMap, VecDeque};
use std::io::SeekFrom;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

/// Minimum remaining transfer size to fan out parallel Range segments.
pub(super) const PARALLEL_MIN_BYTES: u64 = 1024 * 1024;
/// Fixed segment size for parallel Range work-stealing across distinct routes.
pub(super) const SEGMENT_BYTES: u64 = 512 * 1024;
/// Maximum concurrent HTTP Range requests active during parallel download.
const MAX_PARALLEL_WORKERS: usize = 4;
/// Grace period before checking sustained speed for slow-route failover.
const SLOW_STALL_GRACE: Duration = Duration::from_secs(5);
/// Minimum sustained throughput (bytes/sec) required to stay on a slow route when alternatives exist.
const SLOW_STALL_MIN_BPS: u64 = 32 * 1024;
/// Per-chunk inactivity timeout while streaming a segment or sequential transfer.
const SEGMENT_IDLE_TIMEOUT: Duration = Duration::from_secs(8);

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
#[allow(clippy::too_many_arguments)]
async fn transfer(
    client: &Client,
    url: &str,
    validator_path: &Path,
    file: &mut tokio::fs::File,
    offset: &mut u64,
    total: u64,
    allow_slow_abort: bool,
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
    let started = std::time::Instant::now();
    let mut session_bytes: u64 = 0;
    loop {
        let next = if allow_slow_abort {
            tokio::time::timeout(SEGMENT_IDLE_TIMEOUT, resp.chunk())
                .await
                .map_err(|_| Failure::Network(update_error("update route stalled")))?
                .map_err(net)?
        } else {
            resp.chunk().await.map_err(net)?
        };
        let Some(chunk) = next else {
            break;
        };
        if chunk.len() as u64 > total - *offset {
            return Err(bad("update download exceeds declared asset size"));
        }
        file.write_all(&chunk).await.map_err(disk)?;
        *offset += chunk.len() as u64;
        session_bytes = session_bytes.saturating_add(chunk.len() as u64);
        progress(*offset, total);
        if allow_slow_abort {
            let elapsed = started.elapsed();
            if elapsed >= SLOW_STALL_GRACE {
                let bps = session_bytes.saturating_mul(1_000) / elapsed.as_millis().max(1) as u64;
                if bps < SLOW_STALL_MIN_BPS {
                    return Err(Failure::Network(update_error(
                        "update route too slow; switching source",
                    )));
                }
            }
        }
    }
    if *offset != total {
        return Err(Failure::Network(update_error("incomplete update download")));
    }
    Ok(())
}

enum SegError {
    RetryRoute(CoreError),
    DisableRoute(CoreError),
    RangeRejected,
}

#[allow(clippy::too_many_arguments)]
async fn fetch_segment(
    client: &Client,
    url: &str,
    start: u64,
    end: u64,
    total: u64,
    route_idx: usize,
    validator: Option<(String, String)>,
    allow_slow_abort: bool,
    progress_counter: Arc<AtomicU64>,
    max_reported: Arc<AtomicU64>,
    progress: &(impl Fn(u64, u64) + Send + Sync),
) -> Result<Vec<u8>, SegError> {
    let expected_len = end - start + 1;
    let range = format!("bytes={start}-{end}");
    let route_hash = hex::encode(Sha256::digest(url.as_bytes()));
    let if_range = validator
        .as_ref()
        .filter(|(origin, _)| !origin.is_empty())
        .map(|(origin, tag)| (origin.as_str(), tag.as_str()));
    let _ = route_hash;
    let mut resp = client
        .fetch_range(url, Some(&range), if_range, Duration::from_secs(90))
        .await
        .map_err(SegError::RetryRoute)?;
    let _ = route_idx;
    match resp.status() {
        StatusCode::PARTIAL_CONTENT => {
            if let Some((origin, tag)) = &validator
                && *origin == resp.url().origin().ascii_serialization()
                && resp
                    .headers()
                    .get(reqwest::header::ETAG)
                    .is_some_and(|h| h.as_bytes() != tag.as_bytes())
            {
                return Err(SegError::RangeRejected);
            }
            let wanted = format!("bytes {start}-{end}/{total}");
            if resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|h| h.to_str().ok())
                != Some(wanted.as_str())
                || resp.content_length().is_some_and(|n| n != expected_len)
            {
                return Err(SegError::DisableRoute(update_error(
                    "update server returned an inconsistent Content-Range",
                )));
            }
        }
        StatusCode::OK => {
            return Err(SegError::DisableRoute(update_error(
                "update server ignored Range request",
            )));
        }
        StatusCode::RANGE_NOT_SATISFIABLE => return Err(SegError::RangeRejected),
        status
            if status.is_server_error()
                || matches!(
                    status,
                    StatusCode::TOO_MANY_REQUESTS | StatusCode::REQUEST_TIMEOUT
                ) =>
        {
            return Err(SegError::RetryRoute(update_error(format!(
                "update source unavailable: HTTP {status}"
            ))));
        }
        status => {
            return Err(SegError::DisableRoute(update_error(format!(
                "update download returned HTTP {status}"
            ))));
        }
    }

    let mut buf = Vec::with_capacity(expected_len as usize);
    let started = std::time::Instant::now();
    let rollback_progress = |counter: &AtomicU64, len: usize| {
        if len > 0 {
            let mut cur = counter.load(Ordering::Relaxed);
            while let Err(actual) = counter.compare_exchange_weak(
                cur,
                cur.saturating_sub(len as u64),
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                cur = actual;
            }
        }
    };
    loop {
        let next = match tokio::time::timeout(SEGMENT_IDLE_TIMEOUT, resp.chunk()).await {
            Ok(Ok(chunk)) => chunk,
            Ok(Err(err)) => {
                rollback_progress(&progress_counter, buf.len());
                return Err(SegError::RetryRoute(update_error(format!(
                    "update segment interrupted: {}",
                    err.without_url()
                ))));
            }
            Err(_) => {
                rollback_progress(&progress_counter, buf.len());
                return Err(SegError::RetryRoute(update_error("update segment stalled")));
            }
        };
        let Some(chunk) = next else {
            break;
        };
        if buf.len() as u64 + chunk.len() as u64 > expected_len {
            rollback_progress(&progress_counter, buf.len());
            return Err(SegError::DisableRoute(update_error(
                "update segment exceeded declared range",
            )));
        }
        buf.extend_from_slice(&chunk);
        let current = progress_counter
            .fetch_add(chunk.len() as u64, Ordering::Relaxed)
            .saturating_add(chunk.len() as u64)
            .min(total);
        let prev_max = max_reported.fetch_max(current, Ordering::Relaxed);
        if current > prev_max {
            progress(current, total);
        }
        if allow_slow_abort {
            let elapsed = started.elapsed();
            if elapsed >= SLOW_STALL_GRACE {
                let bps =
                    (buf.len() as u64).saturating_mul(1_000) / elapsed.as_millis().max(1) as u64;
                if bps < SLOW_STALL_MIN_BPS {
                    rollback_progress(&progress_counter, buf.len());
                    return Err(SegError::RetryRoute(update_error(
                        "update segment too slow; switching route",
                    )));
                }
            }
        }
    }
    if buf.len() as u64 != expected_len {
        rollback_progress(&progress_counter, buf.len());
        return Err(SegError::RetryRoute(update_error(
            "incomplete update segment",
        )));
    }
    Ok(buf)
}

/// Attempts parallel multi-route Range download over `[offset..total]`, writing only a strictly
/// contiguous prefix to `file` so cancellation/crash leaves a safe resumable `.saved` file.
/// Returns `Ok(true)` when all bytes through `total` have been written, `Ok(false)` to fall back
/// to sequential transfer.
#[allow(clippy::too_many_arguments)]
pub(super) async fn download_parallel(
    client: &Client,
    routes: &[String],
    validator_path: &Path,
    file: &mut tokio::fs::File,
    offset: &mut u64,
    total: u64,
    cancel: &CancellationToken,
    progress: &(impl Fn(u64, u64) + Send + Sync),
    segment_size: u64,
) -> Result<(bool, Option<CoreError>), CoreError> {
    if routes.is_empty() || *offset >= total {
        return Ok((*offset >= total, None));
    }
    let seg_len = segment_size.max(64 * 1024);
    let mut pending: VecDeque<(u64, u64)> = VecDeque::new();
    let mut cursor = *offset;
    while cursor < total {
        let end = (cursor + seg_len - 1).min(total - 1);
        pending.push_back((cursor, end));
        cursor = end + 1;
    }
    if pending.len() < 2 {
        return Ok((false, None));
    }

    let route_validators: Vec<Option<(String, String)>> = routes
        .iter()
        .map(|url| {
            let hash = hex::encode(Sha256::digest(url.as_bytes()));
            stored(validator_path)
                .filter(|v| v.route == hash)
                .map(|v| (v.origin, v.tag))
        })
        .collect();

    let mut healthy = vec![true; routes.len()];
    let mut failures = vec![0u32; routes.len()];
    let mut in_flight_per_route = vec![0usize; routes.len()];
    // Seed live throughput scores from `routes::ranked()` order so fastest routes run first.
    let mut route_bps: Vec<u64> = (0..routes.len())
        .map(|i| 100_000u64.saturating_sub(i as u64 * 10_000))
        .collect();
    let mut completed: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
    let mut seg_retries: BTreeMap<u64, u32> = BTreeMap::new();
    let mut in_flight = FuturesUnordered::new();
    let mut last_err: Option<CoreError> = None;
    let mut rejected_range = false;
    let mut active_routes_count = routes.len();

    let progress_counter = Arc::new(AtomicU64::new(*offset));
    let max_reported = Arc::new(AtomicU64::new(*offset));
    file.seek(SeekFrom::Start(*offset))
        .await
        .map_err(|e| update_error(format!("update cache I/O failed: {e}")))?;

    // Limit to 1 concurrent Range request per distinct host when multiple routes are healthy
    // to prevent per-IP mirror throttling while aggregating speed across distinct hosts.
    let pick_route = |healthy: &[bool],
                      in_flight_per_route: &[usize],
                      route_bps: &[u64],
                      active_routes_count: usize|
     -> Option<usize> {
        let per_route_cap = if active_routes_count >= 2 { 1 } else { 2 };
        (0..healthy.len())
            .filter(|&i| healthy[i] && in_flight_per_route[i] < per_route_cap)
            .max_by_key(|&i| route_bps[i])
    };

    let worker_cap = MAX_PARALLEL_WORKERS.min(pending.len());
    let buffer_cap = MAX_PARALLEL_WORKERS * 2;

    loop {
        if cancel.is_cancelled() {
            return Ok((false, Some(update_error("update download cancelled"))));
        }
        while in_flight.len() < worker_cap && completed.len() < buffer_cap {
            let Some((seg_start, seg_end)) = pending.front().copied() else {
                break;
            };
            let Some(route_idx) = pick_route(
                &healthy,
                &in_flight_per_route,
                &route_bps,
                active_routes_count,
            ) else {
                break;
            };
            pending.pop_front();
            in_flight_per_route[route_idx] = in_flight_per_route[route_idx].saturating_add(1);
            let url = routes[route_idx].clone();
            let validator = route_validators[route_idx].clone();
            let pc = progress_counter.clone();
            let mr = max_reported.clone();
            let allow_slow = active_routes_count > 1;
            in_flight.push(async move {
                let seg_started = std::time::Instant::now();
                let res = fetch_segment(
                    client, &url, seg_start, seg_end, total, route_idx, validator, allow_slow, pc,
                    mr, progress,
                )
                .await;
                (seg_start, seg_end, route_idx, seg_started.elapsed(), res)
            });
        }

        if in_flight.is_empty() {
            break;
        }

        let next = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok((false, Some(update_error("update download cancelled")))),
            item = in_flight.next() => item,
        };
        let Some((seg_start, seg_end, route_idx, seg_elapsed, result)) = next else {
            break;
        };
        in_flight_per_route[route_idx] = in_flight_per_route[route_idx].saturating_sub(1);

        match result {
            Ok(data) => {
                failures[route_idx] = 0;
                let sample_bps = (data.len() as u64).saturating_mul(1_000)
                    / seg_elapsed.as_millis().max(1) as u64;
                route_bps[route_idx] = (route_bps[route_idx] / 2).saturating_add(sample_bps / 2);
                completed.insert(seg_start, data);
                while let Some(chunk) = completed.remove(offset) {
                    file.write_all(&chunk)
                        .await
                        .map_err(|e| update_error(format!("update cache I/O failed: {e}")))?;
                    *offset += chunk.len() as u64;
                }
                let reported = (*offset)
                    .max(max_reported.load(Ordering::Relaxed))
                    .min(total);
                max_reported.store(reported, Ordering::Relaxed);
                progress(reported, total);
            }
            Err(SegError::RangeRejected) => {
                rejected_range = true;
                last_err = Some(update_error(
                    "update source rejected the saved resume position",
                ));
                if healthy[route_idx] {
                    healthy[route_idx] = false;
                    active_routes_count = active_routes_count.saturating_sub(1);
                }
                pending.push_front((seg_start, seg_end));
            }
            Err(SegError::DisableRoute(err)) => {
                last_err = Some(err);
                if healthy[route_idx] {
                    healthy[route_idx] = false;
                    active_routes_count = active_routes_count.saturating_sub(1);
                }
                pending.push_front((seg_start, seg_end));
            }
            Err(SegError::RetryRoute(err)) => {
                last_err = Some(err);
                route_bps[route_idx] /= 2;
                failures[route_idx] = failures[route_idx].saturating_add(1);
                if failures[route_idx] >= 3 && healthy[route_idx] {
                    healthy[route_idx] = false;
                    active_routes_count = active_routes_count.saturating_sub(1);
                }
                let tries = seg_retries.entry(seg_start).or_insert(0);
                *tries = tries.saturating_add(1);
                if *tries <= routes.len().saturating_mul(2) as u32 + 2 {
                    pending.push_front((seg_start, seg_end));
                } else {
                    break;
                }
            }
        }
        if active_routes_count == 0 {
            break;
        }
    }

    // Flush any remaining contiguous segments that landed right before breaking.
    while let Some(chunk) = completed.remove(offset) {
        file.write_all(&chunk)
            .await
            .map_err(|e| update_error(format!("update cache I/O failed: {e}")))?;
        *offset += chunk.len() as u64;
    }
    let _ = rejected_range;
    Ok((*offset == total, last_err))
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
        if !cancel.is_cancelled()
            && ranked.len() >= 2
            && total.saturating_sub(offset) >= PARALLEL_MIN_BYTES
            && let Ok((done, maybe_err)) = download_parallel(
                client,
                &ranked,
                &validator,
                &mut file,
                &mut offset,
                total,
                cancel,
                progress,
                SEGMENT_BYTES,
            )
            .await
        {
            if let Some(err) = maybe_err {
                last = err;
            }
            if done && !cancel.is_cancelled() {
                if verified(&mut file, expected, total).await? {
                    ready = true;
                } else {
                    last = update_error("update checksum mismatch; installer not staged");
                    file.set_len(0)
                        .await
                        .map_err(|e| update_error(e.to_string()))?;
                    offset = 0;
                    progress(0, total);
                }
            }
        }
        let attempts = if ready { 0 } else { ranked.len() * 2 };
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
            let allow_slow_abort = i + 1 < attempts && ranked.len() > 1;
            let r = tokio::select! {biased;_=cancel.cancelled()=>break,
            r=transfer(client,&ranked[i%ranked.len()],&validator,&mut file,&mut offset,total,allow_slow_abort,progress)=>r};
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
