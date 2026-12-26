use super::checkpoint::{ReusableChunks, chunk_len, reusable_chunks, save_checkpoint_async};
use super::{
    CHUNK_SIZE, DownloadManager, MAX_WORKERS, SpeedMeter, StopKind, current_stop,
    filename_from_headers, update_progress, wait_for_stop,
};
use crate::{adapters, events, prefs};
use futures_util::{StreamExt, stream::FuturesUnordered};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    net::IpAddr,
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::watch;

struct RateBucket {
    tokens: f64,
    last_refill: Instant,
    last_limit_kbps: u64,
}

async fn throttle_download(
    bytes: usize,
    stop_rx: &watch::Receiver<StopKind>,
    abort_rx: Option<&watch::Receiver<bool>>,
) -> bool {
    if bytes == 0 {
        return true;
    }
    static BUCKET: OnceLock<Mutex<RateBucket>> = OnceLock::new();
    let bucket = BUCKET.get_or_init(|| {
        Mutex::new(RateBucket {
            tokens: 0.0,
            last_refill: Instant::now(),
            last_limit_kbps: 0,
        })
    });

    let mut charged = false;
    loop {
        let limit_kbps = prefs::snapshot().speed_limit_kbps;
        if limit_kbps == 0 {
            let mut guard = bucket.lock().unwrap_or_else(|e| e.into_inner());
            guard.last_limit_kbps = 0;
            guard.tokens = 0.0;
            guard.last_refill = Instant::now();
            return true;
        }
        let rate_bps = (limit_kbps as f64) * 1024.0;
        let burst = rate_bps.max(64.0 * 1024.0);
        let wait = {
            let mut guard = bucket.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            let dt = now.duration_since(guard.last_refill).as_secs_f64();
            guard.last_refill = now;
            if limit_kbps != guard.last_limit_kbps {
                guard.last_limit_kbps = limit_kbps;
                guard.tokens = 0.0;
            } else {
                guard.tokens = (guard.tokens + dt * rate_bps).min(burst);
            }
            if !charged {
                guard.tokens = (guard.tokens - bytes as f64).max(-burst * 2.0);
                charged = true;
            }
            if guard.tokens < 0.0 {
                Some(Duration::from_secs_f64((-guard.tokens) / rate_bps))
            } else {
                None
            }
        };
        let Some(delay) = wait else {
            return true;
        };
        // Sleep in short slices so raising or clearing speed_limit_kbps takes
        // effect promptly instead of stalling workers for an old delay.
        let slice = delay.min(Duration::from_millis(200));
        if let Some(abort) = abort_rx {
            let mut abort = abort.clone();
            tokio::select! {
                _ = wait_for_stop(stop_rx.clone()) => return false,
                _ = abort.changed() => return false,
                _ = tokio::time::sleep(slice) => {}
            }
        } else {
            tokio::select! {
                _ = wait_for_stop(stop_rx.clone()) => return false,
                _ = tokio::time::sleep(slice) => {}
            }
        }
    }
}

pub(super) struct Probe {
    pub(super) etag: Option<String>,
    pub(super) total: u64,
    pub(super) supports_ranges: bool,
    pub(super) filename: String,
    pub(super) final_url: String,
}

