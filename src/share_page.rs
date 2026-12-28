//! Browser sharing, upload approvals and files on the local network.

use gpui::{
    ClipboardItem, Context, ExternalPaths, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px, svg,
};
use siphon_core::platform;
use siphon_core::share::{ShareState, ShareStatus, ShareUrl};

use crate::theme::{Palette, palette};
use crate::ui::{
    action_button, card, format_bytes, ghost_danger_button, icon_label, label, muted, page_frame,
    row_icon, section_heading, segment, segment_strip, start_button, stop_button, subscribe_events,
    toggle,
};

struct CachedQr {
    url: String,
    width: usize,
    colors: Vec<qrcode::Color>,
}

pub struct SharePage {
    state: ShareState,
    status: ShareStatus,
    qr_cache: Option<CachedQr>,
    selected_url: usize,
    busy: bool,
    copied: Option<String>,
    error: Option<SharedString>,
}

fn icon(path: &'static str, size: f32, color: Hsla) -> gpui::Svg {
    svg()
        .path(path)
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}

fn adapter_icon(kind: &str) -> &'static str {
    match kind {
        "wifi" => "icons/wifi.svg",
        "mobile" => "icons/mobile.svg",
        "thunderbolt" => "icons/thunderbolt.svg",
        "ethernet" => "icons/ethernet.svg",
        _ => "icons/networks.svg",
    }
}

fn status_badge(text: &'static str, fg: Hsla, bg: Hsla) -> gpui::Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .h(px(22.))
        .px(px(8.))
        .rounded(px(crate::ui::BADGE_RADIUS))
        .bg(bg)
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .whitespace_nowrap()
        .child(label(text))
}

