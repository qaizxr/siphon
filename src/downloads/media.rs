use super::*;
use crate::{dependencies, ytdlp};
use std::process::Stdio;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Command,
};

const PLAYLIST_INFO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
const MAX_PLAYLIST_STDOUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_PLAYLIST_STDERR_BYTES: usize = 1024 * 1024;
const MAX_LINE_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaOptions {
    format: String,
    quality: String,
    pub(super) playlist: bool,
    #[serde(default, rename = "playlistItems")]
    playlist_items: Option<String>,
    subtitles: String,
    metadata: bool,
    thumbnail: bool,
}

impl Default for MediaOptions {
    /// Best-quality MP4 video of a single item, without subtitles or extras.
    fn default() -> Self {
        Self {
            format: "mp4".into(),
            quality: "best".into(),
            playlist: false,
            playlist_items: None,
            subtitles: "off".into(),
            metadata: false,
            thumbnail: false,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PlaylistEntry {
    pub index: u32,
    pub id: String,
    pub title: String,
    pub duration: Option<f64>,
    pub thumbnail: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PlaylistInfo {
    pub title: String,
    pub entries: Vec<PlaylistEntry>,
}

async fn read_capped<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut limited = (&mut reader).take(max_bytes as u64 + 1);
    limited
        .read_to_end(&mut out)
        .await
        .map_err(|e| format!("Could not read {label}: {e}"))?;
    if out.len() > max_bytes {
        return Err(format!("{label} exceeded maximum allowed size."));
    }
    Ok(out)
}

pub async fn playlist_info(url: &str) -> Result<PlaylistInfo, String> {
    let normalized = normalize_url(url)?;
    let mut cmd = Command::new(ytdlp::executable());
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    cmd.args([
        "--ignore-config",
        "--no-plugin-dirs",
        "--flat-playlist",
        "--dump-single-json",
        "--no-warnings",
        "--encoding",
        "utf-8",
        "--",
        &normalized,
    ]);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not run yt-dlp: {e}"))?;
    #[cfg(windows)]
    let _job =
        process_group(&child).map_err(|e| format!("Could not manage media processes: {e}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or("Media process stdout is unavailable")?;
    let stderr = child
        .stderr
        .take()
        .ok_or("Media process stderr is unavailable")?;
    let run = async {
        let (out_bytes, err_bytes, status) = tokio::try_join!(
            read_capped(stdout, MAX_PLAYLIST_STDOUT_BYTES, "playlist response"),
            read_capped(stderr, MAX_PLAYLIST_STDERR_BYTES, "playlist error output"),
            async {
                child
                    .wait()
                    .await
                    .map_err(|e| format!("Could not wait for yt-dlp: {e}"))
            },
        )?;
        Ok::<_, String>((out_bytes, err_bytes, status))
    };
    let (out_bytes, err_bytes, status) =
        tokio::time::timeout(PLAYLIST_INFO_TIMEOUT, run)
            .await
            .map_err(|_| "Loading playlist info timed out.".to_string())??;
    if !status.success() {
        let stderr = String::from_utf8_lossy(&err_bytes);
        let msg = stderr.trim();
        return Err(if msg.is_empty() {
            "Could not load playlist info.".into()
        } else {
            msg.lines().last().unwrap_or(msg).to_string()
        });
    }
    let value: serde_json::Value = serde_json::from_slice(&out_bytes)
        .map_err(|e| format!("Invalid playlist response: {e}"))?;
    let title = value
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("Playlist")
        .to_string();
    let entries = value
        .get("entries")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .enumerate()
                .filter_map(|(i, item)| {
                    if item.is_null() {
                        return None;
                    }
                    let id = item
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let entry_title = item
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Untitled video")
                        .to_string();
                    let duration = item.get("duration").and_then(|v| v.as_f64());
                    let thumbnail = item
                        .get("thumbnail")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string())
                        .or_else(|| {
                            item.get("thumbnails")
                                .and_then(|v| v.as_array())
                                .and_then(|arr| arr.last())
                                .and_then(|t| t.get("url"))
                                .and_then(|u| u.as_str())
                                .filter(|s| !s.is_empty())
                                .map(|s| s.to_string())
                        });
                    Some(PlaylistEntry {
                        index: (i as u32) + 1,
                        id,
                        title: entry_title,
                        duration,
                        thumbnail,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(PlaylistInfo { title, entries })
}

fn normalize_playlist_items(spec: &str) -> String {
    spec.chars().filter(|c| !c.is_ascii_whitespace()).collect()
}

fn valid_playlist_items(spec: &str) -> bool {
    let compact = normalize_playlist_items(spec);
    if compact.is_empty() {
        return false;
    }
    compact.split(',').all(|part| {
        if part.is_empty() {
            return false;
        }
        if let Some((start, end)) = part.split_once('-') {
            !start.is_empty()
                && !end.is_empty()
                && start.bytes().all(|b| b.is_ascii_digit())
                && end.bytes().all(|b| b.is_ascii_digit())
        } else {
            part.bytes().all(|b| b.is_ascii_digit())
        }
    })
}

impl MediaOptions {
    /// Builds options from a format (mp4, mkv, mp3, ...) and quality choice.
    pub fn new(format: impl Into<String>, quality: impl Into<String>) -> Self {
        Self {
            format: format.into(),
            quality: quality.into(),
            ..Self::default()
        }
    }

    pub fn playlist(mut self, enabled: bool) -> Self {
        self.playlist = enabled;
        self
    }

    pub fn playlist_items(mut self, items: Option<String>) -> Self {
        self.playlist_items = items;
        self
    }

    pub fn subtitles(mut self, languages: impl Into<String>) -> Self {
        self.subtitles = languages.into();
        self
    }

    pub fn metadata(mut self, enabled: bool) -> Self {
        self.metadata = enabled;
        self
    }

    pub fn thumbnail(mut self, enabled: bool) -> Self {
        self.thumbnail = enabled;
        self
    }

    pub fn validate(&self) -> Result<(), String> {
        let quality = self.quality.as_str();
        let valid = match self.format.as_str() {
            "mp4" | "mkv" | "webm" => matches!(
                quality,
                "best" | "4320" | "2160" | "1440" | "1080" | "720" | "480" | "360" | "240" | "144"
            ),
            "mp3" | "m4a" | "opus" => matches!(
                quality,
                "best" | "320" | "256" | "192" | "160" | "128" | "96" | "64"
            ),
            "flac" | "wav" => quality == "best",
            _ => false,
        };
        if !valid
            || !matches!(
                self.subtitles.as_str(),
                "off" | "en" | "es" | "fr" | "de" | "hi" | "ja" | "pt" | "all"
            )
        {
            return Err("Unsupported media format, quality or subtitle language.".into());
        }
        if self
            .playlist_items
            .as_deref()
            .is_some_and(|spec| !valid_playlist_items(spec.trim()))
        {
            return Err("Invalid playlist item selection (example: 1-5, 8).".into());
        }
        Ok(())
    }

    pub(super) fn staging_dir(item: &DownloadItem) -> PathBuf {
        let short_id = clean_component(&item.id);
        PathBuf::from(&item.directory).join(format!(".siphon-media-{short_id}"))
    }

    pub(super) fn legacy_staging_dir(item: &DownloadItem) -> PathBuf {
        let short_id = clean_component(&item.id);
        PathBuf::from(&item.directory).join(format!(".leach-media-{short_id}"))
    }

    fn command(&self, item: &DownloadItem) -> Command {
        let mut cmd = Command::new(ytdlp::executable());
        cmd.kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);
        let short_id = clean_component(&item.id[..8.min(item.id.len())]);
        let prefix = if self.playlist {
            format!("%(playlist_title,playlist|Playlist).70s [{short_id}]/%(playlist_index)03d - ")
        } else {
            String::new()
        };
        // Keep different conversions and their intermediate streams separate.
        let output = format!(
            "{prefix}%(title).110s [%(id)s] [{}-{}].%(ext)s",
            self.format, self.quality
        );
        // Isolate all downloads and FFmpeg mux/recode work inside a per-task
        // temp staging directory so cancelling/killing FFmpeg mid-write never
        // leaves a truncated file at the final destination path.
        let staging = Self::staging_dir(item);
        let _ = fs::create_dir_all(&staging);
        let home_arg = format!("--paths=home:{}", item.directory);
        let temp_arg = format!("--paths=temp:{}", staging.display());
        cmd.args([
            "--ignore-config", "--no-plugin-dirs",
            "--no-simulate", "--no-overwrites", "--continue", "--windows-filenames",
            "--newline", "--progress", "--progress-delta", "0.4", "--encoding", "utf-8",
            "--progress-template",
            "download:SIPHON %(progress.downloaded_bytes|0)s %(progress.total_bytes,progress.total_bytes_estimate|0)s %(progress.speed|0)s",
            "--print", "before_dl:TITLE %(title)j",
            "--print", "before_dl:EXPECTED %(filename)j",
            "--print", "after_move:FILE %(filepath)j",
            "--concurrent-fragments", "8", &home_arg, &temp_arg, "-o", &output,
            if self.playlist { "--yes-playlist" } else { "--no-playlist" },
        ]);
        if let Some(dir) = dependencies::managed_ffmpeg_dir() {
            cmd.arg("--ffmpeg-location").arg(dir);
        }
        if let Some(node) = dependencies::managed_node_path() {
            cmd.arg("--js-runtimes")
                .arg(format!("node:{}", node.display()));
        } else {
            cmd.args(["--js-runtimes", "node"]);
        }
        if !self.playlist {
            cmd.args(["--playlist-items", "1"]);
        } else if let Some(items) = self
            .playlist_items
            .as_deref()
            .map(normalize_playlist_items)
            .filter(|s| !s.is_empty())
        {
            cmd.args(["--playlist-items", &items]);
        }
        let limit_kbps = prefs::snapshot().speed_limit_kbps;
        if limit_kbps > 0 {
            cmd.args(["--limit-rate", &format!("{limit_kbps}K")]);
        }
        if self.metadata {
            cmd.arg("--embed-metadata");
        }
        if self.thumbnail {
            cmd.arg("--write-thumbnail");
        }
        if self.subtitles != "off" {
            cmd.args([
                "--write-subs",
                "--sub-langs",
                &self.subtitles,
                "--convert-subs",
                "srt",
            ]);
            if self.subtitles != "all" {
                cmd.arg("--write-auto-subs");
            }
        }
        let format = &self.format;
        if matches!(format.as_str(), "mp4" | "webm" | "mkv") {
            let limit = if self.quality == "best" {
                String::new()
            } else {
                format!("[height<={}]", self.quality)
            };
            cmd.args([
                "-f",
                &format!("bv{limit}+ba/b{limit}"),
                "--merge-output-format",
                format,
                "--recode-video",
                format,
            ]);
            if format == "mp4" {
                cmd.args(["-S", "res,vcodec:h264,acodec:aac"]);
            }
            if format == "webm" {
                cmd.args(["-S", "res,vcodec:vp9,acodec:opus"]);
            }
        } else {
            cmd.args(["-f", "ba/b", "-x", "--audio-format", format]);
            if !matches!(format.as_str(), "wav" | "flac") {
                let bitrate = if self.quality == "best" {
                    "0".into()
                } else {
                    format!("{}K", self.quality)
                };
                cmd.args(["--audio-quality", &bitrate]);
            }
        }
        cmd.args(["--", &item.url]);
        cmd
    }
}

// Closing the job terminates FFmpeg and any other child processes on cancel or app exit.
#[cfg(windows)]
pub(crate) fn process_group(
    child: &tokio::process::Child,
) -> std::io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::System::JobObjects::*;
    let process = child.raw_handle().ok_or(std::io::ErrorKind::NotFound)?;
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let handle = std::os::windows::io::OwnedHandle::from_raw_handle(job);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&limits) as u32,
        ) == 0
            || AssignProcessToJobObject(job, process) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(handle)
    }
}

const PROGRESS_PREFIX: &str = "SIPHON ";

fn event(item: &mut DownloadItem, line: &str) {
    if let Some(data) = line.strip_prefix(PROGRESS_PREFIX) {
        let mut numbers = data.split_whitespace().map(|n| {
            n.parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| v as u64)
                .unwrap_or(0)
        });
        item.downloaded_bytes = numbers.next().unwrap_or_default();
        item.total_bytes = numbers.next().unwrap_or_default();
        item.speed_bps = numbers.next().unwrap_or_default();
    } else if let Some(data) = line.strip_prefix("TITLE ") {
        if let Ok(title) = serde_json::from_str::<String>(data) {
            item.filename = title;
            item.dest_path = None;
            item.speed_bps = 0;
            item.total_bytes = 0;
            item.downloaded_bytes = 0;
        }
    } else if let Some(data) = line.strip_prefix("FILE ")
        && let Ok(path) = serde_json::from_str::<String>(data)
    {
        item.dest_path = Some(path);
    }
}

async fn next_lossy_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> std::io::Result<Option<String>> {
    buf.clear();
    let mut saw_any = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if !saw_any {
                return Ok(None);
            }
            break;
        }
        saw_any = true;
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos.min(MAX_LINE_BYTES.saturating_sub(buf.len()));
            buf.extend_from_slice(&available[..take]);
            reader.consume(pos + 1);
            break;
        }
        let take = available
            .len()
            .min(MAX_LINE_BYTES.saturating_sub(buf.len()));
        buf.extend_from_slice(&available[..take]);
        let consumed = available.len();
        reader.consume(consumed);
        if buf.len() >= MAX_LINE_BYTES {
            // Drain the remainder of an oversized line so the next line stays aligned.
            loop {
                let rest = reader.fill_buf().await?;
                if rest.is_empty() {
                    break;
                }
                if let Some(pos) = rest.iter().position(|&b| b == b'\n') {
                    reader.consume(pos + 1);
                    break;
                }
                let n = rest.len();
                reader.consume(n);
            }
            break;
        }
    }
    while matches!(buf.last(), Some(b'\n' | b'\r')) {
        buf.pop();
    }
    Ok(Some(String::from_utf8_lossy(buf).into_owned()))
}

