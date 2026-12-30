use super::*;

#[test]
fn normalize_upload_name_caps_length_and_preserves_extension() {
    let long_ascii = format!("{}.txt", "a".repeat(300));
    let normalized = normalize_upload_name(&long_ascii);
    assert_eq!(normalized.len(), 180);
    assert!(normalized.ends_with(".txt"));

    let long_unicode = format!("{}.zip", "文".repeat(100));
    let normalized = normalize_upload_name(&long_unicode);
    assert!(normalized.len() <= 180);
    assert!(normalized.ends_with(".zip"));
}

async fn send_request(state: &ShareState, method: &str, target: &str, headers: &str) -> Vec<u8> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let request = format!(
        "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n{headers}\r\n"
    );
    let client = tokio::spawn(async move {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut stream, request.as_bytes())
            .await
            .unwrap();
        let mut response = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut stream, &mut response)
            .await
            .unwrap();
        response
    });
    let (stream, peer) = listener.accept().await.unwrap();
    handle_http(state.clone(), stream, peer.ip()).await.unwrap();
    client.await.unwrap()
}

fn split_response(raw: &[u8]) -> (String, &[u8]) {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response has header terminator");
    (
        String::from_utf8_lossy(&raw[..split]).to_string(),
        &raw[split + 4..],
    )
}

fn share_token(state: &ShareState) -> String {
    state.inner.lock().unwrap().token.clone()
}

fn add_test_file(state: &ShareState, path: &Path) -> String {
    state
        .add_files(vec![path.to_string_lossy().into_owned()])
        .unwrap();
    state
        .status()
        .files
        .into_iter()
        .find(|file| file.path == path.to_string_lossy())
        .expect("file was registered")
        .id
}

fn replace_with_same_size_file(path: &Path, bytes: &[u8]) {
    let replacement = path.with_file_name("replacement.bin");
    fs::write(&replacement, bytes).unwrap();
    fs::remove_file(path).unwrap();
    fs::rename(&replacement, path).unwrap();
}

#[tokio::test]
async fn serves_registered_file_for_full_head_and_range_requests() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("shared.bin");
    fs::write(&path, b"0123456789").unwrap();
    let state = ShareState::default();
    let file_id = add_test_file(&state, &path);
    let token = share_token(&state);
    let target = format!("/s/{token}/download/{file_id}");

    let raw = send_request(&state, "GET", &target, "").await;
    let (headers, body) = split_response(&raw);
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");
    assert!(headers.contains("Content-Length: 10"), "{headers}");
    assert_eq!(body, b"0123456789");

    let raw = send_request(&state, "HEAD", &target, "").await;
    let (headers, body) = split_response(&raw);
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");
    assert!(headers.contains("Content-Length: 10"), "{headers}");
    assert!(body.is_empty());

    let raw = send_request(&state, "GET", &target, "Range: bytes=2-5\r\n").await;
    let (headers, body) = split_response(&raw);
    assert!(
        headers.starts_with("HTTP/1.1 206 Partial Content"),
        "{headers}"
    );
    assert!(headers.contains("Content-Range: bytes 2-5/10"), "{headers}");
    assert_eq!(body, b"2345");
}

#[tokio::test]
async fn same_size_replacement_at_shared_path_is_rejected() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("shared.bin");
    fs::write(&path, b"original").unwrap();
    let state = ShareState::default();
    let file_id = add_test_file(&state, &path);

    // Replace the path with a different file of the exact same size. The old
    // path-based delivery would silently serve this replacement.
    replace_with_same_size_file(&path, b"replaced");
    let token = share_token(&state);
    let raw = send_request(&state, "GET", &format!("/s/{token}/download/{file_id}"), "").await;
    let (headers, body) = split_response(&raw);
    assert!(
        headers.starts_with("HTTP/1.1 409 Conflict"),
        "unexpected response: {headers}\nbody: {:?}",
        String::from_utf8_lossy(body)
    );
    assert!(body != b"replaced");
}

#[tokio::test]
async fn replacement_after_existing_download_is_rejected() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("shared.bin");
    fs::write(&path, b"original").unwrap();
    let state = ShareState::default();
    let file_id = add_test_file(&state, &path);
    let token = share_token(&state);
    let target = format!("/s/{token}/download/{file_id}");

    let raw = send_request(&state, "GET", &target, "").await;
    let (headers, body) = split_response(&raw);
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");
    assert_eq!(body, b"original");

    replace_with_same_size_file(&path, b"replaced");
    let raw = send_request(&state, "GET", &target, "").await;
    let (headers, body) = split_response(&raw);
    assert!(
        headers.starts_with("HTTP/1.1 409 Conflict"),
        "unexpected response: {headers}"
    );
    assert!(body != b"replaced");
}

