use crate::events;
use crate::prefs;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::{
    net::IpAddr,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::watch;

const DOWN_URL: &str = "https://speed.cloudflare.com/__down?bytes=25000000";
const PING_URL: &str = "https://speed.cloudflare.com/__down?bytes=0";
const UP_URL: &str = "https://speed.cloudflare.com/__up";
#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TestServer {
    #[default]
    Cloudflare,
    London,
    Amsterdam,
    Frankfurt,
}

impl TestServer {
    fn endpoints(self) -> (String, String, String) {
        let base = match self {
            Self::Cloudflare => return (PING_URL.into(), DOWN_URL.into(), UP_URL.into()),
            Self::London => "https://lon.speedtest.clouvider.net/backend",
            Self::Amsterdam => "https://ams.speedtest.clouvider.net/backend",
            Self::Frankfurt => "https://speed.fs-it.systems/backend",
        };
        let empty = format!("{base}/empty.php");
        (empty.clone(), format!("{base}/garbage.php?ckSize=8"), empty)
    }
}

const PHASE_DURATION: Duration = Duration::from_secs(6);
const UPLOAD_CHUNK_BYTES: usize = 1024 * 1024;

fn upload_zeroes() -> bytes::Bytes {
    static ZEROES: OnceLock<bytes::Bytes> = OnceLock::new();
    ZEROES
        .get_or_init(|| bytes::Bytes::from(vec![0u8; UPLOAD_CHUNK_BYTES]))
        .clone()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeedTestProgress {
    pub run_id: u64,
    pub phase: String, // "ping" | "download" | "upload" | "done" | "cancelled" | "error"
    pub current_mbps: f64,
    pub ping_ms: Option<f64>,
    pub jitter_ms: Option<f64>,
    pub download_mbps: Option<f64>,
    pub upload_mbps: Option<f64>,
    pub progress: f64, // 0..1 within current phase
    pub error: Option<String>,
    pub adapter_label: String,
    pub timestamp: u64,
}

type ActiveRun = (u64, watch::Sender<bool>);
#[derive(Clone, Default)]
pub struct InternetSpeedState {
    next_run_id: Arc<AtomicU64>,
    cancel: Arc<Mutex<Option<ActiveRun>>>,
    latest: Arc<Mutex<Option<SpeedTestProgress>>>,
}

impl InternetSpeedState {
    pub fn latest_progress(&self) -> Option<SpeedTestProgress> {
        self.latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn cancel(&self) {
        if let Some((_, tx)) = self.cancel.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(true);
        }
    }

    pub fn start(
        &self,
        local_ip: Option<String>,
        adapter_label: Option<String>,
        server: TestServer,
    ) -> Result<u64, String> {
        let label = adapter_label
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Auto".to_string());

        let mut builder = reqwest::Client::builder()
            .user_agent(concat!("Siphon/", env!("CARGO_PKG_VERSION")))
            .http1_only()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(15))
            .pool_max_idle_per_host(8);

        if let Some(ip_str) = local_ip.as_deref().filter(|s| !s.trim().is_empty()) {
            let ip: IpAddr = ip_str
                .trim()
                .parse()
                .map_err(|_| "Invalid adapter IP address".to_string())?;
            builder = builder.local_address(Some(ip));
        }

        let client = builder
            .build()
            .map_err(|e| format!("Could not initialize speed test client: {e}"))?;

        let run_id = self.next_run_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (cancel_tx, cancel_rx) = watch::channel(false);
        {
            let mut guard = self.cancel.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, old)) = guard.replace((run_id, cancel_tx)) {
                let _ = old.send(true);
            }
        }

        let state = self.clone();
        let latest = self.latest.clone();
        crate::async_rt::spawn(async move {
            let result = run_test(run_id, client, &label, server, cancel_rx.clone(), &latest).await;
            if let Err(err) = result {
                let phase = if err == "cancelled" {
                    "cancelled"
                } else {
                    "error"
                };
                emit(
                    &latest,
                    SpeedTestProgress {
                        run_id,
                        phase: phase.to_string(),
                        current_mbps: 0.0,
                        ping_ms: None,
                        jitter_ms: None,
                        download_mbps: None,
                        upload_mbps: None,
                        progress: 0.0,
                        error: if phase == "error" { Some(err) } else { None },
                        adapter_label: label,
                        timestamp: prefs::now_secs(),
                    },
                );
            }
            let mut guard = state.cancel.lock().unwrap_or_else(|e| e.into_inner());
            if guard.as_ref().is_some_and(|(id, _)| *id == run_id) {
                guard.take();
            }
        });

        Ok(run_id)
    }
}

