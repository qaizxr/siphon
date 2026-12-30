use super::*;
use crate::downloads::files::tests::write_test_zip;

fn base_task(dir: &tempfile::TempDir) -> DownloadItem {
    DownloadItem {
        id: "abc".into(),
        url: "https://example.org/file".into(),
        directory: dir.path().to_string_lossy().into_owned(),
        filename: "file".into(),
        dest_path: None,
        total_bytes: 1,
        downloaded_bytes: 1,
        speed_bps: 0,
        status: DownloadStatus::Completed,
        error: None,
        extracted_to: None,
        created_at: 1,
        merge: false,
        extract_zip: false,
        media: None,
    }
}

fn extracted_task(dir: &tempfile::TempDir, archive: &Path) -> DownloadItem {
    let mut item = base_task(dir);
    item.url = "https://example.org/release.zip".into();
    item.filename = "release.zip".into();
    item.dest_path = Some(archive.to_string_lossy().into_owned());
    item.extract_zip = true;
    item
}

fn insert_task(manager: &DownloadManager, item: DownloadItem) {
    let playlist = item.media.as_ref().is_some_and(|options| options.playlist);
    let tracks_single_output =
        !playlist && (item.status == DownloadStatus::Completed || item.media.is_some());
    let published = tracks_single_output
        .then_some(item.dest_path.as_deref())
        .flatten()
        .and_then(|path| published::PublishedOutput::capture(Path::new(path)).ok());
    manager
        .tasks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            item.id.clone(),
            DownloadTask {
                item,
                recovery: None,
                worker: Arc::default(),
                publishing: false,
                published,
                stop_tx: watch::channel(StopKind::Running).0,
            },
        );
}

fn playlist_task(
    dir: &tempfile::TempDir,
    playlist_dir: &Path,
    status: DownloadStatus,
) -> DownloadItem {
    let mut item = base_task(dir);
    item.filename = playlist_dir
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    item.dest_path = Some(playlist_dir.to_string_lossy().into_owned());
    item.status = status;
    item.media = Some(MediaOptions::new("mp4", "best").playlist(true));
    item
}

fn register_playlist_ownership(manager: &DownloadManager, id: &str, root: &Path, files: &[&Path]) {
    let produced: Vec<String> = files
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let owned = media::playlist_owned_folder(root, &produced)
        .expect("playlist outputs should produce an ownership manifest");
    manager.record_owned_folder(id, owned);
}

// Focused regression: deleting a download used to recursively delete the whole
// extracted folder, including unrelated files the user added afterwards.
#[tokio::test]
async fn removing_extracted_folder_keeps_unrelated_file() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("release.zip");
    write_test_zip(&archive, &["folder/file.txt"]);
    let manager = DownloadManager::default();
    insert_task(&manager, extracted_task(&dir, &archive));
    let extracted = PathBuf::from(manager.extract("abc").await.unwrap());
    assert!(extracted.join("folder/file.txt").is_file());

    let unrelated = extracted.join("user-notes.txt");
    fs::write(&unrelated, b"keep me").unwrap();

    let error = manager.remove("abc", true).await.unwrap_err();
    assert!(error.contains("retained"), "{error}");
    assert!(error.contains("user-notes.txt"), "{error}");
    assert!(
        !archive.exists(),
        "single-file deletion should still happen"
    );
    assert!(
        !extracted.join("folder/file.txt").exists(),
        "owned extracted file should be removed"
    );
    assert!(unrelated.is_file(), "unrelated file was deleted");
    assert_eq!(fs::read(&unrelated).unwrap(), b"keep me");
    assert!(extracted.is_dir(), "non-empty extracted folder was removed");
    let item = manager
        .get("abc")
        .expect("task should remain after retention");
    assert!(
        item.error
            .as_deref()
            .is_some_and(|error| error.contains("user-notes.txt")),
        "{:?}",
        item.error
    );

    fs::remove_file(&unrelated).unwrap();
    manager.remove("abc", true).await.unwrap();
    assert!(!extracted.exists());
    assert!(manager.get("abc").is_none());
}

