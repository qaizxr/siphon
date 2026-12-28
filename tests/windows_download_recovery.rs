//! End-to-end Windows regressions for download recovery, cancellation and
//! deletion safety.
//!
//! These tests only use public `siphon_core::downloads` APIs. They restore
//! handcrafted recovery records from temporary directories, never call
//! `DownloadManager::add`, and pause/cancel/shutdown every worker before it can
//! publish or fail. That keeps working downloads out of the real
//! `%LOCALAPPDATA%\Siphon\settings.json` history and pending folders.
#![cfg(windows)]

mod common;

use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    net::SocketAddr,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use common::wait_until;
use siphon_core::downloads::{DownloadManager, DownloadStatus};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

/// A minimal parsed HTTP/1.1 request line and header map.
#[derive(Debug)]
struct RawRequest {
    method: String,

    headers: HashMap<String, String>,
}

/// Reads one HTTP/1.1 request head from `reader`. Returns `None` on clean EOF.
async fn read_http_request<R>(reader: &mut R) -> Option<RawRequest>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).await.ok()? == 0 {
        return None;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    parts.next()?;
    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await.ok()? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    Some(RawRequest { method, headers })
}

const CHUNK_SIZE: u64 = 2 * 1024 * 1024;

fn test_content(total: usize) -> Vec<u8> {
    (0..total).map(|index| (index % 251) as u8).collect()
}

fn record_json(id: &str, directory: &Path, url: &str, total: u64) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "url": url,
        "filename": "report.bin",
        "directory": directory.to_string_lossy(),
        "destPath": null,
        "totalBytes": total,
        "downloadedBytes": 0,
        "speedBps": 0,
        "status": "paused",
        "error": null,
        "extractedTo": null,
        "createdAt": 1000,
        "merge": false,
        "extractZip": false,
        "media": null
    })
}

fn write_record(pending: &Path, id: &str, directory: &Path, url: &str, total: u64) -> PathBuf {
    let path = pending.join(format!("{id}.json"));
    let record = record_json(id, directory, url, total);
    fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    path
}

fn write_checkpoint(
    partial: &Path,
    state: &Path,
    etag: Option<&str>,
    total: u64,
    completed: &[u64],
    content: &[u8],
) {
    let covered = completed
        .iter()
        .map(|index| (index + 1) * CHUNK_SIZE)
        .max()
        .unwrap_or(0)
        .min(total) as usize;
    fs::write(partial, &content[..covered]).unwrap();
    let checkpoint = serde_json::json!({
        "etag": etag,
        "verified_untagged": false,
        "total": total,
        "chunk_size": CHUNK_SIZE,
        "completed": completed,
    });
    fs::write(state, serde_json::to_vec(&checkpoint).unwrap()).unwrap();
}

fn read_completed_chunks(state_path: &Path) -> Vec<u64> {
    let state: serde_json::Value = serde_json::from_slice(&fs::read(state_path).unwrap()).unwrap();
    let mut completed: Vec<u64> = state["completed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_u64().unwrap())
        .collect();
    completed.sort_unstable();
    completed
}

#[derive(Debug)]
struct RequestLog {
    method: String,
    range: Option<(u64, u64)>,
}

struct RangeServer {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<RequestLog>>>,
    accept_task: JoinHandle<()>,
    connection_tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl RangeServer {
    async fn start(
        content: Vec<u8>,
        etag: &'static str,
        filename: &'static str,
        stalled_chunks: impl IntoIterator<Item = u64>,
    ) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let content = Arc::new(content);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stalled_chunks: Arc<HashSet<u64>> = Arc::new(stalled_chunks.into_iter().collect());
        let connection_tasks = Arc::new(Mutex::new(Vec::new()));
        let accept_requests = requests.clone();
        let accept_connections = connection_tasks.clone();
        let accept_task = tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _)) => {
                        let content = content.clone();
                        let requests = accept_requests.clone();
                        let stalled_chunks = stalled_chunks.clone();
                        let task = tokio::spawn(async move {
                            serve_range_connection(
                                stream,
                                content,
                                etag,
                                filename,
                                stalled_chunks,
                                requests,
                            )
                            .await;
                        });
                        accept_connections.lock().unwrap().push(task);
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
        });
        Self {
            addr,
            requests,
            accept_task,
            connection_tasks,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    fn log(&self) -> Vec<(String, Option<(u64, u64)>)> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .map(|entry| (entry.method.clone(), entry.range))
            .collect()
    }
}

