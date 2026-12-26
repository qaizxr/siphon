//! Live adapter selection and combined network throughput.

use std::collections::HashMap;

use gpui::{
    Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use siphon_core::adapters::{self, Adapter, AdapterThroughput};
use siphon_core::prefs::{self, Prefs};

use crate::theme::{Palette, palette};
use crate::ui::{action_button, format_speed, icon_label, page_frame, row_icon, toggle};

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

const THROUGHPUT_WIDTH: f32 = 162.;
const LINK_WIDTH: f32 = 112.;
const SWITCH_WIDTH: f32 = 80.;

fn column(width: f32) -> gpui::Div {
    div()
        .w(px(width))
        .flex_shrink_0()
        .text_right()
        .whitespace_nowrap()
}

fn traffic_label(bps: u64, combined: Option<u64>) -> String {
    if bps == 0 {
        return "Idle".into();
    }
    let speed = format_speed(bps);
    match combined.filter(|&total| total > 0) {
        Some(total) => format!("{speed} ({:.0}%)", bps as f64 * 100. / total as f64),
        None => speed,
    }
}

impl Render for NetworksPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = palette();
        let disabled = &self.prefs.disabled_adapters;
        let throughput: HashMap<_, _> = self
            .throughput
            .iter()
            .map(|entry| (entry.id.as_str(), entry.rx_bps.saturating_add(entry.tx_bps)))
            .collect();
        let sorted = self.sorted_adapters();
        let enabled = self.enabled_count();
        let total = sorted.len();
        let merging = enabled > 1;
        let combined = merging.then(|| {
            sorted
                .iter()
                .filter(|a| !is_disabled(a, disabled))
                .map(|a| throughput.get(a.id.as_str()).copied().unwrap_or_default())
                .fold(0u64, u64::saturating_add)
        });

        let (status, color) = match (enabled, total) {
            (_, 0) => ("Offline".into(), theme.muted_foreground),
            (0, _) => (format!("0 of {total} enabled"), theme.warning),
            (1, _) => (format!("1 of {total} enabled"), theme.foreground),
            _ => (format!("Merging {enabled} of {total}"), theme.success),
        };
        let summary = div()
            .flex()
            .items_center()
            .gap(px(16.))
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(16.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(color)
                                    .child(status),
                            )
                            .when_some(combined, |el, bps| {
                                let link = sorted
                                    .iter()
                                    .filter(|a| !is_disabled(a, disabled) && a.speed != u64::MAX)
                                    .map(|a| a.speed)
                                    .fold(0u64, u64::saturating_add);
                                el.child(div().debug_selector(|| "networks-combined".into()).child(
                                    format!(
                                        "{} total  ·  {} link",
                                        traffic_label(bps, None),
                                        Adapter::format_speed(link)
                                    ),
                                ))
                            }),
                    )
                    .when(total > 0, |el| {
                        el.child(
                            div()
                                .text_color(theme.muted_foreground)
                                .child("Choose connections for downloads and torrents."),
                        )
                    }),
            )
            .child(
                action_button(
                    "refresh-adapters",
                    icon_label("icons/refresh.svg", "Refresh"),
                    false,
                    theme,
                    cx,
                    |page, cx| page.refresh(cx),
                )
                .tab_index(0)
                .focus_visible(|style| style.border_color(theme.ring))
                .h(px(32.))
                .rounded_full(),
            );

        let mut content = page_frame("networks-scroll", theme)
            .gap(px(16.))
            .p(px(16.))
            .tab_group()
            .child(summary)
            .when(!disabled.is_empty(), |el| {
                el.child(crate::ui::status_text(
                    "Torrent DHT and LSD paused while adapters are excluded",
                    theme.warning,
                ))
            })
            .when_some(self.error.clone(), |el, error| {
                el.child(crate::ui::error_line(error, theme))
            });

        if sorted.is_empty() {
            content = content.child(crate::ui::empty_state(
                "No connected networks",
                "Connect to Wi-Fi, Ethernet, or USB tethering, then refresh.",
                theme,
            ));
        } else {
            content = content.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(16.))
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child(div().flex_1().child("Adapter"))
                            .child(column(THROUGHPUT_WIDTH).child("Throughput"))
                            .child(column(LINK_WIDTH).child("Link speed"))
                            .child(column(SWITCH_WIDTH).child("Enabled")),
                    )
                    .children(sorted.into_iter().map(|adapter| {
                        let active = !is_disabled(&adapter, disabled);
                        let bps = throughput
                            .get(adapter.id.as_str())
                            .copied()
                            .unwrap_or_default();
                        let (kind, icon) = adapter_kind(&adapter.kind);
                        let name = adapter.name.trim();
                        let custom = !name.is_empty() && !name.eq_ignore_ascii_case(kind);
                        let title = if custom {
                            name.to_owned()
                        } else {
                            kind.to_owned()
                        };
                        let detail = if custom {
                            format!("{kind} · {}", adapter.ip)
                        } else {
                            adapter.ip.clone()
                        };

                        div()
                            .debug_selector(|| format!("adapter-row-{}", adapter.id))
                            .flex()
                            .items_center()
                            .gap(px(16.))
                            .py(px(8.))
                            .text_color(if active {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(row_icon(icon, theme))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(14.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(title),
                                            )
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_color(theme.muted_foreground)
                                                    .child(detail),
                                            ),
                                    ),
                            )
                            .child(
                                column(THROUGHPUT_WIDTH)
                                    .debug_selector(|| format!("adapter-throughput-{}", adapter.id))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if active && bps > 0 {
                                        theme.accent_text
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .child(if active {
                                        traffic_label(bps, combined)
                                    } else {
                                        "—".into()
                                    }),
                            )
                            .child(
                                column(LINK_WIDTH)
                                    .debug_selector(|| format!("adapter-link-{}", adapter.id))
                                    .child(adapter.speed_label.clone()),
                            )
                            .child(adapter_action(active, self.saving, theme, adapter, cx))
                    })),
            );
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .child(content)
    }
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
        .id(SharedString::from(format!("action-{id}")))
        .debug_selector(|| id.clone())
        .role(gpui::Role::Group)
        .aria_label(format!("{} {}", adapter.name, adapter.ip))
        .flex()
        .items_center()
        .justify_end()
        .flex_shrink_0()
        .gap(px(8.))
        .w(px(SWITCH_WIDTH))
        .child(crate::ui::label(if active { "On" } else { "Off" }).text_size(px(12.)))
        .child(toggle(id, active, theme, cx, move |page, cx| {
            if !disabled {
                page.toggle(&adapter, cx);
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(id: &str, kind: &str) -> Adapter {
        Adapter {
            id: id.into(),
            name: "An unusually long network adapter name ".repeat(5),
            ip: "192.168.100.101".into(),
            kind: kind.into(),
            prefix: 24,
            broadcast: "192.168.100.255".into(),
            speed: 1_000_000_000,
            speed_label: "1 Gbps".into(),
        }
    }

    #[gpui::test]
    fn full_width_rows_align_and_only_merged_links_show_totals(cx: &mut gpui::TestAppContext) {
        let (page, cx) = cx.add_window_view(|_, _| NetworksPage {
            adapters: vec![adapter("a", "wifi"), adapter("b", "ethernet")],
            throughput: vec![],
            prefs: Prefs::default(),
            saving: false,
            error: None,
        });
        for (width, scale) in [(744., 1.25), (1440., 1.)] {
            cx.simulate_resize(gpui::size(px(width), px(468.)));
            cx.simulate_scale_factor_change(scale);
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(cx.debug_bounds("networks-combined").is_some());
            let row = cx.debug_bounds("adapter-row-a").unwrap();
            let first = cx.debug_bounds("adapter-row-b").unwrap();
            let rate = cx.debug_bounds("adapter-throughput-a").unwrap();
            let link = cx.debug_bounds("adapter-link-a").unwrap();
            let switch = cx.debug_bounds("switch-a").unwrap();
            assert!(first.bottom() <= row.top());
            assert!(
                (row.size.width - px(width - 32.)).abs() <= px(1.),
                "{row:?}"
            );
            assert!(rate.right() < link.left() && link.right() < switch.left());
            assert!((switch.center().y - rate.center().y).abs() <= px(1.));
            assert_eq!(switch.right(), row.right());
            assert_eq!(
                link.right(),
                cx.debug_bounds("adapter-link-b").unwrap().right()
            );
        }

        page.update(cx, |page, cx| {
            page.prefs.disabled_adapters.push("b".into());
            assert_eq!(page.enabled_count(), 1);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("networks-combined").is_none());
        assert!(cx.debug_bounds("switch-b").is_some());
        assert_eq!(traffic_label(256, Some(1024)), "256 B/s (25%)");
        assert_eq!(traffic_label(256, None), "256 B/s");
        assert_eq!(traffic_label(0, Some(0)), "Idle");
    }
}
