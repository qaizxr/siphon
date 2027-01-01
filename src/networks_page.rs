//! Live adapter selection, throughput and enable/disable list.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};

use gpui::{
    Context, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px, svg,
};
use siphon_core::adapters::{self, Adapter, AdapterThroughput};
use siphon_core::prefs::{self, Prefs};

use crate::theme::{Palette, palette};
use crate::ui::{action_button, format_speed, icon_label, page_frame};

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

const HISTORY_LEN: usize = 60;

pub struct NetworksPage {
    history: VecDeque<(u64, u64)>,
    adapters: Vec<Adapter>,
    throughput: Vec<AdapterThroughput>,
    prefs: Prefs,
    saving: bool,
    error: Option<SharedString>,
    active: bool,
    active_wake: Arc<tokio::sync::Notify>,
}

impl NetworksPage {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::ui::subscribe_events(cx, &["prefs-updated"], |page, _payload, cx| {
            page.prefs = prefs::snapshot();
            cx.notify();
        });

        let active_wake = Arc::new(tokio::sync::Notify::new());
        let loop_wake = active_wake.clone();
        // Load once at startup so the sidebar merge count is ready, then poll
        // live throughput only while the Networks tab is visible. Win32 adapter
        // queries run on a background thread so they never block the UI thread.
        cx.spawn(async move |this, cx| {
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
                    page.apply_samples(adapters, throughput, cx);
                })
                .is_err()
            {
                return;
            }

            loop {
                loop {
                    match this.update(cx, |page, _| page.active) {
                        Ok(true) => break,
                        Ok(false) => loop_wake.notified().await,
                        Err(_) => return,
                    }
                }
                while this.update(cx, |page, _| page.active).unwrap_or(false) {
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
                            page.apply_samples(adapters, throughput, cx);
                        })
                        .is_err()
                    {
                        return;
                    }
                    if !this.update(cx, |page, _| page.active).unwrap_or(false) {
                        break;
                    }
                    tokio::select! {
                        _ = cx.background_executor().timer(std::time::Duration::from_secs(1)) => {}
                        _ = loop_wake.notified() => {}
                    }
                }
            }
        })
        .detach();

        Self {
            history: VecDeque::with_capacity(HISTORY_LEN),
            adapters: Vec::new(),
            throughput: Vec::new(),
            prefs: prefs::snapshot(),
            saving: false,
            error: None,
            active: false,
            active_wake,
        }
    }

    pub fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.active == active {
            return;
        }
        self.active = active;
        self.active_wake.notify_one();
        cx.notify();
    }

    fn apply_samples(
        &mut self,
        adapters: Vec<Adapter>,
        throughput: Vec<AdapterThroughput>,
        cx: &mut Context<Self>,
    ) {
        let tp_changed = self
            .throughput
            .iter()
            .map(|entry| (&entry.id, &entry.ip, entry.rx_bps, entry.tx_bps))
            .ne(throughput
                .iter()
                .map(|entry| (&entry.id, &entry.ip, entry.rx_bps, entry.tx_bps)));
        let meta_changed = self
            .adapters
            .iter()
            .map(|a| (&a.id, &a.name, &a.ip, &a.speed_label))
            .ne(adapters
                .iter()
                .map(|a| (&a.id, &a.name, &a.ip, &a.speed_label)));
        self.adapters = adapters;
        self.throughput = throughput;
        let chart_changed = self.record_traffic();
        if tp_changed || meta_changed || chart_changed {
            cx.notify();
        }
    }

    fn rates(&self) -> (u64, u64) {
        self.adapters
            .iter()
            .filter(|adapter| !is_disabled(adapter, &self.prefs.disabled_adapters))
            .filter_map(|adapter| {
                self.throughput
                    .iter()
                    .find(|sample| sample.id == adapter.id && sample.ip == adapter.ip)
            })
            .fold((0u64, 0u64), |(rx, tx), sample| {
                (
                    rx.saturating_add(sample.rx_bps),
                    tx.saturating_add(sample.tx_bps),
                )
            })
    }

    // Only the timer advances the chart. Refreshes and rendering must not add samples.
    fn record_traffic(&mut self) -> bool {
        let rates = self.rates();
        let dropped = (self.history.len() == HISTORY_LEN)
            .then(|| self.history.pop_front())
            .flatten();
        self.history.push_back(rates);
        // Once there is no traffic left on screen there's no reason to redraw.
        dropped
            .into_iter()
            .chain(self.history.iter().copied())
            .any(|pair| pair != (0, 0))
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
                page.prefs = prefs::snapshot();
                page.apply_samples(adapters, throughput, cx);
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
        self.error = None;
        // Simulated toggles in GPUI tests must not modify the user's preferences on disk.
        if cfg!(test) {
            cx.notify();
            return;
        }
        self.saving = true;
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
                .then(a.ip.cmp(&b.ip))
        });
        sorted
    }

    fn interface_count(&self, enabled_only: bool) -> usize {
        let mut seen = HashSet::new();
        self.adapters
            .iter()
            .filter(|adapter| !enabled_only || !is_disabled(adapter, &self.prefs.disabled_adapters))
            .filter(|adapter| seen.insert(adapter.id.as_str()))
            .count()
    }

    /// Number of distinct enabled physical interfaces participating in network merging.
    pub fn enabled_count(&self) -> usize {
        self.interface_count(true)
    }

    /// Number of distinct physical interfaces, regardless of enabled state.
    fn total_count(&self) -> usize {
        self.interface_count(false)
    }
}

