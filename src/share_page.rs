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
    action_button, card, destructive_button, format_bytes, ghost_danger_button, icon_label, label,
    muted, page_frame, section_heading, segment, segment_strip, start_button, stop_button,
    subscribe_events,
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
    confirm_clear_files: bool,
    confirm_clear_received: bool,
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

impl SharePage {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = ShareState::default();
        let status = state.status();
        subscribe_events(
            cx,
            &[
                "share-updated",
                "history-updated",
                "prefs-updated",
                "adapters-updated",
            ],
            |page, _payload, cx| {
                page.status = page.state.status();
                if page.selected_url >= page.status.urls.len() {
                    page.selected_url = 0;
                }
                if page.status.files.is_empty() {
                    page.confirm_clear_files = false;
                }
                if page.status.received_files.is_empty() {
                    page.confirm_clear_received = false;
                }
                cx.notify();
            },
        );
        let mut page = Self {
            state,
            status,
            qr_cache: None,
            selected_url: 0,
            busy: false,
            copied: None,
            error: None,
            confirm_clear_files: false,
            confirm_clear_received: false,
        };
        // Browser sharing stays available for the whole lifetime of the app.
        // In unit tests no backend runtime is installed, so this is a no-op.
        page.start(cx);
        page
    }

    pub fn running(&self) -> bool {
        self.status.running
    }

    pub fn pending_upload_count(&self) -> usize {
        self.status.pending_uploads.len()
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
        if self.busy || self.status.running {
            return;
        }
        self.copied = None;
        self.selected_url = 0;
        self.confirm_clear_files = false;
        self.confirm_clear_received = false;
        let state = self.state.clone();
        self.busy = true;
        let spawned = crate::ui::run_async(
            cx,
            async move { state.start().await },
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
        if !spawned {
            self.busy = false;
        }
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
                            let running = status.running;
                            page.status = status;
                            page.confirm_clear_files = false;
                            if running {
                                page.error = None;
                            }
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

    fn files_card(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        if self.status.files.is_empty() {
            return div()
                .id("share-drop")
                .debug_selector(|| "share-dropzone".into())
                .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(palette().control_selected))
                .on_drop(cx.listener(Self::drop_files))
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .min_h(px(304.))
                .items_center()
                .justify_center()
                .gap(px(10.))
                .p(px(24.))
                .rounded(px(18.))
                .border_1()
                .border_dashed()
                .border_color(theme.accent_text.opacity(0.35))
                .bg(gpui::linear_gradient(
                    155.,
                    gpui::linear_color_stop(theme.sidebar, 0.),
                    gpui::linear_color_stop(theme.muted, 1.),
                ))
                .child(share_pile())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .text_size(px(18.))
                                .line_height(px(24.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("Share files in a browser"),
                        )
                        .child(
                            div()
                                .max_w(px(380.))
                                .text_center()
                                .text_size(px(13.))
                                .line_height(px(18.))
                                .text_color(theme.muted_foreground)
                                .child(
                                    "Add files or drop them here to share with devices on your network.",
                                ),
                        )
                        .child(
                            div().mt(px(6.)).child(
                                action_button(
                                    "share-dropzone-add",
                                    icon_label("visuals/plus.svg", "Add files"),
                                    true,
                                    theme,
                                    cx,
                                    Self::add_files,
                                )
                                .debug_selector(|| "choose-files".into()),
                            ),
                        ),
                );
        }

        let files = &self.status.files;
        let total_size: u64 = files.iter().map(|f| f.size).sum();
        div()
            .id("share-files")
            .debug_selector(|| "share-files".into())
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(palette().control_selected))
            .on_drop(cx.listener(Self::drop_files))
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(304.))
            .rounded(px(18.))
            .bg(theme.card)
            .border_1()
            .border_color(theme.control_border)
            .p(px(20.))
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
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .when(!self.confirm_clear_files, |el| {
                                el.child(
                                    ghost_danger_button(
                                        "share-clear-files",
                                        icon_label("icons/delete.svg", "Clear all"),
                                        theme,
                                        cx,
                                        |page, cx| {
                                            page.confirm_clear_files = true;
                                            cx.notify();
                                        },
                                    )
                                    .debug_selector(|| "share-clear-files".into()),
                                )
                            })
                            .when(self.confirm_clear_files, |el| {
                                el.child(
                                    action_button(
                                        "cancel-clear-share-files",
                                        "Cancel",
                                        false,
                                        theme,
                                        cx,
                                        |page, cx| {
                                            page.confirm_clear_files = false;
                                            cx.notify();
                                        },
                                    )
                                    .debug_selector(|| "cancel-clear-share-files".into()),
                                )
                                .child(
                                    destructive_button(
                                        "confirm-clear-share-files",
                                        icon_label("icons/delete.svg", "Clear all files"),
                                        theme,
                                        cx,
                                        |page, cx| {
                                            page.status = page.state.clear_files();
                                            page.confirm_clear_files = false;
                                            cx.notify();
                                        },
                                    )
                                    .debug_selector(|| "confirm-clear-share-files".into()),
                                )
                            })
                            .child(
                                action_button(
                                    "share-add-files",
                                    icon_label("visuals/plus.svg", "Add files"),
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
                let debug_id = format!("remove-{id}");
                file_row(&file.name, file.size, theme).child(
                    ghost_danger_button(
                        SharedString::from(format!("remove-{id}")),
                        icon_label("icons/delete.svg", "Remove"),
                        theme,
                        cx,
                        move |page, cx| {
                            page.status = page.state.remove_file(&id);
                            if page.status.files.is_empty() {
                                page.confirm_clear_files = false;
                            }
                            cx.notify();
                        },
                    )
                    .debug_selector(move || debug_id),
                )
            }))
            .child(div().flex_1())
            .child(
                div()
                    .pt(px(6.))
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child("Drop more files here to share them."),
            )
    }

    fn upload_row(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "upload-strip".into())
            .flex()
            .items_center()
            .min_w(px(0.))
            .min_h(px(68.))
            .gap(px(14.))
            .py(px(14.))
            .child(crate::ui::icon_badge("visuals/folder.svg", 41., theme))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.))
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(15.5))
                            .line_height(px(21.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("Upload folder"),
                    )
                    .child(
                        div()
                            .debug_selector(|| "upload-path".into())
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .text_color(theme.muted_foreground)
                            .child(self.status.upload_dir.clone()),
                    ),
            )
            .child(
                action_button(
                    "share-upload-folder",
                    icon_label("icons/folder-open.svg", "Change"),
                    false,
                    theme,
                    cx,
                    |page, cx| page.change_folder(cx),
                )
                .flex_shrink_0()
                .debug_selector(|| "upload-folder".into()),
            )
    }

    fn browser_section(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let stopped = !self.status.running || self.status.urls.is_empty();
        let active_idx = self.active_url_index();
        let active = if stopped { None } else { self.active_url() };
        let local_only = active.is_some_and(|u| u.ip == "127.0.0.1");
        let multiple_urls = !stopped && self.status.urls.len() > 1;
        let entry_kind = active.map(|u| u.kind.as_str()).unwrap_or("network");
        let entry_title = if stopped {
            "Server stopped".to_owned()
        } else {
            active
                .map(|u| u.adapter.clone())
                .unwrap_or_else(|| "Browser sharing".to_owned())
        };
        let description = if stopped {
            "Browser sharing is not running.".to_owned()
        } else if local_only {
            "Only this computer can connect. Join a network to share with other devices.".to_owned()
        } else {
            active.map(|u| u.url.clone()).unwrap_or_else(|| {
                "Anyone on this network with the link can download shared files.".to_owned()
            })
        };
        let warned = stopped || local_only;
        let retry = stopped && self.error.is_some();
        let start_label = if retry {
            icon_label("icons/refresh.svg", "Retry")
        } else {
            icon_label("visuals/share.svg", "Start")
        };

        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w(px(0.))
            .mt(px(14.))
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(section_heading("Browser sharing", None, theme))
                    .when(multiple_urls, |el| {
                        el.child(
                            div().flex().max_w_full().child(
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
                                            let tip = format!(
                                                "Share link via {} ({})",
                                                item.adapter, item.ip
                                            );
                                            segment(
                                                SharedString::from(format!("share-adapter-{i}")),
                                                selected,
                                                theme,
                                            )
                                            .debug_selector(move || format!("share-adapter-{i}"))
                                            .aria_label(tip.clone())
                                            .tooltip(move |window, cx| {
                                                gpui_component::tooltip::Tooltip::new(tip.clone())
                                                    .build(window, cx)
                                            })
                                            .px(px(10.))
                                            .on_click(cx.listener(move |page, _, _, cx| {
                                                page.selected_url = i;
                                                cx.notify();
                                            }))
                                            .child(icon(adapter_icon(&item.kind), 14., icon_color))
                                            .child(
                                                div()
                                                    .max_w(px(110.))
                                                    .truncate()
                                                    .child(label(item.adapter.clone())),
                                            )
                                        },
                                    )),
                            ),
                        )
                    }),
            )
            .child(
                crate::ui::group_frame(theme)
                    .debug_selector(|| "browser-sharing-panel".into())
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .min_w(px(0.))
                    .px(px(20.))
                    .child(
                        div()
                            .debug_selector(|| "browser-network".into())
                            .flex()
                            .items_center()
                            .min_w(px(0.))
                            .min_h(px(68.))
                            .gap(px(14.))
                            .py(px(14.))
                            .child(crate::ui::icon_badge(adapter_icon(entry_kind), 41., theme))
                            .child(
                                div()
                                    .flex()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex_col()
                                    .gap(px(3.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(15.5))
                                            .line_height(px(21.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .child(entry_title),
                                    )
                                    .child(
                                        div()
                                            .min_w(px(0.))
                                            .truncate()
                                            .text_size(px(13.))
                                            .line_height(px(18.))
                                            .text_color(if warned {
                                                theme.warning
                                            } else {
                                                theme.muted_foreground
                                            })
                                            .when(local_only, |el| {
                                                el.debug_selector(|| "local-only".into())
                                            })
                                            .child(description),
                                    ),
                            )
                            .when_some(active, |el, entry| {
                                let url = entry.url.clone();
                                let copy_url = url.clone();
                                let open_url = url.clone();
                                let copied = self.copied.as_deref() == Some(url.as_str());
                                el.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .flex_shrink_0()
                                        .gap(px(8.))
                                        .child(
                                            if copied {
                                                start_button(
                                                    "copy-url-active",
                                                    icon_label("icons/check.svg", "Copied"),
                                                    theme,
                                                    cx,
                                                    move |page, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(
                                                                copy_url.clone(),
                                                            ),
                                                        );
                                                        page.copied = Some(copy_url.clone());
                                                        cx.notify();
                                                    },
                                                )
                                            } else {
                                                action_button(
                                                    "copy-url-active",
                                                    icon_label("icons/copy.svg", "Copy"),
                                                    true,
                                                    theme,
                                                    cx,
                                                    move |page, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(
                                                                copy_url.clone(),
                                                            ),
                                                        );
                                                        page.copied = Some(copy_url.clone());
                                                        cx.notify();
                                                    },
                                                )
                                            }
                                            .min_w(px(108.))
                                            .debug_selector(|| "copy-url-0".into()),
                                        )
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
                                            .tooltip(|window, cx| {
                                                gpui_component::tooltip::Tooltip::new(
                                                    "Open share page in your browser",
                                                )
                                                .build(window, cx)
                                            })
                                            .debug_selector(|| "open-url".into()),
                                        ),
                                )
                            })
                            .when(stopped, |el| {
                                el.child(
                                    action_button(
                                        "share-start",
                                        start_label,
                                        true,
                                        theme,
                                        cx,
                                        |page, cx| page.start(cx),
                                    )
                                    .flex_shrink_0()
                                    .debug_selector(|| "share-start".into()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .border_t_1()
                            .border_color(theme.border)
                            .child(self.upload_row(theme, cx)),
                    ),
            )
    }

    fn qr_card(&self, side_by_side: bool, theme: &Palette) -> impl IntoElement {
        let running = self.status.running && !self.status.urls.is_empty();
        let entry = running.then(|| &self.status.urls[self.active_url_index()]);
        let local_only = entry.is_some_and(|e| e.ip == "127.0.0.1");

        card(theme)
            .debug_selector(|| "share-hero".into())
            .flex_shrink_0()
            .when(side_by_side, |el| el.w(px(300.)))
            .when(!side_by_side, |el| el.w_full())
            .min_h(px(304.))
            .items_center()
            .justify_center()
            .child(if let Some(cached) = self.qr_cache.as_ref() {
                div()
                    .flex_shrink_0()
                    .rounded(px(crate::ui::CONTROL_RADIUS))
                    .overflow_hidden()
                    .debug_selector(|| "share-qr".into())
                    .child(qr_code(cached.width, cached.colors.clone(), theme))
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .size(px(196.))
                    .p(px(16.))
                    .rounded(px(crate::ui::CONTROL_RADIUS))
                    .bg(theme.muted)
                    .border_1()
                    .border_color(theme.border)
                    .child(icon(
                        if local_only {
                            "icons/wifi.svg"
                        } else {
                            "visuals/share.svg"
                        },
                        30.,
                        theme.muted_foreground,
                    ))
                    .child(
                        div()
                            .text_center()
                            .text_size(px(12.5))
                            .line_height(px(17.))
                            .text_color(theme.muted_foreground)
                            .child(if local_only {
                                "Join a network to scan QR"
                            } else {
                                "Start sharing to show QR"
                            }),
                    )
                    .into_any_element()
            })
    }

    fn pending_uploads(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let pending = &self.status.pending_uploads;
        let heading = if pending.len() == 1 {
            "Incoming upload".to_owned()
        } else {
            format!("Incoming uploads · {}", pending.len())
        };
        div()
            .debug_selector(|| "pending-uploads".into())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w(px(0.))
            .gap(px(4.))
            .rounded(px(crate::ui::GROUP_RADIUS))
            .border_1()
            .border_color(theme.warning.opacity(0.36))
            .bg(theme.warning.opacity(0.08))
            .px(px(14.))
            .py(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_w(px(0.))
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .size(px(34.))
                            .rounded(px(10.))
                            .bg(theme.warning.opacity(0.16))
                            .child(icon("icons/up.svg", 18., theme.warning)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w(px(0.))
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(14.5))
                                    .line_height(px(20.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(heading),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .line_height(px(18.))
                                    .text_color(theme.muted_foreground)
                                    .child(
                                        "Review before saving to the upload folder. Accept to allow this file.",
                                    ),
                            ),
                    ),
            )
            .children(pending.iter().map(|upload| {
                let id_accept = upload.id.clone();
                let id_decline = upload.id.clone();
                file_row(&upload.name, upload.size, theme)
                    .px(px(0.))
                    .pt(px(8.))
                    .pb(px(0.))
                    .child(
                        stop_button(
                            SharedString::from(format!("upload-false-{id_decline}")),
                            icon_label("icons/close.svg", "Decline"),
                            theme,
                            cx,
                            move |page, cx| {
                                page.status = page.state.decide_upload(&id_decline, false);
                                cx.notify();
                            },
                        )
                        .debug_selector(|| "upload-decline".into()),
                    )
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
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .when(!self.confirm_clear_received, |el| {
                                el.child(
                                    ghost_danger_button(
                                        "share-clear-received",
                                        icon_label("icons/delete.svg", "Clear"),
                                        theme,
                                        cx,
                                        |page, cx| {
                                            page.confirm_clear_received = true;
                                            cx.notify();
                                        },
                                    )
                                    .debug_selector(|| "share-clear-received".into()),
                                )
                            })
                            .when(self.confirm_clear_received, |el| {
                                el.child(
                                    action_button(
                                        "cancel-clear-share-received",
                                        "Cancel",
                                        false,
                                        theme,
                                        cx,
                                        |page, cx| {
                                            page.confirm_clear_received = false;
                                            cx.notify();
                                        },
                                    )
                                    .debug_selector(|| "cancel-clear-share-received".into()),
                                )
                                .child(
                                    destructive_button(
                                        "confirm-clear-share-received",
                                        icon_label("icons/delete.svg", "Clear received"),
                                        theme,
                                        cx,
                                        |page, cx| {
                                            page.status = page.state.clear_received();
                                            page.confirm_clear_received = false;
                                            cx.notify();
                                        },
                                    )
                                    .debug_selector(|| "confirm-clear-share-received".into()),
                                )
                            }),
                    ),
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
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new("Open file").build(window, cx)
                    })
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
                    let running = status.running;
                    self.status = status;
                    self.confirm_clear_files = false;
                    if running {
                        self.error = None;
                    }
                }
                Err(err) => self.error = Some(err.into()),
            }
        }
        cx.notify();
    }
}

