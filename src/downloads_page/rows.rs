use super::*;
impl DownloadsPage {
    fn queue_rows(&self, theme: &Palette) -> Vec<QueueRow<'_>> {
        let mut rows: Vec<_> = self
            .filtered_downloads()
            .into_iter()
            .map(|item| QueueRow::file(item, theme))
            .chain(
                self.filtered_torrents()
                    .into_iter()
                    .map(|item| QueueRow::torrent(item, theme)),
            )
            .collect();
        if let Some((column, descending)) = self.sort {
            column.sort(&mut rows, descending);
        }
        rows
    }

    fn queue_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.queue_focus.is_focused(window) {
            return;
        }
        let key = event.keystroke.key.as_str();
        match key {
            "escape" => {
                if self.confirm_remove.is_none() {
                    self.selected = None;
                }
            }
            "delete" if self.selected.is_some() => {
                self.confirm_remove = self.selected.clone();
                cx.stop_propagation();
                cx.notify();
                return;
            }
            "up" | "down" | "home" | "end" => {
                let rows = self.queue_rows(palette());
                if rows.is_empty() {
                    return;
                }
                let current = rows.iter().position(|row| row.is_selected(self));
                let last = rows.len() - 1;
                let index = match key {
                    "home" => 0,
                    "end" => last,
                    "up" => current.map_or(last, |i| i.saturating_sub(1)),
                    _ => current.map_or(0, |i| (i + 1).min(last)),
                };
                self.selected = Some(rows[index].key());
                self.queue_scroll.scroll_to_item(index);
            }
            _ => return,
        }
        self.confirm_remove = None;
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn queue(
        &self,
        width: f32,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let rows = self.queue_rows(theme);
        let count = rows.len();
        let total = self.items.len() + self.torrent_items.len();
        let (down, up) = self.live_throughput();
        let columns = Column::for_width(width);
        let has_link = !self.input.read(cx).value().trim().is_empty();
        let header = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(32.))
            .bg(theme.card.opacity(0.4))
            .border_b_1()
            .border_color(theme.border)
            .children(columns.iter().copied().map(|column| {
                let (label, _) = column.spec();
                let order = self.sort.filter(|(key, _)| *key == column);
                column
                    .cell()
                    .id(label)
                    .debug_selector(move || format!("queue-{label}"))
                    .cursor_pointer()
                    .h_full()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if order.is_some() {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .hover(|style| {
                        style
                            .bg(theme.card.opacity(0.85))
                            .text_color(theme.foreground)
                    })
                    .child(crate::ui::label(label))
                    .when_some(order, |el, (_, descending)| {
                        el.child(
                            svg()
                                .path(if descending {
                                    "icons/down.svg"
                                } else {
                                    "icons/up.svg"
                                })
                                .size(px(11.))
                                .flex_shrink_0()
                                .text_color(theme.accent_text),
                        )
                    })
                    .on_click(cx.listener(move |page, _, _, cx| {
                        page.sort = Some((column, matches!(order, Some((_, false)))));
                        cx.notify();
                    }))
            }));
        let actions = (total > 0).then(|| {
            // Reserve the same space before and after selection, including confirmations.
            let stacked = width < 700.;
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .h(px(if stacked { 86. } else { 50. }))
                .px(px(14.))
                .bg(theme.card)
                .border_t_1()
                .border_color(theme.border)
                .child(match rows.iter().find(|row| row.is_selected(self)) {
                    Some(row) => row.actions(self, stacked, theme, cx).into_any_element(),
                    None => div()
                        .text_size(px(12.))
                        .text_color(theme.muted_foreground)
                        .child(crate::ui::label(
                            "Select a download to see details and actions.",
                        ))
                        .into_any_element(),
                })
        });
        let body = page_frame("downloads-scroll", theme)
            .debug_selector(|| "downloads-body".to_owned())
            .role(gpui::Role::ListBox)
            .aria_label("Downloads")
            .track_focus(&self.queue_focus)
            .track_scroll(&self.queue_scroll)
            .on_key_down(cx.listener(Self::queue_key_down))
            .p(px(0.))
            .gap(px(0.))
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(palette().sidebar_accent))
            .when(total == 0, |el| {
                el.child(
                    empty_state(
                        "No downloads yet",
                        if has_link {
                            "Press Enter in the link field to continue."
                        } else {
                            "Paste a link above or drop a .torrent file here."
                        },
                        theme,
                    )
                    .child(
                        div().pt(px(6.)).child(
                            window_action_button(
                                "empty-link",
                                if has_link { "Edit link" } else { "Paste link" },
                                false,
                                theme,
                                cx,
                                |page, window, cx| {
                                    if page.input.read(cx).value().trim().is_empty() {
                                        let text = cx
                                            .read_from_clipboard()
                                            .and_then(|item| item.text())
                                            .unwrap_or_default();
                                        page.paste_link(&text, window, cx);
                                    } else {
                                        page.focus_link(window, cx);
                                    }
                                },
                            )
                            .debug_selector(|| "empty-link".into()),
                        ),
                    ),
                )
            })
            .when(count == 0 && total > 0, |el| {
                el.child(
                    empty_state(
                        "No matching downloads",
                        "Try clearing the search query or switching filters.",
                        theme,
                    )
                    .child(div().pt(px(6.)).child(window_action_button(
                        "clear-filters",
                        "Clear filters",
                        false,
                        theme,
                        cx,
                        |page, window, cx| {
                            page.filter = StatusFilter::All;
                            page.search_text.clear();
                            page.search
                                .update(cx, |state, cx| state.set_value("", window, cx));
                            cx.notify();
                        },
                    ))),
                )
            })
            .children(
                rows.into_iter()
                    .map(|row| row.render(self, &columns, theme, cx).into_any_element()),
            );
        let download_dir = self.download_dir.clone();
        let download_dir_open = download_dir.clone();
        let (merge_icon, merge_label, merge_color) = self.network_merge_status(theme);
        let status = crate::ui::status_bar(theme)
            .child(crate::ui::label(if count == total {
                format!("{total} {}", if total == 1 { "item" } else { "items" })
            } else {
                format!("{count} of {total} items")
            }))
            .child(crate::ui::divider(theme))
            .child(
                div()
                    .id("open-download-folder")
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .flex_1()
                    .hover(|style| style.text_color(theme.foreground))
                    .child(crate::ui::row_icon("icons/folder-open.svg", theme).size(px(14.)))
                    .child(
                        div()
                            .relative()
                            .top(crate::ui::text_offset())
                            .truncate()
                            .child(download_dir),
                    )
                    .on_click(cx.listener(move |page, _, _, cx| {
                        page.open_folder(download_dir_open.clone(), cx)
                    })),
            )
            .child(crate::ui::divider(theme))
            .child(
                div()
                    .id("downloads-network-merge")
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(24.))
                    .px(px(4.))
                    .rounded(px(3.))
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_color(merge_color)
                    .hover(|style| style.bg(theme.surface_hover).text_color(theme.foreground))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(crate::shell::NavigateNetworks), cx);
                    })
                    .child(
                        svg()
                            .path(merge_icon)
                            .size(px(13.))
                            .flex_shrink_0()
                            .text_color(merge_color),
                    )
                    .child(crate::ui::label(merge_label)),
            )
            .child(crate::ui::divider(theme))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        svg()
                            .path("icons/down.svg")
                            .size(px(13.))
                            .text_color(if down > 0 {
                                theme.accent_text
                            } else {
                                theme.muted_foreground
                            }),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if down > 0 {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            })
                            .child(crate::ui::label(format_speed(down))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        svg()
                            .path("icons/up.svg")
                            .size(px(13.))
                            .text_color(if up > 0 {
                                theme.chart_3
                            } else {
                                theme.muted_foreground
                            }),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if up > 0 {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            })
                            .child(crate::ui::label(format_speed(up))),
                    ),
            );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(header)
            .child(body)
            .children(actions)
            .when(total > 0 && self.expand_graph, |el| {
                el.child(self.live_activity_card(theme))
            })
            .child(status)
    }

    pub(super) fn history_card(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let records = self.history.clone();
        let count = records.len();
        card(theme)
            .id("downloads-history-card")
            .rounded(px(12.))
            .border_color(theme.control_border)
            .shadow_lg()
            .on_click(|_, _, cx| cx.stop_propagation())
            .w(px(680.))
            .max_w(gpui::DefiniteLength::Fraction(0.92))
            .max_h(gpui::DefiniteLength::Fraction(0.85))
            .p(px(20.))
            .gap(px(14.))
            .child(crate::ui::modal_header(
                "close-history",
                "History",
                (count > 0).then(|| format!("{count} items")),
                theme,
                cx,
                |page, _, cx| {
                    page.history_open = false;
                    cx.notify();
                },
            ))
            .when(records.is_empty(), |el| {
                el.child(empty_state(
                    "No history yet",
                    "Completed downloads and transfers will appear here.",
                    theme,
                ))
            })
            .when(!records.is_empty(), |el| {
                el.child(
                    div()
                        .id("downloads-history-rows")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(crate::ui::item_list(
                            theme,
                            records.into_iter().map(|record| {
                                let destination = record.destination.clone();
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.))
                                    .px(px(6.))
                                    .py(px(10.))
                                    .child(
                                        div()
                                            .flex()
                                            .min_w(px(0.))
                                            .flex_col()
                                            .gap(px(2.))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(13.))
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .child(record.title.clone()),
                                            )
                                            .child(muted(
                                                format!(
                                                    "{}{}, {}",
                                                    record.kind,
                                                    if record.bytes > 0 {
                                                        format!(", {}", format_bytes(record.bytes))
                                                    } else {
                                                        String::new()
                                                    },
                                                    format_when(record.when)
                                                ),
                                                12.,
                                                theme,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(if record.status == "failed" {
                                                        theme.destructive
                                                    } else {
                                                        theme.muted_foreground
                                                    })
                                                    .child(record.status.clone()),
                                            )
                                            .when_some(destination, |el, path| {
                                                el.child(action_button(
                                                    SharedString::from(format!(
                                                        "history-open-{}",
                                                        record.id
                                                    )),
                                                    crate::ui::icon_label(
                                                        "icons/folder-open.svg",
                                                        "Open",
                                                    ),
                                                    false,
                                                    theme,
                                                    cx,
                                                    move |page, cx| {
                                                        page.open_folder(path.clone(), cx)
                                                    },
                                                ))
                                            }),
                                    )
                                    .into_any_element()
                            }),
                        )),
                )
                .child(
                    crate::ui::modal_footer(theme)
                        .when(!self.confirm_clear_history, |el| {
                            el.child(action_button(
                                "clear-history",
                                "Clear history",
                                false,
                                theme,
                                cx,
                                |page, cx| {
                                    page.confirm_clear_history = true;
                                    cx.notify();
                                },
                            ))
                        })
                        .when(self.confirm_clear_history, |el| {
                            el.child(action_button(
                                "cancel-clear-history",
                                "Cancel",
                                false,
                                theme,
                                cx,
                                |page, cx| {
                                    page.confirm_clear_history = false;
                                    cx.notify();
                                },
                            ))
                            .child(crate::ui::destructive_button(
                                "confirm-clear-history",
                                crate::ui::icon_label("icons/delete.svg", "Clear all history"),
                                theme,
                                cx,
                                |page, cx| {
                                    match prefs::update(|prefs| prefs.history.clear()) {
                                        Ok(updated) => {
                                            page.history = updated.history;
                                            page.error = None;
                                        }
                                        Err(message) => page.error = Some(message.into()),
                                    }
                                    page.confirm_clear_history = false;
                                    cx.notify();
                                },
                            ))
                        }),
                )
            })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Column {
    Name,
    Size,
    Received,
    Progress,
    Status,
    Down,
    Up,
    Eta,
}

