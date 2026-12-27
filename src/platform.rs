use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const MAX_INCOMING_SOURCE_BYTES: usize = 64 * 1024;
const MAX_TORRENT_FILE_BYTES: u64 = 50 * 1024 * 1024;
const MAX_INCOMING_SOURCES: usize = 32;
const MAX_PENDING_INCOMING_SOURCES: usize = 64;

/// Parsed CLI launch arguments for Siphon.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchArgs {
    pub start_minimized: bool,
    pub torrent_sources: Vec<String>,
}

/// Pending torrent/magnet payloads and window-activation requests delivered via
/// cold start or single-instance IPC.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PendingLaunches {
    pub focus_requested: bool,
    pub torrent_sources: Vec<String>,
}

fn pending_launches_store() -> &'static Mutex<PendingLaunches> {
    static STORE: OnceLock<Mutex<PendingLaunches>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(PendingLaunches::default()))
}

fn source_dedup_key(source: &str) -> String {
    if cfg!(windows) && !source.starts_with("magnet:") {
        source.to_ascii_lowercase()
    } else {
        source.to_string()
    }
}

fn normalize_magnet_uri(raw: &str) -> Option<String> {
    if raw.len() > MAX_INCOMING_SOURCE_BYTES
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let prefix = raw.get(..7)?;
    if !prefix.eq_ignore_ascii_case("magnet:") {
        return None;
    }
    let rest = raw.get(7..)?;
    let query = rest.strip_prefix('?')?;
    let has_xt = query.split('&').any(|pair| {
        let Some((key, value)) = pair.split_once('=') else {
            return false;
        };
        let key_lower = key.to_ascii_lowercase();
        (key_lower == "xt" || key_lower.starts_with("xt.")) && !value.is_empty()
    });
    if !has_xt {
        return None;
    }
    Some(format!("magnet:{rest}"))
}

fn normalize_torrent_file_path(raw: &str) -> Option<String> {
    if raw.len() > MAX_INCOMING_SOURCE_BYTES || raw.chars().any(char::is_control) {
        return None;
    }
    let path = Path::new(raw);
    let is_torrent_ext = path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("torrent"));
    if !is_torrent_ext {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_TORRENT_FILE_BYTES {
        return None;
    }
    let normalized = normalize_existing_path(path);
    normalized.to_str().map(str::to_string)
}

fn normalize_existing_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        normalize_windows_path(path)
    }
    #[cfg(not(windows))]
    {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }
}

/// Validates syntax and normalizes an incoming `magnet:` URI or `.torrent`
/// path without performing filesystem I/O (safe to call on the UI thread).
pub fn sanitize_incoming_source_syntax(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_INCOMING_SOURCE_BYTES
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    if trimmed
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("magnet:"))
    {
        return normalize_magnet_uri(trimmed);
    }
    let path = Path::new(trimmed);
    let is_torrent_ext = path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("torrent"));
    is_torrent_ext.then(|| trimmed.to_string())
}

/// Validates and normalizes an incoming `magnet:` URI or existing `.torrent` file path.
pub fn sanitize_incoming_source(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("magnet:"))
    {
        return normalize_magnet_uri(trimmed);
    }
    normalize_torrent_file_path(trimmed)
}

#[cfg(windows)]
fn sanitize_incoming_sources_batch(raw_sources: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut validated = Vec::new();
    for source in raw_sources {
        if validated.len() >= MAX_INCOMING_SOURCES {
            break;
        }
        if let Some(clean) = sanitize_incoming_source(&source) {
            let key = source_dedup_key(&clean);
            if seen.insert(key) {
                validated.push(clean);
            }
        }
    }
    validated
}

/// Parses CLI arguments (excluding argv[0]), extracting `--minimized` and valid
/// `magnet:` URIs or existing `.torrent` file paths while ignoring unknown flags
/// and invalid paths safely.
pub fn parse_launch_args<I, S>(args: I) -> LaunchArgs
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut parsed = LaunchArgs::default();
    let mut after_double_dash = false;
    let mut seen = HashSet::new();

    for arg in args {
        let Some(text) = arg.as_ref().to_str() else {
            continue;
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !after_double_dash {
            if trimmed == "--" {
                after_double_dash = true;
                continue;
            }
            if trimmed == "--minimized" {
                parsed.start_minimized = true;
                continue;
            }
            if trimmed.starts_with('-') {
                continue;
            }
        }
        if parsed.torrent_sources.len() >= MAX_INCOMING_SOURCES {
            continue;
        }
        if let Some(source) = sanitize_incoming_source(trimmed) {
            let key = source_dedup_key(&source);
            if seen.insert(key) {
                parsed.torrent_sources.push(source);
            }
        }
    }

    parsed
}

/// Queues pre-validated incoming torrent/magnet sources and/or a window focus
/// request without re-running blocking filesystem checks.
#[cfg(windows)]
fn push_validated_launches(sources: Vec<String>, focus_requested: bool) {
    let mut added = false;
    {
        let mut store = pending_launches_store()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if focus_requested {
            store.focus_requested = true;
            added = true;
        }
        let mut existing: HashSet<String> = store
            .torrent_sources
            .iter()
            .map(|s| source_dedup_key(s))
            .collect();
        for clean in sources {
            if store.torrent_sources.len() >= MAX_PENDING_INCOMING_SOURCES {
                break;
            }
            let key = source_dedup_key(&clean);
            if existing.insert(key) {
                store.torrent_sources.push(clean);
                added = true;
            }
        }
    }
    if added {
        crate::events::emit("incoming-launch", ());
    }
}

