use crate::{prefs, ytdlp};
use futures_util::StreamExt;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncWriteExt, process::Command, sync::Mutex};

const CHECK_TIMEOUT: Duration = Duration::from_secs(8);
const METADATA_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(1800);
const MAX_TEXT_BYTES: usize = 1024 * 1024;
const MAX_NODE_INDEX_BYTES: usize = 16 * 1024 * 1024;
const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
const MAX_TOOL_ZIP_ENTRIES: usize = 5_000;
const MAX_TOOL_ZIP_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const FFMPEG_URL: &str = "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip";
const FFMPEG_SHA256_URL: &str =
    "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip.sha256";
const NODE_INDEX_URL: &str = "https://nodejs.org/dist/index.json";
const USER_AGENT: &str = concat!("Siphon/", env!("CARGO_PKG_VERSION"));
static INSTALL_LOCK: Mutex<()> = Mutex::const_new(());
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolStatus {
    pub available: bool,
    pub version: Option<String>,
    pub managed: bool,
}

impl ToolStatus {
    fn missing() -> Self {
        Self {
            available: false,
            version: None,
            managed: false,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaDependencies {
    pub ytdlp: ToolStatus,
    pub ffmpeg: ToolStatus,
    pub ffprobe: ToolStatus,
    pub node: ToolStatus,
}

fn binary_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

pub(crate) fn managed_bin_dir() -> PathBuf {
    prefs::storage_dir().join("bin")
}

fn managed_tool(name: &str) -> PathBuf {
    managed_bin_dir().join(binary_name(name))
}

pub(crate) fn managed_ffmpeg_dir() -> Option<PathBuf> {
    (managed_tool("ffmpeg").is_file() && managed_tool("ffprobe").is_file()).then(managed_bin_dir)
}

pub(crate) fn managed_node_path() -> Option<PathBuf> {
    let path = managed_tool("node");
    path.is_file().then_some(path)
}

fn first_line(output: &str) -> Option<&str> {
    output.lines().map(str::trim).find(|line| !line.is_empty())
}

fn parse_ffmpeg_version(output: &str) -> Option<String> {
    let line = first_line(output)?;
    let mut words = line.split_whitespace();
    while let Some(word) = words.next() {
        if word.eq_ignore_ascii_case("version") {
            return words.next().map(str::to_string);
        }
    }
    None
}

fn parse_node_version(output: &str) -> Option<String> {
    let token = first_line(output)?.split_whitespace().next()?;
    let number = token.strip_prefix('v')?;
    number
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit())
        .then(|| token.to_string())
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_ffmpeg_sha256(text: &str) -> Option<String> {
    let token = text.split_whitespace().next()?;
    is_sha256_hex(token).then(|| token.to_ascii_lowercase())
}

pub(crate) fn parse_shasums(text: &str, filename: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        (name == filename && is_sha256_hex(hash)).then(|| hash.to_ascii_lowercase())
    })
}

fn is_valid_node_version(version: &str) -> bool {
    let Some(rest) = version.strip_prefix('v') else {
        return false;
    };
    let mut parts = rest.split('.');
    let valid_part = |part: Option<&str>| {
        part.is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
    };
    valid_part(parts.next())
        && valid_part(parts.next())
        && valid_part(parts.next())
        && parts.next().is_none()
}

fn latest_node_lts(index: &serde_json::Value) -> Option<String> {
    index.as_array()?.iter().find_map(|item| {
        let lts = item.get("lts")?.as_str()?;
        if lts.is_empty() {
            return None;
        }
        let version = item.get("version")?.as_str()?.trim();
        if !is_valid_node_version(version) {
            return None;
        }
        if let Some(files) = item.get("files").and_then(|value| value.as_array())
            && !files
                .iter()
                .any(|file| file.as_str() == Some("win-x64-zip"))
        {
            return None;
        }
        Some(version.to_string())
    })
}

async fn query_tool(
    program: impl AsRef<OsStr>,
    version_arg: &str,
    parse_version: fn(&str) -> Option<String>,
) -> ToolStatus {
    let mut cmd = Command::new(program);
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .arg(version_arg);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let output = match tokio::time::timeout(CHECK_TIMEOUT, cmd.output()).await {
        Ok(Ok(output)) if output.status.success() => output,
        _ => return ToolStatus::missing(),
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let version = parse_version(&stdout).or_else(|| parse_version(&stderr));
    ToolStatus {
        available: true,
        version,
        managed: false,
    }
}

async fn check_tool(
    name: &str,
    version_arg: &str,
    parse_version: fn(&str) -> Option<String>,
) -> ToolStatus {
    let managed = managed_tool(name);
    if managed.is_file() {
        let mut status = query_tool(&managed, version_arg, parse_version).await;
        if status.available {
            status.managed = true;
            return status;
        }
    }
    query_tool(name, version_arg, parse_version).await
}

/// Checks the external tools used by yt-dlp for media merging, conversion and
/// JavaScript-based extractors. Siphon-managed copies take precedence over
/// tools installed on `PATH`.
pub async fn media_dependencies() -> MediaDependencies {
    let ytdlp_executable = ytdlp::executable();
    let ytdlp_managed = ytdlp_executable == ytdlp::managed_path();
    let (ffmpeg, ffprobe, node, ytdlp_version) = tokio::join!(
        check_tool("ffmpeg", "-version", parse_ffmpeg_version),
        check_tool("ffprobe", "-version", parse_ffmpeg_version),
        check_tool("node", "--version", parse_node_version),
        ytdlp::installed_version(&ytdlp_executable),
    );
    let ytdlp = ToolStatus {
        available: ytdlp_version.is_some(),
        version: ytdlp_version,
        managed: ytdlp_managed,
    };
    MediaDependencies {
        ytdlp,
        ffmpeg,
        ffprobe,
        node,
    }
}

fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("Could not prepare download request: {e}"))
}

