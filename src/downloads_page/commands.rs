use super::*;
impl DownloadsPage {
    /// Row shortcuts and the selection bar use the same pause and resume paths.
    pub(super) fn set_paused(&mut self, key: &QueueKey, paused: bool, cx: &mut Context<Self>) {
        if paused {
            self.disarm_sleep();
        }
        match key {
            QueueKey::Download(id) => {
                let result = if paused {
                    self.downloads.pause(id)
                } else {
                    self.downloads.resume(id).map(|_| ())
                };
                if let Err(message) = result {
                    self.error = Some(message.into());
                }
                self.items = self.downloads.list();
                cx.notify();
            }
            QueueKey::Torrent(id) => {
                let id = *id;
                let torrents = self.torrents.clone();
                run_async(
                    cx,
                    async move {
                        if paused {
                            torrents.pause(id).await
                        } else {
                            torrents.resume(id).await
                        }
                    },
                    |page, result, cx| {
                        if let Err(message) = result {
                            page.error = Some(message.into());
                        }
                        page.refresh_torrents(cx);
                        cx.notify();
                    },
                );
            }
        }
    }

    pub(super) fn open_folder(&mut self, path: String, cx: &mut Context<Self>) {
        if let Err(message) = platform::open_path(&path) {
            self.error = Some(message.into());
        }
        cx.notify();
    }

    pub(super) fn show_hash(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let downloads = self.downloads.clone();
        let target = id.clone();
        run_async_in(
            window,
            cx,
            async move { downloads.sha256(&id).await },
            move |page, window, result, cx| {
                match result {
                    Ok(hash) => {
                        page.verify_input
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        page.verify_target = Some((target.clone(), hash));
                        page.link_target = None;
                        page.files_target = None;
                        page.error = None;
                    }
                    Err(message) => page.error = Some(message.into()),
                }
                cx.notify();
            },
        );
    }

    pub(super) fn extract(&mut self, id: String, cx: &mut Context<Self>) {
        let downloads = self.downloads.clone();
        run_async(
            cx,
            async move { downloads.extract(&id).await },
            |page, result, cx| {
                match result {
                    Ok(path) => {
                        page.error = None;
                        page.items = page.downloads.list();
                        if let Err(message) = platform::open_path(&path) {
                            page.error = Some(message.into());
                        }
                    }
                    Err(message) => page.error = Some(message.into()),
                }
                cx.notify();
            },
        );
    }

    pub(super) fn remove_download(
        &mut self,
        id: String,
        delete_file: bool,
        cx: &mut Context<Self>,
    ) {
        self.disarm_sleep();
        let key = QueueKey::Download(id.clone());
        let downloads = self.downloads.clone();
        run_async(
            cx,
            async move { downloads.remove(&id, delete_file).await },
            move |page, result, cx| {
                page.confirm_remove = None;
                if page.selected.as_ref() == Some(&key) {
                    page.selected = None;
                }
                match result {
                    Ok(()) => page.error = None,
                    Err(message) => page.error = Some(message.into()),
                }
                page.items = page.downloads.list();
                cx.notify();
            },
        );
    }

    pub(super) fn remove_torrent(&mut self, id: usize, delete_files: bool, cx: &mut Context<Self>) {
        self.disarm_sleep();
        let key = QueueKey::Torrent(id);
        let torrents = self.torrents.clone();
        run_async(
            cx,
            async move { torrents.remove(id, delete_files).await },
            move |page, result, cx| {
                page.confirm_remove = None;
                if page.selected.as_ref() == Some(&key) {
                    page.selected = None;
                }
                match result {
                    Ok(()) => page.error = None,
                    Err(message) => page.error = Some(message.into()),
                }
                page.refresh_torrents(cx);
                cx.notify();
            },
        );
    }

    pub(super) fn open_link_editor(
        &mut self,
        target: LinkTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.link_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.link_input.read(cx).focus_handle(cx).focus(window, cx);
        self.link_target = Some(target);
        self.files_target = None;
        self.verify_target = None;
        self.error = None;
        cx.notify();
    }