#[tokio::test]
async fn removing_extracted_folder_preserves_replaced_file() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("release.zip");
    write_test_zip(&archive, &["folder/owned.txt", "folder/other.txt"]);
    let manager = DownloadManager::default();
    insert_task(&manager, extracted_task(&dir, &archive));
    let extracted = PathBuf::from(manager.extract("abc").await.unwrap());
    let replaced = extracted.join("folder/owned.txt");
    // Same size as the extracted "data" contents to prove content is checked.
    fs::write(&replaced, b"mine").unwrap();

    let error = manager.remove("abc", true).await.unwrap_err();
    assert!(error.contains("owned.txt"), "{error}");
    assert!(error.contains("modified or replaced"), "{error}");
    assert_eq!(fs::read(&replaced).unwrap(), b"mine");
    assert!(!extracted.join("folder/other.txt").exists());
    assert!(extracted.is_dir());
    assert!(manager.get("abc").is_some());
}

#[tokio::test]
async fn removing_untouched_extracted_folder_deletes_tracked_tree() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("release.zip");
    write_test_zip(&archive, &["folder/sub/file.txt", "root.txt"]);
    let manager = DownloadManager::default();
    insert_task(&manager, extracted_task(&dir, &archive));
    let extracted = PathBuf::from(manager.extract("abc").await.unwrap());

    manager.remove("abc", true).await.unwrap();
    assert!(!archive.exists());
    assert!(!extracted.exists());
    assert!(manager.get("abc").is_none());
}

#[tokio::test]
async fn removing_playlist_folder_deletes_only_owned_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let playlist = dir.path().join("My Playlist [abcd1234]");
    fs::create_dir_all(&playlist).unwrap();
    let first = playlist.join("01 - One [a].mp4");
    let second = playlist.join("02 - Two [b].mp4");
    let unrelated = playlist.join("user-notes.txt");
    fs::write(&first, b"one").unwrap();
    fs::write(&second, b"two").unwrap();
    fs::write(&unrelated, b"user").unwrap();

    let manager = DownloadManager::default();
    insert_task(
        &manager,
        playlist_task(&dir, &playlist, DownloadStatus::Completed),
    );
    register_playlist_ownership(&manager, "abc", &playlist, &[&first, &second]);

    let error = manager.remove("abc", true).await.unwrap_err();
    assert!(error.contains("retained"), "{error}");
    assert!(error.contains("user-notes.txt"), "{error}");
    assert!(!first.exists());
    assert!(!second.exists());
    assert_eq!(fs::read(&unrelated).unwrap(), b"user");
    assert!(playlist.is_dir());
    assert!(manager.get("abc").is_some());

    fs::remove_file(&unrelated).unwrap();
    manager.remove("abc", true).await.unwrap();
    assert!(!playlist.exists());
    assert!(manager.get("abc").is_none());
}

#[tokio::test]
async fn removing_failed_playlist_keeps_unrelated_file_and_cleans_staging() {
    let dir = tempfile::tempdir().unwrap();
    let playlist = dir.path().join("Broken Playlist [abcd1234]");
    fs::create_dir_all(&playlist).unwrap();
    let produced = playlist.join("01 - One [a].mp4");
    let unrelated = playlist.join("notes.txt");
    fs::write(&produced, b"partial").unwrap();
    fs::write(&unrelated, b"keep").unwrap();

    let manager = DownloadManager::default();
    let item = playlist_task(&dir, &playlist, DownloadStatus::Failed);
    let staging = MediaOptions::staging_dir(&item);
    fs::create_dir_all(&staging).unwrap();
    fs::write(staging.join("temp.frag"), b"staging").unwrap();
    insert_task(&manager, item);
    register_playlist_ownership(&manager, "abc", &playlist, &[&produced]);

    let error = manager.remove("abc", true).await.unwrap_err();
    assert!(error.contains("notes.txt"), "{error}");
    assert!(!staging.exists(), "staging cleanup must stay unchanged");
    assert!(!produced.exists());
    assert_eq!(fs::read(&unrelated).unwrap(), b"keep");
    assert!(playlist.is_dir());
    assert!(manager.get("abc").is_some());
}

