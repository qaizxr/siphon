use super::*;
use crate::downloads::checkpoint::{
    ResumeState, read_resume_state, save_checkpoint, valid_completed_chunks, write_resume_state,
};
use crate::downloads::{
    DownloadItem, DownloadStatus, DownloadTask, Recovery, apply_publish_result,
    files::tests::write_test_zip, legacy_partial_paths, partial_paths, publish_file,
    resolve_partial_paths, sanitize_filename,
};
use std::io::Write;
#[tokio::test]
async fn segmented_resume_fetches_only_missing_ranges() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data.part");
    let state = dir.path().join("state.json");
    let total = CHUNK_SIZE + 4;
    let file = File::create(&path).unwrap();
    file.set_len(CHUNK_SIZE).unwrap();
    let mut saved = 0;
    let tag = Some("\"v1\"");
    save_checkpoint(
        &file,
        &state,
        tag,
        false,
        total,
        &Mutex::new(HashSet::from([0])),
        &mut saved,
    );
    assert_eq!(saved, 1);
    drop(file);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/file", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert!(stream.read_line(&mut headers).await.unwrap() > 0);
        }
        assert!(
            headers
                .to_lowercase()
                .contains("range: bytes=2097152-2097155")
        );
        assert!(headers.to_lowercase().contains("if-range: \"v1\""));
        stream.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2097152-2097155/2097156\r\nContent-Length: 4\r\n\r\ntail").await.unwrap();
    });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let (_tx, mut rx) = watch::channel(StopKind::Running);
    let manager = DownloadManager::default();
    tokio::time::timeout(Duration::from_secs(10), async {
        download_segmented(
            &manager,
            "test",
            &[client],
            &url,
            &path,
            &state,
            tag,
            total,
            &mut rx,
        )
        .await
        .unwrap();
        server.await.unwrap();
    })
    .await
    .unwrap();
    assert_eq!(&fs::read(path).unwrap()[CHUNK_SIZE as usize..], b"tail");
    let state: ResumeState = serde_json::from_slice(&fs::read(state).unwrap()).unwrap();
    assert_eq!(state.completed.len(), 2);
}

#[tokio::test]
async fn only_matching_etags_reuse_saved_ranges() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data.part");
    let state = dir.path().join("state.json");
    let (_tx, mut rx) = watch::channel(StopKind::Running);
    let manager = DownloadManager::default();
    for (tag, reuse) in [
        (Some("\"old\""), true),
        (Some("\"new\""), false),
        (None, false),
    ] {
        fs::write(&path, b"data").unwrap();
        fs::write(
            &state,
            serde_json::to_vec(&ResumeState {
                etag: Some("\"old\"".into()),
                verified_untagged: false,
                total: 4,
                chunk_size: CHUNK_SIZE,
                completed: vec![0],
            })
            .unwrap(),
        )
        .unwrap();
        // Without workers, only a fully reusable checkpoint can finish.
        let result =
            download_segmented(&manager, "test", &[], "", &path, &state, tag, 4, &mut rx).await;
        assert_eq!(result.is_ok(), reuse);
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            if reuse { 4 } else { 0 }
        );
    }
}

fn test_download(dir: &tempfile::TempDir) -> DownloadItem {
    DownloadItem {
        id: "abc".into(),
        url: "https://example.org/file".into(),
        directory: dir.path().to_string_lossy().into_owned(),
        filename: "file".into(),
        dest_path: None,
        total_bytes: 10,
        downloaded_bytes: 0,
        speed_bps: 0,
        status: DownloadStatus::Downloading,
        error: None,
        extracted_to: None,
        created_at: 1,
        merge: false,
        extract_zip: false,
        media: None,
    }
}

#[tokio::test]
async fn manual_extraction_survives_polling_and_duplicate_requests() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("files.zip");
    write_test_zip(&archive, &["file"]);
    let mut item = test_download(&dir);
    item.status = DownloadStatus::Completed;
    item.dest_path = Some(archive.to_string_lossy().into_owned());
    item.error = Some("Previous extraction failed".into());
    let manager = DownloadManager::default();
    manager
        .tasks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            item.id.clone(),
            DownloadTask {
                item,
                recovery: None,
                worker: Arc::default(),
                publishing: false,
                stop_tx: watch::channel(StopKind::Running).0,
            },
        );
    let (a, b) = tokio::join!(manager.extract("abc"), manager.extract("abc"));
    let path = a.unwrap();
    assert_eq!(path, b.unwrap());
    let refreshed = manager.list();
    assert_eq!(refreshed[0].extracted_to.as_ref(), Some(&path));
    assert!(refreshed[0].error.is_none());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[tokio::test]
