mod discovery;
mod mdns;
mod pairing;
mod speed_test;
mod text;
mod tls;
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
    io::{
        AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt,
        BufReader,
    },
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
struct PairRateLimiter {
    per_ip: HashMap<String, Vec<Instant>>,
    global: Vec<Instant>,
}

#[derive(Default)]
struct LanInner {
    discovered: Mutex<HashMap<String, DiscoveredPeer>>,
    pairs: Mutex<HashMap<String, PendingPairEntry>>,
    pair_rate: Mutex<PairRateLimiter>,
    offers: Mutex<HashMap<String, PendingOfferEntry>>,
    transfers: Mutex<HashMap<String, TransferItem>>,
    snippets: Mutex<Vec<ReceivedSnippet>>,
    text_rate: Mutex<HashMap<String, Instant>>,
    cancel: Mutex<HashMap<String, watch::Sender<bool>>>,
    running: Mutex<Option<RunningLan>>,
    identity: Mutex<Option<Arc<tls::DeviceIdentity>>>,
    #[cfg(test)]
    test_prefs: Option<Mutex<prefs::Prefs>>,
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

    fn identity(&self) -> Result<Arc<tls::DeviceIdentity>, String> {
        let mut guard = self
            .inner
            .identity
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }
        let default = tls::DeviceIdentity::process_default()?;
        *guard = Some(default.clone());
        Ok(default)
    }

    fn local_prefs(&self) -> prefs::Prefs {
        #[cfg(test)]
        if let Some(test_prefs) = &self.inner.test_prefs {
            return test_prefs.lock().unwrap_or_else(|e| e.into_inner()).clone();
        }
        prefs::snapshot()
    }

    fn find_trusted(&self, ip: &str) -> Option<prefs::TrustedPeer> {
        self.local_prefs()
            .trusted
            .into_iter()
            .find(|peer| peer.ip == ip)
    }

    fn trust_peer(
        &self,
        ip: &str,
        port: u16,
        name: &str,
        incoming: &str,
        outgoing: &str,
        cert_fingerprint: &str,
    ) -> Result<(), String> {
        #[cfg(test)]
        if let Some(test_prefs) = &self.inner.test_prefs {
            let mut guard = test_prefs.lock().unwrap_or_else(|e| e.into_inner());
            guard.trusted.retain(|peer| peer.ip != ip);
            guard.trusted.push(prefs::TrustedPeer {
                ip: ip.to_string(),
                port,
                name: name.to_string(),
                paired_at: prefs::now_secs(),
                incoming_token: incoming.to_string(),
                outgoing_token: outgoing.to_string(),
                cert_fingerprint: cert_fingerprint.to_string(),
            });
            guard.trusted.sort_by_key(|a| a.name.to_lowercase());
            return Ok(());
        }
        prefs::trust_peer(ip, port, name, incoming, outgoing, cert_fingerprint)
    }

    fn remove_trusted(&self, ip: &str) -> Result<(), String> {
        #[cfg(test)]
        if let Some(test_prefs) = &self.inner.test_prefs {
            let mut guard = test_prefs.lock().unwrap_or_else(|e| e.into_inner());
            guard.trusted.retain(|peer| peer.ip != ip);
            return Ok(());
        }
        prefs::remove_trusted(ip).map(|_| ())
    }

    fn restore_trusted(&self, peer: prefs::TrustedPeer) -> Result<(), String> {
        #[cfg(test)]
        if let Some(test_prefs) = &self.inner.test_prefs {
            let mut guard = test_prefs.lock().unwrap_or_else(|e| e.into_inner());
            guard.trusted.retain(|existing| existing.ip != peer.ip);
            guard.trusted.push(peer);
            guard.trusted.sort_by_key(|a| a.name.to_lowercase());
            return Ok(());
        }
        prefs::update(|prefs| {
            prefs.trusted.retain(|existing| existing.ip != peer.ip);
            prefs.trusted.push(peer);
            prefs.trusted.sort_by_key(|a| a.name.to_lowercase());
        })
        .map(|_| ())
    }

    fn add_history(&self, record: prefs::HistoryRecord) {
        #[cfg(test)]
        if let Some(test_prefs) = &self.inner.test_prefs {
            let mut guard = test_prefs.lock().unwrap_or_else(|e| e.into_inner());
            guard.history.retain(|item| item.id != record.id);
            guard.history.insert(0, record);
            guard.history.truncate(200);
            return;
        }
        prefs::add_history(record);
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
        self.local_prefs()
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
        self.local_prefs()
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
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn pair_commit(cert_fingerprint: &str, nonce: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"siphon-pair-commit-v1|");
    hasher.update(cert_fingerprint.as_bytes());
    hasher.update(b"|");
    hasher.update(nonce.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&digest);
    tls::encode_fingerprint(&bytes)
}

