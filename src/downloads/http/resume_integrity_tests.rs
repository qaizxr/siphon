use super::*;

fn deterministic_bytes(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| ((i.wrapping_mul(17) ^ (i >> 5) ^ (i >> 11)) & 0xFF) as u8)
        .collect()
}

fn same_size_changed_unsampled(old: &[u8]) -> Vec<u8> {
    // Change a byte in the middle of chunk 0, outside the 256-byte head/tail
    // samples but still inside the already completed range.
    let offset = 4096usize;
    let mut changed = old.to_vec();
    changed[offset] ^= 0xFF;
    assert_ne!(changed[offset], old[offset]);
    changed
}

#[tokio::test]
async fn replacement_url_rejects_same_size_changed_unsampled_bytes() {
    let total = CHUNK_SIZE as usize + 16;
    let old = deterministic_bytes(total);
    let changed = same_size_changed_unsampled(&old);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    for new_etag in [Some("\"v1\""), Some("\"v2\""), None] {
        let dir = tempfile::tempdir().unwrap();
        let (manager, partial, state_path) = setup_partial_manager(&dir, &old, Some("\"v1\""));
        let original_url = manager.get("abc").unwrap().url;
        let original_state = fs::read(&state_path).unwrap();
        let (url, server) = spawn_range_server(changed.clone(), new_etag, true).await;

        let result = manager
            .prepare_url_update("abc", &url, Some(vec![client.clone()]))
            .await;
        let err = match result {
            Ok(_) => {
                panic!("same-size changed content in an unsampled range must be rejected")
            }
            Err(err) => err,
        };
        assert!(err.contains("different content"), "{err}");
        let item = manager.get("abc").unwrap();
        assert_eq!(item.url, original_url);
        assert_eq!(item.status, DownloadStatus::Paused);
        assert_eq!(fs::read(&state_path).unwrap(), original_state);
        assert_eq!(fs::read(&partial).unwrap(), old[..CHUNK_SIZE as usize]);
        server.abort();
    }
}

#[tokio::test]
async fn untagged_resume_ignores_same_size_changed_unsampled_bytes() {
    check_resume(None, None).await;
}

