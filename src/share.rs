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
    pub allow_upload: bool,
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
    port: u16,
    token: String,
    allow_upload: bool,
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
}

impl Default for ShareInner {
    fn default() -> Self {
        Self {
            running: false,
            generation: 0,
            port: DEFAULT_PORT,
            token: random_token(),
            allow_upload: true,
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
    let clean = downloads::clean_component(raw_name);
    if clean.is_empty() {
        "file".to_string()
    } else {
        clean
    }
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
            allow_upload: guard.allow_upload,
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
        for raw in paths {
            let path = PathBuf::from(&raw);
            let Ok(file) = fs::File::open(&path) else {
                continue;
            };
            let Ok(meta) = file.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            if guard.files.iter().any(|f| f.path == raw) {
                continue;
            }
            let Ok(identity) = file_identity(&file, &meta) else {
                continue;
            };
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "file".to_string());
            let id = random_id();
            guard.file_identities.insert(id.clone(), identity);
            guard.files.push(ShareFile {
                id,
                name,
                path: raw,
                size: meta.len(),
            });
        }
        drop(guard);
        events::emit("share-updated", ());
        Ok(self.status())
    }

    pub fn remove_file(&self, id: &str) -> ShareStatus {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.files.retain(|f| f.id != id);
            guard.file_identities.remove(id);
        }
        events::emit("share-updated", ());
        self.status()
    }

    pub fn clear_files(&self) -> ShareStatus {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.files.clear();
            guard.file_identities.clear();
        }
        events::emit("share-updated", ());
        self.status()
    }

    pub fn clear_received(&self) -> ShareStatus {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.received_files.clear();
        }
        events::emit("share-updated", ());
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

    pub fn set_allow_upload(&self, enabled: bool) -> ShareStatus {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.allow_upload = enabled;
            if !enabled {
                guard.pending_uploads.clear();
                guard.approved_uploads.clear();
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

    pub async fn start(&self, allow_upload: Option<bool>) -> Result<ShareStatus, String> {
        let _start_guard = self.start_lock.lock().await;
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(enabled) = allow_upload {
                guard.allow_upload = enabled;
                if !enabled {
                    guard.pending_uploads.clear();
                    guard.approved_uploads.clear();
                }
            }
            if guard.running {
                drop(guard);
                return Ok(self.status());
            }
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
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let generation = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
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
            guard.generation
        };

        let state = self.clone();
        let sem = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        crate::async_rt::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, addr)) => {
                                let Ok(permit) = sem.clone().try_acquire_owned() else {
                                    drop(stream);
                                    continue;
                                };
                                let st = state.clone();
                                crate::async_rt::spawn(async move {
                                    let _permit = permit;
                                    let _ = handle_http(st, stream, addr.ip()).await;
                                });
                            }
                            Err(_) => {
                                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                            }
                        }
                    }
                }
            }
            let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.generation == generation {
                guard.running = false;
                guard.shutdown = None;
                guard.pending_uploads.clear();
                guard.approved_uploads.clear();
            }
            drop(guard);
            events::emit("share-updated", ());
        });

        events::emit("share-updated", ());
        Ok(self.status())
    }

    pub fn stop(&self) -> ShareStatus {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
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