impl Drop for RangeServer {
    fn drop(&mut self) {
        self.accept_task.abort();
        for task in self.connection_tasks.lock().unwrap().drain(..) {
            task.abort();
        }
    }
}

async fn serve_range_connection(
    stream: TcpStream,
    content: Arc<Vec<u8>>,
    etag: &'static str,
    filename: &'static str,
    stalled_chunks: Arc<HashSet<u64>>,
    requests: Arc<Mutex<Vec<RequestLog>>>,
) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let Some(request) = read_http_request(&mut reader).await else {
        return;
    };
    let range = request
        .headers
        .get("range")
        .and_then(|value| parse_range(value));
    requests.lock().unwrap().push(RequestLog {
        method: request.method,
        range,
    });

    let total = content.len() as u64;
    let (start, end) = match range {
        Some((start, end)) if start <= end && end < total => (start, end),
        Some(_) => {
            let head = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = write_half.write_all(head.as_bytes()).await;
            let _ = write_half.flush().await;
            return;
        }
        None => (0, total.saturating_sub(1)),
    };
    let len = if total == 0 { 0 } else { end - start + 1 };
    let status = if range.is_some() {
        "206 Partial Content"
    } else {
        "200 OK"
    };
    let content_range = if range.is_some() {
        format!("Content-Range: bytes {start}-{end}/{total}\r\n")
    } else {
        String::new()
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"{filename}\"\r\nAccept-Ranges: bytes\r\nETag: {etag}\r\n{content_range}Content-Length: {len}\r\nConnection: close\r\n\r\n"
    );
    if write_half.write_all(head.as_bytes()).await.is_err() || write_half.flush().await.is_err() {
        return;
    }
    let stalls = len > 1 && stalled_chunks.contains(&(start / CHUNK_SIZE));
    if stalls {
        std::future::pending::<()>().await;
    }
    if len > 0
        && (write_half
            .write_all(&content[start as usize..=end as usize])
            .await
            .is_err()
            || write_half.flush().await.is_err())
    {
        return;
    }
    let _ = write_half.shutdown().await;
}

fn parse_range(value: &str) -> Option<(u64, u64)> {
    let spec = value.trim().strip_prefix("bytes=")?;
    let (start, end) = spec.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?))
}

async fn wait_for_range_request(server: &RangeServer, wanted: (u64, u64)) {
    let requests = server.requests.clone();
    wait_until(
        Duration::from_secs(10),
        &format!("range request {wanted:?}"),
        move || {
            requests
                .lock()
                .unwrap()
                .iter()
                .any(|entry| entry.range == Some(wanted))
        },
    )
    .await;
}

#[tokio::test]
async fn weak_etag_uses_one_full_get_and_preserves_checkpoint_on_interruption() {
    for saved in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let pending = root.path().join("pending");
        let files = root.path().join("files");
        fs::create_dir_all(&pending).unwrap();
        fs::create_dir_all(&files).unwrap();
        let id = "aabbccdd";
        let total = CHUNK_SIZE * 2;
        let partial = files.join(format!(".siphon-{id}.part"));
        let state = files.join(format!(".siphon-{id}.state.json"));
        if saved {
            write_checkpoint(
                &partial,
                &state,
                Some("\"old\""),
                total,
                &[0],
                &vec![1; total as usize],
            );
        }
        let before = (fs::read(&partial).ok(), fs::read(&state).ok());
        let server =
            RangeServer::start(vec![2; total as usize], "W/\"new\"", "changed.bin", [0, 1]).await;
        write_record(&pending, id, &files, &server.url("/changed.bin"), total);
        let manager = DownloadManager::default();
        // Recovery requires a partial even when no bytes have been downloaded.
        if !saved {
            fs::write(&partial, []).unwrap();
        }
        assert!(manager.restore_from(&pending));
        if !saved {
            fs::remove_file(&partial).unwrap();
        }
        manager.resume(id).unwrap();
        wait_until(Duration::from_secs(10), "request after probe", || {
            server.log().len() >= 2
        })
        .await;
        tokio::time::timeout(Duration::from_secs(10), manager.shutdown())
            .await
            .unwrap();
        assert_eq!(
            server.log(),
            vec![("GET".into(), Some((0, 0))), ("GET".into(), None)]
        );
        assert!((fs::read(&partial).ok(), fs::read(&state).ok()) == before);
        assert_eq!(
            fs::read_dir(&files).unwrap().count(),
            if saved { 2 } else { 0 }
        );
    }
}

