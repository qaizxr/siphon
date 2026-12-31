//! Siphon release discovery, signed in-app update staging, and silent installer handoff.

use crate::{dependencies, prefs};
use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use futures_util::StreamExt;
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex as AsyncMutex;

const RELEASE_API: &str = "https://api.github.com/repos/qaizxr/siphon/releases/latest";
const RELEASES: &str = "https://github.com/qaizxr/siphon/releases";
const MAX_RELEASE_BYTES: usize = 4 * 1024 * 1024;
const MAX_CHECKSUM_BYTES: usize = 4 * 1024;
const MAX_SIGNATURE_BYTES: usize = 4 * 1024;
const MAX_INSTALLER_BYTES: u64 = 256 * 1024 * 1024;
const METADATA_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(1800);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
const PROGRESS_MIN_STEP_BYTES: u64 = 128 * 1024;
const DISMISSED: &str = "dismissed-update";
const UPDATES_DIR: &str = "updates";
const USER_AGENT: &str = concat!("Siphon/", env!("CARGO_PKG_VERSION"));

/// Base64-encoded 32-byte raw Ed25519 public key used to verify release
/// checksum signatures (`Siphon-<version>-Setup-x64.exe.sha256.sig`).
///
/// Populated either at build time via `SIPHON_UPDATE_PUBLIC_KEY` (e.g. from a
/// GitHub Actions repository variable) or by committing the public key string
/// here. When unset, Siphon fails closed for in-app execution and falls back to
/// opening the official GitHub release or installer URL in the browser.
const EMBEDDED_PUBLIC_KEY_B64: &str = "";

static SCHEDULED_INSTALL: Mutex<Option<StagedUpdate>> = Mutex::new(None);

fn update_lock() -> &'static Arc<AsyncMutex<()>> {
    static LOCK: OnceLock<Arc<AsyncMutex<()>>> = OnceLock::new();
    LOCK.get_or_init(|| Arc::new(AsyncMutex::new(())))
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedPackage {
    pub filename: String,
    pub installer_url: String,
    pub checksum_url: String,
    pub signature_url: String,
    pub size: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct Update {
    version: Version,
    url: String,
    installer: bool,
    signed_package: Option<SignedPackage>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedUpdate {
    pub version: Version,
    pub filename: String,
    pub installer_path: PathBuf,
    pub sha256: String,
    checksum_bytes: Vec<u8>,
    signature_text: String,
}

impl Update {
    pub fn version(&self) -> &Version {
        &self.version
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn has_installer(&self) -> bool {
        self.installer
    }

    pub fn has_signed_package(&self) -> bool {
        self.signed_package.is_some()
    }

    pub fn signed_package(&self) -> Option<&SignedPackage> {
        self.signed_package.as_ref()
    }

    /// Returns `true` when this update can be downloaded, cryptographically
    /// verified, and installed silently in-app on this machine.
    pub fn can_in_app_update(&self) -> bool {
        self.can_in_app_update_with(
            configured_public_key().is_some(),
            installed_app_dir().is_some(),
        )
    }

    pub fn can_in_app_update_with(&self, has_public_key: bool, is_installed: bool) -> bool {
        self.signed_package.is_some() && has_public_key && is_installed
    }

    /// Remember an explicit dismissal across launches, including opening the link.
    pub fn dismiss(&self) -> Result<(), String> {
        self.dismiss_to(&dismissed_path())
    }

    fn dismiss_to(&self, path: &Path) -> Result<(), String> {
        prefs::atomic_write_bytes(path, self.version.to_string().as_bytes())
    }

    /// Parse a GitHub release without trusting links from the response.
    pub fn from_metadata(body: &[u8]) -> Result<Option<Self>, String> {
        parse_release(body, env!("CARGO_PKG_VERSION"))
    }
}

pub fn parse_public_key_b64(encoded: &str) -> Result<[u8; 32], String> {
    let trimmed = encoded.trim();
    if trimmed.is_empty() {
        return Err("Update public key is empty.".into());
    }
    let decoded = BASE64_STANDARD
        .decode(trimmed)
        .map_err(|e| format!("Invalid base64 update public key: {e}"))?;
    decoded
        .try_into()
        .map_err(|_| "Update public key must decode to exactly 32 bytes.".into())
}

pub fn configured_public_key() -> Option<[u8; 32]> {
    let raw = option_env!("SIPHON_UPDATE_PUBLIC_KEY")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let embedded = EMBEDDED_PUBLIC_KEY_B64.trim();
            (!embedded.is_empty()).then_some(embedded)
        })?;
    match parse_public_key_b64(raw) {
        Ok(key) => Some(key),
        Err(err) => {
            log::error!("Ignoring invalid configured update public key: {err}");
            None
        }
    }
}

fn is_inno_uninstaller_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    bytes.len() == 12
        && lower.starts_with("unins")
        && lower.ends_with(".exe")
        && bytes[5..8].iter().all(u8::is_ascii_digit)
}

fn has_inno_uninstaller(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry
            .file_name()
            .to_str()
            .is_some_and(is_inno_uninstaller_name)
            && entry.file_type().is_ok_and(|ft| ft.is_file())
    })
}

fn normalize_dir_for_compare(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy().replace('/', "\\");
    let stripped = if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(plain) = text.strip_prefix(r"\\?\") {
        plain.to_string()
    } else {
        text
    };
    let trimmed = if stripped.len() > 3 {
        stripped.trim_end_matches('\\')
    } else {
        stripped.as_str()
    };
    if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_string()
    }
}

fn paths_match_install_dir(exe_dir: &Path, registered_location: &Path) -> bool {
    normalize_dir_for_compare(exe_dir) == normalize_dir_for_compare(registered_location)
}