async fn execute(
    mut cmd: Command,
    stop_rx: watch::Receiver<StopKind>,
    mut on_line: impl FnMut(&str),
) -> Result<bool, String> {
    let mut child = cmd.spawn().map_err(|e| {
        format!("Could not start yt-dlp. Install yt-dlp and FFmpeg, then reopen Siphon. ({e})")
    })?;
    #[cfg(windows)]
    let job =
        process_group(&child).map_err(|e| format!("Could not manage media processes: {e}"))?;
    let mut out = BufReader::new(
        child
            .stdout
            .take()
            .ok_or("Media process stdout is unavailable")?,
    );
    let mut err = BufReader::new(
        child
            .stderr
            .take()
            .ok_or("Media process stderr is unavailable")?,
    );
    let run_io = async {
        let read_out = async {
            let mut buf = Vec::new();
            while let Some(line) = next_lossy_line(&mut out, &mut buf).await? {
                on_line(&line)
            }
            Ok::<_, std::io::Error>(())
        };
        let read_err = async {
            let mut buf = Vec::new();
            let mut message = String::new();
            while let Some(line) = next_lossy_line(&mut err, &mut buf).await? {
                if line.starts_with("ERROR:") || message.is_empty() {
                    message = line.chars().take(500).collect();
                }
            }
            Ok::<_, std::io::Error>(message)
        };
        tokio::try_join!(read_out, read_err, child.wait()).map_err(|e| e.to_string())
    };
    tokio::select! {
        biased;
        _ = wait_for_stop(stop_rx) => {
            #[cfg(windows)]
            drop(job);
            let _ = child.start_kill();
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), child.wait()).await;
            Ok(false)
        }
        result = run_io => {
            let (_, message, status) = result?;
            if status.success() {
                Ok(true)
            } else if message.is_empty() {
                Err(format!("yt-dlp exited with {status}"))
            } else {
                Err(message)
            }
        }
    }
}

fn output_size(files: &HashSet<String>) -> Result<u64, String> {
    if files.is_empty() {
        return Err("No media file was produced. Check the link and selected quality.".into());
    }
    files.iter().try_fold(0u64, |total, path| {
        let meta = fs::metadata(path).map_err(|e| format!("Cannot verify media output: {e}"))?;
        if !meta.is_file() || meta.len() == 0 {
            return Err("A media output file is empty or missing.".into());
        }
        total
            .checked_add(meta.len())
            .ok_or_else(|| "Media size exceeds supported limits".into())
    })
}

/// State of a destination path observed before yt-dlp runs. yt-dlp uses
/// `--no-overwrites`, so an output that still matches this state was skipped
/// by the run and must never be treated as produced or owned by Siphon.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PriorOutputState {
    len: u64,
    modified: Option<std::time::SystemTime>,
    identity: Option<published::PublishedOutput>,
}

