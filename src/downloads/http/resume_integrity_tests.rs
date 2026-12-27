use super::*;

fn deterministic_bytes(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| ((i.wrapping_mul(17) ^ (i >> 5) ^ (i >> 11)) & 0xFF) as u8)
        .collect()
}

fn same_size_changed_unsampled(old: &[u8]) -> Vec<u8> {
    // Change a byte in the middle of chunk 0, outside the 256-byte head/tail
    // samples but still inside the already completed range.
    let offset = 4096usize;
    let mut changed = old.to_vec();
    changed[offset] ^= 0xFF;
    assert_ne!(changed[offset], old[offset]);
    changed
}

#[tokio::test]
async fn replacement_url_rejects_same_size_changed_unsampled_bytes() {
    let total = CHUNK_SIZE as usize + 16;
    let old = deterministic_bytes(total);
    let changed = same_size_changed_unsampled(&old);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    for new_etag in [Some("\"v1\""), Some("\"v2\""), None] {
        let dir = tempfile::tempdir().unwrap();
        let (manager, partial, state_path) = setup_partial_manager(&dir, &old, Some("\"v1\""));
        let original_url = manager.get("abc").unwrap().url;
        let original_state = fs::read(&state_path).unwrap();
        let (url, server) = spawn_range_server(changed.clone(), new_etag, true).await;

        let result = manager
            .prepare_url_update("abc", &url, Some(vec![client.clone()]))
            .await;
        let err = match result {
            Ok(_) => {
                panic!("same-size changed content in an unsampled range must be rejected")
            }
            Err(err) => err,
        };
        assert!(err.contains("different content"), "{err}");
        let item = manager.get("abc").unwrap();
        assert_eq!(item.url, original_url);
        assert_eq!(item.status, DownloadStatus::Paused);
        assert_eq!(fs::read(&state_path).unwrap(), original_state);
        assert_eq!(fs::read(&partial).unwrap(), old[..CHUNK_SIZE as usize]);
        server.abort();
    }
}

#[tokio::test]
async fn untagged_resume_ignores_same_size_changed_unsampled_bytes() {
    check_resume(None, None).await;
}

#[tokio::test]
async fn changed_validator_rechecks_unsampled_bytes() {
    check_resume(Some(r#""old""#), Some(r#""new""#)).await;
}

async fn check_resume(saved: Option<&str>, current: Option<&'static str>) {
    let total = CHUNK_SIZE as usize + 16;
    let old = deterministic_bytes(total);
    let changed = same_size_changed_unsampled(&old);
    let dir = tempfile::tempdir().unwrap();
    let (manager, partial, state_path) = setup_partial_manager(&dir, &old, saved);
    let (url, server) = spawn_range_server(changed.clone(), current, true).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let (_tx, mut rx) = watch::channel(StopKind::Running);
    download_segmented(
        &manager,
        "abc",
        &[client],
        &url,
        &partial,
        &state_path,
        current,
        total as u64,
        &mut rx,
    )
    .await
    .unwrap();
    assert!(
        fs::read(&partial).unwrap() == changed,
        "resume mixed old bytes with the new source"
    );
    server.abort();
}

#[tokio::test]
async fn verification_rejects_etag_change_without_discarding_progress() {
    let old = deterministic_bytes(CHUNK_SIZE as usize + 16);
    let dir = tempfile::tempdir().unwrap();
    let (manager, partial, state_path) = setup_partial_manager(&dir, &old, None);
    let original_state = fs::read(&state_path).unwrap();
    let (url, server) = spawn_range_server(old.clone(), Some(r#""changed""#), true).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let (_tx, mut rx) = watch::channel(StopKind::Running);
    let err = download_segmented(
        &manager,
        "abc",
        &[client],
        &url,
        &partial,
        &state_path,
        Some(r#""probed""#),
        old.len() as u64,
        &mut rx,
    )
    .await
    .unwrap_err();
    assert!(err.contains("changed during verification"), "{err}");
    assert_eq!(fs::read(&state_path).unwrap(), original_state);
    assert!(fs::read(&partial).unwrap() == old[..CHUNK_SIZE as usize]);
    server.abort();
}