#[tokio::test]
async fn changed_validator_rechecks_unsampled_bytes() {
    check_resume(Some(r#""old""#), Some(r#""new""#)).await;
}

async fn check_resume(saved: Option<&str>, current: Option<&'static str>) {
    let total = CHUNK_SIZE as usize + 16;
    let old = deterministic_bytes(total);
    let changed = same_size_changed_unsampled(&old);
    let dir = tempfile::tempdir().unwrap();
    let (manager, partial, state_path) = setup_partial_manager(&dir, &old, saved);
    let (url, server) = spawn_range_server(changed.clone(), current, true).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let (_tx, mut rx) = watch::channel(StopKind::Running);
    download_segmented(
        &manager,
        "abc",
        &[client],
        &url,
        &partial,
        &state_path,
        current,
        total as u64,
        &mut rx,
    )
    .await
    .unwrap();
    assert!(
        fs::read(&partial).unwrap() == changed,
        "resume mixed old bytes with the new source"
    );
    server.abort();
}

#[tokio::test]
async fn verification_rejects_etag_change_without_discarding_progress() {
    let old = deterministic_bytes(CHUNK_SIZE as usize + 16);
    let dir = tempfile::tempdir().unwrap();
    let (manager, partial, state_path) = setup_partial_manager(&dir, &old, None);
    let original_state = fs::read(&state_path).unwrap();
    let (url, server) = spawn_range_server(old.clone(), Some(r#""changed""#), true).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let (_tx, mut rx) = watch::channel(StopKind::Running);
    let err = download_segmented(
        &manager,
        "abc",
        &[client],
        &url,
        &partial,
        &state_path,
        Some(r#""probed""#),
        old.len() as u64,
        &mut rx,
    )
    .await
    .unwrap_err();
    assert!(err.contains("changed during verification"), "{err}");
    assert_eq!(fs::read(&state_path).unwrap(), original_state);
    assert!(fs::read(&partial).unwrap() == old[..CHUNK_SIZE as usize]);
    server.abort();
}

#[test]
fn url_origin_normalizes_case_default_ports_and_ipv6() {
    assert_eq!(
        url_origin("HTTPS://Example.COM:443/path?token=old"),
        Some("https://example.com".to_string())
    );
    assert_eq!(
        url_origin("https://example.com/other?token=new"),
        Some("https://example.com".to_string())
    );
    assert_eq!(
        url_origin("http://example.com:80/a"),
        url_origin("http://EXAMPLE.com/b")
    );
    assert_ne!(
        url_origin("https://example.com:8443/a"),
        url_origin("https://example.com/a")
    );
    assert_ne!(
        url_origin("http://example.com/a"),
        url_origin("https://example.com/a")
    );
    assert_ne!(
        url_origin("http://127.0.0.1:8080/a"),
        url_origin("http://127.0.0.1:8081/a")
    );
    assert_eq!(
        url_origin("http://[::1]:8080/a"),
        url_origin("http://[0:0:0:0:0:0:0:1]:8080/b")
    );
    assert_eq!(url_origin("ftp://example.com/file"), None);
    assert_eq!(url_origin("not-a-url"), None);
}

#[test]
fn build_verification_ranges_full_for_small_and_bounded_for_large_saved_payloads() {
    // Small payload (<= 1 MiB): full verification, coalesced into one contiguous span.
    let small_completed = HashSet::from([0u64, 1]);
    let small_ranges = build_verification_ranges(&small_completed, 512 * 1024, 256 * 1024).unwrap();
    assert_eq!(small_ranges, vec![(0, 512 * 1024 - 1)]);

    // Simulated 50 GiB download with 40 GiB saved (20,480 chunks of 2 MiB):
    // must stay strictly within the 384 KiB budget and cover head, tail, and interior.
    let total_50gib = 50u64 * 1024 * 1024 * 1024;
    let saved_chunks_40gib = 20_480u64;
    let completed_40gib: HashSet<u64> = (0..saved_chunks_40gib).collect();
    let ranges = build_verification_ranges(&completed_40gib, total_50gib, CHUNK_SIZE).unwrap();
    let total_sampled_bytes: u64 = ranges.iter().map(|(s, e)| e - s + 1).sum();
    assert_eq!(ranges.len(), MAX_SAMPLE_POINTS);
    assert_eq!(
        total_sampled_bytes,
        (MAX_SAMPLE_POINTS as u64) * SAMPLE_BLOCK_BYTES
    );
    assert_eq!(ranges.first().unwrap().0, 0);
    assert_eq!(
        ranges.last().unwrap().1,
        saved_chunks_40gib * CHUNK_SIZE - 1
    );

    // Non-contiguous saved chunks (0, 5, 1000): must stay bounded and never
    // request any byte outside the completed chunks.
    let sparse = HashSet::from([0u64, 5, 1000]);
    let sparse_ranges = build_verification_ranges(&sparse, total_50gib, CHUNK_SIZE).unwrap();
    let sparse_bytes: u64 = sparse_ranges.iter().map(|(s, e)| e - s + 1).sum();
    assert!(sparse_bytes <= (MAX_SAMPLE_POINTS as u64) * SAMPLE_BLOCK_BYTES);
    assert_eq!(sparse_ranges.first().unwrap().0, 0);
    assert_eq!(sparse_ranges.last().unwrap().1, 1001 * CHUNK_SIZE - 1);
    for (s, e) in sparse_ranges {
        let start_chunk = s / CHUNK_SIZE;
        let end_chunk = e / CHUNK_SIZE;
        assert!(sparse.contains(&start_chunk), "unsaved chunk {start_chunk}");
        assert!(sparse.contains(&end_chunk), "unsaved chunk {end_chunk}");
    }
}

async fn spawn_counting_range_server(
    data: Vec<u8>,
    etag: Option<&'static str>,
) -> (
    String,
    Arc<Mutex<Vec<(usize, usize)>>>,
    tokio::task::JoinHandle<()>,
) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/file", listener.local_addr().unwrap());
    let recorded_ranges: Arc<Mutex<Vec<(usize, usize)>>> = Arc::new(Mutex::new(Vec::new()));
    let ranges_clone = recorded_ranges.clone();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let data = data.clone();
            let recorded = ranges_clone.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    match stream.read_line(&mut headers).await {
                        Ok(0) | Err(_) => return,
                        Ok(_) => {}
                    }
                }
                let etag_hdr = etag.map(|t| format!("ETag: {t}\r\n")).unwrap_or_default();
                let range_header = headers.lines().find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("range")
                        .then(|| v.trim().to_string())
                });
                if let Some(range) = range_header
                    && let Some(spec) = range.strip_prefix("bytes=")
                    && let Some((s, e)) = spec.split_once('-')
                    && let (Ok(start), Ok(end)) = (s.parse::<usize>(), e.parse::<usize>())
                    && start <= end
                    && end < data.len()
                {
                    recorded.lock().unwrap().push((start, end));
                    let body = &data[start..=end];
                    let resp = format!(
                        "HTTP/1.1 206 Partial Content\r\n{etag_hdr}Content-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        data.len(),
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.write_all(body).await;
                }
            });
        }
    });
    (url, recorded_ranges, handle)
}