#[tokio::test]
async fn restore_resumes_only_missing_ranges_and_shutdown_flushes_checkpoint() {
    let root = tempfile::tempdir().unwrap();
    let pending = root.path().join("pending");
    let files = root.path().join("files");
    fs::create_dir_all(&pending).unwrap();
    fs::create_dir_all(&files).unwrap();

    let id = "a1b2c3d4";
    let total = 2 * CHUNK_SIZE + 17;
    let content = test_content(total as usize);
    let partial = files.join(format!(".siphon-{id}.part"));
    let state = files.join(format!(".siphon-{id}.state.json"));
    write_checkpoint(&partial, &state, Some("\"v1\""), total, &[0], &content);

    let server = RangeServer::start(content.clone(), "\"v1\"", "resume.bin", [2]).await;
    write_record(&pending, id, &files, &server.url("/resume.bin"), total);

    let manager = DownloadManager::default();
    assert!(manager.restore_from(&pending));
    let restored = manager.get(id).expect("valid record is restored");
    assert_eq!(restored.status, DownloadStatus::Paused);
    assert_eq!(restored.downloaded_bytes, CHUNK_SIZE);
    assert_eq!(restored.total_bytes, total);

    manager.resume(id).unwrap();
    wait_for_range_request(&server, (CHUNK_SIZE, 2 * CHUNK_SIZE - 1)).await;
    wait_for_range_request(&server, (2 * CHUNK_SIZE, total - 1)).await;
    wait_until(
        Duration::from_secs(10),
        "resumed download to commit saved chunk plus fetched chunk",
        || {
            manager
                .get(id)
                .is_some_and(|item| item.downloaded_bytes >= 2 * CHUNK_SIZE)
        },
    )
    .await;

    tokio::time::timeout(Duration::from_secs(10), manager.shutdown())
        .await
        .expect("shutdown must interrupt a stalled response");

    let stopped = manager.get(id).expect("task stays listed after shutdown");
    assert_eq!(stopped.status, DownloadStatus::Paused);
    assert_eq!(stopped.downloaded_bytes, 2 * CHUNK_SIZE);
    assert_eq!(stopped.total_bytes, total);
    assert!(stopped.error.is_none());
    assert_eq!(read_completed_chunks(&state), vec![0, 1]);
    let saved_state: serde_json::Value =
        serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
    assert_eq!(saved_state["total"].as_u64(), Some(total));
    assert_eq!(saved_state["chunk_size"].as_u64(), Some(CHUNK_SIZE));
    assert_eq!(saved_state["etag"].as_str(), Some("\"v1\""));
    let partial_bytes = fs::read(&partial).unwrap();
    assert_eq!(partial_bytes.len(), (2 * CHUNK_SIZE) as usize);
    assert_eq!(
        partial_bytes.as_slice(),
        &content[..2 * CHUNK_SIZE as usize]
    );

    let log = server.log();
    assert!(
        log.iter().all(|(method, _)| method == "GET"),
        "unexpected request method in {log:?}"
    );
    assert_eq!(
        log.iter()
            .filter(|(_, range)| *range == Some((0, 0)))
            .count(),
        1,
        "exactly one probe request expected: {log:?}"
    );
    assert!(
        log.iter()
            .any(|(_, range)| *range == Some((CHUNK_SIZE, 2 * CHUNK_SIZE - 1))),
        "missing chunk 1 request: {log:?}"
    );
    assert!(
        log.iter()
            .any(|(_, range)| *range == Some((2 * CHUNK_SIZE, total - 1))),
        "missing chunk 2 request: {log:?}"
    );
    assert!(
        log.iter().all(|(_, range)| match range {
            Some((0, 0)) => true,
            Some((start, _)) => *start >= CHUNK_SIZE,
            None => false,
        }),
        "saved chunk 0 must not be fetched again: {log:?}"
    );

    server.requests.lock().unwrap().clear();
    drop(manager);

    let refreshed = DownloadManager::default();
    assert!(refreshed.restore_from(&pending));
    let restored_again = refreshed.get(id).expect("checkpoint survives restart");
    assert_eq!(restored_again.status, DownloadStatus::Paused);
    assert_eq!(restored_again.downloaded_bytes, 2 * CHUNK_SIZE);
    assert_eq!(restored_again.total_bytes, total);

    // Cancel with a live response stalled on the last missing chunk.
    refreshed.resume(id).unwrap();
    wait_for_range_request(&server, (2 * CHUNK_SIZE, total - 1)).await;
    assert_eq!(
        refreshed.get(id).unwrap().status,
        DownloadStatus::Downloading
    );
    refreshed.cancel(id).unwrap();
    assert_eq!(refreshed.get(id).unwrap().status, DownloadStatus::Cancelled);
    tokio::time::timeout(Duration::from_secs(10), refreshed.remove(id, true))
        .await
        .expect("cancelled worker must release file handles")
        .unwrap();
    assert!(refreshed.get(id).is_none());
    assert!(!partial.exists());
    assert!(!state.exists());
    assert!(!pending.join(format!("{id}.json")).exists());
    assert!(!pending.join(format!("{id}.lock")).exists());
}