impl SharePage {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = ShareState::default();
        let status = state.status();
        subscribe_events(
            cx,
            &["share-updated", "history-updated", "prefs-updated"],
            |page, _payload, cx| {
                page.status = page.state.status();
                if page.selected_url >= page.status.urls.len() {
                    page.selected_url = 0;
                }
                cx.notify();
            },
        );
        Self {
            state,
            status,
            qr_cache: None,
            selected_url: 0,
            busy: false,
            copied: None,
            error: None,
        }
    }

    pub fn running(&self) -> bool {
        self.status.running
    }

    fn active_url_index(&self) -> usize {
        if self.status.urls.is_empty() {
            0
        } else {
            self.selected_url.min(self.status.urls.len() - 1)
        }
    }

    fn active_url(&self) -> Option<&ShareUrl> {
        self.status.urls.get(self.active_url_index())
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.copied = None;
        self.selected_url = 0;
        let state = self.state.clone();
        self.busy = true;
        cx.notify();
        crate::ui::run_async(
            cx,
            async move { state.start(None).await },
            |page, result, cx| {
                page.busy = false;
                match result {
                    Ok(status) => {
                        page.status = status;
                        page.selected_url = 0;
                        page.error = None;
                    }
                    Err(err) => page.error = Some(err.into()),
                }
                cx.notify();
            },
        );
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.status = self.state.stop();
        self.copied = None;
        self.selected_url = 0;
        cx.notify();
    }

    fn add_files(&mut self, cx: &mut Context<Self>) {
        let state = self.state.clone();
        crate::ui::run_async(
            cx,
            async move {
                let paths = platform::pick_files_async("Choose files to share", true).await;
                if paths.is_empty() {
                    return None;
                }
                Some(state.add_files(paths))
            },
            |page, result, cx| {
                if let Some(result) = result {
                    match result {
                        Ok(status) => {
                            page.status = status;
                            page.error = None;
                        }
                        Err(err) => page.error = Some(err.into()),
                    }
                }
                cx.notify();
            },
        );
    }

    fn change_folder(&self, cx: &mut Context<Self>) {
        let current = self.status.upload_dir.clone();
        let state = self.state.clone();
        crate::ui::run_async(
            cx,
            async move {
                let dir = platform::pick_folder_async(Some(current)).await?;
                Some(state.set_upload_dir(dir))
            },
            |page, result, cx| {
                if let Some(result) = result {
                    page.error = result.err().map(Into::into);
                    page.status = page.state.status();
                    cx.notify();
                }
            },
        );
    }

    fn sync_qr_cache(&mut self) {
        let primary_url = self
            .active_url()
            .filter(|_| self.status.running)
            .filter(|entry| entry.ip != "127.0.0.1")
            .map(|entry| entry.url.as_str());
        match primary_url {
            Some(url) => {
                if self
                    .qr_cache
                    .as_ref()
                    .is_some_and(|cached| cached.url == url)
                {
                    return;
                }
                let code =
                    qrcode::QrCode::new(url.as_bytes()).expect("share URLs fit in a QR code");
                self.qr_cache = Some(CachedQr {
                    url: url.to_string(),
                    width: code.width(),
                    colors: code.to_colors(),
                });
            }
            None => self.qr_cache = None,
        }
    }

    fn server_controls(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.status.running;
        let downloads = self.status.download_count;
        let uploads = self.status.upload_count;
        let local_only = self.active_url().is_some_and(|u| u.ip == "127.0.0.1");

        let (badge_label, badge_fg, badge_bg) = if running && local_only {
            ("Local only", theme.warning, theme.warning.opacity(0.14))
        } else if running {
            ("Running", theme.success, theme.success.opacity(0.14))
        } else {
            ("Stopped", theme.muted_foreground, theme.muted)
        };

        div()
            .flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(220.))
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child("Browser sharing"),
                            )
                            .child(status_badge(badge_label, badge_fg, badge_bg))
                            .when(
                                (!running || self.status.urls.is_empty())
                                    && (downloads > 0 || uploads > 0),
                                |el| {
                                    el.child(muted(
                                        format!(
                                            "{downloads} {} · {uploads} {}",
                                            if downloads == 1 {
                                                "download"
                                            } else {
                                                "downloads"
                                            },
                                            if uploads == 1 { "upload" } else { "uploads" }
                                        ),
                                        12.,
                                        theme,
                                    ))
                                },
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .when(running && local_only, |el| {
                                el.debug_selector(|| "local-only".into())
                                    .text_color(theme.warning)
                            })
                            .child(if running && local_only {
                                "Only this computer can connect. Join a network to share with other devices."
                            } else if running {
                                "Anyone on your network with the link can download shared files."
                            } else if self.status.files.is_empty() {
                                "Share files with any browser on your local network."
                            } else {
                                "Start the server so devices on your network can download these files."
                            }),
                    ),
            )
            .child(if running {
                stop_button(
                    "share-stop",
                    icon_label("icons/stop-circle.svg", "Stop server"),
                    theme,
                    cx,
                    Self::stop,
                )
                .debug_selector(|| "share-stop".into())
            } else {
                start_button(
                    "share-start",
                    icon_label(
                        "icons/resume.svg",
                        if self.busy {
                            "Starting…"
                        } else {
                            "Start server"
                        },
                    ),
                    theme,
                    cx,
                    Self::start,
                )
                .debug_selector(|| "share-start".into())
            })
    }

    fn hero_card(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let active_idx = self.active_url_index();
        let entry = &self.status.urls[active_idx];
        let url = entry.url.clone();
        let copy_url = url.clone();
        let open_url = url.clone();
        let copied = self.copied.as_deref() == Some(url.as_str());
        let multiple_urls = self.status.urls.len() > 1;
        let downloads = self.status.download_count;
        let uploads = self.status.upload_count;
        let shared_count = self.status.files.len();

        card(theme)
            .debug_selector(|| "share-hero".into())
            .flex_shrink_0()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(20.))
            .when_some(self.qr_cache.as_ref(), |el, cached| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .rounded(px(crate::ui::CONTROL_RADIUS))
                        .overflow_hidden()
                        .bg(gpui::white())
                        .debug_selector(|| "share-qr".into())
                        .child(qr_code(cached.width, cached.colors.clone())),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(220.))
                    .flex_col()
                    .gap(px(12.))
                    .when(multiple_urls, |el| {
                        el.child(
                            div().flex().child(
                                segment_strip(theme)
                                    .id("share-adapters")
                                    .debug_selector(|| "share-adapters".into())
                                    .role(gpui::Role::RadioGroup)
                                    .aria_label("Network adapter")
                                    .max_w_full()
                                    .children(self.status.urls.iter().enumerate().map(
                                        |(i, item)| {
                                            let selected = i == active_idx;
                                            let icon_color = if selected {
                                                theme.accent_text
                                            } else {
                                                theme.muted_foreground
                                            };
                                            segment(
                                                SharedString::from(format!("share-adapter-{i}")),
                                                selected,
                                                theme,
                                            )
                                            .debug_selector(move || format!("share-adapter-{i}"))
                                            .aria_label(item.adapter.clone())
                                            .on_click(cx.listener(move |page, _, _, cx| {
                                                page.selected_url = i;
                                                cx.notify();
                                            }))
                                            .child(icon(adapter_icon(&item.kind), 14., icon_color))
                                            .child(
                                                div()
                                                    .max_w(px(180.))
                                                    .truncate()
                                                    .child(label(item.adapter.clone())),
                                            )
                                        },
                                    )),
                            ),
                        )
                    })
                    .when(!multiple_urls, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .min_w_0()
                                .gap(px(6.))
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .child(icon(adapter_icon(&entry.kind), 14., theme.muted_foreground))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .child(entry.adapter.clone()),
                                ),
                        )
                    })
                    .child(
                        div()
                            .debug_selector(|| "share-url".into())
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .min_w_0()
                            .rounded(px(crate::ui::CONTROL_RADIUS))
                            .bg(theme.background)
                            .px(px(12.))
                            .py(px(8.))
                            .child(icon("icons/link.svg", 14., theme.accent_text))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(url),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .child(if copied {
                                start_button(
                                    "copy-url-active",
                                    icon_label("icons/check.svg", "Copied"),
                                    theme,
                                    cx,
                                    move |page, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_url.clone(),
                                        ));
                                        page.copied = Some(copy_url.clone());
                                        cx.notify();
                                    },
                                )
                                .min_w(px(96.))
                                .debug_selector(|| "copy-url-0".into())
                            } else {
                                action_button(
                                    "copy-url-active",
                                    icon_label("icons/copy.svg", "Copy"),
                                    true,
                                    theme,
                                    cx,
                                    move |page, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_url.clone(),
                                        ));
                                        page.copied = Some(copy_url.clone());
                                        cx.notify();
                                    },
                                )
                                .min_w(px(96.))
                                .debug_selector(|| "copy-url-0".into())
                            })
                            .child(
                                action_button(
                                    "open-url-active",
                                    "Open",
                                    false,
                                    theme,
                                    cx,
                                    move |page, cx| {
                                        cx.open_url(&open_url);
                                        page.error = None;
                                        cx.notify();
                                    },
                                )
                                .debug_selector(|| "open-url".into()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(12.))
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(icon("icons/down.svg", 13., theme.muted_foreground))
                                    .child(format!(
                                        "{downloads} {}",
                                        if downloads == 1 {
                                            "download"
                                        } else {
                                            "downloads"
                                        }
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(icon("icons/up.svg", 13., theme.muted_foreground))
                                    .child(format!(
                                        "{uploads} {}",
                                        if uploads == 1 { "upload" } else { "uploads" }
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(icon("icons/file.svg", 13., theme.muted_foreground))
                                    .child(format!(
                                        "{shared_count} {}",
                                        if shared_count == 1 { "file" } else { "files" }
                                    )),
                            ),
                    ),
            )
    }

    fn toggle_upload(&mut self, cx: &mut Context<Self>) {
        self.status = self.state.set_allow_upload(!self.status.allow_upload);
        cx.notify();
    }

    fn upload_controls(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let enabled = self.status.allow_upload;
        div()
            .debug_selector(|| "upload-strip".into())
            .flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .rounded(px(crate::ui::GROUP_RADIUS))
            .bg(theme.card)
            .border_1()
            .border_color(theme.control_border)
            .px(px(15.))
            .py(px(11.))
            .child(
                div()
                    .id("share-allow-upload-row")
                    .cursor_pointer()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(10.))
                    .min_h(px(32.))
                    .rounded(px(crate::ui::CONTROL_RADIUS))
                    .on_click(cx.listener(|page, _, _, cx| page.toggle_upload(cx)))
                    .child(
                        div()
                            .id("share-allow-upload-wrap")
                            .debug_selector(|| "upload-switch".into())
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(toggle(
                                "toggle-allow-uploads".into(),
                                enabled,
                                theme,
                                cx,
                                Self::toggle_upload,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child("Allow uploads"),
                            )
                            .child(muted(
                                if enabled {
                                    "Each upload needs your approval"
                                } else {
                                    "Uploads are off"
                                }
                                .into(),
                                12.,
                                theme,
                            )),
                    ),
            )
            .when(enabled, |el| {
                el.child(
                    div()
                        .debug_selector(|| "upload-destination".into())
                        .flex()
                        .flex_1()
                        .min_w(px(220.))
                        .max_w_full()
                        .items_center()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            div()
                                .debug_selector(|| "upload-path-pill".into())
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .min_w_0()
                                .max_w(px(280.))
                                .h(px(32.))
                                .px(px(12.))
                                .rounded(px(crate::ui::CONTROL_RADIUS))
                                .bg(theme.background)
                                .child(icon("icons/folder-open.svg", 14., theme.muted_foreground))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(theme.muted_foreground)
                                        .child(self.status.upload_dir.clone()),
                                ),
                        )
                        .child(
                            action_button(
                                "share-upload-folder",
                                "Change folder",
                                false,
                                theme,
                                cx,
                                |page, cx| page.change_folder(cx),
                            )
                            .debug_selector(|| "upload-folder".into()),
                        ),
                )
            })
    }

    fn files_section(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let files = &self.status.files;
        let total_size: u64 = files.iter().map(|f| f.size).sum();
        div()
            .id("share-files")
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(palette().control_selected))
            .on_drop(cx.listener(Self::drop_files))
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w_0()
            .rounded(px(crate::ui::GROUP_RADIUS))
            .bg(theme.card)
            .border_1()
            .border_color(theme.control_border)
            .when(files.is_empty(), |el| {
                el.debug_selector(|| "share-dropzone".into())
                    .flex_grow(1.0)
                    .min_h(px(180.))
                    .items_center()
                    .justify_center()
                    .gap(px(12.))
                    .px(px(24.))
                    .py(px(28.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(48.))
                            .rounded(px(crate::ui::CARD_RADIUS))
                            .bg(theme.muted)
                            .child(icon("icons/drop-files.svg", 22., theme.accent_text)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child("Drop files here to share"),
                            )
                            .child(
                                div()
                                    .max_w(px(360.))
                                    .text_center()
                                    .text_size(px(13.))
                                    .line_height(px(19.))
                                    .text_color(theme.muted_foreground)
                                    .child(if self.status.running {
                                        "Anyone with the link can download files you add."
                                    } else {
                                        "Files stay private on this device until you start the server."
                                    }),
                            ),
                    )
                    .child(
                        action_button(
                            "share-dropzone-add",
                            icon_label("icons/file.svg", "Choose files"),
                            true,
                            theme,
                            cx,
                            Self::add_files,
                        )
                        .debug_selector(|| "choose-files".into()),
                    )
            })
            .when(!files.is_empty(), |el| {
                el.p(px(16.))
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(section_heading(
                                "Shared files",
                                Some(format!("{} · {}", files.len(), format_bytes(total_size))),
                                theme,
                            ))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(ghost_danger_button(
                                        "share-clear-files",
                                        icon_label("icons/delete.svg", "Clear all"),
                                        theme,
                                        cx,
                                        |page, cx| {
                                            page.status = page.state.clear_files();
                                            cx.notify();
                                        },
                                    ))
                                    .child(
                                        action_button(
                                            "share-add-files",
                                            icon_label("icons/file.svg", "Add files"),
                                            true,
                                            theme,
                                            cx,
                                            Self::add_files,
                                        )
                                        .debug_selector(|| "share-add-files".into()),
                                    ),
                            ),
                    )
                    .children(files.iter().map(|file| {
                        let id = file.id.clone();
                        file_row(&file.name, file.size, theme).child(ghost_danger_button(
                            SharedString::from(format!("remove-{id}")),
                            icon_label("icons/delete.svg", "Remove"),
                            theme,
                            cx,
                            move |page, cx| {
                                page.status = page.state.remove_file(&id);
                                cx.notify();
                            },
                        ))
                    }))
            })
    }

    fn pending_uploads(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let pending = &self.status.pending_uploads;
        div()
            .debug_selector(|| "pending-uploads".into())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w_0()
            .gap(px(10.))
            .rounded(px(crate::ui::CARD_RADIUS))
            .bg(theme.warning.opacity(0.08))
            .p(px(16.))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.warning)
                    .child(format!("Waiting for approval ({})", pending.len())),
            )
            .children(pending.iter().map(|upload| {
                let id_accept = upload.id.clone();
                let id_decline = upload.id.clone();
                file_row(&upload.name, upload.size, theme)
                    .child(stop_button(
                        SharedString::from(format!("upload-false-{id_decline}")),
                        icon_label("icons/close.svg", "Decline"),
                        theme,
                        cx,
                        move |page, cx| {
                            page.status = page.state.decide_upload(&id_decline, false);
                            cx.notify();
                        },
                    ))
                    .child(
                        start_button(
                            SharedString::from(format!("upload-true-{id_accept}")),
                            icon_label("icons/check.svg", "Accept"),
                            theme,
                            cx,
                            move |page, cx| {
                                page.status = page.state.decide_upload(&id_accept, true);
                                cx.notify();
                            },
                        )
                        .debug_selector(|| "upload-accept".into()),
                    )
            }))
    }

    fn received_files(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let files = &self.status.received_files;
        card(theme)
            .flex_shrink_0()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(section_heading(
                        "Received files",
                        Some(files.len().to_string()),
                        theme,
                    ))
                    .child(ghost_danger_button(
                        "share-clear-received",
                        icon_label("icons/delete.svg", "Clear"),
                        theme,
                        cx,
                        |page, cx| {
                            page.status = page.state.clear_received();
                            cx.notify();
                        },
                    )),
            )
            .children(files.iter().map(|file| {
                let path = file.path.clone();
                file_row(&file.name, file.size, theme).child(
                    action_button(
                        SharedString::from(format!("received-{}", file.id)),
                        "Open",
                        false,
                        theme,
                        cx,
                        move |page, cx| {
                            page.error = platform::open_path(&path).err().map(Into::into);
                            cx.notify();
                        },
                    )
                    .debug_selector(|| "received-open".into()),
                )
            }))
    }

    fn drop_files(&mut self, paths: &ExternalPaths, _window: &mut Window, cx: &mut Context<Self>) {
        let paths = paths
            .paths()
            .iter()
            .filter(|p| p.is_file())
            .map(|p| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        if paths.is_empty() {
            self.error = Some("Choose individual files to share.".into());
        } else {
            match self.state.add_files(paths) {
                Ok(status) => {
                    self.status = status;
                    self.error = None;
                }
                Err(err) => self.error = Some(err.into()),
            }
        }
        cx.notify();
    }
}