async fn recovery_excludes_active_instances_and_supports_removal() {
    let dir = tempfile::tempdir().unwrap();
    let item = test_download(&dir);
    let partial = dir.path().join(".siphon-abc.part");
    fs::write(&partial, b"data").unwrap();
    let record = Recovery::create(dir.path(), &item).unwrap();
    assert!(DownloadManager::restore(dir.path()).list().is_empty());
    drop(record);
    let manager = DownloadManager::restore(dir.path());
    assert_eq!(manager.list()[0].status, DownloadStatus::Paused);
    manager.cancel("abc").unwrap();
    assert_eq!(manager.list()[0].status, DownloadStatus::Cancelled);
    // Removing from the list keeps the partial file while forgetting recovery.
    manager.remove("abc", false).await.unwrap();
    assert!(partial.exists());
    assert!(!dir.path().join("abc.json").exists());

    // Removing with delete_file removes both partial files and recovery,
    // and keeps the task as Failed if cleanup cannot finish.
    let _record = Recovery::create(dir.path(), &item).unwrap();
    drop(_record);
    let manager = DownloadManager::restore(dir.path());
    manager.cancel("abc").unwrap();
    let blocked = dir.path().join(".siphon-abc.state.json");
    fs::create_dir(&blocked).unwrap();
    assert!(manager.remove("abc", true).await.is_err());
    assert_eq!(manager.list()[0].status, DownloadStatus::Failed);
    fs::remove_dir(blocked).unwrap();
    manager.remove("abc", true).await.unwrap();
    assert!(!partial.exists());
    assert!(!dir.path().join("abc.json").exists());
}

#[tokio::test]
async fn removing_completed_download_can_keep_or_delete_files() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("download.bin");
    let extracted = dir.path().join("download");
    fs::write(&file, b"data").unwrap();
    fs::create_dir(&extracted).unwrap();
    fs::write(extracted.join("part.txt"), b"part").unwrap();

    let make_manager = || {
        let mut item = test_download(&dir);
        item.status = DownloadStatus::Completed;
        item.dest_path = Some(file.to_string_lossy().into_owned());
        item.extracted_to = Some(extracted.to_string_lossy().into_owned());
        let manager = DownloadManager::default();
        manager
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                item.id.clone(),
                DownloadTask {
                    item,
                    recovery: None,
                    worker: Arc::default(),
                    publishing: false,
                    stop_tx: watch::channel(StopKind::Running).0,
                },
            );
        manager
    };

    let manager = make_manager();
    manager.remove("abc", false).await.unwrap();
    assert!(file.exists());
    assert!(extracted.exists());

    let manager = make_manager();
    manager.remove("abc", true).await.unwrap();
    assert!(!file.exists());
    assert!(!extracted.exists());
}

#[tokio::test]
async fn skipped_download_clears_dest_path_so_remove_preserves_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    let existing = dir.path().join("existing.bin");
    fs::write(&existing, b"keep-me").unwrap();
    let mut item = test_download(&dir);
    apply_publish_result(
        &mut item,
        &existing,
        "existing.bin",
        7,
        true,
        None,
        Some("Skipped \u{2014} file already exists".into()),
    );
    assert_eq!(item.status, DownloadStatus::Completed);
    assert!(item.dest_path.is_none());
    assert!(item.error.is_some());
    let manager = DownloadManager::default();
    manager
        .tasks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            item.id.clone(),
            DownloadTask {
                item,
                recovery: None,
                worker: Arc::default(),
                publishing: false,
                stop_tx: watch::channel(StopKind::Running).0,
            },
        );
    manager.remove("abc", true).await.unwrap();
    assert_eq!(fs::read(&existing).unwrap(), b"keep-me");
}