pub(crate) async fn read_response_capped(
    response: reqwest::Response,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, String> {
    if let Some(len) = response.content_length()
        && len > max_bytes as u64
    {
        return Err(format!("{label} exceeded maximum allowed size."));
    }
    let mut out = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("Could not read {label}: {e}"))?;
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("{label} exceeded maximum allowed size."));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

async fn fetch_text(client: &reqwest::Client, url: &str, label: &str) -> Result<String, String> {
    let response = client
        .get(url)
        .timeout(METADATA_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("Could not fetch {label}: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("Could not fetch {label} ({}).", response.status()));
    }
    let bytes = read_response_capped(response, MAX_TEXT_BYTES, label).await?;
    String::from_utf8(bytes).map_err(|e| format!("Could not read {label}: {e}"))
}

async fn download_file(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    label: &str,
) -> Result<(), String> {
    let response = client
        .get(url)
        .timeout(DOWNLOAD_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("Could not download {label}: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "Could not download {label} ({}).",
            response.status()
        ));
    }
    if let Some(len) = response.content_length()
        && len > MAX_DOWNLOAD_BYTES
    {
        return Err(format!("{label} download exceeded maximum allowed size."));
    }
    let mut file = tokio::fs::File::create(dest)
        .await
        .map_err(|e| format!("Could not save {label}: {e}"))?;
    let mut stream = response.bytes_stream();
    let mut total: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("Could not read {label} download: {e}"))?;
        total = total.saturating_add(chunk.len() as u64);
        if total > MAX_DOWNLOAD_BYTES {
            return Err(format!("{label} download exceeded maximum allowed size."));
        }
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("Could not save {label}: {e}"))?;
    }
    file.flush()
        .await
        .map_err(|e| format!("Could not save {label}: {e}"))?;
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("Could not open download: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|e| format!("Could not read download: {e}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

async fn verify_sha256(path: PathBuf, expected: String, label: &str) -> Result<(), String> {
    let actual = tokio::task::spawn_blocking(move || sha256_file(&path))
        .await
        .map_err(|e| format!("Could not verify {label}: {e}"))??;
    if actual.eq_ignore_ascii_case(&expected) {
        Ok(())
    } else {
        Err(format!(
            "{label} download failed checksum verification. Please try again."
        ))
    }
}

fn extract_zip_files(archive: &Path, names: &[String], out_dir: &Path) -> Result<(), String> {
    let file = File::open(archive).map_err(|e| format!("Could not open archive: {e}"))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("Invalid archive: {e}"))?;
    if zip.len() > MAX_TOOL_ZIP_ENTRIES {
        return Err(format!(
            "The downloaded archive contains too many entries ({} > {MAX_TOOL_ZIP_ENTRIES}).",
            zip.len()
        ));
    }
    std::fs::create_dir_all(out_dir).map_err(|e| format!("Could not prepare extraction: {e}"))?;
    let mut remaining = names.to_vec();
    let mut extracted_bytes: u64 = 0;
    for index in 0..zip.len() {
        if remaining.is_empty() {
            break;
        }
        let entry = zip
            .by_index(index)
            .map_err(|e| format!("Invalid archive entry: {e}"))?;
        if entry.is_dir() || entry.is_symlink() {
            continue;
        }
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };
        let Some(file_name) = enclosed.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(position) = remaining
            .iter()
            .position(|wanted| wanted.eq_ignore_ascii_case(file_name))
        else {
            continue;
        };
        let wanted = remaining.swap_remove(position);
        let destination = out_dir.join(&wanted);
        let limit = MAX_TOOL_ZIP_BYTES.saturating_sub(extracted_bytes);
        let mut out =
            File::create(&destination).map_err(|e| format!("Could not extract {wanted}: {e}"))?;
        let copied = std::io::copy(&mut entry.take(limit.saturating_add(1)), &mut out)
            .map_err(|e| format!("Could not extract {wanted}: {e}"))?;
        if copied > limit {
            let _ = std::fs::remove_file(&destination);
            return Err(
                "The downloaded archive exceeds the maximum allowed extracted size.".to_string(),
            );
        }
        extracted_bytes += copied;
        out.flush()
            .map_err(|e| format!("Could not extract {wanted}: {e}"))?;
    }
    if !remaining.is_empty() {
        return Err(format!(
            "The downloaded archive does not contain {}.",
            remaining.join(", ")
        ));
    }
    Ok(())
}

