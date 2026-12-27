use super::*;

impl DownloadTask {
    pub(super) fn owns(&self, rx: &watch::Receiver<StopKind>) -> bool {
        self.stop_tx.subscribe().same_channel(rx)
            && current_stop(rx) == StopKind::Running
            && self.item.status.is_active()
    }
    pub(super) fn signal(&mut self, kind: StopKind) -> bool {
        if self.publishing {
            return false;
        }
        let active = self.item.status.is_active();
        self.item.status = match kind {
            StopKind::Pause if active => DownloadStatus::Paused,
            StopKind::Cancel if active || self.item.status == DownloadStatus::Paused => {
                DownloadStatus::Cancelled
            }
            _ => return false,
        };
        self.item.speed_bps = 0;
        self.stop_tx.send_replace(kind);
        true
    }
    pub(super) fn queue(&mut self) -> watch::Receiver<StopKind> {
        let (tx, rx) = watch::channel(StopKind::Running);
        self.stop_tx = tx;
        self.item.status = DownloadStatus::Queued;
        self.item.error = None;
        self.item.speed_bps = 0;
        self.published = None;
        rx
    }
    pub(super) fn begin_publish(&mut self, rx: &watch::Receiver<StopKind>) -> bool {
        if !self.owns(rx) || self.publishing {
            return false;
        }
        self.publishing = true;
        self.published = None;
        self.item.speed_bps = 0;
        true
    }
    pub(super) fn replace_url(
        &mut self,
        url: String,
        record: Option<prefs::StagedWrite>,
    ) -> Result<watch::Receiver<StopKind>, String> {
        if let Some(record) = record {
            record
                .commit()
                .map_err(|e| format!("Could not save replacement link: {e}"))?;
        }
        self.item.url = url;
        Ok(self.queue())
    }
}