impl PriorOutputState {
    fn capture(path: &Path) -> Option<Self> {
        let meta = fs::symlink_metadata(path).ok()?;
        if !meta.file_type().is_file() || super::files::is_redirect(&meta) {
            return None;
        }
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            identity: published::PublishedOutput::capture(path).ok(),
        })
    }

    fn is_unchanged(&self, path: &Path) -> bool {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return false;
        };
        if !meta.file_type().is_file()
            || super::files::is_redirect(&meta)
            || meta.len() != self.len
            || meta.modified().ok() != self.modified
        {
            return false;
        }
        match &self.identity {
            Some(identity) => {
                published::PublishedOutput::capture(path).ok().as_ref() == Some(identity)
            }
            None => true,
        }
    }
}

/// Final output path for an item. `before_dl` reports `filename` with the
/// pre-conversion extension (for example `.mp4` before extracting `.mp3`),
/// so derive the post-processing extension from the requested format.
fn final_expected_path(expected: &str, format: &str) -> String {
    let path = Path::new(expected);
    let matches_format = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(format));
    if matches_format {
        expected.to_owned()
    } else {
        path.with_extension(format).to_string_lossy().into_owned()
    }
}

fn is_task_owned_output(path: &Path, owned_folders: &[super::files::OwnedFolder]) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    let Some(name) = path.file_name() else {
        return false;
    };
    owned_folders.iter().any(|folder| {
        folder.root == parent
            && folder.files.get(Path::new(name)).is_some_and(|owned| {
                super::files::file_fingerprint(path)
                    .is_ok_and(|(size, digest)| size == owned.size && digest == owned.digest)
            })
    })
}

fn record_prior_outputs(
    expected: &str,
    format: &str,
    prior: &mut HashMap<String, PriorOutputState>,
    owned_folders: &[super::files::OwnedFolder],
) {
    let final_path = final_expected_path(expected, format);
    for candidate in [expected.to_owned(), final_path] {
        if !prior.contains_key(&candidate)
            && !is_task_owned_output(Path::new(&candidate), owned_folders)
            && let Some(state) = PriorOutputState::capture(Path::new(&candidate))
        {
            prior.insert(candidate, state);
        }
    }
}

#[derive(Default)]
struct ClassifiedOutputs {
    produced: HashSet<String>,
    skipped: Vec<String>,
}

fn classify_output_path(
    path: &str,
    prior: &HashMap<String, PriorOutputState>,
    outputs: &mut ClassifiedOutputs,
) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if !meta.file_type().is_file() || super::files::is_redirect(&meta) {
        return;
    }
    if let Some(state) = prior.get(path)
        && state.is_unchanged(Path::new(path))
    {
        if !outputs.skipped.iter().any(|existing| existing == path) {
            outputs.skipped.push(path.to_owned());
        }
        return;
    }
    // Absent before the run, or legitimately replaced by yt-dlp.
    outputs.produced.insert(path.to_owned());
}

fn classify_media_outputs(
    reported_files: &HashSet<String>,
    expected_files: &[String],
    format: &str,
    prior: &HashMap<String, PriorOutputState>,
    completed: bool,
) -> ClassifiedOutputs {
    let mut outputs = ClassifiedOutputs::default();
    for path in reported_files {
        classify_output_path(path, prior, &mut outputs);
    }
    if completed {
        // When --no-overwrites skips an already-downloaded file, older yt-dlp
        // versions omit after_move:FILE. Recover expected final outputs, but
        // only if they are new or changed relative to the pre-download state.
        for expected in expected_files {
            let final_path = final_expected_path(expected, format);
            if !reported_files.contains(&final_path) {
                classify_output_path(&final_path, prior, &mut outputs);
            }
        }
    }
    outputs.skipped.sort();
    outputs.skipped.dedup();
    outputs
}

const SKIPPED_FILE_NOTE: &str = "Skipped \u{2014} file already exists";

fn skipped_note(count: usize) -> String {
    if count <= 1 {
        SKIPPED_FILE_NOTE.to_string()
    } else {
        format!("Skipped \u{2014} {count} existing files left unchanged")
    }
}

const SIDECAR_IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp", "avif"];
const SIDECAR_SUBTITLE_EXTENSIONS: &[&str] = &[
    "srt", "vtt", "ass", "ssa", "lrc", "ttml", "json3", "sbv", "srv1", "srv2", "srv3", "mpl2",
];

fn valid_directory(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|meta| meta.is_dir() && !super::files::is_redirect(&meta))
}

/// A newly written sidecar must share the media output stem and use a known
/// thumbnail or subtitle name shape (for example `Title.webp` or
/// `Title.en-US.srt`). Anything else in the folder is never considered owned.
fn is_sidecar_name(name: &str, stem_lower: &str) -> bool {
    let lower = name.to_lowercase();
    let Some(rest) = lower
        .strip_prefix(stem_lower)
        .and_then(|rest| rest.strip_prefix('.'))
    else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    let mut parts = rest.split('.');
    let Some(ext) = parts.next_back() else {
        return false;
    };
    if ext.is_empty() {
        return false;
    }
    if SIDECAR_IMAGE_EXTENSIONS.contains(&ext) {
        return parts.next().is_none();
    }
    if SIDECAR_SUBTITLE_EXTENSIONS.contains(&ext) {
        return parts.all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        });
    }
    false
}

fn snapshot_directory(root: &Path, snapshots: &mut HashMap<PathBuf, HashSet<String>>) {
    if snapshots.contains_key(root) {
        return;
    }
    match fs::read_dir(root) {
        Ok(entries) => {
            let names = entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            snapshots.insert(root.to_owned(), names);
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            snapshots.insert(root.to_owned(), HashSet::new());
        }
        Err(_) => {
            // Without a trustworthy pre-run snapshot, never claim sidecars.
        }
    }
}

fn add_owned_output(
    root: &Path,
    raw: &str,
    folder: &mut super::files::OwnedFolder,
) -> Option<String> {
    let path = Path::new(raw);
    if path.parent() != Some(root)
        || !path
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file() && !super::files::is_redirect(&meta))
    {
        return None;
    }
    let name = path.file_name()?;
    let (size, digest) = super::files::file_fingerprint(path).ok()?;
    folder.files.insert(
        PathBuf::from(name),
        super::files::OwnedFile { size, digest },
    );
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .map(|stem| stem.to_lowercase())
}

fn add_new_sidecars(
    root: &Path,
    stems: &[String],
    snapshots: &HashMap<PathBuf, HashSet<String>>,
    folder: &mut super::files::OwnedFolder,
) {
    let Some(preexisting) = snapshots.get(root) else {
        return;
    };
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name_os = entry.file_name();
        let name = name_os.to_string_lossy();
        if preexisting.contains(name.as_ref()) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if !meta.is_file() || super::files::is_redirect(&meta) {
            continue;
        }
        if !stems.iter().any(|stem| is_sidecar_name(&name, stem)) {
            continue;
        }
        let Ok((size, digest)) = super::files::file_fingerprint(&path) else {
            continue;
        };
        folder
            .files
            .entry(PathBuf::from(name.as_ref()))
            .or_insert(super::files::OwnedFile { size, digest });
    }
}

#[cfg(test)]
pub(super) fn playlist_owned_folder(
    root: &Path,
    produced: &[String],
) -> Option<super::files::OwnedFolder> {
    if !valid_directory(root) {
        return None;
    }
    let mut folder = super::files::OwnedFolder::new(root.to_owned());
    for raw in produced {
        add_owned_output(root, raw, &mut folder);
    }
    (!folder.files.is_empty()).then_some(folder)
}

fn outputs_owned_folder(
    root: &Path,
    produced: &[String],
    snapshots: &HashMap<PathBuf, HashSet<String>>,
) -> Option<super::files::OwnedFolder> {
    if !valid_directory(root) {
        return None;
    }
    let mut folder = super::files::OwnedFolder::new(root.to_owned());
    let mut stems = Vec::new();
    for raw in produced {
        if let Some(stem) = add_owned_output(root, raw, &mut folder) {
            stems.push(stem);
        }
    }
    if stems.is_empty() {
        return None;
    }
    add_new_sidecars(root, &stems, snapshots, &mut folder);
    (!folder.files.is_empty()).then_some(folder)
}

fn sidecars_owned_folder(
    root: &Path,
    produced: &[String],
    snapshots: &HashMap<PathBuf, HashSet<String>>,
) -> Option<super::files::OwnedFolder> {
    if !valid_directory(root) {
        return None;
    }
    let stems: Vec<String> = produced
        .iter()
        .filter_map(|raw| {
            let path = Path::new(raw);
            if path.parent() != Some(root)
                || !path
                    .symlink_metadata()
                    .is_ok_and(|meta| meta.is_file() && !super::files::is_redirect(&meta))
            {
                return None;
            }
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .map(|stem| stem.to_lowercase())
        })
        .collect();
    if stems.is_empty() {
        return None;
    }
    let mut folder = super::files::OwnedFolder::new(root.to_owned());
    add_new_sidecars(root, &stems, snapshots, &mut folder);
    (!folder.files.is_empty()).then_some(folder)
}

