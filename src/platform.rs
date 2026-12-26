use std::path::Path;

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

/// Holds the single-instance OS lock for the lifetime of the app process.
pub struct InstanceGuard {
    #[cfg(windows)]
    handle: *mut std::ffi::c_void,
}

#[cfg(windows)]
unsafe impl Send for InstanceGuard {}

#[cfg(windows)]
impl Drop for InstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.handle);
            }
        }
    }
}

/// Ensures only one Siphon instance runs per user session. When an instance is
/// already running, restores and focuses its window and returns `None`.
pub fn acquire_single_instance() -> Option<InstanceGuard> {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::{
            Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError},
            System::Threading::CreateMutexW,
            UI::WindowsAndMessaging::{
                FindWindowW, IsIconic, IsWindowVisible, SW_RESTORE, SW_SHOW, SetForegroundWindow,
                ShowWindow,
            },
        };

        let name: Vec<u16> = OsStr::new(r"Local\com.hammerscale.siphon.single-instance")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Some(InstanceGuard { handle: null_mut() });
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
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
                CloseHandle(handle);
            }
            return None;
        }
        Some(InstanceGuard { handle })
    }
    #[cfg(not(windows))]
    {
        Some(InstanceGuard {})
    }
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

/// Styles top-level Windows titlebars belonging to this process to match
/// Siphon's active light/dark gray sidebar palette (Windows 11 DWM caption
/// color + immersive dark mode) and sets the native small/big window icons.
/// No-op on non-Windows or headless tests.
pub fn style_native_titlebar(dark: bool, caption_rgb: (u8, u8, u8), text_rgb: (u8, u8, u8)) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::{HWND, LPARAM},
            Graphics::Dwm::{
                DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
                DwmSetWindowAttribute,
            },
            System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentProcessId},
            UI::WindowsAndMessaging::{
                EnumWindows, GetSystemMetrics, GetWindowThreadProcessId, ICON_BIG, ICON_SMALL,
                IMAGE_ICON, LR_SHARED, LoadImageW, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON,
                SendMessageW, WM_SETICON,
            },
        };

        #[repr(C)]
        struct Params {
            pid: u32,
            dark: i32,
            caption: u32,
            text: u32,
            icon_small: *mut std::ffi::c_void,
            icon_big: *mut std::ffi::c_void,
        }

        fn colorref((r, g, b): (u8, u8, u8)) -> u32 {
            u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16)
        }

        unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> i32 {
            let params = unsafe { &*(lparam as *const Params) };
            let mut window_pid = 0u32;
            unsafe { GetWindowThreadProcessId(hwnd, &mut window_pid) };
            if window_pid == params.pid {
                unsafe {
                    DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                        (&params.dark as *const i32).cast(),
                        std::mem::size_of::<i32>() as u32,
                    );
                    DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_CAPTION_COLOR as u32,
                        (&params.caption as *const u32).cast(),
                        std::mem::size_of::<u32>() as u32,
                    );
                    DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_TEXT_COLOR as u32,
                        (&params.text as *const u32).cast(),
                        std::mem::size_of::<u32>() as u32,
                    );
                    if !params.icon_small.is_null() {
                        SendMessageW(
                            hwnd,
                            WM_SETICON,
                            ICON_SMALL as usize,
                            params.icon_small as isize,
                        );
                    }
                    if !params.icon_big.is_null() {
                        SendMessageW(
                            hwnd,
                            WM_SETICON,
                            ICON_BIG as usize,
                            params.icon_big as isize,
                        );
                    }
                }
            }
            1
        }

        let module = unsafe { GetModuleHandleW(std::ptr::null()) };
        let icon_resource = std::ptr::without_provenance::<u16>(1);
        let icon_small = unsafe {
            LoadImageW(
                module,
                icon_resource,
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_SHARED,
            )
        };
        let icon_big = unsafe {
            LoadImageW(
                module,
                icon_resource,
                IMAGE_ICON,
                GetSystemMetrics(SM_CXICON),
                GetSystemMetrics(SM_CYICON),
                LR_SHARED,
            )
        };
        let params = Params {
            pid: unsafe { GetCurrentProcessId() },
            dark: i32::from(dark),
            caption: colorref(caption_rgb),
            text: colorref(text_rgb),
            icon_small,
            icon_big,
        };
        unsafe {
            EnumWindows(Some(callback), (&params as *const Params) as LPARAM);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (dark, caption_rgb, text_rgb);
    }
}
