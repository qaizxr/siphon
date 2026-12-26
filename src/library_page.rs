//! Library page: history records with sidebar filters, search, and stats.

use gpui::{
    AppContext as _, Context, Entity, Focusable, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use siphon_core::prefs::{self, HistoryRecord};

use crate::theme::{Palette, palette};
use crate::ui::{format_bytes, format_when, page_header, row_icon, status_text};

#[derive(Clone, Copy, PartialEq, Eq)]
enum KindFilter {
    All,
    File,
    Media,
    Torrent,
    Lan,
}

fn is_media_record(record: &HistoryRecord) -> bool {
    let kind = record.kind.to_lowercase();
    let detail = record.detail.to_lowercase();
    kind.contains("media") || kind.contains("video") || detail.contains("media")
}

impl KindFilter {
    const ALL: [KindFilter; 5] = [
        KindFilter::All,
        KindFilter::File,
        KindFilter::Media,
        KindFilter::Torrent,
        KindFilter::Lan,
    ];

    fn label(self) -> &'static str {
        match self {
            KindFilter::All => "All",
            KindFilter::File => "Files",
            KindFilter::Media => "Media",
            KindFilter::Torrent => "Torrents",
            KindFilter::Lan => "LAN",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            KindFilter::All => "icons/library.svg",
            KindFilter::File => "icons/file.svg",
            KindFilter::Media => "icons/clapperboard.svg",
            KindFilter::Torrent => "icons/magnet.svg",
            KindFilter::Lan => "icons/transfer.svg",
        }
    }

    fn matches(self, record: &HistoryRecord) -> bool {
        let kind = record.kind.to_lowercase();
        let is_media = is_media_record(record);
        match self {
            KindFilter::All => true,
            KindFilter::Media => is_media,
            KindFilter::Torrent => kind.contains("torrent"),
            KindFilter::Lan => kind.contains("lan"),
            KindFilter::File => !is_media && !kind.contains("torrent") && !kind.contains("lan"),
        }
    }
}

fn kind_meta(record: &HistoryRecord) -> (&'static str, &'static str) {
    let lower = record.kind.to_lowercase();
    if is_media_record(record) {
        ("Media", "icons/clapperboard.svg")
    } else if lower.contains("torrent") {
        ("Torrent", "icons/magnet.svg")
    } else if lower.contains("lan") {
        (
            if lower.contains("send") {
                "Sent"
            } else {
                "Received"
            },
            "icons/transfer.svg",
        )
    } else {
        ("File", "icons/file.svg")
    }
}

fn format_status(status: &str) -> String {
    let mut chars = status.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

pub struct LibraryPage {
    records: Vec<HistoryRecord>,
    filter: KindFilter,
    query: Entity<InputState>,
    query_text: String,
    confirm_clear: bool,
    error: Option<SharedString>,
}

impl LibraryPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search library (Ctrl+F)"));
        cx.subscribe(&query, |page, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                page.query_text = page.query.read(cx).value().to_string();
                cx.notify();
            }
        })
        .detach();

        crate::ui::subscribe_events(
            cx,
            &["history-updated", "prefs-updated"],
            |page, _payload, cx| {
                page.records = prefs::snapshot().history;
                cx.notify();
            },
        );

        Self {
            records: prefs::snapshot().history,
            filter: KindFilter::All,
            query,
            query_text: String::new(),
            confirm_clear: false,
            error: None,
        }
    }

    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.read(cx).focus_handle(cx).focus(window, cx);
    }

    fn clear_history(&mut self, cx: &mut Context<Self>) {
        match prefs::update(|current| current.history.clear()) {
            Ok(updated) => {
                self.records = updated.history;
                self.confirm_clear = false;
                self.error = None;
            }
            Err(err) => self.error = Some(err.into()),
        }
        cx.notify();
    }

    fn filtered(&self, query: &str) -> Vec<HistoryRecord> {
        let q = query.trim().to_lowercase();
        self.records
            .iter()
            .filter(|record| {
                self.filter.matches(record)
                    && (q.is_empty()
                        || record.title.to_lowercase().contains(&q)
                        || record.detail.to_lowercase().contains(&q)
                        || record.kind.to_lowercase().contains(&q))
            })
            .cloned()
            .collect()
    }
}

