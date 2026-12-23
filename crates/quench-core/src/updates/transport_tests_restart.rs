//! Independent reopen/retry checks through the same transport paths used by the desktop.
use super::*;

#[tokio::test]
async fn paused_cache_restores_a_real_range_and_complete_bytes_without_downloading_twice() {
    let (url, requests, server)=server(vec![
        (0,raw("200 OK\r\nContent-Length: 10\r\nETag: \"v1\"",b"0123")),
        (0,raw("206 Partial Content\r\nContent-Range: bytes 4-9/10\r\nContent-Length: 6\r\nETag: \"v1\"",b"456789")),
    ]).await;
    let temp = tempfile::tempdir().unwrap();
    let target = asset(&url);
    let first = CancellationToken::new();
    assert!(
        download_with_progress(&client(), &target, temp.path(), &first, &|n, _| if n == 4 {
            first.cancel()
        })
        .await
        .is_err()
    );
    let restarted = client();
    assert_eq!(
        inspect_with_client(&restarted, &target, temp.path())
            .await
            .unwrap(),
        CachedDownload::Partial { received: 4 }
    );
    let pkg = download_with_progress(
        &restarted,
        &target,
        temp.path(),
        &CancellationToken::new(),
        &|_, _| {},
    )
    .await
    .unwrap();
    server.await.unwrap(); // listening socket has closed; no package request can now succeed
    let captured = requests.lock().unwrap().clone();
    assert_eq!(captured.len(), 2);
    assert!(captured[1].contains("range: bytes=4-") && captured[1].contains("if-range: \"v1\""));
    assert_eq!(std::fs::read(&pkg.file_path).unwrap(), DATA);
    assert!(
        matches!(inspect_with_client(&client(),&target,temp.path()).await.unwrap(),CachedDownload::Verified{package,retry_install:false} if package==pkg)
    );
    let reopened = download_with_progress(
        &client(),
        &target,
        temp.path(),
        &CancellationToken::new(),
        &|_, _| {},
    )
    .await
    .unwrap();
    assert_eq!(reopened, pkg);
    std::fs::write(&pkg.file_path, b"012345678X").unwrap();
    assert!(!matches!(
        inspect_with_client(&client(), &target, temp.path())
            .await
            .unwrap(),
        CachedDownload::Verified { .. }
    ));
}

#[tokio::test]
async fn changed_etag_on_206_is_never_accepted_even_when_bytes_would_match() {
    let (url,requests,server)=server(vec![
        (0,raw("200 OK\r\nContent-Length: 10\r\nETag: \"v1\"",b"0123")),
        (0,raw("206 Partial Content\r\nContent-Range: bytes 4-9/10\r\nContent-Length: 6\r\nETag: \"v2\"",b"456789")),
        (0,raw("200 OK\r\nContent-Length: 10\r\nETag: \"v2\"",DATA)),
    ]).await;
    let temp = tempfile::tempdir().unwrap();
    let target = asset(&url);
    let cancel = CancellationToken::new();
    assert!(
        download_with_progress(
            &client(),
            &target,
            temp.path(),
            &cancel,
            &|n, _| if n == 4 {
                cancel.cancel()
            }
        )
        .await
        .is_err()
    );
    let pkg = download_with_progress(
        &client(),
        &target,
        temp.path(),
        &CancellationToken::new(),
        &|_, _| {},
    )
    .await
    .unwrap();
    server.await.unwrap();
    let reqs = requests.lock().unwrap();
    assert_eq!(reqs.len(), 3);
    assert!(reqs[1].contains("if-range: \"v1\""));
    assert!(
        !reqs[2].contains("\r\nrange: "),
        "a changed entity must restart in full"
    );
    assert_eq!(std::fs::read(pkg.file_path).unwrap(), DATA);
}
#[tokio::test]
async fn malformed_resume_range_does_not_make_a_ready_update() {
    let (url, _, server) = server(vec![
        (0, raw("200 OK\r\nContent-Length: 10", b"0123")),
        (
            0,
            raw(
                "206 Partial Content\r\nContent-Range: bytes 3-8/10\r\nContent-Length: 6",
                b"456789",
            ),
        ),
    ])
    .await;
    let temp = tempfile::tempdir().unwrap();
    let target = asset(&url);
    let cancel = CancellationToken::new();
    assert!(
        download_with_progress(
            &client(),
            &target,
            temp.path(),
            &cancel,
            &|n, _| if n == 4 {
                cancel.cancel()
            }
        )
        .await
        .is_err()
    );
    assert!(
        download_with_progress(
            &client(),
            &target,
            temp.path(),
            &CancellationToken::new(),
            &|_, _| {}
        )
        .await
        .is_err()
    );
    server.await.unwrap();
    assert!(!temp.path().join(&target.name).exists());
}
#[tokio::test]
async fn cached_manifest_must_match_fresh_release_metadata_before_reuse() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("test.zip"), DATA).unwrap();
    let original = format!("{}  test.zip\n", hex::encode(Sha256::digest(DATA)));
    let mismatch = format!("{}  test.zip\n", "11".repeat(32));
    let (url, _, server) = server(vec![
        (0, ok(mismatch.as_bytes())),
        (0, ok(mismatch.as_bytes())),
    ])
    .await;
    let mut target = asset("http://127.0.0.1:1");
    target.checksum = ChecksumSource::Manifest {
        url,
        size_bytes: original.len() as u64,
        github_digest: Some(format!(
            "sha256:{}",
            hex::encode(Sha256::digest(original.as_bytes()))
        )),
    };
    // A hash written into the update cache is not an authority for installation.
    std::fs::write(tmp.path().join("SHA256SUMS.txt"), original).unwrap();
    assert!(
        inspect_with_client(&client(), &target, tmp.path())
            .await
            .is_err()
    );
    server.await.unwrap();
}

