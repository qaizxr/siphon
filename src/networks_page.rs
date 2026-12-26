//! Networks page: multi-network bandwidth merging with compact sidebar and
//! full-width adapter controls.

use std::collections::HashMap;

use gpui::{
    Context, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, Styled, Window, div, prelude::FluentBuilder, px,
};
use siphon_core::adapters::{self, Adapter, AdapterThroughput};
use siphon_core::prefs::{self, Prefs};

use crate::theme::{Palette, palette};
use crate::ui::{action_button, format_speed, icon_label, page_header, row_icon, toggle};

fn adapter_kind(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "wifi" => ("Wi-Fi", "icons/wifi.svg"),
        "ethernet" => ("Ethernet", "icons/ethernet.svg"),
        "thunderbolt" => ("Thunderbolt", "icons/thunderbolt.svg"),
        "mobile" => ("Mobile", "icons/mobile.svg"),
        "usb" => ("USB", "icons/networks.svg"),
        _ => ("Network", "icons/networks.svg"),
    }
}

fn adapter_order(kind: &str) -> u8 {
    match kind {
        "ethernet" => 0,
        "thunderbolt" => 1,
        "wifi" => 2,
        _ => 3,
    }
}

fn is_disabled(adapter: &Adapter, disabled: &[String]) -> bool {
    adapters::is_disabled(adapter, disabled)
}

pub struct NetworksPage {
    adapters: Vec<Adapter>,
    throughput: Vec<AdapterThroughput>,
    prefs: Prefs,
    saving: bool,
    error: Option<SharedString>,
}

impl NetworksPage {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::ui::subscribe_events(cx, &["prefs-updated"], |page, _payload, cx| {
            page.prefs = prefs::snapshot();
            cx.notify();
        });

