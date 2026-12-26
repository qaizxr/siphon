use super::*;
impl DownloadsPage {
    pub fn enqueue_incoming_torrents(
        &mut self,
        sources: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active_source = self.dialog.torrent().map(|p| p.source.clone());
        for source in sources {
            let Some(clean) = platform::sanitize_incoming_source_syntax(&source) else {
                continue;
            };
            let duplicate = active_source.as_deref() == Some(clean.as_str())
                || self.pending_incoming_torrents.iter().any(|s| s == &clean);
            if !duplicate {
                self.pending_incoming_torrents.push_back(clean);
            }
        }
        self.open_next_incoming_torrent(window, cx);
    }

    pub(super) fn close_add_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.dialog {
            AddDialog::Media(_) => {
                self.media_items
                    .update(cx, |state, cx| state.set_value("", window, cx));
            }
            AddDialog::Torrent(_) => {
                self.torrent_trackers
                    .update(cx, |state, cx| state.set_value("", window, cx));
            }
            AddDialog::Closed => {}
        }
        self.dialog = AddDialog::Closed;
        self.open_next_incoming_torrent(window, cx);
        cx.notify();
    }

    fn open_next_incoming_torrent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.dialog, AddDialog::Closed) {
            return;
        }
        if let Some(next) = self.pending_incoming_torrents.pop_front() {
            self.history_open = false;
            self.open_torrent(next, window, cx);
        }
    }

    pub(super) fn open_torrent(
        &mut self,
        source: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.dialog, AddDialog::Closed) {
            self.error = Some("Finish adding the current download first.".into());
            cx.notify();
            return;
        }
        self.dialog = AddDialog::Torrent(PendingTorrent::new(source));
        self.torrent_trackers
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.link_target = None;
        self.files_target = None;
        self.verify_target = None;
        self.error = None;
        self.modal_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn choose_torrent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        run_async_in(
            window,
            cx,
            platform::pick_torrent_async(),
            |page, window, path, cx| {
                if let Some(path) = path {
                    page.open_torrent(path, window, cx);
                }
            },
        );
    }

    pub(super) fn add_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.input.read(cx).value().to_string();
        let lines: Vec<String> = raw.split_whitespace().map(str::to_string).collect();
        if lines.is_empty() {
            return;
        }
        if lines.len() > 1 {
            self.add_batch(lines, window, cx);
            return;
        }

        let line = lines[0].clone();
        let extract_zip = prefs::snapshot().extract_zip;
        match link_kind(&line) {
            Some(LinkKind::Torrent) => self.open_torrent(line, window, cx),
            Some(LinkKind::Media) => {
                self.dialog = AddDialog::Media(PendingMedia {
                    url: line,
                    format: "mp4",
                    quality: "best",
                    subtitles: "off",
                    playlist: false,
                    metadata: false,
                    thumbnail: false,
                });
                self.media_items
                    .update(cx, |state, cx| state.set_value("", window, cx));
                self.link_target = None;
                self.files_target = None;
                self.verify_target = None;
                self.error = None;
                self.modal_focus.focus(window, cx);
                cx.notify();
            }
            Some(LinkKind::File) => {
                match self.downloads.add(&line, None, extract_zip, true, None) {
                    Ok(_) => {
                        self.error = None;
                        self.input
                            .update(cx, |state, cx| state.set_value("", window, cx));
                    }
                    Err(message) => self.error = Some(message.into()),
                }
                self.items = self.downloads.list();
                cx.notify();
            }
            None => {
                self.error = Some("Paste a file link, video link, or magnet link.".into());
                cx.notify();
            }
        }
    }

    pub(super) fn add_batch(
        &mut self,
        lines: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let downloads = self.downloads.clone();
        let torrents = self.torrents.clone();
        let extract_zip = prefs::snapshot().extract_zip;
        run_async_in(
            window,
            cx,
            async move {
                let mut added = 0usize;
                let mut failed: Vec<(String, String)> = Vec::new();
                for line in lines {
                    let result = match link_kind(&line) {
                        Some(LinkKind::Torrent) => torrents
                            .add(&line, None, false, None, None, false)
                            .await
                            .map(|_| ()),
                        Some(LinkKind::Media) => Err(format!(
                            "Skipped media link (add it on its own to choose options): {line}"
                        )),
                        Some(LinkKind::File) => downloads
                            .add(&line, None, extract_zip, true, None)
                            .map(|_| ()),
                        None => Err(format!("Invalid link: {line}")),
                    };
                    match result {
                        Ok(()) => added += 1,
                        Err(message) => failed.push((line, message)),
                    }
                }
                (added, failed)
            },
            |page, window, (added, failed), cx| {
                page.items = page.downloads.list();
                if failed.is_empty() {
                    page.error = None;
                    page.input
                        .update(cx, |state, cx| state.set_value("", window, cx));
                } else {
                    let remaining: String = failed
                        .iter()
                        .map(|(line, _)| line.as_str())
                        .collect::<Vec<_>>()
                        .join(" ");
                    page.input
                        .update(cx, |state, cx| state.set_value(remaining, window, cx));
                    page.error = Some(
                        format!(
                            "Added {added}. {}",
                            failed
                                .first()
                                .map(|(_, msg)| msg.as_str())
                                .unwrap_or_default()
                        )
                        .into(),
                    );
                }
                cx.notify();
            },
        );
    }

    pub(super) fn inspect_pending_torrent(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.dialog.torrent_mut() else {
            return;
        };
        if draft.inspecting || draft.adding {
            return;
        }
        draft.inspecting = true;
        let pending = draft.clone();
        self.error = None;
        cx.notify();
        let torrents = self.torrents.clone();
        run_async(
            cx,
            async move { torrents.inspect(&pending.source).await },
            move |page, result, cx| {
                let Some(draft) = page.dialog.current(&pending.id) else {
                    return;
                };
                draft.inspecting = false;
                match result {
                    Ok(preview) => {
                        draft.selected = preview.files.iter().map(|file| file.index).collect();
                        draft.preview = Some(preview);
                        page.error = None;
                    }
                    Err(message) => page.error = Some(message.into()),
                }
                cx.notify();
            },
        );
    }

    pub(super) fn toggle_torrent_preview_file(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(draft) = self.dialog.torrent_mut() else {
            return;
        };
        if !draft.selected.remove(&index) {
            draft.selected.insert(index);
        }
        cx.notify();
    }

    pub(super) fn add_pending_torrent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.dialog.torrent_mut() else {
            return;
        };
        if draft.adding {
            return;
        }
        let pending = draft.clone();
        let only_files = match &pending.preview {
            Some(preview) if pending.selected.len() < preview.files.len() => {
                if pending.selected.is_empty() {
                    self.error = Some("Select at least one file to download.".into());
                    cx.notify();
                    return;
                }
                let mut indices: Vec<usize> = pending.selected.iter().copied().collect();
                indices.sort_unstable();
                Some(indices)
            }
            _ => None,
        };
        if let Some(draft) = self.dialog.torrent_mut() {
            draft.adding = true;
        }
        self.error = None;
        cx.notify();
        let trackers: Vec<String> = self
            .torrent_trackers
            .read(cx)
            .value()
            .split(['\n', '\r', ',', ' '])
            .map(str::trim)
            .filter(|tracker| !tracker.is_empty())
            .map(str::to_string)
            .collect();
        let torrents = self.torrents.clone();
        run_async_in(
            window,
            cx,
            async move {
                torrents
                    .add(
                        &pending.source,
                        Some(pending.directory),
                        pending.paused,
                        only_files,
                        (!trackers.is_empty()).then_some(trackers),
                        pending.sequential,
                    )
                    .await
                    .map(|_| ())
            },
            move |page, window, result, cx| {
                let Some(draft) = page.dialog.current(&pending.id) else {
                    return;
                };
                draft.adding = false;
                match result {
                    Ok(()) => {
                        page.error = None;
                        page.input
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        page.close_add_dialog(window, cx);
                    }
                    Err(message) => page.error = Some(message.into()),
                }
                cx.notify();
            },
        );
    }

    pub(super) fn add_pending_media(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.dialog.media().cloned() else {
            return;
        };
        let items = self.media_items.read(cx).value().trim().to_string();
        let options = MediaOptions::new(pending.format, pending.quality)
            .playlist(pending.playlist)
            .playlist_items((pending.playlist && !items.is_empty()).then_some(items))
            .subtitles(pending.subtitles)
            .metadata(pending.metadata)
            .thumbnail(pending.thumbnail);
        match self
            .downloads
            .add(&pending.url, None, false, false, Some(options))
        {
            Ok(_) => {
                self.error = None;
                self.input
                    .update(cx, |state, cx| state.set_value("", window, cx));
                self.close_add_dialog(window, cx);
            }
            Err(message) => self.error = Some(message.into()),
        }
        self.items = self.downloads.list();
        cx.notify();
    }
}