fn file_row(name: &str, size: u64, theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .min_w_0()
        .gap(px(10.))
        .px(px(8.))
        .py(px(6.))
        .border_t_1()
        .border_color(theme.border)
        .hover(|style| style.bg(theme.surface_hover.opacity(0.45)))
        .child(row_icon("icons/file.svg", theme))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(name.to_string()),
                )
                .child(muted(format_bytes(size), 12., theme)),
        )
}

impl Render for SharePage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_qr_cache();
        let theme = palette();

        page_frame("share-scroll", theme)
            .size_full()
            .bg(theme.background)
            .p(px(16.))
            .gap(px(16.))
            .child(self.server_controls(theme, cx))
            .when_some(self.error.clone(), |el, error| {
                el.child(crate::ui::error_line(error, theme))
            })
            .when(self.status.running && !self.status.urls.is_empty(), |el| {
                el.child(self.hero_card(theme, cx))
            })
            .child(self.upload_controls(theme, cx))
            .when(!self.status.pending_uploads.is_empty(), |el| {
                el.child(self.pending_uploads(theme, cx))
            })
            .child(self.files_section(theme, cx))
            .when(!self.status.received_files.is_empty(), |el| {
                el.child(self.received_files(theme, cx))
            })
    }
}

fn qr_code(width: usize, colors: Vec<qrcode::Color>) -> impl IntoElement {
    // Leave a four-module white margin on every side for scanners.
    const MARGIN: usize = 4;
    let target = 148.0f32;
    let module = (target / (width + 2 * MARGIN) as f32).floor().max(2.0);
    let side = px((width + 2 * MARGIN) as f32 * module);
    gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            window.paint_quad(gpui::fill(bounds, gpui::white()));
            for (i, color) in colors.iter().enumerate() {
                if *color == qrcode::Color::Dark {
                    let origin = bounds.origin
                        + gpui::point(
                            px((MARGIN + i % width) as f32 * module),
                            px((MARGIN + i / width) as f32 * module),
                        );
                    window.paint_quad(gpui::fill(
                        gpui::Bounds::new(origin, gpui::size(px(module), px(module))),
                        gpui::black(),
                    ));
                }
            }
        },
    )
    .size(side)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, TestAppContext, VisualTestContext};
    use siphon_core::share::{PendingShareUpload, ReceivedShareFile, ShareFile, ShareUrl};

    #[gpui::test]
    async fn renders_idle_and_active_share(cx: &mut TestAppContext) {
        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| SharePage::new(window, cx))
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let page = window.root(&mut cx).unwrap();
        cx.simulate_scale_factor_change(1.25);

        // Idle state at compact (760x520) and full (1180x760) bounds.
        for (width, height) in [(760., 520.), (1180., 760.)] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let start = cx.debug_bounds("share-start").unwrap();
            let strip = cx.debug_bounds("upload-strip").unwrap();
            let toggle = cx.debug_bounds("upload-switch").unwrap();
            let dropzone = cx.debug_bounds("share-dropzone").unwrap();
            let choose = cx.debug_bounds("choose-files").unwrap();
            assert!(start.bottom() <= strip.top(), "header above upload strip");
            assert!(
                strip.bottom() <= dropzone.top(),
                "upload strip above dropzone"
            );
            assert!(
                toggle.top() >= strip.top() && toggle.bottom() <= strip.bottom(),
                "toggle inside upload strip"
            );
            assert!(
                choose.top() >= dropzone.top() && choose.bottom() <= dropzone.bottom(),
                "choose files inside dropzone"
            );
            assert!(
                start.right() <= px(width - 16.) && dropzone.bottom() <= px(height - 16.),
                "fits within {width}x{height}"
            );
        }

        // Toggle upload controls on/off and verify destination pill + button stay grouped on right.
        for enabled in [false, true] {
            page.update(&mut cx, |page, cx| {
                page.status.allow_upload = enabled;
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(cx.debug_bounds("upload-folder").is_some(), enabled);
            assert_eq!(cx.debug_bounds("upload-path-pill").is_some(), enabled);
            if enabled {
                let path_pill = cx.debug_bounds("upload-path-pill").unwrap();
                let folder_btn = cx.debug_bounds("upload-folder").unwrap();
                assert!(
                    path_pill.right() <= folder_btn.left(),
                    "path pill sits directly left of Change folder"
                );
                assert!(
                    folder_btn.left() - path_pill.right() <= px(12.),
                    "path pill and Change folder stay tightly grouped, gap={:?}",
                    folder_btn.left() - path_pill.right()
                );
            }
        }

        // Drop a directory (rejected without mutating backend state) to verify
        // the drop target is wired up and surfaces a clear error.
        let choose = cx.debug_bounds("choose-files").unwrap();
        let position = choose.center();
        let dropped = tempfile::tempdir().unwrap();
        let paths = ExternalPaths([dropped.path().to_path_buf()].into_iter().collect());
        cx.simulate_event(gpui::FileDropEvent::Entered { position, paths });
        cx.simulate_event(gpui::FileDropEvent::Pending { position });
        cx.simulate_event(gpui::FileDropEvent::Submit { position });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(
            page.read_with(&cx, |page, _| page.error.clone()).as_deref(),
            Some("Choose individual files to share.")
        );
        assert_eq!(page.read_with(&cx, |page, _| page.status.files.len()), 0);

        let long_name = "very_long_unspaced_filename_for_truncation_test_".repeat(4) + ".zip";
        page.update(&mut cx, |page, cx| {
            page.error = None;
            page.status.files = vec![ShareFile {
                id: "share-1".into(),
                name: long_name.clone(),
                path: "archive.zip".into(),
                size: 4096,
            }];
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("share-add-files").is_some());
        assert!(cx.debug_bounds("choose-files").is_none());

        let url_wifi = "http://192.168.100.150:65535/s/abcdefghijklmnopqrstuvwx";
        let url_eth = "http://10.0.0.42:65535/s/abcdefghijklmnopqrstuvwx";
        let url_local = "http://127.0.0.1:8787/s/local";
        page.update(&mut cx, |page, cx| {
            page.status.running = true;
            page.status.upload_dir = r"C:\Downloads\Long folder name".repeat(10);
            page.status.urls = vec![
                ShareUrl {
                    adapter: "Wi-Fi".into(),
                    ip: "192.168.100.150".into(),
                    kind: "wifi".into(),
                    url: url_wifi.into(),
                },
                ShareUrl {
                    adapter: "Ethernet".into(),
                    ip: "10.0.0.42".into(),
                    kind: "ethernet".into(),
                    url: url_eth.into(),
                },
                ShareUrl {
                    adapter: "Loopback".into(),
                    ip: "127.0.0.1".into(),
                    kind: "ethernet".into(),
                    url: url_local.into(),
                },
            ];
            page.status.pending_uploads.push(PendingShareUpload {
                id: "pending".into(),
                name: long_name.clone(),
                size: 4096,
                requested_at: 0,
            });
            page.status.received_files.push(ReceivedShareFile {
                id: "received-1".into(),
                name: long_name.clone(),
                path: "received.zip".into(),
                size: 8192,
                received_at: 0,
            });
            cx.notify();
        });

        // Running state across full (1180x760), compact (760x520), and narrow (592x460) bounds.
        for (width, height) in [(1180., 760.), (760., 520.), (592., 460.)] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let stop = cx.debug_bounds("share-stop").unwrap();
            let hero = cx.debug_bounds("share-hero").unwrap();
            let qr = cx.debug_bounds("share-qr").unwrap();
            let copy = cx.debug_bounds("copy-url-0").unwrap();
            let open = cx.debug_bounds("open-url").unwrap();
            let strip = cx.debug_bounds("upload-strip").unwrap();
            let path_pill = cx.debug_bounds("upload-path-pill").unwrap();
            let folder = cx.debug_bounds("upload-folder").unwrap();

            assert!(
                qr.size.width >= px(100.) && qr.size.width == qr.size.height,
                "{qr:?}"
            );
            assert!(
                qr.left() >= hero.left() && qr.right() < copy.left(),
                "QR left of URL actions at {width}x{height}"
            );
            assert!(
                copy.right() <= open.left() && open.right() <= hero.right(),
                "Copy and Open fit inside hero card at {width}x{height}"
            );
            assert!(
                stop.bottom() <= hero.top() && hero.bottom() <= strip.top(),
                "header -> hero -> upload strip order at {width}x{height}"
            );
            assert!(
                path_pill.right() <= folder.left(),
                "upload path pill stays beside Change folder at {width}x{height}"
            );
            assert!(
                stop.right() <= px(width - 16.) && folder.right() <= px(width - 16.),
                "no right-edge clipping at {width}x{height}"
            );
        }

        // Switch adapter pill and verify QR + clipboard copy follow the active adapter.
        let eth_pill = cx.debug_bounds("share-adapter-1").unwrap();
        cx.simulate_click(eth_pill.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(page.read_with(&cx, |page, _| page.selected_url), 1);
        assert_eq!(
            page.read_with(&cx, |page, _| page.qr_cache.as_ref().map(|q| q.url.clone())),
            Some(url_eth.to_string())
        );

        let copy = cx.debug_bounds("copy-url-0").unwrap();
        cx.simulate_click(copy.center(), Default::default());
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some(url_eth)
        );
        assert_eq!(
            page.read_with(&cx, |page, _| page.copied.clone()),
            Some(url_eth.to_string())
        );
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let copied = cx.debug_bounds("copy-url-0").unwrap();
        assert_eq!(copied, copy);

        // Scroll down to verify pending uploads, shared files, and received files render without clipping.
        cx.simulate_event(gpui::ScrollEvent {
            position: copy.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-1000.))),
            ..Default::default()
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let accept = cx.debug_bounds("upload-accept").unwrap();
        let add = cx.debug_bounds("share-add-files").unwrap();
        let received_open = cx.debug_bounds("received-open").unwrap();
        assert!(accept.bottom() < add.top() && add.bottom() < received_open.top());
        assert!(
            accept.right() <= px(576.)
                && add.right() <= px(576.)
                && received_open.right() <= px(576.),
            "action buttons stay within narrow viewport: accept={accept:?} add={add:?} received_open={received_open:?}"
        );

        // Scroll back up and click the loopback adapter pill to verify QR hiding and local-only sync.
        cx.simulate_event(gpui::ScrollEvent {
            position: add.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(1000.))),
            ..Default::default()
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let loopback_pill = cx.debug_bounds("share-adapter-2").unwrap();
        cx.simulate_click(loopback_pill.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(page.read_with(&cx, |page, _| page.selected_url), 2);
        assert!(cx.debug_bounds("share-qr").is_none());
        assert!(cx.debug_bounds("local-only").is_some());
        assert!(page.read_with(&cx, |page, _| page.qr_cache.is_none()));
    }
}
