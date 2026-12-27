use super::*;
use crate::downloads::checkpoint::ResumeState;
#[cfg(windows)]
use std::fs::{File, OpenOptions};

fn base_item(
    dir: &tempfile::TempDir,
    id: &str,
    status: DownloadStatus,
    media: Option<MediaOptions>,
) -> DownloadItem {
    DownloadItem {
        id: id.into(),
        url: "https://example.org/file".into(),
        filename: "file.bin".into(),
        directory: dir.path().to_string_lossy().into_owned(),
        dest_path: None,
        total_bytes: 10,
        downloaded_bytes: 0,
        speed_bps: 0,
        status,
        error: None,
        extracted_to: None,
        created_at: 1,
        merge: false,
        extract_zip: false,
        media,
    }
}

fn insert_task(manager: &DownloadManager, item: DownloadItem, recovery: Option<Recovery>) {
    manager
        .tasks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            item.id.clone(),
            DownloadTask {
                item,
                recovery,
                worker: Arc::default(),
                publishing: false,
                stop_tx: watch::channel(StopKind::Running).0,
                published: None,
            },
        );
}

async fn assert_unfinished_partials_cleaned(delete_file: bool) {
    let dir = tempfile::tempdir().unwrap();
    let item = base_item(&dir, "abc", DownloadStatus::Paused, None);
    let (part, state) = partial_paths(dir.path(), "abc");
    let (legacy_part, legacy_state) = legacy_partial_paths(dir.path(), "abc");
    fs::write(&part, b"modern partial").unwrap();
    fs::write(
        &state,
        serde_json::to_vec(&ResumeState {
            etag: Some("\"v1\"".into()),
            origin: None,
            verified_untagged: false,
            total: 10,
            chunk_size: CHUNK_SIZE,
            completed: vec![0],
        })
        .unwrap(),
    )
    .unwrap();
    fs::write(&legacy_part, b"legacy partial").unwrap();
    fs::write(&legacy_state, b"{}").unwrap();
    let keep = dir.path().join("keep.bin");
    fs::write(&keep, b"keep-me").unwrap();
    let other = dir.path().join(".siphon-other.part");
    fs::write(&other, b"other task").unwrap();

    let record = Recovery::create(dir.path(), &item).unwrap();
    let manager = DownloadManager::default();
    insert_task(&manager, item, Some(record));

    manager.remove("abc", delete_file).await.unwrap();
    assert!(manager.get("abc").is_none());
    for path in [&part, &state, &legacy_part, &legacy_state] {
        assert!(
            !path.exists(),
            "owned partial should be removed: {}",
            path.display()
        );
    }
    assert_eq!(fs::read(&keep).unwrap(), b"keep-me");
    assert_eq!(fs::read(&other).unwrap(), b"other task");
    assert!(!dir.path().join("abc.json").exists());
    assert!(!dir.path().join("abc.lock").exists());
}

#[tokio::test]
async fn remove_from_list_cleans_unfinished_partials_and_recovery() {
    assert_unfinished_partials_cleaned(false).await;
}

#[tokio::test]
async fn delete_files_cleans_unfinished_partials_and_recovery() {
    assert_unfinished_partials_cleaned(true).await;
}

#[tokio::test]
async fn failed_media_keeps_fragments_until_explicit_removal() {
    let dir = tempfile::tempdir().unwrap();
    let item = base_item(
        &dir,
        "abc",
        DownloadStatus::Failed,
        Some(MediaOptions::default()),
    );
    let staging = MediaOptions::staging_dir(&item);
    fs::create_dir(&staging).unwrap();
    let fragment = staging.join("video.part");
    fs::write(&fragment, b"resumable").unwrap();
    media::finish_staging(&item, item.status);
    assert_eq!(fs::read(&fragment).unwrap(), b"resumable");
    let manager = DownloadManager::default();
    insert_task(&manager, item, None);
    manager.remove("abc", false).await.unwrap();
    assert!(!staging.exists());
}

