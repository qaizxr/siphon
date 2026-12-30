mod files;
mod http;
mod media;

pub(crate) use files::{clean_component, publish_file};
#[cfg(windows)]
pub(crate) use media::process_group;
pub use media::{MediaOptions, PlaylistInfo, playlist_info};

use files::{
    OwnedFolder, extract_zip_archive_owned, filename_from_headers, normalize_url,
    remove_output_directory, sanitize_filename,
};
mod checkpoint;
use crate::events;
use crate::prefs;
use checkpoint::{check_probe_compatibility, has_valid_saved_chunks, verify_and_align_checkpoint};
use http::{
    active_adapter_ids, build_clients, build_route_clients, download_segmented_live,
    download_single, probe_download,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::sync::watch;
const CHUNK_SIZE: u64 = 2 * 1024 * 1024;
const MIN_MULTI_SIZE: u64 = 1024 * 1024;
const MAX_WORKERS: usize = 24;

pub(super) fn partial_paths(dir: &Path, id: &str) -> (PathBuf, PathBuf) {
    (
        dir.join(format!(".siphon-{id}.part")),
        dir.join(format!(".siphon-{id}.state.json")),
    )
}

pub(super) fn legacy_partial_paths(dir: &Path, id: &str) -> (PathBuf, PathBuf) {
    (
        dir.join(format!(".leach-{id}.part")),
        dir.join(format!(".leach-{id}.state.json")),
    )
}

/// Returns the active partial/state paths for `id`. New downloads use
/// `.siphon-{id}.*`, while existing `.leach-{id}.part` files from earlier
/// versions continue to be recognized and resumed in place.
pub(super) fn resolve_partial_paths(dir: &Path, id: &str) -> (PathBuf, PathBuf) {
    let (new_part, new_state) = partial_paths(dir, id);
    if matches!(new_part.try_exists(), Ok(true)) {
        return (new_part, new_state);
    }
    let (old_part, old_state) = legacy_partial_paths(dir, id);
    if matches!(old_part.try_exists(), Ok(true)) {
        return (old_part, old_state);
    }
    (new_part, new_state)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DownloadStatus {
    Queued,
    Downloading,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadItem {
    pub id: String,
    pub url: String,
    pub filename: String,
    pub directory: String,
    pub dest_path: Option<String>,
    pub total_bytes: u64,
    pub downloaded_bytes: u64,
    pub speed_bps: u64,
    pub status: DownloadStatus,
    pub error: Option<String>,
    pub extracted_to: Option<String>,
    pub created_at: u64,
    pub merge: bool,
    pub extract_zip: bool,
    pub media: Option<MediaOptions>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopKind {
    Running,
    Pause,
    Cancel,
    Remove,
}

impl DownloadStatus {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Downloading)
    }
}
mod recovery;
use recovery::Recovery;
#[cfg(test)]
mod remove_tests;
mod worker;
use worker::{StartMode, spawn_worker};
#[cfg(test)]
mod cleanup_tests;
#[cfg(test)]
mod output_identity_tests;
mod published;
#[cfg(test)]
mod shutdown_tests;
mod task;
struct PreparedUrlUpdate {
    item: DownloadItem,
    adapter_ids: Vec<String>,
    stop_rx: watch::Receiver<StopKind>,
}
struct DownloadTask {
    publishing: bool,
    recovery: Option<Recovery>,
    worker: Arc<tokio::sync::Mutex<()>>,
    item: DownloadItem,
    stop_tx: watch::Sender<StopKind>,
    published: Option<published::PublishedOutput>,
}

#[derive(Clone, Default)]
pub struct DownloadManager {
    tasks: Arc<Mutex<HashMap<String, DownloadTask>>>,
    owned_folders: Arc<Mutex<HashMap<String, Vec<OwnedFolder>>>>,
}

impl DownloadManager {
    fn record_owned_folder(&self, id: &str, folder: OwnedFolder) {
        let mut owned = self.owned_folders.lock().unwrap_or_else(|e| e.into_inner());
        let folders = owned.entry(id.to_owned()).or_default();
        if let Some(existing) = folders
            .iter_mut()
            .find(|existing| existing.root == folder.root)
        {
            existing.merge(folder);
        } else {
            folders.push(folder);
        }
    }

    fn owned_folder(&self, id: &str, root: &Path) -> Option<OwnedFolder> {
        self.owned_folders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .and_then(|folders| folders.iter().find(|folder| folder.root == root).cloned())
    }

    fn owned_folders_for(&self, id: &str) -> Vec<OwnedFolder> {
        self.owned_folders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
            .unwrap_or_default()
    }

    fn remove_owned_media_sidecars(&self, id: &str) -> Result<(), String> {
        for folder in self.owned_folders_for(id) {
            files::remove_owned_files(&folder)?;
        }
        Ok(())
    }

    fn remove_output(
        &self,
        id: &str,
        path: &Path,
        directory_output: bool,
        protected: &Path,
    ) -> Result<(), String> {
        if directory_output || path.is_dir() {
            let owned = self.owned_folder(id, path);
            remove_output_directory(path, owned.as_ref(), protected)
        } else {
            match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(err) => Err(format!("Could not delete {}: {err}", path.display())),
            }
        }
    }

    fn remove_single_output(
        &self,
        path: &Path,
        expected: Option<&published::PublishedOutput>,
    ) -> Result<(), String> {
        match published::check_published_output(path, expected) {
            Ok(false) => Ok(()),
            Ok(true) => match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(err) => Err(format!("Could not delete {}: {err}", path.display())),
            },
            Err(message) => Err(message),
        }
    }

    fn forget_owned_folders(&self, id: &str) {
        self.owned_folders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    #[cfg(test)]
    pub fn restore(root: &Path) -> Self {
        let manager = Self::default();
        manager.restore_from(root);
        manager
    }

    pub fn restore_from(&self, root: &Path) -> bool {
        let Ok(entries) = fs::read_dir(root) else {
            return false;
        };
        let mut restored = false;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Ok(recovery) = Recovery::lock(path.clone()) else {
                continue;
            };
            let Ok(file) = OpenOptions::new().read(true).write(true).open(&path) else {
                continue;
            };
            if file.try_lock().is_err() {
                continue;
            }
            let Ok(mut item) = serde_json::from_reader::<_, DownloadItem>(&file) else {
                continue;
            };
            if item.media.is_some()
                || item.id.is_empty()
                || !item.id.bytes().all(|b| b.is_ascii_hexdigit())
                || path.file_stem() != Some(item.id.as_ref())
            {
                continue;
            }
            drop(file);
            let dir = Path::new(&item.directory);
            let (new_part, new_state) = partial_paths(dir, &item.id);
            let (old_part, old_state) = legacy_partial_paths(dir, &item.id);
            if matches!(new_part.try_exists(), Ok(false))
                && matches!(old_part.try_exists(), Ok(false))
                && dir.is_dir()
            {
                let _ = fs::remove_file(new_state);
                let _ = fs::remove_file(old_state);
                recovery.forget();
                continue;
            }
            let (partial, state) = resolve_partial_paths(dir, &item.id);
            if let Some((saved_bytes, saved_total)) = checkpoint::saved_progress(&partial, &state) {
                item.downloaded_bytes = saved_bytes;
                if saved_total > 0 {
                    item.total_bytes = saved_total;
                }
            }
            item.status = DownloadStatus::Paused;
            item.speed_bps = 0;
            self.tasks.lock().unwrap_or_else(|e| e.into_inner()).insert(
                item.id.clone(),
                DownloadTask {
                    recovery: Some(recovery),
                    worker: Arc::default(),
                    publishing: false,
                    stop_tx: watch::channel(StopKind::Pause).0,
                    published: None,
                    item,
                },
            );
            restored = true;
        }
        restored
    }

    pub fn get(&self, id: &str) -> Option<DownloadItem> {
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .map(|task| task.item.clone())
    }

    pub fn list(&self) -> Vec<DownloadItem> {
        let mut items: Vec<DownloadItem> = self
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|task| task.item.clone())
            .collect();
        items.sort_by_key(|item| std::cmp::Reverse(item.created_at));
        items
    }

    pub fn add(
        &self,
        raw_url: &str,
        directory: Option<String>,
        extract_zip: bool,
        merge: bool,
        media: Option<MediaOptions>,
    ) -> Result<DownloadItem, String> {
        if let Some(options) = &media {
            options.validate()?;
        }
        let merge = merge && media.is_none();
        let extract_zip = extract_zip && media.is_none();
        let url = normalize_url(raw_url)?;
        let prefs = prefs::snapshot();
        let directory = directory
            .filter(|d| !d.trim().is_empty())
            .unwrap_or_else(|| prefs.download_dir.clone());
        fs::create_dir_all(&directory)
            .map_err(|e| format!("Cannot create download folder: {e}"))?;

        let id = format!("{:x}{:08x}", prefs::now_secs(), rand::random::<u32>());
        let item = DownloadItem {
            id: id.clone(),
            url,
            filename: "Resolving\u{2026}".to_string(),
            directory: directory.clone(),
            dest_path: None,
            total_bytes: 0,
            downloaded_bytes: 0,
            speed_bps: 0,
            status: DownloadStatus::Queued,
            error: None,
            extracted_to: None,
            created_at: prefs::now_secs(),
            media,
            merge,
            extract_zip,
        };
        let (stop_tx, stop_rx) = watch::channel(StopKind::Running);
        self.tasks.lock().unwrap_or_else(|e| e.into_inner()).insert(
            id.clone(),
            DownloadTask {
                recovery: None,
                worker: Arc::default(),
                publishing: false,
                published: None,
                item: item.clone(),
                stop_tx,
            },
        );
        spawn_worker(self.clone(), id, StartMode::New, stop_rx);
        Ok(item)
    }

    fn signal(&self, id: &str, kind: StopKind) -> Result<(), String> {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let task = tasks.get_mut(id).ok_or("Download not found")?;
        task.signal(kind);
        Ok(())
    }

    pub fn pause(&self, id: &str) -> Result<(), String> {
        self.signal(id, StopKind::Pause)
    }

    pub fn pause_all(&self) -> usize {
        let paused = self
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values_mut()
            .map(|task| usize::from(task.signal(StopKind::Pause)))
            .sum::<usize>();
        if paused > 0 {
            events::emit("downloads-updated", ());
        }
        paused
    }

    pub fn resume_all(&self) -> usize {
        let jobs: Vec<_> = self
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values_mut()
            .filter(|task| task.item.status == DownloadStatus::Paused)
            .map(|task| (task.item.id.clone(), task.queue()))
            .collect();
        let resumed = jobs.len();
        for (id, rx) in jobs {
            spawn_worker(self.clone(), id, StartMode::Resume, rx);
        }
        if resumed > 0 {
            events::emit("downloads-updated", ());
        }
        resumed
    }

    pub async fn sha256(&self, id: &str) -> Result<String, String> {
        let item = self
            .get(id)
            .ok_or_else(|| "Download not found".to_string())?;
        if item.status != DownloadStatus::Completed {
            return Err("This download has not finished yet".to_string());
        }
        let path = item
            .dest_path
            .ok_or_else(|| "Downloaded file path is unavailable".to_string())?;
        let target = PathBuf::from(&path);
        if !target.is_file() {
            return Err("Downloaded file no longer exists".to_string());
        }
        crate::async_rt::spawn_blocking(move || {
            use sha2::{Digest, Sha256};
            use std::io::Read;
            let mut file = File::open(&target).map_err(|e| format!("Could not open file: {e}"))?;
            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                let n = file
                    .read(&mut buf)
                    .map_err(|e| format!("Could not read file: {e}"))?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            let digest = hasher.finalize();
            Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
        })
        .await
        .map_err(|e| format!("Hash check failed: {e}"))?
    }

    pub fn cancel(&self, id: &str) -> Result<(), String> {
        self.signal(id, StopKind::Cancel)
    }

    pub async fn extract(&self, id: &str) -> Result<String, String> {
        let gate = self
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .map(|task| task.worker.clone())
            .ok_or("Download not found")?;
        let _guard = gate.lock().await;
        let archive = {
            let tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            let task = tasks.get(id).ok_or("Download not found")?;
            if task.item.status != DownloadStatus::Completed {
                return Err("This download has not finished yet".to_string());
            }
            if let Some(path) = &task.item.extracted_to
                && Path::new(path).is_dir()
            {
                return Ok(path.clone());
            }
            PathBuf::from(
                task.item
                    .dest_path
                    .as_ref()
                    .ok_or("This download has not finished yet")?,
            )
        };
        let extracted =
            crate::async_rt::spawn_blocking(move || extract_zip_archive_owned(&archive))
                .await
                .map_err(|e| e.to_string())??;
        let path = extracted.path.to_string_lossy().into_owned();
        self.record_owned_folder(id, extracted.owned);
        update_item(self, id, |item| {
            item.extracted_to = Some(path.clone());
            item.error = None;
        });
        Ok(path)
    }

    pub async fn remove(&self, id: &str, delete_file: bool) -> Result<(), String> {
        // Publication owns the destination until extraction and history have finished.
        let (gate, run) = {
            let tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            let task = tasks.get(id).ok_or("Download not found")?;
            if !task.publishing {
                task.stop_tx.send_replace(StopKind::Remove);
            }
            (task.worker.clone(), task.stop_tx.subscribe())
        };
        let _guard = gate.lock().await;
        let mut removed = {
            let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            let task = tasks.get(id).ok_or("Download not found")?;
            if !task.stop_tx.subscribe().same_channel(&run) {
                return Err("Download changed during removal".into());
            }
            tasks.remove(id).expect("Download task should exist after worker cleanup; this indicates a data race or bug")
        };
        // Hidden partials and staging directories are owned by the task and
        // cannot be resumed once it leaves the list, so discard them for both
        // removal choices. Visible output is only touched when explicitly
        // deleting files below.
        let cleanup = if removed.item.status == DownloadStatus::Completed {
            Ok(())
        } else {
            discard_owned_partials(&removed.item)
        };
        if let Err(message) = cleanup.and_then(|()| {
            if let Some(record) = &removed.recovery {
                record.clear()?;
            }
            Ok(())
        }) {
            if removed.item.status != DownloadStatus::Completed {
                removed.item.status = DownloadStatus::Failed;
                removed.item.speed_bps = 0;
            }
            removed.item.error = Some(message.clone());
            // The task stays in the list after a failed removal; clear the
            // Remove stop signal so subsequent operations (e.g. update_url)
            // are not rejected as if removal were still in progress.
            removed.stop_tx.send_replace(StopKind::Pause);
            self.tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id.to_owned(), removed);
            return Err(message);
        }
        if delete_file {
            let protected = PathBuf::from(&removed.item.directory);
            let playlist = removed
                .item
                .media
                .as_ref()
                .is_some_and(|options| options.playlist);
            let result = if removed.item.status == DownloadStatus::Completed {
                let mut result = Ok(());
                if let Some(dest) = removed.item.dest_path.clone() {
                    let path = PathBuf::from(&dest);
                    result = if playlist {
                        self.remove_output(id, &path, true, &protected)
                    } else {
                        self.remove_single_output(&path, removed.published.as_ref())
                    };
                }
                if result.is_ok()
                    && let Some(extracted) = removed.item.extracted_to.clone()
                {
                    result = self.remove_output(id, Path::new(&extracted), true, &protected);
                }
                result
            } else if removed.item.media.is_some()
                && let Some(dest) = removed.item.dest_path.clone()
            {
                let path = PathBuf::from(&dest);
                if playlist {
                    self.remove_output(id, &path, true, &protected)
                } else {
                    self.remove_single_output(&path, removed.published.as_ref())
                }
            } else {
                Ok(())
            };
            let mut result = result;
            if result.is_ok() && !playlist && removed.item.media.is_some() {
                result = self.remove_owned_media_sidecars(id);
            }
            if let Err(message) = result {
                if removed.item.status != DownloadStatus::Completed {
                    removed.item.status = DownloadStatus::Failed;
                    removed.item.speed_bps = 0;
                }
                removed.item.error = Some(message.clone());
                removed.stop_tx.send_replace(StopKind::Pause);
                self.tasks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id.to_owned(), removed);
                return Err(message);
            }
        }
        self.forget_owned_folders(id);
        Ok(())
    }

    pub fn resume(&self, id: &str) -> Result<DownloadItem, String> {
        let (item, rx) = {
            let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            let task = tasks.get_mut(id).ok_or("Download not found")?;
            if task.item.status.is_active() || task.item.status == DownloadStatus::Completed {
                return Ok(task.item.clone());
            }
            let rx = task.queue();
            (task.item.clone(), rx)
        };
        spawn_worker(self.clone(), id.to_owned(), StartMode::Resume, rx);
        Ok(item)
    }

    async fn prepare_url_update(
        &self,
        id: &str,
        raw_url: &str,
        custom_clients: Option<Vec<reqwest::Client>>,
    ) -> Result<PreparedUrlUpdate, String> {
        let new_url = normalize_url(raw_url)?;
        let (gate, snapshot, mut run) = {
            let tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            let task = tasks
                .get(id)
                .ok_or_else(|| "Download not found".to_string())?;
            if task.item.status == DownloadStatus::Completed {
                return Err("Cannot update the URL of a completed download".to_string());
            }
            (
                task.worker.clone(),
                task.item.clone(),
                task.stop_tx.subscribe(),
            )
        };

        let adapter_ids = if snapshot.merge && snapshot.media.is_none() {
            active_adapter_ids(&prefs::snapshot())
        } else {
            Vec::new()
        };

        let clients = if snapshot.media.is_none() {
            custom_clients.unwrap_or_else(|| build_clients(&adapter_ids, snapshot.merge))
        } else {
            Vec::new()
        };

        let dir = PathBuf::from(&snapshot.directory);
        let (temp_path, state_path) = resolve_partial_paths(&dir, id);

        // Probe first so a broken or mismatched URL does not interrupt an active download.
        let probe = if snapshot.media.is_none() {
            let probe = probe_download(&clients, &new_url).await?;
            check_probe_compatibility(&probe, &temp_path, &state_path, &snapshot)?;
            Some(probe)
        } else {
            None
        };

        // Signal any running worker to stop and wait until file handles & checkpoints flush.
        {
            let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            let task = tasks.get_mut(id).ok_or("Download not found")?;
            if run.has_changed().unwrap_or(true)
                || task.publishing
                || !task.stop_tx.subscribe().same_channel(&run)
                || task.item.status == DownloadStatus::Completed
                || current_stop(&run) == StopKind::Remove
            {
                return Err("Download changed while checking link".into());
            }
            task.signal(StopKind::Pause);
            run.mark_unchanged();
        }
        let _guard = gate.lock().await;
        let (current, record_path) = {
            let tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            let task = tasks
                .get(id)
                .ok_or_else(|| "Download not found".to_string())?;
            if task.item.status == DownloadStatus::Completed {
                return Err("Cannot update the URL of a completed download".to_string());
            }
            (
                task.item.clone(),
                task.recovery.as_ref().map(|r| r.path.clone()),
            )
        };

        let checkpoint = if let Some(probe) = probe {
            let verify_url = if probe.final_url.is_empty() {
                new_url.as_str()
            } else {
                probe.final_url.as_str()
            };
            match verify_and_align_checkpoint(
                &clients,
                verify_url,
                &probe,
                &temp_path,
                &state_path,
                &current,
            )
            .await
            {
                Ok(state) => state,
                Err(err) => {
                    let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(task) = tasks.get_mut(id)
                        && task.stop_tx.subscribe().same_channel(&run)
                        && task.item.status == current.status
                    {
                        task.item.error = Some(err.clone());
                    }
                    drop(tasks);
                    events::emit("downloads-updated", ());
                    return Err(err);
                }
            }
        } else {
            None
        };
        // Sync complete files outside the task map lock. Recheck the worker
        // before committing either rename so a stale probe cannot replace a newer URL.
        let record = if let Some(path) = record_path {
            let mut next = current.clone();
            next.url = new_url.clone();
            let bytes = serde_json::to_vec(&next).map_err(|e| e.to_string())?;
            Some(
                prefs::StagedWrite::new(&path, &bytes)
                    .map_err(|err| format!("Could not save replacement link: {err}"))?,
            )
        } else {
            None
        };
        let checkpoint = if let Some(state) = checkpoint {
            let bytes = serde_json::to_vec(&state).map_err(|e| e.to_string())?;
            Some(prefs::StagedWrite::new(&state_path, &bytes)?)
        } else {
            None
        };
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let task = tasks.get_mut(id).ok_or("Download not found")?;
        if run.has_changed().unwrap_or(true)
            || !task.stop_tx.subscribe().same_channel(&run)
            || current_stop(&run) == StopKind::Remove
            || task.item.status != current.status
            || task.item.status == DownloadStatus::Completed
        {
            return Err("Download changed while checking link".into());
        }
        let stop_rx = task.replace_url(new_url, record)?;
        if let Some(state) = checkpoint
            && let Err(err) = state.commit()
        {
            task.signal(StopKind::Pause);
            task.item.error = Some(err.clone());
            return Err(format!("Link saved but checkpoint update failed: {err}"));
        }
        Ok(PreparedUrlUpdate {
            item: task.item.clone(),
            adapter_ids,
            stop_rx,
        })
    }

    pub async fn update_url(&self, id: &str, raw_url: &str) -> Result<DownloadItem, String> {
        let prepared = self.prepare_url_update(id, raw_url, None).await?;
        let item = prepared.item.clone();
        spawn_worker(
            self.clone(),
            id.to_owned(),
            StartMode::Replacement(prepared.adapter_ids),
            prepared.stop_rx,
        );
        events::emit("downloads-updated", ());
        Ok(item)
    }

    /// Pauses active downloads and waits briefly for workers to flush
    /// checkpoints and close file handles before process exit.
    pub async fn shutdown(&self) {
        const SHUTDOWN_DEADLINE: std::time::Duration = std::time::Duration::from_secs(2);
        let gates: Vec<Arc<tokio::sync::Mutex<()>>> = {
            let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            let mut gates = Vec::new();
            for task in tasks.values_mut() {
                if task.item.status.is_active() || task.publishing {
                    task.signal(StopKind::Pause);
                    gates.push(task.worker.clone());
                }
            }
            gates
        };
        let wait_for_gates = futures_util::future::join_all(gates.iter().map(|gate| gate.lock()));
        let _ = tokio::time::timeout(SHUTDOWN_DEADLINE, wait_for_gates).await;
    }
}