fn share_pile() -> gpui::Div {
    div()
        .flex()
        .items_end()
        .flex_shrink_0()
        .mb(px(6.))
        .child(
            div()
                .relative()
                .left(px(6.))
                .child(gpui::img("visuals/type-pdf.svg").size(px(68.))),
        )
        .child(
            div()
                .relative()
                .top(px(-8.))
                .ml(px(-16.))
                .mr(px(-16.))
                .child(gpui::img("visuals/type-image.svg").size(px(82.))),
        )
        .child(
            div()
                .relative()
                .right(px(6.))
                .child(gpui::img("visuals/type-zip.svg").size(px(72.))),
        )
}

fn file_row(name: &str, size: u64, theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .min_w_0()
        .gap(px(8.))
        .min_h(px(36.))
        .px(px(8.))
        .py(px(6.))
        .border_t_1()
        .border_color(theme.border)
        .hover(|style| style.bg(theme.surface_hover.opacity(0.45)))
        .child(crate::ui::file_art(name, "icons/file.svg", 35., theme))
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
                        .text_size(px(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(name.to_string()),
                )
                .child(muted(format_bytes(size), 12., theme)),
        )
}

impl Render for SharePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_qr_cache();
        let theme = palette();
        let tall = window.viewport_size().height >= px(640.);
        let side_by_side = crate::shell::workspace_width(window, cx) >= px(720.);

        page_frame("share-scroll", theme)
            .size_full()
            .bg(theme.background)
            .p(px(16.))
            .pt(px(0.))
            .px(crate::ui::page_inset(window, cx))
            .gap(px(16.))
            .when(tall, |el| {
                el.child(crate::ui::page_header_row("Share", "", div(), theme))
            })
            .when_some(self.error.clone(), |el, error| {
                el.child(crate::ui::error_line(error, theme))
            })
            .when(!self.status.pending_uploads.is_empty(), |el| {
                el.child(self.pending_uploads(theme, cx))
            })
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .min_w(px(0.))
                    .gap(px(16.))
                    .when(side_by_side, |el| el.flex_row().items_stretch())
                    .when(!side_by_side, |el| el.flex_col())
                    .child(self.files_card(theme, cx))
                    .child(self.qr_card(side_by_side, theme)),
            )
            .child(self.browser_section(theme, cx))
            .when(!self.status.received_files.is_empty(), |el| {
                el.child(self.received_files(theme, cx))
            })
            .map(|frame| crate::ui::with_scrollbar(frame, window, cx))
    }
}