#[tokio::test]
async fn remove_from_list_cleans_media_staging_and_preserves_final_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let mut item = base_item(
        &dir,
        "abc",
        DownloadStatus::Paused,
        Some(MediaOptions::default()),
    );
    let final_file = dir.path().join("final.mp4");
    fs::write(&final_file, b"finished episode").unwrap();
    item.dest_path = Some(final_file.to_string_lossy().into_owned());
    let staging = MediaOptions::staging_dir(&item);
    let legacy_staging = MediaOptions::legacy_staging_dir(&item);
    fs::create_dir_all(&staging).unwrap();
    fs::create_dir_all(&legacy_staging).unwrap();
    fs::write(staging.join("episode.mp4.part"), b"partial").unwrap();
    fs::write(legacy_staging.join("old.part"), b"legacy").unwrap();
    let other = dir.path().join(".siphon-other.part");
    fs::write(&other, b"other task").unwrap();

    let manager = DownloadManager::default();
    insert_task(&manager, item, None);
    manager.remove("abc", false).await.unwrap();

    assert!(manager.get("abc").is_none());
    assert!(!staging.exists());
    assert!(!legacy_staging.exists());
    assert_eq!(fs::read(&final_file).unwrap(), b"finished episode");
    assert_eq!(fs::read(&other).unwrap(), b"other task");
}

#[tokio::test]
async fn delete_files_cleans_unfinished_media_staging_and_legacy_staging() {
    let dir = tempfile::tempdir().unwrap();
    let item = base_item(
        &dir,
        "abc",
        DownloadStatus::Downloading,
        Some(MediaOptions::default()),
    );
    let staging = MediaOptions::staging_dir(&item);
    let legacy_staging = MediaOptions::legacy_staging_dir(&item);
    fs::create_dir_all(&staging).unwrap();
    fs::create_dir_all(&legacy_staging).unwrap();
    fs::write(staging.join("episode.mp4.part"), b"partial").unwrap();
    fs::write(legacy_staging.join("old.part"), b"legacy").unwrap();

    let manager = DownloadManager::default();
    insert_task(&manager, item, None);
    manager.remove("abc", true).await.unwrap();

    assert!(manager.get("abc").is_none());
    assert!(!staging.exists());
    assert!(!legacy_staging.exists());
}

async fn assert_recovery_cleanup_error_is_reported(delete_file: bool) {
    let dir = tempfile::tempdir().unwrap();
    let item = base_item(&dir, "abc", DownloadStatus::Paused, None);
    let (part, state) = partial_paths(dir.path(), "abc");
    fs::write(&part, b"partial").unwrap();
    fs::write(&state, b"{}").unwrap();
    let record = Recovery::create(dir.path(), &item).unwrap();
    let record_path = record.path.clone();
    let manager = DownloadManager::default();
    insert_task(&manager, item, Some(record));

    // A directory cannot be removed as the recovery record file.
    fs::remove_file(&record_path).unwrap();
    fs::create_dir(&record_path).unwrap();

    let err = manager.remove("abc", delete_file).await.unwrap_err();
    assert!(err.contains("recovery"), "{err}");
    let task = manager
        .get("abc")
        .expect("task must remain when recovery cleanup fails");
    assert_eq!(task.status, DownloadStatus::Failed);
    assert_eq!(task.error.as_deref(), Some(err.as_str()));
    assert!(!part.exists());
    assert!(!state.exists());
    assert!(record_path.is_dir());

    fs::remove_dir(&record_path).unwrap();
    manager.remove("abc", delete_file).await.unwrap();
    assert!(manager.get("abc").is_none());
    assert!(!dir.path().join("abc.json").exists());
    assert!(!dir.path().join("abc.lock").exists());
}

#[tokio::test]
async fn remove_from_list_reports_recovery_cleanup_errors_and_keeps_task() {
    assert_recovery_cleanup_error_is_reported(false).await;
}

#[tokio::test]
async fn delete_files_reports_recovery_cleanup_errors_and_keeps_task() {
    assert_recovery_cleanup_error_is_reported(true).await;
}

#[cfg(windows)]
fn lock_exclusively(path: &Path) -> File {
    use std::os::windows::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
        .unwrap()
}

#[tokio::test]
async fn completed_output_can_have_a_partial_filename() {
    let dir = tempfile::tempdir().unwrap();
    let mut item = base_item(&dir, "abc", DownloadStatus::Completed, None);
    let (output, _) = partial_paths(dir.path(), "abc");
    fs::write(&output, b"finished").unwrap();
    item.dest_path = Some(output.to_string_lossy().into_owned());
    let manager = DownloadManager::default();
    insert_task(&manager, item, None);
    manager.remove("abc", false).await.unwrap();
    assert_eq!(fs::read(output).unwrap(), b"finished");
}

