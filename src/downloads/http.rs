use super::checkpoint::{ReusableChunks, chunk_len, reusable_chunks, save_checkpoint_async};
use super::{
    CHUNK_SIZE, DownloadManager, MAX_WORKERS, SpeedMeter, StopKind, current_stop,
    filename_from_headers, update_progress, wait_for_stop, wait_until,
};
use crate::{adapters, events, prefs};
use futures_util::{StreamExt, stream::FuturesUnordered};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs::{self, File, OpenOptions},
    net::IpAddr,
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Notify, watch};

struct RateBucket {
    tokens: f64,
    last_refill: Instant,
    last_limit_kbps: u64,
}

async fn throttle_download(
    bytes: usize,
    stop_rx: &watch::Receiver<StopKind>,
    abort_rx: Option<&watch::Receiver<bool>>,
    ctrl_rx: Option<&watch::Receiver<WorkerMode>>,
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
        match (abort_rx, ctrl_rx) {
            (Some(abort), Some(ctrl)) => {
                tokio::select! {
                    biased;
                    _ = wait_for_stop(stop_rx.clone()) => return false,
                    _ = wait_until(abort.clone(), |aborted| *aborted) => return false,
                    _ = wait_until(ctrl.clone(), |mode| *mode == WorkerMode::Cancel) => return false,
                    _ = tokio::time::sleep(slice) => {}
                }
            }
            (Some(abort), None) => {
                tokio::select! {
                    biased;
                    _ = wait_for_stop(stop_rx.clone()) => return false,
                    _ = wait_until(abort.clone(), |aborted| *aborted) => return false,
                    _ = tokio::time::sleep(slice) => {}
                }
            }
            (None, Some(ctrl)) => {
                tokio::select! {
                    biased;
                    _ = wait_for_stop(stop_rx.clone()) => return false,
                    _ = wait_until(ctrl.clone(), |mode| *mode == WorkerMode::Cancel) => return false,
                    _ = tokio::time::sleep(slice) => {}
                }
            }
            (None, None) => {
                tokio::select! {
                    biased;
                    _ = wait_for_stop(stop_rx.clone()) => return false,
                    _ = tokio::time::sleep(slice) => {}
                }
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

impl Probe {
    pub(super) fn can_segment(&self) -> bool {
        // Only a strong validator binds independent ranges to one version.
        self.supports_ranges && self.total >= super::MIN_MULTI_SIZE && self.etag.is_some()
    }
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

pub(super) fn is_strong_etag(value: &str) -> bool {
    value.len() > 2
        && value.starts_with('"')
        && value.ends_with('"')
        && !value[1..value.len() - 1].contains('"')
}

pub(super) fn url_origin(raw: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(raw).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let origin = parsed.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum RouteTarget {
    Default,
    Bound(IpAddr),
}

impl RouteTarget {
    pub(super) fn id(&self) -> String {
        match self {
            Self::Default => "default".to_string(),
            Self::Bound(ip) => format!("ip:{ip}"),
        }
    }
}

#[derive(Clone)]
pub(super) struct RouteClient {
    pub(super) id: String,
    pub(super) client: reqwest::Client,
}

fn select_route_targets(
    all_adapters: &[adapters::Adapter],
    enabled_adapters: &[adapters::Adapter],
    disabled_adapters: &[String],
    merge: bool,
    enforce_exclusions: bool,
) -> Vec<RouteTarget> {
    let user_excluded = !disabled_adapters.is_empty();

    // Only bind local IPv4 addresses when the user explicitly excluded an
    // adapter or when multiple physical adapters are active for merging.
    // On single-NIC, VPN, VM, IPv6-only, or localhost setups with no disabled
    // adapters, let the OS default routing pick the right source interface.
    let should_bind = merge && (user_excluded || enabled_adapters.len() > 1);
    let mut targets = Vec::new();
    if should_bind {
        let mut seen = HashSet::new();
        for adapter in enabled_adapters {
            if let Ok(ip) = adapter.ip.parse::<IpAddr>()
                && seen.insert(ip)
            {
                targets.push(RouteTarget::Bound(ip));
            }
        }
    }
    // Never silently reuse an excluded adapter when the user disabled all of them.
    if enforce_exclusions && merge && user_excluded && !all_adapters.is_empty() {
        return targets;
    }
    if targets.is_empty() {
        targets.push(RouteTarget::Default);
    }
    targets
}

fn materialize_route_clients(
    targets: &[RouteTarget],
    cache: &mut HashMap<String, reqwest::Client>,
) -> Vec<RouteClient> {
    let mut out = Vec::with_capacity(targets.len());
    let mut active_ids = HashSet::with_capacity(targets.len());
    for target in targets {
        let id = target.id();
        if !active_ids.insert(id.clone()) {
            continue;
        }
        let client = if let Some(existing) = cache.get(&id) {
            existing.clone()
        } else {
            let built = match target {
                RouteTarget::Default => make_client(None).unwrap_or_default(),
                RouteTarget::Bound(ip) => match make_client(Some(*ip)) {
                    Some(client) => client,
                    None => continue,
                },
            };
            cache.insert(id.clone(), built.clone());
            built
        };
        out.push(RouteClient { id, client });
    }
    cache.retain(|id, _| active_ids.contains(id));
    out
}

pub(super) fn active_adapter_ids(prefs_now: &prefs::Prefs) -> Vec<String> {
    adapters::list()
        .unwrap_or_default()
        .into_iter()
        .filter(|adapter| !adapters::is_disabled(adapter, &prefs_now.disabled_adapters))
        .map(|adapter| adapter.id)
        .collect()
}

pub(super) fn build_route_clients(adapter_ids: &[String], merge: bool) -> Vec<RouteClient> {
    let prefs_now = prefs::snapshot();
    let all_adapters = adapters::list().unwrap_or_default();
    let enabled_adapters: Vec<adapters::Adapter> = all_adapters
        .iter()
        .filter(|adapter| adapters::is_disabled(adapter, adapter_ids))
        .cloned()
        .collect();
    let targets = select_route_targets(
        &all_adapters,
        &enabled_adapters,
        &prefs_now.disabled_adapters,
        merge,
        cfg!(windows),
    );
    materialize_route_clients(&targets, &mut HashMap::new())
}

pub(super) fn build_clients(adapter_ids: &[String], merge: bool) -> Vec<reqwest::Client> {
    build_route_clients(adapter_ids, merge)
        .into_iter()
        .map(|route| route.client)
        .collect()
}

fn resolve_current_targets(merge: bool) -> Option<Vec<RouteTarget>> {
    let prefs_now = prefs::snapshot();
    let all_adapters = match adapters::list() {
        Ok(list) => list,
        Err(err) => {
            log::warn!("Could not refresh network adapters for download rebalancing: {err}");
            return None;
        }
    };
    let enabled: Vec<adapters::Adapter> = all_adapters
        .iter()
        .filter(|adapter| !adapters::is_disabled(adapter, &prefs_now.disabled_adapters))
        .cloned()
        .collect();
    Some(select_route_targets(
        &all_adapters,
        &enabled,
        &prefs_now.disabled_adapters,
        merge,
        cfg!(windows),
    ))
}

#[cfg(test)]
fn spawn_route_watcher<F>(
    initial: Vec<RouteClient>,
    resolve: F,
    poll_interval: Duration,
    stop_rx: watch::Receiver<StopKind>,
    done_rx: watch::Receiver<bool>,
) -> watch::Receiver<Vec<RouteClient>>
where
    F: Fn() -> Option<Vec<RouteTarget>> + Send + Sync + 'static,
{
    let (tx, rx) = watch::channel(initial.clone());
    let resolve = Arc::new(resolve);
    crate::async_rt::spawn(async move {
        let mut events_rx = events::subscribe();
        let mut cache: HashMap<String, reqwest::Client> = initial
            .iter()
            .map(|route| (route.id.clone(), route.client.clone()))
            .collect();
        let mut last_target_ids: Vec<String> =
            initial.iter().map(|route| route.id.clone()).collect();
        let mut last_sent_ids = last_target_ids.clone();
        let mut poll =
            tokio::time::interval_at(tokio::time::Instant::now() + poll_interval, poll_interval);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        let mut check_now = true;
        loop {
            if check_now {
                check_now = false;
                if current_stop(&stop_rx) != StopKind::Running || *done_rx.borrow() {
                    break;
                }
                let resolver = resolve.clone();
                let resolved = tokio::task::spawn_blocking(move || resolver()).await;
                if current_stop(&stop_rx) != StopKind::Running || *done_rx.borrow() {
                    break;
                }
                if let Ok(Some(targets)) = resolved {
                    let mut seen = HashSet::with_capacity(targets.len());
                    let next_target_ids: Vec<String> = targets
                        .iter()
                        .map(RouteTarget::id)
                        .filter(|id| seen.insert(id.clone()))
                        .collect();
                    if next_target_ids != last_target_ids {
                        last_target_ids = next_target_ids;
                        let next_clients = materialize_route_clients(&targets, &mut cache);
                        let next_sent_ids: Vec<String> =
                            next_clients.iter().map(|route| route.id.clone()).collect();
                        if next_sent_ids != last_sent_ids {
                            last_sent_ids = next_sent_ids;
                            if tx.send(next_clients).is_err() {
                                break;
                            }
                        }
                    }
                }
            }

            tokio::select! {
                biased;
                _ = wait_for_stop(stop_rx.clone()) => break,
                _ = wait_until(done_rx.clone(), |done| *done) => break,
                _ = tx.closed() => break,
                event = events_rx.recv() => {
                    match event {
                        Ok(("prefs-updated" | "adapters-updated", _))
                        | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            check_now = true;
                        }
                        Ok(_) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                _ = poll.tick() => {
                    check_now = true;
                }
            }
        }
    });
    rx
}

struct SystemRouteWatcher {
    tx: watch::Sender<Vec<RouteClient>>,
    wake: Arc<Notify>,
}

fn system_route_watcher() -> &'static SystemRouteWatcher {
    static WATCHER: OnceLock<SystemRouteWatcher> = OnceLock::new();
    WATCHER.get_or_init(|| {
        let (tx, _rx) = watch::channel(Vec::new());
        let wake = Arc::new(Notify::new());
        let watcher = SystemRouteWatcher {
            tx: tx.clone(),
            wake: wake.clone(),
        };
        crate::async_rt::spawn(run_system_route_watcher(tx, wake));
        watcher
    })
}

fn route_client_ids(routes: &[RouteClient]) -> Vec<String> {
    routes.iter().map(|route| route.id.clone()).collect()
}

fn subscribe_system_route_watcher(initial: &[RouteClient]) -> watch::Receiver<Vec<RouteClient>> {
    let watcher = system_route_watcher();
    if watcher.tx.receiver_count() == 0 {
        let initial = initial.to_vec();
        watcher.tx.send_if_modified(|current| {
            let changed = route_client_ids(current) != route_client_ids(&initial);
            *current = initial;
            changed
        });
    }
    let rx = watcher.tx.subscribe();
    watcher.wake.notify_one();
    rx
}

async fn run_system_route_watcher(tx: watch::Sender<Vec<RouteClient>>, wake: Arc<Notify>) {
    let mut events_rx = events::subscribe();
    let mut cache: HashMap<String, reqwest::Client> = HashMap::new();
    let mut poll = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(1),
        Duration::from_secs(1),
    );
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        // Only watch adapters/prefs while at least one download is subscribed.
        while tx.receiver_count() == 0 {
            wake.notified().await;
        }
        let mut check_now = true;
        while tx.receiver_count() > 0 {
            if check_now {
                check_now = false;
                let resolved = tokio::task::spawn_blocking(|| resolve_current_targets(true)).await;
                if tx.receiver_count() == 0 {
                    break;
                }
                if let Ok(Some(targets)) = resolved {
                    let mut seen = HashSet::with_capacity(targets.len());
                    let next_target_ids: Vec<String> = targets
                        .iter()
                        .map(RouteTarget::id)
                        .filter(|id| seen.insert(id.clone()))
                        .collect();
                    let current_matches = {
                        let current = tx.borrow();
                        current.len() == next_target_ids.len()
                            && current
                                .iter()
                                .zip(&next_target_ids)
                                .all(|(route, id)| &route.id == id)
                    };
                    if !current_matches {
                        let next_clients = materialize_route_clients(&targets, &mut cache);
                        let next_ids = route_client_ids(&next_clients);
                        tx.send_if_modified(|current| {
                            if route_client_ids(current) == next_ids {
                                false
                            } else {
                                *current = next_clients;
                                true
                            }
                        });
                    }
                }
            }
            tokio::select! {
                biased;
                _ = wake.notified() => {
                    check_now = true;
                }
                event = events_rx.recv() => {
                    match event {
                        Ok(("prefs-updated" | "adapters-updated", _))
                        | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            check_now = true;
                        }
                        Ok(_) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                    }
                }
                _ = poll.tick() => {
                    check_now = true;
                }
            }
        }
    }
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

const FULL_VERIFY_MAX_BYTES: u64 = 1024 * 1024;
const SAMPLE_BLOCK_BYTES: u64 = 32 * 1024;
const MAX_SAMPLE_POINTS: usize = 12;

fn build_verification_ranges(
    completed: &HashSet<u64>,
    total: u64,
    chunk_size: u64,
) -> Result<Vec<(u64, u64)>, String> {
    if completed.is_empty() || chunk_size == 0 || total == 0 {
        return Ok(Vec::new());
    }
    let mut indices: Vec<u64> = completed.iter().copied().collect();
    indices.sort_unstable();

    let mut spans: Vec<(u64, u64)> = Vec::new();
    let mut total_saved = 0u64;
    for index in indices {
        let start = index
            .checked_mul(chunk_size)
            .ok_or_else(|| "Saved chunk range overflowed".to_string())?;
        let len = chunk_len(index, total, chunk_size);
        if len == 0 {
            continue;
        }
        let end = start + len - 1;
        total_saved = total_saved.saturating_add(len);
        if let Some(last) = spans.last_mut()
            && last.1.saturating_add(1) == start
        {
            last.1 = end;
        } else {
            spans.push((start, end));
        }
    }
    if total_saved == 0 {
        return Ok(Vec::new());
    }
    if total_saved <= FULL_VERIFY_MAX_BYTES {
        return Ok(spans);
    }

    // Bounded multi-point sampling: head, tail, and evenly spaced interior
    // windows across the saved byte stream, capped at
    // MAX_SAMPLE_POINTS * SAMPLE_BLOCK_BYTES (384 KiB).
    let block_len = SAMPLE_BLOCK_BYTES.min(total_saved);
    let max_offset = total_saved - block_len;
    let mut logical_windows: Vec<(u64, u64)> = Vec::with_capacity(MAX_SAMPLE_POINTS);
    for i in 0..MAX_SAMPLE_POINTS {
        let start = if MAX_SAMPLE_POINTS <= 1 {
            0
        } else {
            (u128::from(max_offset) * (i as u128) / ((MAX_SAMPLE_POINTS - 1) as u128)) as u64
        };
        let end = start + block_len - 1;
        if let Some(last) = logical_windows.last_mut()
            && start <= last.1.saturating_add(1)
        {
            last.1 = last.1.max(end);
        } else {
            logical_windows.push((start, end));
        }
    }

    let mut physical: Vec<(u64, u64)> = Vec::new();
    let mut span_idx = 0usize;
    let mut span_logical_start = 0u64;
    for (win_start, win_end) in logical_windows {
        while span_idx < spans.len() {
            let (phys_start, phys_end) = spans[span_idx];
            let span_len = phys_end - phys_start + 1;
            let span_logical_end = span_logical_start + span_len - 1;
            if span_logical_end < win_start {
                span_logical_start += span_len;
                span_idx += 1;
                continue;
            }
            if span_logical_start > win_end {
                break;
            }
            let overlap_start = win_start.max(span_logical_start);
            let overlap_end = win_end.min(span_logical_end);
            let p_start = phys_start + (overlap_start - span_logical_start);
            let p_end = phys_start + (overlap_end - span_logical_start);
            if let Some(last) = physical.last_mut()
                && p_start <= last.1.saturating_add(1)
            {
                last.1 = last.1.max(p_end);
            } else {
                physical.push((p_start, p_end));
            }
            if span_logical_end <= win_end {
                span_logical_start += span_len;
                span_idx += 1;
            } else {
                break;
            }
        }
    }
    Ok(physical)
}

/// Returns false only for a confirmed byte mismatch. Transport or protocol
/// errors leave the checkpoint intact for a later retry.
pub(super) async fn verify_reused_chunks(
    clients: &[reqwest::Client],
    url: &str,
    temp_path: &Path,
    etag: Option<&str>,
    total: u64,
    chunk_size: u64,
    completed: &HashSet<u64>,
) -> Result<bool, String> {
    use std::io::{Read, Seek, SeekFrom};

    const COMPARE_BUF_BYTES: usize = 64 * 1024;

    let ranges = build_verification_ranges(completed, total, chunk_size)?;
    if ranges.is_empty() {
        return Ok(true);
    }

    let mut file =
        File::open(temp_path).map_err(|e| format!("Could not read partial file: {e}"))?;
    let mut local = vec![0u8; COMPARE_BUF_BYTES];

    for (start, end) in ranges {
        let len = end - start + 1;

        let mut verified = false;
        let mut last_error = String::from("Enable a connected adapter in Networks");
        for client in clients {
            file.seek(SeekFrom::Start(start))
                .map_err(|e| format!("Could not read partial file: {e}"))?;
            let mut request = client
                .get(url)
                .header(reqwest::header::RANGE, format!("bytes={start}-{end}"));
            if let Some(tag) = etag {
                request = request.header(reqwest::header::IF_RANGE, tag);
            }
            let response = match request.send().await {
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
            if let Some(expected) = etag
                && let Some(actual) = response.headers().get(reqwest::header::ETAG)
                && actual != expected
            {
                return Err(
                    "The file changed during verification. Existing progress was kept.".into(),
                );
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
            let mut received = 0u64;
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
                if received + bytes.len() as u64 > len {
                    return Err(
                        "The new link returned more data than requested during verification. Existing progress was kept."
                            .to_string(),
                    );
                }
                for piece in bytes.chunks(COMPARE_BUF_BYTES) {
                    let local = &mut local[..piece.len()];
                    file.read_exact(local)
                        .map_err(|e| format!("Could not read partial file: {e}"))?;
                    if local != piece {
                        return Ok(false);
                    }
                }
                received += bytes.len() as u64;
            }
            if let Some(err) = stream_err {
                last_error = err;
                continue;
            }
            if received != len {
                return Err(
                    "The server returned an incomplete range. Existing progress was kept."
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
    Ok(true)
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkerMode {
    Run,
    Drain,
    Cancel,
}

struct WorkerSlot {
    worker_id: u64,
    ctrl_tx: watch::Sender<WorkerMode>,
    mode: WorkerMode,
}

#[derive(Default)]
struct ChunkFailures {
    per_route: HashMap<String, usize>,
}

struct SegmentQueueState {
    pending: BTreeSet<u64>,
    in_flight: HashSet<u64>,
    active_routes: HashSet<String>,
    failures: HashMap<u64, ChunkFailures>,
}

#[derive(Debug, PartialEq, Eq)]
enum ClaimResult {
    Claimed(u64),
    Wait,
    Done,
}

#[derive(Debug, PartialEq, Eq)]
enum FailureOutcome {
    Retry,
    Retired,
    Exhausted,
}

struct SegmentQueue {
    state: Mutex<SegmentQueueState>,
    notify: Notify,
}

impl SegmentQueue {
    fn new(chunk_count: u64, completed: &HashSet<u64>) -> Self {
        let pending = (0..chunk_count)
            .filter(|index| !completed.contains(index))
            .collect();
        Self {
            state: Mutex::new(SegmentQueueState {
                pending,
                in_flight: HashSet::new(),
                active_routes: HashSet::new(),
                failures: HashMap::new(),
            }),
            notify: Notify::new(),
        }
    }

    fn set_active_routes(&self, routes: &HashSet<String>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active_routes = routes.clone();
        // Prune failure history for removed routes so stale failures from a
        // dropped adapter never poison the retry budget of healthy adapters.
        state.failures.retain(|_, failures| {
            failures
                .per_route
                .retain(|route_id, _| routes.contains(route_id));
            !failures.per_route.is_empty()
        });
        drop(state);
        self.notify.notify_waiters();
    }

    fn is_route_active(&self, route_id: &str) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_routes
            .contains(route_id)
    }

    fn is_complete(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.pending.is_empty() && state.in_flight.is_empty()
    }

    fn try_claim(&self, route_id: &str) -> ClaimResult {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.pending.is_empty() && state.in_flight.is_empty() {
            return ClaimResult::Done;
        }
        if state.pending.is_empty()
            || state.active_routes.is_empty()
            || !state.active_routes.contains(route_id)
        {
            return ClaimResult::Wait;
        }

        // Prefer the lowest-index pending chunk that has not failed on this route.
        if let Some(&index) = state.pending.iter().find(|&&idx| {
            state
                .failures
                .get(&idx)
                .is_none_or(|f| !f.per_route.contains_key(route_id))
        }) {
            state.pending.remove(&index);
            state.in_flight.insert(index);
            return ClaimResult::Claimed(index);
        }

        // Only retry a chunk on a route that already failed it when every
        // currently active route has already attempted and failed it.
        if let Some(&index) = state.pending.iter().find(|&&idx| {
            let failed = state.failures.get(&idx);
            state
                .active_routes
                .iter()
                .all(|active| failed.is_some_and(|f| f.per_route.contains_key(active)))
        }) {
            state.pending.remove(&index);
            state.in_flight.insert(index);
            return ClaimResult::Claimed(index);
        }

        ClaimResult::Wait
    }

    fn mark_completed(&self, index: u64) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.in_flight.remove(&index);
        state.failures.remove(&index);
        let done = state.pending.is_empty() && state.in_flight.is_empty();
        drop(state);
        if done {
            self.notify.notify_waiters();
        }
    }

    fn requeue_without_failure(&self, index: u64) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.in_flight.remove(&index) {
            state.pending.insert(index);
        }
        drop(state);
        self.notify.notify_waiters();
    }

    fn record_failure(&self, index: u64, route_id: &str) -> FailureOutcome {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        state.in_flight.remove(&index);

        // If this route was already retired, hand the chunk back cleanly
        // without poisoning retry budgets for healthy adapters.
        if !state.active_routes.contains(route_id) {
            state.pending.insert(index);
            drop(guard);
            self.notify.notify_waiters();
            return FailureOutcome::Retired;
        }

        let entry = state.failures.entry(index).or_default();
        *entry.per_route.entry(route_id.to_owned()).or_insert(0) += 1;

        let active_count = state.active_routes.len();
        let max_attempts = active_count + 1;
        let active_failures: usize = state
            .active_routes
            .iter()
            .map(|active| entry.per_route.get(active).copied().unwrap_or(0))
            .sum();
        let all_active_failed = active_count > 0
            && state
                .active_routes
                .iter()
                .all(|active| entry.per_route.get(active).copied().unwrap_or(0) > 0);
        let exhausted = all_active_failed && active_failures >= max_attempts;

        state.pending.insert(index);
        drop(guard);
        self.notify.notify_waiters();
        if exhausted {
            FailureOutcome::Exhausted
        } else {
            FailureOutcome::Retry
        }
    }
}

struct ChunkClaim<'a> {
    queue: &'a SegmentQueue,
    index: u64,
    active: bool,
}

impl<'a> ChunkClaim<'a> {
    fn new(queue: &'a SegmentQueue, index: u64) -> Self {
        Self {
            queue,
            index,
            active: true,
        }
    }

    fn complete(mut self) {
        self.active = false;
        self.queue.mark_completed(self.index);
    }

    fn fail(mut self, route_id: &str) -> FailureOutcome {
        self.active = false;
        self.queue.record_failure(self.index, route_id)
    }
}

impl Drop for ChunkClaim<'_> {
    fn drop(&mut self) {
        if self.active {
            self.queue.requeue_without_failure(self.index);
        }
    }
}

struct ActiveBytes<'a> {
    counter: &'a AtomicU64,
    added: u64,
    committed: bool,
}

impl<'a> ActiveBytes<'a> {
    fn new(counter: &'a AtomicU64) -> Self {
        Self {
            counter,
            added: 0,
            committed: false,
        }
    }

    fn add(&mut self, bytes: u64) {
        self.counter.fetch_add(bytes, Ordering::Relaxed);
        self.added += bytes;
    }

    fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for ActiveBytes<'_> {
    fn drop(&mut self) {
        if !self.committed && self.added > 0 {
            self.counter.fetch_sub(self.added, Ordering::Relaxed);
        }
    }
}

fn remove_worker_slot(
    route_workers: &mut HashMap<String, Vec<WorkerSlot>>,
    route_id: &str,
    worker_id: u64,
) {
    if let Some(slots) = route_workers.get_mut(route_id) {
        slots.retain(|slot| slot.worker_id != worker_id);
        if slots.is_empty() {
            route_workers.remove(route_id);
        }
    }
}

type WorkerJoinResult = (u64, String, Result<(), String>);

#[allow(clippy::too_many_arguments)]
pub(super) async fn download_segmented_live(
    manager: &DownloadManager,
    id: &str,
    initial_routes: &[RouteClient],
    merge: bool,
    url: &str,
    temp_path: &Path,
    state_path: &Path,
    etag: Option<&str>,
    total: u64,
    stop_rx: &mut watch::Receiver<StopKind>,
) -> Result<(), String> {
    const EMPTY_ROUTES_GRACE: Duration = Duration::from_secs(30);
    let routes_rx = if merge {
        subscribe_system_route_watcher(initial_routes)
    } else {
        let (_tx, rx) = watch::channel(initial_routes.to_vec());
        rx
    };
    download_segmented_with_routes(
        manager,
        id,
        routes_rx,
        url,
        temp_path,
        state_path,
        etag,
        total,
        stop_rx,
        EMPTY_ROUTES_GRACE,
    )
    .await
}

#[cfg(test)]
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
    let initial: Vec<RouteClient> = clients
        .iter()
        .enumerate()
        .map(|(i, client)| RouteClient {
            id: format!("static-{i}"),
            client: client.clone(),
        })
        .collect();
    let (_tx, rx) = watch::channel(initial);
    drop(_tx);
    download_segmented_with_routes(
        manager,
        id,
        rx,
        url,
        temp_path,
        state_path,
        etag,
        total,
        stop_rx,
        Duration::ZERO,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn download_segmented_with_routes(
    manager: &DownloadManager,
    id: &str,
    mut routes_rx: watch::Receiver<Vec<RouteClient>>,
    url: &str,
    temp_path: &Path,
    state_path: &Path,
    etag: Option<&str>,
    total: u64,
    stop_rx: &mut watch::Receiver<StopKind>,
    empty_routes_grace: Duration,
) -> Result<(), String> {
    let chunk_size = CHUNK_SIZE;
    let chunk_count = total.div_ceil(chunk_size);
    let initial_routes = routes_rx.borrow_and_update().clone();
    let initial_clients: Vec<reqwest::Client> = initial_routes
        .iter()
        .map(|route| route.client.clone())
        .collect();

    let origin = url_origin(url);
    let (completed, allow_untagged) =
        match reusable_chunks(temp_path, state_path, etag, origin.as_deref(), total) {
            ReusableChunks::None => (HashSet::new(), false),
            ReusableChunks::Reuse {
                completed,
                allow_untagged,
            } => (completed, allow_untagged),
            ReusableChunks::Verify(candidate) => {
                if initial_clients.is_empty() {
                    (HashSet::new(), false)
                } else {
                    let matches = tokio::select! {
                        biased;
                        _ = wait_for_stop(stop_rx.clone()) => return Ok(()),
                        result = verify_reused_chunks(
                            &initial_clients, url, temp_path, etag, total, chunk_size, &candidate,
                        ) => result?,
                    };
                    if matches {
                        (candidate, etag.is_none())
                    } else {
                        log::warn!("Saved bytes differ from the source. Restarting from zero.");
                        (HashSet::new(), false)
                    }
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
        // Restarting discards any unverified saved progress; reset displayed
        // progress immediately instead of leaving stale bytes visible.
        update_progress(manager, id, stop_rx, |item| {
            item.downloaded_bytes = 0;
        });
    }
    let file = Arc::new(file);

    let queue = Arc::new(SegmentQueue::new(chunk_count, &completed));
    let completed_bytes: u64 = completed
        .iter()
        .map(|index| chunk_len(*index, total, chunk_size))
        .sum();
    let mut saved_count = completed.len();
    let completed_chunks = Arc::new(Mutex::new(completed));
    let downloaded = Arc::new(AtomicU64::new(completed_bytes));

    let (abort_tx, abort_rx) = watch::channel(false);
    let mut handles: FuturesUnordered<tokio::task::JoinHandle<WorkerJoinResult>> =
        FuturesUnordered::new();
    let mut route_workers: HashMap<String, Vec<WorkerSlot>> = HashMap::new();
    let mut next_worker_id = 0u64;
    let mut active_route_count = 0usize;
    let mut empty_routes_since: Option<Instant> = None;
    let mut routes_closed = routes_rx.has_changed().is_err();

    let mut rebalance =
        |next_routes: Vec<RouteClient>,
         route_workers: &mut HashMap<String, Vec<WorkerSlot>>,
         handles: &mut FuturesUnordered<tokio::task::JoinHandle<WorkerJoinResult>>,
         active_route_count: &mut usize,
         empty_routes_since: &mut Option<Instant>| {
            let mut seen = HashSet::with_capacity(next_routes.len());
            let deduped: Vec<RouteClient> = next_routes
                .into_iter()
                .filter(|route| seen.insert(route.id.clone()))
                .collect();
            let next_ids: HashSet<String> = deduped.iter().map(|route| route.id.clone()).collect();

            // Update active route membership before cancelling retired workers so
            // any concurrent socket errors on dying routes are treated as retired.
            queue.set_active_routes(&next_ids);

            for (route_id, slots) in route_workers.iter_mut() {
                if !next_ids.contains(route_id) {
                    for slot in slots.iter_mut() {
                        if slot.mode != WorkerMode::Cancel {
                            slot.mode = WorkerMode::Cancel;
                            slot.ctrl_tx.send_replace(WorkerMode::Cancel);
                        }
                    }
                }
            }

            *active_route_count = deduped.len();
            if deduped.is_empty() {
                if empty_routes_since.is_none() {
                    *empty_routes_since = Some(Instant::now());
                }
                return;
            }
            *empty_routes_since = None;

            let n = deduped.len();
            let total_target = (n * 6).min(MAX_WORKERS).max(n);
            let base = total_target / n;
            let extra = total_target % n;

            for (idx, route) in deduped.into_iter().enumerate() {
                let target = base + usize::from(idx < extra);
                let slots = route_workers.entry(route.id.clone()).or_default();
                let mut running = slots
                    .iter()
                    .filter(|slot| slot.mode == WorkerMode::Run)
                    .count();

                if running < target {
                    // Always spawn fresh workers rather than reviving Drain slots:
                    // a Drain worker may have already exited before its JoinHandle
                    // is polled, so reviving it could permanently under-staff the route.
                    while running < target {
                        let worker_id = next_worker_id;
                        next_worker_id += 1;
                        let (ctrl_tx, ctrl_rx) = watch::channel(WorkerMode::Run);
                        let route_id = route.id.clone();
                        let client = route.client.clone();
                        let url = url.to_string();
                        let file = file.clone();
                        let queue = queue.clone();
                        let completed_chunks = completed_chunks.clone();
                        let downloaded = downloaded.clone();
                        let etag = etag.map(str::to_owned);
                        let mut worker_stop = stop_rx.clone();
                        let worker_abort = abort_rx.clone();
                        handles.push(crate::async_rt::spawn(async move {
                            let result = worker_loop(
                                &route_id,
                                &client,
                                &url,
                                &file,
                                &queue,
                                &completed_chunks,
                                &downloaded,
                                etag.as_deref(),
                                total,
                                chunk_size,
                                &mut worker_stop,
                                worker_abort,
                                ctrl_rx,
                            )
                            .await;
                            (worker_id, route_id, result)
                        }));
                        slots.push(WorkerSlot {
                            worker_id,
                            ctrl_tx,
                            mode: WorkerMode::Run,
                        });
                        running += 1;
                    }
                } else if running > target {
                    let mut to_drain = running - target;
                    for slot in slots.iter_mut().rev() {
                        if to_drain == 0 {
                            break;
                        }
                        if slot.mode == WorkerMode::Run {
                            slot.mode = WorkerMode::Drain;
                            slot.ctrl_tx.send_replace(WorkerMode::Drain);
                            to_drain -= 1;
                        }
                    }
                }
            }
            queue.notify.notify_waiters();
        };

    if !queue.is_complete() {
        rebalance(
            initial_routes,
            &mut route_workers,
            &mut handles,
            &mut active_route_count,
            &mut empty_routes_since,
        );
    }

    let mut last_checkpoint = Instant::now();
    let start = Instant::now();
    let mut meter = SpeedMeter::new(completed_bytes);
    let mut worker_error: Option<String> = None;
    let mut tick = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_millis(300),
        Duration::from_millis(300),
    );
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        let stop_now = current_stop(stop_rx);
        if stop_now != StopKind::Running || worker_error.is_some() || queue.is_complete() {
            if handles.is_empty() {
                break;
            }
        } else if active_route_count == 0 {
            let expired =
                empty_routes_since.is_some_and(|since| since.elapsed() >= empty_routes_grace);
            if routes_closed || expired {
                worker_error = Some("Enable a connected adapter in Networks".to_string());
                let _ = abort_tx.send(true);
                if handles.is_empty() {
                    break;
                }
            }
        } else if handles.is_empty() {
            worker_error = Some("Download ended before all segments were received".to_string());
            let _ = abort_tx.send(true);
            break;
        }

        let draining =
            stop_now != StopKind::Running || worker_error.is_some() || queue.is_complete();
        let empty_deadline = if !draining && active_route_count == 0 && !routes_closed {
            empty_routes_since
                .map(|since| tokio::time::Instant::from_std(since + empty_routes_grace))
        } else {
            None
        };

        tokio::select! {
            _ = wait_for_stop(stop_rx.clone()), if stop_now == StopKind::Running => {}
            _ = async { tokio::time::sleep_until(empty_deadline.unwrap()).await }, if empty_deadline.is_some() => {}
            changed = routes_rx.changed(), if !draining && !routes_closed => {
                match changed {
                    Ok(()) => {
                        let next_routes = routes_rx.borrow_and_update().clone();
                        rebalance(
                            next_routes,
                            &mut route_workers,
                            &mut handles,
                            &mut active_route_count,
                            &mut empty_routes_since,
                        );
                    }
                    Err(_) => {
                        routes_closed = true;
                    }
                }
            }
            _ = tick.tick(), if !draining => {
                let bytes = downloaded.load(Ordering::Relaxed);
                let now = Instant::now();
                if now.duration_since(last_checkpoint) >= Duration::from_secs(3) {
                    save_checkpoint_async(
                        &file,
                        state_path,
                        etag,
                        origin.as_deref(),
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
            Some(result) = handles.next(), if !handles.is_empty() => {
                let error = match result {
                    Ok((worker_id, route_id, Ok(()))) => {
                        remove_worker_slot(&mut route_workers, &route_id, worker_id);
                        continue;
                    }
                    Ok((worker_id, route_id, Err(err))) => {
                        remove_worker_slot(&mut route_workers, &route_id, worker_id);
                        err
                    }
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
            origin.as_deref(),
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
    route_id: &str,
    client: &reqwest::Client,
    url: &str,
    file: &Arc<File>,
    queue: &SegmentQueue,
    completed: &Arc<Mutex<HashSet<u64>>>,
    downloaded: &Arc<AtomicU64>,
    etag: Option<&str>,
    total: u64,
    chunk_size: u64,
    stop_rx: &mut watch::Receiver<StopKind>,
    abort_rx: watch::Receiver<bool>,
    ctrl_rx: watch::Receiver<WorkerMode>,
) -> Result<(), String> {
    let mut consecutive_failures = 0u32;

    loop {
        if current_stop(stop_rx) != StopKind::Running
            || *abort_rx.borrow()
            || *ctrl_rx.borrow() != WorkerMode::Run
        {
            return Ok(());
        }

        // Register for queue wakeups before checking state to avoid missed
        // notifications if another worker re-queues a range concurrently.
        let notified = queue.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        let index = match queue.try_claim(route_id) {
            ClaimResult::Claimed(index) => index,
            ClaimResult::Done => return Ok(()),
            ClaimResult::Wait => {
                tokio::select! {
                    biased;
                    _ = wait_for_stop(stop_rx.clone()) => return Ok(()),
                    _ = wait_until(abort_rx.clone(), |aborted| *aborted) => return Ok(()),
                    _ = wait_until(ctrl_rx.clone(), |mode| *mode != WorkerMode::Run) => return Ok(()),
                    _ = &mut notified => continue,
                }
            }
        };

        let claim = ChunkClaim::new(queue, index);
        if completed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&index)
        {
            claim.complete();
            continue;
        }

        let start = index * chunk_size;
        let end = (start + chunk_len(index, total, chunk_size) - 1).min(total - 1);
        let expected = end - start + 1;

        let is_cancelled = || {
            current_stop(stop_rx) != StopKind::Running
                || *abort_rx.borrow()
                || *ctrl_rx.borrow() == WorkerMode::Cancel
        };

        let mut request = client
            .get(url)
            .header(reqwest::header::RANGE, format!("bytes={start}-{end}"));
        if let Some(tag) = etag {
            request = request.header(reqwest::header::IF_RANGE, tag);
        }

        let send_future = request.send();
        let response = tokio::select! {
            biased;
            _ = wait_for_stop(stop_rx.clone()) => return Ok(()),
            _ = wait_until(abort_rx.clone(), |aborted| *aborted) => return Ok(()),
            _ = wait_until(ctrl_rx.clone(), |mode| *mode == WorkerMode::Cancel) => return Ok(()),
            result = send_future => result,
        };

        let failure_err: Option<String> = match response {
            Err(err) => Some(format!("Network error: {err}")),
            Ok(response) => {
                if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
                    Some(format!(
                        "Server rejected range request ({})",
                        response.status()
                    ))
                } else if has_unsupported_encoding(response.headers()) {
                    if is_cancelled() || !queue.is_route_active(route_id) {
                        return Ok(());
                    }
                    return Err(
                        "Server sent compressed data for a byte range, which would corrupt the file."
                            .to_string(),
                    );
                } else if let Some(expected_tag) = etag
                    && let Some(resp_tag) = response
                        .headers()
                        .get(reqwest::header::ETAG)
                        .and_then(|v| v.to_str().ok())
                    && resp_tag != expected_tag
                {
                    if is_cancelled() || !queue.is_route_active(route_id) {
                        return Ok(());
                    }
                    return Err(
                        "The file changed on the server while downloading. Restart or update the link."
                            .to_string(),
                    );
                } else if response_range(response.headers()) != Some((start, end, total)) {
                    Some("Server returned a mismatched byte range".to_string())
                } else {
                    let mut stream = response.bytes_stream();
                    let mut offset = start;
                    let mut received = 0u64;
                    let mut active_bytes = ActiveBytes::new(downloaded);
                    let mut failed: Option<String> = None;
                    let mut cancelled = false;
                    const WRITE_BATCH_BYTES: usize = 256 * 1024;
                    let mut write_buf = Vec::with_capacity(WRITE_BATCH_BYTES);
                    let mut write_offset = start;
                    let flush_buf = |file: &Arc<File>, buf: &mut Vec<u8>, off: &mut u64| {
                        let data = std::mem::replace(buf, Vec::with_capacity(WRITE_BATCH_BYTES));
                        let file_clone = file.clone();
                        let pos = *off;
                        *off += data.len() as u64;
                        async move {
                            tokio::task::spawn_blocking(move || {
                                write_at_all(&file_clone, &data, pos)
                            })
                            .await
                            .map_err(|e| format!("Disk write failed: {e}"))?
                            .map_err(|e| format!("Disk write failed: {e}"))
                        }
                    };

                    loop {
                        let next = tokio::select! {
                            biased;
                            _ = wait_for_stop(stop_rx.clone()) => {
                                cancelled = true;
                                break;
                            }
                            _ = wait_until(abort_rx.clone(), |aborted| *aborted) => {
                                cancelled = true;
                                break;
                            }
                            _ = wait_until(ctrl_rx.clone(), |mode| *mode == WorkerMode::Cancel) => {
                                cancelled = true;
                                break;
                            }
                            item = stream.next() => item,
                        };
                        match next {
                            Some(Ok(bytes)) => {
                                if bytes.is_empty() {
                                    continue;
                                }
                                if received + bytes.len() as u64 > expected {
                                    failed =
                                        Some("Server sent more data than requested".to_string());
                                    break;
                                }
                                write_buf.extend_from_slice(&bytes);
                                offset += bytes.len() as u64;
                                received += bytes.len() as u64;
                                active_bytes.add(bytes.len() as u64);
                                if !throttle_download(
                                    bytes.len(),
                                    stop_rx,
                                    Some(&abort_rx),
                                    Some(&ctrl_rx),
                                )
                                .await
                                {
                                    cancelled = true;
                                    break;
                                }
                                if write_buf.len() >= WRITE_BATCH_BYTES
                                    && let Err(err) =
                                        flush_buf(file, &mut write_buf, &mut write_offset).await
                                {
                                    failed = Some(err);
                                    break;
                                }
                            }
                            Some(Err(err)) => {
                                failed = Some(format!("Connection interrupted: {err}"));
                                break;
                            }
                            None => break,
                        }
                    }

                    if cancelled {
                        return Ok(());
                    }

                    if failed.is_none()
                        && !write_buf.is_empty()
                        && let Err(err) = flush_buf(file, &mut write_buf, &mut write_offset).await
                    {
                        failed = Some(err);
                    }
                    debug_assert!(failed.is_some() || offset == start + received);

                    if let Some(err) = failed {
                        Some(err)
                    } else if received != expected {
                        Some(format!(
                            "Incomplete segment ({received} of {expected} bytes)"
                        ))
                    } else {
                        completed
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(index);
                        active_bytes.commit();
                        claim.complete();
                        consecutive_failures = 0;
                        continue;
                    }
                }
            }
        };

        let err = failure_err.unwrap_or_else(|| "Could not download segment".to_string());
        if is_cancelled() {
            return Ok(());
        }

        match claim.fail(route_id) {
            FailureOutcome::Retired => return Ok(()),
            FailureOutcome::Exhausted => return Err(err),
            FailureOutcome::Retry => {
                let backoff_ms = (200u64 << consecutive_failures.min(4)).min(2000);
                consecutive_failures = consecutive_failures.saturating_add(1);
                tokio::select! {
                    biased;
                    _ = wait_for_stop(stop_rx.clone()) => return Ok(()),
                    _ = wait_until(abort_rx.clone(), |aborted| *aborted) => return Ok(()),
                    _ = wait_until(ctrl_rx.clone(), |mode| *mode != WorkerMode::Run) => return Ok(()),
                    _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {}
                }
            }
        }
    }
}

async fn finish_single(file: &mut tokio::fs::File, downloaded: u64) -> Result<(), String> {
    // Tokio can defer the last write error until flush, even if sync_data succeeds.
    tokio::io::AsyncWriteExt::flush(file)
        .await
        .map_err(|e| format!("Disk flush failed: {e}"))?;
    file.sync_data()
        .await
        .map_err(|e| format!("Disk sync failed: {e}"))?;
    let stored = file.metadata().await.map_err(|e| e.to_string())?.len();
    if stored != downloaded {
        return Err(format!(
            "Incomplete file on disk ({stored} of {downloaded} bytes)"
        ));
    }
    Ok(())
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
                    if !throttle_download(bytes.len(), stop_rx, None, None).await {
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
                    finish_single(&mut file, downloaded).await?;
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