fn qr_code(width: usize, colors: Vec<qrcode::Color>, theme: &Palette) -> impl IntoElement {
    // Leave a quiet margin on every side for scanners while blending cleanly
    // with both light and dark card surfaces.
    const MARGIN: usize = 3;
    let target = 216.0f32;
    let module = (target / (width + 2 * MARGIN) as f32).floor().max(2.0);
    let side = px((width + 2 * MARGIN) as f32 * module);
    let module_color = theme.foreground;
    gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for (i, color) in colors.iter().enumerate() {
                if *color == qrcode::Color::Dark {
                    let origin = bounds.origin
                        + gpui::point(
                            px((MARGIN + i % width) as f32 * module),
                            px((MARGIN + i / width) as f32 * module),
                        );
                    window.paint_quad(gpui::fill(
                        gpui::Bounds::new(origin, gpui::size(px(module), px(module))),
                        module_color,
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

        page.update(&mut cx, |page, cx| {
            page.status.upload_dir = r"C:\Downloads\Long folder name".repeat(10);
            cx.notify();
        });

        // Idle state at narrow (592x460), compact (760x520) and full (1180x760) bounds.
        for (width, height) in [(592., 460.), (760., 520.), (1180., 760.)] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            cx.update(|window, cx| window.draw(cx).clear(cx));

            assert!(cx.debug_bounds("share-start").is_some());
            assert!(cx.debug_bounds("share-stop").is_none());
            assert!(cx.debug_bounds("upload-switch").is_none());
            assert!(cx.debug_bounds("upload-path-pill").is_none());
            assert!(cx.debug_bounds("pending-uploads").is_none());
            assert!(cx.debug_bounds("local-only").is_none());

            let dropzone = cx.debug_bounds("share-dropzone").unwrap();
            let hero = cx.debug_bounds("share-hero").unwrap();
            let choose = cx.debug_bounds("choose-files").unwrap();
            let panel = cx.debug_bounds("browser-sharing-panel").unwrap();
            let network = cx.debug_bounds("browser-network").unwrap();
            let strip = cx.debug_bounds("upload-strip").unwrap();
            let path = cx.debug_bounds("upload-path").unwrap();
            let folder = cx.debug_bounds("upload-folder").unwrap();

            if width >= 720. {
                assert!(
                    dropzone.right() < hero.left(),
                    "QR card sits beside drop hero with spacing at {width}x{height}"
                );
                assert_eq!(dropzone.top(), hero.top());
            } else {
                assert!(
                    dropzone.bottom() < hero.top(),
                    "QR card stacks below drop hero on narrow viewport at {width}x{height}"
                );
            }
            assert!(
                hero.bottom() <= panel.top() && dropzone.bottom() <= panel.top(),
                "top cards above Browser sharing panel at {width}x{height}"
            );
            assert!(
                network.bottom() <= strip.top(),
                "network row above upload folder row at {width}x{height}"
            );
            assert!(
                network.top() >= panel.top() && network.bottom() <= panel.bottom(),
                "network row inside panel at {width}x{height}"
            );
            assert!(
                strip.top() >= panel.top() && strip.bottom() <= panel.bottom(),
                "upload row inside panel at {width}x{height}"
            );
            assert!(
                path.right() <= folder.left(),
                "upload path truncates before Change at {width}x{height}"
            );
            assert!(
                path.left() >= panel.left() && path.right() <= panel.right(),
                "upload path inside panel at {width}x{height}"
            );
            assert!(
                folder.left() >= strip.left() && folder.right() <= strip.right(),
                "Change button inside upload row at {width}x{height}"
            );
            assert!(
                folder.top() >= strip.top() && folder.bottom() <= strip.bottom(),
                "Change button vertically inside upload row at {width}x{height}"
            );
            assert!(
                choose.top() >= dropzone.top() && choose.bottom() <= dropzone.bottom(),
                "Add files button inside drop hero at {width}x{height}"
            );
            assert!(
                panel.right() <= px(width - 16.) && hero.right() <= px(width - 16.),
                "panel and QR card fit within {width}x{height}"
            );
            assert!(
                folder.right() <= px(width - 16.),
                "Change button not clipped at {width}x{height}"
            );
            let start = cx.debug_bounds("share-start").unwrap();
            assert!(
                start.left() >= network.left() && start.right() <= network.right(),
                "Start button inside network row at {width}x{height}"
            );
            assert!(
                dropzone.bottom() <= px(height),
                "drop hero fits within {width}x{height}"
            );
        }

        // Drop a directory (rejected without mutating backend state) to verify
        // the drop target is wired up and surfaces a clear error.
        let choose = cx.debug_bounds("choose-files").unwrap();
        let dropped = tempfile::tempdir().unwrap();
        let paths = ExternalPaths([dropped.path().to_path_buf()].into_iter().collect());
        cx.simulate_event(gpui::FileDropEvent::Entered {
            position: choose.center(),
            paths,
        });
        cx.simulate_event(gpui::FileDropEvent::Pending {
            position: choose.center(),
        });
        cx.simulate_event(gpui::FileDropEvent::Submit {
            position: choose.center(),
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(
            page.read_with(&cx, |page, _| page.error.clone()).as_deref(),
            Some("Choose individual files to share.")
        );
        assert_eq!(page.read_with(&cx, |page, _| page.status.files.len()), 0);

        // Server running with 0 files already displays the QR code right beside the dropzone.
        let long_name = "very_long_unspaced_filename_for_truncation_test_".repeat(4) + ".zip";
        let url_wifi = "http://192.168.100.150:65535/s/abcdefghijklmnopqrstuvwx";
        let url_eth = "http://10.0.0.42:65535/s/abcdefghijklmnopqrstuvwx";
        let url_local = "http://127.0.0.1:8787/s/local";
        page.update(&mut cx, |page, cx| {
            page.error = None;
            page.status.running = true;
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
            cx.notify();
        });
        cx.simulate_resize(gpui::size(px(1180.), px(760.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let empty_dropzone = cx.debug_bounds("share-dropzone").unwrap();
        let empty_qr = cx.debug_bounds("share-qr").unwrap();
        assert!(empty_dropzone.right() < empty_qr.left());

        // Active state: files render inside the same left card beside the QR card.
        page.update(&mut cx, |page, cx| {
            page.status.files = vec![ShareFile {
                id: "share-1".into(),
                name: long_name.clone(),
                path: "archive.zip".into(),
                size: 4096,
            }];
            cx.notify();
        });
        assert_eq!(
            page.read_with(&cx, |page, _| page.pending_upload_count()),
            0
        );

        // Active layout across full (1180x760), compact (760x520) and narrow
        // (592x460) bounds while no upload is waiting.
        for (width, height) in [(1180., 760.), (760., 520.), (592., 460.)] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            cx.update(|window, cx| window.draw(cx).clear(cx));

            assert!(cx.debug_bounds("share-dropzone").is_none());
            assert!(cx.debug_bounds("choose-files").is_none());
            assert!(cx.debug_bounds("share-start").is_none());
            assert!(cx.debug_bounds("share-stop").is_none());
            assert!(cx.debug_bounds("upload-switch").is_none());
            assert!(cx.debug_bounds("upload-path-pill").is_none());

            let files_card = cx.debug_bounds("share-files").unwrap();
            let hero = cx.debug_bounds("share-hero").unwrap();
            let qr = cx.debug_bounds("share-qr").unwrap();
            let copy = cx.debug_bounds("copy-url-0").unwrap();
            let open = cx.debug_bounds("open-url").unwrap();
            let panel = cx.debug_bounds("browser-sharing-panel").unwrap();
            let network = cx.debug_bounds("browser-network").unwrap();
            let strip = cx.debug_bounds("upload-strip").unwrap();
            let path = cx.debug_bounds("upload-path").unwrap();
            let folder = cx.debug_bounds("upload-folder").unwrap();

            assert!(
                qr.size.width >= px(100.) && qr.size.width == qr.size.height,
                "{qr:?}"
            );
            assert!(
                hero.contains(&qr.center()),
                "QR stays inside QR card at {width}x{height}"
            );
            if width >= 720. {
                assert!(
                    files_card.right() < hero.left(),
                    "shared files card stays left of QR card at {width}x{height}"
                );
                assert_eq!(files_card.top(), hero.top());
            } else {
                assert!(
                    files_card.bottom() < hero.top(),
                    "shared files card stacks above QR card on narrow viewport at {width}x{height}"
                );
            }
            assert!(
                copy.right() <= open.left() && open.right() <= network.right(),
                "Copy and Open fit inside network row at {width}x{height}"
            );
            assert!(
                !hero.contains(&copy.center()) && !hero.contains(&open.center()),
                "QR card shows only the QR code without extra options at {width}x{height}"
            );
            assert!(
                files_card.bottom() <= panel.top() && hero.bottom() <= panel.top(),
                "shared files and QR card stay above Browser sharing panel at {width}x{height}"
            );
            assert!(
                panel.top() <= network.top() && network.bottom() <= strip.top(),
                "network row above upload folder row at {width}x{height}"
            );
            assert!(
                path.right() <= folder.left(),
                "upload path beside Change at {width}x{height}"
            );
            assert!(
                panel.right() <= px(width - 16.)
                    && folder.right() <= px(width - 16.)
                    && hero.right() <= px(width - 16.),
                "no right-edge clipping at {width}x{height}"
            );
        }

        // Switch adapter pill and verify QR + clipboard copy follow the active adapter.
        cx.simulate_resize(gpui::size(px(1180.), px(760.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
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

        // Pending uploads render as a prominent approval card at the top of the
        // page with Accept/Decline actions that fit at narrow width.
        page.update(&mut cx, |page, cx| {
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
        assert_eq!(
            page.read_with(&cx, |page, _| page.pending_upload_count()),
            1
        );
        cx.simulate_resize(gpui::size(px(592.), px(460.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let pending = cx.debug_bounds("pending-uploads").unwrap();
        let decline = cx.debug_bounds("upload-decline").unwrap();
        let accept = cx.debug_bounds("upload-accept").unwrap();
        let files_card = cx.debug_bounds("share-files").unwrap();
        assert!(
            pending.bottom() <= files_card.top(),
            "pending upload card sits above shared files"
        );
        assert!(
            pending.top() <= px(16.),
            "pending upload card at the top of the page"
        );
        assert!(
            decline.left() >= pending.left()
                && decline.right() <= accept.left()
                && accept.right() <= pending.right(),
            "upload approval actions fit inside the card"
        );
        assert!(
            decline.top() >= pending.top()
                && decline.bottom() <= pending.bottom()
                && accept.top() >= pending.top()
                && accept.bottom() <= pending.bottom(),
            "upload approval actions vertically inside the card"
        );
        assert!(
            accept.right() <= px(576.),
            "accept action stays within narrow viewport"
        );

        // Scroll down to verify received files render below shared files without clipping.
        let add = cx.debug_bounds("share-add-files").unwrap();
        assert!(add.right() <= px(576.), "add files fits narrow viewport");
        cx.simulate_event(gpui::ScrollEvent {
            position: accept.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-1200.))),
            ..Default::default()
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let received_open = cx.debug_bounds("received-open").unwrap();
        assert!(
            received_open.right() <= px(576.),
            "received file action stays within narrow viewport"
        );

        // Switch to wide viewport and click the loopback adapter pill to verify QR hiding and local-only sync.
        cx.simulate_resize(gpui::size(px(1180.), px(760.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let loopback_pill = cx.debug_bounds("share-adapter-2").unwrap();
        cx.simulate_click(loopback_pill.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(page.read_with(&cx, |page, _| page.selected_url), 2);
        assert!(cx.debug_bounds("share-qr").is_none());
        assert!(cx.debug_bounds("local-only").is_some());
        assert!(page.read_with(&cx, |page, _| page.qr_cache.is_none()));
    }

    #[gpui::test]
    async fn destructive_clear_actions_require_confirmation(cx: &mut TestAppContext) {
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
        cx.simulate_resize(gpui::size(px(1100.), px(1000.)));
        let file = || ShareFile {
            id: "share-a".into(),
            name: "archive.zip".into(),
            path: "archive.zip".into(),
            size: 4096,
        };
        let received = || ReceivedShareFile {
            id: "received-a".into(),
            name: "received.zip".into(),
            path: "received.zip".into(),
            size: 8192,
            received_at: 0,
        };
        page.update(&mut cx, |page, cx| {
            page.status.files = vec![file()];
            page.status.received_files = vec![received()];
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        // Clearing shared files arms an inline confirmation; Cancel keeps the files.
        let clear = cx.debug_bounds("share-clear-files").unwrap();
        cx.simulate_click(clear.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("share-clear-files").is_none());
        assert!(cx.debug_bounds("confirm-clear-share-files").is_some());
        assert!(page.read_with(&cx, |page, _| {
            page.confirm_clear_files && page.status.files.len() == 1
        }));
        let cancel = cx.debug_bounds("cancel-clear-share-files").unwrap();
        cx.simulate_click(cancel.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("confirm-clear-share-files").is_none());
        assert!(cx.debug_bounds("share-clear-files").is_some());
        assert!(page.read_with(&cx, |page, _| {
            !page.confirm_clear_files && page.status.files.len() == 1
        }));

        // Removing a file while confirmation is armed resets the pending action.
        let clear = cx.debug_bounds("share-clear-files").unwrap();
        cx.simulate_click(clear.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let remove = cx.debug_bounds("remove-share-a").unwrap();
        cx.simulate_click(remove.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(page.read_with(&cx, |page, _| {
            !page.confirm_clear_files && page.status.files.is_empty()
        }));
        assert!(cx.debug_bounds("confirm-clear-share-files").is_none());

        // Confirming clears shared files; received files keep their own confirmation.
        page.update(&mut cx, |page, cx| {
            page.status.files = vec![file()];
            page.status.received_files = vec![received()];
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let clear = cx.debug_bounds("share-clear-files").unwrap();
        cx.simulate_click(clear.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let confirm = cx.debug_bounds("confirm-clear-share-files").unwrap();
        cx.simulate_click(confirm.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(page.read_with(&cx, |page, _| {
            !page.confirm_clear_files && page.status.files.is_empty()
        }));
        assert!(cx.debug_bounds("confirm-clear-share-files").is_none());

        page.update(&mut cx, |page, cx| {
            page.status.received_files = vec![received()];
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let clear = cx.debug_bounds("share-clear-received").unwrap();
        cx.simulate_click(clear.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("confirm-clear-share-received").is_some());
        assert!(page.read_with(&cx, |page, _| {
            page.confirm_clear_received && page.status.received_files.len() == 1
        }));
        let cancel = cx.debug_bounds("cancel-clear-share-received").unwrap();
        cx.simulate_click(cancel.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(page.read_with(&cx, |page, _| {
            !page.confirm_clear_received && page.status.received_files.len() == 1
        }));
        assert!(cx.debug_bounds("share-clear-received").is_some());

        let clear = cx.debug_bounds("share-clear-received").unwrap();
        cx.simulate_click(clear.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let confirm = cx.debug_bounds("confirm-clear-share-received").unwrap();
        cx.simulate_click(confirm.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(page.read_with(&cx, |page, _| {
            !page.confirm_clear_received && page.status.received_files.is_empty()
        }));
        assert!(cx.debug_bounds("confirm-clear-share-received").is_none());
    }

    #[gpui::test]
    async fn qr_code_adapts_to_dark_mode_without_white_backdrop(cx: &mut TestAppContext) {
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
        let previous = crate::theme::dark_mode();
        cx.update(|_, cx| crate::theme::set_dark_mode(true, cx));
        page.update(&mut cx, |page, cx| {
            page.status.running = true;
            page.status.urls = vec![ShareUrl {
                adapter: "Wi-Fi".into(),
                ip: "192.168.1.25".into(),
                kind: "wifi".into(),
                url: "http://192.168.1.25:8787/s/darkmodeqrtesttoken1234".into(),
            }];
            cx.notify();
        });
        cx.simulate_resize(gpui::size(px(1180.), px(760.)));
        let (scale, quads) = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            (window.scale_factor(), window.painted_quads())
        });
        let qr = cx.debug_bounds("share-qr").unwrap();
        let qr_quads: Vec<_> = quads
            .iter()
            .filter(|q| {
                let left = q.bounds.left().0 / scale;
                let top = q.bounds.top().0 / scale;
                let right = q.bounds.right().0 / scale;
                let bottom = q.bounds.bottom().0 / scale;
                left >= f32::from(qr.left()) - 0.5
                    && top >= f32::from(qr.top()) - 0.5
                    && right <= f32::from(qr.right()) + 0.5
                    && bottom <= f32::from(qr.bottom()) + 0.5
            })
            .collect();
        let dark_fg: gpui::Background = crate::theme::Palette::dark().foreground.into();
        let white: gpui::Background = gpui::white().into();
        assert!(
            qr_quads.iter().any(|q| q.background == dark_fg),
            "dark-mode QR modules should use dark theme foreground"
        );
        assert!(
            qr_quads.iter().all(|q| q.background != white),
            "dark-mode QR should not paint a white backdrop"
        );
        cx.update(|_, cx| crate::theme::set_dark_mode(previous, cx));
    }
}