impl Column {
    const ALL: [Self; 8] = [
        Self::Name,
        Self::Size,
        Self::Received,
        Self::Progress,
        Self::Status,
        Self::Down,
        Self::Up,
        Self::Eta,
    ];

    fn spec(self) -> (&'static str, f32) {
        match self {
            Self::Name => ("Name", 0.),
            Self::Size => ("Size", 94.),
            Self::Received => ("Received", 96.),
            Self::Progress => ("Progress", 144.),
            Self::Status => ("Status", 122.),
            Self::Down => ("Download", 106.),
            Self::Up => ("Upload", 102.),
            Self::Eta => ("ETA", 82.),
        }
    }

    fn for_width(width: f32) -> Vec<Self> {
        // Keep the filename readable when optional columns disappear.
        let mut columns = Self::ALL.to_vec();
        let mut required = 150. + columns.iter().map(|column| column.spec().1).sum::<f32>();
        for optional in [Self::Up, Self::Received, Self::Eta, Self::Size] {
            if required <= width {
                break;
            }
            columns.retain(|column| *column != optional);
            required -= optional.spec().1;
        }
        columns
    }

    fn cell(self) -> gpui::Div {
        let (_, width) = self.spec();
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .min_w_0()
            .whitespace_nowrap()
            .when(self == Self::Name, |el| el.flex_1())
            .when(self != Self::Name, |el| el.w(px(width)).flex_shrink_0())
    }