fn validate_executable(path: &Path, label: &str) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{label} was not extracted: {e}"))?;
    if !meta.is_file() || meta.len() < 1024 {
        return Err(format!("The downloaded {label} looks incomplete."));
    }
    #[cfg(windows)]
    {
        let mut file = File::open(path).map_err(|e| format!("Could not open {label}: {e}"))?;
        let mut magic = [0u8; 2];
        file.read_exact(&mut magic)
            .map_err(|e| format!("Could not read {label}: {e}"))?;
        if &magic != b"MZ" {
            return Err(format!(
                "The downloaded {label} is not a Windows executable."
            ));
        }
    }
    Ok(())
}

fn staging_dir() -> Result<tempfile::TempDir, String> {
    let base = prefs::storage_dir();
    std::fs::create_dir_all(&base)
        .map_err(|e| format!("Could not prepare Siphon data folder: {e}"))?;
    tempfile::Builder::new()
        .prefix("tools-")
        .tempdir_in(&base)
        .map_err(|e| format!("Could not prepare temporary folder: {e}"))
}

pub(crate) async fn swap_binary_with_backup(
    staged: &Path,
    target: &Path,
    label: &str,
) -> Result<Option<PathBuf>, String> {
    let parent = target
        .parent()
        .ok_or_else(|| format!("Invalid {label} install path."))?;
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|e| format!("Could not create {label} folder: {e}"))?;
    let backup = if tokio::fs::try_exists(target).await.unwrap_or(false) {
        let temp = tempfile::Builder::new()
            .prefix(".siphon-bak-")
            .tempfile_in(parent)
            .map_err(|e| format!("Could not prepare backup for {label}: {e}"))?;
        let mut backup_path = temp.into_temp_path();
        let path_buf = backup_path.to_path_buf();
        tokio::fs::rename(target, &path_buf).await.map_err(|e| {
            format!(
                "Could not back up existing {label} (close active media downloads and try again): {e}"
            )
        })?;
        backup_path.disable_cleanup(true);
        Some(path_buf)
    } else {
        None
    };
    if let Err(err) = tokio::fs::rename(staged, target).await {
        rollback_binary(target, backup).await;
        return Err(format!("Could not install {label}: {err}"));
    }
    Ok(backup)
}

pub(crate) async fn rollback_binary(target: &Path, backup: Option<PathBuf>) {
    match backup {
        Some(backup_path) => {
            if let Err(err) = tokio::fs::rename(&backup_path, target).await {
                log::warn!("Could not restore backup for {}: {err}", target.display());
            }
        }
        None => {
            if let Err(err) = tokio::fs::remove_file(target).await
                && err.kind() != std::io::ErrorKind::NotFound
            {
                log::warn!(
                    "Could not remove failed install {}: {err}",
                    target.display()
                );
            }
        }
    }
}

pub(crate) async fn remove_backup(backup: Option<PathBuf>) {
    if let Some(backup_path) = backup
        && let Err(err) = tokio::fs::remove_file(&backup_path).await
        && err.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!(
            "Could not clean up backup file {}: {err}",
            backup_path.display()
        );
    }
}

