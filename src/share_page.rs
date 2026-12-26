//! Browser sharing, upload approvals and files on the local network.

use gpui::{
    ClipboardItem, Context, ExternalPaths, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use siphon_core::platform;
use siphon_core::share::{ShareState, ShareStatus};

use crate::theme::{Palette, palette};
use crate::ui::{
    action_button, format_bytes, ghost_danger_button, icon_label, muted, page_frame, row_icon,
    section_heading, start_button, stop_button, subscribe_events, toggle,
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
    busy: bool,
    copied: Option<String>,
    error: Option<SharedString>,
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
                cx.notify();
            },
        );
        Self {
            state,
            status,
            qr_cache: None,
            busy: false,
            copied: None,
            error: None,
        }
    }

    pub fn running(&self) -> bool {
        self.status.running
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.copied = None;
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
            .status
            .urls
            .first()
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
        let local_only = self
            .status
            .urls
            .first()
            .is_some_and(|u| u.ip == "127.0.0.1");

        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Browser sharing"),
                            )
                            .when(running, |el| {
                                el.child(crate::ui::status_text(
                                    if local_only { "Local only" } else { "Running" },
                                    if local_only {
                                        theme.warning
                                    } else {
                                        theme.success
                                    },
                                ))
                            })
                            .when(running || downloads > 0 || uploads > 0, |el| {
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
                            }),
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
                                "Anyone with the link can download the files you share."
                            } else if self.status.files.is_empty() {
                                "Start the server to share files with any browser on your local network."
                            } else {
                                "Starting the server lets anyone on your network with the link download these files."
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

    fn links(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_shrink_0()
            .items_start()
            .gap(px(16.))
            .when_some(self.qr_cache.as_ref(), |el, cached| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .debug_selector(|| "share-qr".into())
                        .child(qr_code(cached.width, cached.colors.clone())),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .gap(px(16.))
                    .children(self.status.urls.iter().enumerate().map(|(index, entry)| {
                        let url = entry.url.clone();
                        let open = url.clone();
                        let copied = self.copied.as_ref() == Some(&url);
                        let show_adapter = self.status.urls.len() > 1;
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .when(show_adapter, |el| {
                                el.child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(theme.muted_foreground)
                                        .child(entry.adapter.clone()),
                                )
                            })
                            .child(div().truncate().text_size(px(13.)).child(entry.url.clone()))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(if copied {
                                        start_button(
                                            ("copy-url", index),
                                            icon_label("icons/check.svg", "Copied"),
                                            theme,
                                            cx,
                                            move |page, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    url.clone(),
                                                ));
                                                page.copied = Some(url.clone());
                                                cx.notify();
                                            },
                                        )
                                        .min_w(px(96.))
                                        .debug_selector(move || format!("copy-url-{index}"))
                                    } else {
                                        action_button(
                                            ("copy-url", index),
                                            icon_label("icons/copy.svg", "Copy"),
                                            false,
                                            theme,
                                            cx,
                                            move |page, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    url.clone(),
                                                ));
                                                page.copied = Some(url.clone());
                                                cx.notify();
                                            },
                                        )
                                        .min_w(px(96.))
                                        .debug_selector(move || format!("copy-url-{index}"))
                                    })
                                    .child(action_button(
                                        ("open-url", index),
                                        "Open",
                                        false,
                                        theme,
                                        cx,
                                        move |page, cx| {
                                            cx.open_url(&open);
                                            page.error = None;
                                            cx.notify();
                                        },
                                    )),
                            )
                    })),
            )
    }

    fn toggle_upload(&mut self, cx: &mut Context<Self>) {
        self.status = self.state.set_allow_upload(!self.status.allow_upload);
        cx.notify();
    }

    fn upload_controls(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let enabled = self.status.allow_upload;
        div()
            .flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .id("share-allow-upload-row")
                    .role(gpui::Role::Switch)
                    .aria_label("Allow uploads")
                    .aria_toggled(enabled.into())
                    .aria_description(if enabled {
                        "Each upload needs your approval."
                    } else {
                        "Uploads are off."
                    })
                    .tab_index(0)
                    .focus_visible(|style| style.border_1().border_color(theme.ring))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_h(px(32.))
                    .rounded(px(16.))
                    .on_click(cx.listener(|page, _, _, cx| page.toggle_upload(cx)))
                    .child(
                        div()
                            .id("share-allow-upload-wrap")
                            .debug_selector(|| "upload-switch".into())
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(toggle(
                                "share-allow-upload".into(),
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
                            .child(div().font_weight(FontWeight::MEDIUM).child("Allow uploads"))
                            .child(muted(
                                if enabled {
                                    "Each upload needs your approval."
                                } else {
                                    "Uploads are off."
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
                        .flex()
                        .flex_1()
                        .min_w(px(252.))
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .child(self.status.upload_dir.clone()),
                        )
                        .child(
                            action_button(
                                "share-upload-folder",
                                icon_label("icons/folder-open.svg", "Change folder"),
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
            .gap(px(8.))
            .when(files.is_empty(), |el| {
                el.flex_grow(1.0).child(
                    crate::ui::empty_state(
                        "Drop files here",
                        if self.status.running {
                            "Anyone with the link can download files you add."
                        } else {
                            "Files stay private until you start the server."
                        },
                        theme,
                    )
                    .py(px(12.))
                    .min_h(px(120.))
                    .child(
                        action_button(
                            "share-dropzone-add",
                            "Choose files",
                            true,
                            theme,
                            cx,
                            Self::add_files,
                        )
                        .debug_selector(|| "choose-files".into()),
                    ),
                )
            })
            .when(!files.is_empty(), |el| {
                el.child(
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
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(8.))
            .child(
                div()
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
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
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
                file_row(&file.name, file.size, theme).child(action_button(
                    SharedString::from(format!("received-{}", file.id)),
                    "Open",
                    false,
                    theme,
                    cx,
                    move |page, cx| {
                        page.error = platform::open_path(&path).err().map(Into::into);
                        cx.notify();
                    },
                ))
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
        .gap(px(8.))
        .py(px(4.))
        .rounded(px(8.))
        .hover(|style| style.bg(theme.surface_hover.opacity(0.35)))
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
                el.child(self.links(theme, cx))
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
    use siphon_core::share::{PendingShareUpload, ShareFile, ShareUrl};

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
        cx.simulate_resize(gpui::size(px(744.), px(460.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let start = cx.debug_bounds("share-start").unwrap();
        let toggle = cx.debug_bounds("upload-switch").unwrap();
        let choose = cx.debug_bounds("choose-files").unwrap();
        assert!(start.bottom() <= toggle.top() && toggle.bottom() <= choose.top());
        assert!(start.right() <= px(728.) && choose.bottom() <= px(460.));
        for enabled in [false, true] {
            page.update(&mut cx, |page, cx| {
                page.status.allow_upload = enabled;
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(cx.debug_bounds("upload-folder").is_some(), enabled);
        }

        // Drop a directory (rejected without mutating backend state) to verify
        // the drop target is wired up and surfaces a clear error.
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

        page.update(&mut cx, |page, cx| {
            page.error = None;
            page.status.files = vec![ShareFile {
                id: "share-1".into(),
                name: "archive.zip".into(),
                path: "archive.zip".into(),
                size: 4096,
            }];
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("share-add-files").is_some());
        assert!(cx.debug_bounds("choose-files").is_none());

        let url = "http://192.168.100.150:65535/s/abcdefghijklmnopqrstuvwx";
        page.update(&mut cx, |page, cx| {
            page.status.running = true;
            page.status.upload_dir = r"C:\Downloads\Long folder name".repeat(10);
            page.status.urls = vec![ShareUrl {
                adapter: "Wi-Fi".into(),
                ip: "192.168.100.150".into(),
                kind: "wifi".into(),
                url: url.into(),
            }];
            page.status.pending_uploads.push(PendingShareUpload {
                id: "pending".into(),
                name: "archive.zip".into(),
                size: 4096,
                requested_at: 0,
            });
            cx.notify();
        });
        for (width, height) in [(1280., 780.), (744., 460.), (592., 360.)] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let stop = cx.debug_bounds("share-stop").unwrap();
            let qr = cx.debug_bounds("share-qr").unwrap();
            let copy = cx.debug_bounds("copy-url-0").unwrap();
            let folder = cx.debug_bounds("upload-folder").unwrap();
            assert!(
                qr.size.width >= px(100.) && qr.size.width == qr.size.height,
                "{qr:?}"
            );
            assert!(qr.left() == px(16.) && qr.right() < copy.left());
            assert!(stop.bottom() < qr.top() && qr.bottom() < folder.top());
            assert!(copy.bottom() < folder.top() && folder.bottom() <= px(height));
            assert!(stop.right() <= px(width - 16.) && folder.right() <= px(width - 16.));
        }
        let copy = cx.debug_bounds("copy-url-0").unwrap();
        cx.simulate_click(copy.center(), Default::default());
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some(url)
        );
        assert_eq!(
            page.read_with(&cx, |page, _| page.copied.clone()),
            Some(url.to_string())
        );
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let copied = cx.debug_bounds("copy-url-0").unwrap();
        assert_eq!(copied, copy);

        cx.simulate_event(gpui::ScrollEvent {
            position: copy.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-1000.))),
            ..Default::default()
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let accept = cx.debug_bounds("upload-accept").unwrap();
        let add = cx.debug_bounds("share-add-files").unwrap();
        assert!(accept.top() >= px(0.) && accept.bottom() < add.top());
        assert!(
            add.bottom() <= px(360.) && add.right() <= px(576.),
            "{add:?}"
        );

        page.update(&mut cx, |page, cx| {
            page.status.urls[0].ip = "127.0.0.1".into();
            page.status.urls[0].url = "http://127.0.0.1:8787/s/local".into();
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("share-qr").is_none());
        assert!(cx.debug_bounds("local-only").is_some());
        assert!(page.read_with(&cx, |page, _| page.qr_cache.is_none()));
    }
}