#[tokio::test]
async fn blocked_cleanup_preserves_artifacts_and_retry_deletes_only_matching_files() {
    let root = tempfile::tempdir().unwrap();
    let pending = root.path().join("pending");
    let files = root.path().join("files");
    fs::create_dir_all(&pending).unwrap();
    fs::create_dir_all(&files).unwrap();

    let id = "00c0ffee";
    let other = "00c0ffef";
    let total = CHUNK_SIZE + 7;
    let content = test_content(total as usize);
    let partial = files.join(format!(".siphon-{id}.part"));
    let state = files.join(format!(".siphon-{id}.state.json"));
    write_checkpoint(&partial, &state, Some("\"v1\""), total, &[0], &content);
    let legacy_partial = files.join(format!(".leach-{id}.part"));
    let legacy_state = files.join(format!(".leach-{id}.state.json"));
    fs::write(&legacy_partial, b"legacy-partial").unwrap();
    fs::write(&legacy_state, b"{\"total\":1}").unwrap();
    write_record(&pending, id, &files, "http://127.0.0.1:9/unused.bin", total);

    let kept: Vec<(PathBuf, Vec<u8>)> = vec![
        (files.join("notes.txt"), b"keep me".to_vec()),
        (
            files.join(format!(".siphon-{other}.part")),
            b"other partial".to_vec(),
        ),
        (
            files.join(format!(".siphon-{other}.state.json")),
            b"{\"other\":true}".to_vec(),
        ),
        (
            files.join(format!(".leach-{other}.part")),
            b"other legacy".to_vec(),
        ),
        (
            files.join(format!(".siphon-{id}.part.bak")),
            b"backup".to_vec(),
        ),
        (
            files.join(format!(".siphon-{id}.state.json.keep")),
            b"keep state".to_vec(),
        ),
        (files.join(format!("{id}.part")), b"not hidden".to_vec()),
    ];
    for (path, bytes) in &kept {
        fs::write(path, bytes).unwrap();
    }

    let manager = DownloadManager::default();
    assert!(manager.restore_from(&pending));
    assert_eq!(manager.get(id).unwrap().status, DownloadStatus::Paused);

    // Hold the partial without FILE_SHARE_DELETE so Windows rejects cleanup.
    let blocker = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&partial)
        .unwrap();
    let error = manager
        .remove(id, true)
        .await
        .expect_err("blocked partial removal must fail");
    assert!(error.contains("Could not remove"), "{error}");
    assert!(
        error.contains(&partial.display().to_string()),
        "error should name the blocked path: {error}"
    );

    let failed = manager
        .get(id)
        .expect("failed cleanup reinserts the download task");
    assert_eq!(failed.status, DownloadStatus::Failed);
    assert_eq!(failed.speed_bps, 0);
    assert_eq!(failed.error.as_deref(), Some(error.as_str()));
    assert!(partial.exists());
    assert!(state.exists());
    assert!(legacy_partial.exists());
    assert!(legacy_state.exists());
    assert!(pending.join(format!("{id}.json")).exists());
    assert!(pending.join(format!("{id}.lock")).exists());
    for (path, bytes) in &kept {
        assert!(path.exists(), "kept file disappeared: {}", path.display());
        assert_eq!(&fs::read(path).unwrap(), bytes);
    }

    drop(blocker);
    manager
        .remove(id, true)
        .await
        .expect("retry succeeds after the blocking handle closes");
    assert!(manager.get(id).is_none());
    assert!(!partial.exists());
    assert!(!state.exists());
    assert!(!legacy_partial.exists());
    assert!(!legacy_state.exists());
    assert!(!pending.join(format!("{id}.json")).exists());
    assert!(!pending.join(format!("{id}.lock")).exists());
    for (path, bytes) in &kept {
        assert!(path.exists(), "kept file disappeared: {}", path.display());
        assert_eq!(&fs::read(path).unwrap(), bytes);
    }
}

