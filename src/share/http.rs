use super::upload::UploadRequest;
use super::*;
fn check_and_record_bad_token(state: &ShareState, client_ip: IpAddr) -> bool {
    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if guard.bad_tokens.len() >= MAX_BAD_TOKEN_IPS {
        guard
            .bad_tokens
            .retain(|_, (_, started)| now.duration_since(*started) < BAD_TOKEN_WINDOW);
    }
    let entry = guard.bad_tokens.get_mut(&client_ip);
    match entry {
        Some((count, started)) if now.duration_since(*started) < BAD_TOKEN_WINDOW => {
            if *count >= MAX_BAD_TOKEN_ATTEMPTS {
                return false; // rate-limited
            }
            *count += 1;
            true
        }
        Some(slot) => {
            *slot = (1, now);
            true
        }
        None => {
            // When the tracking table is full of live entries, fail closed for
            // unknown IPs rather than granting unlimited invalid-token attempts.
            if guard.bad_tokens.len() >= MAX_BAD_TOKEN_IPS {
                return false;
            }
            guard.bad_tokens.insert(client_ip, (1, now));
            true
        }
    }
}

fn is_bad_token_limited(state: &ShareState, client_ip: IpAddr) -> bool {
    let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .bad_tokens
        .get(&client_ip)
        .is_some_and(|(count, started)| {
            Instant::now().duration_since(*started) < BAD_TOKEN_WINDOW
                && *count >= MAX_BAD_TOKEN_ATTEMPTS
        })
}

async fn read_bounded_line(
    reader: &mut (impl AsyncBufReadExt + Unpin),
    max_bytes: usize,
) -> Result<Option<String>, std::io::Error> {
    let mut out = Vec::new();
    loop {
        let buf = reader.fill_buf().await?;
        if buf.is_empty() {
            if out.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if out.len() + take > max_bytes {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "Line too long",
                ));
            }
            out.extend_from_slice(&buf[..take]);
            reader.consume(take);
            break;
        }
        if out.len() + buf.len() > max_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Line too long",
            ));
        }
        let len = buf.len();
        out.extend_from_slice(buf);
        reader.consume(len);
    }
    Ok(Some(String::from_utf8_lossy(&out).to_string()))
}

async fn send_simple_response(
    writer: &mut (impl AsyncWriteExt + Unpin),
    status: &str,
    content_type: &str,
    body: &[u8],
    head_only: bool,
) -> Result<(), std::io::Error> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n",
        body.len()
    );
    tokio::time::timeout(HEADER_TIMEOUT, async {
        writer.write_all(header.as_bytes()).await?;
        if !head_only {
            writer.write_all(body).await?;
        }
        writer.flush().await
    })
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "write timed out"))?
}

pub(super) async fn send_simple(
    writer: &mut (impl AsyncWriteExt + Unpin),
    status: &str,
    content_type: &str,
    body: &[u8],
) -> Result<(), std::io::Error> {
    send_simple_response(writer, status, content_type, body, false).await
}

async fn send_simple_head(
    writer: &mut (impl AsyncWriteExt + Unpin),
    status: &str,
    content_type: &str,
    body: &[u8],
) -> Result<(), std::io::Error> {
    send_simple_response(writer, status, content_type, body, true).await
}