/// Queues validated incoming torrent/magnet sources and/or a window focus request
/// for the UI to consume, emitting an `"incoming-launch"` wake-up event.
pub fn push_pending_launches(sources: Vec<String>, focus_requested: bool) {
    let mut added = false;
    {
        let mut store = pending_launches_store()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if focus_requested {
            store.focus_requested = true;
            added = true;
        }
        let mut existing: HashSet<String> = store
            .torrent_sources
            .iter()
            .map(|s| source_dedup_key(s))
            .collect();
        for raw in sources {
            if store.torrent_sources.len() >= MAX_PENDING_INCOMING_SOURCES {
                break;
            }
            if let Some(clean) = sanitize_incoming_source(&raw) {
                let key = source_dedup_key(&clean);
                if existing.insert(key) {
                    store.torrent_sources.push(clean);
                    added = true;
                }
            }
        }
    }
    if added {
        crate::events::emit("incoming-launch", ());
    }
}

/// Drains all pending incoming torrent/magnet sources and focus requests.
pub fn take_pending_launches() -> PendingLaunches {
    let mut store = pending_launches_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::mem::take(&mut *store)
}

/// Picks a folder using the native dialog on a blocking worker thread.
pub async fn pick_folder_async(default_dir: Option<String>) -> Option<String> {
    crate::async_rt::spawn_blocking(move || {
        let mut dialog = rfd::FileDialog::new().set_title("Choose a folder");
        if let Some(dir) = default_dir.filter(|d| Path::new(d).is_dir()) {
            dialog = dialog.set_directory(dir);
        }
        dialog
            .pick_folder()
            .map(|path| path.to_string_lossy().to_string())
    })
    .await
    .ok()
    .flatten()
}

pub async fn pick_torrent_async() -> Option<String> {
    crate::async_rt::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("Open torrent")
            .add_filter("Torrent files", &["torrent"])
            .pick_file()
            .map(|path| path.to_string_lossy().into_owned())
    })
    .await
    .ok()
    .flatten()
}

pub async fn pick_files_async(title: &'static str, multiple: bool) -> Vec<String> {
    crate::async_rt::spawn_blocking(move || {
        let dialog = rfd::FileDialog::new().set_title(title);
        let paths = if multiple {
            dialog.pick_files().unwrap_or_default()
        } else {
            dialog.pick_file().into_iter().collect()
        };
        paths
            .into_iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect()
    })
    .await
    .unwrap_or_default()
}

pub async fn pick_save_file_async(title: &'static str, default_name: &str) -> Option<String> {
    let default_name = default_name.to_string();
    crate::async_rt::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_title(title)
            .set_file_name(&default_name)
            .save_file()
            .map(|p| p.to_string_lossy().to_string())
    })
    .await
    .ok()
    .flatten()
}

#[cfg(windows)]
fn normalize_windows_path(path: &Path) -> std::path::PathBuf {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy().replace('/', "\\");
    let stripped = if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(plain) = text.strip_prefix(r"\\?\") {
        plain.to_string()
    } else {
        text
    };
    std::path::PathBuf::from(stripped)
}

/// Opens a file or folder in the OS file manager.
pub fn open_path(path: &str) -> Result<(), String> {
    let target = Path::new(path);
    if !target.exists() {
        return Err("Path no longer exists".to_string());
    }
    #[cfg(windows)]
    {
        let target = normalize_windows_path(target);
        if target.is_file() {
            use std::ffi::OsStr;
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::{
                Foundation::{S_FALSE, S_OK},
                System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
                UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems},
            };

            let wide: Vec<u16> = OsStr::new(&target)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let hr_init =
                unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
            let should_uninit = hr_init == S_OK || hr_init == S_FALSE;
            let pidl = unsafe { ILCreateFromPathW(wide.as_ptr()) };
            let result = if pidl.is_null() {
                Err("Could not resolve path for Explorer".to_string())
            } else {
                let hr = unsafe { SHOpenFolderAndSelectItems(pidl, 0, std::ptr::null(), 0) };
                unsafe { ILFree(pidl) };
                if hr >= 0 {
                    Ok(())
                } else {
                    Err(format!("Could not open Explorer (0x{:08x})", hr as u32))
                }
            };
            if should_uninit {
                unsafe { CoUninitialize() };
            }
            return result;
        } else {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let mut command = std::process::Command::new("explorer");
            command.arg(&target);
            command.creation_flags(CREATE_NO_WINDOW);
            command
                .spawn()
                .map_err(|e| format!("Could not open Explorer: {e}"))?;
        }
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("xdg-open")
            .arg("--")
            .arg(target)
            .spawn()
            .map_err(|e| format!("Could not open file manager: {e}"))?;
    }
    Ok(())
}

/// Holds the single-instance OS lock and optional IPC listener for the lifetime
/// of the app process.
pub struct InstanceGuard {
    #[cfg(windows)]
    handle: *mut std::ffi::c_void,
    #[cfg(windows)]
    ipc: Option<IpcServerGuard>,
}

#[cfg(windows)]
unsafe impl Send for InstanceGuard {}

