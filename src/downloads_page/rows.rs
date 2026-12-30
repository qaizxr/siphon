use super::*;
mod actions;
use actions::Command;
use gpui_component::{
    Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem},
};

const QUICK_ACTION_WIDTH: f32 = 76.;

impl DownloadsPage {
    fn queue_rows(&self, theme: &Palette, cx: &gpui::App) -> Vec<QueueRow<'_>> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let matches = |name: &str, source: &str| {
            query.is_empty()
                || name.to_lowercase().contains(&query)
                || source.to_lowercase().contains(&query)
        };
        let files = self
            .items
            .iter()
            .filter(|item| self.filter.matches_file(item) && matches(&item.filename, &item.url))
            .map(|item| QueueRow::file(item, theme));
        let torrents = self
            .torrent_items
            .iter()
            .filter(|item| self.filter.matches_torrent(item) && matches(&item.name, &item.hash))
            .map(|item| QueueRow::torrent(item, theme));
        let mut rows: Vec<_> = files.chain(torrents).collect();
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
        if event.keystroke.modifiers == gpui::Modifiers::control() && key == "v" {
            self.paste_or_focus(window, cx);
            cx.stop_propagation();
            return;
        }
        if event.keystroke.modifiers != gpui::Modifiers::none() {
            return;
        }
        if matches!(key, "space" | "enter" | "delete") && self.selected.is_some() {
            let visible = {
                let rows = self.queue_rows(palette(), cx);
                rows.iter().any(|row| row.is_selected(self))
            };
            if !visible {
                self.selected = None;
                cx.notify();
                return;
            }
        }
        match key {
            "space" | "enter" if self.confirm_remove.is_none() => {
                let Some(target) = self.selected.clone() else {
                    return;
                };
                let Some(source) = self.source(&target) else {
                    return;
                };
                let command = if key == "enter" {
                    source.reveal()
                } else {
                    source
                        .shortcut()
                        .filter(|cmd| matches!(cmd, Command::Pause | Command::Resume))
                };
                if let Some(command) = command {
                    self.run_command(&target, command, window, cx);
                    cx.stop_propagation();
                }
                return;
            }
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
                let rows = self.queue_rows(palette(), cx);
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

    pub(super) fn sort_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let owner = cx.entity().downgrade();
        let order = self.sort;
        Button::new("sort-list")
            .ghost()
            .icon(Icon::empty().path("visuals/sort.svg"))
            .tooltip("Sort downloads")
            .accessibility_label("Sort downloads")
            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |mut menu, _, _| {
                for choice in std::iter::once(None).chain(Column::ALL.map(Some)) {
                    let owner = owner.clone();
                    let selected = order.map(|(col, _)| col) == choice;
                    let name = choice.map(|col| col.spec().0).unwrap_or("Queue order");
                    let label = if selected && let Some((_, descending)) = order {
                        format!("{name}   {}", if descending { "↓" } else { "↑" })
                    } else {
                        name.to_owned()
                    };
                    menu = menu.item(PopupMenuItem::new(label).checked(selected).on_click(
                        move |_, _, cx| {
                            let _ = owner.update(cx, |page, cx| {
                                page.sort =
                                    choice.map(|col| (col, page.sort == Some((col, false))));
                                page.queue_scroll.set_offset(Default::default());
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            })
    }

    pub(super) fn queue(
        &self,
        width: f32,
        gutter: f32,
        compact: bool,
        sidebar_activity: bool,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let table = self.is_table();
        let rows = self.queue_rows(theme, cx);
        let count = rows.len();
        let total = self.items.len() + self.torrent_items.len();
        let (down, up) = self.live_throughput();
        // Reserve the frame and the action at the right of every row.
        let columns = Column::for_width(width - 2. - QUICK_ACTION_WIDTH);
        let header = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(35.))
            .bg(theme.background)
            .border_t_1()
            .border_b_1()
            .border_color(theme.border)
            .children(columns.iter().copied().map(|column| {
                let (label, _) = column.spec();
                let order = self.sort.filter(|(key, _)| *key == column);
                column
                    .cell()
                    .when(column == Column::Name, |el| el.pl(px(9.)))
                    .id(label)
                    .tab_index(0)
                    .focus_visible(|style| {
                        style
                            .bg(theme.control_selected)
                            .text_color(theme.accent_text)
                    })
                    .role(gpui::Role::Button)
                    .aria_label(format!("Sort by {label}"))
                    .debug_selector(move || format!("queue-{label}"))
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(format!("Sort by {label}"))
                            .build(window, cx)
                    })
                    .cursor_pointer()
                    .h_full()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .when(order.is_some(), |el| el.bg(theme.control_selected))
                    .text_color(if order.is_some() {
                        theme.accent_text
                    } else {
                        theme.muted_foreground
                    })
                    .hover(|style| style.bg(theme.muted).text_color(theme.foreground))
                    .active(|style| style.bg(theme.control_selected))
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
            }))
            .child(div().w(px(QUICK_ACTION_WIDTH)).flex_shrink_0());
        let actions = (total > 0).then(|| {
            // Reserve the same space before and after selection, including confirmations.
            let stacked = width < 740.;
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .h(px(if stacked { 86. } else { 50. }))
                .child(match rows.iter().find(|row| row.is_selected(self)) {
                    Some(row) => row.actions(self, stacked, theme, cx).into_any_element(),
                    None if !table => div().into_any_element(),
                    None => div()
                        .text_size(px(12.))
                        .text_color(theme.muted_foreground)
                        .child(crate::ui::label(
                            "Select a download to see details and actions.",
                        ))
                        .into_any_element(),
                })
        });
        let body = crate::ui::page_frame("downloads-scroll", theme)
            .debug_selector(|| "downloads-body".to_owned())
            .role(gpui::Role::ListBox)
            .aria_label("Downloads")
            .track_focus(&self.queue_focus)
            .focus_visible(|style| style.bg(theme.surface_hover.opacity(0.25)))
            .on_key_down(cx.listener(Self::queue_key_down))
            .p(px(0.))
            .gap(px(0.))
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(palette().sidebar_accent))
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
                        Self::clear_queue_filters,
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
        let narrow = width < 820.;
        let merge_tip = format!("{merge_label} — open Networks to manage active adapters");
        let sleep_label = crate::ui::label("Sleep when done")
            .when(self.sleep_when_done, |el| el.text_color(theme.warning))
            .into_any_element();
        let status = crate::ui::status_bar(theme)
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.footer)
            .mx(px(-gutter))
            .px(px(gutter))
            .h(px(if compact { 40. } else { 50. }))
            .gap(px(if narrow { 8. } else { 14. }))
            .when(count != total, |el| {
                el.child(crate::ui::label(format!("{count} of {total}")))
            })
            .child(
                div()
                    .id("open-download-folder")
                    .tab_index(0)
                    .role(gpui::Role::Button)
                    .aria_label("Open downloads folder")
                    .focus_visible(|style| style.shadow(crate::ui::focus_ring(theme)))
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new("Open downloads folder")
                            .build(window, cx)
                    })
                    .debug_selector(|| "open-download-folder".into())
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .flex_1()
                    .rounded(px(6.))
                    .hover(|style| style.text_color(theme.foreground))
                    .child(crate::ui::row_icon("visuals/folder.svg", theme).size(px(16.)))
                    .when(!narrow, |el| {
                        el.child(
                            div()
                                .relative()
                                .top(crate::ui::text_offset())
                                .truncate()
                                .child(download_dir),
                        )
                    })
                    .on_click(cx.listener(move |page, _, _, cx| {
                        page.open_folder(download_dir_open.clone(), cx)
                    })),
            )
            .when(!sidebar_activity, |el| {
                el.child(
                    div()
                        .id("downloads-network-merge")
                        .tab_index(0)
                        .role(gpui::Role::Button)
                        .aria_label(format!("{merge_label} — open Networks"))
                        .focus_visible(|style| style.shadow(crate::ui::focus_ring(theme)))
                        .tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(merge_tip.clone())
                                .build(window, cx)
                        })
                        .debug_selector(|| "downloads-network-merge".into())
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .h(px(20.))
                        .px(px(8.))
                        .rounded(px(crate::ui::BADGE_RADIUS))
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_size(px(12.))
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
                        .when(!narrow, |el| el.child(crate::ui::label(merge_label))),
                )
            })
            .when(total > 0, |el| {
                el.child(
                    crate::ui::toggle_row(
                        "toggle-sleep-when-done",
                        "Sleep when done",
                        (!narrow).then_some(sleep_label),
                        Some("Put this computer to sleep once active downloads finish".into()),
                        self.sleep_when_done,
                        theme,
                        cx,
                        Self::toggle_sleep,
                    )
                    .debug_selector(|| "sleep-when-done".into()),
                )
            })
            .when(total > 0 && (table || !sidebar_activity), |el| {
                let rate_width = if narrow { 88. } else { 112. };
                el.child(rate(
                    "icons/down.svg",
                    "Download",
                    down,
                    theme.chart_2,
                    rate_width,
                    theme,
                ))
                .child(rate(
                    "icons/up.svg",
                    "Upload",
                    up,
                    theme.chart_3,
                    rate_width,
                    theme,
                ))
                .child(
                    action_button(
                        "toggle-graph",
                        crate::ui::icon_label(
                            "icons/pulse.svg",
                            if self.expand_graph {
                                "Hide graph"
                            } else {
                                "Graph"
                            },
                        ),
                        false,
                        theme,
                        cx,
                        |page, cx| {
                            page.expand_graph = !page.expand_graph;
                            cx.notify();
                        },
                    )
                    .min_w(px(140.))
                    .aria_expanded(self.expand_graph)
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new("Show or hide live speed graph")
                            .build(window, cx)
                    })
                    .debug_selector(|| "toggle-graph".into()),
                )
            });
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .when(total == 0, |el| el.child(self.landing(compact, theme, cx)))
            .when(total > 0, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .when(table, |el| el.child(header))
                        .child(crate::ui::scroll_view(body, &self.queue_scroll)),
                )
            })
            .children(actions)
            .when(
                total > 0 && self.expand_graph && (table || !sidebar_activity),
                |el| el.child(self.live_activity(compact, theme).into_any_element()),
            )
            .child(status)
    }

    pub(super) fn history_card(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.history_search.read(cx).value().trim().to_lowercase();
        let records: Vec<_> = self
            .history
            .iter()
            .filter(|record| crate::library_page::matches_history(record, &query))
            .collect();
        let count = records.len();
        let total = self.history.len();
        crate::ui::modal_card(theme)
            .id("downloads-history-card")
            .debug_selector(|| "downloads-history-card".into())
            .shadow_lg()
            .on_click(|_, _, cx| cx.stop_propagation())
            .w(px(if total == 0 { 460. } else { 680. }))
            .max_w(gpui::DefiniteLength::Fraction(0.92))
            .max_h(gpui::DefiniteLength::Fraction(0.90))
            .gap(px(16.))
            .child(crate::ui::modal_header(
                "close-history",
                "History",
                (total > 0).then(|| {
                    if count == total {
                        format!("{total} items")
                    } else {
                        format!("{count} of {total} items")
                    }
                }),
                theme,
                cx,
                Self::close_history,
            ))
            .when_some(self.error.clone(), |el, error| {
                el.child(error_line(error, theme))
            })
            .when(total == 0, |el| {
                el.child(empty_state(
                    "No history yet",
                    "Completed downloads and transfers will appear here.",
                    theme,
                ))
            })
            .when(total > 0, |el| {
                el.h(px(560.))
                    .child(
                        crate::ui::text_input(Input::new(&self.history_search), theme)
                            .prefix(crate::ui::input_icon("icons/search.svg", 14., theme))
                            .w_full()
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .id("downloads-history-rows")
                            .debug_selector(|| "downloads-history-rows".into())
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .when(records.is_empty(), |el| {
                                el.child(
                                    empty_state(
                                        "No matching history",
                                        "Try a different search.",
                                        theme,
                                    )
                                    .debug_selector(|| "history-no-matches".into()),
                                )
                            })
                            .children(records.into_iter().map(|record| {
                                crate::library_page::record_row(
                                    record,
                                    theme,
                                    cx,
                                    |page, path, cx| page.open_folder(path.to_owned(), cx),
                                )
                            })),
                    )
                    .child(
                        crate::ui::modal_footer(theme)
                            .when(!self.confirm_clear_history, |el| {
                                el.child(crate::ui::ghost_danger_button(
                                    "clear-history",
                                    "Clear history",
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
                                .child(
                                    crate::ui::destructive_button(
                                        "confirm-clear-history",
                                        crate::ui::icon_label(
                                            "icons/delete.svg",
                                            "Clear all history",
                                        ),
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
                                    ),
                                )
                            }),
                    )
            })
    }
}

fn rate(
    icon: &'static str,
    label: &'static str,
    speed: u64,
    color: Hsla,
    min_width: f32,
    theme: &Palette,
) -> impl IntoElement + use<> {
    let text = format_speed(speed);
    let tip = format!("Current {} speed", label.to_ascii_lowercase());
    div()
        .id(format!("rate-{label}"))
        .role(gpui::Role::Label)
        .aria_label(format!("{label} {text}"))
        .debug_selector(move || format!("rate-{label}"))
        .tooltip(move |window, cx| {
            gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
        })
        .flex()
        .items_center()
        .justify_end()
        .gap(px(4.))
        .min_w(px(min_width))
        .flex_shrink_0()
        .whitespace_nowrap()
        .child(svg().path(icon).size(px(14.)).text_color(if speed > 0 {
            color
        } else {
            theme.muted_foreground
        }))
        .child(crate::ui::label(text).when(speed > 0, |el| el.text_color(theme.foreground)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Column {
    Name,
    Size,
    Progress,
    Speed,
    Eta,
}

impl Column {
    const ALL: [Self; 5] = [
        Self::Name,
        Self::Size,
        Self::Progress,
        Self::Speed,
        Self::Eta,
    ];

    fn spec(self) -> (&'static str, f32) {
        match self {
            Self::Name => ("File name", 0.),
            Self::Size => ("Size", 132.),
            Self::Progress => ("Progress", 190.),
            Self::Speed => ("Speed", 156.),
            Self::Eta => ("Time left", 136.),
        }
    }

    fn for_width(width: f32) -> Vec<Self> {
        // Keep the filename readable when optional columns disappear.
        let mut columns = Self::ALL.to_vec();
        let mut required = 180. + columns.iter().map(|column| column.spec().1).sum::<f32>();
        for optional in [Self::Eta, Self::Size] {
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
            .px(px(8.))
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
                Self::Progress => a.fraction.total_cmp(&b.fraction),
                Self::Speed => a.down.max(a.up).cmp(&b.down.max(b.up)),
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

    fn completed(&self) -> bool {
        match self.source {
            Source::File(item) => item.status == DownloadStatus::Completed,
            Source::Torrent(item) => item.finished && item.state != TorrentState::Error,
        }
    }

    fn paused(&self) -> bool {
        match self.source {
            Source::File(item) => item.status == DownloadStatus::Paused,
            Source::Torrent(item) => item.state == TorrentState::Paused,
        }
    }

    fn shortcut(
        &self,
        id: &str,
        table: bool,
        theme: &Palette,
        cx: &mut Context<DownloadsPage>,
    ) -> gpui::Div {
        let slot = div().w(px(39.)).flex_shrink_0().flex().justify_center();
        let Some(action) = self.source.shortcut() else {
            return slot;
        };
        let label = action.description();
        let icon = action.icon().expect("row shortcut has an icon");
        let tint = if action == Command::Resume {
            theme.accent_text
        } else {
            theme.muted_foreground
        };
        let side = if table { 28. } else { 32. };
        let glyph_size = if table { 14. } else { 15. };
        let key = self.key();
        let selector = format!("quick-{id}");
        slot.child(
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .role(gpui::Role::Button)
                .aria_label(format!("{label} {}", self.title))
                .tab_index(0)
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .size(px(side))
                .rounded_full()
                .when(action != Command::Folder, |el| {
                    el.border_1()
                        .border_color(if action == Command::Resume {
                            gpui::transparent_black()
                        } else {
                            theme.border
                        })
                        .bg(if action == Command::Resume {
                            theme.accent_text.opacity(0.12)
                        } else {
                            theme.muted
                        })
                })
                .hover(|style| style.bg(tint.opacity(0.18)))
                .focus_visible(|style| {
                    style.shadow(vec![
                        gpui::BoxShadow::new(px(0.), px(0.), theme.ring).spread_radius(px(1.)),
                    ])
                })
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(label).build(window, cx)
                })
                .child(svg().path(icon).size(px(glyph_size)).text_color(tint))
                .on_click(cx.listener(move |page, _, window, cx| {
                    cx.stop_propagation();
                    page.run_command(&key, action, window, cx);
                })),
        )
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
            self.source.buttons(&key, theme, cx)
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
                .gap(px(8.))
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
                                    removal_prompt(match self.source {
                                        Source::File(item) => Some(item.status),
                                        Source::Torrent(_) => None,
                                    })
                                    .to_string()
                                } else {
                                    detail
                                }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .gap(px(8.))
                        .items_center()
                        .children(actions),
                ),
        )
    }

    fn table_cells(
        &self,
        columns: &[Column],
        progress_id: SharedString,
        theme: &Palette,
    ) -> gpui::Div {
        let completed = self.completed();
        let paused = self.paused();
        let seeding = completed && self.status == "Seeding";
        let speed = if seeding {
            if self.up > 0 {
                crate::ui::label(format!("↑ {}", format_speed(self.up)))
                    .text_color(theme.accent_text)
                    .into_any_element()
            } else {
                crate::ui::label("-")
                    .text_color(theme.muted_foreground)
                    .into_any_element()
            }
        } else if completed {
            crate::ui::label("-")
                .text_color(theme.muted_foreground)
                .into_any_element()
        } else if paused {
            crate::ui::status_text(self.status, self.color).into_any_element()
        } else if self.down > 0 {
            crate::ui::label(format_speed(self.down))
                .text_color(theme.accent_text)
                .into_any_element()
        } else if self.up > 0 {
            crate::ui::label(format_speed(self.up))
                .text_color(theme.accent_text)
                .into_any_element()
        } else if matches!(self.status, "Downloading" | "Starting") {
            crate::ui::label("-")
                .text_color(theme.muted_foreground)
                .into_any_element()
        } else {
            crate::ui::status_text(self.status, self.color).into_any_element()
        };
        let progress = if seeding {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(self.color)
                .child(
                    svg()
                        .path("visuals/done.svg")
                        .size(px(17.))
                        .flex_shrink_0()
                        .text_color(self.color),
                )
                .child(crate::ui::label("Seeding"))
                .into_any_element()
        } else if completed {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.success)
                .child(
                    svg()
                        .path("visuals/done.svg")
                        .size(px(17.))
                        .flex_shrink_0()
                        .text_color(theme.success),
                )
                .child(crate::ui::label("Completed"))
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .flex_1()
                .min_w_0()
                .child(div().flex_1().child(DownloadsPage::progress_bar(
                    progress_id,
                    SharedString::from(format!("{} progress", self.title)),
                    self.fraction,
                    if paused { theme.paused_bar } else { self.color },
                    theme,
                )))
                .child(
                    div()
                        .relative()
                        .top(crate::ui::text_offset())
                        .text_right()
                        .w(px(44.))
                        .flex_shrink_0()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if paused {
                            theme.muted_foreground
                        } else {
                            theme.foreground
                        })
                        .child(if self.total > 0 {
                            format!("{:.0}%", self.fraction * 100.)
                        } else {
                            "-".into()
                        }),
                )
                .into_any_element()
        };

        div()
            .flex()
            .items_center()
            .min_w_0()
            .flex_1()
            .child(
                Column::Name
                    .cell()
                    .gap(px(7.))
                    .pl(px(9.))
                    .text_size(px(13.5))
                    .child(crate::ui::file_tile(self.title, self.icon, theme))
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
                            "-".into()
                        })),
                )
            })
            .child(Column::Progress.cell().child(progress))
            .child(Column::Speed.cell().child(speed))
            .when(columns.contains(&Column::Eta), |el| {
                el.child(Column::Eta.cell().text_color(theme.muted_foreground).child(
                    crate::ui::label(if completed {
                        "-".into()
                    } else {
                        format_eta(self.eta)
                    }),
                ))
            })
    }

    fn list_cells(&self, completed: bool, progress_id: SharedString, theme: &Palette) -> gpui::Div {
        let name = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(px(16.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(self.title.to_owned());
        let summary = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(if completed { 3. } else { 7. }));
        let received = format_bytes(self.received);
        let details = div()
            .flex()
            .items_center()
            .gap(px(9.))
            .text_size(px(13.))
            .text_color(theme.muted_foreground)
            .whitespace_nowrap();
        let content = if completed {
            let kind = match self.source {
                Source::Torrent(_) => "Torrent".to_owned(),
                Source::File(_) => self
                    .title
                    .rsplit_once('.')
                    .filter(|(_, ext)| !ext.is_empty() && ext.len() <= 8)
                    .map(|(_, ext)| format!("{} file", ext.to_ascii_uppercase()))
                    .unwrap_or_else(|| "File".to_owned()),
            };
            summary.child(div().flex().child(name)).child(
                details
                    .child(format!(
                        "{}  ·  {kind}",
                        format_bytes(self.total.max(self.received))
                    ))
                    .when(self.up > 0, |el| {
                        el.child(format!("↑ {}", format_speed(self.up)))
                    }),
            )
        } else {
            let paused = self.paused();
            let progress = if self.total > 0 {
                format!("{:.0}%", self.fraction * 100.)
            } else {
                String::new()
            };
            let size = if self.total > 0 {
                format!("{received} of {}", format_bytes(self.total))
            } else {
                format!("{received} received")
            };
            let color = if paused {
                theme.paused_bar
            } else if self.color == theme.accent_text {
                theme.chart_5
            } else {
                self.color
            };
            summary
                .child(
                    div().flex().items_center().gap(px(12.)).child(name).child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if paused {
                                theme.muted_foreground
                            } else {
                                self.color
                            })
                            .child(progress),
                    ),
                )
                .child(DownloadsPage::progress_bar(
                    progress_id,
                    SharedString::from(format!("{} progress", self.title)),
                    self.fraction,
                    color,
                    theme,
                ))
                .child(
                    details
                        .child(div().min_w_0().flex_1().truncate().child(size))
                        .when(self.up > 0, |el| {
                            el.child(format!("↑ {}", format_speed(self.up)))
                        })
                        .when(self.down > 0 && !paused, |el| {
                            el.child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.accent_text)
                                    .child(format_speed(self.down)),
                            )
                        })
                        .when(self.down == 0 || self.status != "Downloading", |el| {
                            el.child(crate::ui::status_text(self.status, self.color))
                        })
                        .when(
                            self.eta.is_some_and(|seconds| seconds > 0) && !paused,
                            |el| el.child(format!("·  {} left", format_eta(self.eta))),
                        ),
                )
        };
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(18.))
            .pl(px(5.))
            .pr(px(18.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .w(px(50.))
                    .child(crate::ui::file_art(
                        self.title,
                        self.icon,
                        if completed { 43. } else { 50. },
                        theme,
                    )),
            )
            .child(content)
            .when(completed, |el| {
                el.child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .items_center()
                        .text_color(self.color)
                        .child(
                            svg()
                                .path("visuals/done.svg")
                                .size(px(17.))
                                .text_color(self.color),
                        )
                        .child(self.status),
                )
            })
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
        let selected_bg = theme.accent_text.opacity(0.14);
        let table = page.is_table();
        let completed = self.completed();
        let shortcut = self.shortcut(&id, table, theme, cx);
        let menu_key = key.clone();
        let menu_id = SharedString::from(format!("commands-{id}"));
        let page_handle = cx.entity().downgrade();
        let row_id = id.clone();
        let row_menu_id = id.clone();
        let more_owner = page_handle.clone();
        let more_key = key.clone();
        let line = div()
            .id(SharedString::from(id))
            .debug_selector(move || row_id.clone())
            .role(gpui::Role::ListBoxOption)
            .aria_selected(selected)
            .cursor_pointer()
            .relative()
            .flex()
            .items_center()
            .h(px(if table {
                46.
            } else if completed {
                71.
            } else {
                98.
            }))
            .rounded(px(9.))
            .flex_shrink_0()
            .text_size(px(13.))
            .when(!selected, |el| {
                el.hover(|style| style.bg(theme.muted))
                    .active(|style| style.bg(theme.surface_hover))
            })
            .child(if table {
                self.table_cells(columns, progress_id, theme)
            } else {
                self.list_cells(completed, progress_id, theme)
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(QUICK_ACTION_WIDTH))
                    .flex_shrink_0()
                    .child(shortcut)
                    .child(
                        Button::new(SharedString::from(format!("more-{row_menu_id}")))
                            .ghost()
                            .small()
                            .icon(Icon::empty().path("visuals/more.svg"))
                            .tooltip("More actions")
                            .accessibility_label("More actions")
                            .dropdown_menu_with_anchor(
                                gpui::Anchor::TopRight,
                                move |menu, window, cx| {
                                    actions::context_menu(menu, &more_owner, &more_key, window, cx)
                                },
                            ),
                    ),
            )
            .on_click(
                cx.listener(move |page, event: &gpui::ClickEvent, window, cx| {
                    page.queue_focus.focus(window, cx);
                    page.selected = Some(key.clone());
                    page.confirm_remove = None;
                    if event.click_count() == 2
                        && let Some(command) = page.source(&key).and_then(|source| source.reveal())
                    {
                        page.run_command(&key, command, window, cx);
                    }
                    cx.notify();
                }),
            )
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
            .child(div().id(menu_id).flex_shrink_0().child(line).context_menu(
                move |menu, window, cx| {
                    actions::context_menu(menu, &page_handle, &menu_key, window, cx)
                },
            ))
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

fn removal_prompt(status: Option<DownloadStatus>) -> &'static str {
    match status {
        None | Some(DownloadStatus::Completed) => "Remove this item?",
        Some(_) => "Both choices permanently discard partial downloads.",
    }
}

#[test]
fn removal_warns_before_discarding_unfinished_downloads() {
    use DownloadStatus::*;
    for status in [Queued, Downloading, Paused, Failed, Cancelled] {
        assert_eq!(
            removal_prompt(Some(status)),
            "Both choices permanently discard partial downloads."
        );
    }
    assert_eq!(removal_prompt(Some(Completed)), "Remove this item?");
    assert_eq!(removal_prompt(None), "Remove this item?");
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