#[tokio::test]
async fn extract_rejects_incomplete_download() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("files.zip");
    write_test_zip(&archive, &["file"]);
    let mut item = test_download(&dir);
    item.status = DownloadStatus::Downloading;
    item.dest_path = Some(archive.to_string_lossy().into_owned());
    let manager = DownloadManager::default();
    manager
        .tasks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            item.id.clone(),
            DownloadTask {
                item,
                recovery: None,
                worker: Arc::default(),
                publishing: false,
                stop_tx: watch::channel(StopKind::Running).0,
            },
        );
    assert!(manager.extract("abc").await.is_err());
}

#[test]
fn concurrent_keep_both_preserves_every_file() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("item.txt");
    fs::write(&target, b"original").unwrap();
    std::thread::scope(|scope| {
        for byte in 0..8u8 {
            let target = &target;
            scope.spawn(move || {
                let mut file = tempfile::NamedTempFile::new_in(target.parent().unwrap()).unwrap();
                file.write_all(&[byte]).unwrap();
                let (path, skipped) = publish_file(
                    file.into_temp_path(),
                    target,
                    prefs::ConflictPolicy::KeepBoth,
                )
                .unwrap();
                assert!(!skipped);
                assert_eq!(fs::read(path).unwrap(), [byte]);
            });
        }
    });
    assert_eq!(fs::read(&target).unwrap(), b"original");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 9);
}

#[test]
fn skip_and_replace_respect_existing_destination() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("item");
    fs::write(&target, b"original").unwrap();
    for policy in [prefs::ConflictPolicy::Skip, prefs::ConflictPolicy::Replace] {
        let mut file = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        file.write_all(b"new").unwrap();
        let (path, skipped) = publish_file(file.into_temp_path(), &target, policy).unwrap();
        assert_eq!(skipped, policy == prefs::ConflictPolicy::Skip);
        assert_eq!(
            fs::read(path).unwrap(),
            if skipped { &b"original"[..] } else { b"new" }
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[test]
fn long_names_keep_one_extension_and_respect_utf8_boundaries() {
    let name = sanitize_filename(&format!("{}.txt", "\u{6587}\u{4ef6}".repeat(40)));
    assert!(name.len() <= 180);
    assert!(name.ends_with(".txt"));
    assert_eq!(name.matches(".txt").count(), 1);
    assert!(sanitize_filename(&format!("file.{}", "a".repeat(200))).len() <= 180);
}

#[test]
fn sanitize_filename_handles_windows_reserved_and_trailing_spaces() {
    assert_eq!(sanitize_filename("CON"), "_CON");
    assert_eq!(sanitize_filename("nul.txt"), "_nul.txt");
    assert_eq!(sanitize_filename("com1 .tar.gz"), "_com1 .tar.gz");
    assert_eq!(sanitize_filename("LPT9."), "_LPT9");
    assert_eq!(sanitize_filename("report . "), "report");
    assert_eq!(sanitize_filename("report.txt"), "report.txt");
}

#[test]
fn content_disposition_prefers_filename_star_and_ignores_case() {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::CONTENT_DISPOSITION,
        "attachment; Filename=\"fallback.bin\"; FILENAME*=UTF-8''real%20name.bin"
            .parse()
            .unwrap(),
    );
    assert_eq!(
        filename_from_headers(&headers, "https://example.org/other"),
        "real name.bin"
    );
    headers.insert(
        reqwest::header::CONTENT_DISPOSITION,
        "attachment; FILENAME=\"Only.txt\"".parse().unwrap(),
    );
    assert_eq!(
        filename_from_headers(&headers, "https://example.org/other"),
        "Only.txt"
    );
}

#[test]
fn strong_etag_requires_valid_quoted_token() {
    assert!(is_strong_etag("\"v1\""));
    assert!(!is_strong_etag("\"\""));
    assert!(!is_strong_etag("\"a\"b\""));
    assert!(!is_strong_etag("\""));
    assert!(!is_strong_etag("W/\"v1\""));
    assert!(!is_strong_etag("v1"));
}

#[test]
fn valid_completed_chunks_rejects_zero_and_mismatched_chunk_size() {
    let state = ResumeState {
        etag: Some("\"v1\"".into()),
        verified_untagged: false,
        total: CHUNK_SIZE,
        chunk_size: 1024,
        completed: vec![0],
    };
    assert!(valid_completed_chunks(&state, CHUNK_SIZE, CHUNK_SIZE, 0).is_empty());
    assert!(valid_completed_chunks(&state, CHUNK_SIZE, CHUNK_SIZE, CHUNK_SIZE).is_empty());
    assert_eq!(
        valid_completed_chunks(&state, CHUNK_SIZE, CHUNK_SIZE, 1024).len(),
        1
    );
}

#[test]
fn has_valid_saved_chunks_checks_expected_chunk_size() {
    let dir = tempfile::tempdir().unwrap();
    let partial = dir.path().join("a.part");
    let state_path = dir.path().join("a.state.json");
    fs::write(&partial, vec![0u8; CHUNK_SIZE as usize]).unwrap();
    let bad_state = ResumeState {
        etag: Some("\"v1\"".into()),
        verified_untagged: false,
        total: CHUNK_SIZE,
        chunk_size: 1024,
        completed: vec![0],
    };
    write_resume_state(&state_path, &bad_state).unwrap();
    assert!(!crate::downloads::has_valid_saved_chunks(
        &partial,
        &state_path,
        CHUNK_SIZE
    ));
    let good_state = ResumeState {
        etag: Some("\"v1\"".into()),
        verified_untagged: false,
        total: CHUNK_SIZE,
        chunk_size: CHUNK_SIZE,
        completed: vec![0],
    };
    write_resume_state(&state_path, &good_state).unwrap();
    assert!(crate::downloads::has_valid_saved_chunks(
        &partial,
        &state_path,
        CHUNK_SIZE
    ));
}

#[test]
fn validates_range_bounds_and_total() {
    let mut headers = reqwest::header::HeaderMap::new();
    for (value, expected) in [
        ("bytes 10-19/20", Some((10, 19, 20))),
        ("bytes 10-20/20", None),
        ("bytes 19-10/20", None),
        ("bytes 0-0/*", None),
        ("items 0-1/20", None),
    ] {
        headers.insert(reqwest::header::CONTENT_RANGE, value.parse().unwrap());
        assert_eq!(response_range(&headers), expected);
    }
}

#[tokio::test]
async fn downloads_chunked_body_without_content_length() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/file", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        loop {
            let mut line = String::new();
            assert!(stream.read_line(&mut line).await.unwrap() > 0);
            if line == "\r\n" {
                break;
            }
        }
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n",
            )
            .await
            .unwrap();
    });
    let path = std::env::temp_dir().join(format!("siphon-test-{}", rand::random::<u64>()));
    let (_tx, mut rx) = watch::channel(StopKind::Running);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    download_single(
        &DownloadManager::default(),
        "test",
        &[client],
        &url,
        &path,
        0,
        &mut rx,
    )
    .await
    .unwrap();
    server.await.unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"hello");
    fs::remove_file(path).unwrap();
}