#[tokio::test]
async fn removing_untracked_failed_playlist_conservatively_keeps_contents() {
    let dir = tempfile::tempdir().unwrap();
    let playlist = dir.path().join("Legacy Playlist [abcd1234]");
    fs::create_dir_all(&playlist).unwrap();
    let first = playlist.join("01 - One.mp4");
    let second = playlist.join("02 - Two.mp4");
    fs::write(&first, b"one").unwrap();
    fs::write(&second, b"two").unwrap();

    let manager = DownloadManager::default();
    insert_task(
        &manager,
        playlist_task(&dir, &playlist, DownloadStatus::Failed),
    );

    let error = manager.remove("abc", true).await.unwrap_err();
    assert!(error.contains("ownership unknown"), "{error}");
    assert!(error.contains("01 - One.mp4"), "{error}");
    assert!(error.contains("02 - Two.mp4"), "{error}");
    assert_eq!(fs::read(&first).unwrap(), b"one");
    assert_eq!(fs::read(&second).unwrap(), b"two");
    assert!(playlist.is_dir());
    assert!(manager.get("abc").is_some());
}

#[tokio::test]
async fn removing_untracked_extracted_folder_conservatively_keeps_contents() {
    let dir = tempfile::tempdir().unwrap();
    let extracted = dir.path().join("legacy");
    fs::create_dir_all(&extracted).unwrap();
    let file = extracted.join("part.txt");
    fs::write(&file, b"legacy").unwrap();

    let mut item = base_task(&dir);
    item.extracted_to = Some(extracted.to_string_lossy().into_owned());
    let manager = DownloadManager::default();
    insert_task(&manager, item);

    let error = manager.remove("abc", true).await.unwrap_err();
    assert!(error.contains("ownership unknown"), "{error}");
    assert!(error.contains("part.txt"), "{error}");
    assert_eq!(fs::read(&file).unwrap(), b"legacy");
    assert!(extracted.is_dir());
}

#[tokio::test]
async fn removing_failed_single_media_file_keeps_file_deletion_behavior() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("video.mp4");
    fs::write(&output, b"partial").unwrap();
    let mut item = base_task(&dir);
    item.status = DownloadStatus::Failed;
    item.dest_path = Some(output.to_string_lossy().into_owned());
    item.media = Some(MediaOptions::new("mp4", "best"));
    let staging = MediaOptions::staging_dir(&item);
    fs::create_dir_all(&staging).unwrap();
    fs::write(staging.join("temp.frag"), b"staging").unwrap();

    let manager = DownloadManager::default();
    insert_task(&manager, item);
    manager.remove("abc", true).await.unwrap();
    assert!(!output.exists());
    assert!(!staging.exists());
    assert!(manager.get("abc").is_none());
}

#[tokio::test]
async fn removing_failed_single_media_file_preserves_replaced_file() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("video.mp4");
    fs::write(&output, b"owned").unwrap();
    let mut item = base_task(&dir);
    item.status = DownloadStatus::Failed;
    item.dest_path = Some(output.to_string_lossy().into_owned());
    item.media = Some(MediaOptions::new("mp4", "best"));
    let staging = MediaOptions::staging_dir(&item);
    fs::create_dir_all(&staging).unwrap();
    fs::write(staging.join("temp.frag"), b"staging").unwrap();

    let manager = DownloadManager::default();
    insert_task(&manager, item);
    // Same size as the original failed output to prove identity is checked.
    fs::remove_file(&output).unwrap();
    fs::write(&output, b"mine!").unwrap();

    let error = manager.remove("abc", true).await.unwrap_err();
    assert!(
        error.contains("no longer the published regular file"),
        "{error}"
    );
    assert_eq!(fs::read(&output).unwrap(), b"mine!");
    assert!(!staging.exists(), "staging cleanup must stay unchanged");
    assert!(manager.get("abc").is_some());
}

#[tokio::test]
async fn removing_failed_single_media_file_preserves_substituted_directory() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("video.mp4");
    fs::write(&output, b"partial").unwrap();
    let mut item = base_task(&dir);
    item.status = DownloadStatus::Failed;
    item.dest_path = Some(output.to_string_lossy().into_owned());
    item.media = Some(MediaOptions::new("mp4", "best"));

    let manager = DownloadManager::default();
    insert_task(&manager, item);
    fs::remove_file(&output).unwrap();
    fs::create_dir(&output).unwrap();
    fs::write(output.join("keep.txt"), b"keep").unwrap();

    let error = manager.remove("abc", true).await.unwrap_err();
    assert!(
        error.contains("no longer the published regular file"),
        "{error}"
    );
    assert_eq!(fs::read(output.join("keep.txt")).unwrap(), b"keep");
    assert!(manager.get("abc").is_some());
}

