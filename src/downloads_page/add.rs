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
        self.error = None;
        self.open_next_incoming_torrent(window, cx);
        self.return_to_queue(window, cx);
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
        self.composer_open = false;
        self.history_open = false;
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

    fn download_added(&mut self, source: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        self.composer_open = false;
        self.clear_queue_filters(window, cx);
        // A torrent can also arrive from Explorer while a different URL is being edited.
        if self.input.read(cx).value().trim() == source.trim() {
            self.input
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
    }

    pub(super) fn add_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.input.read(cx).value().to_string();
        let lines: Vec<String> = raw.split_whitespace().map(str::to_string).collect();
        if lines.is_empty() {
            self.link_error = Some("Enter a URL or magnet link to start a download.");
            self.focus_link(window, cx);
            cx.notify();
            return;
        }
        if lines.len() > 1 {
            if lines.iter().all(|line| link_kind(line).is_none()) {
                self.link_error = Some("Paste a file link, video link, or magnet link.");
                self.focus_link(window, cx);
                cx.notify();
            } else {
                self.add_batch(raw, lines, window, cx);
            }
            return;
        }

        let line = lines[0].clone();
        let extract_zip = prefs::snapshot().extract_zip;
        match link_kind(&line) {
            Some(LinkKind::Torrent) => self.open_torrent(line, window, cx),
            Some(LinkKind::Media) => {
                self.composer_open = false;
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
                    Ok(_) => self.download_added(&line, window, cx),
                    Err(message) => self.error = Some(message.into()),
                }
                self.items = self.downloads.list();
                if self.error.is_none() {
                    self.return_to_queue(window, cx);
                }
                cx.notify();
            }
            None => {
                self.link_error = Some("Paste a file link, video link, or magnet link.");
                self.focus_link(window, cx);
                cx.notify();
            }
        }
    }

    fn add_batch(
        &mut self,
        submitted: String,
        lines: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.batch_submitting {
            return;
        }
        self.batch_submitting = true;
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
                        Some(LinkKind::Media) => {
                            Err("Add media links one at a time to choose a format.".into())
                        }
                        Some(LinkKind::File) => downloads
                            .add(&line, None, extract_zip, true, None)
                            .map(|_| ()),
                        None => Err("Check the remaining links and try again.".into()),
                    };
                    match result {
                        Ok(()) => added += 1,
                        Err(message) => failed.push((line, message)),
                    }
                }
                (added, failed)
            },
            move |page, window, (added, failed), cx| {
                page.finish_batch(&submitted, added, failed, window, cx);
            },
        );
    }

    fn finish_batch(
        &mut self,
        submitted: &str,
        added: usize,
        failed: Vec<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.batch_submitting = false;
        self.items = self.downloads.list();
        if added > 0 {
            self.clear_queue_filters(window, cx);
        }
        // An asynchronous request must never replace a newer draft.
        if self.input.read(cx).value().as_ref() == submitted {
            if failed.is_empty() {
                self.composer_open = false;
                self.return_to_queue(window, cx);
            } else if added > 0 && self.can_add() {
                self.focus_link(window, cx);
            }
            let remaining = failed
                .iter()
                .map(|(line, _)| line.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            self.input
                .update(cx, |state, cx| state.set_value(remaining, window, cx));
        }
        self.error = failed.first().map(|(_, message)| {
            format!("Added {added} of {}. {message}", added + failed.len()).into()
        });
        cx.notify();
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
                        let source = draft.source.clone();
                        page.download_added(&source, window, cx);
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
                self.download_added(&pending.url, window, cx);
                self.close_add_dialog(window, cx);
            }
            Err(message) => self.error = Some(message.into()),
        }
        self.items = self.downloads.list();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    #[gpui::test]
    async fn submitting_downloads_reveals_the_queue_and_protects_newer_input(
        cx: &mut TestAppContext,
    ) {
        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| {
                        DownloadsPage::new(
                            window,
                            cx,
                            crate::backend::Backend::new(siphon_core::lan::LanState::default()),
                        )
                    })
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let page = window.root(&mut cx).unwrap();
        let draft = "https://example.test/next.zip";
        let original = "https://example.test/a.zip https://example.test/b.zip";
        page.update_in(&mut cx, |page, window, cx| {
            page.filter = StatusFilter::Completed;
            page.search
                .update(cx, |input, cx| input.set_value("existing", window, cx));
            page.input
                .update(cx, |input, cx| input.set_value("plain text", window, cx));
        });
        page.update_in(&mut cx, |page, window, cx| {
            page.add_source(window, cx);
            assert!(page.link_error.is_some());
            assert!(page.filter == StatusFilter::Completed);
            assert_eq!(page.search.read(cx).value().as_ref(), "existing");
            page.input
                .update(cx, |input, cx| input.set_value(draft, window, cx));
        });
        page.update_in(&mut cx, |page, window, cx| {
            page.finish_batch(original, 2, Vec::new(), window, cx);
            assert!(page.filter == StatusFilter::All);
            assert!(page.search.read(cx).value().is_empty());
            assert_eq!(page.input.read(cx).value().as_ref(), draft);
            page.filter = StatusFilter::Paused;
            page.download_added("local.torrent", window, cx);
            assert!(page.filter == StatusFilter::All);
            assert_eq!(page.input.read(cx).value().as_ref(), draft);
            page.input
                .update(cx, |input, cx| input.set_value(original, window, cx));
            let failed = "https://example.test/b.zip";
            page.finish_batch(
                original,
                1,
                vec![(failed.into(), "Unavailable".into())],
                window,
                cx,
            );
            assert_eq!(page.input.read(cx).value().as_ref(), failed);
            assert!(page.error.is_some());
            page.download_added(failed, window, cx);
            assert!(page.input.read(cx).value().is_empty());
            assert!(page.error.is_none());
        });
    }
}
