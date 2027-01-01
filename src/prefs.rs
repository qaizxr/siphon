mod settings;
use serde::{Deserialize, Serialize};
pub use settings::Settings;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(Default)]
pub enum ConflictPolicy {
    #[default]
    KeepBoth,
    Replace,
    Skip,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TrustedPeer {
    pub ip: String,
    pub port: u16,
    pub name: String,
    pub paired_at: u64,
    #[serde(default)]
    pub incoming_token: String,
    #[serde(default)]
    pub outgoing_token: String,
    #[serde(default)]
    pub cert_fingerprint: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryRecord {
    pub id: String,
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub bytes: u64,
    pub status: String,
    #[serde(default)]
    pub destination: Option<String>,
    #[serde(default)]
    pub duration_secs: f64,
    #[serde(default)]
    pub when: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Prefs {
    pub download_view: DownloadView,
    pub dark_mode: bool,
    pub device_name: String,
    pub port: u16,
    pub download_dir: String,
    pub conflict_policy: ConflictPolicy,
    pub auto_accept: bool,
    pub extract_zip: bool,
    /// Adapter IDs or IPs the user turned off in Networks. Empty means all
    /// connected adapters participate in automatic merging.
    pub disabled_adapters: Vec<String>,
    pub trusted: Vec<TrustedPeer>,
    pub history: Vec<HistoryRecord>,
    pub max_concurrent_downloads: usize,
    pub speed_limit_kbps: u64,
    pub clipboard_watcher: bool,
    pub close_to_tray: bool,
    pub notify_on_complete: bool,
    pub dont_seed_torrents: bool,
    pub remove_completed_torrents: bool,
    pub upload_limit_kbps: u64,
    pub start_with_windows: bool,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DownloadView {
    #[default]
    List,
    Table,
}

impl Default for Prefs {
    fn default() -> Self {
        let device_name = std::env::var("COMPUTERNAME")
            .ok()
            .filter(|s| valid_device_name(s))
            .unwrap_or_else(|| "Windows PC".to_string());
        Self {
            download_view: DownloadView::List,
            dark_mode: false,
            device_name,
            port: 47321,
            download_dir: default_download_dir().to_string_lossy().to_string(),
            conflict_policy: ConflictPolicy::KeepBoth,
            auto_accept: false,
            extract_zip: false,
            disabled_adapters: Vec::new(),
            trusted: Vec::new(),
            history: Vec::new(),
            max_concurrent_downloads: 3,
            speed_limit_kbps: 0,
            clipboard_watcher: false,
            close_to_tray: true,
            notify_on_complete: true,
            dont_seed_torrents: true,
            remove_completed_torrents: false,
            upload_limit_kbps: 0,
            start_with_windows: false,
        }
    }
}

pub fn storage_dir() -> PathBuf {
    let base = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir);
    let dir = base.join("Siphon");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn default_download_dir() -> PathBuf {
    dirs::download_dir().unwrap_or_else(|| dirs::home_dir().unwrap_or_else(std::env::temp_dir))
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn valid_device_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.trim().chars().count() <= 64
        && !name.chars().any(|c| c.is_control())
}

/// Trims and validates user-editable fields before a settings save.
/// Load-time repair in `state()` is separate: it fixes bad persisted values
/// instead of rejecting them.
pub fn normalize_for_save(prefs: &mut Settings) -> Result<(), String> {
    prefs.device_name = prefs.device_name.trim().to_string();
    if !valid_device_name(&prefs.device_name) {
        return Err("Device name must be between 1 and 64 characters".to_string());
    }
    if prefs.port < 1024 {
        return Err("Choose a port between 1024 and 65535".to_string());
    }
    prefs.download_dir = prefs.download_dir.trim().to_string();
    if prefs.download_dir.is_empty() {
        return Err("Choose a download folder".to_string());
    }
    if prefs.max_concurrent_downloads > 16 {
        return Err("Max concurrent downloads must be between 0 and 16".to_string());
    }
    Ok(())
}

struct PrefsState {
    load_error: Option<String>,
    prefs: RwLock<Arc<Prefs>>,
}

static STATE: OnceLock<PrefsState> = OnceLock::new();
/// Hot-path mirror of `Prefs::speed_limit_kbps`, updated on every committed
/// change so download workers can check it without cloning all preferences.
static SPEED_LIMIT_KBPS: AtomicU64 = AtomicU64::new(0);
/// Serializes preference writers without holding the prefs lock across the
/// disk write and fsync.
static UPDATE_LOCK: Mutex<()> = Mutex::new(());

fn state() -> &'static PrefsState {
    STATE.get_or_init(|| {
        let prefs_dir = storage_dir();
        let path = prefs_dir.join("settings.json");
        let loaded = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<Prefs>(&bytes).map_err(|e| e.to_string()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Prefs::default()),
            Err(err) => Err(err.to_string()),
        };
        let (mut prefs, load_error) = match loaded {
            Ok(prefs) => (prefs, None),
            Err(err) => {
                let message = format!(
                    "Cannot load {}. Fix the file and restart Siphon before saving settings: {err}",
                    path.display()
                );
                log::error!("{message}");
                (Prefs::default(), Some(message))
            }
        };

        let defaults = Prefs::default();
        prefs.device_name = prefs.device_name.trim().to_string();
        if !valid_device_name(&prefs.device_name) {
            prefs.device_name = defaults.device_name;
        }
        if prefs.port < 1024 {
            prefs.port = defaults.port;
        }
        if prefs.download_dir.trim().is_empty() {
            prefs.download_dir = defaults.download_dir;
        }
        if prefs.max_concurrent_downloads > 16 {
            prefs.max_concurrent_downloads = 16;
        }
        if let Err(err) = fs::create_dir_all(&prefs.download_dir) {
            log::warn!(
                "cannot create download directory {}: {err}",
                prefs.download_dir
            );
        }
        SPEED_LIMIT_KBPS.store(prefs.speed_limit_kbps, Ordering::Relaxed);
        PrefsState {
            load_error,
            prefs: RwLock::new(Arc::new(prefs)),
        }
    })
}

pub fn snapshot() -> Prefs {
    snapshot_arc().as_ref().clone()
}

/// Cheap snapshot for callers that only need to read preferences.
pub fn snapshot_arc() -> Arc<Prefs> {
    state()
        .prefs
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Cheap hot-path accessor for the download speed limit.
pub fn speed_limit_kbps() -> u64 {
    SPEED_LIMIT_KBPS.load(Ordering::Relaxed)
}

/// Writes `payload` to `path` via a synced temp file in the same directory,
/// so a crash cannot leave a half-written file behind.
pub(crate) fn atomic_write_bytes(path: &Path, payload: &[u8]) -> Result<(), String> {
    StagedWrite::new(path, payload)?.commit()
}

pub(crate) struct StagedWrite {
    path: PathBuf,
    temp: tempfile::NamedTempFile,
}

impl StagedWrite {
    pub(crate) fn new(path: &Path, payload: &[u8]) -> Result<Self, String> {
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        use std::io::Write;
        let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
        tmp.write_all(payload).map_err(|e| e.to_string())?;
        tmp.as_file().sync_data().map_err(|e| e.to_string())?;
        Ok(Self {
            path: path.to_owned(),
            temp: tmp,
        })
    }
    pub(crate) fn commit(self) -> Result<(), String> {
        self.temp.persist(self.path).map_err(|e| e.to_string())?;
        Ok(())
    }
}

fn save_locked(prefs: &Prefs) -> Result<(), String> {
    let payload = serde_json::to_vec_pretty(prefs).map_err(|e| e.to_string())?;
    atomic_write_bytes(&storage_dir().join("settings.json"), &payload)
}

pub fn ensure_writable() -> Result<(), String> {
    if let Some(err) = &state().load_error {
        return Err(err.clone());
    }
    Ok(())
}

pub fn update(f: impl FnOnce(&mut Prefs)) -> Result<Prefs, String> {
    ensure_writable()?;
    let _update = UPDATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut next = snapshot();
    f(&mut next);
    // Persist without holding the prefs lock so readers never block on fsync.
    save_locked(&next)?;
    SPEED_LIMIT_KBPS.store(next.speed_limit_kbps, Ordering::Relaxed);
    {
        let mut guard = state().prefs.write().unwrap_or_else(|e| e.into_inner());
        *guard = Arc::new(next.clone());
    }
    crate::events::emit("prefs-updated", ());
    Ok(next)
}

fn retain_enabled_adapters(disabled: &mut Vec<String>, id: &str, ip: &str) {
    disabled.retain(|key| {
        key != id
            && key != ip
            && !(!ip.is_empty() && key.rsplit_once('|').is_some_and(|(_, k_ip)| k_ip == ip))
    });
}

/// Turns a network adapter on or off for LAN features. Adapters are keyed by
/// both id and IP because either can change between runs.
pub fn set_adapter_enabled(id: &str, ip: &str, enabled: bool) -> Result<Prefs, String> {
    if id.trim().is_empty() {
        return Err("Missing adapter ID".to_string());
    }
    update(|current| {
        retain_enabled_adapters(&mut current.disabled_adapters, id, ip);
        if !enabled {
            current.disabled_adapters.push(id.to_string());
        }
    })
}

pub fn add_history(record: HistoryRecord) {
    if let Err(err) = try_add_history(record) {
        log::warn!("Failed to save history: {err}");
    }
}

pub fn try_add_history(record: HistoryRecord) -> Result<(), String> {
    update(|prefs| {
        prefs.history.retain(|item| item.id != record.id);
        prefs.history.insert(0, record);
        prefs.history.truncate(200);
    })
    .map(|_| ())
}

pub fn is_trusted(ip: &str) -> bool {
    state()
        .prefs
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .trusted
        .iter()
        .any(|peer| peer.ip == ip)
}

pub fn trust_peer(
    ip: &str,
    port: u16,
    name: &str,
    incoming: &str,
    outgoing: &str,
    cert_fingerprint: &str,
) -> Result<(), String> {
    update(|prefs| {
        prefs.trusted.retain(|peer| peer.ip != ip);
        prefs.trusted.push(TrustedPeer {
            ip: ip.to_string(),
            port,
            name: name.to_string(),
            paired_at: now_secs(),
            incoming_token: incoming.to_string(),
            outgoing_token: outgoing.to_string(),
            cert_fingerprint: cert_fingerprint.to_string(),
        });
        prefs.trusted.sort_by_key(|a| a.name.to_lowercase());
    })
    .map(|_| ())
}

pub fn remove_trusted(ip: &str) -> Result<Prefs, String> {
    update(|prefs| prefs.trusted.retain(|peer| peer.ip != ip))
}

pub fn diagnostics_report() -> String {
    let prefs = snapshot();
    let adapters = crate::adapters::list().unwrap_or_default();
    let redacted_dir = redact_download_dir(&prefs.download_dir);
    let mut out = String::new();
    out.push_str(&format!(
        "Siphon {}\nAdapters: {}\nDevice name: (omitted)\nPort: {}\nDownload dir: {}\nHistory entries: {}\n",
        env!("CARGO_PKG_VERSION"),
        adapters.len(),
        prefs.port,
        redacted_dir,
        prefs.history.len()
    ));
    for adapter in &adapters {
        out.push_str(&format!(
            "- {} | {} | {} | {}\n",
            adapter.name, adapter.ip, adapter.kind, adapter.speed_label
        ));
    }
    out.push_str("\nRecent activity (titles, paths and device names omitted):\n");
    for item in prefs.history.iter().take(50) {
        out.push_str(&format!(
            "- {} | {} bytes | {} | {:.2}s\n",
            item.kind, item.bytes, item.status, item.duration_secs
        ));
    }
    out
}

fn redact_download_dir(dir: &str) -> String {
    if let Some(home) = dirs::home_dir() {
        let dir_path = Path::new(dir);
        if let Ok(rel) = dir_path.strip_prefix(&home) {
            let rel_str = rel.to_string_lossy();
            if rel_str.is_empty() {
                return "<home>".to_string();
            }
            return format!("<home>/{}", rel_str.replace('\\', "/"));
        }
    }
    "<redacted>".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_name_limit_counts_characters() {
        assert!(valid_device_name("Windows PC"));
        assert!(!valid_device_name("   "));
        assert!(!valid_device_name(&"a".repeat(65)));
        assert!(valid_device_name(&"é".repeat(64)));
        assert!(!valid_device_name(&"é".repeat(65)));
        assert!(!valid_device_name("bad\nname"));
    }

    #[test]
    fn re_enabling_adapter_removes_legacy_name_ip_entries() {
        let mut disabled = vec![
            "Ethernet|192.168.1.5".to_string(),
            "luid:0001".to_string(),
            "192.168.1.5".to_string(),
            "Wi-Fi|192.168.1.6".to_string(),
        ];
        retain_enabled_adapters(&mut disabled, "luid:0001", "192.168.1.5");
        assert_eq!(disabled, vec!["Wi-Fi|192.168.1.6".to_string()]);
    }

    #[test]
    fn presentation_preferences_round_trip_and_upgrade() {
        let mut prefs: Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(prefs.download_view, DownloadView::List);
        assert!(!prefs.dark_mode);
        let draft = Settings::from(&prefs);
        prefs.download_view = DownloadView::Table;
        prefs.dark_mode = true;
        draft.apply(&mut prefs);
        let reopened: Prefs = serde_json::from_value(serde_json::to_value(prefs).unwrap()).unwrap();
        assert_eq!(reopened.download_view, DownloadView::Table);
        assert!(reopened.dark_mode);
    }
}
