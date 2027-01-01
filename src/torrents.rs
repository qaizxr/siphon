mod update;

use crate::events;
use crate::prefs;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, Session, SessionOptions,
    SessionPersistenceConfig, TorrentStatsState,
    api::{TorrentIdOrHash, TorrentStats},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

const METADATA_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_SEQUENTIAL_STREAMS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TorrentState {
    Initializing,
    Downloading,
    Seeding,
    Paused,
    Error,
}
impl TorrentItem {
    pub fn is_active(&self) -> bool {
        matches!(
            self.state,
            TorrentState::Initializing | TorrentState::Downloading | TorrentState::Seeding
        )
    }
    pub fn is_paused(&self) -> bool {
        self.state == TorrentState::Paused && !self.finished
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentItem {
    pub id: usize,
    pub hash: String,
    pub name: String,
    pub state: TorrentState,
    pub finished: bool,
    pub total_bytes: u64,
    pub downloaded_bytes: u64,
    pub uploaded_bytes: u64,
    pub download_speed_bps: u64,
    pub upload_speed_bps: u64,
    pub peers: u32,
    pub eta_secs: Option<u64>,
    pub progress: f64,
    pub error: Option<String>,
    pub output_folder: String,
    pub sequential: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentFileEntry {
    pub index: usize,
    pub name: String,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentPreview {
    pub name: String,
    pub total_bytes: u64,
    pub files: Vec<TorrentFileEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentFileProgress {
    pub index: usize,
    pub name: String,
    pub size: u64,
    pub downloaded: u64,
    pub selected: bool,
}

fn normalize_torrent_url_scheme(source: &str) -> String {
    if let Some((scheme, rest)) = source.split_once(':') {
        format!("{}:{rest}", scheme.to_ascii_lowercase())
    } else {
        source.to_string()
    }
}

fn percent_encode_tracker(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn append_magnet_trackers(magnet: &str, trackers: &[String]) -> String {
    let mut out = normalize_torrent_url_scheme(magnet);
    let mut sep = if out.contains('?') { '&' } else { '?' };
    for tracker in trackers {
        let trimmed = tracker.trim();
        if trimmed.is_empty() {
            continue;
        }
        out.push(sep);
        out.push_str("tr=");
        out.push_str(&percent_encode_tracker(trimmed));
        sep = '&';
    }
    out
}

fn source_to_add_torrent(source: &str) -> Result<AddTorrent<'static>, String> {
    let source = source.trim();
    if source.is_empty() {
        return Err("Enter a magnet link, a .torrent link, or choose a .torrent file".to_string());
    }
    let lower = source.to_ascii_lowercase();
    let is_url = lower.starts_with("magnet:")
        || lower.starts_with("http://")
        || lower.starts_with("https://");
    if is_url {
        return Ok(AddTorrent::from_url(normalize_torrent_url_scheme(source)));
    }
    let path = Path::new(source);
    let meta = fs::metadata(path).map_err(|e| {
        if !path.exists() {
            "That doesn't look like a magnet link, .torrent link, or .torrent file".to_string()
        } else {
            format!("Could not read torrent file: {e}")
        }
    })?;
    if !meta.is_file() {
        return Err(
            "That doesn't look like a magnet link, .torrent link, or .torrent file".to_string(),
        );
    }
    if meta.len() > 50 * 1024 * 1024 {
        return Err("That file is too large to be a .torrent file".to_string());
    }
    let bytes = fs::read(path).map_err(|e| format!("Could not read torrent file: {e}"))?;
    Ok(AddTorrent::from_bytes(bytes))
}

fn kbps_to_bps(kbps: u64) -> Option<NonZeroU32> {
    if kbps == 0 {
        None
    } else {
        NonZeroU32::new(kbps.saturating_mul(1024).min(u32::MAX as u64) as u32)
    }
}

pub struct TorrentManager {
    mutation: tokio::sync::Mutex<()>,
    session: tokio::sync::Mutex<Option<Arc<Session>>>,
    session_dir: Mutex<Option<PathBuf>>,
    session_disable_dht: Mutex<Option<bool>>,
    #[cfg(windows)]
    relay: Mutex<Option<crate::torrent_routes::Relay>>,
    recorded: Mutex<HashMap<usize, (String, &'static str)>>,
    manual_seeding: Mutex<HashSet<usize>>,
    sequential_ids: Mutex<HashSet<usize>>,
    sequential_tasks: Mutex<HashMap<usize, tokio::task::JoinHandle<()>>>,
    sequential_permits: Arc<tokio::sync::Semaphore>,
}

impl Default for TorrentManager {
    fn default() -> Self {
        Self {
            mutation: tokio::sync::Mutex::new(()),
            session: tokio::sync::Mutex::new(None),
            session_dir: Mutex::new(None),
            session_disable_dht: Mutex::new(None),
            #[cfg(windows)]
            relay: Mutex::new(None),
            recorded: Mutex::new(HashMap::new()),
            manual_seeding: Mutex::new(HashSet::new()),
            sequential_ids: Mutex::new(HashSet::new()),
            sequential_tasks: Mutex::new(HashMap::new()),
            sequential_permits: Arc::new(tokio::sync::Semaphore::new(MAX_SEQUENTIAL_STREAMS)),
        }
    }
}

fn has_persisted_torrents() -> bool {
    let dir = prefs::storage_dir().join("torrents");
    let Ok(entries) = fs::read_dir(&dir) else {
        return false;
    };
    entries.flatten().any(|entry| entry.path().is_file())
}

impl TorrentManager {
    #[cfg(test)]
    pub(crate) async fn attach_test_session(&self, session: Arc<Session>, session_dir: PathBuf) {
        *self.session.lock().await = Some(session);
        *self.session_dir.lock().unwrap_or_else(|e| e.into_inner()) = Some(session_dir);
    }

    async fn session(&self) -> Result<Arc<Session>, String> {
        let mut guard = self.session.lock().await;
        if let Some(session) = guard.as_ref() {
            return Ok(session.clone());
        }
        let prefs = prefs::snapshot();
        let output_dir = Path::new(&prefs.download_dir).to_path_buf();
        fs::create_dir_all(&output_dir)
            .map_err(|e| format!("Cannot create download folder: {e}"))?;
        let persistence_dir = prefs::storage_dir().join("torrents");
        fs::create_dir_all(&persistence_dir).map_err(|e| e.to_string())?;
        events::emit("torrents-starting", ());
        #[cfg(windows)]
        let relay = crate::torrent_routes::start()
            .await
            .map_err(|e| format!("Cannot start torrent routing: {e}"))?;
        let build_opts = |disable_dht: bool, random_dht_port: bool| {
            let mut opts = SessionOptions {
                persistence: Some(SessionPersistenceConfig::Json {
                    folder: Some(persistence_dir.clone()),
                }),
                #[cfg(windows)]
                ipv4_only: true,
                #[cfg(windows)]
                connect: Some(librqbit::ConnectionOptions {
                    proxy_url: Some(relay.url.clone()),
                    ..Default::default()
                }),
                fastresume: true,
                disable_local_service_discovery: disable_dht,
                client_name_and_version: Some(format!("Siphon/{}", env!("CARGO_PKG_VERSION"))),
                ..Default::default()
            };
            if disable_dht {
                opts.dht = None;
            } else if random_dht_port {
                opts.dht.get_or_insert_default().port = Some(0);
            }
            opts.ratelimits.download_bps = kbps_to_bps(prefs.speed_limit_kbps);
            opts.ratelimits.upload_bps = kbps_to_bps(prefs.upload_limit_kbps);
            opts
        };
        // librqbit 9.1.0 does not route DHT or LSD through the SOCKS5 relay,
        // and has no UDP-only tracker toggle (only `disable_trackers`, which
        // also disables HTTP/HTTPS trackers that do use the relay). Disable
        // DHT and LSD when adapters are excluded so they cannot leak.
        let disable_dht = !prefs.disabled_adapters.is_empty();
        let session = match Session::new_with_opts(
            output_dir.clone(),
            build_opts(disable_dht, false),
        )
        .await
        {
            Ok(session) => session,
            Err(err) => {
                let msg = format!("{err:#}");
                let is_dht_port_conflict = !disable_dht
                    && msg.contains("DHT")
                    && (msg.contains("10048")
                        || msg.to_ascii_lowercase().contains("only one usage")
                        || msg.to_ascii_lowercase().contains("address already in use"));
                if !is_dht_port_conflict {
                    return Err(format!("Could not start torrent engine: {msg}"));
                }
                log::warn!(
                    "Persisted DHT UDP port is already in use; retrying with an ephemeral port ({msg})"
                );
                match Session::new_with_opts(output_dir.clone(), build_opts(false, true)).await {
                    Ok(session) => session,
                    Err(retry_err) => {
                        log::warn!(
                            "Could not initialize DHT on an ephemeral port; starting without DHT ({retry_err:#})"
                        );
                        Session::new_with_opts(output_dir.clone(), build_opts(true, false))
                            .await
                            .map_err(|e| format!("Could not start torrent engine: {e:#}"))?
                    }
                }
            }
        };
        #[cfg(windows)]
        {
            *self.relay.lock().unwrap_or_else(|e| e.into_inner()) = Some(relay);
        }
        *self.session_dir.lock().unwrap_or_else(|e| e.into_inner()) = Some(output_dir);
        *self
            .session_disable_dht
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(disable_dht);
        *guard = Some(session.clone());
        let seq_ids = self
            .sequential_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if !seq_ids.is_empty() {
            let restart: Vec<(usize, Arc<librqbit::ManagedTorrent>)> =
                session.with_torrents(|iter| {
                    iter.filter(|(id, handle)| {
                        seq_ids.contains(id) && !handle.is_paused() && !handle.stats().finished
                    })
                    .map(|(id, handle)| (id, handle.clone()))
                    .collect()
                });
            for (id, handle) in restart {
                self.start_sequential_task(id, handle);
            }
        }
        Ok(session)
    }

    /// Stops sequential tasks and flushes/closes the librqbit session cleanly
    /// before process exit so persisted fastresume bitfields match disk state.
    pub async fn shutdown(&self) {
        let _mutation = self.mutation.lock().await;
        let old = self.session.lock().await.take();
        let tasks: Vec<_> = self
            .sequential_tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .collect();
        for (_, task) in tasks {
            task.abort();
        }
        if let Some(session) = old {
            let _ = tokio::time::timeout(Duration::from_secs(3), session.stop()).await;
        }
        #[cfg(windows)]
        {
            *self.relay.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        *self.session_dir.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self
            .session_disable_dht
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Restarts the torrent session if adapter exclusions changed the DHT/LSD
    /// policy so disabling an adapter stops DHT/LSD traffic immediately.
    pub async fn sync_network_policy(&self) {
        let want_disable_dht = !prefs::snapshot().disabled_adapters.is_empty();
        let current_policy = *self
            .session_disable_dht
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if current_policy.is_none() || current_policy == Some(want_disable_dht) {
            return;
        }
        let _mutation = self.mutation.lock().await;
        let old = {
            let mut guard = self.session.lock().await;
            let want_disable_dht = !prefs::snapshot().disabled_adapters.is_empty();
            let current_policy = *self
                .session_disable_dht
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if guard.is_none() || current_policy == Some(want_disable_dht) {
                return;
            }
            guard.take()
        };
        if let Some(session) = old {
            let tasks: Vec<_> = self
                .sequential_tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain()
                .collect();
            for (_, task) in tasks {
                task.abort();
            }
            session.stop().await;
            #[cfg(windows)]
            {
                *self.relay.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
            *self.session_dir.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *self
                .session_disable_dht
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            events::emit("torrents-updated", ());
        }
    }

    pub async fn list(&self) -> Result<Vec<TorrentItem>, String> {
        {
            let guard = self.session.lock().await;
            if guard.is_none() && !has_persisted_torrents() {
                return Ok(Vec::new());
            }
        }
        let session = self.session().await?;
        let seq_ids = self
            .sequential_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let handles: Vec<(usize, Arc<librqbit::ManagedTorrent>)> =
            session.with_torrents(|iter| iter.map(|(id, handle)| (id, handle.clone())).collect());
        let mut entries: Vec<(TorrentItem, Arc<librqbit::ManagedTorrent>)> = handles
            .into_iter()
            .map(|(id, handle)| {
                let item = dto(id, &handle, seq_ids.contains(&id));
                (item, handle)
            })
            .collect();
        entries.sort_by_key(|item| std::cmp::Reverse(item.0.id));

        // Collect new history records under a brief lock, then write them
        // without holding it (saving history fsyncs the prefs file).
        let prefs_snapshot = prefs::snapshot();
        let history = &prefs_snapshot.history;
        let mut pending: Vec<(usize, String, &'static str, prefs::HistoryRecord)> = Vec::new();
        {
            let recorded = self.recorded.lock().unwrap_or_else(|e| e.into_inner());
            for (item, _) in &entries {
                let (status, detail) = if item.state == TorrentState::Error {
                    (
                        "failed",
                        item.error
                            .clone()
                            .unwrap_or_else(|| "Torrent stopped with an error".into()),
                    )
                } else if item.finished {
                    ("completed", format!("Saved to {}", item.output_folder))
                } else {
                    continue;
                };
                if recorded
                    .get(&item.id)
                    .is_some_and(|(hash, previous)| hash == &item.hash && *previous == status)
                {
                    continue;
                }
                pending.push((
                    item.id,
                    item.hash.clone(),
                    status,
                    prefs::HistoryRecord {
                        id: format!("torrent-{}", item.hash),
                        kind: "torrent".into(),
                        title: item.name.clone(),
                        detail,
                        bytes: item.total_bytes,
                        status: status.into(),
                        destination: Some(item.output_folder.clone()),
                        duration_secs: 0.0,
                        when: prefs::now_secs(),
                    },
                ));
            }
        }
        let mut changed = false;
        let mut recorded_now: Vec<(usize, String, &'static str)> = Vec::new();
        let mut history_failed: HashSet<String> = HashSet::new();
        let mut to_save = Vec::new();
        for (id, hash, status, record) in pending {
            if already_recorded(history, &record, id) {
                recorded_now.push((id, hash, status));
            } else {
                to_save.push((id, hash, status, record));
            }
        }
        if !to_save.is_empty() {
            // History writes fsync the prefs file; keep them off the async
            // workers and out of the mutation lock.
            match crate::async_rt::spawn_blocking(move || {
                to_save
                    .into_iter()
                    .map(|(id, hash, status, record)| {
                        let result = prefs::try_add_history(record);
                        (id, hash, status, result)
                    })
                    .collect::<Vec<_>>()
            })
            .await
            {
                Ok(results) => {
                    for (id, hash, status, result) in results {
                        match result {
                            Ok(()) => {
                                changed = true;
                                recorded_now.push((id, hash, status));
                            }
                            Err(err) => {
                                log::warn!("Failed to save torrent history: {err}");
                                history_failed.insert(hash);
                            }
                        }
                    }
                }
                Err(err) => log::warn!("Failed to save torrent history: {err}"),
            }
        }
        if !recorded_now.is_empty() {
            let mut recorded = self.recorded.lock().unwrap_or_else(|e| e.into_inner());
            for (id, hash, status) in recorded_now {
                recorded.insert(id, (hash, status));
            }
        }
        if changed {
            events::emit("history-updated", ());
        }
        if prefs_snapshot.remove_completed_torrents {
            let finished: Vec<_> = entries
                .iter()
                .filter(|(item, _)| item.finished && !history_failed.contains(&item.hash))
                .map(|(item, handle)| (item.id, handle.info_hash()))
                .collect();
            if !finished.is_empty() {
                let _mutation = self.mutation.lock().await;
                let mut deleted_hashes = HashSet::new();
                for (id, info_hash) in finished {
                    if session
                        .delete(TorrentIdOrHash::Hash(info_hash), false)
                        .await
                        .is_ok()
                    {
                        self.stop_sequential_task(id);
                        self.sequential_ids
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&id);
                        self.manual_seeding
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&id);
                        self.recorded
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&id);
                        deleted_hashes.insert(info_hash);
                    }
                }
                if !deleted_hashes.is_empty() {
                    entries.retain(|(_, handle)| !deleted_hashes.contains(&handle.info_hash()));
                    events::emit("torrents-updated", ());
                }
            }
        } else if prefs_snapshot.dont_seed_torrents {
            let manual_seeding = self
                .manual_seeding
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let candidates: Vec<usize> = entries
                .iter()
                .enumerate()
                .filter(|(_, (item, _))| {
                    item.finished
                        && item.state == TorrentState::Seeding
                        && !manual_seeding.contains(&item.id)
                })
                .map(|(index, _)| index)
                .collect();
            if !candidates.is_empty() {
                let _mutation = self.mutation.lock().await;
                for index in candidates {
                    let (item, handle) = &mut entries[index];
                    let still_same = session
                        .get(TorrentIdOrHash::Hash(handle.info_hash()))
                        .is_some_and(|current| Arc::ptr_eq(&current, handle));
                    if still_same && session.pause(handle).await.is_ok() {
                        self.stop_sequential_task(item.id);
                        item.state = TorrentState::Paused;
                        item.download_speed_bps = 0;
                        item.upload_speed_bps = 0;
                    }
                }
            }
        }
        Ok(entries.into_iter().map(|(item, _)| item).collect())
    }

    pub async fn inspect(&self, source: &str) -> Result<TorrentPreview, String> {
        let input = source_to_add_torrent(source)?;
        let session = self.session().await?;
        let opts = AddTorrentOptions {
            list_only: true,
            // Provide a dummy output folder so librqbit skips its own
            // default-subfolder validation of info.name; Siphon validates
            // file paths and sanitizes the folder name itself.
            output_folder: Some(std::env::temp_dir().to_string_lossy().into_owned()),
            ..Default::default()
        };
        let response =
            tokio::time::timeout(METADATA_TIMEOUT, session.add_torrent(input, Some(opts)))
                .await
                .map_err(|_| {
                    "Timed out waiting for torrent metadata. Check the link or trackers."
                        .to_string()
                })?
                .map_err(|e| format!("Could not load torrent metadata: {e:#}"))?;
        let AddTorrentResponse::ListOnly(list) = response else {
            return Err("Could not list files for this torrent.".to_string());
        };
        validated_torrent_file_paths(&list.info)?;
        let name = list
            .info
            .name()
            .map(|n| n.into_owned())
            .unwrap_or_else(|| "Torrent".to_string());
        let mut total_bytes = 0u64;
        let files = list
            .info
            .iter_file_details()
            .enumerate()
            .map(|(index, detail)| {
                let size = detail.len;
                total_bytes = total_bytes.saturating_add(size);
                TorrentFileEntry {
                    index,
                    name: detail.filename.to_string(),
                    size,
                }
            })
            .collect();
        Ok(TorrentPreview {
            name,
            total_bytes,
            files,
        })
    }

    pub async fn apply_limits(&self, download_kbps: u64, upload_kbps: u64) {
        let session = self.session.lock().await.clone();
        if let Some(session) = session {
            session
                .ratelimits
                .set_download_bps(kbps_to_bps(download_kbps));
            session.ratelimits.set_upload_bps(kbps_to_bps(upload_kbps));
        }
    }

    fn stop_sequential_task(&self, id: usize) {
        if let Some(task) = self
            .sequential_tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
        {
            task.abort();
        }
    }

    fn start_sequential_task(&self, id: usize, handle: Arc<librqbit::ManagedTorrent>) {
        self.stop_sequential_task(id);
        let permits = self.sequential_permits.clone();
        let task = crate::async_rt::spawn(async move {
            let Ok(_permit) = permits.acquire_owned().await else {
                return;
            };
            if handle.wait_until_initialized().await.is_err() {
                return;
            }
            let Some(meta) = handle.metadata.load_full() else {
                return;
            };
            let only_files = handle.only_files();
            let file_count = meta.info.iter_file_details().count();
            let file_ids: Vec<usize> = (0..file_count)
                .filter(|idx| {
                    only_files
                        .as_ref()
                        .map(|set| set.contains(idx))
                        .unwrap_or(true)
                })
                .collect();
            for file_id in file_ids {
                if handle.is_paused() || handle.stats().finished {
                    break;
                }
                let Ok(mut stream) = handle.clone().stream(file_id).await else {
                    continue;
                };
                if tokio::io::copy(&mut stream, &mut tokio::io::sink())
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        self.sequential_tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, task);
    }

    pub async fn set_sequential(&self, id: usize, enabled: bool) -> Result<(), String> {
        let _mutation = self.mutation.lock().await;
        let (_, handle) = self.find_handle(id).await?;
        if enabled {
            self.sequential_ids
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id);
            let snapshot = dto(id, &handle, true);
            if snapshot.state != TorrentState::Paused && !snapshot.finished {
                self.start_sequential_task(id, handle);
            }
        } else {
            self.sequential_ids
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            self.stop_sequential_task(id);
        }
        events::emit("torrents-updated", ());
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn add(
        &self,
        source: &str,
        directory: Option<String>,
        paused: bool,
        only_files: Option<Vec<usize>>,
        trackers: Option<Vec<String>>,
        sequential: bool,
    ) -> Result<TorrentItem, String> {
        let trackers = trackers
            .map(|list| {
                list.into_iter()
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
            })
            .filter(|list| !list.is_empty());
        let is_magnet = source
            .trim()
            .as_bytes()
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"magnet:"));
        let effective_source = if is_magnet {
            if let Some(list) = trackers.as_deref() {
                append_magnet_trackers(source.trim(), list)
            } else {
                normalize_torrent_url_scheme(source.trim())
            }
        } else {
            source.trim().to_string()
        };
        let input = source_to_add_torrent(&effective_source)?;
        let prefs = prefs::snapshot();
        let directory = directory
            .filter(|d| !d.trim().is_empty())
            .unwrap_or_else(|| prefs.download_dir.clone());
        fs::create_dir_all(&directory)
            .map_err(|e| format!("Cannot create download folder: {e}"))?;

        let session = self.session().await?;
        let magnet_trackers = if is_magnet {
            librqbit::Magnet::parse(&effective_source)
                .ok()
                .map(|m| m.trackers)
                .filter(|list| !list.is_empty())
        } else {
            None
        };

        // Fast-path when a magnet's v1 info hash is already managed by the session.
        if is_magnet
            && let Ok(magnet) = librqbit::Magnet::parse(&effective_source)
            && let Some(id20) = magnet.as_id20()
        {
            let _mutation = self.mutation.lock().await;
            if let Some(existing) = session.get(TorrentIdOrHash::Hash(id20)) {
                return Ok(self.finish_added(existing, true, paused, sequential));
            }
        }

        // Resolve metadata first (without holding `self.mutation` across network
        // waits) so multi-file torrents always get a dedicated subfolder even in
        // custom folders and existing files/active torrents are never clobbered.
        let preview_opts = AddTorrentOptions {
            list_only: true,
            // As in inspect(), pass a non-empty placeholder so librqbit does
            // not reject valid titles like "V: ..." before our sanitization.
            output_folder: Some(directory.clone()),
            trackers: trackers.clone(),
            ..Default::default()
        };
        let preview = tokio::time::timeout(
            METADATA_TIMEOUT,
            session.add_torrent(input, Some(preview_opts)),
        )
        .await
        .map_err(|_| {
            "Timed out waiting for torrent metadata. Check the link or trackers.".to_string()
        })?
        .map_err(|e| format!("Could not add torrent: {e:#}"))?;

        let _mutation = self.mutation.lock().await;
        if !self
            .session
            .lock()
            .await
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &session))
        {
            return Err(
                "Network settings changed while adding the torrent. Try again.".to_string(),
            );
        }

        let list = match preview {
            AddTorrentResponse::AlreadyManaged(_, handle) => {
                return Ok(self.finish_added(handle, true, paused, sequential));
            }
            AddTorrentResponse::ListOnly(list) => list,
            AddTorrentResponse::Added(_, handle) => {
                return Ok(self.finish_added(handle, false, paused, sequential));
            }
        };

        // Validate the decoded metadata path components before touching or
        // handing any output folder to librqbit. Its own validation only
        // rejects exact ".." components and separators, so Windows
        // drive-relative components like "C:evil" or "C:.." otherwise reach
        // PathBuf::push and escape the selected output folder.
        let all_file_paths = validated_torrent_file_paths(&list.info)?;
        if let Some(existing) = session.get(TorrentIdOrHash::Hash(list.info_hash)) {
            return Ok(self.finish_added(existing, true, paused, sequential));
        }

        let is_multifile = all_file_paths.len() > 1;
        let raw_name = list
            .info
            .name()
            .map(|n| n.into_owned())
            .unwrap_or_else(|| list.info_hash.as_string());
        let folder_name = sanitize_torrent_folder_name(&raw_name, &list.info_hash.as_string());
        let active_paths = active_torrent_file_keys(&session);
        let (output_folder, overwrite) = resolve_torrent_destination(
            Path::new(&directory),
            &folder_name,
            is_multifile,
            &all_file_paths,
            &active_paths,
            prefs.conflict_policy,
        )?;
        fs::create_dir_all(&output_folder)
            .map_err(|e| format!("Cannot create torrent folder: {e}"))?;

        let merged_trackers = if is_magnet {
            magnet_trackers.or(trackers)
        } else {
            trackers
        };
        let opts = AddTorrentOptions {
            paused,
            overwrite,
            output_folder: Some(output_folder.to_string_lossy().into_owned()),
            only_files: only_files.or(list.only_files),
            ratelimits: Default::default(),
            trackers: merged_trackers,
            initial_peers: (!list.seen_peers.is_empty()).then_some(list.seen_peers),
            ..Default::default()
        };
        let response = session
            .add_torrent(AddTorrent::from_bytes(list.torrent_bytes), Some(opts))
            .await
            .map_err(|e| format!("Could not add torrent: {e:#}"))?;
        let already_managed = matches!(response, AddTorrentResponse::AlreadyManaged(_, _));
        let handle = response
            .into_handle()
            .ok_or_else(|| "The torrent did not start".to_string())?;
        Ok(self.finish_added(handle, already_managed, paused, sequential))
    }

    fn finish_added(
        &self,
        handle: Arc<librqbit::ManagedTorrent>,
        already_managed: bool,
        paused: bool,
        sequential: bool,
    ) -> TorrentItem {
        let id = handle.id();
        if !already_managed {
            self.manual_seeding
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            let mut recorded = self.recorded.lock().unwrap_or_else(|e| e.into_inner());
            recorded.remove(&id);
        }
        let is_sequential = if already_managed {
            if sequential {
                self.sequential_ids
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id);
                if !handle.is_paused() && !handle.stats().finished {
                    self.start_sequential_task(id, handle.clone());
                }
                true
            } else {
                self.sequential_ids
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(&id)
            }
        } else if sequential {
            self.sequential_ids
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id);
            if !paused {
                self.start_sequential_task(id, handle.clone());
            }
            true
        } else {
            self.sequential_ids
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            self.stop_sequential_task(id);
            false
        };
        let item = dto(id, &handle, is_sequential);
        events::emit("torrents-updated", ());
        item
    }

    async fn find_handle(
        &self,
        id: usize,
    ) -> Result<(Arc<Session>, Arc<librqbit::ManagedTorrent>), String> {
        {
            let guard = self.session.lock().await;
            if guard.is_none() && !has_persisted_torrents() {
                return Err("Torrent not found".to_string());
            }
        }
        let session = self.session().await?;
        let handle = session.with_torrents(|iter| {
            let mut found = None;
            for (tid, handle) in iter {
                if tid == id {
                    found = Some(handle.clone());
                    break;
                }
            }
            found
        });
        handle
            .map(|handle| (session, handle))
            .ok_or_else(|| "Torrent not found".to_string())
    }

    pub async fn pause(&self, id: usize) -> Result<(), String> {
        let _mutation = self.mutation.lock().await;
        let (session, handle) = self.find_handle(id).await?;
        session
            .pause(&handle)
            .await
            .map_err(|e| format!("Could not pause torrent: {e:#}"))?;
        self.manual_seeding
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        self.stop_sequential_task(id);
        events::emit("torrents-updated", ());
        Ok(())
    }

    pub async fn resume(&self, id: usize) -> Result<(), String> {
        let _mutation = self.mutation.lock().await;
        let (session, handle) = self.find_handle(id).await?;
        let finished = handle.stats().finished;
        session
            .unpause(&handle)
            .await
            .map_err(|e| format!("Could not resume torrent: {e:#}"))?;
        if finished {
            self.manual_seeding
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id);
        }
        let is_seq = self
            .sequential_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&id);
        if is_seq && !finished {
            self.start_sequential_task(id, handle);
        }
        events::emit("torrents-updated", ());
        Ok(())
    }

    pub async fn pause_all(&self) -> Result<usize, String> {
        let _mutation = self.mutation.lock().await;
        {
            let guard = self.session.lock().await;
            if guard.is_none() && !has_persisted_torrents() {
                return Ok(0);
            }
        }
        let session = self.session().await?;
        let targets: Vec<(usize, Arc<librqbit::ManagedTorrent>)> = session.with_torrents(|iter| {
            iter.filter(|(_, handle)| {
                let stats = handle.stats();
                !matches!(
                    stats.state,
                    TorrentStatsState::Paused | TorrentStatsState::Error
                ) && !matches!(
                    stats.state,
                    TorrentStatsState::Initializing { paused: true }
                )
            })
            .map(|(id, handle)| (id, handle.clone()))
            .collect()
        });
        let mut paused = 0usize;
        for (id, handle) in targets {
            if session.pause(&handle).await.is_ok() {
                self.manual_seeding
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                self.stop_sequential_task(id);
                paused += 1;
            }
        }
        if paused > 0 {
            events::emit("torrents-updated", ());
        }
        Ok(paused)
    }

    pub async fn resume_all(&self) -> Result<usize, String> {
        let _mutation = self.mutation.lock().await;
        {
            let guard = self.session.lock().await;
            if guard.is_none() && !has_persisted_torrents() {
                return Ok(0);
            }
        }
        let session = self.session().await?;
        let dont_seed = prefs::snapshot().dont_seed_torrents;
        let targets: Vec<(usize, Arc<librqbit::ManagedTorrent>)> = session.with_torrents(|iter| {
            iter.filter(|(_, handle)| {
                let stats = handle.stats();
                let is_paused = matches!(stats.state, TorrentStatsState::Paused)
                    || matches!(
                        stats.state,
                        TorrentStatsState::Initializing { paused: true }
                    );
                is_paused && !(dont_seed && stats.finished)
            })
            .map(|(id, handle)| (id, handle.clone()))
            .collect()
        });
        let seq_ids = self
            .sequential_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut resumed = 0usize;
        for (id, handle) in targets {
            let finished = handle.stats().finished;
            if session.unpause(&handle).await.is_ok() {
                if seq_ids.contains(&id) && !finished {
                    self.start_sequential_task(id, handle);
                }
                resumed += 1;
            }
        }
        if resumed > 0 {
            events::emit("torrents-updated", ());
        }
        Ok(resumed)
    }

    pub async fn remove(&self, id: usize, delete_files: bool) -> Result<(), String> {
        let _mutation = self.mutation.lock().await;
        let (session, handle) = self.find_handle(id).await?;
        let hash = handle.info_hash();
        session
            .delete(TorrentIdOrHash::Hash(hash), delete_files)
            .await
            .map_err(|e| format!("Could not remove torrent: {e:#}"))?;
        self.stop_sequential_task(id);
        self.manual_seeding
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        self.sequential_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        self.recorded
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        events::emit("torrents-updated", ());
        Ok(())
    }

    pub async fn open_folder(&self, id: usize) -> Result<(), String> {
        let (_, handle) = self.find_handle(id).await?;
        let folder = handle.output_folder().to_string_lossy().to_string();
        crate::platform::open_path(&folder)
    }

    pub async fn files(&self, id: usize) -> Result<Vec<TorrentFileProgress>, String> {
        let (_, handle) = self.find_handle(id).await?;
        let stats = handle.stats();
        let only_files = handle.only_files();
        let Some(meta) = handle.metadata.load_full() else {
            return Ok(Vec::new());
        };
        let list = meta
            .info
            .iter_file_details()
            .enumerate()
            .map(|(index, detail)| {
                let downloaded = stats.file_progress.get(index).copied().unwrap_or(0);
                let selected = only_files
                    .as_ref()
                    .map(|set| set.contains(&index))
                    .unwrap_or(true);
                TorrentFileProgress {
                    index,
                    name: detail.filename.to_string(),
                    size: detail.len,
                    downloaded,
                    selected,
                }
            })
            .collect();
        Ok(list)
    }

    pub async fn set_files(&self, id: usize, only_files: Vec<usize>) -> Result<(), String> {
        if only_files.is_empty() {
            return Err("Select at least one file to download.".to_string());
        }
        let _mutation = self.mutation.lock().await;
        let (session, handle) = self.find_handle(id).await?;
        let set: HashSet<usize> = only_files.into_iter().collect();
        session
            .update_only_files(&handle, &set)
            .await
            .map_err(|e| format!("Could not update selected files: {e:#}"))?;
        let is_seq = self
            .sequential_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&id);
        if is_seq && !handle.is_paused() && !handle.stats().finished {
            self.start_sequential_task(id, handle);
        }
        events::emit("torrents-updated", ());
        Ok(())
    }
}

fn normalize_path_key(path: &Path) -> String {
    let resolved = if let Ok(canon) = fs::canonicalize(path) {
        canon
    } else {
        // Canonicalize the deepest existing ancestor so non-existent files
        // under an existing folder match paths of already-created files.
        let mut tail = Vec::new();
        let mut cursor = path;
        let base = loop {
            if let Ok(canon) = fs::canonicalize(cursor) {
                break canon;
            }
            let Some(name) = cursor.file_name() else {
                break cursor.to_path_buf();
            };
            tail.push(name.to_os_string());
            match cursor.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => cursor = parent,
                _ => break PathBuf::new(),
            }
        };
        tail.into_iter()
            .rev()
            .fold(base, |acc, part| acc.join(part))
    };
    let text = resolved.to_string_lossy().replace('/', "\\");
    let stripped = if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(plain) = text.strip_prefix(r"\\?\") {
        plain.to_string()
    } else {
        text
    };
    if cfg!(windows) {
        stripped.trim_end_matches('\\').to_lowercase()
    } else {
        stripped.trim_end_matches('/').to_string()
    }
}

