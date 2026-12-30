use crate::events;
use crate::{adapters, downloads, lan, prefs};
use rand::{RngCore, rngs::OsRng};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    net::{IpAddr, Ipv4Addr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::{Mutex as AsyncMutex, Semaphore, oneshot, watch},
    task::{JoinHandle, JoinSet},
};

const DEFAULT_PORT: u16 = 8787;
const MAX_UPLOAD_BYTES: u64 = 10 * 1024 * 1024 * 1024; // 10 GiB safety cap
const MAX_CONNECTIONS: usize = 64;
const HEADER_TIMEOUT: Duration = Duration::from_secs(15);
const BODY_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REQUEST_LINE_BYTES: usize = 8 * 1024;
const MAX_HEADER_LINE_BYTES: usize = 8 * 1024;
const MAX_HEADERS: usize = 64;
const MAX_PENDING_UPLOADS: usize = 16;
const MAX_REQUEST_UPLOAD_BODY: u64 = 16 * 1024;
const MAX_BAD_TOKEN_ATTEMPTS: u32 = 10;
const BAD_TOKEN_WINDOW: Duration = Duration::from_secs(60);
const MAX_BAD_TOKEN_IPS: usize = 1024;
const APPROVED_UPLOAD_TTL: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareFile {
    pub id: String,
    pub name: String,
    pub path: String,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareUrl {
    pub adapter: String,
    pub ip: String,
    pub kind: String,
    pub url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceivedShareFile {
    pub id: String,
    pub name: String,
    pub path: String,
    pub size: u64,
    pub received_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingShareUpload {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub requested_at: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareStatus {
    pub running: bool,
    pub url: Option<String>,
    pub urls: Vec<ShareUrl>,
    pub port: u16,
    pub files: Vec<ShareFile>,
    pub received_files: Vec<ReceivedShareFile>,
    pub pending_uploads: Vec<PendingShareUpload>,
    pub upload_dir: String,
    pub download_count: u64,
    pub upload_count: u64,
}

#[derive(Clone, Debug)]
struct ApprovedUpload {
    expected_name: String,
    expected_size: u64,
    client_ip: IpAddr,
    token: String,
    created_at: Instant,
}

struct ShareInner {
    running: bool,
    generation: u64,
    stop_epoch: u64,
    port: u16,
    token: String,
    files: Vec<ShareFile>,
    file_identities: HashMap<String, FileIdentity>,
    received_files: Vec<ReceivedShareFile>,
    pending_uploads: HashMap<String, (PendingShareUpload, oneshot::Sender<bool>)>,
    approved_uploads: HashMap<String, ApprovedUpload>,
    bad_tokens: HashMap<IpAddr, (u32, Instant)>,
    upload_dir: String,
    download_count: u64,
    upload_count: u64,
    shutdown: Option<watch::Sender<bool>>,
    server_task: Option<JoinHandle<()>>,
}

impl Default for ShareInner {
    fn default() -> Self {
        Self {
            running: false,
            generation: 0,
            stop_epoch: 0,
            port: DEFAULT_PORT,
            token: random_token(),
            files: Vec::new(),
            file_identities: HashMap::new(),
            received_files: Vec::new(),
            pending_uploads: HashMap::new(),
            approved_uploads: HashMap::new(),
            bad_tokens: HashMap::new(),
            upload_dir: String::new(),
            download_count: 0,
            upload_count: 0,
            shutdown: None,
            server_task: None,
        }
    }
}

#[derive(Clone, Default)]
pub struct ShareState {
    inner: Arc<Mutex<ShareInner>>,
    start_lock: Arc<AsyncMutex<()>>,
}

fn random_token() -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut bytes = [0u8; 24]; // 24 * 6 bits = 144 bits of CSPRNG entropy
    OsRng.fill_bytes(&mut bytes);
    bytes
        .iter()
        .map(|b| CHARS[(b & 63) as usize] as char)
        .collect()
}

fn random_id() -> String {
    let mut bytes = [0u8; 16]; // 128 bits of CSPRNG entropy
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn normalize_upload_name(raw_name: &str) -> String {
    let mut clean = downloads::clean_component(raw_name);
    if clean.is_empty() || clean == "." || clean == ".." {
        clean = "file".to_string();
    }
    if clean.len() > 180 {
        let extension = Path::new(&clean)
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.len() < 179)
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let end = clean.floor_char_boundary(180 - extension.len());
        clean.truncate(end);
        clean = format!("{}{}", clean.trim_end_matches([' ', '.']), extension);
    }
    clean
}

fn sanitize_content_disposition_ascii(name: &str) -> String {
    name.bytes()
        .map(|b| {
            if b < 0x20 || b == 0x7f || b > 0x7e || matches!(b, b'"' | b'\\' | b';') {
                '_'
            } else {
                b as char
            }
        })
        .collect()
}

fn encode_rfc5987(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for b in name.bytes() {
        let is_attr_char = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
            );
        if is_attr_char {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileIdentity {
    volume: u64,
    file_id: [u8; 16],
}

#[cfg(windows)]
fn file_identity(
    file: &impl std::os::windows::io::AsRawHandle,
    _metadata: &fs::Metadata,
) -> std::io::Result<FileIdentity> {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ID_INFO, FileIdInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx,
    };

    let handle = file.as_raw_handle();
    unsafe {
        let mut info: FILE_ID_INFO = std::mem::zeroed();
        if GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        ) != 0
        {
            return Ok(FileIdentity {
                volume: info.VolumeSerialNumber,
                file_id: info.FileId.Identifier,
            });
        }
        let mut basic: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(handle, &mut basic) != 0 {
            let index = ((basic.nFileIndexHigh as u64) << 32) | basic.nFileIndexLow as u64;
            let mut file_id = [0u8; 16];
            file_id[..8].copy_from_slice(&index.to_be_bytes());
            return Ok(FileIdentity {
                volume: basic.dwVolumeSerialNumber as u64,
                file_id,
            });
        }
    }
    Err(std::io::Error::last_os_error())
}

#[cfg(unix)]
fn file_identity(
    _file: &impl std::os::unix::io::AsRawFd,
    metadata: &fs::Metadata,
) -> std::io::Result<FileIdentity> {
    use std::os::unix::fs::MetadataExt;

    let mut file_id = [0u8; 16];
    file_id[..8].copy_from_slice(&metadata.ino().to_be_bytes());
    Ok(FileIdentity {
        volume: metadata.dev(),
        file_id,
    })
}

#[cfg(not(any(windows, unix)))]
fn file_identity<F>(_file: &F, _metadata: &fs::Metadata) -> std::io::Result<FileIdentity> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "file identity is not supported on this platform",
    ))
}

