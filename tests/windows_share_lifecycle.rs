//! End-to-end Windows regressions for LAN sharing: token rotation, rate
//! limiting, file serving, range handling and the upload approval protocol.
//!
//! The share server always binds this machine's interfaces as the real app
//! does, but every request is made over loopback. Uploads are never completed
//! successfully (completion writes to the real history file), and the upload
//! folder is always an explicit temporary directory.
#![cfg(windows)]

mod common;

use std::{fs, net::SocketAddr, time::Duration};

use common::wait_until;
use siphon_core::share::{PendingShareUpload, ShareState};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

// Serialize listener shutdown checks because every server tries the same port first.
static SERVER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Sends a raw HTTP request to `127.0.0.1:port`, half-closes the request
/// stream, and reads the complete response. The returned tuple is
/// `(status+headers, body)`.
async fn raw_http_request(port: u16, request: &[u8]) -> (String, Vec<u8>) {
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect to share server");
    let (mut read_half, mut write_half) = stream.into_split();
    write_half
        .write_all(request)
        .await
        .expect("write raw request");
    write_half.shutdown().await.expect("half-close raw request");
    let mut response = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(15),
        read_half.read_to_end(&mut response),
    )
    .await
    .expect("share response timed out")
    .expect("read raw response");
    split_response(&response)
}

fn request(method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut text = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    for (name, value) in headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    text.push_str("\r\n");
    let mut bytes = text.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

fn split_response(raw: &[u8]) -> (String, Vec<u8>) {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap_or_else(|| {
            panic!(
                "response is missing a header terminator: {:?}",
                String::from_utf8_lossy(raw)
            )
        });
    let head = String::from_utf8(raw[..split].to_vec()).expect("response head is UTF-8");
    (head, raw[split + 4..].to_vec())
}

fn status_code(head: &str) -> u16 {
    head.lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("invalid HTTP status line: {head:?}"))
}

fn header<'a>(head: &'a str, wanted: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case(wanted).then(|| value.trim())
    })
}

fn assert_status(response: &(String, Vec<u8>), expected: u16) -> String {
    let actual = status_code(&response.0);
    let body = String::from_utf8_lossy(&response.1);
    assert_eq!(
        actual, expected,
        "unexpected status; head:\n{}\nbody: {body}",
        response.0
    );
    body.into_owned()
}

fn token_from_url(url: &str) -> &str {
    url.split_once("/s/")
        .map(|(_, token)| token)
        .expect("share URL contains /s/{token}")
}