async fn spawn_range_server(
    data: Vec<u8>,
    etag: Option<&'static str>,
    support_ranges: bool,
) -> (String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mirror", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let data = data.clone();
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
                if support_ranges
                    && let Some(range) = range_header
                    && let Some(spec) = range.strip_prefix("bytes=")
                    && let Some((s, e)) = spec.split_once('-')
                    && let (Ok(start), Ok(end)) = (s.parse::<usize>(), e.parse::<usize>())
                    && start <= end
                    && end < data.len()
                {
                    let body = &data[start..=end];
                    let resp = format!(
                        "HTTP/1.1 206 Partial Content\r\n{etag_hdr}Content-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        data.len(),
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.write_all(body).await;
                } else {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\n{etag_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n",
                        data.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.write_all(&data).await;
                }
            });
        }
    });
    (url, handle)
}

fn setup_partial_manager(
    dir: &tempfile::TempDir,
    initial: &[u8],
    etag: Option<&str>,
) -> (DownloadManager, std::path::PathBuf, std::path::PathBuf) {
    let (partial, state) = partial_paths(dir.path(), "abc");
    let mut content = initial[..CHUNK_SIZE as usize].to_vec();
    fs::write(&partial, &content).unwrap();
    content.clear();
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&partial)
        .unwrap();
    let mut saved = 0;
    save_checkpoint(
        &file,
        &state,
        etag,
        etag.is_none(),
        initial.len() as u64,
        &Mutex::new(HashSet::from([0])),
        &mut saved,
    );
    let mut item = test_download(dir);
    item.status = DownloadStatus::Paused;
    item.total_bytes = initial.len() as u64;
    item.downloaded_bytes = CHUNK_SIZE;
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
                item,
                stop_tx: watch::channel(StopKind::Pause).0,
            },
        );
    (manager, partial, state)
}