fn sanitize_torrent_folder_name(raw_name: &str, fallback: &str) -> String {
    let cleaned = crate::downloads::clean_component(raw_name);
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        fallback.to_string()
    } else {
        cleaned
    }
}

fn validate_torrent_path_component(component: &str) -> Result<(), String> {
    if component.is_empty() {
        return Err("Refusing torrent with an empty file path component.".to_string());
    }
    if component == "." || component == ".." {
        return Err(format!(
            "Refusing torrent with unsafe file path component {component:?}."
        ));
    }
    // `clean_component` is the same safety predicate used for Siphon's own
    // filenames: anything it changes contains illegal characters (including
    // '/', '\\', ':' for drive prefixes/ADS), control characters, trailing
    // spaces/dots, or a Windows reserved device name.
    if crate::downloads::clean_component(component) != component {
        return Err(format!(
            "Refusing torrent with unsafe file path component {component:?}."
        ));
    }
    // Also reject anything the host path parser considers non-Normal (root,
    // prefix/drive, curdir, parentdir) rather than relying on OS-specific
    // PathBuf::push behavior.
    let mut parts = Path::new(component).components();
    let is_single_normal = matches!(
        (parts.next(), parts.next()),
        (Some(std::path::Component::Normal(part)), None)
            if part.to_str() == Some(component)
    );
    if !is_single_normal {
        return Err(format!(
            "Refusing torrent with unsafe file path component {component:?}."
        ));
    }
    Ok(())
}