struct PartialUpload {
    file: Option<tokio::fs::File>,
    path: Option<tempfile::TempPath>,
}

impl PartialUpload {
    fn new(dir: &Path) -> std::io::Result<Self> {
        let (handle, path) = tempfile::NamedTempFile::new_in(dir)?.into_parts();
        Ok(Self {
            file: Some(tokio::fs::File::from_std(handle)),
            path: Some(path),
        })
    }

    fn file_mut(&mut self) -> Option<&mut tokio::fs::File> {
        self.file.as_mut()
    }

    async fn finish(mut self, target: &Path) -> std::io::Result<PathBuf> {
        let mut out = self
            .file
            .take()
            .ok_or_else(|| std::io::Error::other("upload file handle missing"))?;
        out.flush().await?;
        out.sync_data().await?;
        drop(out);
        let path = self
            .path
            .take()
            .ok_or_else(|| std::io::Error::other("upload temp path missing"))?;
        let (final_path, _skipped) =
            downloads::publish_file(path, target, prefs::ConflictPolicy::KeepBoth)?;
        Ok(final_path)
    }
}

impl Drop for PartialUpload {
    fn drop(&mut self) {
        // Close the file handle before TempPath unlinks the temp file on Windows.
        drop(self.file.take());
    }
}

fn effective_upload_dir(stored: &str) -> String {
    if !stored.trim().is_empty() {
        stored.to_string()
    } else {
        prefs::snapshot().download_dir
    }
}

fn build_urls(port: u16, token: &str) -> Vec<ShareUrl> {
    let disabled = prefs::snapshot().disabled_adapters;
    let mut list = adapters::list().unwrap_or_default();
    list.sort_by_key(|a| {
        let is_link_local =
            a.ip.parse::<Ipv4Addr>()
                .map(|ip| ip.is_link_local())
                .unwrap_or(false);
        (
            is_link_local,
            a.kind != "wifi",
            a.kind != "ethernet",
            std::cmp::Reverse(a.speed),
        )
    });
    let mut urls: Vec<ShareUrl> = list
        .into_iter()
        .filter(|a| !adapters::is_disabled(a, &disabled))
        .map(|a| ShareUrl {
            adapter: a.name,
            kind: a.kind,
            url: format!("http://{}:{}/s/{}", a.ip, port, token),
            ip: a.ip,
        })
        .collect();
    if urls.is_empty() {
        urls.push(ShareUrl {
            adapter: "Local".to_string(),
            ip: "127.0.0.1".to_string(),
            kind: "ethernet".to_string(),
            url: format!("http://127.0.0.1:{}/s/{}", port, token),
        });
    }
    urls
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow_and_update() {
        return;
    }
    loop {
        if rx.changed().await.is_err() {
            return;
        }
        if *rx.borrow_and_update() {
            return;
        }
    }
}

