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

#[path = "resume_integrity_tests.rs"]
mod resume_integrity_tests;

#[tokio::test]
async fn multi_chunk_download_requires_a_strong_validator() {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (etag, expected) in [
        (None, false),
        (Some(r#"W/"v1""#), false),
        (Some(r#""v1""#), true),
    ] {
        let (url, server) = spawn_range_server(vec![1; CHUNK_SIZE as usize + 1], etag, true).await;
        let probe = probe_download(std::slice::from_ref(&client), &url)
            .await
            .unwrap();
        assert!(probe.supports_ranges && probe.total > CHUNK_SIZE);
        assert_eq!(probe.can_segment(), expected, "{etag:?}");
        server.abort();
    }
}

#[tokio::test]
async fn single_stream_reports_deferred_final_write_failure() {
    use tokio::io::AsyncWriteExt;
    let temp = tempfile::NamedTempFile::new().unwrap();
    let file = tokio::fs::File::open(temp.path()).await.unwrap();
    let mut file = tokio::io::BufWriter::with_capacity(256 * 1024, file);
    // A read-only handle accepts the queued write, then fails on the blocking thread.
    file.write_all(b"last block").await.unwrap();
    let err = finish_single(&mut file, 10).await.unwrap_err();
    assert!(err.contains("Disk flush failed"), "{err}");
}

#[tokio::test]
async fn single_stream_checks_actual_length_before_publication() {
    let file = tokio::fs::File::from_std(tempfile::tempfile().unwrap());
    file.set_len(3).await.unwrap();
    let mut file = tokio::io::BufWriter::with_capacity(256 * 1024, file);
    let err = finish_single(&mut file, 4).await.unwrap_err();
    assert!(err.contains("3 of 4 bytes"), "{err}");
    finish_single(&mut file, 3).await.unwrap();
}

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
                origin: None,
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
                published: None,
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
    // Removing from the list discards task-owned partial and recovery data.
    manager.remove("abc", false).await.unwrap();
    assert!(!partial.exists());
    assert!(!dir.path().join("abc.json").exists());

    // Removing with delete_file removes both partial files and recovery,
    // and keeps the task as Failed if cleanup cannot finish.
    let _record = Recovery::create(dir.path(), &item).unwrap();
    drop(_record);
    fs::write(&partial, b"data").unwrap();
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
        let (size, digest) = crate::downloads::files::file_fingerprint(&extracted.join("part.txt"))
            .expect("test extracted file should be fingerprintable");
        let published = crate::downloads::published::PublishedOutput::capture(&file).ok();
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
                    published,
                    stop_tx: watch::channel(StopKind::Running).0,
                },
            );
        let mut owned = crate::downloads::files::OwnedFolder::new(extracted.clone());
        owned.files.insert(
            "part.txt".into(),
            crate::downloads::files::OwnedFile { size, digest },
        );
        manager.record_owned_folder("abc", owned);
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
                published: None,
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
                published: None,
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
        origin: None,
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
        origin: None,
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
        origin: None,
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
                published: None,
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
            published: None,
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
        task.published = crate::downloads::published::PublishedOutput::capture(&path).ok();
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
            origin: None,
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

fn tagged_test_client(adapter_tag: &str) -> RouteClient {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::HeaderName::from_static("x-test-adapter"),
        reqwest::header::HeaderValue::from_str(adapter_tag).unwrap(),
    );
    let client = reqwest::Client::builder()
        .no_proxy()
        .default_headers(headers)
        .build()
        .unwrap();
    RouteClient {
        id: adapter_tag.to_string(),
        client,
    }
}

fn deterministic_payload(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| ((i.wrapping_mul(31) ^ (i >> 7) ^ (i >> 15)) & 0xFF) as u8)
        .collect()
}

fn parse_test_request(headers: &str) -> (Option<String>, Option<(usize, usize)>) {
    let adapter = headers.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.eq_ignore_ascii_case("x-test-adapter")
            .then(|| v.trim().to_string())
    });
    let range = headers.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        if !k.eq_ignore_ascii_case("range") {
            return None;
        }
        let spec = v.trim().strip_prefix("bytes=")?;
        let (s, e) = spec.split_once('-')?;
        Some((s.parse::<usize>().ok()?, e.parse::<usize>().ok()?))
    });
    (adapter, range)
}