fn setup_multi_chunk_partial_manager(
    dir: &tempfile::TempDir,
    payload: &[u8],
    completed_chunks: &[u64],
    etag: Option<&str>,
    url: &str,
    origin: Option<&str>,
) -> (DownloadManager, std::path::PathBuf, std::path::PathBuf) {
    let (partial, state) = partial_paths(dir.path(), "abc");
    let max_chunk = completed_chunks.iter().copied().max().unwrap_or(0);
    let written_len = ((max_chunk + 1) * CHUNK_SIZE).min(payload.len() as u64) as usize;
    fs::write(&partial, &payload[..written_len]).unwrap();
    write_resume_state(
        &state,
        &ResumeState {
            etag: etag.map(str::to_owned),
            origin: origin.map(str::to_owned),
            verified_untagged: etag.is_none(),
            total: payload.len() as u64,
            chunk_size: CHUNK_SIZE,
            completed: completed_chunks.to_vec(),
        },
    )
    .unwrap();
    let mut item = test_download(dir);
    item.url = url.to_string();
    item.status = DownloadStatus::Paused;
    item.total_bytes = payload.len() as u64;
    item.downloaded_bytes = completed_chunks
        .iter()
        .map(|&idx| chunk_len(idx, payload.len() as u64, CHUNK_SIZE))
        .sum();
    item.filename = "archive.bin".into();
    let recovery = Recovery::create(dir.path(), &item).unwrap();
    let manager = DownloadManager::default();
    manager
        .tasks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            item.id.clone(),
            DownloadTask {
                recovery: Some(recovery),
                worker: Arc::default(),
                publishing: false,
                published: None,
                item,
                stop_tx: watch::channel(StopKind::Pause).0,
            },
        );
    (manager, partial, state)
}

#[tokio::test]
async fn same_origin_matching_strong_etag_replacement_skips_byte_verification() {
    let total = 4 * CHUNK_SIZE as usize + 32;
    let payload = deterministic_bytes(total);
    let (base_url, recorded, server) =
        spawn_counting_range_server(payload.clone(), Some("\"v1\"")).await;
    let old_url = format!("{base_url}?token=expired");
    let new_url = format!("{base_url}?token=refreshed");

    let dir = tempfile::tempdir().unwrap();
    let (manager, partial, state_path) = setup_multi_chunk_partial_manager(
        &dir,
        &payload,
        &[0, 1, 2, 3],
        Some("\"v1\""),
        &old_url,
        None,
    );
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    let mut prepared = manager
        .prepare_url_update("abc", &new_url, Some(vec![client.clone()]))
        .await
        .unwrap();
    assert_eq!(prepared.item.url, new_url);

    // Only the single 1-byte probe (bytes=0-0) should have been requested — zero
    // verification range requests for the 8 MiB of already-saved chunks.
    let requests = recorded.lock().unwrap().clone();
    assert_eq!(
        requests,
        vec![(0, 0)],
        "expected only bytes=0-0 probe, got {requests:?}"
    );

    // Resuming finishes only the missing tail chunk (chunk 4).
    recorded.lock().unwrap().clear();
    download_segmented(
        &manager,
        "abc",
        std::slice::from_ref(&client),
        &new_url,
        &partial,
        &state_path,
        Some("\"v1\""),
        total as u64,
        &mut prepared.stop_rx,
    )
    .await
    .unwrap();
    assert_eq!(
        *recorded.lock().unwrap(),
        vec![(4 * CHUNK_SIZE as usize, total - 1)]
    );
    assert_eq!(fs::read(&partial).unwrap(), payload);
    server.abort();
}