fn emit(latest: &Arc<Mutex<Option<SpeedTestProgress>>>, progress: SpeedTestProgress) {
    {
        let mut guard = latest.lock().unwrap_or_else(|e| e.into_inner());
        if guard
            .as_ref()
            .is_none_or(|previous| progress.run_id >= previous.run_id)
        {
            *guard = Some(progress.clone());
        }
    }
    events::emit("speedtest-progress", progress);
}

fn bytes_to_mbps(bytes: u64, elapsed: Duration) -> f64 {
    let secs = elapsed.as_secs_f64();
    if secs <= 0.0 {
        return 0.0;
    }
    (bytes as f64 * 8.0) / (secs * 1_000_000.0)
}

async fn run_test(
    run_id: u64,
    client: reqwest::Client,
    label: &str,
    server: TestServer,
    mut cancel_rx: watch::Receiver<bool>,
    latest: &Arc<Mutex<Option<SpeedTestProgress>>>,
) -> Result<(), String> {
    let (ping_url, down_url, up_url) = server.endpoints();
    // 1. Ping & jitter phase
    emit(
        latest,
        SpeedTestProgress {
            run_id,
            phase: "ping".to_string(),
            current_mbps: 0.0,
            ping_ms: None,
            jitter_ms: None,
            download_mbps: None,
            upload_mbps: None,
            progress: 0.0,
            error: None,
            adapter_label: label.to_string(),
            timestamp: prefs::now_secs(),
        },
    );

    let mut samples: Vec<f64> = Vec::with_capacity(6);
    for i in 0..6 {
        if *cancel_rx.borrow() {
            return Err("cancelled".to_string());
        }
        let started = Instant::now();
        let req_fut = async {
            let resp = client
                .get(&ping_url)
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(|e| format!("Could not reach speed test server: {e}"))?;
            let _ = resp.bytes().await;
            Ok::<_, String>(())
        };
        tokio::select! {
            biased;
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    return Err("cancelled".to_string());
                }
            }
            res = req_fut => res?,
        }
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        // Skip first warm-up request (TLS handshake)
        if i > 0 {
            samples.push(ms);
        }
        let running_jitter = (samples.len() > 1).then(|| {
            let diffs: f64 = samples.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
            diffs / (samples.len() - 1) as f64
        });
        emit(
            latest,
            SpeedTestProgress {
                run_id,
                phase: "ping".to_string(),
                current_mbps: 0.0,
                ping_ms: samples.last().copied(),
                jitter_ms: running_jitter,
                download_mbps: None,
                upload_mbps: None,
                progress: (i + 1) as f64 / 6.0,
                error: None,
                adapter_label: label.to_string(),
                timestamp: prefs::now_secs(),
            },
        );
    }

    let jitter_ms = if samples.len() > 1 {
        let mut diffs = 0.0;
        for w in samples.windows(2) {
            diffs += (w[1] - w[0]).abs();
        }
        diffs / (samples.len() - 1) as f64
    } else {
        0.0
    };
    let mut sorted = samples.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let ping_ms = sorted.get(sorted.len() / 2).copied().unwrap_or(0.0);

    // 2. Download phase (4 parallel streams)
    let dl_bytes = Arc::new(AtomicU64::new(0));
    let dl_start = Instant::now();
    let dl_deadline = dl_start + PHASE_DURATION;
    let mut dl_handles = tokio::task::JoinSet::new();
    for _ in 0..4 {
        let c = client.clone();
        let counter = dl_bytes.clone();
        let down_url = down_url.clone();
        let stop = cancel_rx.clone();
        dl_handles.spawn(async move {
            while Instant::now() < dl_deadline && !*stop.borrow() {
                let Ok(resp) = c
                    .get(&down_url)
                    .send()
                    .await
                    .and_then(reqwest::Response::error_for_status)
                else {
                    break;
                };
                let mut stream = resp.bytes_stream();
                while let Some(chunk) = stream.next().await {
                    if Instant::now() >= dl_deadline || *stop.borrow() {
                        break;
                    }
                    if let Ok(bytes) = chunk {
                        counter.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                    } else {
                        break;
                    }
                }
            }
        });
    }

    let mut last_bytes = 0u64;
    let mut last_tick = dl_start;
    let mut smooth_mbps = 0.0f64;
    loop {
        if *cancel_rx.borrow() {
            dl_handles.abort_all();
            return Err("cancelled".to_string());
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        while dl_handles.try_join_next().is_some() {}
        let now = Instant::now();
        let total = dl_bytes.load(Ordering::Relaxed);
        let inst = bytes_to_mbps(
            total.saturating_sub(last_bytes),
            now.duration_since(last_tick),
        );
        smooth_mbps = if smooth_mbps == 0.0 {
            inst
        } else {
            smooth_mbps * 0.65 + inst * 0.35
        };
        last_bytes = total;
        last_tick = now;
        let pct = (now.duration_since(dl_start).as_secs_f64() / PHASE_DURATION.as_secs_f64())
            .clamp(0.0, 1.0);
        emit(
            latest,
            SpeedTestProgress {
                run_id,
                phase: "download".to_string(),
                current_mbps: smooth_mbps,
                ping_ms: Some(ping_ms),
                jitter_ms: Some(jitter_ms),
                download_mbps: Some(bytes_to_mbps(total, now.duration_since(dl_start))),
                upload_mbps: None,
                progress: pct,
                error: None,
                adapter_label: label.to_string(),
                timestamp: prefs::now_secs(),
            },
        );
        if now >= dl_deadline || dl_handles.is_empty() {
            break;
        }
    }
    dl_handles.abort_all();
    let download_mbps = bytes_to_mbps(dl_bytes.load(Ordering::Relaxed), dl_start.elapsed());

    if download_mbps == 0.0 {
        return Err("Download test failed. Try another server.".into());
    }

    let upload_mbps = measure_upload(
        client,
        &up_url,
        PHASE_DURATION,
        cancel_rx,
        |ul_smooth, average, pct| {
            emit(
                latest,
                SpeedTestProgress {
                    run_id,
                    phase: "upload".to_string(),
                    current_mbps: ul_smooth,
                    ping_ms: Some(ping_ms),
                    jitter_ms: Some(jitter_ms),
                    download_mbps: Some(download_mbps),
                    upload_mbps: Some(average),
                    progress: pct,
                    error: None,
                    adapter_label: label.to_string(),
                    timestamp: prefs::now_secs(),
                },
            );
        },
    )
    .await?;

    emit(
        latest,
        SpeedTestProgress {
            run_id,
            phase: "done".to_string(),
            current_mbps: 0.0,
            ping_ms: Some(ping_ms),
            jitter_ms: Some(jitter_ms),
            download_mbps: Some(download_mbps),
            upload_mbps: Some(upload_mbps),
            progress: 1.0,
            error: None,
            adapter_label: label.to_string(),
            timestamp: prefs::now_secs(),
        },
    );
    Ok(())
}