#[tokio::test]
async fn update_url_resumes_across_same_different_and_missing_etags() {
    let total = CHUNK_SIZE as usize + 16;
    let mut payload = vec![0x41u8; total];
    payload[CHUNK_SIZE as usize - 16..CHUNK_SIZE as usize].copy_from_slice(b"0123456789abcdef");
    payload[CHUNK_SIZE as usize..].copy_from_slice(b"tail-payload-123");

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (new_etag, expected_state_etag, expect_untagged) in [
        (Some("\"v1\""), Some("\"v1\""), false),
        (Some("\"v2\""), Some("\"v2\""), false),
        (None, None, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (manager, partial, state_path) = setup_partial_manager(&dir, &payload, Some("\"v1\""));
        let (url, server) = spawn_range_server(payload.clone(), new_etag, true).await;

        let mut prepared = manager
            .prepare_url_update("abc", &url, Some(vec![client.clone()]))
            .await
            .unwrap();
        assert_eq!(prepared.item.url, url);

        let saved = read_resume_state(&state_path).unwrap();
        assert_eq!(saved.etag.as_deref(), expected_state_etag);
        assert_eq!(saved.verified_untagged, expect_untagged);
        assert_eq!(saved.completed, vec![0]);

        // Pause/resume against an untagged mirror must keep saved chunks.
        download_segmented(
            &manager,
            "abc",
            std::slice::from_ref(&client),
            &url,
            &partial,
            &state_path,
            new_etag,
            total as u64,
            &mut prepared.stop_rx,
        )
        .await
        .unwrap();
        assert_eq!(fs::read(&partial).unwrap(), payload);

        // Release the exclusive recovery lock and verify the updated URL persists across restarts.
        drop(manager);
        let restored = DownloadManager::restore(dir.path());
        assert_eq!(restored.get("abc").unwrap().url, url);
        server.abort();
    }
}

#[tokio::test]
async fn update_url_rejects_mismatched_content_size_and_non_range() {
    let total = CHUNK_SIZE as usize + 16;
    let payload = vec![0x55u8; total];
    let mut wrong_content = payload.clone();
    // Same header & same size, different byte at the tail of chunk 0.
    wrong_content[CHUNK_SIZE as usize - 1] = 0xAA;
    let wrong_size = vec![0x55u8; total + 100];

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (body, etag, ranges, expects_item_error) in [
        (wrong_content, Some("\"v2\""), true, true),
        (wrong_size, Some("\"v1\""), true, false),
        (payload.clone(), Some("\"v1\""), false, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (manager, partial, _) = setup_partial_manager(&dir, &payload, Some("\"v1\""));
        let original_url = manager.get("abc").unwrap().url;
        let (url, server) = spawn_range_server(body, etag, ranges).await;

        let err = manager
            .prepare_url_update("abc", &url, Some(vec![client.clone()]))
            .await;
        assert!(err.is_err());

        let item = manager.get("abc").unwrap();
        assert_eq!(item.url, original_url);
        assert_eq!(item.status, DownloadStatus::Paused);
        assert_eq!(item.error.is_some(), expects_item_error);
        assert_eq!(fs::metadata(&partial).unwrap().len(), CHUNK_SIZE);
        server.abort();
    }
}

fn active_manager(dir: &tempfile::TempDir) -> DownloadManager {
    let manager = DownloadManager::default();
    manager.tasks.lock().unwrap().insert(
        "abc".into(),
        DownloadTask {
            item: test_download(dir),
            worker: Arc::default(),
            publishing: false,
            recovery: None,
            stop_tx: watch::channel(StopKind::Running).0,
        },
    );
    manager
}
#[test]
fn bulk_pause_counts_transitions_and_stale_worker_cannot_publish() {
    let dir = tempfile::tempdir().unwrap();
    let manager = active_manager(&dir);
    let old = manager.tasks.lock().unwrap()["abc"].stop_tx.subscribe();
    assert_eq!(manager.pause_all(), 1);
    assert_eq!(manager.pause_all(), 0);
    let mut tasks = manager.tasks.lock().unwrap();
    let task = tasks.get_mut("abc").unwrap();
    let new = task.queue();
    assert!(!task.begin_publish(&old));
    task.item.status = DownloadStatus::Downloading;
    assert!(task.begin_publish(&new));
    drop(tasks);
    assert_eq!(manager.pause_all(), 0);
    manager.cancel("abc").unwrap();
    assert_eq!(
        manager.get("abc").unwrap().status,
        DownloadStatus::Downloading
    );
}
#[tokio::test]
async fn remove_waits_for_publication_and_deletes_the_final_file() {
    let dir = tempfile::tempdir().unwrap();
    let manager = active_manager(&dir);
    let gate = manager.tasks.lock().unwrap()["abc"].worker.clone();
    let guard = gate.lock().await;
    {
        let mut tasks = manager.tasks.lock().unwrap();
        let task = tasks.get_mut("abc").unwrap();
        assert!(task.begin_publish(&task.stop_tx.subscribe()));
    }
    let path = dir.path().join("published");
    let remove = manager.remove("abc", true);
    tokio::pin!(remove);
    tokio::select! {
        biased;
        result = &mut remove => panic!("removed before publication: {result:?}"),
        _ = tokio::task::yield_now() => {}
    }
    fs::write(&path, b"output").unwrap();
    {
        let mut tasks = manager.tasks.lock().unwrap();
        let task = tasks.get_mut("abc").unwrap();
        task.publishing = false;
        apply_publish_result(&mut task.item, &path, "published", 6, false, None, None);
    }
    drop(guard);
    remove.await.unwrap();
    assert!(!path.exists());
    assert!(manager.get("abc").is_none());
}
#[tokio::test]
async fn failed_recovery_write_preserves_original_task_and_record() {
    let dir = tempfile::tempdir().unwrap();
    let payload = vec![0x41; CHUNK_SIZE as usize + 16];
    let (manager, _, state) = setup_partial_manager(&dir, &payload, Some("\"v1\""));
    let original = manager.get("abc").unwrap().url;
    let original_checkpoint = fs::read(&state).unwrap();
    let (url, server) = spawn_range_server(payload, Some("\"v2\""), true).await;
    {
        let mut tasks = manager.tasks.lock().unwrap();
        tasks
            .get_mut("abc")
            .unwrap()
            .recovery
            .as_mut()
            .unwrap()
            .path = dir.path().join("missing/abc.json");
    }
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let result = manager
        .prepare_url_update("abc", &url, Some(vec![client]))
        .await;
    assert!(matches!(result,Err(ref e) if e.contains("Could not save replacement link")));
    server.abort();
    let task = manager.get("abc").unwrap();
    assert_eq!(task.url, original);
    assert_eq!(task.status, DownloadStatus::Paused);
    assert_eq!(fs::read(state).unwrap(), original_checkpoint);
    drop(manager);
    assert_eq!(
        DownloadManager::restore(dir.path()).get("abc").unwrap().url,
        original
    );
}

#[tokio::test]
async fn segmented_download_rejects_changed_etag_on_206_response() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data.part");
    let state = dir.path().join("state.json");
    let total = CHUNK_SIZE + 4;
    let file = File::create(&path).unwrap();
    file.set_len(CHUNK_SIZE).unwrap();
    let mut saved = 0;
    save_checkpoint(
        &file,
        &state,
        Some("\"v1\""),
        false,
        total,
        &Mutex::new(HashSet::from([0])),
        &mut saved,
    );
    drop(file);

    // Server ignores If-Range: "v1" and serves 206 with a NEW ETag "v2".
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/file", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let mut stream = BufReader::new(stream);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            if stream.read_line(&mut headers).await.unwrap_or(0) == 0 {
                return;
            }
        }
        let _ = stream
            .write_all(
                b"HTTP/1.1 206 Partial Content\r\nETag: \"v2\"\r\nContent-Range: bytes 2097152-2097155/2097156\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbad!",
            )
            .await;
    });

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let (_tx, mut rx) = watch::channel(StopKind::Running);
    let err = download_segmented(
        &DownloadManager::default(),
        "test",
        &[client],
        &url,
        &path,
        &state,
        Some("\"v1\""),
        total,
        &mut rx,
    )
    .await
    .unwrap_err();
    assert!(err.contains("changed on the server"), "{err}");
    server.abort();
}

