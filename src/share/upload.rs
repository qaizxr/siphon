use super::http::send_simple;
use super::*;
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((h << 4) | l) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

pub(super) struct UploadRequest {
    pub(super) state: ShareState,
    pub(super) client_ip: IpAddr,
    pub(super) token: String,
    pub(super) allow_upload: bool,
    pub(super) content_length: Option<u64>,
    pub(super) expect_continue: bool,
    pub(super) reader: BufReader<tokio::net::tcp::OwnedReadHalf>,
    pub(super) write_half: tokio::net::tcp::OwnedWriteHalf,
}
impl UploadRequest {
    pub(super) async fn request_approval(self) -> std::io::Result<()> {
        let Self {
            state,
            client_ip,
            token,
            allow_upload,
            content_length,
            expect_continue,
            mut reader,
            mut write_half,
        } = self;
        if !allow_upload {
            return send_simple(
                &mut write_half,
                "403 Forbidden",
                "application/json",
                br#"{"approved":false}"#,
            )
            .await;
        }
        let Some(body_len_u64) = content_length else {
            return send_simple(
                &mut write_half,
                "400 Bad Request",
                "application/json",
                br#"{"approved":false}"#,
            )
            .await;
        };
        if body_len_u64 > MAX_REQUEST_UPLOAD_BODY {
            return send_simple(
                &mut write_half,
                "413 Payload Too Large",
                "application/json",
                br#"{"approved":false}"#,
            )
            .await;
        }
        if expect_continue {
            let _ = tokio::time::timeout(HEADER_TIMEOUT, async {
                write_half
                    .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
                    .await?;
                write_half.flush().await
            })
            .await;
        }
        let mut body = vec![0u8; body_len_u64 as usize];
        let read_res = tokio::time::timeout(HEADER_TIMEOUT, reader.read_exact(&mut body)).await;
        if !matches!(read_res, Ok(Ok(_))) {
            return send_simple(
                &mut write_half,
                "400 Bad Request",
                "application/json",
                br#"{"approved":false}"#,
            )
            .await;
        }
        let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(&body) else {
            return send_simple(
                &mut write_half,
                "400 Bad Request",
                "application/json",
                br#"{"approved":false}"#,
            )
            .await;
        };
        let raw_name = parsed
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("file");
        let safe_name = normalize_upload_name(raw_name);
        let Some(size) = parsed.get("size").and_then(|v| v.as_u64()) else {
            return send_simple(
                &mut write_half,
                "400 Bad Request",
                "application/json",
                br#"{"approved":false}"#,
            )
            .await;
        };
        if size > MAX_UPLOAD_BYTES {
            return send_simple(
                &mut write_half,
                "413 Payload Too Large",
                "application/json",
                br#"{"approved":false}"#,
            )
            .await;
        }
        let id = random_id();
        let (tx, rx) = oneshot::channel::<bool>();
        let info = PendingShareUpload {
            id: id.clone(),
            name: safe_name.clone(),
            size,
            requested_at: prefs::now_secs(),
        };
        let full = {
            let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.pending_uploads.len() >= MAX_PENDING_UPLOADS {
                true
            } else {
                guard.pending_uploads.insert(id.clone(), (info, tx));
                false
            }
        };
        if full {
            return send_simple(
                &mut write_half,
                "429 Too Many Requests",
                "application/json",
                br#"{"approved":false}"#,
            )
            .await;
        }
        events::emit("share-updated", ());

        let decision = tokio::select! {
            res = tokio::time::timeout(Duration::from_secs(120), rx) => Some(res),
            _ = async {
                loop {
                    match reader.fill_buf().await {
                        Ok(&[]) | Err(_) => return,
                        Ok(buf) => {
                            let len = buf.len();
                            reader.consume(len);
                        }
                    }
                }
            } => None,
        };

        let Some(decision) = decision else {
            {
                let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.pending_uploads.remove(&id);
            }
            events::emit("share-updated", ());
            return Ok(());
        };

        match decision {
            Ok(Ok(true)) => {
                let registered = {
                    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
                    let now = Instant::now();
                    guard
                        .approved_uploads
                        .retain(|_, a| now.duration_since(a.created_at) < APPROVED_UPLOAD_TTL);
                    if guard.allow_upload && lan::ct_eq(&guard.token, &token) {
                        guard.approved_uploads.insert(
                            id.clone(),
                            ApprovedUpload {
                                expected_name: safe_name,
                                expected_size: size,
                                client_ip,
                                token: token.clone(),
                                created_at: now,
                            },
                        );
                        true
                    } else {
                        false
                    }
                };
                if !registered {
                    return send_simple(
                        &mut write_half,
                        "403 Forbidden",
                        "application/json",
                        br#"{"approved":false}"#,
                    )
                    .await;
                }
                let payload = format!(r#"{{"approved":true,"id":"{id}"}}"#);
                let res = send_simple(
                    &mut write_half,
                    "200 OK",
                    "application/json",
                    payload.as_bytes(),
                )
                .await;
                if res.is_err() {
                    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
                    guard.approved_uploads.remove(&id);
                }
                res
            }
            Ok(Ok(false)) | Ok(Err(_)) => {
                send_simple(
                    &mut write_half,
                    "403 Forbidden",
                    "application/json",
                    br#"{"approved":false}"#,
                )
                .await
            }
            Err(_) => {
                {
                    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
                    guard.pending_uploads.remove(&id);
                }
                events::emit("share-updated", ());
                send_simple(
                    &mut write_half,
                    "408 Request Timeout",
                    "application/json",
                    br#"{"approved":false}"#,
                )
                .await
            }
        }
    }

    pub(super) async fn receive(
        self,
        filename_header: String,
        approval_header: String,
        upload_dir: String,
    ) -> std::io::Result<()> {
        let Self {
            state,
            client_ip,
            token,
            allow_upload,
            content_length,
            expect_continue,
            mut reader,
            mut write_half,
        } = self;
        if !allow_upload {
            return send_simple(
                &mut write_half,
                "403 Forbidden",
                "text/plain",
                b"Uploads are disabled",
            )
            .await;
        }
        let Some(upload_size) = content_length else {
            return send_simple(
                &mut write_half,
                "400 Bad Request",
                "text/plain",
                b"Invalid upload size",
            )
            .await;
        };
        if upload_size > MAX_UPLOAD_BYTES {
            return send_simple(
                &mut write_half,
                "413 Payload Too Large",
                "text/plain",
                b"Upload too large",
            )
            .await;
        }
        let decoded = percent_decode(&filename_header);
        let normalized_name = normalize_upload_name(&decoded);
        let approved = {
            let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            guard
                .approved_uploads
                .retain(|_, a| now.duration_since(a.created_at) < APPROVED_UPLOAD_TTL);
            if approval_header.is_empty() {
                false
            } else if let Some(expected) = guard.approved_uploads.get(&approval_header) {
                let matches = expected.expected_name == normalized_name
                    && expected.expected_size == upload_size
                    && expected.client_ip == client_ip
                    && lan::ct_eq(&expected.token, &token);
                if matches {
                    guard.approved_uploads.remove(&approval_header);
                }
                matches
            } else {
                false
            }
        };
        if !approved {
            return send_simple(
                &mut write_half,
                "403 Forbidden",
                "text/plain",
                b"Upload not approved",
            )
            .await;
        }
        if expect_continue {
            let _ = tokio::time::timeout(HEADER_TIMEOUT, async {
                write_half
                    .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
                    .await?;
                write_half.flush().await
            })
            .await;
        }

        let dir = PathBuf::from(&upload_dir);
        if let Err(err) = tokio::fs::create_dir_all(&dir).await {
            log::error!("Share upload could not create directory: {err}");
            return send_simple(
                &mut write_half,
                "500 Internal Server Error",
                "text/plain",
                b"Internal server error",
            )
            .await;
        }
        let mut partial = match PartialUpload::new(&dir) {
            Ok(p) => p,
            Err(err) => {
                log::error!("Share upload could not create temp file: {err}");
                return send_simple(
                    &mut write_half,
                    "500 Internal Server Error",
                    "text/plain",
                    b"Internal server error",
                )
                .await;
            }
        };
        let mut remaining = upload_size;
        let mut buf = vec![0u8; 512 * 1024];
        while remaining > 0 {
            let to_read = (remaining.min(buf.len() as u64)) as usize;
            let n = if !reader.buffer().is_empty() {
                let buffered = reader.buffer();
                let take = buffered.len().min(to_read);
                buf[..take].copy_from_slice(&buffered[..take]);
                reader.consume(take);
                take
            } else {
                match tokio::time::timeout(
                    BODY_IDLE_TIMEOUT,
                    reader.get_mut().read(&mut buf[..to_read]),
                )
                .await
                {
                    Ok(Ok(n)) => n,
                    Ok(Err(err)) => {
                        log::debug!("Share upload read error: {err}");
                        return send_simple(
                            &mut write_half,
                            "400 Bad Request",
                            "text/plain",
                            b"Incomplete upload",
                        )
                        .await;
                    }
                    Err(_) => {
                        return send_simple(
                            &mut write_half,
                            "408 Request Timeout",
                            "text/plain",
                            b"Upload timed out",
                        )
                        .await;
                    }
                }
            };
            if n == 0 {
                break;
            }
            if let Some(out) = partial.file_mut()
                && let Err(err) = out.write_all(&buf[..n]).await
            {
                log::error!("Share upload write error: {err}");
                return send_simple(
                    &mut write_half,
                    "500 Internal Server Error",
                    "text/plain",
                    b"Internal server error",
                )
                .await;
            }
            remaining -= n as u64;
        }
        if remaining > 0 {
            return send_simple(
                &mut write_half,
                "400 Bad Request",
                "text/plain",
                b"Incomplete upload",
            )
            .await;
        }
        let target = dir.join(&normalized_name);
        let final_path = match partial.finish(&target).await {
            Ok(p) => p,
            Err(err) => {
                log::error!("Share upload finalize error: {err}");
                return send_simple(
                    &mut write_half,
                    "500 Internal Server Error",
                    "text/plain",
                    b"Internal server error",
                )
                .await;
            }
        };
        let saved_name = final_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| normalized_name.clone());
        let saved_path = final_path.to_string_lossy().to_string();
        let received_id = random_id();
        let received = ReceivedShareFile {
            id: received_id.clone(),
            name: saved_name.clone(),
            path: saved_path.clone(),
            size: upload_size,
            received_at: prefs::now_secs(),
        };
        {
            let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.upload_count += 1;
            guard.received_files.insert(0, received);
            guard.received_files.truncate(50);
        }
        prefs::add_history(prefs::HistoryRecord {
            id: format!("share-{received_id}"),
            kind: "lan-receive".into(),
            title: saved_name,
            detail: "Received via Share".to_string(),
            bytes: upload_size,
            status: "completed".into(),
            destination: Some(saved_path),
            duration_secs: 0.0,
            when: prefs::now_secs(),
        });
        events::emit("share-updated", ());
        events::emit("history-updated", ());
        return send_simple(&mut write_half, "200 OK", "text/plain", b"OK").await;
    }
}
