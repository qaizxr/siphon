//! Library page: history records with inline filters, search, and stats.

use gpui::{
    AppContext as _, Context, Entity, Focusable, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use siphon_core::prefs::{self, HistoryRecord};

use crate::theme::{Palette, palette};
use crate::ui::{format_bytes, format_when, status_text};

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
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search library"));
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
        cx.notify();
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
        let show_counts = total > 0 && crate::shell::workspace_width(window, cx) >= px(900.);
        let workspace = f32::from(crate::shell::workspace_width(window, cx));
        let search_width = (workspace * 0.24).clamp(150., 260.);
        let search = div()
            .debug_selector(|| "library-search".into())
            .w(px(search_width))
            .flex_shrink_0()
            .min_w(px(0.))
            .flex()
            .child(
                crate::ui::text_input(Input::new(&self.query).cleanable(true), theme)
                    .prefix(crate::ui::input_icon("icons/search.svg", 16., theme))
                    .w_full(),
            );
        let filters = crate::ui::segment_strip(theme)
            .debug_selector(|| "library-filters".into())
            .flex_shrink_0()
            .children(KindFilter::ALL.into_iter().map(|filter| {
                let label = filter.label();
                let selected = self.filter == filter;
                let button = crate::ui::choice_button(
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
                .focus_visible(|style| {
                    style
                        .bg(theme.control_selected)
                        .text_color(theme.accent_text)
                })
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
                });
                crate::ui::animated_segment(
                    button,
                    ("library-filter", filter as usize),
                    selected,
                    theme,
                )
            }));
        let heading = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .min_w(px(0.))
            .gap(px(8.))
            .child(crate::ui::section_heading("Recent files", None, theme))
            .child(div().flex_1())
            .child(
                crate::ui::window_plain_action_button(
                    "library-download-history",
                    crate::ui::icon_label("visuals/history.svg", "Download history"),
                    theme,
                    cx,
                    |_, window, cx| {
                        window.dispatch_action(Box::new(crate::shell::DownloadHistory), cx);
                    },
                )
                .debug_selector(|| "library-download-history".into()),
            );
        crate::ui::pane()
            .bg(theme.background)
            .text_color(theme.foreground)
            .p(px(16.))
            .px(crate::ui::page_inset(window, cx))
            .gap(px(16.))
            .child(crate::ui::page_header_row("Library", "", search, theme))
            .when(total > 0, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_shrink_0()
                        .min_w(px(0.))
                        .gap(px(8.))
                        .child(filters),
                )
            })
            .when_some(self.error.clone(), |el, error| {
                el.child(crate::ui::error_line(error, theme))
            })
            .child(
                crate::ui::page_frame("library-scroll", theme)
                    .p(px(0.))
                    .gap(px(12.))
                    .when(total == 0, |el| {
                        el.child(
                            crate::ui::welcome(
                                crate::ui::art::Scene::Folder,
                                window.viewport_size().height < px(640.),
                                "Your library is empty",
                                "Your downloads and local transfers will appear here.",
                                theme,
                            )
                            .child(
                                crate::ui::window_action_button(
                                    "library-add",
                                    crate::ui::icon_label("visuals/downloads.svg", "New download"),
                                    true,
                                    theme,
                                    cx,
                                    |_, window, cx| {
                                        window.dispatch_action(
                                            Box::new(crate::shell::FocusLinkInput),
                                            cx,
                                        )
                                    },
                                )
                                .mt(px(10.))
                                .debug_selector(|| "library-add".into()),
                            ),
                        )
                    })
                    .when(total > 0, |el| {
                        el.child(heading).child(
                            crate::ui::group_frame(theme)
                                .debug_selector(|| "library-results".into())
                                .flex()
                                .flex_col()
                                .flex_shrink_0()
                                .min_w(px(0.))
                                .px(px(20.))
                                .child(if filtered.is_empty() {
                                    no_matches(theme, cx).into_any_element()
                                } else {
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_shrink_0()
                                        .children(filtered.iter().enumerate().map(
                                            |(index, record)| {
                                                div()
                                                    .when(index > 0, |el| {
                                                        el.border_t_1().border_color(theme.border)
                                                    })
                                                    .child(record_row(
                                                        record,
                                                        theme,
                                                        cx,
                                                        |page, path, cx| {
                                                            page.error =
                                                                siphon_core::platform::open_path(
                                                                    path,
                                                                )
                                                                .err()
                                                                .map(Into::into);
                                                            cx.notify();
                                                        },
                                                    ))
                                            },
                                        ))
                                        .into_any_element()
                                }),
                        )
                    })
                    .map(|frame| crate::ui::with_scrollbar(frame, window, cx)),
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
    let meta = if record.bytes > 0 {
        format!("{} · {kind_label}", format_bytes(record.bytes))
    } else {
        kind_label.to_string()
    };
    let when = format_when(record.when);
    let status = record.status.as_str();
    let status_color = if status == "failed" {
        theme.destructive
    } else if status == "completed" {
        theme.success
    } else {
        theme.muted_foreground
    };
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(14.))
        .flex_shrink_0()
        .min_w_0()
        .min_h(px(68.))
        .py(px(14.))
        .hover(|style| style.bg(theme.surface_hover.opacity(0.35)))
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(14.))
                .child(crate::ui::file_art(&record.title, icon, 40., theme))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(15.5))
                                .line_height(px(21.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(record.title.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.))
                                .line_height(px(18.))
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
                .gap(px(12.))
                .when(status != "completed", |el| {
                    el.child(status_text(format_status(status), status_color))
                })
                .when(!when.is_empty() && when != "—", |el| {
                    el.child(
                        div()
                            .whitespace_nowrap()
                            .text_size(px(13.))
                            .text_color(theme.muted_foreground)
                            .child(when),
                    )
                })
                .when_some(record.destination.clone(), |el, destination| {
                    let selector = format!("open-{}", record.id);
                    el.child(
                        crate::ui::icon_tool_button(
                            SharedString::from(format!("open-{}", record.id)),
                            "icons/folder-open.svg",
                            "Open",
                            theme,
                            cx,
                            move |page, cx| {
                                open(page, &destination, cx);
                            },
                        )
                        .debug_selector(move || selector.clone()),
                    )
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