async fn run_handler(
    state: ShareState,
    stream: TcpStream,
    client_ip: IpAddr,
    permit: tokio::sync::OwnedSemaphorePermit,
    mut cancel: watch::Receiver<bool>,
) {
    let _permit = permit;
    tokio::select! {
        biased;
        _ = wait_for_shutdown(&mut cancel) => {}
        result = handle_http(state, stream, client_ip) => {
            let _ = result;
        }
    }
}

enum AcceptEvent {
    Shutdown,
    HandlerFinished,
    Accepted(std::io::Result<(TcpStream, std::net::SocketAddr)>),
}

async fn run_accept_loop(
    state: ShareState,
    listener: TcpListener,
    generation: u64,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let sem = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut handlers = JoinSet::new();
    loop {
        let handler_cancel = shutdown_rx.clone();
        let event = tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown_rx) => AcceptEvent::Shutdown,
            completed = handlers.join_next(), if !handlers.is_empty() => {
                let _ = completed;
                AcceptEvent::HandlerFinished
            }
            accepted = listener.accept() => AcceptEvent::Accepted(accepted),
        };
        match event {
            AcceptEvent::Shutdown => break,
            AcceptEvent::HandlerFinished => {}
            AcceptEvent::Accepted(Ok((stream, addr))) => {
                let Ok(permit) = sem.clone().try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let st = state.clone();
                handlers.spawn(run_handler(st, stream, addr.ip(), permit, handler_cancel));
            }
            AcceptEvent::Accepted(Err(_)) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }
    // Abort and await every handler so dropped futures close sockets and clean
    // partial uploads before this generation is finished.
    handlers.abort_all();
    while handlers.join_next().await.is_some() {}
    drop(listener);
    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if guard.generation == generation {
        guard.running = false;
        guard.shutdown = None;
        guard.server_task = None;
        guard.pending_uploads.clear();
        guard.approved_uploads.clear();
    }
    drop(guard);
    events::emit("share-updated", ());
}

impl ShareState {
    pub fn status(&self) -> ShareStatus {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let urls = if guard.running {
            build_urls(guard.port, &guard.token)
        } else {
            Vec::new()
        };
        let url = urls.first().map(|u| u.url.clone());
        let mut pending_uploads: Vec<PendingShareUpload> = guard
            .pending_uploads
            .values()
            .map(|(info, _)| info.clone())
            .collect();
        pending_uploads.sort_by_key(|p| p.requested_at);
        ShareStatus {
            running: guard.running,
            url,
            urls,
            port: guard.port,
            files: guard.files.clone(),
            received_files: guard.received_files.clone(),
            pending_uploads,
            upload_dir: effective_upload_dir(&guard.upload_dir),
            download_count: guard.download_count,
            upload_count: guard.upload_count,
        }
    }