#[tokio::test]
async fn remove_without_deleting_files_keeps_user_data_and_forgets_recovery() {
    let root = tempfile::tempdir().unwrap();
    let pending = root.path().join("pending");
    let files = root.path().join("files");
    fs::create_dir_all(&pending).unwrap();
    fs::create_dir_all(&files).unwrap();

    let id = "ab12cd34";
    let total = CHUNK_SIZE + 1;
    let content = test_content(total as usize);
    let partial = files.join(format!(".siphon-{id}.part"));
    let state = files.join(format!(".siphon-{id}.state.json"));
    write_checkpoint(&partial, &state, None, total, &[0], &content);
    let destination = files.join("report.bin");
    fs::write(&destination, b"existing report").unwrap();
    let unrelated = files.join("unrelated.txt");
    fs::write(&unrelated, b"keep").unwrap();
    write_record(&pending, id, &files, "http://127.0.0.1:9/unused.bin", total);

    let manager = DownloadManager::default();
    assert!(manager.restore_from(&pending));
    assert_eq!(manager.get(id).unwrap().status, DownloadStatus::Paused);
    manager.remove(id, false).await.unwrap();

    assert!(manager.get(id).is_none());
    assert_eq!(fs::read(destination).unwrap(), b"existing report");
    assert_eq!(fs::read(unrelated).unwrap(), b"keep");
    drop(manager);
    assert!(!DownloadManager::default().restore_from(&pending));
    assert!(!pending.join(format!("{id}.json")).exists());
    assert!(!pending.join(format!("{id}.lock")).exists());
}

