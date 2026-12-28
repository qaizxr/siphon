//! Library page: history records with inline filters, search, and stats.

use gpui::{
    AppContext as _, Context, Entity, Focusable, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use siphon_core::prefs::{self, HistoryRecord};

use crate::theme::{Palette, palette};
use crate::ui::{format_bytes, format_when, row_icon, status_text};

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
                if page.records.is_empty() {
                    page.confirm_clear = false;
                }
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

    fn filtered(&self, query: &str) -> Vec<&HistoryRecord> {
        let q = query.trim().to_lowercase();
        self.records
            .iter()
            .filter(|record| self.filter.matches(record) && matches_history(record, &q))
            .collect()
    }

    fn clear_actions(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .gap(px(8.))
            .when(!self.confirm_clear, |el| {
                el.child(
                    crate::ui::ghost_danger_button(
                        "clear-library-history",
                        "Clear history",
                        theme,
                        cx,
                        |page, cx| {
                            page.confirm_clear = true;
                            cx.notify();
                        },
                    )
                    .debug_selector(|| "clear-library-history".into()),
                )
            })
            .when(self.confirm_clear, |el| {
                el.child(
                    crate::ui::action_button(
                        "cancel-clear-library",
                        "Cancel",
                        false,
                        theme,
                        cx,
                        |page, cx| {
                            page.confirm_clear = false;
                            cx.notify();
                        },
                    )
                    .debug_selector(|| "cancel-clear-library".into()),
                )
                .child(
                    crate::ui::destructive_button(
                        "confirm-clear-library",
                        crate::ui::icon_label("icons/delete.svg", "Clear all history"),
                        theme,
                        cx,
                        Self::clear_history,
                    )
                    .debug_selector(|| "confirm-clear-library".into()),
                )
            })
    }
}

impl Render for LibraryPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = palette();
        let filtered = self.filtered(&self.query_text);
        let total = self.records.len();
        let show_counts = total > 0 && crate::shell::workspace_width(window) >= px(900.);
        let filters = crate::ui::segment_strip(theme)
            .debug_selector(|| "library-filters".into())
            .flex_shrink_0()
            .children(KindFilter::ALL.into_iter().map(|filter| {
                let label = filter.label();
                let selected = self.filter == filter;
                crate::ui::choice_button(
                    SharedString::from(format!("filter-{label}")),
                    label,
                    selected,
                    theme,
                    cx,
                    move |page, cx| {
                        page.filter = filter;
                        cx.notify();
                    },
                )
                .debug_selector(move || format!("library-{label}"))
                .role(gpui::Role::Button)
                .aria_label(label)
                .aria_selected(selected)
                .tab_index(0)
                .focus_visible(|style| style.bg(theme.control_selected).text_color(theme.primary))
                .h(px(28.))
                .when(show_counts, |el| {
                    el.child(
                        crate::ui::label(
                            self.records
                                .iter()
                                .filter(|r| filter.matches(r))
                                .count()
                                .to_string(),
                        )
                        .text_color(theme.muted_foreground),
                    )
                })
            }));
        crate::ui::pane()
            .bg(theme.background)
            .text_color(theme.foreground)
            .p(px(16.))
            .gap(px(16.))
            .child(
                crate::ui::toolbar(theme)
                    // Keep search adjacent to the filters, as on Downloads.
                    .min_h(px(0.))
                    .p(px(0.))
                    .bg(theme.background)
                    .border_b_0()
                    .gap(px(8.))
                    .items_center()
                    .child(filters)
                    .child(
                        div()
                            .debug_selector(|| "library-search".into())
                            .flex_1()
                            .max_w(px(320.))
                            .ml_auto()
                            .min_w_0()
                            .flex()
                            .child(
                                crate::ui::text_input(Input::new(&self.query), theme)
                                    .prefix(crate::ui::input_icon("icons/search.svg", 14., theme))
                                    .w_full()
                                    .max_w(px(320.)),
                            ),
                    ),
            )
            .when_some(self.error.clone(), |el, error| {
                el.child(crate::ui::error_line(error, theme))
            })
            .child(
                crate::ui::page_frame("library-scroll", theme)
                    .debug_selector(|| "library-results".into())
                    .rounded(px(crate::ui::GROUP_RADIUS))
                    .border_1()
                    .border_color(theme.control_border)
                    .p(px(0.))
                    .gap(px(0.))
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
                            .flex()
                            .flex_col()
                            .flex_shrink_0()
                            .children(filtered.iter().map(|record| {
                                record_row(record, theme, cx, |page, path, cx| {
                                    page.error = siphon_core::platform::open_path(path)
                                        .err()
                                        .map(Into::into);
                                    cx.notify();
                                })
                            }))
                            .into_any_element()
                    }),
            )
            .when(total > 0, |el| {
                let completed = self
                    .records
                    .iter()
                    .filter(|record| record.status == "completed")
                    .count();
                let bytes = self
                    .records
                    .iter()
                    .fold(0u64, |sum, record| sum.saturating_add(record.bytes));
                let count = if filtered.len() == total {
                    format!("{total} {}", if total == 1 { "item" } else { "items" })
                } else {
                    format!("{} of {total} items", filtered.len())
                };
                el.child(
                    crate::ui::status_bar(theme)
                        .bg(theme.background)
                        .border_t_0()
                        .px(px(0.))
                        .gap(px(16.))
                        .justify_between()
                        .child(status_text(
                            format!("{count} · {completed} completed · {}", format_bytes(bytes)),
                            theme.muted_foreground,
                        ))
                        .child(self.clear_actions(theme, cx)),
                )
            })
    }
}