fn pairing_code(
    exporter: &[u8; 32],
    initiator_fp: &str,
    responder_fp: &str,
    initiator_nonce: &str,
    responder_nonce: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"siphon-pair-tls-v1|");
    hasher.update(exporter);
    hasher.update(b"|");
    hasher.update(initiator_fp.as_bytes());
    hasher.update(b"|");
    hasher.update(initiator_nonce.as_bytes());
    hasher.update(b"|");
    hasher.update(responder_fp.as_bytes());
    hasher.update(b"|");
    hasher.update(responder_nonce.as_bytes());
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

/// Resolves when the peer disconnects or sends anything before an approval decision.
///
/// Both the offer and pairing protocols wait for local user approval before the
/// responder sends its decision; legitimate peers send nothing on the stream in
/// the meantime. Any already-buffered byte left after reading the control line
/// must therefore end the wait immediately instead of spinning forever, or a
/// peer that pipelines one extra byte and closes would pin the offer/pair slot
/// until the timeout. `fill_buf` returns immediately for buffered bytes,
/// resolves on EOF/error, and otherwise wakes when new data arrives.
pub(super) async fn wait_disconnect<R: AsyncRead + Unpin>(reader: &mut BufReader<R>) {
    let _ = reader.fill_buf().await;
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
        if let Err(err) = tcp_state.identity() {
            log::error!("Failed to initialize LAN TLS identity: {err}");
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
    let identity = state.identity()?;
    let (tls_stream, peer_info) = tls::accept_tls(&identity, stream).await?;
    let (read_half, write_half) = tokio::io::split(tls_stream);
    let mut reader = BufReader::new(read_half);
    let first = tokio::time::timeout(
        Duration::from_secs(15),
        read_control_line(&mut reader, MAX_MANIFEST_BYTES),
    )
    .await
    .map_err(|_| "Timed out".to_string())??;
    match str_field(&first, "type").as_str() {
        "pair" => handle_pair_incoming(&state, reader, write_half, addr, first, peer_info).await,
        "offer" => handle_offer_incoming(&state, reader, write_half, addr, first, peer_info).await,
        "text" => text::handle_text_incoming(&state, write_half, addr, first, peer_info).await,
        _ => Err("Unknown request".to_string()),
    }
}

// ---------------------------------------------------------------------------
// Speed tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn test_state(name: &str, download_dir: &Path, auto_accept: bool) -> LanState {
        let prefs = prefs::Prefs {
            device_name: name.to_string(),
            download_dir: download_dir.to_string_lossy().to_string(),
            auto_accept,
            ..Default::default()
        };
        let identity = Arc::new(tls::DeviceIdentity::generate().unwrap());
        LanState {
            inner: Arc::new(LanInner {
                identity: Mutex::new(Some(identity)),
                test_prefs: Some(Mutex::new(prefs)),
                ..LanInner::default()
            }),
        }
    }

    async fn spawn_test_server(
        state: &LanState,
    ) -> (u16, watch::Sender<bool>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        if let Some(test_prefs) = &state.inner.test_prefs {
            test_prefs.lock().unwrap().port = port;
        }
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let srv_state = state.clone();
        let handle = tokio::spawn(async move {
            tcp_accept_loop(srv_state, listener, shutdown_rx).await;
        });
        (port, shutdown_tx, handle)
    }

    async fn wait_for<F, T>(timeout: Duration, mut check: F) -> T
    where
        F: FnMut() -> Option<T>,
    {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(val) = check() {
                return val;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for test condition"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }

    async fn pair_devices(alice: &LanState, bob: &LanState, bob_port: u16) -> String {
        let alice_prompt = start_pair(alice, "127.0.0.1", Some(bob_port))
            .await
            .unwrap();
        let bob_prompt = wait_for(Duration::from_secs(5), || {
            pairs_list(bob).into_iter().find(|p| p.role == "incoming")
        })
        .await;
        assert_eq!(alice_prompt.code, bob_prompt.code);
        assert_eq!(alice_prompt.code.len(), 6);
        assert!(alice_prompt.code.chars().all(|c| c.is_ascii_digit()));

        decide_pair(bob, &bob_prompt.id, true).await.unwrap();
        wait_for(Duration::from_secs(5), || {
            pairs_list(alice)
                .into_iter()
                .find(|p| p.id == alice_prompt.id && p.stage == "awaiting-you")
        })
        .await;
        decide_pair(alice, &alice_prompt.id, true).await.unwrap();

        wait_for(Duration::from_secs(5), || {
            (alice.find_trusted("127.0.0.1").is_some() && bob.find_trusted("127.0.0.1").is_some())
                .then_some(())
        })
        .await;
        alice_prompt.code
    }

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

    #[tokio::test]
    async fn wait_disconnect_stops_on_pipelined_byte_before_close() {
        let (reader_io, mut writer_io) = tokio::io::duplex(128);
        let mut reader = BufReader::new(reader_io);
        writer_io
            .write_all(b"{\"type\":\"offer\"}\nextra")
            .await
            .unwrap();
        drop(writer_io);
        let first = read_control_line(&mut reader, MAX_SMALL_CONTROL_BYTES)
            .await
            .unwrap();
        assert_eq!(str_field(&first, "type"), "offer");
        tokio::time::timeout(Duration::from_millis(250), wait_disconnect(&mut reader))
            .await
            .expect("wait_disconnect stalled on buffered pipelined data");
    }

    #[tokio::test]
    async fn pipelined_offer_byte_and_disconnect_releases_pending_offer() {
        let dir = tempfile::tempdir().unwrap();
        let bob = test_state("Bob-PC", dir.path(), false);
        let (client_io, server_io) = tokio::io::duplex(1024);
        let (server_read, server_write) = tokio::io::split(server_io);
        let (_client_read, mut client_write) = tokio::io::split(client_io);
        let first = serde_json::json!({
            "type": "offer",
            "transferId": "send-test",
            "fromName": "Alice-PC",
            "items": [{"name": "file.bin", "size": 4, "dir": false}],
            "totalBytes": 4,
        });
        let peer_info = tls::TlsPeerInfo {
            cert_fingerprint: "a".repeat(64),
            pair_exporter: [0u8; 32],
        };
        let bob_srv = bob.clone();
        let srv_task = tokio::spawn(async move {
            handle_offer_incoming(
                &bob_srv,
                BufReader::new(server_read),
                server_write,
                SocketAddr::from((Ipv4Addr::LOCALHOST, 55556)),
                first,
                peer_info,
            )
            .await
        });
        client_write.write_all(b"X").await.unwrap();
        drop(client_write);
        let result = tokio::time::timeout(Duration::from_secs(2), srv_task)
            .await
            .expect("incoming offer stayed pending after pipelined byte + close")
            .unwrap();
        assert!(result.is_ok());
        assert!(offers_list(&bob).is_empty());
    }

    #[test]
    fn pairing_code_binds_exporter_and_both_cert_fingerprints() {
        let ekm_a = [0x11u8; 32];
        let ekm_b = [0x22u8; 32];
        let fp_a = "a".repeat(64);
        let fp_b = "b".repeat(64);
        let fp_m = "c".repeat(64);
        let n_a = "1".repeat(64);
        let n_b = "2".repeat(64);

        let base = pairing_code(&ekm_a, &fp_a, &fp_b, &n_a, &n_b);
        assert_eq!(base.len(), 6);
        assert_eq!(base, pairing_code(&ekm_a, &fp_a, &fp_b, &n_a, &n_b));
        assert_ne!(base, pairing_code(&ekm_b, &fp_a, &fp_b, &n_a, &n_b));
        assert_ne!(base, pairing_code(&ekm_a, &fp_m, &fp_b, &n_a, &n_b));
        assert_ne!(base, pairing_code(&ekm_a, &fp_a, &fp_m, &n_a, &n_b));
    }

    #[tokio::test]
    async fn paired_handshake_pins_both_certificates_and_tokens() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let alice = test_state("Alice-PC", dir_a.path(), false);
        let bob = test_state("Bob-PC", dir_b.path(), false);
        let (bob_port, bob_stop, bob_task) = spawn_test_server(&bob).await;

        let _code = pair_devices(&alice, &bob, bob_port).await;

        let alice_trusted = alice.find_trusted("127.0.0.1").unwrap();
        let bob_trusted = bob.find_trusted("127.0.0.1").unwrap();
        assert_eq!(
            alice_trusted.cert_fingerprint,
            bob.identity().unwrap().fingerprint
        );
        assert_eq!(
            bob_trusted.cert_fingerprint,
            alice.identity().unwrap().fingerprint
        );
        assert_eq!(alice_trusted.incoming_token, bob_trusted.outgoing_token);
        assert_eq!(alice_trusted.outgoing_token, bob_trusted.incoming_token);
        assert!(!alice_trusted.incoming_token.is_empty());
        assert!(!bob_trusted.incoming_token.is_empty());

        let _ = bob_stop.send(true);
        let _ = bob_task.await;
    }

    #[tokio::test]
    async fn mitm_relay_during_pairing_is_rejected_by_commitment() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let alice = test_state("Alice-PC", dir_a.path(), false);
        let bob = test_state("Bob-PC", dir_b.path(), false);
        let mallory_id = Arc::new(tls::DeviceIdentity::generate().unwrap());
        let (bob_port, bob_stop, bob_task) = spawn_test_server(&bob).await;

        // Mallory terminates Alice's TLS connection and opens her own TLS
        // connection to Bob, forwarding Alice's pairing messages verbatim.
        let mitm_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let mitm_port = mitm_listener.local_addr().unwrap().port();
        let mitm_task = tokio::spawn(async move {
            let (inbound, _) = mitm_listener.accept().await.unwrap();
            let (mut alice_tls, _) = tls::accept_tls(&mallory_id, inbound).await.unwrap();
            let outbound = TcpStream::connect((Ipv4Addr::LOCALHOST, bob_port))
                .await
                .unwrap();
            let (mut bob_tls, _) = tls::connect_tls(&mallory_id, outbound, None).await.unwrap();
            let _ = tokio::io::copy_bidirectional(&mut alice_tls, &mut bob_tls).await;
        });

        // Alice completes the initial pair/challenge/reveal roundtrip through Mallory,
        // but Bob rejects the commitment because Mallory's cert fingerprint != Alice's.
        let prompt = start_pair(&alice, "127.0.0.1", Some(mitm_port))
            .await
            .unwrap();
        wait_for(Duration::from_secs(5), || {
            pairs_list(&alice).is_empty().then_some(())
        })
        .await;
        assert!(pairs_list(&bob).is_empty());
        assert!(alice.find_trusted("127.0.0.1").is_none());
        assert!(bob.find_trusted("127.0.0.1").is_none());
        let _ = prompt;

        let _ = mitm_task.await;
        let _ = bob_stop.send(true);
        let _ = bob_task.await;
    }

    #[tokio::test]
    async fn encrypted_text_transfer_succeeds_and_rejects_unpaired_legacy_and_mismatched_certs() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let dir_m = tempfile::tempdir().unwrap();
        let alice = test_state("Alice-PC", dir_a.path(), false);
        let bob = test_state("Bob-PC", dir_b.path(), false);
        let mallory = test_state("Mallory-PC", dir_m.path(), false);
        let (bob_port, bob_stop, bob_task) = spawn_test_server(&bob).await;

        // Unpaired send is rejected locally before transmitting.
        let err = send_text(
            alice.clone(),
            "127.0.0.1".to_string(),
            Some(bob_port),
            "hello unpaired".to_string(),
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err, "Pair with this device first");

        // Pair Alice and Bob, then send encrypted text.
        pair_devices(&alice, &bob, bob_port).await;
        send_text(
            alice.clone(),
            "127.0.0.1".to_string(),
            Some(bob_port),
            "secret lan note".to_string(),
            None,
        )
        .await
        .unwrap();
        let snippets = snippets_list(&bob);
        assert_eq!(snippets.len(), 1);
        assert_eq!(snippets[0].text, "secret lan note");

        // Server-side pin mismatch: Mallory steals Alice's outgoing token and
        // pins Bob's cert, but presents Mallory's own client cert to Bob.
        let alice_trusted = alice.find_trusted("127.0.0.1").unwrap();
        mallory
            .trust_peer(
                "127.0.0.1",
                bob_port,
                "Bob-PC",
                &alice_trusted.incoming_token,
                &alice_trusted.outgoing_token,
                &alice_trusted.cert_fingerprint,
            )
            .unwrap();
        let err = send_text(
            mallory.clone(),
            "127.0.0.1".to_string(),
            Some(bob_port),
            "impersonated text".to_string(),
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err, tls::PIN_MISMATCH_MESSAGE);
        assert_eq!(snippets_list(&bob).len(), 1);

        // Client-side pin mismatch: Mallory listens on a port and Alice (who
        // pinned Bob's cert for 127.0.0.1) connects to Mallory.
        let (mallory_port, mallory_stop, mallory_task) = spawn_test_server(&mallory).await;
        let err = send_text(
            alice.clone(),
            "127.0.0.1".to_string(),
            Some(mallory_port),
            "should never leave".to_string(),
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err, tls::PIN_MISMATCH_MESSAGE);
        assert!(snippets_list(&mallory).is_empty());

        // Legacy paired peer (empty cert_fingerprint) is rejected cleanly.
        alice
            .trust_peer("127.0.0.1", bob_port, "Bob-PC", "tok-in", "tok-out", "")
            .unwrap();
        let err = send_text(
            alice.clone(),
            "127.0.0.1".to_string(),
            Some(bob_port),
            "legacy".to_string(),
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err, tls::LEGACY_PAIR_MESSAGE);

        let _ = mallory_stop.send(true);
        let _ = mallory_task.await;
        let _ = bob_stop.send(true);
        let _ = bob_task.await;
    }

    #[tokio::test]
    async fn encrypted_file_transfer_auto_accept_manual_accept_and_mismatch_rejection() {
        let src_dir = tempfile::tempdir().unwrap();
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let dir_m = tempfile::tempdir().unwrap();

        let src_file = src_dir.path().join("payload.bin");
        let payload = vec![0x5au8; 256 * 1024 + 137];
        std::fs::write(&src_file, &payload).unwrap();

        let alice = test_state("Alice-PC", dir_a.path(), false);
        let bob = test_state("Bob-PC", dir_b.path(), true);
        let mallory = test_state("Mallory-PC", dir_m.path(), true);
        let (bob_port, bob_stop, bob_task) = spawn_test_server(&bob).await;

        pair_devices(&alice, &bob, bob_port).await;

        // 1. Paired auto-accept transfer succeeds end-to-end.
        let send_id = send(
            alice.clone(),
            "127.0.0.1".to_string(),
            Some(bob_port),
            vec![src_file.to_string_lossy().to_string()],
            None,
        )
        .await
        .unwrap();
        let item = wait_for(Duration::from_secs(10), || {
            transfers_list(&alice)
                .into_iter()
                .find(|t| t.id == send_id && t.finished_at.is_some())
        })
        .await;
        assert_eq!(item.status, "completed", "transfer error: {:?}", item.error);
        assert_eq!(
            std::fs::read(dir_b.path().join("payload.bin")).unwrap(),
            payload
        );

        // 2. Paired manual-accept transfer succeeds when auto_accept is disabled.
        bob.inner
            .test_prefs
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .auto_accept = false;
        let manual_dest = tempfile::tempdir().unwrap();
        let send_id2 = send(
            alice.clone(),
            "127.0.0.1".to_string(),
            Some(bob_port),
            vec![src_file.to_string_lossy().to_string()],
            None,
        )
        .await
        .unwrap();
        let offer = wait_for(Duration::from_secs(5), || {
            offers_list(&bob).into_iter().next()
        })
        .await;
        accept_offer(
            &bob,
            &offer.id,
            Some(manual_dest.path().to_string_lossy().to_string()),
            Some(prefs::ConflictPolicy::Replace),
        )
        .await
        .unwrap();
        let item2 = wait_for(Duration::from_secs(10), || {
            transfers_list(&alice)
                .into_iter()
                .find(|t| t.id == send_id2 && t.finished_at.is_some())
        })
        .await;
        assert_eq!(
            item2.status, "completed",
            "transfer error: {:?}",
            item2.error
        );
        assert_eq!(
            std::fs::read(manual_dest.path().join("payload.bin")).unwrap(),
            payload
        );

        // 3. Receiver-side pin mismatch: Mallory impersonates Alice's IP to Bob.
        // Bob must reject immediately and MUST NOT surface an incoming offer.
        let bad_send_id = send(
            mallory.clone(),
            "127.0.0.1".to_string(),
            Some(bob_port),
            vec![src_file.to_string_lossy().to_string()],
            None,
        )
        .await
        .unwrap();
        let bad_item = wait_for(Duration::from_secs(5), || {
            transfers_list(&mallory)
                .into_iter()
                .find(|t| t.id == bad_send_id && t.finished_at.is_some())
        })
        .await;
        assert_eq!(bad_item.status, "failed");
        assert_eq!(bad_item.error.as_deref(), Some(tls::PIN_MISMATCH_MESSAGE));
        assert!(offers_list(&bob).is_empty());

        // 4. Sender-side pin mismatch: Alice connects to Mallory posing as Bob.
        let (mallory_port, mallory_stop, mallory_task) = spawn_test_server(&mallory).await;
        let bad_send_id2 = send(
            alice.clone(),
            "127.0.0.1".to_string(),
            Some(mallory_port),
            vec![src_file.to_string_lossy().to_string()],
            None,
        )
        .await
        .unwrap();
        let bad_item2 = wait_for(Duration::from_secs(5), || {
            transfers_list(&alice)
                .into_iter()
                .find(|t| t.id == bad_send_id2 && t.finished_at.is_some())
        })
        .await;
        assert_eq!(bad_item2.status, "failed");
        assert_eq!(bad_item2.error.as_deref(), Some(tls::PIN_MISMATCH_MESSAGE));
        assert!(offers_list(&mallory).is_empty());

        let _ = mallory_stop.send(true);
        let _ = mallory_task.await;
        let _ = bob_stop.send(true);
        let _ = bob_task.await;
    }

    #[tokio::test]
    async fn wire_traffic_is_encrypted_tls_without_plaintext_leakage() {
        let src_dir = tempfile::tempdir().unwrap();
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let alice = test_state("Alice-PC", dir_a.path(), false);
        let bob = test_state("Bob-PC", dir_b.path(), true);
        let (bob_port, bob_stop, bob_task) = spawn_test_server(&bob).await;

        pair_devices(&alice, &bob, bob_port).await;
        let alice_trusted = alice.find_trusted("127.0.0.1").unwrap();

        let secret_text = "TOP_SECRET_LAN_SNIPPET_99421";
        let secret_file_name = "confidential_budget_77183.txt";
        let secret_file_body = "CONFIDENTIAL_FILE_CONTENTS_77183";
        let src_file = src_dir.path().join(secret_file_name);
        std::fs::write(&src_file, secret_file_body).unwrap();

        // Transparent TCP sniffer proxy between Alice and Bob.
        let proxy_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let proxy_port = proxy_listener.local_addr().unwrap().port();
        let captured = Arc::new(Mutex::new(Vec::<u8>::new()));
        let captured_bg = captured.clone();
        let proxy_task = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut client_sock, _) = proxy_listener.accept().await.unwrap();
                let mut server_sock = TcpStream::connect((Ipv4Addr::LOCALHOST, bob_port))
                    .await
                    .unwrap();
                let cap_c = captured_bg.clone();
                let cap_s = captured_bg.clone();
                let (mut cr, mut cw) = client_sock.split();
                let (mut sr, mut sw) = server_sock.split();
                let c2s = async {
                    let mut buf = [0u8; 4096];
                    loop {
                        let n = cr.read(&mut buf).await.unwrap();
                        if n == 0 {
                            let _ = sw.shutdown().await;
                            break;
                        }
                        cap_c.lock().unwrap().extend_from_slice(&buf[..n]);
                        sw.write_all(&buf[..n]).await.unwrap();
                    }
                };
                let s2c = async {
                    let mut buf = [0u8; 4096];
                    loop {
                        let n = sr.read(&mut buf).await.unwrap();
                        if n == 0 {
                            let _ = cw.shutdown().await;
                            break;
                        }
                        cap_s.lock().unwrap().extend_from_slice(&buf[..n]);
                        cw.write_all(&buf[..n]).await.unwrap();
                    }
                };
                tokio::join!(c2s, s2c);
            }
        });

        send_text(
            alice.clone(),
            "127.0.0.1".to_string(),
            Some(proxy_port),
            secret_text.to_string(),
            None,
        )
        .await
        .unwrap();

        let send_id = send(
            alice.clone(),
            "127.0.0.1".to_string(),
            Some(proxy_port),
            vec![src_file.to_string_lossy().to_string()],
            None,
        )
        .await
        .unwrap();
        let item = wait_for(Duration::from_secs(10), || {
            transfers_list(&alice)
                .into_iter()
                .find(|t| t.id == send_id && t.finished_at.is_some())
        })
        .await;
        assert_eq!(item.status, "completed", "transfer error: {:?}", item.error);
        assert_eq!(
            std::fs::read_to_string(dir_b.path().join(secret_file_name)).unwrap(),
            secret_file_body
        );
        proxy_task.await.unwrap();

        let wire = captured.lock().unwrap().clone();
        assert!(wire.len() > 100);
        // TLS ClientHello begins with record type 0x16 (Handshake) and legacy version 0x03.
        assert_eq!(&wire[..2], &[0x16, 0x03]);
        let contains = |needle: &str| {
            wire.windows(needle.len())
                .any(|window| window == needle.as_bytes())
        };
        assert!(!contains(secret_text), "plaintext text leaked on wire");
        assert!(
            !contains(secret_file_name),
            "plaintext filename leaked on wire"
        );
        assert!(
            !contains(secret_file_body),
            "plaintext file content leaked on wire"
        );
        assert!(
            !contains(&alice_trusted.outgoing_token),
            "plaintext token leaked on wire"
        );

        let _ = bob_stop.send(true);
        let _ = bob_task.await;
    }

    #[tokio::test]
    async fn pairing_rate_limits_repeated_aborted_attempts() {
        let dir_b = tempfile::tempdir().unwrap();
        let bob = test_state("Bob-PC", dir_b.path(), false);
        let mallory_id = Arc::new(tls::DeviceIdentity::generate().unwrap());
        let (bob_port, bob_stop, bob_task) = spawn_test_server(&bob).await;

        // First 3 attempts receive a pair-challenge, then drop before pair-reveal.
        for _ in 0..3 {
            let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, bob_port))
                .await
                .unwrap();
            let (tls_stream, _) = tls::connect_tls(&mallory_id, stream, None).await.unwrap();
            let (rh, mut wh) = tokio::io::split(tls_stream);
            let mut reader = BufReader::new(rh);
            let nonce = random_nonce();
            write_json(
                &mut wh,
                &serde_json::json!({
                    "type": "pair",
                    "name": "Mallory-PC",
                    "commit": pair_commit(&mallory_id.fingerprint, &nonce),
                    "port": 47321,
                }),
            )
            .await
            .unwrap();
            let resp = read_json(&mut reader).await.unwrap();
            assert_eq!(str_field(&resp, "type"), "pair-challenge");
            // Drop without revealing to simulate online code-grinding probe.
        }

        // 4th attempt within the rate window must be rejected before issuing a challenge.
        let dir_m = tempfile::tempdir().unwrap();
        let mallory = test_state("Mallory-PC", dir_m.path(), false);
        let err = start_pair(&mallory, "127.0.0.1", Some(bob_port))
            .await
            .unwrap_err();
        assert_eq!(err, pairing::PAIR_RATE_LIMIT_MESSAGE);
        assert!(pairs_list(&bob).is_empty());

        let _ = bob_stop.send(true);
        let _ = bob_task.await;
    }

    #[tokio::test]
    async fn incoming_pair_rollback_preserves_existing_trusted_peer() {
        let dir_b = tempfile::tempdir().unwrap();
        let bob = test_state("Bob-PC", dir_b.path(), false);
        let original_fp = "a".repeat(64);
        bob.trust_peer(
            "127.0.0.1",
            47321,
            "Original-Peer",
            "orig-in",
            "orig-out",
            &original_fp,
        )
        .unwrap();

        let (client_io, server_io) = tokio::io::duplex(16 * 1024);
        let (server_read, server_write) = tokio::io::split(server_io);
        let (client_read, mut client_write) = tokio::io::split(client_io);
        let mut client_reader = BufReader::new(client_read);

        let new_fp = "b".repeat(64);
        let nonce = random_nonce();
        let first = serde_json::json!({
            "type": "pair",
            "name": "RePair-Peer",
            "commit": pair_commit(&new_fp, &nonce),
            "port": 47321,
        });
        let peer_info = tls::TlsPeerInfo {
            cert_fingerprint: new_fp,
            pair_exporter: [0x42u8; 32],
        };
        let bob_srv = bob.clone();
        let srv_task = tokio::spawn(async move {
            handle_pair_incoming(
                &bob_srv,
                BufReader::new(server_read),
                server_write,
                SocketAddr::from((Ipv4Addr::LOCALHOST, 55555)),
                first,
                peer_info,
            )
            .await
        });

        let challenge = read_json(&mut client_reader).await.unwrap();
        assert_eq!(str_field(&challenge, "type"), "pair-challenge");
        write_json(
            &mut client_write,
            &serde_json::json!({ "type": "pair-reveal", "nonce": nonce }),
        )
        .await
        .unwrap();

        let prompt = wait_for(Duration::from_secs(5), || {
            pairs_list(&bob).into_iter().next()
        })
        .await;
        decide_pair(&bob, &prompt.id, true).await.unwrap();
        let decision = read_json(&mut client_reader).await.unwrap();
        assert_eq!(str_field(&decision, "type"), "pair-decision");

        // Send pair-confirm and immediately close our read/write halves so
        // writing pair-final fails on the responder and triggers rollback.
        write_json(
            &mut client_write,
            &serde_json::json!({
                "type": "pair-confirm",
                "accept": true,
                "token": "new-outgoing-token",
            }),
        )
        .await
        .unwrap();
        drop(client_reader);
        drop(client_write);

        assert!(srv_task.await.unwrap().is_err());

        let restored = bob.find_trusted("127.0.0.1").unwrap();
        assert_eq!(restored.name, "Original-Peer");
        assert_eq!(restored.cert_fingerprint, original_fp);
        assert_eq!(restored.incoming_token, "orig-in");
        assert_eq!(restored.outgoing_token, "orig-out");
    }
}