async fn measure_upload(
    client: reqwest::Client,
    url: &str,
    duration: Duration,
    cancel_rx: watch::Receiver<bool>,
    mut report: impl FnMut(f64, f64, f64),
) -> Result<f64, String> {
    // Only bytes from requests that completed successfully are counted. Bytes
    // yielded into a request body are tracked per-request and committed (or
    // discarded) once the server accepts the request; buffered/in-flight bytes
    // from stalled or failed requests can therefore never inflate the result.
    let committed_bytes = Arc::new(AtomicU64::new(0));
    let completed_requests = Arc::new(AtomicU64::new(0));
    let ul_start = Instant::now();
    let ul_deadline = ul_start + duration;
    let mut workers = tokio::task::JoinSet::new();
    for _ in 0..3 {
        let c = client.clone();
        let url = url.to_owned();
        let counter = committed_bytes.clone();
        let completed = completed_requests.clone();
        let stop = cancel_rx.clone();
        workers.spawn(async move {
            // Stream each upload in 16 KiB slices; rely on `workers.abort_all()`
            // at deadline/cancel so HTTP/1.1 bodies never end short of their
            // declared Content-Length.
            const SLICE_BYTES: usize = 16 * 1024;
            let zeroes = upload_zeroes();
            let mut size = 64 * 1024;
            while Instant::now() < ul_deadline && !*stop.borrow() {
                let started = Instant::now();
                let request_bytes = Arc::new(AtomicU64::new(0));
                let request_counter = request_bytes.clone();
                let body_stream = {
                    let zeroes = zeroes.clone();
                    futures_util::stream::unfold((size, zeroes), move |(remaining, zeroes)| {
                        let request_counter = request_counter.clone();
                        async move {
                            if remaining == 0 {
                                return None;
                            }
                            let take = remaining.min(SLICE_BYTES);
                            request_counter.fetch_add(take as u64, Ordering::Relaxed);
                            Some((
                                Ok::<bytes::Bytes, std::io::Error>(zeroes.slice(..take)),
                                (remaining - take, zeroes),
                            ))
                        }
                    })
                };
                c.post(&url)
                    .header(reqwest::header::CONTENT_LENGTH, size)
                    .body(reqwest::Body::wrap_stream(body_stream))
                    .send()
                    .await?
                    .error_for_status()?;
                counter.fetch_add(request_bytes.load(Ordering::Relaxed), Ordering::Relaxed);
                completed.fetch_add(1, Ordering::Relaxed);
                let elapsed = started.elapsed();
                if elapsed < Duration::from_millis(300) {
                    size = (size * 2).min(UPLOAD_CHUNK_BYTES);
                } else if elapsed > Duration::from_secs(1) {
                    size = (size / 2).max(16 * 1024);
                }
            }
            Ok::<_, reqwest::Error>(())
        });
    }

    let mut failure = None;
    let mut ul_last_bytes = 0u64;
    let mut ul_last_tick = ul_start;
    let mut ul_smooth = 0.0f64;
    loop {
        if *cancel_rx.borrow() {
            workers.abort_all();
            return Err("cancelled".to_string());
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        let now = Instant::now();
        while let Some(result) = workers.try_join_next() {
            match result {
                Ok(Ok(())) => {}
                Ok(Err(err)) => failure = Some(err.to_string()),
                Err(err) => failure = Some(err.to_string()),
            }
        }
        let total = committed_bytes.load(Ordering::Relaxed);
        let inst = bytes_to_mbps(
            total.saturating_sub(ul_last_bytes),
            now.duration_since(ul_last_tick),
        );
        ul_smooth = if ul_smooth == 0.0 {
            inst
        } else {
            ul_smooth * 0.65 + inst * 0.35
        };
        ul_last_bytes = total;
        ul_last_tick = now;
        let pct =
            (now.duration_since(ul_start).as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0);
        report(
            ul_smooth,
            bytes_to_mbps(total, now.duration_since(ul_start)),
            pct,
        );
        if now >= ul_deadline || workers.is_empty() {
            break;
        }
    }
    workers.abort_all();
    let total = committed_bytes.load(Ordering::Relaxed);
    let completed = completed_requests.load(Ordering::Relaxed);
    if completed == 0 || total == 0 {
        let reason = failure.unwrap_or_else(|| "no request completed before the timeout".into());
        return Err(format!("Upload test failed: {reason}"));
    }
    Ok(bytes_to_mbps(total, ul_start.elapsed()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn test_client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    #[tokio::test]
    async fn failed_upload_is_not_a_zero_speed_result() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let result = measure_upload(
            test_client(),
            &url,
            Duration::from_millis(250),
            watch::channel(false).1,
            |_, _, _| {},
        )
        .await;
        assert!(result.is_err(), "unexpected result: {result:?}");
    }

    #[tokio::test]
    async fn upload_with_zero_completed_requests_fails_and_reports_zero() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut held = Vec::new();
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                // Accept request bytes into the OS buffer but never respond.
                held.push(stream);
            }
        });
        let mut last_reported = 0.0f64;
        let result = measure_upload(
            test_client(),
            &url,
            Duration::from_millis(300),
            watch::channel(false).1,
            |_, average, _| last_reported = average,
        )
        .await;
        server.abort();
        assert!(result.is_err(), "unexpected result: {result:?}");
        assert_eq!(last_reported, 0.0);
    }

    #[tokio::test]
    async fn upload_http_errors_fail_without_counting_streamed_bytes() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf).await;
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                });
            }
        });
        let mut last_reported = 0.0f64;
        let result = measure_upload(
            test_client(),
            &url,
            Duration::from_millis(300),
            watch::channel(false).1,
            |_, average, _| last_reported = average,
        )
        .await;
        server.abort();
        assert!(result.is_err(), "unexpected result: {result:?}");
        assert_eq!(last_reported, 0.0);
    }

    #[tokio::test]
    #[ignore = "uses the live Cloudflare speed test endpoint"]
    async fn live_upload() {
        let client = reqwest::Client::builder()
            .user_agent(concat!("Siphon/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap();
        let result = measure_upload(
            client,
            UP_URL,
            PHASE_DURATION,
            watch::channel(false).1,
            |_, _, _| {},
        )
        .await
        .unwrap();
        println!("Upload: {result:.2} Mbps");
        assert!(result > 0.0);
    }
}
