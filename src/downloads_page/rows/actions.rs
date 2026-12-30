//! One command set for the selection bar, row shortcut, context menu and keyboard.
use super::*;
use gpui_component::menu::{PopupMenu, PopupMenuItem};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Command {
    Pause,
    Resume,
    Cancel,
    Reveal,
    Extract,
    Checksum,
    Folder,
    Sequential,
    Files,
    EditLink,
    Remove,
}

impl Command {
    fn label(self) -> &'static str {
        match self {
            Self::Pause => "Pause",
            Self::Resume => "Resume",
            Self::Cancel => "Cancel",
            Self::Reveal => "Show file",
            Self::Extract => "Extract",
            Self::Checksum => "Hash",
            Self::Folder => "Folder",
            Self::Sequential => "Sequential",
            Self::Files => "Files",
            Self::EditLink => "Link",
            Self::Remove => "Remove",
        }
    }

    pub(super) fn description(self) -> &'static str {
        match self {
            Self::Reveal => "Show in folder",
            Self::Extract => "Extract ZIP",
            Self::Checksum => "View checksum…",
            Self::Folder => "Open folder",
            Self::Sequential => "Sequential download",
            Self::Files => "Choose files…",
            Self::EditLink => "Change link…",
            Self::Remove => "Remove…",
            _ => self.label(),
        }
    }

    pub(super) fn icon(self) -> Option<&'static str> {
        match self {
            Self::Pause => Some("icons/pause.svg"),
            Self::Resume => Some("icons/resume.svg"),
            Self::Cancel => Some("icons/stop-circle.svg"),
            Self::Folder => Some("visuals/folder.svg"),
            Self::EditLink => Some("visuals/link.svg"),
            Self::Remove => Some("icons/delete.svg"),
            _ => None,
        }
    }

    fn destructive(self) -> bool {
        matches!(self, Self::Remove | Self::Cancel)
    }
}

impl Source<'_> {
    pub(super) fn shortcut(&self) -> Option<Command> {
        match self {
            Self::File(item) if item.status == DownloadStatus::Completed => Some(Command::Folder),
            Self::File(item) if !item.status.is_active() => Some(Command::Resume),
            Self::Torrent(item) if item.state == TorrentState::Paused => Some(Command::Resume),
            Self::Torrent(item) if item.state == TorrentState::Error => None,
            _ => Some(Command::Pause),
        }
    }

    pub(super) fn reveal(&self) -> Option<Command> {
        match self {
            Self::File(item) if item.status == DownloadStatus::Completed => {
                Some(if item.dest_path.is_some() {
                    Command::Reveal
                } else {
                    Command::Folder
                })
            }
            Self::Torrent(item) if item.finished => Some(Command::Folder),
            _ => None,
        }
    }

    fn commands(&self) -> Vec<Command> {
        use Command::*;
        let mut commands = Vec::with_capacity(6);
        match self {
            Self::File(item) if item.status == DownloadStatus::Completed => {
                if let Some(path) = &item.dest_path {
                    commands.push(Reveal);
                    if path.to_ascii_lowercase().ends_with(".zip") {
                        commands.push(Extract);
                    }
                }
                commands.extend([Checksum, Folder]);
            }
            Self::File(item) => {
                if item.status.is_active() {
                    commands.extend([Pause, Cancel]);
                } else {
                    commands.push(Resume);
                }
                commands.extend([Folder, EditLink]);
            }
            Self::Torrent(item) => {
                if let Some(toggle) = self.shortcut() {
                    commands.push(toggle);
                }
                commands.extend([Folder, Sequential, Files]);
                if !item.finished {
                    commands.push(EditLink);
                }
            }
        }
        commands.push(Remove);
        commands
    }

    fn sequential(&self) -> bool {
        matches!(self, Self::Torrent(item) if item.sequential)
    }

    pub(super) fn buttons(
        &self,
        key: &QueueKey,
        theme: &Palette,
        cx: &mut Context<DownloadsPage>,
    ) -> Vec<AnyElement> {
        self.commands()
            .into_iter()
            .map(|command| {
                let key = key.clone();
                let label = command.label();
                let content = match command.icon() {
                    Some(icon) => crate::ui::icon_label(icon, label),
                    None => label.into(),
                };
                let checked = command == Command::Sequential && self.sequential();
                window_action_button(label, content, false, theme, cx, move |page, window, cx| {
                    page.run_command(&key, command, window, cx)
                })
                .px(px(8.))
                .text_size(px(13.))
                .bg(gpui::transparent_black())
                .border_color(gpui::transparent_black())
                .aria_label(label)
                .aria_description(command.description())
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(command.description()).build(window, cx)
                })
                .when(command == Command::Resume, |el| {
                    el.text_color(theme.accent_text)
                })
                .when(command.destructive(), |el| el.text_color(theme.destructive))
                .when(checked, |el| {
                    el.bg(theme.control_selected).aria_selected(true).child(
                        svg()
                            .path("icons/check.svg")
                            .size(px(14.))
                            .text_color(theme.success),
                    )
                })
                .into_any_element()
            })
            .collect()
    }
}