fn traffic_card(
    title: &'static str,
    icon: &'static str,
    rate: u64,
    color: Hsla,
    samples: impl Iterator<Item = f64>,
    theme: &Palette,
) -> impl IntoElement {
    crate::ui::card(theme)
        .debug_selector(move || format!("network-{title}"))
        .flex_1()
        .min_w_0()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .text_color(theme.muted_foreground)
                .text_size(px(13.))
                .child(adapter_icon_glyph(icon, 16., color))
                .child(title)
                .child(div().flex_1())
                .child(div().text_size(px(12.)).child("Last 60 s")),
        )
        .child(
            div()
                .text_size(px(30.))
                .line_height(px(38.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(format_speed(rate)),
        )
        .child(
            div()
                .w_full()
                .border_b_1()
                .border_color(color.opacity(0.2))
                .child(crate::ui::sparkline(samples, color, 90., HISTORY_LEN)),
        )
}

fn traffic_share(bps: u64, combined: Option<u64>) -> Option<String> {
    if bps == 0 {
        return None;
    }
    let total = combined.filter(|&total| total > 0)?;
    Some(format!("{:.0}% of total", bps as f64 * 100. / total as f64))
}

fn adapter_icon_glyph(path: &'static str, size: f32, color: Hsla) -> gpui::Svg {
    svg()
        .path(path)
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}

#[allow(clippy::too_many_arguments)]
fn adapter_row(
    adapter: Adapter,
    active: bool,
    sample: Option<&AdapterThroughput>,
    combined: Option<u64>,
    active_color: Hsla,
    saving: bool,
    theme: &Palette,
    cx: &mut Context<NetworksPage>,
) -> gpui::Div {
    let rx = sample.map_or(0, |entry| entry.rx_bps);
    let tx = sample.map_or(0, |entry| entry.tx_bps);
    let bps = rx.saturating_add(tx);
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
    let row_key = format!("{}-{}", adapter.id, adapter.ip);
    let row_id = format!("adapter-row-{row_key}");
    let traffic_id = format!("adapter-traffic-{row_key}");
    let throughput_id = format!("adapter-throughput-{row_key}");
    let link_id = format!("adapter-link-{row_key}");
    let speed_label = adapter.speed_label.clone();

    let icon_bg = if active {
        active_color.opacity(0.14)
    } else {
        theme.muted.opacity(0.5)
    };
    let icon_fg = if active {
        active_color
    } else {
        theme.muted_foreground.opacity(0.65)
    };
    let rx_color = if active && rx > 0 {
        theme.accent_text
    } else {
        theme.muted_foreground
    };
    let tx_color = if active && tx > 0 {
        theme.success
    } else {
        theme.muted_foreground
    };
    let rx_text_color = if active && rx > 0 {
        theme.foreground
    } else {
        theme.muted_foreground
    };
    let tx_text_color = if active && tx > 0 {
        theme.foreground
    } else {
        theme.muted_foreground
    };
    let share_label = active.then(|| traffic_share(bps, combined)).flatten();
    let rx_id = SharedString::from(format!("adapter-rx-{row_key}"));
    let tx_id = SharedString::from(format!("adapter-tx-{row_key}"));
    let disabled_id = throughput_id.clone();
    let action = adapter_action(active, saving, theme, adapter, cx);

    div()
        .debug_selector(move || row_id)
        .flex()
        .items_center()
        .gap(px(12.))
        .min_h(px(56.))
        .min_w_0()
        .px(px(12.))
        .py(px(8.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .size(px(32.))
                .rounded(px(crate::ui::CONTROL_RADIUS))
                .bg(icon_bg)
                .child(adapter_icon_glyph(icon, 16., icon_fg)),
        )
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
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if active {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .child(title),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .text_size(px(12.))
                        .text_color(theme.muted_foreground)
                        .child(div().min_w_0().truncate().child(detail))
                        .child(div().flex_shrink_0().child("·"))
                        .child(
                            div()
                                .debug_selector(move || link_id)
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .child(format!("{speed_label} link")),
                        ),
                ),
        )
        .child(
            div()
                .debug_selector(move || traffic_id)
                .flex()
                .flex_col()
                .items_end()
                .justify_center()
                .flex_shrink_0()
                .gap(px(2.))
                .w(px(212.))
                .text_size(px(12.5))
                .when(active, |el| {
                    el.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(12.))
                            .min_w_0()
                            .child(
                                div()
                                    .id(rx_id)
                                    .tooltip(|window, cx| {
                                        gpui_component::tooltip::Tooltip::new(
                                            "Download speed on this adapter",
                                        )
                                        .build(window, cx)
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .w(px(100.))
                                    .gap(px(4.))
                                    .text_color(rx_text_color)
                                    .whitespace_nowrap()
                                    .child(adapter_icon_glyph("icons/down.svg", 13., rx_color))
                                    .child(format_speed(rx)),
                            )
                            .child(
                                div()
                                    .id(tx_id)
                                    .tooltip(|window, cx| {
                                        gpui_component::tooltip::Tooltip::new(
                                            "Upload speed on this adapter",
                                        )
                                        .build(window, cx)
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .w(px(100.))
                                    .gap(px(4.))
                                    .text_color(tx_text_color)
                                    .whitespace_nowrap()
                                    .child(adapter_icon_glyph("icons/up.svg", 13., tx_color))
                                    .child(format_speed(tx)),
                            ),
                    )
                    .when_some(share_label, |el, share| {
                        el.child(
                            div()
                                .debug_selector(move || throughput_id)
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(theme.muted_foreground)
                                .child(share),
                        )
                    })
                })
                .when(!active, |el| {
                    el.child(
                        div()
                            .debug_selector(move || disabled_id)
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child("Disabled"),
                    )
                }),
        )
        .child(action)
}

fn adapter_action(
    active: bool,
    disabled: bool,
    theme: &Palette,
    adapter: Adapter,
    cx: &mut Context<NetworksPage>,
) -> impl IntoElement {
    let id = format!("switch-{}-{}", adapter.id, adapter.ip);
    let accessible_name = format!("Use {} ({})", adapter.name, adapter.ip);
    let state_label = crate::ui::label(if active { "On" } else { "Off" })
        .w(px(22.))
        .text_right()
        .text_size(px(12.))
        .text_color(if active {
            theme.foreground
        } else {
            theme.muted_foreground
        })
        .into_any_element();
    crate::ui::toggle_row(
        SharedString::from(format!("action-{id}")),
        accessible_name,
        Some(state_label),
        Some("Use this adapter for downloads, torrents, and LAN transfers".into()),
        active,
        theme,
        cx,
        move |page, cx| {
            if !disabled {
                page.toggle(&adapter, cx);
            }
        },
    )
    .flex_shrink_0()
    .debug_selector(move || id)
}

impl Render for NetworksPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = palette();
        let disabled = &self.prefs.disabled_adapters;
        let throughput: HashMap<_, _> = self
            .throughput
            .iter()
            .map(|entry| ((entry.id.as_str(), entry.ip.as_str()), entry))
            .collect();
        let sorted = self.sorted_adapters();
        let enabled = self.enabled_count();
        let total = self.total_count();
        let merging = enabled > 1;
        let (received, sent) = self.rates();
        let combined_bps = merging.then(|| received.saturating_add(sent));

        let active_color = if merging {
            theme.success
        } else {
            theme.accent_text
        };

        let status = match (enabled, total) {
            (_, 0) => "Offline".to_owned(),
            (0, _) => "All connections disabled".to_owned(),
            (1, _) => format!("1 of {total} enabled"),
            _ => format!("Merging {enabled} of {total}"),
        };
        let show_charts = window.viewport_size().height >= px(580.) && enabled > 0;
        let summary = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .flex_shrink_0()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.))
                    .text_color(theme.muted_foreground)
                    .when(window.viewport_size().height < px(640.), |el| {
                        el.child("Choose connections for downloads and torrents.")
                    }),
            )
            .child(action_button(
                "refresh-adapters",
                icon_label("icons/refresh.svg", "Refresh"),
                false,
                theme,
                cx,
                |page, cx| page.refresh(cx),
            ))
            .child(crate::ui::window_action_button(
                "open-speed-test",
                icon_label("visuals/speed.svg", "Speed test"),
                true,
                theme,
                cx,
                |_, window, cx| {
                    window.dispatch_action(Box::new(crate::shell::NavigateSpeedTest), cx)
                },
            ));
        let mut content = page_frame("networks-scroll", theme)
            .p(px(16.))
            .px(crate::ui::page_inset(window, cx))
            .tab_group()
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap(px(12.))
                    .children(crate::ui::page_heading(window, "Networks", status, theme))
                    .child(summary.flex_1()),
            )
            .when(show_charts, |el| {
                el.child(
                    div()
                        .flex()
                        .gap(px(14.))
                        .flex_shrink_0()
                        .child(traffic_card(
                            "Receiving",
                            "icons/down.svg",
                            received,
                            theme.chart_5,
                            self.history.iter().map(|(rx, _)| *rx as f64),
                            theme,
                        ))
                        .child(traffic_card(
                            "Sending",
                            "icons/up.svg",
                            sent,
                            theme.chart_3,
                            self.history.iter().map(|(_, tx)| *tx as f64),
                            theme,
                        )),
                )
            })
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
                "No active network adapters found",
                "Connect to Wi-Fi, Ethernet, or USB tethering, then refresh.",
                theme,
            ));
        } else {
            let device = self.prefs.device_name.trim();
            let device_label = if device.is_empty() || device.eq_ignore_ascii_case("This PC") {
                "This PC".to_owned()
            } else {
                format!("This PC · {device}")
            };
            let rows: Vec<_> = sorted
                .into_iter()
                .map(|adapter| {
                    let active = !is_disabled(&adapter, disabled);
                    let sample = throughput
                        .get(&(adapter.id.as_str(), adapter.ip.as_str()))
                        .copied();
                    adapter_row(
                        adapter,
                        active,
                        sample,
                        combined_bps,
                        active_color,
                        self.saving,
                        theme,
                        cx,
                    )
                })
                .collect();

            let list = crate::ui::group_frame(theme)
                .debug_selector(|| "networks-list".into())
                .flex()
                .flex_col()
                .flex_shrink_0()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .rounded_t(px(crate::ui::GROUP_RADIUS - 1.))
                        .bg(theme.card)
                        .min_h(px(40.))
                        .min_w_0()
                        .px(px(12.))
                        .py(px(4.))
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div().flex_shrink_0().child(
                                crate::ui::label("Network adapters")
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground),
                            ),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .child(device_label),
                        ),
                )
                .children(rows.into_iter().enumerate().map(|(index, row)| {
                    div()
                        .when(index > 0, |el| el.border_t_1().border_color(theme.border))
                        .child(row)
                }));

            content = content.child(list);
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .child(crate::ui::with_scrollbar(content, window, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::point;

    fn adapter_with_ip(id: &str, ip: &str, kind: &str) -> Adapter {
        Adapter {
            id: id.into(),
            name: "An unusually long network adapter name ".repeat(5),
            ip: ip.into(),
            kind: kind.into(),
            prefix: 24,
            broadcast: "192.168.100.255".into(),
            speed: 1_000_000_000,
            speed_label: "1 Gbps".into(),
        }
    }

    fn adapter(id: &str, kind: &str) -> Adapter {
        adapter_with_ip(id, "192.168.100.101", kind)
    }

    #[gpui::test]
    fn adapter_list_orders_rows_aligns_switches_and_keeps_details_inside(
        cx: &mut gpui::TestAppContext,
    ) {
        let prefs = Prefs {
            device_name: "An unusually long desktop workstation hostname ".repeat(3),
            ..Default::default()
        };
        let (page, cx) = cx.add_window_view(|_, _| NetworksPage {
            history: VecDeque::default(),
            adapters: vec![
                adapter_with_ip("a", "192.168.100.101", "wifi"),
                adapter_with_ip("b", "192.168.100.102", "ethernet"),
            ],
            throughput: vec![
                AdapterThroughput {
                    id: "a".into(),
                    name: "Wi-Fi".into(),
                    ip: "192.168.100.101".into(),
                    kind: "wifi".into(),
                    rx_bps: 300,
                    tx_bps: 100,
                },
                AdapterThroughput {
                    id: "b".into(),
                    name: "Ethernet".into(),
                    ip: "192.168.100.102".into(),
                    kind: "ethernet".into(),
                    rx_bps: 600,
                    tx_bps: 0,
                },
            ],
            prefs,
            saving: false,
            error: None,
            active: false,
            active_wake: Arc::new(tokio::sync::Notify::new()),
        });

        for (width, height, scale) in [
            (744., 466., 1.25),
            (760., 520., 1.25),
            (760., 680., 1.25),
            (1180., 760., 1.),
        ] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            cx.simulate_scale_factor_change(scale);
            cx.update(|window, cx| window.draw(cx).clear(cx));

            for selector in ["network-Receiving", "network-Sending"] {
                assert_eq!(cx.debug_bounds(selector).is_some(), height >= 580.);
            }
            let list = cx.debug_bounds("networks-list").unwrap();
            let first = cx.debug_bounds("adapter-row-b-192.168.100.102").unwrap();
            let second = cx.debug_bounds("adapter-row-a-192.168.100.101").unwrap();
            let traffic = cx
                .debug_bounds("adapter-traffic-a-192.168.100.101")
                .unwrap();
            let status = cx
                .debug_bounds("adapter-throughput-a-192.168.100.101")
                .unwrap();
            let link = cx.debug_bounds("adapter-link-a-192.168.100.101").unwrap();
            let switch_a = cx.debug_bounds("switch-a-192.168.100.101").unwrap();
            let switch_b = cx.debug_bounds("switch-b-192.168.100.102").unwrap();

            // Rows stack in adapter order inside the list without overlap.
            assert!(first.bottom() <= second.top());
            assert_eq!(first.left(), second.left());
            assert_eq!(first.right(), second.right());
            assert!(first.left() >= list.left() && first.right() <= list.right());
            assert!(second.bottom() <= list.bottom());

            // Switches share the right edge and stay inside each row.
            assert!((switch_a.right() - switch_b.right()).abs() <= px(1.));
            assert!((second.right() - switch_a.right() - px(12.)).abs() <= px(2.));
            assert!(switch_a.left() >= traffic.right());
            assert!(switch_a.top() >= second.top() && switch_a.bottom() <= second.bottom());

            // Traffic, status and link details stay inside their row and columns.
            assert!(traffic.left() >= list.left() && traffic.right() <= second.right());
            assert!(status.left() >= traffic.left() && status.right() <= traffic.right() + px(1.));
            assert!(status.top() >= traffic.top() && status.bottom() <= traffic.bottom() + px(1.));
            assert!(link.left() >= second.left() && link.right() <= traffic.left());
            assert!(link.top() >= second.top() && link.bottom() <= second.bottom());
        }

        page.update(cx, |page, _| {
            assert_eq!(page.rates(), (900, 100));
            assert!(page.record_traffic());
            assert_eq!(page.history.back(), Some(&(900, 100)));
        });

        // Disabling one adapter keeps its row and switch visible.
        page.update(cx, |page, cx| {
            page.prefs.disabled_adapters.push("b".into());
            assert_eq!(page.enabled_count(), 1);
            assert_eq!(page.rates(), (300, 100));
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("networks-list").is_some());
        assert!(cx.debug_bounds("adapter-row-b-192.168.100.102").is_some());
        assert!(cx.debug_bounds("switch-b-192.168.100.102").is_some());

        // Disabling all adapters keeps the list and per-adapter controls visible.
        page.update(cx, |page, cx| {
            page.prefs.disabled_adapters.push("a".into());
            assert_eq!(page.enabled_count(), 0);
            assert_eq!(page.rates(), (0, 0));
            for _ in 0..HISTORY_LEN {
                assert!(page.record_traffic());
            }
            assert!(!page.record_traffic());
            assert_eq!(page.history.len(), HISTORY_LEN);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("networks-list").is_some());
        assert!(cx.debug_bounds("adapter-row-a-192.168.100.101").is_some());
        assert!(cx.debug_bounds("switch-a-192.168.100.101").is_some());

        assert_eq!(
            traffic_share(256, Some(1024)).as_deref(),
            Some("25% of total")
        );
        assert_eq!(traffic_share(256, None), None);
        assert_eq!(traffic_share(0, Some(0)), None);
    }

    #[gpui::test]
    fn toggle_interaction_updates_enabled_count_and_summary(cx: &mut gpui::TestAppContext) {
        let (page, cx) = cx.add_window_view(|_, _| NetworksPage {
            history: VecDeque::default(),
            adapters: vec![adapter("a", "wifi"), adapter("b", "ethernet")],
            throughput: vec![],
            prefs: Prefs::default(),
            saving: false,
            error: None,
            active: false,
            active_wake: Arc::new(tokio::sync::Notify::new()),
        });

        cx.simulate_resize(gpui::size(px(1180.), px(760.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("network-Receiving").is_some());

        // Click the switch inside adapter "a" to turn it off.
        let switch = cx.debug_bounds("switch-a-192.168.100.101").unwrap();
        let click_pos = point(switch.right() - px(20.), switch.center().y);
        cx.simulate_click(click_pos, gpui::Modifiers::none());
        cx.update(|window, cx| window.draw(cx).clear(cx));

        page.read_with(cx, |page, _| assert_eq!(page.enabled_count(), 1));
        assert!(cx.debug_bounds("network-Receiving").is_some());

        // Turn off the remaining adapter: live totals hide while rows remain.
        let switch = cx.debug_bounds("switch-b-192.168.100.101").unwrap();
        let click_pos = point(switch.right() - px(20.), switch.center().y);
        cx.simulate_click(click_pos, gpui::Modifiers::none());
        cx.update(|window, cx| window.draw(cx).clear(cx));

        page.read_with(cx, |page, _| assert_eq!(page.enabled_count(), 0));
        assert!(cx.debug_bounds("network-Receiving").is_none());
        assert!(cx.debug_bounds("adapter-row-a-192.168.100.101").is_some());
        assert!(cx.debug_bounds("adapter-row-b-192.168.100.101").is_some());

        // Click again to re-enable adapter "a".
        let switch = cx.debug_bounds("switch-a-192.168.100.101").unwrap();
        let click_pos = point(switch.right() - px(20.), switch.center().y);
        cx.simulate_click(click_pos, gpui::Modifiers::none());
        cx.update(|window, cx| window.draw(cx).clear(cx));

        page.read_with(cx, |page, _| assert_eq!(page.enabled_count(), 1));
        assert!(cx.debug_bounds("network-Receiving").is_some());
    }

    #[gpui::test]
    fn handles_empty_single_and_many_adapters_cleanly(cx: &mut gpui::TestAppContext) {
        let (page, cx) = cx.add_window_view(|_, _| NetworksPage {
            history: VecDeque::default(),
            adapters: vec![],
            throughput: vec![],
            prefs: Prefs::default(),
            saving: false,
            error: None,
            active: false,
            active_wake: Arc::new(tokio::sync::Notify::new()),
        });

        cx.simulate_resize(gpui::size(px(760.), px(520.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("networks-list").is_none());

        // A single adapter renders one full-width row with its switch.
        page.update(cx, |page, cx| {
            page.adapters = vec![adapter("only", "wifi")];
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let list = cx.debug_bounds("networks-list").unwrap();
        let single = cx.debug_bounds("adapter-row-only-192.168.100.101").unwrap();
        let switch = cx.debug_bounds("switch-only-192.168.100.101").unwrap();
        assert!(single.left() >= list.left() && single.right() <= list.right());
        assert!(switch.right() <= single.right());

        // Six adapters keep their order and row height without overlapping.
        page.update(cx, |page, cx| {
            page.adapters = vec![
                adapter("eth", "ethernet"),
                adapter("tb", "thunderbolt"),
                adapter("wifi", "wifi"),
                adapter("mob", "mobile"),
                adapter("usb", "usb"),
                adapter("extra", "other"),
            ];
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let selectors = [
            "adapter-row-eth-192.168.100.101",
            "adapter-row-tb-192.168.100.101",
            "adapter-row-wifi-192.168.100.101",
            "adapter-row-extra-192.168.100.101",
            "adapter-row-mob-192.168.100.101",
            "adapter-row-usb-192.168.100.101",
        ];
        let bounds: Vec<_> = selectors
            .iter()
            .map(|sel| cx.debug_bounds(sel).unwrap())
            .collect();
        assert!(bounds[0].top() >= px(0.));
        for row in &bounds {
            assert!(row.size.height >= px(58.) && row.size.height <= px(62.));
        }
        for pair in bounds.windows(2) {
            assert!(pair[0].bottom() <= pair[1].top());
        }
        assert!(
            cx.debug_bounds("adapter-row-only-192.168.100.101")
                .is_none()
        );
    }

    #[gpui::test]
    fn multi_ipv4_adapter_counts_once_and_matches_rates_by_address(cx: &mut gpui::TestAppContext) {
        let luid = "luid:0000000000000001";
        let primary = adapter_with_ip(luid, "192.168.1.10", "ethernet");
        let secondary = adapter_with_ip(luid, "10.0.0.5", "ethernet");
        let other = adapter_with_ip("luid:0000000000000002", "192.168.2.20", "wifi");
        let (page, cx) = cx.add_window_view(|_, _| NetworksPage {
            history: VecDeque::default(),
            adapters: vec![primary, secondary, other],
            throughput: vec![
                AdapterThroughput {
                    id: luid.into(),
                    name: "Ethernet".into(),
                    ip: "192.168.1.10".into(),
                    kind: "ethernet".into(),
                    rx_bps: 500,
                    tx_bps: 100,
                },
                AdapterThroughput {
                    id: luid.into(),
                    name: "Ethernet".into(),
                    ip: "10.0.0.5".into(),
                    kind: "ethernet".into(),
                    rx_bps: 0,
                    tx_bps: 0,
                },
                AdapterThroughput {
                    id: "luid:0000000000000002".into(),
                    name: "Wi-Fi".into(),
                    ip: "192.168.2.20".into(),
                    kind: "wifi".into(),
                    rx_bps: 250,
                    tx_bps: 50,
                },
            ],
            prefs: Prefs::default(),
            saving: false,
            error: None,
            active: false,
            active_wake: Arc::new(tokio::sync::Notify::new()),
        });

        // Two IPv4 addresses on one NIC count as a single physical interface.
        page.read_with(cx, |page, _| {
            assert_eq!(page.enabled_count(), 2);
            assert_eq!(page.total_count(), 2);
            // Each address matches only its own throughput sample (no double counting).
            assert_eq!(page.rates(), (750, 150));
        });

        // Disabling the NIC removes its rate once, not once per address.
        page.update(cx, |page, cx| {
            page.prefs.disabled_adapters.push(luid.into());
            assert_eq!(page.enabled_count(), 1);
            assert_eq!(page.rates(), (250, 50));
            cx.notify();
        });

        cx.simulate_resize(gpui::size(px(1180.), px(760.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds("adapter-row-luid:0000000000000001-192.168.1.10")
                .is_some()
        );
        assert!(
            cx.debug_bounds("adapter-row-luid:0000000000000001-10.0.0.5")
                .is_some()
        );
        assert!(
            cx.debug_bounds("switch-luid:0000000000000001-192.168.1.10")
                .is_some()
        );
        assert!(
            cx.debug_bounds("switch-luid:0000000000000001-10.0.0.5")
                .is_some()
        );
    }
}
