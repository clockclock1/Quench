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
/// Minimum concurrent HTTP Range requests kept active while parallel download is running.
pub(super) const MIN_PARALLEL_WORKERS: usize = 2;
/// Starting concurrent HTTP Range requests before the adaptive controller measures throughput.
pub(super) const INITIAL_PARALLEL_WORKERS: usize = 4;
/// Maximum concurrent HTTP Range requests active during parallel download.
pub(super) const MAX_PARALLEL_WORKERS: usize = 32;
/// Evaluation window floor before adjusting global concurrency on sustained throughput.
const ADAPT_WINDOW_MIN: Duration = Duration::from_millis(600);
/// Temporary pause after a route returns HTTP 429 so in-flight requests drain cleanly.
const THROTTLE_BACKOFF: Duration = Duration::from_millis(250);
/// Grace period before checking sustained speed for slow-route failover.
const SLOW_STALL_GRACE: Duration = Duration::from_secs(5);
/// Minimum sustained throughput (bytes/sec) required to stay on a slow route when alternatives exist.
const SLOW_STALL_MIN_BPS: u64 = 32 * 1024;
/// Per-chunk inactivity timeout while streaming a segment or sequential transfer.
const SEGMENT_IDLE_TIMEOUT: Duration = Duration::from_secs(8);

/// Dynamic AIMD + throughput-feedback concurrency controller for parallel Range downloads.
/// Starts conservatively at `INITIAL_PARALLEL_WORKERS` (or route count if larger), ramps up to
/// `MAX_PARALLEL_WORKERS` (32) while aggregate throughput improves, holds steady when a link
/// saturates, and backs off immediately on throughput drops, timeouts, or HTTP 429 throttling.
pub(super) struct AdaptiveController {
    ceiling: usize,
    min_global: usize,
    global_limit: usize,
    in_slow_start: bool,
    route_limit: Vec<usize>,
    route_bps: Vec<u64>,
    route_successes: Vec<u32>,
    route_slow_start: Vec<bool>,
    route_backoff_until: Vec<Option<std::time::Instant>>,
    route_epoch: Vec<u64>,
    window_started: std::time::Instant,
    window_bytes: u64,
    window_completed: usize,
    window_errors: u32,
    window_route_errors: Vec<bool>,
    prev_window_bps: u64,
    prev_window_limit: usize,
    flat_windows: u32,
}

impl AdaptiveController {
    pub(super) fn new(route_count: usize, max_segments: usize, now: std::time::Instant) -> Self {
        let ceiling = MAX_PARALLEL_WORKERS.min(max_segments.max(1));
        let min_global = MIN_PARALLEL_WORKERS.min(ceiling);
        let initial_global = route_count
            .max(INITIAL_PARALLEL_WORKERS)
            .min(ceiling)
            .max(min_global);
        let initial_per_route = if route_count <= 1 {
            initial_global
        } else {
            INITIAL_PARALLEL_WORKERS
                .div_ceil(2)
                .min(initial_global)
                .max(1)
        };
        // Seed live throughput scores from `routes::ranked()` order so fastest routes run first.
        let route_bps = (0..route_count)
            .map(|i| 100_000u64.saturating_sub(i as u64 * 10_000))
            .collect();
        Self {
            ceiling,
            min_global,
            global_limit: initial_global,
            in_slow_start: true,
            route_limit: vec![initial_per_route; route_count],
            route_bps,
            route_successes: vec![0; route_count],
            route_slow_start: vec![true; route_count],
            route_backoff_until: vec![None; route_count],
            route_epoch: vec![0; route_count],
            window_started: now,
            window_bytes: 0,
            window_completed: 0,
            window_errors: 0,
            window_route_errors: vec![false; route_count],
            prev_window_bps: 0,
            prev_window_limit: initial_global,
            flat_windows: 0,
        }
    }

    pub(super) fn global_limit(&self) -> usize {
        self.global_limit
    }