#[tokio::test]
async fn restore_excludes_corrupt_foreign_locked_and_media_records_and_prunes_stale_ones() {
    let root = tempfile::tempdir().unwrap();
    let pending = root.path().join("pending");
    let files = root.path().join("files");
    fs::create_dir_all(&pending).unwrap();
    fs::create_dir_all(&files).unwrap();

    let total = 2 * CHUNK_SIZE;
    let content = test_content(total as usize);

    let valid = "a1b2c3d4";
    write_checkpoint(
        &files.join(format!(".siphon-{valid}.part")),
        &files.join(format!(".siphon-{valid}.state.json")),
        Some("\"v1\""),
        total,
        &[0],
        &content,
    );
    write_record(&pending, valid, &files, "http://127.0.0.1:9/valid", total);

    let locked = "e5f6a7b8";
    let locked_partial = files.join(format!(".siphon-{locked}.part"));
    let locked_state = files.join(format!(".siphon-{locked}.state.json"));
    write_checkpoint(
        &locked_partial,
        &locked_state,
        Some("\"v1\""),
        total,
        &[0],
        &content,
    );
    write_record(&pending, locked, &files, "http://127.0.0.1:9/locked", total);
    let locked_guard = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(pending.join(format!("{locked}.lock")))
        .unwrap();
    locked_guard.try_lock().expect("hold recovery lock");

    let corrupt = "b2c3d4e5";
    fs::write(pending.join(format!("{corrupt}.json")), b"{not json").unwrap();

    let mismatched_stem = pending.join("c3d4e5f6.json");
    fs::write(
        &mismatched_stem,
        serde_json::to_vec(&record_json(
            "d4e5f6a7",
            &files,
            "http://127.0.0.1:9/mismatch",
            total,
        ))
        .unwrap(),
    )
    .unwrap();

    let non_hex = "not-hex";
    write_record(
        &pending,
        non_hex,
        &files,
        "http://127.0.0.1:9/nonhex",
        total,
    );

    let media = "a7b8c9d0";
    let media_record = serde_json::json!({
        "id": media,
        "url": "http://127.0.0.1:9/media",
        "filename": "clip.mp4",
        "directory": files.to_string_lossy(),
        "destPath": null,
        "totalBytes": total,
        "downloadedBytes": 0,
        "speedBps": 0,
        "status": "downloading",
        "error": null,
        "extractedTo": null,
        "createdAt": 1000,
        "merge": false,
        "extractZip": false,
        "media": {
            "format": "mp4",
            "quality": "best",
            "playlist": false,
            "subtitles": "",
            "metadata": false,
            "thumbnail": false
        }
    });
    fs::write(
        pending.join(format!("{media}.json")),
        serde_json::to_vec(&media_record).unwrap(),
    )
    .unwrap();

    let stale = "f6a7b8c9";
    let stale_new_state = files.join(format!(".siphon-{stale}.state.json"));
    let stale_old_state = files.join(format!(".leach-{stale}.state.json"));
    let stale_neighbor = files.join("stale-neighbor.txt");
    fs::write(&stale_new_state, b"{}").unwrap();
    fs::write(&stale_old_state, b"{}").unwrap();
    fs::write(&stale_neighbor, b"keep").unwrap();
    write_record(&pending, stale, &files, "http://127.0.0.1:9/stale", total);

    let manager = DownloadManager::default();
    assert!(manager.restore_from(&pending));
    let restored_ids: Vec<String> = manager.list().into_iter().map(|item| item.id).collect();
    assert_eq!(restored_ids, vec![valid.to_string()]);
    let restored = manager.get(valid).unwrap();
    assert_eq!(restored.status, DownloadStatus::Paused);
    assert_eq!(restored.downloaded_bytes, CHUNK_SIZE);
    assert_eq!(restored.total_bytes, total);

    assert!(manager.get(locked).is_none());
    assert!(manager.get(corrupt).is_none());
    assert!(manager.get("d4e5f6a7").is_none());
    assert!(manager.get(non_hex).is_none());
    assert!(manager.get(media).is_none());
    assert!(manager.get(stale).is_none());

    assert!(!pending.join(format!("{stale}.json")).exists());
    assert!(!pending.join(format!("{stale}.lock")).exists());
    assert!(!stale_new_state.exists());
    assert!(!stale_old_state.exists());
    assert!(stale_neighbor.exists());
    assert!(pending.join(format!("{corrupt}.json")).exists());
    assert!(mismatched_stem.exists());
    assert!(pending.join(format!("{non_hex}.json")).exists());
    assert!(pending.join(format!("{media}.json")).exists());
    assert!(pending.join(format!("{locked}.json")).exists());
    assert!(locked_partial.exists());
    assert!(locked_state.exists());

    drop(locked_guard);
    drop(manager);

    let second = DownloadManager::default();
    assert!(second.restore_from(&pending));
    let second_ids: Vec<String> = second.list().into_iter().map(|item| item.id).collect();
    assert_eq!(second_ids.len(), 2, "{second_ids:?}");
    assert!(second_ids.contains(&valid.to_string()));
    assert!(second_ids.contains(&locked.to_string()));
    assert_eq!(second.get(locked).unwrap().status, DownloadStatus::Paused);
    assert_eq!(second.get(locked).unwrap().downloaded_bytes, CHUNK_SIZE);
    assert!(second.get(stale).is_none());
    assert!(second.get(corrupt).is_none());
}
