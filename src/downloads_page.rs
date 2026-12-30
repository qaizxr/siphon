//! Downloads page: add links in bulk, file and torrent lists, filters,
//! history and bulk actions.

mod activity;
mod add;
mod commands;
mod composer;
mod dialogs;
mod rows;
use activity::Completions;
use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
};

use gpui::{
    AnimationExt as _, AnyElement, AppContext as _, Context, Entity, ExternalPaths, FocusHandle,
    Focusable, FontWeight, Hsla, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    Render, SharedString, SpringAnimation, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px, svg,
};
use gpui_component::input::{Input, InputEvent, InputState};
use siphon_core::adapters::{self, Adapter};
use siphon_core::downloads::{DownloadItem, DownloadManager, DownloadStatus, MediaOptions};
use siphon_core::platform;
use siphon_core::prefs::{self, DownloadView, HistoryRecord};
use siphon_core::torrents::{
    TorrentFileProgress, TorrentItem, TorrentManager, TorrentPreview, TorrentState,
};

use crate::theme::{Palette, palette};
use crate::ui::{
    action_button, choice_button, empty_state, error_line, format_bytes, format_speed, muted,
    plain_action_button, run_async, run_async_in, section_heading, segment_strip, subscribe_events,
    window_action_button,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusFilter {
    All,
    Active,
    Paused,
    Completed,
}

impl StatusFilter {
    fn matches_file(self, item: &DownloadItem) -> bool {
        match self {
            Self::All => true,
            Self::Active => item.status.is_active(),
            Self::Paused => item.status == DownloadStatus::Paused,
            Self::Completed => item.status == DownloadStatus::Completed,
        }
    }

    fn matches_torrent(self, item: &TorrentItem) -> bool {
        match self {
            Self::All => true,
            Self::Active => item.is_active(),
            Self::Paused => item.is_paused(),
            Self::Completed => item.finished,
        }
    }
}

const FILTERS: [(StatusFilter, &str); 4] = [
    (StatusFilter::All, "All"),
    (StatusFilter::Active, "Active"),
    (StatusFilter::Paused, "Paused"),
    (StatusFilter::Completed, "Completed"),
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
    link_error: Option<&'static str>,
    search: Entity<InputState>,
    filter: StatusFilter,
    view: DownloadView,
    composer_open: bool,
    link_input: Entity<InputState>,
    link_target: Option<LinkTarget>,
    files_target: Option<FilesTarget>,
    dialog: AddDialog,
    pending_incoming_torrents: VecDeque<String>,
    batch_submitting: bool,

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
    history_search: Entity<InputState>,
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
        #[cfg(not(test))]
        let initial_prefs = prefs::snapshot();
        #[cfg(test)]
        let initial_prefs = prefs::Prefs::default();
        let history = initial_prefs.history;
        let download_dir = initial_prefs.download_dir;
        let disabled_adapters = initial_prefs.disabled_adapters;

        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Paste a URL or magnet link"));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let history_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search history (Ctrl+F)"));
        cx.subscribe(&history_search, |page, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                page.confirm_clear_history = false;
                cx.notify();
            }
        })
        .detach();
        let link_input = cx.new(|cx| InputState::new(window, cx).placeholder("New link…"));
        let verify_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Expected SHA-256…"));
        let media_items =
            cx.new(|cx| InputState::new(window, cx).placeholder("Playlist items (e.g. 1-5,8)…"));
        let torrent_trackers =
            cx.new(|cx| InputState::new(window, cx).placeholder("Extra trackers (optional)…"));

        cx.subscribe(&input, |page, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                page.link_error = None;
                if !input.read(cx).value().trim().is_empty() {
                    page.clipboard_hint = None;
                }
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
            page.history = snap.history;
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
                        let blank = page.input.read(cx).value().trim().is_empty();
                        let next = hint.filter(|hint| {
                            blank && page.ignored_clipboard.as_deref() != Some(hint.as_str())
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
            link_error: None,
            search,
            filter: StatusFilter::All,
            view: initial_prefs.download_view,
            composer_open: false,
            link_input,
            link_target: None,
            files_target: None,
            dialog: AddDialog::Closed,
            pending_incoming_torrents: VecDeque::new(),
            batch_submitting: false,

            media_items,
            torrent_trackers,
            completion_banner: None,
            download_completions: Completions::default(),
            torrent_completions: Completions::default(),
            torrents_refreshing: false,
            speed_samples: VecDeque::new(),
            peak_download_bps: 0,
            expand_graph: initial_prefs.download_view == DownloadView::Table,
            was_active: false,
            clipboard_hint: None,
            ignored_clipboard: None,
            sleep_when_done: false,
            sleep_pending: false,
            history_search,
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

    pub fn is_table(&self) -> bool {
        self.view == DownloadView::Table
    }

    pub fn sidebar_activity(
        &self,
        theme: &Palette,
        focus: &gpui::FocusHandle,
    ) -> gpui::Stateful<gpui::Div> {
        let (down, up) = self.live_throughput();
        let speed = format_speed(down);
        let (value, unit) = speed.split_once(' ').unwrap_or((&speed, ""));
        let (icon, network, _) = self.network_merge_status(theme);
        let activity_label =
            format!("Network activity on {network} — {speed} down — open Networks");
        let samples: Vec<f64> = self.speed_samples.iter().map(|(d, _)| *d as f64).collect();
        let ceiling = samples.iter().copied().fold(0., f64::max).max(1024.) * 1.15;
        div()
            .id("sidebar-activity")
            .debug_selector(|| "sidebar-activity".into())
            .track_focus(focus)
            .role(gpui::Role::Button)
            .aria_label(activity_label)
            .tab_index(0)
            .cursor_pointer()
            .flex()
            .flex_col()
            .gap(px(5.))
            .p(px(10.))
            .mb(px(6.))
            .rounded(px(12.))
            .hover(|s| s.bg(theme.sidebar_accent.opacity(0.55)))
            .focus_visible(|s| s.shadow(crate::ui::focus_ring(theme)))
            .tooltip(|window, cx| {
                gpui_component::tooltip::Tooltip::new(
                    "Open Networks to view active adapters and live traffic",
                )
                .build(window, cx)
            })
            .text_color(theme.muted_foreground)
            .text_size(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        svg()
                            .path("icons/down.svg")
                            .size(px(16.))
                            .text_color(theme.accent_text),
                    )
                    .child("Download speed"),
            )
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_color(theme.foreground)
                            .text_size(px(28.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(value.to_owned()),
                    )
                    .child(div().text_size(px(15.)).child(unit.to_owned())),
            )
            .child(crate::ui::smooth_plot(
                samples,
                theme.chart_5,
                crate::ui::SmoothPlot {
                    height: 54.,
                    stroke_width: 1.8,
                    paper: theme.sidebar,
                    grid: None,
                    ceiling,
                    active: self.has_activity(),
                },
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .whitespace_nowrap()
                    .child(crate::ui::row_icon("icons/up.svg", theme).size(px(14.)))
                    .child(format_speed(up))
                    .child(div().flex_1())
                    .child(crate::ui::row_icon(icon, theme).size(px(15.)))
                    .child(div().min_w_0().truncate().child(network)),
            )
            .on_click(|_, window, cx| {
                window.dispatch_action(Box::new(crate::shell::NavigateNetworks), cx)
            })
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

    fn live_activity(&self, compact: bool, theme: &Palette) -> impl IntoElement {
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
        let has_active_down = active_down_count > 0;

        let (current_down, _) = self.live_throughput();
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
                    "Paused".to_string(),
                    theme.warning,
                    progress_of(&paused_downloads, &paused_torrents),
                )
            } else if !failed_downloads.is_empty() || !failed_torrents.is_empty() {
                (
                    "Failed".to_string(),
                    theme.destructive,
                    progress_of(&failed_downloads, &failed_torrents),
                )
            } else if has_completed {
                ("Complete".to_string(), theme.success, 1.0)
            } else {
                ("Stopped".to_string(), theme.muted_foreground, 0.0)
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

        let height = if compact { 34. } else { 74. };
        let ceiling = self
            .speed_samples
            .iter()
            .map(|(down, up)| (*down).max(*up))
            .max()
            .unwrap_or_default()
            .max(1024) as f64
            * 1.15;
        let scale_label = format_speed(ceiling as u64);
        let graph = div()
            .relative()
            .h(px(height))
            .child(crate::ui::smooth_plot(
                self.speed_samples.iter().map(|(d, _)| *d as f64),
                theme.chart_5,
                crate::ui::SmoothPlot {
                    height,
                    stroke_width: 2.5,
                    paper: theme.background,
                    grid: Some(theme.border),
                    ceiling,
                    active: self.has_activity(),
                },
            ))
            .when(self.speed_samples.iter().any(|(_, up)| *up > 0), |el| {
                el.child(div().absolute().inset_0().child(crate::ui::rate_plot(
                    self.speed_samples.iter().map(|(_, u)| *u as f64),
                    theme.chart_3,
                    height,
                    MAX_SAMPLES,
                    ceiling,
                )))
            });
        // Current transfer rates stay in the footer, even with the graph collapsed.
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .text_size(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(status_color)
                            .child(format!("{status_text} · {:.1}%", fraction * 100.)),
                    )
                    .when(has_active_down, |el| {
                        let mut total = format_bytes(downloaded_total);
                        if grand_total > 0 {
                            total.push_str(&format!(" / {}", format_bytes(grand_total)));
                        }
                        el.child(crate::ui::label(total)).child(muted(
                            format!("ETA {eta_text}"),
                            12.,
                            theme,
                        ))
                    })
                    .child(muted(
                        format!("Peak {}", format_speed(self.peak_download_bps)),
                        12.,
                        theme,
                    )),
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .overflow_hidden()
                    .child(graph)
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .bg(theme.background)
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child(scale_label),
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

    fn clear_queue_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_search = !self.search.read(cx).value().is_empty();
        if self.filter == StatusFilter::All && !has_search {
            return;
        }
        self.filter = StatusFilter::All;
        if has_search {
            self.search
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        self.reset_queue_selection();
        cx.notify();
    }

    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.history_open {
            self.history_search
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
        } else if matches!(self.dialog, AddDialog::Closed) {
            let input = if self.queue_is_empty() || self.composer_open {
                &self.input
            } else {
                &self.search
            };
            input.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    pub fn focus_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_add() {
            self.composer_open = !self.is_table() && !self.queue_is_empty();
            self.input.read(cx).focus_handle(cx).focus(window, cx);
            cx.notify();
        }
    }

    #[cfg(test)]
    pub fn active_torrent_dialog_source(&self) -> Option<&str> {
        self.dialog.torrent().map(|pending| pending.source.as_str())
    }

    #[cfg(test)]
    pub fn queued_incoming_torrent_count(&self) -> usize {
        self.pending_incoming_torrents.len()
    }

    #[cfg(test)]
    pub fn set_history_open_for_test(&mut self, open: bool) {
        self.history_open = open;
    }

    #[cfg(test)]
    pub fn is_history_open_for_test(&self) -> bool {
        self.history_open
    }

    fn paste_link(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_link(window, cx);
        if !self.input.read(cx).value().trim().is_empty() {
            return;
        }
        let text = text.trim();
        if text.is_empty()
            || text
                .split_whitespace()
                .any(|link| link_kind(link).is_none())
        {
            self.link_error = Some("Copy a file, media, or magnet link first.");
        } else {
            self.input
                .update(cx, |state, cx| state.set_value(text.to_owned(), window, cx));
            self.ignored_clipboard = Some(text.to_owned());
            self.clipboard_hint = None;
            self.link_error = None;
        }
        cx.notify();
    }

    fn filter_count(&self, filter: StatusFilter) -> usize {
        self.items
            .iter()
            .filter(|item| filter.matches_file(item))
            .count()
            + self
                .torrent_items
                .iter()
                .filter(|item| filter.matches_torrent(item))
                .count()
    }

    pub(crate) fn can_add(&self) -> bool {
        !self.history_open && matches!(self.dialog, AddDialog::Closed)
    }

    pub(crate) fn open_from_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_add() {
            self.choose_torrent(window, cx);
        }
    }

    pub(crate) fn paste_from_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_add() {
            self.paste_or_focus(window, cx);
        }
    }

    pub(crate) fn open_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_add() {
            return;
        }
        self.composer_open = false;
        self.history = prefs::snapshot().history;
        self.confirm_clear_history = false;
        self.history_open = true;
        self.history_search
            .update(cx, |input, cx| input.set_value("", window, cx));
        if self.history.is_empty() {
            self.modal_focus.focus(window, cx);
        } else {
            self.focus_search(window, cx);
        }
        cx.notify();
    }

    fn close_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history_open = false;
        self.error = None;
        if self.queue_is_empty() {
            self.focus_link(window, cx);
        } else {
            self.queue_focus.focus(window, cx);
        }
        cx.notify();
    }

    fn queue_tools(
        &self,
        width: f32,
        compact: bool,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let show_counts = !(self.is_table() && compact && width < 900.);
        let filters = segment_strip(theme)
            .id("downloads-filters")
            .debug_selector(|| "downloads-filters".into())
            .role(gpui::Role::TabList)
            .aria_label("Filter downloads")
            .flex_shrink_0()
            .children(FILTERS.map(|(filter, label)| {
                let selected = self.filter == filter;
                let count = self.filter_count(filter);
                let button = choice_button(
                    SharedString::from(format!("filter-{label}")),
                    label,
                    selected,
                    theme,
                    cx,
                    move |page, cx| {
                        page.filter = filter;
                        page.reset_queue_selection();
                        cx.notify();
                    },
                )
                .debug_selector(move || label.into())
                .role(gpui::Role::Tab)
                .aria_label(format!("{label}, {count}"))
                .aria_selected(selected)
                .tab_index(0)
                .when(show_counts, |el| {
                    el.child(
                        crate::ui::label(self.filter_count(filter).to_string())
                            .text_color(theme.muted_foreground),
                    )
                });
                crate::ui::animated_segment(
                    button,
                    ("queue-filter", filter as usize),
                    selected,
                    theme,
                )
            }));
        let paused = self.filter_count(StatusFilter::Paused) > 0;
        let active = self.has_activity();
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(7.))
            .child(filters)
            .when(!(self.is_table() && compact), |el| el.child(div().flex_1()))
            .when(active || paused, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .child(if active {
                            plain_action_button(
                                "pause-all",
                                crate::ui::icon_label("icons/pause.svg", "Pause all"),
                                theme,
                                cx,
                                Self::pause_all,
                            )
                            .min_w(px(108.))
                            .debug_selector(|| "pause-all".into())
                            .into_any_element()
                        } else {
                            plain_action_button(
                                "resume-all",
                                crate::ui::icon_label("icons/resume.svg", "Resume all"),
                                theme,
                                cx,
                                Self::resume_all,
                            )
                            .min_w(px(108.))
                            .debug_selector(|| "resume-all".into())
                            .into_any_element()
                        }),
                )
            })
            .child(div().w(px(1.)).h(px(17.)).flex_shrink_0().bg(theme.border))
            .child(self.view_switch(theme, cx))
            .child(self.sort_menu(cx))
            .when(self.is_table() && compact, |el| {
                el.child(self.search_field(theme))
            })
    }
}