fn remove_owned_file(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("Could not remove {}: {err}", path.display())),
    }
}

fn remove_owned_dir(path: &Path) -> Result<(), String> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("Could not remove {}: {err}", path.display())),
    }
}

fn discard_owned_partials(item: &DownloadItem) -> Result<(), String> {
    if item.media.is_none() {
        let dir = PathBuf::from(&item.directory);
        let (new_part, new_state) = partial_paths(&dir, &item.id);
        let (old_part, old_state) = legacy_partial_paths(&dir, &item.id);
        for path in [&new_part, &new_state, &old_part, &old_state] {
            remove_owned_file(path)?;
        }
    } else {
        let staging = MediaOptions::staging_dir(item);
        remove_owned_dir(&staging)?;
        let legacy_staging = MediaOptions::legacy_staging_dir(item);
        remove_owned_dir(&legacy_staging)?;
    }
    Ok(())
}

fn update_progress(
    manager: &DownloadManager,
    id: &str,
    rx: &watch::Receiver<StopKind>,
    f: impl FnOnce(&mut DownloadItem),
) {
    let mut tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(task) = tasks.get_mut(id)
        && task.stop_tx.subscribe().same_channel(rx)
    {
        f(&mut task.item);
        if !task.item.status.is_active() {
            task.item.speed_bps = 0;
        }
    }
}