#[tokio::test]
async fn untagged_resume_always_re_verifies_and_rejects_changed_content() {
    let dir = tempfile::tempdir().unwrap();
    let total = CHUNK_SIZE as usize + 16;
    let old_payload = vec![0x11u8; total];
    let mut new_payload = vec![0x22u8; total];
    new_payload[total - 16..].copy_from_slice(b"new-tail-content");

    let (partial, state) = partial_paths(dir.path(), "abc");
    fs::write(&partial, &old_payload[..CHUNK_SIZE as usize]).unwrap();
    // Simulate a state saved with verified_untagged = true from a prior update_url.
    write_resume_state(
        &state,
        &ResumeState {
            etag: None,
            verified_untagged: true,
            total: total as u64,
            chunk_size: CHUNK_SIZE,
            completed: vec![0],
        },
    )
    .unwrap();

    let (url, server) = spawn_range_server(new_payload.clone(), None, true).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let (_tx, mut rx) = watch::channel(StopKind::Running);
    download_segmented(
        &DownloadManager::default(),
        "abc",
        &[client],
        &url,
        &partial,
        &state,
        None,
        total as u64,
        &mut rx,
    )
    .await
    .unwrap();
    // Must have rejected stale chunk 0 and re-downloaded the entire new file cleanly.
    assert_eq!(fs::read(&partial).unwrap(), new_payload);
    server.abort();
}