impl Render for DownloadsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = palette();
        let empty = self.queue_is_empty();
        if empty {
            self.composer_open = false;
        }
        let history_open = self.history_open;
        // Once clearing history removes the focused search field, move focus back
        // to the overlay so Escape still dismisses the modal.
        if history_open && self.history.is_empty() && !self.modal_focus.is_focused(window) {
            self.modal_focus.focus(window, cx);
        }
        // Account for the sidebar and both page insets.
        let compact = window.viewport_size().height < px(640.);
        let workspace = f32::from(crate::shell::workspace_width(window, cx));
        let inset = f32::from(crate::ui::page_inset(window, cx));
        let queue_width = workspace - 2. * inset;
        let inline = self.is_table() || empty;
        let show_panel = self.composer_open && !inline && self.can_add();
        let modal_open = history_open || !matches!(self.dialog, AddDialog::Closed);
        let short_toolbar = compact && inline;
        let main_pane = crate::ui::pane()
            .id("downloads-pane")
            .bg(theme.background)
            .text_color(theme.foreground)
            .pt(px(if compact { 10. } else { 16. }))
            .px(px(inset))
            .pb(px(0.))
            .gap(px(if compact { 8. } else { 12. }))
            .when(!short_toolbar, |el| {
                el.child(self.download_heading(theme, cx))
            })
            .when(inline, |el| {
                el.child(self.composer(short_toolbar, theme, cx))
            })
            .when_some(self.link_error.filter(|_| inline), |el, error| {
                el.child(error_line(error.into(), theme))
            })
            .when(!empty, |el| {
                el.child(self.queue_tools(queue_width, compact, theme, cx))
            })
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
            .when_some(
                self.error.clone().filter(|_| !show_panel && !modal_open),
                |el, error| el.child(error_line(error, theme)),
            )
            .when_some(self.completion_banner.clone(), |el, banner| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .flex_shrink_0()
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
                        .child(action_button(
                            "dismiss-banner",
                            "Dismiss",
                            false,
                            theme,
                            cx,
                            |page, cx| {
                                page.completion_banner = None;
                                cx.notify();
                            },
                        )),
                )
            })
            .when_some(
                self.clipboard_hint.clone().filter(|_| !empty),
                |el, hint| {
                    el.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .flex_shrink_0()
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
                            .child(window_action_button(
                                "paste-from-clipboard",
                                "Paste link",
                                false,
                                theme,
                                cx,
                                move |page, window, cx| page.paste_link(&hint, window, cx),
                            )),
                    )
                },
            )
            .child(self.queue(
                queue_width,
                inset,
                compact,
                crate::shell::shows_sidebar_activity(window, cx),
                theme,
                cx,
            ));

        div()
            .relative()
            .size_full()
            .child(main_pane)
            .when(show_panel, |el| {
                el.child(self.new_download_panel(theme, cx))
            })
            .when(history_open, |el| {
                el.child(crate::ui::fade_in_modal(
                    "fade-downloads-history",
                    crate::ui::modal_overlay("downloads-history-backdrop")
                        .track_focus(&self.modal_focus)
                        .on_key_down(cx.listener(|page, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                page.close_history(window, cx);
                            }
                        }))
                        .on_click(cx.listener(|page, _, window, cx| page.close_history(window, cx)))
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
                                page.close_add_dialog(window, cx);
                            }
                        }))
                        .on_click(cx.listener(|page, _, window, cx| {
                            page.close_add_dialog(window, cx);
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
                                page.close_add_dialog(window, cx);
                            }
                        }))
                        .on_click(cx.listener(|page, _, window, cx| {
                            page.close_add_dialog(window, cx);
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
            crate::ui::icon_label("visuals/magnet.svg", "Open torrent"),
            false,
            theme,
            cx,
            Self::choose_torrent,
        )
    }

    fn progress_bar(
        id: SharedString,
        label: SharedString,
        fraction: f32,
        color: Hsla,
        theme: &Palette,
    ) -> impl IntoElement {
        let target = fraction.clamp(0.0, 1.0);
        let bar_id = SharedString::from(format!("bar-{id}"));
        div()
            .id(bar_id)
            .role(gpui::Role::ProgressIndicator)
            .aria_label(label)
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(1.)
            .aria_numeric_value(target as f64)
            .h(px(6.))
            .rounded(px(crate::ui::PROGRESS_RADIUS))
            .overflow_hidden()
            .bg(theme.progress_track)
            .child(
                div()
                    .h_full()
                    .rounded(px(crate::ui::PROGRESS_RADIUS))
                    .bg(color)
                    .with_spring(
                        id,
                        SpringAnimation::new(crate::ui::SMOOTH_SPRING).to(target),
                        |el, value| {
                            el.w(gpui::Length::Definite(gpui::DefiniteLength::Fraction(
                                value.clamp(0.0, 1.0),
                            )))
                        },
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext, size};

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
            if expected == links && text != links {
                page.update_in(&mut cx, |page, window, cx| {
                    page.paste_link(text, window, cx)
                });
            } else {
                let button = cx
                    .debug_bounds(if expected.is_empty() {
                        "empty-link"
                    } else {
                        "paste-link"
                    })
                    .unwrap();
                cx.simulate_click(button.center(), Default::default());
            }
            page.read_with(&cx, |page, cx| {
                assert_eq!(page.input.read(cx).value().as_ref(), expected);
                assert_eq!(page.link_error.is_some(), expected.is_empty());
                assert!(page.items.is_empty());
            });
        }
    }

    #[gpui::test]
    async fn history_search_leaves_queue_alone_and_dialog_actions_fit(cx: &mut TestAppContext) {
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
        cx.simulate_resize(size(px(744.), px(460.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let history = cx.debug_bounds("toggle-history").unwrap();
        cx.simulate_click(history.center(), Default::default());
        page.update_in(&mut cx, |page, window, cx| {
            assert!(page.history_open);
            page.history = vec![crate::library_page::test_record("torrent", "Archive.zip")];
            page.search
                .update(cx, |input, cx| input.set_value("keep", window, cx));
            page.focus_search(window, cx);
            cx.notify();
        });
        for (query, matches) in [("missing", false), ("ARCHIVE", true)] {
            page.update_in(&mut cx, |page, window, cx| {
                assert!(
                    page.history_search
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                );
                page.history_search
                    .update(cx, |input, cx| input.set_value(query, window, cx));
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(cx.debug_bounds("history-no-matches").is_none(), matches);
            assert!(
                cx.debug_bounds("downloads-history-rows")
                    .unwrap()
                    .size
                    .height
                    > px(60.)
            );
        }
        cx.update(|window, cx| window.draw(cx).clear(cx));
        page.update_in(&mut cx, |page, _window, cx| {
            assert!(page.history_open);
            page.history.clear();
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        page.update_in(&mut cx, |page, window, _cx| {
            assert!(page.modal_focus.is_focused(window));
        });
        cx.simulate_keystrokes("escape");
        page.update_in(&mut cx, |page, window, cx| {
            assert!(!page.history_open);
            assert_eq!(page.search.read(cx).value().as_ref(), "keep");
            page.open_torrent("local.torrent".into(), window, cx);
        });
        for (card, button) in [
            ("torrent-options-card", "add-pending-torrent"),
            ("media-options-card", "add-media"),
        ] {
            if button == "add-media" {
                page.update_in(&mut cx, |page, window, cx| {
                    page.input.update(cx, |input, cx| {
                        input.set_value("https://youtu.be/example", window, cx)
                    });
                    page.add_source(window, cx);
                    page.dialog.media_mut().unwrap().playlist = true;
                });
            }
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let bounds = cx.debug_bounds(card).unwrap();
            let action = cx.debug_bounds(button).unwrap();
            assert!(
                bounds.top() >= px(0.) && bounds.bottom() <= px(460.),
                "{bounds:?}"
            );
            assert!(
                action.top() > bounds.top() && action.bottom() <= bounds.bottom(),
                "{button}: {action:?} inside {bounds:?}"
            );
            if button == "add-media" {
                for (group_sel, first_sel, last_sel) in [
                    ("media-format-group", "media-format-mp4", "media-format-wav"),
                    (
                        "media-quality-group",
                        "media-quality-best",
                        "media-quality-360",
                    ),
                    (
                        "media-subtitles-group",
                        "media-subtitles-off",
                        "media-subtitles-all",
                    ),
                ] {
                    let group = cx.debug_bounds(group_sel).unwrap();
                    let first = cx.debug_bounds(first_sel).unwrap();
                    let last = cx.debug_bounds(last_sel).unwrap();
                    assert!(
                        group.left() >= bounds.left() && group.right() <= bounds.right(),
                        "{group_sel}: {group:?} inside {bounds:?}"
                    );
                    assert!(
                        group.left() < first.left()
                            && last.right() < group.right()
                            && group.top() < first.top()
                            && last.bottom() < group.bottom(),
                        "{group_sel} did not wrap {first_sel}..{last_sel}: {group:?}"
                    );
                }
                let subs = cx.debug_bounds("media-subtitles-group").unwrap();
                assert!(
                    subs.size.width < bounds.size.width - px(100.),
                    "subtitles track stretched awkwardly: {subs:?} in {bounds:?}"
                );
            }
            cx.simulate_keystrokes("escape");
            assert!(page.read_with(&cx, |page, _| matches!(page.dialog, AddDialog::Closed)));
        }
    }

    #[gpui::test]
    async fn list_switches_without_losing_the_queue_or_link_draft(cx: &mut TestAppContext) {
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

        cx.simulate_resize(size(px(692.), px(480.)));
        page.update_in(&mut cx, |page, window, cx| {
            page.items.clear();
            page.view = DownloadView::List;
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

            page.filter = StatusFilter::Active;
            page.search
                .update(cx, |state, cx| state.set_value("archive", window, cx));
            cx.notify();
        });
        let draw = |cx: &mut VisualTestContext| cx.update(|w, cx| w.draw(cx).clear(cx));
        draw(&mut cx);
        let first = cx.debug_bounds("file-live-test").unwrap();
        assert!(first.size.height >= px(80.));
        assert!(cx.debug_bounds("queue-File name").is_none());
        assert!(cx.debug_bounds("link-composer").is_none());
        let new = cx.debug_bounds("new-download").unwrap();
        assert!(new.right() <= px(692.));
        cx.simulate_click(first.center(), Default::default());
        cx.simulate_click(new.center(), Default::default());
        draw(&mut cx);
        let card = cx.debug_bounds("new-download-dialog").unwrap();
        for selector in ["paste-link", "download-button", "choose-torrent"] {
            assert!(card.contains(&cx.debug_bounds(selector).unwrap().center()));
        }
        page.update_in(&mut cx, |page, window, cx| {
            assert!(page.input.read(cx).focus_handle(cx).is_focused(window));
            page.paste_link("https://example.org/new", window, cx);
        });
        draw(&mut cx);
        cx.simulate_keystrokes("escape");
        draw(&mut cx);
        assert!(cx.debug_bounds("new-download-dialog").is_none());
        for (button, table) in [("table-view", true), ("list-view", false)] {
            let toggle = cx.debug_bounds(button).unwrap();
            cx.simulate_click(toggle.center(), Default::default());
            draw(&mut cx);
            assert_eq!(cx.debug_bounds("queue-File name").is_some(), table);
            assert_eq!(cx.debug_bounds("link-composer").is_some(), table);
            page.read_with(&cx, |page, cx| {
                assert!(page.filter == StatusFilter::Active);
                assert_eq!(page.selected, Some(QueueKey::Download("live-test".into())));
                assert_eq!(page.search.read(cx).value().as_ref(), "archive");
                assert_eq!(
                    page.input.read(cx).value().as_ref(),
                    "https://example.org/new"
                );
                assert_eq!(page.items.len(), 1);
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
            page.view = DownloadView::Table;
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
            second.status = DownloadStatus::Paused;
            page.items.push(second);
            page.sort = Some((rows::Column::Name, true));
            page.queue_focus.focus(window, cx);
            cx.notify();
        });
        let filter_bounds = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            FILTERS.map(|(_, label)| cx.debug_bounds(label).unwrap())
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
        for width in [1180., 1020., 950., 760., 704.] {
            cx.simulate_resize(size(px(width), px(460.)));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let initial_body = cx.debug_bounds("downloads-body").unwrap();
            // Page inset and queue border.
            assert!(initial_body.size.width >= px(width - 2. * (16. + 1.)));
            assert!(initial_body.size.height >= px(80.), "{initial_body:?}");
            assert_eq!(cx.debug_bounds("queue-Time left").is_some(), width >= 950.);
            let shortcut = cx.debug_bounds("quick-file-live-test").unwrap();
            assert!(shortcut.right() <= initial_body.right() && shortcut.size.width >= px(28.));
            let name = cx.debug_bounds("queue-File name").unwrap();
            assert!(name.size.width >= px(180.));
            let filter_track = cx.debug_bounds("downloads-filters").unwrap();
            let search = cx.debug_bounds("queue-search-slot").unwrap();
            assert_eq!(search.right(), px(width - 16.));
            assert!(search.left() >= filter_track.right() + px(8.));
            assert_eq!(filter_track.size.height, px(35.));
            let name = cx.debug_bounds("queue-File name").unwrap();
            let next = cx
                .debug_bounds("queue-Size")
                .unwrap_or_else(|| cx.debug_bounds("queue-Progress").unwrap());
            assert_eq!(name.right(), next.left());
            let first_filter = cx.debug_bounds("All").unwrap();
            let last_filter = cx.debug_bounds("Completed").unwrap();
            assert!(
                filter_track.left() < first_filter.left()
                    && last_filter.right() < filter_track.right()
                    && filter_track.top() < first_filter.top()
                    && last_filter.bottom() < filter_track.bottom()
                    && filter_track.right() <= px(width),
                "downloads filter track at {width}: {filter_track:?}"
            );
            for group in [
                &["download-button", "choose-torrent", "toggle-history"][..],
                &["All", "Active", "Paused", "Completed", "pause-all"],
                &["open-download-folder", "sleep-when-done", "toggle-graph"],
            ] {
                let mut left = px(0.);
                for selector in group {
                    let bounds = cx.debug_bounds(selector).unwrap();
                    assert!(
                        bounds.left() >= left
                            && bounds.right() <= px(width)
                            && bounds.bottom() <= px(460.),
                        "{selector} at {width}: {bounds:?}"
                    );
                    left = bounds.right();
                }
            }
            let toggle_graph = cx.debug_bounds("toggle-graph").unwrap();
            assert!(
                px(460.) - toggle_graph.bottom() <= px(10.),
                "downloads footer has excessive bottom gap at {width}: {toggle_graph:?}"
            );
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

        // Right-click must target the row under the pointer, even after sorting.
        // Choosing Remove brings up confirmation without touching the files.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let row = cx.debug_bounds("file-second").unwrap();
        let pos = gpui::point(row.left() + px(80.), row.center().y);
        cx.simulate_mouse_down(pos, gpui::MouseButton::Right, Default::default());
        cx.simulate_mouse_up(pos, gpui::MouseButton::Right, Default::default());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let second = QueueKey::Download("second".into());
        assert_eq!(
            page.read_with(&cx, |page, _| page.selected.clone()),
            Some(second.clone())
        );
        cx.simulate_keystrokes("up enter");
        cx.run_until_parked();
        assert!(
            page.read_with(&cx, |page, _| page.confirm_remove.as_ref() == Some(&second)
                && page.items.len() == 2)
        );
        page.update_in(&mut cx, |page, window, cx| {
            page.confirm_remove = None;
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

    #[gpui::test]
    async fn footer_controls_stay_stationary_when_rates_and_graph_toggle_change(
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
        cx.simulate_resize(size(px(1180.), px(760.)));
        page.update_in(&mut cx, |page, _window, cx| {
            page.view = DownloadView::Table;
            page.expand_graph = false;
            page.items.push(DownloadItem {
                id: "rate-shift-test".into(),
                url: "https://example.com/archive.zip".into(),
                filename: "archive.zip".into(),
                directory: ".".into(),
                dest_path: None,
                total_bytes: 1_000_000_000,
                downloaded_bytes: 100_000_000,
                speed_bps: 0,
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
        let initial_sleep = cx.debug_bounds("sleep-when-done").unwrap();
        let initial_graph = cx.debug_bounds("toggle-graph").unwrap();

        // Changing live speed from 0 B/s to 125 MB/s must not shift Sleep or Graph.
        page.update_in(&mut cx, |page, _window, cx| {
            page.items[0].speed_bps = 125_000_000;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(cx.debug_bounds("sleep-when-done").unwrap(), initial_sleep);
        assert_eq!(cx.debug_bounds("toggle-graph").unwrap(), initial_graph);

        // Toggling between "Graph" and "Hide graph" must not shift Sleep or Graph.
        cx.simulate_click(initial_graph.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(cx.debug_bounds("sleep-when-done").unwrap(), initial_sleep);
        assert_eq!(cx.debug_bounds("toggle-graph").unwrap(), initial_graph);
    }

    #[gpui::test]
    async fn compact_footer_fits_with_active_item_and_merged_networks(cx: &mut TestAppContext) {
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
        cx.simulate_resize(size(px(682.), px(520.)));
        page.update_in(&mut cx, |page, _window, cx| {
            page.adapters = ["Ethernet", "Wi-Fi", "Thunderbolt"]
                .into_iter()
                .enumerate()
                .map(|(index, kind)| Adapter {
                    id: format!("adapter-{index}"),
                    name: format!("Network {index}"),
                    ip: format!("10.0.0.{}", index + 2),
                    prefix: 24,
                    speed: 0,
                    speed_label: "Unknown".into(),
                    kind: match kind {
                        "Ethernet" => "ethernet",
                        "Wi-Fi" => "wifi",
                        _ => "thunderbolt",
                    }
                    .into(),
                    broadcast: format!("10.0.0.{}", 255 + index),
                })
                .collect();
            page.disabled_adapters.clear();
            page.items.push(DownloadItem {
                id: "narrow-footer-test".into(),
                url: "https://example.com/archive.zip".into(),
                filename:
                    "very_long_filename_that_must_not_overflow_the_compact_footer_archive.zip"
                        .into(),
                directory: r"C:\Users\Example\Downloads\A very long downloads folder path".into(),
                dest_path: None,
                total_bytes: 1_000_000_000,
                downloaded_bytes: 250_000_000,
                speed_bps: 125_000_000,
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
        for (view, name) in [(DownloadView::List, "list"), (DownloadView::Table, "table")] {
            page.update_in(&mut cx, |page, _window, cx| {
                page.view = view;
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let selectors = [
                "open-download-folder",
                "downloads-network-merge",
                "sleep-when-done",
                "rate-Download",
                "rate-Upload",
                "toggle-graph",
            ];
            let mut previous_right: Option<gpui::Pixels> = None;
            for selector in selectors {
                let bounds = cx
                    .debug_bounds(selector)
                    .unwrap_or_else(|| panic!("missing {selector} in {name} view"));
                assert!(
                    bounds.left() >= px(16.) && bounds.right() <= px(666.),
                    "{selector} escaped compact footer in {name} view: {bounds:?}"
                );
                assert!(
                    bounds.top() >= px(440.) && bounds.bottom() <= px(520.),
                    "{selector} outside footer row in {name} view: {bounds:?}"
                );
                if let Some(right) = previous_right {
                    assert!(
                        bounds.left() >= right,
                        "{selector} overlapped previous footer control in {name} view: {bounds:?}"
                    );
                }
                previous_right = Some(bounds.right());
            }
            let folder = cx.debug_bounds("open-download-folder").unwrap();
            assert!(
                folder.size.width >= px(16.),
                "folder control collapsed in {name} view: {folder:?}"
            );
        }
    }
}
