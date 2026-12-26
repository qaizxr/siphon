//! Downloads page: add links in bulk, file and torrent lists, filters,
//! history and bulk actions.

mod activity;
mod add;
mod commands;
mod dialogs;
mod rows;
use activity::Completions;
use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
};

use gpui::{
    AnimationExt as _, AnyElement, AppContext as _, Bounds, Context, Entity, ExternalPaths,
    FocusHandle, Focusable, FontWeight, Hsla, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, SharedString, SpringAnimation, StatefulInteractiveElement, Styled,
    Window, canvas, div, fill, point, prelude::FluentBuilder, px, size, svg,
};
use gpui_component::input::{Input, InputEvent, InputState};
use siphon_core::adapters::{self, Adapter};
use siphon_core::downloads::{DownloadItem, DownloadManager, DownloadStatus, MediaOptions};
use siphon_core::platform;
use siphon_core::prefs::{self, HistoryRecord};
use siphon_core::torrents::{
    TorrentFileProgress, TorrentItem, TorrentManager, TorrentPreview, TorrentState,
};

use crate::theme::{Palette, palette};
use crate::ui::{
    action_button, card, choice_button, empty_state, error_line, format_bytes, format_speed,
    format_when, muted, page_frame, run_async, run_async_in, section_heading, segmented_group,
    subscribe_events, toggle, window_action_button,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusFilter {
    All,
    Active,
    Paused,
    Completed,
}

const FILTERS: [(StatusFilter, &str, &str); 4] = [
    (StatusFilter::All, "All", "icons/download.svg"),
    (StatusFilter::Active, "Active", "icons/down.svg"),
    (StatusFilter::Paused, "Paused", "icons/pause.svg"),
    (StatusFilter::Completed, "Completed", "icons/check.svg"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinkKind {
    Torrent,
    Media,
    File,
}

#[derive(Clone, Debug, PartialEq)]
enum QueueKey {
    Download(String),
    Torrent(usize),
}

#[derive(Clone, PartialEq)]
enum LinkTarget {
    Download(String),
    Torrent { id: usize, hash: String },
}

#[derive(Clone)]
struct FilesTarget {
    id: usize,
    name: String,
    files: Vec<TorrentFileProgress>,
    selected: HashSet<usize>,
}

#[derive(Default)]
enum AddDialog {
    #[default]
    Closed,
    Torrent(PendingTorrent),
    Media(PendingMedia),
}
impl AddDialog {
    fn torrent(&self) -> Option<&PendingTorrent> {
        if let Self::Torrent(p) = self {
            Some(p)
        } else {
            None
        }
    }
    fn torrent_mut(&mut self) -> Option<&mut PendingTorrent> {
        if let Self::Torrent(p) = self {
            Some(p)
        } else {
            None
        }
    }
    fn media(&self) -> Option<&PendingMedia> {
        if let Self::Media(p) = self {
            Some(p)
        } else {
            None
        }
    }
    fn media_mut(&mut self) -> Option<&mut PendingMedia> {
        if let Self::Media(p) = self {
            Some(p)
        } else {
            None
        }
    }
    fn current(&mut self, id: &std::sync::Arc<()>) -> Option<&mut PendingTorrent> {
        self.torrent_mut()
            .filter(|p| std::sync::Arc::ptr_eq(&p.id, id))
    }
}
impl PendingTorrent {
    fn new(source: String) -> Self {
        Self {
            source,
            directory: prefs::snapshot().download_dir,
            ..Self::default()
        }
    }
}
#[test]
fn reopened_torrent_rejects_old_preview() {
    let old = PendingTorrent::default();
    let mut dialog = AddDialog::Torrent(PendingTorrent::default());
    assert!(dialog.current(&old.id).is_none());
    let id = dialog.torrent().unwrap().id.clone();
    assert!(dialog.current(&id).is_some());
    dialog = AddDialog::Closed;
    assert!(dialog.current(&id).is_none());
    assert_eq!(
        link_kind("https://tracker.example/file.torrent?passkey=abc"),
        Some(LinkKind::Torrent)
    );
    assert_eq!(
        link_kind("MAGNET:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"),
        Some(LinkKind::Torrent)
    );
}
#[derive(Clone, Default)]
struct PendingTorrent {
    id: std::sync::Arc<()>,
    preview: Option<TorrentPreview>,
    selected: HashSet<usize>,
    source: String,
    directory: String,
    paused: bool,
    sequential: bool,
    inspecting: bool,
    adding: bool,
}

#[derive(Clone)]
struct PendingMedia {
    url: String,
    format: &'static str,
    quality: &'static str,
    subtitles: &'static str,
    playlist: bool,
    metadata: bool,
    thumbnail: bool,
}

const MEDIA_FORMATS: [(&str, &str); 8] = [
    ("mp4", "MP4"),
    ("mkv", "MKV"),
    ("webm", "WebM"),
    ("mp3", "MP3"),
    ("m4a", "M4A"),
    ("opus", "Opus"),
    ("flac", "FLAC"),
    ("wav", "WAV"),
];

const MEDIA_SUBTITLES: [(&str, &str); 3] = [("off", "Off"), ("en", "English"), ("all", "All")];

fn media_qualities(format: &str) -> &'static [(&'static str, &'static str)] {
    match format {
        "mp4" | "mkv" | "webm" => &[
            ("best", "Best"),
            ("2160", "4K"),
            ("1440", "1440p"),
            ("1080", "1080p"),
            ("720", "720p"),
            ("480", "480p"),
            ("360", "360p"),
        ],
        "mp3" | "m4a" | "opus" => &[
            ("best", "Best"),
            ("320", "320k"),
            ("192", "192k"),
            ("128", "128k"),
        ],
        _ => &[("best", "Best")],
    }
}

fn link_kind(value: &str) -> Option<LinkKind> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let without_query = lower.split(['?', '#']).next().unwrap_or("");
    if lower.starts_with("magnet:") || without_query.ends_with(".torrent") {
        return Some(LinkKind::Torrent);
    }
    if is_media_link(&lower) {
        return Some(LinkKind::Media);
    }
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("www.") {
        return Some(LinkKind::File);
    }
    None
}

const MEDIA_HOSTS: [&str; 15] = [
    "youtube.com",
    "youtu.be",
    "vimeo.com",
    "soundcloud.com",
    "tiktok.com",
    "instagram.com",
    "twitch.tv",
    "dailymotion.com",
    "twitter.com",
    "x.com",
    "reddit.com",
    "facebook.com",
    "fb.watch",
    "bilibili.com",
    "rumble.com",
];

fn is_media_link(value: &str) -> bool {
    let without_scheme = value.split("://").nth(1).unwrap_or(value);
    let host = without_scheme
        .split('/')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");
    let host = host.strip_prefix("www.").unwrap_or(host);
    MEDIA_HOSTS
        .iter()
        .any(|media| host == *media || host.ends_with(&format!(".{media}")))
}

pub struct DownloadsPage {
    downloads: DownloadManager,
    torrents: Arc<TorrentManager>,
    items: Vec<DownloadItem>,
    torrent_items: Vec<TorrentItem>,
    input: Entity<InputState>,
    search: Entity<InputState>,
    search_text: String,
    filter: StatusFilter,
    link_input: Entity<InputState>,
    link_target: Option<LinkTarget>,
    files_target: Option<FilesTarget>,
    dialog: AddDialog,

    media_items: Entity<InputState>,
    torrent_trackers: Entity<InputState>,
    completion_banner: Option<SharedString>,
    download_completions: Completions,
    torrent_completions: Completions,
    torrents_refreshing: bool,
    speed_samples: VecDeque<(u64, u64)>,
    peak_download_bps: u64,
    expand_graph: bool,
    was_active: bool,
    clipboard_hint: Option<String>,
    ignored_clipboard: Option<String>,
    sleep_when_done: bool,
    sleep_pending: bool,
    history_open: bool,
    confirm_clear_history: bool,
    modal_focus: FocusHandle,
    history: Vec<HistoryRecord>,
    download_dir: String,
    adapters: Vec<Adapter>,
    disabled_adapters: Vec<String>,
    queue_focus: FocusHandle,
    queue_scroll: gpui::ScrollHandle,
    selected: Option<QueueKey>,
    sort: Option<(rows::Column, bool)>,
    confirm_remove: Option<QueueKey>,
    verify_input: Entity<InputState>,
    verify_target: Option<(String, String)>,
    error: Option<SharedString>,
}

impl DownloadsPage {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        backend: crate::backend::Backend,
    ) -> Self {
        let downloads = backend.downloads;
        let torrents = backend.torrents;
        let items = downloads.list();
        let initial_prefs = prefs::snapshot();
        let history = initial_prefs.history;
        let download_dir = initial_prefs.download_dir;
        let disabled_adapters = initial_prefs.disabled_adapters;

        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("File, media, or magnet link (Ctrl+L)")
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search (Ctrl+F)"));
        let link_input = cx.new(|cx| InputState::new(window, cx).placeholder("New link…"));
        let verify_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Expected SHA-256…"));
        let media_items =
            cx.new(|cx| InputState::new(window, cx).placeholder("Playlist items (e.g. 1-5,8)…"));
        let torrent_trackers =
            cx.new(|cx| InputState::new(window, cx).placeholder("Extra trackers (optional)…"));

        cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        cx.subscribe_in(&input, window, |page, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                page.add_source(window, cx);
            }
        })
        .detach();
        cx.subscribe(&search, |page, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                page.search_text = page.search.read(cx).value().to_string();
                page.reset_queue_selection();
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&verify_input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        cx.subscribe_in(
            &link_input,
            window,
            |page, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    page.save_link(window, cx);
                }
            },
        )
        .detach();

        subscribe_events(cx, &["downloads-updated"], |page, _payload, cx| {
            page.items = page.downloads.list();
            page.note_completions();
            if page.has_activity() {
                if !page.was_active {
                    page.speed_samples.clear();
                    page.peak_download_bps = 0;
                    page.was_active = true;
                }
                let (down_bps, _) = page.live_throughput();
                page.peak_download_bps = page.peak_download_bps.max(down_bps);
            } else {
                page.was_active = false;
            }
            page.check_sleep();
            cx.notify();
        });
        subscribe_events(cx, &["torrents-updated"], |page, _payload, cx| {
            page.refresh_torrents(cx);
        });
        subscribe_events(cx, &["prefs-updated"], |page, _payload, cx| {
            let snap = prefs::snapshot();
            page.download_dir = snap.download_dir;
            page.disabled_adapters = snap.disabled_adapters;
            page.refresh_adapters(cx);
            let torrents = page.torrents.clone();
            run_async(
                cx,
                async move { torrents.sync_network_policy().await },
                |_, _, _| {},
            );
            cx.notify();
        });
        subscribe_events(cx, &["history-updated"], |page, _payload, cx| {
            page.history = prefs::snapshot().history;
            cx.notify();
        });

        // Sample live download/upload throughput every 500ms for the activity
        // graph, and poll active torrents every 1s for progress, speeds, peer
        // counts, history recording, and post-completion rules (dont_seed /
        // auto-remove / sleep-when-done).
        cx.spawn(async move |this, cx| {
            let mut tick = 0u64;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                tick = tick.wrapping_add(1);
                if this
                    .update(cx, |page, cx| {
                        let mut changed = false;
                        if page.has_activity() {
                            page.record_speed_sample();
                            changed = true;
                        } else {
                            page.was_active = false;
                        }
                        if tick.is_multiple_of(2)
                            && !page.torrent_items.is_empty()
                            && !page.torrents_refreshing
                        {
                            page.refresh_torrents(cx);
                        }
                        if changed {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        // Offer links found on the clipboard as a one-click paste.
        // Poll the Windows clipboard on a background thread so Win32
        // OpenClipboard never stalls the UI thread.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1200))
                    .await;
                let poll = cx
                    .background_executor()
                    .spawn(async {
                        if !prefs::snapshot().clipboard_watcher {
                            return None;
                        }
                        let text = platform::read_clipboard_text().unwrap_or_default();
                        let trimmed = text.trim().to_string();
                        let hint = link_kind(&trimmed).map(|_| trimmed.clone());
                        Some((trimmed, hint))
                    })
                    .await;
                let Some((trimmed, hint)) = poll else {
                    if this
                        .update(cx, |page, cx| {
                            if page.clipboard_hint.take().is_some() {
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                    continue;
                };
                if this
                    .update(cx, |page, cx| {
                        if page.ignored_clipboard.as_deref() != Some(trimmed.as_str()) {
                            page.ignored_clipboard = None;
                        }
                        let current = page.input.read(cx).value().to_string();
                        let next = hint.filter(|hint| {
                            *hint != current
                                && page.ignored_clipboard.as_deref() != Some(hint.as_str())
                        });
                        if page.clipboard_hint != next {
                            page.clipboard_hint = next;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let mut page = Self {
            downloads,
            torrents,
            items,
            torrent_items: Vec::new(),
            input,
            search,
            search_text: String::new(),
            filter: StatusFilter::All,
            link_input,
            link_target: None,
            files_target: None,
            dialog: AddDialog::Closed,

            media_items,
            torrent_trackers,
            completion_banner: None,
            download_completions: Completions::default(),
            torrent_completions: Completions::default(),
            torrents_refreshing: false,
            speed_samples: VecDeque::new(),
            peak_download_bps: 0,
            expand_graph: false,
            was_active: false,
            clipboard_hint: None,
            ignored_clipboard: None,
            sleep_when_done: false,
            sleep_pending: false,
            history_open: false,
            confirm_clear_history: false,
            modal_focus: cx.focus_handle(),
            history,
            download_dir,
            adapters: Vec::new(),
            disabled_adapters,
            queue_focus: cx.focus_handle().tab_stop(true),
            queue_scroll: gpui::ScrollHandle::new(),
            selected: None,
            sort: None,
            confirm_remove: None,
            verify_input,
            verify_target: None,
            error: None,
        };
        page.note_completions();
        page.refresh_torrents(cx);
        page.refresh_adapters(cx);
        page
    }

    fn refresh_adapters(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let list = cx
                .background_executor()
                .spawn(async { adapters::list().unwrap_or_default() })
                .await;
            this.update(cx, |page, cx| {
                let changed = page
                    .adapters
                    .iter()
                    .map(|a| (&a.id, &a.name, &a.kind))
                    .ne(list.iter().map(|a| (&a.id, &a.name, &a.kind)));
                if changed {
                    page.adapters = list;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn network_merge_status(&self, theme: &Palette) -> (&'static str, String, Hsla) {
        let enabled: Vec<&Adapter> = self
            .adapters
            .iter()
            .filter(|a| !adapters::is_disabled(a, &self.disabled_adapters))
            .collect();
        match enabled.len() {
            0 if self.adapters.is_empty() => (
                "icons/networks.svg",
                "Networks".into(),
                theme.muted_foreground,
            ),
            0 => (
                "icons/networks.svg",
                "No networks active".into(),
                theme.warning,
            ),
            1 => {
                let (kind_label, icon) = match enabled[0].kind.as_str() {
                    "wifi" => ("Wi-Fi", "icons/wifi.svg"),
                    "ethernet" => ("Ethernet", "icons/ethernet.svg"),
                    "thunderbolt" => ("Thunderbolt", "icons/thunderbolt.svg"),
                    "mobile" => ("Mobile", "icons/mobile.svg"),
                    _ => ("Network", "icons/networks.svg"),
                };
                (icon, kind_label.into(), theme.muted_foreground)
            }
            count => (
                "icons/networks.svg",
                format!("Merging {count} networks"),
                theme.success,
            ),
        }
    }

    fn refresh_torrents(&mut self, cx: &mut Context<Self>) {
        self.torrents_refreshing = true;
        let torrents = self.torrents.clone();
        run_async(
            cx,
            async move { torrents.list().await },
            |page, result, cx| {
                page.torrents_refreshing = false;
                match result {
                    Ok(items) => {
                        let enabled = prefs::snapshot().notify_on_complete;
                        if let Some(name) = page.torrent_completions.observe(
                            items
                                .iter()
                                .filter(|i| i.finished)
                                .map(|i| (i.hash.as_str(), i.name.as_str())),
                        ) && enabled
                        {
                            page.completion_banner =
                                Some(format!("Torrent complete: {name}").into());
                        }
                        page.torrent_items = items;
                    }
                    Err(message) => page.error = Some(message.into()),
                }
                page.check_sleep();
                cx.notify();
            },
        );
    }

    fn note_completions(&mut self) {
        if let Some(name) = self.download_completions.observe(
            self.items
                .iter()
                .filter(|i| i.status == DownloadStatus::Completed)
                .map(|i| (i.id.as_str(), i.filename.as_str())),
        ) && prefs::snapshot().notify_on_complete
        {
            self.completion_banner = Some(format!("Download complete: {name}").into());
        }
    }

    pub fn active_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.status.is_active())
            .count()
            + self
                .torrent_items
                .iter()
                .filter(|item| item.is_active())
                .count()
    }

    fn has_activity(&self) -> bool {
        self.items.iter().any(|item| item.status.is_active())
            || self.torrent_items.iter().any(TorrentItem::is_active)
    }

    fn live_throughput(&self) -> (u64, u64) {
        let down_bps: u64 = self
            .items
            .iter()
            .filter(|item| item.status.is_active())
            .map(|item| item.speed_bps)
            .sum::<u64>()
            .saturating_add(
                self.torrent_items
                    .iter()
                    .filter(|item| {
                        matches!(
                            item.state,
                            TorrentState::Initializing | TorrentState::Downloading
                        )
                    })
                    .map(|item| item.download_speed_bps)
                    .sum::<u64>(),
            );
        let up_bps: u64 = self
            .torrent_items
            .iter()
            .filter(|item| item.is_active())
            .map(|item| item.upload_speed_bps)
            .sum();
        (down_bps, up_bps)
    }

    fn record_speed_sample(&mut self) {
        const MAX_SAMPLES: usize = 60;
        let (down_bps, up_bps) = self.live_throughput();
        if !self.was_active {
            self.speed_samples.clear();
            self.peak_download_bps = 0;
        }
        self.was_active = true;
        if self.speed_samples.len() >= MAX_SAMPLES {
            self.speed_samples.pop_front();
        }
        self.speed_samples.push_back((down_bps, up_bps));
        self.peak_download_bps = self.peak_download_bps.max(down_bps);
    }

    fn live_activity_card(&self, theme: &Palette) -> impl IntoElement {
        const MAX_SAMPLES: usize = 60;
        let active_downloads: Vec<&DownloadItem> = self
            .items
            .iter()
            .filter(|item| item.status.is_active())
            .collect();
        let downloading_torrents: Vec<&TorrentItem> = self
            .torrent_items
            .iter()
            .filter(|item| {
                matches!(
                    item.state,
                    TorrentState::Initializing | TorrentState::Downloading
                )
            })
            .collect();
        let seeding_torrents: Vec<&TorrentItem> = self
            .torrent_items
            .iter()
            .filter(|item| item.state == TorrentState::Seeding)
            .collect();
        let active_down_count = active_downloads.len() + downloading_torrents.len();
        let seeding_count = seeding_torrents.len();
        let is_active = active_down_count + seeding_count > 0;
        let has_active_down = active_down_count > 0;

        let (current_down, current_up) = if is_active {
            self.live_throughput()
        } else {
            (0, 0)
        };
        let downloaded_total: u64 = active_downloads
            .iter()
            .map(|item| item.downloaded_bytes)
            .sum::<u64>()
            .saturating_add(
                downloading_torrents
                    .iter()
                    .map(|item| item.downloaded_bytes)
                    .sum::<u64>(),
            );
        let grand_total: u64 = active_downloads
            .iter()
            .map(|item| item.total_bytes)
            .sum::<u64>()
            .saturating_add(
                downloading_torrents
                    .iter()
                    .map(|item| item.total_bytes)
                    .sum::<u64>(),
            );
        let (status_text, status_color, fraction) = if has_active_down {
            let frac = if grand_total > 0 {
                (downloaded_total as f32 / grand_total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let label = if seeding_count > 0 {
                format!("{active_down_count} downloading, {seeding_count} seeding")
            } else {
                format!("{active_down_count} downloading")
            };
            (label, theme.accent_text, frac)
        } else if seeding_count > 0 {
            (format!("{seeding_count} seeding"), theme.success, 1.0)
        } else {
            let paused_downloads: Vec<&DownloadItem> = self
                .items
                .iter()
                .filter(|item| item.status == DownloadStatus::Paused)
                .collect();
            let paused_torrents: Vec<&TorrentItem> = self
                .torrent_items
                .iter()
                .filter(|item| item.state == TorrentState::Paused)
                .collect();
            let failed_downloads: Vec<&DownloadItem> = self
                .items
                .iter()
                .filter(|item| item.status == DownloadStatus::Failed)
                .collect();
            let failed_torrents: Vec<&TorrentItem> = self
                .torrent_items
                .iter()
                .filter(|item| item.state == TorrentState::Error)
                .collect();
            let has_completed = self
                .items
                .iter()
                .any(|item| item.status == DownloadStatus::Completed)
                || self.torrent_items.iter().any(|item| item.finished);

            let progress_of = |dls: &[&DownloadItem], trs: &[&TorrentItem]| -> f32 {
                let done: u64 = dls
                    .iter()
                    .map(|i| i.downloaded_bytes)
                    .sum::<u64>()
                    .saturating_add(trs.iter().map(|i| i.downloaded_bytes).sum::<u64>());
                let total: u64 = dls
                    .iter()
                    .map(|i| i.total_bytes)
                    .sum::<u64>()
                    .saturating_add(trs.iter().map(|i| i.total_bytes).sum::<u64>());
                if total > 0 {
                    (done as f32 / total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                }
            };

            if !paused_downloads.is_empty() || !paused_torrents.is_empty() {
                (
                    "Download activity · Paused".to_string(),
                    theme.warning,
                    progress_of(&paused_downloads, &paused_torrents),
                )
            } else if !failed_downloads.is_empty() || !failed_torrents.is_empty() {
                (
                    "Download activity · Failed".to_string(),
                    theme.destructive,
                    progress_of(&failed_downloads, &failed_torrents),
                )
            } else if has_completed {
                (
                    "Download activity · Complete".to_string(),
                    theme.success,
                    1.0,
                )
            } else {
                (
                    "Download activity · Stopped".to_string(),
                    theme.muted_foreground,
                    0.0,
                )
            }
        };
        let eta_text = if has_active_down && current_down > 0 && grand_total > downloaded_total {
            let secs = (grand_total - downloaded_total) / current_down;
            if secs < 60 {
                format!("{secs}s")
            } else if secs < 3600 {
                format!("{}m {:02}s", secs / 60, secs % 60)
            } else {
                format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
            }
        } else {
            "—".to_string()
        };

        let samples: Vec<(u64, u64)> = self.speed_samples.iter().copied().collect();
        let window_peak = samples
            .iter()
            .map(|(down, up)| (*down).max(*up))
            .max()
            .unwrap_or(0);
        let scale_max = (window_peak as f64 * 1.15).max(1024.0);
        let scale_label = format_speed(scale_max as u64);

        let bar_color = theme.chart_2;
        let cap_color = theme.chart_2;
        let up_color = theme.chart_3;
        let grid_color = theme.border;

        let graph = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let width = f32::from(bounds.size.width);
                let height = f32::from(bounds.size.height);
                if width <= 0.0 || height <= 0.0 {
                    return;
                }
                for frac in [0.25f32, 0.5, 0.75] {
                    let y = bounds.origin.y + px(height * frac);
                    window.paint_quad(fill(
                        Bounds::new(point(bounds.origin.x, y), size(bounds.size.width, px(1.))),
                        grid_color,
                    ));
                }
                let slot_w = width / MAX_SAMPLES as f32;
                let gap = (slot_w * 0.22).clamp(1.0, 3.0);
                let bar_w = (slot_w - gap).max(1.0);
                let start_slot = MAX_SAMPLES.saturating_sub(samples.len());
                let mut upload = gpui::PathBuilder::stroke(px(2.));
                for (i, &(down, up)) in samples.iter().enumerate() {
                    let x = bounds.origin.x + px((start_slot + i) as f32 * slot_w);
                    if down > 0 {
                        let ratio = (down as f64 / scale_max).clamp(0.0, 1.0) as f32;
                        let bar_h = (height * ratio).max(2.0);
                        let y = bounds.origin.y + px(height - bar_h);
                        window.paint_quad(fill(
                            Bounds::new(point(x, y), size(px(bar_w), px(bar_h))),
                            bar_color.opacity(0.34),
                        ));
                        window.paint_quad(fill(
                            Bounds::new(point(x, y), size(px(bar_w), px(2.0f32.min(bar_h)))),
                            cap_color,
                        ));
                    }
                    let ratio = (up as f64 / scale_max).clamp(0., 1.) as f32;
                    let y = bounds.origin.y + px((height - 2.) * (1. - ratio) + 1.);
                    let center = point(x + px(bar_w * 0.5), y);
                    if i == 0 {
                        upload.move_to(point(x, y));
                    }
                    upload.line_to(center);
                }
                if samples.iter().any(|&(_, up)| up > 0)
                    && let Ok(path) = upload.build()
                {
                    window.paint_path(path, up_color);
                }
            },
        )
        .w_full()
        .h(px(60.));

        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(6.))
            .px(px(12.))
            .py(px(8.))
            .bg(theme.card)
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div().flex().items_center().gap(px(8.)).child(
                            div()
                                .relative()
                                .top(crate::ui::text_offset())
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(status_color)
                                .child(status_text),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(16.))
                            .child(activity_stat(
                                "Current",
                                format_speed(current_down),
                                theme.accent_text,
                                theme,
                            ))
                            .child(activity_stat(
                                "Peak",
                                format_speed(self.peak_download_bps),
                                theme.foreground,
                                theme,
                            ))
                            .when(current_up > 0, |el| {
                                el.child(activity_stat(
                                    "Upload",
                                    format_speed(current_up),
                                    theme.chart_3,
                                    theme,
                                ))
                            })
                            .when(has_active_down, |el| {
                                el.child(activity_stat(
                                    "Total",
                                    if grand_total > 0 {
                                        format!(
                                            "{} / {}",
                                            format_bytes(downloaded_total),
                                            format_bytes(grand_total)
                                        )
                                    } else {
                                        format_bytes(downloaded_total)
                                    },
                                    theme.foreground,
                                    theme,
                                ))
                                .child(activity_stat(
                                    "ETA",
                                    eta_text,
                                    theme.foreground,
                                    theme,
                                ))
                            }),
                    ),
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .rounded(px(6.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(graph)
                    .child(
                        div()
                            .absolute()
                            .top(px(4.))
                            .left(px(6.))
                            .rounded(px(4.))
                            .bg(theme.background.opacity(0.90))
                            .px(px(5.))
                            .py(px(1.))
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child(scale_label),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .h(px(4.))
                            .rounded(px(2.))
                            .overflow_hidden()
                            .bg(theme.muted)
                            .child(div().h_full().rounded(px(2.)).bg(status_color).w(
                                gpui::Length::Definite(gpui::DefiniteLength::Fraction(fraction)),
                            )),
                    )
                    .child(
                        div()
                            .relative()
                            .top(crate::ui::text_offset())
                            .w(px(46.))
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted_foreground)
                            .child(format!("{:.1}%", fraction * 100.0)),
                    ),
            )
    }

    fn disarm_sleep(&mut self) {
        self.sleep_when_done = false;
        self.sleep_pending = false;
    }

    fn check_sleep(&mut self) {
        if !self.sleep_when_done {
            return;
        }
        if self.has_activity() {
            self.sleep_pending = true;
            return;
        }
        if self.sleep_pending {
            self.sleep_pending = false;
            self.sleep_when_done = false;
            if let Err(err) = platform::sleep_system() {
                self.error = Some(err.into());
            }
        }
    }

    fn toggle_sleep(&mut self, cx: &mut Context<Self>) {
        self.sleep_when_done = !self.sleep_when_done;
        self.sleep_pending = self.sleep_when_done && self.has_activity();
        cx.notify();
    }

    fn reset_queue_selection(&mut self) {
        self.selected = None;
        self.confirm_remove = None;
        self.queue_scroll.set_offset(Default::default());
    }

    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.history_open && matches!(self.dialog, AddDialog::Closed) {
            self.search.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    pub fn focus_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.read(cx).focus_handle(cx).focus(window, cx);
    }

    fn paste_link(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_link(window, cx);
        let text = text.trim();
        if text.is_empty()
            || text
                .split_whitespace()
                .any(|link| link_kind(link).is_none())
        {
            self.error = Some("Copy a file, media, or magnet link first.".into());
        } else {
            self.input
                .update(cx, |state, cx| state.set_value(text.to_owned(), window, cx));
            self.ignored_clipboard = Some(text.to_owned());
            self.clipboard_hint = None;
            self.error = None;
        }
        cx.notify();
    }

    fn matches_filter(&self, downloading: bool, paused: bool, completed: bool) -> bool {
        match self.filter {
            StatusFilter::All => true,
            StatusFilter::Active => downloading,
            StatusFilter::Paused => paused,
            StatusFilter::Completed => completed,
        }
    }

    fn matches_search(&self, haystacks: &[&str]) -> bool {
        let query = self.search_text.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        haystacks
            .iter()
            .any(|value| value.to_lowercase().contains(&query))
    }

    fn filtered_downloads(&self) -> Vec<&DownloadItem> {
        self.items
            .iter()
            .filter(|item| {
                self.matches_filter(
                    item.status.is_active(),
                    item.status == DownloadStatus::Paused,
                    item.status == DownloadStatus::Completed,
                ) && self.matches_search(&[&item.filename, &item.url])
            })
            .collect()
    }

    fn filtered_torrents(&self) -> Vec<&TorrentItem> {
        self.torrent_items
            .iter()
            .filter(|item| {
                self.matches_filter(item.is_active(), item.is_paused(), item.finished)
                    && self.matches_search(&[&item.name, &item.hash])
            })
            .collect()
    }
    fn filter_count(&self, filter: StatusFilter) -> usize {
        let dl = self
            .items
            .iter()
            .filter(|item| match filter {
                StatusFilter::All => true,
                StatusFilter::Active => item.status.is_active(),
                StatusFilter::Paused => item.status == DownloadStatus::Paused,
                StatusFilter::Completed => item.status == DownloadStatus::Completed,
            })
            .count();
        let tr = self
            .torrent_items
            .iter()
            .filter(|item| match filter {
                StatusFilter::All => true,
                StatusFilter::Active => item.is_active(),
                StatusFilter::Paused => item.is_paused(),
                StatusFilter::Completed => item.finished,
            })
            .count();
        dl + tr
    }

    fn sidebar(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let has_paused = self
            .items
            .iter()
            .any(|item| item.status == DownloadStatus::Paused)
            || self.torrent_items.iter().any(|item| item.is_paused());
        let has_activity = self.has_activity();
        let total = self.items.len() + self.torrent_items.len();

        crate::ui::sidebar_shell(theme)
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(48.))
                    .px(px(12.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        crate::ui::text_input(Input::new(&self.search), theme)
                            .prefix(crate::ui::input_icon("icons/search.svg", 14., theme))
                            .w_full(),
                    ),
            )
            .child(
                div()
                    .id("downloads-sidebar-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(12.))
                    .gap(px(14.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_shrink_0()
                            .gap(px(2.))
                            .child(crate::ui::sidebar_heading("Views", theme))
                            .children(FILTERS.into_iter().enumerate().map(
                                |(idx, (filter, label, icon))| {
                                    let active = self.filter == filter;
                                    let count = self.filter_count(filter);
                                    crate::ui::sidebar_nav_row(
                                        SharedString::from(format!("filter-{label}")),
                                        ("spring-downloads-filter", idx),
                                        Some(icon),
                                        label,
                                        Some(count.to_string()),
                                        active,
                                        false,
                                        theme,
                                        cx.listener(move |page, _, _, cx| {
                                            page.filter = filter;
                                            page.reset_queue_selection();
                                            cx.notify();
                                        }),
                                        Some(label),
                                    )
                                },
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_shrink_0()
                            .gap(px(8.))
                            .pt(px(12.))
                            .border_t_1()
                            .border_color(theme.border)
                            .child(crate::ui::sidebar_heading("Queue", theme))
                            .child(Self::torrent_button(theme, cx).w_full())
                            .when(has_activity, |el| {
                                el.child(
                                    action_button(
                                        "pause-all",
                                        crate::ui::icon_label("icons/pause.svg", "Pause all"),
                                        false,
                                        theme,
                                        cx,
                                        Self::pause_all,
                                    )
                                    .w_full(),
                                )
                            })
                            .when(has_paused, |el| {
                                el.child(
                                    crate::ui::start_button(
                                        "resume-all",
                                        crate::ui::icon_label("icons/resume.svg", "Resume all"),
                                        theme,
                                        cx,
                                        Self::resume_all,
                                    )
                                    .w_full(),
                                )
                            })
                            .child(
                                div()
                                    .id("sleep-when-done")
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .h(px(30.))
                                    .px(px(6.))
                                    .rounded(px(6.))
                                    .hover(|style| style.bg(theme.card.opacity(0.65)))
                                    .on_click(cx.listener(|page, _, _, cx| {
                                        page.toggle_sleep(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if self.sleep_when_done {
                                                theme.warning
                                            } else {
                                                theme.muted_foreground
                                            })
                                            .child("Sleep when done"),
                                    )
                                    .child(
                                        div()
                                            .id("sleep-when-done-wrap")
                                            .on_click(|_, _, cx| cx.stop_propagation())
                                            .child(toggle(
                                                "toggle-sleep-when-done".into(),
                                                self.sleep_when_done,
                                                theme,
                                                cx,
                                                Self::toggle_sleep,
                                            )),
                                    ),
                            )
                            .when(total > 0, |el| {
                                el.child(
                                    div()
                                        .id("toggle-graph")
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.))
                                        .h(px(30.))
                                        .px(px(6.))
                                        .rounded(px(6.))
                                        .hover(|style| style.bg(theme.card.opacity(0.65)))
                                        .on_click(cx.listener(|page, _, _, cx| {
                                            page.expand_graph = !page.expand_graph;
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(if self.expand_graph {
                                                    theme.foreground
                                                } else {
                                                    theme.muted_foreground
                                                })
                                                .child("Activity graph"),
                                        )
                                        .child(
                                            div()
                                                .id("toggle-graph-wrap")
                                                .on_click(|_, _, cx| cx.stop_propagation())
                                                .child(toggle(
                                                    "toggle-activity-graph".into(),
                                                    self.expand_graph,
                                                    theme,
                                                    cx,
                                                    |page, cx| {
                                                        page.expand_graph = !page.expand_graph;
                                                        cx.notify();
                                                    },
                                                )),
                                        ),
                                )
                            }),
                    ),
            )
            .child(
                crate::ui::sidebar_footer(theme).child(
                    window_action_button(
                        "toggle-history",
                        crate::ui::icon_label("icons/clock.svg", "History"),
                        false,
                        theme,
                        cx,
                        |page, window, cx| {
                            page.history = prefs::snapshot().history;
                            page.confirm_clear_history = false;
                            page.history_open = !page.history_open;
                            if page.history_open {
                                page.modal_focus.focus(window, cx);
                            }
                            cx.notify();
                        },
                    )
                    .w_full(),
                ),
            )
    }
}

impl Render for DownloadsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = palette();
        let batch_count = self.input.read(cx).value().split_whitespace().count();
        let history_open = self.history_open;
        let queue_width = f32::from(window.viewport_size().width) - crate::ui::SIDEBAR_WIDTH;
        let link_bar = crate::ui::toolbar(theme)
            .child(
                crate::ui::text_input(Input::new(&self.input), theme)
                    .prefix(crate::ui::input_icon("icons/link.svg", 15., theme))
                    .flex_1()
                    .min_w(px(200.)),
            )
            .child(
                window_action_button(
                    "download-button",
                    crate::ui::icon_label(
                        "icons/download.svg",
                        if batch_count > 1 {
                            "Download all"
                        } else {
                            "Download"
                        },
                    ),
                    true,
                    theme,
                    cx,
                    move |page, window, cx| {
                        if batch_count == 0 {
                            page.focus_link(window, cx);
                        } else {
                            page.add_source(window, cx);
                        }
                    },
                )
                .min_w(px(110.)),
            );
        let main_pane = crate::ui::pane()
            .id("downloads-pane")
            .flex_1()
            .min_w_0()
            .child(link_bar)
            .on_drop(cx.listener(|page, paths: &ExternalPaths, window, cx| {
                let torrents: Vec<String> = paths
                    .paths()
                    .iter()
                    .filter(|path| {
                        path.extension()
                            .and_then(|ext| ext.to_str())
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("torrent"))
                    })
                    .map(|path| path.to_string_lossy().to_string())
                    .collect();
                let count = torrents.len();
                match torrents.split_first() {
                    Some((first, _)) => {
                        page.open_torrent(first.clone(), window, cx);
                        if count > 1 && page.error.is_none() {
                            page.error = Some(
                                format!("Opened the first of {count} dropped .torrent files.")
                                    .into(),
                            );
                        }
                    }
                    None => {
                        page.error = Some("Drop a .torrent file to add it.".into());
                    }
                }
                cx.notify();
            }))
            .when_some(self.error.clone(), |el, error| {
                el.child(error_line(error, theme))
            })
            .when_some(self.completion_banner.clone(), |el, banner| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .bg(theme.card)
                        .border_b_1()
                        .border_color(theme.border)
                        .px(px(12.))
                        .py(px(6.))
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    svg()
                                        .path("icons/check.svg")
                                        .size(px(14.))
                                        .flex_shrink_0()
                                        .text_color(theme.success),
                                )
                                .child(
                                    div()
                                        .relative()
                                        .top(crate::ui::text_offset())
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.))
                                        .child(banner),
                                ),
                        )
                        .child(
                            action_button(
                                "dismiss-banner",
                                "Dismiss",
                                false,
                                theme,
                                cx,
                                |page, cx| {
                                    page.completion_banner = None;
                                    cx.notify();
                                },
                            )
                            .h(px(24.))
                            .px(px(8.))
                            .text_size(px(12.)),
                        ),
                )
            })
            .when_some(self.clipboard_hint.clone(), |el, hint| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .bg(theme.card)
                        .border_b_1()
                        .border_color(theme.border)
                        .px(px(12.))
                        .py(px(6.))
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    svg()
                                        .path("icons/link.svg")
                                        .size(px(14.))
                                        .flex_shrink_0()
                                        .text_color(theme.muted_foreground),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(theme.muted_foreground)
                                        .child(hint.clone()),
                                ),
                        )
                        .child(
                            window_action_button(
                                "paste-from-clipboard",
                                "Paste link",
                                false,
                                theme,
                                cx,
                                move |page, window, cx| page.paste_link(&hint, window, cx),
                            )
                            .h(px(24.))
                            .px(px(8.))
                            .text_size(px(12.)),
                        ),
                )
            })
            .child(self.queue(queue_width, theme, cx));

        let page = div()
            .flex()
            .flex_row()
            .size_full()
            .min_h_0()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(13.))
            .child(self.sidebar(theme, cx))
            .child(main_pane);

        div()
            .relative()
            .size_full()
            .child(page)
            .when(history_open, |el| {
                el.child(crate::ui::fade_in_modal(
                    "fade-downloads-history",
                    crate::ui::modal_overlay("downloads-history-backdrop")
                        .track_focus(&self.modal_focus)
                        .on_key_down(cx.listener(|page, event: &KeyDownEvent, _, cx| {
                            if event.keystroke.key == "escape" {
                                page.history_open = false;
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(|page, _, _, cx| {
                            page.history_open = false;
                            cx.notify();
                        }))
                        .child(self.history_card(theme, cx)),
                ))
            })
            .when_some(self.dialog.media().cloned(), |el, pending| {
                el.child(crate::ui::fade_in_modal(
                    "fade-media-options",
                    crate::ui::modal_overlay("media-options-backdrop")
                        .track_focus(&self.modal_focus)
                        .on_key_down(cx.listener(|page, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                page.dialog = AddDialog::Closed;
                                page.media_items
                                    .update(cx, |state, cx| state.set_value("", window, cx));
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(|page, _, window, cx| {
                            page.dialog = AddDialog::Closed;
                            page.media_items
                                .update(cx, |state, cx| state.set_value("", window, cx));
                            cx.notify();
                        }))
                        .child(self.media_modal(pending, theme, cx)),
                ))
            })
            .when_some(self.dialog.torrent().cloned(), |el, pending| {
                el.child(crate::ui::fade_in_modal(
                    "fade-torrent-options",
                    crate::ui::modal_overlay("torrent-options-backdrop")
                        .track_focus(&self.modal_focus)
                        .on_key_down(cx.listener(|page, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                page.dialog = AddDialog::Closed;
                                page.torrent_trackers
                                    .update(cx, |state, cx| state.set_value("", window, cx));
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(|page, _, window, cx| {
                            page.dialog = AddDialog::Closed;
                            page.torrent_trackers
                                .update(cx, |state, cx| state.set_value("", window, cx));
                            cx.notify();
                        }))
                        .child(self.torrent_modal(pending, theme, cx)),
                ))
            })
    }
}

impl DownloadsPage {
    fn torrent_button(theme: &Palette, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        window_action_button(
            "choose-torrent",
            crate::ui::icon_label("icons/magnet.svg", "Open torrent"),
            false,
            theme,
            cx,
            Self::choose_torrent,
        )
    }

    fn progress_bar(
        id: SharedString,
        fraction: f32,
        color: Hsla,
        theme: &Palette,
    ) -> impl IntoElement {
        let target = fraction.clamp(0.0, 1.0);
        div()
            .h(px(6.))
            .rounded(px(2.))
            .overflow_hidden()
            .bg(theme.muted)
            .child(div().h_full().rounded(px(2.)).bg(color).with_spring(
                id,
                SpringAnimation::new(crate::ui::SMOOTH_SPRING).to(target),
                |el, value| {
                    el.w(gpui::Length::Definite(gpui::DefiniteLength::Fraction(
                        value.clamp(0.0, 1.0),
                    )))
                },
            ))
    }
}

fn activity_stat(
    label: &'static str,
    value: String,
    value_color: Hsla,
    theme: &Palette,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .items_end()
        .gap(px(1.))
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(
            div()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(value_color)
                .whitespace_nowrap()
                .child(value),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    #[gpui::test]
    async fn empty_queue_pastes_links_without_starting_or_overwriting(cx: &mut TestAppContext) {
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
        let links = "https://example.com/a.zip https://example.com/b.zip";
        for (text, expected) in [
            ("unrelated text", ""),
            (links, links),
            ("https://example.com/other.zip", links),
        ] {
            cx.update(|window, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.into()));
                window.draw(cx).clear(cx);
            });
            let button = cx.debug_bounds("empty-link").unwrap();
            cx.simulate_click(button.center(), Default::default());
            page.read_with(&cx, |page, cx| {
                assert_eq!(page.input.read(cx).value().as_ref(), expected);
                assert_eq!(page.error.is_some(), expected.is_empty());
                assert!(page.items.is_empty());
            });
        }
    }

    #[gpui::test]
    async fn renders_and_filters(cx: &mut TestAppContext) {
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

        assert_eq!(
            link_kind("magnet:?xt=urn:btih:abc"),
            Some(LinkKind::Torrent)
        );
        assert_eq!(
            link_kind("https://example.com/a.torrent"),
            Some(LinkKind::Torrent)
        );
        assert_eq!(
            link_kind("https://example.com/file.zip"),
            Some(LinkKind::File)
        );
        assert_eq!(
            link_kind("https://example.com/video.mp4"),
            Some(LinkKind::File)
        );
        assert_eq!(
            link_kind("https://www.youtube.com/watch?v=abc"),
            Some(LinkKind::Media)
        );
        assert_eq!(link_kind("https://youtu.be/abc"), Some(LinkKind::Media));
        assert_eq!(
            link_kind("https://m.youtube.com/watch?v=abc"),
            Some(LinkKind::Media)
        );
        assert_eq!(link_kind("not a link"), None);
        assert_eq!(link_kind(""), None);

        for filter in [
            StatusFilter::Active,
            StatusFilter::Paused,
            StatusFilter::Completed,
        ] {
            page.update_in(&mut cx, |page, _window, cx| {
                page.filter = filter;
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }

        // Exercise the graph, the compact summary and row-specific controls.
        page.update_in(&mut cx, |page, _window, cx| {
            page.items.clear();
            page.filter = StatusFilter::All;
            page.expand_graph = true;
            page.speed_samples = VecDeque::from([
                (2_000_000, 0),
                (5_500_000, 200_000),
                (9_200_000, 400_000),
                (7_800_000, 100_000),
            ]);
            page.peak_download_bps = 9_200_000;
            page.items.push(DownloadItem {
                id: "live-test".into(),
                url: "https://example.com/archive.zip".into(),
                filename: "archive.zip".into(),
                directory: ".".into(),
                dest_path: None,
                total_bytes: 100_000_000,
                downloaded_bytes: 42_000_000,
                speed_bps: 7_800_000,
                status: DownloadStatus::Downloading,
                error: None,
                extracted_to: None,
                created_at: 1,
                merge: false,
                extract_zip: false,
                media: None,
            });
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        page.update_in(&mut cx, |page, window, cx| {
            assert_eq!(page.active_count(), 1);
            let mut second = page.items[0].clone();
            second.id = "second".into();
            second.filename = "beta.zip".into();
            page.items.push(second);
            page.sort = Some((rows::Column::Name, true));
            page.queue_focus.focus(window, cx);
            cx.notify();
        });
        let filter_bounds = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            FILTERS.map(|(_, label, _)| cx.debug_bounds(label).unwrap())
        };
        let initial_filters = filter_bounds(&mut cx);
        for filter in [
            StatusFilter::Active,
            StatusFilter::Paused,
            StatusFilter::Completed,
            StatusFilter::All,
        ] {
            page.update_in(&mut cx, |page, _window, cx| {
                page.filter = filter;
                cx.notify();
            });
            assert_eq!(
                filter_bounds(&mut cx),
                initial_filters,
                "filter segments shifted"
            );
        }
        // Selecting, switching, confirming removal, and deselecting a row
        // must never shift the queue viewport bounds.
        for width in [1180., 760.] {
            cx.simulate_resize(size(px(width), px(520.)));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let initial_body = cx.debug_bounds("downloads-body").unwrap();
            for (sel, confirm) in [
                (Some(QueueKey::Download("second".into())), None),
                (Some(QueueKey::Download("live-test".into())), None),
                (
                    Some(QueueKey::Download("live-test".into())),
                    Some(QueueKey::Download("live-test".into())),
                ),
                (None, None),
            ] {
                page.update_in(&mut cx, |page, _window, cx| {
                    page.selected = sel;
                    page.confirm_remove = confirm;
                    cx.notify();
                });
                cx.update(|window, cx| window.draw(cx).clear(cx));
                assert_eq!(
                    cx.debug_bounds("downloads-body").unwrap(),
                    initial_body,
                    "queue body shifted on selection change"
                );
            }
        }
        for (key, id) in [
            ("down", "second"),
            ("down", "live-test"),
            ("up", "second"),
            ("end", "live-test"),
        ] {
            cx.simulate_keystrokes(key);
            assert_eq!(
                page.read_with(&cx, |page, _| page.selected.clone()),
                Some(QueueKey::Download(id.into()))
            );
        }
        cx.simulate_keystrokes("delete");
        assert_eq!(
            page.read_with(&cx, |page, _| page.confirm_remove.clone()),
            Some(QueueKey::Download("live-test".into()))
        );
        cx.simulate_keystrokes("escape");
        assert!(page.read_with(&cx, |page, _| page.confirm_remove.is_none()
            && page.selected.is_some()
            && page.items.len() == 2));
        cx.simulate_keystrokes("escape");
        assert!(page.read_with(&cx, |page, _| page.selected.is_none()));
        page.update_in(&mut cx, |page, window, cx| {
            page.selected = Some(QueueKey::Download("live-test".into()));
            page.open_link_editor(LinkTarget::Download("live-test".into()), window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        page.update_in(&mut cx, |page, window, cx| {
            page.open_torrent("local file.torrent".into(), window, cx);
            assert!(page.link_target.is_none());
            assert_eq!(page.dialog.torrent().unwrap().source, "local file.torrent");
            page.open_torrent("another.torrent".into(), window, cx);
            assert_eq!(page.dialog.torrent().unwrap().source, "local file.torrent");
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}