impl Render for LibraryPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = palette();
        let filtered = self.filtered(&self.query_text);

        let mut total_bytes = 0u64;
        let mut completed = 0usize;
        for record in &self.records {
            if record.bytes > 0 {
                total_bytes += record.bytes;
            }
            if record.status == "completed" {
                completed += 1;
            }
        }

        let sidebar_actions = if self.records.is_empty() {
            div().into_any_element()
        } else if self.confirm_clear {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    crate::ui::stop_button(
                        "confirm-clear-library",
                        crate::ui::icon_label("icons/delete.svg", "Confirm"),
                        theme,
                        cx,
                        |this, cx| this.clear_history(cx),
                    )
                    .flex_1(),
                )
                .child(
                    crate::ui::action_button(
                        "cancel-clear-library",
                        "Cancel",
                        false,
                        theme,
                        cx,
                        |this, cx| {
                            this.confirm_clear = false;
                            cx.notify();
                        },
                    )
                    .flex_1(),
                )
                .into_any_element()
        } else {
            crate::ui::action_button(
                "clear-library-history",
                "Clear history",
                false,
                theme,
                cx,
                |this, cx| {
                    this.confirm_clear = true;
                    cx.notify();
                },
            )
            .w_full()
            .into_any_element()
        };

        let sidebar = crate::ui::sidebar_shell(theme)
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(48.))
                    .px(px(12.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        crate::ui::text_input(Input::new(&self.query), theme)
                            .prefix(crate::ui::input_icon("icons/search.svg", 14., theme))
                            .w_full(),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .gap(px(2.))
                    .p(px(12.))
                    .child(crate::ui::sidebar_heading("Categories", theme))
                    .children(
                        KindFilter::ALL
                            .into_iter()
                            .enumerate()
                            .map(|(idx, filter)| {
                                let active = self.filter == filter;
                                let count =
                                    self.records.iter().filter(|r| filter.matches(r)).count();
                                crate::ui::sidebar_nav_row(
                                    SharedString::from(format!("filter-{}", filter.label())),
                                    ("spring-library-filter", idx),
                                    Some(filter.icon()),
                                    filter.label(),
                                    Some(count.to_string()),
                                    active,
                                    false,
                                    theme,
                                    cx.listener(move |page, _, _, cx| {
                                        page.filter = filter;
                                        cx.notify();
                                    }),
                                    None,
                                )
                            }),
                    ),
            )
            .when(!self.records.is_empty(), |el| {
                el.child(
                    crate::ui::sidebar_footer(theme)
                        .flex_col()
                        .items_stretch()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .text_size(px(11.))
                                .text_color(theme.muted_foreground)
                                .child(format!("{completed} completed"))
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                        .child(format_bytes(total_bytes)),
                                ),
                        )
                        .child(sidebar_actions),
                )
            });

        let results = (filtered.len() != self.records.len()).then(|| {
            status_text(
                format!("{} of {} items", filtered.len(), self.records.len()),
                theme.muted_foreground,
            )
            .into_any_element()
        });

        div()
            .flex()
            .flex_row()
            .size_full()
            .min_h_0()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(13.))
            .child(sidebar)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .when_some(self.error.clone(), |el, error| {
                        el.child(
                            div()
                                .px(px(28.))
                                .pt(px(14.))
                                .child(crate::ui::error_line(error, theme)),
                        )
                    })
                    .child(
                        crate::ui::page_frame("library-scroll", theme)
                            .px(px(28.))
                            .py(px(22.))
                            .gap(px(18.))
                            .child(page_header("Library", None, results, theme))
                            .child(if self.records.is_empty() {
                                crate::ui::empty_state(
                                    "Your library is empty",
                                    "Downloads and local transfers appear here automatically.",
                                    theme,
                                )
                                .into_any_element()
                            } else if filtered.is_empty() {
                                no_matches(theme, cx).into_any_element()
                            } else {
                                div()
                                    .border_b_1()
                                    .border_color(theme.border)
                                    .overflow_hidden()
                                    .child(crate::ui::item_list(
                                        theme,
                                        filtered.iter().map(|record| record_row(record, theme, cx)),
                                    ))
                                    .into_any_element()
                            }),
                    ),
            )
    }
}

fn record_row(
    record: &HistoryRecord,
    theme: &Palette,
    cx: &mut Context<LibraryPage>,
) -> gpui::AnyElement {
    let (kind_label, icon) = kind_meta(record);
    let mut meta = kind_label.to_string();
    if record.bytes > 0 {
        meta.push_str(&format!(" · {}", format_bytes(record.bytes)));
    }
    let when = format_when(record.when);
    if !when.is_empty() {
        meta.push_str(&format!(" · {when}"));
    }

    let status_color = if record.status == "failed" {
        theme.destructive
    } else if record.status == "completed" {
        theme.success
    } else {
        theme.muted_foreground
    };
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .px(px(16.))
        .py(px(11.))
        .hover(|style| style.bg(theme.surface_hover.opacity(0.35)))
        .child(
            div()
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(12.))
                .child(row_icon(icon, theme))
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(record.title.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .child(meta),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(10.))
                .child(status_text(format_status(&record.status), status_color))
                .when_some(record.destination.clone(), |el, destination| {
                    el.child(crate::ui::action_button(
                        SharedString::from(format!("open-{}", record.id)),
                        crate::ui::icon_label("icons/folder-open.svg", "Open"),
                        false,
                        theme,
                        cx,
                        move |page, cx| {
                            page.error = siphon_core::platform::open_path(&destination)
                                .err()
                                .map(Into::into);
                            cx.notify();
                        },
                    ))
                }),
        )
        .into_any_element()
}

fn no_matches(theme: &Palette, cx: &mut Context<LibraryPage>) -> impl IntoElement {
    crate::ui::empty_state(
        "No matching items",
        "Try a different search or filter.",
        theme,
    )
    .child(crate::ui::window_action_button(
        "clear-filter",
        "Clear filter",
        false,
        theme,
        cx,
        |this, window, cx| {
            this.filter = KindFilter::All;
            this.query_text.clear();
            this.query
                .update(cx, |state, cx| state.set_value("", window, cx));
            cx.notify();
        },
    ))
}