// Keep fragments for retries after process or output verification failures.
// Explicit removal waits for the worker and reports cleanup errors itself.
pub(super) fn finish_staging(item: &DownloadItem, status: DownloadStatus) {
    if matches!(
        status,
        DownloadStatus::Completed | DownloadStatus::Cancelled
    ) && let Err(err) = discard_owned_partials(item)
    {
        log::warn!("{err}");
    }
}

fn record_task_published_output(
    manager: &DownloadManager,
    id: &str,
    rx: &watch::Receiver<StopKind>,
    path: &Path,
) {
    let published = published::record_published_output(path);
    let mut tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(task) = tasks.get_mut(id)
        && task.stop_tx.subscribe().same_channel(rx)
    {
        task.published = published;
    }
}

/// A stopped single-media run may leave a path reported by yt-dlp without
/// reaching the normal completion/failure bookkeeping. Record identity only
/// for outputs classified as produced by that run; clear any unowned path.
fn settle_stopped_single_output(
    manager: &DownloadManager,
    id: &str,
    rx: &watch::Receiver<StopKind>,
    produced: &HashSet<String>,
) {
    let owned_path = {
        let mut tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(task) = tasks.get_mut(id) else {
            return;
        };
        if !task.stop_tx.subscribe().same_channel(rx) {
            return;
        }
        let Some(path) = task.item.dest_path.clone() else {
            task.published = None;
            return;
        };
        if !produced.contains(&path) {
            task.item.dest_path = None;
            task.published = None;
            return;
        }
        path
    };
    record_task_published_output(manager, id, rx, Path::new(&owned_path));
}

fn record_single_sidecar_ownership(
    manager: &DownloadManager,
    id: &str,
    rx: &watch::Receiver<StopKind>,
    produced: &HashSet<String>,
    snapshots: &HashMap<PathBuf, HashSet<String>>,
) {
    if produced.is_empty() {
        return;
    }
    let owns = {
        let tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
        tasks
            .get(id)
            .is_some_and(|task| task.stop_tx.subscribe().same_channel(rx))
    };
    if !owns {
        return;
    }
    let produced_files: Vec<String> = produced.iter().cloned().collect();
    let mut roots: Vec<PathBuf> = produced_files
        .iter()
        .filter_map(|path| Path::new(path).parent().map(Path::to_path_buf))
        .collect();
    roots.sort();
    roots.dedup();
    for root in roots {
        if let Some(owned) = sidecars_owned_folder(&root, &produced_files, snapshots) {
            manager.record_owned_folder(id, owned);
        }
    }
}

fn settle_stopped_playlist_output(
    manager: &DownloadManager,
    id: &str,
    rx: &watch::Receiver<StopKind>,
    produced: &HashSet<String>,
    snapshots: &HashMap<PathBuf, HashSet<String>>,
) {
    let owns = {
        let tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
        tasks
            .get(id)
            .is_some_and(|task| task.stop_tx.subscribe().same_channel(rx))
    };
    if !owns {
        return;
    }
    let existing = manager.owned_folders_for(id);
    let mut root = {
        let mut roots: Vec<PathBuf> = produced
            .iter()
            .filter_map(|path| Path::new(path).parent().map(Path::to_path_buf))
            .collect();
        roots.sort();
        roots.dedup();
        roots.into_iter().find(|root| valid_directory(root))
    };
    if root.is_none() {
        root = existing
            .iter()
            .filter(|folder| !folder.files.is_empty())
            .map(|folder| folder.root.clone())
            .find(|root| valid_directory(root))
            .or_else(|| {
                existing
                    .iter()
                    .filter(|folder| !folder.files.is_empty())
                    .map(|folder| folder.root.clone())
                    .next()
            });
    }
    if let Some(root) = &root {
        let produced_files: Vec<String> = produced.iter().cloned().collect();
        if let Some(owned) = outputs_owned_folder(root, &produced_files, snapshots) {
            manager.record_owned_folder(id, owned);
        }
    }
    let mut tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(task) = tasks.get_mut(id)
        && task.stop_tx.subscribe().same_channel(rx)
    {
        if let Some(root) = root {
            task.item.dest_path = Some(root.to_string_lossy().into_owned());
            if let Some(name) = root.file_name() {
                task.item.filename = name.to_string_lossy().into_owned();
            }
        } else {
            task.item.dest_path = None;
        }
    }
}

fn begin_media_run(
    manager: &DownloadManager,
    id: &str,
    rx: &watch::Receiver<StopKind>,
    format: &str,
) {
    let mut tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(task) = tasks.get_mut(id)
        && task.stop_tx.subscribe().same_channel(rx)
        && current_stop(rx) == StopKind::Running
    {
        task.item.status = DownloadStatus::Downloading;
        task.item.filename = format!("Preparing {}…", format.to_uppercase());
        task.item.dest_path = None;
        task.item.error = None;
        task.item.speed_bps = 0;
        task.item.total_bytes = 0;
        task.item.downloaded_bytes = 0;
        task.published = None;
    }
}