fn validate_torrent_path_components<S: AsRef<str>>(components: &[S]) -> Result<(), String> {
    if components.is_empty() {
        return Err("Refusing torrent with an empty file path.".to_string());
    }
    for component in components {
        validate_torrent_path_component(component.as_ref())?;
    }
    Ok(())
}

fn validate_torrent_relative_path(path: &Path) -> Result<(), String> {
    let mut seen = false;
    for component in path.components() {
        seen = true;
        let std::path::Component::Normal(part) = component else {
            return Err(format!("Refusing torrent with unsafe file path {path:?}."));
        };
        let Some(text) = part.to_str() else {
            return Err(format!("Refusing torrent with unsafe file path {path:?}."));
        };
        validate_torrent_path_component(text)?;
    }
    if !seen {
        return Err("Refusing torrent with an empty file path.".to_string());
    }
    Ok(())
}

fn torrent_detail_relative_path(
    detail: &librqbit::FileDetails<'_, librqbit::ByteBufOwned>,
) -> Result<PathBuf, String> {
    // Use decoded metadata components, not the display string, so separators
    // and platform normalization cannot hide a component from validation.
    let components = detail.filename.to_vec();
    validate_torrent_path_components(&components)?;
    let mut path = PathBuf::new();
    for component in &components {
        path.push(component);
    }
    Ok(path)
}

