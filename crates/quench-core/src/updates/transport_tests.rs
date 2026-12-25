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
    assert_eq!(routes::sources(src.as_str()).len(), 3);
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