pub(super) async fn run(
    manager: &DownloadManager,
    item: &DownloadItem,
    rx: watch::Receiver<StopKind>,
) {
    let Some(options) = item.media.as_ref() else {
        return;
    };
    let update = |f: &mut dyn FnMut(&mut DownloadItem)| {
        let mut tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(task) = tasks.get_mut(&item.id)
            && task.stop_tx.subscribe().same_channel(&rx)
            && current_stop(&rx) == StopKind::Running
        {
            f(&mut task.item);
        }
    };
    begin_media_run(manager, &item.id, &rx, &options.format);
    events::emit("downloads-updated", ());
    let started = Instant::now();
    let previously_owned = manager.owned_folders_for(&item.id);
    let mut directory_snapshots: HashMap<PathBuf, HashSet<String>> = HashMap::new();
    let mut reported_files = HashSet::new();
    let mut expected_files: Vec<String> = Vec::new();
    let mut prior_outputs: HashMap<String, PriorOutputState> = HashMap::new();
    let exec_result = execute(options.command(item), rx.clone(), |line| {
        if let Some(data) = line.strip_prefix("EXPECTED ")
            && let Ok(path) = serde_json::from_str::<String>(data)
        {
            let final_path = final_expected_path(&path, &options.format);
            for candidate in [&path, &final_path] {
                if let Some(parent) = Path::new(candidate).parent() {
                    snapshot_directory(parent, &mut directory_snapshots);
                }
            }
            record_prior_outputs(
                &path,
                &options.format,
                &mut prior_outputs,
                &previously_owned,
            );
            expected_files.push(path);
            return;
        }
        let mut should_emit = false;
        update(&mut |i| {
            event(i, line);
            if line.starts_with("FILE ")
                && let Some(path) = &i.dest_path
            {
                reported_files.insert(path.clone());
                should_emit = true;
            } else if line.starts_with(PROGRESS_PREFIX) || line.starts_with("TITLE ") {
                should_emit = true;
            }
        });
        if should_emit {
            events::emit("downloads-updated", ());
        }
    })
    .await;
    let completed_run = match exec_result {
        Ok(true) => Ok(()),
        Ok(false) => {
            let outputs = classify_media_outputs(
                &reported_files,
                &expected_files,
                &options.format,
                &prior_outputs,
                false,
            );
            if options.playlist {
                settle_stopped_playlist_output(
                    manager,
                    &item.id,
                    &rx,
                    &outputs.produced,
                    &directory_snapshots,
                );
            } else {
                settle_stopped_single_output(manager, &item.id, &rx, &outputs.produced);
                record_single_sidecar_ownership(
                    manager,
                    &item.id,
                    &rx,
                    &outputs.produced,
                    &directory_snapshots,
                );
            }
            if current_stop(&rx) == StopKind::Cancel {
                finish_staging(item, DownloadStatus::Cancelled);
            }
            return;
        }
        Err(err) => Err(err),
    };
    let completed = completed_run.is_ok();
    let classified = classify_media_outputs(
        &reported_files,
        &expected_files,
        &options.format,
        &prior_outputs,
        completed,
    );
    let produced = classified.produced;
    let skipped_files = classified.skipped;
    let produced_files: Vec<String> = produced.iter().cloned().collect();
    let fallback_dest = produced.iter().next().cloned();
    let skipped_only = completed && produced.is_empty() && !skipped_files.is_empty();
    let result = match completed_run {
        Ok(()) if skipped_only => Ok(0),
        Ok(()) => output_size(&produced),
        Err(err) => Err(err),
    };
    let mut finished = None;
    update(&mut |i| {
        i.speed_bps = 0;
        if completed && produced.is_empty() && !skipped_files.is_empty() {
            let total: u64 = skipped_files
                .iter()
                .filter_map(|p| fs::metadata(p).ok().map(|m| m.len()))
                .sum();
            let primary = skipped_files.first().map(Path::new);
            i.filename = if options.playlist {
                primary.and_then(Path::parent).and_then(Path::file_name)
            } else {
                primary.and_then(Path::file_name)
            }
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
            i.dest_path = None;
            i.total_bytes = total;
            i.downloaded_bytes = total;
            i.status = DownloadStatus::Completed;
            i.error = Some(skipped_note(skipped_files.len()));
            finished = Some(i.clone());
            return;
        }
        let chosen_path = i
            .dest_path
            .as_deref()
            .filter(|path| produced.contains(*path))
            .map(str::to_owned)
            .or_else(|| fallback_dest.clone());
        let (Ok(size), Some(path)) = (&result, chosen_path.as_deref().map(Path::new)) else {
            if options.playlist && !produced.is_empty() {
                if let Some(parent) = produced.iter().next().and_then(|p| Path::new(p).parent()) {
                    i.dest_path = Some(parent.to_string_lossy().into_owned());
                    i.filename = parent
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                }
                let partial_bytes: u64 = produced
                    .iter()
                    .filter_map(|p| fs::metadata(p).ok().map(|m| m.len()))
                    .sum();
                i.downloaded_bytes = partial_bytes;
                i.total_bytes = i.total_bytes.max(partial_bytes);
            } else if options.playlist
                && let Some(prev_root) = previously_owned
                    .iter()
                    .find(|folder| !folder.files.is_empty())
                    .map(|folder| &folder.root)
            {
                i.dest_path = Some(prev_root.to_string_lossy().into_owned());
                if let Some(name) = prev_root.file_name() {
                    i.filename = name.to_string_lossy().into_owned();
                }
            } else if i
                .dest_path
                .as_deref()
                .is_some_and(|path| !produced.contains(path))
            {
                i.dest_path = None;
            }
            i.error = Some(
                result
                    .as_ref()
                    .err()
                    .cloned()
                    .unwrap_or_else(|| "The last media item produced no file.".into()),
            );
            i.status = DownloadStatus::Failed;
            finished = Some(i.clone());
            return;
        };
        let path_owned = path.to_path_buf();
        i.dest_path = Some(path_owned.to_string_lossy().into_owned());
        i.filename = path_owned
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        i.total_bytes = *size;
        i.downloaded_bytes = i.total_bytes;
        if options.playlist {
            i.filename = path_owned
                .parent()
                .and_then(Path::file_name)
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            i.dest_path = path_owned
                .parent()
                .map(|p| p.to_string_lossy().into_owned());
        }
        i.status = DownloadStatus::Completed;
        if !skipped_files.is_empty() {
            i.error = Some(skipped_note(skipped_files.len()));
        }
        finished = Some(i.clone());
    });
    let stopped_before_finish = finished.is_none();
    if let Some(i) = finished {
        if options.playlist
            && let Some(dest) = i.dest_path.as_deref()
            && let Some(owned) =
                outputs_owned_folder(Path::new(dest), &produced_files, &directory_snapshots)
        {
            manager.record_owned_folder(&i.id, owned);
        }
        let success = i.status == DownloadStatus::Completed;
        finish_staging(item, i.status);
        if !options.playlist
            && let Some(path) = i.dest_path.as_deref()
            && produced.contains(path)
        {
            record_task_published_output(manager, &item.id, &rx, Path::new(path));
            record_single_sidecar_ownership(
                manager,
                &item.id,
                &rx,
                &produced,
                &directory_snapshots,
            );
        }
        let skipped_only = success && produced.is_empty() && !skipped_files.is_empty();
        let detail = if skipped_only {
            skipped_note(skipped_files.len())
        } else if success {
            "Media downloaded".to_string()
        } else {
            "Media download failed".to_string()
        };
        prefs::add_history(prefs::HistoryRecord {
            id: i.id,
            kind: "media".into(),
            title: i.filename,
            detail,
            bytes: i.downloaded_bytes,
            status: (if success { "completed" } else { "failed" }).to_string(),
            destination: i.dest_path,
            duration_secs: started.elapsed().as_secs_f64(),
            when: prefs::now_secs(),
        });
    }
    if stopped_before_finish {
        if options.playlist {
            settle_stopped_playlist_output(manager, &item.id, &rx, &produced, &directory_snapshots);
        } else {
            settle_stopped_single_output(manager, &item.id, &rx, &produced);
            record_single_sidecar_ownership(
                manager,
                &item.id,
                &rx,
                &produced,
                &directory_snapshots,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn options(format: &str, quality: &str) -> MediaOptions {
        MediaOptions {
            format: format.into(),
            quality: quality.into(),
            playlist: false,
            playlist_items: None,
            subtitles: "off".into(),
            metadata: true,
            thumbnail: false,
        }
    }
    #[test]
    fn verifies_every_playlist_output() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.mp4");
        let last = dir.path().join("last.mp4");
        let files = HashSet::from([
            first.to_string_lossy().into_owned(),
            last.to_string_lossy().into_owned(),
        ]);
        fs::write(&last, b"last").unwrap();
        assert!(output_size(&files).is_err());
        fs::write(&first, b"").unwrap();
        assert!(output_size(&files).is_err());
        fs::write(&first, b"first").unwrap();
        assert_eq!(output_size(&files).unwrap(), 9);
    }

    #[test]
    fn preexisting_media_output_is_not_owned_when_reported_or_recovered() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("video [abc] [mp4-best].mp4");
        fs::write(&path, b"user file").unwrap();
        let path_string = path.to_string_lossy().into_owned();
        let mut prior = HashMap::new();
        record_prior_outputs(&path_string, "mp4", &mut prior, &[]);
        assert!(prior.contains_key(&path_string));

        // Installed yt-dlp still emits after_move:FILE for a skipped file;
        // older versions omit it and rely on the EXPECTED fallback.
        for reported in [HashSet::from([path_string.clone()]), HashSet::new()] {
            let outputs = classify_media_outputs(
                &reported,
                std::slice::from_ref(&path_string),
                "mp4",
                &prior,
                true,
            );
            assert!(outputs.produced.is_empty(), "{:?}", outputs.produced);
            assert_eq!(outputs.skipped, vec![path_string.clone()]);
        }
        assert_eq!(fs::read(&path).unwrap(), b"user file");
    }

    #[test]
    fn skipped_audio_output_uses_final_extension_for_prior_state() {
        let dir = tempfile::tempdir().unwrap();
        let final_path = dir.path().join("song [abc] [mp3-192].mp3");
        fs::write(&final_path, b"existing audio").unwrap();
        let expected = dir.path().join("song [abc] [mp3-192].mp4");
        let expected_string = expected.to_string_lossy().into_owned();
        let final_string = final_path.to_string_lossy().into_owned();
        let mut prior = HashMap::new();
        record_prior_outputs(&expected_string, "mp3", &mut prior, &[]);
        assert!(prior.contains_key(&final_string));

        let outputs = classify_media_outputs(
            &HashSet::from([final_string.clone()]),
            &[expected_string],
            "mp3",
            &prior,
            true,
        );
        assert!(outputs.produced.is_empty(), "{:?}", outputs.produced);
        assert_eq!(outputs.skipped, vec![final_string]);
    }

    #[test]
    fn new_or_replaced_outputs_are_owned_but_unchanged_preexisting_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let replaced = dir.path().join("replaced.mp4");
        fs::write(&replaced, b"old").unwrap();
        let replaced_string = replaced.to_string_lossy().into_owned();
        let mut prior = HashMap::new();
        record_prior_outputs(&replaced_string, "mp4", &mut prior, &[]);
        fs::write(&replaced, b"new replacement contents").unwrap();
        let outputs = classify_media_outputs(
            &HashSet::from([replaced_string.clone()]),
            std::slice::from_ref(&replaced_string),
            "mp4",
            &prior,
            true,
        );
        assert!(outputs.produced.contains(&replaced_string));
        assert!(outputs.skipped.is_empty());

        let fresh = dir.path().join("fresh.mp4");
        let fresh_string = fresh.to_string_lossy().into_owned();
        let mut prior = HashMap::new();
        record_prior_outputs(&fresh_string, "mp4", &mut prior, &[]);
        assert!(prior.is_empty());
        fs::write(&fresh, b"fresh").unwrap();
        let outputs = classify_media_outputs(
            &HashSet::new(),
            std::slice::from_ref(&fresh_string),
            "mp4",
            &prior,
            true,
        );
        assert!(
            outputs.produced.contains(&fresh_string),
            "older fallback should adopt a newly created output"
        );
        assert!(outputs.skipped.is_empty());
    }

    #[tokio::test]
    async fn removing_skipped_media_task_preserves_preexisting_file() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("existing [abc] [mp4-best].mp4");
        fs::write(&existing, b"keep-me").unwrap();
        let item = DownloadItem {
            id: "abc".into(),
            url: "https://example.org/video".into(),
            filename: existing.file_name().unwrap().to_string_lossy().into_owned(),
            directory: dir.path().to_string_lossy().into_owned(),
            dest_path: None,
            total_bytes: 7,
            downloaded_bytes: 7,
            speed_bps: 0,
            status: DownloadStatus::Completed,
            error: Some(skipped_note(1)),
            extracted_to: None,
            created_at: 1,
            merge: false,
            extract_zip: false,
            media: Some(MediaOptions::default()),
        };
        let manager = DownloadManager::default();
        manager
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                "abc".into(),
                DownloadTask {
                    item,
                    recovery: None,
                    worker: Arc::default(),
                    publishing: false,
                    published: None,
                    stop_tx: watch::channel(StopKind::Running).0,
                },
            );

        manager.remove("abc", true).await.unwrap();
        assert_eq!(fs::read(&existing).unwrap(), b"keep-me");
        assert!(manager.get("abc").is_none());
    }

    #[tokio::test]
    async fn removing_playlist_task_preserves_skipped_preexisting_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Playlist [abcd1234]");
        fs::create_dir_all(&root).unwrap();
        let existing = root.join("01 - One [a].mp4");
        let produced_file = root.join("02 - Two [b].mp4");
        fs::write(&existing, b"existing").unwrap();
        let existing_string = existing.to_string_lossy().into_owned();
        let produced_string = produced_file.to_string_lossy().into_owned();
        let mut prior = HashMap::new();
        record_prior_outputs(&existing_string, "mp4", &mut prior, &[]);
        fs::write(&produced_file, b"new").unwrap();

        let outputs = classify_media_outputs(
            &HashSet::from([existing_string.clone(), produced_string.clone()]),
            &[existing_string.clone(), produced_string.clone()],
            "mp4",
            &prior,
            true,
        );
        assert!(outputs.skipped.contains(&existing_string));
        assert!(outputs.produced.contains(&produced_string));
        assert!(!outputs.produced.contains(&existing_string));
        let produced_owned: Vec<String> = outputs.produced.into_iter().collect();
        let owned = playlist_owned_folder(&root, &produced_owned).unwrap();

        let item = DownloadItem {
            id: "abc".into(),
            url: "https://example.org/playlist".into(),
            filename: root.file_name().unwrap().to_string_lossy().into_owned(),
            directory: dir.path().to_string_lossy().into_owned(),
            dest_path: Some(root.to_string_lossy().into_owned()),
            total_bytes: 3,
            downloaded_bytes: 3,
            speed_bps: 0,
            status: DownloadStatus::Completed,
            error: Some(skipped_note(1)),
            extracted_to: None,
            created_at: 1,
            merge: false,
            extract_zip: false,
            media: Some(MediaOptions::new("mp4", "best").playlist(true)),
        };
        let manager = DownloadManager::default();
        manager
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                "abc".into(),
                DownloadTask {
                    item,
                    recovery: None,
                    worker: Arc::default(),
                    publishing: false,
                    published: None,
                    stop_tx: watch::channel(StopKind::Running).0,
                },
            );
        manager.record_owned_folder("abc", owned);

        let error = manager.remove("abc", true).await.unwrap_err();
        assert!(error.contains("retained"), "{error}");
        assert_eq!(fs::read(&existing).unwrap(), b"existing");
        assert!(!produced_file.exists());
        assert!(manager.get("abc").is_some());
    }

    #[tokio::test]
    async fn stopped_single_media_records_owned_output_identity() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("video.mp4");
        fs::write(&output, b"owned").unwrap();
        let output_string = output.to_string_lossy().into_owned();
        let item = DownloadItem {
            id: "abc".into(),
            url: "https://example.org/video".into(),
            filename: "video.mp4".into(),
            directory: dir.path().to_string_lossy().into_owned(),
            dest_path: Some(output_string.clone()),
            total_bytes: 5,
            downloaded_bytes: 5,
            speed_bps: 0,
            status: DownloadStatus::Paused,
            error: None,
            extracted_to: None,
            created_at: 1,
            merge: false,
            extract_zip: false,
            media: Some(MediaOptions::default()),
        };
        let manager = DownloadManager::default();
        let (stop_tx, stop_rx) = watch::channel(StopKind::Pause);
        manager
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                "abc".into(),
                DownloadTask {
                    item,
                    recovery: None,
                    worker: Arc::default(),
                    publishing: false,
                    published: None,
                    stop_tx,
                },
            );

        settle_stopped_single_output(&manager, "abc", &stop_rx, &HashSet::from([output_string]));
        assert!(
            manager
                .tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get("abc")
                .unwrap()
                .published
                .is_some()
        );

        fs::remove_file(&output).unwrap();
        fs::write(&output, b"mine!").unwrap();
        let error = manager.remove("abc", true).await.unwrap_err();
        assert!(
            error.contains("no longer the published regular file"),
            "{error}"
        );
        assert_eq!(fs::read(&output).unwrap(), b"mine!");
        let task = manager.get("abc").unwrap();
        assert_eq!(task.status, DownloadStatus::Failed);
        assert!(task.error.is_some());
    }

    #[tokio::test]
    async fn stopped_single_media_clears_unowned_dest_path() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("existing.mp4");
        fs::write(&existing, b"existing").unwrap();
        let item = DownloadItem {
            id: "abc".into(),
            url: "https://example.org/video".into(),
            filename: "existing.mp4".into(),
            directory: dir.path().to_string_lossy().into_owned(),
            dest_path: Some(existing.to_string_lossy().into_owned()),
            total_bytes: 8,
            downloaded_bytes: 8,
            speed_bps: 0,
            status: DownloadStatus::Paused,
            error: None,
            extracted_to: None,
            created_at: 1,
            merge: false,
            extract_zip: false,
            media: Some(MediaOptions::default()),
        };
        let manager = DownloadManager::default();
        let (stop_tx, stop_rx) = watch::channel(StopKind::Pause);
        manager
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                "abc".into(),
                DownloadTask {
                    item,
                    recovery: None,
                    worker: Arc::default(),
                    publishing: false,
                    published: None,
                    stop_tx,
                },
            );

        settle_stopped_single_output(&manager, "abc", &stop_rx, &HashSet::new());
        assert!(manager.get("abc").unwrap().dest_path.is_none());
        manager.remove("abc", true).await.unwrap();
        assert_eq!(fs::read(&existing).unwrap(), b"existing");
        assert!(manager.get("abc").is_none());
    }

    #[tokio::test]
    async fn queued_single_media_keeps_identity_until_run_clears_it() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("video.mp4");
        fs::write(&output, b"owned").unwrap();
        let item = DownloadItem {
            id: "abc".into(),
            url: "https://example.org/video".into(),
            filename: "video.mp4".into(),
            directory: dir.path().to_string_lossy().into_owned(),
            dest_path: Some(output.to_string_lossy().into_owned()),
            total_bytes: 5,
            downloaded_bytes: 5,
            speed_bps: 0,
            status: DownloadStatus::Paused,
            error: None,
            extracted_to: None,
            created_at: 1,
            merge: false,
            extract_zip: false,
            media: Some(MediaOptions::default()),
        };
        let manager = DownloadManager::default();
        let rx = {
            let mut tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
            let mut task = DownloadTask {
                item,
                recovery: None,
                worker: Arc::default(),
                publishing: false,
                published: Some(published::PublishedOutput::capture(&output).unwrap()),
                stop_tx: watch::channel(StopKind::Running).0,
            };
            let rx = task.queue();
            tasks.insert("abc".into(), task);
            rx
        };
        assert!(
            manager
                .tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get("abc")
                .unwrap()
                .published
                .is_some()
        );

        begin_media_run(&manager, "abc", &rx, "mp4");
        let tasks = manager.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let task = tasks.get("abc").unwrap();
        assert!(task.item.dest_path.is_none());
        assert!(task.published.is_none());
    }

    fn insert_test_task(
        manager: &DownloadManager,
        item: DownloadItem,
        stop_tx: watch::Sender<StopKind>,
        published: Option<published::PublishedOutput>,
    ) {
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
                    stop_tx,
                },
            );
    }

    fn playlist_item(
        directory: &Path,
        status: DownloadStatus,
        dest_path: Option<String>,
    ) -> DownloadItem {
        DownloadItem {
            id: "abc".into(),
            url: "https://example.org/playlist".into(),
            filename: "Playlist".into(),
            directory: directory.to_string_lossy().into_owned(),
            dest_path,
            total_bytes: 0,
            downloaded_bytes: 0,
            speed_bps: 0,
            status,
            error: None,
            extracted_to: None,
            created_at: 1,
            merge: false,
            extract_zip: false,
            media: Some(MediaOptions::new("mp4", "best").playlist(true)),
        }
    }

    #[tokio::test]
    async fn stopped_playlist_settles_folder_and_removes_owned_outputs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Playlist [abcd1234]");
        fs::create_dir_all(&root).unwrap();
        let unrelated = root.join("notes.txt");
        let preexisting_sidecar = root.join("01 - One [a] [mp4-best].en.srt");
        fs::write(&unrelated, b"user notes").unwrap();
        fs::write(&preexisting_sidecar, b"user subtitle").unwrap();
        let mut snapshots = HashMap::new();
        snapshot_directory(&root, &mut snapshots);

        let main = root.join("01 - One [a] [mp4-best].mp4");
        let thumbnail = root.join("01 - One [a] [mp4-best].webp");
        let subtitle = root.join("01 - One [a] [mp4-best].fr.srt");
        fs::write(&main, b"episode one").unwrap();
        fs::write(&thumbnail, b"thumbnail").unwrap();
        fs::write(&subtitle, b"subtitle").unwrap();
        let produced = HashSet::from([main.to_string_lossy().into_owned()]);
        let manager = DownloadManager::default();
        let (stop_tx, stop_rx) = watch::channel(StopKind::Pause);
        insert_test_task(
            &manager,
            playlist_item(
                dir.path(),
                DownloadStatus::Paused,
                Some(main.to_string_lossy().into_owned()),
            ),
            stop_tx,
            None,
        );

        settle_stopped_playlist_output(&manager, "abc", &stop_rx, &produced, &snapshots);
        assert_eq!(
            manager.get("abc").unwrap().dest_path.as_deref(),
            Some(root.to_string_lossy().as_ref())
        );

        let error = manager.remove("abc", true).await.unwrap_err();
        assert!(error.contains("notes.txt"), "{error}");
        assert!(error.contains("en.srt"), "{error}");
        assert!(!main.exists());
        assert!(!thumbnail.exists());
        assert!(!subtitle.exists());
        assert_eq!(fs::read(&unrelated).unwrap(), b"user notes");
        assert_eq!(fs::read(&preexisting_sidecar).unwrap(), b"user subtitle");

        fs::remove_file(&unrelated).unwrap();
        fs::remove_file(&preexisting_sidecar).unwrap();
        manager.remove("abc", true).await.unwrap();
        assert!(!root.exists());
        assert!(manager.get("abc").is_none());
    }

    #[tokio::test]
    async fn stopped_playlist_without_owned_outputs_clears_dest_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Playlist [abcd1234]");
        fs::create_dir_all(&root).unwrap();
        let existing = root.join("01 - One [a] [mp4-best].mp4");
        fs::write(&existing, b"preexisting").unwrap();
        let manager = DownloadManager::default();
        let (stop_tx, stop_rx) = watch::channel(StopKind::Pause);
        insert_test_task(
            &manager,
            playlist_item(
                dir.path(),
                DownloadStatus::Paused,
                Some(existing.to_string_lossy().into_owned()),
            ),
            stop_tx,
            None,
        );

        settle_stopped_playlist_output(&manager, "abc", &stop_rx, &HashSet::new(), &HashMap::new());
        assert!(manager.get("abc").unwrap().dest_path.is_none());
        manager.remove("abc", true).await.unwrap();
        assert_eq!(fs::read(&existing).unwrap(), b"preexisting");
        assert!(manager.get("abc").is_none());
    }

    #[tokio::test]
    async fn resumed_playlist_keeps_previously_owned_outputs_and_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Playlist [abcd1234]");
        fs::create_dir_all(&root).unwrap();
        let first = root.join("01 - One [a] [mp4-best].mp4");
        let first_sidecar = root.join("01 - One [a] [mp4-best].webp");
        let preexisting_user_file = root.join("03 - Three [c] [mp4-best].mp4");
        let mut first_snapshots = HashMap::new();
        snapshot_directory(&root, &mut first_snapshots);
        fs::write(&first, b"episode one").unwrap();
        fs::write(&first_sidecar, b"first thumb").unwrap();
        fs::write(&preexisting_user_file, b"user video").unwrap();

        let manager = DownloadManager::default();
        let first_owned = outputs_owned_folder(
            &root,
            &[first.to_string_lossy().into_owned()],
            &first_snapshots,
        )
        .unwrap();
        assert!(
            first_owned
                .files
                .contains_key(Path::new("01 - One [a] [mp4-best].webp"))
        );
        manager.record_owned_folder("abc", first_owned);

        // Resume: the first output and its sidecar already exist from this task.
        let mut resume_snapshots = HashMap::new();
        snapshot_directory(&root, &mut resume_snapshots);
        let previously_owned = manager.owned_folders_for("abc");
        let second = root.join("02 - Two [b] [mp4-best].mp4");
        let second_sidecar = root.join("02 - Two [b] [mp4-best].fr.srt");
        fs::write(&second, b"episode two").unwrap();
        fs::write(&second_sidecar, b"second subtitle").unwrap();

        let first_string = first.to_string_lossy().into_owned();
        let second_string = second.to_string_lossy().into_owned();
        let user_string = preexisting_user_file.to_string_lossy().into_owned();
        let mut prior = HashMap::new();
        record_prior_outputs(&first_string, "mp4", &mut prior, &previously_owned);
        assert!(!prior.contains_key(&first_string));
        record_prior_outputs(&user_string, "mp4", &mut prior, &previously_owned);
        assert!(prior.contains_key(&user_string));

        let outputs = classify_media_outputs(
            &HashSet::from([
                first_string.clone(),
                second_string.clone(),
                user_string.clone(),
            ]),
            &[
                first_string.clone(),
                second_string.clone(),
                user_string.clone(),
            ],
            "mp4",
            &prior,
            true,
        );
        assert!(outputs.produced.contains(&first_string));
        assert!(outputs.produced.contains(&second_string));
        assert!(!outputs.produced.contains(&user_string));
        assert_eq!(outputs.skipped, vec![user_string.clone()]);

        let produced: Vec<String> = outputs.produced.into_iter().collect();
        let resumed_owned = outputs_owned_folder(&root, &produced, &resume_snapshots).unwrap();
        assert!(
            resumed_owned
                .files
                .contains_key(Path::new("02 - Two [b] [mp4-best].fr.srt"))
        );
        assert!(
            !resumed_owned
                .files
                .contains_key(Path::new("01 - One [a] [mp4-best].webp"))
        );
        manager.record_owned_folder("abc", resumed_owned);

        let (stop_tx, _) = watch::channel(StopKind::Running);
        insert_test_task(
            &manager,
            playlist_item(
                dir.path(),
                DownloadStatus::Completed,
                Some(root.to_string_lossy().into_owned()),
            ),
            stop_tx,
            None,
        );

        let error = manager.remove("abc", true).await.unwrap_err();
        assert!(error.contains("03 - Three"), "{error}");
        assert!(!first.exists());
        assert!(!first_sidecar.exists());
        assert!(!second.exists());
        assert!(!second_sidecar.exists());
        assert_eq!(fs::read(&preexisting_user_file).unwrap(), b"user video");

        fs::remove_file(&preexisting_user_file).unwrap();
        manager.remove("abc", true).await.unwrap();
        assert!(!root.exists());
    }

    #[tokio::test]
    async fn single_media_sidecars_are_removed_without_touching_preexisting_files() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("notes.txt");
        let preexisting_subtitle = dir.path().join("video.en.srt");
        fs::write(&notes, b"keep notes").unwrap();
        fs::write(&preexisting_subtitle, b"user subtitle").unwrap();
        let mut snapshots = HashMap::new();
        snapshot_directory(dir.path(), &mut snapshots);

        let main = dir.path().join("video.mp4");
        let thumbnail = dir.path().join("video.webp");
        let subtitle = dir.path().join("video.fr.srt");
        let unrelated_looking = dir.path().join("video.notes.txt");
        fs::write(&main, b"video").unwrap();
        fs::write(&thumbnail, b"thumb").unwrap();
        fs::write(&subtitle, b"subtitle").unwrap();
        fs::write(&unrelated_looking, b"keep too").unwrap();

        let sidecars = sidecars_owned_folder(
            dir.path(),
            &[main.to_string_lossy().into_owned()],
            &snapshots,
        )
        .unwrap();
        assert!(sidecars.files.contains_key(Path::new("video.webp")));
        assert!(sidecars.files.contains_key(Path::new("video.fr.srt")));
        assert!(!sidecars.files.contains_key(Path::new("video.en.srt")));
        assert!(!sidecars.files.contains_key(Path::new("video.notes.txt")));
        assert!(!sidecars.files.contains_key(Path::new("video.mp4")));

        let manager = DownloadManager::default();
        manager.record_owned_folder("abc", sidecars);
        let published = published::PublishedOutput::capture(&main).ok();
        let (stop_tx, _) = watch::channel(StopKind::Running);
        insert_test_task(
            &manager,
            DownloadItem {
                id: "abc".into(),
                url: "https://example.org/video".into(),
                filename: "video.mp4".into(),
                directory: dir.path().to_string_lossy().into_owned(),
                dest_path: Some(main.to_string_lossy().into_owned()),
                total_bytes: 5,
                downloaded_bytes: 5,
                speed_bps: 0,
                status: DownloadStatus::Completed,
                error: None,
                extracted_to: None,
                created_at: 1,
                merge: false,
                extract_zip: false,
                media: Some(MediaOptions::default()),
            },
            stop_tx,
            published,
        );

        manager.remove("abc", true).await.unwrap();
        assert!(!main.exists());
        assert!(!thumbnail.exists());
        assert!(!subtitle.exists());
        assert_eq!(fs::read(&notes).unwrap(), b"keep notes");
        assert_eq!(fs::read(&preexisting_subtitle).unwrap(), b"user subtitle");
        assert_eq!(fs::read(&unrelated_looking).unwrap(), b"keep too");
        assert!(manager.get("abc").is_none());
    }

    #[test]
    fn default_and_builder_options_validate() {
        assert!(MediaOptions::default().validate().is_ok());
        assert!(
            MediaOptions::new("mp3", "320")
                .playlist(true)
                .playlist_items(Some("1-5,8".into()))
                .subtitles("en")
                .validate()
                .is_ok()
        );
        assert!(MediaOptions::new("avi", "best").validate().is_err());
        assert!(MediaOptions::new("mp4", "128").validate().is_err());
        assert!(
            MediaOptions::new("mp4", "best")
                .playlist_items(Some("not a range".into()))
                .validate()
                .is_err()
        );
    }

    #[test]
    fn validates_quality_by_format() {
        assert!(options("mp4", "1080").validate().is_ok());
        assert!(options("mp3", "320").validate().is_ok());
        assert!(options("mp3", "1080").validate().is_err());
        assert!(options("mp4", "--exec").validate().is_err());
        assert!(options("exe", "best").validate().is_err());
    }

    #[test]
    fn playlist_items_reject_leading_dash_and_flags() {
        assert!(valid_playlist_items("1"));
        assert!(valid_playlist_items("1,3-5"));
        assert!(valid_playlist_items("1-5, 8, 10 - 12"));
        assert_eq!(normalize_playlist_items("1-5, 8"), "1-5,8");
        assert!(!valid_playlist_items(""));
        assert!(!valid_playlist_items("--exec"));
        assert!(!valid_playlist_items("-1"));
        assert!(!valid_playlist_items(",1"));
        assert!(!valid_playlist_items("1-"));
    }

    #[tokio::test]
    async fn next_lossy_line_caps_oversized_lines_and_keeps_alignment() {
        let mut data = vec![b'a'; MAX_LINE_BYTES + 100];
        data.push(b'\n');
        data.extend_from_slice(b"after\n");
        let mut reader = BufReader::new(std::io::Cursor::new(data));
        let mut buf = Vec::new();
        let first = next_lossy_line(&mut reader, &mut buf)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.len(), MAX_LINE_BYTES);
        let second = next_lossy_line(&mut reader, &mut buf)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(second, "after");
        assert!(
            next_lossy_line(&mut reader, &mut buf)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn media_command_uses_isolated_temp_staging_dir() {
        let dir = tempfile::tempdir().unwrap();
        let item = DownloadItem {
            id: "abcd1234ef".into(),
            url: "https://example.org/video".into(),
            filename: String::new(),
            directory: dir.path().to_string_lossy().into_owned(),
            dest_path: None,
            total_bytes: 0,
            downloaded_bytes: 0,
            speed_bps: 0,
            status: DownloadStatus::Downloading,
            error: None,
            extracted_to: None,
            created_at: 0,
            merge: false,
            extract_zip: false,
            media: Some(MediaOptions::default()),
        };
        let cmd = MediaOptions::default().command(&item);
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let expected_home = format!("--paths=home:{}", item.directory);
        let expected_temp = format!(
            "--paths=temp:{}",
            MediaOptions::staging_dir(&item).display()
        );
        assert!(args.contains(&expected_home), "{args:?}");
        assert!(args.contains(&expected_temp), "{args:?}");
        assert!(
            MediaOptions::staging_dir(&item)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".siphon-media-")
        );
        assert!(MediaOptions::staging_dir(&item).is_dir());
    }

    #[test]
    fn progress_event_ignores_non_finite_and_negative_values() {
        let mut item = DownloadItem {
            id: "test".into(),
            url: "https://example.org/video".into(),
            filename: String::new(),
            directory: ".".into(),
            dest_path: None,
            total_bytes: 100,
            downloaded_bytes: 10,
            speed_bps: 5,
            status: DownloadStatus::Downloading,
            error: None,
            extracted_to: None,
            created_at: 0,
            merge: false,
            extract_zip: false,
            media: None,
        };
        event(&mut item, "SIPHON inf NaN -5");
        assert_eq!(item.downloaded_bytes, 0);
        assert_eq!(item.total_bytes, 0);
        assert_eq!(item.speed_bps, 0);
        event(&mut item, "SIPHON 12.9 100.0 250.5");
        assert_eq!(item.downloaded_bytes, 12);
        assert_eq!(item.total_bytes, 100);
        assert_eq!(item.speed_bps, 250);
    }

    #[tokio::test]
    #[ignore = "requires local yt-dlp, ffmpeg and ffprobe"]
    async fn downloads_video_and_extracts_audio() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = std::env::temp_dir().join(format!("siphon-media-{}", rand::random::<u64>()));
        fs::create_dir(&dir).unwrap();
        let input = dir.join("source.mp4");
        assert!(
            Command::new("ffmpeg")
                .args([
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=size=320x240:duration=1",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=duration=1",
                    "-c:v",
                    "libx264",
                    "-c:a",
                    "aac"
                ])
                .arg(&input)
                .status()
                .await
                .unwrap()
                .success()
        );
        let video = fs::read(&input).unwrap();
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/example.mp4", server.local_addr().unwrap());
        let worker = tokio::spawn(async move {
            while let Ok((mut stream, _)) = server.accept().await {
                let mut buf = [0; 4096];
                let _ = stream.read(&mut buf).await;
                let _=stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",video.len()).as_bytes()).await;
                let _ = stream.write_all(&video).await;
            }
        });
        for (format, quality) in [("mp3", "192"), ("mp4", "best")] {
            let opts = options(format, quality);
            let mut item = DownloadItem {
                id: "test".into(),
                url: url.clone(),
                filename: String::new(),
                directory: dir.to_string_lossy().into_owned(),
                dest_path: None,
                total_bytes: 0,
                downloaded_bytes: 0,
                speed_bps: 0,
                status: DownloadStatus::Downloading,
                error: None,
                extracted_to: None,
                created_at: 0,
                merge: false,
                extract_zip: false,
                media: Some(opts.clone()),
            };
            let (_stop_tx, stop_rx) = watch::channel(StopKind::Running);
            execute(opts.command(&item), stop_rx, |line| {
                println!("{line}");
                event(&mut item, line)
            })
            .await
            .unwrap();
            let path = PathBuf::from(item.dest_path.unwrap());
            assert_eq!(path.extension().unwrap(), format);
            assert!(path.metadata().unwrap().len() > 0);
            assert!(item.downloaded_bytes > 0);
            let probe = Command::new("ffprobe")
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "stream=codec_name,bit_rate",
                    "-of",
                    "csv=p=0",
                ])
                .arg(path)
                .output()
                .await
                .unwrap();
            assert!(probe.status.success());
            let streams = String::from_utf8_lossy(&probe.stdout);
            if format == "mp3" {
                assert!(streams.contains("mp3,192000"), "{streams}");
            } else {
                assert!(
                    streams.contains("h264") && streams.contains("aac"),
                    "{streams}"
                );
            }
        }
        worker.abort();
        fs::remove_dir_all(dir).unwrap();
    }
}
