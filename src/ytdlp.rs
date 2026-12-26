use crate::{dependencies, prefs};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{ffi::OsStr, path::PathBuf, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command};

const RELEASE_API: &str = "https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest";
const RELEASE_DOWNLOAD_PREFIX: &str = "https://github.com/yt-dlp/yt-dlp/";
const MAX_RELEASE_JSON_BYTES: usize = 4 * 1024 * 1024;
const MAX_SHASUMS_BYTES: usize = 1024 * 1024;
const MAX_YTDLP_BYTES: u64 = 128 * 1024 * 1024;
const USER_AGENT: &str = concat!("Siphon/", env!("CARGO_PKG_VERSION"));

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct YtDlpStatus {
    pub installed_version: Option<String>,
    pub latest_version: Option<String>,
    pub update_available: bool,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<ReleaseAsset>,
}

#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
}

fn binary_name() -> &'static str {
    if cfg!(windows) {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    }
}

pub(crate) fn managed_path() -> PathBuf {
    prefs::storage_dir().join("bin").join(binary_name())
}

fn override_executable_from(siphon: Option<&OsStr>, legacy: Option<&OsStr>) -> Option<PathBuf> {
    let raw = siphon
        .filter(|v| !v.is_empty())
        .or_else(|| legacy.filter(|v| !v.is_empty()))?;
    let path = PathBuf::from(raw);
    path.is_file().then_some(path)
}

/// Resolves the yt-dlp executable, preferring an explicit override
/// (`SIPHON_YT_DLP`, falling back to legacy `LEACH_YT_DLP` when unset), then
/// the copy installed by Siphon's updater, then a system/WinGet installation.
pub fn executable() -> PathBuf {
    let siphon = std::env::var_os("SIPHON_YT_DLP");
    let legacy = std::env::var_os("LEACH_YT_DLP");
    if let Some(path) = override_executable_from(siphon.as_deref(), legacy.as_deref()) {
        return path;
    }
    let managed = managed_path();
    if managed.is_file() {
        return managed;
    }
    #[cfg(windows)]
    if let Some(root) = dirs::data_local_dir() {
        // The WinGet package folder embeds a publisher-hash segment that
        // changes between revisions; match the package prefix instead.
        let packages = root.join("Microsoft/WinGet/Packages");
        if let Ok(entries) = std::fs::read_dir(&packages) {
            for entry in entries.flatten() {
                if entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("yt-dlp.yt-dlp_")
                {
                    let path = entry.path().join("yt-dlp.exe");
                    if path.is_file() {
                        return path;
                    }
                }
            }
        }
    }
    "yt-dlp".into()
}

fn version_parts(version: &str) -> Vec<u64> {
    version
        .trim()
        .trim_start_matches('v')
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse::<u64>().unwrap_or(0))
        .collect()
}

fn is_newer(latest: &str, installed: &str) -> bool {
    let latest = version_parts(latest);
    if latest.is_empty() {
        return false;
    }
    let installed = version_parts(installed);
    let len = latest.len().max(installed.len());
    for index in 0..len {
        let left = latest.get(index).copied().unwrap_or(0);
        let right = installed.get(index).copied().unwrap_or(0);
        if left != right {
            return left > right;
        }
    }
    false
}

pub(crate) async fn installed_version(path: &std::path::Path) -> Option<String> {
    let mut cmd = Command::new(path);
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .arg("--version");
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    let mut child = cmd.spawn().ok()?;
    #[cfg(windows)]
    let job = crate::downloads::process_group(&child).ok();
    let mut stdout = child.stdout.take()?;
    let run = async {
        let mut out = Vec::new();
        let (read_res, status_res) = tokio::join!(
            tokio::io::AsyncReadExt::read_to_end(&mut stdout, &mut out),
            child.wait()
        );
        read_res.ok()?;
        let status = status_res.ok()?;
        Some((status, out))
    };
    let result = match tokio::time::timeout(Duration::from_secs(25), run).await {
        Ok(res) => res,
        Err(_) => {
            #[cfg(windows)]
            drop(job);
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            return None;
        }
    };
    let (status, out) = result?;
    if !status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out);
    let version = text.lines().next()?.trim();
    (!version.is_empty()).then(|| version.to_string())
}

fn client(timeout: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(timeout)
        .build()
        .map_err(|e| format!("Could not prepare yt-dlp request: {e}"))
}