impl InstanceGuard {
    /// Starts the single-instance IPC server on `runtime` so subsequent
    /// launches can forward `magnet:` URIs, `.torrent` paths, and window focus
    /// requests to this running instance.
    pub fn start_ipc_server(&mut self, runtime: &tokio::runtime::Handle) {
        #[cfg(windows)]
        {
            if self.ipc.is_some() {
                return;
            }
            let pipe_name = default_ipc_pipe_name();
            match start_ipc_server_on(
                pipe_name,
                runtime,
                std::sync::Arc::new(|sources, focus| {
                    let should_focus = focus || !sources.is_empty();
                    push_validated_launches(sources, should_focus);
                }),
            ) {
                Ok(guard) => self.ipc = Some(guard),
                Err(err) => {
                    log::warn!("Could not start single-instance IPC server: {err}");
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = runtime;
        }
    }

    /// Stops the single-instance IPC server before runtime teardown.
    pub fn stop_ipc_server(&mut self) {
        #[cfg(windows)]
        {
            self.ipc = None;
        }
    }
}

#[cfg(windows)]
impl Drop for InstanceGuard {
    fn drop(&mut self) {
        self.ipc = None;
        if !self.handle.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(windows)]
const MAX_IPC_MESSAGE_BYTES: usize = 256 * 1024;
#[cfg(windows)]
const MAX_IPC_RESPONSE_BYTES: usize = 128;
#[cfg(windows)]
const IPC_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
#[cfg(windows)]
const IPC_IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
#[cfg(windows)]
const MAX_CONCURRENT_IPC_CLIENTS: usize = 8;

#[cfg(windows)]
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct ForwardPayload {
    #[serde(default)]
    sources: Vec<String>,
    #[serde(default)]
    focus: bool,
}

#[cfg(windows)]
type IpcHandler = std::sync::Arc<dyn Fn(Vec<String>, bool) + Send + Sync>;

#[cfg(windows)]
struct IpcServerGuard {
    shutdown: std::sync::Arc<tokio::sync::Notify>,
    task: Option<tokio::task::JoinHandle<()>>,
}

#[cfg(windows)]
impl Drop for IpcServerGuard {
    fn drop(&mut self) {
        self.shutdown.notify_waiters();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

#[cfg(windows)]
fn default_ipc_pipe_name() -> String {
    use sha2::Digest as _;
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;

    let mut session_id = 0u32;
    let pid = unsafe { GetCurrentProcessId() };
    let _ = unsafe { ProcessIdToSessionId(pid, &mut session_id) };
    let user = std::env::var("USERNAME")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut hasher = sha2::Sha256::new();
    hasher.update(user.as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    format!(
        r"\\.\pipe\com.hammerscale.siphon.ipc.s{session_id}.{}",
        &digest[..16]
    )
}

#[cfg(windows)]
fn start_ipc_server_on(
    pipe_name: String,
    runtime: &tokio::runtime::Handle,
    handler: IpcHandler,
) -> std::io::Result<IpcServerGuard> {
    use tokio::net::windows::named_pipe::ServerOptions;

    let _enter = runtime.enter();
    let initial = ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(&pipe_name)?;

    let shutdown = std::sync::Arc::new(tokio::sync::Notify::new());
    let shutdown_task = shutdown.clone();
    let permits = std::sync::Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_IPC_CLIENTS));

    let task = runtime.spawn(async move {
        let mut server = initial;
        loop {
            let permit = tokio::select! {
                _ = shutdown_task.notified() => break,
                acquired = permits.clone().acquire_owned() => match acquired {
                    Ok(permit) => permit,
                    Err(_) => break,
                },
            };

            let connected = tokio::select! {
                _ = shutdown_task.notified() => break,
                res = server.connect() => match res {
                    Ok(()) => server,
                    Err(err) => {
                        log::warn!("Single-instance IPC accept error: {err}");
                        drop(permit);
                        let mut recovered = None;
                        for attempt in 0..5u32 {
                            tokio::select! {
                                _ = shutdown_task.notified() => return,
                                _ = tokio::time::sleep(std::time::Duration::from_millis(50 * u64::from(attempt + 1))) => {}
                            }
                            if let Ok(next) = ServerOptions::new()
                                .reject_remote_clients(true)
                                .create(&pipe_name)
                            {
                                recovered = Some(next);
                                break;
                            }
                        }
                        let Some(next) = recovered else {
                            break;
                        };
                        server = next;
                        continue;
                    }
                },
            };

            let handler_for_client = handler.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let _ = tokio::time::timeout(
                    IPC_IO_TIMEOUT,
                    handle_ipc_client(connected, handler_for_client),
                )
                .await;
            });

            let mut next_server = None;
            for attempt in 0..8u32 {
                match ServerOptions::new()
                    .reject_remote_clients(true)
                    .create(&pipe_name)
                {
                    Ok(next) => {
                        next_server = Some(next);
                        break;
                    }
                    Err(err) => {
                        log::warn!(
                            "Single-instance IPC recreate error (attempt {}): {err}",
                            attempt + 1
                        );
                        tokio::select! {
                            _ = shutdown_task.notified() => return,
                            _ = tokio::time::sleep(std::time::Duration::from_millis(50 * u64::from(attempt + 1))) => {}
                        }
                    }
                }
            }
            let Some(next) = next_server else {
                log::warn!("Single-instance IPC could not recreate pipe listener");
                break;
            };
            server = next;
        }
    });

    Ok(IpcServerGuard {
        shutdown,
        task: Some(task),
    })
}

#[cfg(windows)]
async fn handle_ipc_client(
    mut stream: tokio::net::windows::named_pipe::NamedPipeServer,
    handler: IpcHandler,
) {
    use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};

    let mut raw = Vec::new();
    let read_result = {
        let mut reader = BufReader::new((&mut stream).take((MAX_IPC_MESSAGE_BYTES + 1) as u64));
        reader.read_until(b'\n', &mut raw).await
    };
    let Ok(bytes_read) = read_result else {
        return;
    };
    if bytes_read == 0 || raw.len() > MAX_IPC_MESSAGE_BYTES {
        let _ = stream.write_all(b"ERR\n").await;
        let _ = stream.flush().await;
        return;
    }

    let Ok(payload) = serde_json::from_slice::<ForwardPayload>(&raw) else {
        let _ = stream.write_all(b"ERR\n").await;
        let _ = stream.flush().await;
        return;
    };

    let sources_raw = payload.sources;
    let validated =
        tokio::task::spawn_blocking(move || sanitize_incoming_sources_batch(sources_raw))
            .await
            .unwrap_or_default();

    handler(validated, payload.focus);

    let reply = format!("OK {}\n", std::process::id());
    let _ = stream.write_all(reply.as_bytes()).await;
    let _ = stream.flush().await;
}

#[cfg(windows)]
async fn forward_to_pipe(pipe_name: &str, payload: &ForwardPayload) -> std::io::Result<u32> {
    forward_to_pipe_with_timeout(pipe_name, payload, IPC_CONNECT_TIMEOUT).await
}

#[cfg(windows)]
async fn forward_to_pipe_with_timeout(
    pipe_name: &str,
    payload: &ForwardPayload,
    connect_timeout: std::time::Duration,
) -> std::io::Result<u32> {
    use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
    use tokio::net::windows::named_pipe::ClientOptions;

    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const ERROR_PIPE_BUSY: i32 = 231;

    let deadline = tokio::time::Instant::now() + connect_timeout;
    let mut client = loop {
        match ClientOptions::new().open(pipe_name) {
            Ok(client) => break client,
            Err(err)
                if matches!(
                    err.raw_os_error(),
                    Some(ERROR_FILE_NOT_FOUND | ERROR_PIPE_BUSY)
                ) && tokio::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            Err(err) => return Err(err),
        }
    };

    let mut encoded = serde_json::to_vec(payload)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    encoded.push(b'\n');

    tokio::time::timeout(IPC_IO_TIMEOUT, async {
        client.write_all(&encoded).await?;
        client.flush().await?;
        let mut response = Vec::new();
        let mut reader = BufReader::new((&mut client).take(MAX_IPC_RESPONSE_BYTES as u64));
        reader.read_until(b'\n', &mut response).await?;
        let text = std::str::from_utf8(&response)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?
            .trim();
        let pid_text = text.strip_prefix("OK ").ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("IPC rejected request: {text}"),
            )
        })?;
        pid_text
            .parse::<u32>()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    })
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "IPC timed out"))?
}

