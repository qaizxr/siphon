use std::time::{Duration, Instant};

use siphon_core::share::{ShareState, ShareStatus};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

static TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn token(status: &ShareStatus) -> String {
    status
        .url
        .as_ref()
        .expect("running share server has a url")
        .rsplit('/')
        .next()
        .expect("url has a token")
        .to_string()
}

async fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn read_head(stream: &mut TcpStream) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream.read(&mut chunk).await.expect("read response head");
        assert!(n > 0, "connection closed before response headers");
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            return buf;
        }
    }
}

fn response_body(response: &[u8]) -> &[u8] {
    let split = response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("response has headers");
    &response[split + 4..]
}

async fn approve_upload(state: &ShareState, status: &ShareStatus, name: &str, size: u64) -> String {
    let token = token(status);
    let mut stream = TcpStream::connect(("127.0.0.1", status.port))
        .await
        .expect("connect for approval request");
    let body = serde_json::json!({ "name": name, "size": size }).to_string();
    let request = format!(
        "POST /s/{token}/request-upload HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write approval request");
    let pending_id = {
        let mut id = None;
        assert!(
            wait_until(Duration::from_secs(3), || {
                let status = state.status();
                id = status.pending_uploads.first().map(|p| p.id.clone());
                id.is_some()
            })
            .await,
            "approval request was not listed as pending"
        );
        id.expect("pending id")
    };
    state.decide_upload(&pending_id, true);
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut response))
        .await
        .expect("approval response timed out")
        .expect("read approval response");
    let parsed: serde_json::Value =
        serde_json::from_slice(response_body(&response)).expect("approval response json");
    assert_eq!(parsed["approved"], true);
    parsed["id"].as_str().expect("approval id").to_string()
}

async fn upload_request_head(
    status: &ShareStatus,
    name: &str,
    approval: &str,
    size: usize,
) -> Vec<u8> {
    let token = token(status);
    format!(
        "POST /s/{token}/upload HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Filename: {name}\r\nX-Approval: {approval}\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n"
    )
    .into_bytes()
}

fn upload_dir_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_cancels_active_download_and_isolates_restart() {
    let _guard = TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let file_path = dir.path().join("large.bin");
    let size = 16 * 1024 * 1024usize;
    std::fs::write(&file_path, vec![0x5a; size]).expect("write shared file");

    let state = ShareState::default();
    state.start(Some(true)).await.expect("start share server");
    state
        .add_files(vec![file_path.to_string_lossy().to_string()])
        .expect("add shared file");
    let status = state.status();
    let file_id = status.files[0].id.clone();
    let first_token = token(&status);
    assert!(!first_token.is_empty());

    let mut client = TcpStream::connect(("127.0.0.1", status.port))
        .await
        .expect("connect downloader");
    let request = format!(
        "GET /s/{first_token}/download/{file_id} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    );
    client
        .write_all(request.as_bytes())
        .await
        .expect("write download request");
    let head = tokio::time::timeout(Duration::from_secs(3), read_head(&mut client))
        .await
        .expect("download headers timed out");
    assert!(head.starts_with(b"HTTP/1.1 200 OK\r\n"));

    // Leave the response body unread so the old handler is still streaming when
    // the server is stopped and a new generation is started.
    state.stop();
    assert!(!state.status().running);
    let restarted = state.start(Some(true)).await.expect("restart share server");
    assert!(restarted.running);
    assert_ne!(token(&restarted), first_token);

    let mut drained = Vec::new();
    let drain =
        tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut drained)).await;
    assert!(
        drain.is_ok(),
        "old download connection stayed open after stop and restart"
    );
    assert!(
        drained.len() < size,
        "old download kept sending the entire file after stop"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        state.status().download_count,
        0,
        "old generation download leaked into restarted server"
    );

    // The new generation should serve its own page on loopback.
    let new_token = token(&restarted);
    let mut fresh = TcpStream::connect(("127.0.0.1", restarted.port))
        .await
        .expect("connect restarted server");
    let request =
        format!("GET /s/{new_token} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    fresh
        .write_all(request.as_bytes())
        .await
        .expect("write request to restarted server");
    let head = tokio::time::timeout(Duration::from_secs(3), read_head(&mut fresh))
        .await
        .expect("restarted server response timed out");
    assert!(head.starts_with(b"HTTP/1.1 200 OK\r\n"));
    state.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_cancels_active_upload_and_cleans_partial_file() {
    let _guard = TEST_LOCK.lock().await;
    let uploads = tempfile::tempdir().expect("upload tempdir");
    let state = ShareState::default();
    state
        .set_upload_dir(uploads.path().to_string_lossy().to_string())
        .expect("set upload dir");
    let status = state.start(Some(true)).await.expect("start share server");
    let payload_len = 256 * 1024usize;
    let approval = approve_upload(&state, &status, "partial.bin", payload_len as u64).await;

    let mut client = TcpStream::connect(("127.0.0.1", status.port))
        .await
        .expect("connect uploader");
    client
        .write_all(&upload_request_head(&status, "partial.bin", &approval, payload_len).await)
        .await
        .expect("write upload headers");
    client
        .write_all(&vec![0x11; 4096])
        .await
        .expect("write partial upload body");
    assert!(
        wait_until(Duration::from_secs(3), || {
            !upload_dir_files(uploads.path()).is_empty()
        })
        .await,
        "partial upload temp file was not created"
    );

    state.stop();
    assert!(!state.status().running);

    let mut buf = [0u8; 256];
    let closed = tokio::time::timeout(Duration::from_secs(2), client.read(&mut buf)).await;
    assert!(
        closed.is_ok(),
        "in-flight upload handler survived stop instead of being cancelled"
    );
    assert!(
        wait_until(Duration::from_secs(2), || {
            upload_dir_files(uploads.path()).is_empty()
        })
        .await,
        "partial upload temp file was not cleaned up after stop"
    );
    assert!(state.status().received_files.is_empty());
    assert_eq!(state.status().upload_count, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_cancels_approval_wait_before_restart() {
    let _guard = TEST_LOCK.lock().await;
    let state = ShareState::default();
    let status = state.start(Some(true)).await.expect("start share server");
    let first_token = token(&status);
    let body = serde_json::json!({ "name": "delayed.bin", "size": 1024 }).to_string();

    let mut client = TcpStream::connect(("127.0.0.1", status.port))
        .await
        .expect("connect delayed approval");
    let headers = format!(
        "POST /s/{first_token}/request-upload HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    client
        .write_all(headers.as_bytes())
        .await
        .expect("write approval headers");
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Stop and restart while the old handler is waiting for its request body.
    state.stop();
    let restarted = state.start(Some(true)).await.expect("restart share server");
    assert_ne!(token(&restarted), first_token);

    let _ = client.write_all(body.as_bytes()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        state.status().pending_uploads.is_empty(),
        "old generation approval wait registered into restarted server"
    );

    let mut buf = [0u8; 256];
    let closed = tokio::time::timeout(Duration::from_secs(2), client.read(&mut buf)).await;
    assert!(
        closed.is_ok(),
        "old approval wait connection survived stop and restart"
    );
    state.stop();
}