#[tokio::test]
async fn queued_failed_single_media_keeps_identity_for_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("video.mp4");
    fs::write(&output, b"owned").unwrap();
    let mut item = base_task(&dir);
    item.status = DownloadStatus::Failed;
    item.dest_path = Some(output.to_string_lossy().into_owned());
    item.media = Some(MediaOptions::new("mp4", "best"));
    let manager = DownloadManager::default();
    insert_task(&manager, item);
    {
        let mut tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let _rx = tasks.get_mut("abc").unwrap().queue();
    }
    assert_eq!(manager.get("abc").unwrap().status, DownloadStatus::Queued);

    manager.remove("abc", true).await.unwrap();
    assert!(!output.exists());
    assert!(manager.get("abc").is_none());
}

#[tokio::test]
async fn removing_failed_single_media_without_identity_preserves_file() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("video.mp4");
    fs::write(&output, b"existing").unwrap();
    let mut item = base_task(&dir);
    item.status = DownloadStatus::Failed;
    item.dest_path = Some(output.to_string_lossy().into_owned());
    item.media = Some(MediaOptions::new("mp4", "best"));
    let manager = DownloadManager::default();
    manager
        .tasks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            item.id.clone(),
            DownloadTask {
                item,
                recovery: None,
                worker: Arc::default(),
                publishing: false,
                published: None,
                stop_tx: watch::channel(StopKind::Running).0,
            },
        );

    let error = manager.remove("abc", true).await.unwrap_err();
    assert!(error.contains("identity is unavailable"), "{error}");
    assert_eq!(fs::read(&output).unwrap(), b"existing");
    assert!(manager.get("abc").is_some());
}

#[tokio::test]
async fn cleanup_reports_unrelated_directories_without_listing_contents() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("release.zip");
    write_test_zip(&archive, &["folder/file.txt"]);
    let manager = DownloadManager::default();
    insert_task(&manager, extracted_task(&dir, &archive));
    let root = PathBuf::from(manager.extract("abc").await.unwrap());
    let extra = root.join("personal");
    fs::create_dir(&extra).unwrap();
    let private = extra.join("private.txt");
    fs::write(&private, b"keep").unwrap();
    for error in [
        manager.remove("abc", true).await.unwrap_err(),
        remove_output_directory(&root, None, dir.path()).unwrap_err(),
    ] {
        assert!(error.contains("personal"), "{error}");
        assert!(!error.contains("private.txt"), "{error}");
    }
    assert_eq!(fs::read(private).unwrap(), b"keep");
}

#[cfg(windows)]
#[tokio::test]
async fn cleanup_refuses_root_and_nested_junctions() {
    for nested in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("release.zip");
        write_test_zip(&archive, &["folder/file.txt"]);
        let manager = DownloadManager::default();
        insert_task(&manager, extracted_task(&dir, &archive));
        let root = PathBuf::from(manager.extract("abc").await.unwrap());
        let link = if nested { root.join("folder") } else { root };
        let outside = dir.path().join("outside");
        fs::rename(&link, &outside).unwrap();
        // Same bytes and relative paths would match every fingerprint.
        let status = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "New-Item -ItemType Junction -Path $env:LINK_PATH -Target $env:LINK_TARGET -ErrorAction Stop | Out-Null"])
            .env("LINK_PATH", &link)
            .env("LINK_TARGET", &outside)
            .status().unwrap();
        assert!(status.success());
        let error = manager.remove("abc", true).await.unwrap_err();
        assert!(
            error.contains(if nested { "reparse point" } else { "Retained" }),
            "{error}"
        );
        assert!(
            outside
                .join(if nested {
                    "file.txt"
                } else {
                    "folder/file.txt"
                })
                .is_file()
        );
        assert!(link.symlink_metadata().is_ok());
    }
}

#[tokio::test]
async fn failed_playlist_replaced_by_regular_file_is_retained() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("playlist");
    let manager = DownloadManager::default();
    insert_task(&manager, playlist_task(&dir, &path, DownloadStatus::Failed));
    fs::write(&path, b"replacement").unwrap();
    assert!(manager.remove("abc", true).await.is_err());
    assert_eq!(fs::read(path).unwrap(), b"replacement");
}
