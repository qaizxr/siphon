use super::published::PublishedOutput;
use super::*;
use std::io::Write;

fn completed_manager(dir: &tempfile::TempDir, target: &Path) -> DownloadManager {
    let published = Some(PublishedOutput::capture(target).unwrap());
    manager_with_published(dir, target, published)
}

fn legacy_completed_manager(dir: &tempfile::TempDir, target: &Path) -> DownloadManager {
    manager_with_published(dir, target, None)
}

fn manager_with_published(
    dir: &tempfile::TempDir,
    target: &Path,
    published: Option<PublishedOutput>,
) -> DownloadManager {
    let item = DownloadItem {
        id: "abc".into(),
        url: "https://example.org/file".into(),
        directory: dir.path().to_string_lossy().into_owned(),
        filename: target.file_name().unwrap().to_string_lossy().into_owned(),
        dest_path: Some(target.to_string_lossy().into_owned()),
        total_bytes: 4,
        downloaded_bytes: 4,
        speed_bps: 0,
        status: DownloadStatus::Completed,
        error: None,
        extracted_to: None,
        created_at: 1,
        merge: false,
        extract_zip: false,
        media: None,
    };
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
                published,
                stop_tx: watch::channel(StopKind::Running).0,
            },
        );
    manager
}

#[tokio::test]
async fn replace_policy_replacement_survives_old_entry_removal() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("report.bin");
    fs::write(&target, b"old!").unwrap();
    let manager = completed_manager(&dir, &target);

    let mut replacement = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
    replacement.write_all(b"new!").unwrap();
    let (published, skipped) = publish_file(
        replacement.into_temp_path(),
        &target,
        crate::prefs::ConflictPolicy::Replace,
    )
    .unwrap();
    assert_eq!(published, target);
    assert!(!skipped);
    assert_eq!(fs::read(&target).unwrap(), b"new!");

    let result = manager.remove("abc", true).await;
    assert_eq!(
        fs::read(&target).unwrap(),
        b"new!",
        "removing the old completed entry must not delete the replacement file"
    );
    assert!(result.is_err(), "uncertain removal must fail safely");
}

#[tokio::test]
async fn same_size_replacement_survives_old_entry_removal() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("report.bin");
    fs::write(&target, b"AAAA").unwrap();
    let manager = completed_manager(&dir, &target);

    fs::remove_file(&target).unwrap();
    fs::write(&target, b"BBBB").unwrap();
    assert_eq!(fs::metadata(&target).unwrap().len(), 4);

    let result = manager.remove("abc", true).await;
    assert_eq!(fs::read(&target).unwrap(), b"BBBB");
    assert!(result.is_err(), "uncertain removal must fail safely");
}

#[tokio::test]
async fn directory_substituted_for_file_survives_old_entry_removal() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("report.bin");
    fs::write(&target, b"old!").unwrap();
    let manager = completed_manager(&dir, &target);

    fs::remove_file(&target).unwrap();
    fs::create_dir(&target).unwrap();
    fs::write(target.join("keep.txt"), b"keep").unwrap();

    let result = manager.remove("abc", true).await;
    assert!(
        target.is_dir(),
        "removing the old completed entry must not delete a substituted directory"
    );
    assert_eq!(fs::read(target.join("keep.txt")).unwrap(), b"keep");
    assert!(result.is_err(), "uncertain removal must fail safely");
}

#[tokio::test]
async fn old_entry_without_identity_preserves_current_file() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("report.bin");
    fs::write(&target, b"existing").unwrap();
    let manager = legacy_completed_manager(&dir, &target);

    let result = manager.remove("abc", true).await;
    assert_eq!(fs::read(&target).unwrap(), b"existing");
    assert!(result.is_err(), "uncertain removal must fail safely");
}

#[test]
fn publication_identity_only_records_regular_files() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("output.bin");
    fs::write(&file, b"data").unwrap();
    assert!(published::record_published_output(&file).is_some());

    let folder = dir.path().join("folder");
    fs::create_dir(&folder).unwrap();
    assert!(published::record_published_output(&folder).is_none());
}

#[tokio::test]
async fn ordinary_completed_entry_deletion_removes_published_file() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("report.bin");
    fs::write(&target, b"data").unwrap();
    let manager = completed_manager(&dir, &target);

    manager.remove("abc", true).await.unwrap();
    assert!(!target.exists());
    assert!(manager.get("abc").is_none());
}