pub(super) async fn probe_download(
    clients: &[reqwest::Client],
    url: &str,
) -> Result<Probe, String> {
    let mut last_error = String::from("Enable a connected adapter in Networks");
    for client in clients {
        let response = match client
            .get(url)
            .header(reqwest::header::RANGE, "bytes=0-0")
            .send()
            .await
        {
            Ok(response) => response,
            Err(err) => {
                last_error = format!("Could not reach server: {err}");
                continue;
            }
        };
        let status = response.status();
        let headers = response.headers().clone();
        let final_url = response.url().to_string();

        if !status.is_success() && status != reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
            last_error = format!("Server responded with {status}");
            continue;
        }
        if has_unsupported_encoding(&headers) {
            last_error =
                "Server sent a compressed response that cannot be safely downloaded".to_string();
            continue;
        }
        let supports_ranges = status == reqwest::StatusCode::PARTIAL_CONTENT;
        let total = if supports_ranges {
            response_range(&headers)
                .filter(|&(start, end, _)| start == 0 && end == 0)
                .map_or(0, |(_, _, total)| total)
        } else if status.is_success() {
            response.content_length().unwrap_or(0)
        } else {
            0
        };
        return Ok(Probe {
            etag: headers
                .get(reqwest::header::ETAG)
                .and_then(|v| v.to_str().ok())
                .filter(|v| is_strong_etag(v))
                .map(str::to_owned),
            total,
            supports_ranges,
            filename: filename_from_headers(&headers, &final_url),
            final_url,
        });
    }
    Err(last_error)
}

fn is_strong_etag(value: &str) -> bool {
    value.len() > 2
        && value.starts_with('"')
        && value.ends_with('"')
        && !value[1..value.len() - 1].contains('"')
}

fn has_unsupported_encoding(headers: &reqwest::header::HeaderMap) -> bool {
    headers
        .get_all(reqwest::header::CONTENT_ENCODING)
        .iter()
        .any(|value| {
            let Ok(text) = value.to_str() else {
                return true;
            };
            text.split(',')
                .map(str::trim)
                .filter(|token| !token.is_empty())
                .any(|token| !token.eq_ignore_ascii_case("identity"))
        })
}

fn response_range(headers: &reqwest::header::HeaderMap) -> Option<(u64, u64, u64)> {
    let value = headers.get(reqwest::header::CONTENT_RANGE)?.to_str().ok()?;
    let (unit, range) = value.trim().split_once(' ')?;
    let (bounds, total) = range.split_once('/')?;
    let (start, end) = bounds.split_once('-')?;
    let (start, end, total) = (start.parse().ok()?, end.parse().ok()?, total.parse().ok()?);
    (unit.eq_ignore_ascii_case("bytes") && start <= end && end < total)
        .then_some((start, end, total))
}

pub(super) fn active_adapter_ids(prefs_now: &prefs::Prefs) -> Vec<String> {
    adapters::list()
        .unwrap_or_default()
        .into_iter()
        .filter(|adapter| !adapters::is_disabled(adapter, &prefs_now.disabled_adapters))
        .map(|adapter| adapter.id)
        .collect()
}

pub(super) fn build_clients(adapter_ids: &[String], merge: bool) -> Vec<reqwest::Client> {
    let mut clients = Vec::new();
    let prefs_now = prefs::snapshot();
    let all_adapters = adapters::list().unwrap_or_default();
    let user_excluded = !prefs_now.disabled_adapters.is_empty();

    // Only bind local IPv4 addresses when the user explicitly excluded an
    // adapter or when multiple physical adapters are active for merging.
    // On single-NIC, VPN, VM, IPv6-only, or localhost setups with no disabled
    // adapters, let the OS default routing pick the right source interface.
    let should_bind = merge && (user_excluded || adapter_ids.len() > 1);
    if should_bind && !adapter_ids.is_empty() {
        for adapter in adapters::find_by_ids(adapter_ids) {
            if let Ok(ip) = adapter.ip.parse::<IpAddr>()
                && let Some(client) = make_client(Some(ip))
            {
                clients.push(client);
            }
        }
    }
    // Never silently reuse an excluded adapter when the user disabled all of them.
    if cfg!(windows) && merge && user_excluded && !all_adapters.is_empty() {
        return clients;
    }
    if clients.is_empty()
        && let Some(default_client) = make_client(None)
    {
        clients.push(default_client);
    }
    if clients.is_empty() {
        clients.push(reqwest::Client::new());
    }
    clients
}