#[tokio::test]
async fn update_url_rejects_mismatched_content_even_with_identical_etag() {
    let total = CHUNK_SIZE as usize + 16;
    let payload = vec![0x55u8; total];
    let mut wrong_content = payload.clone();
    wrong_content[CHUNK_SIZE as usize - 1] = 0xAA;

    let dir = tempfile::tempdir().unwrap();
    let (manager, partial, _) = setup_partial_manager(&dir, &payload, Some("\"v1\""));
    let original_url = manager.get("abc").unwrap().url;
    // Different content, SAME strong ETag "v1" and SAME total size!
    let (url, server) = spawn_range_server(wrong_content, Some("\"v1\""), true).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    let err = manager
        .prepare_url_update("abc", &url, Some(vec![client]))
        .await;
    assert!(err.is_err());
    assert_eq!(manager.get("abc").unwrap().url, original_url);
    assert_eq!(fs::metadata(&partial).unwrap().len(), CHUNK_SIZE);
    server.abort();
}

#[tokio::test]
async fn rejects_compressed_content_encoding_responses() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/compressed.bin", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    if stream.read_line(&mut headers).await.unwrap_or(0) == 0 {
                        return;
                    }
                }
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 4\r\nConnection: close\r\n\r\n\x1f\x8b\x08\x00",
                    )
                    .await;
            });
        }
    });

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert!(
        probe_download(std::slice::from_ref(&client), &url)
            .await
            .is_err()
    );

    let dir = tempfile::tempdir().unwrap();
    let temp = dir.path().join("out.part");
    let (_tx, mut rx) = watch::channel(StopKind::Running);
    let err = download_single(
        &DownloadManager::default(),
        "test",
        &[client],
        &url,
        &temp,
        0,
        &mut rx,
    )
    .await
    .unwrap_err();
    assert!(err.contains("compressed"), "{err}");
    assert!(!temp.exists());
    server.abort();
}

#[tokio::test]
async fn download_single_removes_partial_file_after_midstream_failure() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/truncated", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert!(stream.read_line(&mut headers).await.unwrap() > 0);
        }
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\npartial",
            )
            .await
            .unwrap();
    });

    let dir = tempfile::tempdir().unwrap();
    let temp = dir.path().join("truncated.part");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let (_tx, mut rx) = watch::channel(StopKind::Running);
    let err = download_single(
        &DownloadManager::default(),
        "test",
        &[client],
        &url,
        &temp,
        100,
        &mut rx,
    )
    .await
    .unwrap_err();
    server.await.unwrap();
    assert!(
        err.contains("Incomplete") || err.contains("interrupted"),
        "{err}"
    );
    // On Windows this fails unless the file handle is explicitly dropped before remove_file.
    assert!(!temp.exists(), "truncated partial file was left behind");
}