    fn sort(self, rows: &mut [QueueRow<'_>], descending: bool) {
        rows.sort_by(|a, b| {
            let order = match self {
                Self::Name => a.title.cmp(b.title),
                Self::Size => a.total.cmp(&b.total),
                Self::Received => a.received.cmp(&b.received),
                Self::Progress => a.fraction.total_cmp(&b.fraction),
                Self::Status => a.status.cmp(b.status),
                Self::Down => a.down.cmp(&b.down),
                Self::Up => a.up.cmp(&b.up),
                Self::Eta => a.eta.cmp(&b.eta),
            };
            if descending { order.reverse() } else { order }
        });
    }
}

enum Source<'a> {
    File(&'a DownloadItem),
    Torrent(&'a TorrentItem),
}

struct QueueRow<'a> {
    source: Source<'a>,
    title: &'a str,
    icon: &'static str,
    status: &'static str,
    color: Hsla,
    fraction: f32,
    received: u64,
    total: u64,
    down: u64,
    up: u64,
    eta: Option<u64>,
    error: Option<&'a str>,
}

impl<'a> QueueRow<'a> {
    fn file(item: &'a DownloadItem, theme: &Palette) -> Self {
        let (status, color) = download_status(item.status, theme);
        let down = if item.status.is_active() {
            item.speed_bps
        } else {
            0
        };
        let remaining = item.total_bytes.saturating_sub(item.downloaded_bytes);
        Self {
            source: Source::File(item),
            title: &item.filename,
            icon: if item.media.is_some() {
                "icons/clapperboard.svg"
            } else {
                "icons/file.svg"
            },
            status,
            color,
            fraction: if item.total_bytes == 0 {
                0.
            } else {
                (item.downloaded_bytes as f32 / item.total_bytes as f32).min(1.)
            },
            received: item.downloaded_bytes,
            total: item.total_bytes,
            down,
            up: 0,
            eta: (down > 0 && remaining > 0).then(|| remaining.div_ceil(down)),
            error: item.error.as_deref(),
        }
    }