#[cfg(windows)]
fn registered_inno_install_location() -> Option<PathBuf> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::ERROR_SUCCESS,
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_EXPAND_SZ, REG_SZ, RegCloseKey,
            RegOpenKeyExW, RegQueryValueExW,
        },
    };

    const MAX_VALUE_BYTES: u32 = 16 * 1024;
    let subkey: Vec<u16> = OsStr::new(
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall\com.hammerscale.siphon_is1",
    )
    .encode_wide()
    .chain(std::iter::once(0))
    .collect();
    let value_name: Vec<u16> = OsStr::new("InstallLocation")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut key: HKEY = null_mut();
    let open_status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if open_status != ERROR_SUCCESS || key.is_null() {
        return None;
    }

    let result = (|| {
        let mut kind = 0u32;
        let mut byte_len = 0u32;
        let query_len = unsafe {
            RegQueryValueExW(
                key,
                value_name.as_ptr(),
                null(),
                &mut kind,
                null_mut(),
                &mut byte_len,
            )
        };
        if query_len != ERROR_SUCCESS
            || (kind != REG_SZ && kind != REG_EXPAND_SZ)
            || !(2..=MAX_VALUE_BYTES).contains(&byte_len)
        {
            return None;
        }
        let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
        let query_val = unsafe {
            RegQueryValueExW(
                key,
                value_name.as_ptr(),
                null(),
                &mut kind,
                buf.as_mut_ptr().cast::<u8>(),
                &mut byte_len,
            )
        };
        if query_val != ERROR_SUCCESS || (kind != REG_SZ && kind != REG_EXPAND_SZ) {
            return None;
        }
        let units = (byte_len as usize / 2).min(buf.len());
        let len = buf[..units].iter().position(|&c| c == 0).unwrap_or(units);
        let text = String::from_utf16_lossy(&buf[..len]).trim().to_string();
        (!text.is_empty()).then(|| PathBuf::from(text))
    })();

    unsafe { RegCloseKey(key) };
    result
}

/// Returns the installation directory when Siphon is running from its own
/// per-user Windows Inno Setup installation (rather than `cargo run`, a
/// portable copy, or another application's directory).
pub fn installed_app_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?.to_path_buf();
        dir.parent()?;
        let registered = registered_inno_install_location()?;
        (paths_match_install_dir(&dir, &registered) && has_inno_uninstaller(&dir)).then_some(dir)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn parse_release(body: &[u8], installed: &str) -> Result<Option<Update>, String> {
    let release: Release = serde_json::from_slice(body).map_err(|e| e.to_string())?;
    let tag = &release.tag_name;
    let version =
        Version::parse(tag.strip_prefix('v').unwrap_or(tag)).map_err(|e| e.to_string())?;
    if release.draft || release.prerelease || !version.pre.is_empty() {
        return Err("Expected a stable Siphon release.".into());
    }
    let installed = Version::parse(installed).map_err(|e| e.to_string())?;
    if !version.cmp_precedence(&installed).is_gt() {
        return Ok(None);
    }

    // SemVer restricts the tag to a single safe path segment. Construct all
    // destinations locally and require exact matches in the release metadata.
    let name = format!("Siphon-{version}-Setup-x64.exe");
    let download = format!("{RELEASES}/download/{tag}/{name}");
    let checksum_name = format!("{name}.sha256");
    let checksum_url = format!("{RELEASES}/download/{tag}/{checksum_name}");
    let signature_name = format!("{name}.sha256.sig");
    let signature_url = format!("{RELEASES}/download/{tag}/{signature_name}");

    let installer_asset = release
        .assets
        .iter()
        .find(|asset| asset.name == name && asset.browser_download_url == download);
    let has_checksum = release
        .assets
        .iter()
        .any(|asset| asset.name == checksum_name && asset.browser_download_url == checksum_url);
    let has_signature = release
        .assets
        .iter()
        .any(|asset| asset.name == signature_name && asset.browser_download_url == signature_url);

    let installer = installer_asset.is_some();
    let signed_package = installer_asset
        .filter(|_| has_checksum && has_signature)
        .map(|asset| SignedPackage {
            filename: name,
            installer_url: download.clone(),
            checksum_url,
            signature_url,
            size: asset
                .size
                .filter(|&size| size > 0 && size <= MAX_INSTALLER_BYTES),
        });

    let url = if installer {
        download
    } else {
        format!("{RELEASES}/tag/{tag}")
    };
    Ok(Some(Update {
        version,
        url,
        installer,
        signed_package,
    }))
}

fn dismissed_path() -> PathBuf {
    prefs::storage_dir().join(DISMISSED)
}

fn updates_dir() -> PathBuf {
    prefs::storage_dir().join(UPDATES_DIR)
}

fn is_dismissed(path: &Path, version: &Version) -> bool {
    fs::read_to_string(path).is_ok_and(|saved| saved.trim() == version.to_string())
}

fn is_allowed_asset_redirect(url: &reqwest::Url) -> bool {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    host == "github.com"
        || host == "githubusercontent.com"
        || host.ends_with(".githubusercontent.com")
}

fn asset_http_client() -> Result<reqwest::Client, String> {
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            attempt.error("Too many redirects while downloading update.")
        } else if !is_allowed_asset_redirect(attempt.url()) {
            attempt.error("Blocked unexpected redirect host while downloading update.")
        } else {
            attempt.follow()
        }
    });
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(30))
        .redirect(policy)
        .build()
        .map_err(|e| format!("Could not prepare update download client: {e}"))
}

fn read_file_capped(path: &Path, max_bytes: usize, label: &str) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| format!("Could not open {label}: {e}"))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("Could not inspect {label}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{label} is not a regular file."));
    }
    if meta.len() > max_bytes as u64 {
        return Err(format!("{label} exceeded maximum allowed size."));
    }
    let mut out = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut out)
        .map_err(|e| format!("Could not read {label}: {e}"))?;
    if out.len() > max_bytes {
        return Err(format!("{label} exceeded maximum allowed size."));
    }
    Ok(out)
}

pub fn verify_checksum_signature(
    checksum_bytes: &[u8],
    signature_text: &str,
    public_key: &[u8; 32],
) -> Result<(), String> {
    if checksum_bytes.is_empty() || checksum_bytes.len() > MAX_CHECKSUM_BYTES {
        return Err("Update checksum payload has an invalid size.".into());
    }
    if signature_text.len() > MAX_SIGNATURE_BYTES {
        return Err("Update signature payload exceeded maximum allowed size.".into());
    }
    let sig_bytes = BASE64_STANDARD
        .decode(signature_text.trim())
        .map_err(|_| "Update signature is not valid base64.".to_string())?;
    if sig_bytes.len() != 64 {
        return Err("Update signature must be 64 bytes.".into());
    }
    let verifier = UnparsedPublicKey::new(&ED25519, public_key);
    verifier
        .verify(checksum_bytes, &sig_bytes)
        .map_err(|_| "Update signature verification failed.".to_string())
}