    pub(super) fn effective_route_cap(&self, route_idx: usize) -> usize {
        self.route_limit[route_idx].min(self.global_limit).max(1)
    }

    pub(super) fn route_epoch(&self, route_idx: usize) -> u64 {
        self.route_epoch[route_idx]
    }

    #[cfg(test)]
    pub(super) fn route_limit(&self, route_idx: usize) -> usize {
        self.route_limit[route_idx]
    }

    pub(super) fn pick_route(
        &self,
        healthy: &[bool],
        in_flight_per_route: &[usize],
        now: std::time::Instant,
    ) -> Option<usize> {
        (0..healthy.len())
            .filter(|&i| {
                healthy[i]
                    && in_flight_per_route[i] < self.effective_route_cap(i)
                    && self.route_backoff_until[i].is_none_or(|until| now >= until)
            })
            .max_by_key(|&i| {
                (
                    in_flight_per_route[i] == 0,
                    self.route_bps[i] / (in_flight_per_route[i] as u64 + 1),
                )
            })
    }

    pub(super) fn next_backoff_deadline(
        &self,
        healthy: &[bool],
        now: std::time::Instant,
    ) -> Option<std::time::Instant> {
        (0..healthy.len())
            .filter(|&i| healthy[i])
            .filter_map(|i| self.route_backoff_until[i].filter(|&until| until > now))
            .min()
    }

    fn reset_window(&mut self, now: std::time::Instant) {
        self.window_started = now;
        self.window_bytes = 0;
        self.window_completed = 0;
        self.window_errors = 0;
        self.window_route_errors.fill(false);
    }

    pub(super) fn on_success(
        &mut self,
        route_idx: usize,
        bytes: u64,
        seg_elapsed: Duration,
        now: std::time::Instant,
    ) {
        let sample_bps = bytes.saturating_mul(1_000) / seg_elapsed.as_millis().max(1) as u64;
        self.route_bps[route_idx] = (self.route_bps[route_idx] / 2).saturating_add(sample_bps / 2);
        self.route_successes[route_idx] = self.route_successes[route_idx].saturating_add(1);
        if self.route_backoff_until[route_idx].is_some_and(|until| now >= until) {
            self.route_backoff_until[route_idx] = None;
        }

        // Per-route ramp-up: faster during slow start, additive (+1) after any backoff.
        let rlim = self.route_limit[route_idx];
        if rlim < self.ceiling {
            let needed = if self.route_slow_start[route_idx] {
                rlim.min(4) as u32
            } else {
                rlim.max(2) as u32
            };
            if self.route_successes[route_idx] >= needed {
                let step = if self.route_slow_start[route_idx] {
                    (rlim / 2).clamp(1, 4)
                } else {
                    1
                };
                self.route_limit[route_idx] = (rlim + step).min(self.ceiling);
                self.route_successes[route_idx] = 0;
            }
        }

        self.window_bytes = self.window_bytes.saturating_add(bytes);
        self.window_completed = self.window_completed.saturating_add(1);

        let elapsed = now.saturating_duration_since(self.window_started);
        let ready = (self.window_completed >= 2 && elapsed >= ADAPT_WINDOW_MIN)
            || self.window_completed >= self.global_limit.max(4);
        if !ready {
            return;
        }

        let agg_bps = self.window_bytes.saturating_mul(1_000) / elapsed.as_millis().max(1) as u64;
        let old_limit = self.global_limit;

        if self.window_errors > 0 {
            self.prev_window_bps = agg_bps;
            self.prev_window_limit = self.global_limit;
            self.flat_windows = 0;
        } else if self.prev_window_bps == 0 {
            // Baseline measured cleanly; step up to probe higher bandwidth.
            let step = (self.global_limit / 2).clamp(2, 4);
            self.global_limit = (self.global_limit + step).min(self.ceiling);
            self.prev_window_bps = agg_bps;
            self.prev_window_limit = old_limit;
            self.flat_windows = 0;
        } else if agg_bps >= self.prev_window_bps.saturating_mul(105) / 100 {
            let strong_gain = agg_bps >= self.prev_window_bps.saturating_mul(115) / 100;
            let step = if self.in_slow_start && strong_gain {
                (self.global_limit / 2).clamp(2, 4)
            } else if self.in_slow_start {
                2
            } else {
                1
            };
            self.global_limit = (self.global_limit + step).min(self.ceiling);
            self.prev_window_bps = agg_bps;
            self.prev_window_limit = old_limit;
            self.flat_windows = 0;
        } else if agg_bps < self.prev_window_bps.saturating_mul(85) / 100 {
            // Aggregate throughput dropped meaningfully; exit slow start and back off.
            self.in_slow_start = false;
            self.global_limit = (self.global_limit * 3 / 4).max(self.min_global);
            self.prev_window_bps = agg_bps;
            self.prev_window_limit = self.global_limit;
            self.flat_windows = 0;
        } else {
            // Throughput plateaued within [85%, 105%): hold near the saturation sweet spot.
            self.flat_windows = self.flat_windows.saturating_add(1);
            if self.flat_windows >= 2 && self.global_limit > self.min_global {
                self.in_slow_start = false;
                if self.global_limit > self.prev_window_limit {
                    self.global_limit -= 1;
                }
                self.flat_windows = 0;
            }
            self.prev_window_bps = self.prev_window_bps.max(agg_bps);
        }

        // Keep healthy routes' ceilings aligned when global limit increases cleanly.
        if self.global_limit > old_limit {
            for (i, rlim) in self.route_limit.iter_mut().enumerate() {
                if !self.window_route_errors[i]
                    && self.route_slow_start[i]
                    && *rlim < self.global_limit
                {
                    *rlim = (*rlim + (self.global_limit - old_limit).min(2)).min(self.global_limit);
                }
            }
            tracing::debug!(
                old_limit,
                new_limit = self.global_limit,
                agg_bps,
                "adaptive updater scaled concurrency up"
            );
        } else if self.global_limit < old_limit {
            tracing::debug!(
                old_limit,
                new_limit = self.global_limit,
                agg_bps,
                "adaptive updater scaled concurrency down"
            );
        }

        self.reset_window(now);
    }