fn local_addr(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

async fn wait_port_closed(port: u16) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if TcpStream::connect(local_addr(port)).await.is_err() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "share listener on port {port} did not close"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn open_exchange(
    port: u16,
    request_bytes: Vec<u8>,
) -> (
    tokio::net::tcp::OwnedWriteHalf,
    tokio::task::JoinHandle<(String, Vec<u8>)>,
) {
    let stream = TcpStream::connect(local_addr(port))
        .await
        .expect("connect to share server");
    let (mut read_half, mut write_half) = stream.into_split();
    write_half
        .write_all(&request_bytes)
        .await
        .expect("write request head and body");
    write_half.flush().await.expect("flush request");
    let reader = tokio::spawn(async move {
        let mut raw = Vec::new();
        tokio::time::timeout(Duration::from_secs(15), read_half.read_to_end(&mut raw))
            .await
            .expect("share response timed out")
            .expect("read HTTP response");
        split_response(&raw)
    });
    (write_half, reader)
}

async fn wait_pending(state: &ShareState, name: &str, size: u64) -> PendingShareUpload {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(pending) = state
            .status()
            .pending_uploads
            .into_iter()
            .find(|pending| pending.name == name && pending.size == size)
        {
            return pending;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for pending upload {name:?} ({size} bytes)"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn share_start_stop_rotates_tokens_and_resets_bad_token_budget() {
    let _server = SERVER.lock().await;
    let state = ShareState::default();
    let started = state.start(Some(false)).await.expect("start share server");
    assert!(started.running);
    assert!(!started.allow_upload);
    assert_ne!(started.port, 0);
    let first_port = started.port;
    let first_url = started.url.clone().expect("running share exposes a URL");
    let first_token = token_from_url(&first_url).to_string();

    let page = raw_http_request(
        first_port,
        &request("GET", &format!("/s/{first_token}"), &[], &[]),
    )
    .await;
    let html = assert_status(&page, 200);
    assert!(html.contains("No files shared yet"));
    assert!(
        !html.contains("/request-upload"),
        "upload form must be hidden when uploads are disabled"
    );

    // Browser background probes must return 404 without spending the
    // invalid-token budget.
    for _ in 0..12 {
        for probe in ["/favicon.ico", "/robots.txt", "/apple-touch-icon.png"] {
            let response = raw_http_request(first_port, &request("GET", probe, &[], &[])).await;
            assert_status(&response, 404);
        }
    }
    let page = raw_http_request(
        first_port,
        &request("GET", &format!("/s/{first_token}"), &[], &[]),
    )
    .await;
    assert_status(&page, 200);

    // Ten invalid requests in one window are answered 404; the next one is
    // rate limited, including a valid request from the same address.
    for attempt in 1..=10 {
        let response = raw_http_request(
            first_port,
            &request("GET", &format!("/s/wrong-{attempt}"), &[], &[]),
        )
        .await;
        assert_status(&response, 404);
    }
    let limited = raw_http_request(first_port, &request("GET", "/s/wrong-final", &[], &[])).await;
    assert_status(&limited, 429);
    let valid_but_limited = raw_http_request(
        first_port,
        &request("GET", &format!("/s/{first_token}"), &[], &[]),
    )
    .await;
    assert_status(&valid_but_limited, 429);

    state.stop();
    assert!(!state.status().running);
    assert!(state.status().urls.is_empty());
    wait_port_closed(first_port).await;

    let restarted = state
        .start(Some(false))
        .await
        .expect("restart share server");
    assert!(restarted.running);
    assert!(!restarted.allow_upload);
    let second_url = restarted.url.clone().expect("restarted server has a URL");
    let second_token = token_from_url(&second_url).to_string();
    assert_ne!(
        first_token, second_token,
        "restart must rotate the share token"
    );

    let old_token = raw_http_request(
        restarted.port,
        &request("GET", &format!("/s/{first_token}"), &[], &[]),
    )
    .await;
    assert_status(&old_token, 404);
    let new_token = raw_http_request(
        restarted.port,
        &request("GET", &format!("/s/{second_token}"), &[], &[]),
    )
    .await;
    assert_status(&new_token, 200);

    // Restart must clear the previous bad-token budget: only one invalid
    // attempt has been made on the new generation so far.
    for attempt in 1..=8 {
        let response = raw_http_request(
            restarted.port,
            &request("GET", &format!("/s/bad-after-restart-{attempt}"), &[], &[]),
        )
        .await;
        assert_status(&response, 404);
    }

    state.stop();
    wait_port_closed(restarted.port).await;
}

#[tokio::test]
async fn share_downloads_ranges_head_and_eof_only_counting() {
    let _server = SERVER.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let dir_a = temp.path().join("a");
    let dir_b = temp.path().join("b");
    let empty_dir = temp.path().join("folder");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();
    fs::create_dir_all(&empty_dir).unwrap();

    let content: Vec<u8> = (0..32).map(|index| (index * 7 % 251) as u8).collect();
    let file_a = dir_a.join("same-name.txt");
    let file_b = dir_b.join("same-name.txt");
    let file_special = temp.path().join("notes & drafts.txt");
    let empty_file = temp.path().join("empty.bin");
    fs::write(&file_a, &content).unwrap();
    fs::write(&file_b, b"second-file").unwrap();
    fs::write(&file_special, b"hello").unwrap();
    fs::write(&empty_file, b"").unwrap();

    let state = ShareState::default();
    let added = state
        .add_files(vec![
            file_a.to_string_lossy().into_owned(),
            file_a.to_string_lossy().into_owned(),
            temp.path()
                .join("missing.bin")
                .to_string_lossy()
                .into_owned(),
            empty_dir.to_string_lossy().into_owned(),
            file_b.to_string_lossy().into_owned(),
            file_special.to_string_lossy().into_owned(),
        ])
        .expect("add share files");
    assert_eq!(
        added.files.len(),
        3,
        "duplicates, folders and missing files are skipped"
    );
    let id_a = added
        .files
        .iter()
        .find(|file| file.path == file_a.to_string_lossy())
        .unwrap()
        .id
        .clone();
    let id_b = added
        .files
        .iter()
        .find(|file| file.path == file_b.to_string_lossy())
        .unwrap()
        .id
        .clone();
    let id_special = added
        .files
        .iter()
        .find(|file| file.path == file_special.to_string_lossy())
        .unwrap()
        .id
        .clone();
    assert_ne!(id_a, id_b);
    for file in &added.files {
        assert_eq!(file.id.len(), 32, "file ids are 128-bit hex");
        assert!(file.id.chars().all(|ch| ch.is_ascii_hexdigit()));
    }

    let started = state.start(Some(false)).await.expect("start share server");
    let port = started.port;
    let token = token_from_url(started.url.as_deref().unwrap()).to_string();

    let page = raw_http_request(port, &request("GET", &format!("/s/{token}"), &[], &[])).await;
    let html = assert_status(&page, 200);
    for id in [&id_a, &id_b, &id_special] {
        let link = format!(r#"href="/s/{token}/download/{id}""#);
        assert!(html.contains(&link), "page is missing {link}");
    }
    assert!(html.contains("notes &amp; drafts.txt"));

    let full = raw_http_request(
        port,
        &request("GET", &format!("/s/{token}/download/{id_a}"), &[], &[]),
    )
    .await;
    assert_status(&full, 200);
    assert_eq!(full.1, content);
    let disposition = header(&full.0, "content-disposition").unwrap();
    assert!(
        disposition.contains(r#"filename="same-name.txt""#),
        "{disposition}"
    );
    assert!(
        disposition.contains("filename*=UTF-8''same-name.txt"),
        "{disposition}"
    );
    assert_eq!(header(&full.0, "accept-ranges"), Some("bytes"));
    assert_eq!(header(&full.0, "content-length"), Some("32"));
    assert_eq!(state.status().download_count, 1);

    // HEAD returns headers and no body, and cannot count as a completed download.
    let head = raw_http_request(
        port,
        &request("HEAD", &format!("/s/{token}/download/{id_a}"), &[], &[]),
    )
    .await;
    assert_status(&head, 200);
    assert!(head.1.is_empty());
    assert_eq!(header(&head.0, "content-length"), Some("32"));
    assert_eq!(state.status().download_count, 1);

    // A probe range on byte 0 succeeds but does not reach EOF.
    let probe = raw_http_request(
        port,
        &request(
            "GET",
            &format!("/s/{token}/download/{id_a}"),
            &[("Range", "bytes=0-0")],
            &[],
        ),
    )
    .await;
    assert_status(&probe, 206);
    assert_eq!(probe.1, content[..1]);
    assert_eq!(header(&probe.0, "content-range"), Some("bytes 0-0/32"));
    assert_eq!(state.status().download_count, 1);

    // Open-ended, suffix and capped ranges that reach EOF each count once.
    let open_ended = raw_http_request(
        port,
        &request(
            "GET",
            &format!("/s/{token}/download/{id_a}"),
            &[("Range", "bytes=4-")],
            &[],
        ),
    )
    .await;
    assert_status(&open_ended, 206);
    assert_eq!(open_ended.1, content[4..]);
    assert_eq!(
        header(&open_ended.0, "content-range"),
        Some("bytes 4-31/32")
    );
    assert_eq!(state.status().download_count, 2);

    let suffix = raw_http_request(
        port,
        &request(
            "GET",
            &format!("/s/{token}/download/{id_a}"),
            &[("Range", "bytes=-4")],
            &[],
        ),
    )
    .await;
    assert_status(&suffix, 206);
    assert_eq!(suffix.1, content[28..]);
    assert_eq!(header(&suffix.0, "content-range"), Some("bytes 28-31/32"));
    assert_eq!(state.status().download_count, 3);

    let middle = raw_http_request(
        port,
        &request(
            "GET",
            &format!("/s/{token}/download/{id_a}"),
            &[("Range", "bytes=2-5")],
            &[],
        ),
    )
    .await;
    assert_status(&middle, 206);
    assert_eq!(middle.1, content[2..=5]);
    assert_eq!(state.status().download_count, 3);

    let capped = raw_http_request(
        port,
        &request(
            "GET",
            &format!("/s/{token}/download/{id_a}"),
            &[("Range", "bytes=0-99")],
            &[],
        ),
    )
    .await;
    assert_status(&capped, 206);
    assert_eq!(capped.1, content);
    assert_eq!(header(&capped.0, "content-range"), Some("bytes 0-31/32"));
    assert_eq!(state.status().download_count, 4);

    for range in ["bytes=32-", "bytes=5-3", "bytes=-0", "bytes=50-60"] {
        let rejected = raw_http_request(
            port,
            &request(
                "GET",
                &format!("/s/{token}/download/{id_a}"),
                &[("Range", range)],
                &[],
            ),
        )
        .await;
        assert_status(&rejected, 416);
        assert_eq!(
            header(&rejected.0, "content-range"),
            Some("bytes */32"),
            "range {range}"
        );
        assert_eq!(state.status().download_count, 4, "range {range}");
    }

    // Multiple ranges are not supported; they fall back to a full 200 transfer.
    let multi = raw_http_request(
        port,
        &request(
            "GET",
            &format!("/s/{token}/download/{id_a}"),
            &[("Range", "bytes=0-1,4-5")],
            &[],
        ),
    )
    .await;
    assert_status(&multi, 200);
    assert_eq!(multi.1, content);
    assert_eq!(state.status().download_count, 5);

    let unknown = raw_http_request(
        port,
        &request("GET", &format!("/s/{token}/download/not-a-file"), &[], &[]),
    )
    .await;
    assert_eq!(assert_status(&unknown, 404), "File not found");
    assert_eq!(state.status().download_count, 5);

    fs::remove_file(&file_a).unwrap();
    let vanished = raw_http_request(
        port,
        &request("GET", &format!("/s/{token}/download/{id_a}"), &[], &[]),
    )
    .await;
    assert_eq!(assert_status(&vanished, 404), "File no longer exists");
    assert_eq!(state.status().download_count, 5);

    let after_remove = state.remove_file(&id_b);
    assert_eq!(after_remove.files.len(), 2);
    assert!(after_remove.files.iter().all(|file| file.id != id_b));
    let removed = raw_http_request(
        port,
        &request("GET", &format!("/s/{token}/download/{id_b}"), &[], &[]),
    )
    .await;
    assert_eq!(assert_status(&removed, 404), "File not found");

    // An empty file completes immediately; any byte range is unsatisfiable.
    let with_empty = state
        .add_files(vec![empty_file.to_string_lossy().into_owned()])
        .expect("add empty file");
    let id_empty = with_empty
        .files
        .iter()
        .find(|file| file.path == empty_file.to_string_lossy())
        .unwrap()
        .id
        .clone();
    let empty = raw_http_request(
        port,
        &request("GET", &format!("/s/{token}/download/{id_empty}"), &[], &[]),
    )
    .await;
    assert_status(&empty, 200);
    assert!(empty.1.is_empty());
    assert_eq!(state.status().download_count, 6);
    let empty_range = raw_http_request(
        port,
        &request(
            "GET",
            &format!("/s/{token}/download/{id_empty}"),
            &[("Range", "bytes=0-0")],
            &[],
        ),
    )
    .await;
    assert_status(&empty_range, 416);
    assert_eq!(header(&empty_range.0, "content-range"), Some("bytes */0"));
    assert_eq!(state.status().download_count, 6);

    let cleared = state.clear_files();
    assert!(cleared.files.is_empty());
    let cleared_download = raw_http_request(
        port,
        &request("GET", &format!("/s/{token}/download/{id_empty}"), &[], &[]),
    )
    .await;
    assert_status(&cleared_download, 404);

    state.stop();
    wait_port_closed(port).await;
}

#[tokio::test]
async fn share_upload_approval_protocol_rejects_mismatches_and_cleans_incomplete_uploads() {
    let _server = SERVER.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let upload_dir = temp.path().join("received");
    let state = ShareState::default();

    assert_eq!(
        state.set_upload_dir("   ".to_string()).unwrap_err(),
        "Choose a valid folder"
    );
    state
        .set_upload_dir(upload_dir.to_string_lossy().into_owned())
        .expect("configure temp upload folder");
    assert_eq!(state.status().upload_dir, upload_dir.to_string_lossy());

    let started = state.start(Some(true)).await.expect("start share server");
    let port = started.port;
    let token = token_from_url(started.url.as_deref().unwrap()).to_string();
    let base = format!("/s/{token}");

    // Malformed or out-of-policy request-upload calls return JSON denials.
    let no_length = raw_http_request(
        port,
        &request("POST", &format!("{base}/request-upload"), &[], &[]),
    )
    .await;
    assert_eq!(assert_status(&no_length, 400), r#"{"approved":false}"#);

    let bad_json_body = b"not-json";
    let bad_json = raw_http_request(
        port,
        &request(
            "POST",
            &format!("{base}/request-upload"),
            &[("Content-Length", "8")],
            bad_json_body,
        ),
    )
    .await;
    assert_eq!(assert_status(&bad_json, 400), r#"{"approved":false}"#);

    let missing_size = br#"{"name":"no-size.txt"}"#;
    let missing_size_response = raw_http_request(
        port,
        &request(
            "POST",
            &format!("{base}/request-upload"),
            &[("Content-Length", &missing_size.len().to_string())],
            missing_size,
        ),
    )
    .await;
    assert_eq!(
        assert_status(&missing_size_response, 400),
        r#"{"approved":false}"#
    );

    let oversized_header = raw_http_request(
        port,
        &request(
            "POST",
            &format!("{base}/request-upload"),
            &[("Content-Length", "17000")],
            &[],
        ),
    )
    .await;
    assert_eq!(
        assert_status(&oversized_header, 413),
        r#"{"approved":false}"#
    );

    let too_large = br#"{"name":"huge.bin","size":10995116277761}"#;
    let too_large_response = raw_http_request(
        port,
        &request(
            "POST",
            &format!("{base}/request-upload"),
            &[("Content-Length", &too_large.len().to_string())],
            too_large,
        ),
    )
    .await;
    assert_eq!(
        assert_status(&too_large_response, 413),
        r#"{"approved":false}"#
    );

    // Closing the request connection while waiting for approval discards the
    // pending entry without leaving an approval behind.
    let disconnect_body = br#"{"name":"disconnected.txt","size":3}"#;
    let disconnect_stream = TcpStream::connect(local_addr(port)).await.unwrap();
    {
        let (mut read_half, mut write_half) = disconnect_stream.into_split();
        write_half
            .write_all(&request(
                "POST",
                &format!("{base}/request-upload"),
                &[("Content-Length", &disconnect_body.len().to_string())],
                disconnect_body,
            ))
            .await
            .unwrap();
        write_half.shutdown().await.unwrap();
        let mut response = Vec::new();
        tokio::time::timeout(
            Duration::from_secs(15),
            read_half.read_to_end(&mut response),
        )
        .await
        .expect("share response timed out")
        .unwrap();
        assert!(
            response.is_empty(),
            "disconnecting request should receive no response"
        );
    }
    wait_until(
        Duration::from_secs(5),
        "disconnected pending upload removal",
        || state.status().pending_uploads.is_empty(),
    )
    .await;

    // Declining a pending upload returns 403 and records nothing.
    let decline_body = br#"{"name":"declined file.txt","size":4}"#;
    let (decline_writer, decline_reader) = open_exchange(
        port,
        request(
            "POST",
            &format!("{base}/request-upload"),
            &[("Content-Length", &decline_body.len().to_string())],
            decline_body,
        ),
    )
    .await;
    let pending = wait_pending(&state, "declined file.txt", 4).await;
    assert_eq!(
        state.status().pending_uploads.len(),
        1,
        "pending upload should be visible to the UI"
    );
    let after_decline = state.decide_upload(&pending.id, false);
    assert!(after_decline.pending_uploads.is_empty());
    let decline_response = decline_reader.await.unwrap();
    assert_eq!(
        assert_status(&decline_response, 403),
        r#"{"approved":false}"#
    );
    drop(decline_writer);
    assert_eq!(state.status().received_files.len(), 0);
    assert_eq!(state.status().upload_count, 0);

    // Accepting issues a single-use approval bound to normalized name, size,
    // client address and token.
    let accept_body = br#"{"name":"incoming file.txt","size":8}"#;
    let (accept_writer, accept_reader) = open_exchange(
        port,
        request(
            "POST",
            &format!("{base}/request-upload"),
            &[("Content-Length", &accept_body.len().to_string())],
            accept_body,
        ),
    )
    .await;
    let pending = wait_pending(&state, "incoming file.txt", 8).await;
    let after_accept = state.decide_upload(&pending.id, true);
    assert!(after_accept.pending_uploads.is_empty());
    let accept_response = accept_reader.await.unwrap();
    let expected_accept = format!(r#"{{"approved":true,"id":"{}"}}"#, pending.id);
    assert_eq!(assert_status(&accept_response, 200), expected_accept);
    let approval_id = pending.id;
    drop(accept_writer);

    let upload_path = format!("{base}/upload");
    let missing_approval = raw_http_request(
        port,
        &request(
            "POST",
            &upload_path,
            &[
                ("X-Filename", "incoming%20file.txt"),
                ("Content-Length", "8"),
            ],
            &[],
        ),
    )
    .await;
    assert_eq!(assert_status(&missing_approval, 403), "Upload not approved");

    // Mismatched metadata is rejected without consuming the approval.
    let wrong_name = raw_http_request(
        port,
        &request(
            "POST",
            &upload_path,
            &[
                ("X-Approval", &approval_id),
                ("X-Filename", "other.txt"),
                ("Content-Length", "8"),
            ],
            &[],
        ),
    )
    .await;
    assert_eq!(assert_status(&wrong_name, 403), "Upload not approved");

    let wrong_size = raw_http_request(
        port,
        &request(
            "POST",
            &upload_path,
            &[
                ("X-Approval", &approval_id),
                ("X-Filename", "incoming%20file.txt"),
                ("Content-Length", "9"),
            ],
            &[],
        ),
    )
    .await;
    assert_eq!(assert_status(&wrong_size, 403), "Upload not approved");

    let wrong_token = raw_http_request(
        port,
        &request(
            "POST",
            "/s/wrong-token/upload",
            &[
                ("X-Approval", &approval_id),
                ("X-Filename", "incoming%20file.txt"),
                ("Content-Length", "8"),
            ],
            &[],
        ),
    )
    .await;
    assert_status(&wrong_token, 404);

    // The matching approval is consumed, then the short body fails cleanly.
    let incomplete = raw_http_request(
        port,
        &request(
            "POST",
            &upload_path,
            &[
                ("X-Approval", &approval_id),
                ("X-Filename", "incoming%20file.txt"),
                ("Content-Length", "8"),
            ],
            b"abc",
        ),
    )
    .await;
    assert_eq!(assert_status(&incomplete, 400), "Incomplete upload");
    assert_eq!(
        fs::read_dir(&upload_dir).unwrap().count(),
        0,
        "partial upload temp files must be removed"
    );
    assert!(!upload_dir.join("incoming file.txt").exists());
    assert_eq!(state.status().received_files.len(), 0);
    assert_eq!(state.status().upload_count, 0);

    let reused_approval = raw_http_request(
        port,
        &request(
            "POST",
            &upload_path,
            &[
                ("X-Approval", &approval_id),
                ("X-Filename", "incoming%20file.txt"),
                ("Content-Length", "8"),
            ],
            b"abcdefgh",
        ),
    )
    .await;
    assert_eq!(assert_status(&reused_approval, 403), "Upload not approved");

    // Disabling uploads while a request is pending resolves it denied and
    // clears any existing approval.
    let pending_body = br#"{"name":"cancelled.txt","size":2}"#;
    let (pending_writer, pending_reader) = open_exchange(
        port,
        request(
            "POST",
            &format!("{base}/request-upload"),
            &[("Content-Length", &pending_body.len().to_string())],
            pending_body,
        ),
    )
    .await;
    let _pending = wait_pending(&state, "cancelled.txt", 2).await;
    let disabled = state.set_allow_upload(false);
    assert!(!disabled.allow_upload);
    assert!(disabled.pending_uploads.is_empty());
    let denied = pending_reader.await.unwrap();
    assert_eq!(assert_status(&denied, 403), r#"{"approved":false}"#);
    drop(pending_writer);

    // Register a fresh approval, disable uploads, re-enable, and confirm the
    // old approval did not survive.
    state.set_allow_upload(true);
    let approval_body = br#"{"name":"cleared.txt","size":2}"#;
    let (approval_writer, approval_reader) = open_exchange(
        port,
        request(
            "POST",
            &format!("{base}/request-upload"),
            &[("Content-Length", &approval_body.len().to_string())],
            approval_body,
        ),
    )
    .await;
    let pending = wait_pending(&state, "cleared.txt", 2).await;
    state.decide_upload(&pending.id, true);
    let approved = approval_reader.await.unwrap();
    assert_status(&approved, 200);
    drop(approval_writer);

    state.set_allow_upload(false);
    let disabled_response = raw_http_request(
        port,
        &request("POST", &upload_path, &[("Content-Length", "2")], b"hi"),
    )
    .await;
    assert_eq!(
        assert_status(&disabled_response, 403),
        "Uploads are disabled"
    );
    let disabled_request_body = br#"{"size":2}"#;
    let disabled_request = raw_http_request(
        port,
        &request(
            "POST",
            &format!("{base}/request-upload"),
            &[("Content-Length", &disabled_request_body.len().to_string())],
            disabled_request_body,
        ),
    )
    .await;
    assert_eq!(
        assert_status(&disabled_request, 403),
        r#"{"approved":false}"#
    );

    state.set_allow_upload(true);
    let cleared_approval = raw_http_request(
        port,
        &request(
            "POST",
            &upload_path,
            &[
                ("X-Approval", &pending.id),
                ("X-Filename", "cleared.txt"),
                ("Content-Length", "2"),
            ],
            b"hi",
        ),
    )
    .await;
    assert_eq!(assert_status(&cleared_approval, 403), "Upload not approved");

    assert_eq!(state.status().received_files.len(), 0);
    assert_eq!(state.status().upload_count, 0);
    assert_eq!(fs::read_dir(&upload_dir).unwrap().count(), 0);
    state.stop();
    wait_port_closed(port).await;
}