fn validated_torrent_file_paths(
    info: &librqbit::ValidatedTorrentMetaV1Info<librqbit::ByteBufOwned>,
) -> Result<Vec<PathBuf>, String> {
    let mut paths = Vec::new();
    for detail in info.iter_file_details() {
        paths.push(torrent_detail_relative_path(&detail)?);
    }
    if paths.is_empty() {
        return Err("Refusing torrent that contains no files.".to_string());
    }
    Ok(paths)
}

fn active_torrent_file_keys(session: &Session) -> HashSet<String> {
    session.with_torrents(|iter| {
        let mut owned = HashSet::new();
        for (_, handle) in iter {
            let base = handle.output_folder();
            if let Some(meta) = handle.metadata.load_full() {
                for detail in meta.info.iter_file_details() {
                    if let Ok(rel) = torrent_detail_relative_path(&detail) {
                        owned.insert(normalize_path_key(&base.join(rel)));
                    }
                }
            }
        }
        owned
    })
}

fn resolve_torrent_destination(
    directory: &Path,
    folder_name: &str,
    is_multifile: bool,
    rel_files: &[PathBuf],
    active_paths: &HashSet<String>,
    policy: prefs::ConflictPolicy,
) -> Result<(PathBuf, bool), String> {
    validate_torrent_path_component(folder_name)
        .map_err(|_| format!("Refusing torrent with unsafe folder name {folder_name:?}."))?;
    if rel_files.is_empty() {
        return Err("Refusing torrent that contains no files.".to_string());
    }
    for rel in rel_files {
        validate_torrent_relative_path(rel)?;
    }
    let check_candidate = |candidate: &Path| -> (bool, bool) {
        let mut in_use = false;
        let mut exists = is_multifile
            && candidate
                .symlink_metadata()
                .is_ok_and(|meta| !meta.is_dir());
        for rel in rel_files {
            let full = candidate.join(rel);
            if active_paths.contains(&normalize_path_key(&full)) {
                in_use = true;
            }
            if full.symlink_metadata().is_ok() {
                exists = true;
            }
        }
        (in_use, exists)
    };

    let primary = if is_multifile {
        directory.join(folder_name)
    } else {
        directory.to_path_buf()
    };
    let (in_use, exists) = check_candidate(&primary);

    match policy {
        prefs::ConflictPolicy::Replace => {
            if in_use {
                return Err(
                    "Another active torrent is already writing to this destination.".to_string(),
                );
            }
            Ok((primary, true))
        }
        prefs::ConflictPolicy::Skip => {
            if in_use {
                return Err(
                    "Another active torrent is already writing to this destination.".to_string(),
                );
            }
            if exists {
                return Err(
                    "Destination file already exists. Change Duplicate files in Settings to keep both or replace."
                        .to_string(),
                );
            }
            Ok((primary, false))
        }
        prefs::ConflictPolicy::KeepBoth => {
            if !in_use && !exists {
                return Ok((primary, false));
            }
            let base_label = if is_multifile {
                folder_name.to_string()
            } else {
                rel_files
                    .first()
                    .and_then(|p| p.file_stem())
                    .map(|s| crate::downloads::clean_component(&s.to_string_lossy()))
                    .filter(|s| !s.is_empty() && s != "." && s != "..")
                    .unwrap_or_else(|| folder_name.to_string())
            };
            for index in 1..=10_000 {
                let candidate = directory.join(format!("{base_label} ({index})"));
                let (c_in_use, c_exists) = check_candidate(&candidate);
                if !c_in_use && !c_exists {
                    return Ok((candidate, false));
                }
            }
            Err("No available destination folder for this torrent.".to_string())
        }
    }
}