    /// Applies AIMD backoff after a retryable segment error or HTTP 429 throttle.
    /// Returns `true` if this failure belongs to the current backoff epoch and should count
    /// toward permanently disabling the route.
    pub(super) fn on_error(
        &mut self,
        route_idx: usize,
        seg_epoch: u64,
        throttled: bool,
        active_routes_count: usize,
        now: std::time::Instant,
    ) -> bool {
        self.route_bps[route_idx] /= 2;
        self.route_successes[route_idx] = 0;
        self.window_errors = self.window_errors.saturating_add(1);
        self.window_route_errors[route_idx] = true;

        let stale_wave = seg_epoch < self.route_epoch[route_idx];
        if stale_wave && throttled {
            // Another request from the same high-concurrency wave already triggered backoff.
            return false;
        }

        let old_rlim = self.route_limit[route_idx];
        self.route_slow_start[route_idx] = false;
        self.route_limit[route_idx] = if throttled {
            (old_rlim / 2).max(1)
        } else if old_rlim >= 4 {
            old_rlim / 2
        } else {
            (old_rlim.saturating_sub(1)).max(1)
        };
        if throttled {
            self.route_epoch[route_idx] = self.route_epoch[route_idx].saturating_add(1);
            self.route_backoff_until[route_idx] = Some(now + THROTTLE_BACKOFF);
        }

        let old_global = self.global_limit;
        if active_routes_count <= 1 {
            self.in_slow_start = false;
            self.global_limit = if throttled {
                (old_global / 2).max(self.min_global)
            } else {
                old_global
                    .saturating_sub((old_global / 4).max(1))
                    .max(self.min_global)
            };
        } else if throttled && self.global_limit > self.min_global {
            self.in_slow_start = false;
            self.global_limit = (old_global - 1).max(self.min_global);
        }

        tracing::debug!(
            route_idx,
            throttled,
            old_rlim,
            new_rlim = self.route_limit[route_idx],
            old_global,
            new_global = self.global_limit,
            "adaptive updater backed off after segment error"
        );

        // Only disable a throttled route once it has already backed off to a single stream.
        !throttled || old_rlim == 1
    }
}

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
    RetryRoute { err: CoreError, throttled: bool },
    DisableRoute(CoreError),
    RangeRejected,
}