        // Initial async load + live throughput once a second on a background
        // thread so Win32 adapter queries never block the UI thread.
        cx.spawn(async move |this, cx| {
            let mut first = true;
            loop {
                if !first {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(1))
                        .await;
                }
                first = false;
                let (adapters, throughput) = cx
                    .background_executor()
                    .spawn(async {
                        let adapters = adapters::list().unwrap_or_default();
                        let throughput = adapters::throughput().unwrap_or_default();
                        (adapters, throughput)
                    })
                    .await;
                if this
                    .update(cx, |page, cx| {
                        let tp_changed = page
                            .throughput
                            .iter()
                            .map(|entry| (&entry.id, entry.rx_bps, entry.tx_bps))
                            .ne(throughput
                                .iter()
                                .map(|entry| (&entry.id, entry.rx_bps, entry.tx_bps)));
                        let meta_changed = page
                            .adapters
                            .iter()
                            .map(|a| (&a.id, &a.name, &a.ip, &a.speed_label))
                            .ne(adapters
                                .iter()
                                .map(|a| (&a.id, &a.name, &a.ip, &a.speed_label)));
                        page.adapters = adapters;
                        page.throughput = throughput;
                        if tp_changed || meta_changed {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        Self {
            adapters: Vec::new(),
            throughput: Vec::new(),
            prefs: prefs::snapshot(),
            saving: false,
            error: None,
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        cx.spawn(async move |this, cx| {
            let (adapters, throughput) = cx
                .background_executor()
                .spawn(async {
                    let adapters = adapters::refresh().unwrap_or_default();
                    let throughput = adapters::throughput().unwrap_or_default();
                    (adapters, throughput)
                })
                .await;
            this.update(cx, |page, cx| {
                page.adapters = adapters;
                page.throughput = throughput;
                page.prefs = prefs::snapshot();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn toggle(&mut self, adapter: &Adapter, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let currently_active = !is_disabled(adapter, &self.prefs.disabled_adapters);
        let enable = !currently_active;
        let id = adapter.id.clone();
        let ip = adapter.ip.clone();
        // Optimistic update so the switch responds immediately without waiting for disk fsync.
        if enable {
            let legacy = format!("{}|{}", adapter.name, adapter.ip);
            self.prefs
                .disabled_adapters
                .retain(|k| k != &id && k != &ip && k != &legacy);
        } else if !self.prefs.disabled_adapters.contains(&id) {
            self.prefs.disabled_adapters.push(id.clone());
        }
        self.saving = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { prefs::set_adapter_enabled(&id, &ip, enable) })
                .await;
            this.update(cx, |page, cx| {
                page.saving = false;
                match result {
                    Ok(saved) => {
                        page.prefs = saved;
                        page.error = None;
                    }
                    Err(err) => {
                        page.prefs = prefs::snapshot();
                        page.error = Some(err.into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn sorted_adapters(&self) -> Vec<Adapter> {
        let mut sorted = self.adapters.clone();
        sorted.sort_by(|a, b| {
            adapter_order(&a.kind)
                .cmp(&adapter_order(&b.kind))
                .then(b.speed.cmp(&a.speed))
                .then(a.name.cmp(&b.name))
                .then(a.id.cmp(&b.id))
        });
        sorted
    }

    /// Number of currently enabled adapters participating in network merging.
    pub fn enabled_count(&self) -> usize {
        self.adapters
            .iter()
            .filter(|adapter| !is_disabled(adapter, &self.prefs.disabled_adapters))
            .count()
    }
}

impl Render for NetworksPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = palette();
        let disabled = self.prefs.disabled_adapters.clone();
        let throughput: HashMap<String, u64> = self
            .throughput
            .iter()
            .map(|entry| (entry.id.clone(), entry.rx_bps.saturating_add(entry.tx_bps)))
            .collect();
        let sorted = self.sorted_adapters();
        let enabled_adapters: Vec<&Adapter> = sorted
            .iter()
            .filter(|adapter| !is_disabled(adapter, &disabled))
            .collect();
        let enabled_count = enabled_adapters.len();
        let total = sorted.len();
        let combined_bps: u64 = enabled_adapters
            .iter()
            .map(|adapter| throughput.get(&adapter.id).copied().unwrap_or(0))
            .fold(0u64, u64::saturating_add);
        let combined_link: u64 = enabled_adapters
            .iter()
            .filter(|adapter| adapter.speed > 0 && adapter.speed != u64::MAX)
            .map(|adapter| adapter.speed)
            .fold(0u64, u64::saturating_add);
        let saving = self.saving;
        let has_exclusions = !disabled.is_empty();

        let (status_label, status_color) = if total == 0 {
            ("Offline".to_string(), theme.muted_foreground)
        } else if enabled_count >= 2 {
            (format!("Merging {enabled_count}"), theme.success)
        } else if enabled_count == 1 {
            ("Single link".to_string(), theme.accent_text)
        } else {
            ("All excluded".to_string(), theme.warning)
        };

        let sidebar = crate::ui::sidebar_shell(theme)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .p(px(12.))
                    .child(crate::ui::sidebar_heading("Network merging", theme).pb(px(8.)))
                    .child(sidebar_stat("Status", status_label, status_color, theme))
                    .child(sidebar_stat(
                        "Speed",
                        if enabled_count > 0 && combined_bps > 0 {
                            format_speed(combined_bps)
                        } else {
                            "Idle".into()
                        },
                        if enabled_count > 0 && combined_bps > 0 {
                            theme.accent_text
                        } else {
                            theme.muted_foreground
                        },
                        theme,
                    ))
                    .child(sidebar_stat(
                        "Link",
                        if combined_link > 0 {
                            Adapter::format_speed(combined_link)
                        } else {
                            "—".into()
                        },
                        if combined_link > 0 {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        },
                        theme,
                    ))
                    .child(sidebar_stat(
                        "Adapters",
                        format!("{enabled_count} of {total}"),
                        if enabled_count >= 2 {
                            theme.success
                        } else if enabled_count == 1 {
                            theme.foreground
                        } else {
                            theme.warning
                        },
                        theme,
                    ))
                    .when(has_exclusions, |el| {
                        el.child(
                            div()
                                .mt(px(10.))
                                .pt(px(10.))
                                .border_t_1()
                                .border_color(theme.border)
                                .text_size(px(11.))
                                .text_color(theme.warning)
                                .child("Torrent DHT & LSD paused"),
                        )
                    }),
            )
            .child(
                crate::ui::sidebar_footer(theme).child(
                    action_button(
                        "refresh-adapters",
                        icon_label("icons/refresh.svg", "Refresh"),
                        false,
                        theme,
                        cx,
                        |page, cx| page.refresh(cx),
                    )
                    .w_full(),
                ),
            );

        let main_area = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(theme.background)
            .child(
                crate::ui::page_frame("networks-scroll", theme)
                    .px(px(28.))
                    .py(px(22.))
                    .gap(px(0.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .w_full()
                            .max_w(px(860.))
                            .gap(px(18.))
                            .child(page_header(
                                "Networks",
                                Some("Choose which connections Siphon can use for downloads and torrents."),
                                None,
                                theme,
                            ))
                            .when_some(self.error.clone(), |el, error| {
                                el.child(crate::ui::error_line(error, theme))
                            })
                            .child(if total == 0 {
                                div()
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(crate::ui::empty_state(
                                        "No connected networks",
                                        "Connect to Wi-Fi, Ethernet, or USB tethering, then refresh.",
                                        theme,
                                    ))
                                    .into_any_element()
                            } else {
                                div()
                                    .border_b_1()
                                    .border_color(theme.border)
                                    .overflow_hidden()
                                    .child(crate::ui::item_list(
                                        theme,
                                        sorted.iter().map(|adapter| {
                                            let active = !is_disabled(adapter, &disabled);
                                            let (kind_label, icon) = adapter_kind(&adapter.kind);
                                            let show_name = adapter.name.trim().to_lowercase()
                                                != kind_label.to_lowercase();
                                            let bps =
                                                throughput.get(&adapter.id).copied().unwrap_or(0);
                                            let speed_label = if active && bps > 0 {
                                                if enabled_count >= 2 && combined_bps > 0 {
                                                    let pct = ((bps as f64 / combined_bps as f64)
                                                        * 100.0)
                                                        .round()
                                                        as u64;
                                                    format!("{} ({pct}%)", format_speed(bps))
                                                } else {
                                                    format_speed(bps)
                                                }
                                            } else {
                                                "Idle".into()
                                            };

                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .items_center()
                                                .justify_between()
                                                .gap(px(12.))
                                                .px(px(4.))
                                                .py(px(14.))
                                                .hover(|style| {
                                                    style.bg(theme.surface_hover.opacity(0.35))
                                                })
                                                .child(
                                                    div()
                                                        .flex()
                                                        .min_w(px(178.))
                                                        .flex_1()
                                                        .items_center()
                                                        .gap(px(12.))
                                                        .child(row_icon(icon, theme))
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .min_w_0()
                                                                .flex_col()
                                                                .gap(px(3.))
                                                                .child(
                                                                    div()
                                                                        .truncate()
                                                                        .text_size(px(14.))
                                                                        .font_weight(FontWeight::SEMIBOLD)
                                                                        .text_color(if active {
                                                                            theme.foreground
                                                                        } else {
                                                                            theme.muted_foreground
                                                                        })
                                                                        .child(kind_label),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .truncate()
                                                                        .text_size(px(12.))
                                                                        .text_color(
                                                                            theme.muted_foreground,
                                                                        )
                                                                        .child(if show_name {
                                                                            format!(
                                                                                "{} · {}",
                                                                                adapter.name,
                                                                                adapter.ip
                                                                            )
                                                                        } else {
                                                                            adapter.ip.clone()
                                                                        }),
                                                                ),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_shrink_0()
                                                        .ml_auto()
                                                        .items_center()
                                                        .gap(px(16.))
                                                        .child(row_metric(
                                                            "Throughput",
                                                            speed_label,
                                                            if active && bps > 0 {
                                                                theme.accent_text
                                                            } else {
                                                                theme.muted_foreground
                                                            },
                                                            theme,
                                                        ))
                                                        .child(row_metric(
                                                            "Link",
                                                            if active {
                                                                adapter.speed_label.clone()
                                                            } else {
                                                                "Off".into()
                                                            },
                                                            if active {
                                                                theme.foreground
                                                            } else {
                                                                theme.muted_foreground
                                                            },
                                                            theme,
                                                        ))
                                                        .child(adapter_action(
                                                            active,
                                                            saving,
                                                            theme,
                                                            adapter.clone(),
                                                            cx,
                                                        )),
                                                )
                                                .into_any_element()
                                        }),
                                    ))
                                    .into_any_element()
                            }),
                    ),
            );

        div()
            .flex()
            .flex_row()
            .size_full()
            .min_h_0()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(13.))
            .child(sidebar)
            .child(main_area)
    }
}

fn sidebar_stat(
    label: &'static str,
    value: String,
    value_color: Hsla,
    theme: &Palette,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .py(px(8.))
        .border_t_1()
        .border_color(theme.border)
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(value_color)
                .child(value),
        )
}

fn row_metric(
    label: &'static str,
    value: String,
    value_color: Hsla,
    theme: &Palette,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .items_end()
        .gap(px(2.))
        .min_w(px(76.))
        .flex_shrink_0()
        .child(
            div()
                .text_size(px(11.))
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(
            div()
                .whitespace_nowrap()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(value_color)
                .child(value),
        )
}

fn adapter_action(
    active: bool,
    disabled: bool,
    theme: &Palette,
    adapter: Adapter,
    cx: &mut Context<NetworksPage>,
) -> impl IntoElement {
    let id = format!("switch-{}", adapter.id);
    div()
        .flex()
        .items_center()
        .justify_end()
        .gap(px(8.))
        .min_w(px(76.))
        .child(
            div()
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if active {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .child(if active { "On" } else { "Off" }),
        )
        .child(toggle(id, active, theme, cx, move |page, cx| {
            if !disabled {
                page.toggle(&adapter, cx);
            }
        }))
}