fn validate_download_url(url: &str) -> Result<(), String> {
    if !url.starts_with(RELEASE_DOWNLOAD_PREFIX) {
        return Err("Refusing to download yt-dlp from an untrusted URL.".to_string());
    }
    Ok(())
}

async fn fetch_latest_release() -> Result<(String, String, Option<String>), String> {
    let response = client(Duration::from_secs(20))?
        .get(RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("Could not check for yt-dlp updates: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "Could not check for yt-dlp updates ({}).",
            response.status()
        ));
    }
    let body = dependencies::read_response_capped(
        response,
        MAX_RELEASE_JSON_BYTES,
        "yt-dlp release metadata",
    )
    .await?;
    let release: Release = serde_json::from_slice(&body)
        .map_err(|e| format!("Invalid yt-dlp release response: {e}"))?;
    let wanted = binary_name();
    let asset = release
        .assets
        .iter()
        .find(|asset| asset.name.eq_ignore_ascii_case(wanted))
        .ok_or_else(|| format!("The latest yt-dlp release has no {wanted} download."))?;
    validate_download_url(&asset.browser_download_url)?;
    let sums_url = release
        .assets
        .iter()
        .find(|asset| asset.name == "SHA2-256SUMS")
        .map(|asset| asset.browser_download_url.clone());
    if let Some(url) = sums_url.as_deref() {
        validate_download_url(url)?;
    }
    Ok((
        release.tag_name.trim().to_string(),
        asset.browser_download_url.clone(),
        sums_url,
    ))
}

pub async fn check_update() -> Result<YtDlpStatus, String> {
    let installed = installed_version(&executable()).await;
    let (latest, _, _) = fetch_latest_release().await?;
    let update_available = match installed.as_deref() {
        Some(current) => is_newer(&latest, current),
        None => true,
    };
    Ok(YtDlpStatus {
        installed_version: installed,
        latest_version: Some(latest),
        update_available,
    })
}