    fn torrent(item: &'a TorrentItem, theme: &Palette) -> Self {
        let color = if item.error.is_some() || item.state == TorrentState::Error {
            theme.destructive
        } else if item.finished {
            theme.success
        } else if item.state == TorrentState::Paused {
            theme.warning
        } else {
            theme.accent_text
        };
        Self {
            source: Source::Torrent(item),
            title: &item.name,
            icon: "icons/magnet.svg",
            status: torrent_state_label(item.state, item.finished),
            color,
            fraction: item.progress.clamp(0., 1.) as f32,
            received: item.downloaded_bytes,
            total: item.total_bytes,
            down: item.download_speed_bps,
            up: item.upload_speed_bps,
            eta: item.eta_secs,
            error: item.error.as_deref(),
        }
    }

    fn key(&self) -> QueueKey {
        match self.source {
            Source::File(item) => QueueKey::Download(item.id.clone()),
            Source::Torrent(item) => QueueKey::Torrent(item.id),
        }
    }

    fn is_selected(&self, page: &DownloadsPage) -> bool {
        match (&self.source, &page.selected) {
            (Source::File(item), Some(QueueKey::Download(id))) => item.id == *id,
            (Source::Torrent(item), Some(QueueKey::Torrent(id))) => item.id == *id,
            _ => false,
        }
    }

    fn actions(
        &self,
        page: &DownloadsPage,
        stacked: bool,
        theme: &Palette,
        cx: &mut Context<DownloadsPage>,
    ) -> impl IntoElement {
        let key = self.key();
        let confirming = page.confirm_remove.as_ref() == Some(&key);
        let actions = if confirming {
            removal_actions(key.clone(), theme, cx)
        } else {
            match self.source {
                Source::File(item) => download_actions(item, item.id.clone(), theme, cx),
                Source::Torrent(item) => torrent_actions(item, theme, cx),
            }
        };
        let detail = match self.source {
            Source::File(_) => format!("{} received", format_bytes(self.received)),
            Source::Torrent(item) => format!(
                "{} received   ·   {} peers   ·   ↑ {}",
                format_bytes(self.received),
                item.peers,
                format_speed(self.up)
            ),
        };
        let bar_id = match (&key, confirming) {
            (QueueKey::Download(id), c) => SharedString::from(format!("actions-dl-{id}-{c}")),
            (QueueKey::Torrent(id), c) => SharedString::from(format!("actions-tr-{id}-{c}")),
        };
        crate::ui::fade_in_view(
            bar_id,
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .when(stacked, |el| el.flex_col())
                .when(!stacked, |el| el.items_center())
                .gap(px(4.))
                .child(
                    div()
                        .when(!stacked, |el| el.flex_1())
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().truncate().child(self.title.to_owned()))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .child(if confirming {
                                    "Remove this item?".to_string()
                                } else {
                                    detail
                                }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .gap(px(4.))
                        .items_center()
                        .children(actions),
                ),
        )
    }