#[tokio::test]
async fn dynamic_adapter_added_mid_download_shares_range_queue() {
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let total = 8 * CHUNK_SIZE as usize + 321;
    let expected_chunks = total.div_ceil(CHUNK_SIZE as usize);
    let payload = Arc::new(deterministic_payload(total));
    let adapter_a_hits = Arc::new(AtomicUsize::new(0));
    let adapter_b_hits = Arc::new(AtomicUsize::new(0));
    let (a_started_tx, mut a_started_rx) = watch::channel(false);
    let (b_started_tx, mut b_started_rx) = watch::channel(false);
    let (release_a_tx, release_a_rx) = watch::channel(false);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/dynamic-add", listener.local_addr().unwrap());

    let server_payload = payload.clone();
    let server_a_hits = adapter_a_hits.clone();
    let server_b_hits = adapter_b_hits.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let payload = server_payload.clone();
            let a_hits = server_a_hits.clone();
            let b_hits = server_b_hits.clone();
            let a_started = a_started_tx.clone();
            let b_started = b_started_tx.clone();
            let mut release_a = release_a_rx.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    if stream.read_line(&mut headers).await.unwrap_or(0) == 0 {
                        return;
                    }
                }
                let (adapter, range) = parse_test_request(&headers);
                let Some((start, end)) = range else {
                    return;
                };
                match adapter.as_deref() {
                    Some("adapter-a") => {
                        a_hits.fetch_add(1, Ordering::Relaxed);
                        let _ = a_started.send(true);
                        // Hold adapter-a requests until adapter-b joins and claims
                        // ranges so both adapters deterministically share the queue.
                        while !*release_a.borrow() {
                            if release_a.changed().await.is_err() {
                                break;
                            }
                        }
                    }
                    Some("adapter-b") => {
                        b_hits.fetch_add(1, Ordering::Relaxed);
                        let _ = b_started.send(true);
                    }
                    _ => {}
                }
                let body = &payload[start..=end];
                let resp = format!(
                    "HTTP/1.1 206 Partial Content\r\nETag: \"dyn-add\"\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len(),
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.write_all(body).await;
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let part_path = dir.path().join("dynamic-add.part");
    let state_path = dir.path().join("dynamic-add.state.json");
    let manager = active_manager(&dir);

    let route_a = tagged_test_client("adapter-a");
    let route_b = tagged_test_client("adapter-b");
    let (routes_tx, routes_rx) = watch::channel(vec![route_a.clone()]);
    let mut stop_rx = manager.tasks.lock().unwrap()["abc"].stop_tx.subscribe();

    let switcher = tokio::spawn(async move {
        let _ = a_started_rx.wait_for(|seen| *seen).await;
        // Plug in / enable adapter-b mid-download.
        routes_tx.send(vec![route_a, route_b]).unwrap();
        // Wait until adapter-b has pulled at least one chunk from the queue.
        let _ = b_started_rx.wait_for(|seen| *seen).await;
        let _ = release_a_tx.send(true);
        routes_tx
    });

    let _routes_tx = tokio::time::timeout(Duration::from_secs(15), async {
        download_segmented_with_routes(
            &manager,
            "abc",
            routes_rx,
            &url,
            &part_path,
            &state_path,
            Some("\"dyn-add\""),
            total as u64,
            &mut stop_rx,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        switcher.await.unwrap()
    })
    .await
    .unwrap();

    server.abort();
    assert!(
        adapter_a_hits.load(Ordering::Relaxed) > 0,
        "adapter-a should have served ranges"
    );
    assert!(
        adapter_b_hits.load(Ordering::Relaxed) > 0,
        "adapter-b should have pulled ranges mid-download"
    );
    assert_eq!(fs::read(&part_path).unwrap(), *payload);
    let saved = read_resume_state(&state_path).unwrap();
    assert_eq!(saved.total, total as u64);
    assert_eq!(saved.chunk_size, CHUNK_SIZE);
    assert_eq!(saved.completed.len(), expected_chunks);
}

#[tokio::test]
async fn dynamic_adapter_disabled_mid_download_requeues_unfinished_ranges() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let total = 4 * CHUNK_SIZE as usize + 64;
    let expected_chunks = total.div_ceil(CHUNK_SIZE as usize);
    let payload = Arc::new(deterministic_payload(total));
    let dropped_partial_chunks = Arc::new(Mutex::new(HashSet::<u64>::new()));
    let healthy_chunks = Arc::new(Mutex::new(HashSet::<u64>::new()));
    let (partial_sent_tx, mut partial_sent_rx) = watch::channel(false);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/dynamic-drop", listener.local_addr().unwrap());

    let server_payload = payload.clone();
    let server_dropped_chunks = dropped_partial_chunks.clone();
    let server_healthy_chunks = healthy_chunks.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let payload = server_payload.clone();
            let dropped_chunks = server_dropped_chunks.clone();
            let healthy_chunks = server_healthy_chunks.clone();
            let partial_sent = partial_sent_tx.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    if stream.read_line(&mut headers).await.unwrap_or(0) == 0 {
                        return;
                    }
                }
                let (adapter, range) = parse_test_request(&headers);
                let Some((start, end)) = range else {
                    return;
                };
                let chunk_idx = (start as u64) / CHUNK_SIZE;
                let body = &payload[start..=end];
                let resp = format!(
                    "HTTP/1.1 206 Partial Content\r\nETag: \"dyn-drop\"\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len(),
                    body.len()
                );
                if stream.write_all(resp.as_bytes()).await.is_err() {
                    return;
                }
                if adapter.as_deref() == Some("dropping") {
                    // Send > WRITE_BATCH_BYTES (256 KiB) of inverted bytes so we
                    // prove partial disk writes from a cancelled adapter are
                    // cleanly overwritten and never corrupt the final file.
                    let partial_len = (300 * 1024).min(body.len().saturating_sub(1));
                    let corrupted_partial: Vec<u8> =
                        body[..partial_len].iter().map(|b| !b).collect();
                    if stream.write_all(&corrupted_partial).await.is_ok() {
                        let _ = stream.flush().await;
                        dropped_chunks.lock().unwrap().insert(chunk_idx);
                        let _ = partial_sent.send(true);
                        // Stall indefinitely until the worker cancels this connection.
                        tokio::time::sleep(Duration::from_secs(60)).await;
                    }
                } else {
                    healthy_chunks.lock().unwrap().insert(chunk_idx);
                    let _ = stream.write_all(body).await;
                }
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let part_path = dir.path().join("dynamic-drop.part");
    let state_path = dir.path().join("dynamic-drop.state.json");
    let manager = active_manager(&dir);

    let route_dropping = tagged_test_client("dropping");
    let route_healthy = tagged_test_client("healthy");
    // Start with ONLY the dropping adapter so it is guaranteed to claim and
    // partially write chunks before we switch to the healthy adapter.
    let (routes_tx, routes_rx) = watch::channel(vec![route_dropping]);
    let mut stop_rx = manager.tasks.lock().unwrap()["abc"].stop_tx.subscribe();

    let part_path_watch = part_path.clone();
    let switcher = tokio::spawn(async move {
        let _ = partial_sent_rx.wait_for(|seen| *seen).await;
        // Wait until at least one 256 KiB write batch from the dropping worker
        // has actually been flushed to the partial file on disk.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if fs::metadata(&part_path_watch)
                .map(|meta| meta.len() >= 256 * 1024)
                .unwrap_or(false)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Disable the dropping adapter and bring the healthy adapter online.
        routes_tx.send(vec![route_healthy]).unwrap();
        routes_tx
    });

    let _routes_tx = tokio::time::timeout(Duration::from_secs(15), async {
        download_segmented_with_routes(
            &manager,
            "abc",
            routes_rx,
            &url,
            &part_path,
            &state_path,
            Some("\"dyn-drop\""),
            total as u64,
            &mut stop_rx,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        switcher.await.unwrap()
    })
    .await
    .unwrap();

    server.abort();
    let dropped_set = dropped_partial_chunks.lock().unwrap().clone();
    let healthy_set = healthy_chunks.lock().unwrap().clone();
    assert!(
        !dropped_set.is_empty(),
        "dropping adapter should have started at least one chunk"
    );
    for idx in &dropped_set {
        assert!(
            healthy_set.contains(idx),
            "unfinished chunk {idx} from disabled adapter must be re-queued and completed by healthy adapter"
        );
    }
    assert_eq!(fs::read(&part_path).unwrap(), *payload);
    assert_eq!(manager.get("abc").unwrap().downloaded_bytes, total as u64);
    let saved = read_resume_state(&state_path).unwrap();
    assert_eq!(saved.completed.len(), expected_chunks);
}