#[cfg(test)]
fn same_path(a: &Path, b: &Path) -> bool {
    normalize_path_key(a) == normalize_path_key(b)
}

fn already_recorded(
    history: &[prefs::HistoryRecord],
    record: &prefs::HistoryRecord,
    id: usize,
) -> bool {
    // Older versions used the session's numeric ID, which can be reused.
    let legacy = format!("torrent-{id}");
    let prior = history.iter().find(|p| p.id == record.id).or_else(|| {
        history
            .iter()
            .find(|p| p.id == legacy && p.title == record.title && p.bytes == record.bytes)
    });
    prior.is_some_and(|p| p.status == record.status && p.destination == record.destination)
}

fn dto(id: usize, handle: &librqbit::ManagedTorrent, sequential: bool) -> TorrentItem {
    let stats: TorrentStats = handle.stats();
    let state = match stats.state {
        TorrentStatsState::Initializing { paused: true } | TorrentStatsState::Paused => {
            TorrentState::Paused
        }
        TorrentStatsState::Initializing { paused: false } => TorrentState::Initializing,
        TorrentStatsState::Live if stats.finished => TorrentState::Seeding,
        TorrentStatsState::Live => TorrentState::Downloading,
        TorrentStatsState::Error => TorrentState::Error,
    };
    let (download_speed_bps, upload_speed_bps, peers) = match stats.live.as_ref() {
        Some(live) => (
            live.download_speed.as_bytes(),
            live.upload_speed.as_bytes(),
            live.snapshot.peer_stats.live,
        ),
        None => (0, 0, 0),
    };
    let eta_secs = if download_speed_bps > 0 && stats.total_bytes > stats.progress_bytes {
        Some((stats.total_bytes - stats.progress_bytes) / download_speed_bps)
    } else {
        None
    };
    let progress = if stats.total_bytes > 0 {
        (stats.progress_bytes as f64 / stats.total_bytes as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    TorrentItem {
        id,
        hash: handle.info_hash().as_string(),
        name: handle.name().unwrap_or_else(|| format!("Torrent {id}")),
        state,
        finished: stats.finished,
        total_bytes: stats.total_bytes,
        downloaded_bytes: stats.progress_bytes,
        uploaded_bytes: stats.uploaded_bytes,
        download_speed_bps,
        upload_speed_bps,
        peers,
        eta_secs,
        progress,
        error: stats.error,
        output_folder: handle.output_folder().to_string_lossy().to_string(),
        sequential,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bencode_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
        out.extend_from_slice(bytes.len().to_string().as_bytes());
        out.push(b':');
        out.extend_from_slice(bytes);
    }

    fn bencode_str(out: &mut Vec<u8>, value: &str) {
        bencode_bytes(out, value.as_bytes());
    }

    fn bencode_int(out: &mut Vec<u8>, value: u64) {
        out.push(b'i');
        out.extend_from_slice(value.to_string().as_bytes());
        out.push(b'e');
    }

    fn crafted_torrent_bytes(
        name: &str,
        files: Option<&[(&[&str], u64)]>,
        single_length: Option<u64>,
    ) -> Vec<u8> {
        const PIECE_LENGTH: u32 = 16 * 1024;
        let pieces = [0u8; 20];
        let mut info = Vec::new();
        info.push(b'd');
        if let Some(files) = files {
            bencode_str(&mut info, "files");
            info.push(b'l');
            for (path, length) in files {
                info.push(b'd');
                bencode_str(&mut info, "length");
                bencode_int(&mut info, *length);
                bencode_str(&mut info, "path");
                info.push(b'l');
                for component in *path {
                    bencode_str(&mut info, component);
                }
                info.push(b'e');
                info.push(b'e');
            }
            info.push(b'e');
        } else {
            bencode_str(&mut info, "length");
            bencode_int(&mut info, single_length.unwrap_or(1));
        }
        bencode_str(&mut info, "name");
        bencode_str(&mut info, name);
        bencode_str(&mut info, "piece length");
        bencode_int(&mut info, PIECE_LENGTH as u64);
        bencode_str(&mut info, "pieces");
        bencode_bytes(&mut info, &pieces);
        info.push(b'e');

        let mut torrent = Vec::new();
        torrent.push(b'd');
        bencode_str(&mut torrent, "info");
        torrent.extend_from_slice(&info);
        torrent.push(b'e');
        torrent
    }

    #[test]
    fn unsafe_torrent_path_components_are_rejected_cross_platform() {
        for components in [
            vec![""],
            vec!["."],
            vec![".."],
            vec!["C:evil"],
            vec!["C:.."],
            vec!["C:evil", "file.bin"],
            vec!["C:..", "escaped.bin"],
            vec!["dir", "..", "escaped.bin"],
            vec!["dir/file.bin"],
            vec![r"dir\file.bin"],
            vec!["/root"],
            vec![r"\root"],
            vec!["normal:stream"],
            vec!["NUL"],
            vec!["CON.txt"],
            vec!["trailing."],
            vec!["trailing "],
            vec![" leading"],
            vec!["control\u{0001}name"],
            vec!["\\\\?\\C:\\evil"],
        ] {
            assert!(
                validate_torrent_path_components(&components).is_err(),
                "expected {components:?} to be rejected"
            );
        }

        for path in [
            PathBuf::from("C:evil"),
            PathBuf::from("C:..").join("escaped.bin"),
            PathBuf::from("..").join("escaped.bin"),
            PathBuf::from("nested").join("CON"),
        ] {
            assert!(
                validate_torrent_relative_path(&path).is_err(),
                "expected {path:?} to be rejected"
            );
        }
    }

    #[test]
    fn normal_nested_torrent_path_components_are_accepted() {
        for components in [
            vec!["Album", "nested", "file.bin"],
            vec!["movie.mkv"],
            vec!["file name.txt"],
            vec![".hidden"],
            vec![".pad", "42"],
        ] {
            assert!(
                validate_torrent_path_components(&components).is_ok(),
                "expected {components:?} to be accepted"
            );
        }
        assert!(
            validate_torrent_relative_path(&PathBuf::from("Album").join("nested/file.bin")).is_ok()
        );
    }

    #[test]
    fn resolve_torrent_destination_rejects_unsafe_paths_and_folder_names() {
        let dir = tempfile::tempdir().unwrap();
        let empty_active = HashSet::new();
        for rels in [
            vec![PathBuf::from("C:evil"), PathBuf::from("file.bin")],
            vec![PathBuf::from("C:.."), PathBuf::from("escaped.bin")],
            vec![PathBuf::from(".."), PathBuf::from("escaped.bin")],
            vec![PathBuf::from("C:evil")],
        ] {
            assert!(
                resolve_torrent_destination(
                    dir.path(),
                    "pack",
                    rels.len() > 1,
                    &rels,
                    &empty_active,
                    prefs::ConflictPolicy::Replace,
                )
                .is_err(),
                "expected {rels:?} to be rejected"
            );
        }
        assert!(
            resolve_torrent_destination(
                dir.path(),
                "C:evil",
                false,
                &[PathBuf::from("movie.mkv")],
                &empty_active,
                prefs::ConflictPolicy::Replace,
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn crafted_drive_relative_torrent_paths_are_rejected_before_output_is_used() {
        let root = tempfile::tempdir().unwrap();
        let session_dir = root.path().join("default");
        let custom_dir = root.path().join("custom");
        fs::create_dir_all(&session_dir).unwrap();
        fs::create_dir_all(&custom_dir).unwrap();

        let opts = SessionOptions {
            dht: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            ..Default::default()
        };
        let session = Session::new_with_opts(session_dir.clone(), opts)
            .await
            .unwrap();
        let manager = TorrentManager::default();
        *manager.session.lock().await = Some(session);
        *manager.session_dir.lock().unwrap() = Some(session_dir);

        let files_drive: &[(&[&str], u64)] = &[(&["C:evil", "file.bin"], 4)];
        let files_escape: &[(&[&str], u64)] = &[(&["C:..", "escaped.bin"], 4)];
        let cases = [
            (
                "single-drive.torrent",
                crafted_torrent_bytes("C:evil", None, Some(4)),
            ),
            (
                "multi-drive.torrent",
                crafted_torrent_bytes("pack", Some(files_drive), None),
            ),
            (
                "multi-escape.torrent",
                crafted_torrent_bytes("pack", Some(files_escape), None),
            ),
        ];

        for (filename, bytes) in cases {
            let torrent_file = root.path().join(filename);
            fs::write(&torrent_file, bytes).unwrap();
            let err = manager
                .add(
                    torrent_file.to_str().unwrap(),
                    Some(custom_dir.to_string_lossy().into_owned()),
                    true,
                    None,
                    None,
                    false,
                )
                .await
                .expect_err("crafted torrent should be rejected");
            assert!(
                err.contains("unsafe file path"),
                "unexpected error for {filename}: {err}"
            );
            assert_eq!(
                fs::read_dir(&custom_dir).unwrap().count(),
                0,
                "output folder was modified for {filename}"
            );
        }
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn drive_prefixed_torrent_name_is_sanitized_not_rejected() {
        let root = tempfile::tempdir().unwrap();
        let session_dir = root.path().join("default");
        let custom_dir = root.path().join("custom");
        fs::create_dir_all(&session_dir).unwrap();
        fs::create_dir_all(&custom_dir).unwrap();

        let opts = SessionOptions {
            dht: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            ..Default::default()
        };
        let session = Session::new_with_opts(session_dir.clone(), opts)
            .await
            .unwrap();
        let manager = TorrentManager::default();
        *manager.session.lock().await = Some(session);
        *manager.session_dir.lock().unwrap() = Some(session_dir);

        let files: &[(&[&str], u64)] = &[(&["episode1.mkv"], 4), (&["episode2.mkv"], 4)];
        let torrent_file = root.path().join("drive-name.torrent");
        fs::write(
            &torrent_file,
            crafted_torrent_bytes("V: The Complete Series", Some(files), None),
        )
        .unwrap();

        let preview = manager
            .inspect(torrent_file.to_str().unwrap())
            .await
            .expect("inspect should accept a drive-prefixed torrent name");
        assert_eq!(preview.name, "V: The Complete Series");
        assert_eq!(preview.files.len(), 2);

        let item = manager
            .add(
                torrent_file.to_str().unwrap(),
                Some(custom_dir.to_string_lossy().into_owned()),
                true,
                None,
                None,
                false,
            )
            .await
            .expect("add should sanitize a drive-prefixed torrent name");
        assert_eq!(item.name, "V: The Complete Series");
        assert_eq!(
            Path::new(&item.output_folder),
            custom_dir.join("V_ The Complete Series")
        );
        assert!(Path::new(&item.output_folder).is_dir());
        manager.shutdown().await;
    }

    #[test]
    fn history_survives_restarts_and_records_recovery_after_failure() {
        let mut record = prefs::HistoryRecord {
            id: "torrent-abc".into(),
            kind: "torrent".into(),
            title: "file".into(),
            detail: "Saved".into(),
            bytes: 42,
            status: "completed".into(),
            destination: Some("folder".into()),
            duration_secs: 0.0,
            when: prefs::now_secs(),
        };
        let mut history = vec![record.clone()];
        assert!(already_recorded(&history, &record, 7));
        history[0].status = "failed".into();
        assert!(!already_recorded(&history, &record, 7));
        history[0] = record.clone();
        history[0].id = "torrent-7".into();
        assert!(already_recorded(&history, &record, 7));
        record.title = "another file".into();
        assert!(!already_recorded(&history, &record, 7));
    }

    #[test]
    fn same_path_normalizes_slashes_and_case_on_windows() {
        assert!(same_path(
            Path::new(r"C:\Users\Test\Downloads\"),
            Path::new("c:/users/test/downloads")
        ));
        assert!(!same_path(
            Path::new(r"C:\Users\Test\Downloads"),
            Path::new(r"C:\Users\Test\Videos")
        ));
    }

    #[test]
    fn resolve_torrent_destination_isolates_multifile_and_respects_conflict_policy() {
        let dir = tempfile::tempdir().unwrap();
        let rels = vec![PathBuf::from("README.txt"), PathBuf::from("data.bin")];
        let empty_active = HashSet::new();

        // Multi-file torrent always receives its own subfolder.
        let (dest, overwrite) = resolve_torrent_destination(
            dir.path(),
            "Album",
            true,
            &rels,
            &empty_active,
            prefs::ConflictPolicy::KeepBoth,
        )
        .unwrap();
        assert_eq!(dest, dir.path().join("Album"));
        assert!(!overwrite);

        // Pre-existing file inside Album causes KeepBoth to allocate "Album (1)".
        fs::create_dir_all(dir.path().join("Album")).unwrap();
        fs::write(dir.path().join("Album/README.txt"), b"existing").unwrap();
        let (dest, overwrite) = resolve_torrent_destination(
            dir.path(),
            "Album",
            true,
            &rels,
            &empty_active,
            prefs::ConflictPolicy::KeepBoth,
        )
        .unwrap();
        assert_eq!(dest, dir.path().join("Album (1)"));
        assert!(!overwrite);

        // Skip refuses to overwrite existing files.
        assert!(
            resolve_torrent_destination(
                dir.path(),
                "Album",
                true,
                &rels,
                &empty_active,
                prefs::ConflictPolicy::Skip,
            )
            .is_err()
        );

        // Replace allows overwriting an idle disk file, but refuses an active collision.
        let (dest, overwrite) = resolve_torrent_destination(
            dir.path(),
            "Album",
            true,
            &rels,
            &empty_active,
            prefs::ConflictPolicy::Replace,
        )
        .unwrap();
        assert_eq!(dest, dir.path().join("Album"));
        assert!(overwrite);

        let active = HashSet::from([normalize_path_key(&dir.path().join("Album/README.txt"))]);
        assert!(
            resolve_torrent_destination(
                dir.path(),
                "Album",
                true,
                &rels,
                &active,
                prefs::ConflictPolicy::Replace,
            )
            .is_err()
        );

        // Single-file collision under KeepBoth isolates into "<stem> (1)".
        fs::write(dir.path().join("movie.mkv"), b"existing").unwrap();
        let (dest, overwrite) = resolve_torrent_destination(
            dir.path(),
            "movie.mkv",
            false,
            &[PathBuf::from("movie.mkv")],
            &empty_active,
            prefs::ConflictPolicy::KeepBoth,
        )
        .unwrap();
        assert_eq!(dest, dir.path().join("movie (1)"));
        assert!(!overwrite);
    }

    #[tokio::test]
    async fn multifile_torrent_in_custom_folder_uses_subfolder_and_preserves_existing_files() {
        use librqbit::{CreateTorrentOptions, create_torrent, spawn_utils::BlockingSpawner};

        let root = tempfile::tempdir().unwrap();
        let session_dir = root.path().join("default");
        let custom_dir = root.path().join("custom");
        let source_dir = root.path().join("pack");
        fs::create_dir_all(&session_dir).unwrap();
        fs::create_dir_all(&custom_dir).unwrap();
        fs::create_dir_all(&source_dir).unwrap();
        fs::write(source_dir.join("a.txt"), b"hello-a").unwrap();
        fs::write(source_dir.join("b.txt"), b"hello-b").unwrap();
        fs::create_dir_all(source_dir.join("nested")).unwrap();
        fs::write(source_dir.join("nested").join("c.txt"), b"hello-c").unwrap();

        // Pre-existing unrelated file in custom_dir with the same filename.
        fs::write(custom_dir.join("a.txt"), b"keep-me").unwrap();

        let created = create_torrent(
            &source_dir,
            CreateTorrentOptions::default(),
            &BlockingSpawner::new(1),
        )
        .await
        .unwrap();
        let torrent_file = root.path().join("pack.torrent");
        fs::write(&torrent_file, created.as_bytes().unwrap()).unwrap();

        let opts = SessionOptions {
            dht: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            ..Default::default()
        };
        let session = Session::new_with_opts(session_dir.clone(), opts)
            .await
            .unwrap();
        let manager = TorrentManager::default();
        *manager.session.lock().await = Some(session);
        *manager.session_dir.lock().unwrap() = Some(session_dir);

        let item = manager
            .add(
                torrent_file.to_str().unwrap(),
                Some(custom_dir.to_string_lossy().into_owned()),
                true,
                None,
                None,
                false,
            )
            .await
            .unwrap();

        assert!(same_path(
            Path::new(&item.output_folder),
            &custom_dir.join("pack")
        ));
        assert_eq!(fs::read(custom_dir.join("a.txt")).unwrap(), b"keep-me");
        manager.shutdown().await;
    }
}