async fn send_simple_for_method(
    writer: &mut (impl AsyncWriteExt + Unpin),
    is_head: bool,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> Result<(), std::io::Error> {
    if is_head {
        send_simple_head(writer, status, content_type, body).await
    } else {
        send_simple(writer, status, content_type, body).await
    }
}

pub(super) async fn handle_http(
    state: ShareState,
    stream: TcpStream,
    client_ip: IpAddr,
) -> Result<(), std::io::Error> {
    let _ = stream.set_nodelay(true);
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    let request_line = match tokio::time::timeout(
        HEADER_TIMEOUT,
        read_bounded_line(&mut reader, MAX_REQUEST_LINE_BYTES),
    )
    .await
    {
        Ok(Ok(Some(line))) => line,
        Ok(Ok(None)) => return Ok(()),
        Ok(Err(err)) if err.kind() == std::io::ErrorKind::InvalidData => {
            return send_simple(
                &mut write_half,
                "414 URI Too Long",
                "text/plain",
                b"Request line too long",
            )
            .await;
        }
        _ => return Ok(()),
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let is_head = method == "HEAD";
    let raw_path = parts.next().unwrap_or("/");
    let path = raw_path.split('?').next().unwrap_or("/");

    let mut content_length: Option<u64> = None;
    let mut chunked_or_te = false;
    let mut filename_header = String::new();
    let mut approval_header = String::new();
    let mut range_header: Option<String> = None;
    let mut expect_continue = false;
    let mut header_count = 0usize;
    loop {
        let line = match tokio::time::timeout(
            HEADER_TIMEOUT,
            read_bounded_line(&mut reader, MAX_HEADER_LINE_BYTES),
        )
        .await
        {
            Ok(Ok(Some(l))) => l,
            Ok(Ok(None)) => return Ok(()),
            Ok(Err(err)) if err.kind() == std::io::ErrorKind::InvalidData => {
                return send_simple_for_method(
                    &mut write_half,
                    is_head,
                    "431 Request Header Fields Too Large",
                    "text/plain",
                    b"Header line too long",
                )
                .await;
            }
            _ => return Ok(()),
        };
        if line == "\r\n" || line == "\n" {
            break;
        }
        header_count += 1;
        if header_count > MAX_HEADERS {
            return send_simple_for_method(
                &mut write_half,
                is_head,
                "431 Request Header Fields Too Large",
                "text/plain",
                b"Too many headers",
            )
            .await;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "content-length" {
                if content_length.is_some() {
                    return send_simple_for_method(
                        &mut write_half,
                        is_head,
                        "400 Bad Request",
                        "text/plain",
                        b"Duplicate Content-Length",
                    )
                    .await;
                }
                let Ok(parsed) = val.parse::<u64>() else {
                    return send_simple_for_method(
                        &mut write_half,
                        is_head,
                        "400 Bad Request",
                        "text/plain",
                        b"Invalid Content-Length",
                    )
                    .await;
                };
                content_length = Some(parsed);
            } else if key == "transfer-encoding" {
                if !val.eq_ignore_ascii_case("identity") {
                    chunked_or_te = true;
                }
            } else if key == "x-filename" {
                filename_header = val.to_string();
            } else if key == "x-approval" {
                approval_header = val.to_string();
            } else if key == "range" {
                range_header = Some(val.to_string());
            } else if key == "expect" && val.eq_ignore_ascii_case("100-continue") {
                expect_continue = true;
            }
        }
    }

    if chunked_or_te {
        return send_simple_for_method(
            &mut write_half,
            is_head,
            "501 Not Implemented",
            "text/plain",
            b"Transfer-Encoding not supported",
        )
        .await;
    }

    if is_bad_token_limited(&state, client_ip) {
        return send_simple_for_method(
            &mut write_half,
            is_head,
            "429 Too Many Requests",
            "text/plain",
            b"Too many invalid requests",
        )
        .await;
    }

    // Standard browser background probes must not trip bad-token rate limiting.
    if path == "/favicon.ico" || path == "/robots.txt" || path.starts_with("/apple-touch-icon") {
        return send_simple_for_method(
            &mut write_half,
            is_head,
            "404 Not Found",
            "text/plain",
            b"Not found",
        )
        .await;
    }

    let (token, files, file_identities, upload_dir) = {
        let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        (
            guard.token.clone(),
            guard.files.clone(),
            guard.file_identities.clone(),
            effective_upload_dir(&guard.upload_dir),
        )
    };

    // Constant-time share token validation before sending 100 Continue.
    let sub_path = match path.strip_prefix("/s/") {
        Some(rest) => {
            let (req_token, tail) = match rest.split_once('/') {
                Some((t, tail)) => (t, Some(tail)),
                None => (rest, None),
            };
            if !lan::ct_eq(req_token, &token) {
                if !check_and_record_bad_token(&state, client_ip) {
                    return send_simple_for_method(
                        &mut write_half,
                        is_head,
                        "429 Too Many Requests",
                        "text/plain",
                        b"Too many invalid requests",
                    )
                    .await;
                }
                return send_simple_for_method(
                    &mut write_half,
                    is_head,
                    "404 Not Found",
                    "text/plain",
                    b"Not found",
                )
                .await;
            }
            tail.unwrap_or("")
        }
        None => {
            if !check_and_record_bad_token(&state, client_ip) {
                return send_simple_for_method(
                    &mut write_half,
                    is_head,
                    "429 Too Many Requests",
                    "text/plain",
                    b"Too many invalid requests",
                )
                .await;
            }
            return send_simple_for_method(
                &mut write_half,
                is_head,
                "404 Not Found",
                "text/plain",
                b"Not found",
            )
            .await;
        }
    };

    if matches!(method, "GET" | "HEAD") && sub_path.is_empty() {
        let html = render_page(&token, &files);
        if method == "HEAD" {
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n",
                html.len()
            );
            return tokio::time::timeout(HEADER_TIMEOUT, async {
                write_half.write_all(header.as_bytes()).await?;
                write_half.flush().await
            })
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "write timed out"))?;
        }
        return send_simple(
            &mut write_half,
            "200 OK",
            "text/html; charset=utf-8",
            html.as_bytes(),
        )
        .await;
    }

    if matches!(method, "GET" | "HEAD")
        && let Some(file_id) = sub_path.strip_prefix("download/")
    {
        return deliver_file(
            state,
            write_half,
            files,
            file_identities,
            file_id,
            method == "HEAD",
            range_header.as_deref(),
        )
        .await;
    }
    if method == "POST" && matches!(sub_path, "request-upload" | "upload") {
        let request = UploadRequest {
            state,
            client_ip,
            token,
            content_length,
            expect_continue,
            reader,
            write_half,
        };
        return if sub_path == "request-upload" {
            request.request_approval().await
        } else {
            request
                .receive(filename_header, approval_header, upload_dir)
                .await
        };
    }

    send_simple_for_method(
        &mut write_half,
        is_head,
        "404 Not Found",
        "text/plain",
        b"Not found",
    )
    .await
}

