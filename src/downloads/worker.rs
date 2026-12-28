use super::*;
pub(super) enum StartMode {
    New,
    Resume,
    Replacement(Vec<String>),
}
pub(super) fn spawn_worker(
    manager: DownloadManager,
    id: String,
    mode: StartMode,
    stop_rx: watch::Receiver<StopKind>,
) {
    crate::async_rt::spawn(async move {
        // A resumed worker must wait for the previous file handles to close.
        let gate = manager
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .map(|task| task.worker.clone());
        let Some(gate) = gate else { return };
        let _guard = gate.lock().await;

        // Check capacity and reserve the slot in the same critical section.
        let item = loop {
            let limit = prefs::snapshot().max_concurrent_downloads;
            {
                let mut tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
                let Some(task) = tasks.get(&id) else {
                    return;
                };
                if !task.owns(&stop_rx) {
                    return;
                }
                if limit == 0
                    || tasks
                        .values()
                        .filter(|t| t.item.status == DownloadStatus::Downloading)
                        .count()
                        < limit
                {
                    let task = tasks.get_mut(&id).unwrap();
                    task.item.status = DownloadStatus::Downloading;
                    task.item.speed_bps = 0;
                    break task.item.clone();
                }
            }
            tokio::select! {
                _ = wait_for_stop(stop_rx.clone()) => return,
                _ = tokio::time::sleep(std::time::Duration::from_millis(300)) => {}
            }
        };
        events::emit("downloads-updated", ());
        if item.media.is_some() {
            media::run(&manager, &item, stop_rx).await;
            events::emit("downloads-updated", ());
            return;
        }
        let started = Instant::now();
        let result = run_download(&manager, &item, mode, stop_rx.clone()).await;
        if let Err(err) = result {
            let filename = {
                let mut tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
                let Some(task) = tasks.get_mut(&id) else {
                    return;
                };
                if !task.owns(&stop_rx) {
                    return;
                }
                task.publishing = false;
                task.item.status = DownloadStatus::Failed;
                task.item.error = Some(err);
                task.item.speed_bps = 0;
                task.item.filename.clone()
            };
            prefs::add_history(prefs::HistoryRecord {
                id: format!("download-{id}"),
                kind: "download".into(),
                title: filename,
                detail: "Download failed".into(),
                bytes: 0,
                status: "failed".into(),
                destination: None,
                duration_secs: started.elapsed().as_secs_f64(),
                when: prefs::now_secs(),
            });
        }
        events::emit("downloads-updated", ());
    });
}