fn make_client(local_ip: Option<IpAddr>) -> Option<reqwest::Client> {
    let mut default_headers = reqwest::header::HeaderMap::new();
    default_headers.insert(
        reqwest::header::ACCEPT_ENCODING,
        reqwest::header::HeaderValue::from_static("identity"),
    );
    let mut builder = reqwest::Client::builder()
        .user_agent(concat!("Siphon/", env!("CARGO_PKG_VERSION")))
        .default_headers(default_headers)
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::limited(10))
        .pool_max_idle_per_host(16);
    if let Some(ip) = local_ip {
        builder = builder.local_address(Some(ip));
    }
    builder.build().ok()
}

/// Checks small bounded slices across completed chunks against the new URL so
/// mirroring across different or missing ETags never silently mixes two files.
pub(super) async fn verify_chunk_sample(
    clients: &[reqwest::Client],
    url: &str,
    temp_path: &Path,
    total: u64,
    chunk_size: u64,
    completed: &HashSet<u64>,
) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom};

    const SAMPLE_BYTES: u64 = 256;

    if completed.is_empty() || chunk_size == 0 {
        return Ok(());
    }
    let mut indices: Vec<u64> = completed.iter().copied().collect();
    indices.sort_unstable();
    let mut chosen = vec![indices[0]];
    let mid = indices[indices.len() / 2];
    if !chosen.contains(&mid) {
        chosen.push(mid);
    }
    let last = indices[indices.len() - 1];
    if !chosen.contains(&last) {
        chosen.push(last);
    }

    let mut ranges: Vec<(u64, u64)> = Vec::new();
    for index in chosen {
        let chunk_start = index * chunk_size;
        let len = chunk_len(index, total, chunk_size);
        let sample_len = len.min(SAMPLE_BYTES);
        if sample_len == 0 {
            continue;
        }
        // Check head and tail of each representative chunk to detect mismatched files.
        let head = (chunk_start, chunk_start + sample_len - 1);
        if !ranges.contains(&head) {
            ranges.push(head);
        }
        if len > sample_len {
            let tail_start = chunk_start + len - sample_len;
            let tail = (tail_start, tail_start + sample_len - 1);
            if !ranges.contains(&tail) {
                ranges.push(tail);
            }
        }
    }
    if ranges.is_empty() {
        return Ok(());
    }

    let mut file =
        File::open(temp_path).map_err(|e| format!("Could not read partial file: {e}"))?;
    for (start, end) in ranges {
        let sample_len = end - start + 1;
        let mut local = vec![0u8; sample_len as usize];
        file.seek(SeekFrom::Start(start))
            .map_err(|e| format!("Could not read partial file: {e}"))?;
        file.read_exact(&mut local)
            .map_err(|e| format!("Could not read partial file: {e}"))?;

        let mut verified = false;
        let mut last_error = String::from("Enable a connected adapter in Networks");
        for client in clients {
            let response = match client
                .get(url)
                .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
                .send()
                .await
            {
                Ok(response) => response,
                Err(err) => {
                    last_error = format!("Could not reach server: {err}");
                    continue;
                }
            };
            if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
                last_error = format!(
                    "The new link rejected the range check ({}). Existing progress was kept.",
                    response.status()
                );
                continue;
            }
            if has_unsupported_encoding(response.headers()) {
                return Err(
                    "The new link sent a compressed byte range. Existing progress was kept."
                        .to_string(),
                );
            }
            if response_range(response.headers()) != Some((start, end, total)) {
                return Err(
                    "The new link returned a mismatched byte range. Existing progress was kept."
                        .to_string(),
                );
            }
            let mut remote = Vec::with_capacity(sample_len as usize);
            let mut stream = response.bytes_stream();
            let mut stream_err = None;
            while let Some(chunk) = stream.next().await {
                let bytes = match chunk {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        stream_err = Some(format!("Could not verify new link: {err}"));
                        break;
                    }
                };
                if remote.len() + bytes.len() > sample_len as usize {
                    return Err(
                        "The new link returned more data than requested during verification. Existing progress was kept."
                            .to_string(),
                    );
                }
                remote.extend_from_slice(&bytes);
            }
            if let Some(err) = stream_err {
                last_error = err;
                continue;
            }
            if remote.len() != local.len() || remote.as_slice() != local.as_slice() {
                return Err(
                    "The new link serves different content than what was already downloaded. Existing progress was kept."
                        .to_string(),
                );
            }
            verified = true;
            break;
        }
        if !verified {
            return Err(last_error);
        }
    }
    Ok(())
}