/// Downloads the official Windows FFmpeg essentials build, verifies it against
/// the publisher's SHA-256 sidecar and installs `ffmpeg.exe` and `ffprobe.exe`
/// into `%LOCALAPPDATA%\Siphon\bin`.
pub async fn install_ffmpeg() -> Result<MediaDependencies, String> {
    #[cfg(not(windows))]
    return Err("Automatic FFmpeg installation is only supported on Windows.".to_string());

    let guard = INSTALL_LOCK.lock().await;
    let client = http_client()?;
    let checksum = fetch_text(&client, FFMPEG_SHA256_URL, "FFmpeg checksum").await?;
    let expected = parse_ffmpeg_sha256(&checksum)
        .ok_or_else(|| "Could not read the FFmpeg checksum.".to_string())?;
    let staging = staging_dir()?;
    let archive = staging.path().join("ffmpeg.zip");
    download_file(&client, FFMPEG_URL, &archive, "FFmpeg").await?;
    verify_sha256(archive.clone(), expected, "FFmpeg").await?;

    let out_dir = staging.path().join("extracted");
    let names = vec![binary_name("ffmpeg"), binary_name("ffprobe")];
    let archive_for_extract = archive.clone();
    let out_for_extract = out_dir.clone();
    let names_for_extract = names.clone();
    tokio::task::spawn_blocking(move || {
        extract_zip_files(&archive_for_extract, &names_for_extract, &out_for_extract)
    })
    .await
    .map_err(|e| format!("Could not extract FFmpeg: {e}"))??;

    for (index, name) in names.iter().enumerate() {
        let label = if index == 0 { "ffmpeg" } else { "ffprobe" };
        validate_executable(&out_dir.join(name), label)?;
    }
    let ffmpeg = query_tool(&out_dir.join(&names[0]), "-version", parse_ffmpeg_version).await;
    let ffprobe = query_tool(&out_dir.join(&names[1]), "-version", parse_ffmpeg_version).await;
    if !ffmpeg.available || !ffprobe.available {
        return Err("Downloaded FFmpeg could not be started.".to_string());
    }

    let bin = managed_bin_dir();
    let ffmpeg_target = bin.join(&names[0]);
    let ffprobe_target = bin.join(&names[1]);
    let ffmpeg_backup =
        swap_binary_with_backup(&out_dir.join(&names[0]), &ffmpeg_target, "ffmpeg").await?;
    let ffprobe_backup =
        match swap_binary_with_backup(&out_dir.join(&names[1]), &ffprobe_target, "ffprobe").await {
            Ok(backup) => backup,
            Err(err) => {
                rollback_binary(&ffmpeg_target, ffmpeg_backup).await;
                return Err(err);
            }
        };
    let installed_ffmpeg = query_tool(&ffmpeg_target, "-version", parse_ffmpeg_version).await;
    let installed_ffprobe = query_tool(&ffprobe_target, "-version", parse_ffmpeg_version).await;
    if !installed_ffmpeg.available || !installed_ffprobe.available {
        rollback_binary(&ffprobe_target, ffprobe_backup).await;
        rollback_binary(&ffmpeg_target, ffmpeg_backup).await;
        return Err(
            "Installed FFmpeg could not be started; previous version was restored.".to_string(),
        );
    }
    remove_backup(ffmpeg_backup).await;
    remove_backup(ffprobe_backup).await;
    drop(guard);
    Ok(media_dependencies().await)
}

