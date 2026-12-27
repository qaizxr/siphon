use super::*;
// Keep a lock on each record so a second app instance cannot resume an active writer.
pub(super) struct Recovery {
    pub(super) path: PathBuf,
    _lock: File,
}

impl Recovery {
    // Lock a stable sibling so Windows can replace the JSON while the lock is held.
    pub(super) fn lock(path: PathBuf) -> Result<Self, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("lock"))
            .map_err(|e| e.to_string())?;
        file.try_lock().map_err(|e| e.to_string())?;
        Ok(Self { path, _lock: file })
    }
    pub(super) fn create(root: &Path, item: &DownloadItem) -> Result<Self, String> {
        fs::create_dir_all(root).map_err(|e| e.to_string())?;
        let record = Self::lock(root.join(format!("{}.json", item.id)))?;
        let mut temp = tempfile::NamedTempFile::new_in(root).map_err(|e| e.to_string())?;
        serde_json::to_writer(&mut temp, item).map_err(|e| e.to_string())?;
        temp.as_file().sync_data().map_err(|e| e.to_string())?;
        temp.persist_noclobber(&record.path)
            .map_err(|e| e.to_string())?;
        Ok(record)
    }
    pub(super) fn clear(&self) -> Result<(), String> {
        if let Err(err) = fs::remove_file(&self.path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(format!("Could not clear download recovery record: {err}"));
        }
        if let Err(err) = fs::remove_file(self.path.with_extension("lock"))
            && err.kind() != std::io::ErrorKind::NotFound
        {
            log::warn!("Could not remove download recovery lock: {err}");
        }
        Ok(())
    }
    pub(super) fn forget(self) {
        if let Err(err) = self.clear() {
            log::warn!("{err}");
        }
    }
}