pub(super) fn context_menu(
    menu: PopupMenu,
    owner: &gpui::WeakEntity<DownloadsPage>,
    key: &QueueKey,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Ok(Some((commands, sequential))) = owner.update(cx, |page, cx| {
        let source = page.source(key)?;
        let commands = source.commands();
        let sequential = source.sequential();
        page.selected = Some(key.clone());
        page.confirm_remove = None;
        page.queue_focus.focus(window, cx);
        cx.notify();
        Some((commands, sequential))
    }) else {
        return menu;
    };
    let mut menu = menu.min_w(px(194.)).accessibility_label("Download actions");
    for command in commands {
        let owner = owner.clone();
        let key = key.clone();
        if command == Command::Remove {
            menu = menu.separator();
        }
        let mut item = PopupMenuItem::new(command.description()).on_click(move |_, window, cx| {
            owner
                .update(cx, |page, cx| page.run_command(&key, command, window, cx))
                .ok();
        });
        if let Some(icon) = command.icon() {
            item = item.icon(gpui_component::Icon::empty().path(icon));
        }
        if command == Command::Sequential {
            item = item.checked(sequential);
        }
        if command.destructive() {
            item = item.danger();
        }
        menu = menu.item(item);
    }
    menu
}

impl DownloadsPage {
    pub(super) fn source(&self, key: &QueueKey) -> Option<Source<'_>> {
        match key {
            QueueKey::Download(id) => self
                .items
                .iter()
                .find(|item| &item.id == id)
                .map(Source::File),
            QueueKey::Torrent(id) => self
                .torrent_items
                .iter()
                .find(|item| item.id == *id)
                .map(Source::Torrent),
        }
    }

    pub(super) fn run_command(
        &mut self,
        key: &QueueKey,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Downloads may finish or disappear while a menu is open. Resolve by ID again.
        let Some(source) = self.source(key) else {
            return;
        };
        if !source.commands().contains(&command) {
            return;
        }
        match (command, source) {
            (Command::Pause | Command::Resume, _) => {
                self.set_paused(key, command == Command::Pause, cx)
            }
            (Command::Cancel, Source::File(item)) => {
                let id = item.id.clone();
                self.disarm_sleep();
                if let Err(message) = self.downloads.cancel(&id) {
                    self.error = Some(message.into());
                }
                self.items = self.downloads.list();
                cx.notify();
            }
            (Command::Reveal, Source::File(item)) => {
                if let Some(path) = item.dest_path.clone() {
                    self.open_folder(path, cx);
                }
            }
            (Command::Extract, Source::File(item)) => self.extract(item.id.clone(), cx),
            (Command::Checksum, Source::File(item)) => self.show_hash(item.id.clone(), window, cx),
            (Command::Folder, Source::File(item)) => self.open_folder(item.directory.clone(), cx),
            (Command::Folder, Source::Torrent(item)) => {
                let id = item.id;
                let torrents = self.torrents.clone();
                run_async(
                    cx,
                    async move { torrents.open_folder(id).await },
                    |page, result, cx| {
                        if let Err(message) = result {
                            page.error = Some(message.into());
                        }
                        cx.notify();
                    },
                );
            }
            (Command::Sequential, Source::Torrent(item)) => {
                let (id, sequential) = (item.id, !item.sequential);
                let torrents = self.torrents.clone();
                run_async(
                    cx,
                    async move { torrents.set_sequential(id, sequential).await },
                    |page, result, cx| {
                        if let Err(message) = result {
                            page.error = Some(message.into());
                        }
                        page.refresh_torrents(cx);
                        cx.notify();
                    },
                );
            }
            (Command::Files, Source::Torrent(item)) => {
                self.open_torrent_files(item.id, item.name.clone(), cx)
            }
            (Command::EditLink, source) => {
                let target = match source {
                    Source::File(item) => LinkTarget::Download(item.id.clone()),
                    Source::Torrent(item) => LinkTarget::Torrent {
                        id: item.id,
                        hash: item.hash.clone(),
                    },
                };
                self.open_link_editor(target, window, cx);
            }
            (Command::Remove, _) => {
                self.selected = Some(key.clone());
                self.confirm_remove = Some(key.clone());
                cx.notify();
            }
            _ => {}
        }
    }
}