#[cfg(windows)]
fn focus_process_window(target_pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM},
        UI::WindowsAndMessaging::{
            EnumWindows, GW_OWNER, GetWindow, GetWindowTextLengthW, GetWindowTextW,
            GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_RESTORE, SW_SHOW,
            SetForegroundWindow, ShowWindow,
        },
    };

    struct FindState {
        pid: u32,
        best_hwnd: HWND,
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> i32 {
        let state = unsafe { &mut *(lparam as *mut FindState) };
        let mut window_pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut window_pid) };
        if window_pid != state.pid {
            return 1;
        }
        if !unsafe { GetWindow(hwnd, GW_OWNER) }.is_null() {
            return 1;
        }
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len > 0 {
            let mut buf = vec![0u16; (len as usize) + 1];
            let copied = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
            let title = String::from_utf16_lossy(&buf[..copied.max(0) as usize]);
            if title == "Siphon" {
                state.best_hwnd = hwnd;
                return 0;
            }
        }
        if state.best_hwnd.is_null() && unsafe { IsWindowVisible(hwnd) } != 0 {
            state.best_hwnd = hwnd;
        }
        1
    }

    let mut state = FindState {
        pid: target_pid,
        best_hwnd: std::ptr::null_mut(),
    };
    unsafe {
        EnumWindows(Some(enum_cb), (&mut state as *mut FindState) as LPARAM);
        if !state.best_hwnd.is_null() {
            if IsWindowVisible(state.best_hwnd) == 0 {
                ShowWindow(state.best_hwnd, SW_SHOW);
            }
            if IsIconic(state.best_hwnd) != 0 {
                ShowWindow(state.best_hwnd, SW_RESTORE);
            }
            SetForegroundWindow(state.best_hwnd);
            return true;
        }
    }
    false
}

/// Restores and brings this process's main window to the foreground on Windows.
pub fn focus_current_process_window() {
    #[cfg(windows)]
    {
        let pid = unsafe { windows_sys::Win32::System::Threading::GetCurrentProcessId() };
        let _ = focus_process_window(pid);
    }
}

#[cfg(windows)]
fn focus_existing_window_by_title() {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, IsWindowVisible, SW_RESTORE, SW_SHOW, SetForegroundWindow,
        ShowWindow,
    };

    let title: Vec<u16> = OsStr::new("Siphon")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let hwnd = FindWindowW(null(), title.as_ptr());
        if !hwnd.is_null() {
            if IsWindowVisible(hwnd) == 0 {
                ShowWindow(hwnd, SW_SHOW);
            }
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            SetForegroundWindow(hwnd);
        }
    }
}

/// Ensures only one Siphon instance runs per user session. When an instance is
/// already running, forwards any incoming `magnet:` / `.torrent` payloads over
/// single-instance IPC, restores and focuses the existing window, and returns `None`.
pub fn acquire_single_instance_with_launch(launch: &LaunchArgs) -> Option<InstanceGuard> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::{
            Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError},
            System::Threading::CreateMutexW,
            UI::WindowsAndMessaging::AllowSetForegroundWindow,
        };

        let name: Vec<u16> = OsStr::new(r"Local\com.hammerscale.siphon.single-instance")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Some(InstanceGuard {
                handle: null_mut(),
                ipc: None,
            });
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            let should_focus = !launch.start_minimized || !launch.torrent_sources.is_empty();
            let payload = ForwardPayload {
                sources: launch.torrent_sources.clone(),
                focus: should_focus,
            };
            let forwarded_pid = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
                .ok()
                .and_then(|rt| {
                    rt.block_on(forward_to_pipe(&default_ipc_pipe_name(), &payload))
                        .ok()
                });
            if should_focus {
                if let Some(pid) = forwarded_pid {
                    unsafe {
                        AllowSetForegroundWindow(pid);
                    }
                    let _ = focus_process_window(pid);
                } else {
                    focus_existing_window_by_title();
                }
            }
            unsafe {
                CloseHandle(handle);
            }
            return None;
        }
        Some(InstanceGuard { handle, ipc: None })
    }
    #[cfg(not(windows))]
    {
        let _ = launch;
        Some(InstanceGuard {})
    }
}

