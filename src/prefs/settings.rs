use super::*;
/// Fields owned by the Settings page. History, peers and adapter choices
/// are updated independently while a draft is open.
#[derive(Clone, PartialEq)]
pub struct Settings {
    pub device_name: String,
    pub port: u16,
    pub download_dir: String,
    pub conflict_policy: ConflictPolicy,
    pub auto_accept: bool,
    pub extract_zip: bool,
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

impl From<&Prefs> for Settings {
    fn from(p: &Prefs) -> Self {
        Self {
            device_name: p.device_name.clone(),
            port: p.port,
            download_dir: p.download_dir.clone(),
            conflict_policy: p.conflict_policy,
            auto_accept: p.auto_accept,
            extract_zip: p.extract_zip,
            max_concurrent_downloads: p.max_concurrent_downloads,
            speed_limit_kbps: p.speed_limit_kbps,
            clipboard_watcher: p.clipboard_watcher,
            close_to_tray: p.close_to_tray,
            notify_on_complete: p.notify_on_complete,
            dont_seed_torrents: p.dont_seed_torrents,
            remove_completed_torrents: p.remove_completed_torrents,
            upload_limit_kbps: p.upload_limit_kbps,
            start_with_windows: p.start_with_windows,
        }
    }
}

impl Settings {
    pub fn apply(self, p: &mut Prefs) {
        p.device_name = self.device_name;
        p.port = self.port;
        p.download_dir = self.download_dir;
        p.conflict_policy = self.conflict_policy;
        p.auto_accept = self.auto_accept;
        p.extract_zip = self.extract_zip;
        p.max_concurrent_downloads = self.max_concurrent_downloads;
        p.speed_limit_kbps = self.speed_limit_kbps;
        p.clipboard_watcher = self.clipboard_watcher;
        p.close_to_tray = self.close_to_tray;
        p.notify_on_complete = self.notify_on_complete;
        p.dont_seed_torrents = self.dont_seed_torrents;
        p.remove_completed_torrents = self.remove_completed_torrents;
        p.upload_limit_kbps = self.upload_limit_kbps;
        p.start_with_windows = self.start_with_windows;
    }
}

#[test]
fn saving_settings_preserves_live_records() {
    let mut p = Prefs::default();
    let mut draft = Settings::from(&p);
    draft.extract_zip = true;
    p.disabled_adapters.push("wifi".into());
    p.trusted.push(TrustedPeer {
        ip: "192.168.1.2".into(),
        port: 1234,
        name: "peer".into(),
        paired_at: 1,
        incoming_token: String::new(),
        outgoing_token: String::new(),
        cert_fingerprint: String::new(),
    });
    p.history.push(HistoryRecord {
        id: "new".into(),
        kind: "download".into(),
        title: "file".into(),
        detail: String::new(),
        bytes: 12,
        status: "completed".into(),
        destination: None,
        duration_secs: 1.0,
        when: now_secs(),
    });
    draft.apply(&mut p);
    assert!(p.extract_zip);
    assert_eq!(p.history[0].id, "new");
    assert_eq!(p.trusted[0].name, "peer");
    assert_eq!(p.disabled_adapters, ["wifi"]);
}
