//! Native Windows regressions for the single-instance IPC bridge and shell
//! integration.
//!
//! Only tests marked `#[ignore]` perform interactive shell actions. Run those
//! explicitly on an attended desktop with `cargo test --locked --test
//! windows_native -- --ignored --test-threads=1` (see `tests/README.md`).
#![cfg(windows)]

use std::{fs, ptr::null};

use siphon_core::platform::{
    LaunchArgs, acquire_single_instance, acquire_single_instance_with_launch, open_path,
    take_pending_launches,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError},
    System::Threading::CreateMutexW,
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[test]
fn open_path_reports_missing_targets_without_launching_shell_actions() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("does-not-exist.txt");
    let error = open_path(missing.to_str().unwrap()).unwrap_err();
    assert_eq!(error, "Path no longer exists");
}

fn single_instance_mutex_exists() -> bool {
    let name = wide(r"Local\com.hammerscale.siphon.single-instance");
    unsafe {
        let handle = CreateMutexW(null(), 0, name.as_ptr());
        if handle.is_null() {
            return true;
        }
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        CloseHandle(handle);
        exists
    }
}

#[test]
fn single_instance_guard_forwards_launch_sources_and_focus_requests_over_ipc() {
    assert!(
        !single_instance_mutex_exists(),
        "close Siphon before running the IPC test"
    );

    let temp = tempfile::tempdir().unwrap();
    let torrent = temp.path().join("forwarded.torrent");
    fs::write(&torrent, b"d8:announce0:e").unwrap();
    let torrent_raw = torrent.to_string_lossy().into_owned();
    let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=regression";
    let invalid = temp
        .path()
        .join("missing.torrent")
        .to_string_lossy()
        .into_owned();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let mut guard = acquire_single_instance_with_launch(&LaunchArgs::default())
        .expect("test process should acquire the single-instance mutex");
    guard.start_ipc_server(runtime.handle());
    assert_eq!(take_pending_launches().torrent_sources.len(), 0);

    let launch = LaunchArgs {
        start_minimized: false,
        torrent_sources: vec![
            magnet.to_string(),
            torrent_raw.clone(),
            invalid,
            magnet.to_string(),
        ],
    };
    let second = runtime.block_on(async move {
        tokio::task::spawn_blocking(move || acquire_single_instance_with_launch(&launch))
            .await
            .unwrap()
    });
    assert!(
        second.is_none(),
        "second launch must yield to the first instance"
    );
    let pending = take_pending_launches();
    assert!(
        pending.focus_requested,
        "a normal second launch must request focus"
    );
    assert_eq!(
        pending.torrent_sources.len(),
        2,
        "invalid and duplicate sources are filtered: {:?}",
        pending.torrent_sources
    );
    assert!(
        pending
            .torrent_sources
            .iter()
            .any(|source| source == magnet)
    );
    let canonical_torrent = fs::canonicalize(&torrent).unwrap();
    let canonical_text = canonical_torrent.to_string_lossy().replace('/', "\\");
    let expected_torrent = canonical_text
        .strip_prefix(r"\\?\")
        .unwrap_or(&canonical_text)
        .to_string();
    assert!(
        pending
            .torrent_sources
            .iter()
            .any(|source| source.eq_ignore_ascii_case(&expected_torrent)),
        "expected normalized torrent {expected_torrent:?}, got {:?}",
        pending.torrent_sources
    );

    // A minimized launch with no sources must not steal focus.
    let minimized = LaunchArgs {
        start_minimized: true,
        torrent_sources: Vec::new(),
    };
    let minimized_result = runtime.block_on(async move {
        tokio::task::spawn_blocking(move || acquire_single_instance_with_launch(&minimized))
            .await
            .unwrap()
    });
    assert!(minimized_result.is_none());
    assert_eq!(
        take_pending_launches(),
        siphon_core::platform::PendingLaunches::default(),
        "minimized source-less launches must not queue focus or sources"
    );

    // A plain second launch requests focus without queueing sources.
    let plain_result = runtime.block_on(async {
        tokio::task::spawn_blocking(acquire_single_instance)
            .await
            .unwrap()
    });
    assert!(plain_result.is_none());
    let pending = take_pending_launches();
    assert!(pending.focus_requested);
    assert!(pending.torrent_sources.is_empty());

    // Keep the runtime alive until the guard is dropped so the pipe task can
    // shut down cleanly.
    drop(guard);
}

#[test]
#[ignore = "interactive: launches Explorer on an existing folder; run explicitly on a desktop session"]
fn interactive_open_path_launches_file_manager() {
    let temp = tempfile::tempdir().unwrap();
    open_path(temp.path().to_str().unwrap())
        .expect("opening an existing folder should start the shell action");
}