enum ByteRange {
    Valid(u64, u64),
    Unsatisfiable,
}

fn parse_byte_range(header: &str, size: u64) -> Option<ByteRange> {
    let spec = header.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (start_s, end_s) = spec.split_once('-')?;
    if size == 0 {
        return Some(ByteRange::Unsatisfiable);
    }
    let (start_s, end_s) = (start_s.trim(), end_s.trim());
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return Some(ByteRange::Unsatisfiable);
        }
        let start = size.saturating_sub(suffix);
        return Some(ByteRange::Valid(start, size - 1));
    }
    let start: u64 = start_s.parse().ok()?;
    if start >= size {
        return Some(ByteRange::Unsatisfiable);
    }
    let end = if end_s.is_empty() {
        size - 1
    } else {
        end_s.parse::<u64>().ok()?.min(size - 1)
    };
    if start > end {
        return Some(ByteRange::Unsatisfiable);
    }
    Some(ByteRange::Valid(start, end))
}

async fn deliver_file(
    state: ShareState,
    mut write_half: tokio::net::tcp::OwnedWriteHalf,
    files: Vec<ShareFile>,
    file_identities: HashMap<String, FileIdentity>,
    file_id: &str,
    head_only: bool,
    range_header: Option<&str>,
) -> std::io::Result<()> {
    let Some(entry) = files.into_iter().find(|f| f.id == file_id) else {
        return send_simple_for_method(
            &mut write_half,
            head_only,
            "404 Not Found",
            "text/plain",
            b"File not found",
        )
        .await;
    };
    let Some(expected_identity) = file_identities.get(&entry.id) else {
        return send_simple_for_method(
            &mut write_half,
            head_only,
            "409 Conflict",
            "text/plain",
            b"Shared file is no longer registered",
        )
        .await;
    };
    let Ok(mut file) = tokio::fs::File::open(&entry.path).await else {
        return send_simple_for_method(
            &mut write_half,
            head_only,
            "404 Not Found",
            "text/plain",
            b"File no longer exists",
        )
        .await;
    };
    let metadata = match file.metadata().await {
        Ok(metadata) => metadata,
        Err(_) => {
            return send_simple_for_method(
                &mut write_half,
                head_only,
                "500 Internal Server Error",
                "text/plain",
                b"Could not read shared file metadata",
            )
            .await;
        }
    };
    if !metadata.is_file() {
        return send_simple_for_method(
            &mut write_half,
            head_only,
            "404 Not Found",
            "text/plain",
            b"File no longer exists",
        )
        .await;
    }
    let opened_identity = match file_identity(&file, &metadata) {
        Ok(identity) => identity,
        Err(_) => {
            return send_simple_for_method(
                &mut write_half,
                head_only,
                "409 Conflict",
                "text/plain",
                b"Could not verify shared file",
            )
            .await;
        }
    };
    if opened_identity != *expected_identity {
        return send_simple_for_method(
            &mut write_half,
            head_only,
            "409 Conflict",
            "text/plain",
            b"Shared file was replaced; re-add it to share",
        )
        .await;
    }
    let size = metadata.len();
    let safe_ascii = sanitize_content_disposition_ascii(&entry.name);
    let encoded_utf8 = encode_rfc5987(&entry.name);

    let (status_line, start, range_len, content_range_line) = match range_header
        .and_then(|h| parse_byte_range(h, size))
    {
        Some(ByteRange::Unsatisfiable) => {
            let header = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{size}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            return tokio::time::timeout(HEADER_TIMEOUT, async {
                write_half.write_all(header.as_bytes()).await?;
                write_half.flush().await
            })
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "write timed out"))?;
        }
        Some(ByteRange::Valid(start, end)) => {
            let len = end - start + 1;
            (
                "206 Partial Content",
                start,
                len,
                format!("Content-Range: bytes {start}-{end}/{size}\r\n"),
            )
        }
        None => ("200 OK", 0, size, String::new()),
    };

    if start > 0 {
        tokio::io::AsyncSeekExt::seek(&mut file, std::io::SeekFrom::Start(start)).await?;
    }

    let header = format!(
        "HTTP/1.1 {status_line}\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"{safe_ascii}\"; filename*=UTF-8''{encoded_utf8}\r\nAccept-Ranges: bytes\r\n{content_range_line}Content-Length: {range_len}\r\nConnection: close\r\n\r\n"
    );
    tokio::time::timeout(HEADER_TIMEOUT, write_half.write_all(header.as_bytes()))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "write timed out"))??;
    if head_only {
        let _ = tokio::time::timeout(HEADER_TIMEOUT, write_half.flush()).await;
        return Ok(());
    }
    let mut limited = file.take(range_len);
    let mut buf = vec![0u8; 512 * 1024];
    let mut sent = 0u64;
    loop {
        let n = limited.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        match tokio::time::timeout(BODY_IDLE_TIMEOUT, write_half.write_all(&buf[..n])).await {
            Ok(Ok(())) => sent += n as u64,
            _ => return Ok(()),
        }
    }
    let _ = tokio::time::timeout(HEADER_TIMEOUT, write_half.flush()).await;
    if is_download_complete(sent, range_len, start, size) {
        {
            let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.download_count += 1;
        }
        events::emit("share-updated", ());
    }
    Ok(())
}