fn retry_err(err: CoreError) -> SegError {
    SegError::RetryRoute {
        err,
        throttled: false,
    }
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
        .map_err(retry_err)?;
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
            return Err(SegError::RetryRoute {
                err: update_error(format!("update source unavailable: HTTP {status}")),
                throttled: status == StatusCode::TOO_MANY_REQUESTS,
            });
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
                return Err(retry_err(update_error(format!(
                    "update segment interrupted: {}",
                    err.without_url()
                ))));
            }
            Err(_) => {
                rollback_progress(&progress_counter, buf.len());
                return Err(retry_err(update_error("update segment stalled")));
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
                    return Err(retry_err(update_error(
                        "update segment too slow; switching route",
                    )));
                }
            }
        }
    }
    if buf.len() as u64 != expected_len {
        rollback_progress(&progress_counter, buf.len());
        return Err(retry_err(update_error("incomplete update segment")));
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
    let mut controller =
        AdaptiveController::new(routes.len(), pending.len(), std::time::Instant::now());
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

    let buffer_cap = MAX_PARALLEL_WORKERS * 2;

    loop {
        if cancel.is_cancelled() {
            return Ok((false, Some(update_error("update download cancelled"))));
        }
        let now = std::time::Instant::now();
        while in_flight.len() < controller.global_limit() && completed.len() < buffer_cap {
            let Some((seg_start, seg_end)) = pending.front().copied() else {
                break;
            };
            let Some(route_idx) = controller.pick_route(&healthy, &in_flight_per_route, now) else {
                break;
            };
            pending.pop_front();
            in_flight_per_route[route_idx] = in_flight_per_route[route_idx].saturating_add(1);
            let seg_epoch = controller.route_epoch(route_idx);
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
                (
                    seg_start,
                    seg_end,
                    route_idx,
                    seg_epoch,
                    seg_started.elapsed(),
                    res,
                )
            });
        }

        if in_flight.is_empty() {
            if !pending.is_empty()
                && let Some(deadline) = controller.next_backoff_deadline(&healthy, now)
            {
                let wait = deadline.saturating_duration_since(now);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Ok((false, Some(update_error("update download cancelled")))),
                    _ = tokio::time::sleep(wait) => continue,
                }
            }
            break;
        }

        let next = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok((false, Some(update_error("update download cancelled")))),
            item = in_flight.next() => item,
        };
        let Some((seg_start, seg_end, route_idx, seg_epoch, seg_elapsed, result)) = next else {
            break;
        };
        in_flight_per_route[route_idx] = in_flight_per_route[route_idx].saturating_sub(1);
        let done_at = std::time::Instant::now();

        match result {
            Ok(data) => {
                failures[route_idx] = 0;
                controller.on_success(route_idx, data.len() as u64, seg_elapsed, done_at);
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
            Err(SegError::RetryRoute { err, throttled }) => {
                last_err = Some(err);
                let count_failure = controller.on_error(
                    route_idx,
                    seg_epoch,
                    throttled,
                    active_routes_count,
                    done_at,
                );
                if count_failure {
                    failures[route_idx] = failures[route_idx].saturating_add(1);
                    if failures[route_idx] >= 3 && healthy[route_idx] {
                        healthy[route_idx] = false;
                        active_routes_count = active_routes_count.saturating_sub(1);
                    }
                }
                let tries = seg_retries.entry(seg_start).or_insert(0);
                *tries = tries.saturating_add(1);
                if *tries <= routes.len().saturating_mul(2) as u32 + 6 {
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
            && !ranked.is_empty()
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
