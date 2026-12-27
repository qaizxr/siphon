use super::*;
use std::time::Duration;
use tokio::sync::Mutex as AsyncMutex;

fn test_item(dir: &Path, id: &str, status: DownloadStatus) -> DownloadItem {
    DownloadItem {
        id: id.to_owned(),
        url: "https://example.org/file".into(),
        directory: dir.to_string_lossy().into_owned(),
        filename: "file".into(),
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
        media: None,
    }
}

fn insert_task(
    manager: &DownloadManager,
    dir: &Path,
    id: &str,
    status: DownloadStatus,
    publishing: bool,
    worker: Arc<AsyncMutex<()>>,
) {
    manager
        .tasks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            id.to_owned(),
            DownloadTask {
                publishing,
                recovery: None,
                worker,
                item: test_item(dir, id, status),
                stop_tx: watch::channel(StopKind::Running).0,
                published: None,
            },
        );
}

#[tokio::test]
async fn shutdown_waits_for_held_gates_under_one_global_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let manager = DownloadManager::default();
    let ids = ["a", "b", "c"];
    let gates: Vec<Arc<AsyncMutex<()>>> = ids
        .iter()
        .map(|id| {
            let gate = Arc::new(AsyncMutex::new(()));
            insert_task(
                &manager,
                dir.path(),
                id,
                DownloadStatus::Downloading,
                false,
                gate.clone(),
            );
            gate
        })
        .collect();
    let mut guards = Vec::new();
    for gate in &gates {
        guards.push(gate.lock().await);
    }

    let started = Instant::now();
    manager.shutdown().await;
    let elapsed = started.elapsed();

    for id in ids {
        assert_eq!(manager.get(id).unwrap().status, DownloadStatus::Paused);
    }
    assert!(
        elapsed >= Duration::from_millis(1500),
        "shutdown returned before the global deadline: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_millis(3500),
        "shutdown waited per worker instead of one global deadline: {elapsed:?}"
    );
    drop(guards);
}

#[tokio::test]
async fn shutdown_waits_for_active_worker_checkpoint_then_returns() {
    let dir = tempfile::tempdir().unwrap();
    let manager = DownloadManager::default();
    let gate = Arc::new(AsyncMutex::new(()));
    insert_task(
        &manager,
        dir.path(),
        "abc",
        DownloadStatus::Downloading,
        false,
        gate.clone(),
    );
    let run = manager.tasks.lock().unwrap_or_else(|e| e.into_inner())["abc"]
        .stop_tx
        .subscribe();
    let guard = gate.lock().await;
    let mut shutdown = Box::pin(manager.shutdown());
    tokio::select! {
        biased;
        _ = &mut shutdown => panic!("shutdown returned while the worker gate was held"),
        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
    }
    assert_eq!(manager.get("abc").unwrap().status, DownloadStatus::Paused);
    assert_eq!(current_stop(&run), StopKind::Pause);
    drop(guard);
    tokio::time::timeout(Duration::from_secs(1), shutdown)
        .await
        .expect("shutdown did not finish after the worker released its gate");
}

#[tokio::test]
async fn shutdown_allows_in_flight_publication_to_complete_normally() {
    let dir = tempfile::tempdir().unwrap();
    let manager = DownloadManager::default();
    let gate = Arc::new(AsyncMutex::new(()));
    insert_task(
        &manager,
        dir.path(),
        "abc",
        DownloadStatus::Downloading,
        true,
        gate.clone(),
    );
    let run = manager.tasks.lock().unwrap_or_else(|e| e.into_inner())["abc"]
        .stop_tx
        .subscribe();
    let guard = gate.lock().await;
    let mut shutdown = Box::pin(manager.shutdown());
    tokio::select! {
        biased;
        _ = &mut shutdown => panic!("shutdown returned before publication finished"),
        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
    }
    assert_eq!(current_stop(&run), StopKind::Running);
    assert_eq!(
        manager.get("abc").unwrap().status,
        DownloadStatus::Downloading
    );

    let final_path = dir.path().join("file");
    fs::write(&final_path, b"complete").unwrap();
    let final_string = final_path.to_string_lossy().into_owned();
    {
        let mut tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let task = tasks.get_mut("abc").unwrap();
        task.publishing = false;
        apply_publish_result(&mut task.item, &final_path, "file", 8, false, None, None);
    }
    drop(guard);
    tokio::time::timeout(Duration::from_secs(1), shutdown)
        .await
        .expect("shutdown did not finish after publication completed");

    let item = manager.get("abc").unwrap();
    assert_eq!(item.status, DownloadStatus::Completed);
    assert_eq!(item.dest_path.as_deref(), Some(final_string.as_str()));
    assert_eq!(current_stop(&run), StopKind::Running);
}