#[test]
fn resolve_partial_paths_uses_siphon_for_new_and_falls_back_to_legacy_leach() {
    let dir = tempfile::tempdir().unwrap();
    let (new_part, new_state) = partial_paths(dir.path(), "abc");
    let (old_part, old_state) = legacy_partial_paths(dir.path(), "abc");

    assert_eq!(new_part, dir.path().join(".siphon-abc.part"));
    assert_eq!(new_state, dir.path().join(".siphon-abc.state.json"));
    assert_eq!(old_part, dir.path().join(".leach-abc.part"));
    assert_eq!(old_state, dir.path().join(".leach-abc.state.json"));

    // New downloads default to .siphon-* paths.
    assert_eq!(
        resolve_partial_paths(dir.path(), "abc"),
        (new_part.clone(), new_state.clone())
    );

    // Existing legacy .leach-* partial files are recognized and resumed.
    fs::write(&old_part, b"legacy-data").unwrap();
    assert_eq!(
        resolve_partial_paths(dir.path(), "abc"),
        (old_part.clone(), old_state.clone())
    );

    // If both exist, canonical .siphon-* paths take precedence.
    fs::write(&new_part, b"siphon-data").unwrap();
    assert_eq!(
        resolve_partial_paths(dir.path(), "abc"),
        (new_part, new_state)
    );
}

#[tokio::test]
async fn legacy_leach_partial_files_restore_resume_and_clean_up() {
    let dir = tempfile::tempdir().unwrap();
    let total = CHUNK_SIZE as usize + 16;
    let mut payload = vec![0x33u8; total];
    payload[CHUNK_SIZE as usize..].copy_from_slice(b"legacy-tail-1234");

    let (legacy_part, legacy_state) = legacy_partial_paths(dir.path(), "abc");
    fs::write(&legacy_part, &payload[..CHUNK_SIZE as usize]).unwrap();
    write_resume_state(
        &legacy_state,
        &ResumeState {
            etag: Some("\"v1\"".into()),
            verified_untagged: false,
            total: total as u64,
            chunk_size: CHUNK_SIZE,
            completed: vec![0],
        },
    )
    .unwrap();

    let mut item = test_download(&dir);
    item.total_bytes = total as u64;
    let record = Recovery::create(dir.path(), &item).unwrap();
    drop(record);

    // Restore picks up legacy .leach-* checkpoint progress.
    let manager = DownloadManager::restore(dir.path());
    let restored = manager.get("abc").unwrap();
    assert_eq!(restored.status, DownloadStatus::Paused);
    assert_eq!(restored.downloaded_bytes, CHUNK_SIZE);
    assert_eq!(restored.total_bytes, total as u64);

    // URL replacement and segmented resume reuse legacy .leach-* partial/state files.
    let (url, server) = spawn_range_server(payload.clone(), Some("\"v2\""), true).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut prepared = manager
        .prepare_url_update("abc", &url, Some(vec![client.clone()]))
        .await
        .unwrap();
    let saved = read_resume_state(&legacy_state).unwrap();
    assert_eq!(saved.etag.as_deref(), Some("\"v2\""));

    let (resolved_part, resolved_state) = resolve_partial_paths(dir.path(), "abc");
    assert_eq!(resolved_part, legacy_part);
    assert_eq!(resolved_state, legacy_state);

    download_segmented(
        &manager,
        "abc",
        std::slice::from_ref(&client),
        &url,
        &resolved_part,
        &resolved_state,
        Some("\"v2\""),
        total as u64,
        &mut prepared.stop_rx,
    )
    .await
    .unwrap();
    assert_eq!(fs::read(&legacy_part).unwrap(), payload);
    server.abort();

    // Removing with delete_file cleans up legacy .leach-* partial & state files.
    manager.pause("abc").unwrap();
    manager.remove("abc", true).await.unwrap();
    assert!(!legacy_part.exists());
    assert!(!legacy_state.exists());
    assert!(!dir.path().join("abc.json").exists());
}

#[tokio::test]
async fn restore_cleans_up_orphaned_legacy_leach_state_file() {
    let dir = tempfile::tempdir().unwrap();
    let (_, legacy_state) = legacy_partial_paths(dir.path(), "abc");
    fs::write(&legacy_state, b"{}").unwrap();
    let item = test_download(&dir);
    let record = Recovery::create(dir.path(), &item).unwrap();
    drop(record);

    let manager = DownloadManager::restore(dir.path());
    assert!(manager.list().is_empty());
    assert!(!legacy_state.exists());
    assert!(!dir.path().join("abc.json").exists());
}
