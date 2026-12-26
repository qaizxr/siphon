//! Shared backend handles: one download manager, torrent engine and LAN
//! state per app process.

use std::sync::Arc;

use siphon_core::downloads::DownloadManager;
use siphon_core::lan::LanState;
use siphon_core::prefs;
use siphon_core::torrents::TorrentManager;

#[derive(Clone)]
pub struct Backend {
    pub downloads: DownloadManager,
    pub torrents: Arc<TorrentManager>,
    pub lan: LanState,
}

impl Backend {
    pub fn new(lan: LanState) -> Self {
        let downloads = DownloadManager::default();
        downloads.restore_from(&prefs::storage_dir().join("pending"));
        Self {
            downloads,
            torrents: Arc::new(TorrentManager::default()),
            lan,
        }
    }
}