fn update_item<F>(manager: &DownloadManager, id: &str, f: F) -> Option<DownloadItem>
where
    F: FnOnce(&mut DownloadItem),
{
    let mut tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
    let task = tasks.get_mut(id)?;
    f(&mut task.item);
    Some(task.item.clone())
}

fn current_stop(rx: &watch::Receiver<StopKind>) -> StopKind {
    *rx.borrow()
}

pub(crate) async fn wait_until<T>(mut rx: watch::Receiver<T>, done: impl Fn(&T) -> bool) {
    loop {
        if done(&rx.borrow()) {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

async fn wait_for_stop(rx: watch::Receiver<StopKind>) {
    wait_until(rx, |kind| *kind != StopKind::Running).await
}

/// Rolling byte-rate meter shared by the download and transfer loops.
pub(crate) struct SpeedMeter {
    last_tick: Instant,
    last_bytes: u64,
    speed: u64,
}

impl SpeedMeter {
    pub fn new(start_bytes: u64) -> Self {
        Self {
            last_tick: Instant::now(),
            last_bytes: start_bytes,
            speed: 0,
        }
    }

    /// Returns the new speed once at least `min_interval_secs` has elapsed
    /// since the last measurement, otherwise `None`.
    pub fn update(&mut self, bytes: u64, min_interval_secs: f64) -> Option<u64> {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f64();
        if dt < min_interval_secs || dt <= 0.0 {
            return None;
        }
        self.speed = (bytes.saturating_sub(self.last_bytes) as f64 / dt) as u64;
        self.last_bytes = bytes;
        self.last_tick = now;
        Some(self.speed)
    }

    pub fn speed(&self) -> u64 {
        self.speed
    }
}

fn apply_publish_result(
    item: &mut DownloadItem,
    final_path: &Path,
    fallback_filename: &str,
    total: u64,
    skipped: bool,
    extracted_to: Option<String>,
    note: Option<String>,
) {
    item.filename = final_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| fallback_filename.to_string());
    item.dest_path = if skipped {
        None
    } else {
        Some(final_path.to_string_lossy().to_string())
    };
    item.total_bytes = total;
    item.downloaded_bytes = total;
    item.speed_bps = 0;
    item.status = DownloadStatus::Completed;
    item.extracted_to = extracted_to;
    item.error = note;
}

#[cfg(test)]
mod remove_stop_reset_tests {
    use super::*;

    #[tokio::test]
    async fn failed_removal_resets_stop_signal_and_allows_url_update() {
        let dir = tempfile::tempdir().unwrap();
        let item = DownloadItem {
            id: "abc".into(),
            url: "https://example.org/file".into(),
            filename: "file.bin".into(),
            directory: dir.path().to_string_lossy().into_owned(),
            dest_path: None,
            total_bytes: 10,
            downloaded_bytes: 0,
            speed_bps: 0,
            status: DownloadStatus::Paused,
            error: None,
            extracted_to: None,
            created_at: 1,
            merge: false,
            extract_zip: false,
            media: Some(MediaOptions::default()),
        };
        let record = Recovery::create(dir.path(), &item).unwrap();
        let record_path = record.path.clone();
        let manager = DownloadManager::default();
        manager
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                item.id.clone(),
                DownloadTask {
                    item,
                    recovery: Some(record),
                    worker: Arc::default(),
                    publishing: false,
                    stop_tx: watch::channel(StopKind::Running).0,
                    published: None,
                },
            );

        // A directory cannot be removed as the recovery record file.
        fs::remove_file(&record_path).unwrap();
        fs::create_dir(&record_path).unwrap();

        let err = manager.remove("abc", false).await.unwrap_err();
        assert!(err.contains("recovery"), "{err}");
        let task = manager
            .get("abc")
            .expect("task should remain after failure");
        assert_eq!(task.status, DownloadStatus::Failed);

        fs::remove_dir(&record_path).unwrap();
        let updated = manager
            .prepare_url_update("abc", "https://example.org/other", None)
            .await
            .expect("URL update should work after a failed removal");
        assert_eq!(updated.item.url, "https://example.org/other");
        assert_eq!(updated.item.status, DownloadStatus::Queued);
    }
}
