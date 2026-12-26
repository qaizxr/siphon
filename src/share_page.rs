//! Share page: LAN browser share with sidebar server controls, QR code,
//! browser upload settings, and main shared-files workspace.

use gpui::{
    ClipboardItem, Context, ExternalPaths, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px, svg,
};
use siphon_core::platform;
use siphon_core::share::{ShareState, ShareStatus};

use crate::theme::{Palette, palette};
use crate::ui::{
    action_button, format_bytes, ghost_danger_button, icon_label, item_list, muted, page_frame,
    page_header, row_icon, start_button, stop_button, subscribe_events, toggle,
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

    fn sidebar(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.status.running;
        let allow_upload = self.status.allow_upload;
        let urls = &self.status.urls;
        let local_only = urls.first().is_some_and(|u| u.ip == "127.0.0.1");
        let downloads = self.status.download_count;
        let uploads = self.status.upload_count;
        let qr = self.qr_cache.as_ref().filter(|_| running).map(|cached| {
            div()
                .flex()
                .items_center()
                .justify_center()
                .w_full()
                .bg(gpui::white())
                .p(px(10.))
                .child(qr_code(cached.width, cached.colors.clone()))
        });

        crate::ui::sidebar_shell(theme)
            .child(
                div()
                    .id("share-sidebar-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .p(px(12.))
                            .border_b_1()
                            .border_color(theme.border)
                            .child(crate::ui::sidebar_heading("Browser sharing", theme).pb(px(0.)))
                            .children(qr)
                            .when(running && local_only, |el| {
                                el.child(muted(
                                    "Only this computer can connect. Join a network to share with other devices.".into(),
                                    12.,
                                    theme,
                                ))
                            })
                            .child(if running {
                                stop_button(
                                    "share-stop",
                                    icon_label("icons/stop-circle.svg", "Stop server"),
                                    theme,
                                    cx,
                                    |page, cx| page.stop(cx),
                                )
                                .w_full()
                                .h(px(32.))
                                .into_any_element()
                            } else {
                                action_button(
                                    "share-start",
                                    icon_label(
                                        "icons/resume.svg",
                                        if self.busy {
                                            "Starting…"
                                        } else {
                                            "Start server"
                                        },
                                    ),
                                    !self.status.files.is_empty(),
                                    theme,
                                    cx,
                                    |page, cx| page.start(cx),
                                )
                                .w_full()
                                .h(px(32.))
                                .into_any_element()
                            })
                            .when(running && !urls.is_empty(), |el| {
                                el.children(urls.iter().enumerate().map(|(index, entry)| {
                                    let url = entry.url.clone();
                                    let open = url.clone();
                                    let copied = self.copied.as_ref() == Some(&url);
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(6.))
                                        .when(index > 0, |el| {
                                            el.pt(px(8.)).border_t_1().border_color(theme.border)
                                        })
                                        .when(urls.len() > 1, |el| {
                                            el.child(muted(entry.adapter.clone(), 11., theme))
                                        })
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .h(px(28.))
                                                .px(px(8.))
                                                .rounded(px(4.))
                                                .bg(theme.background)
                                                .border_1()
                                                .border_color(theme.border)
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_size(px(11.))
                                                        .text_color(theme.foreground)
                                                        .child(entry.url.clone()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(6.))
                                                .child(if copied {
                                                    start_button(
                                                        ("copy-url", index),
                                                        icon_label("icons/check.svg", "Copied"),
                                                        theme,
                                                        cx,
                                                        move |page, cx| {
                                                            cx.write_to_clipboard(
                                                                ClipboardItem::new_string(
                                                                    url.clone(),
                                                                ),
                                                            );
                                                            page.copied = Some(url.clone());
                                                            cx.notify();
                                                        },
                                                    )
                                                    .flex_1()
                                                    .into_any_element()
                                                } else {
                                                    action_button(
                                                        ("copy-url", index),
                                                        icon_label("icons/copy.svg", "Copy"),
                                                        false,
                                                        theme,
                                                        cx,
                                                        move |page, cx| {
                                                            cx.write_to_clipboard(
                                                                ClipboardItem::new_string(
                                                                    url.clone(),
                                                                ),
                                                            );
                                                            page.copied = Some(url.clone());
                                                            cx.notify();
                                                        },
                                                    )
                                                    .flex_1()
                                                    .into_any_element()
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
                                }))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .p(px(12.))
                            .child(
                                div()
                                    .id("share-allow-upload-row")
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
                                        page.status =
                                            page.state.set_allow_upload(!page.status.allow_upload);
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child("Allow uploads"),
                                    )
                                    .child(
                                        div()
                                            .id("share-allow-upload-wrap")
                                            .on_click(|_, _, cx| cx.stop_propagation())
                                            .child(toggle(
                                                "share-allow-upload".into(),
                                                allow_upload,
                                                theme,
                                                cx,
                                                |page, cx| {
                                                    page.status = page.state.set_allow_upload(
                                                        !page.status.allow_upload,
                                                    );
                                                    cx.notify();
                                                },
                                            )),
                                    ),
                            )
                            .when(allow_upload, |el| {
                                el.child(
                                    div()
                                        .id("share-upload-folder")
                                        .cursor_pointer()
                                        .role(gpui::Role::Button)
                                        .aria_label("Upload folder")
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .w_full()
                                        .h(px(30.))
                                        .px(px(8.))
                                        .rounded(px(6.))
                                        .bg(theme.card)
                                        .border_1()
                                        .border_color(theme.control_border)
                                        .text_size(px(12.))
                                        .text_color(theme.foreground)
                                        .hover(|style| style.bg(theme.surface_hover))
                                        .active(|style| style.bg(theme.accent))
                                        .on_click(cx.listener(|page, _, _, cx| {
                                            page.change_folder(cx);
                                        }))
                                        .child(
                                            svg()
                                                .path("icons/folder-open.svg")
                                                .size(px(14.))
                                                .flex_shrink_0()
                                                .text_color(theme.muted_foreground),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .child(self.status.upload_dir.clone()),
                                        ),
                                )
                            }),
                    ),
            )
            .when(running || downloads > 0 || uploads > 0, |el| {
                el.child(
                    crate::ui::sidebar_footer(theme)
                        .justify_between()
                        .text_size(px(12.))
                        .text_color(theme.muted_foreground)
                        .child(format!("{downloads} {}", if downloads == 1 { "download" } else { "downloads" }))
                        .child(format!("{uploads} {}", if uploads == 1 { "upload" } else { "uploads" })),
                )
            })
    }

    fn files_section(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let files = &self.status.files;
        let total_size: u64 = files.iter().map(|f| f.size).sum();

        let actions = (!files.is_empty()).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .pr(px(4.))
                        .text_size(px(12.))
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "{} {} · {}",
                            files.len(),
                            if files.len() == 1 { "file" } else { "files" },
                            format_bytes(total_size)
                        )),
                )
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
                .child(action_button(
                    "share-add-files",
                    icon_label("icons/file.svg", "Add files"),
                    self.status.running,
                    theme,
                    cx,
                    |page, cx| page.add_files(cx),
                ))
                .into_any_element()
        });

        div()
            .flex()
            .flex_col()
            .flex_1()
            .gap(px(16.))
            .child(page_header(
                "Shared files",
                Some(if !self.status.running && !files.is_empty() {
                    "Start the server to make these files available."
                } else {
                    "Share with any browser on your local network."
                }),
                actions,
                theme,
            ))
            .child(
                div()
                    .id("share-files")
                    .when(files.is_empty(), |el| el.flex_1().flex().flex_col())
                    .when(!files.is_empty(), |el| {
                        el.border_b_1().border_color(theme.border).overflow_hidden()
                    })
                    .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(palette().sidebar_accent))
                    .on_drop(cx.listener(|page, paths: &ExternalPaths, _, cx| {
                        let paths = paths
                            .paths()
                            .iter()
                            .filter(|p| p.is_file())
                            .map(|p| p.to_string_lossy().into_owned())
                            .collect::<Vec<_>>();
                        if paths.is_empty() {
                            page.error = Some("Choose individual files to share.".into());
                        } else {
                            match page.state.add_files(paths) {
                                Ok(status) => {
                                    page.status = status;
                                    page.error = None;
                                }
                                Err(err) => page.error = Some(err.into()),
                            }
                        }
                        cx.notify();
                    }))
                    .when(files.is_empty(), |el| {
                        let hint = if self.status.running {
                            "Anyone with the link can download files you add."
                        } else {
                            "Start the server when you're ready to share."
                        };
                        el.child(
                            crate::ui::empty_state("Drop files here", hint, theme).child(
                                div().pt(px(6.)).child(action_button(
                                    "share-dropzone-add",
                                    "Choose files",
                                    true,
                                    theme,
                                    cx,
                                    |page, cx| page.add_files(cx),
                                )),
                            ),
                        )
                    })
                    .when(!files.is_empty(), |el| {
                        el.child(item_list(
                            theme,
                            files.iter().map(|file| {
                                let id = file.id.clone();
                                file_row(&file.name, file.size, theme)
                                    .child(ghost_danger_button(
                                        SharedString::from(format!("remove-{id}")),
                                        icon_label("icons/delete.svg", "Remove"),
                                        theme,
                                        cx,
                                        move |page, cx| {
                                            page.status = page.state.remove_file(&id);
                                            cx.notify();
                                        },
                                    ))
                                    .into_any_element()
                            }),
                        ))
                    }),
            )
    }

    fn incoming_sections(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .when(!self.status.pending_uploads.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.warning)
                                .child(format!(
                                    "Waiting for approval ({})",
                                    self.status.pending_uploads.len()
                                )),
                        )
                        .child(
                            div()
                                .border_t_1()
                                .border_color(theme.warning.opacity(0.45))
                                .overflow_hidden()
                                .child(item_list(
                                    theme,
                                    self.status.pending_uploads.iter().map(|upload| {
                                        let id_accept = upload.id.clone();
                                        let id_decline = upload.id.clone();
                                        file_row(&upload.name, upload.size, theme)
                                            .child(stop_button(
                                                SharedString::from(format!(
                                                    "upload-false-{id_decline}"
                                                )),
                                                icon_label("icons/close.svg", "Decline"),
                                                theme,
                                                cx,
                                                move |page, cx| {
                                                    page.status = page
                                                        .state
                                                        .decide_upload(&id_decline, false);
                                                    cx.notify();
                                                },
                                            ))
                                            .child(start_button(
                                                SharedString::from(format!(
                                                    "upload-true-{id_accept}"
                                                )),
                                                icon_label("icons/check.svg", "Accept"),
                                                theme,
                                                cx,
                                                move |page, cx| {
                                                    page.status =
                                                        page.state.decide_upload(&id_accept, true);
                                                    cx.notify();
                                                },
                                            ))
                                            .into_any_element()
                                    }),
                                )),
                        ),
                )
            })
            .when(!self.status.received_files.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.muted_foreground)
                                        .child(format!(
                                            "Received files ({})",
                                            self.status.received_files.len()
                                        )),
                                )
                                .child(
                                    stop_button(
                                        "share-clear-received",
                                        icon_label("icons/delete.svg", "Clear"),
                                        theme,
                                        cx,
                                        |page, cx| {
                                            page.status = page.state.clear_received();
                                            cx.notify();
                                        },
                                    )
                                    .h(px(24.))
                                    .px(px(8.))
                                    .text_size(px(12.)),
                                ),
                        )
                        .child(
                            div()
                                .border_t_1()
                                .border_color(theme.border)
                                .overflow_hidden()
                                .child(item_list(
                                    theme,
                                    self.status.received_files.iter().map(|file| {
                                        let path = file.path.clone();
                                        file_row(&file.name, file.size, theme)
                                            .child(action_button(
                                                SharedString::from(format!("received-{}", file.id)),
                                                "Open",
                                                false,
                                                theme,
                                                cx,
                                                move |page, cx| {
                                                    page.error = platform::open_path(&path)
                                                        .err()
                                                        .map(Into::into);
                                                    cx.notify();
                                                },
                                            ))
                                            .into_any_element()
                                    }),
                                )),
                        ),
                )
            })
    }
}