#[cfg(windows)]
#[tokio::test]
async fn locked_partial_file_blocks_both_removal_choices_and_keeps_task() {
    for delete_file in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let item = base_item(&dir, "abc", DownloadStatus::Paused, None);
        let (part, state) = partial_paths(dir.path(), "abc");
        let (legacy_part, legacy_state) = legacy_partial_paths(dir.path(), "abc");
        fs::write(&part, b"partial").unwrap();
        fs::write(&state, b"{}").unwrap();
        fs::write(&legacy_part, b"legacy partial").unwrap();
        fs::write(&legacy_state, b"{}").unwrap();
        let record = Recovery::create(dir.path(), &item).unwrap();
        let manager = DownloadManager::default();
        insert_task(&manager, item, Some(record));

        let lock = lock_exclusively(&part);
        let err = manager.remove("abc", delete_file).await.unwrap_err();
        assert!(err.contains("Could not remove"), "{err}");
        let task = manager
            .get("abc")
            .expect("task must remain when partial cleanup fails");
        assert_eq!(task.status, DownloadStatus::Failed);
        assert_eq!(task.error.as_deref(), Some(err.as_str()));
        assert!(part.exists());
        assert!(dir.path().join("abc.json").exists());

        drop(lock);
        manager.remove("abc", delete_file).await.unwrap();
        assert!(manager.get("abc").is_none());
        for path in [&part, &state, &legacy_part, &legacy_state] {
            assert!(!path.exists(), "{}", path.display());
        }
        assert!(!dir.path().join("abc.json").exists());
    }
}

#[cfg(windows)]
#[tokio::test]
async fn locked_media_staging_blocks_both_removal_choices_and_keeps_task() {
    for delete_file in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let item = base_item(
            &dir,
            "abc",
            DownloadStatus::Downloading,
            Some(MediaOptions::default()),
        );
        let staging = MediaOptions::staging_dir(&item);
        let legacy_staging = MediaOptions::legacy_staging_dir(&item);
        fs::create_dir_all(&staging).unwrap();
        fs::create_dir_all(&legacy_staging).unwrap();
        let in_use = staging.join("episode.mp4.part");
        fs::write(&in_use, b"partial").unwrap();
        fs::write(legacy_staging.join("old.part"), b"legacy").unwrap();
        let keep = dir.path().join("keep.bin");
        fs::write(&keep, b"keep-me").unwrap();
        let manager = DownloadManager::default();
        insert_task(&manager, item, None);

        let lock = lock_exclusively(&in_use);
        let err = manager.remove("abc", delete_file).await.unwrap_err();
        assert!(err.contains("Could not remove"), "{err}");
        let task = manager
            .get("abc")
            .expect("task must remain when staging cleanup fails");
        assert_eq!(task.status, DownloadStatus::Failed);
        assert_eq!(task.error.as_deref(), Some(err.as_str()));
        assert!(staging.exists());
        assert!(in_use.exists());

        drop(lock);
        manager.remove("abc", delete_file).await.unwrap();
        assert!(manager.get("abc").is_none());
        assert!(!staging.exists());
        assert!(!legacy_staging.exists());
        assert_eq!(fs::read(&keep).unwrap(), b"keep-me");
    }
}

#[tokio::test]
async fn pause_and_shutdown_preserve_resumable_partials_and_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let manager = DownloadManager::default();

    let paused_item = base_item(&dir, "abc", DownloadStatus::Downloading, None);
    let (part, state) = partial_paths(dir.path(), "abc");
    fs::write(&part, b"partial").unwrap();
    fs::write(&state, b"{}").unwrap();
    let record = Recovery::create(dir.path(), &paused_item).unwrap();
    insert_task(&manager, paused_item, Some(record));
    manager.pause("abc").unwrap();
    assert_eq!(manager.get("abc").unwrap().status, DownloadStatus::Paused);
    assert!(part.exists());
    assert!(state.exists());
    assert!(dir.path().join("abc.json").exists());

    let active_item = base_item(&dir, "def", DownloadStatus::Downloading, None);
    let (active_part, active_state) = partial_paths(dir.path(), "def");
    fs::write(&active_part, b"partial").unwrap();
    fs::write(&active_state, b"{}").unwrap();
    let record = Recovery::create(dir.path(), &active_item).unwrap();
    insert_task(&manager, active_item, Some(record));
    manager.shutdown().await;
    assert_eq!(manager.get("def").unwrap().status, DownloadStatus::Paused);
    assert!(active_part.exists());
    assert!(active_state.exists());
    assert!(dir.path().join("def.json").exists());
}