#[tokio::test]
async fn dynamic_adapter_brief_all_offline_recovers_seamlessly() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let total = 2 * CHUNK_SIZE as usize + 32;
    let payload = Arc::new(deterministic_payload(total));
    let (started_tx, mut started_rx) = watch::channel(false);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/offline-recover", listener.local_addr().unwrap());

    let server_payload = payload.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let payload = server_payload.clone();
            let started = started_tx.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    if stream.read_line(&mut headers).await.unwrap_or(0) == 0 {
                        return;
                    }
                }
                let (adapter, range) = parse_test_request(&headers);
                let Some((start, end)) = range else {
                    return;
                };
                let body = &payload[start..=end];
                let resp = format!(
                    "HTTP/1.1 206 Partial Content\r\nETag: \"recover\"\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len(),
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                if adapter.as_deref() == Some("first") {
                    let _ = started.send(true);
                    tokio::time::sleep(Duration::from_secs(60)).await;
                } else {
                    let _ = stream.write_all(body).await;
                }
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let part_path = dir.path().join("recover.part");
    let state_path = dir.path().join("recover.state.json");
    let manager = active_manager(&dir);

    let first = tagged_test_client("first");
    let second = tagged_test_client("second");
    let (routes_tx, routes_rx) = watch::channel(vec![first]);
    let mut stop_rx = manager.tasks.lock().unwrap()["abc"].stop_tx.subscribe();

    let switcher = tokio::spawn(async move {
        let _ = started_rx.wait_for(|seen| *seen).await;
        // Simulate disabling the only adapter before enabling another.
        routes_tx.send(vec![]).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        routes_tx.send(vec![second]).unwrap();
        routes_tx
    });

    let _routes_tx = tokio::time::timeout(Duration::from_secs(15), async {
        download_segmented_with_routes(
            &manager,
            "abc",
            routes_rx,
            &url,
            &part_path,
            &state_path,
            Some("\"recover\""),
            total as u64,
            &mut stop_rx,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        switcher.await.unwrap()
    })
    .await
    .unwrap();

    server.abort();
    assert_eq!(fs::read(&part_path).unwrap(), *payload);
    assert_eq!(read_resume_state(&state_path).unwrap().completed.len(), 3);
}

#[tokio::test]
async fn dynamic_adapter_all_disabled_past_grace_fails_and_keeps_checkpoint() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let total = 2 * CHUNK_SIZE as usize + 16;
    let payload = Arc::new(deterministic_payload(total));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/all-disabled", listener.local_addr().unwrap());

    let server_payload = payload.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let payload = server_payload.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    if stream.read_line(&mut headers).await.unwrap_or(0) == 0 {
                        return;
                    }
                }
                let (_, range) = parse_test_request(&headers);
                let Some((start, end)) = range else {
                    return;
                };
                let body = &payload[start..=end];
                let resp = format!(
                    "HTTP/1.1 206 Partial Content\r\nETag: \"grace\"\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len(),
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                if start == 0 {
                    let _ = stream.write_all(body).await;
                    let _ = stream.flush().await;
                } else {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let part_path = dir.path().join("grace.part");
    let state_path = dir.path().join("grace.state.json");
    let manager = active_manager(&dir);

    let (routes_tx, routes_rx) = watch::channel(vec![tagged_test_client("only")]);
    let mut stop_rx = manager.tasks.lock().unwrap()["abc"].stop_tx.subscribe();

    let manager_watch = manager.clone();
    let switcher = tokio::spawn(async move {
        // Wait deterministically until chunk 0 is actually completed and
        // observed in manager progress before disabling all adapters.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if manager_watch
                .get("abc")
                .is_some_and(|item| item.downloaded_bytes >= CHUNK_SIZE)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        routes_tx.send(vec![]).unwrap();
        routes_tx
    });

    let (err, _routes_tx) = tokio::time::timeout(Duration::from_secs(10), async {
        let err = download_segmented_with_routes(
            &manager,
            "abc",
            routes_rx,
            &url,
            &part_path,
            &state_path,
            Some("\"grace\""),
            total as u64,
            &mut stop_rx,
            Duration::from_millis(150),
        )
        .await
        .unwrap_err();
        (err, switcher.await.unwrap())
    })
    .await
    .unwrap();

    server.abort();
    assert!(err.contains("Enable a connected adapter"), "{err}");
    let saved = read_resume_state(&state_path).unwrap();
    assert!(
        saved.completed.contains(&0),
        "completed chunk 0 should be preserved in checkpoint"
    );
    assert_eq!(
        &fs::read(&part_path).unwrap()[..CHUNK_SIZE as usize],
        &payload[..CHUNK_SIZE as usize]
    );
}

#[tokio::test]
async fn broken_adapter_fails_over_ranges_to_healthy_adapter() {
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let total = 3 * CHUNK_SIZE as usize + 64;
    let payload = Arc::new(deterministic_payload(total));
    let broken_hits = Arc::new(AtomicUsize::new(0));
    let (broken_seen_tx, broken_seen_rx) = watch::channel(false);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/failover", listener.local_addr().unwrap());

    let server_payload = payload.clone();
    let server_broken = broken_hits.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let payload = server_payload.clone();
            let broken_hits = server_broken.clone();
            let broken_seen_tx = broken_seen_tx.clone();
            let mut broken_seen_rx = broken_seen_rx.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    if stream.read_line(&mut headers).await.unwrap_or(0) == 0 {
                        return;
                    }
                }
                let (adapter, range) = parse_test_request(&headers);
                if adapter.as_deref() == Some("broken") {
                    broken_hits.fetch_add(1, Ordering::Relaxed);
                    let _ = broken_seen_tx.send(true);
                    let _ = stream
                        .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    return;
                }
                // Gate healthy responses until the broken adapter has failed at
                // least one range so failover re-queuing is always exercised.
                let _ = broken_seen_rx.wait_for(|seen| *seen).await;
                let Some((start, end)) = range else {
                    return;
                };
                let body = &payload[start..=end];
                let resp = format!(
                    "HTTP/1.1 206 Partial Content\r\nETag: \"failover\"\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len(),
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.write_all(body).await;
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let part_path = dir.path().join("failover.part");
    let state_path = dir.path().join("failover.state.json");
    let manager = active_manager(&dir);

    let (_routes_tx, routes_rx) = watch::channel(vec![
        tagged_test_client("broken"),
        tagged_test_client("healthy"),
    ]);
    let mut stop_rx = manager.tasks.lock().unwrap()["abc"].stop_tx.subscribe();

    tokio::time::timeout(Duration::from_secs(15), async {
        download_segmented_with_routes(
            &manager,
            "abc",
            routes_rx,
            &url,
            &part_path,
            &state_path,
            Some("\"failover\""),
            total as u64,
            &mut stop_rx,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    })
    .await
    .unwrap();

    server.abort();
    assert!(broken_hits.load(Ordering::Relaxed) > 0);
    assert_eq!(fs::read(&part_path).unwrap(), *payload);
    assert_eq!(read_resume_state(&state_path).unwrap().completed.len(), 4);
}

#[tokio::test]
async fn dynamic_adapter_scaling_above_max_workers_and_rapid_toggles_drain_cleanly() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let total = 6 * CHUNK_SIZE as usize + 128;
    let payload = Arc::new(deterministic_payload(total));
    let (first_hit_tx, mut first_hit_rx) = watch::channel(false);
    let (release_tx, release_rx) = watch::channel(false);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/scale", listener.local_addr().unwrap());

    let server_payload = payload.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let payload = server_payload.clone();
            let first_hit = first_hit_tx.clone();
            let mut release = release_rx.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    if stream.read_line(&mut headers).await.unwrap_or(0) == 0 {
                        return;
                    }
                }
                let (_, range) = parse_test_request(&headers);
                let Some((start, end)) = range else {
                    return;
                };
                let _ = first_hit.send(true);
                // Hold responses until all rapid scaling/toggle transitions have
                // been applied so Drain/Cancel/re-add paths are guaranteed to run.
                let _ = release.wait_for(|open| *open).await;
                let body = &payload[start..=end];
                let resp = format!(
                    "HTTP/1.1 206 Partial Content\r\nETag: \"scale\"\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len(),
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.write_all(body).await;
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let part_path = dir.path().join("scale.part");
    let state_path = dir.path().join("scale.state.json");
    let manager = active_manager(&dir);

    let routes: Vec<RouteClient> = (0..5)
        .map(|i| tagged_test_client(&format!("nic-{i}")))
        .collect();
    let (routes_tx, routes_rx) = watch::channel(routes.clone());
    let mut stop_rx = manager.tasks.lock().unwrap()["abc"].stop_tx.subscribe();

    let switcher = tokio::spawn(async move {
        let _ = first_hit_rx.wait_for(|seen| *seen).await;
        // Exercise 5 -> 3 -> 5 (Drain then re-scale) and remove + re-add of nic-0.
        routes_tx.send(routes[..3].to_vec()).unwrap();
        tokio::task::yield_now().await;
        routes_tx.send(routes.clone()).unwrap();
        tokio::task::yield_now().await;
        routes_tx.send(routes[1..4].to_vec()).unwrap();
        tokio::task::yield_now().await;
        routes_tx
            .send(vec![routes[0].clone(), routes[1].clone()])
            .unwrap();
        let _ = release_tx.send(true);
        routes_tx
    });

    let _routes_tx = tokio::time::timeout(Duration::from_secs(15), async {
        download_segmented_with_routes(
            &manager,
            "abc",
            routes_rx,
            &url,
            &part_path,
            &state_path,
            Some("\"scale\""),
            total as u64,
            &mut stop_rx,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        switcher.await.unwrap()
    })
    .await
    .unwrap();

    server.abort();
    assert_eq!(fs::read(&part_path).unwrap(), *payload);
}

#[test]
fn segment_queue_prunes_stale_route_failures_on_route_change() {
    let queue = SegmentQueue::new(1, &HashSet::new());
    queue.set_active_routes(&HashSet::from(["a".to_string(), "b".to_string()]));

    // Route A claims and fails chunk 0 once.
    assert_eq!(queue.try_claim("a"), ClaimResult::Claimed(0));
    assert_eq!(queue.record_failure(0, "a"), FailureOutcome::Retry);

    // Removing route A prunes its stale failure history so route B gets its
    // full retry budget (2 attempts for 1 active route) instead of exhausting on 1.
    queue.set_active_routes(&HashSet::from(["b".to_string()]));
    assert_eq!(queue.try_claim("b"), ClaimResult::Claimed(0));
    assert_eq!(queue.record_failure(0, "b"), FailureOutcome::Retry);
    assert_eq!(queue.try_claim("b"), ClaimResult::Claimed(0));
    assert_eq!(queue.record_failure(0, "b"), FailureOutcome::Exhausted);
}

#[test]
fn segment_queue_blocks_inactive_and_empty_routes_from_claiming() {
    let queue = SegmentQueue::new(1, &HashSet::new());

    // Empty active routes must never claim pending chunks.
    assert_eq!(queue.try_claim("a"), ClaimResult::Wait);

    // Inactive route must not claim even when another route is active.
    queue.set_active_routes(&HashSet::from(["a".to_string()]));
    assert_eq!(queue.try_claim("b"), ClaimResult::Wait);
    assert_eq!(queue.try_claim("a"), ClaimResult::Claimed(0));

    // Requeuing without failure preserves retry budget cleanly.
    queue.requeue_without_failure(0);
    assert_eq!(queue.try_claim("a"), ClaimResult::Claimed(0));
    assert_eq!(queue.record_failure(0, "a"), FailureOutcome::Retry);

    // Removing route A while chunk 0 is in flight treats a late failure as Retired.
    assert_eq!(queue.try_claim("a"), ClaimResult::Claimed(0));
    queue.set_active_routes(&HashSet::new());
    assert_eq!(queue.record_failure(0, "a"), FailureOutcome::Retired);
}

#[tokio::test]
async fn all_active_routes_exhausted_returns_error_and_preserves_checkpoint() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let total = 2 * CHUNK_SIZE as usize + 16;
    let payload = Arc::new(deterministic_payload(total));
    let (allow_fail_tx, allow_fail_rx) = watch::channel(false);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/exhaust", listener.local_addr().unwrap());

    let server_payload = payload.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let payload = server_payload.clone();
            let mut allow_fail = allow_fail_rx.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    if stream.read_line(&mut headers).await.unwrap_or(0) == 0 {
                        return;
                    }
                }
                let (_, range) = parse_test_request(&headers);
                let Some((start, end)) = range else {
                    return;
                };
                if start == 0 {
                    let body = &payload[start..=end];
                    let resp = format!(
                        "HTTP/1.1 206 Partial Content\r\nETag: \"exhaust\"\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len(),
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.write_all(body).await;
                } else {
                    // Hold 500 failures until chunk 0 is fully saved in progress
                    // so checkpoint preservation is deterministically verified.
                    let _ = allow_fail.wait_for(|open| *open).await;
                    let _ = stream
                        .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                }
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let part_path = dir.path().join("exhaust.part");
    let state_path = dir.path().join("exhaust.state.json");
    let manager = active_manager(&dir);

    let (_routes_tx, routes_rx) = watch::channel(vec![
        tagged_test_client("route-a"),
        tagged_test_client("route-b"),
    ]);
    let mut stop_rx = manager.tasks.lock().unwrap()["abc"].stop_tx.subscribe();

    let manager_watch = manager.clone();
    let releaser = tokio::spawn(async move {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if manager_watch
                .get("abc")
                .is_some_and(|item| item.downloaded_bytes >= CHUNK_SIZE)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _ = allow_fail_tx.send(true);
    });

    let err = tokio::time::timeout(Duration::from_secs(15), async {
        let err = download_segmented_with_routes(
            &manager,
            "abc",
            routes_rx,
            &url,
            &part_path,
            &state_path,
            Some("\"exhaust\""),
            total as u64,
            &mut stop_rx,
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
        releaser.await.unwrap();
        err
    })
    .await
    .unwrap();

    server.abort();
    assert!(err.contains("500"), "{err}");
    let saved = read_resume_state(&state_path).unwrap();
    assert!(saved.completed.contains(&0));
    assert_eq!(
        &fs::read(&part_path).unwrap()[..CHUNK_SIZE as usize],
        &payload[..CHUNK_SIZE as usize]
    );
}

#[tokio::test]
async fn pause_during_live_adapter_switching_drains_and_saves_checkpoint() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let total = 2 * CHUNK_SIZE as usize + 32;
    let payload = Arc::new(deterministic_payload(total));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/pause-live", listener.local_addr().unwrap());

    let server_payload = payload.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let payload = server_payload.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    if stream.read_line(&mut headers).await.unwrap_or(0) == 0 {
                        return;
                    }
                }
                let (_, range) = parse_test_request(&headers);
                let Some((start, end)) = range else {
                    return;
                };
                let body = &payload[start..=end];
                let resp = format!(
                    "HTTP/1.1 206 Partial Content\r\nETag: \"pause\"\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len(),
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                if start == 0 {
                    let _ = stream.write_all(body).await;
                } else {
                    // Stall remaining chunks so pause interrupts in-flight workers.
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let part_path = dir.path().join("pause.part");
    let state_path = dir.path().join("pause.state.json");
    let manager = active_manager(&dir);

    let route_a = tagged_test_client("a");
    let route_b = tagged_test_client("b");
    let (routes_tx, routes_rx) = watch::channel(vec![route_a.clone()]);
    let mut stop_rx = manager.tasks.lock().unwrap()["abc"].stop_tx.subscribe();

    let manager_ctrl = manager.clone();
    let controller = tokio::spawn(async move {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if manager_ctrl
                .get("abc")
                .is_some_and(|item| item.downloaded_bytes >= CHUNK_SIZE)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Trigger a live rebalance right before pausing.
        let _ = routes_tx.send(vec![route_a, route_b]);
        manager_ctrl.pause("abc").unwrap();
        routes_tx
    });

    let _routes_tx = tokio::time::timeout(Duration::from_secs(10), async {
        download_segmented_with_routes(
            &manager,
            "abc",
            routes_rx,
            &url,
            &part_path,
            &state_path,
            Some("\"pause\""),
            total as u64,
            &mut stop_rx,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        controller.await.unwrap()
    })
    .await
    .unwrap();

    server.abort();
    assert_eq!(manager.get("abc").unwrap().downloaded_bytes, CHUNK_SIZE);
    let saved = read_resume_state(&state_path).unwrap();
    assert_eq!(saved.completed, vec![0]);
}

#[test]
fn select_route_targets_handles_single_multi_and_exclusions() {
    let make_adapter = |id: &str, ip: &str| adapters::Adapter {
        id: id.into(),
        name: id.into(),
        ip: ip.into(),
        prefix: 24,
        speed: 1_000_000_000,
        speed_label: "1 Gbps".into(),
        kind: "ethernet".into(),
        broadcast: "192.168.1.255".into(),
    };
    let eth = make_adapter("luid:01", "192.168.1.10");
    let wifi = make_adapter("luid:02", "192.168.1.11");
    let eth_ip: IpAddr = "192.168.1.10".parse().unwrap();
    let wifi_ip: IpAddr = "192.168.1.11".parse().unwrap();

    // merge=false always uses default routing.
    assert_eq!(
        select_route_targets(
            &[eth.clone(), wifi.clone()],
            &[eth.clone(), wifi.clone()],
            &[],
            false,
            true
        ),
        vec![RouteTarget::Default]
    );

    // Single adapter with no exclusions uses default routing.
    assert_eq!(
        select_route_targets(
            std::slice::from_ref(&eth),
            std::slice::from_ref(&eth),
            &[],
            true,
            true
        ),
        vec![RouteTarget::Default]
    );

    // Plugging in a second adapter switches to per-adapter bound targets.
    assert_eq!(
        select_route_targets(
            &[eth.clone(), wifi.clone()],
            &[eth.clone(), wifi.clone()],
            &[],
            true,
            true
        ),
        vec![RouteTarget::Bound(eth_ip), RouteTarget::Bound(wifi_ip)]
    );

    // Disabling Wi-Fi keeps only Ethernet bound.
    assert_eq!(
        select_route_targets(
            &[eth.clone(), wifi.clone()],
            std::slice::from_ref(&eth),
            std::slice::from_ref(&wifi.id),
            true,
            true
        ),
        vec![RouteTarget::Bound(eth_ip)]
    );

    // Disabling all adapters yields no targets (never leaks onto excluded NICs).
    assert!(
        select_route_targets(
            &[eth.clone(), wifi.clone()],
            &[],
            &[eth.id.clone(), wifi.id.clone()],
            true,
            true
        )
        .is_empty()
    );

    // Unplugging the only enabled adapter while another stays disabled yields no targets.
    assert!(
        select_route_targets(
            std::slice::from_ref(&wifi),
            &[],
            std::slice::from_ref(&wifi.id),
            true,
            true
        )
        .is_empty()
    );
}

#[tokio::test]
async fn route_watcher_reacts_to_events_and_polling_without_dropping_on_errors() {
    let state = Arc::new(Mutex::new(Some(vec![RouteTarget::Default])));
    let (_stop_tx, stop_rx) = watch::channel(StopKind::Running);
    let (done_tx, done_rx) = watch::channel(false);

    let initial = vec![RouteClient {
        id: RouteTarget::Default.id(),
        client: reqwest::Client::builder().no_proxy().build().unwrap(),
    }];
    let resolver_state = state.clone();
    let mut rx = spawn_route_watcher(
        initial,
        move || resolver_state.lock().unwrap().clone(),
        Duration::from_millis(80),
        stop_rx,
        done_rx,
    );

    // 1. Immediate reaction to prefs-updated event.
    let ip_a: IpAddr = "127.0.0.1".parse().unwrap();
    let ip_b: IpAddr = "127.0.0.2".parse().unwrap();
    *state.lock().unwrap() = Some(vec![RouteTarget::Bound(ip_a), RouteTarget::Bound(ip_b)]);
    events::emit("prefs-updated", ());
    tokio::time::timeout(Duration::from_secs(2), rx.changed())
        .await
        .unwrap()
        .unwrap();
    let ids: Vec<String> = rx
        .borrow_and_update()
        .iter()
        .map(|r| r.id.clone())
        .collect();
    assert_eq!(ids, vec!["ip:127.0.0.1", "ip:127.0.0.2"]);

    // 2. Transient OS query error (None) keeps existing routes intact.
    *state.lock().unwrap() = None;
    events::emit("adapters-updated", ());
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(!rx.has_changed().unwrap());

    // 3. Periodic poll detects interface unplug even without events.
    *state.lock().unwrap() = Some(vec![RouteTarget::Bound(ip_a)]);
    tokio::time::timeout(Duration::from_secs(2), rx.changed())
        .await
        .unwrap()
        .unwrap();
    let ids: Vec<String> = rx
        .borrow_and_update()
        .iter()
        .map(|r| r.id.clone())
        .collect();
    assert_eq!(ids, vec!["ip:127.0.0.1"]);

    let _ = done_tx.send(true);
}

#[tokio::test]
async fn single_stream_download_completes_safely_during_adapter_events() {
    let payload = deterministic_payload(128 * 1024);
    let (url, server) = spawn_range_server(payload.clone(), None, false).await;
    let dir = tempfile::tempdir().unwrap();
    let temp = dir.path().join("single.part");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let (_tx, mut rx) = watch::channel(StopKind::Running);

    let emitter = tokio::spawn(async {
        for _ in 0..5 {
            events::emit("prefs-updated", ());
            events::emit("adapters-updated", ());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });

    download_single(
        &DownloadManager::default(),
        "single",
        &[client],
        &url,
        &temp,
        payload.len() as u64,
        &mut rx,
    )
    .await
    .unwrap();
    emitter.await.unwrap();
    server.abort();
    assert_eq!(fs::read(&temp).unwrap(), payload);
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
            origin: None,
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