pub fn parse_signed_checksum(
    checksum_bytes: &[u8],
    expected_filename: &str,
) -> Result<String, String> {
    let text = std::str::from_utf8(checksum_bytes)
        .map_err(|_| "Update checksum file is not valid UTF-8.".to_string())?;
    let mut matched: Option<String> = None;
    let mut non_empty_lines = 0usize;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        non_empty_lines += 1;
        if non_empty_lines > 1 {
            return Err("Update checksum file contains unexpected extra entries.".into());
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            return Err("Update checksum entry is malformed.".into());
        };
        let Some(name_token) = parts.next() else {
            return Err("Update checksum entry is missing filename.".into());
        };
        if parts.next().is_some() {
            return Err("Update checksum entry has unexpected trailing tokens.".into());
        }
        let name = name_token.trim_start_matches('*');
        if name != expected_filename {
            return Err("Update checksum filename does not match expected installer.".into());
        }
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Update checksum is not a valid SHA-256 hex digest.".into());
        }
        matched = Some(hash.to_ascii_lowercase());
    }
    matched.ok_or_else(|| "Update checksum file is empty.".into())
}

fn open_installer_locked_read(path: &Path) -> Result<File, String> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        // Allow concurrent readers / CreateProcessW image mapping while blocking
        // any writer or deleter from mutating the file between verification and launch.
        opts.share_mode(FILE_SHARE_READ);
    }
    opts.open(path)
        .map_err(|e| format!("Could not open staged installer: {e}"))
}

fn sha256_open_file_capped(file: &mut File, max_bytes: u64) -> Result<String, String> {
    let meta = file
        .metadata()
        .map_err(|e| format!("Could not inspect staged installer: {e}"))?;
    if !meta.is_file() {
        return Err("Staged installer is not a regular file.".into());
    }
    if meta.len() == 0 || meta.len() > max_bytes {
        return Err("Staged installer has an invalid file size.".into());
    }
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|e| format!("Could not read staged installer: {e}"))?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        if total > max_bytes {
            return Err("Staged installer exceeded maximum allowed size.".into());
        }
        hasher.update(&buf[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn sha256_file_capped(path: &Path, max_bytes: u64) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("Could not open staged installer: {e}"))?;
    sha256_open_file_capped(&mut file, max_bytes)
}

fn verify_and_lock_staged_file(
    installer_path: &Path,
    checksum_bytes: &[u8],
    signature_text: &str,
    expected_filename: &str,
    public_key: &[u8; 32],
) -> Result<(String, File), String> {
    verify_checksum_signature(checksum_bytes, signature_text, public_key)?;
    let expected_sha256 = parse_signed_checksum(checksum_bytes, expected_filename)?;
    let mut locked = open_installer_locked_read(installer_path)?;
    let actual_sha256 = sha256_open_file_capped(&mut locked, MAX_INSTALLER_BYTES)?;
    if actual_sha256 != expected_sha256 {
        return Err("Staged installer failed SHA-256 verification.".into());
    }
    Ok((expected_sha256, locked))
}

pub fn verify_staged_files(
    installer_path: &Path,
    checksum_bytes: &[u8],
    signature_text: &str,
    expected_filename: &str,
    public_key: &[u8; 32],
) -> Result<String, String> {
    verify_checksum_signature(checksum_bytes, signature_text, public_key)?;
    let expected_sha256 = parse_signed_checksum(checksum_bytes, expected_filename)?;
    let actual_sha256 = sha256_file_capped(installer_path, MAX_INSTALLER_BYTES)?;
    if actual_sha256 != expected_sha256 {
        return Err("Staged installer failed SHA-256 verification.".into());
    }
    Ok(expected_sha256)
}

fn staged_paths(dir: &Path, filename: &str) -> (PathBuf, PathBuf, PathBuf) {
    let installer = dir.join(filename);
    let checksum = dir.join(format!("{filename}.sha256"));
    let signature = dir.join(format!("{filename}.sha256.sig"));
    (installer, checksum, signature)
}

/// Verifies a previously staged installer inside `dir` against `public_key`.
pub fn find_staged_in_dir_with_key(
    dir: &Path,
    update: &Update,
    public_key: &[u8; 32],
) -> Option<StagedUpdate> {
    let pkg = update.signed_package()?;
    let (installer_path, checksum_path, signature_path) = staged_paths(dir, &pkg.filename);
    if !installer_path.is_file() || !checksum_path.is_file() || !signature_path.is_file() {
        return None;
    }
    let checksum_bytes =
        read_file_capped(&checksum_path, MAX_CHECKSUM_BYTES, "staged checksum").ok()?;
    let signature_bytes =
        read_file_capped(&signature_path, MAX_SIGNATURE_BYTES, "staged signature").ok()?;
    let signature_text = String::from_utf8(signature_bytes).ok()?;
    let sha256 = verify_staged_files(
        &installer_path,
        &checksum_bytes,
        &signature_text,
        &pkg.filename,
        public_key,
    )
    .ok()?;
    Some(StagedUpdate {
        version: update.version().clone(),
        filename: pkg.filename.clone(),
        installer_path,
        sha256,
        checksum_bytes,
        signature_text,
    })
}

/// Checks if a verified staged installer for `update` is already present on disk.
pub async fn find_staged_update(update: &Update) -> Option<StagedUpdate> {
    let pubkey = configured_public_key()?;
    if installed_app_dir().is_none() || update.signed_package().is_none() {
        return None;
    }
    let update = update.clone();
    let dir = updates_dir();
    tokio::task::spawn_blocking(move || find_staged_in_dir_with_key(&dir, &update, &pubkey))
        .await
        .ok()
        .flatten()
}