/// Both history views accept the displayed type as well as the original transfer kind.
pub(crate) fn matches_history(record: &HistoryRecord, query: &str) -> bool {
    query.is_empty()
        || [
            record.title.as_str(),
            &record.detail,
            &record.kind,
            kind_meta(record).0,
            &record.status,
            record.destination.as_deref().unwrap_or_default(),
        ]
        .iter()
        .any(|value| value.to_lowercase().contains(query))
}

pub(crate) fn record_row<T: 'static>(
    record: &HistoryRecord,
    theme: &Palette,
    cx: &mut Context<T>,
    open: impl Fn(&mut T, &str, &mut Context<T>) + 'static,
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
        .flex_shrink_0()
        .py(px(10.))
        .px(px(12.))
        .border_b_1()
        .border_color(theme.border)
        .hover(|style| style.bg(theme.surface_hover.opacity(0.35)))
        .child(
            div()
                .flex()
                .flex_1()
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
                            open(page, &destination, cx);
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

#[cfg(test)]
pub(crate) fn test_record(kind: &str, title: &str) -> HistoryRecord {
    HistoryRecord {
        id: title.into(),
        kind: kind.into(),
        title: title.into(),
        detail: String::new(),
        bytes: 1024,
        status: "completed".into(),
        destination: Some(format!("Downloads/{title}")),
        duration_secs: 1.,
        when: 1,
    }
}

#[gpui::test]
async fn inline_filters_combine_with_search_and_clear_requires_confirmation(
    cx: &mut gpui::TestAppContext,
) {
    let window = cx
        .update(|cx| {
            gpui_component::init(cx);
            cx.open_window(Default::default(), |window, cx| {
                cx.new(|cx| LibraryPage::new(window, cx))
            })
        })
        .await
        .unwrap();
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    let page = window.root(&mut cx).unwrap();
    page.update_in(&mut cx, |page, window, cx| {
        page.records = vec![
            test_record("lan-send", "Photo.jpg"),
            test_record("file", "Photo.png"),
            test_record("torrent", "Archive.zip"),
        ];
        page.query
            .update(cx, |input, cx| input.set_value(" PHOTO ", window, cx));
    });
    for width in [744., 760., 1180.] {
        page.update_in(&mut cx, |page, _window, cx| {
            page.filter = KindFilter::All;
            page.confirm_clear = false;
            cx.notify();
        });
        cx.simulate_resize(gpui::size(px(width), px(460.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let results = cx.debug_bounds("library-results").unwrap();
        let track = cx.debug_bounds("library-filters").unwrap();
        assert_eq!(
            cx.debug_bounds("library-search").unwrap().right(),
            results.right()
        );
        let all = cx.debug_bounds("library-All").unwrap();
        let lan = cx.debug_bounds("library-LAN").unwrap();
        assert!(results.size.width >= px(width - 32.));
        assert_eq!(lan.top(), all.top());
        assert!(track.left() < all.left() && lan.right() < track.right());
        assert!(track.top() < all.top() && lan.bottom() < track.bottom());
        assert!(track.bottom() <= results.top() && track.right() < px(width - 160.));
        cx.simulate_click(lan.center(), Default::default());
        page.read_with(&cx, |page, _| {
            let records = page.filtered(&page.query_text);
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].title, "Photo.jpg");
            assert_eq!(page.filtered("sent").len(), 1);
            assert!(page.filtered("Archive").is_empty());
        });
        let clear = cx.debug_bounds("clear-library-history").unwrap();
        cx.simulate_click(clear.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let confirm = cx.debug_bounds("confirm-clear-library").unwrap();
        assert!(confirm.right() <= px(width) && confirm.bottom() <= px(460.));
        let cancel = cx.debug_bounds("cancel-clear-library").unwrap();
        cx.simulate_click(cancel.center(), Default::default());
        assert!(page.read_with(&cx, |page, _| !page.confirm_clear
            && page.records.len() == 3));
    }
}