fn is_download_complete(sent: u64, range_len: u64, start: u64, size: u64) -> bool {
    sent == range_len && start.saturating_add(sent) == size
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_BAD_TOKEN_IPS, ShareState, check_and_record_bad_token, is_bad_token_limited,
        is_download_complete,
    };
    use std::net::{IpAddr, Ipv4Addr};
    use std::time::Instant;

    #[test]
    fn bad_tokens_fail_closed_when_tracking_table_is_full() {
        let state = ShareState::default();
        let now = Instant::now();
        {
            let mut inner = state.inner.lock().unwrap();
            for i in 0..MAX_BAD_TOKEN_IPS {
                let ip = IpAddr::V4(Ipv4Addr::from(0x0a00_0000u32 + i as u32));
                inner.bad_tokens.insert(ip, (1, now));
            }
        }

        let fresh_ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
        assert!(!is_bad_token_limited(&state, fresh_ip));
        assert!(
            !check_and_record_bad_token(&state, fresh_ip),
            "new IP must be rate-limited while the table is full"
        );
        assert!(
            !is_bad_token_limited(&state, fresh_ip),
            "rejecting an untracked IP must not insert it"
        );
    }

    #[test]
    fn download_count_only_increments_when_file_reaches_eof() {
        // Range: bytes=0-0 probe on a 100-byte file must NOT count.
        assert!(!is_download_complete(1, 1, 0, 100));
        // Full 200 OK or bytes=0- counts.
        assert!(is_download_complete(100, 100, 0, 100));
        // Resumed final chunk counts.
        assert!(is_download_complete(40, 40, 60, 100));
        // Truncated transfer does NOT count.
        assert!(!is_download_complete(50, 100, 0, 100));
        // Empty 0-byte file counts.
        assert!(is_download_complete(0, 0, 0, 0));
    }
}