/// Re-verifies a staged update before quitting so verification failures can be
/// surfaced in-app instead of terminating silently.
pub async fn verify_staged_before_restart(staged: &StagedUpdate) -> Result<(), String> {
    let pubkey = configured_public_key()
        .ok_or_else(|| "Update verification key is not configured.".to_string())?;
    let _install_dir = installed_app_dir()
        .ok_or_else(|| "Siphon is not running from an installed directory.".to_string())?;
    let current = Version::parse(env!("CARGO_PKG_VERSION"))
        .map_err(|e| format!("Invalid current version: {e}"))?;
    let staged = staged.clone();
    tokio::task::spawn_blocking(move || {
        verify_staged_for_launch(&staged, &current, &pubkey).map(|_| ())
    })
    .await
    .map_err(|e| format!("Could not verify staged update: {e}"))?
}

fn parse_staged_filename_version(name: &str) -> Option<Version> {
    let stem = name
        .strip_suffix(".sha256.sig")
        .or_else(|| name.strip_suffix(".sha256"))
        .unwrap_or(name);
    let inner = stem
        .strip_prefix("Siphon-")?
        .strip_suffix("-Setup-x64.exe")?;
    Version::parse(inner).ok()
}

fn cleanup_updates_dir(
    dir: &Path,
    current: &Version,
    keep: Option<&Version>,
    min_unknown_age: Duration,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !entry.file_type().is_ok_and(|ft| ft.is_file()) {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        match parse_staged_filename_version(&name) {
            Some(ver) => {
                let keep_this = keep.is_some_and(|k| *k == ver);
                if !keep_this && (!ver.cmp_precedence(current).is_gt() || keep.is_some()) {
                    let _ = fs::remove_file(&path);
                }
            }
            None => {
                // Remove leftover partial/temp files from interrupted downloads,
                // skipping freshly created temp files that may belong to an active download.
                let stale = min_unknown_age.is_zero()
                    || entry
                        .metadata()
                        .ok()
                        .and_then(|meta| meta.modified().ok())
                        .and_then(|modified| modified.elapsed().ok())
                        .is_some_and(|elapsed| elapsed >= min_unknown_age);
                if stale {
                    let _ = fs::remove_file(&path);
                }
            }
        }
    }
}

/// Removes staged installers for the current or older versions and any
/// leftover temporary files from interrupted update downloads.
pub fn cleanup_stale_updates() {
    let Ok(current) = Version::parse(env!("CARGO_PKG_VERSION")) else {
        return;
    };
    cleanup_updates_dir(&updates_dir(), &current, None, Duration::from_secs(600));
}

async fn fetch_asset_bytes(
    client: &reqwest::Client,
    url: &str,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, String> {
    let response = client
        .get(url)
        .timeout(METADATA_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("Could not fetch {label}: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("Could not fetch {label} ({}).", response.status()));
    }
    dependencies::read_response_capped(response, max_bytes, label).await
}

/// Downloads and cryptographically verifies the installer for `update`,
/// staging it inside `%LOCALAPPDATA%\Siphon\updates` ready for restart.
pub async fn download_update(
    update: &Update,
    on_progress: impl Fn(DownloadProgress) + Send + Sync + 'static,
) -> Result<StagedUpdate, String> {
    // Hold an owned mutex guard so that moving it into the final `spawn_blocking`
    // closure keeps the lock held until persistence and cleanup finish, even if
    // the caller cancels this async future mid-finalization.
    let guard = update_lock().clone().lock_owned().await;

    let pubkey = configured_public_key()
        .ok_or_else(|| "In-app update verification key is not configured.".to_string())?;
    if installed_app_dir().is_none() {
        return Err("In-app updates are only available for installed builds.".into());
    }
    let pkg = update
        .signed_package()
        .ok_or_else(|| "This release does not include a signed update package.".to_string())?
        .clone();

    let dir = updates_dir();
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| format!("Could not create updates directory: {e}"))?;

    let client = asset_http_client()?;
    let (checksum_bytes, signature_bytes) = tokio::try_join!(
        fetch_asset_bytes(
            &client,
            &pkg.checksum_url,
            MAX_CHECKSUM_BYTES,
            "update checksum"
        ),
        fetch_asset_bytes(
            &client,
            &pkg.signature_url,
            MAX_SIGNATURE_BYTES,
            "update signature"
        ),
    )?;

    let signature_text = String::from_utf8(signature_bytes)
        .map_err(|_| "Update signature is not valid UTF-8.".to_string())?;

    // Verify the Ed25519 signature over the checksum manifest BEFORE downloading
    // any installer bytes.
    verify_checksum_signature(&checksum_bytes, &signature_text, &pubkey)?;
    let expected_sha256 = parse_signed_checksum(&checksum_bytes, &pkg.filename)?;

    let (installer_path, checksum_path, signature_path) = staged_paths(&dir, &pkg.filename);
    if installer_path.is_file() {
        let existing_path = installer_path.clone();
        let matches = tokio::task::spawn_blocking(move || {
            sha256_file_capped(&existing_path, MAX_INSTALLER_BYTES)
        })
        .await
        .ok()
        .and_then(Result::ok)
        .is_some_and(|hash| hash == expected_sha256);

        if matches {
            let cs_path = checksum_path.clone();
            let cs_bytes = checksum_bytes.clone();
            let sig_path = signature_path.clone();
            let sig_bytes = signature_text.as_bytes().to_vec();
            let cleanup_dir = dir.clone();
            let keep_ver = update.version().clone();
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                let _guard = guard;
                prefs::atomic_write_bytes(&cs_path, &cs_bytes)?;
                prefs::atomic_write_bytes(&sig_path, &sig_bytes)?;
                if let Ok(current) = Version::parse(env!("CARGO_PKG_VERSION")) {
                    cleanup_updates_dir(&cleanup_dir, &current, Some(&keep_ver), Duration::ZERO);
                }
                Ok(())
            })
            .await
            .map_err(|e| format!("Could not finalize staged update: {e}"))??;
            return Ok(StagedUpdate {
                version: update.version().clone(),
                filename: pkg.filename,
                installer_path,
                sha256: expected_sha256,
                checksum_bytes,
                signature_text,
            });
        }
    }

    let response = client
        .get(&pkg.installer_url)
        .timeout(DOWNLOAD_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("Could not download Siphon update: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "Could not download Siphon update ({}).",
            response.status()
        ));
    }
    let total = response
        .content_length()
        .filter(|&len| len > 0)
        .or(pkg.size);
    if let Some(len) = total
        && len > MAX_INSTALLER_BYTES
    {
        return Err("Siphon update exceeded maximum allowed size.".into());
    }

    let dir_for_temp = dir.clone();
    let (std_file, temp_path) =
        tokio::task::spawn_blocking(move || tempfile::NamedTempFile::new_in(&dir_for_temp))
            .await
            .map_err(|e| format!("Could not create temporary update file: {e}"))?
            .map_err(|e| format!("Could not create temporary update file: {e}"))?
            .into_parts();
    let mut file = tokio::fs::File::from_std(std_file);
    let mut hasher = Sha256::new();
    let mut downloaded = 0u64;
    let mut last_reported = 0u64;
    let mut last_report_at = Instant::now();
    on_progress(DownloadProgress { downloaded, total });

    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("Update download interrupted: {e}"))?;
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if downloaded > MAX_INSTALLER_BYTES {
            return Err("Siphon update exceeded maximum allowed size.".into());
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("Could not save update download: {e}"))?;

        if downloaded.saturating_sub(last_reported) >= PROGRESS_MIN_STEP_BYTES
            || last_report_at.elapsed() >= PROGRESS_INTERVAL
        {
            last_reported = downloaded;
            last_report_at = Instant::now();
            on_progress(DownloadProgress { downloaded, total });
        }
    }

    if downloaded == 0 {
        return Err("Downloaded update installer is empty.".into());
    }

    file.flush()
        .await
        .map_err(|e| format!("Could not flush update download: {e}"))?;
    file.sync_data()
        .await
        .map_err(|e| format!("Could not sync update download: {e}"))?;
    // Close the Windows file handle before atomic persist.
    drop(file);

    on_progress(DownloadProgress {
        downloaded,
        total: total.or(Some(downloaded)),
    });

    let actual_sha256 = format!("{:x}", hasher.finalize());
    if actual_sha256 != expected_sha256 {
        return Err("Downloaded installer failed checksum verification.".into());
    }

    let final_installer_path = installer_path.clone();
    let cs_bytes = checksum_bytes.clone();
    let sig_bytes = signature_text.as_bytes().to_vec();
    let cleanup_dir = dir.clone();
    let keep_ver = update.version().clone();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let _guard = guard;
        temp_path
            .persist(&final_installer_path)
            .map_err(|e| format!("Could not finalize staged installer: {e}"))?;
        prefs::atomic_write_bytes(&checksum_path, &cs_bytes)?;
        prefs::atomic_write_bytes(&signature_path, &sig_bytes)?;
        if let Ok(current) = Version::parse(env!("CARGO_PKG_VERSION")) {
            cleanup_updates_dir(&cleanup_dir, &current, Some(&keep_ver), Duration::ZERO);
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("Could not finalize staged installer: {e}"))??;

    Ok(StagedUpdate {
        version: update.version().clone(),
        filename: pkg.filename,
        installer_path,
        sha256: expected_sha256,
        checksum_bytes,
        signature_text,
    })
}

