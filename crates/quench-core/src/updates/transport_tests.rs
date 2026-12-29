use super::*;

#[path = "transport_tests_restart.rs"]
mod restart;
use std::sync::{Arc, Mutex};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

async fn server(
    steps: Vec<(u64, Vec<u8>)>,
) -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let capture = requests.clone();
    let handle = tokio::spawn(async move {
        for (delay, response) in steps {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut req = Vec::new();
            let mut buf = [0; 1024];
            while !req.windows(4).any(|r| r == b"\r\n\r\n") {
                let n = s.read(&mut buf).await.unwrap();
                assert!(n > 0 && req.len() < 10000);
                req.extend_from_slice(&buf[..n]);
            }
            capture
                .lock()
                .unwrap()
                .push(String::from_utf8(req).unwrap().to_lowercase());
            tokio::time::sleep(Duration::from_millis(delay)).await;
            let _ = s.write_all(&response).await;
            // Let the client consume the prefix before premature EOF is reported.
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    (url, requests, handle)
}
fn raw(head: &str, body: &[u8]) -> Vec<u8> {
    let mut r = format!("HTTP/1.1 {head}\r\nConnection: close\r\n\r\n").into_bytes();
    r.extend_from_slice(body);
    r
}
fn ok(body: &[u8]) -> Vec<u8> {
    raw(&format!("200 OK\r\nContent-Length: {}", body.len()), body)
}
fn client() -> Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .into()
}
const DATA: &[u8] = b"0123456789";
fn asset(url: &str) -> ReleaseAsset {
    ReleaseAsset {
        name: "test.zip".into(),
        size_bytes: 10,
        download_url: url.into(),
        checksum: ChecksumSource::Github(format!("sha256:{}", hex::encode(Sha256::digest(DATA)))),
    }
}

#[tokio::test]
async fn interrupted_body_retries_exact_offset_and_verifies() {
    let (url, requests, task) = server(vec![
        (0, raw("200 OK\r\nContent-Length: 10", b"0123")),
        (
            0,
            raw(
                "206 Partial Content\r\nContent-Range: bytes 4-9/10\r\nContent-Length: 6",
                b"456789",
            ),
        ),
    ])
    .await;
    let cache = tempfile::tempdir().unwrap();
    let result = download_with_progress(
        &client(),
        &asset(&url),
        cache.path(),
        &CancellationToken::new(),
        &|_, _| {},
    )
    .await
    .unwrap();
    task.await.unwrap();
    assert!(requests.lock().unwrap()[1].contains("range: bytes=4-"));
    assert_eq!(std::fs::read(result.file_path).unwrap(), DATA);
}

#[tokio::test]
async fn cancelling_retains_partial_next_call_resumes_and_handles_ignored_range() {
    let (url, _, task) = server(vec![(0, raw("200 OK\r\nContent-Length: 10", b"0123"))]).await;
    let cache = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let saved = download_with_progress(&client(), &asset(&url), cache.path(), &cancel, &|n, _| {
        if n == 4 {
            cancel.cancel()
        }
    })
    .await;
    assert!(saved.unwrap_err().to_string().contains("cancelled"));
    task.await.unwrap();
    assert!(!cache.path().join("test.zip").exists());
    let (next, requests, task) = server(vec![(0, ok(DATA))]).await;
    let progress = Mutex::new(Vec::new());
    let done = download_with_progress(
        &client(),
        &asset(&next),
        cache.path(),
        &CancellationToken::new(),
        &|n, _| progress.lock().unwrap().push(n),
    )
    .await
    .unwrap();
    task.await.unwrap();
    assert!(requests.lock().unwrap()[0].contains("range: bytes=4-"));
    assert_eq!(progress.into_inner().unwrap(), vec![4, 0, 10]);
    assert_eq!(std::fs::read(done.file_path).unwrap(), DATA);
    assert_eq!(std::fs::read_dir(cache.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn slow_newer_mirror_cannot_inject_links_or_trust_its_own_hashes() {
    let payload = serde_json::json!({"tag_name":"v2.0.0","body":"bad","html_url":"https://untrusted.invalid/",
        "assets":[{"name":"quench-v2.0.0-windows-x86_64-setup.exe","size":2,"digest":format!("sha256:{}","a".repeat(64))}]});
    let (gh, _, _) = server(vec![(0, raw("403 Forbidden", b""))]).await;
    let (old, _, _) = server(vec![(0, ok(br#"{"tag_name":"v1.0.0"}"#))]).await;
    let (new, _, _) = server(vec![(30, ok(&serde_json::to_vec(&payload).unwrap()))]).await;
    let info = routes::release_from(
        &client(),
        vec![gh, old, new],
        "1.0.0",
        "clockclock1",
        "Quench",
        None,
    )
    .await
    .unwrap();
    assert!(
        info.has_update
            && !info.verified_metadata
            && info.assets.is_empty()
            && info.body.is_empty()
    );
    assert_eq!(
        info.html_url,
        "https://github.com/clockclock1/Quench/releases/tag/v2.0.0"
    );
}

#[tokio::test]
async fn official_retry_wins_over_unverified_mirror() {
    let (gh, _, _) = server(vec![
        (0, raw("429 Too Many Requests", b"")),
        (300, ok(br#"{"tag_name":"v2.0.0"}"#)),
    ])
    .await;
    let (mirror, _, _) = server(vec![(0, ok(br#"{"tag_name":"v99.0.0"}"#))]).await;
    let info = routes::release_from(
        &client(),
        vec![gh, mirror],
        "1.0.0",
        "clockclock1",
        "Quench",
        None,
    )
    .await
    .unwrap();
    assert!(info.verified_metadata);
    assert_eq!(info.tag_name, "v2.0.0");
}

#[test]
fn trusted_origin_must_never_redirect_to_mirrors_or_foreign_hosts() {
    let src =
        reqwest::Url::parse("https://api.github.com/repos/clockclock1/Quench/releases/latest")
            .unwrap();
    for bad in [
        "https://gh-proxy.com/x",
        "https://api.github.com.evil.invalid/x",
        "https://user@github.com/x",
        "http://github.com/x",
    ] {
        assert!(!routes::redirect_allowed(
            &src,
            &reqwest::Url::parse(bad).unwrap()
        ));
    }
    assert_eq!(routes::sources(src.as_str()).len(), 4);
    assert_eq!(
        routes::sources("https://github.com/private/project/releases/download/v1/foo").len(),
        1
    );
}

#[tokio::test]
async fn range_rejection_switches_to_next_mirror_without_losing_saved_bytes() {
    let cache = tempfile::tempdir().unwrap();
    let digest = hex::encode(Sha256::digest(DATA));
    std::fs::write(
        cache.path().join(format!(".quench-{digest}-prior.saved")),
        b"0123",
    )
    .unwrap();
    let probe = raw(
        "206 Partial Content\r\nContent-Range: bytes 0-0/10\r\nContent-Length: 1",
        b"0",
    );
    let (fast, _, _) = server(vec![
        (0, probe.clone()),
        (0, raw("416 Range Not Satisfiable", b"")),
    ])
    .await;
    let (slow, requests, task) = server(vec![
        (80, probe),
        (
            0,
            raw(
                "206 Partial Content\r\nContent-Range: bytes 4-9/10\r\nContent-Length: 6",
                b"456789",
            ),
        ),
    ])
    .await;
    let done = transfer::download(
        &client(),
        &asset(&fast),
        cache.path(),
        &CancellationToken::new(),
        &|_, _| {},
        &digest,
        vec![fast.clone(), slow],
    )
    .await
    .unwrap();
    task.await.unwrap();
    assert!(requests.lock().unwrap()[1].contains("range: bytes=4-"));
    assert_eq!(std::fs::read(done.file_path).unwrap(), DATA);
}

// The loopback HTTP client permits a fixture redirect; production checks every
// redirect against its HTTPS allowlist before the final URL is matched exactly.
async fn rate_limited_release(manifest: Vec<u8>) -> (ReleaseInfo, Vec<String>) {
    let candidate = serde_json::json!({"tag_name":"v2.0.0","body":"untrusted notes","html_url":"https://foreign.invalid",
    "assets":[
        {"name":"quench-v2.0.0-windows-x86_64-setup.exe","size":10,"digest":format!("sha256:{}","e".repeat(64)),
         "browser_download_url":"https://foreign.invalid/download"},
        {"name":"quench-v2.0.0-windows-x86_64.msi","size":10,"digest":format!("sha256:{}","e".repeat(64))}
    ]});
    let (api, _, _) = server(vec![(0, raw("403 Forbidden", b"rate limited"))]).await;
    let (mirror, _, _) = server(vec![(0, ok(&serde_json::to_vec(&candidate).unwrap()))]).await;
    let (malicious, _, _) = server(vec![(0, ok(br#"{"tag_name":"v99.0.0"}"#))]).await;
    let (web, reqs, task) = server(vec![
        (
            0,
            raw(
                "302 Found\r\nLocation: /releases/tag/v2.0.0\r\nContent-Length: 0",
                b"",
            ),
        ),
        (0, ok(b"release page")),
        (0, manifest),
    ])
    .await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::limited(1))
        .build()
        .unwrap()
        .into();
    let info = routes::release_from(
        &client,
        vec![api, mirror, malicious],
        "1.0.0",
        "clockclock1",
        "Quench",
        Some(&format!("{web}/releases")),
    )
    .await
    .unwrap();
    task.await.unwrap();
    let requests = reqs.lock().unwrap().clone();
    (info, requests)
}

#[tokio::test]
async fn rate_limited_api_uses_official_latest_tag_and_only_official_manifest_hashes() {
    let digest = "a".repeat(64);
    let manifest = format!("{digest}  quench-v2.0.0-windows-x86_64-setup.exe\r\n");
    let (info, reqs) = rate_limited_release(ok(manifest.as_bytes())).await;
    assert_eq!(info.tag_name, "v2.0.0");
    assert!(info.verified_metadata && info.has_update);
    assert_eq!(info.assets.len(), 1);
    assert_eq!(
        info.assets[0].checksum,
        ChecksumSource::Github(format!("sha256:{digest}"))
    );
    assert_eq!(
        info.assets[0].download_url,
        "https://github.com/clockclock1/Quench/releases/download/v2.0.0/quench-v2.0.0-windows-x86_64-setup.exe"
    );
    assert!(info.body.is_empty());
    assert!(reqs[0].starts_with("get /releases/latest "));
    assert!(reqs[1].starts_with("get /releases/tag/v2.0.0 "));
    assert!(reqs[2].starts_with("get /releases/download/v2.0.0/sha256sums.txt "));
}

#[tokio::test]
async fn rate_limited_api_and_unavailable_official_manifest_stays_hint_only() {
    let (info, _) = rate_limited_release(raw("503 Service Unavailable", b"")).await;
    assert_eq!(info.tag_name, "v2.0.0");
    assert!(info.has_update && !info.verified_metadata);
    assert!(info.assets.is_empty());
}

#[tokio::test]
async fn rate_limited_api_can_confirm_up_to_date_without_a_mirror() {
    let (api, _, _) = server(vec![(0, raw("403 Forbidden", b"rate limited"))]).await;
    let (web, _, task) = server(vec![
        (
            0,
            raw(
                "302 Found\r\nLocation: /releases/tag/v2.0.0\r\nContent-Length: 0",
                b"",
            ),
        ),
        (0, ok(b"release page")),
    ])
    .await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::limited(1))
        .build()
        .unwrap()
        .into();
    let info = routes::release_from(
        &client,
        vec![api],
        "2.0.0",
        "clockclock1",
        "Quench",
        Some(&format!("{web}/releases")),
    )
    .await
    .unwrap();
    task.await.unwrap();
    assert_eq!(info.tag_name, "v2.0.0");
    assert!(!info.has_update && info.verified_metadata && info.assets.is_empty());
}

#[test]
fn extracts_bilingual_release_notes_from_official_github_html_and_ignores_plain_text() {
    assert_eq!(routes::extract_release_notes_from_html("release page"), "");
    let html = r#"
        <html><body>
        <div data-test-selector="body-content" data-view-component="true" class="markdown-body tmp-my-3">
          <h3>Added</h3>
          <ul>
            <li>Added <code>&lt;= 4</code> budget hint &amp; diagnostics.</li>
          </ul>
          <h3>中文摘要</h3>
          <ul>
            <li>修复 <strong>SSE</strong> 重试并支持 <code>x-request-id</code>。</li>
          </ul>
          <div class="nested"><h2>Build and downloads</h2><p>ignored</p></div>
        </div>
        <div class="footer">Should not leak</div>
        </body></html>
    "#;
    let md = routes::extract_release_notes_from_html(html);
    assert!(md.contains("### Added"), "{md}");
    assert!(
        md.contains("- Added <= 4 budget hint & diagnostics."),
        "{md}"
    );
    assert!(md.contains("### 中文摘要"), "{md}");
    assert!(md.contains("- 修复 SSE 重试并支持 x-request-id。"), "{md}");
    assert!(!md.contains("Should not leak"), "{md}");
}

async fn range_server(
    payload: Arc<Vec<u8>>,
    delay_ms: u64,
    ignore_range: bool,
) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hits_clone = hits.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let payload = payload.clone();
            let hits = hits_clone.clone();
            tokio::spawn(async move {
                let mut req = Vec::new();
                let mut buf = [0u8; 1024];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    let Ok(n) = s.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 || req.len() > 8192 {
                        return;
                    }
                    req.extend_from_slice(&buf[..n]);
                }
                hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                }
                if ignore_range {
                    let _ = s.write_all(&ok(&payload)).await;
                    return;
                }
                let text = String::from_utf8_lossy(&req).to_ascii_lowercase();
                let range_line = text
                    .lines()
                    .find_map(|l| l.strip_prefix("range: bytes="))
                    .map(str::trim);
                if let Some(spec) = range_line
                    && let Some((a, b)) = spec.split_once('-')
                    && let Ok(start) = a.parse::<usize>()
                {
                    let total = payload.len();
                    let end = if b.is_empty() {
                        total - 1
                    } else {
                        b.parse::<usize>().unwrap_or(total - 1).min(total - 1)
                    };
                    if start <= end && end < total {
                        let slice = &payload[start..=end];
                        let head = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            slice.len()
                        );
                        let _ = s.write_all(head.as_bytes()).await;
                        let _ = s.write_all(slice).await;
                        return;
                    }
                }
                let _ = s.write_all(&ok(&payload)).await;
            });
        }
    });
    (url, hits)
}

#[tokio::test]
async fn parallel_range_download_combines_multiple_routes_and_preserves_order() {
    let payload: Vec<u8> = (0..(300 * 1024)).map(|i| (i * 31 % 251) as u8).collect();
    let total = payload.len() as u64;
    let payload = Arc::new(payload);
    let (a, hits_a) = range_server(payload.clone(), 40, false).await;
    let (b, hits_b) = range_server(payload.clone(), 5, false).await;
    let cache = tempfile::tempdir().unwrap();
    let path = cache.path().join("parallel.part");
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(&path)
        .await
        .unwrap();
    let validator = cache.path().join("parallel.etag");
    let mut offset = 0u64;
    let reported = Arc::new(Mutex::new(Vec::<u64>::new()));
    let rep_c = reported.clone();
    let (done, err) = transfer::download_parallel(
        &client(),
        &[a, b],
        &validator,
        &mut file,
        &mut offset,
        total,
        &CancellationToken::new(),
        &move |n, _| rep_c.lock().unwrap().push(n),
        64 * 1024,
    )
    .await
    .unwrap();
    assert!(done, "expected parallel transfer to finish: {err:?}");
    assert_eq!(offset, total);
    assert!(hits_a.load(std::sync::atomic::Ordering::SeqCst) >= 1);
    assert!(hits_b.load(std::sync::atomic::Ordering::SeqCst) >= 1);
    let got = std::fs::read(&path).unwrap();
    assert_eq!(got, *payload);
    let seq = reported.lock().unwrap().clone();
    assert!(
        seq.windows(2).all(|w| w[1] >= w[0]),
        "progress must remain monotonic: {seq:?}"
    );
}

#[tokio::test]
async fn parallel_range_download_disables_route_ignoring_range() {
    let payload: Vec<u8> = (0..(200 * 1024)).map(|i| (i * 17 % 251) as u8).collect();
    let total = payload.len() as u64;
    let payload = Arc::new(payload);
    let (bad, _) = range_server(payload.clone(), 0, true).await;
    let (good, hits_good) = range_server(payload.clone(), 0, false).await;
    let cache = tempfile::tempdir().unwrap();
    let path = cache.path().join("fallback.part");
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(&path)
        .await
        .unwrap();
    let validator = cache.path().join("fallback.etag");
    let mut offset = 0u64;
    let (done, _) = transfer::download_parallel(
        &client(),
        &[bad, good],
        &validator,
        &mut file,
        &mut offset,
        total,
        &CancellationToken::new(),
        &|_, _| {},
        64 * 1024,
    )
    .await
    .unwrap();
    assert!(done);
    assert_eq!(offset, total);
    assert!(hits_good.load(std::sync::atomic::Ordering::SeqCst) >= 1);
    assert_eq!(std::fs::read(&path).unwrap(), *payload);
}

#[tokio::test]
async fn ranked_prefers_higher_throughput_route_over_fast_first_byte_stall() {
    let payload: Arc<Vec<u8>> = Arc::new(vec![b'x'; 256 * 1024]);
    let total = payload.len() as u64;
    // Fast TTFB server sends 1 byte immediately then stalls past the probe window.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow_url = format!("http://{}", listener.local_addr().unwrap());
    let p_clone = payload.clone();
    tokio::spawn(async move {
        if let Ok((mut s, _)) = listener.accept().await {
            let mut req = Vec::new();
            let mut buf = [0u8; 1024];
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = s.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                req.extend_from_slice(&buf[..n]);
            }
            let head = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-131071/{total}\r\nContent-Length: 131072\r\nConnection: close\r\n\r\n"
            );
            let _ = s.write_all(head.as_bytes()).await;
            let _ = s.write_all(&p_clone[..1]).await;
            tokio::time::sleep(Duration::from_millis(2_800)).await;
        }
    });
    // Slightly delayed server delivers the entire 128 KiB probe immediately.
    let (fast_url, _) = range_server(payload, 80, false).await;
    let probe_client: Client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(4))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .into();
    let ordered = routes::ranked(&probe_client, vec![slow_url, fast_url.clone()], total).await;
    assert_eq!(ordered[0], fast_url);
}

#[test]
fn adaptive_controller_scales_up_to_32_on_growing_throughput() {
    let start = std::time::Instant::now();
    let mut now = start;
    let mut ctrl = transfer::AdaptiveController::new(1, 64, now);
    assert_eq!(ctrl.global_limit(), transfer::INITIAL_PARALLEL_WORKERS);

    let mut per_window_bytes = 512 * 1024u64;
    for _ in 0..16 {
        let count = ctrl.global_limit();
        for _ in 0..count {
            now += Duration::from_millis(80);
            ctrl.on_success(0, per_window_bytes, Duration::from_millis(80), now);
        }
        per_window_bytes = per_window_bytes.saturating_mul(120) / 100;
        if ctrl.global_limit() == transfer::MAX_PARALLEL_WORKERS {
            break;
        }
    }
    assert_eq!(ctrl.global_limit(), transfer::MAX_PARALLEL_WORKERS);
    assert!(ctrl.effective_route_cap(0) <= transfer::MAX_PARALLEL_WORKERS);
}

#[test]
fn adaptive_controller_backs_off_on_throughput_drop_and_plateau() {
    let mut now = std::time::Instant::now();
    let mut ctrl = transfer::AdaptiveController::new(1, 64, now);

    // Baseline window -> steps up from 4 to 6.
    for _ in 0..4 {
        now += Duration::from_millis(100);
        ctrl.on_success(0, 512 * 1024, Duration::from_millis(100), now);
    }
    let after_baseline = ctrl.global_limit();
    assert!(after_baseline > transfer::INITIAL_PARALLEL_WORKERS);

    // Sustained plateau (same bytes/sec per window) must not blindly climb to 32.
    for _ in 0..3 {
        let n = ctrl.global_limit();
        for _ in 0..n {
            now += Duration::from_millis(100);
            ctrl.on_success(0, 512 * 1024, Duration::from_millis(100), now);
        }
    }
    assert!(
        ctrl.global_limit() <= after_baseline + 1,
        "plateau should hold near sweet spot, got {}",
        ctrl.global_limit()
    );

    // Sharp throughput drop (>15%) must reduce concurrency.
    let before_drop = ctrl.global_limit();
    for _ in 0..before_drop {
        now += Duration::from_millis(400);
        ctrl.on_success(0, 128 * 1024, Duration::from_millis(400), now);
    }
    assert!(
        ctrl.global_limit() < before_drop,
        "expected drop backoff: {before_drop} -> {}",
        ctrl.global_limit()
    );
}

#[test]
fn adaptive_controller_throttle_wave_backs_off_once_without_killing_route() {
    let mut now = std::time::Instant::now();
    let mut ctrl = transfer::AdaptiveController::new(1, 64, now);
    // Ramp up route limit so a throttle wave halves from > 1.
    for _ in 0..12 {
        now += Duration::from_millis(50);
        ctrl.on_success(0, 1024 * 1024, Duration::from_millis(50), now);
    }
    let pre_limit = ctrl.route_limit(0);
    assert!(pre_limit >= 4);
    let epoch = ctrl.route_epoch(0);

    // Four concurrent requests from the same wave all receive HTTP 429.
    let first_counts = ctrl.on_error(0, epoch, true, 1, now);
    assert!(!first_counts, "first throttle should back off, not disable");
    let halved = ctrl.route_limit(0);
    assert!(halved < pre_limit);
    assert!(ctrl.pick_route(&[true], &[0], now).is_none());

    for _ in 0..3 {
        assert!(
            !ctrl.on_error(0, epoch, true, 1, now),
            "stale 429s from the same wave must not pile on"
        );
    }
    assert_eq!(ctrl.route_limit(0), halved);

    // After cooldown expires the route becomes pickable again.
    let later = now + Duration::from_millis(300);
    assert_eq!(ctrl.pick_route(&[true], &[0], later), Some(0));

    // Once backed off all the way to 1 stream, repeated 429s may disable the route.
    let mut cur_now = later;
    let mut disabled_count = false;
    for _ in 0..8 {
        let ep = ctrl.route_epoch(0);
        if ctrl.on_error(0, ep, true, 1, cur_now) {
            disabled_count = true;
            break;
        }
        cur_now += Duration::from_millis(300);
    }
    assert!(disabled_count, "persistent 429 at 1 stream must disable");
}

#[tokio::test]
async fn parallel_range_download_adapts_single_route_under_concurrency_429() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let payload: Arc<Vec<u8>> = Arc::new((0..(768 * 1024)).map(|i| (i * 29 % 251) as u8).collect());
    let total = payload.len() as u64;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let throttled_hits = Arc::new(AtomicUsize::new(0));
    let active_c = active.clone();
    let peak_c = peak.clone();
    let thr_c = throttled_hits.clone();
    let p_c = payload.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let active = active_c.clone();
            let peak = peak_c.clone();
            let thr = thr_c.clone();
            let payload = p_c.clone();
            tokio::spawn(async move {
                let mut req = Vec::new();
                let mut buf = [0u8; 2048];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    req.extend_from_slice(&buf[..n]);
                }
                let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(cur, Ordering::SeqCst);
                struct Guard(Arc<AtomicUsize>);
                impl Drop for Guard {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::SeqCst);
                    }
                }
                let _guard = Guard(active);
                if cur > 2 {
                    thr.fetch_add(1, Ordering::SeqCst);
                    let resp = "HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = s.write_all(resp.as_bytes()).await;
                    return;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
                let text = String::from_utf8_lossy(&req);
                if let Some(line) = text
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("range:"))
                    && let Some(spec) = line.split("bytes=").nth(1)
                    && let Some((a, b)) = spec.trim().split_once('-')
                    && let (Ok(start), Ok(end)) = (a.parse::<usize>(), b.parse::<usize>())
                {
                    let slice = &payload[start..=end];
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        slice.len()
                    );
                    let _ = s.write_all(head.as_bytes()).await;
                    let _ = s.write_all(slice).await;
                }
            });
        }
    });

    let cache = tempfile::tempdir().unwrap();
    let path = cache.path().join("adaptive_429.part");
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(&path)
        .await
        .unwrap();
    let validator = cache.path().join("adaptive_429.etag");
    let mut offset = 0u64;
    let (done, err) = transfer::download_parallel(
        &client(),
        &[url],
        &validator,
        &mut file,
        &mut offset,
        total,
        &CancellationToken::new(),
        &|_, _| {},
        64 * 1024,
    )
    .await
    .unwrap();
    assert!(done, "adaptive backoff should complete download: {err:?}");
    assert_eq!(offset, total);
    assert!(
        throttled_hits.load(Ordering::SeqCst) >= 1,
        "test server should have exercised 429 backoff path"
    );
    assert_eq!(std::fs::read(&path).unwrap(), *payload);
}