async fn run_download(
    manager: &DownloadManager,
    item: &DownloadItem,
    mode: StartMode,
    mut stop_rx: watch::Receiver<StopKind>,
) -> Result<(), String> {
    let id = item.id.as_str();
    let directory = item.directory.as_str();
    let merge = item.merge;
    let extract_zip = item.extract_zip;
    let preserve_filename = !matches!(mode, StartMode::New);
    let adapter_ids = match mode {
        StartMode::Replacement(ids) => ids,
        _ if merge => active_adapter_ids(&prefs::snapshot()),
        _ => Vec::new(),
    };
    let started = Instant::now();
    let dir = PathBuf::from(directory);
    fs::create_dir_all(&dir).map_err(|e| format!("Cannot create download folder: {e}"))?;
    let (temp_path, state_path) = resolve_partial_paths(&dir, id);

    let url = &item.url;
    let route_clients = build_route_clients(&adapter_ids, merge);
    let clients: Vec<reqwest::Client> = route_clients.iter().map(|r| r.client.clone()).collect();
    let probe_result = tokio::select! {
        _ = wait_for_stop(stop_rx.clone()) => return Ok(()),
        result = probe_download(&clients, url) => result,
    };
    let probe = probe_result?;
    if current_stop(&stop_rx) != StopKind::Running {
        return Ok(());
    }
    let resolved_name = sanitize_filename(&probe.filename);
    let (filename, recovery_preview) = {
        let mut tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(task) = tasks.get_mut(id) else {
            return Ok(());
        };
        if !task.owns(&stop_rx) {
            return Ok(());
        }
        let keep_existing = preserve_filename
            && !task.item.filename.is_empty()
            && task.item.filename != "Resolving\u{2026}";
        if !keep_existing {
            task.item.filename = resolved_name.clone();
        }
        let chosen_name = task.item.filename.clone();
        task.item.total_bytes = probe.total;
        let preview = if task.recovery.is_none() {
            Some(task.item.clone())
        } else {
            None
        };
        (chosen_name, preview)
    };
    events::emit("downloads-updated", ());
    if let Some(preview) = recovery_preview {
        // Recovery creation fsyncs; keep the tasks lock free while it runs.
        let recovery = Recovery::create(&prefs::storage_dir().join("pending"), &preview)?;
        let mut tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(task) = tasks.get_mut(id) else {
            drop(tasks);
            recovery.forget();
            return Ok(());
        };
        if current_stop(&stop_rx) != StopKind::Running
            || !task.stop_tx.subscribe().same_channel(&stop_rx)
        {
            drop(tasks);
            recovery.forget();
            return Ok(());
        }
        if task.recovery.is_none() {
            task.recovery = Some(recovery);
        } else {
            drop(tasks);
            recovery.forget();
        }
    }

    let download_url = if probe.final_url.is_empty() {
        url.as_str()
    } else {
        probe.final_url.as_str()
    };
    let mut replacement = None;
    let result = if probe.can_segment() {
        download_segmented_live(
            manager,
            id,
            &route_clients,
            merge,
            download_url,
            &temp_path,
            &state_path,
            probe.etag.as_deref(),
            probe.total,
            &mut stop_rx,
        )
        .await
    } else {
        let saved = has_valid_saved_chunks(&temp_path, &state_path, CHUNK_SIZE);
        if saved && !probe.supports_ranges {
            return Err(
                "The server does not support resuming this download. Existing partial progress was kept."
                    .to_string(),
            );
        }
        if saved {
            // Keep the checkpoint intact until the unvalidated source has been
            // fetched in one response and successfully published.
            replacement = Some(
                tempfile::NamedTempFile::new_in(&dir)
                    .map_err(|e| e.to_string())?
                    .into_temp_path(),
            );
        } else {
            let (_, new_state) = partial_paths(&dir, id);
            let (_, old_state) = legacy_partial_paths(&dir, id);
            let _ = fs::remove_file(&new_state);
            let _ = fs::remove_file(&old_state);
        }
        download_single(
            manager,
            id,
            &clients,
            download_url,
            replacement.as_deref().unwrap_or(&temp_path),
            probe.total,
            &mut stop_rx,
        )
        .await
    };

    result?;
    if current_stop(&stop_rx) != StopKind::Running {
        return Ok(());
    }

    let total = fs::metadata(replacement.as_deref().unwrap_or(&temp_path))
        .map_err(|e| e.to_string())?
        .len();
    {
        let mut tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
        if !tasks
            .get_mut(id)
            .is_some_and(|task| task.begin_publish(&stop_rx))
        {
            return Ok(());
        }
    }
    let (new_part, new_state) = partial_paths(&dir, id);
    let (old_part, old_state) = legacy_partial_paths(&dir, id);
    let published_is_legacy = temp_path == old_part;
    // Publish the verified partial file under its final name.
    let policy = prefs::snapshot().conflict_policy;
    let replacing_saved = replacement.is_some();
    let partial = if let Some(path) = replacement {
        path
    } else {
        let mut path = tempfile::TempPath::try_from_path(&temp_path).map_err(|e| e.to_string())?;
        // A failed rename must leave the resumable file intact.
        path.disable_cleanup(true);
        path
    };
    let (final_path, skipped) = publish_file(partial, &dir.join(&filename), policy)
        .map_err(|e| format!("Could not finalize download: {e}"))?;
    let published = if skipped {
        None
    } else {
        published::record_published_output(&final_path)
    };
    let _ = fs::remove_file(&state_path);
    let _ = fs::remove_file(&new_state);
    let _ = fs::remove_file(&old_state);
    if replacing_saved && temp_path != final_path {
        let _ = fs::remove_file(&temp_path);
    }
    if !published_is_legacy {
        let _ = fs::remove_file(&old_part);
    } else if new_part != old_part {
        let _ = fs::remove_file(&new_part);
    }

    if let Some(record) = manager
        .tasks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(id)
        .and_then(|t| t.recovery.take())
    {
        record.forget();
    }
    let mut extracted_to: Option<String> = None;
    let mut note: Option<String> = if skipped {
        Some("Skipped \u{2014} file already exists".to_string())
    } else {
        None
    };
    if extract_zip && !skipped {
        let is_zip = final_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("zip"))
            .unwrap_or(false);
        if is_zip {
            let archive = final_path.clone();
            match crate::async_rt::spawn_blocking(move || extract_zip_archive_owned(&archive)).await
            {
                Ok(Ok(extracted)) => {
                    manager.record_owned_folder(id, extracted.owned);
                    extracted_to = Some(extracted.path.to_string_lossy().to_string());
                }
                Ok(Err(err)) => note = Some(format!("Downloaded, but extraction failed: {err}")),
                Err(err) => note = Some(format!("Downloaded, but extraction failed: {err}")),
            }
        }
    }

    let final_string = final_path.to_string_lossy().to_string();
    {
        let mut tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(task) = tasks.get_mut(id) else {
            return Ok(());
        };
        if !task.owns(&stop_rx) {
            return Ok(());
        }
        task.publishing = false;
        task.published = published;
        apply_publish_result(
            &mut task.item,
            &final_path,
            &filename,
            total,
            skipped,
            extracted_to,
            note,
        );
    }
    prefs::add_history(prefs::HistoryRecord {
        id: format!("download-{id}"),
        kind: "download".into(),
        title: final_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or(filename),
        detail: if skipped {
            "Skipped \u{2014} file already exists".to_string()
        } else {
            format!("Saved to {}", directory)
        },
        bytes: total,
        status: "completed".into(),
        destination: (!skipped).then_some(final_string),
        duration_secs: started.elapsed().as_secs_f64(),
        when: prefs::now_secs(),
    });
    events::emit("downloads-updated", ());
    Ok(())
}