/// Schedules a verified staged update to be launched right before the process
/// exits (after downloads/torrents shut down and the single-instance mutex is
/// released).
pub fn schedule_install_on_exit(staged: StagedUpdate) {
    let mut guard = SCHEDULED_INSTALL.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(staged);
}

pub fn cancel_scheduled_install() {
    let mut guard = SCHEDULED_INSTALL.lock().unwrap_or_else(|e| e.into_inner());
    *guard = None;
}

pub fn take_scheduled_install() -> Option<StagedUpdate> {
    let mut guard = SCHEDULED_INSTALL.lock().unwrap_or_else(|e| e.into_inner());
    guard.take()
}

pub fn build_installer_args(install_dir: &Path, wait_pid: u32) -> Vec<OsString> {
    let raw = install_dir.to_string_lossy();
    // Preserve trailing backslash on drive roots (e.g. `C:\`) so Inno Setup
    // does not interpret `C:` as the current directory on drive C.
    let dir_str = if install_dir.parent().is_some() {
        raw.trim_end_matches(['\\', '/'])
    } else {
        raw.as_ref()
    };
    vec![
        OsString::from("/VERYSILENT"),
        OsString::from("/SUPPRESSMSGBOXES"),
        OsString::from("/NORESTART"),
        OsString::from("/SP-"),
        OsString::from("/CURRENTUSER"),
        OsString::from(format!("/DIR={dir_str}")),
        OsString::from(format!("/SIPHONWAITPID={wait_pid}")),
        OsString::from("/SIPHONRELAUNCH"),
    ]
}

fn verify_staged_for_launch(
    staged: &StagedUpdate,
    current: &Version,
    public_key: &[u8; 32],
) -> Result<File, String> {
    if !staged.version.cmp_precedence(current).is_gt() {
        return Err(
            "Refusing to launch an update that is not newer than the current version.".into(),
        );
    }
    let (verified_sha256, locked_handle) = verify_and_lock_staged_file(
        &staged.installer_path,
        &staged.checksum_bytes,
        &staged.signature_text,
        &staged.filename,
        public_key,
    )?;
    if verified_sha256 != staged.sha256 {
        return Err("Staged installer hash changed before launch.".into());
    }
    Ok(locked_handle)
}

fn launch_staged_with(
    staged: &StagedUpdate,
    current: &Version,
    public_key: Option<[u8; 32]>,
    install_dir: Option<&Path>,
    spawn_fn: impl FnOnce(&Path, Vec<OsString>) -> Result<(), String>,
) -> Result<(), String> {
    let pubkey =
        public_key.ok_or_else(|| "Update verification key is not configured.".to_string())?;
    let install_dir = install_dir
        .ok_or_else(|| "Siphon is not running from an installed directory.".to_string())?;

    // Hold a deny-write/deny-delete read handle across hashing and spawn so
    // the verified binary cannot be swapped out before CreateProcessW maps it.
    let _locked_handle = verify_staged_for_launch(staged, current, &pubkey)?;

    let args = build_installer_args(install_dir, std::process::id());
    spawn_fn(&staged.installer_path, args)
}