    pub fn add_files(&self, paths: Vec<String>) -> Result<ShareStatus, String> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut changed = false;
        let mut errors = Vec::new();
        for raw in paths {
            let path = PathBuf::from(&raw);
            let file = match fs::File::open(&path) {
                Ok(file) => file,
                Err(err) => {
                    errors.push(format!("Cannot open {raw}: {err}"));
                    continue;
                }
            };
            let meta = match file.metadata() {
                Ok(meta) => meta,
                Err(err) => {
                    errors.push(format!("Cannot read {raw}: {err}"));
                    continue;
                }
            };
            if !meta.is_file() {
                errors.push(format!("Not a file: {raw}"));
                continue;
            }
            let identity = match file_identity(&file, &meta) {
                Ok(identity) => identity,
                Err(err) => {
                    errors.push(format!("Cannot verify {raw}: {err}"));
                    continue;
                }
            };
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "file".to_string());
            if let Some(index) = guard.files.iter().position(|f| f.path == raw) {
                let id = guard.files[index].id.clone();
                guard.file_identities.insert(id, identity);
                guard.files[index].name = name;
                guard.files[index].size = meta.len();
                changed = true;
                continue;
            }
            let id = random_id();
            guard.file_identities.insert(id.clone(), identity);
            guard.files.push(ShareFile {
                id,
                name,
                path: raw,
                size: meta.len(),
            });
            changed = true;
        }
        drop(guard);
        if changed {
            events::emit("share-updated", ());
        } else if !errors.is_empty() {
            return Err(errors.join("\n"));
        }
        Ok(self.status())
    }

    pub fn remove_file(&self, id: &str) -> ShareStatus {
        let changed = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let before = guard.files.len();
            guard.files.retain(|f| f.id != id);
            let identity_removed = guard.file_identities.remove(id).is_some();
            before != guard.files.len() || identity_removed
        };
        if changed {
            events::emit("share-updated", ());
        }
        self.status()
    }

    pub fn clear_files(&self) -> ShareStatus {
        let changed = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let changed = !guard.files.is_empty() || !guard.file_identities.is_empty();
            guard.files.clear();
            guard.file_identities.clear();
            changed
        };
        if changed {
            events::emit("share-updated", ());
        }
        self.status()
    }

    pub fn clear_received(&self) -> ShareStatus {
        let changed = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let changed = !guard.received_files.is_empty();
            guard.received_files.clear();
            changed
        };
        if changed {
            events::emit("share-updated", ());
        }
        self.status()
    }

    pub fn decide_upload(&self, id: &str, accept: bool) -> ShareStatus {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, tx)) = guard.pending_uploads.remove(id) {
                // Approval is registered by request-upload only when rx receives Ok(true),
                // preventing leaked approvals if the HTTP waiter timed out or disconnected.
                let _ = tx.send(accept);
            }
        }
        events::emit("share-updated", ());
        self.status()
    }

    pub fn set_upload_dir(&self, dir: String) -> Result<ShareStatus, String> {
        let trimmed = dir.trim().to_string();
        if trimmed.is_empty() {
            return Err("Choose a valid folder".to_string());
        }
        fs::create_dir_all(&trimmed).map_err(|e| format!("Cannot create folder: {e}"))?;
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.upload_dir = trimmed;
        }
        events::emit("share-updated", ());
        Ok(self.status())
    }

    pub async fn start(&self) -> Result<ShareStatus, String> {
        let _start_guard = self.start_lock.lock().await;
        let (expected_stop_epoch, previous_task) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.running {
                drop(guard);
                return Ok(self.status());
            }
            if let Some(shutdown) = guard.shutdown.take() {
                let _ = shutdown.send(true);
            }
            let stop_epoch = guard.stop_epoch;
            let previous_task = guard.server_task.take();
            drop(guard);
            (stop_epoch, previous_task)
        };
        if let Some(task) = previous_task {
            let _ = task.await;
        }

        let mut listener = None;
        for attempt in 0..5 {
            match TcpListener::bind((Ipv4Addr::UNSPECIFIED, DEFAULT_PORT)).await {
                Ok(l) => {
                    listener = Some(l);
                    break;
                }
                Err(_) if attempt < 4 => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(_) => break,
            }
        }
        let listener = match listener {
            Some(l) => l,
            None => TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0))
                .await
                .map_err(|e| format!("Could not start share server: {e}"))?,
        };
        let port = listener
            .local_addr()
            .map_err(|e| format!("Could not read server port: {e}"))?
            .port();
        let token = random_token();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.stop_epoch != expected_stop_epoch {
                drop(guard);
                return Ok(self.status());
            }
            if let Some(old) = guard.shutdown.replace(shutdown_tx) {
                let _ = old.send(true);
            }
            guard.generation = guard.generation.wrapping_add(1);
            guard.running = true;
            guard.port = port;
            guard.token = token;
            guard.pending_uploads.clear();
            guard.approved_uploads.clear();
            guard.bad_tokens.clear();
            let generation = guard.generation;
            guard.server_task = Some(crate::async_rt::spawn(run_accept_loop(
                self.clone(),
                listener,
                generation,
                shutdown_rx,
            )));
        }

        events::emit("share-updated", ());
        Ok(self.status())
    }

    pub fn stop(&self) -> ShareStatus {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.stop_epoch = guard.stop_epoch.wrapping_add(1);
            if let Some(tx) = guard.shutdown.take() {
                let _ = tx.send(true);
            }
            guard.running = false;
            guard.pending_uploads.clear();
            guard.approved_uploads.clear();
        }
        events::emit("share-updated", ());
        self.status()
    }
}

mod http;
mod page;
#[cfg(test)]
mod tests;
mod upload;
use http::handle_http;
use page::render_page;