fn write_at_all(file: &File, mut buf: &[u8], mut offset: u64) -> std::io::Result<()> {
    while !buf.is_empty() {
        let written = write_at(file, buf, offset)?;
        if written == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "failed to write chunk to disk",
            ));
        }
        offset += written as u64;
        buf = &buf[written..];
    }
    Ok(())
}

#[cfg(windows)]
fn write_at(file: &File, buf: &[u8], offset: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_write(buf, offset)
}

#[cfg(not(windows))]
fn write_at(file: &File, buf: &[u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.write_at(buf, offset)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn download_segmented(
    manager: &DownloadManager,
    id: &str,
    clients: &[reqwest::Client],
    url: &str,
    temp_path: &Path,
    state_path: &Path,
    etag: Option<&str>,
    total: u64,

    stop_rx: &mut watch::Receiver<StopKind>,
) -> Result<(), String> {
    let chunk_size = CHUNK_SIZE;
    let chunk_count = total.div_ceil(chunk_size);
    let (completed, allow_untagged) = match reusable_chunks(temp_path, state_path, etag, total) {
        ReusableChunks::None => (HashSet::new(), false),
        ReusableChunks::Reuse {
            completed,
            allow_untagged,
        } => (completed, allow_untagged),
        ReusableChunks::VerifyUntagged(candidate) => {
            if !clients.is_empty()
                && verify_chunk_sample(clients, url, temp_path, total, chunk_size, &candidate)
                    .await
                    .is_ok()
            {
                (candidate, true)
            } else {
                (HashSet::new(), false)
            }
        }
    };

    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(temp_path)
        .map_err(|e| format!("Could not open partial file: {e}"))?;
    if completed.is_empty() {
        let _ = fs::remove_file(state_path);
        file.set_len(0).map_err(|e| e.to_string())?;
    }
    let file = Arc::new(file);

    let queue = Arc::new(Mutex::new(0..chunk_count));
    let completed_bytes: u64 = completed
        .iter()
        .map(|index| chunk_len(*index, total, chunk_size))
        .sum();
    let mut saved_count = completed.len();
    let completed_chunks = Arc::new(Mutex::new(completed));
    let downloaded = Arc::new(AtomicU64::new(completed_bytes));

    let worker_count = (clients.len() * 6).min(MAX_WORKERS).max(clients.len());
    let (abort_tx, abort_rx) = watch::channel(false);
    let mut handles = FuturesUnordered::new();
    for worker_index in 0..worker_count {
        let clients = clients.to_vec();
        let url = url.to_string();
        let file = file.clone();
        let queue = queue.clone();
        let completed_chunks = completed_chunks.clone();
        let downloaded = downloaded.clone();
        let etag = etag.map(str::to_owned);
        let mut worker_stop = stop_rx.clone();
        let abort_rx = abort_rx.clone();
        handles.push(crate::async_rt::spawn(async move {
            worker_loop(
                worker_index,
                &clients,
                &url,
                &file,
                &queue,
                &completed_chunks,
                &downloaded,
                etag.as_deref(),
                total,
                chunk_size,
                &mut worker_stop,
                abort_rx,
            )
            .await
        }));
    }

    let mut last_checkpoint = Instant::now();
    let start = Instant::now();
    let mut meter = SpeedMeter::new(completed_bytes);
    let mut worker_error: Option<String> = None;

    while !handles.is_empty() {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(300)) => {
                let bytes = downloaded.load(Ordering::Relaxed);
                let now = Instant::now();
                if now.duration_since(last_checkpoint) >= Duration::from_secs(3) {
                    save_checkpoint_async(
                        &file,
                        state_path,
                        etag,
                        allow_untagged,
                        total,
                        &completed_chunks,
                        &mut saved_count,
                    )
                    .await;
                    last_checkpoint = now;
                }
                meter.update(bytes, 0.0);
                update_progress(manager, id, stop_rx, |item| {
                    item.downloaded_bytes = bytes.min(total);
                    item.speed_bps = meter.speed();
                });
                events::emit("downloads-updated", ());
            }
            Some(result) = handles.next() => {
                let error = match result {
                    Ok(Ok(())) => continue,
                    Ok(Err(err)) => err,
                    Err(err) => format!("Download worker stopped: {err}"),
                };
                if worker_error.is_none() {
                    worker_error = Some(error);
                    let _ = abort_tx.send(true);
                }
            }
        }
    }
    // Drain every worker before pause, retry or removal can reuse the file.
    if current_stop(stop_rx) != StopKind::Remove {
        save_checkpoint_async(
            &file,
            state_path,
            etag,
            allow_untagged,
            total,
            &completed_chunks,
            &mut saved_count,
        )
        .await;
    }

    let stop = current_stop(stop_rx);
    if stop != StopKind::Running {
        // Recalculate downloaded bytes from only fully completed chunks.
        let done: u64 = completed_chunks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|index| chunk_len(*index, total, chunk_size))
            .sum();
        update_progress(manager, id, stop_rx, |item| {
            item.downloaded_bytes = done;
        });
        return Ok(());
    }
    if let Some(err) = worker_error {
        let done: u64 = completed_chunks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|index| chunk_len(*index, total, chunk_size))
            .sum();
        update_progress(manager, id, stop_rx, |item| {
            item.downloaded_bytes = done;
            item.speed_bps = 0;
        });
        return Err(err);
    }

    let done_count = completed_chunks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .len() as u64;
    if done_count < chunk_count {
        return Err("Download ended before all segments were received".to_string());
    }
    let done_bytes: u64 = completed_chunks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|index| chunk_len(*index, total, chunk_size))
        .sum();
    let sync_file = file.clone();
    tokio::task::spawn_blocking(move || sync_file.sync_data())
        .await
        .map_err(|e| format!("Could not sync download: {e}"))?
        .map_err(|e| format!("Could not sync download: {e}"))?;
    if done_bytes != total {
        return Err("Download size mismatch".to_string());
    }
    update_progress(manager, id, stop_rx, |item| {
        item.downloaded_bytes = total;
        item.speed_bps = if start.elapsed().as_secs_f64() > 0.0 {
            (total as f64 / start.elapsed().as_secs_f64()) as u64
        } else {
            0
        };
    });
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn worker_loop(
    worker_index: usize,
    clients: &[reqwest::Client],
    url: &str,
    file: &Arc<File>,
    queue: &Mutex<std::ops::Range<u64>>,
    completed: &Arc<Mutex<HashSet<u64>>>,
    downloaded: &Arc<AtomicU64>,
    etag: Option<&str>,
    total: u64,
    chunk_size: u64,
    stop_rx: &mut watch::Receiver<StopKind>,
    mut abort_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    loop {
        if current_stop(stop_rx) != StopKind::Running || *abort_rx.borrow() {
            return Ok(());
        }
        let next_index = { queue.lock().unwrap_or_else(|e| e.into_inner()).next() };
        let Some(index) = next_index else {
            return Ok(());
        };
        if completed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&index)
        {
            continue;
        }
        let start = index * chunk_size;
        let end = (start + chunk_len(index, total, chunk_size) - 1).min(total - 1);
        let expected = end - start + 1;

        let mut attempt = 0usize;
        let mut last_error = String::new();
        while attempt < clients.len() + 1 {
            if attempt > 0 {
                let backoff_ms = (200u64 << (attempt - 1).min(4)).min(2000);
                tokio::select! {
                    _ = wait_for_stop(stop_rx.clone()) => return Ok(()),
                    _ = abort_rx.changed() => return Ok(()),
                    _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {}
                }
            }
            if current_stop(stop_rx) != StopKind::Running || *abort_rx.borrow() {
                return Ok(());
            }
            let client = &clients[(worker_index + attempt) % clients.len()];
            attempt += 1;

            let mut request = client
                .get(url)
                .header(reqwest::header::RANGE, format!("bytes={start}-{end}"));
            if let Some(tag) = etag {
                request = request.header(reqwest::header::IF_RANGE, tag);
            }
            let send_future = request.send();
            let response = tokio::select! {
                _ = wait_for_stop(stop_rx.clone()) => return Ok(()),
                _ = abort_rx.changed() => return Ok(()),
                result = send_future => result,
            };
            let response = match response {
                Ok(response) => response,
                Err(err) => {
                    last_error = format!("Network error: {err}");
                    continue;
                }
            };
            if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
                last_error = format!("Server rejected range request ({})", response.status());
                continue;
            }
            if has_unsupported_encoding(response.headers()) {
                return Err(
                    "Server sent compressed data for a byte range, which would corrupt the file."
                        .to_string(),
                );
            }
            if let Some(expected_tag) = etag
                && let Some(resp_tag) = response
                    .headers()
                    .get(reqwest::header::ETAG)
                    .and_then(|v| v.to_str().ok())
                && resp_tag != expected_tag
            {
                return Err(
                    "The file changed on the server while downloading. Restart or update the link."
                        .to_string(),
                );
            }

            if response_range(response.headers()) != Some((start, end, total)) {
                last_error = "Server returned a mismatched byte range".to_string();
                continue;
            }
            let mut stream = response.bytes_stream();
            let mut offset = start;
            let mut received = 0u64;
            let mut failed: Option<String> = None;
            const WRITE_BATCH_BYTES: usize = 256 * 1024;
            let mut write_buf = Vec::with_capacity(WRITE_BATCH_BYTES);
            let mut write_offset = start;
            let flush_buf = |file: &Arc<File>, buf: &mut Vec<u8>, off: &mut u64| {
                let data = std::mem::replace(buf, Vec::with_capacity(WRITE_BATCH_BYTES));
                let file_clone = file.clone();
                let pos = *off;
                *off += data.len() as u64;
                async move {
                    tokio::task::spawn_blocking(move || write_at_all(&file_clone, &data, pos))
                        .await
                        .map_err(|e| format!("Disk write failed: {e}"))?
                        .map_err(|e| format!("Disk write failed: {e}"))
                }
            };
            loop {
                let next = tokio::select! {
                    _ = wait_for_stop(stop_rx.clone()) => return Ok(()),
                    _ = abort_rx.changed() => return Ok(()),
                    item = stream.next() => item,
                };
                match next {
                    Some(Ok(bytes)) => {
                        if bytes.is_empty() {
                            continue;
                        }
                        if received + bytes.len() as u64 > expected {
                            failed = Some("Server sent more data than requested".to_string());
                            downloaded.fetch_sub(received, Ordering::Relaxed);
                            break;
                        }
                        write_buf.extend_from_slice(&bytes);
                        offset += bytes.len() as u64;
                        received += bytes.len() as u64;
                        downloaded.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                        if !throttle_download(bytes.len(), stop_rx, Some(&abort_rx)).await {
                            return Ok(());
                        }
                        if write_buf.len() >= WRITE_BATCH_BYTES
                            && let Err(err) =
                                flush_buf(file, &mut write_buf, &mut write_offset).await
                        {
                            failed = Some(err);
                            downloaded.fetch_sub(received, Ordering::Relaxed);
                            break;
                        }
                    }
                    Some(Err(err)) => {
                        downloaded.fetch_sub(received, Ordering::Relaxed);
                        failed = Some(format!("Connection interrupted: {err}"));
                        break;
                    }
                    None => break,
                }
            }
            if failed.is_none()
                && !write_buf.is_empty()
                && let Err(err) = flush_buf(file, &mut write_buf, &mut write_offset).await
            {
                failed = Some(err);
                downloaded.fetch_sub(received, Ordering::Relaxed);
            }
            debug_assert!(failed.is_some() || offset == start + received);

            if let Some(err) = failed {
                last_error = err;
                continue;
            }
            if received != expected {
                downloaded.fetch_sub(received, Ordering::Relaxed);
                last_error = format!("Incomplete segment ({received} of {expected} bytes)");
                continue;
            }

            completed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(index);
            break;
        }
        if attempt > clients.len() {
            let done = completed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&index);
            if !done {
                return Err(if last_error.is_empty() {
                    "Could not download segment".to_string()
                } else {
                    last_error
                });
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn download_single(
    manager: &DownloadManager,
    id: &str,
    clients: &[reqwest::Client],
    url: &str,
    temp_path: &Path,
    total_hint: u64,
    stop_rx: &mut watch::Receiver<StopKind>,
) -> Result<(), String> {
    let mut last_error = String::from("No network client available");
    for client in clients {
        if current_stop(stop_rx) != StopKind::Running {
            return Ok(());
        }
        let response = tokio::select! {
            _ = wait_for_stop(stop_rx.clone()) => return Ok(()),
            res = client.get(url).send() => res,
        };
        let response = match response {
            Ok(response) => response,
            Err(err) => {
                last_error = format!("Could not start download: {err}");
                continue;
            }
        };
        if response.status() != reqwest::StatusCode::OK {
            last_error = format!("Server responded with {}", response.status());
            continue;
        }
        if has_unsupported_encoding(response.headers()) {
            return Err(
                "Server sent a compressed response that cannot be safely saved.".to_string(),
            );
        }
        let total = response.content_length().unwrap_or(total_hint);
        let mut file = tokio::fs::File::create(temp_path)
            .await
            .map_err(|e| format!("Could not open file: {e}"))?;
        let mut stream = response.bytes_stream();
        let mut downloaded = 0u64;
        let mut meter = SpeedMeter::new(0);
        loop {
            let next = tokio::select! {
                _ = wait_for_stop(stop_rx.clone()) => {
                    drop(file);
                    let _ = fs::remove_file(temp_path);
                    return Ok(());
                }
                item = stream.next() => item,
            };
            match next {
                Some(Ok(bytes)) => {
                    tokio::io::AsyncWriteExt::write_all(&mut file, &bytes)
                        .await
                        .map_err(|e| format!("Disk write failed: {e}"))?;
                    downloaded += bytes.len() as u64;
                    if !throttle_download(bytes.len(), stop_rx, None).await {
                        drop(file);
                        let _ = fs::remove_file(temp_path);
                        return Ok(());
                    }
                    let tick_speed = meter.update(downloaded, 0.25);
                    update_progress(manager, id, stop_rx, |item| {
                        item.downloaded_bytes = downloaded;
                        if total > 0 {
                            item.total_bytes = total;
                        }
                        if let Some(speed) = tick_speed {
                            item.speed_bps = speed;
                        }
                    });
                    if tick_speed.is_some() {
                        events::emit("downloads-updated", ());
                    }
                }
                Some(Err(err)) => {
                    last_error = format!("Connection interrupted: {err}");
                    break;
                }
                None => {
                    if total > 0 && downloaded != total {
                        last_error = format!("Incomplete download ({downloaded} of {total} bytes)");
                        break;
                    }
                    file.sync_data()
                        .await
                        .map_err(|e| format!("Disk flush failed: {e}"))?;
                    update_progress(manager, id, stop_rx, |item| {
                        item.downloaded_bytes = downloaded;
                        if total > 0 {
                            item.total_bytes = total;
                        }
                    });
                    return Ok(());
                }
            }
        }
        // Close the file handle before removing on Windows so deletion cannot
        // fail with ERROR_SHARING_VIOLATION and leave a truncated .part behind.
        drop(file);
        let _ = fs::remove_file(temp_path);
    }
    Err(last_error)
}

#[cfg(test)]
mod tests;
