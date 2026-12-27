use super::*;
#[derive(Serialize, Deserialize, Default)]
pub(super) struct ResumeState {
    pub(super) etag: Option<String>,
    #[serde(default)]
    pub(super) verified_untagged: bool,
    pub(super) total: u64,
    pub(super) chunk_size: u64,
    pub(super) completed: Vec<u64>,
}

pub(super) fn read_resume_state(path: &Path) -> Option<ResumeState> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice::<ResumeState>(&bytes).ok()
}

pub(super) fn write_resume_state(path: &Path, state: &ResumeState) -> Result<(), String> {
    let payload = serde_json::to_vec(state).map_err(|e| e.to_string())?;
    prefs::atomic_write_bytes(path, &payload)
}

pub(super) fn valid_completed_chunks(
    state: &ResumeState,
    temp_len: u64,
    total: u64,
    chunk_size: u64,
) -> HashSet<u64> {
    if chunk_size == 0 || state.total != total || state.chunk_size != chunk_size || temp_len > total
    {
        return HashSet::new();
    }
    let chunk_count = total.div_ceil(chunk_size);
    state
        .completed
        .iter()
        .copied()
        .filter(|index| {
            *index < chunk_count
                && *index * chunk_size + chunk_len(*index, total, chunk_size) <= temp_len
        })
        .collect()
}

fn snapshot(
    etag: Option<&str>,
    allow_untagged: bool,
    total: u64,
    chunks: &Mutex<HashSet<u64>>,
    saved_count: usize,
) -> Option<ResumeState> {
    let chunks = chunks.lock().unwrap_or_else(|e| e.into_inner());
    if chunks.len() == saved_count {
        return None;
    }
    Some(ResumeState {
        etag: etag.map(str::to_owned),
        verified_untagged: etag.is_none() && allow_untagged,
        total,
        chunk_size: CHUNK_SIZE,
        completed: chunks.iter().copied().collect(),
    })
}

#[cfg(test)]
pub(super) fn save_checkpoint(
    file: &File,
    path: &Path,
    etag: Option<&str>,
    allow_untagged: bool,
    total: u64,
    chunks: &Mutex<HashSet<u64>>,
    saved_count: &mut usize,
) {
    let Some(state) = snapshot(etag, allow_untagged, total, chunks, *saved_count) else {
        return;
    };
    let save = || -> std::io::Result<()> {
        // Only advertise ranges whose bytes have reached the filesystem.
        file.sync_data()?;
        write_resume_state(path, &state).map_err(std::io::Error::other)?;
        Ok(())
    };
    match save() {
        Ok(()) => *saved_count = state.completed.len(),
        Err(err) => log::warn!("Could not save download progress: {err}"),
    }
}

pub(super) async fn save_checkpoint_async(
    file: &Arc<File>,
    path: &Path,
    etag: Option<&str>,
    allow_untagged: bool,
    total: u64,
    chunks: &Mutex<HashSet<u64>>,
    saved_count: &mut usize,
) {
    let Some(state) = snapshot(etag, allow_untagged, total, chunks, *saved_count) else {
        return;
    };
    let count = state.completed.len();
    let file = file.clone();
    let path = path.to_path_buf();
    let result = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        file.sync_data()?;
        write_resume_state(&path, &state).map_err(std::io::Error::other)?;
        Ok(())
    })
    .await;
    match result {
        Ok(Ok(())) => *saved_count = count,
        Ok(Err(err)) => log::warn!("Could not save download progress: {err}"),
        Err(err) => log::warn!("Could not save download progress: {err}"),
    }
}

pub(super) fn chunk_len(index: u64, total: u64, chunk_size: u64) -> u64 {
    let start = index * chunk_size;
    total.saturating_sub(start).min(chunk_size)
}

struct SavedChunks {
    state: ResumeState,
    completed: HashSet<u64>,
}