#[tokio::test]
async fn cross_origin_and_untagged_verification_uses_bounded_sampling() {
    let total = 6 * CHUNK_SIZE as usize + 64; // 12 MiB + 64 bytes
    let payload = deterministic_bytes(total);
    let (url, recorded, server) =
        spawn_counting_range_server(payload.clone(), Some("\"v1\"")).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. Cross-origin link replacement with matching ETag: must verify via bounded
    // sampling (at most 384 KiB), NOT re-download all 12 MiB.
    let dir = tempfile::tempdir().unwrap();
    let (manager, _partial, _state_path) = setup_multi_chunk_partial_manager(
        &dir,
        &payload,
        &[0, 1, 2, 3, 4, 5],
        Some("\"v1\""),
        "https://other-mirror.example.org/archive.bin",
        Some("https://other-mirror.example.org"),
    );
    manager
        .prepare_url_update("abc", &url, Some(vec![client.clone()]))
        .await
        .unwrap();
    let verify_ranges: Vec<(usize, usize)> = recorded
        .lock()
        .unwrap()
        .iter()
        .copied()
        .filter(|&(s, e)| !(s == 0 && e == 0))
        .collect();
    let verify_bytes: u64 = verify_ranges.iter().map(|&(s, e)| (e - s + 1) as u64).sum();
    assert!(!verify_ranges.is_empty());
    assert!(
        verify_bytes <= (MAX_SAMPLE_POINTS as u64) * SAMPLE_BLOCK_BYTES,
        "expected bounded verification <= 384 KiB, got {verify_bytes} bytes"
    );
    assert!(verify_bytes < 6 * CHUNK_SIZE);
    server.abort();

    // 2. Untagged resume on 12 MiB saved data: bounded sampling + fetches only tail.
    let (untagged_url, untagged_recorded, untagged_server) =
        spawn_counting_range_server(payload.clone(), None).await;
    let dir2 = tempfile::tempdir().unwrap();
    let (manager2, partial2, state2) = setup_multi_chunk_partial_manager(
        &dir2,
        &payload,
        &[0, 1, 2, 3, 4, 5],
        None,
        &untagged_url,
        None,
    );
    let (_tx, mut rx) = watch::channel(StopKind::Running);
    download_segmented(
        &manager2,
        "abc",
        std::slice::from_ref(&client),
        &untagged_url,
        &partial2,
        &state2,
        None,
        total as u64,
        &mut rx,
    )
    .await
    .unwrap();
    assert_eq!(fs::read(&partial2).unwrap(), payload);
    let total_downloaded_during_resume: u64 = untagged_recorded
        .lock()
        .unwrap()
        .iter()
        .map(|&(s, e)| (e - s + 1) as u64)
        .sum();
    // Bounded verification (<= 384 KiB) + 64-byte missing tail.
    assert!(
        total_downloaded_during_resume <= (MAX_SAMPLE_POINTS as u64) * SAMPLE_BLOCK_BYTES + 64,
        "expected bounded resume traffic, got {total_downloaded_during_resume} bytes"
    );
    untagged_server.abort();
}

