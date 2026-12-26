use super::*;
// Check each existing directory before creating its children. The chosen root
// itself may be a user-selected linked folder.
pub(super) async fn prepare_destination(
    root: &Path,
    relative: &Path,
    directory: bool,
) -> Result<PathBuf, String> {
    let mut path = root.to_owned();
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err("Invalid transfer path".into());
        };
        path.push(name);
        if !directory && parts.peek().is_none() {
            break;
        }
        match tokio::fs::create_dir(&path).await {
            Ok(()) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("Could not create {}: {e}", path.display())),
        }
        let meta = tokio::fs::symlink_metadata(&path)
            .await
            .map_err(|e| e.to_string())?;
        if meta.is_symlink() || !meta.is_dir() {
            return Err(format!("Expected a regular folder at {}", path.display()));
        }
    }
    Ok(path)
}

pub(super) struct PartialReceive {
    file: Option<tokio::fs::File>,
    pub(super) path: Option<tempfile::TempPath>,
}

impl PartialReceive {
    pub(super) fn new(parent: &Path) -> std::io::Result<Self> {
        let (handle, path) = tempfile::NamedTempFile::new_in(parent)?.into_parts();
        Ok(Self {
            file: Some(tokio::fs::File::from_std(handle)),
            path: Some(path),
        })
    }

    pub(super) fn file_mut(&mut self) -> Option<&mut tokio::fs::File> {
        self.file.as_mut()
    }

    pub(super) async fn finish(
        mut self,
        target: &Path,
        policy: prefs::ConflictPolicy,
        name: &str,
    ) -> Result<(), String> {
        let mut out = self
            .file
            .take()
            .ok_or_else(|| format!("Could not write {name}"))?;
        out.flush()
            .await
            .map_err(|e| format!("Could not flush {name}: {e}"))?;
        out.sync_data()
            .await
            .map_err(|e| format!("Could not sync {name}: {e}"))?;
        drop(out);
        let path = self
            .path
            .take()
            .ok_or_else(|| format!("Could not write {name}"))?;
        downloads::publish_file(path, target, policy)
            .map(|_| ())
            .map_err(|e| format!("Could not save {name}: {e}"))
    }
}

impl Drop for PartialReceive {
    fn drop(&mut self) {
        // Close the handle before TempPath removes the file (important on Windows).
        drop(self.file.take());
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn receive_loop<R: AsyncRead + Unpin>(
    state: &LanState,
    transfer_id: &str,
    files: &[OfferFile],
    dest: &str,
    policy: prefs::ConflictPolicy,
    total: u64,
    mut reader: BufReader<R>,
    cancel_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    let dest_root = PathBuf::from(dest);
    let mut transferred = 0u64;
    let mut meter = downloads::SpeedMeter::new(0);
    let mut buf = vec![0u8; 1024 * 1024];

    for file in files {
        if *cancel_rx.borrow() {
            return Err("cancelled".to_string());
        }
        let rel = sanitize_rel(&file.name)?;
        let target = prepare_destination(&dest_root, Path::new(&rel), file.dir).await?;
        if file.dir {
            continue;
        }
        state.update_transfer(transfer_id, |t| {
            t.current_file = file.name.clone();
        });
        let Some(parent) = target.parent() else {
            return Err("Invalid destination path".to_string());
        };
        let skip_existing = matches!(policy, prefs::ConflictPolicy::Skip) && target.exists();
        let mut partial = if skip_existing {
            None
        } else {
            Some(
                PartialReceive::new(parent)
                    .map_err(|e| format!("Could not create {}: {e}", file.name))?,
            )
        };

        let mut remaining = file.size;
        while remaining > 0 {
            let to_read = remaining.min(buf.len() as u64) as usize;
            let read = if !reader.buffer().is_empty() {
                let buffered = reader.buffer();
                let take = buffered.len().min(to_read);
                buf[..take].copy_from_slice(&buffered[..take]);
                reader.consume(take);
                take
            } else {
                tokio::select! {
                    _ = wait_cancel(cancel_rx.clone()) => {
                        return Err("cancelled".to_string());
                    }
                    r = tokio::time::timeout(IO_TIMEOUT, reader.get_mut().read(&mut buf[..to_read])) => r.map_err(|_| "Sender stopped responding")?.map_err(|e| format!("Connection lost while receiving {}: {e}", file.name))?,
                }
            };
            if read == 0 {
                return Err(format!("The sender disconnected during {}", file.name));
            }
            if let Some(out) = partial.as_mut().and_then(PartialReceive::file_mut) {
                out.write_all(&buf[..read])
                    .await
                    .map_err(|e| format!("Could not write {}: {e}", file.name))?;
            }
            remaining -= read as u64;
            transferred += read as u64;
            if let Some(speed) = meter.update(transferred, 0.2) {
                state.update_transfer(transfer_id, |t| {
                    t.transferred_bytes = transferred;
                    t.speed_bps = speed;
                });
            }
        }
        if let Some(partial) = partial.take() {
            partial.finish(&target, policy, &file.name).await?;
        }
    }
    state.update_transfer(transfer_id, |t| {
        t.transferred_bytes = total;
    });
    Ok(())
}