/// Re-verifies and launches a scheduled update installer right before process
/// termination. Returns `Ok(true)` if an installer was launched, `Ok(false)` if
/// no update was scheduled.
pub fn launch_scheduled_install() -> Result<bool, String> {
    let Some(staged) = take_scheduled_install() else {
        return Ok(false);
    };
    let current = Version::parse(env!("CARGO_PKG_VERSION"))
        .map_err(|e| format!("Invalid current version: {e}"))?;
    let install_dir = installed_app_dir();
    launch_staged_with(
        &staged,
        &current,
        configured_public_key(),
        install_dir.as_deref(),
        |path, args| {
            Command::new(path)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map(|_| ())
                .map_err(|e| format!("Could not launch Siphon updater: {e}"))
        },
    )?;
    Ok(true)
}

/// Best-effort relaunch of the current Siphon executable if launching a
/// scheduled update fails after the UI has already exited.
pub fn relaunch_current_app() -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("Could not locate current Siphon executable: {e}"))?;
    Command::new(exe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not relaunch Siphon: {e}"))
}

/// Returns a newer release and whether the user has already dismissed it.
pub async fn check_update() -> Result<Option<(Update, bool)>, String> {
    let response = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(METADATA_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?
        .get(RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("GitHub returned {}", response.status()));
    }
    let body =
        dependencies::read_response_capped(response, MAX_RELEASE_BYTES, "Siphon release metadata")
            .await?;
    Ok(Update::from_metadata(&body)?.map(|update| {
        let dismissed = is_dismissed(&dismissed_path(), update.version());
        (update, dismissed)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::{Value, json};

    const FILE: &str = "Siphon-2.10.0-Setup-x64.exe";
    const URL: &str =
        "https://github.com/qaizxr/siphon/releases/download/v2.10.0/Siphon-2.10.0-Setup-x64.exe";
    const SHA_FILE: &str = "Siphon-2.10.0-Setup-x64.exe.sha256";
    const SHA_URL: &str = "https://github.com/qaizxr/siphon/releases/download/v2.10.0/Siphon-2.10.0-Setup-x64.exe.sha256";
    const SIG_FILE: &str = "Siphon-2.10.0-Setup-x64.exe.sha256.sig";
    const SIG_URL: &str = "https://github.com/qaizxr/siphon/releases/download/v2.10.0/Siphon-2.10.0-Setup-x64.exe.sha256.sig";

    fn metadata(tag: &str) -> Value {
        json!({
            "tag_name": tag, "draft": false, "prerelease": false,
            "html_url": "https://example.com/ignored",
            "assets": [{"name": FILE, "browser_download_url": URL}]
        })
    }

    fn signed_metadata(tag: &str) -> Value {
        json!({
            "tag_name": tag, "draft": false, "prerelease": false,
            "html_url": "https://example.com/ignored",
            "assets": [
                {"name": FILE, "browser_download_url": URL, "size": 12_345_678},
                {"name": SHA_FILE, "browser_download_url": SHA_URL, "size": 96},
                {"name": SIG_FILE, "browser_download_url": SIG_URL, "size": 90}
            ]
        })
    }

    fn parse(data: &Value, installed: &str) -> Result<Option<Update>, String> {
        parse_release(&serde_json::to_vec(data).unwrap(), installed)
    }

    fn generate_keypair() -> (Ed25519KeyPair, [u8; 32]) {
        let kp = Ed25519KeyPair::generate().unwrap();
        let pubkey: [u8; 32] = kp.public_key().as_ref().try_into().unwrap();
        (kp, pubkey)
    }

    fn write_signed_staged(dir: &Path, payload: &[u8]) -> (Update, StagedUpdate, [u8; 32]) {
        let update = parse(&signed_metadata("v2.10.0"), "2.9.9")
            .unwrap()
            .unwrap();
        let (kp, pubkey) = generate_keypair();
        let (installer_path, checksum_path, sig_path) = staged_paths(dir, FILE);
        fs::write(&installer_path, payload).unwrap();
        let digest = format!("{:x}", Sha256::digest(payload));
        let checksum_bytes = format!("{digest} *{FILE}\n").into_bytes();
        let sig_b64 = BASE64_STANDARD.encode(kp.sign(&checksum_bytes).as_ref());
        fs::write(&checksum_path, &checksum_bytes).unwrap();
        fs::write(&sig_path, &sig_b64).unwrap();
        let staged = find_staged_in_dir_with_key(dir, &update, &pubkey).unwrap();
        (update, staged, pubkey)
    }

    #[test]
    fn compares_semver_precedence_and_matches_only_the_exact_installer() {
        let update = parse(&metadata("v2.10.0"), "2.9.9").unwrap().unwrap();
        assert!(update.has_installer());
        assert!(!update.has_signed_package());
        assert_eq!(update.url(), URL);
        assert!(parse(&metadata("2.10.0"), "2.10.0-rc.1").unwrap().is_some());
        for tag in ["v2.9.99", "2.10.0", "v2.10.0+build.7"] {
            assert!(parse(&metadata(tag), "2.10.0").unwrap().is_none());
        }
    }

    #[test]
    fn parses_signed_package_only_when_all_three_official_assets_match() {
        let update = parse(&signed_metadata("v2.10.0"), "2.9.9")
            .unwrap()
            .unwrap();
        assert!(update.has_installer());
        assert!(update.has_signed_package());
        assert!(update.can_in_app_update_with(true, true));
        assert!(!update.can_in_app_update_with(false, true));
        assert!(!update.can_in_app_update_with(true, false));
        let pkg = update.signed_package().unwrap();
        assert_eq!(pkg.filename, FILE);
        assert_eq!(pkg.installer_url, URL);
        assert_eq!(pkg.checksum_url, SHA_URL);
        assert_eq!(pkg.signature_url, SIG_URL);
        assert_eq!(pkg.size, Some(12_345_678));

        // Missing or spoofed signature asset falls back to browser-only installer.
        let mut tampered = signed_metadata("v2.10.0");
        tampered["assets"][2]["browser_download_url"] =
            json!(SIG_URL.replace("github.com", "evil.example"));
        let fallback = parse(&tampered, "2.9.9").unwrap().unwrap();
        assert!(fallback.has_installer());
        assert!(!fallback.has_signed_package());
    }

    #[test]
    fn rejects_drafts_prereleases_and_invalid_metadata() {
        for field in ["draft", "prerelease"] {
            let mut release = metadata("v2.10.0");
            release[field] = json!(true);
            assert!(parse(&release, "2.0.0").is_err());
        }
        for tag in [
            "",
            "vv2.1.0",
            "2.1",
            "2.10.0-beta",
            "v2.10.0/../../other",
            "v2.10.0?x",
        ] {
            assert!(parse(&metadata(tag), "2.0.0").is_err(), "{tag}");
        }
        assert!(parse_release(b"not JSON", "2.0.0").is_err());
        assert!(parse(&json!({"tag_name": "3.0.0"}), "2.0.0").is_err());
    }

    #[test]
    fn missing_or_untrusted_assets_use_the_official_tag_page() {
        let mut release = metadata("v2.10.0");
        for assets in [
            json!([]),
            json!([{"name":"Siphon-2.9.0-Setup-x64.exe", "browser_download_url": URL}]),
            json!([{"name":FILE, "browser_download_url": URL.replace("github.com", "github.com.example.org")}]),
            json!([{"name":FILE, "browser_download_url": URL.replace("qaizxr", "other")}]),
            json!([{"name":FILE, "browser_download_url": URL.replace("v2.10.0", "v2.9.0")}]),
            json!([{"name":FILE, "browser_download_url": format!("{URL}?redirect=bad")}]),
            json!([{"name":FILE, "browser_download_url": URL.replace("https:", "http:")}]),
        ] {
            release["assets"] = assets;
            let update = parse(&release, "2.0.0").unwrap().unwrap();
            assert!(!update.has_installer());
            assert!(!update.has_signed_package());
            assert_eq!(
                update.url(),
                "https://github.com/qaizxr/siphon/releases/tag/v2.10.0"
            );
        }
    }

    #[test]
    fn dismissal_round_trips_and_only_suppresses_the_saved_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DISMISSED);
        let update = parse(&metadata("v2.10.0"), "2.0.0").unwrap().unwrap();
        let newer = Version::parse("2.11.0").unwrap();

        assert!(!is_dismissed(&path, update.version()));
        update.dismiss_to(&path).unwrap();
        assert!(is_dismissed(&path, update.version()));
        assert!(!is_dismissed(&path, &newer));

        fs::write(&path, "not a version\n").unwrap();
        assert!(!is_dismissed(&path, update.version()));
        assert!(!is_dismissed(&path, &newer));
    }

    #[test]
    fn verifies_signed_checksum_and_rejects_tampering() {
        let dir = tempfile::tempdir().unwrap();
        let installer_path = dir.path().join(FILE);
        let payload = b"fake-siphon-installer-binary-payload";
        fs::write(&installer_path, payload).unwrap();

        let digest = format!("{:x}", Sha256::digest(payload));
        let checksum_bytes = format!("{digest} *{FILE}\n").into_bytes();

        let (kp, pubkey) = generate_keypair();
        let sig = kp.sign(&checksum_bytes);
        let sig_b64 = BASE64_STANDARD.encode(sig.as_ref());

        // Valid verification succeeds and returns expected SHA-256.
        let verified =
            verify_staged_files(&installer_path, &checksum_bytes, &sig_b64, FILE, &pubkey).unwrap();
        assert_eq!(verified, digest);

        // Public key base64 round-trip.
        let pub_b64 = BASE64_STANDARD.encode(pubkey);
        assert_eq!(parse_public_key_b64(&pub_b64).unwrap(), pubkey);
        assert!(parse_public_key_b64("").is_err());
        assert!(parse_public_key_b64("not-valid-base64!!!").is_err());

        // Oversized signature is rejected before base64 decoding.
        let huge_sig = "A".repeat(MAX_SIGNATURE_BYTES + 1);
        assert!(verify_checksum_signature(&checksum_bytes, &huge_sig, &pubkey).is_err());

        // Wrong public key is rejected.
        let (_, other_pubkey) = generate_keypair();
        assert!(
            verify_staged_files(
                &installer_path,
                &checksum_bytes,
                &sig_b64,
                FILE,
                &other_pubkey
            )
            .is_err()
        );

        // Tampered installer payload is rejected.
        fs::write(&installer_path, b"tampered-installer").unwrap();
        assert!(
            verify_staged_files(&installer_path, &checksum_bytes, &sig_b64, FILE, &pubkey).is_err()
        );
        fs::write(&installer_path, payload).unwrap();

        // Wrong filename (version substitution) is rejected even with valid signature.
        let wrong_file_checksum = format!("{digest} *Siphon-2.9.0-Setup-x64.exe\n").into_bytes();
        let wrong_file_sig = BASE64_STANDARD.encode(kp.sign(&wrong_file_checksum).as_ref());
        assert!(
            verify_staged_files(
                &installer_path,
                &wrong_file_checksum,
                &wrong_file_sig,
                FILE,
                &pubkey
            )
            .is_err()
        );

        // Extra lines in checksum manifest are rejected.
        let multi_line = format!("{digest} *{FILE}\n{digest} *other.exe\n").into_bytes();
        let multi_sig = BASE64_STANDARD.encode(kp.sign(&multi_line).as_ref());
        assert!(
            verify_staged_files(&installer_path, &multi_line, &multi_sig, FILE, &pubkey).is_err()
        );
    }

    #[test]
    fn finds_valid_staged_update_rejects_oversized_metadata_and_cleans_stale_files() {
        let dir = tempfile::tempdir().unwrap();
        let (update, staged, pubkey) = write_signed_staged(dir.path(), b"staged-installer-content");
        let (installer_path, checksum_path, sig_path) = staged_paths(dir.path(), FILE);
        assert_eq!(staged.version, Version::parse("2.10.0").unwrap());

        // Oversized staged checksum file is rejected without allocating beyond the cap.
        let saved_checksum = fs::read(&checksum_path).unwrap();
        fs::write(&checksum_path, vec![b'x'; MAX_CHECKSUM_BYTES + 1]).unwrap();
        assert!(find_staged_in_dir_with_key(dir.path(), &update, &pubkey).is_none());
        fs::write(&checksum_path, saved_checksum).unwrap();

        // Oversized staged signature file is rejected.
        let saved_sig = fs::read(&sig_path).unwrap();
        fs::write(&sig_path, vec![b'A'; MAX_SIGNATURE_BYTES + 1]).unwrap();
        assert!(find_staged_in_dir_with_key(dir.path(), &update, &pubkey).is_none());
        fs::write(&sig_path, saved_sig).unwrap();

        // Add older installer and leftover temp file; cleanup removes them while keeping 2.10.0.
        let old_file = dir.path().join("Siphon-2.9.9-Setup-x64.exe");
        let junk_file = dir.path().join(".tmp-aborted-download");
        fs::write(&old_file, b"old").unwrap();
        fs::write(&junk_file, b"junk").unwrap();

        let current = Version::parse("2.9.9").unwrap();
        cleanup_updates_dir(dir.path(), &current, Some(update.version()), Duration::ZERO);
        assert!(installer_path.is_file());
        assert!(!old_file.exists());
        assert!(!junk_file.exists());

        // Once current version reaches 2.10.0, cleanup removes 2.10.0 artifacts too.
        let upgraded = Version::parse("2.10.0").unwrap();
        cleanup_updates_dir(dir.path(), &upgraded, None, Duration::ZERO);
        assert!(!installer_path.exists());
        assert!(!checksum_path.exists());
        assert!(!sig_path.exists());
    }

    #[test]
    fn launch_guard_enforces_key_install_dir_version_integrity_and_read_lock() {
        let dir = tempfile::tempdir().unwrap();
        let (_, staged, pubkey) = write_signed_staged(dir.path(), b"verified-payload");
        let current = Version::parse("2.9.9").unwrap();

        // Refuses missing key.
        assert!(
            launch_staged_with(&staged, &current, None, Some(dir.path()), |_, _| Ok(())).is_err()
        );
        // Refuses non-installed directory.
        assert!(launch_staged_with(&staged, &current, Some(pubkey), None, |_, _| Ok(())).is_err());
        // Refuses downgrade / same version.
        let same_ver = Version::parse("2.10.0").unwrap();
        assert!(
            launch_staged_with(
                &staged,
                &same_ver,
                Some(pubkey),
                Some(dir.path()),
                |_, _| Ok(())
            )
            .is_err()
        );

        // Valid launch holds a deny-write lock on Windows during the spawn callback.
        let mut spawned = false;
        launch_staged_with(
            &staged,
            &current,
            Some(pubkey),
            Some(dir.path()),
            |path, args| {
                spawned = true;
                assert_eq!(path, staged.installer_path);
                assert!(args.iter().any(|a| a == "/SIPHONRELAUNCH"));
                #[cfg(windows)]
                {
                    // Concurrent write or delete is blocked while the verification handle is held.
                    assert!(fs::OpenOptions::new().write(true).open(path).is_err());
                    assert!(fs::remove_file(path).is_err());
                }
                Ok(())
            },
        )
        .unwrap();
        assert!(spawned);

        // Tampering after staging causes launch refusal.
        fs::write(&staged.installer_path, b"swapped-payload").unwrap();
        assert!(
            launch_staged_with(
                &staged,
                &current,
                Some(pubkey),
                Some(dir.path()),
                |_, _| Ok(())
            )
            .is_err()
        );
    }

    #[test]
    fn redirect_allowlist_permits_only_https_github_hosts() {
        for allowed in [
            "https://github.com/qaizxr/siphon/releases/download/v2.10.0/Siphon-2.10.0-Setup-x64.exe",
            "https://objects.githubusercontent.com/github-production-release-asset-123",
            "https://release-assets.githubusercontent.com/asset?token=abc",
        ] {
            let url = reqwest::Url::parse(allowed).unwrap();
            assert!(is_allowed_asset_redirect(&url), "{allowed}");
        }
        for blocked in [
            "http://objects.githubusercontent.com/asset",
            "https://objects.githubusercontent.com:8443/asset",
            "https://user@objects.githubusercontent.com/asset",
            "https://evil-githubusercontent.com/asset",
            "https://example.com/Siphon-2.10.0-Setup-x64.exe",
        ] {
            let url = reqwest::Url::parse(blocked).unwrap();
            assert!(!is_allowed_asset_redirect(&url), "{blocked}");
        }
    }

    #[test]
    fn matches_install_dir_and_formats_silent_args_including_drive_root() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        assert!(!has_inno_uninstaller(dir.path()));

        fs::write(dir.path().join("unins000.exe"), b"").unwrap();
        assert!(has_inno_uninstaller(dir.path()));
        assert!(!is_inno_uninstaller_name("unins00.exe"));
        assert!(!is_inno_uninstaller_name("uninsabc.exe"));
        assert!(is_inno_uninstaller_name("UNINS001.EXE"));

        let with_slash = PathBuf::from(format!("{}\\", dir.path().display()));
        assert!(paths_match_install_dir(dir.path(), &with_slash));
        assert!(!paths_match_install_dir(dir.path(), other.path()));

        let args = build_installer_args(Path::new(r"C:\Users\Alice Smith\Programs\Siphon\"), 4242);
        let strings: Vec<String> = args
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            strings,
            vec![
                "/VERYSILENT",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/SP-",
                "/CURRENTUSER",
                r"/DIR=C:\Users\Alice Smith\Programs\Siphon",
                "/SIPHONWAITPID=4242",
                "/SIPHONRELAUNCH",
            ]
        );

        let root_args = build_installer_args(Path::new(r"C:\"), 99);
        assert!(root_args.iter().any(|a| a.to_string_lossy() == r"/DIR=C:\"));
    }

    #[test]
    fn configured_public_key_matches_build_env_when_set() {
        if let Some(raw) = option_env!("SIPHON_UPDATE_PUBLIC_KEY")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let expected = parse_public_key_b64(raw).expect("valid SIPHON_UPDATE_PUBLIC_KEY");
            assert_eq!(configured_public_key(), Some(expected));
        }
    }
}
