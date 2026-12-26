mod discovery;
mod mdns;
mod pairing;
mod speed_test;
mod text;
mod transfer;

use discovery::{discovery_loop, parse_ipv4, resolve_port};
use mdns::mdns_loop;
use pairing::handle_pair_incoming;
use transfer::handle_offer_incoming;

pub use discovery::{peers_list, probe};
pub use pairing::{cancel_pair, decide_pair, pairs_list, start_pair};
pub use speed_test::{speed_test_drive, speed_test_network};
pub use text::{clear_snippets, send_text, snippets_list};
pub use transfer::{
    accept_offer, cancel_transfer, clear_finished_transfers, decline_offer, offers_list, send,
    transfers_list,
};

use crate::events;
use crate::prefs;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::{Semaphore, mpsc, watch},
};
const DISCOVERY_INTERVAL: Duration = Duration::from_secs(2);
const PEER_STALE_AFTER: Duration = Duration::from_secs(12);
const MAX_DISCOVERED_PEERS: usize = 256;
const MAX_CONNECTIONS: usize = 64;
const MAX_SMALL_CONTROL_BYTES: usize = 64 * 1024;
const MAX_MANIFEST_BYTES: usize = 8 * 1024 * 1024;
const MAX_PENDING_OFFERS: usize = 32;
const MAX_PENDING_PAIRS: usize = 16;
const MAX_ITEMS: usize = 200_000;
const IO_TIMEOUT: Duration = Duration::from_secs(120);
const PAIR_TIMEOUT: Duration = Duration::from_secs(120);
const OFFER_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub ip: String,
    pub port: u16,
    pub kind: String,
    pub adapter: String,
    pub trusted: bool,
    pub online: bool,
    pub last_seen: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairPrompt {
    pub id: String,
    pub role: String,
    pub ip: String,
    pub name: String,
    pub port: u16,
    pub code: String,
    pub stage: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfferFile {
    pub name: String,
    pub size: u64,
    #[serde(default)]
    pub dir: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingOffer {
    pub id: String,
    pub from_name: String,
    pub ip: String,
    pub files: Vec<OfferFile>,
    pub file_count: usize,
    pub total_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferItem {
    pub id: String,
    pub direction: String,
    pub peer_ip: String,
    pub peer_name: String,
    pub status: String,
    pub total_bytes: u64,
    pub transferred_bytes: u64,
    pub speed_bps: u64,
    pub file_count: usize,
    pub current_file: String,
    pub destination: String,
    pub error: Option<String>,
    pub started_at: u64,
    pub finished_at: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveSpeed {
    pub write_mbps: f64,
    pub read_mbps: f64,
    pub bytes: u64,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeedResult {
    pub mbps: f64,
    pub bytes: u64,
    pub seconds: f64,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceivedSnippet {
    pub id: String,
    pub from_name: String,
    pub ip: String,
    pub text: String,
    pub received_at: u64,
}

#[derive(Clone)]
struct DiscoveredPeer {
    name: String,
    ip: String,
    port: u16,
    adapter: String,
    kind: String,
    instance: Option<String>,
    last_seen: u64,
    seen_at: Instant,
}

struct PendingPairEntry {
    info: PairPrompt,
    decide_tx: mpsc::Sender<bool>,
    cancel_tx: watch::Sender<bool>,
}

enum OfferAnswer {
    Accept {
        dest: String,
        policy: prefs::ConflictPolicy,
    },
    Decline,
}

struct PendingOfferEntry {
    info: PendingOffer,
    decide_tx: mpsc::Sender<OfferAnswer>,
}

struct RunningLan {
    shutdown: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
struct LanInner {
    discovered: Mutex<HashMap<String, DiscoveredPeer>>,
    pairs: Mutex<HashMap<String, PendingPairEntry>>,
    offers: Mutex<HashMap<String, PendingOfferEntry>>,
    transfers: Mutex<HashMap<String, TransferItem>>,
    snippets: Mutex<Vec<ReceivedSnippet>>,
    text_rate: Mutex<HashMap<String, Instant>>,
    cancel: Mutex<HashMap<String, watch::Sender<bool>>>,
    running: Mutex<Option<RunningLan>>,
}

#[derive(Clone, Default)]
pub struct LanState {
    inner: Arc<LanInner>,
}

impl LanState {
    pub async fn shutdown(&self) {
        let running = self
            .inner
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(running) = running {
            let _ = running.shutdown.send(true);
            let _ = tokio::time::timeout(Duration::from_secs(2), running.task).await;
        }
    }

    fn emit(&self, event: &'static str) {
        events::emit(event, ());
    }

    fn insert_transfer(&self, item: TransferItem) {
        {
            let mut transfers = self
                .inner
                .transfers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            transfers.insert(item.id.clone(), item);
            if transfers.len() > 100 {
                let mut finished: Vec<(String, u64)> = transfers
                    .iter()
                    .filter(|(_, t)| t.finished_at.is_some())
                    .map(|(id, t)| (id.clone(), t.started_at))
                    .collect();
                finished.sort_by_key(|(_, when)| *when);
                let excess = transfers.len().saturating_sub(100);
                for (id, _) in finished.into_iter().take(excess) {
                    transfers.remove(&id);
                }
            }
        }
        self.emit("transfers-updated");
    }

    fn update_transfer<F>(&self, id: &str, f: F)
    where
        F: FnOnce(&mut TransferItem),
    {
        let changed = {
            let mut transfers = self
                .inner
                .transfers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(item) = transfers.get_mut(id) {
                f(item);
                true
            } else {
                false
            }
        };
        if changed {
            self.emit("transfers-updated");
        }
    }

    fn peer_port(&self, ip: &str) -> Option<u16> {
        if let Some(peer) = self
            .inner
            .discovered
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(ip)
        {
            return Some(peer.port);
        }
        prefs::snapshot()
            .trusted
            .into_iter()
            .find(|p| p.ip == ip)
            .map(|p| p.port)
    }

    fn peer_name(&self, ip: &str) -> String {
        if let Some(peer) = self
            .inner
            .discovered
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(ip)
        {
            return peer.name.clone();
        }
        prefs::snapshot()
            .trusted
            .into_iter()
            .find(|p| p.ip == ip)
            .map(|p| p.name)
            .unwrap_or_else(|| ip.to_string())
    }
}

fn new_id(prefix: &str) -> String {
    format!(
        "{prefix}-{:x}{:08x}",
        prefs::now_secs(),
        rand::random::<u32>()
    )
}

fn random_nonce() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn pairing_code(a: &str, b: &str) -> String {
    let (x, y) = if a <= b { (a, b) } else { (b, a) };
    let mut hasher = Sha256::new();
    hasher.update(b"leach-pair-v1|");
    hasher.update(x.as_bytes());
    hasher.update(b"|");
    hasher.update(y.as_bytes());
    let digest = hasher.finalize();
    let value = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000;
    format!("{value:06}")
}

fn str_field(value: &serde_json::Value, key: &str) -> String {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

pub(crate) fn ct_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub(super) fn sanitize_peer_name(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(64)
        .collect();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned
    }
}

pub(super) async fn wait_disconnect(reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>) {
    match reader.fill_buf().await {
        Ok(&[]) | Err(_) => {}
        Ok(_) => std::future::pending::<()>().await,
    }
}

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

pub fn start(state: LanState) {
    let port = prefs::snapshot().port;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mut guard = state
        .inner
        .running
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prev = guard.take().map(|old| {
        let _ = old.shutdown.send(true);
        old.task
    });
    let tcp_state = state.clone();
    let udp_state = state.clone();
    let mdns_state = state.clone();
    let task = crate::async_rt::spawn(async move {
        if let Some(prev) = prev {
            let _ = tokio::time::timeout(Duration::from_secs(2), prev).await;
        } else {
            // Give a previous listener a moment to release the port.
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        if *shutdown_rx.borrow() {
            return;
        }
        let mut tcp_shutdown = shutdown_rx.clone();
        let listener = bind_listener(port, &mut tcp_shutdown).await;
        let listener = match listener {
            Some(listener) => listener,
            None => {
                log::warn!("LAN listener could not bind port {port}");
                return;
            }
        };
        tokio::join!(
            tcp_accept_loop(tcp_state, listener, shutdown_rx.clone()),
            discovery_loop(udp_state, port, shutdown_rx.clone()),
            mdns_loop(mdns_state, port, shutdown_rx)
        );
    });
    *guard = Some(RunningLan {
        shutdown: shutdown_tx,
        task,
    });
}

async fn bind_listener(port: u16, shutdown: &mut watch::Receiver<bool>) -> Option<TcpListener> {
    for attempt in 0..10 {
        if *shutdown.borrow() {
            return None;
        }
        match TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await {
            Ok(listener) => return Some(listener),
            Err(err) => {
                if attempt == 9 {
                    log::warn!("bind port {port} failed: {err}");
                    return None;
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(150)) => {}
                    _ = shutdown.changed() => return None,
                }
            }
        }
    }
    None
}

async fn tcp_accept_loop(
    state: LanState,
    listener: TcpListener,
    mut shutdown: watch::Receiver<bool>,
) {
    let sem = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, addr)) => {
                        let Ok(permit) = sem.clone().try_acquire_owned() else {
                            log::debug!("LAN connection limit reached; dropping {addr}");
                            drop(stream);
                            continue;
                        };
                        let state = state.clone();
                        crate::async_rt::spawn(async move {
                            let _permit = permit;
                            if let Err(err) = handle_connection(state, stream, addr).await {
                                log::debug!("LAN connection from {addr} ended: {err}");
                            }
                        });
                    }
                    Err(err) => {
                        log::debug!("LAN accept error: {err}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        }
    }
}

async fn read_json<R: AsyncBufRead + Unpin>(reader: &mut R) -> Result<serde_json::Value, String> {
    read_control_line(reader, MAX_SMALL_CONTROL_BYTES).await
}

async fn read_control_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    limit: usize,
) -> Result<serde_json::Value, String> {
    let mut line = String::new();
    let read = reader
        .take(limit as u64 + 1)
        .read_line(&mut line)
        .await
        .map_err(|e| format!("Connection lost: {e}"))?;
    if read == 0 {
        return Err("Connection closed".to_string());
    }
    if line.len() > limit {
        return Err("Control message too large".to_string());
    }
    if !line.ends_with('\n') {
        return Err("Incomplete control message".into());
    }
    serde_json::from_str(&line).map_err(|e| format!("Invalid control message: {e}"))
}

async fn write_json<W: AsyncWrite + Unpin>(
    writer: &mut W,
    value: &serde_json::Value,
) -> Result<(), String> {
    let mut bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err("Control message too large".into());
    }
    tokio::time::timeout(IO_TIMEOUT, async {
        writer.write_all(&bytes).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| "Peer stopped responding")?
    .map_err(|e| format!("Connection lost: {e}"))
}

async fn handle_connection(
    state: LanState,
    stream: TcpStream,
    addr: SocketAddr,
) -> Result<(), String> {
    let _ = stream.set_nodelay(true);
    let (read_half, write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let first = tokio::time::timeout(
        Duration::from_secs(15),
        read_control_line(&mut reader, MAX_MANIFEST_BYTES),
    )
    .await
    .map_err(|_| "Timed out".to_string())??;
    match str_field(&first, "type").as_str() {
        "pair" => handle_pair_incoming(&state, reader, write_half, addr, first).await,
        "offer" => handle_offer_incoming(&state, reader, write_half, addr, first).await,
        "text" => text::handle_text_incoming(&state, write_half, addr, first).await,
        _ => Err("Unknown request".to_string()),
    }
}

// ---------------------------------------------------------------------------
// Speed tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn control_reader_bounds_input_and_preserves_file_data() {
        let mut input = &b"{}\nfile"[..];
        assert!(read_control_line(&mut input, 3).await.is_ok());
        assert_eq!(input, b"file");
        let mut long = &b"123456789"[..];
        assert_eq!(
            read_control_line(&mut long, 3).await.unwrap_err(),
            "Control message too large"
        );
        assert_eq!(long, b"56789");
        assert!(read_control_line(&mut &b"{}"[..], 3).await.is_err());
    }
}
