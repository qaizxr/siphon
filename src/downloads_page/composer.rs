//! One editor shared by the empty state, table toolbar and list dialog.
use super::*;
use crate::ui::art::{Scene, illustration};
use gpui_component::tooltip::Tooltip;

impl DownloadsPage {
    pub(super) fn queue_is_empty(&self) -> bool {
        self.items.is_empty() && self.torrent_items.is_empty()
    }

    pub(super) fn paste_or_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.input.read(cx).value().trim().is_empty() {
            self.focus_link(window, cx);
            return;
        }
        let text = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        self.paste_link(&text, window, cx);
    }

    pub(super) fn view_switch(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        segment_strip(theme)
            .id("download-view-switch")
            .role(gpui::Role::RadioGroup)
            .aria_label("Download view")
            .flex_shrink_0()
            .children(
                [
                    (
                        DownloadView::List,
                        "list-view",
                        "List view",
                        "visuals/list.svg",
                    ),
                    (
                        DownloadView::Table,
                        "table-view",
                        "Table view",
                        "visuals/table.svg",
                    ),
                ]
                .map(|(view, id, name, path)| {
                    let selected = self.view == view;
                    crate::ui::segment(id, selected, theme)
                        .debug_selector(move || id.into())
                        .aria_label(name)
                        .w(px(38.))
                        .justify_center()
                        .tooltip(move |window, cx| Tooltip::new(name).build(window, cx))
                        .child(svg().path(path).size(px(22.)).text_color(if selected {
                            theme.accent_text
                        } else {
                            theme.muted_foreground
                        }))
                        .on_click(cx.listener(move |page, _, window, cx| {
                            if page.view == view {
                                return;
                            }
                            page.view = view;
                            page.expand_graph = page.is_table();
                            page.composer_open = false;
                            page.queue_scroll.set_offset(Default::default());
                            if !page.queue_is_empty() {
                                page.queue_focus.focus(window, cx);
                            }
                            #[cfg(not(test))]
                            if let Err(err) = prefs::update(|p| p.download_view = view) {
                                page.error =
                                    Some(format!("Could not save the download view. {err}").into());
                            }
                            cx.notify();
                        }))
                }),
            )
    }

    pub(super) fn search_field(&self, theme: &Palette) -> gpui::Div {
        div()
            .debug_selector(|| "queue-search-slot".into())
            .flex_1()
            .max_w(px(222.))
            .ml_auto()
            .min_w_0()
            .flex()
            .child(
                crate::ui::text_input(Input::new(&self.search), theme)
                    .prefix(crate::ui::input_icon("icons/search.svg", 16., theme))
                    .cleanable(true)
                    .w_full(),
            )
    }

    pub(super) fn download_heading(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .debug_selector(|| "queue-summary".into())
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(10.))
            .h(px(48.))
            .child(
                div()
                    .text_size(px(27.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Downloads"),
            )
            .when(self.queue_is_empty(), |el| el.child(div().flex_1()))
            .when(!self.queue_is_empty(), |el| {
                el.child(self.search_field(theme))
            })
            .child(Self::history_button(theme, cx))
            .when(!self.is_table() && !self.queue_is_empty(), |el| {
                el.child(
                    window_action_button(
                        "new-download",
                        crate::ui::icon_label("visuals/plus.svg", "New download"),
                        true,
                        theme,
                        cx,
                        Self::focus_link,
                    )
                    .debug_selector(|| "new-download".into())
                    .px(px(15.))
                    .text_size(px(14.))
                    .tooltip(|window, cx| Tooltip::new("New download   Ctrl+L").build(window, cx)),
                )
            })
    }

    fn history_button(theme: &Palette, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .id("toggle-history")
            .debug_selector(|| "toggle-history".into())
            .role(gpui::Role::Button)
            .aria_label("Download history")
            .tab_index(0)
            .flex()
            .flex_shrink_0()
            .size(px(35.))
            .items_center()
            .justify_center()
            .rounded(px(crate::ui::CONTROL_RADIUS))
            .shadow_sm()
            .bg(theme.card)
            .border_1()
            .border_color(theme.control_border)
            .cursor_pointer()
            .hover(|s| s.bg(theme.muted))
            .focus_visible(|s| s.shadow(crate::ui::focus_ring(theme)))
            .tooltip(|window, cx| Tooltip::new("Download history   Ctrl+H").build(window, cx))
            .child(
                svg()
                    .path("visuals/history.svg")
                    .size(px(19.))
                    .text_color(theme.foreground),
            )
            .on_click(cx.listener(|page, _, window, cx| page.open_history(window, cx)))
    }

    pub(super) fn return_to_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_add() {
            if self.queue_is_empty() || self.is_table() {
                self.input.read(cx).focus_handle(cx).focus(window, cx);
            } else {
                self.queue_focus.focus(window, cx);
            }
        }
    }

    fn close_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer_open = false;
        self.link_error = None;
        self.return_to_queue(window, cx);
        cx.notify();
    }

    pub(super) fn new_download_panel(
        &self,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        crate::ui::fade_in_modal(
            "fade-new-download",
            crate::ui::modal_overlay("new-download-backdrop")
                .track_focus(&self.modal_focus)
                .on_key_down(cx.listener(|page, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        page.close_panel(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .on_click(cx.listener(|page, _, window, cx| page.close_panel(window, cx)))
                .child(
                    crate::ui::modal_card(theme)
                        .id("new-download-dialog")
                        .debug_selector(|| "new-download-dialog".into())
                        .w(px(486.))
                        .shadow_lg()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(crate::ui::modal_header(
                            "close-new-download",
                            "New download",
                            None,
                            theme,
                            cx,
                            Self::close_panel,
                        ))
                        .child(self.composer(false, theme, cx)),
                ),
        )
    }

    pub(super) fn composer(
        &self,
        compact: bool,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let value = self.input.read(cx).value();
        let count = value.split_whitespace().count();
        let action = match (count, link_kind(&value)) {
            (1, Some(LinkKind::Media | LinkKind::Torrent)) => "Options",
            (n, _)
                if n > 1
                    && value
                        .split_whitespace()
                        .any(|line| link_kind(line).is_some()) =>
            {
                "Download all"
            }
            _ => "Download",
        };
        let paste = div()
            .id("paste-link")
            .debug_selector(|| "paste-link".into())
            .tab_index(0)
            .role(gpui::Role::Button)
            .aria_label("Paste link")
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .size(px(26.))
            .flex_shrink_0()
            .rounded(px(4.))
            .hover(|s| s.bg(theme.surface_hover).text_color(theme.foreground))
            .focus_visible(|s| s.shadow(crate::ui::focus_ring(theme)))
            .tooltip(|window, cx| Tooltip::new("Paste link   Ctrl+V").build(window, cx))
            .on_click(cx.listener(|page, _, window, cx| {
                cx.stop_propagation();
                page.paste_or_focus(window, cx);
            }))
            .child(
                svg()
                    .path("visuals/clipboard.svg")
                    .size(px(16.))
                    .text_color(if self.clipboard_hint.is_some() {
                        theme.accent_text
                    } else {
                        theme.muted_foreground
                    }),
            );
        let input = Input::new(&self.input)
            .prefix(crate::ui::input_icon("visuals/link.svg", 16., theme))
            .when(count == 0, |input| input.suffix(paste))
            .cleanable(count > 0)
            .flex_1()
            .min_w_0();
        let submit = window_action_button(
            "download-button",
            crate::ui::icon_label("visuals/downloads.svg", action),
            true,
            theme,
            cx,
            Self::add_source,
        )
        .debug_selector(|| "download-button".into())
        .tooltip(|window, cx| Tooltip::new("Submit link   Enter").build(window, cx));
        let torrent = Self::torrent_button(theme, cx)
            .debug_selector(|| "choose-torrent".into())
            .tooltip(|window, cx| Tooltip::new("Open torrent file   Ctrl+O").build(window, cx));
        let row = div()
            .debug_selector(|| "link-composer".into())
            .flex()
            .flex_shrink_0()
            .min_w_0();
        if self.composer_open && !self.queue_is_empty() && !self.is_table() {
            row.flex_col()
                .gap(px(12.))
                .child(crate::ui::label("Link"))
                .child(crate::ui::text_input(input, theme).flex_none().w_full())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .text_size(px(13.))
                        .text_color(theme.muted_foreground)
                        .child(crate::ui::row_icon("visuals/folder.svg", theme))
                        .child(div().min_w_0().truncate().child(self.download_dir.clone())),
                )
                .when_some(
                    self.link_error
                        .map(SharedString::from)
                        .or_else(|| self.error.clone()),
                    |el, err| el.child(error_line(err, theme)),
                )
                .child(
                    div()
                        .mt(px(6.))
                        .pt(px(16.))
                        .border_t_1()
                        .border_color(theme.border)
                        .flex()
                        .gap(px(8.))
                        .items_center()
                        .child(torrent)
                        .child(div().flex_1())
                        .child(window_action_button(
                            "cancel-new-download",
                            "Cancel",
                            false,
                            theme,
                            cx,
                            Self::close_panel,
                        ))
                        .child(submit),
                )
        } else {
            row.items_center()
                .gap(px(8.))
                .child(crate::ui::text_input(input, theme))
                .child(submit)
                .child(torrent)
                .when(compact, |el| el.child(Self::history_button(theme, cx)))
        }
    }

    pub(super) fn landing(
        &self,
        compact: bool,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let value = self.input.read(cx).value();
        let has_link = !value.trim().is_empty();
        let (title, hint) = preview(&value, self.clipboard_hint.is_some());
        div()
            .id("download-landing")
            .debug_selector(|| "download-landing".into())
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .flex_1()
            .min_h_0()
            .gap(px(6.))
            .drag_over::<ExternalPaths>(|style, _, _, _| {
                style.bg(palette().accent_text.opacity(0.07))
            })
            .child(illustration(
                Scene::Download { has_link },
                if compact { 0.48 } else { 0.62 },
            ))
            .child(
                div()
                    .max_w(px(480.))
                    .truncate()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .text_size(px(14.))
                    .child(hint),
            )
            .when(has_link, |el| el.child(div().h(px(42.))))
            .when(!has_link, |el| {
                el.child(
                    window_action_button(
                        "empty-link",
                        crate::ui::icon_label("visuals/clipboard.svg", "Paste link"),
                        false,
                        theme,
                        cx,
                        Self::paste_or_focus,
                    )
                    .debug_selector(|| "empty-link".into())
                    .mt(px(10.))
                    .tooltip(|window, cx| Tooltip::new("Paste link   Ctrl+V").build(window, cx)),
                )
            })
    }
}

// Never copy a URL's credentials or query string into the preview.
fn preview(value: &str, copied: bool) -> (String, &'static str) {
    let mut lines = value.split_whitespace();
    let Some(first) = lines.next() else {
        return (
            "No downloads yet".into(),
            if copied {
                "A link is ready to paste from the clipboard."
            } else {
                "Paste a link above or drop a .torrent file here."
            },
        );
    };
    let count = lines.count() + 1;
    if count > 1 {
        let links = value
            .split_whitespace()
            .filter(|line| link_kind(line).is_some())
            .count();
        if links == count {
            return (
                format!("{links} links"),
                "Press Enter to add the links to the queue.",
            );
        }
        if links > 0 {
            return (
                format!("{links} of {count} links recognized"),
                "Check the links before adding them.",
            );
        }
    }
    match link_kind(first) {
        Some(LinkKind::Media) => (
            "Media link".into(),
            "Press Enter to choose a format and quality.",
        ),
        Some(LinkKind::Torrent) => (
            "Torrent".into(),
            "Press Enter to review the torrent options.",
        ),
        Some(LinkKind::File) => {
            let name = reqwest::Url::parse(first)
                .ok()
                .and_then(|url| {
                    url.path_segments()?
                        .next_back()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "File link".into());
            (name, "Press Enter to start the download.")
        }
        None => (
            "No downloads yet".into(),
            "Enter a file, video, or magnet link above.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_counts_links_without_treating_text_as_a_batch() {
        assert_eq!(preview("unrelated text", false).0, "No downloads yet");
        assert_eq!(
            preview(
                "https://example.test/a.zip https://example.test/b.zip",
                false
            )
            .0,
            "2 links"
        );
        assert_eq!(
            preview("https://example.test/a.zip extra", false).0,
            "1 of 2 links recognized"
        );
    }

    #[test]
    fn preview_omits_credentials_and_tokens() {
        let (name, _) = preview(
            "https://user:secret@example.test/path/report.pdf?token=secret#id",
            false,
        );
        assert_eq!(name, "report.pdf");
        assert_eq!(preview("magnet:?xt=urn:btih:private", false).0, "Torrent");
    }
}