/// Ensures only one Siphon instance runs per user session. When an instance is
/// already running, restores and focuses its window and returns `None`.
pub fn acquire_single_instance() -> Option<InstanceGuard> {
    acquire_single_instance_with_launch(&LaunchArgs::default())
}

/// Reads plain Unicode text from the system clipboard natively without
/// triggering WebView2's browser clipboard permission prompt.
pub fn read_clipboard_text() -> Option<String> {
    #[cfg(windows)]
    {
        use std::ptr::null_mut;
        use windows_sys::Win32::System::{
            DataExchange::{
                CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
            },
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
        };

        const CF_UNICODETEXT: u32 = 13;
        const MAX_CHARS: usize = 32 * 1024;

        unsafe {
            if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
                return None;
            }
            if OpenClipboard(null_mut()) == 0 {
                return None;
            }
            let result = (|| {
                let handle = GetClipboardData(CF_UNICODETEXT);
                if handle.is_null() {
                    return None;
                }
                let size_bytes = GlobalSize(handle);
                if size_bytes < std::mem::size_of::<u16>() {
                    return None;
                }
                let ptr = GlobalLock(handle) as *const u16;
                if ptr.is_null() {
                    return None;
                }
                let max_units = (size_bytes / std::mem::size_of::<u16>()).min(MAX_CHARS);
                let slice = std::slice::from_raw_parts(ptr, max_units);
                let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
                let text = String::from_utf16_lossy(&slice[..len]);
                GlobalUnlock(handle);
                Some(text)
            })();
            CloseClipboard();
            result
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Puts the computer to sleep.
pub fn sleep_system() -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Power::SetSuspendState;
        let ok = unsafe { SetSuspendState(false, false, false) };
        if !ok {
            return Err(format!(
                "Could not put PC to sleep: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err("Sleep is only supported on Windows".to_string())
    }
}

/// Enables or disables starting Siphon minimized to the system tray on Windows sign-in.
pub fn set_start_with_windows(enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::{
            Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
            System::Registry::{
                HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
                RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
            },
        };

        fn to_wide(value: &str) -> Vec<u16> {
            OsStr::new(value)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        }

        let subkey = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Run");
        let value_name = to_wide("Siphon");

        if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| format!("Could not locate Siphon executable: {e}"))?;
            let command_value = format!("\"{}\" --minimized", exe.display());
            let wide_value = to_wide(&command_value);
            let mut key: HKEY = null_mut();
            let status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    subkey.as_ptr(),
                    0,
                    null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE,
                    null(),
                    &mut key,
                    null_mut(),
                )
            };
            if status != ERROR_SUCCESS {
                return Err(format!(
                    "Could not enable startup with Windows: {}",
                    std::io::Error::from_raw_os_error(status as i32)
                ));
            }
            let byte_len = wide_value
                .len()
                .checked_mul(std::mem::size_of::<u16>())
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| "Startup command path is too long".to_string());
            let set_res = match byte_len {
                Ok(len) => {
                    let s = unsafe {
                        RegSetValueExW(
                            key,
                            value_name.as_ptr(),
                            0,
                            REG_SZ,
                            wide_value.as_ptr().cast::<u8>(),
                            len,
                        )
                    };
                    if s == ERROR_SUCCESS {
                        Ok(())
                    } else {
                        Err(format!(
                            "Could not enable startup with Windows: {}",
                            std::io::Error::from_raw_os_error(s as i32)
                        ))
                    }
                }
                Err(e) => Err(e),
            };
            unsafe { RegCloseKey(key) };
            set_res?;
        } else {
            let mut key: HKEY = null_mut();
            let status = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    subkey.as_ptr(),
                    0,
                    KEY_SET_VALUE,
                    &mut key,
                )
            };
            if status == ERROR_FILE_NOT_FOUND {
                return Ok(());
            }
            if status != ERROR_SUCCESS {
                return Err(format!(
                    "Could not disable startup with Windows: {}",
                    std::io::Error::from_raw_os_error(status as i32)
                ));
            }
            let del_status = unsafe { RegDeleteValueW(key, value_name.as_ptr()) };
            unsafe { RegCloseKey(key) };
            if del_status != ERROR_SUCCESS && del_status != ERROR_FILE_NOT_FOUND {
                return Err(format!(
                    "Could not disable startup with Windows: {}",
                    std::io::Error::from_raw_os_error(del_status as i32)
                ));
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Ok(())
    }
}

/// Match the native caption and icons to Siphon's main window on the UI thread.
pub fn style_native_titlebar(dark: bool, caption_rgb: (u8, u8, u8), text_rgb: (u8, u8, u8)) {
    #[cfg(windows)]
    caption::apply(dark, caption_rgb, text_rgb);
    #[cfg(not(windows))]
    let _ = (dark, caption_rgb, text_rgb);
}