    fn render(
        self,
        page: &DownloadsPage,
        columns: &[Column],
        theme: &Palette,
        cx: &mut Context<DownloadsPage>,
    ) -> impl IntoElement {
        let key = self.key();
        let id = match &key {
            QueueKey::Download(id) => format!("file-{id}"),
            QueueKey::Torrent(id) => format!("torrent-{id}"),
        };
        let row_spring_id = SharedString::from(format!("spring-{id}"));
        let progress_id = SharedString::from(format!("progress-{id}"));
        let selected = page.selected.as_ref() == Some(&key);
        let selected_bg = theme.control_selected;
        let speed = |rate| {
            if rate > 0 {
                format_speed(rate)
            } else {
                "—".into()
            }
        };
        let line = div()
            .id(SharedString::from(id))
            .role(gpui::Role::ListBoxOption)
            .aria_selected(selected)
            .cursor_pointer()
            .relative()
            .flex()
            .items_center()
            .h(px(40.))
            .text_size(px(13.))
            .when(!selected, |el| {
                el.hover(|style| style.bg(theme.card.opacity(0.75)))
            })
            .child(
                Column::Name
                    .cell()
                    .child(crate::ui::row_icon(self.icon, theme).size(px(16.)))
                    .child(
                        div()
                            .relative()
                            .top(crate::ui::text_offset())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(self.title.to_owned()),
                    ),
            )
            .when(columns.contains(&Column::Size), |el| {
                el.child(
                    Column::Size
                        .cell()
                        .text_color(theme.muted_foreground)
                        .child(crate::ui::label(if self.total > 0 {
                            format_bytes(self.total)
                        } else {
                            "—".into()
                        })),
                )
            })
            .when(columns.contains(&Column::Received), |el| {
                el.child(
                    Column::Received
                        .cell()
                        .text_color(theme.muted_foreground)
                        .child(crate::ui::label(format_bytes(self.received))),
                )
            })
            .child(
                Column::Progress
                    .cell()
                    .child(div().flex_1().child(DownloadsPage::progress_bar(
                        progress_id,
                        self.fraction,
                        self.color,
                        theme,
                    )))
                    .child(
                        div()
                            .relative()
                            .top(crate::ui::text_offset())
                            .text_right()
                            .w(px(44.))
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child(if self.total > 0 {
                                format!("{:.1}%", self.fraction * 100.)
                            } else {
                                "—".into()
                            }),
                    ),
            )
            .child(
                Column::Status
                    .cell()
                    .child(crate::ui::status_text(self.status, self.color)),
            )
            .child(
                Column::Down
                    .cell()
                    .text_color(if self.down > 0 {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .child(crate::ui::label(speed(self.down))),
            )
            .when(columns.contains(&Column::Up), |el| {
                el.child(
                    Column::Up
                        .cell()
                        .text_color(if self.up > 0 {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .child(crate::ui::label(speed(self.up))),
                )
            })
            .when(columns.contains(&Column::Eta), |el| {
                el.child(
                    Column::Eta
                        .cell()
                        .text_color(theme.muted_foreground)
                        .child(crate::ui::label(format_eta(self.eta))),
                )
            })
            .on_click(cx.listener(move |page, _, window, cx| {
                page.queue_focus.focus(window, cx);
                page.selected = (!selected).then(|| key.clone());
                page.confirm_remove = None;
                cx.notify();
            }))
            .with_spring(
                row_spring_id,
                SpringAnimation::new(crate::ui::SNAPPY_SPRING).to(selected),
                move |el, phase| {
                    let p = phase.0.clamp(0.0, 1.0);
                    el.bg(crate::ui::blend_color(
                        selected_bg.opacity(0.0),
                        selected_bg,
                        p,
                    ))
                },
            );
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme.border)
            .child(line)
            .when_some(self.error, |el, err| {
                el.child(error_line(err.to_owned().into(), theme))
            })
            .when(has_editor(&self.source, page), |el| {
                page.edit_controls(el, theme, cx)
            })
    }
}

fn has_editor(source: &Source<'_>, page: &DownloadsPage) -> bool {
    match source {
        Source::File(item) => {
            matches!(&page.link_target, Some(LinkTarget::Download(id)) if id == &item.id)
                || page
                    .verify_target
                    .as_ref()
                    .is_some_and(|(id, _)| id == &item.id)
        }
        Source::Torrent(item) => {
            matches!(&page.link_target, Some(LinkTarget::Torrent { id, .. }) if *id == item.id)
                || page
                    .files_target
                    .as_ref()
                    .is_some_and(|target| target.id == item.id)
        }
    }
}

fn removal_actions(
    target: QueueKey,
    theme: &Palette,
    cx: &mut Context<DownloadsPage>,
) -> Vec<AnyElement> {
    let remove =
        move |page: &mut DownloadsPage, delete, cx: &mut Context<DownloadsPage>| match &target {
            QueueKey::Download(id) => page.remove_download(id.clone(), delete, cx),
            QueueKey::Torrent(id) => page.remove_torrent(*id, delete, cx),
        };
    let delete = remove.clone();
    vec![
        action_button(
            "confirm-remove",
            "Remove from list",
            false,
            theme,
            cx,
            move |page, cx| remove(page, false, cx),
        )
        .into_any_element(),
        crate::ui::destructive_button(
            "confirm-delete",
            crate::ui::icon_label("icons/delete.svg", "Delete files"),
            theme,
            cx,
            move |page, cx| delete(page, true, cx),
        )
        .into_any_element(),
        action_button("cancel-remove", "Cancel", false, theme, cx, |page, cx| {
            page.confirm_remove = None;
            cx.notify();
        })
        .into_any_element(),
    ]
}

fn download_status(status: DownloadStatus, theme: &Palette) -> (&'static str, Hsla) {
    match status {
        DownloadStatus::Queued => ("Queued", theme.muted_foreground),
        DownloadStatus::Downloading => ("Downloading", theme.accent_text),
        DownloadStatus::Paused => ("Paused", theme.warning),
        DownloadStatus::Completed => ("Completed", theme.success),
        DownloadStatus::Failed => ("Failed", theme.destructive),
        DownloadStatus::Cancelled => ("Cancelled", theme.muted_foreground),
    }
}

fn row_action(
    id: SharedString,
    label: &'static str,
    selected: bool,
    theme: &Palette,
    cx: &mut Context<DownloadsPage>,
    action: impl Fn(&mut DownloadsPage, &mut Window, &mut Context<DownloadsPage>) + 'static,
) -> impl IntoElement {
    let icon = match label {
        "Pause" => Some("icons/pause.svg"),
        "Resume" => Some("icons/resume.svg"),
        "Cancel" => Some("icons/stop-circle.svg"),
        "Folder" => Some("icons/folder-open.svg"),
        "Link" => Some("icons/link.svg"),
        "Remove" => Some("icons/delete.svg"),
        _ => None,
    };
    let is_start = label == "Resume";
    let is_stop = label == "Cancel" || label == "Remove";
    let icon_color = if is_start {
        theme.success
    } else if is_stop {
        theme.destructive
    } else if label == "Pause" {
        theme.warning
    } else if selected {
        theme.accent_text
    } else {
        theme.foreground
    };

    div()
        .id(id)
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .h(px(29.))
        .px(px(8.))
        .rounded(px(6.))
        .border_1()
        .role(gpui::Role::Button)
        .aria_label(label)
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .gap(px(5.))
        .when(is_start, |el| {
            el.bg(theme.success.opacity(0.14))
                .border_color(theme.success.opacity(0.36))
                .text_color(theme.success)
                .hover(|style| {
                    style
                        .bg(theme.success.opacity(0.22))
                        .border_color(theme.success.opacity(0.55))
                })
                .active(|style| style.bg(theme.success.opacity(0.28)))
        })
        .when(is_stop, |el| {
            el.bg(theme.destructive.opacity(0.13))
                .border_color(theme.destructive.opacity(0.35))
                .text_color(theme.destructive)
                .hover(|style| {
                    style
                        .bg(theme.destructive.opacity(0.22))
                        .border_color(theme.destructive.opacity(0.55))
                })
                .active(|style| style.bg(theme.destructive.opacity(0.30)))
        })
        .when(!is_start && !is_stop && selected, |el| {
            el.bg(theme.control_selected)
                .border_color(theme.accent_text.opacity(0.45))
                .text_color(theme.foreground)
                .hover(|style| style.bg(theme.surface_hover))
        })
        .when(!is_start && !is_stop && !selected, |el| {
            el.bg(theme.muted)
                .border_color(theme.control_border)
                .text_color(theme.foreground)
                .hover(|style| style.bg(theme.surface_hover))
                .active(|style| style.bg(theme.accent))
        })
        .when_some(icon, |el, icon| {
            el.child(svg().path(icon).size(px(14.)).text_color(icon_color))
        })
        .child(crate::ui::label(label))
        .on_click(cx.listener(move |page, _, window, cx| action(page, window, cx)))
}

#[allow(clippy::too_many_arguments)]
fn push_action(
    actions: &mut Vec<AnyElement>,
    id: &str,
    label: &'static str,
    key: &'static str,
    primary: bool,
    theme: &Palette,
    cx: &mut Context<DownloadsPage>,
    action: impl Fn(&mut DownloadsPage, &mut Context<DownloadsPage>) + 'static,
) {
    actions.push(
        row_action(
            SharedString::from(format!("{key}-{id}")),
            label,
            primary,
            theme,
            cx,
            move |page, _, cx| action(page, cx),
        )
        .into_any_element(),
    );
}

fn download_actions(
    item: &DownloadItem,
    id: String,
    theme: &Palette,
    cx: &mut Context<DownloadsPage>,
) -> Vec<AnyElement> {
    let mut actions: Vec<AnyElement> = Vec::new();

    match item.status {
        DownloadStatus::Downloading | DownloadStatus::Queued => {
            let target = id.clone();
            push_action(
                &mut actions,
                &id,
                "Pause",
                "pause",
                false,
                theme,
                cx,
                move |page, cx| {
                    page.disarm_sleep();
                    if let Err(message) = page.downloads.pause(&target) {
                        page.error = Some(message.into());
                    }
                    page.items = page.downloads.list();
                    cx.notify();
                },
            );
            let target = id.clone();
            push_action(
                &mut actions,
                &id,
                "Cancel",
                "cancel",
                false,
                theme,
                cx,
                move |page, cx| {
                    page.disarm_sleep();
                    if let Err(message) = page.downloads.cancel(&target) {
                        page.error = Some(message.into());
                    }
                    page.items = page.downloads.list();
                    cx.notify();
                },
            );
        }
        DownloadStatus::Paused | DownloadStatus::Failed | DownloadStatus::Cancelled => {
            let target = id.clone();
            push_action(
                &mut actions,
                &id,
                "Resume",
                "resume",
                false,
                theme,
                cx,
                move |page, cx| {
                    if let Err(message) = page.downloads.resume(&target) {
                        page.error = Some(message.into());
                    }
                    page.items = page.downloads.list();
                    cx.notify();
                },
            );
        }
        DownloadStatus::Completed => {}
    }

    if item.status == DownloadStatus::Completed {
        if let Some(dest) = item.dest_path.clone() {
            push_action(
                &mut actions,
                &id,
                "Open",
                "open",
                false,
                theme,
                cx,
                move |page, cx| page.open_folder(dest.clone(), cx),
            );
        }
        if item
            .dest_path
            .as_deref()
            .is_some_and(|path| path.to_lowercase().ends_with(".zip"))
        {
            let target = id.clone();
            push_action(
                &mut actions,
                &id,
                "Extract",
                "extract",
                false,
                theme,
                cx,
                move |page, cx| page.extract(target.clone(), cx),
            );
        }
        let target = id.clone();
        actions.push(
            row_action(
                SharedString::from(format!("hash-{id}")),
                "Hash",
                false,
                theme,
                cx,
                move |page, window, cx| page.show_hash(target.clone(), window, cx),
            )
            .into_any_element(),
        );
    }

    let directory = item.directory.clone();
    push_action(
        &mut actions,
        &id,
        "Folder",
        "folder",
        false,
        theme,
        cx,
        move |page, cx| page.open_folder(directory.clone(), cx),
    );

    if item.status != DownloadStatus::Completed {
        let target = id.clone();
        actions.push(
            row_action(
                SharedString::from(format!("link-{id}")),
                "Link",
                false,
                theme,
                cx,
                move |page, window, cx| {
                    page.open_link_editor(LinkTarget::Download(target.clone()), window, cx)
                },
            )
            .into_any_element(),
        );
    }

    actions.push(crate::ui::divider(theme).into_any_element());
    let target = id.clone();
    push_action(
        &mut actions,
        &id,
        "Remove",
        "remove",
        false,
        theme,
        cx,
        move |page, cx| {
            page.confirm_remove = Some(QueueKey::Download(target.clone()));
            cx.notify();
        },
    );

    actions
}

fn torrent_actions(
    item: &TorrentItem,
    theme: &Palette,
    cx: &mut Context<DownloadsPage>,
) -> Vec<AnyElement> {
    let mut actions: Vec<AnyElement> = Vec::new();
    let id = item.id;
    let paused = item.state == TorrentState::Paused;

    if paused {
        actions.push(
            row_action(
                SharedString::from(format!("torrent-resume-{id}")),
                "Resume",
                false,
                theme,
                cx,
                move |page, _, cx| {
                    let torrents = page.torrents.clone();
                    run_async(
                        cx,
                        async move { torrents.resume(id).await },
                        |page, result, cx| {
                            if let Err(message) = result {
                                page.error = Some(message.into());
                            }
                            page.refresh_torrents(cx);
                            cx.notify();
                        },
                    );
                },
            )
            .into_any_element(),
        );
    } else {
        actions.push(
            row_action(
                SharedString::from(format!("torrent-pause-{id}")),
                "Pause",
                false,
                theme,
                cx,
                move |page, _, cx| {
                    page.disarm_sleep();
                    let torrents = page.torrents.clone();
                    run_async(
                        cx,
                        async move { torrents.pause(id).await },
                        |page, result, cx| {
                            if let Err(message) = result {
                                page.error = Some(message.into());
                            }
                            page.refresh_torrents(cx);
                            cx.notify();
                        },
                    );
                },
            )
            .into_any_element(),
        );
    }

    actions.push(
        row_action(
            SharedString::from(format!("torrent-folder-{id}")),
            "Folder",
            false,
            theme,
            cx,
            move |page, _, cx| {
                let torrents = page.torrents.clone();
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
            },
        )
        .into_any_element(),
    );

    let sequential = item.sequential;
    actions.push(
        row_action(
            SharedString::from(format!("torrent-sequential-{id}")),
            "Sequential",
            sequential,
            theme,
            cx,
            move |page, _, cx| {
                let torrents = page.torrents.clone();
                run_async(
                    cx,
                    async move { torrents.set_sequential(id, !sequential).await },
                    |page, result, cx| {
                        if let Err(message) = result {
                            page.error = Some(message.into());
                        }
                        page.refresh_torrents(cx);
                        cx.notify();
                    },
                );
            },
        )
        .into_any_element(),
    );

    let name = item.name.clone();
    let row_id = id.to_string();
    push_action(
        &mut actions,
        &row_id,
        "Files",
        "torrent-files",
        false,
        theme,
        cx,
        move |page, cx| page.open_torrent_files(id, name.clone(), cx),
    );

    if !item.finished {
        let hash = item.hash.clone();
        actions.push(
            row_action(
                SharedString::from(format!("torrent-link-{row_id}")),
                "Link",
                false,
                theme,
                cx,
                move |page, window, cx| {
                    page.open_link_editor(
                        LinkTarget::Torrent {
                            id,
                            hash: hash.clone(),
                        },
                        window,
                        cx,
                    )
                },
            )
            .into_any_element(),
        );
    }

    actions.push(crate::ui::divider(theme).into_any_element());
    actions.push(
        row_action(
            SharedString::from(format!("torrent-remove-{id}")),
            "Remove",
            false,
            theme,
            cx,
            move |page, _, cx| {
                page.confirm_remove = Some(QueueKey::Torrent(id));
                cx.notify();
            },
        )
        .into_any_element(),
    );

    actions
}

fn format_eta(seconds: Option<u64>) -> String {
    let Some(seconds) = seconds.filter(|seconds| *seconds > 0) else {
        return "—".into();
    };
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes}m {:02}s", seconds % 60);
    }
    format!("{}h {:02}m", minutes / 60, minutes % 60)
}

fn torrent_state_label(state: TorrentState, finished: bool) -> &'static str {
    match state {
        TorrentState::Downloading => "Downloading",
        TorrentState::Initializing => "Starting",
        TorrentState::Seeding => "Seeding",
        TorrentState::Paused => {
            if finished {
                "Finished"
            } else {
                "Paused"
            }
        }
        TorrentState::Error => "Failed",
    }
}