pub async fn update() -> Result<YtDlpStatus, String> {
    static UPDATE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = UPDATE_LOCK.lock().await;

    let (latest, url, sums_url) = fetch_latest_release().await?;
    let sums_url = sums_url.ok_or_else(|| {
        "The latest yt-dlp release is missing SHA2-256SUMS checksum verification.".to_string()
    })?;
    let http = client(Duration::from_secs(120))?;

    let sums_resp = http
        .get(&sums_url)
        .send()
        .await
        .map_err(|e| format!("Could not fetch yt-dlp checksums: {e}"))?;
    if !sums_resp.status().is_success() {
        return Err(format!(
            "Could not fetch yt-dlp checksums ({}).",
            sums_resp.status()
        ));
    }
    let sums_bytes =
        dependencies::read_response_capped(sums_resp, MAX_SHASUMS_BYTES, "yt-dlp checksums")
            .await?;
    let sums_text =
        String::from_utf8(sums_bytes).map_err(|e| format!("Invalid yt-dlp checksums: {e}"))?;
    let wanted = binary_name();
    let expected_sha256 = dependencies::parse_shasums(&sums_text, wanted)
        .ok_or_else(|| format!("yt-dlp checksums do not contain an entry for {wanted}."))?;

    let response = http
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Could not download yt-dlp: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "Could not download yt-dlp ({}).",
            response.status()
        ));
    }
    if let Some(len) = response.content_length()
        && len > MAX_YTDLP_BYTES
    {
        return Err("yt-dlp download exceeded maximum allowed size.".to_string());
    }

    let target = managed_path();
    let dir = target
        .parent()
        .ok_or_else(|| "Invalid yt-dlp install path".to_string())?
        .to_path_buf();
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| format!("Could not create yt-dlp folder: {e}"))?;
    let temp = tempfile::NamedTempFile::new_in(&dir)
        .map_err(|e| format!("Could not prepare yt-dlp download: {e}"))?;
    let (std_file, temp_path) = temp.into_parts();
    let mut file = tokio::fs::File::from_std(std_file);
    let mut stream = response.bytes_stream();
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    #[cfg(windows)]
    let mut header = [0u8; 2];
    #[cfg(windows)]
    let mut header_len = 0usize;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("Could not read yt-dlp download: {e}"))?;
        total = total.saturating_add(chunk.len() as u64);
        if total > MAX_YTDLP_BYTES {
            return Err("yt-dlp download exceeded maximum allowed size.".to_string());
        }
        #[cfg(windows)]
        if header_len < 2 {
            let take = (2 - header_len).min(chunk.len());
            header[header_len..header_len + take].copy_from_slice(&chunk[..take]);
            header_len += take;
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("Could not save yt-dlp: {e}"))?;
    }
    file.flush()
        .await
        .map_err(|e| format!("Could not save yt-dlp: {e}"))?;
    drop(file);

    if total < 1024 {
        return Err("The downloaded yt-dlp file looks incomplete.".to_string());
    }
    #[cfg(windows)]
    if &header != b"MZ" {
        return Err("The downloaded yt-dlp file is not a Windows executable.".to_string());
    }
    let actual_sha256 = format!("{:x}", hasher.finalize());
    if !actual_sha256.eq_ignore_ascii_case(&expected_sha256) {
        return Err("yt-dlp download failed SHA-256 checksum verification.".to_string());
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&temp_path, std::fs::Permissions::from_mode(0o755))
            .await
            .map_err(|e| format!("Could not mark yt-dlp as executable: {e}"))?;
    }

    let backup = dependencies::swap_binary_with_backup(&temp_path, &target, "yt-dlp").await?;
    let mut temp_path = temp_path;
    temp_path.disable_cleanup(true);

    let Some(installed) = installed_version(&target).await else {
        dependencies::rollback_binary(&target, backup).await;
        return Err(
            "Downloaded yt-dlp could not be started; previous version was restored.".to_string(),
        );
    };
    dependencies::remove_backup(backup).await;
    Ok(YtDlpStatus {
        installed_version: Some(installed),
        latest_version: Some(latest),
        update_available: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_yt_dlp_versions() {
        assert!(is_newer("2026.12.21", "2026.12.20"));
        assert!(is_newer("2026.12.21", "2026.12"));
        assert!(is_newer("2026.1.2", "2025.12.31"));
        assert!(!is_newer("v2026.12.21", "2026.12.21"));
        assert!(!is_newer("2026.12.21", "2026.12.21"));
        assert!(!is_newer("2026.12.21", "2026.12.21.123456"));
        assert!(!is_newer("2026.12.20", "2026.12.21"));
        assert!(!is_newer("", "2026.12.21"));
    }

    #[test]
    fn validates_yt_dlp_download_url_prefix() {
        assert!(
            validate_download_url(
                "https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.21/yt-dlp.exe"
            )
            .is_ok()
        );
        assert!(validate_download_url("https://evil.example/yt-dlp.exe").is_err());
        assert!(validate_download_url("http://github.com/yt-dlp/yt-dlp/yt-dlp.exe").is_err());
    }

    #[test]
    fn override_prefers_siphon_env_and_falls_back_to_legacy_leach_env() {
        let dir = tempfile::tempdir().unwrap();
        let siphon_bin = dir.path().join("siphon-yt-dlp.exe");
        let legacy_bin = dir.path().join("legacy-yt-dlp.exe");
        let missing_bin = dir.path().join("missing-yt-dlp.exe");
        std::fs::write(&siphon_bin, b"siphon").unwrap();
        std::fs::write(&legacy_bin, b"legacy").unwrap();

        // SIPHON_YT_DLP takes precedence over LEACH_YT_DLP when both are set.
        assert_eq!(
            override_executable_from(Some(siphon_bin.as_os_str()), Some(legacy_bin.as_os_str())),
            Some(siphon_bin.clone())
        );
        // Falls back to LEACH_YT_DLP when SIPHON_YT_DLP is unset or empty.
        assert_eq!(
            override_executable_from(None, Some(legacy_bin.as_os_str())),
            Some(legacy_bin.clone())
        );
        assert_eq!(
            override_executable_from(Some(OsStr::new("")), Some(legacy_bin.as_os_str())),
            Some(legacy_bin.clone())
        );
        // An explicitly set invalid SIPHON_YT_DLP does not silently run legacy LEACH_YT_DLP.
        assert_eq!(
            override_executable_from(Some(missing_bin.as_os_str()), Some(legacy_bin.as_os_str())),
            None
        );
        // Directories and missing files are ignored.
        assert_eq!(
            override_executable_from(Some(dir.path().as_os_str()), None),
            None
        );
        assert_eq!(
            override_executable_from(None, Some(missing_bin.as_os_str())),
            None
        );
        assert_eq!(override_executable_from(None, None), None);
    }
}
