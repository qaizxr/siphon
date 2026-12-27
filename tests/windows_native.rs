//! Native Windows regressions for the single-instance IPC bridge, titlebar
//! styling and shell integration.
//!
//! Only tests marked `#[ignore]` perform interactive shell actions. Run those
//! explicitly on an attended desktop with `cargo test --locked --test
//! windows_native -- --ignored --test-threads=1` (see `tests/README.md`).
#![cfg(windows)]

use std::{
    ffi::c_void,
    fs,
    mem::size_of,
    ptr::{null, null_mut},
};

use siphon_core::platform::{
    LaunchArgs, acquire_single_instance, acquire_single_instance_with_launch, open_path,
    style_native_titlebar, take_pending_launches,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND},
    Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmGetWindowAttribute},
    System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
    UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_OVERLAPPEDWINDOW},
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn read_dwm_u32(hwnd: HWND, attribute: u32) -> Result<u32, i32> {
    let mut value = 0u32;
    let result = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            attribute,
            (&raw mut value).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
    };
    if result >= 0 { Ok(value) } else { Err(result) }
}

#[test]
fn native_titlebar_styles_only_the_siphon_titled_window_on_this_thread() {
    unsafe {
        let class_name = wide("STATIC");
        let siphon_title = wide("Siphon");
        let other_title = wide("Other Siphon Test Window");
        let instance = GetModuleHandleW(null());
        let siphon = CreateWindowExW(
            0,
            class_name.as_ptr(),
            siphon_title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            200,
            100,
            null_mut(),
            null_mut(),
            instance,
            null_mut(),
        );
        assert!(
            !siphon.is_null(),
            "CreateWindowExW failed: {}",
            std::io::Error::last_os_error()
        );
        let other = CreateWindowExW(
            0,
            class_name.as_ptr(),
            other_title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            200,
            100,
            null_mut(),
            null_mut(),
            instance,
            null_mut(),
        );
        assert!(
            !other.is_null(),
            "CreateWindowExW failed: {}",
            std::io::Error::last_os_error()
        );

        let other_dark_baseline = read_dwm_u32(other, DWMWA_USE_IMMERSIVE_DARK_MODE as u32);

        style_native_titlebar(true, (0x12, 0x34, 0x56), (0x78, 0x9A, 0xBC));
        // DWMWA_USE_IMMERSIVE_DARK_MODE is the color-related attribute DWM
        // allows reading back. Caption/text colors are set-only (DwmGetWindowAttribute
        // returns E_INVALIDARG for them), so this call still exercises that code
        // path while verifying the title filter through the readable attribute.
        assert_eq!(
            read_dwm_u32(siphon, DWMWA_USE_IMMERSIVE_DARK_MODE as u32),
            Ok(1)
        );
        assert_eq!(
            read_dwm_u32(other, DWMWA_USE_IMMERSIVE_DARK_MODE as u32),
            other_dark_baseline,
            "window without the exact Siphon title must stay untouched"
        );

        // Reapplying updates the same thread's window idempotently.
        style_native_titlebar(false, (1, 2, 3), (4, 5, 6));
        assert_eq!(
            read_dwm_u32(siphon, DWMWA_USE_IMMERSIVE_DARK_MODE as u32),
            Ok(0)
        );
        assert_eq!(
            read_dwm_u32(other, DWMWA_USE_IMMERSIVE_DARK_MODE as u32),
            other_dark_baseline
        );

        DestroyWindow(other);
        DestroyWindow(siphon);
    }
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