    pub(super) fn save_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.link_target.clone() else {
            return;
        };
        let url = self.link_input.read(cx).value().trim().to_string();
        if url.is_empty() {
            self.error = Some("Enter a new link.".into());
            cx.notify();
            return;
        }
        match target {
            LinkTarget::Download(id) => {
                let downloads = self.downloads.clone();
                run_async_in(
                    window,
                    cx,
                    async move { downloads.update_url(&id, &url).await.map(|_| ()) },
                    |page, window, result, cx| {
                        match result {
                            Ok(()) => {
                                page.link_target = None;
                                page.link_input
                                    .update(cx, |state, cx| state.set_value("", window, cx));
                                page.error = None;
                                page.items = page.downloads.list();
                            }
                            Err(message) => page.error = Some(message.into()),
                        }
                        cx.notify();
                    },
                );
            }
            LinkTarget::Torrent { id, hash } => {
                let torrents = self.torrents.clone();
                run_async_in(
                    window,
                    cx,
                    async move { torrents.update_link(id, &hash, &url).await },
                    |page, window, result, cx| {
                        match result {
                            Ok(()) => {
                                page.link_target = None;
                                page.link_input
                                    .update(cx, |state, cx| state.set_value("", window, cx));
                                page.error = None;
                            }
                            Err(message) => page.error = Some(message.into()),
                        }
                        page.refresh_torrents(cx);
                        cx.notify();
                    },
                );
            }
        }
    }

    pub(super) fn open_torrent_files(&mut self, id: usize, name: String, cx: &mut Context<Self>) {
        let torrents = self.torrents.clone();
        run_async(
            cx,
            async move { torrents.files(id).await },
            move |page, result, cx| {
                match result {
                    Ok(files) => {
                        let selected = files
                            .iter()
                            .filter(|file| file.selected)
                            .map(|file| file.index)
                            .collect();
                        page.files_target = Some(FilesTarget {
                            id,
                            name: name.clone(),
                            files,
                            selected,
                        });
                        page.link_target = None;
                        page.verify_target = None;
                        page.error = None;
                    }
                    Err(message) => page.error = Some(message.into()),
                }
                cx.notify();
            },
        );
    }

    pub(super) fn toggle_torrent_file(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(target) = self.files_target.as_mut()
            && !target.selected.remove(&index)
        {
            target.selected.insert(index);
        }
        cx.notify();
    }

    pub(super) fn apply_torrent_files(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.files_target.clone() else {
            return;
        };
        let mut indices: Vec<usize> = target.selected.iter().copied().collect();
        indices.sort_unstable();
        let torrents = self.torrents.clone();
        run_async(
            cx,
            async move { torrents.set_files(target.id, indices).await },
            |page, result, cx| {
                match result {
                    Ok(()) => {
                        page.files_target = None;
                        page.error = None;
                    }
                    Err(message) => page.error = Some(message.into()),
                }
                page.refresh_torrents(cx);
                cx.notify();
            },
        );
    }

    pub(super) fn pause_all(&mut self, cx: &mut Context<Self>) {
        self.disarm_sleep();
        self.downloads.pause_all();
        self.items = self.downloads.list();
        let torrents = self.torrents.clone();
        run_async(
            cx,
            async move { torrents.pause_all().await },
            |page, result, cx| {
                if let Err(message) = result {
                    page.error = Some(message.into());
                }
                page.refresh_torrents(cx);
                cx.notify();
            },
        );
    }

    pub(super) fn resume_all(&mut self, cx: &mut Context<Self>) {
        self.downloads.resume_all();
        self.items = self.downloads.list();
        let torrents = self.torrents.clone();
        run_async(
            cx,
            async move { torrents.resume_all().await },
            |page, result, cx| {
                if let Err(message) = result {
                    page.error = Some(message.into());
                }
                page.refresh_torrents(cx);
                cx.notify();
            },
        );
    }
}