fn file_row(name: &str, size: u64, theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(14.))
        .py(px(11.))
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

        div()
            .flex()
            .flex_row()
            .size_full()
            .min_h_0()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(13.))
            .child(self.sidebar(theme, cx))
            .child(
                div().flex().flex_col().flex_1().min_w_0().min_h_0().child(
                    page_frame("share-scroll", theme)
                        .px(px(24.))
                        .py(px(20.))
                        .gap(px(0.))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .w_full()
                                .gap(px(18.))
                                .when_some(self.error.clone(), |el, error| {
                                    el.child(crate::ui::error_line(error, theme))
                                })
                                .child(self.files_section(theme, cx))
                                .child(self.incoming_sections(theme, cx)),
                        ),
                ),
            )
    }
}

fn qr_code(width: usize, colors: Vec<qrcode::Color>) -> impl IntoElement {
    let target = 148.0f32;
    let module = (target / (width + 2) as f32).floor().max(2.0);
    let side = px((width + 2) as f32 * module);
    gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            window.paint_quad(gpui::fill(bounds, gpui::white()));
            for (i, color) in colors.iter().enumerate() {
                if *color == qrcode::Color::Dark {
                    let origin = bounds.origin
                        + gpui::point(
                            px((1 + i % width) as f32 * module),
                            px((1 + i / width) as f32 * module),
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
    use siphon_core::share::{ShareFile, ShareUrl};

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
        cx.update(|window, cx| window.draw(cx).clear(cx));

        page.update(&mut cx, |page, cx| {
            page.status.running = true;
            page.status.urls = vec![ShareUrl {
                adapter: "Ethernet".into(),
                ip: "192.168.1.10".into(),
                kind: "ethernet".into(),
                url: "http://192.168.1.10:8787/s/test".into(),
            }];
            page.status.files = vec![ShareFile {
                id: "1".into(),
                name: "archive.zip".into(),
                path: "archive.zip".into(),
                size: 4096,
            }];
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}