#[tokio::test]
async fn re_adding_replaced_file_refreshes_identity_and_size() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("shared.bin");
    fs::write(&path, b"original").unwrap();
    let state = ShareState::default();
    let file_id = add_test_file(&state, &path);
    let token = share_token(&state);

    let raw = send_request(&state, "GET", &format!("/s/{token}/download/{file_id}"), "").await;
    let (headers, _) = split_response(&raw);
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");

    let replacement_bytes = b"replaced with a longer payload";
    replace_with_same_size_file(&path, replacement_bytes);
    let raw = send_request(&state, "GET", &format!("/s/{token}/download/{file_id}"), "").await;
    let (headers, _) = split_response(&raw);
    assert!(headers.starts_with("HTTP/1.1 409 Conflict"), "{headers}");

    let status = state
        .add_files(vec![path.to_string_lossy().into_owned()])
        .unwrap();
    let file = status
        .files
        .iter()
        .find(|file| file.path == path.to_string_lossy())
        .expect("file remains registered");
    assert_eq!(file.id, file_id);
    assert_eq!(file.size, replacement_bytes.len() as u64);

    let raw = send_request(&state, "GET", &format!("/s/{token}/download/{file_id}"), "").await;
    let (headers, body) = split_response(&raw);
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");
    assert!(
        headers.contains(&format!("Content-Length: {}", replacement_bytes.len())),
        "{headers}"
    );
    assert_eq!(body, replacement_bytes);
}

#[tokio::test]
async fn adding_missing_or_directory_path_returns_error() {
    let root = tempfile::tempdir().unwrap();
    let state = ShareState::default();

    let missing = root.path().join("missing.bin");
    let err = state
        .add_files(vec![missing.to_string_lossy().into_owned()])
        .unwrap_err();
    assert!(err.contains("missing.bin"), "{err}");

    let dir = root.path().to_string_lossy().into_owned();
    let err = state.add_files(vec![dir.clone()]).unwrap_err();
    assert!(err.contains(&dir), "{err}");
    assert!(state.status().files.is_empty());
}

#[tokio::test]
async fn deleted_shared_file_is_not_served() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("shared.bin");
    fs::write(&path, b"original").unwrap();
    let state = ShareState::default();
    let file_id = add_test_file(&state, &path);
    fs::remove_file(&path).unwrap();

    let token = share_token(&state);
    let raw = send_request(&state, "GET", &format!("/s/{token}/download/{file_id}"), "").await;
    let (headers, body) = split_response(&raw);
    assert!(headers.starts_with("HTTP/1.1 404 Not Found"), "{headers}");
    assert_eq!(body, b"File no longer exists");
}

#[tokio::test]
async fn registered_entry_without_identity_fails_closed() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("shared.bin");
    fs::write(&path, b"original").unwrap();
    let state = ShareState::default();
    let file_id = add_test_file(&state, &path);
    state.inner.lock().unwrap().file_identities.remove(&file_id);

    let token = share_token(&state);
    let raw = send_request(&state, "GET", &format!("/s/{token}/download/{file_id}"), "").await;
    let (headers, body) = split_response(&raw);
    assert!(headers.starts_with("HTTP/1.1 409 Conflict"), "{headers}");
    assert!(body != b"original");
}

#[cfg(windows)]
#[tokio::test]
async fn windows_sharing_lock_fails_closed_and_recovers_after_unlock() {
    use std::os::windows::fs::OpenOptionsExt;

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("shared.bin");
    fs::write(&path, b"original").unwrap();
    let state = ShareState::default();
    let file_id = add_test_file(&state, &path);
    let token = share_token(&state);
    let target = format!("/s/{token}/download/{file_id}");

    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    let raw = send_request(&state, "GET", &target, "").await;
    let (headers, body) = split_response(&raw);
    assert!(headers.starts_with("HTTP/1.1 404 Not Found"), "{headers}");
    assert!(body != b"original");

    drop(lock);
    let raw = send_request(&state, "GET", &target, "").await;
    let (headers, body) = split_response(&raw);
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");
    assert_eq!(body, b"original");
}