#[tokio::test]
async fn invalid_full_part_does_not_hide_a_recoverable_prefix_after_restart() {
    let (url, requests, server) = server(vec![(
        0,
        raw(
            "206 Partial Content\r\nContent-Range: bytes 4-9/10\r\nContent-Length: 6",
            b"456789",
        ),
    )])
    .await;
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let target = asset(&url);
    let digest = hex::encode(Sha256::digest(DATA));
    let corrupt = dir.join(format!(".quench-{digest}-interrupted.part"));
    std::fs::write(&corrupt, b"123456789X").unwrap();
    assert_eq!(
        inspect_with_client(&client(), &target, dir).await.unwrap(),
        CachedDownload::Missing,
    );
    let valid_prefix = dir.join(format!(".quench-{digest}-pause.saved"));
    std::fs::write(&valid_prefix, b"0123").unwrap();
    assert_eq!(
        inspect_with_client(&client(), &target, dir).await.unwrap(),
        CachedDownload::Partial { received: 4 },
    );
    let package = download_with_progress(
        &client(),
        &target,
        dir,
        &CancellationToken::new(),
        &|_, _| {},
    )
    .await
    .unwrap();
    server.await.unwrap();
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("range: bytes=4-"));
    assert_eq!(std::fs::read(package.file_path).unwrap(), DATA);
    // A .part may still belong to a live writer: inspection/recovery must be read-only.
    assert!(corrupt.is_file());
}

#[tokio::test]
async fn failed_install_reuses_verified_package_offline_until_matching_version_starts() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // There is no listening endpoint: a package request would fail the retry.
    let mut target = asset("http://127.0.0.1:1");
    target.name = "quench-v2.0.0-windows-x86_64-setup.exe".into();
    let pkg = DownloadedUpdate {
        file_path: dir.join(&target.name),
        sha256: hex::encode(Sha256::digest(DATA)),
        bytes: DATA.len() as u64,
    };
    std::fs::write(&pkg.file_path, DATA).unwrap();
    let exe = std::env::current_exe().unwrap();
    cache::record(dir, &pkg, &exe).unwrap();
    assert!(!confirm_installed_update(dir, "1.9.0", &exe).unwrap());
    assert_eq!(
        inspect_with_client(&client(), &target, dir).await.unwrap(),
        CachedDownload::Verified {
            package: pkg.clone(),
            retry_install: true
        },
    );
    assert_eq!(
        download_with_progress(
            &client(),
            &target,
            dir,
            &CancellationToken::new(),
            &|_, _| {}
        )
        .await
        .unwrap(),
        pkg,
    );
    assert!(confirm_installed_update(dir, "2.0.0", &exe).unwrap());
    assert_eq!(
        inspect_with_client(&client(), &target, dir).await.unwrap(),
        CachedDownload::Missing,
    );
}