#[cfg(windows)]
mod caption {
    use std::{cell::RefCell, collections::HashMap};
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Dwm::{
            DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmDefWindowProc,
            DwmSetWindowAttribute,
        },
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::{
            HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{
                DefWindowProcW, DestroyIcon, EnumThreadWindows, GetWindowTextW, HICON, HTCLOSE,
                HTMAXBUTTON, HTMINBUTTON, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR,
                LoadImageW, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SendMessageW,
                WM_DPICHANGED, WM_NCDESTROY, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCMOUSELEAVE,
                WM_SETICON,
            },
        },
    };

    struct Icon(HICON);

    impl Drop for Icon {
        fn drop(&mut self) {
            unsafe { DestroyIcon(self.0) };
        }
    }

    fn set_icons(hwnd: HWND) {
        // LR_SHARED can return the first size loaded for a resource. Keep one
        // owned handle per size alive until the UI thread exits instead.
        thread_local! {
            static ICONS: RefCell<HashMap<(i32, i32), Icon>> = RefCell::default();
        }
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        for (kind, cx, cy) in [
            (ICON_SMALL, SM_CXSMICON, SM_CYSMICON),
            (ICON_BIG, SM_CXICON, SM_CYICON),
        ] {
            let width = unsafe { GetSystemMetricsForDpi(cx, dpi) };
            let height = unsafe { GetSystemMetricsForDpi(cy, dpi) };
            let icon = ICONS.with_borrow_mut(|icons| {
                icons
                    .entry((width, height))
                    .or_insert_with(|| {
                        Icon(unsafe {
                            LoadImageW(
                                GetModuleHandleW(std::ptr::null()),
                                std::ptr::without_provenance::<u16>(1),
                                IMAGE_ICON,
                                width,
                                height,
                                LR_DEFAULTCOLOR,
                            )
                        })
                    })
                    .0
            });
            if !icon.is_null() {
                unsafe { SendMessageW(hwnd, WM_SETICON, kind as WPARAM, icon as LPARAM) };
            }
        }
    }

    unsafe extern "system" fn frame_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        _: usize,
    ) -> LRESULT {
        match msg {
            // GPUI 0.3 consumes caption presses even with a system title bar.
            // Let Windows track capture, cancellation and the pressed state.
            // WM_SYSCOMMAND and WM_CLOSE still reach GPUI normally.
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK
                if matches!(wparam as u32, HTMINBUTTON | HTMAXBUTTON | HTCLOSE) =>
            {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            WM_NCMOUSELEAVE => {
                // GPUI consumes this message too. Clear DWM's button highlight.
                let mut result = 0;
                unsafe { DwmDefWindowProc(hwnd, msg, wparam, lparam, &mut result) };
            }
            WM_DPICHANGED => set_icons(hwnd),
            WM_NCDESTROY => {
                unsafe { RemoveWindowSubclass(hwnd, Some(frame_proc), id) };
            }
            _ => {}
        }
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }

    pub(super) fn apply(dark: bool, caption: (u8, u8, u8), text: (u8, u8, u8)) {
        fn colorref((r, g, b): (u8, u8, u8)) -> u32 {
            u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16)
        }

        unsafe extern "system" fn find_main(hwnd: HWND, data: LPARAM) -> i32 {
            let mut title = [0u16; 8];
            let len = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) };
            if title[..len as usize]
                .iter()
                .copied()
                .eq("Siphon".encode_utf16())
            {
                unsafe { *(data as *mut HWND) = hwnd };
                return 0;
            }
            1
        }

        let mut hwnd: HWND = std::ptr::null_mut();
        // EnumThreadWindows calls find_main synchronously on the window's owner thread.
        unsafe {
            EnumThreadWindows(
                GetCurrentThreadId(),
                Some(find_main),
                (&raw mut hwnd) as LPARAM,
            )
        };
        if hwnd.is_null() {
            return;
        }
        for (attribute, value) in [
            (DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(dark)),
            (DWMWA_CAPTION_COLOR, colorref(caption)),
            (DWMWA_TEXT_COLOR, colorref(text)),
        ] {
            unsafe {
                DwmSetWindowAttribute(
                    hwnd,
                    attribute as u32,
                    (&raw const value).cast(),
                    std::mem::size_of::<u32>() as u32,
                );
            }
        }
        // Reapplying the same callback/id on appearance changes is idempotent.
        unsafe { SetWindowSubclass(hwnd, Some(frame_proc), 1, 0) };
        set_icons(hwnd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_launch_args_handles_magnet_torrent_minimized_and_ignores_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let torrent_a = dir.path().join("ubuntu.torrent");
        let torrent_upper = dir.path().join("MIXED.TORRENT");
        let torrent_dashed = dir.path().join("-leading-dash.torrent");
        let not_torrent = dir.path().join("notes.txt");
        let dir_named_torrent = dir.path().join("folder.torrent");
        std::fs::write(&torrent_a, b"d8:announce0:e").unwrap();
        std::fs::write(&torrent_upper, b"d8:announce0:e").unwrap();
        std::fs::write(&torrent_dashed, b"d8:announce0:e").unwrap();
        std::fs::write(&not_torrent, b"hello").unwrap();
        std::fs::create_dir(&dir_named_torrent).unwrap();
        let missing_torrent = dir.path().join("does-not-exist.torrent");

        let magnet_upper = "MAGNET:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Ubuntu";
        let magnet_normalized =
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Ubuntu";
        let magnet_v2 = "magnet:?xt.1=urn:btmh:1220abcdef&dn=V2";

        let args = vec![
            "--minimized".to_string(),
            "--unknown-flag".to_string(),
            "-v".to_string(),
            "magnet:".to_string(),
            "magnet:?".to_string(),
            "magnet:?dn=NoHash".to_string(),
            "magnet:?xt=urn:btih:abc with space".to_string(),
            "magnet:?xt=urn:btih:abc\nnewline".to_string(),
            magnet_upper.to_string(),
            magnet_normalized.to_string(), // duplicate should be ignored
            torrent_a.to_string_lossy().into_owned(),
            torrent_a.to_string_lossy().into_owned(), // duplicate path
            torrent_upper.to_string_lossy().into_owned(),
            not_torrent.to_string_lossy().into_owned(),
            dir_named_torrent.to_string_lossy().into_owned(),
            missing_torrent.to_string_lossy().into_owned(),
            magnet_v2.to_string(),
            "--".to_string(),
            torrent_dashed.to_string_lossy().into_owned(),
        ];

        let parsed = parse_launch_args(args);
        assert!(parsed.start_minimized);
        assert_eq!(parsed.torrent_sources.len(), 5);
        assert_eq!(parsed.torrent_sources[0], magnet_normalized);
        assert_eq!(
            parsed.torrent_sources[1],
            normalize_existing_path(&torrent_a).to_string_lossy()
        );
        assert_eq!(
            parsed.torrent_sources[2],
            normalize_existing_path(&torrent_upper).to_string_lossy()
        );
        assert_eq!(parsed.torrent_sources[3], magnet_v2);
        assert_eq!(
            parsed.torrent_sources[4],
            normalize_existing_path(&torrent_dashed).to_string_lossy()
        );

        // `--minimized` after `--` is not parsed as a flag, and oversized magnets are rejected.
        let oversized_magnet = format!(
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn={}",
            "a".repeat(MAX_INCOMING_SOURCE_BYTES)
        );
        let after_dash = parse_launch_args(["--", "--minimized", &oversized_magnet]);
        assert!(!after_dash.start_minimized);
        assert!(after_dash.torrent_sources.is_empty());

        // Relative `.torrent` paths are normalized to absolute paths and deduplicated
        // case-insensitively on Windows.
        let cwd = std::env::current_dir().unwrap();
        let rel_dir = tempfile::tempdir_in(&cwd).unwrap();
        let rel_file = rel_dir.path().join("RelSample.torrent");
        std::fs::write(&rel_file, b"d8:announce0:e").unwrap();
        let rel_arg = rel_file.strip_prefix(&cwd).unwrap();
        let expected_abs = normalize_existing_path(&rel_file)
            .to_string_lossy()
            .into_owned();
        let rel_lower = rel_arg.to_string_lossy().to_ascii_lowercase();
        let parsed_rel = parse_launch_args([rel_arg.to_string_lossy().into_owned(), rel_lower]);
        assert_eq!(parsed_rel.torrent_sources, vec![expected_abs]);
    }

    #[test]
    fn pending_launches_queue_sanitizes_deduplicates_and_drains() {
        let _ = take_pending_launches();
        let dir = tempfile::tempdir().unwrap();
        let torrent = dir.path().join("sample.torrent");
        std::fs::write(&torrent, b"d8:announce0:e").unwrap();
        let torrent_str = torrent.to_string_lossy().into_owned();
        let expected_torrent = normalize_existing_path(&torrent)
            .to_string_lossy()
            .into_owned();

        push_pending_launches(
            vec![
                "MAGNET:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_string(),
                "invalid-arg".to_string(),
                torrent_str.clone(),
            ],
            false,
        );
        push_pending_launches(
            vec![
                "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_string(),
                torrent_str,
            ],
            true,
        );

        let drained = take_pending_launches();
        assert!(drained.focus_requested);
        assert_eq!(
            drained.torrent_sources,
            vec![
                "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_string(),
                expected_torrent,
            ]
        );
        assert_eq!(take_pending_launches(), PendingLaunches::default());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn ipc_forwards_magnet_and_torrent_payloads_and_rejects_malformed() {
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
        use tokio::net::windows::named_pipe::ClientOptions;

        let dir = tempfile::tempdir().unwrap();
        let torrent = dir.path().join("debian.torrent");
        std::fs::write(&torrent, b"d8:announce0:e").unwrap();
        let expected_torrent = normalize_existing_path(&torrent)
            .to_string_lossy()
            .into_owned();

        let nonce: u64 = rand::random();
        let pipe_name = format!(
            r"\\.\pipe\com.hammerscale.siphon.test.{}.{nonce:016x}",
            std::process::id()
        );

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(Vec<String>, bool)>();
        let guard = start_ipc_server_on(
            pipe_name.clone(),
            &tokio::runtime::Handle::current(),
            std::sync::Arc::new(move |sources, focus| {
                let _ = tx.send((sources, focus));
            }),
        )
        .unwrap();

        // 1. Valid magnet + valid .torrent + invalid items get sanitized on the server side.
        let pid = forward_to_pipe(
            &pipe_name,
            &ForwardPayload {
                sources: vec![
                    "MAGNET:?xt=urn:btih:abcdef0123456789abcdef0123456789abcdef01".to_string(),
                    torrent.to_string_lossy().into_owned(),
                    "magnet:invalid".to_string(),
                    dir.path()
                        .join("missing.torrent")
                        .to_string_lossy()
                        .into_owned(),
                ],
                focus: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(pid, std::process::id());
        let (sources, focus) = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(focus);
        assert_eq!(
            sources,
            vec![
                "magnet:?xt=urn:btih:abcdef0123456789abcdef0123456789abcdef01".to_string(),
                expected_torrent.clone(),
            ]
        );

        // 2. Focus-only launch (no sources).
        let pid = forward_to_pipe(
            &pipe_name,
            &ForwardPayload {
                sources: Vec::new(),
                focus: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(pid, std::process::id());
        let (sources, focus) = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(focus);
        assert!(sources.is_empty());

        // 3. Malformed JSON is rejected cleanly with ERR\n.
        let mut bad_client = ClientOptions::new().open(&pipe_name).unwrap();
        bad_client.write_all(b"{not valid json\n").await.unwrap();
        bad_client.flush().await.unwrap();
        let mut resp = String::new();
        BufReader::new(&mut bad_client)
            .read_line(&mut resp)
            .await
            .unwrap();
        assert_eq!(resp.trim(), "ERR");
        drop(bad_client);

        // 4. Oversized payload (> MAX_IPC_MESSAGE_BYTES) is rejected cleanly with ERR\n.
        let mut big_client = ClientOptions::new().open(&pipe_name).unwrap();
        let oversized = vec![b'a'; MAX_IPC_MESSAGE_BYTES + 128];
        let _ = big_client.write_all(&oversized).await;
        let _ = big_client.write_all(b"\n").await;
        let _ = big_client.flush().await;
        let mut resp = String::new();
        let _ = BufReader::new(&mut big_client).read_line(&mut resp).await;
        assert_eq!(resp.trim(), "ERR");
        drop(big_client);

        // 5. Server remains healthy after bad clients and accepts another valid request.
        let pid = forward_to_pipe(
            &pipe_name,
            &ForwardPayload {
                sources: vec![torrent.to_string_lossy().into_owned()],
                focus: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(pid, std::process::id());
        let (sources, focus) = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(!focus);
        assert_eq!(sources, vec![expected_torrent]);

        drop(guard);

        // 6. Client fails cleanly with timeout/not-found when no server is listening.
        let missing_pipe = format!(
            r"\\.\pipe\com.hammerscale.siphon.absent.{}.{nonce:016x}",
            std::process::id()
        );
        let err = forward_to_pipe_with_timeout(
            &missing_pipe,
            &ForwardPayload {
                sources: Vec::new(),
                focus: true,
            },
            std::time::Duration::from_millis(60),
        )
        .await
        .unwrap_err();
        assert_eq!(err.raw_os_error(), Some(2));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn ipc_handles_concurrent_burst_duplicate_bind_and_framing_edges() {
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
        use tokio::net::windows::named_pipe::ClientOptions;

        let nonce: u64 = rand::random();
        let pipe_name = format!(
            r"\\.\pipe\com.hammerscale.siphon.burst.{}.{nonce:016x}",
            std::process::id()
        );

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<String>>();
        let guard = start_ipc_server_on(
            pipe_name.clone(),
            &tokio::runtime::Handle::current(),
            std::sync::Arc::new(move |sources, _focus| {
                let _ = tx.send(sources);
            }),
        )
        .unwrap();

        // Duplicate `first_pipe_instance(true)` server on the same pipe name must fail.
        assert!(
            start_ipc_server_on(
                pipe_name.clone(),
                &tokio::runtime::Handle::current(),
                std::sync::Arc::new(|_, _| {}),
            )
            .is_err()
        );

        // Concurrent burst exceeding MAX_CONCURRENT_IPC_CLIENTS must not drop payloads.
        let burst = MAX_CONCURRENT_IPC_CLIENTS + 4;
        let futures = (0..burst).map(|i| {
            let pipe = pipe_name.clone();
            let magnet = format!("magnet:?xt=urn:btih:{i:040x}");
            async move {
                forward_to_pipe(
                    &pipe,
                    &ForwardPayload {
                        sources: vec![magnet],
                        focus: true,
                    },
                )
                .await
            }
        });
        let results = futures_util::future::join_all(futures).await;
        for res in results {
            assert_eq!(res.unwrap(), std::process::id());
        }

        let mut received = HashSet::new();
        for _ in 0..burst {
            let batch = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(batch.len(), 1);
            received.insert(batch[0].clone());
        }
        assert_eq!(received.len(), burst);

        // Invalid UTF-8 payload is rejected cleanly with ERR\n.
        let mut bad_utf8 = ClientOptions::new().open(&pipe_name).unwrap();
        bad_utf8.write_all(&[0xff, 0xfe, b'\n']).await.unwrap();
        bad_utf8.flush().await.unwrap();
        let mut resp = String::new();
        BufReader::new(&mut bad_utf8)
            .read_line(&mut resp)
            .await
            .unwrap();
        assert_eq!(resp.trim(), "ERR");
        drop(bad_utf8);

        drop(guard);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn forwarded_torrent_file_adds_cleanly_to_torrent_manager() {
        use librqbit::{
            CreateTorrentOptions, Session, SessionOptions, create_torrent,
            spawn_utils::BlockingSpawner,
        };

        let root = tempfile::tempdir().unwrap();
        let src_dir = root.path().join("content");
        let dl_dir = root.path().join("downloads");
        let session_dir = root.path().join("session");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dl_dir).unwrap();
        std::fs::create_dir_all(&session_dir).unwrap();
        std::fs::write(src_dir.join("hello.txt"), b"siphon-association-test").unwrap();

        let created = create_torrent(
            &src_dir,
            CreateTorrentOptions::default(),
            &BlockingSpawner::new(1),
        )
        .await
        .unwrap();
        let torrent_path = root.path().join("hello.torrent");
        std::fs::write(&torrent_path, created.as_bytes().unwrap()).unwrap();

        let launch = parse_launch_args([torrent_path.as_os_str()]);
        assert_eq!(launch.torrent_sources.len(), 1);

        let nonce: u64 = rand::random();
        let pipe_name = format!(
            r"\\.\pipe\com.hammerscale.siphon.e2e.{}.{nonce:016x}",
            std::process::id()
        );
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<String>>();
        let guard = start_ipc_server_on(
            pipe_name.clone(),
            &tokio::runtime::Handle::current(),
            std::sync::Arc::new(move |sources, _focus| {
                let _ = tx.send(sources);
            }),
        )
        .unwrap();

        forward_to_pipe(
            &pipe_name,
            &ForwardPayload {
                sources: launch.torrent_sources,
                focus: true,
            },
        )
        .await
        .unwrap();
        let received = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        drop(guard);
        assert_eq!(received.len(), 1);

        let manager = crate::torrents::TorrentManager::default();
        let session = Session::new_with_opts(
            session_dir.clone(),
            SessionOptions {
                dht: None,
                disable_trackers: true,
                disable_local_service_discovery: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        manager.attach_test_session(session, session_dir).await;

        let item = manager
            .add(
                &received[0],
                Some(dl_dir.to_string_lossy().into_owned()),
                true,
                None,
                None,
                false,
            )
            .await
            .unwrap();
        assert_eq!(item.name, "content");
        manager.shutdown().await;
    }
}