#[tokio::test]
async fn redirect_to_different_origin_does_not_skip_verification() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let total = CHUNK_SIZE as usize + 16;
    let old = deterministic_bytes(total);
    let mut wrong = old.clone();
    wrong[CHUNK_SIZE as usize - 1] ^= 0xFF;

    // Target server on a DIFFERENT port (different origin) serving wrong bytes
    // with the same strong ETag "v1".
    let (target_url, target_server) = spawn_range_server(wrong, Some("\"v1\""), true).await;

    // Redirector on its own origin: old_url uses this origin, and new_url uses
    // this same origin but 302-redirects to target_url (different origin).
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redirector_base = format!("http://{}", listener.local_addr().unwrap());
    let redirect_target = target_url.clone();
    let redirector = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let loc = redirect_target.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    if stream.read_line(&mut headers).await.unwrap_or(0) == 0 {
                        return;
                    }
                }
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    let old_url = format!("{redirector_base}/dl?old=1");
    let new_url = format!("{redirector_base}/dl?new=2");
    let dir = tempfile::tempdir().unwrap();
    let (manager, partial, state_path) = setup_multi_chunk_partial_manager(
        &dir,
        &old,
        &[0],
        Some("\"v1\""),
        &old_url,
        url_origin(&old_url).as_deref(),
    );
    let original_state = fs::read(&state_path).unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    let err = manager
        .prepare_url_update("abc", &new_url, Some(vec![client]))
        .await
        .err()
        .expect("redirect to different origin with wrong bytes must be rejected");
    assert!(err.contains("different content"), "{err}");
    assert_eq!(manager.get("abc").unwrap().url, old_url);
    assert_eq!(fs::read(&state_path).unwrap(), original_state);
    assert_eq!(fs::read(&partial).unwrap(), old[..CHUNK_SIZE as usize]);

    redirector.abort();
    target_server.abort();
}

#[tokio::test]
async fn transient_verification_error_preserves_saved_progress() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let total = CHUNK_SIZE as usize + 16;
    let payload = deterministic_bytes(total);

    // Server answers bytes=0-0 probes with 206, but returns 503 on any other range.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/flaky", listener.local_addr().unwrap());
    let server_payload = payload.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let data = server_payload.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    if stream.read_line(&mut headers).await.unwrap_or(0) == 0 {
                        return;
                    }
                }
                let is_probe = headers.lines().any(|line| {
                    line.split_once(':').is_some_and(|(k, v)| {
                        k.eq_ignore_ascii_case("range") && v.trim() == "bytes=0-0"
                    })
                });
                if is_probe {
                    let resp = format!(
                        "HTTP/1.1 206 Partial Content\r\nETag: \"v2\"\r\nContent-Range: bytes 0-0/{}\r\nContent-Length: 1\r\nConnection: close\r\n\r\n",
                        data.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.write_all(&data[..1]).await;
                } else {
                    let _ = stream
                        .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                }
            });
        }
    });

    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. Link replacement transient error preserves URL, state, and .part file.
    let dir = tempfile::tempdir().unwrap();
    let (manager, partial, state_path) = setup_partial_manager(&dir, &payload, Some("\"v1\""));
    let original_url = manager.get("abc").unwrap().url;
    let original_state = fs::read(&state_path).unwrap();
    let err = manager
        .prepare_url_update("abc", &url, Some(vec![client.clone()]))
        .await
        .err()
        .expect("503 during verification should fail");
    assert!(err.contains("503"), "{err}");
    assert_eq!(manager.get("abc").unwrap().url, original_url);
    assert_eq!(fs::read(&state_path).unwrap(), original_state);
    assert_eq!(fs::read(&partial).unwrap(), payload[..CHUNK_SIZE as usize]);

    // 2. Untagged resume transient error preserves saved progress (does not truncate .part).
    let dir2 = tempfile::tempdir().unwrap();
    let (manager2, partial2, state2) = setup_partial_manager(&dir2, &payload, None);
    let original_state2 = fs::read(&state2).unwrap();
    let (_tx, mut rx) = watch::channel(StopKind::Running);
    let err2 = download_segmented(
        &manager2,
        "abc",
        &[client],
        &url,
        &partial2,
        &state2,
        None,
        total as u64,
        &mut rx,
    )
    .await
    .unwrap_err();
    assert!(err2.contains("503"), "{err2}");
    assert_eq!(fs::read(&state2).unwrap(), original_state2);
    assert_eq!(fs::read(&partial2).unwrap(), payload[..CHUNK_SIZE as usize]);

    server.abort();
}
