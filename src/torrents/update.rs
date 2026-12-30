use super::*;
use sha2::{Digest, Sha256};

fn is_magnet_link(source: &str) -> bool {
    source
        .as_bytes()
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"magnet:"))
}

fn merge_trackers(existing: &[String], incoming: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut merged = Vec::new();
    for tracker in incoming.into_iter().chain(existing.iter().cloned()) {
        let trimmed = tracker.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.to_string()) {
            merged.push(trimmed.to_string());
        }
    }
    merged
}

impl TorrentManager {
    pub async fn update_link(&self, id: usize, hash: &str, source: &str) -> Result<(), String> {
        let (session, original) = self.find_handle(id).await?;
        if original.info_hash().as_string() != hash {
            return Err("The torrent changed. Reopen Update link.".into());
        }
        let result = self.replace_source(&session, original, source.trim()).await;
        events::emit("torrents-updated", ());
        result
    }

    async fn replace_source(
        &self,
        session: &Arc<Session>,
        original: Arc<librqbit::ManagedTorrent>,
        source: &str,
    ) -> Result<(), String> {
        let id = original.id();
        let hash = original.info_hash();
        let (old_bytes, old_info_bytes) = original
            .with_metadata(|m| (m.torrent_bytes.clone(), m.info_bytes.clone()))
            .map_err(|_| "Wait for torrent metadata before updating the link.")?;
        original
            .with_metadata(|m| validated_torrent_file_paths(&m.info))
            .map_err(|_| "Wait for torrent metadata before updating the link.")??;
        let mismatch = "This link is for a different torrent. The info hash must match.";
        // A magnet already identifies the content. Reuse the resolved metadata
        // instead of waiting for a peer to send the same metadata again.
        let is_magnet = is_magnet_link(source);
        let (bytes, trackers) = if is_magnet {
            let magnet = librqbit::Magnet::parse(source).map_err(|_| "Invalid magnet link.")?;
            let id20 = magnet.as_id20();
            let id32 = magnet.as_id32();
            let has_hash = id20.is_some() || id32.is_some();
            let v1_ok = id20.is_none_or(|v1| v1 == hash);
            let v2_ok = id32.is_none_or(|v2| {
                let digest = Sha256::digest(&old_info_bytes);
                digest.as_slice() == v2.0.as_slice()
            });
            if !has_hash || !v1_ok || !v2_ok {
                return Err(mismatch.into());
            }
            (old_bytes.clone(), magnet.trackers)
        } else {
            let input = source_to_add_torrent(source)?;
            let preview = tokio::time::timeout(
                METADATA_TIMEOUT,
                session.add_torrent(
                    input,
                    Some(AddTorrentOptions {
                        list_only: true,
                        ..Default::default()
                    }),
                ),
            )
            .await
            .map_err(|_| "Timed out reading replacement torrent.".to_string())?
            .map_err(|e| format!("Could not read replacement torrent: {e:#}"))?;
            let AddTorrentResponse::ListOnly(list) = preview else {
                return Err("Could not verify the replacement torrent.".into());
            };
            validated_torrent_file_paths(&list.info)?;
            if list.info_hash != hash {
                return Err(mismatch.into());
            }
            (list.torrent_bytes, Vec::new())
        };

        let _mutation = self.mutation.lock().await;
        if !self
            .session
            .lock()
            .await
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, session))
        {
            return Err("The torrent changed while checking the link.".into());
        }
        if !session
            .get(TorrentIdOrHash::Hash(hash))
            .is_some_and(|h| Arc::ptr_eq(&h, &original))
        {
            return Err("The torrent changed while checking the link.".into());
        }
        if original.stats().finished {
            return Err("This torrent has already finished.".into());
        }
        let folder = original.output_folder().to_string_lossy().into_owned();
        let selection = original.only_files();
        let old_trackers: Vec<String> = original
            .shared()
            .trackers
            .iter()
            .map(ToString::to_string)
            .collect();
        // For replacement .torrent files, let the new .torrent's trackers cleanly
        // replace the old ones (essential for rotated private-tracker passkeys).
        let replacement_trackers = is_magnet.then(|| merge_trackers(&old_trackers, trackers));
        let paused = original.is_paused();
        let options = |trackers: Option<Vec<String>>| AddTorrentOptions {
            preferred_id: Some(id),
            output_folder: Some(folder.clone()),
            only_files: selection.clone(),
            overwrite: true,
            paused,
            trackers,
            ..Default::default()
        };
        // librqbit ignores new trackers on duplicate adds. Replace the session
        // registration only, keeping all files so the engine can check pieces.
        self.stop_sequential_task(id);
        session
            .delete(TorrentIdOrHash::Hash(hash), false)
            .await
            .map_err(|e| format!("Could not detach torrent: {e:#}"))?;
        drop(original);
        let result = session
            .add_torrent(
                AddTorrent::from_bytes(bytes),
                Some(options(replacement_trackers)),
            )
            .await;
        let (handle, error) = match result {
            Ok(AddTorrentResponse::Added(_, h)) => (h, None),
            other => {
                let reason = other
                    .err()
                    .map(|e| format!("{e:#}"))
                    .unwrap_or_else(|| "Torrent already exists".into());
                let restored = session
                    .add_torrent(
                        AddTorrent::from_bytes(old_bytes),
                        Some(options(Some(old_trackers))),
                    )
                    .await
                    .ok()
                    .and_then(AddTorrentResponse::into_handle)
                    .filter(|h| h.id() == id && h.info_hash() == hash);
                let Some(restored) = restored else {
                    self.sequential_ids
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id);
                    self.recorded
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id);
                    return Err(format!(
                        "Update failed ({reason}). Re-add the original torrent in {folder} to recover the files."
                    ));
                };
                (
                    restored,
                    Some(format!(
                        "Update failed: {reason}. Original torrent restored."
                    )),
                )
            }
        };
        if !handle.is_paused()
            && self
                .sequential_ids
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&id)
        {
            self.start_sequential_task(id, handle);
        }
        error.map_or(Ok(()), Err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use librqbit::{CreateTorrentOptions, create_torrent, spawn_utils::BlockingSpawner};

    async fn make_torrent(dir: &Path, name: &str, content: &[u8]) -> (std::path::PathBuf, String) {
        let source = dir.join(name);
        fs::write(&source, content).unwrap();
        let torrent = create_torrent(
            &source,
            CreateTorrentOptions::default(),
            &BlockingSpawner::new(1),
        )
        .await
        .unwrap();
        let hash = torrent.info_hash().as_string();
        let torrent_path = dir.join(format!("{name}.torrent"));
        fs::write(&torrent_path, torrent.as_bytes().unwrap()).unwrap();
        (torrent_path, hash)
    }

    #[tokio::test]
    async fn update_link_requires_matching_hash_and_reuses_torrent_id() {
        let dir = tempfile::tempdir().unwrap();
        let downloads = dir.path().join("downloads");
        fs::create_dir_all(&downloads).unwrap();
        let (original_torrent, hash) = make_torrent(dir.path(), "original.bin", b"payload").await;
        let (other_torrent, other_hash) =
            make_torrent(dir.path(), "other.bin", b"other-payload").await;

        let opts = SessionOptions {
            dht: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            ..Default::default()
        };
        let session = Session::new_with_opts(downloads.clone(), opts)
            .await
            .unwrap();

        let original = session
            .add_torrent(
                AddTorrent::from_bytes(fs::read(&original_torrent).unwrap()),
                Some(AddTorrentOptions {
                    output_folder: Some(downloads.to_string_lossy().into_owned()),
                    overwrite: true,
                    paused: true,
                    ..Default::default()
                }),
            )
            .await
            .unwrap()
            .into_handle()
            .unwrap();
        let id = original.id();
        let manager = TorrentManager::default();
        *manager.session.lock().await = Some(session.clone());

        let err = manager
            .replace_source(&session, original.clone(), other_torrent.to_str().unwrap())
            .await
            .unwrap_err();
        assert!(err.contains("info hash must match"), "{err}");

        let magnet = format!("magnet:?xt=urn:btih:{other_hash}");
        let err = manager
            .replace_source(&session, original.clone(), &magnet)
            .await
            .unwrap_err();
        assert!(err.contains("info hash must match"), "{err}");

        let kept = session.get(TorrentIdOrHash::Id(id)).unwrap();
        assert_eq!(kept.info_hash().as_string(), hash);

        manager
            .replace_source(&session, original, original_torrent.to_str().unwrap())
            .await
            .unwrap();
        let replaced = session.get(TorrentIdOrHash::Id(id)).unwrap();
        assert_eq!(replaced.info_hash().as_string(), hash);
    }
}