/// Resolves the latest Node.js LTS release, verifies its Windows x64 ZIP
/// against `SHASUMS256.txt` and installs `node.exe` into
/// `%LOCALAPPDATA%\Siphon\bin`.
pub async fn install_node() -> Result<MediaDependencies, String> {
    #[cfg(not(windows))]
    return Err("Automatic Node.js installation is only supported on Windows.".to_string());

    let guard = INSTALL_LOCK.lock().await;
    let client = http_client()?;
    let response = client
        .get(NODE_INDEX_URL)
        .timeout(METADATA_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("Could not fetch the Node.js release index: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "Could not fetch the Node.js release index ({}).",
            response.status()
        ));
    }
    let index_bytes =
        read_response_capped(response, MAX_NODE_INDEX_BYTES, "Node.js release index").await?;
    let index: serde_json::Value = serde_json::from_slice(&index_bytes)
        .map_err(|e| format!("Invalid Node.js release index: {e}"))?;
    let version = latest_node_lts(&index)
        .ok_or_else(|| "Could not find the latest Node.js LTS release.".to_string())?;
    let archive_name = format!("node-{version}-win-x64.zip");
    let archive_url = format!("https://nodejs.org/dist/{version}/{archive_name}");
    let shasums_url = format!("https://nodejs.org/dist/{version}/SHASUMS256.txt");
    let shasums = fetch_text(&client, &shasums_url, "Node.js checksum").await?;
    let expected = parse_shasums(&shasums, &archive_name)
        .ok_or_else(|| "Could not read the Node.js checksum.".to_string())?;

    let staging = staging_dir()?;
    let archive = staging.path().join(&archive_name);
    download_file(&client, &archive_url, &archive, "Node.js").await?;
    verify_sha256(archive.clone(), expected, "Node.js").await?;

    let out_dir = staging.path().join("extracted");
    let names = vec![binary_name("node")];
    let archive_for_extract = archive.clone();
    let out_for_extract = out_dir.clone();
    let names_for_extract = names.clone();
    tokio::task::spawn_blocking(move || {
        extract_zip_files(&archive_for_extract, &names_for_extract, &out_for_extract)
    })
    .await
    .map_err(|e| format!("Could not extract Node.js: {e}"))??;

    let staged = out_dir.join(&names[0]);
    validate_executable(&staged, "Node.js")?;
    let status = query_tool(&staged, "--version", parse_node_version).await;
    if !status.available {
        return Err("Downloaded Node.js could not be started.".to_string());
    }
    let target = managed_bin_dir().join(&names[0]);
    let backup = swap_binary_with_backup(&staged, &target, "Node.js").await?;
    let installed = query_tool(&target, "--version", parse_node_version).await;
    if !installed.available {
        rollback_binary(&target, backup).await;
        return Err(
            "Installed Node.js could not be started; previous version was restored.".to_string(),
        );
    }
    remove_backup(backup).await;
    drop(guard);
    Ok(media_dependencies().await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tool_versions() {
        assert_eq!(
            parse_ffmpeg_version(
                "ffmpeg version 7.1.1-full_build-www.gyan.dev Copyright (c) 2000-2025"
            )
            .as_deref(),
            Some("7.1.1-full_build-www.gyan.dev")
        );
        assert_eq!(
            parse_ffmpeg_version("ffprobe version 6.1.1 Copyright (c) 2007-2024").as_deref(),
            Some("6.1.1")
        );
        assert_eq!(parse_ffmpeg_version("not an ffmpeg build").as_deref(), None);
        assert_eq!(
            parse_node_version("v22.14.0\n").as_deref(),
            Some("v22.14.0")
        );
        assert_eq!(parse_node_version("22.14.0").as_deref(), None);
        assert_eq!(parse_node_version("").as_deref(), None);
    }

    #[test]
    fn selects_latest_node_lts_with_windows_zip() {
        let index = serde_json::json!([
            { "version": "v25.2.0", "lts": false, "files": ["win-x64-zip"] },
            { "version": "v24.11.0", "lts": "Krypton", "files": ["win-x64-zip"] },
            { "version": "v22.20.0", "lts": "Jod", "files": ["win-x64-zip"] }
        ]);
        assert_eq!(latest_node_lts(&index).as_deref(), Some("v24.11.0"));
        let no_zip = serde_json::json!([
            { "version": "v24.11.0", "lts": "Krypton", "files": ["win-x86-zip"] }
        ]);
        assert_eq!(latest_node_lts(&no_zip), None);
        let bad_version = serde_json::json!([
            { "version": "v24.11.0/../../evil", "lts": "Krypton", "files": ["win-x64-zip"] },
            { "version": "v24.11.0-nightly", "lts": "Krypton", "files": ["win-x64-zip"] }
        ]);
        assert_eq!(latest_node_lts(&bad_version), None);
    }

    #[test]
    fn parses_published_checksums() {
        let hash = "b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd";
        let sidecar = format!("{hash}  ffmpeg-release-essentials.zip\n");
        assert_eq!(parse_ffmpeg_sha256(&sidecar).as_deref(), Some(hash));
        assert_eq!(parse_ffmpeg_sha256("not a hash"), None);
        let shasums = format!(
            "0000000000000000000000000000000000000000000000000000000000000000  node-v22.0.0-win-x64.zip\n{hash} *node-v24.11.0-win-x64.zip\n"
        );
        assert_eq!(
            parse_shasums(&shasums, "node-v24.11.0-win-x64.zip").as_deref(),
            Some(hash)
        );
        assert_eq!(parse_shasums(&shasums, "missing.zip"), None);
    }
}