fn load(temp_path: &Path, state_path: &Path, chunk_size: u64) -> Option<SavedChunks> {
    let len = fs::metadata(temp_path).ok()?.len();
    let state = read_resume_state(state_path)?;
    let completed = valid_completed_chunks(&state, len, state.total, chunk_size);
    (!completed.is_empty()).then_some(SavedChunks { state, completed })
}

pub(super) fn has_valid_saved_chunks(temp_path: &Path, state_path: &Path, chunk_size: u64) -> bool {
    load(temp_path, state_path, chunk_size).is_some()
}

pub(super) fn saved_progress(temp_path: &Path, state_path: &Path) -> Option<(u64, u64)> {
    let SavedChunks { state, completed } = load(temp_path, state_path, CHUNK_SIZE)?;
    let bytes = completed
        .iter()
        .map(|index| chunk_len(*index, state.total, state.chunk_size))
        .sum();
    Some((bytes, state.total))
}

pub(super) fn check_probe_compatibility(
    probe: &http::Probe,
    temp_path: &Path,
    state_path: &Path,
    item: &DownloadItem,
) -> Result<(), String> {
    compatible_chunks(probe, temp_path, state_path, item).map(drop)
}

fn compatible_chunks(
    probe: &http::Probe,
    temp_path: &Path,
    state_path: &Path,
    item: &DownloadItem,
) -> Result<Option<SavedChunks>, String> {
    let saved = load(temp_path, state_path, CHUNK_SIZE);
    if saved.is_some() && !probe.supports_ranges {
        return Err("The new link does not support resuming. Existing progress was kept.".into());
    }
    let expected = match &saved {
        Some(chunks) => chunks.state.total,
        None if item.downloaded_bytes > 0 && probe.total > 0 => item.total_bytes,
        None => 0,
    };
    if expected > 0 && probe.total != expected {
        return Err(format!(
            "The new link has a different file size ({} vs {}). Existing progress was kept.",
            format_bytes(probe.total),
            format_bytes(expected)
        ));
    }
    Ok(saved)
}

pub(super) async fn verify_and_align_checkpoint(
    clients: &[reqwest::Client],
    new_url: &str,
    probe: &http::Probe,
    temp_path: &Path,
    state_path: &Path,
    item: &DownloadItem,
) -> Result<Option<ResumeState>, String> {
    let Some(SavedChunks { state, completed }) =
        compatible_chunks(probe, temp_path, state_path, item)?
    else {
        return Ok(None);
    };

    // Always verify every reused chunk byte against the replacement URL:
    // strong ETags are only unique per origin and can collide across hosts,
    // so sampled bytes could match even when other content changed.
    if !http::verify_reused_chunks(
        clients,
        new_url,
        temp_path,
        probe.etag.as_deref(),
        state.total,
        state.chunk_size,
        &completed,
    )
    .await?
    {
        return Err("The new link serves different content than what was already downloaded. Existing progress was kept.".into());
    }

    if probe.etag.is_some() && state.etag == probe.etag {
        return Ok(None);
    }

    Ok(Some(ResumeState {
        etag: probe.etag.clone(),
        verified_untagged: probe.etag.is_none(),
        ..state
    }))
}

use crate::format::format_bytes;

pub(super) enum ReusableChunks {
    None,
    Reuse {
        completed: HashSet<u64>,
        allow_untagged: bool,
    },
    VerifyAll(HashSet<u64>),
}

pub(super) fn reusable_chunks(
    temp_path: &Path,
    state_path: &Path,
    etag: Option<&str>,
    total: u64,
) -> ReusableChunks {
    let Some(SavedChunks { state, completed }) = load(temp_path, state_path, CHUNK_SIZE) else {
        return ReusableChunks::None;
    };
    if total != state.total {
        return ReusableChunks::None;
    }
    if etag.is_some() && etag == state.etag.as_deref() {
        return ReusableChunks::Reuse {
            completed,
            allow_untagged: false,
        };
    }
    // A missing or changed validator cannot establish continuity. Verify every
    // saved chunk against the source before reusing any range; sampled head/tail
    // checks can miss same-size changes in unsampled bytes.
    ReusableChunks::VerifyAll(completed)
}
